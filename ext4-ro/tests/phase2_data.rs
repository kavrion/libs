// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 X Linux contributors
//
//! Host tests for phase-2 data operations: truncate, growth and multi-extent.

#![allow(clippy::unwrap_used, clippy::expect_used)]

mod common;

use common::{FileDevice, entry_names, fixture, fsck};
use ext4_ro::{CreateOptions, Error, Ext4, WriteError};
use std::path::Path;

fn options() -> CreateOptions {
    CreateOptions {
        mode: 0o750,
        uid: 1000,
        gid: 1000,
        time: 1_700_000_000,
    }
}

fn mount(path: &Path) -> Ext4<FileDevice> {
    Ext4::mount(FileDevice::open(path, 512)).unwrap()
}

fn check_image(path: &Path) {
    if let Some(result) = fsck(path) {
        assert!(result.is_ok(), "{}", result.unwrap_err());
    }
}

fn names(filesystem: &mut Ext4<FileDevice>, path: &str) -> Vec<String> {
    entry_names(&filesystem.readdir(path).unwrap())
}

fn pattern(len: usize, seed: u8) -> Vec<u8> {
    (0..len)
        .map(|index| (index as u8).wrapping_mul(37).wrapping_add(seed))
        .collect()
}

#[test]
fn truncate_shrinks_and_grows_with_zeroes() {
    let Some(fixture) = fixture() else {
        return;
    };
    let mut filesystem = mount(&fixture.image);
    let free_blocks = filesystem.superblock().free_blocks_count();
    let free_inodes = filesystem.superblock().free_inodes_count;
    let data = pattern(5 * 4096 + 123, 9);
    let inode = filesystem
        .create_file_with_data("/data.bin", &options(), &data)
        .unwrap();
    assert_eq!(filesystem.superblock().free_blocks_count(), free_blocks - 6);

    let shrunk = filesystem
        .set_len(inode.ino, 2 * 4096, options().time)
        .unwrap();
    assert_eq!(shrunk.size, 2 * 4096);
    assert_eq!(shrunk.blocks, 2 * 8);
    assert_eq!(filesystem.superblock().free_blocks_count(), free_blocks - 2);
    assert_eq!(filesystem.read_file("/data.bin").unwrap(), data[..2 * 4096]);

    let target = 4 * 4096 + 500;
    let grown = filesystem
        .set_len(inode.ino, target as u64, options().time)
        .unwrap();
    assert_eq!(grown.size, target as u64);
    assert_eq!(filesystem.superblock().free_blocks_count(), free_blocks - 5);
    let content = filesystem.read_file("/data.bin").unwrap();
    assert_eq!(content.len(), target);
    assert_eq!(&content[..2 * 4096], &data[..2 * 4096]);
    assert!(content[2 * 4096..].iter().all(|byte| *byte == 0));

    let partial = 2 * 4096 + 100;
    filesystem
        .truncate("/data.bin", partial as u64, options().time)
        .unwrap();
    let content = filesystem.read_file("/data.bin").unwrap();
    assert_eq!(content.len(), partial);
    assert!(content[2 * 4096..].iter().all(|byte| *byte == 0));
    assert_eq!(filesystem.superblock().free_blocks_count(), free_blocks - 3);

    let empty = filesystem.set_len(inode.ino, 0, options().time).unwrap();
    assert_eq!(empty.size, 0);
    assert_eq!(empty.blocks, 0);
    assert_eq!(filesystem.read_file("/data.bin").unwrap(), b"");
    assert_eq!(filesystem.superblock().free_blocks_count(), free_blocks);
    assert_eq!(
        filesystem.truncate("/", 10, options().time).unwrap_err(),
        WriteError::Filesystem(Error::NotAFile)
    );
    filesystem.unlink("/data.bin", options().time).unwrap();
    assert_eq!(filesystem.superblock().free_inodes_count, free_inodes);
    filesystem.flush().unwrap();
    drop(filesystem);
    check_image(&fixture.image);
}

#[test]
fn directory_growth_and_compaction() {
    let Some(fixture) = fixture() else {
        return;
    };
    let path = fixture.base.join("grow-dir.ext4");
    if !common::make_raw_image(
        &path,
        "8M",
        &["-b", "1024", "-I", "256", "-O", "^has_journal"],
    ) {
        return;
    }
    let mut filesystem = mount(&path);
    let root_before = filesystem.stat("/").unwrap();
    for index in 0..90 {
        let name = format!("/file-{index:03}.txt");
        filesystem
            .create_file_with_data(&name, &options(), b"x")
            .unwrap();
    }
    let root = filesystem.stat("/").unwrap();
    assert!(
        root.size > root_before.size,
        "directory should have grown ({} -> {})",
        root_before.size,
        root.size
    );
    let listed = names(&mut filesystem, "/");
    for index in 0..90 {
        assert!(listed.contains(&format!("file-{index:03}.txt")));
    }
    assert_eq!(filesystem.read_file("/file-042.txt").unwrap(), b"x");
    for index in (0..90).step_by(2) {
        let name = format!("/file-{index:03}.txt");
        filesystem.unlink(&name, options().time).unwrap();
    }
    let listed = names(&mut filesystem, "/");
    assert!(!listed.contains(&"file-000.txt".to_string()));
    assert!(listed.contains(&"file-001.txt".to_string()));
    // Empty every appended block again: the slots must remain reusable and the
    // directory must stay fsck-clean (directories are never shrunk).
    for index in (1..90).step_by(2) {
        let name = format!("/file-{index:03}.txt");
        filesystem.unlink(&name, options().time).unwrap();
    }
    let listed = names(&mut filesystem, "/");
    assert!(!listed.iter().any(|name| name.starts_with("file-")));
    assert!(filesystem.stat("/").unwrap().size > root_before.size);
    filesystem
        .create_file_with_data("/survivor.txt", &options(), b"ok")
        .unwrap();
    filesystem.flush().unwrap();
    drop(filesystem);
    check_image(&path);

    let mut read_only = mount(&path);
    assert_eq!(read_only.read_file("/survivor.txt").unwrap(), b"ok");
    assert!(
        !names(&mut read_only, "/")
            .iter()
            .any(|name| name.starts_with("file-"))
    );
}

#[test]
fn multi_extent_files_and_truncate_rebuild() {
    let Some(fixture) = fixture() else {
        return;
    };
    let path = fixture.base.join("multiextent.ext4");
    if !common::make_raw_image(
        &path,
        "8M",
        &["-b", "1024", "-I", "256", "-O", "^has_journal"],
    ) {
        return;
    }
    let mut filesystem = mount(&path);
    let filler = filesystem.groups()[0].free_blocks;
    if filler < 256 {
        return;
    }
    // Consume the whole first-group free run, then punch single-block holes so
    // the next file cannot be mapped as one contiguous extent.
    let Ok(run) = filesystem.allocate_blocks(filler) else {
        return;
    };
    for index in 0..64u64 {
        filesystem.free_block(run + index * 2 + 1).unwrap();
    }
    let data = pattern(128 * 1024, 17);
    let inode = filesystem
        .create_file_with_data("/fragmented.bin", &options(), &data)
        .unwrap();
    assert_eq!(inode.size, data.len() as u64);
    // Extent-tree leaves are charged in i_blocks on top of the data blocks.
    assert!(
        inode.blocks > 128 * 2,
        "expected extent tree metadata in i_blocks, got {}",
        inode.blocks
    );
    assert_eq!(filesystem.read_file("/fragmented.bin").unwrap(), data);
    for index in 0..64u64 {
        filesystem.free_block(run + index * 2).unwrap();
    }
    filesystem.free_blocks(run + 128, filler - 128).unwrap();

    filesystem
        .set_len(inode.ino, 32 * 1024, options().time)
        .unwrap();
    assert_eq!(
        filesystem.read_file("/fragmented.bin").unwrap(),
        data[..32 * 1024]
    );
    let grown = filesystem
        .set_len(inode.ino, (128 * 1024) as u64, options().time)
        .unwrap();
    assert_eq!(grown.size, 128 * 1024);
    let content = filesystem.read_file("/fragmented.bin").unwrap();
    assert_eq!(&content[..32 * 1024], &data[..32 * 1024]);
    assert!(content[32 * 1024..].iter().all(|byte| *byte == 0));
    filesystem.flush().unwrap();
    drop(filesystem);
    check_image(&path);

    let mut read_only = mount(&path);
    let content = read_only.read_file("/fragmented.bin").unwrap();
    assert_eq!(content.len(), 128 * 1024);
    assert!(content[32 * 1024..].iter().all(|byte| *byte == 0));
}

#[test]
fn out_of_space_rollbacks_leave_no_trace() {
    let Some(fixture) = fixture() else {
        return;
    };
    let path = fixture.base.join("full.ext4");
    if !common::make_raw_image(
        &path,
        "4M",
        &["-b", "1024", "-I", "256", "-O", "^has_journal"],
    ) {
        return;
    }
    let mut filesystem = mount(&path);
    let small = filesystem
        .create_file_with_data("/small.bin", &options(), b"keep")
        .unwrap();
    let free_blocks = filesystem.superblock().free_blocks_count();
    let free_inodes = filesystem.superblock().free_inodes_count;
    let reserve = 32u64.min(free_blocks / 2);
    let data = pattern(((free_blocks - reserve) as usize) * 1024, 23);
    filesystem
        .create_file_with_data("/filler.bin", &options(), &data)
        .unwrap();
    // Consume the reserve with one-block files. Every allocated block stays
    // referenced by an inode, so the resulting full image is fsck-clean.
    let mut index = 0usize;
    while filesystem.superblock().free_blocks_count() > 0 && index < 200 {
        let name = format!("/fill-{index:02}.bin");
        if filesystem
            .create_file_with_data(&name, &options(), &[0u8; 1024])
            .is_err()
        {
            break;
        }
        index += 1;
    }
    if filesystem.superblock().free_blocks_count() != 0 {
        return;
    }
    let full_inodes = filesystem.superblock().free_inodes_count;

    assert_eq!(
        filesystem.mkdir("/dir", &options()).unwrap_err(),
        WriteError::NoSpace
    );
    assert_eq!(
        filesystem
            .create_file_with_data("/new.bin", &options(), b"two blocks")
            .unwrap_err(),
        WriteError::NoSpace
    );
    let slow_target = "x".repeat(200);
    assert_eq!(
        filesystem
            .symlink("/slow", &slow_target, &options())
            .unwrap_err(),
        WriteError::NoSpace
    );
    assert_eq!(
        filesystem
            .set_len(small.ino, 10 * 1024, options().time)
            .unwrap_err(),
        WriteError::NoSpace
    );
    assert_eq!(filesystem.stat("/small.bin").unwrap().size, 4);
    assert_eq!(filesystem.superblock().free_blocks_count(), 0);
    assert_eq!(filesystem.superblock().free_inodes_count, full_inodes);
    let listed = names(&mut filesystem, "/");
    assert!(!listed.contains(&"dir".to_string()));
    assert!(!listed.contains(&"new.bin".to_string()));
    assert!(!listed.contains(&"slow".to_string()));
    filesystem.flush().unwrap();
    drop(filesystem);
    check_image(&path);
    let mut read_only = mount(&path);
    assert_eq!(read_only.read_file("/small.bin").unwrap(), b"keep");
    assert_eq!(read_only.superblock().free_inodes_count, full_inodes);
    assert!(free_inodes > full_inodes);
}

#[test]
fn legacy_mutations_use_direct_and_indirect_maps() {
    let Some(fixture) = fixture() else {
        return;
    };
    let Some(legacy) = fixture.legacy.as_ref() else {
        return;
    };
    let mut filesystem = mount(legacy);
    assert_eq!(filesystem.block_size(), 1024);
    filesystem.mkdir("/ldir", &options()).unwrap();
    let data = pattern(15 * 1024 + 7, 29);
    let file = filesystem
        .create_file_with_data("/ldir/legacy.bin", &options(), &data)
        .unwrap();
    assert_eq!(filesystem.read_file("/ldir/legacy.bin").unwrap(), data);
    let shrunk = filesystem
        .set_len(file.ino, 13 * 1024, options().time)
        .unwrap();
    assert_eq!(shrunk.size, 13 * 1024);
    assert_eq!(
        filesystem.read_file("/ldir/legacy.bin").unwrap(),
        data[..13 * 1024]
    );
    let long_target = format!("{}legacy.bin", "./".repeat(40));
    let link = filesystem
        .symlink("/ldir/link", &long_target, &options())
        .unwrap();
    assert!(link.blocks > 0);
    assert_eq!(
        filesystem.read_file("/ldir/link").unwrap(),
        data[..13 * 1024]
    );
    filesystem
        .hardlink("/ldir/legacy.bin", "/ldir/hard", options().time)
        .unwrap();
    filesystem
        .unlink("/ldir/legacy.bin", options().time)
        .unwrap();
    assert_eq!(
        filesystem.read_file("/ldir/hard").unwrap(),
        data[..13 * 1024]
    );
    assert_eq!(
        filesystem.rmdir("/ldir", options().time).unwrap_err(),
        WriteError::NotEmpty
    );
    filesystem.unlink("/ldir/hard", options().time).unwrap();
    filesystem.unlink("/ldir/link", options().time).unwrap();
    filesystem.rmdir("/ldir", options().time).unwrap();
    filesystem.flush().unwrap();
    drop(filesystem);
    check_image(legacy);

    let mut read_only = mount(legacy);
    assert!(names(&mut read_only, "/").contains(&"lost+found".to_string()));
    assert_eq!(read_only.stat("/ldir").unwrap_err(), Error::NotFound);
}
