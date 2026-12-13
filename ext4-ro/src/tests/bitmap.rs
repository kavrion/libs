// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 X Linux contributors

use super::{MemoryDevice, put_u16, put_u32, u32_at};
use crate::bitmap::{bit_get, find_run, trailing_zeroes};
use crate::superblock::{INCOMPAT_FILETYPE, INCOMPAT_MMP, STATE_VALID};
use crate::{EXT4_SUPER_MAGIC, Error, Ext4, WriteError};

const BLOCK_SIZE: usize = 1024;
const BLOCKS: usize = 17;

fn image() -> Vec<u8> {
    let mut image = vec![0u8; BLOCKS * BLOCK_SIZE];
    let sb = 1024usize;
    put_u32(&mut image, sb, 16); // inodes_count
    put_u32(&mut image, sb + 4, BLOCKS as u32);
    put_u32(&mut image, sb + 12, 2); // free_blocks
    put_u32(&mut image, sb + 16, 1); // free_inodes
    put_u32(&mut image, sb + 20, 1); // first_data_block
    put_u32(&mut image, sb + 24, 0); // log_block_size = 1024
    put_u32(&mut image, sb + 32, 8); // blocks_per_group
    put_u32(&mut image, sb + 36, 8); // clusters_per_group
    put_u32(&mut image, sb + 40, 8); // inodes_per_group
    put_u16(&mut image, sb + 56, EXT4_SUPER_MAGIC);
    put_u16(&mut image, sb + 58, STATE_VALID);
    put_u32(&mut image, sb + 76, 1); // rev_level
    put_u32(&mut image, sb + 84, 11); // first_ino
    put_u16(&mut image, sb + 88, 128); // inode_size
    put_u32(&mut image, sb + 96, INCOMPAT_FILETYPE);

    let table = 2 * BLOCK_SIZE;
    // Group 0: full.
    put_u32(&mut image, table, 3);
    put_u32(&mut image, table + 4, 4);
    put_u32(&mut image, table + 8, 5);
    // Group 1: two free blocks (bits 6 and 7) and one free inode (bit 7).
    let second = table + 32;
    put_u32(&mut image, second, 10);
    put_u32(&mut image, second + 4, 11);
    put_u32(&mut image, second + 8, 12);
    put_u16(&mut image, second + 12, 2);
    put_u16(&mut image, second + 14, 1);
    put_u16(&mut image, second + 28, 1);

    for block in [3usize, 4, 10, 11] {
        image[block * BLOCK_SIZE..(block + 1) * BLOCK_SIZE].fill(0xFF);
    }
    image[10 * BLOCK_SIZE] = 0x3F;
    image[11 * BLOCK_SIZE] = 0x7F;
    image
}

fn mount() -> Ext4<MemoryDevice> {
    Ext4::mount(MemoryDevice::new(image(), 512)).unwrap()
}

#[test]
fn allocates_contiguous_run_in_a_later_group() {
    let mut filesystem = mount();
    assert_eq!(filesystem.group_count(), 2);
    assert_eq!(filesystem.allocate_blocks(2).unwrap(), 15);
    assert_eq!(filesystem.groups()[0].free_blocks, 0);
    assert_eq!(filesystem.groups()[1].free_blocks, 0);
    assert_eq!(filesystem.superblock().free_blocks_count(), 0);
    let device = filesystem.device();
    assert_eq!(device.data[10 * BLOCK_SIZE], 0xFF);

    filesystem.free_blocks(15, 2).unwrap();
    assert_eq!(filesystem.groups()[1].free_blocks, 2);
    assert_eq!(filesystem.superblock().free_blocks_count(), 2);
    let device = filesystem.device();
    assert_eq!(device.data[10 * BLOCK_SIZE], 0x3F);

    assert_eq!(
        filesystem.free_blocks(15, 2).unwrap_err(),
        WriteError::Filesystem(Error::Corrupted)
    );
    assert_eq!(
        filesystem.allocate_blocks(3).unwrap_err(),
        WriteError::NoSpace
    );
    assert_eq!(
        filesystem.free_blocks(0, 1).unwrap_err(),
        WriteError::Filesystem(Error::OutOfBounds)
    );
}

#[test]
fn allocates_inode_in_a_later_group() {
    let mut filesystem = mount();
    let ino = filesystem.allocate_inode().unwrap();
    assert_eq!(ino, 16);
    assert_eq!(filesystem.groups()[0].free_inodes, 0);
    assert_eq!(filesystem.groups()[1].free_inodes, 0);
    assert_eq!(filesystem.superblock().free_inodes_count, 0);
    assert_eq!(filesystem.groups()[1].itable_unused, 0);
    let device = filesystem.device();
    assert_eq!(device.data[11 * BLOCK_SIZE], 0xFF);
    assert_eq!(
        filesystem.allocate_inode().unwrap_err(),
        WriteError::NoSpace
    );

    filesystem.free_inode(ino).unwrap();
    assert_eq!(filesystem.groups()[1].free_inodes, 1);
    assert_eq!(filesystem.superblock().free_inodes_count, 1);
    assert_eq!(filesystem.groups()[1].itable_unused, 1);
    let device = filesystem.device();
    assert_eq!(device.data[11 * BLOCK_SIZE], 0x7F);
    assert_eq!(
        u32_at(&device.data, 12 * BLOCK_SIZE + 7 * 128 + 20),
        u32::MAX
    );
    assert_eq!(
        filesystem.free_inode(ino).unwrap_err(),
        WriteError::Filesystem(Error::Corrupted)
    );
    assert_eq!(
        filesystem.free_inode(1).unwrap_err(),
        WriteError::Filesystem(Error::InvalidInode)
    );
}

#[test]
fn run_search_and_bit_helpers() {
    assert!(bit_get(&[0b0000_0010], 1));
    assert!(!bit_get(&[0b0000_0010], 0));
    assert!(!bit_get(&[0b0000_0010], 100));
    assert_eq!(find_run(&[0b0000_0110], 0, 8, 2), Some(3));
    assert_eq!(find_run(&[0], 0, 8, 8), Some(0));
    assert_eq!(find_run(&[0], 0, 8, 9), None);
    assert_eq!(find_run(&[0xFF], 0, 8, 1), None);
    assert_eq!(find_run(&[0], 0, 8, 0), None);
    assert_eq!(find_run(&[0], 8, 8, 1), None);
    assert_eq!(trailing_zeroes(&[0x0F], 8), 4);
    assert_eq!(trailing_zeroes(&[0xFF], 8), 0);
    assert_eq!(trailing_zeroes(&[0], 8), 8);
    assert_eq!(trailing_zeroes(&[0], 0), 0);
}

#[test]
fn mmp_filesystems_reject_writes() {
    let mut raw = image();
    let features = super::u32_at(&raw, 1024 + 96) | INCOMPAT_MMP;
    put_u32(&mut raw, 1024 + 96, features);
    let mut filesystem = Ext4::mount(MemoryDevice::new(raw, 512)).unwrap();
    assert!(filesystem.superblock().feature_incompat & INCOMPAT_MMP != 0);
    assert_eq!(
        filesystem.allocate_block().unwrap_err(),
        WriteError::Filesystem(Error::UnsupportedFeature)
    );
    assert_eq!(
        filesystem.allocate_inode().unwrap_err(),
        WriteError::Filesystem(Error::UnsupportedFeature)
    );
    assert_eq!(
        filesystem.free_blocks(15, 2).unwrap_err(),
        WriteError::Filesystem(Error::UnsupportedFeature)
    );
}

#[test]
fn never_allocates_reserved_inodes_in_later_groups() {
    let mut raw = image();
    raw[11 * BLOCK_SIZE] = 0x7E; // bits 0 (ino 9) and 7 (ino 16) free
    put_u16(&mut raw, 2 * BLOCK_SIZE + 32 + 14, 2);
    put_u32(&mut raw, 1024 + 16, 2);
    let mut filesystem = Ext4::mount(MemoryDevice::new(raw, 512)).unwrap();
    assert_eq!(filesystem.allocate_inode().unwrap(), 16);
    assert_eq!(filesystem.groups()[1].free_inodes, 1);
    assert_eq!(
        filesystem.allocate_inode().unwrap_err(),
        WriteError::NoSpace
    );
    let device = filesystem.device();
    assert_eq!(device.data[11 * BLOCK_SIZE], 0xFE);
}
