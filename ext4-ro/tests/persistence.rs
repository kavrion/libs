// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 X Linux contributors
//
//! Host tests for persistent metadata, xattrs, special nodes and htree
//! conversion on real `mkfs.ext4` images.

#![allow(clippy::unwrap_used, clippy::expect_used)]

mod common;

use common::{FileDevice, fsck};
use ext4_ro::{
    CreateOptions, EXT4_ROOT_INO, Error, Ext4, FileType, WriteError, XATTR_CREATE, XATTR_REPLACE,
};
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

fn temp_image(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!(
        "ext4-ro-persist-{}-{name}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|value| value.as_nanos())
            .unwrap_or(0)
    ));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).unwrap();
    dir.join("image.ext4")
}

fn mkfs(path: &Path, extra: &[&str], source: Option<&Path>) {
    let _ = fs::remove_file(path);
    let mut command = Command::new("mkfs.ext4");
    command.args(["-q", "-F", "-b", "4096", "-I", "256"]);
    command.args(extra);
    if let Some(source) = source {
        command.arg("-d").arg(source);
    }
    let output = command.arg(path).arg("16M").output().unwrap();
    assert!(
        output.status.success(),
        "mkfs failed: {}",
        String::from_utf8_lossy(&output.stderr)
    );
}

fn options(mode: u16, uid: u32, gid: u32, time: u32) -> CreateOptions {
    CreateOptions {
        mode,
        uid,
        gid,
        time,
    }
}

fn check_clean(path: &Path) {
    if Command::new("e2fsck").arg("-V").output().is_err() {
        return;
    }
    if let Some(result) = fsck(path) {
        assert!(result.is_ok(), "e2fsck failed: {result:?}");
    }
}

#[test]
fn metadata_changes_survive_remount() {
    if Command::new("mkfs.ext4").arg("-V").output().is_err() {
        return;
    }
    let path = temp_image("metadata");
    mkfs(&path, &[], None);
    {
        let mut fs = Ext4::mount(FileDevice::open(&path, 512)).unwrap();
        let file = fs
            .create_file("/owned", &options(0o666, 1000, 1000, 1_700_000_000))
            .unwrap();
        fs.write_file_at(file.ino, 0, b"payload", 1_700_000_001)
            .unwrap();
        let changed = fs.set_inode_mode(file.ino, 0o4755, 1_700_000_010).unwrap();
        assert_eq!(changed.mode, 0o104755);
        assert_eq!(changed.ctime, 1_700_000_010);
        let owner = fs
            .set_inode_owner(file.ino, 1234, 5678, 1_700_000_020)
            .unwrap();
        assert_eq!((owner.uid, owner.gid), (1234, 5678));
        let times = fs
            .set_inode_times(
                file.ino,
                Some(1_700_000_030),
                Some(1_700_000_040),
                1_700_000_050,
            )
            .unwrap();
        assert_eq!(times.atime, 1_700_000_030);
        assert_eq!(times.mtime, 1_700_000_040);
        assert_eq!(times.ctime, 1_700_000_050);
        let partial = fs
            .set_inode_times(file.ino, None, Some(1_700_000_060), 1_700_000_070)
            .unwrap();
        assert_eq!(partial.atime, 1_700_000_030);
        assert_eq!(partial.mtime, 1_700_000_060);
        assert!(fs.flush().is_ok());
    }
    {
        let mut fs = Ext4::mount(FileDevice::open(&path, 512)).unwrap();
        let inode = fs.lookup(EXT4_ROOT_INO, "owned").unwrap();
        assert_eq!(inode.mode, 0o104755);
        assert_eq!(inode.uid, 1234);
        assert_eq!(inode.gid, 5678);
        assert_eq!(inode.atime, 1_700_000_030);
        assert_eq!(inode.mtime, 1_700_000_060);
        assert_eq!(inode.ctime, 1_700_000_070);
        assert_eq!(inode.size, 7);
        assert_eq!(fs.read_file("/owned").unwrap(), b"payload");
        let link = fs.hardlink("/owned", "/owned2", 1_700_000_080).unwrap();
        assert_eq!(link.links_count, 2);
        let after = fs.lookup(EXT4_ROOT_INO, "owned").unwrap();
        assert_eq!(after.links_count, 2);
    }
    {
        let mut fs = Ext4::mount(FileDevice::open(&path, 512)).unwrap();
        let inode = fs.lookup(EXT4_ROOT_INO, "owned").unwrap();
        assert_eq!(inode.links_count, 2);
        fs.unlink("/owned2", 1_700_000_090).unwrap();
        let remaining = fs.lookup(EXT4_ROOT_INO, "owned").unwrap();
        assert_eq!(remaining.links_count, 1);
    }
    check_clean(&path);
    let _ = fs::remove_file(&path);
}

#[test]
fn xattrs_persist_in_inode_body_and_external_block() {
    if Command::new("mkfs.ext4").arg("-V").output().is_err() {
        return;
    }
    let path = temp_image("xattr");
    mkfs(&path, &[], None);
    let big: Vec<u8> = (0..3000u32).map(|value| (value * 17 + 3) as u8).collect();
    let capability: &[u8] = &[
        0x01, 0x00, 0x00, 0x02, 0x00, 0x20, 0x00, 0x00, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff,
        0xff, 0x00, 0x00, 0x00, 0x00,
    ];
    {
        let mut fs = Ext4::mount(FileDevice::open(&path, 512)).unwrap();
        let file = fs
            .create_file("/attrs", &options(0o644, 1000, 1000, 100))
            .unwrap();
        fs.set_xattr(file.ino, "user.short", b"hello", 0).unwrap();
        assert_eq!(
            fs.set_xattr(file.ino, "user.short", b"x", XATTR_CREATE)
                .unwrap_err(),
            WriteError::AlreadyExists
        );
        assert_eq!(
            fs.set_xattr(file.ino, "user.missing", b"x", XATTR_REPLACE)
                .unwrap_err(),
            WriteError::Filesystem(Error::NotFound)
        );
        fs.set_xattr(file.ino, "user.short", b"updated", XATTR_REPLACE)
            .unwrap();
        fs.set_xattr(file.ino, "security.capability", capability, 0)
            .unwrap();
        fs.set_xattr(file.ino, "user.big", &big, 0).unwrap();
        let mut names = fs.list_xattrs(file.ino).unwrap();
        names.sort();
        assert_eq!(
            names,
            vec![
                String::from("security.capability"),
                String::from("user.big"),
                String::from("user.short"),
            ]
        );
        assert_eq!(
            fs.get_xattr(file.ino, "user.short").unwrap(),
            Some(b"updated".to_vec())
        );
        assert_eq!(
            fs.get_xattr(file.ino, "user.big").unwrap(),
            Some(big.clone())
        );
        assert_eq!(
            fs.get_xattr(file.ino, "security.capability").unwrap(),
            Some(capability.to_vec())
        );
        assert_eq!(fs.get_xattr(file.ino, "user.absent").unwrap(), None);
        let inode = fs.inode(file.ino).unwrap();
        assert_ne!(inode.file_acl, 0);
    }
    {
        let mut fs = Ext4::mount(FileDevice::open(&path, 512)).unwrap();
        let inode = fs.lookup(EXT4_ROOT_INO, "attrs").unwrap();
        assert_eq!(
            fs.get_xattr(inode.ino, "user.short").unwrap(),
            Some(b"updated".to_vec())
        );
        assert_eq!(
            fs.get_xattr(inode.ino, "user.big").unwrap(),
            Some(big.clone())
        );
        assert_eq!(
            fs.get_xattr(inode.ino, "security.capability").unwrap(),
            Some(capability.to_vec())
        );
        fs.remove_xattr(inode.ino, "user.big").unwrap();
        assert_eq!(fs.get_xattr(inode.ino, "user.big").unwrap(), None);
        assert_eq!(
            fs.remove_xattr(inode.ino, "user.big").unwrap_err(),
            WriteError::Filesystem(Error::NotFound)
        );
        // Removing the external attribute should move the rest into the
        // inode body and release the external block.
        let after = fs.inode(inode.ino).unwrap();
        assert_eq!(after.file_acl, 0);
        assert_eq!(
            fs.get_xattr(inode.ino, "user.short").unwrap(),
            Some(b"updated".to_vec())
        );
        assert_eq!(
            fs.get_xattr(inode.ino, "security.capability").unwrap(),
            Some(capability.to_vec())
        );
    }
    check_clean(&path);
    let _ = fs::remove_file(&path);
}

#[test]
fn special_device_nodes_persist_and_pass_fsck() {
    if Command::new("mkfs.ext4").arg("-V").output().is_err() {
        return;
    }
    let path = temp_image("special");
    mkfs(&path, &[], None);
    let block_dev = ext4_ro::Inode::encode_device(259, 7);
    let char_dev = ext4_ro::Inode::encode_device(13, 1);
    let ino = {
        let mut fs = Ext4::mount(FileDevice::open(&path, 512)).unwrap();
        let block = fs
            .mknod_at(
                EXT4_ROOT_INO,
                "blocknode",
                FileType::Block,
                block_dev,
                &options(0o660, 1000, 1000, 100),
            )
            .unwrap();
        let ch = fs
            .mknod_at(
                EXT4_ROOT_INO,
                "charnode",
                FileType::Character,
                char_dev,
                &options(0o660, 1000, 1000, 100),
            )
            .unwrap();
        let fifo = fs
            .mknod_at(
                EXT4_ROOT_INO,
                "fifo",
                FileType::Fifo,
                0,
                &options(0o644, 0, 0, 100),
            )
            .unwrap();
        assert_eq!(block.device_number(), u64::from(block_dev));
        assert_eq!(ch.device_number(), u64::from(char_dev));
        assert_eq!(fifo.device_number(), 0);
        assert_eq!(fs.stat("/blocknode").unwrap().ino, block.ino);
        fs.unlink("/fifo", 101).unwrap();
        block.ino
    };
    {
        let mut fs = Ext4::mount(FileDevice::open(&path, 512)).unwrap();
        let inode = fs.lookup(EXT4_ROOT_INO, "blocknode").unwrap();
        assert_eq!(inode.ino, ino);
        assert_eq!(inode.file_type(), Some(FileType::Block));
        assert_eq!(inode.device_number(), u64::from(block_dev));
        assert_eq!(
            fs.lookup(EXT4_ROOT_INO, "charnode")
                .unwrap()
                .device_number(),
            u64::from(char_dev)
        );
    }
    check_clean(&path);
    let _ = fs::remove_file(&path);
}

#[test]
fn htree_directories_are_converted_safely_for_mutations() {
    if Command::new("mkfs.ext4").arg("-V").output().is_err()
        || Command::new("e2fsck").arg("-V").output().is_err()
    {
        return;
    }
    let dir = temp_image("htree");
    let source = dir.parent().unwrap().join("src");
    let many = source.join("many");
    fs::create_dir_all(&many).unwrap();
    for index in 0..400 {
        fs::write(
            many.join(format!("file_with_a_reasonably_long_name_{index:04}.txt")),
            format!("data {index}\n"),
        )
        .unwrap();
    }
    mkfs(&dir, &["-O", "dir_index"], Some(&source));
    let status = Command::new("e2fsck")
        .args(["-fyD"])
        .arg(&dir)
        .output()
        .unwrap();
    assert!(status.status.success());
    {
        let mut fs = Ext4::mount(FileDevice::open(&dir, 512)).unwrap();
        let many_inode = fs.lookup(EXT4_ROOT_INO, "many").unwrap();
        assert_eq!(many_inode.flags & ext4_ro::INDEX_FL, ext4_ro::INDEX_FL);
        assert_eq!(fs.readdir_inode(many_inode.ino).unwrap().len(), 402);
        let created = fs
            .create_file_with_data_at(
                many_inode.ino,
                "created-after-htree",
                &options(0o644, 1000, 1000, 1_700_000_000),
                b"hello htree",
            )
            .unwrap();
        assert_eq!(
            fs.read_file("/many/created-after-htree").unwrap(),
            b"hello htree"
        );
        let converted = fs.inode(many_inode.ino).unwrap();
        assert_eq!(converted.flags & ext4_ro::INDEX_FL, 0);
        let renamed = fs
            .rename_at(
                many_inode.ino,
                "created-after-htree",
                EXT4_ROOT_INO,
                "moved-out",
                1_700_000_001,
            )
            .unwrap();
        assert_eq!(renamed.ino, created.ino);
        assert_eq!(fs.read_file("/moved-out").unwrap(), b"hello htree");
        fs.unlink_at(
            many_inode.ino,
            "file_with_a_reasonably_long_name_0000.txt",
            1_700_000_002,
        )
        .unwrap();
        fs.unlink_at(EXT4_ROOT_INO, "moved-out", 1_700_000_003)
            .unwrap();
    }
    check_clean(&dir);
    let _ = fs::remove_dir_all(source);
    let _ = fs::remove_file(&dir);
    let _ = fs::remove_dir_all(dir.parent().unwrap());
}

#[test]
fn acl_xattrs_use_empty_entry_names_and_external_block() {
    if Command::new("mkfs.ext4").arg("-V").output().is_err() {
        return;
    }
    let path = temp_image("acl-xattr");
    mkfs(&path, &[], None);
    // Access and default ACLs for a directory with named group entries: each
    // value is 52 bytes, so both together overflow the inode body and force an
    // external xattr block. POSIX ACL records use ext4 indices 2/3 with an
    // empty entry name.
    let acl: Vec<u8> = [
        (0x0002u32, 0u16, 0u16, 0xffff_ffffu32),
        (0x0002, 1, 7, 0xffff_ffff),
        (0x0002, 4, 5, 0xffff_ffff),
        (0x0002, 8, 5, 998),
        (0x0002, 8, 5, 999),
        (0x0002, 0x10, 5, 0xffff_ffff),
        (0x0002, 0x20, 5, 0xffff_ffff),
    ]
    .into_iter()
    .flat_map(|(_, tag, perm, id)| {
        let mut entry = Vec::new();
        entry.extend_from_slice(&tag.to_le_bytes());
        entry.extend_from_slice(&perm.to_le_bytes());
        entry.extend_from_slice(&id.to_le_bytes());
        entry
    })
    .collect();
    {
        let mut fs = Ext4::mount(FileDevice::open(&path, 512)).unwrap();
        let dir = fs.mkdir("/acl", &options(0o755, 0, 0, 100)).unwrap();
        fs.set_xattr(dir.ino, "system.posix_acl_access", &acl, 0)
            .unwrap();
        assert_eq!(
            fs.get_xattr(dir.ino, "system.posix_acl_access").unwrap(),
            Some(acl.clone())
        );
        fs.set_xattr(dir.ino, "system.posix_acl_default", &acl, 0)
            .unwrap();
        let mut names = fs.list_xattrs(dir.ino).unwrap();
        names.sort();
        assert_eq!(
            names,
            vec![
                String::from("system.posix_acl_access"),
                String::from("system.posix_acl_default"),
            ]
        );
        assert_eq!(
            fs.get_xattr(dir.ino, "system.posix_acl_default").unwrap(),
            Some(acl.clone())
        );
        assert_ne!(fs.inode(dir.ino).unwrap().file_acl, 0);
        fs.remove_xattr(dir.ino, "system.posix_acl_default")
            .unwrap();
        assert_eq!(
            fs.get_xattr(dir.ino, "system.posix_acl_access").unwrap(),
            Some(acl.clone())
        );
    }
    {
        let mut fs = Ext4::mount(FileDevice::open(&path, 512)).unwrap();
        let dir = fs.lookup(EXT4_ROOT_INO, "acl").unwrap();
        assert_eq!(
            fs.get_xattr(dir.ino, "system.posix_acl_access").unwrap(),
            Some(acl)
        );
        assert_eq!(
            fs.get_xattr(dir.ino, "system.posix_acl_default").unwrap(),
            None
        );
    }
    check_clean(&path);
    let _ = fs::remove_file(&path);
}

#[test]
fn reads_xattrs_written_by_debugfs() {
    if Command::new("mkfs.ext4").arg("-V").output().is_err()
        || Command::new("debugfs").arg("-V").output().is_err()
    {
        return;
    }
    let path = temp_image("xattr-host");
    let source = path.parent().unwrap().join("src");
    fs::create_dir_all(&source).unwrap();
    fs::write(source.join("hostattr"), b"payload").unwrap();
    mkfs(&path, &[], Some(&source));
    let big: String = (0..200)
        .map(|index| char::from(b'a' + (index % 26) as u8))
        .collect();
    for command in [
        String::from("ea_set hostattr user.small hello"),
        format!("ea_set hostattr user.big {big}"),
        String::from("ea_set hostattr security.capability capdata"),
    ] {
        let output = Command::new("debugfs")
            .arg("-w")
            .arg("-R")
            .arg(&command)
            .arg(&path)
            .output()
            .unwrap();
        assert!(
            output.status.success(),
            "debugfs ea_set failed: {}",
            String::from_utf8_lossy(&output.stderr)
        );
    }
    let mut fs = Ext4::mount(FileDevice::open(&path, 512)).unwrap();
    let inode = fs.lookup(EXT4_ROOT_INO, "hostattr").unwrap();
    assert_eq!(
        fs.get_xattr(inode.ino, "user.small").unwrap(),
        Some(b"hello".to_vec())
    );
    assert_eq!(
        fs.get_xattr(inode.ino, "user.big").unwrap(),
        Some(big.into_bytes())
    );
    assert_eq!(
        fs.get_xattr(inode.ino, "security.capability").unwrap(),
        Some(b"capdata".to_vec())
    );
    fs.remove_xattr(inode.ino, "user.big").unwrap();
    fs.set_xattr(inode.ino, "user.new", b"value", 0).unwrap();
    check_clean(&path);
    let _ = fs::remove_dir_all(path.parent().unwrap());
}
