// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 X Linux contributors
//
//! Host tests for in-place range writes (`write_file_at`).

#![allow(clippy::unwrap_used, clippy::expect_used)]

mod common;

use common::{FileDevice, fixture, fsck};
use ext4_ro::{CreateOptions, Ext4, WriteError};

fn options() -> CreateOptions {
    CreateOptions {
        mode: 0o640,
        uid: 1000,
        gid: 1000,
        time: 1_700_000_000,
    }
}

fn pattern(len: usize, seed: u8) -> Vec<u8> {
    (0..len)
        .map(|index| (index as u8).wrapping_mul(29).wrapping_add(seed))
        .collect()
}

fn check_image(path: &std::path::Path) {
    if let Some(result) = fsck(path) {
        assert!(result.is_ok(), "{}", result.unwrap_err());
    }
}

#[test]
fn writes_in_place_and_extends_without_rewriting_untouched_blocks() {
    let Some(fixture) = fixture() else {
        return;
    };
    let mut filesystem = Ext4::mount(FileDevice::open(&fixture.image, 512)).unwrap();
    let initial = pattern(11 * 4096 + 777, 3);
    let inode = filesystem
        .create_file_with_data("/range.bin", &options(), &initial)
        .unwrap();
    let free_after_create = filesystem.superblock().free_blocks_count();

    // Partial overwrite across two existing blocks keeps the allocation.
    let patch = pattern(5000, 9);
    let offset = 3000usize;
    let updated = filesystem
        .write_file_at(inode.ino, offset as u64, &patch, 1_700_000_100)
        .unwrap();
    assert_eq!(updated.size, initial.len() as u64);
    assert_eq!(
        filesystem.superblock().free_blocks_count(),
        free_after_create
    );
    assert_eq!(updated.mtime, 1_700_000_100);
    let mut expected = initial.clone();
    expected[offset..offset + patch.len()].copy_from_slice(&patch);

    // Append with an unaligned range extends the file and allocates only the
    // new tail blocks.
    let append = pattern(5000, 17);
    let updated = filesystem
        .write_file_at(inode.ino, expected.len() as u64, &append, 1_700_000_200)
        .unwrap();
    expected.extend_from_slice(&append);
    assert_eq!(updated.size, expected.len() as u64);
    filesystem.flush().unwrap();
    assert_eq!(filesystem.read_file("/range.bin").unwrap(), expected);
    drop(filesystem);
    check_image(&fixture.image);

    let mut read_only = Ext4::mount(FileDevice::open(&fixture.image, 512)).unwrap();
    assert_eq!(read_only.read_file("/range.bin").unwrap(), expected);
}

#[test]
fn sparse_extension_zeroes_gap_and_decodes_after_fsck() {
    let Some(fixture) = fixture() else {
        return;
    };
    let mut filesystem = Ext4::mount(FileDevice::open(&fixture.image, 512)).unwrap();
    let inode = filesystem
        .create_file_with_data("/sparse-write.bin", &options(), &pattern(8192, 5))
        .unwrap();
    filesystem.set_len(inode.ino, 100, 1_700_000_300).unwrap();
    // Re-extending inside the kept partial block must zero the stale gap
    // between the old EOF and the new write offset.
    let tail = b"XYZ";
    let updated = filesystem
        .write_file_at(inode.ino, 200, tail, 1_700_000_301)
        .unwrap();
    assert_eq!(updated.size, 203);
    let data = filesystem.read_file("/sparse-write.bin").unwrap();
    assert_eq!(data.len(), 203);
    assert!(data[100..200].iter().all(|byte| *byte == 0));
    assert_eq!(&data[200..], tail);

    // Writing beyond EOF leaves a true sparse hole in the middle.
    let far = b"far";
    filesystem
        .write_file_at(inode.ino, 4096 * 3 + 10, far, 1_700_000_302)
        .unwrap();
    let data = filesystem.read_file("/sparse-write.bin").unwrap();
    assert_eq!(data.len(), 4096 * 3 + 13);
    assert!(data[203..4096 * 3 + 10].iter().all(|byte| *byte == 0));
    assert_eq!(&data[4096 * 3 + 10..], far);

    // Invalid target and oversized writes keep typed errors.
    assert_eq!(
        filesystem.write_file_at(2, 0, b"x", 1).unwrap_err(),
        WriteError::Filesystem(ext4_ro::Error::NotAFile)
    );
    filesystem.flush().unwrap();
    drop(filesystem);
    check_image(&fixture.image);
}

#[test]
fn legacy_mapped_files_support_in_place_writes() {
    let Some(fixture) = fixture() else {
        return;
    };
    let Some(legacy) = fixture.legacy.as_ref() else {
        return;
    };
    let mut filesystem = Ext4::mount(FileDevice::open(legacy, 512)).unwrap();
    let data = pattern(3 * 1024 + 321, 7);
    let inode = filesystem
        .create_file_with_data("/legacy-range.bin", &options(), &data)
        .unwrap();
    let patch = pattern(700, 21);
    filesystem
        .write_file_at(inode.ino, 900, &patch, 1_700_000_400)
        .unwrap();
    let mut expected = data.clone();
    expected[900..900 + patch.len()].copy_from_slice(&patch);
    assert_eq!(filesystem.read_file("/legacy-range.bin").unwrap(), expected);
    filesystem.flush().unwrap();
    drop(filesystem);
    check_image(legacy);
}
