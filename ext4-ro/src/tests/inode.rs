// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 X Linux contributors

use super::{put_u16, put_u32};
use crate::inode::{ENCRYPT_FL, EXTENTS_FL, INLINE_DATA_FL};
use crate::{Error, FileType, Inode};

fn base_inode() -> [u8; 256] {
    let mut raw = [0u8; 256];
    put_u16(&mut raw, 0, 0o100644);
    put_u16(&mut raw, 2, 1000);
    put_u32(&mut raw, 4, 16);
    put_u16(&mut raw, 24, 1000);
    put_u16(&mut raw, 26, 1);
    put_u32(&mut raw, 28, 8);
    put_u32(&mut raw, 100, 7);
    put_u16(&mut raw, 128, 32);
    put_u32(&mut raw, 156, 42);
    raw
}

#[test]
fn parses_regular_inode() {
    let raw = base_inode();
    let inode = Inode::parse(13, &raw).unwrap();
    assert_eq!(inode.ino, 13);
    assert_eq!(inode.mode, 0o100644);
    assert_eq!(inode.uid, 1000);
    assert_eq!(inode.gid, 1000);
    assert_eq!(inode.size, 16);
    assert_eq!(inode.links_count, 1);
    assert_eq!(inode.blocks, 8);
    assert_eq!(inode.generation, 7);
    assert_eq!(inode.extra_isize, 32);
    assert_eq!(inode.projid, 42);
    assert_eq!(inode.file_type(), Some(FileType::Regular));
    assert!(inode.is_regular());
    assert_eq!(inode.permissions(), 0o644);
    inode.validate().unwrap();
}

#[test]
fn combines_64bit_size_blocks_and_ids() {
    let mut raw = base_inode();
    put_u32(&mut raw, 108, 1);
    put_u16(&mut raw, 116, 2);
    put_u16(&mut raw, 120, 0x1234);
    put_u16(&mut raw, 122, 0x5678);
    let inode = Inode::parse(20, &raw).unwrap();
    assert_eq!(inode.size, (1u64 << 32) | 16);
    assert_eq!(inode.blocks, (2u64 << 32) | 8);
    assert_eq!(inode.uid, (0x1234u32 << 16) | 1000);
    assert_eq!(inode.gid, (0x5678u32 << 16) | 1000);
}

#[test]
fn rejects_deleted_and_invalid_inodes() {
    let mut raw = base_inode();
    put_u16(&mut raw, 26, 0);
    assert_eq!(
        Inode::parse(13, &raw).unwrap().validate().unwrap_err(),
        Error::DeletedInode
    );

    let mut raw = base_inode();
    put_u32(&mut raw, 20, 123);
    assert_eq!(
        Inode::parse(13, &raw).unwrap().validate().unwrap_err(),
        Error::DeletedInode
    );

    let mut raw = base_inode();
    put_u16(&mut raw, 0, 0);
    assert_eq!(
        Inode::parse(13, &raw).unwrap().validate().unwrap_err(),
        Error::InvalidInode
    );

    assert_eq!(
        Inode::parse(0, &base_inode())
            .unwrap()
            .validate()
            .unwrap_err(),
        Error::InvalidInode
    );
}

#[test]
fn rejects_inline_data_and_encryption() {
    let mut raw = base_inode();
    put_u32(&mut raw, 32, INLINE_DATA_FL);
    assert_eq!(
        Inode::parse(13, &raw).unwrap().validate().unwrap_err(),
        Error::UnsupportedFeature
    );

    let mut raw = base_inode();
    put_u32(&mut raw, 32, ENCRYPT_FL);
    assert_eq!(
        Inode::parse(13, &raw).unwrap().validate().unwrap_err(),
        Error::UnsupportedFeature
    );
}

#[test]
fn recognizes_extent_flag() {
    let mut raw = base_inode();
    put_u32(&mut raw, 32, EXTENTS_FL);
    let inode = Inode::parse(13, &raw).unwrap();
    assert_ne!(inode.flags & EXTENTS_FL, 0);
}

#[test]
fn detects_fast_and_slow_symlinks() {
    let mut raw = base_inode();
    put_u16(&mut raw, 0, 0o120777);
    put_u32(&mut raw, 4, 9);
    put_u32(&mut raw, 28, 0);
    raw[40..49].copy_from_slice(b"hello.txt");
    let inode = Inode::parse(15, &raw).unwrap();
    assert!(inode.is_symlink());
    assert!(inode.is_fast_symlink());
    assert_eq!(&inode.block[..9], b"hello.txt");

    put_u32(&mut raw, 28, 8);
    let slow = Inode::parse(15, &raw).unwrap();
    assert!(slow.is_symlink());
    assert!(!slow.is_fast_symlink());

    put_u32(&mut raw, 28, 0);
    put_u32(&mut raw, 4, 60);
    let boundary = Inode::parse(15, &raw).unwrap();
    assert!(!boundary.is_fast_symlink());
}

#[test]
fn file_type_mapping() {
    assert_eq!(FileType::from_mode(0o040755), Some(FileType::Directory));
    assert_eq!(FileType::from_mode(0o120777), Some(FileType::Symlink));
    assert_eq!(FileType::from_mode(0o010644), Some(FileType::Fifo));
    assert_eq!(FileType::from_mode(0o060644), Some(FileType::Block));
    assert_eq!(FileType::from_mode(0o020644), Some(FileType::Character));
    assert_eq!(FileType::from_mode(0o140644), Some(FileType::Socket));
    assert_eq!(FileType::from_mode(0), None);
    assert_eq!(FileType::from_dir_type(2), FileType::Directory);
    assert_eq!(FileType::from_dir_type(7), FileType::Symlink);
    assert_eq!(FileType::from_dir_type(0), FileType::Unknown);
}

#[test]
fn rejects_short_inode_buffer() {
    assert_eq!(
        Inode::parse(2, &[0u8; 64]).unwrap_err(),
        Error::InvalidArgument
    );
}

#[test]
fn encodes_inode_fields_round_trip() {
    let mut inode = Inode::parse(13, &base_inode()).unwrap();
    inode.uid = 0x1234_5678;
    inode.gid = 0x9abc_def0;
    inode.size = (1u64 << 32) + 4096;
    inode.blocks = (3u64 << 32) + 17;
    inode.projid = 77;
    inode.extra_isize = 32;
    inode.flags = EXTENTS_FL;
    inode.block[0] = 0x0A;
    inode.block[59] = 0xF3;

    let mut raw = [0u8; 256];
    raw[124..126].copy_from_slice(&0xBEEFu16.to_le_bytes());
    raw[130..132].copy_from_slice(&0xCAFEu16.to_le_bytes());
    inode.encode(&mut raw).unwrap();
    assert_eq!(&raw[124..126], &0xBEEFu16.to_le_bytes());
    assert_eq!(&raw[130..132], &0xCAFEu16.to_le_bytes());
    let round = Inode::parse(13, &raw).unwrap();
    assert_eq!(round.mode, inode.mode);
    assert_eq!(round.uid, inode.uid);
    assert_eq!(round.gid, inode.gid);
    assert_eq!(round.size, inode.size);
    assert_eq!(round.blocks, inode.blocks);
    assert_eq!(round.links_count, inode.links_count);
    assert_eq!(round.flags, inode.flags);
    assert_eq!(round.generation, inode.generation);
    assert_eq!(round.block, inode.block);
    assert_eq!(round.extra_isize, 32);
    assert_eq!(round.projid, 77);

    let mut raw128 = [0u8; 128];
    inode.encode(&mut raw128).unwrap();
    let small = Inode::parse(13, &raw128).unwrap();
    assert_eq!(small.extra_isize, 0);
    assert_eq!(small.uid, inode.uid);
    assert_eq!(small.blocks, inode.blocks);
}
