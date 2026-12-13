// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 X Linux contributors
//
//! Host tests for phase-2 write support.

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
fn mkdir_and_rmdir_round_trip() {
    let Some(fixture) = fixture() else {
        return;
    };
    let mut filesystem = mount(&fixture.image);
    let free_blocks = filesystem.superblock().free_blocks_count();
    let free_inodes = filesystem.superblock().free_inodes_count;
    let root_links = filesystem.stat("/").unwrap().links_count;

    let a = filesystem.mkdir("/a", &options()).unwrap();
    assert!(a.is_dir());
    assert_eq!(a.links_count, 2);
    assert_eq!(a.size, 4096);
    assert_eq!(a.uid, 1000);
    assert_eq!(filesystem.stat("/").unwrap().links_count, root_links + 1);
    filesystem.mkdir("/a/b", &options()).unwrap();
    assert_eq!(filesystem.stat("/a").unwrap().links_count, 3);
    assert_eq!(filesystem.stat("/a/b/..").unwrap().ino, a.ino);
    assert_eq!(names(&mut filesystem, "/a/b"), vec![".", ".."]);
    assert_eq!(filesystem.superblock().free_blocks_count(), free_blocks - 2);
    assert_eq!(filesystem.superblock().free_inodes_count, free_inodes - 2);
    assert_eq!(
        filesystem.rmdir("/a", options().time).unwrap_err(),
        WriteError::NotEmpty
    );
    assert_eq!(
        filesystem.mkdir("/a/b", &options()).unwrap_err(),
        WriteError::AlreadyExists
    );
    filesystem.rmdir("/a/b", options().time).unwrap();
    assert_eq!(filesystem.stat("/a").unwrap().links_count, 2);
    filesystem.rmdir("/a", options().time).unwrap();
    assert_eq!(filesystem.stat("/").unwrap().links_count, root_links);
    assert_eq!(filesystem.superblock().free_blocks_count(), free_blocks);
    assert_eq!(filesystem.superblock().free_inodes_count, free_inodes);
    assert_eq!(
        filesystem.rmdir("/a", options().time).unwrap_err(),
        WriteError::Filesystem(Error::NotFound)
    );

    filesystem.mkdir("/c", &options()).unwrap();
    assert_eq!(
        filesystem.unlink("/c", options().time).unwrap_err(),
        WriteError::IsADirectory
    );
    filesystem.rmdir("/c", options().time).unwrap();
    filesystem.create_file("/file", &options()).unwrap();
    assert_eq!(
        filesystem.rmdir("/file", options().time).unwrap_err(),
        WriteError::Filesystem(Error::NotADirectory)
    );
    filesystem.unlink("/file", options().time).unwrap();
    assert_eq!(filesystem.stat("/file").unwrap_err(), Error::NotFound);
    filesystem.flush().unwrap();
    drop(filesystem);
    check_image(&fixture.image);

    let mut read_only = mount(&fixture.image);
    assert!(names(&mut read_only, "/").contains(&"lost+found".to_string()));
}

#[test]
fn symlink_fast_and_slow() {
    let Some(fixture) = fixture() else {
        return;
    };
    let mut filesystem = mount(&fixture.image);
    let data = b"symlink target data\n";
    filesystem
        .create_file_with_data("/target.txt", &options(), data)
        .unwrap();
    let fast = filesystem
        .symlink("/fast", "target.txt", &options())
        .unwrap();
    assert!(fast.is_symlink());
    assert!(fast.is_fast_symlink());
    assert_eq!(fast.blocks, 0);
    assert_eq!(fast.size, 10);
    let long_target = format!("{}target.txt", "./".repeat(40));
    let slow = filesystem
        .symlink("/slow", &long_target, &options())
        .unwrap();
    assert!(slow.is_symlink());
    assert!(!slow.is_fast_symlink());
    assert!(slow.size > 60);
    assert!(slow.blocks > 0);
    assert_eq!(filesystem.readlink("/fast").unwrap(), b"target.txt");
    assert_eq!(
        filesystem.readlink("/slow").unwrap(),
        long_target.as_bytes()
    );
    assert_eq!(filesystem.read_file("/fast").unwrap(), data);
    assert_eq!(filesystem.read_file("/slow").unwrap(), data);
    assert_eq!(
        filesystem
            .symlink("/fast", "again", &options())
            .unwrap_err(),
        WriteError::AlreadyExists
    );
    assert_eq!(
        filesystem
            .symlink("/empty-target", "", &options())
            .unwrap_err(),
        WriteError::Filesystem(Error::InvalidArgument)
    );
    filesystem.flush().unwrap();
    drop(filesystem);
    check_image(&fixture.image);

    let mut read_only = mount(&fixture.image);
    assert_eq!(read_only.readlink("/fast").unwrap(), b"target.txt");
    assert_eq!(read_only.readlink("/slow").unwrap(), long_target.as_bytes());
    assert_eq!(read_only.lstat("/slow").unwrap().ino, slow.ino);
}

#[test]
fn hardlink_and_unlink_accounting() {
    let Some(fixture) = fixture() else {
        return;
    };
    let mut filesystem = mount(&fixture.image);
    let free_blocks = filesystem.superblock().free_blocks_count();
    let free_inodes = filesystem.superblock().free_inodes_count;
    filesystem.mkdir("/links", &options()).unwrap();
    let data = pattern(5000, 5);
    let file = filesystem
        .create_file_with_data("/file", &options(), &data)
        .unwrap();
    let second = filesystem
        .hardlink("/file", "/links/second", options().time)
        .unwrap();
    assert_eq!(second.ino, file.ino);
    assert_eq!(second.links_count, 2);
    let third = filesystem
        .hardlink("/links/second", "/links/third", options().time)
        .unwrap();
    assert_eq!(third.links_count, 3);
    assert_eq!(filesystem.read_file("/links/third").unwrap(), data);
    filesystem.unlink("/file", options().time).unwrap();
    assert_eq!(filesystem.stat("/links/second").unwrap().links_count, 2);
    assert_eq!(filesystem.read_file("/links/second").unwrap(), data);
    assert_eq!(
        filesystem
            .hardlink("/missing", "/links/x", options().time)
            .unwrap_err(),
        WriteError::Filesystem(Error::NotFound)
    );
    assert_eq!(
        filesystem
            .hardlink("/links", "/links/dir", options().time)
            .unwrap_err(),
        WriteError::IsADirectory
    );
    filesystem.unlink("/links/second", options().time).unwrap();
    filesystem.unlink("/links/third", options().time).unwrap();
    assert_eq!(
        filesystem
            .unlink("/links/third", options().time)
            .unwrap_err(),
        WriteError::Filesystem(Error::NotFound)
    );
    filesystem.rmdir("/links", options().time).unwrap();
    assert_eq!(filesystem.superblock().free_blocks_count(), free_blocks);
    assert_eq!(filesystem.superblock().free_inodes_count, free_inodes);
    filesystem.flush().unwrap();
    drop(filesystem);
    check_image(&fixture.image);
}

#[test]
fn rename_files_across_directories_and_replace() {
    let Some(fixture) = fixture() else {
        return;
    };
    let mut filesystem = mount(&fixture.image);
    filesystem.mkdir("/a", &options()).unwrap();
    filesystem.mkdir("/b", &options()).unwrap();
    filesystem
        .create_file_with_data("/a/file", &options(), b"one")
        .unwrap();
    filesystem
        .create_file_with_data("/b/existing", &options(), b"two")
        .unwrap();
    filesystem
        .rename("/a/file", "/a/renamed", options().time)
        .unwrap();
    assert_eq!(filesystem.read_file("/a/renamed").unwrap(), b"one");
    let moved = filesystem
        .rename("/a/renamed", "/b/moved", options().time)
        .unwrap();
    assert_eq!(moved.ino, filesystem.stat("/b/moved").unwrap().ino);
    assert_eq!(filesystem.read_file("/b/moved").unwrap(), b"one");
    assert!(!names(&mut filesystem, "/a").contains(&"renamed".to_string()));
    let free_before = filesystem.superblock().free_inodes_count;
    filesystem
        .rename("/b/moved", "/b/existing", options().time)
        .unwrap();
    assert_eq!(filesystem.read_file("/b/existing").unwrap(), b"one");
    assert_eq!(filesystem.superblock().free_inodes_count, free_before + 1);
    assert_eq!(
        filesystem
            .rename("/b/missing", "/b/other", options().time)
            .unwrap_err(),
        WriteError::Filesystem(Error::NotFound)
    );
    // Renaming onto another hard link of the same inode is a no-op.
    filesystem
        .hardlink("/b/existing", "/b/alias", options().time)
        .unwrap();
    let same = filesystem
        .rename("/b/existing", "/b/alias", options().time)
        .unwrap();
    assert_eq!(same.links_count, 2);
    assert_eq!(filesystem.stat("/b/alias").unwrap().links_count, 2);
    filesystem.flush().unwrap();
    drop(filesystem);
    check_image(&fixture.image);
}

#[test]
fn rename_directories_updates_dotdot_and_links() {
    let Some(fixture) = fixture() else {
        return;
    };
    let mut filesystem = mount(&fixture.image);
    filesystem.mkdir("/a", &options()).unwrap();
    let b = filesystem.mkdir("/b", &options()).unwrap();
    filesystem.mkdir("/a/sub", &options()).unwrap();
    assert_eq!(filesystem.stat("/a").unwrap().links_count, 3);
    assert_eq!(filesystem.stat("/b").unwrap().links_count, 2);
    filesystem
        .rename("/a/sub", "/b/sub", options().time)
        .unwrap();
    assert_eq!(filesystem.stat("/a").unwrap().links_count, 2);
    assert_eq!(filesystem.stat("/b").unwrap().links_count, 3);
    assert_eq!(filesystem.stat("/b/sub/..").unwrap().ino, b.ino);
    assert_eq!(
        filesystem
            .rename("/b", "/b/sub/inside", options().time)
            .unwrap_err(),
        WriteError::InvalidRename
    );
    assert_eq!(
        filesystem
            .rename("/b/sub", "/b/sub/inside", options().time)
            .unwrap_err(),
        WriteError::InvalidRename
    );
    let file = filesystem.create_file("/f", &options()).unwrap();
    assert_eq!(
        filesystem
            .rename("/b/sub", "/f", options().time)
            .unwrap_err(),
        WriteError::Filesystem(Error::NotADirectory)
    );
    assert_eq!(
        filesystem
            .rename("/f", "/b/sub", options().time)
            .unwrap_err(),
        WriteError::IsADirectory
    );
    assert_eq!(filesystem.stat("/f").unwrap().ino, file.ino);
    filesystem
        .create_file_with_data("/b/sub/inside", &options(), b"x")
        .unwrap();
    filesystem.mkdir("/b/empty", &options()).unwrap();
    filesystem
        .create_file_with_data("/b/empty/blocker", &options(), b"x")
        .unwrap();
    assert_eq!(filesystem.stat("/b").unwrap().links_count, 4);
    assert_eq!(
        filesystem
            .rename("/b/sub", "/b/empty", options().time)
            .unwrap_err(),
        WriteError::NotEmpty
    );
    filesystem
        .unlink("/b/empty/blocker", options().time)
        .unwrap();
    filesystem.unlink("/b/sub/inside", options().time).unwrap();
    let sub = filesystem.stat("/b/sub").unwrap();
    let replaced = filesystem
        .rename("/b/sub", "/b/empty", options().time)
        .unwrap();
    assert_eq!(replaced.ino, sub.ino);
    assert_eq!(filesystem.stat("/b/empty").unwrap().ino, sub.ino);
    // Two subdirectories became one: b loses a link.
    assert_eq!(filesystem.stat("/b").unwrap().links_count, 3);
    filesystem
        .rename("/b/empty", "/b/renamed", options().time)
        .unwrap();
    assert_eq!(filesystem.stat("/b/renamed/..").unwrap().ino, b.ino);
    filesystem.flush().unwrap();
    drop(filesystem);
    check_image(&fixture.image);

    let mut read_only = mount(&fixture.image);
    assert!(read_only.stat("/b/renamed").unwrap().is_dir());
    assert_eq!(read_only.stat("/f").unwrap().ino, file.ino);
}
