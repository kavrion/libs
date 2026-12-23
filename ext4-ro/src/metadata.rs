// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 X Linux contributors
//
//! On-disk metadata write-back: superblock, group descriptors, bitmaps and
//! inode table entries.

use crate::checksum;
use crate::device;
use crate::group::GroupDesc;
use crate::{Error, Ext4, Inode, WritableBlockDevice};

/// First filesystem block of a block group.
pub(crate) fn group_first_block(superblock: &crate::Superblock, group: u32) -> Result<u64, Error> {
    let offset = u64::from(group)
        .checked_mul(u64::from(superblock.blocks_per_group))
        .ok_or(Error::OutOfBounds)?;
    let first = u64::from(superblock.first_data_block)
        .checked_add(offset)
        .ok_or(Error::OutOfBounds)?;
    if first >= superblock.blocks_count() {
        return Err(Error::OutOfBounds);
    }
    Ok(first)
}

/// Number of addressable blocks in a block group (last group may be short).
pub(crate) fn group_block_count(superblock: &crate::Superblock, group: u32) -> Result<u32, Error> {
    let first = group_first_block(superblock, group)?;
    let remaining = superblock
        .blocks_count()
        .checked_sub(first)
        .ok_or(Error::Corrupted)?;
    let per_group = u64::from(superblock.blocks_per_group);
    let count = remaining.min(per_group);
    u32::try_from(count).map_err(|_| Error::Corrupted)
}

impl<D: crate::BlockDevice> Ext4<D> {
    /// Read the raw inode table bytes for `ino`.
    pub(crate) fn read_inode_raw(&mut self, ino: u32) -> Result<alloc::vec::Vec<u8>, Error> {
        let (block, within) = self.inode_table_location(ino)?;
        let inode_size = self.superblock.inode_size() as usize;
        if let Some((cached, buffer)) = self.inode_block.as_ref()
            && *cached == block
            && let Some(slice) = buffer.get(within..within + inode_size)
        {
            let mut raw = device::zeroed_vec(inode_size)?;
            raw.copy_from_slice(slice);
            return Ok(raw);
        }
        let offset = block
            .checked_mul(u64::from(self.block_size))
            .and_then(|base| base.checked_add(within as u64))
            .ok_or(Error::OutOfBounds)?;
        let mut raw = device::zeroed_vec(inode_size)?;
        device::read_range(&mut self.device, offset, &mut raw)?;
        Ok(raw)
    }
}

impl<D: WritableBlockDevice> Ext4<D> {
    fn group_desc_offset(&self, group: u32) -> Result<u64, Error> {
        if group >= self.group_count {
            return Err(Error::OutOfBounds);
        }
        let table_block = u64::from(self.superblock.first_data_block)
            .checked_add(1)
            .ok_or(Error::OutOfBounds)?;
        let base = table_block
            .checked_mul(u64::from(self.block_size))
            .ok_or(Error::OutOfBounds)?;
        let skip = u64::from(group)
            .checked_mul(u64::from(self.desc_size))
            .ok_or(Error::OutOfBounds)?;
        base.checked_add(skip).ok_or(Error::OutOfBounds)
    }

    /// Encode and flush the superblock, including its checksum.
    pub(crate) fn sync_superblock(&mut self) -> Result<(), Error> {
        self.superblock.encode_into(&mut self.raw_superblock)?;
        if self.superblock.has_metadata_csum() {
            checksum::superblock_set(&mut self.raw_superblock)?;
            self.superblock.checksum = crate::le_u32(&self.raw_superblock, 1020)?;
        }
        device::write_range(
            &mut self.device,
            crate::EXT4_SUPERBLOCK_OFFSET,
            &self.raw_superblock,
        )
    }

    /// Encode and flush one group descriptor, including its checksum.
    pub(crate) fn sync_group_desc(&mut self, group: u32) -> Result<(), Error> {
        let desc = *self.groups.get(group as usize).ok_or(Error::OutOfBounds)?;
        let offset = self.group_desc_offset(group)?;
        let size = usize::from(self.desc_size);
        let start = (group as usize)
            .checked_mul(size)
            .ok_or(Error::OutOfBounds)?;
        let end = start.checked_add(size).ok_or(Error::OutOfBounds)?;
        let raw = self.gdt_raw.get_mut(start..end).ok_or(Error::Corrupted)?;
        desc.encode_into(raw, self.desc_size)?;
        let crc = checksum::group_desc_set(&self.superblock, group, raw)?;
        self.groups[group as usize].checksum = crc as u16;
        let write = self.gdt_raw.get(start..end).ok_or(Error::Corrupted)?;
        device::write_range(&mut self.device, offset, write)
    }

    /// Write a modified inode bitmap and refresh descriptor/superblock
    /// bookkeeping. The caller has already updated free counts and flags.
    pub(crate) fn write_inode_bitmap(&mut self, group: u32, bitmap: &[u8]) -> Result<(), Error> {
        if bitmap.len() != self.block_size as usize {
            return Err(Error::InvalidArgument);
        }
        let mut desc = *self.groups.get(group as usize).ok_or(Error::OutOfBounds)?;
        if self.superblock.has_metadata_csum() {
            desc.inode_bitmap_csum = checksum::bitmap_csum(&self.superblock, bitmap, true)?;
        } else {
            desc.inode_bitmap_csum = 0;
        }
        self.groups[group as usize] = desc;
        self.write_fs_block(desc.inode_bitmap, bitmap)?;
        self.sync_group_desc(group)?;
        self.sync_superblock()
    }

    /// Write a modified block bitmap and refresh descriptor/superblock
    /// bookkeeping. The caller has already updated free counts and flags.
    pub(crate) fn write_block_bitmap(&mut self, group: u32, bitmap: &[u8]) -> Result<(), Error> {
        if bitmap.len() != self.block_size as usize {
            return Err(Error::InvalidArgument);
        }
        let mut desc = *self.groups.get(group as usize).ok_or(Error::OutOfBounds)?;
        if self.superblock.has_metadata_csum() {
            desc.block_bitmap_csum = checksum::bitmap_csum(&self.superblock, bitmap, false)?;
        } else {
            desc.block_bitmap_csum = 0;
        }
        self.groups[group as usize] = desc;
        self.write_fs_block(desc.block_bitmap, bitmap)?;
        self.sync_group_desc(group)?;
        self.sync_superblock()
    }

    /// Locate an inode table slot as `(block, offset-within-block)`.
    pub(crate) fn inode_location(&self, ino: u32) -> Result<(u64, usize), Error> {
        self.inode_table_location(ino)
    }

    /// Encode checksum fields and write raw inode bytes to the inode table.
    pub(crate) fn write_inode_raw(&mut self, ino: u32, raw: &mut [u8]) -> Result<(), Error> {
        let inode_size = self.superblock.inode_size() as usize;
        if raw.len() != inode_size {
            return Err(Error::InvalidArgument);
        }
        checksum::inode_set_csum(&self.superblock, ino, raw)?;
        let (block, within) = self.inode_location(ino)?;
        let offset = block
            .checked_mul(u64::from(self.block_size))
            .and_then(|base| base.checked_add(within as u64))
            .ok_or(Error::OutOfBounds)?;
        device::write_range(&mut self.device, offset, raw)?;
        if let Some((cached, buffer)) = self.inode_block.as_mut()
            && *cached == block
            && let Some(slot) = buffer.get_mut(within..within + inode_size)
        {
            slot.copy_from_slice(raw);
        }
        Ok(())
    }

    /// Extra inode area to request for newly created inodes.
    pub(crate) fn new_extra_isize(&self) -> u16 {
        let inode_size = self.superblock.inode_size();
        if inode_size <= 128 {
            return 0;
        }
        let available = (inode_size - 128).min(u32::from(u16::MAX)) as u16;
        let wanted = self.superblock.min_extra_isize.max(32).min(available);
        wanted & !3
    }

    /// Pick a fresh generation for an inode number about to be reused.
    ///
    /// The previous generation is preserved in freed inode entries so every
    /// reuse advances it and page-cache keys `(ino, generation)` never alias
    /// an older deleted inode.
    pub(crate) fn next_inode_generation(&mut self, ino: u32) -> Result<u32, Error> {
        let raw = self.read_inode_raw(ino)?;
        let previous = crate::le_u32(&raw, 100).unwrap_or(0);
        let next = previous.wrapping_add(1);
        Ok(if next == 0 { 1 } else { next })
    }

    /// Encode and write a brand-new inode table entry.
    pub(crate) fn write_new_inode(&mut self, ino: u32, inode: &Inode) -> Result<(), Error> {
        let inode_size = self.superblock.inode_size() as usize;
        let mut raw = device::zeroed_vec(inode_size)?;
        inode.encode(&mut raw)?;
        self.write_inode_raw(ino, &mut raw)
    }

    /// Update `ctime`/`mtime` on an existing inode.
    pub(crate) fn touch_inode_times(&mut self, ino: u32, time: u32) -> Result<(), Error> {
        self.update_inode(ino, |inode| {
            inode.ctime = time;
            inode.mtime = time;
            Ok(())
        })
        .map(|_| ())
    }

    /// Read-modify-write an existing inode through a caller-supplied closure.
    ///
    /// When the closure leaves every field untouched (for example a second
    /// timestamp update within the same second), the inode table write is
    /// skipped.
    pub(crate) fn update_inode(
        &mut self,
        ino: u32,
        update: impl FnOnce(&mut Inode) -> Result<(), Error>,
    ) -> Result<Inode, Error> {
        let mut raw = self.read_inode_raw(ino)?;
        let mut inode = Inode::parse(ino, &raw)?;
        let before = inode.clone();
        update(&mut inode)?;
        if inode == before {
            return Ok(inode);
        }
        inode.encode(&mut raw)?;
        self.write_inode_raw(ino, &mut raw)?;
        Ok(inode)
    }

    /// Persist a permission/mode change and update `ctime`.
    ///
    /// Only the permission bits (`0o7777`) are replaced; the on-disk file type
    /// bits are preserved.
    pub fn set_inode_mode(&mut self, ino: u32, mode: u16, time: u32) -> Result<Inode, Error> {
        let updated = self.update_inode(ino, |inode| {
            let kind = inode.mode & 0xF000;
            inode.mode = kind | (mode & 0o7777);
            inode.ctime = time;
            Ok(())
        })?;
        self.flush()?;
        Ok(updated)
    }

    /// Persist owner and group IDs and update `ctime`.
    pub fn set_inode_owner(
        &mut self,
        ino: u32,
        uid: u32,
        gid: u32,
        time: u32,
    ) -> Result<Inode, Error> {
        let updated = self.update_inode(ino, |inode| {
            inode.uid = uid;
            inode.gid = gid;
            inode.ctime = time;
            Ok(())
        })?;
        self.flush()?;
        Ok(updated)
    }

    /// Persist access and modification times and update `ctime`.
    ///
    /// `None` keeps the corresponding timestamp unchanged (`UTIME_OMIT`).
    pub fn set_inode_times(
        &mut self,
        ino: u32,
        atime: Option<u32>,
        mtime: Option<u32>,
        time: u32,
    ) -> Result<Inode, Error> {
        let updated = self.update_inode(ino, |inode| {
            if let Some(atime) = atime {
                inode.atime = atime;
            }
            if let Some(mtime) = mtime {
                inode.mtime = mtime;
            }
            inode.ctime = time;
            Ok(())
        })?;
        self.flush()?;
        Ok(updated)
    }

    /// Apply a signed link-count delta, rejecting under/overflow.
    pub(crate) fn adjust_inode_links(
        &mut self,
        ino: u32,
        delta: i32,
        time: u32,
    ) -> Result<Inode, Error> {
        self.update_inode(ino, |inode| {
            let links = i64::from(inode.links_count) + i64::from(delta);
            if links <= 0 || links > i64::from(u16::MAX) {
                return Err(Error::InvalidInode);
            }
            inode.links_count = links as u16;
            inode.ctime = time;
            inode.mtime = time;
            Ok(())
        })
    }

    /// Block group that owns an inode number.
    pub(crate) fn inode_group(&self, ino: u32) -> Result<u32, Error> {
        let per_group = self.superblock.inodes_per_group;
        if per_group == 0 || ino == 0 || ino > self.superblock.inodes_count {
            return Err(Error::InvalidInode);
        }
        let group = (ino - 1) / per_group;
        if group >= self.group_count {
            return Err(Error::InvalidInode);
        }
        Ok(group)
    }

    /// Increment or decrement `bg_used_dirs_count` for the inode's group.
    pub(crate) fn adjust_used_dirs(&mut self, ino: u32, add: bool) -> Result<(), Error> {
        let group = self.inode_group(ino)?;
        let current = self
            .groups
            .get(group as usize)
            .ok_or(Error::OutOfBounds)?
            .used_dirs;
        let updated = if add {
            current.checked_add(1).ok_or(Error::Corrupted)?
        } else {
            current.checked_sub(1).ok_or(Error::Corrupted)?
        };
        self.groups[group as usize].used_dirs = updated;
        self.sync_group_desc(group)
    }

    /// Read one filesystem block into a fresh buffer.
    pub(crate) fn read_block_vec(&mut self, block: u64) -> Result<alloc::vec::Vec<u8>, Error> {
        let mut buffer = device::zeroed_vec(self.block_size as usize)?;
        self.read_fs_block(block, &mut buffer)?;
        Ok(buffer)
    }

    /// Current descriptor for a group.
    pub(crate) fn group(&self, group: u32) -> Result<GroupDesc, Error> {
        self.groups
            .get(group as usize)
            .copied()
            .ok_or(Error::OutOfBounds)
    }
}
