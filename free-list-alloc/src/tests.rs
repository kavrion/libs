// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 X Linux contributors

#![allow(clippy::unwrap_used, clippy::expect_used)]

use super::*;
use std::alloc::{Layout, alloc_zeroed};

const ARENA: usize = 64 * 1024;

fn leak_arena(size: usize) -> &'static mut [u8] {
    assert!(size > 0);
    let layout = Layout::from_size_align(size, ARENA_ALIGN).unwrap();
    // SAFETY: the layout is valid and the memory is leaked to the test.
    let ptr = unsafe { alloc_zeroed(layout) };
    assert!(!ptr.is_null());
    // SAFETY: `ptr` is non-null, zeroed and valid for `size` bytes.
    unsafe { core::slice::from_raw_parts_mut(ptr, size) }
}

fn allocator(size: usize) -> FreeListAllocator {
    let mut allocator = FreeListAllocator::empty();
    let arena = leak_arena(size);
    // SAFETY: the leaked arena is static and exclusively owned by the test.
    unsafe { allocator.init(arena) }.unwrap();
    allocator
}

fn pattern(index: usize, offset: usize) -> u8 {
    (index as u8)
        .wrapping_mul(31)
        .wrapping_add((offset as u8).wrapping_mul(7))
        .wrapping_add(1)
}

/// # Safety
/// `ptr..ptr + size` must be a live allocation from the allocator.
unsafe fn fill(ptr: NonNull<u8>, size: usize, index: usize) {
    let bytes = unsafe { core::slice::from_raw_parts_mut(ptr.as_ptr(), size) };
    for (offset, byte) in bytes.iter_mut().enumerate() {
        *byte = pattern(index, offset);
    }
}

/// # Safety
/// `ptr..ptr + size` must be a live allocation from the allocator.
unsafe fn check(ptr: NonNull<u8>, size: usize, index: usize) {
    let bytes = unsafe { core::slice::from_raw_parts(ptr.as_ptr(), size) };
    for (offset, byte) in bytes.iter().enumerate() {
        assert_eq!(*byte, pattern(index, offset), "byte {offset} changed");
    }
}

#[test]
fn init_reports_the_usable_arena() {
    let allocator = allocator(1000);
    assert!(allocator.is_initialized());
    assert_eq!(allocator.arena_len(), 992);
    assert_eq!(allocator.free_bytes(), 992);
    assert_eq!(allocator.largest_free(), 992);
}

#[test]
fn reuses_a_freed_block_and_keeps_payload() {
    let mut allocator = allocator(4096);
    let first = allocator.alloc(64, 16).unwrap();
    // SAFETY: `first` is a live allocation of 64 bytes.
    unsafe { fill(first, 64, 1) };
    // SAFETY: `first` comes from `alloc` and is not used afterwards.
    unsafe { allocator.dealloc(first.as_ptr()) };

    let reused = allocator.alloc(64, 16).unwrap();
    assert_eq!(first, reused);
    // SAFETY: `reused` is a live allocation of 64 bytes.
    unsafe { check(reused, 64, 1) };
    // SAFETY: `reused` comes from `alloc`.
    unsafe { allocator.dealloc(reused.as_ptr()) };
    assert_eq!(allocator.free_bytes(), 4096);
}

#[test]
fn coalesces_all_contiguous_blocks() {
    let mut allocator = allocator(ARENA);
    let a = allocator.alloc(4096, 16).unwrap();
    let b = allocator.alloc(4096, 16).unwrap();
    let c = allocator.alloc(4096, 16).unwrap();
    assert!(allocator.free_bytes() < ARENA);

    // Free out of order: the three holes must merge into one arena block.
    // SAFETY: every pointer is a live allocation and is not used again.
    unsafe {
        allocator.dealloc(b.as_ptr());
        allocator.dealloc(a.as_ptr());
        allocator.dealloc(c.as_ptr());
    }
    assert_eq!(allocator.free_bytes(), ARENA);
    assert_eq!(allocator.largest_free(), ARENA);

    // The whole arena (minus the header and rounding) is reachable again.
    let big = allocator.alloc(ARENA - 64, 16).unwrap();
    // SAFETY: `big` is a live allocation.
    unsafe { fill(big, ARENA - 64, 7) };
    // SAFETY: `big` is a live allocation.
    unsafe { check(big, ARENA - 64, 7) };
    // SAFETY: `big` comes from `alloc`.
    unsafe { allocator.dealloc(big.as_ptr()) };
    assert_eq!(allocator.free_bytes(), ARENA);
}

#[test]
fn fragmentation_limits_single_allocations() {
    let mut allocator = allocator(4096);
    let mut blocks = Vec::new();
    for _ in 0..8 {
        blocks.push(allocator.alloc(400, 16).unwrap());
    }
    // Eight 400-byte allocations consume 8 * (32 + 400) = 3456 bytes.
    assert_eq!(allocator.free_bytes(), 4096 - 3456);
    assert!(allocator.alloc(800, 16).is_none());

    // SAFETY: the freed pointers are live allocations and are not used again.
    unsafe {
        allocator.dealloc(blocks[1].as_ptr());
        allocator.dealloc(blocks[3].as_ptr());
        allocator.dealloc(blocks[5].as_ptr());
    }
    // Three separate 432-byte holes cannot satisfy one 800-byte request. The
    // 640-byte tail stays separate because block[7] is still allocated.
    assert!(allocator.alloc(800, 16).is_none());
    let reused = allocator.alloc(400, 16).unwrap();
    assert_eq!(reused, blocks[1]);
    // SAFETY: `reused` is a live allocation.
    unsafe { allocator.dealloc(reused.as_ptr()) };

    // SAFETY: the remaining pointers are live allocations.
    unsafe {
        allocator.dealloc(blocks[0].as_ptr());
        allocator.dealloc(blocks[2].as_ptr());
        allocator.dealloc(blocks[4].as_ptr());
        allocator.dealloc(blocks[6].as_ptr());
        allocator.dealloc(blocks[7].as_ptr());
    }
    assert_eq!(allocator.free_bytes(), 4096);
    let whole = allocator.alloc(4000, 16).unwrap();
    // SAFETY: `whole` is a live allocation.
    unsafe { allocator.dealloc(whole.as_ptr()) };
}

#[test]
fn supports_alignment_from_one_to_4096() {
    let mut allocator = allocator(32 * 1024);
    for &align in &[1usize, 8, 16, 64, 4096] {
        for &size in &[1usize, 7, 64, 1000] {
            let ptr = allocator.alloc(size, align).unwrap();
            assert_eq!(
                ptr.as_ptr() as usize % align,
                0,
                "align {align} size {size}"
            );
            // SAFETY: `ptr` is a live allocation of `size` bytes.
            unsafe { fill(ptr, size, align) };
            // SAFETY: `ptr` is a live allocation of `size` bytes.
            unsafe { check(ptr, size, align) };
            // SAFETY: `ptr` comes from `alloc` and is not used again.
            unsafe { allocator.dealloc(ptr.as_ptr()) };
        }
        assert_eq!(allocator.free_bytes(), allocator.arena_len());
    }
}

#[test]
fn allocations_never_overlap() {
    let mut allocator = allocator(ARENA);
    let mut live: Vec<(NonNull<u8>, usize, usize)> = Vec::new();
    let mut seed = 0x1234_5678_9abc_def0u64;

    for index in 0..48 {
        seed = seed
            .wrapping_mul(6_364_136_223_846_793_005)
            .wrapping_add(1_442_695_040_888_963_407);
        let size = (seed >> 32) as usize % 512 + 1;
        let align = 1usize << ((seed >> 24) as usize % 13);
        let ptr = allocator.alloc(size, align).unwrap();
        assert_eq!(ptr.as_ptr() as usize % align, 0);

        let start = ptr.as_ptr() as usize;
        let end = start + size;
        for &(other, other_size, _) in &live {
            let other_start = other.as_ptr() as usize;
            let other_end = other_start + other_size;
            assert!(
                end <= other_start || other_end <= start,
                "allocation {index} overlaps a live block"
            );
        }
        // SAFETY: `ptr` is a live allocation of `size` bytes.
        unsafe { fill(ptr, size, index) };
        live.push((ptr, size, index));
    }

    for &(ptr, size, index) in &live {
        // SAFETY: every entry is still a live allocation.
        unsafe { check(ptr, size, index) };
    }
    for (ptr, _, _) in &live {
        // SAFETY: each allocation is freed exactly once.
        unsafe { allocator.dealloc(ptr.as_ptr()) };
    }
    assert_eq!(allocator.free_bytes(), allocator.arena_len());
}

#[test]
fn neighbor_reuse_does_not_touch_live_payloads() {
    let mut allocator = allocator(8192);
    let first = allocator.alloc(128, 16).unwrap();
    let middle = allocator.alloc(256, 64).unwrap();
    let last = allocator.alloc(128, 16).unwrap();
    // SAFETY: all three pointers are live allocations.
    unsafe {
        fill(first, 128, 1);
        fill(middle, 256, 2);
        fill(last, 128, 3);
    }

    // SAFETY: `middle` is live and is not used again.
    unsafe { allocator.dealloc(middle.as_ptr()) };
    let reused = allocator.alloc(256, 64).unwrap();
    assert_eq!(reused, middle);
    // SAFETY: `reused` is a live allocation.
    unsafe { fill(reused, 256, 4) };

    // SAFETY: `first` and `last` are still live allocations.
    unsafe {
        check(first, 128, 1);
        check(last, 128, 3);
        check(reused, 256, 4);
    }
    // SAFETY: each pointer is freed exactly once.
    unsafe {
        allocator.dealloc(first.as_ptr());
        allocator.dealloc(reused.as_ptr());
        allocator.dealloc(last.as_ptr());
    }
    assert_eq!(allocator.free_bytes(), allocator.arena_len());
}

#[test]
fn exhaustion_then_release_recovers_the_arena() {
    let mut allocator = allocator(512);
    let mut blocks = Vec::new();
    while let Some(ptr) = allocator.alloc(64, 16) {
        assert!(blocks.len() < 64);
        blocks.push(ptr);
    }
    assert!(!blocks.is_empty());
    assert!(allocator.alloc(1, 16).is_none());
    assert!(allocator.free_bytes() < 512);

    for ptr in &blocks {
        // SAFETY: every pointer is a live allocation.
        unsafe { allocator.dealloc(ptr.as_ptr()) };
    }
    assert_eq!(allocator.free_bytes(), 512);
    assert_eq!(allocator.largest_free(), 512);
    let recovered = allocator.alloc(64, 16).unwrap();
    // SAFETY: `recovered` is a live allocation.
    unsafe { allocator.dealloc(recovered.as_ptr()) };
}

#[test]
fn size_bins_handle_many_small_allocations_and_frees() {
    let mut allocator = allocator(256 * 1024);
    let mut blocks: Vec<(NonNull<u8>, usize)> = Vec::new();
    for index in 0..1024usize {
        let size = 16 + (index % 8) * 16;
        let ptr = allocator.alloc(size, 16).unwrap();
        // SAFETY: `ptr` is a live allocation of `size` bytes.
        unsafe { fill(ptr, size, index) };
        blocks.push((ptr, size));
    }

    for (index, &(ptr, size)) in blocks.iter().enumerate() {
        // SAFETY: every entry is a live allocation.
        unsafe { check(ptr, size, index) };
    }

    for (index, &(ptr, _)) in blocks.iter().enumerate() {
        if index % 2 == 0 {
            // SAFETY: each even entry is freed exactly once.
            unsafe { allocator.dealloc(ptr.as_ptr()) };
        }
    }
    assert!(allocator.free_bytes() > 0);

    let mut reclaimed = Vec::new();
    for _ in 0..1024usize {
        let ptr = allocator.alloc(16, 16).unwrap();
        reclaimed.push(ptr);
    }
    for &ptr in &reclaimed {
        // SAFETY: each pointer is a live allocation.
        unsafe { allocator.dealloc(ptr.as_ptr()) };
    }
    for (index, &(ptr, size)) in blocks.iter().enumerate() {
        if index % 2 == 1 {
            // SAFETY: odd entries are still live allocations.
            unsafe { check(ptr, size, index) };
        }
    }
    for (index, &(ptr, _)) in blocks.iter().enumerate() {
        if index % 2 == 1 {
            // SAFETY: each odd entry is freed exactly once.
            unsafe { allocator.dealloc(ptr.as_ptr()) };
        }
    }
    assert_eq!(allocator.free_bytes(), allocator.arena_len());
}

#[test]
fn randomized_alloc_free_stress_preserves_payloads_and_coalesces() {
    let mut allocator = allocator(1024 * 1024);
    let mut live: Vec<Option<(NonNull<u8>, usize, usize)>> = Vec::new();
    let mut seed = 0x243f_6a88_85a3_08d3u64;
    for step in 0..20_000usize {
        seed = seed
            .wrapping_mul(6_364_136_223_846_793_005)
            .wrapping_add(1_442_695_040_888_963_407);
        let choice = (seed >> 33) as usize % 10;
        if choice < 6 || live.is_empty() {
            let size = (seed as usize % 2048) + 1;
            let align = 1usize << ((seed >> 20) as usize % 13);
            if let Some(ptr) = allocator.alloc(size, align) {
                assert_eq!(ptr.as_ptr() as usize % align, 0);
                // SAFETY: `ptr` is a live allocation of `size` bytes.
                unsafe { fill(ptr, size, step) };
                live.push(Some((ptr, size, step)));
            }
        } else {
            let index = (seed as usize >> 8) % live.len();
            if let Some((ptr, size, fill_index)) = live[index].take() {
                // SAFETY: the slot is live until this dealloc.
                unsafe { check(ptr, size, fill_index) };
                // SAFETY: `ptr` is live and freed exactly once.
                unsafe { allocator.dealloc(ptr.as_ptr()) };
            }
        }
    }
    for (ptr, size, fill_index) in live.into_iter().flatten() {
        // SAFETY: every remaining slot is a live allocation.
        unsafe { check(ptr, size, fill_index) };
        // SAFETY: `ptr` is live and freed exactly once.
        unsafe { allocator.dealloc(ptr.as_ptr()) };
    }
    assert_eq!(allocator.free_bytes(), allocator.arena_len());
    assert_eq!(allocator.largest_free(), allocator.arena_len());
}

#[test]
fn rejects_zero_size_invalid_alignment_and_huge_requests() {
    let mut uninitialized = FreeListAllocator::empty();
    assert!(uninitialized.alloc(1, 1).is_none());

    let mut allocator = allocator(4096);
    assert!(allocator.alloc(0, 1).is_none());
    assert!(allocator.alloc(1, 0).is_none());
    assert!(allocator.alloc(1, 3).is_none());
    assert!(allocator.alloc(usize::MAX, 16).is_none());
    assert!(allocator.alloc(1, 1 << 62).is_none());
    assert_eq!(allocator.free_bytes(), 4096);
}

#[test]
fn exact_fit_and_rounded_tail_are_checked() {
    let mut allocator = allocator(1000);
    assert_eq!(allocator.arena_len(), 992);
    let exact = allocator.alloc(960, 16).unwrap();
    assert!(allocator.alloc(1, 16).is_none());
    // SAFETY: `exact` is a live allocation.
    unsafe { allocator.dealloc(exact.as_ptr()) };
    assert_eq!(allocator.free_bytes(), 992);
    // 32-byte header + 961 bytes rounds to 1008, past the 992-byte arena.
    assert!(allocator.alloc(961, 16).is_none());
}

#[test]
fn validates_arena_before_initializing() {
    let mut allocator = FreeListAllocator::empty();

    let empty = Box::leak(Vec::<u8>::new().into_boxed_slice());
    assert_eq!(unsafe { allocator.init(empty) }, Err(InitError::Empty));

    let raw = leak_arena(1024 + ARENA_ALIGN);
    let (_, misaligned) = raw.split_at_mut(1);
    assert_eq!(
        unsafe { allocator.init(misaligned) },
        Err(InitError::Misaligned)
    );

    let small = leak_arena(32);
    assert_eq!(unsafe { allocator.init(small) }, Err(InitError::TooSmall));
    assert!(!allocator.is_initialized());

    let good = leak_arena(1000);
    assert!(unsafe { allocator.init(good) }.is_ok());
    assert_eq!(allocator.arena_len(), 992);
    assert_eq!(
        unsafe { allocator.init(leak_arena(1024)) },
        Err(InitError::AlreadyInitialized)
    );
}

#[test]
fn ignores_null_out_of_arena_and_double_free() {
    let mut allocator = allocator(4096);
    let ptr = allocator.alloc(64, 16).unwrap();

    // SAFETY: null and unrelated pointers are explicitly rejected.
    unsafe { allocator.dealloc(core::ptr::null_mut()) };
    let outside = Box::leak(Box::new(0u8)) as *mut u8;
    // SAFETY: `outside` does not belong to the allocator; dealloc must ignore it.
    unsafe { allocator.dealloc(outside) };

    // SAFETY: `ptr` is a live allocation.
    unsafe { allocator.dealloc(ptr.as_ptr()) };
    let free_after_first = allocator.free_bytes();
    // SAFETY: the second release is a double free and must be ignored.
    unsafe { allocator.dealloc(ptr.as_ptr()) };
    assert_eq!(allocator.free_bytes(), free_after_first);

    // The free list must still be usable after the rejected release.
    let next = allocator.alloc(128, 16).unwrap();
    // SAFETY: `next` is a live allocation.
    unsafe { fill(next, 128, 9) };
    // SAFETY: `next` is a live allocation.
    unsafe { check(next, 128, 9) };
    // SAFETY: `next` is freed exactly once.
    unsafe { allocator.dealloc(next.as_ptr()) };
    assert_eq!(allocator.free_bytes(), 4096);
}
