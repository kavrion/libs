// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 X Linux contributors

use super::{put_u16, put_u32, synthetic_superblock};
use crate::checksum::{
    bitmap_csum, checksum_seed, crc16, crc32c, crc32c_zeros, dirblock_set, group_desc_set,
    inode_csum, inode_set_csum, superblock_set,
};
use crate::dir::DIR_TAIL_FILETYPE;
use crate::superblock::{RO_COMPAT_GDT_CSUM, RO_COMPAT_METADATA_CSUM};
use crate::{Error, Superblock};

fn superblock() -> Superblock {
    Superblock::parse(&synthetic_superblock()).unwrap()
}

#[test]
fn known_crc_vectors() {
    assert_eq!(crc32c(0xFFFF_FFFF, b"123456789"), 0x1CF9_6D7C);
    assert_eq!(crc32c(0, b"123456789"), 0x58E3_FA20);
    assert_eq!(crc16(0xFFFF, b"123456789"), 0x4B37);
    assert_eq!(crc16(0, b"123456789"), 0xBB3D);
}

#[test]
fn zero_padding_matches_explicit_zeroes() {
    let zeroes = [0u8; 37];
    assert_eq!(
        crc32c_zeros(crc32c(0xFFFF_FFFF, b"seed"), zeroes.len()),
        crc32c(crc32c(0xFFFF_FFFF, b"seed"), &zeroes)
    );
}

#[test]
fn superblock_checksum_covers_first_1020_bytes() {
    let mut raw = synthetic_superblock();
    superblock_set(&mut raw).unwrap();
    let stored = u32::from_le_bytes(raw[1020..1024].try_into().unwrap());
    let expected = crc32c(0xFFFF_FFFF, &raw[..1020]);
    assert_eq!(stored, expected);
    raw[1000] ^= 0x55;
    let changed = crc32c(0xFFFF_FFFF, &raw[..1020]);
    assert_ne!(stored, changed);
}

#[test]
fn metadata_csum_group_descriptor_excludes_checksum_field() {
    let sb = superblock();
    assert!(sb.has_metadata_csum());
    let mut raw = [0u8; 64];
    put_u32(&mut raw, 0, 4);
    put_u32(&mut raw, 8, 5);
    put_u16(&mut raw, 12, 7);
    put_u16(&mut raw, 30, 0xBEEF);
    let first = group_desc_set(&sb, 3, &mut raw).unwrap();
    assert_eq!(u16::from_le_bytes([raw[30], raw[31]]), first as u16);
    let mut changed = raw;
    changed[30] ^= 0xFF;
    assert_eq!(group_desc_set(&sb, 3, &mut changed).unwrap(), first);
    changed[40] ^= 0x01;
    assert_ne!(group_desc_set(&sb, 3, &mut changed).unwrap(), first);
}

#[test]
fn legacy_gdt_csum_skips_two_checksum_bytes() {
    let mut raw_superblock = synthetic_superblock();
    let mut features = super::u32_at(&raw_superblock, 100);
    features &= !RO_COMPAT_METADATA_CSUM;
    features |= RO_COMPAT_GDT_CSUM;
    put_u32(&mut raw_superblock, 100, features);
    let sb = Superblock::parse(&raw_superblock).unwrap();
    assert!(sb.has_gdt_csum());
    assert!(!sb.has_metadata_csum());

    let mut raw = [0u8; 64];
    put_u16(&mut raw, 12, 7);
    put_u16(&mut raw, 30, 0x1234);
    let first = group_desc_set(&sb, 0, &mut raw).unwrap();
    assert!(first <= u32::from(u16::MAX));
    let mut changed = raw;
    changed[30] ^= 0xFF;
    changed[31] ^= 0xFF;
    assert_eq!(group_desc_set(&sb, 0, &mut changed).unwrap(), first);
    changed[50] ^= 0x01;
    assert_ne!(group_desc_set(&sb, 0, &mut changed).unwrap(), first);
}

#[test]
fn bitmap_checksums_cover_only_their_bitmap_bytes() {
    let mut raw_superblock = synthetic_superblock();
    put_u32(&mut raw_superblock, 36, 32768); // clusters_per_group
    put_u32(&mut raw_superblock, 40, 512); // inodes_per_group
    let sb = Superblock::parse(&raw_superblock).unwrap();
    let mut bitmap = [0u8; 4096];
    bitmap[100] = 0x55;
    bitmap[600] = 0xAA;
    let block = bitmap_csum(&sb, &bitmap, false).unwrap();
    let inode = bitmap_csum(&sb, &bitmap, true).unwrap();
    assert_eq!(block, crc32c(checksum_seed(&sb), &bitmap[..4096]));
    assert_eq!(inode, crc32c(checksum_seed(&sb), &bitmap[..64]));
    bitmap[0] ^= 1;
    assert_ne!(block, bitmap_csum(&sb, &bitmap, false).unwrap());
    assert_ne!(inode, bitmap_csum(&sb, &bitmap, true).unwrap());
}

#[test]
fn inode_checksum_round_trips_through_checksum_fields() {
    let sb = superblock();
    let mut raw = [0u8; 256];
    put_u16(&mut raw, 0, 0o100644);
    put_u16(&mut raw, 26, 1);
    put_u32(&mut raw, 100, 0xAABB_CCDD);
    put_u16(&mut raw, 128, 32);
    inode_set_csum(&sb, 42, &mut raw).unwrap();
    let stored = u32::from(u16::from_le_bytes([raw[124], raw[125]]))
        | u32::from(u16::from_le_bytes([raw[130], raw[131]])) << 16;
    let mut zeroed = raw;
    zeroed[124..126].fill(0);
    zeroed[130..132].fill(0);
    assert_eq!(inode_csum(&sb, 42, &zeroed).unwrap(), stored);
    assert_ne!(inode_csum(&sb, 43, &zeroed).unwrap(), stored);
}

#[test]
fn inode_checksum_covers_128_byte_reserved_bytes() {
    let sb = superblock();
    let mut raw = [0u8; 128];
    put_u32(&mut raw, 100, 9);
    inode_set_csum(&sb, 7, &mut raw).unwrap();
    let stored = u16::from_le_bytes([raw[124], raw[125]]);
    let mut zeroed = raw;
    zeroed[124..126].fill(0);
    let original = inode_csum(&sb, 7, &zeroed).unwrap();
    assert_eq!(original as u16, stored);
    raw[127] ^= 1;
    raw[124..126].fill(0);
    assert_ne!(inode_csum(&sb, 7, &raw).unwrap() as u16, stored);
}

#[test]
fn directory_tail_checksum_requires_tail_and_detects_changes() {
    let sb = superblock();
    let mut block = [0u8; 1024];
    put_u32(&mut block, 0, 42);
    put_u16(&mut block, 4, 1012);
    block[6] = 3;
    block[7] = 1;
    block[8..11].copy_from_slice(b"abc");
    let tail = 1024 - 12;
    put_u32(&mut block, tail, 0);
    put_u16(&mut block, tail + 4, 12);
    block[tail + 6] = 0;
    block[tail + 7] = DIR_TAIL_FILETYPE;
    dirblock_set(&sb, 42, 9, &mut block).unwrap();
    let stored = u32::from_le_bytes(block[1020..1024].try_into().unwrap());
    assert_ne!(stored, 0);
    block[8] ^= 1;
    dirblock_set(&sb, 42, 9, &mut block).unwrap();
    let changed = u32::from_le_bytes(block[1020..1024].try_into().unwrap());
    assert_ne!(stored, changed);
    let mut no_tail = [0u8; 1024];
    assert_eq!(
        dirblock_set(&sb, 42, 9, &mut no_tail).unwrap_err(),
        Error::Corrupted
    );
}
