// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 X Linux contributors
//
//! Inode decoding, file types and the legacy direct/indirect block map.

use crate::device::{self, BlockSource};
use crate::{Error, le_u16, le_u32, put_u16, put_u32};

/// `i_flags`: inode uses an extent tree.
pub const EXTENTS_FL: u32 = 0x0008_0000;
/// `i_flags`: directory has an htree index.
pub const INDEX_FL: u32 = 0x0000_1000;
/// `i_flags`: inode data is stored inside `i_block` (rejected).
pub const INLINE_DATA_FL: u32 = 0x1000_0000;
/// `i_flags`: inode is encrypted (rejected).
pub const ENCRYPT_FL: u32 = 0x0000_0800;
/// `i_flags`: `i_blocks` is counted in filesystem blocks, not 512-byte units.
pub const HUGE_FILE_FL: u32 = 0x0004_0000;
/// Maximum fast-symlink target length stored in `i_block`.
///
/// A 60-byte target does not fit the Linux/e2fsck fast-symlink layout and
/// must use a data block instead.
pub const FAST_SYMLINK_MAX: u64 = 59;

/// On-disk file type.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FileType {
    Unknown,
    Fifo,
    Character,
    Directory,
    Block,
    Regular,
    Symlink,
    Socket,
}

impl FileType {
    /// Map `ext4_dir_entry_2::file_type`.
    pub fn from_dir_type(value: u8) -> Self {
        match value {
            1 => Self::Regular,
            2 => Self::Directory,
            3 => Self::Character,
            4 => Self::Block,
            5 => Self::Fifo,
            6 => Self::Socket,
            7 => Self::Symlink,
            _ => Self::Unknown,
        }
    }

    /// Map the `S_IFMT` part of `i_mode`.
    pub fn from_mode(mode: u16) -> Option<Self> {
        match mode & 0xF000 {
            0x1000 => Some(Self::Fifo),
            0x2000 => Some(Self::Character),
            0x4000 => Some(Self::Directory),
            0x6000 => Some(Self::Block),
            0x8000 => Some(Self::Regular),
            0xA000 => Some(Self::Symlink),
            0xC000 => Some(Self::Socket),
            _ => None,
        }
    }
}

/// Decoded inode metadata plus the raw `i_block` payload.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Inode {
    pub ino: u32,
    pub mode: u16,
    pub uid: u32,
    pub gid: u32,
    pub size: u64,
    pub atime: u32,
    pub ctime: u32,
    pub mtime: u32,
    pub dtime: u32,
    pub links_count: u16,
    pub blocks: u64,
    pub flags: u32,
    pub generation: u32,
    pub file_acl: u64,
    pub block: [u8; 60],
    pub extra_isize: u16,
    pub projid: u32,
}

impl Inode {
    /// Decode an inode from its on-disk bytes (at least 128 bytes).
    pub fn parse(ino: u32, raw: &[u8]) -> Result<Self, Error> {
        if raw.len() < 128 {
            return Err(Error::InvalidArgument);
        }
        let mut block = [0u8; 60];
        block.copy_from_slice(raw.get(40..100).ok_or(Error::Corrupted)?);
        let size = (u64::from(le_u32(raw, 108)?) << 32) | u64::from(le_u32(raw, 4)?);
        let blocks = u64::from(le_u32(raw, 28)?) | (u64::from(le_u16(raw, 116)?) << 32);
        let file_acl = u64::from(le_u32(raw, 104)?) | (u64::from(le_u16(raw, 118)?) << 32);
        let uid = u32::from(le_u16(raw, 2)?) | (u32::from(le_u16(raw, 120)?) << 16);
        let gid = u32::from(le_u16(raw, 24)?) | (u32::from(le_u16(raw, 122)?) << 16);
        let extra_isize = if raw.len() >= 130 {
            le_u16(raw, 128)?
        } else {
            0
        };
        let projid = if raw.len() >= 160 {
            le_u32(raw, 156)?
        } else {
            0
        };
        Ok(Self {
            ino,
            mode: le_u16(raw, 0)?,
            uid,
            gid,
            size,
            atime: le_u32(raw, 8)?,
            ctime: le_u32(raw, 12)?,
            mtime: le_u32(raw, 16)?,
            dtime: le_u32(raw, 20)?,
            links_count: le_u16(raw, 26)?,
            blocks,
            flags: le_u32(raw, 32)?,
            generation: le_u32(raw, 100)?,
            file_acl,
            block,
            extra_isize,
            projid,
        })
    }

    /// Reject deleted, unallocated or undecodable inodes.
    pub fn validate(&self) -> Result<(), Error> {
        if self.ino == 0 || self.size == u64::MAX {
            return Err(Error::InvalidInode);
        }
        if self.links_count == 0 || self.dtime != 0 {
            return Err(Error::DeletedInode);
        }
        if self.file_type().is_none() {
            return Err(Error::InvalidInode);
        }
        if self.flags & INLINE_DATA_FL != 0 || self.flags & ENCRYPT_FL != 0 {
            return Err(Error::UnsupportedFeature);
        }
        Ok(())
    }

    /// File type derived from `i_mode`.
    pub fn file_type(&self) -> Option<FileType> {
        FileType::from_mode(self.mode)
    }

    pub fn is_regular(&self) -> bool {
        self.file_type() == Some(FileType::Regular)
    }

    pub fn is_dir(&self) -> bool {
        self.file_type() == Some(FileType::Directory)
    }

    pub fn is_symlink(&self) -> bool {
        self.file_type() == Some(FileType::Symlink)
    }

    /// Fast symlinks keep their target inside `i_block`.
    pub fn is_fast_symlink(&self) -> bool {
        self.is_symlink() && self.size <= FAST_SYMLINK_MAX && self.blocks == 0
    }

    /// Raw permission bits (`i_mode & 0o7777`).
    pub fn permissions(&self) -> u16 {
        self.mode & 0o7777
    }

    /// Linux `dev_t` reported for character and block device nodes.
    ///
    /// ext4 stores the device number in the first 32-bit word of `i_block`
    /// using the kernel `new_encode_dev` layout.
    pub fn device_number(&self) -> u64 {
        if !matches!(
            self.file_type(),
            Some(FileType::Character | FileType::Block)
        ) {
            return 0;
        }
        u64::from(le_u32(&self.block, 0).unwrap_or(0))
    }

    /// Encode a major/minor pair the way ext4 stores device numbers.
    pub const fn encode_device(major: u32, minor: u32) -> u32 {
        (minor & 0xff) | ((major & 0xfff) << 8) | ((minor & !0xff) << 12)
    }

    /// Decode an ext4 device number into `(major, minor)`.
    pub const fn decode_device(dev: u32) -> (u32, u32) {
        let major = (dev >> 8) & 0xfff;
        let minor = (dev & 0xff) | ((dev >> 12) & 0xfff00);
        (major, minor)
    }

    /// Encode the decoded fields into an inode image.
    ///
    /// The caller supplies a buffer of at least 128 bytes (normally
    /// `s_inode_size`). Checksum fields and bytes this struct does not model
    /// are left untouched, so the buffer can be a freshly read on-disk inode.
    pub fn encode(&self, raw: &mut [u8]) -> Result<(), Error> {
        if raw.len() < 128 {
            return Err(Error::InvalidArgument);
        }
        if self.blocks > 0xFFFF_FFFF_FFFF || self.file_acl > 0xFFFF_FFFF_FFFF {
            return Err(Error::InvalidInode);
        }
        put_u16(raw, 0, self.mode)?;
        put_u16(raw, 2, self.uid as u16)?;
        put_u32(raw, 4, self.size as u32)?;
        put_u32(raw, 8, self.atime)?;
        put_u32(raw, 12, self.ctime)?;
        put_u32(raw, 16, self.mtime)?;
        put_u32(raw, 20, self.dtime)?;
        put_u16(raw, 24, self.gid as u16)?;
        put_u16(raw, 26, self.links_count)?;
        put_u32(raw, 28, self.blocks as u32)?;
        put_u32(raw, 32, self.flags)?;
        raw.get_mut(40..100)
            .ok_or(Error::Corrupted)?
            .copy_from_slice(&self.block);
        put_u32(raw, 100, self.generation)?;
        put_u32(raw, 104, self.file_acl as u32)?;
        put_u32(raw, 108, (self.size >> 32) as u32)?;
        put_u16(raw, 116, (self.blocks >> 32) as u16)?;
        put_u16(raw, 118, (self.file_acl >> 32) as u16)?;
        put_u16(raw, 120, (self.uid >> 16) as u16)?;
        put_u16(raw, 122, (self.gid >> 16) as u16)?;
        if raw.len() > 128 {
            let extra = self.extra_isize.min((raw.len() - 128) as u16);
            put_u16(raw, 128, extra)?;
            if raw.len() >= 160 && extra >= 28 {
                put_u32(raw, 156, self.projid)?;
            }
        }
        Ok(())
    }
}

/// Map a logical file block through either the extent tree or the legacy map.
pub(crate) fn map_block<S: BlockSource>(
    source: &mut S,
    inode: &Inode,
    logical: u64,
) -> Result<Option<u64>, Error> {
    if inode.flags & EXTENTS_FL != 0 {
        crate::extent::map(source, &inode.block, logical)
    } else {
        map_legacy(source, &inode.block, logical)
    }
}

fn block_ptr(block: &[u8; 60], index: usize) -> Result<u32, Error> {
    le_u32(block, index.checked_mul(4).ok_or(Error::Corrupted)?)
}

fn leaf<S: BlockSource>(source: &S, block: u32) -> Result<Option<u64>, Error> {
    if block == 0 {
        return Ok(None);
    }
    let block = u64::from(block);
    if block >= source.blocks_count() {
        return Err(Error::Corrupted);
    }
    Ok(Some(block))
}

fn lookup_tree<S: BlockSource>(
    source: &mut S,
    block: u64,
    logical: u64,
    level: u32,
) -> Result<Option<u64>, Error> {
    if block == 0 {
        return Ok(None);
    }
    if block >= source.blocks_count() {
        return Err(Error::Corrupted);
    }
    if level == 0 {
        return Ok(Some(block));
    }
    let per_block = u64::from(source.block_size() / 4);
    if per_block == 0 {
        return Err(Error::InvalidSuperblock);
    }
    let span = per_block.checked_pow(level - 1).ok_or(Error::Corrupted)?;
    let index = (logical / span) % per_block;
    let rest = logical % span;
    let index = usize::try_from(index).map_err(|_| Error::OutOfBounds)?;
    let offset = index.checked_mul(4).ok_or(Error::Corrupted)?;
    let mut buffer = device::zeroed_vec(source.block_size() as usize)?;
    source.read_block(block, &mut buffer)?;
    let child = u64::from(le_u32(&buffer, offset)?);
    lookup_tree(source, child, rest, level - 1)
}

/// Legacy ext4/ext2 block mapping: 12 direct, single, double and triple
/// indirect blocks. A zero pointer is a sparse hole.
pub(crate) fn map_legacy<S: BlockSource>(
    source: &mut S,
    block: &[u8; 60],
    logical: u64,
) -> Result<Option<u64>, Error> {
    let per_block = u64::from(source.block_size() / 4);
    if per_block == 0 {
        return Err(Error::InvalidSuperblock);
    }
    let mut logical = logical;
    if logical < 12 {
        return leaf(source, block_ptr(block, logical as usize)?);
    }
    logical -= 12;
    if logical < per_block {
        let pointer = block_ptr(block, 12)?;
        return lookup_tree(source, u64::from(pointer), logical, 1);
    }
    logical -= per_block;
    let double_span = per_block.checked_mul(per_block).ok_or(Error::Corrupted)?;
    if logical < double_span {
        let pointer = block_ptr(block, 13)?;
        return lookup_tree(source, u64::from(pointer), logical, 2);
    }
    logical -= double_span;
    let triple_span = double_span.checked_mul(per_block).ok_or(Error::Corrupted)?;
    if logical >= triple_span {
        return Ok(None);
    }
    let pointer = block_ptr(block, 14)?;
    lookup_tree(source, u64::from(pointer), logical, 3)
}
