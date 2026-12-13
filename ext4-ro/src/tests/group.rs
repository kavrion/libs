// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 X Linux contributors

use super::{put_u16, put_u32};
use crate::Error;
use crate::GroupDesc;

#[test]
fn parses_64byte_descriptor() {
    let mut raw = [0u8; 64];
    put_u32(&mut raw, 0, 4);
    put_u32(&mut raw, 4, 5);
    put_u32(&mut raw, 8, 3);
    put_u16(&mut raw, 12, 10);
    put_u16(&mut raw, 14, 20);
    put_u16(&mut raw, 16, 2);
    put_u16(&mut raw, 18, 0x0004);
    put_u16(&mut raw, 28, 7);
    put_u16(&mut raw, 44, 1);
    put_u16(&mut raw, 46, 2);
    put_u16(&mut raw, 48, 3);
    put_u16(&mut raw, 50, 4);
    let group = GroupDesc::parse(&raw, 64, 128).unwrap();
    assert_eq!(group.block_bitmap, 4);
    assert_eq!(group.inode_bitmap, 5);
    assert_eq!(group.inode_table, 3);
    assert_eq!(group.free_blocks, (1 << 16) | 10);
    assert_eq!(group.free_inodes, (2 << 16) | 20);
    assert_eq!(group.used_dirs, (3 << 16) | 2);
    assert_eq!(group.itable_unused, (4 << 16) | 7);
    assert_eq!(group.flags, 0x0004);
}

#[test]
fn parses_32byte_descriptor() {
    let mut raw = [0u8; 32];
    put_u32(&mut raw, 0, 4);
    put_u32(&mut raw, 4, 5);
    put_u32(&mut raw, 8, 3);
    put_u16(&mut raw, 12, 10);
    put_u16(&mut raw, 14, 20);
    put_u16(&mut raw, 16, 2);
    put_u16(&mut raw, 18, 1);
    put_u16(&mut raw, 28, 7);
    let group = GroupDesc::parse(&raw, 32, 128).unwrap();
    assert_eq!(group.inode_table, 3);
    assert_eq!(group.free_blocks, 10);
    assert_eq!(group.free_inodes, 20);
    assert_eq!(group.used_dirs, 2);
    assert_eq!(group.itable_unused, 7);
    assert_eq!(group.flags, 1);
}

#[test]
fn rejects_invalid_descriptors() {
    let mut raw = [0u8; 64];
    put_u32(&mut raw, 0, 4);
    put_u32(&mut raw, 4, 5);
    put_u32(&mut raw, 8, 0);
    assert_eq!(
        GroupDesc::parse(&raw, 64, 128).unwrap_err(),
        Error::Corrupted
    );

    put_u32(&mut raw, 8, 128);
    assert_eq!(
        GroupDesc::parse(&raw, 64, 128).unwrap_err(),
        Error::Corrupted
    );

    put_u32(&mut raw, 8, 3);
    put_u32(&mut raw, 0, 200);
    assert_eq!(
        GroupDesc::parse(&raw, 64, 128).unwrap_err(),
        Error::Corrupted
    );

    assert_eq!(
        GroupDesc::parse(&raw, 48, 128).unwrap_err(),
        Error::InvalidArgument
    );
    assert_eq!(
        GroupDesc::parse(&raw[..16], 32, 128).unwrap_err(),
        Error::InvalidArgument
    );
}

#[test]
fn encodes_descriptors_round_trip() {
    let mut raw = [0u8; 64];
    put_u32(&mut raw, 0, 4);
    put_u32(&mut raw, 4, 5);
    put_u32(&mut raw, 8, 3);
    put_u16(&mut raw, 12, 10);
    put_u16(&mut raw, 14, 20);
    put_u16(&mut raw, 16, 2);
    put_u16(&mut raw, 18, 1);
    put_u16(&mut raw, 24, 0x1111);
    put_u16(&mut raw, 26, 0x2222);
    put_u16(&mut raw, 28, 7);
    put_u16(&mut raw, 44, 1);
    put_u16(&mut raw, 46, 2);
    put_u16(&mut raw, 48, 3);
    put_u16(&mut raw, 50, 4);
    put_u16(&mut raw, 56, 0x3333);
    put_u16(&mut raw, 58, 0x4444);
    let group = GroupDesc::parse(&raw, 64, 128).unwrap();
    let mut encoded = [0u8; 64];
    group.encode_into(&mut encoded, 64).unwrap();
    let round = GroupDesc::parse(&encoded, 64, 128).unwrap();
    assert_eq!(round, group);

    let mut raw32 = raw[..32].to_vec();
    let group32 = GroupDesc::parse(&raw32, 32, 128).unwrap();
    let mut encoded32 = vec![0u8; 32];
    group32.encode_into(&mut encoded32, 32).unwrap();
    assert_eq!(GroupDesc::parse(&encoded32, 32, 128).unwrap(), group32);
    raw32[20..24].copy_from_slice(&[9, 9, 9, 9]);
    assert_eq!(&encoded32[20..24], &[0, 0, 0, 0]);

    let mut overflow = group32;
    overflow.free_blocks = u32::from(u16::MAX) + 1;
    assert_eq!(
        overflow.encode_into(&mut encoded32, 32).unwrap_err(),
        Error::Corrupted
    );
}
