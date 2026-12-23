// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 X Linux contributors
//
//! File-layout helpers shared by the phase-2 mutation operations.
//!
//! A layout is a sorted list of logical-to-physical [`ExtentRun`]s plus the
//! metadata blocks that map them (extent-tree leaves or the legacy single
//! indirect block). New files, directory growth and truncation all rebuild the
//! map through this module so counters, checksums and metadata blocks stay in
//! sync.

use alloc::vec::Vec;

use crate::device::zeroed_vec;
use crate::extent::{self, Extent, ExtentHeader, ExtentRun, ROOT_CAPACITY};
use crate::inode::EXTENTS_FL;
use crate::metadata::group_block_count;
use crate::{Error, Ext4, Inode, WritableBlockDevice, WriteError, le_u32, put_u32};

/// Decoded mapping of a file or directory.
pub(crate) struct FileLayout {
    pub runs: Vec<ExtentRun>,
    pub metadata: Vec<u64>,
    pub extents: bool,
}

/// A freshly built `i_block` map plus the metadata blocks it references.
pub(crate) struct BuiltMap {
    pub block: [u8; 60],
    pub metadata_blocks: u64,
    pub new_metadata: Vec<u64>,
}

const APPEND_RESERVATION_BLOCKS: u32 = 256;

impl<D: WritableBlockDevice> Ext4<D> {
    pub(crate) fn release_append_reservation(&mut self, ino: u32) -> Result<(), WriteError> {
        if let Some(index) = self
            .append_reservations
            .iter()
            .position(|entry| entry.ino == ino)
        {
            let entry = self.append_reservations.remove(index);
            self.free_blocks(entry.next, entry.remaining)?;
        }
        Ok(())
    }

    pub fn release_all_append_reservations(&mut self) -> Result<(), WriteError> {
        let entries = core::mem::take(&mut self.append_reservations);
        for entry in entries {
            self.free_blocks(entry.next, entry.remaining)?;
        }
        Ok(())
    }

    pub(crate) fn allocate_data_runs_append(
        &mut self,
        ino: u32,
        mut logical: u32,
        total: u32,
        allow_reservation: bool,
        mut hint: Option<u64>,
    ) -> Result<Vec<ExtentRun>, WriteError> {
        if total == 0 {
            return Ok(Vec::new());
        }
        if !allow_reservation {
            self.release_append_reservation(ino)?;
            return self.allocate_data_runs_hinted(logical, total, false, hint);
        }
        let mut runs = Vec::new();
        let mut remaining = total;
        loop {
            if let Some(index) = self
                .append_reservations
                .iter()
                .position(|entry| entry.ino == ino)
            {
                let available = self.append_reservations[index].remaining;
                if available > 0 {
                    let take = remaining.min(available);
                    let physical = self.append_reservations[index].next;
                    runs.push(ExtentRun {
                        logical,
                        physical,
                        len: u16::try_from(take).map_err(|_| WriteError::FileTooLarge)?,
                    });
                    self.append_reservations[index].next += u64::from(take);
                    self.append_reservations[index].remaining -= take;
                    if self.append_reservations[index].remaining == 0 {
                        self.append_reservations.remove(index);
                    }
                    hint = Some(physical + u64::from(take));
                    logical = logical.checked_add(take).ok_or(WriteError::FileTooLarge)?;
                    remaining -= take;
                    if remaining == 0 {
                        return Ok(runs);
                    }
                    continue;
                }
                self.append_reservations.remove(index);
            }
            let mut chunk = remaining.max(APPEND_RESERVATION_BLOCKS);
            let mut allocated = None;
            while chunk >= remaining {
                match self.allocate_blocks_near(hint, chunk) {
                    Ok(first) => {
                        allocated = Some((first, chunk));
                        break;
                    }
                    Err(WriteError::NoSpace) if chunk > remaining => {
                        chunk /= 2;
                    }
                    Err(error) => return Err(error),
                }
            }
            let Some((first, chunk)) = allocated else {
                self.release_append_reservation(ino)?;
                let fallback = self.allocate_data_runs_hinted(logical, remaining, false, hint)?;
                runs.extend(fallback);
                return Ok(runs);
            };
            runs.push(ExtentRun {
                logical,
                physical: first,
                len: u16::try_from(remaining).map_err(|_| WriteError::FileTooLarge)?,
            });
            let leftover = chunk - remaining;
            if leftover > 0 {
                self.append_reservations
                    .try_reserve(1)
                    .map_err(|_| WriteError::Filesystem(Error::NoMemory))?;
                self.append_reservations.push(crate::AppendReservation {
                    ino,
                    next: first + u64::from(remaining),
                    remaining: leftover,
                });
            }
            return Ok(runs);
        }
    }
}

impl<D: WritableBlockDevice> Ext4<D> {
    /// Free a list of metadata blocks, ignoring individual failures.
    pub(crate) fn release_blocks_quiet(&mut self, blocks: &[u64]) {
        for block in blocks {
            let _ = self.free_block(*block);
        }
    }

    /// Free data runs, ignoring individual failures (rollback path).
    pub(crate) fn free_runs_quiet(&mut self, runs: &[ExtentRun]) {
        for run in runs {
            let _ = self.free_run(run.physical, run.count());
        }
    }

    /// Free the metadata blocks of a freshly built map that will not be used.
    pub(crate) fn discard_map(&mut self, map: &BuiltMap) {
        let blocks = map.new_metadata.clone();
        self.release_blocks_quiet(&blocks);
    }

    /// `i_blocks` value for a layout, in 512-byte units.
    pub(crate) fn inode_blocks_for(
        &self,
        runs: &[ExtentRun],
        metadata_blocks: u64,
    ) -> Result<u64, WriteError> {
        let mut data = 0u64;
        for run in runs {
            data = data
                .checked_add(u64::from(run.count()))
                .ok_or(WriteError::FileTooLarge)?;
        }
        let sectors = u64::from(self.block_size / 512);
        data.checked_add(metadata_blocks)
            .and_then(|blocks| blocks.checked_mul(sectors))
            .ok_or(WriteError::FileTooLarge)
    }

    /// Allocate `total` data blocks starting at logical block `logical`.
    ///
    /// The allocator first tries the whole remainder, then halves the request
    /// until a run fits, producing multiple extents on fragmented images. On
    /// failure every earlier run is freed. When `zero` is set, the new blocks
    /// are written as zeroes before being returned.
    pub(crate) fn allocate_data_runs(
        &mut self,
        logical: u32,
        total: u32,
        zero: bool,
    ) -> Result<Vec<ExtentRun>, WriteError> {
        self.allocate_data_runs_hinted(logical, total, zero, None)
    }

    pub(crate) fn allocate_data_runs_hinted(
        &mut self,
        mut logical: u32,
        total: u32,
        zero: bool,
        mut hint: Option<u64>,
    ) -> Result<Vec<ExtentRun>, WriteError> {
        if total == 0 {
            return Ok(Vec::new());
        }
        let end = u64::from(logical)
            .checked_add(u64::from(total))
            .ok_or(WriteError::FileTooLarge)?;
        if end > u64::from(u32::MAX) + 1 {
            return Err(WriteError::FileTooLarge);
        }
        let mut runs: Vec<ExtentRun> = Vec::new();
        let mut remaining = total;
        let mut request = remaining.min(0x8000);
        loop {
            if remaining == 0 {
                return Ok(runs);
            }
            match self.allocate_blocks_near(hint, request) {
                Ok(first) => {
                    if zero {
                        if let Err(error) = self.zero_blocks(first, request) {
                            let _ = self.free_blocks(first, request);
                            self.free_runs_quiet(&runs);
                            return Err(error);
                        }
                    }
                    runs.push(ExtentRun {
                        logical,
                        physical: first,
                        len: request as u16,
                    });
                    hint = first.checked_add(u64::from(request));
                    logical = logical
                        .checked_add(request)
                        .ok_or(WriteError::FileTooLarge)?;
                    remaining -= request;
                    request = remaining.min(0x8000);
                }
                Err(WriteError::NoSpace) if request > 1 => {
                    request = (request / 2).max(1);
                }
                Err(error) => {
                    self.free_runs_quiet(&runs);
                    return Err(error);
                }
            }
        }
    }

    /// Write `count` zero-filled filesystem blocks starting at `first`.
    pub(crate) fn zero_blocks(&mut self, first: u64, count: u32) -> Result<(), WriteError> {
        let buffer = zeroed_vec(self.block_size as usize)?;
        for index in 0..count {
            let block = first
                .checked_add(u64::from(index))
                .ok_or(Error::OutOfBounds)?;
            self.write_fs_block(block, &buffer)?;
        }
        Ok(())
    }

    /// Write `data` across logically contiguous runs starting at block 0.
    pub(crate) fn write_runs_data(
        &mut self,
        runs: &[ExtentRun],
        data: &[u8],
    ) -> Result<(), WriteError> {
        let block_size = self.block_size as usize;
        if block_size == 0 {
            return Err(Error::InvalidSuperblock.into());
        }
        let needed = u64::try_from(data.len())
            .map_err(|_| WriteError::FileTooLarge)?
            .div_ceil(block_size as u64);
        let mut buffer = zeroed_vec(block_size)?;
        let mut index = 0u64;
        for run in runs {
            if u64::from(run.logical) != index {
                return Err(Error::Corrupted.into());
            }
            for offset in 0..u64::from(run.count()) {
                let start = index
                    .checked_add(offset)
                    .and_then(|block| block.checked_mul(block_size as u64))
                    .ok_or(WriteError::FileTooLarge)?;
                let physical = run.physical.checked_add(offset).ok_or(Error::OutOfBounds)?;
                buffer.fill(0);
                if start < data.len() as u64 {
                    let start = usize::try_from(start).map_err(|_| WriteError::FileTooLarge)?;
                    let end = start.saturating_add(block_size).min(data.len());
                    let chunk = data.get(start..end).ok_or(Error::Corrupted)?;
                    buffer
                        .get_mut(..chunk.len())
                        .ok_or(Error::Corrupted)?
                        .copy_from_slice(chunk);
                }
                self.write_fs_block(physical, &buffer)?;
            }
            index = index
                .checked_add(u64::from(run.count()))
                .ok_or(WriteError::FileTooLarge)?;
        }
        if index != needed {
            return Err(Error::Corrupted.into());
        }
        Ok(())
    }

    /// Free a data run, splitting it at block-group boundaries.
    pub(crate) fn free_run(&mut self, mut first: u64, mut count: u32) -> Result<(), WriteError> {
        if count == 0 {
            return Err(Error::InvalidArgument.into());
        }
        let first_data = u64::from(self.superblock.first_data_block);
        let per_group = u64::from(self.superblock.blocks_per_group);
        if per_group == 0 {
            return Err(Error::InvalidSuperblock.into());
        }
        while count > 0 {
            if first < first_data {
                return Err(Error::OutOfBounds.into());
            }
            let group =
                u32::try_from((first - first_data) / per_group).map_err(|_| Error::OutOfBounds)?;
            if group >= self.group_count {
                return Err(Error::OutOfBounds.into());
            }
            let group_start = first_data
                .checked_add(
                    u64::from(group)
                        .checked_mul(per_group)
                        .ok_or(Error::OutOfBounds)?,
                )
                .ok_or(Error::OutOfBounds)?;
            let offset = first.checked_sub(group_start).ok_or(Error::OutOfBounds)?;
            let valid = u64::from(group_block_count(&self.superblock, group)?);
            if offset >= valid {
                return Err(Error::OutOfBounds.into());
            }
            let chunk = (valid - offset).min(u64::from(count));
            let chunk = u32::try_from(chunk).map_err(|_| Error::OutOfBounds)?;
            self.free_blocks(first, chunk)?;
            first = first
                .checked_add(u64::from(chunk))
                .ok_or(Error::OutOfBounds)?;
            count = count.checked_sub(chunk).ok_or(Error::OutOfBounds)?;
        }
        Ok(())
    }

    /// Free every data run and metadata block of a layout.
    pub(crate) fn free_file_layout(&mut self, layout: &FileLayout) -> Result<(), WriteError> {
        for run in &layout.runs {
            self.free_run(run.physical, run.count())?;
        }
        for block in &layout.metadata {
            self.free_block(*block)?;
        }
        Ok(())
    }

    /// Read a file's mapping through its inode.
    pub(crate) fn read_file_layout(&mut self, inode: &Inode) -> Result<FileLayout, WriteError> {
        if inode.is_fast_symlink()
            || matches!(
                inode.file_type(),
                Some(
                    crate::FileType::Fifo
                        | crate::FileType::Character
                        | crate::FileType::Block
                        | crate::FileType::Socket
                )
            )
        {
            return Ok(FileLayout {
                runs: Vec::new(),
                metadata: Vec::new(),
                extents: false,
            });
        }
        if inode.flags & EXTENTS_FL != 0 {
            let tree = extent::read_tree(self, &inode.block)?;
            return Ok(FileLayout {
                runs: tree.runs,
                metadata: tree.leaves,
                extents: true,
            });
        }
        let blocks_count = self.superblock.blocks_count();
        // Only 12 direct pointers and one single-indirect block are mutable;
        // double/triple indirect maps are read-only.
        if le_u32(&inode.block, 52)? != 0 || le_u32(&inode.block, 56)? != 0 {
            return Err(Error::UnsupportedFeature.into());
        }
        let mut runs: Vec<ExtentRun> = Vec::new();
        let mut metadata: Vec<u64> = Vec::new();
        for index in 0..12usize {
            let pointer = le_u32(&inode.block, index * 4)?;
            if pointer != 0 {
                let physical = u64::from(pointer);
                if physical >= blocks_count {
                    return Err(Error::Corrupted.into());
                }
                runs.push(ExtentRun {
                    logical: index as u32,
                    physical,
                    len: 1,
                });
            }
        }
        let pointer = le_u32(&inode.block, 48)?;
        if pointer != 0 {
            let physical = u64::from(pointer);
            if physical >= blocks_count {
                return Err(Error::Corrupted.into());
            }
            let buffer = self.read_block_vec(physical)?;
            let per_block = self.block_size as usize / 4;
            for index in 0..per_block {
                let child = le_u32(&buffer, index * 4)?;
                if child != 0 {
                    let child = u64::from(child);
                    if child >= blocks_count {
                        return Err(Error::Corrupted.into());
                    }
                    runs.push(ExtentRun {
                        logical: 12u32
                            .checked_add(u32::try_from(index).map_err(|_| Error::OutOfBounds)?)
                            .ok_or(Error::OutOfBounds)?,
                        physical: child,
                        len: 1,
                    });
                }
            }
            metadata.push(physical);
        }
        extent::normalize_runs(&mut runs)?;
        Ok(FileLayout {
            runs,
            metadata,
            extents: false,
        })
    }

    /// Free all blocks referenced by an inode image.
    pub(crate) fn free_inode_data(&mut self, inode: &Inode) -> Result<(), WriteError> {
        let layout = self.read_file_layout(inode)?;
        self.free_file_layout(&layout)
    }

    /// Build the `i_block` map for `runs`, allocating metadata as needed.
    pub(crate) fn build_map(
        &mut self,
        runs: &[ExtentRun],
        extents: bool,
    ) -> Result<BuiltMap, WriteError> {
        extent::validate_runs(runs)?;
        if extents {
            self.build_extent_map(runs)
        } else {
            self.build_legacy_map(runs)
        }
    }

    fn build_extent_map(&mut self, runs: &[ExtentRun]) -> Result<BuiltMap, WriteError> {
        let block_size = self.block_size as usize;
        let per_node = block_size
            .checked_sub(ExtentHeader::SIZE)
            .ok_or(Error::Corrupted)?
            / Extent::SIZE;
        let mut root = [0u8; 60];
        if runs.len() <= ROOT_CAPACITY {
            extent::write_root_leaf(&mut root, runs)?;
            return Ok(BuiltMap {
                block: root,
                metadata_blocks: 0,
                new_metadata: Vec::new(),
            });
        }

        let mut new_metadata: Vec<u64> = Vec::new();
        let mut level: Vec<(u32, u64)> = Vec::new();
        for chunk in runs.chunks(per_node) {
            let block = match self.allocate_block() {
                Ok(block) => block,
                Err(error) => {
                    self.release_blocks_quiet(&new_metadata);
                    return Err(error);
                }
            };
            let mut buffer = match zeroed_vec(block_size) {
                Ok(buffer) => buffer,
                Err(error) => {
                    let _ = self.free_block(block);
                    self.release_blocks_quiet(&new_metadata);
                    return Err(error.into());
                }
            };
            if let Err(error) = extent::write_leaf(&mut buffer, chunk) {
                let _ = self.free_block(block);
                self.release_blocks_quiet(&new_metadata);
                return Err(error.into());
            }
            if let Err(error) = self.write_fs_block(block, &buffer) {
                let _ = self.free_block(block);
                self.release_blocks_quiet(&new_metadata);
                return Err(error.into());
            }
            let first_logical = chunk.first().map(|run| run.logical).unwrap_or(0);
            level.push((first_logical, block));
            new_metadata.push(block);
        }

        let mut child_depth = 0u16;
        while level.len() > ROOT_CAPACITY {
            if child_depth + 2 > extent::MAX_DEPTH {
                self.release_blocks_quiet(&new_metadata);
                return Err(WriteError::FileTooLarge);
            }
            let depth = child_depth + 1;
            let mut parents: Vec<(u32, u64)> = Vec::new();
            for chunk in level.chunks(per_node) {
                let block = match self.allocate_block() {
                    Ok(block) => block,
                    Err(error) => {
                        self.release_blocks_quiet(&new_metadata);
                        return Err(error);
                    }
                };
                let mut buffer = match zeroed_vec(block_size) {
                    Ok(buffer) => buffer,
                    Err(error) => {
                        let _ = self.free_block(block);
                        self.release_blocks_quiet(&new_metadata);
                        return Err(error.into());
                    }
                };
                if let Err(error) = extent::write_index(&mut buffer, chunk, depth) {
                    let _ = self.free_block(block);
                    self.release_blocks_quiet(&new_metadata);
                    return Err(error.into());
                }
                if let Err(error) = self.write_fs_block(block, &buffer) {
                    let _ = self.free_block(block);
                    self.release_blocks_quiet(&new_metadata);
                    return Err(error.into());
                }
                parents.push((chunk.first().map(|entry| entry.0).unwrap_or(0), block));
                new_metadata.push(block);
            }
            level = parents;
            child_depth += 1;
        }

        if let Err(error) = extent::write_root_index(&mut root, &level, child_depth + 1) {
            self.release_blocks_quiet(&new_metadata);
            return Err(error.into());
        }
        let metadata_blocks =
            u64::try_from(new_metadata.len()).map_err(|_| WriteError::FileTooLarge)?;
        Ok(BuiltMap {
            block: root,
            metadata_blocks,
            new_metadata,
        })
    }

    fn build_legacy_map(&mut self, runs: &[ExtentRun]) -> Result<BuiltMap, WriteError> {
        let per_block = self.block_size as usize / 4;
        let limit = 12u64 + per_block as u64;
        let mut max_end = 0u64;
        for run in runs {
            let end = run.logical_end().ok_or(Error::Corrupted)?;
            max_end = max_end.max(end);
        }
        if max_end > limit {
            return Err(WriteError::FileTooLarge);
        }
        let mut root = [0u8; 60];
        let mut indirect: Option<(u64, Vec<u8>)> = None;
        if max_end > 12 {
            let block = self.allocate_block()?;
            let buffer = match zeroed_vec(self.block_size as usize) {
                Ok(buffer) => buffer,
                Err(error) => {
                    let _ = self.free_block(block);
                    return Err(error.into());
                }
            };
            indirect = Some((block, buffer));
        }
        if let Err(error) = fill_legacy_map(runs, &mut root, indirect.as_mut()) {
            if let Some((block, _)) = indirect {
                let _ = self.free_block(block);
            }
            return Err(error.into());
        }
        if let Some((block, _)) = indirect.as_ref() {
            match u32::try_from(*block) {
                Ok(pointer) => put_u32(&mut root, 48, pointer)?,
                Err(_) => {
                    if let Some((allocated, _)) = indirect.take() {
                        let _ = self.free_block(allocated);
                    }
                    return Err(Error::OutOfBounds.into());
                }
            }
        }
        let mut metadata_blocks = 0u64;
        let mut new_metadata = Vec::new();
        if let Some((block, buffer)) = indirect {
            if let Err(error) = self.write_fs_block(block, &buffer) {
                let _ = self.free_block(block);
                return Err(error.into());
            }
            metadata_blocks = 1;
            new_metadata.push(block);
        }
        Ok(BuiltMap {
            block: root,
            metadata_blocks,
            new_metadata,
        })
    }

    /// Rebuild an existing inode's map, size and timestamps.
    ///
    /// New metadata blocks are written before the inode is updated. If the
    /// inode write fails they are freed again; on success they become part of
    /// the file and the caller may free the previously referenced metadata.
    pub(crate) fn commit_new_layout(
        &mut self,
        ino: u32,
        runs: &[ExtentRun],
        extents: bool,
        size: u64,
        time: u32,
    ) -> Result<Inode, WriteError> {
        let built = self.build_map(runs, extents)?;
        let blocks = self.inode_blocks_for(runs, built.metadata_blocks)?;
        let block = built.block;
        let result = self.update_inode(ino, |inode| {
            inode.size = size;
            inode.blocks = blocks;
            inode.block = block;
            if extents {
                inode.flags |= EXTENTS_FL;
            } else {
                inode.flags &= !EXTENTS_FL;
            }
            inode.ctime = time;
            inode.mtime = time;
            Ok(())
        });
        match result {
            Ok(inode) => Ok(inode),
            Err(error) => {
                self.discard_map(&built);
                Err(error.into())
            }
        }
    }
}

fn fill_legacy_map(
    runs: &[ExtentRun],
    root: &mut [u8; 60],
    indirect: Option<&mut (u64, Vec<u8>)>,
) -> Result<(), Error> {
    let mut indirect = indirect;
    for run in runs {
        for offset in 0..run.count() {
            let logical = u64::from(run.logical) + u64::from(offset);
            let physical = run
                .physical
                .checked_add(u64::from(offset))
                .ok_or(Error::OutOfBounds)?;
            let physical = u32::try_from(physical).map_err(|_| Error::OutOfBounds)?;
            if logical < 12 {
                let index = usize::try_from(logical).map_err(|_| Error::OutOfBounds)?;
                put_u32(root, index * 4, physical)?;
            } else {
                let index = usize::try_from(logical - 12).map_err(|_| Error::OutOfBounds)?;
                let (_, buffer) = indirect.as_deref_mut().ok_or(Error::Corrupted)?;
                put_u32(buffer, index * 4, physical)?;
            }
        }
    }
    Ok(())
}
