// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 X Linux contributors
//
//! Block-group descriptors.

use alloc::vec::Vec;

use crate::device::{self, BlockDevice};
use crate::{Error, Superblock, le_u16, le_u32, put_u16, put_u32};

/// Inode table and bitmap locations for one block group.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct GroupDesc {
    pub block_bitmap: u64,
    pub inode_bitmap: u64,
    pub inode_table: u64,
    pub free_blocks: u32,
    pub free_inodes: u32,
    pub used_dirs: u32,
    pub flags: u16,
    pub itable_unused: u32,
    /// Checksum of the block bitmap (`metadata_csum`).
    pub block_bitmap_csum: u32,
    /// Checksum of the inode bitmap (`metadata_csum`).
    pub inode_bitmap_csum: u32,
    /// Descriptor checksum (`gdt_csum`).
    pub checksum: u16,
}

impl GroupDesc {
    /// Decode a 32- or 64-byte descriptor.
    pub fn parse(raw: &[u8], desc_size: u16, blocks_count: u64) -> Result<Self, Error> {
        let size = desc_size as usize;
        if !matches!(desc_size, 32 | 64) || raw.len() < size {
            return Err(Error::InvalidArgument);
        }
        let (inode_table, free_blocks, free_inodes, used_dirs, itable_unused) = if desc_size == 64 {
            (
                u64::from(le_u32(raw, 8)?) | (u64::from(le_u32(raw, 40)?) << 32),
                u32::from(le_u16(raw, 12)?) | (u32::from(le_u16(raw, 44)?) << 16),
                u32::from(le_u16(raw, 14)?) | (u32::from(le_u16(raw, 46)?) << 16),
                u32::from(le_u16(raw, 16)?) | (u32::from(le_u16(raw, 48)?) << 16),
                u32::from(le_u16(raw, 28)?) | (u32::from(le_u16(raw, 50)?) << 16),
            )
        } else {
            (
                u64::from(le_u32(raw, 8)?),
                u32::from(le_u16(raw, 12)?),
                u32::from(le_u16(raw, 14)?),
                u32::from(le_u16(raw, 16)?),
                u32::from(le_u16(raw, 28)?),
            )
        };
        let block_bitmap = u64::from(le_u32(raw, 0)?)
            | if desc_size == 64 {
                u64::from(le_u32(raw, 32)?) << 32
            } else {
                0
            };
        let inode_bitmap = u64::from(le_u32(raw, 4)?)
            | if desc_size == 64 {
                u64::from(le_u32(raw, 36)?) << 32
            } else {
                0
            };
        let block_bitmap_csum = u32::from(le_u16(raw, 24)?)
            | if desc_size == 64 {
                u32::from(le_u16(raw, 56)?) << 16
            } else {
                0
            };
        let inode_bitmap_csum = u32::from(le_u16(raw, 26)?)
            | if desc_size == 64 {
                u32::from(le_u16(raw, 58)?) << 16
            } else {
                0
            };
        let group = Self {
            block_bitmap,
            inode_bitmap,
            inode_table,
            free_blocks,
            free_inodes,
            used_dirs,
            flags: le_u16(raw, 18)?,
            itable_unused,
            block_bitmap_csum,
            inode_bitmap_csum,
            checksum: le_u16(raw, 30)?,
        };
        group.validate(blocks_count)?;
        Ok(group)
    }

    /// Encode the fields decoded by this crate into a descriptor image.
    ///
    /// Unknown fields (exclude bitmaps, reserved words) are preserved.
    pub fn encode_into(&self, raw: &mut [u8], desc_size: u16) -> Result<(), Error> {
        let size = desc_size as usize;
        if !matches!(desc_size, 32 | 64) || raw.len() < size {
            return Err(Error::InvalidArgument);
        }
        put_u32(raw, 0, self.block_bitmap as u32)?;
        put_u32(raw, 4, self.inode_bitmap as u32)?;
        put_u32(raw, 8, self.inode_table as u32)?;
        put_u16(raw, 12, low_u16(self.free_blocks, desc_size)?)?;
        put_u16(raw, 14, low_u16(self.free_inodes, desc_size)?)?;
        put_u16(raw, 16, low_u16(self.used_dirs, desc_size)?)?;
        put_u16(raw, 18, self.flags)?;
        put_u16(raw, 24, self.block_bitmap_csum as u16)?;
        put_u16(raw, 26, self.inode_bitmap_csum as u16)?;
        put_u16(raw, 28, low_u16(self.itable_unused, desc_size)?)?;
        put_u16(raw, 30, self.checksum)?;
        if desc_size == 64 {
            put_u32(raw, 32, (self.block_bitmap >> 32) as u32)?;
            put_u32(raw, 36, (self.inode_bitmap >> 32) as u32)?;
            put_u32(raw, 40, (self.inode_table >> 32) as u32)?;
            put_u16(raw, 44, (self.free_blocks >> 16) as u16)?;
            put_u16(raw, 46, (self.free_inodes >> 16) as u16)?;
            put_u16(raw, 48, (self.used_dirs >> 16) as u16)?;
            put_u16(raw, 50, (self.itable_unused >> 16) as u16)?;
            put_u16(raw, 56, (self.block_bitmap_csum >> 16) as u16)?;
            put_u16(raw, 58, (self.inode_bitmap_csum >> 16) as u16)?;
        }
        Ok(())
    }

    /// Basic bounds checks for the pointers this reader uses.
    pub fn validate(&self, blocks_count: u64) -> Result<(), Error> {
        if self.inode_table == 0
            || self.inode_table >= blocks_count
            || self.block_bitmap == 0
            || self.block_bitmap >= blocks_count
            || self.inode_bitmap == 0
            || self.inode_bitmap >= blocks_count
        {
            return Err(Error::Corrupted);
        }
        Ok(())
    }
}

fn low_u16(value: u32, desc_size: u16) -> Result<u16, Error> {
    if desc_size == 32 && value > u32::from(u16::MAX) {
        return Err(Error::Corrupted);
    }
    Ok(value as u16)
}

/// Read and validate the whole group-descriptor table.
///
/// The table starts at block `first_data_block + 1`. `meta_bg` filesystems
/// are rejected by superblock validation, so the table is always contiguous.
/// Returns the decoded descriptors plus the raw table bytes so write support
/// can preserve fields this reader does not decode.
pub(crate) fn read_table<D: BlockDevice>(
    device: &mut D,
    superblock: &Superblock,
) -> Result<(Vec<GroupDesc>, Vec<u8>), Error> {
    let group_count = superblock.group_count()?;
    let desc_size = superblock.desc_size()?;
    let block_size = superblock.block_size()?;
    let table_block = u64::from(superblock.first_data_block)
        .checked_add(1)
        .ok_or(Error::OutOfBounds)?;
    if table_block >= superblock.blocks_count() {
        return Err(Error::Corrupted);
    }
    let table_len = u64::from(group_count)
        .checked_mul(u64::from(desc_size))
        .ok_or(Error::OutOfBounds)?;
    let table_len = usize::try_from(table_len).map_err(|_| Error::OutOfBounds)?;
    let offset = table_block
        .checked_mul(u64::from(block_size))
        .ok_or(Error::OutOfBounds)?;
    let end = offset
        .checked_add(table_len as u64)
        .ok_or(Error::OutOfBounds)?;
    let filesystem_end = superblock
        .blocks_count()
        .checked_mul(u64::from(block_size))
        .ok_or(Error::OutOfBounds)?;
    if end > filesystem_end {
        return Err(Error::Corrupted);
    }
    let mut raw = device::zeroed_vec(table_len)?;
    device::read_range(device, offset, &mut raw)?;
    let mut groups = Vec::new();
    let capacity = usize::try_from(group_count).map_err(|_| Error::OutOfBounds)?;
    groups
        .try_reserve_exact(capacity)
        .map_err(|_| Error::NoMemory)?;
    for chunk in raw.chunks_exact(desc_size as usize) {
        groups.push(GroupDesc::parse(
            chunk,
            desc_size,
            superblock.blocks_count(),
        )?);
    }
    let inode_span = u64::from(superblock.inodes_per_group)
        .checked_mul(u64::from(superblock.inode_size()))
        .ok_or(Error::Corrupted)?
        .div_ceil(u64::from(block_size));
    for group in &groups {
        let end = group
            .inode_table
            .checked_add(inode_span)
            .ok_or(Error::Corrupted)?;
        if end > superblock.blocks_count() {
            return Err(Error::Corrupted);
        }
    }
    Ok((groups, raw))
}
