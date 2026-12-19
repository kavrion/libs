// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 X Linux contributors
//
//! `ext4_dir_entry_2` decoding, lookup and directory iteration.

use alloc::vec::Vec;

use crate::{Error, FileType, le_u16, le_u32, put_u16, put_u32};

/// Smallest possible directory entry.
pub const DIR_ENTRY_MIN: usize = 8;
/// Maximum ext4 file name length.
pub const MAX_NAME_LEN: usize = 255;
/// Size of the trailing directory-block checksum record.
pub const DIR_ENTRY_TAIL: usize = 12;
/// `file_type` used by the trailing checksum record.
pub const DIR_TAIL_FILETYPE: u8 = 0xDE;

/// One directory entry with an owned name.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DirEntry {
    pub inode: u32,
    pub file_type: FileType,
    pub name: Vec<u8>,
}

impl DirEntry {
    /// Entry name as UTF-8 text.
    pub fn name_str(&self) -> Result<&str, Error> {
        core::str::from_utf8(&self.name).map_err(|_| Error::InvalidName)
    }
}

/// Decode one directory block without allocating per-entry names.
///
/// The visitor receives the entry name as a borrowed slice valid for the
/// duration of the call. Validation matches the owning [`DirEntry`] iterator.
pub(crate) fn for_each_entry_block(
    block: &[u8],
    mut visit: impl FnMut(u32, FileType, &[u8]) -> Result<(), Error>,
) -> Result<(), Error> {
    let mut offset = 0usize;
    while offset < block.len() {
        let header_end = offset.checked_add(DIR_ENTRY_MIN).ok_or(Error::Corrupted)?;
        if header_end > block.len() {
            return Err(Error::Corrupted);
        }
        let inode = le_u32(block, offset)?;
        let rec_len = le_u16(block, offset + 4)? as usize;
        let name_len = usize::from(block[offset + 6]);
        let file_type = FileType::from_dir_type(block[offset + 7]);
        if rec_len < DIR_ENTRY_MIN || rec_len % 4 != 0 {
            return Err(Error::Corrupted);
        }
        let entry_end = offset.checked_add(rec_len).ok_or(Error::Corrupted)?;
        if entry_end > block.len() {
            return Err(Error::Corrupted);
        }
        if inode != 0 {
            let payload = rec_len - DIR_ENTRY_MIN;
            if name_len > payload || name_len > MAX_NAME_LEN {
                return Err(Error::Corrupted);
            }
            let name_start = offset + DIR_ENTRY_MIN;
            let name_end = name_start + name_len;
            let name = block.get(name_start..name_end).ok_or(Error::Corrupted)?;
            if name.contains(&0) || name.contains(&b'/') {
                return Err(Error::Corrupted);
            }
            if name_len > 0 {
                visit(inode, file_type, name)?;
            }
        }
        offset = entry_end;
    }
    Ok(())
}

fn scan_block(
    block: &[u8],
    mut visit: impl FnMut(DirEntry) -> Result<(), Error>,
) -> Result<(), Error> {
    for_each_entry_block(block, |inode, file_type, name| {
        visit(DirEntry {
            inode,
            file_type,
            name: name.to_vec(),
        })
    })
}

/// Iterate a directory image block by block.
pub(crate) fn for_each_entry(
    data: &[u8],
    block_size: usize,
    mut visit: impl FnMut(DirEntry) -> Result<(), Error>,
) -> Result<(), Error> {
    if block_size == 0 || data.len() % block_size != 0 {
        return Err(Error::Corrupted);
    }
    for block in data.chunks_exact(block_size) {
        scan_block(block, &mut visit)?;
    }
    Ok(())
}

/// Whether a directory block ends with the `metadata_csum` tail record.
pub(crate) fn has_tail(block: &[u8]) -> bool {
    let Some(offset) = block.len().checked_sub(DIR_ENTRY_TAIL) else {
        return false;
    };
    le_u32(block, offset) == Ok(0)
        && le_u16(block, offset + 4) == Ok(DIR_ENTRY_TAIL as u16)
        && block.get(offset + 6) == Some(&0)
        && block.get(offset + 7) == Some(&DIR_TAIL_FILETYPE)
}

fn align4(value: usize) -> usize {
    (value + 3) & !3
}

fn write_entry(
    block: &mut [u8],
    offset: usize,
    rec_len: usize,
    name: &[u8],
    ino: u32,
    file_type: u8,
) -> Result<(), Error> {
    let rec_len_u16 = u16::try_from(rec_len).map_err(|_| Error::Corrupted)?;
    let name_len = u8::try_from(name.len()).map_err(|_| Error::NameTooLong)?;
    let slot_end = offset.checked_add(rec_len).ok_or(Error::Corrupted)?;
    let name_end = offset
        .checked_add(DIR_ENTRY_MIN)
        .and_then(|start| start.checked_add(name.len()))
        .ok_or(Error::Corrupted)?;
    if slot_end > block.len() || name_end > slot_end {
        return Err(Error::Corrupted);
    }
    block
        .get_mut(offset..slot_end)
        .ok_or(Error::Corrupted)?
        .fill(0);
    put_u32(block, offset, ino)?;
    put_u16(block, offset + 4, rec_len_u16)?;
    block[offset + 6] = name_len;
    block[offset + 7] = file_type;
    block
        .get_mut(offset + DIR_ENTRY_MIN..name_end)
        .ok_or(Error::Corrupted)?
        .copy_from_slice(name);
    Ok(())
}

/// Insert a new entry into one linear directory block.
///
/// Returns `Ok(false)` when the block has no usable free space or ends with a
/// checksum tail that leaves no room. The caller is responsible for skipping
/// htree root blocks and for recomputing the block checksum.
pub(crate) fn insert_entry(
    block: &mut [u8],
    name: &[u8],
    ino: u32,
    file_type: u8,
) -> Result<bool, Error> {
    if ino == 0 {
        return Err(Error::InvalidArgument);
    }
    if name.is_empty() || name.len() > MAX_NAME_LEN || name.contains(&b'/') || name.contains(&0) {
        return Err(Error::InvalidName);
    }
    let needed = align4(DIR_ENTRY_MIN + name.len());
    let mut offset = 0usize;
    while offset < block.len() {
        let entry_end = offset.checked_add(DIR_ENTRY_MIN).ok_or(Error::Corrupted)?;
        if entry_end > block.len() {
            return Err(Error::Corrupted);
        }
        let inode = le_u32(block, offset)?;
        let rec_len = usize::from(le_u16(block, offset + 4)?);
        let name_len = block[offset + 6];
        let kind = block[offset + 7];
        if rec_len < DIR_ENTRY_MIN || rec_len % 4 != 0 {
            return Err(Error::Corrupted);
        }
        let slot_end = offset.checked_add(rec_len).ok_or(Error::Corrupted)?;
        if slot_end > block.len() {
            return Err(Error::Corrupted);
        }
        if inode == 0
            && rec_len == DIR_ENTRY_TAIL
            && name_len == 0
            && kind == DIR_TAIL_FILETYPE
            && slot_end == block.len()
        {
            return Ok(false);
        }
        if inode == 0 {
            if rec_len >= needed {
                write_entry(block, offset, rec_len, name, ino, file_type)?;
                return Ok(true);
            }
        } else {
            let used = align4(DIR_ENTRY_MIN + usize::from(name_len));
            if used > rec_len {
                return Err(Error::Corrupted);
            }
            if rec_len - used >= needed {
                put_u16(block, offset + 4, used as u16)?;
                write_entry(block, offset + used, rec_len - used, name, ino, file_type)?;
                return Ok(true);
            }
        }
        offset = slot_end;
    }
    Ok(false)
}

/// Inode and type of a directory entry removed from a block.
pub(crate) struct RemovedEntry {
    pub inode: u32,
    pub file_type: u8,
}

fn entry_name(block: &[u8], offset: usize, name_len: usize) -> Result<&[u8], Error> {
    let start = offset.checked_add(DIR_ENTRY_MIN).ok_or(Error::Corrupted)?;
    let end = start.checked_add(name_len).ok_or(Error::Corrupted)?;
    block.get(start..end).ok_or(Error::Corrupted)
}

fn valid_name(name: &[u8]) -> bool {
    !name.is_empty() && name.len() <= MAX_NAME_LEN && !name.contains(&b'/') && !name.contains(&0)
}

/// Remove one entry from a linear directory block.
///
/// The freed space is merged into the previous entry's `rec_len`; if the
/// removed entry is the first one in the block, its `inode` is cleared and the
/// `rec_len` is kept so the slot can be reused by later insertions. The
/// checksum tail is left untouched and must be refreshed by the caller.
pub(crate) fn remove_entry(block: &mut [u8], name: &[u8]) -> Result<Option<RemovedEntry>, Error> {
    if !valid_name(name) {
        return Err(Error::InvalidName);
    }
    let mut previous: Option<(usize, usize)> = None;
    let mut offset = 0usize;
    while offset < block.len() {
        let header_end = offset.checked_add(DIR_ENTRY_MIN).ok_or(Error::Corrupted)?;
        if header_end > block.len() {
            return Err(Error::Corrupted);
        }
        let inode = le_u32(block, offset)?;
        let rec_len = usize::from(le_u16(block, offset + 4)?);
        let name_len = usize::from(block[offset + 6]);
        let kind = block[offset + 7];
        if rec_len < DIR_ENTRY_MIN || rec_len % 4 != 0 {
            return Err(Error::Corrupted);
        }
        let entry_end = offset.checked_add(rec_len).ok_or(Error::Corrupted)?;
        if entry_end > block.len() {
            return Err(Error::Corrupted);
        }
        if inode == 0
            && rec_len == DIR_ENTRY_TAIL
            && name_len == 0
            && kind == DIR_TAIL_FILETYPE
            && entry_end == block.len()
        {
            return Ok(None);
        }
        if inode != 0 {
            let candidate = entry_name(block, offset, name_len)?;
            if candidate == name {
                if let Some((prev_offset, prev_rec_len)) = previous {
                    let merged = prev_rec_len.checked_add(rec_len).ok_or(Error::Corrupted)?;
                    let merged = u16::try_from(merged).map_err(|_| Error::Corrupted)?;
                    put_u16(block, prev_offset + 4, merged)?;
                    block
                        .get_mut(offset..entry_end)
                        .ok_or(Error::Corrupted)?
                        .fill(0);
                } else {
                    // Keep rec_len so the slot is a reusable free entry.
                    put_u32(block, offset, 0)?;
                }
                return Ok(Some(RemovedEntry {
                    inode,
                    file_type: kind,
                }));
            }
        }
        previous = Some((offset, rec_len));
        offset = entry_end;
    }
    Ok(None)
}

/// Point an existing directory entry at another inode, preserving its name and
/// `rec_len`. Used to replace a rename target in place.
pub(crate) fn set_entry_inode(
    block: &mut [u8],
    name: &[u8],
    ino: u32,
    file_type: u8,
) -> Result<bool, Error> {
    if ino == 0 || !valid_name(name) {
        return Err(Error::InvalidArgument);
    }
    let mut offset = 0usize;
    while offset < block.len() {
        let header_end = offset.checked_add(DIR_ENTRY_MIN).ok_or(Error::Corrupted)?;
        if header_end > block.len() {
            return Err(Error::Corrupted);
        }
        let inode = le_u32(block, offset)?;
        let rec_len = usize::from(le_u16(block, offset + 4)?);
        let name_len = usize::from(block[offset + 6]);
        if rec_len < DIR_ENTRY_MIN || rec_len % 4 != 0 {
            return Err(Error::Corrupted);
        }
        let entry_end = offset.checked_add(rec_len).ok_or(Error::Corrupted)?;
        if entry_end > block.len() {
            return Err(Error::Corrupted);
        }
        if inode != 0 {
            let candidate = entry_name(block, offset, name_len)?;
            if candidate == name {
                put_u32(block, offset, ino)?;
                block[offset + 7] = file_type;
                return Ok(true);
            }
        }
        offset = entry_end;
    }
    Ok(false)
}

/// Initialize a directory data block with `.` and `..`.
///
/// `tail` adds the 12-byte `metadata_csum` record at the end of the block; the
/// caller computes the checksum afterwards.
pub(crate) fn init_dir_block(
    block: &mut [u8],
    self_ino: u32,
    parent_ino: u32,
    dir_type: u8,
    tail: bool,
) -> Result<(), Error> {
    let tail_len = if tail { DIR_ENTRY_TAIL } else { 0 };
    let body = block
        .len()
        .checked_sub(tail_len)
        .ok_or(Error::InvalidArgument)?;
    if body < 3 * DIR_ENTRY_MIN {
        return Err(Error::InvalidArgument);
    }
    block.fill(0);
    write_entry(block, 0, 12, b".", self_ino, dir_type)?;
    write_entry(block, 12, body - 12, b"..", parent_ino, dir_type)?;
    if tail {
        put_u32(block, body, 0)?;
        put_u16(block, body + 4, DIR_ENTRY_TAIL as u16)?;
        block[body + 6] = 0;
        block[body + 7] = DIR_TAIL_FILETYPE;
    }
    Ok(())
}

/// Initialize an appended directory block: one free entry covering the body.
///
/// Appended blocks never carry `.` or `..`; those live in the first block.
pub(crate) fn init_free_dir_block(block: &mut [u8], tail: bool) -> Result<(), Error> {
    let tail_len = if tail { DIR_ENTRY_TAIL } else { 0 };
    let body = block
        .len()
        .checked_sub(tail_len)
        .ok_or(Error::InvalidArgument)?;
    if body < DIR_ENTRY_MIN {
        return Err(Error::InvalidArgument);
    }
    block.fill(0);
    put_u32(block, 0, 0)?;
    put_u16(
        block,
        4,
        u16::try_from(body).map_err(|_| Error::InvalidArgument)?,
    )?;
    block[6] = 0;
    block[7] = 0;
    if tail {
        put_u32(block, body, 0)?;
        put_u16(block, body + 4, DIR_ENTRY_TAIL as u16)?;
        block[body + 6] = 0;
        block[body + 7] = DIR_TAIL_FILETYPE;
    }
    Ok(())
}

/// Find a name in a directory image and return its inode number.
pub(crate) fn lookup_in(data: &[u8], block_size: usize, name: &[u8]) -> Result<Option<u32>, Error> {
    if name.is_empty() || name.len() > MAX_NAME_LEN || name.contains(&b'/') || name.contains(&0) {
        return Err(Error::InvalidName);
    }
    if block_size == 0 || data.len() % block_size != 0 {
        return Err(Error::Corrupted);
    }
    for block in data.chunks_exact(block_size) {
        let mut offset = 0usize;
        while offset < block.len() {
            let header_end = offset.checked_add(DIR_ENTRY_MIN).ok_or(Error::Corrupted)?;
            if header_end > block.len() {
                return Err(Error::Corrupted);
            }
            let inode = le_u32(block, offset)?;
            let rec_len = usize::from(le_u16(block, offset + 4)?);
            let name_len = usize::from(block[offset + 6]);
            let kind = block[offset + 7];
            if rec_len < DIR_ENTRY_MIN || rec_len % 4 != 0 {
                return Err(Error::Corrupted);
            }
            let entry_end = offset.checked_add(rec_len).ok_or(Error::Corrupted)?;
            if entry_end > block.len() {
                return Err(Error::Corrupted);
            }
            if inode == 0
                && rec_len == DIR_ENTRY_TAIL
                && name_len == 0
                && kind == DIR_TAIL_FILETYPE
                && entry_end == block.len()
            {
                break;
            }
            if inode != 0 {
                let payload = rec_len - DIR_ENTRY_MIN;
                if name_len > payload || name_len > MAX_NAME_LEN {
                    return Err(Error::Corrupted);
                }
                let name_start = offset + DIR_ENTRY_MIN;
                let name_end = name_start.checked_add(name_len).ok_or(Error::Corrupted)?;
                let candidate = block.get(name_start..name_end).ok_or(Error::Corrupted)?;
                if candidate.contains(&0) || candidate.contains(&b'/') {
                    return Err(Error::Corrupted);
                }
                if candidate == name {
                    return Ok(Some(inode));
                }
            }
            offset = entry_end;
        }
    }
    Ok(None)
}
