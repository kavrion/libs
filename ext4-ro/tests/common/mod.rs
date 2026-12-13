// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 X Linux contributors
//
//! Host fixtures: build a real ext4 image with `mkfs.ext4`.

#![allow(clippy::unwrap_used, clippy::expect_used, dead_code)]

use ext4_ro::{BlockDevice, Error, WritableBlockDevice};
use std::fs::{self, File, OpenOptions};
use std::io::{Read, Seek, SeekFrom, Write};
use std::os::unix::fs::symlink;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicU32, Ordering};

pub const IMAGE_SIZE: &str = "16M";
pub const BIG_LEN: usize = 5 * 1024 * 1024 + 37;
pub const SPARSE_OFFSET: usize = 3 * 1024 * 1024;
pub const SPARSE_TAIL: &[u8] = b"sparse-tail";
pub const HELLO: &[u8] = b"hello from ext4\n";
pub const NESTED: &[u8] = b"nested file\n";

static COUNTER: AtomicU32 = AtomicU32::new(0);

pub struct Fixture {
    pub base: PathBuf,
    pub source: PathBuf,
    pub image: PathBuf,
    pub legacy: Option<PathBuf>,
}

impl Fixture {
    pub fn build() -> Self {
        let base = std::env::temp_dir().join(format!(
            "ext4-ro-test-{}-{}",
            std::process::id(),
            COUNTER.fetch_add(1, Ordering::SeqCst)
        ));
        let source = base.join("root");
        fs::create_dir_all(source.join("subdir")).expect("create fixture tree");
        fs::write(source.join("hello.txt"), HELLO).expect("write hello.txt");
        fs::write(source.join("subdir/nested.txt"), NESTED).expect("write nested.txt");
        fs::write(source.join("empty.bin"), b"").expect("write empty.bin");
        fs::write(source.join("big.bin"), big_pattern()).expect("write big.bin");
        write_sparse(&source.join("sparse.bin"));
        symlink("hello.txt", source.join("link")).expect("symlink link");
        symlink("/hello.txt", source.join("abs-link")).expect("symlink abs-link");
        symlink(long_link_target(), source.join("long-link")).expect("symlink long-link");
        symlink("missing.txt", source.join("broken")).expect("symlink broken");
        symlink("loop-b", source.join("loop-a")).expect("symlink loop-a");
        symlink("loop-a", source.join("loop-b")).expect("symlink loop-b");
        symlink("subdir", source.join("dirlink")).expect("symlink dirlink");

        let image = base.join("image.ext4");
        assert!(
            make_image(&image, &source, &["-b", "4096", "-I", "256"]),
            "mkfs.ext4 failed for the primary image"
        );
        let legacy = base.join("legacy.ext4");
        let legacy_args = ["-b", "1024", "-I", "256", "-O", "^64bit,^extent"];
        let legacy = make_image(&legacy, &source, &legacy_args).then_some(legacy);
        if legacy.is_none() {
            eprintln!("ext4-ro: legacy image could not be created, skipping that test");
        }
        Self {
            base,
            source,
            image,
            legacy,
        }
    }
}

impl Drop for Fixture {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.base);
    }
}

pub fn mkfs_available() -> bool {
    Command::new("mkfs.ext4").arg("-V").output().is_ok()
}

pub fn fixture() -> Option<Fixture> {
    if !mkfs_available() {
        eprintln!("ext4-ro: mkfs.ext4 not found, skipping image tests");
        return None;
    }
    Some(Fixture::build())
}

fn make_image(image: &Path, source: &Path, extra: &[&str]) -> bool {
    let _ = fs::remove_file(image);
    let output = Command::new("mkfs.ext4")
        .args(["-q", "-F"])
        .args(extra)
        .arg("-L")
        .arg("xlinux-ext4-ro")
        .arg("-d")
        .arg(source)
        .arg(image)
        .arg(IMAGE_SIZE)
        .output()
        .expect("run mkfs.ext4");
    if !output.status.success() {
        eprintln!(
            "ext4-ro: mkfs.ext4 {:?} failed: {}",
            extra,
            String::from_utf8_lossy(&output.stderr)
        );
        return false;
    }
    true
}

fn write_sparse(path: &Path) {
    let mut file = File::create(path).expect("create sparse file");
    file.set_len((SPARSE_OFFSET + SPARSE_TAIL.len()) as u64)
        .expect("set sparse length");
    file.seek(SeekFrom::Start(SPARSE_OFFSET as u64))
        .expect("seek sparse");
    file.write_all(SPARSE_TAIL).expect("write sparse tail");
}

pub fn big_pattern() -> Vec<u8> {
    (0..BIG_LEN).map(|index| (index * 31 + 7) as u8).collect()
}

pub fn sparse_expected() -> Vec<u8> {
    let mut data = vec![0u8; SPARSE_OFFSET];
    data.extend_from_slice(SPARSE_TAIL);
    data
}

pub fn long_link_target() -> String {
    format!("{}subdir/nested.txt", "./".repeat(40))
}

/// File-backed device used by the integration tests.
pub struct FileDevice {
    file: File,
    block_size: u32,
}

impl FileDevice {
    pub fn open(path: &Path, block_size: u32) -> Self {
        let file = OpenOptions::new()
            .read(true)
            .write(true)
            .open(path)
            .expect("open image");
        Self { file, block_size }
    }
}

impl BlockDevice for FileDevice {
    fn block_size(&self) -> u32 {
        self.block_size
    }

    fn read_blocks(&mut self, first: u64, buf: &mut [u8]) -> Result<(), Error> {
        if buf.len() % self.block_size as usize != 0 {
            return Err(Error::InvalidArgument);
        }
        let offset = first
            .checked_mul(u64::from(self.block_size))
            .ok_or(Error::OutOfBounds)?;
        self.file
            .seek(SeekFrom::Start(offset))
            .map_err(|_| Error::Io)?;
        self.file.read_exact(buf).map_err(|_| Error::Io)?;
        Ok(())
    }
}

impl WritableBlockDevice for FileDevice {
    fn write_blocks(&mut self, first: u64, buf: &[u8]) -> Result<(), Error> {
        if buf.len() % self.block_size as usize != 0 {
            return Err(Error::InvalidArgument);
        }
        let offset = first
            .checked_mul(u64::from(self.block_size))
            .ok_or(Error::OutOfBounds)?;
        self.file
            .seek(SeekFrom::Start(offset))
            .map_err(|_| Error::Io)?;
        self.file.write_all(buf).map_err(|_| Error::Io)
    }

    fn barrier(&mut self) -> Result<(), Error> {
        self.file.sync_all().map_err(|_| Error::Io)
    }
}

/// Run `e2fsck -fn` and return its output when the tool is available.
pub fn fsck(path: &Path) -> Option<Result<(), String>> {
    let output = Command::new("e2fsck").arg("-fn").arg(path).output().ok()?;
    if output.status.success() {
        Some(Ok(()))
    } else {
        Some(Err(format!(
            "e2fsck failed: {}{}",
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr)
        )))
    }
}

/// Build a small empty image with explicit `mkfs.ext4` arguments.
pub fn make_raw_image(path: &Path, size: &str, args: &[&str]) -> bool {
    let _ = fs::remove_file(path);
    match Command::new("mkfs.ext4")
        .arg("-q")
        .arg("-F")
        .args(args)
        .arg(path)
        .arg(size)
        .output()
    {
        Ok(output) => {
            if !output.status.success() {
                eprintln!(
                    "ext4-ro: mkfs.ext4 {:?} failed: {}",
                    args,
                    String::from_utf8_lossy(&output.stderr)
                );
            }
            output.status.success()
        }
        Err(_) => false,
    }
}

pub fn entry_names(entries: &[ext4_ro::DirEntry]) -> Vec<String> {
    entries
        .iter()
        .map(|entry| String::from_utf8_lossy(&entry.name).into_owned())
        .collect()
}
