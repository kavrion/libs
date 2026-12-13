// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 X Linux contributors
//
//! Host tests against real ext4 images created with `mkfs.ext4`.

#![allow(clippy::unwrap_used, clippy::expect_used)]

mod common;

use common::{
    BIG_LEN, FileDevice, HELLO, NESTED, SPARSE_OFFSET, SPARSE_TAIL, big_pattern, entry_names,
    fixture, long_link_target, sparse_expected,
};
use ext4_ro::{Error, Ext4, FileType};
use std::fs;

fn mount_with(path: &std::path::Path, block_size: u32) -> Ext4<FileDevice> {
    Ext4::mount(FileDevice::open(path, block_size)).expect("mount image")
}

fn mount(path: &std::path::Path) -> Ext4<FileDevice> {
    mount_with(path, 512)
}

#[test]
fn image_sizes_and_superblock_metadata() {
    let Some(fixture) = fixture() else {
        return;
    };
    assert_eq!(
        fs::metadata(&fixture.image).unwrap().len(),
        16 * 1024 * 1024
    );
    let mut filesystem = mount(&fixture.image);
    assert_eq!(filesystem.block_size(), 4096);
    assert_eq!(filesystem.superblock().inode_size(), 256);
    assert_eq!(filesystem.superblock().blocks_count(), 4096);
    assert_eq!(filesystem.group_count(), 1);
    assert_eq!(filesystem.desc_size(), 64);
    assert_eq!(filesystem.label(), b"xlinux-ext4-ro");
    assert_eq!(filesystem.label_str().unwrap(), "xlinux-ext4-ro");
    assert_ne!(filesystem.uuid(), &[0u8; 16]);
    assert!(filesystem.superblock().has_journal());

    let root = filesystem.stat("/").unwrap();
    assert_eq!(root.ino, 2);
    assert!(root.is_dir());

    let mut device_4k = mount_with(&fixture.image, 4096);
    assert_eq!(device_4k.read_file("/hello.txt").unwrap(), HELLO);
}

#[test]
fn reads_files_and_metadata() {
    let Some(fixture) = fixture() else {
        return;
    };
    let mut filesystem = mount(&fixture.image);

    let hello = filesystem.stat("/hello.txt").unwrap();
    assert!(hello.ino > 10);
    assert_eq!(hello.size as usize, HELLO.len());
    assert_eq!(hello.permissions(), 0o644);
    assert_eq!(hello.links_count, 1);
    assert!(hello.is_regular());

    assert_eq!(filesystem.read_file("/hello.txt").unwrap(), HELLO);
    assert_eq!(filesystem.read_file("hello.txt").unwrap(), HELLO);
    assert_eq!(
        filesystem.read_file("./subdir/../hello.txt").unwrap(),
        HELLO
    );
    assert_eq!(filesystem.read_file("/subdir/nested.txt").unwrap(), NESTED);
    assert_eq!(filesystem.read_file("/empty.bin").unwrap(), b"");
    assert!(filesystem.read_file("/subdir").is_err());

    let mut output = b"junk".to_vec();
    filesystem
        .read_file_into("/subdir/nested.txt", &mut output)
        .unwrap();
    assert_eq!(output, NESTED);

    let mut partial = [0u8; 4];
    let read = filesystem.read_at(&hello, 6, &mut partial).unwrap();
    assert_eq!(read, 4);
    assert_eq!(&partial, b"from");
    let read = filesystem.read_at(&hello, 100, &mut partial).unwrap();
    assert_eq!(read, 0);
}

#[test]
fn readdir_lists_directories() {
    let Some(fixture) = fixture() else {
        return;
    };
    let mut filesystem = mount(&fixture.image);

    let root = filesystem.readdir("/").unwrap();
    let names = entry_names(&root);
    for expected in [
        ".",
        "..",
        "lost+found",
        "hello.txt",
        "subdir",
        "link",
        "abs-link",
        "long-link",
        "broken",
        "loop-a",
        "loop-b",
        "dirlink",
        "big.bin",
        "sparse.bin",
        "empty.bin",
    ] {
        assert!(
            names.iter().any(|name| name == expected),
            "missing entry {expected}"
        );
    }
    let hello = root
        .iter()
        .find(|entry| entry.name == b"hello.txt")
        .unwrap();
    assert_eq!(hello.file_type, FileType::Regular);
    let subdir = root.iter().find(|entry| entry.name == b"subdir").unwrap();
    assert_eq!(subdir.file_type, FileType::Directory);
    let link = root.iter().find(|entry| entry.name == b"link").unwrap();
    assert_eq!(link.file_type, FileType::Symlink);

    let subdir = filesystem.readdir("/subdir").unwrap();
    let names = entry_names(&subdir);
    assert!(names.contains(&".".to_string()));
    assert!(names.contains(&"..".to_string()));
    assert!(names.contains(&"nested.txt".to_string()));
    assert_eq!(filesystem.readdir("/dirlink").unwrap().len(), subdir.len());

    let inode = filesystem.lookup(2, "hello.txt").unwrap();
    assert_eq!(inode.ino, hello.inode);
    assert_eq!(
        filesystem.lookup(2, "missing").unwrap_err(),
        Error::NotFound
    );
    assert_eq!(filesystem.lookup(2, "").unwrap_err(), Error::InvalidName);
    assert_eq!(filesystem.lookup(2, "a/b").unwrap_err(), Error::InvalidName);
}

#[test]
fn resolves_symlinks() {
    let Some(fixture) = fixture() else {
        return;
    };
    let mut filesystem = mount(&fixture.image);

    assert_eq!(filesystem.readlink("/link").unwrap(), b"hello.txt");
    assert_eq!(filesystem.readlink("/abs-link").unwrap(), b"/hello.txt");
    assert_eq!(
        filesystem.readlink("/long-link").unwrap(),
        long_link_target().as_bytes()
    );
    assert_eq!(filesystem.readlink("/broken").unwrap(), b"missing.txt");
    assert_eq!(filesystem.readlink("/loop-a").unwrap(), b"loop-b");

    assert!(filesystem.lstat("/link").unwrap().is_symlink());
    assert!(filesystem.stat("/link").unwrap().is_regular());
    assert_eq!(filesystem.read_file("/link").unwrap(), HELLO);
    assert_eq!(filesystem.read_file("/abs-link").unwrap(), HELLO);
    assert_eq!(filesystem.read_file("/long-link").unwrap(), NESTED);
    assert_eq!(filesystem.read_file("/dirlink/nested.txt").unwrap(), NESTED);
    assert_eq!(filesystem.stat("/broken").unwrap_err(), Error::NotFound);
    assert_eq!(
        filesystem.stat("/loop-a").unwrap_err(),
        Error::TooManySymlinks
    );
    assert_eq!(
        filesystem.readlink("/hello.txt").unwrap_err(),
        Error::NotASymlink
    );
}

#[test]
fn reads_multi_megabyte_and_sparse_files() {
    let Some(fixture) = fixture() else {
        return;
    };
    let mut filesystem = mount(&fixture.image);

    let big = filesystem.read_file("/big.bin").unwrap();
    assert_eq!(big.len(), BIG_LEN);
    assert_eq!(big, big_pattern());

    let sparse = filesystem.read_file("/sparse.bin").unwrap();
    assert_eq!(sparse, sparse_expected());
    assert_eq!(sparse.len(), SPARSE_OFFSET + SPARSE_TAIL.len());
    assert!(sparse[..SPARSE_OFFSET].iter().all(|byte| *byte == 0));
    assert_eq!(&sparse[SPARSE_OFFSET..], SPARSE_TAIL);

    let inode = filesystem.stat("/big.bin").unwrap();
    let mut tail = vec![0u8; 100];
    let read = filesystem
        .read_at(&inode, (BIG_LEN - 10) as u64, &mut tail)
        .unwrap();
    assert_eq!(read, 10);
    assert_eq!(&tail[..10], &big_pattern()[BIG_LEN - 10..]);
}

#[test]
fn path_errors_do_not_escape_root() {
    let Some(fixture) = fixture() else {
        return;
    };
    let mut filesystem = mount(&fixture.image);

    assert_eq!(
        filesystem.read_file("/missing").unwrap_err(),
        Error::NotFound
    );
    assert_eq!(
        filesystem.read_file("/hello.txt/child").unwrap_err(),
        Error::NotADirectory
    );
    assert_eq!(
        filesystem.read_file("/subdir").unwrap_err(),
        Error::NotAFile
    );
    assert_eq!(
        filesystem.readdir("/hello.txt").unwrap_err(),
        Error::NotADirectory
    );
    assert_eq!(filesystem.stat("").unwrap_err(), Error::InvalidPath);
    assert_eq!(
        filesystem.stat("/bad\0name").unwrap_err(),
        Error::InvalidPath
    );
    let long_name = format!("/{}", "a".repeat(300));
    assert_eq!(filesystem.stat(&long_name).unwrap_err(), Error::NameTooLong);
    let long_path = format!("/{}", "a/".repeat(3000));
    assert_eq!(filesystem.stat(&long_path).unwrap_err(), Error::InvalidPath);

    assert_eq!(filesystem.read_file("/../../hello.txt").unwrap(), HELLO);
    assert_eq!(
        filesystem.read_file("/subdir/../../hello.txt").unwrap(),
        HELLO
    );
    assert_eq!(
        filesystem.read_file("/../outside").unwrap_err(),
        Error::NotFound
    );
    assert_eq!(filesystem.stat("/not-ext4").unwrap_err(), Error::NotFound);
}

#[test]
fn mounts_legacy_blocksize_and_indirect_image() {
    let Some(fixture) = fixture() else {
        return;
    };
    let Some(legacy) = fixture.legacy.as_ref() else {
        return;
    };
    assert_eq!(fs::metadata(legacy).unwrap().len(), 16 * 1024 * 1024);
    let mut filesystem = mount(legacy);
    assert_eq!(filesystem.block_size(), 1024);
    assert_eq!(filesystem.superblock().inode_size(), 256);
    assert_eq!(filesystem.desc_size(), 32);
    assert_eq!(filesystem.group_count(), 2);
    assert_eq!(filesystem.groups().len(), 2);

    assert_eq!(filesystem.read_file("/hello.txt").unwrap(), HELLO);
    assert_eq!(filesystem.read_file("/subdir/nested.txt").unwrap(), NESTED);
    assert_eq!(filesystem.read_file("/big.bin").unwrap(), big_pattern());
    assert_eq!(filesystem.read_file("/long-link").unwrap(), NESTED);
    assert!(filesystem.lstat("/link").unwrap().is_symlink());

    let mut device_4k = mount_with(legacy, 4096);
    assert_eq!(device_4k.read_file("/hello.txt").unwrap(), HELLO);
    assert_eq!(device_4k.read_file("/subdir/nested.txt").unwrap(), NESTED);
}

#[test]
fn rejects_non_ext4_images() {
    let Some(fixture) = fixture() else {
        return;
    };
    let path = fixture.base.join("zero.img");
    fs::write(&path, vec![0u8; 64 * 1024]).unwrap();
    assert_eq!(
        Ext4::mount(FileDevice::open(&path, 512)).err().unwrap(),
        Error::BadMagic
    );
}
