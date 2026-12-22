// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 X Linux contributors
//
//! Host tests for phase-1 ext4 write support.

#![allow(clippy::unwrap_used, clippy::expect_used)]

mod common;

use common::{FileDevice, fixture, fsck};
use ext4_ro::{CreateOptions, EXTENTS_FL, Error, Ext4, WriteError};
use std::fs;

fn options() -> CreateOptions {
    CreateOptions {
        mode: 0o640,
        uid: 1234,
        gid: 5678,
        time: 1_700_000_000,
    }
}

fn check_image(path: &std::path::Path) {
    if let Some(result) = fsck(path) {
        assert!(result.is_ok(), "{}", result.unwrap_err());
    }
}

#[test]
fn creates_empty_file() {
    let Some(fixture) = fixture() else {
        return;
    };
    let mut filesystem = Ext4::mount(FileDevice::open(&fixture.image, 512)).unwrap();
    let before = filesystem.superblock().free_inodes_count;
    let inode = filesystem.create_file("/created.txt", &options()).unwrap();
    assert!(inode.is_regular());
    assert_eq!(inode.size, 0);
    assert_eq!(inode.links_count, 1);
    assert_eq!(inode.permissions(), 0o640);
    assert_eq!(inode.uid, 1234);
    assert_eq!(inode.gid, 5678);
    assert_eq!(inode.mtime, 1_700_000_000);
    assert_ne!(inode.flags & EXTENTS_FL, 0);
    assert_eq!(filesystem.superblock().free_inodes_count, before - 1);
    assert_eq!(
        filesystem
            .create_file("/created.txt", &options())
            .unwrap_err(),
        WriteError::AlreadyExists
    );
    filesystem.flush().unwrap();
    drop(filesystem);

    check_image(&fixture.image);

    let mut read_only = Ext4::mount(FileDevice::open(&fixture.image, 512)).unwrap();
    let names: Vec<String> = read_only
        .readdir("/")
        .unwrap()
        .into_iter()
        .map(|entry| String::from_utf8_lossy(&entry.name).into_owned())
        .collect();
    assert!(names.contains(&"created.txt".to_string()));
    assert_eq!(read_only.read_file("/created.txt").unwrap(), b"");
    assert_eq!(read_only.stat("/created.txt").unwrap().ino, inode.ino);
    assert_eq!(
        fs::metadata(&fixture.image).unwrap().len(),
        16 * 1024 * 1024
    );
}

fn pattern(len: usize, seed: u8) -> Vec<u8> {
    (0..len)
        .map(|index| (index as u8).wrapping_mul(37).wrapping_add(seed))
        .collect()
}

#[test]
fn creates_and_writes_extent_file() {
    let Some(fixture) = fixture() else {
        return;
    };
    let data = pattern(3 * 4096 + 1234, 11);
    let mut filesystem = Ext4::mount(FileDevice::open(&fixture.image, 512)).unwrap();
    let before = filesystem.superblock().free_blocks_count();
    let inode = filesystem
        .create_file_with_data("/written.bin", &options(), &data)
        .unwrap();
    assert_eq!(inode.size, data.len() as u64);
    assert_ne!(inode.flags & EXTENTS_FL, 0);
    assert_eq!(inode.blocks, 4 * 8);
    assert_eq!(filesystem.superblock().free_blocks_count(), before - 4);
    filesystem.flush().unwrap();
    drop(filesystem);

    check_image(&fixture.image);

    let mut read_only = Ext4::mount(FileDevice::open(&fixture.image, 512)).unwrap();
    assert_eq!(read_only.read_file("/written.bin").unwrap(), data);
    let stat = read_only.stat("/written.bin").unwrap();
    assert_eq!(stat.ino, inode.ino);
    assert_eq!(stat.size, data.len() as u64);
    assert_eq!(stat.uid, 1234);
    assert_eq!(stat.gid, 5678);
    assert_eq!(stat.links_count, 1);
}

#[test]
fn writes_legacy_direct_and_single_indirect() {
    let Some(fixture) = fixture() else {
        return;
    };
    let Some(legacy) = fixture.legacy.as_ref() else {
        return;
    };
    let data = pattern(21 * 1024 + 17, 29);
    let mut filesystem = Ext4::mount(FileDevice::open(legacy, 512)).unwrap();
    let before = filesystem.superblock().free_blocks_count();
    let inode = filesystem
        .create_file_with_data("/legacy.bin", &options(), &data)
        .unwrap();
    assert_eq!(inode.flags & EXTENTS_FL, 0);
    assert_eq!(inode.size, data.len() as u64);
    // 22 data blocks + 1 single-indirect block, 2 sectors each.
    assert_eq!(inode.blocks, 23 * 2);
    assert_eq!(filesystem.superblock().free_blocks_count(), before - 23);
    filesystem.flush().unwrap();
    drop(filesystem);

    check_image(legacy);

    let mut read_only = Ext4::mount(FileDevice::open(legacy, 512)).unwrap();
    assert_eq!(read_only.read_file("/legacy.bin").unwrap(), data);
    assert_eq!(read_only.block_size(), 1024);
}

#[test]
fn bitmap_allocation_round_trips() {
    let Some(fixture) = fixture() else {
        return;
    };
    let mut filesystem = Ext4::mount(FileDevice::open(&fixture.image, 512)).unwrap();
    let free_blocks = filesystem.superblock().free_blocks_count();
    let free_inodes = filesystem.superblock().free_inodes_count;
    let group_blocks = filesystem.groups()[0].free_blocks;
    let group_inodes = filesystem.groups()[0].free_inodes;

    let run = filesystem.allocate_blocks(3).unwrap();
    assert!(run >= u64::from(filesystem.superblock().first_data_block));
    assert_eq!(filesystem.superblock().free_blocks_count(), free_blocks - 3);
    assert_eq!(filesystem.groups()[0].free_blocks, group_blocks - 3);
    let single = filesystem.allocate_block().unwrap();
    assert_ne!(single, run);
    assert_eq!(filesystem.superblock().free_blocks_count(), free_blocks - 4);

    let ino = filesystem.allocate_inode().unwrap();
    assert!(ino >= 11);
    assert_eq!(filesystem.superblock().free_inodes_count, free_inodes - 1);
    assert_eq!(filesystem.groups()[0].free_inodes, group_inodes - 1);

    filesystem.free_inode(ino).unwrap();
    filesystem.free_block(single).unwrap();
    filesystem.free_blocks(run, 3).unwrap();
    assert_eq!(filesystem.superblock().free_blocks_count(), free_blocks);
    assert_eq!(filesystem.superblock().free_inodes_count, free_inodes);
    assert_eq!(filesystem.groups()[0].free_blocks, group_blocks);
    assert_eq!(filesystem.groups()[0].free_inodes, group_inodes);

    assert_eq!(
        filesystem.free_blocks(run, 1).unwrap_err(),
        WriteError::Filesystem(Error::Corrupted)
    );
    let out_of_range = filesystem.superblock().blocks_count();
    assert_eq!(
        filesystem.free_block(out_of_range).unwrap_err(),
        WriteError::Filesystem(Error::OutOfBounds)
    );
    filesystem.flush().unwrap();
    drop(filesystem);
    check_image(&fixture.image);
}

#[test]
fn allocation_crosses_into_second_group() {
    let Some(fixture) = fixture() else {
        return;
    };
    let path = fixture.base.join("multi.ext4");
    if !common::make_raw_image(&path, "16M", &["-b", "1024", "-I", "256"]) {
        return;
    }
    let mut filesystem = Ext4::mount(FileDevice::open(&path, 512)).unwrap();
    assert!(filesystem.group_count() >= 2);
    let group0 = filesystem.groups()[0].free_blocks;
    let group1 = filesystem.groups()[1].free_blocks;
    if group0 == 0 || group1 <= group0 {
        return;
    }
    let total = filesystem.superblock().free_blocks_count();
    let count = group0 + 1;
    assert!(u64::from(count) <= total);
    let first = filesystem.allocate_blocks(count).unwrap();
    let boundary = u64::from(filesystem.superblock().first_data_block)
        + u64::from(filesystem.superblock().blocks_per_group);
    assert!(first >= boundary, "allocation must use group 1");
    assert_eq!(filesystem.groups()[0].free_blocks, group0);
    assert_eq!(filesystem.groups()[1].free_blocks, group1 - count);
    filesystem.free_blocks(first, count).unwrap();
    assert_eq!(filesystem.groups()[1].free_blocks, group1);
    assert_eq!(filesystem.superblock().free_blocks_count(), total);
    filesystem.flush().unwrap();
    drop(filesystem);
    check_image(&path);
}

#[test]
fn out_of_space_is_reported_and_rolled_back() {
    let Some(fixture) = fixture() else {
        return;
    };
    let path = fixture.base.join("tiny.ext4");
    if !common::make_raw_image(
        &path,
        "8M",
        &["-b", "1024", "-I", "256", "-O", "^has_journal"],
    ) {
        return;
    }
    let mut filesystem = Ext4::mount(FileDevice::open(&path, 512)).unwrap();
    let free_blocks = filesystem.superblock().free_blocks_count();
    let free_inodes = filesystem.superblock().free_inodes_count;
    let requested = u32::try_from(free_blocks).unwrap() + 1;
    assert_eq!(
        filesystem.allocate_blocks(requested).unwrap_err(),
        WriteError::NoSpace
    );
    assert_eq!(filesystem.superblock().free_blocks_count(), free_blocks);
    assert_eq!(filesystem.superblock().free_inodes_count, free_inodes);

    let big = pattern(8 * 1024 * 1024, 3);
    assert_eq!(
        filesystem
            .create_file_with_data("/too-big.bin", &options(), &big)
            .unwrap_err(),
        WriteError::NoSpace
    );
    assert_eq!(filesystem.superblock().free_blocks_count(), free_blocks);
    assert_eq!(filesystem.superblock().free_inodes_count, free_inodes);
    let names: Vec<String> = filesystem
        .readdir("/")
        .unwrap()
        .into_iter()
        .map(|entry| String::from_utf8_lossy(&entry.name).into_owned())
        .collect();
    assert!(!names.contains(&"too-big.bin".to_string()));

    let inode = filesystem.create_file("/grow.bin", &options()).unwrap();
    assert_eq!(
        filesystem
            .write_file_data(inode.ino, &big, options().time)
            .unwrap_err(),
        WriteError::NoSpace
    );
    assert_eq!(filesystem.stat("/grow.bin").unwrap().size, 0);
    assert_eq!(filesystem.stat("/grow.bin").unwrap().blocks, 0);
    filesystem.flush().unwrap();
    drop(filesystem);
    check_image(&path);
}

#[test]
fn writes_with_uninit_bg_and_crc16_descriptors() {
    let Some(fixture) = fixture() else {
        return;
    };
    let path = fixture.base.join("uninit.ext4");
    if !common::make_raw_image(
        &path,
        "16M",
        &["-b", "1024", "-I", "256", "-O", "uninit_bg,^metadata_csum"],
    ) {
        return;
    }
    let data = pattern(5000, 7);
    let mut filesystem = Ext4::mount(FileDevice::open(&path, 512)).unwrap();
    assert!(filesystem.superblock().has_gdt_csum());
    assert!(!filesystem.superblock().has_metadata_csum());
    let inode = filesystem
        .create_file_with_data("/uninit.bin", &options(), &data)
        .unwrap();
    assert_eq!(inode.size, data.len() as u64);
    filesystem.flush().unwrap();
    drop(filesystem);
    check_image(&path);
    let mut read_only = Ext4::mount(FileDevice::open(&path, 512)).unwrap();
    assert_eq!(read_only.read_file("/uninit.bin").unwrap(), data);
}

#[test]
fn writes_without_metadata_csum() {
    let Some(fixture) = fixture() else {
        return;
    };
    let path = fixture.base.join("nocsum.ext4");
    if !common::make_raw_image(
        &path,
        "16M",
        &["-b", "4096", "-I", "256", "-O", "^metadata_csum,^uninit_bg"],
    ) {
        return;
    }
    let data = pattern(9000, 13);
    let mut filesystem = Ext4::mount(FileDevice::open(&path, 512)).unwrap();
    assert!(!filesystem.superblock().has_metadata_csum());
    assert!(!filesystem.superblock().has_gdt_csum());
    filesystem
        .create_file_with_data("/plain.bin", &options(), &data)
        .unwrap();
    filesystem.flush().unwrap();
    drop(filesystem);
    check_image(&path);
    let mut read_only = Ext4::mount(FileDevice::open(&path, 512)).unwrap();
    assert_eq!(read_only.read_file("/plain.bin").unwrap(), data);
}

#[test]
fn converts_indexed_directories_to_linear_without_corruption() {
    let Some(fixture) = fixture() else {
        return;
    };
    let source = fixture.base.join("dense");
    std::fs::create_dir_all(&source).unwrap();
    for index in 0..400 {
        std::fs::write(source.join(format!("file-{index:04}.txt")), b"x").unwrap();
    }
    let path = fixture.base.join("dense.ext4");
    let image = std::path::Path::new(&path);
    let _ = std::fs::remove_file(image);
    let output = std::process::Command::new("mkfs.ext4")
        .args(["-q", "-F", "-b", "4096", "-I", "256", "-d"])
        .arg(&source)
        .arg(image)
        .arg("16M")
        .output();
    let Ok(output) = output else {
        return;
    };
    if !output.status.success() {
        return;
    }
    // Ramp the dense directory into an htree index.
    let indexed = std::process::Command::new("e2fsck")
        .arg("-fyD")
        .arg(image)
        .output();
    match indexed {
        Ok(output) if output.status.success() => {}
        _ => {
            eprintln!("ext4-ro: cannot build an htree directory, skipping that test");
            return;
        }
    }
    let mut filesystem = Ext4::mount(FileDevice::open(image, 512)).unwrap();
    let root = filesystem.stat("/").unwrap();
    if root.flags & ext4_ro::INDEX_FL == 0 {
        eprintln!("ext4-ro: e2fsck -D did not index the directory, skipping");
        return;
    }
    filesystem
        .create_file("/htree-new.bin", &options())
        .unwrap();
    let converted = filesystem.stat("/").unwrap();
    assert_eq!(converted.flags & ext4_ro::INDEX_FL, 0);
    let names: Vec<String> = filesystem
        .readdir("/")
        .unwrap()
        .into_iter()
        .map(|entry| String::from_utf8_lossy(&entry.name).into_owned())
        .collect();
    assert!(names.contains(&"htree-new.bin".to_string()));
    filesystem.flush().unwrap();
    drop(filesystem);
    check_image(image);
}

#[test]
fn writes_data_into_an_existing_empty_file() {
    let Some(fixture) = fixture() else {
        return;
    };
    let data = pattern(2 * 4096 + 99, 41);
    let mut filesystem = Ext4::mount(FileDevice::open(&fixture.image, 512)).unwrap();
    let inode = filesystem.create_file("/grow.bin", &options()).unwrap();
    assert_eq!(inode.size, 0);
    let inode = filesystem
        .write_file_data(inode.ino, &data, options().time)
        .unwrap();
    assert_eq!(inode.size, data.len() as u64);
    assert_eq!(inode.blocks, 3 * 8);
    assert_eq!(
        filesystem
            .write_file_data(inode.ino, b"again", options().time)
            .unwrap_err(),
        WriteError::Filesystem(Error::InvalidArgument)
    );
    filesystem.flush().unwrap();
    drop(filesystem);
    check_image(&fixture.image);
    let mut read_only = Ext4::mount(FileDevice::open(&fixture.image, 512)).unwrap();
    assert_eq!(read_only.read_file("/grow.bin").unwrap(), data);
}

#[test]
fn writes_through_large_device_blocks() {
    let Some(fixture) = fixture() else {
        return;
    };
    let Some(legacy) = fixture.legacy.as_ref() else {
        return;
    };
    let data = pattern(3 * 1024 + 5, 53);
    let mut filesystem = Ext4::mount(FileDevice::open(legacy, 4096)).unwrap();
    let inode = filesystem
        .create_file_with_data("/rmw.bin", &options(), &data)
        .unwrap();
    assert_eq!(inode.size, data.len() as u64);
    filesystem.flush().unwrap();
    drop(filesystem);
    check_image(legacy);
    let mut read_only = Ext4::mount(FileDevice::open(legacy, 512)).unwrap();
    assert_eq!(read_only.read_file("/rmw.bin").unwrap(), data);
}

#[test]
fn writes_with_128_byte_inodes() {
    let Some(fixture) = fixture() else {
        return;
    };
    let path = fixture.base.join("i128.ext4");
    if !common::make_raw_image(&path, "16M", &["-b", "1024", "-I", "128"]) {
        return;
    }
    let data = pattern(2500, 61);
    let mut filesystem = Ext4::mount(FileDevice::open(&path, 512)).unwrap();
    assert_eq!(filesystem.superblock().inode_size(), 128);
    filesystem
        .create_file_with_data("/i128.bin", &options(), &data)
        .unwrap();
    filesystem.flush().unwrap();
    drop(filesystem);
    check_image(&path);
    let mut read_only = Ext4::mount(FileDevice::open(&path, 512)).unwrap();
    assert_eq!(read_only.read_file("/i128.bin").unwrap(), data);
}

#[test]
fn create_path_and_type_validation() {
    let Some(fixture) = fixture() else {
        return;
    };
    let mut filesystem = Ext4::mount(FileDevice::open(&fixture.image, 512)).unwrap();
    assert_eq!(
        filesystem.create_file("/", &options()).unwrap_err(),
        WriteError::Filesystem(Error::InvalidPath)
    );
    assert_eq!(
        filesystem.create_file("", &options()).unwrap_err(),
        WriteError::Filesystem(Error::InvalidPath)
    );
    assert_eq!(
        filesystem
            .create_file("/hello.txt/child", &options())
            .unwrap_err(),
        WriteError::Filesystem(Error::NotADirectory)
    );
    assert_eq!(
        filesystem
            .create_file("/hello.txt", &options())
            .unwrap_err(),
        WriteError::AlreadyExists
    );
    assert_eq!(
        filesystem
            .create_file("/missing/child", &options())
            .unwrap_err(),
        WriteError::Filesystem(Error::NotFound)
    );
    assert_eq!(
        filesystem
            .create_file("/bad\0name", &options())
            .unwrap_err(),
        WriteError::Filesystem(Error::InvalidPath)
    );
    let long_name = format!("/{}", "a".repeat(300));
    assert_eq!(
        filesystem.create_file(&long_name, &options()).unwrap_err(),
        WriteError::Filesystem(Error::NameTooLong)
    );
    assert_eq!(
        filesystem
            .write_file_data(2, b"nope", options().time)
            .unwrap_err(),
        WriteError::Filesystem(Error::NotAFile)
    );

    let subdir = filesystem
        .create_file_with_data("/subdir/via-direct.txt", &options(), b"direct")
        .unwrap();
    assert_eq!(subdir.size, 6);
    let linked = filesystem
        .create_file_with_data("/dirlink/via-link.txt", &options(), b"via link")
        .unwrap();
    assert_eq!(linked.size, 8);
    filesystem.flush().unwrap();
    drop(filesystem);
    check_image(&fixture.image);
    let mut read_only = Ext4::mount(FileDevice::open(&fixture.image, 512)).unwrap();
    assert_eq!(
        read_only.read_file("/subdir/via-direct.txt").unwrap(),
        b"direct"
    );
    assert_eq!(
        read_only.read_file("/subdir/via-link.txt").unwrap(),
        b"via link"
    );
}
