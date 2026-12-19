// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 X Linux contributors
//
//! CRC32c/CRC16 metadata checksums used by ext4 write support.
//!
//! ext4 uses the raw CRC32c state (initial value `!0`, no final inversion),
//! the same convention as `crc32c_le()` in the kernel and e2fsprogs. All
//! checksum seeds and coverage regions follow e2fsprogs 1.47: superblock over
//! `[0, 1020)`, group descriptors with `bg_checksum` zeroed (CRC32c) or
//! skipped (legacy CRC16), inode and directory-block checksums seeded with
//! the inode number and generation.

use crate::dir::{DIR_ENTRY_TAIL, has_tail};
use crate::superblock::INCOMPAT_CSUM_SEED;
use crate::{Error, Superblock, le_u16};

const CRC32C_POLY: u32 = 0x82F6_3B78;

const fn crc32c_table() -> [u32; 256] {
    let mut table = [0u32; 256];
    let mut index = 0usize;
    while index < 256 {
        let mut crc = index as u32;
        let mut bit = 0;
        while bit < 8 {
            crc = if crc & 1 != 0 {
                (crc >> 1) ^ CRC32C_POLY
            } else {
                crc >> 1
            };
            bit += 1;
        }
        table[index] = crc;
        index += 1;
    }
    table
}

const CRC32C_TABLE: [u32; 256] = crc32c_table();

/// Update a raw CRC32c state. The caller supplies the initial value and
/// applies any final inversion itself (ext4 does not invert).
pub(crate) fn crc32c(mut crc: u32, data: &[u8]) -> u32 {
    for byte in data {
        let index = ((crc ^ u32::from(*byte)) & 0xff) as usize;
        crc = (crc >> 8) ^ CRC32C_TABLE[index];
    }
    crc
}

/// Feed `len` zero bytes into a CRC32c state (kept for unit tests).
#[cfg(test)]
pub(crate) fn crc32c_zeros(mut crc: u32, mut len: usize) -> u32 {
    const ZEROS: [u8; 64] = [0u8; 64];
    while len >= ZEROS.len() {
        crc = crc32c(crc, &ZEROS);
        len -= ZEROS.len();
    }
    if len > 0 {
        crc = crc32c(crc, &ZEROS[..len]);
    }
    crc
}

/// Update a legacy CRC16 (`gdt_csum`) state.
pub(crate) fn crc16(mut crc: u16, data: &[u8]) -> u16 {
    for byte in data {
        crc ^= u16::from(*byte);
        let mut bit = 0;
        while bit < 8 {
            crc = if crc & 1 != 0 {
                (crc >> 1) ^ 0xA001
            } else {
                crc >> 1
            };
            bit += 1;
        }
    }
    crc
}

/// Seed shared by group, bitmap, inode and directory-block checksums.
pub(crate) fn checksum_seed(superblock: &Superblock) -> u32 {
    if superblock.feature_incompat & INCOMPAT_CSUM_SEED != 0 {
        superblock.checksum_seed
    } else {
        crc32c(!0, &superblock.uuid)
    }
}

/// Compute the superblock checksum over `[0, 1020)` and store it at 1020.
pub(crate) fn superblock_set(raw: &mut [u8]) -> Result<(), Error> {
    if raw.len() < Superblock::SIZE {
        return Err(Error::InvalidArgument);
    }
    let crc = crc32c(!0, raw.get(..Superblock::SIZE - 4).ok_or(Error::Corrupted)?);
    raw.get_mut(Superblock::SIZE - 4..Superblock::SIZE)
        .ok_or(Error::Corrupted)?
        .copy_from_slice(&crc.to_le_bytes());
    Ok(())
}

/// Compute a group-descriptor checksum over the descriptor bytes.
pub(crate) fn group_desc_csum(
    superblock: &Superblock,
    group: u32,
    raw: &[u8],
) -> Result<u32, Error> {
    if !superblock.has_metadata_csum() && !superblock.has_gdt_csum() {
        return Ok(0);
    }
    let size = usize::from(superblock.desc_size()?);
    if raw.len() < size || !matches!(size, 32 | 64) {
        return Err(Error::Corrupted);
    }
    if superblock.has_metadata_csum() {
        let mut copy = [0u8; 64];
        copy.get_mut(..size)
            .ok_or(Error::Corrupted)?
            .copy_from_slice(&raw[..size]);
        copy.get_mut(30..32).ok_or(Error::Corrupted)?.fill(0);
        let mut crc = crc32c(checksum_seed(superblock), &group.to_le_bytes());
        crc = crc32c(crc, &copy[..size]);
        Ok(crc)
    } else {
        // Legacy `gdt_csum` skips the two checksum bytes entirely.
        let mut crc = crc16(!0, &superblock.uuid);
        crc = crc16(crc, &group.to_le_bytes());
        crc = crc16(crc, raw.get(..30).ok_or(Error::Corrupted)?);
        crc = crc16(crc, raw.get(32..size).ok_or(Error::Corrupted)?);
        Ok(u32::from(crc))
    }
}

/// Store the group-descriptor checksum at offset 30.
pub(crate) fn group_desc_set(
    superblock: &Superblock,
    group: u32,
    raw: &mut [u8],
) -> Result<u32, Error> {
    let crc = group_desc_csum(superblock, group, raw)?;
    let end = raw.get_mut(30..32).ok_or(Error::Corrupted)?;
    end.copy_from_slice(&(crc as u16).to_le_bytes());
    Ok(crc)
}

/// Compute a bitmap checksum. Block bitmaps cover
/// `s_clusters_per_group / 8` bytes; inode bitmaps cover
/// `s_inodes_per_group / 8` bytes.
pub(crate) fn bitmap_csum(
    superblock: &Superblock,
    bitmap: &[u8],
    inode: bool,
) -> Result<u32, Error> {
    let bits = if inode {
        superblock.inodes_per_group
    } else {
        superblock.clusters_per_group
    };
    let mut size = usize::try_from(bits / 8).map_err(|_| Error::Corrupted)?;
    if size == 0 {
        size = 1;
    }
    let covered = bitmap.get(..size).ok_or(Error::Corrupted)?;
    Ok(crc32c(checksum_seed(superblock), covered))
}

/// Compute an inode checksum. `raw` must have `i_checksum_lo`/`_hi` already
/// zeroed. Only `metadata_csum` filesystems use this value.
pub(crate) fn inode_csum(superblock: &Superblock, ino: u32, raw: &[u8]) -> Result<u32, Error> {
    if raw.len() < 128 {
        return Err(Error::InvalidArgument);
    }
    let generation = crate::le_u32(raw, 100)?;
    let mut crc = crc32c(checksum_seed(superblock), &ino.to_le_bytes());
    crc = crc32c(crc, &generation.to_le_bytes());
    crc = crc32c(crc, raw.get(..124).ok_or(Error::Corrupted)?);
    crc = crc32c(crc, &[0u8, 0u8]);
    // For 128-byte inodes there is no `i_extra_isize`; the two reserved bytes
    // after `i_checksum_lo` are still covered by the checksum.
    let extended = if raw.len() > 128 {
        let extra = usize::from(le_u16(raw, 128)?);
        128usize
            .checked_add(extra)
            .ok_or(Error::Corrupted)?
            .min(raw.len())
    } else {
        128
    };
    crc = crc32c(crc, raw.get(126..extended).ok_or(Error::Corrupted)?);
    crc = crc32c(crc, raw.get(extended..).ok_or(Error::Corrupted)?);
    Ok(crc)
}

/// Zero any stale checksum fields, compute and store the inode checksum.
pub(crate) fn inode_set_csum(
    superblock: &Superblock,
    ino: u32,
    raw: &mut [u8],
) -> Result<(), Error> {
    if !superblock.has_metadata_csum() {
        return Ok(());
    }
    if raw.len() < 128 {
        return Err(Error::InvalidArgument);
    }
    raw.get_mut(124..126).ok_or(Error::Corrupted)?.fill(0);
    let has_high = raw.len() > 128 && le_u16(raw, 128)? >= 4 && raw.len() >= 132;
    if has_high {
        raw.get_mut(130..132).ok_or(Error::Corrupted)?.fill(0);
    }
    let crc = inode_csum(superblock, ino, raw)?;
    raw.get_mut(124..126)
        .ok_or(Error::Corrupted)?
        .copy_from_slice(&(crc as u16).to_le_bytes());
    if has_high {
        raw.get_mut(130..132)
            .ok_or(Error::Corrupted)?
            .copy_from_slice(&((crc >> 16) as u16).to_le_bytes());
    }
    Ok(())
}

/// Recompute and store the trailing checksum of a directory block.
pub(crate) fn dirblock_set(
    superblock: &Superblock,
    ino: u32,
    generation: u32,
    block: &mut [u8],
) -> Result<(), Error> {
    if !superblock.has_metadata_csum() {
        return Ok(());
    }
    let tail = block
        .len()
        .checked_sub(DIR_ENTRY_TAIL)
        .ok_or(Error::Corrupted)?;
    if !has_tail(block) {
        return Err(Error::Corrupted);
    }
    let mut crc = crc32c(checksum_seed(superblock), &ino.to_le_bytes());
    crc = crc32c(crc, &generation.to_le_bytes());
    crc = crc32c(crc, block.get(..tail).ok_or(Error::Corrupted)?);
    block
        .get_mut(tail + 8..tail + DIR_ENTRY_TAIL)
        .ok_or(Error::Corrupted)?
        .copy_from_slice(&crc.to_le_bytes());
    Ok(())
}
