// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 X Linux contributors

use super::{MemoryDevice, put_u16, put_u32, synthetic_image, synthetic_superblock};
use crate::superblock::*;
use crate::{EXT4_SUPER_MAGIC, Error, Ext4};

fn check(raw: &[u8]) -> Result<Superblock, Error> {
    let superblock = Superblock::parse(raw)?;
    superblock.validate()?;
    Ok(superblock)
}

#[test]
fn parses_valid_geometry() {
    let raw = synthetic_superblock();
    let superblock = check(&raw).unwrap();
    assert_eq!(superblock.block_size().unwrap(), 4096);
    assert_eq!(superblock.inode_size(), 256);
    assert_eq!(superblock.blocks_count(), 128);
    assert_eq!(superblock.group_count().unwrap(), 1);
    assert_eq!(superblock.desc_size().unwrap(), 64);
    assert!(superblock.has_journal());
}

#[test]
fn rejects_bad_magic() {
    let mut raw = synthetic_superblock();
    put_u16(&mut raw, 56, 0x1234);
    assert_eq!(Superblock::parse(&raw).unwrap_err(), Error::BadMagic);
}

#[test]
fn rejects_short_buffer() {
    assert_eq!(
        Superblock::parse(&[0u8; 128]).unwrap_err(),
        Error::InvalidArgument
    );
}

#[test]
fn rejects_bad_block_size() {
    let mut raw = synthetic_superblock();
    put_u32(&mut raw, 24, 7);
    assert_eq!(check(&raw).unwrap_err(), Error::UnsupportedBlockSize);
}

#[test]
fn rejects_bad_inode_size() {
    let mut raw = synthetic_superblock();
    put_u16(&mut raw, 88, 64);
    assert_eq!(check(&raw).unwrap_err(), Error::InvalidSuperblock);
}

#[test]
fn rejects_bad_first_data_block() {
    let mut raw = synthetic_superblock();
    put_u32(&mut raw, 20, 1);
    assert_eq!(check(&raw).unwrap_err(), Error::InvalidSuperblock);
}

#[test]
fn rejects_bad_group_geometry() {
    let mut raw = synthetic_superblock();
    put_u32(&mut raw, 32, 0);
    assert_eq!(check(&raw).unwrap_err(), Error::InvalidSuperblock);

    let mut raw = synthetic_superblock();
    put_u32(&mut raw, 40, 0);
    assert_eq!(check(&raw).unwrap_err(), Error::InvalidSuperblock);
}

#[test]
fn rejects_unclean_states() {
    let mut raw = synthetic_superblock();
    put_u16(&mut raw, 58, 0);
    assert_eq!(check(&raw).unwrap_err(), Error::NotClean);

    let mut raw = synthetic_superblock();
    put_u16(&mut raw, 58, STATE_VALID | STATE_ERROR);
    assert_eq!(check(&raw).unwrap_err(), Error::NotClean);
}

#[test]
fn rejects_recovery_and_unsupported_features() {
    let mut raw = synthetic_superblock();
    put_u32(&mut raw, 96, INCOMPAT_RECOVER);
    assert_eq!(check(&raw).unwrap_err(), Error::NeedsRecovery);

    for feature in [
        INCOMPAT_INLINE_DATA,
        INCOMPAT_ENCRYPT,
        INCOMPAT_CASEFOLD,
        INCOMPAT_META_BG,
        INCOMPAT_COMPRESSION,
        INCOMPAT_JOURNAL_DEV,
        INCOMPAT_DIRDATA,
        0x8000_0000,
    ] {
        let mut raw = synthetic_superblock();
        let current = super::u32_at(&raw, 96);
        put_u32(&mut raw, 96, current | feature);
        assert_eq!(
            check(&raw).unwrap_err(),
            Error::UnsupportedFeature,
            "feature {feature:#x} should be rejected"
        );
    }
}

#[test]
fn rejects_bigalloc() {
    let mut raw = synthetic_superblock();
    let current = super::u32_at(&raw, 100);
    put_u32(&mut raw, 100, current | RO_COMPAT_BIGALLOC);
    assert_eq!(check(&raw).unwrap_err(), Error::UnsupportedFeature);
}

#[test]
fn supports_metadata_csum_without_validating_it() {
    let mut raw = synthetic_superblock();
    put_u32(&mut raw, 1020, 0xDEAD_BEEF);
    assert!(check(&raw).is_ok());
}

#[test]
fn revision_zero_uses_legacy_sizes() {
    let mut raw = synthetic_superblock();
    put_u32(&mut raw, 76, 0);
    put_u16(&mut raw, 88, 0);
    put_u32(&mut raw, 96, 0);
    put_u16(&mut raw, 254, 0);
    let superblock = check(&raw).unwrap();
    assert_eq!(superblock.inode_size(), 128);
    assert_eq!(superblock.desc_size().unwrap(), 32);
}

#[test]
fn desc_size_is_32_or_64() {
    let mut raw = synthetic_superblock();
    put_u32(&mut raw, 96, 0);
    put_u16(&mut raw, 254, 64);
    assert_eq!(check(&raw).unwrap().desc_size().unwrap(), 32);

    let mut raw = synthetic_superblock();
    put_u16(&mut raw, 254, 48);
    assert_eq!(check(&raw).unwrap_err(), Error::UnsupportedFeature);
}

#[test]
fn reads_64bit_counts() {
    let mut raw = synthetic_superblock();
    put_u32(&mut raw, 4, 1);
    put_u32(&mut raw, 336, 1);
    put_u32(&mut raw, 344, 7);
    let superblock = check(&raw).unwrap();
    assert_eq!(superblock.blocks_count(), (1u64 << 32) + 1);
    assert_eq!(superblock.free_blocks_count(), (7u64 << 32) | 32);
    assert!(superblock.group_count().unwrap() >= 131_072);
}

#[test]
fn group_count_covers_last_partial_group() {
    let mut raw = synthetic_superblock();
    put_u32(&mut raw, 4, 65_537);
    let superblock = check(&raw).unwrap();
    assert_eq!(superblock.group_count().unwrap(), 3);
}

#[test]
fn label_and_uuid() {
    let superblock = check(&synthetic_superblock()).unwrap();
    assert_eq!(superblock.label(), b"ext4-ro-test");
    assert_eq!(superblock.label_str().unwrap(), "ext4-ro-test");
    assert_eq!(superblock.uuid()[0], 0x10);
    assert_eq!(superblock.uuid()[15], 0xEF);
    assert_eq!(superblock.magic, EXT4_SUPER_MAGIC);
}

#[test]
fn mounts_synthetic_image() {
    let image = synthetic_image();
    let device = MemoryDevice::new(image, 512);
    let filesystem = Ext4::mount(device).unwrap();
    assert_eq!(filesystem.block_size(), 4096);
    assert_eq!(filesystem.group_count(), 1);
    assert_eq!(filesystem.desc_size(), 64);
    assert_eq!(filesystem.groups().len(), 1);
    assert_eq!(filesystem.groups()[0].inode_table, 3);
    assert_eq!(filesystem.label(), b"ext4-ro-test");
}

#[test]
fn mount_rejects_bad_magic() {
    let mut image = synthetic_image();
    put_u16(&mut image, 1024 + 56, 0);
    let device = MemoryDevice::new(image, 512);
    assert_eq!(Ext4::mount(device).err().unwrap(), Error::BadMagic);
}

#[test]
fn mount_rejects_truncated_image() {
    let device = MemoryDevice::new(vec![0u8; 1536], 512);
    assert_eq!(Ext4::mount(device).err().unwrap(), Error::Io);
}

#[test]
fn mount_rejects_invalid_device_block_size() {
    let device = MemoryDevice::new(synthetic_image(), 1234);
    assert_eq!(Ext4::mount(device).err().unwrap(), Error::InvalidArgument);
}

#[test]
fn encodes_counts_and_preserves_unknown_fields() {
    let mut raw = synthetic_superblock();
    raw[264..268].copy_from_slice(&[1, 2, 3, 4]);
    raw[500..504].copy_from_slice(b"opts");
    let mut superblock = Superblock::parse(&raw).unwrap();
    superblock.set_free_blocks_count(1234).unwrap();
    superblock.set_free_inodes_count(99);
    let mut out = raw;
    superblock.encode_into(&mut out).unwrap();
    assert_eq!(&out[264..268], &[1, 2, 3, 4]);
    assert_eq!(&out[500..504], b"opts");
    assert_eq!(super::u32_at(&out, 12), 1234);
    assert_eq!(super::u32_at(&out, 16), 99);
    let parsed = Superblock::parse(&out).unwrap();
    assert_eq!(parsed.free_blocks_count(), 1234);
    assert_eq!(parsed.free_inodes_count, 99);
    assert_eq!(parsed.checksum_seed, superblock.checksum_seed);

    let high = (7u64 << 32) | 1234;
    superblock.set_free_blocks_count(high).unwrap();
    let mut out = raw;
    superblock.encode_into(&mut out).unwrap();
    let parsed = Superblock::parse(&out).unwrap();
    assert_eq!(parsed.free_blocks_count(), high);
    assert_eq!(super::u32_at(&out, 344), 7);
}

#[test]
fn rejects_32bit_free_block_overflow() {
    let mut raw = synthetic_superblock();
    put_u32(&mut raw, 96, 0);
    let mut superblock = Superblock::parse(&raw).unwrap();
    assert_eq!(
        superblock
            .set_free_blocks_count(u64::from(u32::MAX) + 1)
            .unwrap_err(),
        Error::Corrupted
    );
}
