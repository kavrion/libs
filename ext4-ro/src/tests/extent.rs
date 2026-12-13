// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 X Linux contributors

use super::{MemorySource, put_u16, put_u32};
use crate::Error;
use crate::extent::*;

fn header(node: &mut [u8], entries: u16, max: u16, depth: u16) {
    put_u16(node, 0, EXTENT_MAGIC);
    put_u16(node, 2, entries);
    put_u16(node, 4, max);
    put_u16(node, 6, depth);
    put_u32(node, 8, 0);
}

fn leaf_extent(node: &mut [u8], offset: usize, block: u32, len: u16, start: u64) {
    put_u32(node, offset, block);
    put_u16(node, offset + 4, len);
    put_u16(node, offset + 6, (start >> 32) as u16);
    put_u32(node, offset + 8, start as u32);
}

fn index(node: &mut [u8], offset: usize, block: u32, leaf: u64) {
    put_u32(node, offset, block);
    put_u32(node, offset + 4, leaf as u32);
    put_u16(node, offset + 8, (leaf >> 32) as u16);
    put_u16(node, offset + 10, 0);
}

#[test]
fn maps_leaf_extents_and_holes() {
    let mut i_block = [0u8; 60];
    header(&mut i_block, 1, 4, 0);
    leaf_extent(&mut i_block, 12, 0, 2, 3);
    let mut source = MemorySource::new(1024, 16);
    assert_eq!(map(&mut source, &i_block, 0).unwrap(), Some(3));
    assert_eq!(map(&mut source, &i_block, 1).unwrap(), Some(4));
    assert_eq!(map(&mut source, &i_block, 2).unwrap(), None);
}

#[test]
fn skips_unwritten_extents() {
    let mut i_block = [0u8; 60];
    header(&mut i_block, 1, 4, 0);
    leaf_extent(&mut i_block, 12, 0, 0x8003, 3);
    let mut source = MemorySource::new(1024, 16);
    assert_eq!(map(&mut source, &i_block, 0).unwrap(), None);
}

#[test]
fn rejects_out_of_bounds_extents() {
    let mut i_block = [0u8; 60];
    header(&mut i_block, 1, 4, 0);
    leaf_extent(&mut i_block, 12, 0, 2, 15);
    let mut source = MemorySource::new(1024, 16);
    assert_eq!(map(&mut source, &i_block, 0).unwrap_err(), Error::Corrupted);
}

#[test]
fn walks_one_level_of_indices() {
    let mut root = [0u8; 60];
    header(&mut root, 1, 4, 1);
    index(&mut root, 12, 0, 8);
    let mut source = MemorySource::new(1024, 16);
    let node = source.block(8);
    header(node, 1, 84, 0);
    leaf_extent(node, 12, 10, 2, 4);
    assert_eq!(map(&mut source, &root, 10).unwrap(), Some(4));
    assert_eq!(map(&mut source, &root, 11).unwrap(), Some(5));
    assert_eq!(map(&mut source, &root, 9).unwrap(), None);
    assert_eq!(map(&mut source, &root, 12).unwrap(), None);
}

#[test]
fn rejects_bad_child_depth() {
    let mut root = [0u8; 60];
    header(&mut root, 1, 4, 2);
    index(&mut root, 12, 0, 8);
    let mut source = MemorySource::new(1024, 16);
    header(source.block(8), 1, 84, 0);
    leaf_extent(source.block(8), 12, 10, 1, 4);
    assert_eq!(map(&mut source, &root, 0).unwrap_err(), Error::Corrupted);
}

#[test]
fn rejects_invalid_headers() {
    let mut raw = [0u8; 12];
    header(&mut raw, 1, 4, 0);
    put_u16(&mut raw, 0, 0);
    assert_eq!(ExtentHeader::parse(&raw, 4).unwrap_err(), Error::Corrupted);

    header(&mut raw, 5, 4, 0);
    assert_eq!(ExtentHeader::parse(&raw, 4).unwrap_err(), Error::Corrupted);

    header(&mut raw, 1, 4, 6);
    assert_eq!(ExtentHeader::parse(&raw, 4).unwrap_err(), Error::Corrupted);

    header(&mut raw, 1, 5, 0);
    assert_eq!(ExtentHeader::parse(&raw, 4).unwrap_err(), Error::Corrupted);

    assert_eq!(
        ExtentHeader::parse(&[], 4).unwrap_err(),
        Error::InvalidArgument
    );
}

#[test]
fn parses_extent_fields() {
    let mut raw = [0u8; 12];
    leaf_extent(&mut raw, 0, 9, 2, 0x1_1234_5678);
    let extent = Extent::parse(&raw).unwrap();
    assert_eq!(extent.block, 9);
    assert_eq!(extent.len_count(), 2);
    assert_eq!(extent.start(), 0x1_1234_5678);
    assert!(!extent.is_unwritten());

    leaf_extent(&mut raw, 0, 9, 0x8002, 0x1_1234_5678);
    let extent = Extent::parse(&raw).unwrap();
    assert_eq!(extent.len_count(), 2);
    assert!(extent.is_unwritten());

    leaf_extent(&mut raw, 0, 9, 0x8000, 0x1_1234_5678);
    let extent = Extent::parse(&raw).unwrap();
    assert_eq!(extent.len_count(), 32768);
    assert!(!extent.is_unwritten());

    leaf_extent(&mut raw, 0, 9, 0, 0);
    assert_eq!(Extent::parse(&raw).unwrap_err(), Error::Corrupted);
}

#[test]
fn rejects_zero_index_leaf() {
    let mut root = [0u8; 60];
    header(&mut root, 1, 4, 1);
    index(&mut root, 12, 0, 0);
    let mut source = MemorySource::new(1024, 16);
    assert_eq!(map(&mut source, &root, 0).unwrap_err(), Error::Corrupted);
}

#[test]
fn root_and_index_layout() {
    let mut raw = [0u8; 24];
    header(&mut raw, 1, 4, 1);
    index(&mut raw, 12, 0, 0);
    assert!(!ExtentHeader::parse(&raw, 4).unwrap().is_leaf());
    let index = ExtentIndex::parse(&raw[12..24]).unwrap();
    assert_eq!(index.leaf(), 0);
    assert_eq!(ExtentHeader::SIZE, 12);
    assert_eq!(Extent::SIZE, 12);
    assert_eq!(ExtentIndex::SIZE, 12);
    assert_eq!(ROOT_CAPACITY, 4);
    assert_eq!(MAX_DEPTH, 5);
}
