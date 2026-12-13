// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 X Linux contributors

use super::put_u16;
use crate::dir::{DIR_ENTRY_MIN, for_each_entry, lookup_in};
use crate::{DirEntry, Error, FileType};

fn entry(block: &mut [u8], offset: usize, inode: u32, rec_len: u16, name: &[u8], kind: u8) {
    block[offset..offset + 4].copy_from_slice(&inode.to_le_bytes());
    put_u16(block, offset + 4, rec_len);
    block[offset + 6] = name.len() as u8;
    block[offset + 7] = kind;
    block[offset + 8..offset + 8 + name.len()].copy_from_slice(name);
}

fn sample_dir() -> Vec<u8> {
    let mut block = vec![0u8; 1024];
    entry(&mut block, 0, 2, 12, b".", 2);
    entry(&mut block, 12, 2, 12, b"..", 2);
    entry(&mut block, 24, 13, 1000, b"hello.txt", 1);
    block
}

#[test]
fn parses_and_looks_up_entries() {
    let data = sample_dir();
    let mut names = Vec::new();
    for_each_entry(&data, 1024, |entry| {
        names.push(entry.name.clone());
        Ok(())
    })
    .unwrap();
    assert_eq!(
        names,
        vec![b".".to_vec(), b"..".to_vec(), b"hello.txt".to_vec()]
    );
    assert_eq!(lookup_in(&data, 1024, b"hello.txt").unwrap(), Some(13));
    assert_eq!(lookup_in(&data, 1024, b"..").unwrap(), Some(2));
    assert_eq!(lookup_in(&data, 1024, b"missing").unwrap(), None);
}

#[test]
fn returns_file_types_and_names() {
    let data = sample_dir();
    let mut entries: Vec<DirEntry> = Vec::new();
    for_each_entry(&data, 1024, |entry| {
        entries.push(entry);
        Ok(())
    })
    .unwrap();
    assert_eq!(entries[0].file_type, FileType::Directory);
    assert_eq!(entries[2].file_type, FileType::Regular);
    assert_eq!(entries[2].name_str().unwrap(), "hello.txt");
}

#[test]
fn rejects_malformed_rec_len() {
    let mut data = vec![0u8; 1024];
    entry(&mut data, 0, 2, 0, b".", 2);
    assert_eq!(
        for_each_entry(&data, 1024, |_| Ok(())).unwrap_err(),
        Error::Corrupted
    );

    let mut data = vec![0u8; 1024];
    entry(&mut data, 0, 2, 7, b".", 2);
    assert_eq!(
        for_each_entry(&data, 1024, |_| Ok(())).unwrap_err(),
        Error::Corrupted
    );

    let mut data = vec![0u8; 1024];
    entry(&mut data, 0, 2, 1028, b".", 2);
    assert_eq!(
        for_each_entry(&data, 1024, |_| Ok(())).unwrap_err(),
        Error::Corrupted
    );
}

#[test]
fn rejects_bad_name_lengths_and_bytes() {
    let mut data = vec![0u8; 1024];
    entry(&mut data, 0, 2, 12, b".", 2);
    data[6] = 40;
    assert_eq!(
        for_each_entry(&data, 1024, |_| Ok(())).unwrap_err(),
        Error::Corrupted
    );

    let mut data = vec![0u8; 1024];
    entry(&mut data, 0, 2, 12, b"a", 1);
    data[8] = b'/';
    assert_eq!(
        for_each_entry(&data, 1024, |_| Ok(())).unwrap_err(),
        Error::Corrupted
    );

    let mut data = vec![0u8; 1024];
    entry(&mut data, 0, 2, 12, b"a", 1);
    data[8] = 0;
    assert_eq!(
        for_each_entry(&data, 1024, |_| Ok(())).unwrap_err(),
        Error::Corrupted
    );
}

#[test]
fn skips_free_entries() {
    let mut data = vec![0u8; 1024];
    entry(&mut data, 0, 0, 1016, b"stale", 0);
    entry(&mut data, 1016, 0, 8, b"", 0);
    let mut count = 0;
    for_each_entry(&data, 1024, |_| {
        count += 1;
        Ok(())
    })
    .unwrap();
    assert_eq!(count, 0);
}

#[test]
fn skips_zero_length_names() {
    let mut data = vec![0u8; 1024];
    entry(&mut data, 0, 2, 12, b".", 2);
    // Fake ".." entry used by htree root blocks: name_len 0, spans the block.
    entry(&mut data, 12, 2, 1012, b"", 0);
    let mut count = 0;
    for_each_entry(&data, 1024, |_| {
        count += 1;
        Ok(())
    })
    .unwrap();
    assert_eq!(count, 1);
}

#[test]
fn rejects_bad_image_length_and_names() {
    let data = vec![0u8; 1000];
    assert_eq!(
        for_each_entry(&data, 1024, |_| Ok(())).unwrap_err(),
        Error::Corrupted
    );
    let data = sample_dir();
    assert_eq!(lookup_in(&data, 1024, b"").unwrap_err(), Error::InvalidName);
    assert_eq!(
        lookup_in(&data, 1024, b"a/b").unwrap_err(),
        Error::InvalidName
    );
    let long = vec![b'a'; 256];
    assert_eq!(
        lookup_in(&data, 1024, &long).unwrap_err(),
        Error::InvalidName
    );
    assert_eq!(DIR_ENTRY_MIN, 8);
}

#[test]
fn skips_htree_index_payload() {
    let mut data = vec![0u8; 1024];
    entry(&mut data, 0, 2, 12, b".", 2);
    entry(&mut data, 12, 2, 1012, b"..", 2);
    for (index, byte) in data[24..].iter_mut().enumerate() {
        *byte = (index as u8).wrapping_mul(7).wrapping_add(1);
    }
    let mut names = Vec::new();
    for_each_entry(&data, 1024, |entry| {
        names.push(entry.name.clone());
        Ok(())
    })
    .unwrap();
    assert_eq!(names, vec![b".".to_vec(), b"..".to_vec()]);
}

#[test]
fn rejects_non_utf8_name_text() {
    let mut data = vec![0u8; 1024];
    entry(&mut data, 0, 2, 1024, b"\xff", 1);
    let mut entries = Vec::new();
    for_each_entry(&data, 1024, |entry| {
        entries.push(entry);
        Ok(())
    })
    .unwrap();
    assert_eq!(entries[0].name_str().unwrap_err(), Error::InvalidName);
}

fn collected_names(data: &[u8]) -> Vec<Vec<u8>> {
    let mut names = Vec::new();
    for_each_entry(data, 1024, |entry| {
        names.push(entry.name);
        Ok(())
    })
    .unwrap();
    names
}

#[test]
fn inserts_into_reused_free_slot() {
    let mut block = vec![0u8; 1024];
    entry(&mut block, 0, 2, 12, b".", 2);
    entry(&mut block, 12, 2, 12, b"..", 2);
    entry(&mut block, 24, 20, 16, b"alpha", 1);
    entry(&mut block, 40, 0, 468, b"", 0);
    entry(&mut block, 508, 30, 516, b"omega", 1);
    assert!(crate::dir::insert_entry(&mut block, b"new.txt", 99, 1).unwrap());
    assert_eq!(u32_at(&block, 40), 99);
    assert_eq!(u16_at(&block, 44), 468);
    assert_eq!(block[46], 7);
    assert_eq!(block[47], 1);
    assert_eq!(&block[48..55], b"new.txt");
    assert_eq!(
        collected_names(&block),
        vec![
            b".".to_vec(),
            b"..".to_vec(),
            b"alpha".to_vec(),
            b"new.txt".to_vec(),
            b"omega".to_vec()
        ]
    );
}

#[test]
fn splits_an_existing_record() {
    let mut block = vec![0u8; 1024];
    entry(&mut block, 0, 2, 12, b".", 2);
    entry(&mut block, 12, 2, 12, b"..", 2);
    entry(&mut block, 24, 20, 500, b"alpha", 1);
    entry(&mut block, 524, 30, 500, b"omega", 1);
    assert!(crate::dir::insert_entry(&mut block, b"new.txt", 99, 1).unwrap());
    assert_eq!(u16_at(&block, 28), 16);
    assert_eq!(u32_at(&block, 40), 99);
    assert_eq!(u16_at(&block, 44), 484);
    assert_eq!(
        collected_names(&block),
        vec![
            b".".to_vec(),
            b"..".to_vec(),
            b"alpha".to_vec(),
            b"new.txt".to_vec(),
            b"omega".to_vec()
        ]
    );
}

#[test]
fn never_overwrites_a_checksum_tail() {
    let mut block = vec![0u8; 1024];
    entry(&mut block, 0, 2, 12, b".", 2);
    entry(&mut block, 12, 2, 12, b"..", 2);
    entry(&mut block, 24, 20, 988, b"alpha", 1);
    entry(&mut block, 1012, 0, 12, b"", crate::dir::DIR_TAIL_FILETYPE);
    assert!(crate::dir::has_tail(&block));
    assert!(crate::dir::insert_entry(&mut block, b"new.txt", 99, 1).unwrap());
    assert_eq!(u16_at(&block, 28), 16);
    assert_eq!(u32_at(&block, 40), 99);
    assert_eq!(u16_at(&block, 1016), 12);
    assert_eq!(block[1019], crate::dir::DIR_TAIL_FILETYPE);
    assert_eq!(
        collected_names(&block),
        vec![
            b".".to_vec(),
            b"..".to_vec(),
            b"alpha".to_vec(),
            b"new.txt".to_vec()
        ]
    );
}

#[test]
fn reports_no_space_and_rejects_bad_requests() {
    let mut block = vec![0u8; 1024];
    entry(&mut block, 0, 2, 12, b".", 2);
    entry(&mut block, 12, 2, 12, b"..", 2);
    for index in 0..82 {
        let offset = 24 + index * 12;
        entry(&mut block, offset, 3 + index as u32, 12, b"x", 1);
    }
    entry(&mut block, 1008, 100, 16, b"yy", 1);
    assert!(!crate::dir::insert_entry(&mut block, b"new.txt", 99, 1).unwrap());
    assert_eq!(
        crate::dir::insert_entry(&mut block, b"a/b", 99, 1).unwrap_err(),
        Error::InvalidName
    );
    assert_eq!(
        crate::dir::insert_entry(&mut block, b"ok", 0, 1).unwrap_err(),
        Error::InvalidArgument
    );
}

fn u16_at(bytes: &[u8], offset: usize) -> u16 {
    u16::from_le_bytes([bytes[offset], bytes[offset + 1]])
}

fn u32_at(bytes: &[u8], offset: usize) -> u32 {
    u32::from_le_bytes([
        bytes[offset],
        bytes[offset + 1],
        bytes[offset + 2],
        bytes[offset + 3],
    ])
}
