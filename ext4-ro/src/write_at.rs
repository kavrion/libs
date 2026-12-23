// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 X Linux contributors
//
//! In-place regular-file writes by inode and byte range.
//!
//! The adapter writes user buffers into the blocks that already back the
//! touched range (or allocates only the missing blocks for holes and
//! extension) instead of reading and rewriting the whole file. Full aligned
//! blocks inside one extent are forwarded in one device request, while partial
//! edge blocks are read-modify-written with a zero base for newly allocated or
//! post-EOF blocks. The extent/legacy map is rebuilt only when blocks are
//! allocated or the file size changes.

use alloc::vec::Vec;

use crate::device::zeroed_vec;
use crate::extent::{self, ExtentRun};
use crate::{Error, Ext4, Inode, WritableBlockDevice, WriteError};

/// Return the physical block backing `logical`, if any.
fn physical_of(runs: &[ExtentRun], logical: u64) -> Option<u64> {
    let mut low = 0usize;
    let mut high = runs.len();
    while low < high {
        let middle = low + (high - low) / 2;
        let run = runs.get(middle)?;
        if u64::from(run.logical) <= logical {
            low = middle + 1;
        } else {
            high = middle;
        }
    }
    let run = runs.get(low.checked_sub(1)?)?;
    let start = u64::from(run.logical);
    let end = run.logical_end()?;
    if logical >= start && logical < end {
        run.physical.checked_add(logical - start)
    } else {
        None
    }
}

/// Return the run covering `logical`.
fn covering_run(runs: &[ExtentRun], logical: u64) -> Option<ExtentRun> {
    let mut low = 0usize;
    let mut high = runs.len();
    while low < high {
        let middle = low + (high - low) / 2;
        let run = runs.get(middle)?;
        if u64::from(run.logical) <= logical {
            low = middle + 1;
        } else {
            high = middle;
        }
    }
    let run = *runs.get(low.checked_sub(1)?)?;
    let end = run.logical_end()?;
    (logical >= u64::from(run.logical) && logical < end).then_some(run)
}

impl<D: WritableBlockDevice> Ext4<D> {
    /// Write `data` at `offset` inside an existing regular file.
    ///
    /// Only the touched blocks are read or written. Blocks missing in the
    /// extent/legacy map inside the write range are allocated; writes beyond
    /// the old EOF extend the inode and leave any untouched gap as a sparse
    /// hole. Returns the updated inode.
    pub fn write_file_at(
        &mut self,
        ino: u32,
        offset: u64,
        data: &[u8],
        time: u32,
    ) -> Result<Inode, WriteError> {
        self.ensure_write_supported()?;
        let inode = self.inode(ino)?;
        if !inode.is_regular() {
            return Err(Error::NotAFile.into());
        }
        if data.is_empty() {
            return Ok(inode);
        }
        let block_size = u64::from(self.block_size);
        if block_size == 0 {
            return Err(Error::InvalidSuperblock.into());
        }
        let end = offset
            .checked_add(u64::try_from(data.len()).map_err(|_| WriteError::FileTooLarge)?)
            .ok_or(WriteError::FileTooLarge)?;
        if end > i64::MAX as u64 {
            return Err(WriteError::FileTooLarge);
        }
        let first_logical = offset / block_size;
        let last_logical = (end - 1) / block_size;
        if last_logical > u64::from(u32::MAX) {
            return Err(WriteError::FileTooLarge);
        }
        let old_size = inode.size;
        let layout = self.read_file_layout(&inode)?;

        // Allocate the missing logical blocks in the touched range, grouping
        // adjacent holes into a single allocator request.
        let mut new_runs: Vec<ExtentRun> = Vec::new();
        let mut hint = if offset >= old_size {
            layout
                .runs
                .last()
                .and_then(|last| last.physical.checked_add(u64::from(last.count())))
        } else {
            None
        };
        let mut logical = first_logical;
        while logical <= last_logical {
            if physical_of(&layout.runs, logical).is_some() {
                logical += 1;
                continue;
            }
            let start = logical;
            while logical <= last_logical && physical_of(&layout.runs, logical).is_none() {
                logical += 1;
            }
            let count = u32::try_from(logical - start).map_err(|_| WriteError::FileTooLarge)?;
            let start_u32 = u32::try_from(start).map_err(|_| WriteError::FileTooLarge)?;
            let allow_reservation = offset == old_size && old_size >= 1024 * 1024 && count <= 64;
            match self.allocate_data_runs_append(ino, start_u32, count, allow_reservation, hint) {
                Ok(runs) => {
                    if let Some(last) = runs.last() {
                        hint = last.physical.checked_add(u64::from(last.count()));
                    }
                    new_runs.extend(runs);
                }
                Err(error) => {
                    self.free_runs_quiet(&new_runs);
                    return Err(error);
                }
            }
        }

        let mut combined = layout.runs.clone();
        combined.extend(new_runs.iter().copied());
        if let Err(error) = extent::normalize_runs(&mut combined) {
            self.free_runs_quiet(&new_runs);
            return Err(error.into());
        }
        if end > old_size && old_size % block_size != 0 {
            self.zero_partial_eof_tail(&combined, old_size)?;
        }
        if let Err(error) = self.write_range_blocks(&combined, &layout.runs, offset, data, old_size)
        {
            self.free_runs_quiet(&new_runs);
            return Err(error);
        }

        let new_size = old_size.max(end);
        let updated = if !new_runs.is_empty() || new_size != old_size {
            let updated =
                match self.commit_new_layout(ino, &combined, layout.extents, new_size, time) {
                    Ok(updated) => updated,
                    Err(error) => {
                        self.free_runs_quiet(&new_runs);
                        return Err(error);
                    }
                };
            for block in &layout.metadata {
                let _ = self.free_block(*block);
            }
            updated
        } else {
            self.update_inode(ino, |inode| {
                inode.ctime = time;
                inode.mtime = time;
                Ok(())
            })
            .map_err(WriteError::from)?
        };
        self.flush()?;
        Ok(updated)
    }

    /// Zero the stale tail of the partial block at the old EOF before the
    /// file grows past it, matching ext4 extension semantics.
    fn zero_partial_eof_tail(
        &mut self,
        runs: &[ExtentRun],
        old_size: u64,
    ) -> Result<(), WriteError> {
        let block_size = u64::from(self.block_size);
        let logical = old_size / block_size;
        let Some(physical) = physical_of(runs, logical) else {
            return Ok(());
        };
        let within = usize::try_from(old_size % block_size).map_err(|_| Error::Corrupted)?;
        let mut block = self.read_block_vec(physical)?;
        let tail = block.get_mut(within..).ok_or(Error::Corrupted)?;
        tail.fill(0);
        self.write_fs_block(physical, &block)?;
        Ok(())
    }

    fn write_range_blocks(
        &mut self,
        runs: &[ExtentRun],
        old_runs: &[ExtentRun],
        offset: u64,
        data: &[u8],
        old_size: u64,
    ) -> Result<(), WriteError> {
        let block_size = u64::from(self.block_size);
        let end = offset
            .checked_add(u64::try_from(data.len()).map_err(|_| WriteError::FileTooLarge)?)
            .ok_or(WriteError::FileTooLarge)?;
        let first_logical = offset / block_size;
        let end_block_exclusive = end.div_ceil(block_size);
        let last_logical = end_block_exclusive - 1;
        let first_full = if offset % block_size == 0 {
            first_logical
        } else {
            first_logical
                .checked_add(1)
                .ok_or(WriteError::FileTooLarge)?
        };
        let end_full_exclusive = end / block_size;

        if first_full < end_full_exclusive {
            self.write_full_blocks(runs, first_full, end_full_exclusive, offset, data)?;
        }
        if first_logical < first_full || first_logical >= end_full_exclusive {
            self.write_partial_block(runs, old_runs, first_logical, offset, end, data, old_size)?;
        }
        if last_logical != first_logical
            && (last_logical < first_full || last_logical >= end_full_exclusive)
        {
            self.write_partial_block(runs, old_runs, last_logical, offset, end, data, old_size)?;
        }
        Ok(())
    }

    fn write_full_blocks(
        &mut self,
        runs: &[ExtentRun],
        first: u64,
        end_exclusive: u64,
        offset: u64,
        data: &[u8],
    ) -> Result<(), WriteError> {
        let block_size = u64::from(self.block_size);
        let mut cursor = first;
        while cursor < end_exclusive {
            let run = covering_run(runs, cursor).ok_or(Error::Corrupted)?;
            let run_end = run
                .logical_end()
                .ok_or(Error::Corrupted)?
                .min(end_exclusive);
            let count = run_end - cursor;
            let physical = run
                .physical
                .checked_add(cursor - u64::from(run.logical))
                .ok_or(Error::OutOfBounds)?;
            let data_start = cursor
                .checked_mul(block_size)
                .and_then(|value| value.checked_sub(offset))
                .ok_or(Error::Corrupted)?;
            let length = count
                .checked_mul(block_size)
                .ok_or(WriteError::FileTooLarge)?;
            let start = usize::try_from(data_start).map_err(|_| WriteError::FileTooLarge)?;
            let end = start
                .checked_add(usize::try_from(length).map_err(|_| WriteError::FileTooLarge)?)
                .ok_or(WriteError::FileTooLarge)?;
            let slice = data.get(start..end).ok_or(Error::Corrupted)?;
            self.write_fs_blocks(physical, slice)?;
            cursor = run_end;
        }
        Ok(())
    }

    #[allow(clippy::too_many_arguments)]
    fn write_partial_block(
        &mut self,
        runs: &[ExtentRun],
        old_runs: &[ExtentRun],
        logical: u64,
        offset: u64,
        end: u64,
        data: &[u8],
        old_size: u64,
    ) -> Result<(), WriteError> {
        let block_size = u64::from(self.block_size);
        let block_start = logical.checked_mul(block_size).ok_or(Error::OutOfBounds)?;
        let block_end = block_start
            .checked_add(block_size)
            .ok_or(Error::OutOfBounds)?;
        let data_start = offset.max(block_start);
        let data_end = end.min(block_end);
        if data_start >= data_end {
            return Ok(());
        }
        let dst_offset =
            usize::try_from(data_start - block_start).map_err(|_| WriteError::FileTooLarge)?;
        let src_offset =
            usize::try_from(data_start - offset).map_err(|_| WriteError::FileTooLarge)?;
        let length =
            usize::try_from(data_end - data_start).map_err(|_| WriteError::FileTooLarge)?;
        let physical = physical_of(runs, logical).ok_or(Error::Corrupted)?;
        let present = physical_of(old_runs, logical).is_some();
        let mut block = if present && block_start < old_size {
            let mut block = self.read_block_vec(physical)?;
            if old_size < block_end && data_start > old_size {
                let zero_start =
                    usize::try_from(old_size - block_start).map_err(|_| Error::Corrupted)?;
                if zero_start < dst_offset {
                    if let Some(gap) = block.get_mut(zero_start..dst_offset) {
                        gap.fill(0);
                    }
                }
            }
            block
        } else {
            zeroed_vec(self.block_size as usize)?
        };
        let source = data
            .get(src_offset..src_offset + length)
            .ok_or(Error::Corrupted)?;
        let destination = block
            .get_mut(dst_offset..dst_offset + length)
            .ok_or(Error::Corrupted)?;
        destination.copy_from_slice(source);
        self.write_fs_block(physical, &block)?;
        Ok(())
    }
}
