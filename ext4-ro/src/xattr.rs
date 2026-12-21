// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 X Linux contributors
//
//! Persistent extended attributes stored in the inode body and in external
//! xattr blocks.
//!
//! Both layouts follow the ext4 format: entries grow forward from the start of
//! the area and values grow backward from its end with 4-byte alignment. The
//! inode body offsets are relative to the first entry (right after the
//! `h_magic` word); external block offsets are relative to the block start.
//! External blocks carry a CRC32c checksum over the block number and the whole
//! block when `metadata_csum` is enabled. Shared external blocks
//! (`h_refcount > 1`) are copied instead of being modified in place.

use alloc::string::String;
use alloc::vec::Vec;

use crate::checksum;
use crate::device::zeroed_vec;
use crate::{
    Error, Ext4, Inode, WritableBlockDevice, WriteError, le_u16, le_u32, put_u16, put_u32,
};

/// Xattr magic stored in `h_magic` (inode body) and `ext4_xattr_header`.
pub const XATTR_MAGIC: u32 = 0xEA02_0000;
/// `setxattr` flag: fail when the attribute already exists.
pub const XATTR_CREATE: u32 = 1;
/// `setxattr` flag: fail when the attribute does not exist.
pub const XATTR_REPLACE: u32 = 2;

const XATTR_HEADER_SIZE: usize = 32;
const XATTR_ENTRY_HEADER: usize = 16;

/// Xattr name indices defined by ext4.
pub const XATTR_INDEX_USER: u8 = 1;
pub const XATTR_INDEX_POSIX_ACL_ACCESS: u8 = 2;
pub const XATTR_INDEX_POSIX_ACL_DEFAULT: u8 = 3;
pub const XATTR_INDEX_TRUSTED: u8 = 4;
pub const XATTR_INDEX_LUSTRE: u8 = 5;
pub const XATTR_INDEX_SECURITY: u8 = 6;

#[derive(Clone, Debug, PartialEq, Eq)]
struct XattrRecord {
    index: u8,
    name: Vec<u8>,
    value: Vec<u8>,
}

type XattrBlock = Option<(u64, Vec<u8>)>;
type InodeXattrs = (Vec<u8>, Inode, Vec<XattrRecord>, XattrBlock);

fn align4(value: usize) -> Option<usize> {
    value.checked_add(3).map(|value| value & !3)
}

fn prefix_for_index(index: u8) -> Option<&'static [u8]> {
    match index {
        XATTR_INDEX_USER => Some(b"user."),
        XATTR_INDEX_POSIX_ACL_ACCESS => Some(b"system.posix_acl_access"),
        XATTR_INDEX_POSIX_ACL_DEFAULT => Some(b"system.posix_acl_default"),
        XATTR_INDEX_TRUSTED => Some(b"trusted."),
        XATTR_INDEX_LUSTRE => Some(b"lustre."),
        XATTR_INDEX_SECURITY => Some(b"security."),
        _ => None,
    }
}

fn split_xattr_name(name: &str) -> Result<(u8, Vec<u8>), Error> {
    if name.is_empty() || name.len() > 255 || name.as_bytes().contains(&0) {
        return Err(Error::InvalidName);
    }
    if name == "system.posix_acl_access" {
        return Ok((XATTR_INDEX_POSIX_ACL_ACCESS, Vec::new()));
    }
    if name == "system.posix_acl_default" {
        return Ok((XATTR_INDEX_POSIX_ACL_DEFAULT, Vec::new()));
    }
    for (prefix, index) in [
        ("user.", XATTR_INDEX_USER),
        ("trusted.", XATTR_INDEX_TRUSTED),
        ("security.", XATTR_INDEX_SECURITY),
        ("lustre.", XATTR_INDEX_LUSTRE),
    ] {
        if let Some(suffix) = name.strip_prefix(prefix) {
            if suffix.is_empty() {
                return Err(Error::InvalidName);
            }
            let mut bytes = Vec::new();
            bytes
                .try_reserve_exact(suffix.len())
                .map_err(|_| Error::NoMemory)?;
            bytes.extend_from_slice(suffix.as_bytes());
            return Ok((index, bytes));
        }
    }
    Err(Error::UnsupportedFeature)
}

fn is_acl_index(index: u8) -> bool {
    matches!(
        index,
        XATTR_INDEX_POSIX_ACL_ACCESS | XATTR_INDEX_POSIX_ACL_DEFAULT
    )
}

fn validate_record(record: &XattrRecord) -> Result<(), Error> {
    if record.name.len() > 255 {
        return Err(Error::NameTooLong);
    }
    if record.name.contains(&0) || record.name.contains(&b'/') {
        return Err(Error::InvalidName);
    }
    if prefix_for_index(record.index).is_none() {
        return Err(Error::UnsupportedFeature);
    }
    // POSIX ACL xattrs use the special ext4 indices 2/3 with an empty name;
    // every other attribute index stores a non-empty suffix.
    if is_acl_index(record.index) != record.name.is_empty() {
        return Err(Error::InvalidName);
    }
    Ok(())
}

fn entry_size(name_len: usize) -> Result<usize, Error> {
    align4(
        XATTR_ENTRY_HEADER
            .checked_add(name_len)
            .ok_or(Error::Corrupted)?,
    )
    .ok_or(Error::Corrupted)
}

/// Decode the entries of one xattr area.
///
/// `entries_start` points at the first `ext4_xattr_entry` and `value_base` is
/// the base used by `e_value_offs` (`IFIRST` for inode-body attributes, block
/// start for external blocks). `value_limit` is the number of bytes available
/// from `value_base`.
fn parse_entries(
    area: &[u8],
    entries_start: usize,
    value_base: usize,
    value_limit: usize,
    records: &mut Vec<XattrRecord>,
) -> Result<(), Error> {
    let mut offset = entries_start;
    let mut steps = 0usize;
    loop {
        steps += 1;
        if steps > 4096 {
            return Err(Error::Corrupted);
        }
        let header_end = offset
            .checked_add(XATTR_ENTRY_HEADER)
            .ok_or(Error::Corrupted)?;
        if header_end > area.len() {
            return Err(Error::Corrupted);
        }
        let first_word = le_u32(area, offset)?;
        if first_word == 0 {
            return Ok(());
        }
        let name_len = usize::from(area[offset]);
        let index = area[offset + 1];
        let value_offs = usize::from(le_u16(area, offset + 2)?);
        let value_inum = le_u32(area, offset + 4)?;
        let value_size =
            usize::try_from(le_u32(area, offset + 8)?).map_err(|_| Error::Corrupted)?;
        if value_inum != 0 {
            return Err(Error::UnsupportedFeature);
        }
        if name_len > 255 {
            return Err(Error::Corrupted);
        }
        if is_acl_index(index) != (name_len == 0) {
            return Err(Error::Corrupted);
        }
        let size = entry_size(name_len)?;
        let entry_end = offset.checked_add(size).ok_or(Error::Corrupted)?;
        if entry_end > area.len() {
            return Err(Error::Corrupted);
        }
        let name_start = offset + XATTR_ENTRY_HEADER;
        let name_end = name_start.checked_add(name_len).ok_or(Error::Corrupted)?;
        let name = area.get(name_start..name_end).ok_or(Error::Corrupted)?;
        if name.contains(&0) || name.contains(&b'/') {
            return Err(Error::Corrupted);
        }
        let value_end = value_offs.checked_add(value_size).ok_or(Error::Corrupted)?;
        if value_end > value_limit {
            return Err(Error::Corrupted);
        }
        let absolute = value_base.checked_add(value_offs).ok_or(Error::Corrupted)?;
        let absolute_end = absolute.checked_add(value_size).ok_or(Error::Corrupted)?;
        let value = area.get(absolute..absolute_end).ok_or(Error::Corrupted)?;
        let mut owned_name = Vec::new();
        owned_name
            .try_reserve_exact(name.len())
            .map_err(|_| Error::NoMemory)?;
        owned_name.extend_from_slice(name);
        let mut owned_value = Vec::new();
        owned_value
            .try_reserve_exact(value.len())
            .map_err(|_| Error::NoMemory)?;
        owned_value.extend_from_slice(value);
        records.push(XattrRecord {
            index,
            name: owned_name,
            value: owned_value,
        });
        offset = entry_end;
    }
}

/// Serialize `records` into the inode-body xattr area starting at `start`.
///
/// Returns `Ok(false)` when the records do not fit. The caller supplies `raw`
/// with the inode fields already encoded; the xattr area is rewritten.
fn serialize_ibody(records: &[XattrRecord], raw: &mut [u8], start: usize) -> Result<bool, Error> {
    let magic_end = start.checked_add(4).ok_or(Error::Corrupted)?;
    if magic_end >= raw.len() {
        return Ok(false);
    }
    let body_len = raw.len().checked_sub(magic_end).ok_or(Error::Corrupted)?;
    let mut entries_bytes = 4usize;
    for record in records {
        entries_bytes = entries_bytes
            .checked_add(entry_size(record.name.len())?)
            .ok_or(Error::Corrupted)?;
    }
    if entries_bytes > body_len {
        return Ok(false);
    }
    let mut offsets: Vec<usize> = Vec::new();
    offsets
        .try_reserve_exact(records.len())
        .map_err(|_| Error::NoMemory)?;
    let mut cursor = body_len;
    for record in records {
        if record.value.is_empty() {
            offsets.push(0);
            continue;
        }
        let Some(end) = cursor.checked_sub(record.value.len()) else {
            return Ok(false);
        };
        cursor = end & !3;
        if cursor < entries_bytes {
            return Ok(false);
        }
        offsets.push(cursor);
    }
    let area = raw.get_mut(start..).ok_or(Error::Corrupted)?;
    area.fill(0);
    put_u32(area, 0, XATTR_MAGIC)?;
    let mut offset = 4usize;
    for (record, value_offs) in records.iter().zip(offsets.iter()) {
        validate_record(record)?;
        let size = entry_size(record.name.len())?;
        let name_len = u8::try_from(record.name.len()).map_err(|_| Error::NameTooLong)?;
        let offs_u16 = u16::try_from(*value_offs).map_err(|_| Error::Corrupted)?;
        let value_size = u32::try_from(record.value.len()).map_err(|_| Error::Corrupted)?;
        area[offset] = name_len;
        area[offset + 1] = record.index;
        put_u16(area, offset + 2, offs_u16)?;
        put_u32(area, offset + 4, 0)?;
        put_u32(area, offset + 8, value_size)?;
        put_u32(area, offset + 12, 0)?;
        let name_start = offset + XATTR_ENTRY_HEADER;
        let name_end = name_start
            .checked_add(record.name.len())
            .ok_or(Error::Corrupted)?;
        area.get_mut(name_start..name_end)
            .ok_or(Error::Corrupted)?
            .copy_from_slice(&record.name);
        if !record.value.is_empty() {
            let value_start = 4usize.checked_add(*value_offs).ok_or(Error::Corrupted)?;
            let value_end = value_start
                .checked_add(record.value.len())
                .ok_or(Error::Corrupted)?;
            area.get_mut(value_start..value_end)
                .ok_or(Error::Corrupted)?
                .copy_from_slice(&record.value);
        }
        offset = offset.checked_add(size).ok_or(Error::Corrupted)?;
    }
    // The remaining entry bytes are already zero (the terminator).
    if offset >= area.len() {
        return Err(Error::Corrupted);
    }
    Ok(true)
}

/// Hash one external-block entry (`e_hash`) as expected by e2fsck/ext4.
fn xattr_entry_hash(name: &[u8], value: &[u8]) -> u32 {
    let mut hash = 0u32;
    for byte in name {
        hash = hash.rotate_left(5) ^ u32::from(*byte);
    }
    let mut offset = 0usize;
    while offset < value.len() {
        let mut word = [0u8; 4];
        let remaining = value.len() - offset;
        let take = remaining.min(4);
        if let Some(source) = value.get(offset..offset + take)
            && let Some(slot) = word.get_mut(..take)
        {
            slot.copy_from_slice(source);
        }
        hash = hash.rotate_left(16) ^ u32::from_le_bytes(word);
        offset += 4;
    }
    hash
}

/// Serialize `records` into an external xattr block image without checksum.
fn serialize_block(records: &[XattrRecord], block: &mut [u8]) -> Result<(), Error> {
    if block.len() < XATTR_HEADER_SIZE + 4 {
        return Err(Error::InvalidSuperblock);
    }
    let mut entries_bytes = 4usize;
    for record in records {
        entries_bytes = entries_bytes
            .checked_add(entry_size(record.name.len())?)
            .ok_or(Error::Corrupted)?;
    }
    let entries_end = XATTR_HEADER_SIZE
        .checked_add(entries_bytes)
        .ok_or(Error::Corrupted)?;
    if entries_end > block.len() {
        return Err(Error::NoMemory);
    }
    let mut offsets: Vec<usize> = Vec::new();
    offsets
        .try_reserve_exact(records.len())
        .map_err(|_| Error::NoMemory)?;
    let mut cursor = block.len();
    for record in records {
        if record.value.is_empty() {
            offsets.push(0);
            continue;
        }
        let Some(end) = cursor.checked_sub(record.value.len()) else {
            return Err(Error::NoMemory);
        };
        cursor = end & !3;
        if cursor < entries_end {
            return Err(Error::NoMemory);
        }
        offsets.push(cursor);
    }
    block.fill(0);
    put_u32(block, 0, XATTR_MAGIC)?;
    put_u32(block, 4, 1)?;
    put_u32(block, 8, 1)?;
    put_u32(block, 12, 0)?;
    put_u32(block, 16, 0)?;
    let mut offset = XATTR_HEADER_SIZE;
    for (record, value_offs) in records.iter().zip(offsets.iter()) {
        validate_record(record)?;
        let size = entry_size(record.name.len())?;
        let name_len = u8::try_from(record.name.len()).map_err(|_| Error::NameTooLong)?;
        let offs_u16 = u16::try_from(*value_offs).map_err(|_| Error::Corrupted)?;
        let value_size = u32::try_from(record.value.len()).map_err(|_| Error::Corrupted)?;
        block[offset] = name_len;
        block[offset + 1] = record.index;
        put_u16(block, offset + 2, offs_u16)?;
        put_u32(block, offset + 4, 0)?;
        put_u32(block, offset + 8, value_size)?;
        put_u32(
            block,
            offset + 12,
            xattr_entry_hash(&record.name, &record.value),
        )?;
        let name_start = offset + XATTR_ENTRY_HEADER;
        let name_end = name_start
            .checked_add(record.name.len())
            .ok_or(Error::Corrupted)?;
        block
            .get_mut(name_start..name_end)
            .ok_or(Error::Corrupted)?
            .copy_from_slice(&record.name);
        if !record.value.is_empty() {
            let value_end = value_offs
                .checked_add(record.value.len())
                .ok_or(Error::Corrupted)?;
            block
                .get_mut(*value_offs..value_end)
                .ok_or(Error::Corrupted)?
                .copy_from_slice(&record.value);
        }
        offset = offset.checked_add(size).ok_or(Error::Corrupted)?;
    }
    Ok(())
}

fn set_block_checksum(
    block: &mut [u8],
    block_nr: u64,
    superblock: &crate::Superblock,
) -> Result<(), Error> {
    if block.len() < XATTR_HEADER_SIZE {
        return Err(Error::Corrupted);
    }
    if !superblock.has_metadata_csum() {
        put_u32(block, 16, 0)?;
        return Ok(());
    }
    let mut crc = checksum::crc32c(checksum::checksum_seed(superblock), &block_nr.to_le_bytes());
    let saved = block.get(16..20).ok_or(Error::Corrupted)?.to_vec();
    block.get_mut(16..20).ok_or(Error::Corrupted)?.fill(0);
    crc = checksum::crc32c(crc, block);
    if let Some(slot) = block.get_mut(16..20) {
        slot.copy_from_slice(&crc.to_le_bytes());
    } else {
        block
            .get_mut(16..20)
            .ok_or(Error::Corrupted)?
            .copy_from_slice(&saved);
        return Err(Error::Corrupted);
    }
    Ok(())
}

impl<D: crate::BlockDevice> Ext4<D> {
    fn ibody_area_start(&self, inode: &Inode, raw_len: usize) -> Option<usize> {
        if raw_len <= 128 {
            return None;
        }
        let extra = usize::from(inode.extra_isize);
        // The i_extra_isize and i_checksum_hi fields occupy bytes 128..132
        // and must never be overwritten by an ibody xattr header.
        if extra < 4 {
            return None;
        }
        let start = 128usize.checked_add(extra)?;
        if start.checked_add(4)? > raw_len {
            return None;
        }
        Some(start)
    }

    pub(crate) fn read_inode_raw_for_xattr(&mut self, ino: u32) -> Result<Vec<u8>, Error> {
        self.read_inode_raw(ino)
    }

    fn read_records(&mut self, ino: u32) -> Result<InodeXattrs, Error> {
        let raw = self.read_inode_raw_for_xattr(ino)?;
        let inode = Inode::parse(ino, &raw)?;
        inode.validate()?;
        let mut records = Vec::new();
        if let Some(start) = self.ibody_area_start(&inode, raw.len())
            && le_u32(&raw, start)? == XATTR_MAGIC
        {
            parse_entries(
                &raw,
                start + 4,
                start + 4,
                raw.len() - (start + 4),
                &mut records,
            )?;
        }
        let mut block = None;
        if inode.file_acl != 0 {
            let block_size = self.block_size as usize;
            if block_size < XATTR_HEADER_SIZE + 4 {
                return Err(Error::InvalidSuperblock);
            }
            let mut buffer = zeroed_vec(block_size)?;
            self.read_fs_block(inode.file_acl, &mut buffer)?;
            if le_u32(&buffer, 0)? != XATTR_MAGIC {
                return Err(Error::Corrupted);
            }
            let refcount = le_u32(&buffer, 4)?;
            if refcount == 0 {
                return Err(Error::Corrupted);
            }
            parse_entries(&buffer, XATTR_HEADER_SIZE, 0, block_size, &mut records)?;
            block = Some((inode.file_acl, buffer));
        }
        Ok((raw, inode, records, block))
    }

    /// Read one extended attribute by inode number.
    pub fn get_xattr(&mut self, ino: u32, name: &str) -> Result<Option<Vec<u8>>, Error> {
        let (index, suffix) = split_xattr_name(name)?;
        let (_, _, records, _) = self.read_records(ino)?;
        for record in records {
            if record.index == index && record.name == suffix {
                return Ok(Some(record.value));
            }
        }
        Ok(None)
    }

    /// List the full names of all extended attributes of an inode.
    pub fn list_xattrs(&mut self, ino: u32) -> Result<Vec<String>, Error> {
        let (_, _, records, _) = self.read_records(ino)?;
        let mut names = Vec::new();
        for record in &records {
            let Some(prefix) = prefix_for_index(record.index) else {
                continue;
            };
            let mut bytes = Vec::new();
            bytes
                .try_reserve_exact(prefix.len() + record.name.len())
                .map_err(|_| Error::NoMemory)?;
            bytes.extend_from_slice(prefix);
            bytes.extend_from_slice(&record.name);
            let name = String::from_utf8(bytes).map_err(|_| Error::InvalidName)?;
            if names.try_reserve(1).is_ok() {
                names.push(name);
            } else {
                return Err(Error::NoMemory);
            }
        }
        Ok(names)
    }
}

impl<D: WritableBlockDevice> Ext4<D> {
    fn release_xattr_block(&mut self, block_nr: u64, buffer: &[u8]) -> Result<(), WriteError> {
        let refcount = le_u32(buffer, 4)?;
        if refcount <= 1 {
            self.free_block(block_nr)?;
            return Ok(());
        }
        let mut updated = buffer.to_vec();
        put_u32(&mut updated, 4, refcount - 1)?;
        set_block_checksum(&mut updated, block_nr, &self.superblock)?;
        self.write_fs_block(block_nr, &updated)?;
        Ok(())
    }

    /// Create or replace an extended attribute.
    ///
    /// `flags` accepts [`XATTR_CREATE`] and [`XATTR_REPLACE`] (Linux ABI bits).
    /// Attributes are stored in the inode body when they fit and in an
    /// external xattr block otherwise.
    pub fn set_xattr(
        &mut self,
        ino: u32,
        name: &str,
        value: &[u8],
        flags: u32,
    ) -> Result<(), WriteError> {
        self.ensure_write_supported()?;
        if flags & !(XATTR_CREATE | XATTR_REPLACE) != 0
            || flags & XATTR_CREATE != 0 && flags & XATTR_REPLACE != 0
        {
            return Err(Error::InvalidArgument.into());
        }
        let (index, suffix) = split_xattr_name(name)?;
        let (raw, inode, mut records, old_block) = self.read_records(ino)?;
        let existing = records
            .iter()
            .position(|record| record.index == index && record.name == suffix);
        if existing.is_some() && flags & XATTR_CREATE != 0 {
            return Err(WriteError::AlreadyExists);
        }
        if existing.is_none() && flags & XATTR_REPLACE != 0 {
            return Err(WriteError::Filesystem(Error::NotFound));
        }
        let mut value_copy = Vec::new();
        value_copy
            .try_reserve_exact(value.len())
            .map_err(|_| Error::NoMemory)?;
        value_copy.extend_from_slice(value);
        if let Some(position) = existing {
            records[position].value = value_copy;
        } else {
            if records.try_reserve(1).is_err() {
                return Err(Error::NoMemory.into());
            }
            records.push(XattrRecord {
                index,
                name: suffix,
                value: value_copy,
            });
        }
        self.commit_xattrs(ino, raw, inode, &records, old_block)
    }

    /// Remove an extended attribute.
    pub fn remove_xattr(&mut self, ino: u32, name: &str) -> Result<(), WriteError> {
        self.ensure_write_supported()?;
        let (index, suffix) = split_xattr_name(name)?;
        let (raw, inode, mut records, old_block) = self.read_records(ino)?;
        let Some(position) = records
            .iter()
            .position(|record| record.index == index && record.name == suffix)
        else {
            return Err(WriteError::Filesystem(Error::NotFound));
        };
        records.remove(position);
        self.commit_xattrs(ino, raw, inode, &records, old_block)
    }

    fn commit_xattrs(
        &mut self,
        ino: u32,
        raw: Vec<u8>,
        mut inode: Inode,
        records: &[XattrRecord],
        old_block: XattrBlock,
    ) -> Result<(), WriteError> {
        let mut new_raw = raw.clone();
        let inode_size = new_raw.len();
        let ibody_start = self.ibody_area_start(&inode, inode_size);
        let mut stored_ibody = false;
        if !records.is_empty()
            && let Some(start) = ibody_start
        {
            let mut probe = new_raw.clone();
            if serialize_ibody(records, &mut probe, start)? {
                new_raw = probe;
                stored_ibody = true;
            }
        }
        if stored_ibody {
            inode.file_acl = 0;
            // Encode inode fields without touching the xattr area: encode
            // first, then reapply the serialized xattr body.
            let mut ibody = Vec::new();
            let start = ibody_start.ok_or(Error::Corrupted)?;
            let mut scratch = raw;
            inode.encode(&mut scratch)?;
            if let Some(body) = new_raw.get(start..inode_size) {
                ibody
                    .try_reserve_exact(body.len())
                    .map_err(|_| Error::NoMemory)?;
                ibody.extend_from_slice(body);
            }
            if let Some(dst) = scratch.get_mut(start..inode_size) {
                dst.copy_from_slice(&ibody);
            } else {
                return Err(Error::Corrupted.into());
            }
            self.write_inode_raw(ino, &mut scratch)?;
            if let Some((block_nr, buffer)) = old_block {
                self.release_xattr_block(block_nr, &buffer)?;
            }
            self.flush()?;
            return Ok(());
        }

        if records.is_empty() {
            inode.file_acl = 0;
            inode.encode(&mut new_raw)?;
            if let Some(start) = ibody_start
                && let Some(slot) = new_raw.get_mut(start..inode_size)
            {
                slot.fill(0);
            }
            self.write_inode_raw(ino, &mut new_raw)?;
            if let Some((block_nr, buffer)) = old_block {
                self.release_xattr_block(block_nr, &buffer)?;
            }
            self.flush()?;
            return Ok(());
        }

        // External block placement. Reuse the old block only when it is not
        // shared; shared blocks are copied so other inodes stay untouched.
        let block_size = self.block_size as usize;
        let mut block = zeroed_vec(block_size)?;
        if let Err(error) = serialize_block(records, &mut block) {
            return Err(match error {
                Error::NoMemory => WriteError::NoSpace,
                other => WriteError::Filesystem(other),
            });
        }
        let reuse = matches!(&old_block, Some((_, buffer)) if le_u32(buffer, 4).unwrap_or(0) <= 1);
        if reuse {
            let (block_nr, buffer) = old_block.as_ref().ok_or(Error::Corrupted)?;
            let block_nr = *block_nr;
            let saved = buffer.clone();
            set_block_checksum(&mut block, block_nr, &self.superblock)?;
            self.write_fs_block(block_nr, &block)?;
            if let Err(error) =
                self.write_external_inode(ino, raw, &mut inode, block_nr, ibody_start)
            {
                let _ = self.write_fs_block(block_nr, &saved);
                return Err(error);
            }
            self.flush()?;
            return Ok(());
        }
        let Some(block_nr) = self.allocate_block_checked()? else {
            return Err(WriteError::NoSpace);
        };
        set_block_checksum(&mut block, block_nr, &self.superblock)?;
        if let Err(error) = self.write_fs_block(block_nr, &block) {
            let _ = self.free_block(block_nr);
            return Err(error.into());
        }
        if let Err(error) = self.write_external_inode(ino, raw, &mut inode, block_nr, ibody_start) {
            let _ = self.free_block(block_nr);
            return Err(error);
        }
        if let Some((old_nr, buffer)) = old_block {
            self.release_xattr_block(old_nr, &buffer)?;
        }
        self.flush()?;
        Ok(())
    }

    fn write_external_inode(
        &mut self,
        ino: u32,
        raw: Vec<u8>,
        inode: &mut Inode,
        block_nr: u64,
        ibody_start: Option<usize>,
    ) -> Result<(), WriteError> {
        inode.file_acl = block_nr;
        let mut new_raw = raw;
        inode.encode(&mut new_raw)?;
        if let Some(start) = ibody_start {
            let len = new_raw.len();
            if let Some(slot) = new_raw.get_mut(start..len) {
                slot.fill(0);
            }
        }
        self.write_inode_raw(ino, &mut new_raw)?;
        Ok(())
    }

    fn allocate_block_checked(&mut self) -> Result<Option<u64>, WriteError> {
        match self.allocate_block() {
            Ok(block) => Ok(Some(block)),
            Err(WriteError::NoSpace) => Ok(None),
            Err(error) => Err(error),
        }
    }
}
