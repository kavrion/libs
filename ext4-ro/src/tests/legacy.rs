// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 X Linux contributors

use super::{MemorySource, put_u32};
use crate::Error;
use crate::inode::map_legacy;

#[test]
fn maps_direct_blocks() {
    let mut i_block = [0u8; 60];
    put_u32(&mut i_block, 0, 5);
    put_u32(&mut i_block, 44, 16);
    let mut source = MemorySource::new(1024, 64);
    assert_eq!(map_legacy(&mut source, &i_block, 0).unwrap(), Some(5));
    assert_eq!(map_legacy(&mut source, &i_block, 11).unwrap(), Some(16));
    assert_eq!(map_legacy(&mut source, &i_block, 12).unwrap(), None);
}

#[test]
fn maps_single_indirect() {
    let mut i_block = [0u8; 60];
    put_u32(&mut i_block, 48, 20);
    let mut source = MemorySource::new(1024, 64);
    put_u32(source.block(20), 0, 30);
    put_u32(source.block(20), 4, 31);
    assert_eq!(map_legacy(&mut source, &i_block, 12).unwrap(), Some(30));
    assert_eq!(map_legacy(&mut source, &i_block, 13).unwrap(), Some(31));
    assert_eq!(map_legacy(&mut source, &i_block, 14).unwrap(), None);
    assert_eq!(map_legacy(&mut source, &i_block, 12 + 256).unwrap(), None);
}

#[test]
fn maps_double_indirect() {
    let mut i_block = [0u8; 60];
    put_u32(&mut i_block, 52, 21);
    let mut source = MemorySource::new(1024, 64);
    put_u32(source.block(21), 0, 22);
    put_u32(source.block(22), 0, 40);
    put_u32(source.block(22), 4, 41);
    assert_eq!(
        map_legacy(&mut source, &i_block, 12 + 256).unwrap(),
        Some(40)
    );
    assert_eq!(
        map_legacy(&mut source, &i_block, 12 + 256 + 1).unwrap(),
        Some(41)
    );
    assert_eq!(
        map_legacy(&mut source, &i_block, 12 + 256 + 512).unwrap(),
        None
    );
}

#[test]
fn maps_triple_indirect() {
    let mut i_block = [0u8; 60];
    put_u32(&mut i_block, 56, 23);
    let mut source = MemorySource::new(1024, 64);
    put_u32(source.block(23), 0, 24);
    put_u32(source.block(24), 0, 25);
    put_u32(source.block(25), 0, 50);
    let logical = 12 + 256 + 256 * 256;
    assert_eq!(
        map_legacy(&mut source, &i_block, logical).unwrap(),
        Some(50)
    );
    assert_eq!(map_legacy(&mut source, &i_block, u64::MAX).unwrap(), None);
}

#[test]
fn rejects_out_of_bounds_pointers() {
    let mut i_block = [0u8; 60];
    put_u32(&mut i_block, 0, 100);
    let mut source = MemorySource::new(1024, 64);
    assert_eq!(
        map_legacy(&mut source, &i_block, 0).unwrap_err(),
        Error::Corrupted
    );

    let mut i_block = [0u8; 60];
    put_u32(&mut i_block, 48, 100);
    assert_eq!(
        map_legacy(&mut source, &i_block, 12).unwrap_err(),
        Error::Corrupted
    );
}

#[test]
fn sparse_indirect_trees_are_zeroes() {
    let mut i_block = [0u8; 60];
    put_u32(&mut i_block, 52, 21);
    let mut source = MemorySource::new(1024, 64);
    put_u32(source.block(21), 0, 0);
    assert_eq!(map_legacy(&mut source, &i_block, 12 + 256).unwrap(), None);
}
