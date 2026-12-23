// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 X Linux contributors
//
//! Block and inode bitmap allocation with group/superblock accounting.
//!
//! Groups flagged `BLOCK_UNINIT` or `INODE_UNINIT` are skipped: their
//! bitmaps are not initialized on disk and phase 1 does not rebuild them.

use crate::metadata::{group_block_count, group_first_block};
use crate::{Error, Ext4, INCOMPAT_MMP, WritableBlockDevice, WriteError};

/// `bg_flags`: inode bitmap is uninitialized (`uninit_bg`).
pub const BG_INODE_UNINIT: u16 = 0x0001;
/// `bg_flags`: block bitmap is uninitialized (`uninit_bg`).
pub const BG_BLOCK_UNINIT: u16 = 0x0002;
/// `bg_flags`: inode table has been zeroed.
pub const BG_INODE_ZEROED: u16 = 0x0004;

/// Test one little-endian bitmap bit.
pub(crate) fn bit_get(bitmap: &[u8], bit: u64) -> bool {
    let index = match usize::try_from(bit / 8) {
        Ok(index) => index,
        Err(_) => return false,
    };
    match bitmap.get(index) {
        Some(byte) => byte & (1 << (bit % 8)) != 0,
        None => false,
    }
}

fn bit_put(bitmap: &mut [u8], bit: u64, allocated: bool) -> Result<(), Error> {
    let index = usize::try_from(bit / 8).map_err(|_| Error::OutOfBounds)?;
    let mask = 1u8 << (bit % 8);
    let byte = bitmap.get_mut(index).ok_or(Error::OutOfBounds)?;
    if allocated {
        *byte |= mask;
    } else {
        *byte &= !mask;
    }
    Ok(())
}

/// Load eight bitmap bytes at `bit / 8` as a little-endian word.
fn word_at(bitmap: &[u8], bit: u64) -> Option<u64> {
    let byte = usize::try_from(bit / 8).ok()?;
    let slice = bitmap.get(byte..byte.checked_add(8)?)?;
    let mut raw = [0u8; 8];
    raw.copy_from_slice(slice);
    Some(u64::from_le_bytes(raw))
}

/// Find the first run of `count` consecutive zero bits in `[start, end)`.
///
/// Scans aligned 64-bit words with trailing-zero/one counts instead of one
/// bit at a time; first-fit results are identical but large ext4 volumes no
/// longer turn sequential 4 KiB allocations into billions of bit tests.
pub(crate) fn find_run(bitmap: &[u8], start: u64, end: u64, count: u32) -> Option<u64> {
    if count == 0 || start >= end {
        return None;
    }
    let count = u64::from(count);
    if count > end - start {
        return None;
    }
    let mut bit = start;
    let mut run_len = 0u64;
    let mut run_start = start;

    while bit < end && bit % 64 != 0 {
        if bit_get(bitmap, bit) {
            run_len = 0;
        } else {
            if run_len == 0 {
                run_start = bit;
            }
            run_len += 1;
            if run_len >= count {
                return Some(run_start);
            }
        }
        bit += 1;
    }

    while bit + 64 <= end {
        let Some(word) = word_at(bitmap, bit) else {
            break;
        };
        if word == u64::MAX {
            run_len = 0;
            bit += 64;
            continue;
        }
        if word == 0 {
            if run_len == 0 {
                run_start = bit;
            }
            run_len += 64;
            if run_len >= count {
                return Some(run_start);
            }
            bit += 64;
            continue;
        }
        let mut pos = 0u64;
        while pos < 64 {
            let shifted = (!word) >> pos;
            if shifted == 0 {
                run_len = 0;
                break;
            }
            let ones = u64::from(shifted.trailing_zeros());
            if ones > 0 {
                run_len = 0;
                pos += ones;
                if pos >= 64 {
                    break;
                }
            }
            if run_len == 0 {
                run_start = bit + pos;
            }
            let remaining = 64 - pos;
            let zeros = (word >> pos).trailing_zeros() as u64;
            let zeros = zeros.min(remaining);
            run_len += zeros;
            if run_len >= count {
                return Some(run_start);
            }
            pos += zeros;
        }
        bit += 64;
    }

    while bit < end {
        if bit_get(bitmap, bit) {
            run_len = 0;
        } else {
            if run_len == 0 {
                run_start = bit;
            }
            run_len += 1;
            if run_len >= count {
                return Some(run_start);
            }
        }
        bit += 1;
    }
    None
}

/// Number of consecutive zero bits at the end of `[0, end)`.
pub(crate) fn trailing_zeroes(bitmap: &[u8], end: u64) -> u32 {
    let mut count = 0u64;
    let mut remaining = end;
    while remaining >= 8 && remaining % 8 == 0 {
        let Some(byte) = bitmap.get((remaining / 8 - 1) as usize).copied() else {
            break;
        };
        if byte == 0 {
            count += 8;
            remaining -= 8;
        } else {
            count += u64::from(byte.leading_zeros());
            return u32::try_from(count).unwrap_or(u32::MAX);
        }
    }
    while count < end && !bit_get(bitmap, end - 1 - count) {
        count += 1;
    }
    u32::try_from(count).unwrap_or(u32::MAX)
}

impl<D: WritableBlockDevice> Ext4<D> {
    pub(crate) fn ensure_write_supported(&self) -> Result<(), WriteError> {
        if self.superblock.feature_incompat & INCOMPAT_MMP != 0 {
            // Writing without the multi-mount-protection handshake would be
            // unsafe, and phase 1 does not implement it.
            return Err(Error::UnsupportedFeature.into());
        }
        Ok(())
    }

    /// Allocate one block and return its filesystem block number.
    pub fn allocate_block(&mut self) -> Result<u64, WriteError> {
        self.allocate_blocks(1)
    }

    /// Allocate `count` consecutive blocks inside one block group.
    ///
    /// Groups are scanned in order; uninitialized bitmaps are skipped. The
    /// returned number is the first block of the run. Free counters in the
    /// group descriptor and the superblock are updated with checked
    /// arithmetic before the bitmap is written.
    pub fn allocate_blocks(&mut self, count: u32) -> Result<u64, WriteError> {
        self.ensure_write_supported()?;
        if count == 0 {
            return Err(Error::InvalidArgument.into());
        }
        if self.superblock.free_blocks_count() < u64::from(count) {
            return Err(WriteError::NoSpace);
        }
        for group in 0..self.group_count {
            let desc = self.group(group)?;
            if desc.flags & BG_BLOCK_UNINIT != 0 || desc.free_blocks < count {
                continue;
            }
            let valid = group_block_count(&self.superblock, group)?;
            if valid < count {
                continue;
            }
            let mut bitmap = self.read_block_vec(desc.block_bitmap)?;
            let Some(bit) = find_run(&bitmap, 0, u64::from(valid), count) else {
                continue;
            };
            let end = bit
                .checked_add(u64::from(count))
                .ok_or(Error::OutOfBounds)?;
            for index in bit..end {
                bit_put(&mut bitmap, index, true)?;
            }
            let first = group_first_block(&self.superblock, group)?
                .checked_add(bit)
                .ok_or(Error::OutOfBounds)?;
            let group_free = desc
                .free_blocks
                .checked_sub(count)
                .ok_or(Error::Corrupted)?;
            self.groups[group as usize].free_blocks = group_free;
            let total = self
                .superblock
                .free_blocks_count()
                .checked_sub(u64::from(count))
                .ok_or(Error::Corrupted)?;
            self.superblock.set_free_blocks_count(total)?;
            self.write_block_bitmap(group, &bitmap)?;
            return Ok(first);
        }
        Err(WriteError::NoSpace)
    }

    /// Allocate `count` blocks preferring the free run at or after `hint`.
    pub fn allocate_blocks_near(
        &mut self,
        hint: Option<u64>,
        count: u32,
    ) -> Result<u64, WriteError> {
        self.ensure_write_supported()?;
        if count == 0 {
            return Err(Error::InvalidArgument.into());
        }
        if self.superblock.free_blocks_count() < u64::from(count) {
            return Err(WriteError::NoSpace);
        }
        if let Some(hint) = hint {
            let first_data = u64::from(self.superblock.first_data_block);
            let per_group = u64::from(self.superblock.blocks_per_group);
            if per_group != 0 && hint >= first_data {
                let relative = hint - first_data;
                let start_group = u32::try_from(relative / per_group).unwrap_or(u32::MAX);
                let start_bit = relative % per_group;
                if start_group < self.group_count {
                    if let Some(first) =
                        self.allocate_in_group_from(start_group, start_bit, count)?
                    {
                        return Ok(first);
                    }
                    for group in (start_group + 1)..self.group_count {
                        if let Some(first) = self.allocate_in_group_from(group, 0, count)? {
                            return Ok(first);
                        }
                    }
                    for group in 0..start_group {
                        if let Some(first) = self.allocate_in_group_from(group, 0, count)? {
                            return Ok(first);
                        }
                    }
                }
            }
        }
        self.allocate_blocks(count)
    }

    fn allocate_in_group_from(
        &mut self,
        group: u32,
        start_bit: u64,
        count: u32,
    ) -> Result<Option<u64>, WriteError> {
        let desc = self.group(group)?;
        if desc.flags & BG_BLOCK_UNINIT != 0 || desc.free_blocks < count {
            return Ok(None);
        }
        let valid = u64::from(group_block_count(&self.superblock, group)?);
        if start_bit >= valid {
            return Ok(None);
        }
        let mut bitmap = self.read_block_vec(desc.block_bitmap)?;
        let Some(bit) = find_run(&bitmap, start_bit, valid, count) else {
            return Ok(None);
        };
        let end = bit
            .checked_add(u64::from(count))
            .ok_or(Error::OutOfBounds)?;
        for index in bit..end {
            bit_put(&mut bitmap, index, true)?;
        }
        let first = group_first_block(&self.superblock, group)?
            .checked_add(bit)
            .ok_or(Error::OutOfBounds)?;
        let group_free = desc
            .free_blocks
            .checked_sub(count)
            .ok_or(Error::Corrupted)?;
        self.groups[group as usize].free_blocks = group_free;
        let total = self
            .superblock
            .free_blocks_count()
            .checked_sub(u64::from(count))
            .ok_or(Error::Corrupted)?;
        self.superblock.set_free_blocks_count(total)?;
        self.write_block_bitmap(group, &bitmap)?;
        Ok(Some(first))
    }

    /// Free one previously allocated block.
    pub fn free_block(&mut self, block: u64) -> Result<(), WriteError> {
        self.free_blocks(block, 1)
    }

    /// Free `count` consecutive blocks allocated by [`Self::allocate_blocks`].
    ///
    /// Runs that cross a block-group boundary are rejected. Every block must
    /// be marked allocated in the bitmap; otherwise the metadata is reported
    /// as corrupted.
    pub fn free_blocks(&mut self, first: u64, count: u32) -> Result<(), WriteError> {
        self.ensure_write_supported()?;
        if count == 0 {
            return Err(Error::InvalidArgument.into());
        }
        let first_data = u64::from(self.superblock.first_data_block);
        if first < first_data {
            return Err(Error::OutOfBounds.into());
        }
        let per_group = u64::from(self.superblock.blocks_per_group);
        if per_group == 0 {
            return Err(Error::InvalidSuperblock.into());
        }
        let relative = first - first_data;
        let group = u32::try_from(relative / per_group).map_err(|_| Error::OutOfBounds)?;
        if group >= self.group_count {
            return Err(Error::OutOfBounds.into());
        }
        let bit = relative % per_group;
        let valid = u64::from(group_block_count(&self.superblock, group)?);
        let end = bit
            .checked_add(u64::from(count))
            .ok_or(Error::OutOfBounds)?;
        if end > valid {
            return Err(Error::OutOfBounds.into());
        }
        let desc = self.group(group)?;
        if desc.flags & BG_BLOCK_UNINIT != 0 {
            return Err(Error::UnsupportedFeature.into());
        }
        let mut bitmap = self.read_block_vec(desc.block_bitmap)?;
        for index in bit..end {
            if !bit_get(&bitmap, index) {
                return Err(Error::Corrupted.into());
            }
        }
        for index in bit..end {
            bit_put(&mut bitmap, index, false)?;
        }
        let group_free = desc
            .free_blocks
            .checked_add(count)
            .filter(|value| u64::from(*value) <= valid)
            .ok_or(Error::Corrupted)?;
        self.groups[group as usize].free_blocks = group_free;
        let total = self
            .superblock
            .free_blocks_count()
            .checked_add(u64::from(count))
            .filter(|total| *total <= self.superblock.blocks_count())
            .ok_or(Error::Corrupted)?;
        self.superblock.set_free_blocks_count(total)?;
        self.write_block_bitmap(group, &bitmap)?;
        Ok(())
    }

    /// Allocate one inode number, skipping reserved inodes.
    ///
    /// The bitmap bit and free counters are updated, but the inode table
    /// entry is not initialized: callers must write it (or call
    /// [`Self::free_inode`]). `Ext4::create_file` does this internally.
    pub fn allocate_inode(&mut self) -> Result<u32, WriteError> {
        self.ensure_write_supported()?;
        if self.superblock.free_inodes_count == 0 {
            return Err(WriteError::NoSpace);
        }
        let first_ino = u64::from(self.superblock.first_ino.max(11));
        let inodes_count = u64::from(self.superblock.inodes_count);
        let per_group = u64::from(self.superblock.inodes_per_group);
        if per_group == 0 || first_ino == 0 {
            return Err(Error::InvalidSuperblock.into());
        }
        for group in 0..self.group_count {
            let desc = self.group(group)?;
            if desc.flags & BG_INODE_UNINIT != 0 || desc.free_inodes == 0 {
                continue;
            }
            let group_base = u64::from(group)
                .checked_mul(per_group)
                .ok_or(Error::OutOfBounds)?;
            if group_base >= inodes_count {
                continue;
            }
            let valid = (inodes_count - group_base).min(per_group);
            // Bit `b` maps to ino `group_base + b + 1`; keep reserved inodes
            // below `s_first_ino` out of reach in every group.
            let start = first_ino
                .saturating_sub(group_base.saturating_add(1))
                .min(valid);
            if start >= valid {
                continue;
            }
            let mut bitmap = self.read_block_vec(desc.inode_bitmap)?;
            let Some(bit) = find_run(&bitmap, start, valid, 1) else {
                continue;
            };
            bit_put(&mut bitmap, bit, true)?;
            let ino = group_base
                .checked_add(bit)
                .and_then(|value| value.checked_add(1))
                .ok_or(Error::OutOfBounds)?;
            if ino > inodes_count {
                return Err(Error::Corrupted.into());
            }
            let ino = u32::try_from(ino).map_err(|_| Error::OutOfBounds)?;
            let group_free = desc.free_inodes.checked_sub(1).ok_or(Error::Corrupted)?;
            self.groups[group as usize].free_inodes = group_free;
            self.groups[group as usize].itable_unused = trailing_zeroes(&bitmap, valid);
            let total = self
                .superblock
                .free_inodes_count
                .checked_sub(1)
                .ok_or(Error::Corrupted)?;
            self.superblock.set_free_inodes_count(total);
            self.write_inode_bitmap(group, &bitmap)?;
            return Ok(ino);
        }
        Err(WriteError::NoSpace)
    }

    /// Free an inode number and clear its on-disk table entry.
    pub fn free_inode(&mut self, ino: u32) -> Result<(), WriteError> {
        self.ensure_write_supported()?;
        let _ = self.release_append_reservation(ino);
        let first_ino = self.superblock.first_ino.max(11);
        if ino < first_ino || ino > self.superblock.inodes_count {
            return Err(Error::InvalidInode.into());
        }
        let per_group = self.superblock.inodes_per_group;
        if per_group == 0 {
            return Err(Error::InvalidSuperblock.into());
        }
        let group = (ino - 1) / per_group;
        let index = u64::from((ino - 1) % per_group);
        if group >= self.group_count {
            return Err(Error::InvalidInode.into());
        }
        let desc = self.group(group)?;
        if desc.flags & BG_INODE_UNINIT != 0 {
            return Err(Error::UnsupportedFeature.into());
        }
        let mut bitmap = self.read_block_vec(desc.inode_bitmap)?;
        if !bit_get(&bitmap, index) {
            return Err(Error::Corrupted.into());
        }
        let inodes_count = u64::from(self.superblock.inodes_count);
        let group_base = u64::from(group)
            .checked_mul(u64::from(per_group))
            .ok_or(Error::OutOfBounds)?;
        let valid = (inodes_count - group_base).min(u64::from(per_group));

        let inode_size = self.superblock.inode_size() as usize;
        let previous_generation = self
            .read_inode_raw(ino)
            .map(|raw| crate::le_u32(&raw, 100).unwrap_or(0))
            .unwrap_or(0);
        let mut raw = crate::device::zeroed_vec(inode_size)?;
        // e2fsck interprets small `i_dtime` values as stale orphan-list
        // pointers ("low dtime"), so deleted inodes use the largest value.
        crate::put_u32(&mut raw, 20, u32::MAX)?;
        crate::put_u32(&mut raw, 100, previous_generation)?;
        if raw.len() > 128 {
            crate::put_u16(&mut raw, 128, self.new_extra_isize())?;
        }
        self.write_inode_raw(ino, &mut raw)?;

        bit_put(&mut bitmap, index, false)?;
        let group_free = desc
            .free_inodes
            .checked_add(1)
            .filter(|value| *value <= self.superblock.inodes_per_group)
            .ok_or(Error::Corrupted)?;
        self.groups[group as usize].free_inodes = group_free;
        self.groups[group as usize].itable_unused = trailing_zeroes(&bitmap, valid);
        let total = self
            .superblock
            .free_inodes_count
            .checked_add(1)
            .filter(|total| *total <= self.superblock.inodes_count)
            .ok_or(Error::Corrupted)?;
        self.superblock.set_free_inodes_count(total);
        self.write_inode_bitmap(group, &bitmap)?;
        Ok(())
    }
}
