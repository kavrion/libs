// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 X Linux contributors
//
//! Bounded free-list allocator over a single static arena.
//!
//! The allocator targets bare-metal boot stubs that receive one contiguous
//! arena and must serve both firmware-runtime and kernel allocations. It keeps
//! an address-ordered free list, uses first-fit, splits large blocks and
//! coalesces adjacent free blocks on release.
//!
//! # Block layout
//!
//! ```text
//! [ size | prev_size | state | link/backref ] [ padding ] [ token ] [ payload ]
//! ^ block start (16-byte aligned)                           ^ user pointer
//! ```
//!
//! `size` is the whole block size (header, padding and payload) and is always
//! a multiple of [`BLOCK_ALIGN`]. `prev_size` is the size of the previous
//! block, which makes backward coalescing O(1). `link` is the next free block
//! while the block is free.
//!
//! The token stored just before the user pointer is `header ^ BACKREF_MAGIC`.
//! When `align <= 16` it overlaps the header `link` word; for larger
//! alignments it lives in the alignment padding. `dealloc` recovers the header
//! from the token, so a stale free-list link is rejected instead of being
//! treated as a header.
//!
//! # Overhead
//!
//! Each allocation pays [`HEADER_SIZE`] bytes (32 on 64-bit targets) plus up to
//! [`BLOCK_ALIGN`] bytes of rounding for the payload and alignment padding.
//! Free blocks smaller than [`MIN_BLOCK_SIZE`] are not created; a tail below
//! that threshold stays attached to the allocated block.

#![cfg_attr(not(test), no_std)]
#![deny(unsafe_op_in_unsafe_fn)]

use core::mem::{align_of, size_of};
use core::ptr::{self, NonNull};

/// Required alignment of the arena base address.
pub const ARENA_ALIGN: usize = 16;
/// Alignment granularity of every block size and payload address.
pub const BLOCK_ALIGN: usize = 16;

const STATE_FREE: usize = 0;
const STATE_ALLOCATED: usize = 1;
const STATE_RETIRED: usize = 2;
const STATE_MASK: usize = 0x7;

/// Token tag used to validate the backref on release.
const BACKREF_MAGIC: usize = 0x4652_4545_4c49_5354;

#[repr(C)]
struct Header {
    /// Whole block size with the state packed in the low bits.
    size_state: usize,
    prev_size: usize,
    /// Next free block in the same size bin.
    link: usize,
    /// Previous free block in the same size bin.
    prev_link: usize,
}

impl Header {
    fn size(&self) -> usize {
        self.size_state & !STATE_MASK
    }

    fn state(&self) -> usize {
        self.size_state & STATE_MASK
    }
}

/// Size of the block header in bytes.
pub const HEADER_SIZE: usize = size_of::<Header>();
/// Smallest free block kept as an independent list entry.
pub const MIN_BLOCK_SIZE: usize = HEADER_SIZE + BLOCK_ALIGN;

/// Exact-size bins for block sizes below `EXACT_BINS * BLOCK_ALIGN` bytes.
const EXACT_BINS: usize = 512;
/// Logarithmic bins for larger blocks.
const LARGE_BINS: usize = 16;
const BIN_COUNT: usize = EXACT_BINS + LARGE_BINS;

fn bin_for_size(size: usize) -> usize {
    let units = size / BLOCK_ALIGN;
    if units < EXACT_BINS {
        return units;
    }
    let ratio = units / EXACT_BINS;
    let index = (usize::BITS - ratio.leading_zeros() - 1) as usize;
    EXACT_BINS + index.min(LARGE_BINS - 1)
}

const _: () = {
    assert!(HEADER_SIZE >= 3 * size_of::<usize>());
    assert!(HEADER_SIZE % BLOCK_ALIGN == 0);
    assert!(MIN_BLOCK_SIZE % BLOCK_ALIGN == 0);
};

/// Why [`FreeListAllocator::init`] rejected an arena.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum InitError {
    /// The allocator was already initialized.
    AlreadyInitialized,
    /// The arena has zero usable bytes.
    Empty,
    /// The arena base is not aligned to [`ARENA_ALIGN`].
    Misaligned,
    /// The arena cannot hold one [`MIN_BLOCK_SIZE`] block.
    TooSmall,
    /// The arena end address overflowed `usize`.
    Overflow,
}

impl InitError {
    /// Stable machine-readable name, useful for boot logs.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::AlreadyInitialized => "already initialized",
            Self::Empty => "empty arena",
            Self::Misaligned => "misaligned arena",
            Self::TooSmall => "arena too small",
            Self::Overflow => "arena overflow",
        }
    }
}

/// Address-ordered free-list allocator over one static arena.
///
/// The type does no locking. Callers that share it (for example behind the
/// global allocator) must serialize [`alloc`](Self::alloc) and
/// [`dealloc`](Self::dealloc) themselves.
pub struct FreeListAllocator {
    bins: [usize; BIN_COUNT],
    tails: [usize; BIN_COUNT],
    arena_start: usize,
    arena_end: usize,
    initialized: bool,
}

impl FreeListAllocator {
    /// Create an uninitialized allocator.
    pub const fn empty() -> Self {
        Self {
            bins: [0; BIN_COUNT],
            tails: [0; BIN_COUNT],
            arena_start: 0,
            arena_end: 0,
            initialized: false,
        }
    }

    /// Initialize the allocator with one static arena.
    ///
    /// The usable length is `arena.len()` rounded down to [`BLOCK_ALIGN`];
    /// any trailing bytes are left untouched. The arena is used through raw
    /// addresses from this call onward, so the caller must not keep or create
    /// other references to it.
    ///
    /// # Safety
    ///
    /// `arena` must stay valid and exclusively owned by this allocator for the
    /// rest of the program. It must be `'static`, 16-byte aligned and must not
    /// overlap any other allocation.
    pub unsafe fn init(&mut self, arena: &'static mut [u8]) -> Result<(), InitError> {
        if self.initialized {
            return Err(InitError::AlreadyInitialized);
        }
        if arena.is_empty() {
            return Err(InitError::Empty);
        }
        let start = arena.as_mut_ptr() as usize;
        if start % ARENA_ALIGN != 0 {
            return Err(InitError::Misaligned);
        }
        let len = arena.len() & !(BLOCK_ALIGN - 1);
        if len == 0 {
            return Err(InitError::Empty);
        }
        if len < MIN_BLOCK_SIZE {
            return Err(InitError::TooSmall);
        }
        let end = start.checked_add(len).ok_or(InitError::Overflow)?;

        // SAFETY: `start` is aligned and `start..end` lies inside the static
        // arena handed over by the caller.
        unsafe {
            self.write_header(start, len, 0, STATE_FREE, 0);
        }
        self.arena_start = start;
        self.arena_end = end;
        let bin = bin_for_size(len);
        self.bins[bin] = start;
        self.tails[bin] = start;
        self.initialized = true;
        Ok(())
    }

    /// Allocate `size` bytes aligned to `align`.
    ///
    /// Returns `None` when the allocator is not initialized, `size` is zero,
    /// `align` is not a power of two, or no free block fits. The returned
    /// pointer is valid until the matching [`dealloc`](Self::dealloc).
    pub fn alloc(&mut self, size: usize, align: usize) -> Option<NonNull<u8>> {
        if !self.initialized || size == 0 || align == 0 || !align.is_power_of_two() {
            return None;
        }
        let min_need = align_up(HEADER_SIZE.checked_add(size)?, BLOCK_ALIGN)?;
        let first_bin = bin_for_size(min_need);
        for bin in first_bin..BIN_COUNT {
            let mut current = self.bins[bin];
            while current != 0 {
                if !self.valid_header(current) {
                    return None;
                }
                // SAFETY: `valid_header` checked the address and header bounds.
                let block = unsafe { self.read_header(current) };
                if block.state() != STATE_FREE
                    || block.size() < MIN_BLOCK_SIZE
                    || block.size() % BLOCK_ALIGN != 0
                {
                    return None;
                }
                let block_end = match current.checked_add(block.size()) {
                    Some(end) if end <= self.arena_end => end,
                    _ => return None,
                };
                let next = block.link;
                let payload = align_up(current.checked_add(HEADER_SIZE)?, align)?;
                let need = align_up(
                    payload.checked_sub(current)?.checked_add(size)?,
                    BLOCK_ALIGN,
                )?;
                if need <= block.size() {
                    let remaining = block.size() - need;
                    // SAFETY: `current` came from the free list bin.
                    unsafe { self.unlink_node(current) };

                    let (allocated_size, tail) = if remaining >= MIN_BLOCK_SIZE {
                        (need, Some((current + need, remaining)))
                    } else {
                        (block.size(), None)
                    };
                    // SAFETY: `current` is a valid block inside the arena.
                    unsafe {
                        self.write_header(
                            current,
                            allocated_size,
                            block.prev_size,
                            STATE_ALLOCATED,
                            0,
                        );
                    }
                    if let Some((tail_addr, tail_size)) = tail {
                        // SAFETY: the tail starts at the 16-byte multiple `need`
                        // inside the old free block.
                        unsafe {
                            self.write_header(tail_addr, tail_size, allocated_size, STATE_FREE, 0);
                        }
                        if block_end < self.arena_end {
                            // SAFETY: `block_end` is the next block header.
                            unsafe { self.set_prev_size(block_end, tail_size) };
                        }
                        // SAFETY: the tail is a free block not linked yet.
                        unsafe { self.insert_free(tail_addr) };
                    } else if block_end < self.arena_end {
                        // SAFETY: `block_end` is the next block header.
                        unsafe { self.set_prev_size(block_end, allocated_size) };
                    }

                    let token_addr = payload - size_of::<usize>();
                    // SAFETY: the token lies between the header and the payload
                    // and is aligned to `usize`.
                    unsafe { ptr::write(token_addr as *mut usize, current ^ BACKREF_MAGIC) };
                    return NonNull::new(payload as *mut u8);
                }
                current = next;
            }
        }
        None
    }

    /// Release a pointer returned by [`alloc`](Self::alloc).
    ///
    /// A null pointer is ignored. A pointer that does not validate as a live
    /// allocation inside the arena (including an obvious double free) is also
    /// ignored rather than corrupting the free list.
    ///
    /// # Safety
    ///
    /// `ptr` must either be null or come from an unmatched call to
    /// [`alloc`](Self::alloc) on this allocator. The memory it points to must
    /// not be used after this call.
    pub unsafe fn dealloc(&mut self, ptr: *mut u8) {
        if !self.initialized || ptr.is_null() {
            return;
        }
        let addr = ptr as usize;
        let min_payload = match self.arena_start.checked_add(HEADER_SIZE) {
            Some(min) => min,
            None => return,
        };
        if addr < min_payload || addr >= self.arena_end {
            return;
        }
        if addr % align_of::<usize>() != 0 {
            return;
        }

        let token_addr = addr - size_of::<usize>();
        // SAFETY: the token address is inside the arena and `usize` aligned.
        let token = unsafe { ptr::read(token_addr as *const usize) };
        let header_addr = token ^ BACKREF_MAGIC;
        if !self.valid_header(header_addr) {
            return;
        }
        // SAFETY: `valid_header` checked the recovered header address.
        let block = unsafe { self.read_header(header_addr) };
        if block.state() != STATE_ALLOCATED
            || block.size() < MIN_BLOCK_SIZE
            || block.size() % BLOCK_ALIGN != 0
        {
            return;
        }
        let block_end = match header_addr.checked_add(block.size()) {
            Some(end) if end <= self.arena_end => end,
            _ => return,
        };
        if addr < header_addr + HEADER_SIZE || addr >= block_end {
            return;
        }
        if header_addr == self.arena_start {
            if block.prev_size != 0 {
                return;
            }
        } else {
            if block.prev_size == 0 || block.prev_size > header_addr - self.arena_start {
                return;
            }
            let prev_addr = header_addr - block.prev_size;
            if !self.valid_header(prev_addr) {
                return;
            }
            // SAFETY: `valid_header(prev_addr)` succeeded just above.
            let prev = unsafe { self.read_header(prev_addr) };
            if prev.size() != block.prev_size
                || prev_addr.checked_add(prev.size()) != Some(header_addr)
            {
                return;
            }
        }

        // Poison the token first: a second dealloc of this pointer now fails
        // the magic/range/state checks even if the header is merged later.
        // SAFETY: `token_addr` is inside the arena and writable.
        unsafe { ptr::write(token_addr as *mut usize, 0) };

        let mut start = header_addr;
        let mut size = block.size();
        let mut prev_size = block.prev_size;

        let next_addr = start + size;
        if self.valid_header(next_addr) {
            // SAFETY: `valid_header(next_addr)` succeeded just above.
            let next = unsafe { self.read_header(next_addr) };
            if next.state() == STATE_FREE
                && next.prev_size == size
                && next.size() >= MIN_BLOCK_SIZE
                && next.size() % BLOCK_ALIGN == 0
                && next_addr
                    .checked_add(next.size())
                    .is_some_and(|end| end <= self.arena_end)
            {
                // SAFETY: `next_addr` is the immediate successor free block.
                unsafe {
                    self.unlink_node(next_addr);
                    self.set_state(next_addr, STATE_RETIRED);
                }
                size += next.size();
            }
        }

        if prev_size != 0 {
            let prev_addr = start - prev_size;
            // SAFETY: `start`/`prev_size` come from a validated block chain.
            let prev = unsafe { self.read_header(prev_addr) };
            if prev.state() == STATE_FREE
                && prev.size() == prev_size
                && prev.size() >= MIN_BLOCK_SIZE
                && prev.size() % BLOCK_ALIGN == 0
            {
                // SAFETY: `prev_addr` is the immediate predecessor free block.
                unsafe {
                    self.unlink_node(prev_addr);
                    self.set_state(header_addr, STATE_RETIRED);
                }
                size += prev.size();
                start = prev_addr;
                prev_size = prev.prev_size;
            }
        }

        // SAFETY: `start` is the first block of the merged run.
        unsafe {
            self.write_header(start, size, prev_size, STATE_FREE, 0);
        }
        let after = start + size;
        if self.valid_header(after) {
            // SAFETY: `after` is the next block header.
            unsafe { self.set_prev_size(after, size) };
        }
        // SAFETY: the merged block is free and not linked yet.
        unsafe { self.insert_free(start) };
    }

    /// Usable arena length in bytes (zero before initialization).
    pub fn arena_len(&self) -> usize {
        self.arena_end.saturating_sub(self.arena_start)
    }

    /// True once [`init`](Self::init) succeeded.
    pub fn is_initialized(&self) -> bool {
        self.initialized
    }

    /// Sum of all free block sizes, including their headers.
    ///
    /// This is a diagnostic helper; it walks the free list in O(n).
    pub fn free_bytes(&self) -> usize {
        let mut total = 0usize;
        for bin in 0..BIN_COUNT {
            let mut current = self.bins[bin];
            while current != 0 {
                // SAFETY: `current` came from a free-list link or a bin head.
                let block = unsafe { self.read_header(current) };
                total = total.saturating_add(block.size());
                current = block.link;
            }
        }
        total
    }

    /// Size of the largest free block, including its header.
    ///
    /// This is a diagnostic helper; it walks the free list in O(n).
    pub fn largest_free(&self) -> usize {
        let mut largest = 0usize;
        for bin in 0..BIN_COUNT {
            let mut current = self.bins[bin];
            while current != 0 {
                // SAFETY: `current` came from a free-list link or a bin head.
                let block = unsafe { self.read_header(current) };
                largest = largest.max(block.size());
                current = block.link;
            }
        }
        largest
    }

    fn valid_header(&self, addr: usize) -> bool {
        addr >= self.arena_start
            && addr % BLOCK_ALIGN == 0
            && addr
                .checked_add(HEADER_SIZE)
                .is_some_and(|end| end <= self.arena_end)
    }

    /// # Safety
    /// `addr` must be a valid, aligned header inside an initialized arena.
    unsafe fn read_header(&self, addr: usize) -> Header {
        // SAFETY: guaranteed by the caller.
        unsafe { ptr::read(addr as *const Header) }
    }

    /// # Safety
    /// `addr` must be a valid, aligned header inside an initialized arena.
    unsafe fn write_header(
        &self,
        addr: usize,
        size: usize,
        prev_size: usize,
        state: usize,
        link: usize,
    ) {
        let header = Header {
            size_state: size | (state & STATE_MASK),
            prev_size,
            link,
            prev_link: 0,
        };
        // SAFETY: guaranteed by the caller.
        unsafe { ptr::write(addr as *mut Header, header) };
    }

    /// # Safety
    /// `addr` must be a valid, aligned header inside an initialized arena.
    unsafe fn set_prev_size(&self, addr: usize, prev_size: usize) {
        // SAFETY: guaranteed by the caller.
        unsafe {
            ptr::write(
                addr as *mut Header,
                Header {
                    prev_size,
                    ..self.read_header(addr)
                },
            )
        };
    }

    /// # Safety
    /// `addr` must be a valid, aligned header inside an initialized arena.
    unsafe fn set_state(&self, addr: usize, state: usize) {
        // SAFETY: guaranteed by the caller.
        let mut header = unsafe { self.read_header(addr) };
        header.size_state = header.size() | (state & STATE_MASK);
        // SAFETY: guaranteed by the caller.
        unsafe { ptr::write(addr as *mut Header, header) };
    }

    /// # Safety
    /// `addr` must be a valid, aligned header inside an initialized arena.
    unsafe fn set_link(&self, addr: usize, link: usize) {
        // SAFETY: guaranteed by the caller.
        let mut header = unsafe { self.read_header(addr) };
        header.link = link;
        // SAFETY: guaranteed by the caller.
        unsafe { ptr::write(addr as *mut Header, header) };
    }

    /// Read the previous-free-block link stored in the header.
    ///
    /// # Safety
    /// `addr` must be a free block header inside the arena.
    unsafe fn read_free_prev(&self, addr: usize) -> usize {
        if !self.valid_header(addr) {
            return 0;
        }
        // SAFETY: `addr` is a valid header.
        unsafe { self.read_header(addr) }.prev_link
    }

    /// Store the previous-free-block link in the header.
    ///
    /// # Safety
    /// `addr` must be a free block header inside the arena.
    unsafe fn write_free_prev(&self, addr: usize, prev: usize) {
        if !self.valid_header(addr) {
            return;
        }
        // SAFETY: `addr` is a valid header.
        let mut header = unsafe { self.read_header(addr) };
        header.prev_link = prev;
        // SAFETY: `addr` is a valid header.
        unsafe { ptr::write(addr as *mut Header, header) };
    }

    /// Remove one free block from its size bin in O(1).
    ///
    /// # Safety
    /// `target` must be a linked free block header inside the arena.
    unsafe fn unlink_node(&mut self, target: usize) {
        // SAFETY: guaranteed by the caller.
        let header = unsafe { self.read_header(target) };
        if header.state() != STATE_FREE
            || header.size() < MIN_BLOCK_SIZE
            || header.size() % BLOCK_ALIGN != 0
        {
            return;
        }
        let bin = bin_for_size(header.size());
        // SAFETY: guaranteed by the caller.
        let prev = unsafe { self.read_free_prev(target) };
        let next = header.link;
        if prev != 0 {
            // SAFETY: `prev` is a free-list header in the same bin.
            unsafe { self.set_link(prev, next) };
        } else {
            self.bins[bin] = next;
        }
        if next != 0 {
            // SAFETY: `next` is a free-list header in the same bin.
            unsafe { self.write_free_prev(next, prev) };
        } else {
            self.tails[bin] = prev;
        }
        // SAFETY: `target` is a linked free block.
        unsafe {
            self.set_link(target, 0);
            self.write_free_prev(target, 0);
        }
    }

    /// Append a free block to the tail of its size bin in O(1).
    ///
    /// # Safety
    /// `addr` must be a free header inside the arena and not linked yet.
    unsafe fn insert_free(&mut self, addr: usize) {
        // SAFETY: guaranteed by the caller.
        let size = unsafe { self.read_header(addr) }.size();
        let bin = bin_for_size(size);
        let tail = self.tails[bin];
        // SAFETY: `addr` is a valid free header.
        unsafe {
            self.set_link(addr, 0);
            self.write_free_prev(addr, tail);
        }
        if tail != 0 {
            // SAFETY: `tail` is the previous bin tail.
            unsafe { self.set_link(tail, addr) };
        } else {
            self.bins[bin] = addr;
        }
        self.tails[bin] = addr;
    }
}

fn align_up(value: usize, align: usize) -> Option<usize> {
    let mask = align.checked_sub(1)?;
    value.checked_add(mask).map(|value| value & !mask)
}

#[cfg(test)]
mod tests;
