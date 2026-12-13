// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 X Linux contributors
//
//! ext4 superblock decoding and mount-time validation.

use crate::{EXT4_SUPER_MAGIC, Error, le_u16, le_u32, put_u16, put_u32};

/// `s_feature_compat` bits understood by this reader.
pub const COMPAT_HAS_JOURNAL: u32 = 0x0004;
pub const COMPAT_EXT_ATTR: u32 = 0x0008;
pub const COMPAT_DIR_INDEX: u32 = 0x0020;
pub const COMPAT_ORPHAN_FILE: u32 = 0x1000;

/// `s_feature_incompat` bits.
pub const INCOMPAT_COMPRESSION: u32 = 0x0001;
pub const INCOMPAT_FILETYPE: u32 = 0x0002;
pub const INCOMPAT_RECOVER: u32 = 0x0004;
pub const INCOMPAT_JOURNAL_DEV: u32 = 0x0008;
pub const INCOMPAT_META_BG: u32 = 0x0010;
pub const INCOMPAT_EXTENTS: u32 = 0x0040;
pub const INCOMPAT_64BIT: u32 = 0x0080;
pub const INCOMPAT_MMP: u32 = 0x0100;
pub const INCOMPAT_FLEX_BG: u32 = 0x0200;
pub const INCOMPAT_EA_INODE: u32 = 0x0400;
pub const INCOMPAT_DIRDATA: u32 = 0x1000;
pub const INCOMPAT_CSUM_SEED: u32 = 0x2000;
pub const INCOMPAT_LARGEDIR: u32 = 0x4000;
pub const INCOMPAT_INLINE_DATA: u32 = 0x8000;
pub const INCOMPAT_ENCRYPT: u32 = 0x10000;
pub const INCOMPAT_CASEFOLD: u32 = 0x20000;

/// `s_feature_ro_compat` bits.
pub const RO_COMPAT_SPARSE_SUPER: u32 = 0x0001;
pub const RO_COMPAT_LARGE_FILE: u32 = 0x0002;
pub const RO_COMPAT_BTREE_DIR: u32 = 0x0004;
pub const RO_COMPAT_HUGE_FILE: u32 = 0x0008;
pub const RO_COMPAT_GDT_CSUM: u32 = 0x0010;
pub const RO_COMPAT_DIR_NLINK: u32 = 0x0020;
pub const RO_COMPAT_EXTRA_ISIZE: u32 = 0x0040;
pub const RO_COMPAT_QUOTA: u32 = 0x0100;
pub const RO_COMPAT_BIGALLOC: u32 = 0x0200;
pub const RO_COMPAT_METADATA_CSUM: u32 = 0x0400;
pub const RO_COMPAT_PROJECT: u32 = 0x2000;

/// `s_state` bits.
pub const STATE_VALID: u16 = 0x0001;
pub const STATE_ERROR: u16 = 0x0002;

/// Incompat features whose on-disk layout this reader understands.
const SUPPORTED_INCOMPAT: u32 = INCOMPAT_FILETYPE
    | INCOMPAT_EXTENTS
    | INCOMPAT_64BIT
    | INCOMPAT_MMP
    | INCOMPAT_FLEX_BG
    | INCOMPAT_EA_INODE
    | INCOMPAT_CSUM_SEED
    | INCOMPAT_LARGEDIR;

/// Features that change the block layout in ways this reader does not decode.
const REJECTED_INCOMPAT: u32 = INCOMPAT_COMPRESSION
    | INCOMPAT_JOURNAL_DEV
    | INCOMPAT_META_BG
    | INCOMPAT_DIRDATA
    | INCOMPAT_INLINE_DATA
    | INCOMPAT_ENCRYPT
    | INCOMPAT_CASEFOLD;

/// Decoded ext4 superblock.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Superblock {
    pub inodes_count: u32,
    pub blocks_count_lo: u32,
    pub reserved_blocks_lo: u32,
    pub free_blocks_lo: u32,
    pub free_inodes_count: u32,
    pub first_data_block: u32,
    pub log_block_size: u32,
    pub log_cluster_size: u32,
    pub blocks_per_group: u32,
    pub clusters_per_group: u32,
    pub inodes_per_group: u32,
    pub mount_time: u32,
    pub write_time: u32,
    pub mount_count: u16,
    pub max_mount_count: u16,
    pub magic: u16,
    pub state: u16,
    pub errors: u16,
    pub minor_rev_level: u16,
    pub last_check: u32,
    pub check_interval: u32,
    pub creator_os: u32,
    pub rev_level: u32,
    pub def_resuid: u16,
    pub def_resgid: u16,
    pub first_ino: u32,
    pub inode_size_raw: u16,
    pub block_group_nr: u16,
    pub feature_compat: u32,
    pub feature_incompat: u32,
    pub feature_ro_compat: u32,
    pub uuid: [u8; 16],
    pub volume_name: [u8; 16],
    pub desc_size_raw: u16,
    pub first_meta_bg: u32,
    pub blocks_count_hi: u32,
    pub free_blocks_hi: u32,
    pub min_extra_isize: u16,
    pub checksum_seed: u32,
    pub checksum: u32,
}

impl Superblock {
    /// Size of the on-disk superblock consumed by [`Superblock::parse`].
    pub const SIZE: usize = 1024;

    /// Decode a raw 1024-byte superblock and check its magic.
    pub fn parse(raw: &[u8]) -> Result<Self, Error> {
        if raw.len() < Self::SIZE {
            return Err(Error::InvalidArgument);
        }
        let mut uuid = [0u8; 16];
        uuid.copy_from_slice(raw.get(104..120).ok_or(Error::Corrupted)?);
        let mut volume_name = [0u8; 16];
        volume_name.copy_from_slice(raw.get(120..136).ok_or(Error::Corrupted)?);
        let parsed = Self {
            inodes_count: le_u32(raw, 0)?,
            blocks_count_lo: le_u32(raw, 4)?,
            reserved_blocks_lo: le_u32(raw, 8)?,
            free_blocks_lo: le_u32(raw, 12)?,
            free_inodes_count: le_u32(raw, 16)?,
            first_data_block: le_u32(raw, 20)?,
            log_block_size: le_u32(raw, 24)?,
            log_cluster_size: le_u32(raw, 28)?,
            blocks_per_group: le_u32(raw, 32)?,
            clusters_per_group: le_u32(raw, 36)?,
            inodes_per_group: le_u32(raw, 40)?,
            mount_time: le_u32(raw, 44)?,
            write_time: le_u32(raw, 48)?,
            mount_count: le_u16(raw, 52)?,
            max_mount_count: le_u16(raw, 54)?,
            magic: le_u16(raw, 56)?,
            state: le_u16(raw, 58)?,
            errors: le_u16(raw, 60)?,
            minor_rev_level: le_u16(raw, 62)?,
            last_check: le_u32(raw, 64)?,
            check_interval: le_u32(raw, 68)?,
            creator_os: le_u32(raw, 72)?,
            rev_level: le_u32(raw, 76)?,
            def_resuid: le_u16(raw, 80)?,
            def_resgid: le_u16(raw, 82)?,
            first_ino: le_u32(raw, 84)?,
            inode_size_raw: le_u16(raw, 88)?,
            block_group_nr: le_u16(raw, 90)?,
            feature_compat: le_u32(raw, 92)?,
            feature_incompat: le_u32(raw, 96)?,
            feature_ro_compat: le_u32(raw, 100)?,
            uuid,
            volume_name,
            desc_size_raw: le_u16(raw, 254)?,
            first_meta_bg: le_u32(raw, 260)?,
            blocks_count_hi: le_u32(raw, 336)?,
            free_blocks_hi: le_u32(raw, 344)?,
            min_extra_isize: le_u16(raw, 348)?,
            checksum_seed: le_u32(raw, 624)?,
            checksum: le_u32(raw, 1020)?,
        };
        if parsed.magic != EXT4_SUPER_MAGIC {
            return Err(Error::BadMagic);
        }
        Ok(parsed)
    }

    /// Encode the decoded fields back into a 1024-byte superblock image.
    ///
    /// Fields this crate does not decode (journal backup, hash seed, MMP,
    /// encrypted salts, ...) are left untouched in `raw`.
    pub fn encode_into(&self, raw: &mut [u8]) -> Result<(), Error> {
        if raw.len() < Self::SIZE {
            return Err(Error::InvalidArgument);
        }
        put_u32(raw, 0, self.inodes_count)?;
        put_u32(raw, 4, self.blocks_count_lo)?;
        put_u32(raw, 8, self.reserved_blocks_lo)?;
        put_u32(raw, 12, self.free_blocks_lo)?;
        put_u32(raw, 16, self.free_inodes_count)?;
        put_u32(raw, 20, self.first_data_block)?;
        put_u32(raw, 24, self.log_block_size)?;
        put_u32(raw, 28, self.log_cluster_size)?;
        put_u32(raw, 32, self.blocks_per_group)?;
        put_u32(raw, 36, self.clusters_per_group)?;
        put_u32(raw, 40, self.inodes_per_group)?;
        put_u32(raw, 44, self.mount_time)?;
        put_u32(raw, 48, self.write_time)?;
        put_u16(raw, 52, self.mount_count)?;
        put_u16(raw, 54, self.max_mount_count)?;
        put_u16(raw, 56, self.magic)?;
        put_u16(raw, 58, self.state)?;
        put_u16(raw, 60, self.errors)?;
        put_u16(raw, 62, self.minor_rev_level)?;
        put_u32(raw, 64, self.last_check)?;
        put_u32(raw, 68, self.check_interval)?;
        put_u32(raw, 72, self.creator_os)?;
        put_u32(raw, 76, self.rev_level)?;
        put_u16(raw, 80, self.def_resuid)?;
        put_u16(raw, 82, self.def_resgid)?;
        put_u32(raw, 84, self.first_ino)?;
        put_u16(raw, 88, self.inode_size_raw)?;
        put_u16(raw, 90, self.block_group_nr)?;
        put_u32(raw, 92, self.feature_compat)?;
        put_u32(raw, 96, self.feature_incompat)?;
        put_u32(raw, 100, self.feature_ro_compat)?;
        raw.get_mut(104..120)
            .ok_or(Error::Corrupted)?
            .copy_from_slice(&self.uuid);
        raw.get_mut(120..136)
            .ok_or(Error::Corrupted)?
            .copy_from_slice(&self.volume_name);
        put_u16(raw, 254, self.desc_size_raw)?;
        put_u32(raw, 260, self.first_meta_bg)?;
        put_u32(raw, 336, self.blocks_count_hi)?;
        put_u32(raw, 344, self.free_blocks_hi)?;
        put_u16(raw, 348, self.min_extra_isize)?;
        put_u32(raw, 624, self.checksum_seed)?;
        put_u32(raw, 1020, self.checksum)?;
        Ok(())
    }

    /// Replace the free-block counter, checking 64-bit feature geometry.
    pub(crate) fn set_free_blocks_count(&mut self, count: u64) -> Result<(), Error> {
        if self.feature_incompat & INCOMPAT_64BIT == 0 && count > u64::from(u32::MAX) {
            return Err(Error::Corrupted);
        }
        self.free_blocks_lo = count as u32;
        self.free_blocks_hi = (count >> 32) as u32;
        Ok(())
    }

    /// Replace the free-inode counter.
    pub(crate) fn set_free_inodes_count(&mut self, count: u32) {
        self.free_inodes_count = count;
    }

    /// Whether the filesystem uses CRC32c metadata checksums.
    pub fn has_metadata_csum(&self) -> bool {
        self.feature_ro_compat & RO_COMPAT_METADATA_CSUM != 0
    }

    /// Whether group descriptors carry a checksum (`uninit_bg`).
    pub fn has_gdt_csum(&self) -> bool {
        self.feature_ro_compat & RO_COMPAT_GDT_CSUM != 0
    }

    /// Full structural and feature validation applied at mount time.
    pub fn validate(&self) -> Result<(), Error> {
        let block_size = self.block_size()?;
        if self.rev_level > 1 {
            return Err(Error::InvalidSuperblock);
        }
        if self.inodes_count == 0 || self.blocks_per_group == 0 || self.inodes_per_group == 0 {
            return Err(Error::InvalidSuperblock);
        }
        if self.blocks_count() <= u64::from(self.first_data_block) {
            return Err(Error::InvalidSuperblock);
        }
        let expected_first = if block_size == 1024 { 1 } else { 0 };
        if self.first_data_block != expected_first {
            return Err(Error::InvalidSuperblock);
        }
        let max_bitmap = block_size.checked_mul(8).ok_or(Error::InvalidSuperblock)?;
        if self.blocks_per_group > max_bitmap || self.inodes_per_group > max_bitmap {
            return Err(Error::InvalidSuperblock);
        }
        let inode_size = self.inode_size();
        if inode_size < 128
            || inode_size > block_size
            || !inode_size.is_power_of_two()
            || block_size % inode_size != 0
        {
            return Err(Error::InvalidSuperblock);
        }
        let _ = self.desc_size()?;
        if self.feature_incompat & INCOMPAT_RECOVER != 0 {
            return Err(Error::NeedsRecovery);
        }
        if self.feature_incompat & REJECTED_INCOMPAT != 0 {
            return Err(Error::UnsupportedFeature);
        }
        if self.feature_incompat & !SUPPORTED_INCOMPAT != 0 {
            return Err(Error::UnsupportedFeature);
        }
        if self.feature_ro_compat & RO_COMPAT_BIGALLOC != 0 {
            return Err(Error::UnsupportedFeature);
        }
        if self.state & STATE_VALID == 0 || self.state & STATE_ERROR != 0 {
            return Err(Error::NotClean);
        }
        let groups = self.group_count()?;
        let inode_capacity = u64::from(groups)
            .checked_mul(u64::from(self.inodes_per_group))
            .ok_or(Error::InvalidSuperblock)?;
        if u64::from(self.inodes_count) > inode_capacity {
            return Err(Error::InvalidSuperblock);
        }
        Ok(())
    }

    /// Filesystem block size: `1024 << s_log_block_size`.
    pub fn block_size(&self) -> Result<u32, Error> {
        if self.log_block_size > 6 {
            return Err(Error::UnsupportedBlockSize);
        }
        Ok(1024u32 << self.log_block_size)
    }

    /// Inode size, defaulting to 128 for revision-0 filesystems.
    pub fn inode_size(&self) -> u32 {
        if self.rev_level == 0 {
            128
        } else {
            u32::from(self.inode_size_raw)
        }
    }

    /// Total number of blocks, including the 64-bit high word when enabled.
    pub fn blocks_count(&self) -> u64 {
        let high = if self.feature_incompat & INCOMPAT_64BIT != 0 {
            u64::from(self.blocks_count_hi)
        } else {
            0
        };
        (high << 32) | u64::from(self.blocks_count_lo)
    }

    /// Number of free blocks, including the 64-bit high word when enabled.
    pub fn free_blocks_count(&self) -> u64 {
        let high = if self.feature_incompat & INCOMPAT_64BIT != 0 {
            u64::from(self.free_blocks_hi)
        } else {
            0
        };
        (high << 32) | u64::from(self.free_blocks_lo)
    }

    /// Number of block groups.
    pub fn group_count(&self) -> Result<u32, Error> {
        if self.blocks_per_group == 0 {
            return Err(Error::InvalidSuperblock);
        }
        let blocks = self.blocks_count();
        let first = u64::from(self.first_data_block);
        if blocks <= first {
            return Err(Error::InvalidSuperblock);
        }
        let per_group = u64::from(self.blocks_per_group);
        let count = (blocks - first).div_ceil(per_group);
        u32::try_from(count).map_err(|_| Error::InvalidSuperblock)
    }

    /// Group-descriptor size: 32 for legacy images, 64 with `64bit`.
    pub fn desc_size(&self) -> Result<u16, Error> {
        if self.rev_level == 0 {
            return Ok(32);
        }
        if self.feature_incompat & INCOMPAT_64BIT == 0 {
            return Ok(32);
        }
        match self.desc_size_raw {
            32 | 64 => Ok(self.desc_size_raw),
            _ => Err(Error::UnsupportedFeature),
        }
    }

    /// Whether the filesystem has a journal.
    pub fn has_journal(&self) -> bool {
        self.feature_compat & COMPAT_HAS_JOURNAL != 0
    }

    /// Volume label without trailing NUL bytes.
    pub fn label(&self) -> &[u8] {
        let len = self
            .volume_name
            .iter()
            .position(|byte| *byte == 0)
            .unwrap_or(self.volume_name.len());
        &self.volume_name[..len]
    }

    /// Volume label as UTF-8 text.
    pub fn label_str(&self) -> Result<&str, Error> {
        core::str::from_utf8(self.label()).map_err(|_| Error::InvalidName)
    }

    /// Filesystem UUID bytes.
    pub fn uuid(&self) -> &[u8; 16] {
        &self.uuid
    }
}
