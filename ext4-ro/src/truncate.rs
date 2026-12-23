// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 X Linux contributors
//
//! `truncate`/`set_len`: grow or shrink regular files.
//!
//! Shrinking drops runs past the new length, frees partially covered tail
//! blocks and rebuilds the extent tree (or legacy direct/single-indirect map)
//! before releasing the old metadata. Growing allocates and zeroes the new
//! blocks, zeroes the tail of a partially filled last block and appends the new
//! runs. Files with double/triple indirect maps, extent trees deeper than one
//! level or unwritten extents are rejected with a typed error.

use alloc::vec::Vec;

use crate::extent::{self, ExtentRun};
use crate::{Error, Ext4, Inode, WritableBlockDevice, WriteError};

impl<D: WritableBlockDevice> Ext4<D> {
    /// Change the length of a regular file by path, following a final symlink.
    pub fn truncate(&mut self, path: &str, size: u64, time: u32) -> Result<Inode, WriteError> {
        let inode = self.resolve_path(path, true)?;
        if !inode.is_regular() {
            return Err(Error::NotAFile.into());
        }
        self.resize_inode(&inode, size, time)
    }

    /// Change the length of a regular file by inode number.
    pub fn set_len(&mut self, ino: u32, size: u64, time: u32) -> Result<Inode, WriteError> {
        self.ensure_write_supported()?;
        self.release_append_reservation(ino)?;
        let inode = self.inode(ino)?;
        if !inode.is_regular() {
            return Err(Error::NotAFile.into());
        }
        self.resize_inode(&inode, size, time)
    }

    fn resize_inode(
        &mut self,
        inode: &Inode,
        new_size: u64,
        time: u32,
    ) -> Result<Inode, WriteError> {
        self.ensure_write_supported()?;
        let block_size = u64::from(self.block_size);
        if block_size == 0 {
            return Err(Error::InvalidSuperblock.into());
        }
        let new_blocks = new_size.div_ceil(block_size);
        if new_blocks > u64::from(u32::MAX) {
            return Err(WriteError::FileTooLarge);
        }
        if new_size == inode.size {
            let updated = self
                .update_inode(inode.ino, |inode| {
                    inode.ctime = time;
                    inode.mtime = time;
                    Ok(())
                })
                .map_err(WriteError::from)?;
            self.flush()?;
            return Ok(updated);
        }
        let layout = self.read_file_layout(inode)?;
        if new_size < inode.size {
            self.shrink(inode, layout, new_size, new_blocks as u32, time)
        } else {
            self.grow(inode, layout, new_size, new_blocks as u32, time)
        }
    }

    fn shrink(
        &mut self,
        inode: &Inode,
        layout: crate::layout::FileLayout,
        new_size: u64,
        new_blocks: u32,
        time: u32,
    ) -> Result<Inode, WriteError> {
        let keep_end = u64::from(new_blocks);
        let mut kept: Vec<ExtentRun> = Vec::new();
        let mut removed: Vec<ExtentRun> = Vec::new();
        for run in &layout.runs {
            let start = u64::from(run.logical);
            let end = run.logical_end().ok_or(Error::Corrupted)?;
            if start >= keep_end {
                removed.push(*run);
                continue;
            }
            if end <= keep_end {
                kept.push(*run);
                continue;
            }
            let keep = u32::try_from(keep_end - start).map_err(|_| Error::Corrupted)?;
            let keep = u16::try_from(keep).map_err(|_| Error::Corrupted)?;
            let drop = run
                .count()
                .checked_sub(u32::from(keep))
                .ok_or(Error::Corrupted)?;
            kept.push(ExtentRun {
                logical: run.logical,
                physical: run.physical,
                len: keep,
            });
            removed.push(ExtentRun {
                logical: run
                    .logical
                    .checked_add(u32::from(keep))
                    .ok_or(Error::OutOfBounds)?,
                physical: run
                    .physical
                    .checked_add(u64::from(keep))
                    .ok_or(Error::OutOfBounds)?,
                len: u16::try_from(drop).map_err(|_| Error::Corrupted)?,
            });
        }
        let updated = self.commit_new_layout(inode.ino, &kept, layout.extents, new_size, time)?;
        for block in &layout.metadata {
            self.free_block(*block)?;
        }
        for run in &removed {
            self.free_run(run.physical, run.count())?;
        }
        self.flush()?;
        Ok(updated)
    }

    fn grow(
        &mut self,
        inode: &Inode,
        layout: crate::layout::FileLayout,
        new_size: u64,
        new_blocks: u32,
        time: u32,
    ) -> Result<Inode, WriteError> {
        let block_size = u64::from(self.block_size);
        let old_size = inode.size;
        let partial = old_size % block_size;
        let last_logical =
            u32::try_from(old_size / block_size).map_err(|_| WriteError::FileTooLarge)?;
        let first_new = if partial != 0 {
            last_logical
                .checked_add(1)
                .ok_or(WriteError::FileTooLarge)?
        } else {
            last_logical
        };
        // Zero the tail of a partially filled existing block so the extended
        // range never exposes stale disk contents. Holes already read as zero.
        if partial != 0 {
            let last_end = u64::from(last_logical) + 1;
            if let Some(run) = layout
                .runs
                .iter()
                .find(|run| {
                    u64::from(run.logical) <= u64::from(last_logical)
                        && run.logical_end().unwrap_or(0) >= last_end
                })
                .copied()
            {
                let offset = u64::from(last_logical)
                    .checked_sub(u64::from(run.logical))
                    .ok_or(Error::Corrupted)?;
                let physical = run.physical.checked_add(offset).ok_or(Error::OutOfBounds)?;
                let mut block = self.read_block_vec(physical)?;
                let start = usize::try_from(partial).map_err(|_| Error::OutOfBounds)?;
                block.get_mut(start..).ok_or(Error::Corrupted)?.fill(0);
                self.write_fs_block(physical, &block)?;
            }
        }
        let allocate = new_blocks.saturating_sub(first_new);
        let new_runs = if allocate > 0 {
            self.allocate_data_runs(first_new, allocate, true)?
        } else {
            Vec::new()
        };
        let mut combined = layout.runs.clone();
        combined.extend(new_runs.iter().copied());
        if let Err(error) = extent::normalize_runs(&mut combined) {
            self.free_runs_quiet(&new_runs);
            return Err(error.into());
        }
        let updated =
            match self.commit_new_layout(inode.ino, &combined, layout.extents, new_size, time) {
                Ok(updated) => updated,
                Err(error) => {
                    self.free_runs_quiet(&new_runs);
                    return Err(error);
                }
            };
        for block in &layout.metadata {
            self.free_block(*block)?;
        }
        self.flush()?;
        Ok(updated)
    }
}
