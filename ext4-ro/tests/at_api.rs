// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 X Linux contributors
//
//! Host tests for the inode-addressed mutation API (`*_at`).

#![allow(clippy::unwrap_used, clippy::expect_used)]

mod common;

use common::{FileDevice, fixture, fsck};
use ext4_ro::{CreateOptions, Error, Ext4, WriteError};

fn options() -> CreateOptions {
    CreateOptions {
        mode: 0o640,
        uid: 1000,
        gid: 1000,
        time: 1_700_000_000,
    }
}

#[test]
fn inode_addressed_mutations_round_trip_and_pass_fsck() {
    let Some(fixture) = fixture() else {
        return;
    };
    let mut filesystem = Ext4::mount(FileDevice::open(&fixture.image, 512)).unwrap();
    let options = options();
    let dir = filesystem.mkdir_at(2, "dir", &options).unwrap();
    let other = filesystem.mkdir_at(2, "other", &options).unwrap();
    let file = filesystem.create_file_at(dir.ino, "a", &options).unwrap();
    let data = b"inode-addressed payload";
    filesystem
        .write_file_at(file.ino, 0, data, options.time + 1)
        .unwrap();
    let link = filesystem
        .symlink_at(dir.ino, "link", "a", &options)
        .unwrap();
    assert_eq!(filesystem.readlink_ino(link.ino).unwrap(), b"a");

    let linked = filesystem
        .hardlink_at(file.ino, dir.ino, "alias", options.time + 2)
        .unwrap();
    assert_eq!(linked.links_count, 2);
    assert_eq!(filesystem.read_file("/dir/a").unwrap(), data);

    filesystem
        .rename_at(dir.ino, "alias", other.ino, "b", options.time + 3)
        .unwrap();
    assert_eq!(filesystem.read_file("/other/b").unwrap(), data);
    assert_eq!(filesystem.lookup(other.ino, "b").unwrap().ino, file.ino);

    // Renaming to another hard link of the same inode is a no-op.
    filesystem
        .create_file_at(other.ino, "alias2", &options)
        .unwrap();
    let alias2 = filesystem.lookup(other.ino, "alias2").unwrap();
    filesystem
        .unlink_at(other.ino, "alias2", options.time + 4)
        .unwrap();
    let noop = filesystem
        .rename_at(other.ino, "b", dir.ino, "a", options.time + 5)
        .unwrap();
    assert_eq!(noop.ino, file.ino);
    assert_eq!(noop.links_count, 2);

    // Error cases keep typed namespace errors.
    assert_eq!(
        filesystem
            .create_file_at(2, "bad/name", &options)
            .unwrap_err(),
        WriteError::Filesystem(Error::InvalidName)
    );
    assert_eq!(
        filesystem.create_file_at(2, "..", &options).unwrap_err(),
        WriteError::Filesystem(Error::InvalidName)
    );
    assert_eq!(
        filesystem.create_file_at(2, "dir", &options).unwrap_err(),
        WriteError::AlreadyExists
    );
    assert_eq!(
        filesystem
            .create_file_at(file.ino, "child", &options)
            .unwrap_err(),
        WriteError::Filesystem(Error::NotADirectory)
    );
    assert_eq!(
        filesystem.unlink_at(2, "dir", options.time).unwrap_err(),
        WriteError::IsADirectory
    );
    assert_eq!(
        filesystem.rmdir_at(2, "other", options.time).unwrap_err(),
        WriteError::NotEmpty
    );
    assert_eq!(
        filesystem.rmdir_at(2, "missing", options.time).unwrap_err(),
        WriteError::Filesystem(Error::NotFound)
    );
    assert_eq!(
        filesystem
            .hardlink_at(dir.ino, 2, "dirlink", options.time)
            .unwrap_err(),
        WriteError::IsADirectory
    );
    assert_eq!(
        filesystem
            .rename_at(2, "missing", 2, "x", options.time)
            .unwrap_err(),
        WriteError::Filesystem(Error::NotFound)
    );
    assert_eq!(
        filesystem.mkdir_at(2, "dir", &options).unwrap_err(),
        WriteError::AlreadyExists
    );

    filesystem
        .unlink_at(dir.ino, "link", options.time + 6)
        .unwrap();
    filesystem
        .unlink_at(other.ino, "b", options.time + 7)
        .unwrap();
    assert_eq!(filesystem.lookup(dir.ino, "a").unwrap().ino, file.ino);
    filesystem
        .unlink_at(dir.ino, "a", options.time + 8)
        .unwrap();
    filesystem.rmdir_at(2, "dir", options.time + 9).unwrap();
    filesystem.rmdir_at(2, "other", options.time + 10).unwrap();
    let _ = alias2;
    filesystem.flush().unwrap();
    drop(filesystem);
    if let Some(result) = fsck(&fixture.image) {
        assert!(result.is_ok(), "{}", result.unwrap_err());
    }

    let mut read_only = Ext4::mount(FileDevice::open(&fixture.image, 512)).unwrap();
    assert!(read_only.stat("/dir").is_err());
    assert!(read_only.stat("/other").is_err());
    assert!(
        read_only
            .readdir("/")
            .unwrap()
            .iter()
            .all(|entry| entry.name != b"dir")
    );
}
