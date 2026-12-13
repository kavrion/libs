// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 X Linux contributors
//
//! Synthetic on-disk fixtures shared by the unit tests.

#![allow(clippy::unwrap_used, clippy::expect_used)]

mod bitmap;
mod checksum;
mod dir;
mod extent;
mod group;
mod inode;
mod legacy;
mod superblock;

use crate::superblock::{
    COMPAT_DIR_INDEX, COMPAT_HAS_JOURNAL, INCOMPAT_64BIT, INCOMPAT_EXTENTS, INCOMPAT_FILETYPE,
    INCOMPAT_FLEX_BG, RO_COMPAT_LARGE_FILE, RO_COMPAT_METADATA_CSUM, RO_COMPAT_SPARSE_SUPER,
    STATE_VALID,
};
use crate::{BlockDevice, EXT4_SUPER_MAGIC, Error, WritableBlockDevice};

pub(crate) fn put_u16(bytes: &mut [u8], offset: usize, value: u16) {
    bytes[offset..offset + 2].copy_from_slice(&value.to_le_bytes());
}

pub(crate) fn put_u32(bytes: &mut [u8], offset: usize, value: u32) {
    bytes[offset..offset + 4].copy_from_slice(&value.to_le_bytes());
}

pub(crate) fn u32_at(bytes: &[u8], offset: usize) -> u32 {
    let mut raw = [0u8; 4];
    raw.copy_from_slice(&bytes[offset..offset + 4]);
    u32::from_le_bytes(raw)
}

/// Minimal clean 4 KiB ext4 superblock for one group.
pub(crate) fn synthetic_superblock() -> [u8; 1024] {
    let mut raw = [0u8; 1024];
    put_u32(&mut raw, 0, 512); // inodes_count
    put_u32(&mut raw, 4, 128); // blocks_count_lo
    put_u32(&mut raw, 12, 32); // free_blocks_lo
    put_u32(&mut raw, 16, 100); // free_inodes_count
    put_u32(&mut raw, 20, 0); // first_data_block
    put_u32(&mut raw, 24, 2); // log_block_size = 4096
    put_u32(&mut raw, 32, 32768); // blocks_per_group
    put_u32(&mut raw, 40, 512); // inodes_per_group
    put_u16(&mut raw, 56, EXT4_SUPER_MAGIC);
    put_u16(&mut raw, 58, STATE_VALID);
    put_u32(&mut raw, 76, 1); // rev_level
    put_u16(&mut raw, 88, 256); // inode_size
    put_u32(&mut raw, 92, COMPAT_HAS_JOURNAL | COMPAT_DIR_INDEX);
    put_u32(
        &mut raw,
        96,
        INCOMPAT_FILETYPE | INCOMPAT_EXTENTS | INCOMPAT_64BIT | INCOMPAT_FLEX_BG,
    );
    put_u32(
        &mut raw,
        100,
        RO_COMPAT_SPARSE_SUPER | RO_COMPAT_LARGE_FILE | RO_COMPAT_METADATA_CSUM,
    );
    raw[104..120].copy_from_slice(&[
        0x10, 0x32, 0x54, 0x76, 0x98, 0xba, 0xdc, 0xfe, 0x01, 0x23, 0x45, 0x67, 0x89, 0xab, 0xcd,
        0xef,
    ]);
    raw[120..132].copy_from_slice(b"ext4-ro-test");
    put_u16(&mut raw, 254, 64); // desc_size
    raw
}

/// Standard synthetic superblock plus one 64-byte group descriptor.
pub(crate) fn synthetic_image() -> Vec<u8> {
    let mut image = vec![0u8; 128 * 4096];
    image[1024..2048].copy_from_slice(&synthetic_superblock());
    let descriptor = 4096; // first_data_block + 1
    put_u32(&mut image, descriptor, 4); // block bitmap
    put_u32(&mut image, descriptor + 4, 5); // inode bitmap
    put_u32(&mut image, descriptor + 8, 3); // inode table
    image
}

/// In-memory block device used by mount tests.
pub(crate) struct MemoryDevice {
    pub data: Vec<u8>,
    pub block_size: u32,
}

impl MemoryDevice {
    pub fn new(data: Vec<u8>, block_size: u32) -> Self {
        Self { data, block_size }
    }
}

impl BlockDevice for MemoryDevice {
    fn block_size(&self) -> u32 {
        self.block_size
    }

    fn read_blocks(&mut self, first: u64, buf: &mut [u8]) -> Result<(), Error> {
        if buf.is_empty() {
            return Ok(());
        }
        if buf.len() % self.block_size as usize != 0 {
            return Err(Error::InvalidArgument);
        }
        let start = first
            .checked_mul(u64::from(self.block_size))
            .ok_or(Error::OutOfBounds)?;
        let start = usize::try_from(start).map_err(|_| Error::OutOfBounds)?;
        let end = start.checked_add(buf.len()).ok_or(Error::OutOfBounds)?;
        let source = self.data.get(start..end).ok_or(Error::Io)?;
        buf.copy_from_slice(source);
        Ok(())
    }
}

impl WritableBlockDevice for MemoryDevice {
    fn write_blocks(&mut self, first: u64, buf: &[u8]) -> Result<(), Error> {
        if buf.is_empty() {
            return Ok(());
        }
        if buf.len() % self.block_size as usize != 0 {
            return Err(Error::InvalidArgument);
        }
        let start = first
            .checked_mul(u64::from(self.block_size))
            .ok_or(Error::OutOfBounds)?;
        let start = usize::try_from(start).map_err(|_| Error::OutOfBounds)?;
        let end = start.checked_add(buf.len()).ok_or(Error::OutOfBounds)?;
        let target = self.data.get_mut(start..end).ok_or(Error::Io)?;
        target.copy_from_slice(buf);
        Ok(())
    }
}

/// In-memory [`crate::device::BlockSource`] for extent and legacy tests.
pub(crate) struct MemorySource {
    block_size: u32,
    blocks: Vec<Vec<u8>>,
}

impl MemorySource {
    pub fn new(block_size: u32, block_count: usize) -> Self {
        Self {
            block_size,
            blocks: vec![vec![0u8; block_size as usize]; block_count],
        }
    }

    pub fn block(&mut self, index: usize) -> &mut [u8] {
        &mut self.blocks[index]
    }
}

impl crate::device::BlockSource for MemorySource {
    fn block_size(&self) -> u32 {
        self.block_size
    }

    fn blocks_count(&self) -> u64 {
        self.blocks.len() as u64
    }

    fn read_block(&mut self, block: u64, buf: &mut [u8]) -> Result<(), Error> {
        if buf.len() != self.block_size as usize {
            return Err(Error::InvalidArgument);
        }
        let index = usize::try_from(block).map_err(|_| Error::OutOfBounds)?;
        let source = self.blocks.get(index).ok_or(Error::OutOfBounds)?;
        buf.copy_from_slice(source);
        Ok(())
    }
}
