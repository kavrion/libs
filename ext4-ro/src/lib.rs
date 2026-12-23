// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 X Linux contributors
//
//! ext4 reader with bounded phase-2 write support.
//!
//! The crate is `no_std` on the kernel side and uses `alloc` for metadata and
//! file buffers. It has no dependency on the kernel, on hardware drivers or on
//! external crates. Host tests may use `std` to mount real `mkfs.ext4` images.
//!
//! The read path covers superblock/group-descriptor validation, inode lookup,
//! extent and legacy block maps, directories, symlinks and file reads. The
//! write path requires a [`WritableBlockDevice`] and supports regular-file
//! creation with multi-extent data, `mkdir`, `symlink`, `hardlink`, `unlink`,
//! `rmdir`, `rename`, `truncate`/`set_len` and linear-directory growth while
//! maintaining group/superblock counts and ext4 metadata checksums. Mutating
//! operations return [`WriteError`] so the read-only [`Error`] consumers stay
//! source compatible. The journal is never replayed, htree directories are
//! rejected, and no crash-consistency guarantee is provided; see `README.md`
//! for the full limitation list.

#![cfg_attr(not(test), no_std)]
#![forbid(unsafe_code)]

extern crate alloc;

mod bitmap;
mod checksum;
mod device;
mod dir;
mod extent;
mod group;
mod htree;
mod inode;
mod layout;
mod metadata;
mod mutate;
mod path;
mod rename;
mod special;
mod superblock;
#[cfg(test)]
mod tests;
mod truncate;
mod write;
mod write_at;
mod xattr;

use alloc::vec::Vec;

pub use bitmap::{BG_BLOCK_UNINIT, BG_INODE_UNINIT, BG_INODE_ZEROED};
pub use device::{BlockDevice, WritableBlockDevice};
pub use dir::{DirEntry, MAX_NAME_LEN};
pub use extent::{EXTENT_MAGIC, Extent, ExtentHeader, ExtentIndex, MAX_DEPTH, ROOT_CAPACITY};
pub use group::GroupDesc;
pub use inode::{
    ENCRYPT_FL, EXTENTS_FL, FAST_SYMLINK_MAX, FileType, HUGE_FILE_FL, INDEX_FL, INLINE_DATA_FL,
    Inode,
};
pub use superblock::{
    COMPAT_DIR_INDEX, COMPAT_EXT_ATTR, COMPAT_HAS_JOURNAL, COMPAT_ORPHAN_FILE, INCOMPAT_64BIT,
    INCOMPAT_CASEFOLD, INCOMPAT_COMPRESSION, INCOMPAT_CSUM_SEED, INCOMPAT_DIRDATA,
    INCOMPAT_EA_INODE, INCOMPAT_ENCRYPT, INCOMPAT_EXTENTS, INCOMPAT_FILETYPE, INCOMPAT_FLEX_BG,
    INCOMPAT_INLINE_DATA, INCOMPAT_JOURNAL_DEV, INCOMPAT_LARGEDIR, INCOMPAT_META_BG, INCOMPAT_MMP,
    INCOMPAT_RECOVER, RO_COMPAT_BIGALLOC, RO_COMPAT_BTREE_DIR, RO_COMPAT_DIR_NLINK,
    RO_COMPAT_EXTRA_ISIZE, RO_COMPAT_GDT_CSUM, RO_COMPAT_HUGE_FILE, RO_COMPAT_LARGE_FILE,
    RO_COMPAT_METADATA_CSUM, RO_COMPAT_PROJECT, RO_COMPAT_QUOTA, RO_COMPAT_SPARSE_SUPER,
    STATE_ERROR, STATE_VALID, Superblock,
};
pub use write::CreateOptions;
pub use xattr::{
    XATTR_CREATE, XATTR_INDEX_POSIX_ACL_ACCESS, XATTR_INDEX_POSIX_ACL_DEFAULT,
    XATTR_INDEX_SECURITY, XATTR_INDEX_TRUSTED, XATTR_INDEX_USER, XATTR_MAGIC, XATTR_REPLACE,
};

/// ext4 superblock magic (`0xEF53`) at superblock offset 56.
pub const EXT4_SUPER_MAGIC: u16 = 0xEF53;
/// Byte offset of the superblock inside the filesystem.
pub const EXT4_SUPERBLOCK_OFFSET: u64 = 1024;
/// Size of the on-disk superblock.
pub const EXT4_SUPERBLOCK_SIZE: usize = 1024;
/// Root inode number.
pub const EXT4_ROOT_INO: u32 = 2;
/// Maximum number of symlinks followed while resolving one path.
pub const MAX_SYMLINK_DEPTH: usize = 40;
/// Maximum accepted path length in bytes (Linux `PATH_MAX`).
pub const MAX_PATH_LEN: usize = 4096;
/// Maximum accepted symlink target length in bytes.
pub const MAX_SYMLINK_TARGET: usize = 4096;
/// Maximum link count accepted by the write path (Linux `EXT4_LINK_MAX`).
pub const EXT4_LINK_MAX: u16 = 65000;

/// Typed error returned by read-only public operations.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Error {
    /// The block device reported a read failure.
    Io,
    /// A caller-supplied argument or buffer is invalid.
    InvalidArgument,
    /// The superblock magic is not `0xEF53`.
    BadMagic,
    /// The superblock geometry is internally inconsistent.
    InvalidSuperblock,
    /// A feature this reader cannot handle is enabled.
    UnsupportedFeature,
    /// The block size encoded in the superblock is not supported.
    UnsupportedBlockSize,
    /// The filesystem needs `fsck` or a journal replay before use.
    NotClean,
    /// The journal contains pending transactions; replay is not implemented.
    NeedsRecovery,
    /// On-disk metadata failed a structural check.
    Corrupted,
    /// A block or inode number is outside the filesystem.
    OutOfBounds,
    /// No directory entry or inode matches the requested path.
    NotFound,
    /// A path component in the middle of the path is not a directory.
    NotADirectory,
    /// The requested inode is not a regular file.
    NotAFile,
    /// The requested inode is not a symlink.
    NotASymlink,
    /// The path is syntactically invalid.
    InvalidPath,
    /// A directory entry name is not valid UTF-8 where text was expected.
    InvalidName,
    /// A single path component exceeds 255 bytes.
    NameTooLong,
    /// More than [`MAX_SYMLINK_DEPTH`] symlinks were followed.
    TooManySymlinks,
    /// The inode is deleted, unallocated or structurally invalid.
    DeletedInode,
    /// The inode number or inode contents are invalid.
    InvalidInode,
    /// An allocation needed to complete the operation failed.
    NoMemory,
}

impl core::fmt::Display for Error {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        let text = match self {
            Self::Io => "block device I/O error",
            Self::InvalidArgument => "invalid argument",
            Self::BadMagic => "bad ext4 superblock magic",
            Self::InvalidSuperblock => "invalid ext4 superblock",
            Self::UnsupportedFeature => "unsupported ext4 feature",
            Self::UnsupportedBlockSize => "unsupported ext4 block size",
            Self::NotClean => "filesystem is not clean",
            Self::NeedsRecovery => "journal recovery is required",
            Self::Corrupted => "corrupted ext4 metadata",
            Self::OutOfBounds => "block or inode number out of bounds",
            Self::NotFound => "path not found",
            Self::NotADirectory => "path component is not a directory",
            Self::NotAFile => "inode is not a regular file",
            Self::NotASymlink => "inode is not a symlink",
            Self::InvalidPath => "invalid path",
            Self::InvalidName => "invalid file name",
            Self::NameTooLong => "file name too long",
            Self::TooManySymlinks => "too many symbolic links",
            Self::DeletedInode => "inode is deleted",
            Self::InvalidInode => "invalid inode",
            Self::NoMemory => "out of memory",
        };
        f.write_str(text)
    }
}

impl core::error::Error for Error {}

/// Error returned by mutating operations.
///
/// Read-only APIs keep returning [`Error`], so existing consumers are
/// unaffected. Write APIs add the namespace/allocation cases below and
/// otherwise wrap the corresponding [`Error`] variant.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum WriteError {
    /// The underlying filesystem or block-device operation failed.
    Filesystem(Error),
    /// No free block or inode remains in the filesystem.
    NoSpace,
    /// The target directory entry already exists.
    AlreadyExists,
    /// The data does not fit the supported mapping limits.
    FileTooLarge,
    /// `rmdir` or a directory rename target is not empty.
    NotEmpty,
    /// A directory would be removed or overwritten by a non-directory.
    IsADirectory,
    /// The inode link count would exceed [`EXT4_LINK_MAX`].
    TooManyLinks,
    /// The rename is invalid (root, or a directory moved into itself).
    InvalidRename,
}

impl From<Error> for WriteError {
    fn from(error: Error) -> Self {
        Self::Filesystem(error)
    }
}

impl core::fmt::Display for WriteError {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        match self {
            Self::Filesystem(error) => error.fmt(f),
            Self::NoSpace => f.write_str("no free space"),
            Self::AlreadyExists => f.write_str("target already exists"),
            Self::FileTooLarge => f.write_str("file exceeds the mapping limit"),
            Self::NotEmpty => f.write_str("directory not empty"),
            Self::IsADirectory => f.write_str("target is a directory"),
            Self::TooManyLinks => f.write_str("too many links"),
            Self::InvalidRename => f.write_str("invalid rename"),
        }
    }
}

impl core::error::Error for WriteError {}

/// Little-endian `u16` reader used by all on-disk parsers.
pub(crate) fn le_u16(bytes: &[u8], offset: usize) -> Result<u16, Error> {
    let end = offset.checked_add(2).ok_or(Error::Corrupted)?;
    let raw = bytes.get(offset..end).ok_or(Error::Corrupted)?;
    Ok(u16::from_le_bytes([raw[0], raw[1]]))
}

/// Little-endian `u32` reader used by all on-disk parsers.
pub(crate) fn le_u32(bytes: &[u8], offset: usize) -> Result<u32, Error> {
    let end = offset.checked_add(4).ok_or(Error::Corrupted)?;
    let raw = bytes.get(offset..end).ok_or(Error::Corrupted)?;
    Ok(u32::from_le_bytes([raw[0], raw[1], raw[2], raw[3]]))
}

/// Little-endian `u16` writer used by on-disk encoders.
pub(crate) fn put_u16(bytes: &mut [u8], offset: usize, value: u16) -> Result<(), Error> {
    let end = offset.checked_add(2).ok_or(Error::Corrupted)?;
    let raw = bytes.get_mut(offset..end).ok_or(Error::Corrupted)?;
    raw.copy_from_slice(&value.to_le_bytes());
    Ok(())
}

/// Little-endian `u32` writer used by on-disk encoders.
pub(crate) fn put_u32(bytes: &mut [u8], offset: usize, value: u32) -> Result<(), Error> {
    let end = offset.checked_add(4).ok_or(Error::Corrupted)?;
    let raw = bytes.get_mut(offset..end).ok_or(Error::Corrupted)?;
    raw.copy_from_slice(&value.to_le_bytes());
    Ok(())
}

/// A mounted ext4 filesystem.
///
/// The block device is owned by the filesystem object. All read methods take
/// `&mut self` because the device is read on demand.
pub struct Ext4<D> {
    pub(crate) device: D,
    pub(crate) superblock: Superblock,
    pub(crate) groups: Vec<GroupDesc>,
    pub(crate) block_size: u32,
    pub(crate) desc_size: u16,
    pub(crate) group_count: u32,
    pub(crate) raw_superblock: [u8; EXT4_SUPERBLOCK_SIZE],
    pub(crate) gdt_raw: Vec<u8>,
    /// Last inode-table block read, reused by `inode()` and `read_inode_raw()`
    /// so scanning a directory that spans many inodes does not allocate and
    /// copy one filesystem block per inode.
    pub(crate) inode_block: Option<(u64, Vec<u8>)>,
    /// Contiguous physical blocks reserved for sequential appends.
    pub(crate) append_reservations: Vec<AppendReservation>,
}

#[derive(Clone, Copy, Debug)]
pub(crate) struct AppendReservation {
    pub(crate) ino: u32,
    pub(crate) next: u64,
    pub(crate) remaining: u32,
}

impl<D: BlockDevice> Ext4<D> {
    /// Mount a filesystem read-only.
    ///
    /// Reads and validates the superblock and the group-descriptor table.
    /// The journal is never replayed: images that need recovery are rejected.
    pub fn mount(mut device: D) -> Result<Self, Error> {
        device::validate_device_block_size(device.block_size())?;
        let mut raw = [0u8; EXT4_SUPERBLOCK_SIZE];
        device::read_range(&mut device, EXT4_SUPERBLOCK_OFFSET, &mut raw)?;
        let superblock = Superblock::parse(&raw)?;
        superblock.validate()?;
        let (groups, gdt_raw) = group::read_table(&mut device, &superblock)?;
        let block_size = superblock.block_size()?;
        let desc_size = superblock.desc_size()?;
        let group_count = superblock.group_count()?;
        Ok(Self {
            device,
            superblock,
            groups,
            block_size,
            desc_size,
            group_count,
            raw_superblock: raw,
            gdt_raw,
            inode_block: None,
            append_reservations: Vec::new(),
        })
    }

    /// Superblock decoded at mount time.
    pub fn superblock(&self) -> &Superblock {
        &self.superblock
    }

    /// Raw block device.
    pub fn device(&self) -> &D {
        &self.device
    }

    /// Mutable access to the block device.
    pub fn device_mut(&mut self) -> &mut D {
        &mut self.device
    }

    /// Consume the filesystem and return the block device.
    pub fn into_inner(self) -> D {
        self.device
    }

    /// Filesystem block size in bytes.
    pub fn block_size(&self) -> u32 {
        self.block_size
    }

    /// Number of block groups.
    pub fn group_count(&self) -> u32 {
        self.group_count
    }

    /// Group-descriptor size in bytes (32 or 64).
    pub fn desc_size(&self) -> u16 {
        self.desc_size
    }

    /// Parsed group descriptors.
    pub fn groups(&self) -> &[GroupDesc] {
        &self.groups
    }

    /// Volume label with trailing NUL bytes removed.
    pub fn label(&self) -> &[u8] {
        self.superblock.label()
    }

    /// Volume label as UTF-8 text.
    pub fn label_str(&self) -> Result<&str, Error> {
        self.superblock.label_str()
    }

    /// Filesystem UUID bytes.
    pub fn uuid(&self) -> &[u8; 16] {
        self.superblock.uuid()
    }

    /// Locate an inode table entry as `(filesystem block, offset in block)`.
    pub(crate) fn inode_table_location(&self, ino: u32) -> Result<(u64, usize), Error> {
        if ino == 0 || ino > self.superblock.inodes_count {
            return Err(Error::InvalidInode);
        }
        let inodes_per_group = self.superblock.inodes_per_group;
        if inodes_per_group == 0 {
            return Err(Error::InvalidSuperblock);
        }
        let group_index = (ino - 1) / inodes_per_group;
        let index = (ino - 1) % inodes_per_group;
        let inode_table = self
            .groups
            .get(group_index as usize)
            .ok_or(Error::InvalidInode)?
            .inode_table;
        let inode_size = self.superblock.inode_size();
        let inode_size_usize = inode_size as usize;
        let block_size = self.block_size as usize;
        if inode_size_usize == 0 || inode_size_usize > block_size {
            return Err(Error::InvalidSuperblock);
        }
        let byte_offset = u64::from(index) * u64::from(inode_size);
        let table_block = inode_table
            .checked_add(byte_offset / u64::from(self.block_size))
            .ok_or(Error::OutOfBounds)?;
        let within = (byte_offset % u64::from(self.block_size)) as usize;
        let end = within
            .checked_add(inode_size_usize)
            .ok_or(Error::Corrupted)?;
        if end > block_size {
            return Err(Error::Corrupted);
        }
        if table_block >= self.superblock.blocks_count() {
            return Err(Error::OutOfBounds);
        }
        Ok((table_block, within))
    }

    /// Read and validate an inode by number.
    pub fn inode(&mut self, ino: u32) -> Result<Inode, Error> {
        let (table_block, within) = self.inode_table_location(ino)?;
        let inode_size = self.superblock.inode_size() as usize;
        let block_size = self.block_size as usize;
        let cached = matches!(
            self.inode_block.as_ref(),
            Some((block, _)) if *block == table_block
        );
        if !cached {
            let mut buffer = match self.inode_block.take() {
                Some((_, mut buffer)) if buffer.len() == block_size => {
                    buffer.fill(0);
                    buffer
                }
                _ => device::zeroed_vec(block_size)?,
            };
            self.read_fs_block(table_block, &mut buffer)?;
            self.inode_block = Some((table_block, buffer));
        }
        let raw = self
            .inode_block
            .as_ref()
            .ok_or(Error::Corrupted)?
            .1
            .get(within..within + inode_size)
            .ok_or(Error::Corrupted)?;
        let parsed = Inode::parse(ino, raw)?;
        parsed.validate()?;
        Ok(parsed)
    }

    /// Read a run of whole filesystem blocks starting at `first_block`.
    ///
    /// `buf.len()` must be a non-zero multiple of the filesystem block size.
    /// Forwarded as one device read when the block geometry is aligned,
    /// letting the kernel cache/driver batch the transfer.
    pub(crate) fn read_fs_blocks(&mut self, first_block: u64, buf: &mut [u8]) -> Result<(), Error> {
        let block_size = self.block_size as usize;
        if block_size == 0 || buf.is_empty() || buf.len() % block_size != 0 {
            return Err(Error::InvalidArgument);
        }
        let blocks = u64::try_from(buf.len() / block_size).map_err(|_| Error::OutOfBounds)?;
        let end_block = first_block.checked_add(blocks).ok_or(Error::OutOfBounds)?;
        if first_block >= self.superblock.blocks_count()
            || end_block > self.superblock.blocks_count()
        {
            return Err(Error::OutOfBounds);
        }
        let device_block_size = self.device.block_size();
        if self.block_size >= device_block_size && self.block_size % device_block_size == 0 {
            let first = first_block
                .checked_mul(u64::from(self.block_size / device_block_size))
                .ok_or(Error::OutOfBounds)?;
            self.device.read_blocks(first, buf)
        } else {
            for (index, chunk) in buf.chunks_mut(block_size).enumerate() {
                let block = first_block
                    .checked_add(u64::try_from(index).map_err(|_| Error::OutOfBounds)?)
                    .ok_or(Error::OutOfBounds)?;
                self.read_fs_block(block, chunk)?;
            }
            Ok(())
        }
    }

    /// Read one filesystem block into `buf` (which must be exactly one block).
    pub(crate) fn read_fs_block(&mut self, block: u64, buf: &mut [u8]) -> Result<(), Error> {
        let block_size = self.block_size;
        if buf.len() != block_size as usize {
            return Err(Error::InvalidArgument);
        }
        if block >= self.superblock.blocks_count() {
            return Err(Error::OutOfBounds);
        }
        let device_block_size = self.device.block_size();
        if block_size >= device_block_size && block_size % device_block_size == 0 {
            let first = block
                .checked_mul(u64::from(block_size / device_block_size))
                .ok_or(Error::OutOfBounds)?;
            self.device.read_blocks(first, buf)
        } else {
            let offset = block
                .checked_mul(u64::from(block_size))
                .ok_or(Error::OutOfBounds)?;
            device::read_range(&mut self.device, offset, buf)
        }
    }
}

impl<D: BlockDevice> device::BlockSource for Ext4<D> {
    fn block_size(&self) -> u32 {
        self.block_size
    }

    fn blocks_count(&self) -> u64 {
        self.superblock.blocks_count()
    }

    fn read_block(&mut self, block: u64, buf: &mut [u8]) -> Result<(), Error> {
        self.read_fs_block(block, buf)
    }
}

impl<D: WritableBlockDevice> Ext4<D> {
    /// Write a run of whole filesystem blocks starting at `first_block`.
    ///
    /// `buf.len()` must be a non-zero multiple of the filesystem block size.
    /// When the filesystem block is a multiple of the device block size the
    /// whole range is forwarded in one device request, letting the kernel
    /// block driver batch contiguous DMA transfers.
    pub(crate) fn write_fs_blocks(&mut self, first_block: u64, buf: &[u8]) -> Result<(), Error> {
        let block_size = self.block_size as usize;
        if block_size == 0 || buf.is_empty() || buf.len() % block_size != 0 {
            return Err(Error::InvalidArgument);
        }
        let blocks = u64::try_from(buf.len() / block_size).map_err(|_| Error::OutOfBounds)?;
        let end_block = first_block.checked_add(blocks).ok_or(Error::OutOfBounds)?;
        if first_block >= self.superblock.blocks_count()
            || end_block > self.superblock.blocks_count()
        {
            return Err(Error::OutOfBounds);
        }
        let device_block_size = self.device.block_size();
        if self.block_size >= device_block_size && self.block_size % device_block_size == 0 {
            let first = first_block
                .checked_mul(u64::from(self.block_size / device_block_size))
                .ok_or(Error::OutOfBounds)?;
            self.device.write_blocks(first, buf)
        } else {
            for (index, chunk) in buf.chunks(block_size).enumerate() {
                let block = first_block
                    .checked_add(u64::try_from(index).map_err(|_| Error::OutOfBounds)?)
                    .ok_or(Error::OutOfBounds)?;
                self.write_fs_block(block, chunk)?;
            }
            Ok(())
        }
    }

    /// Write one filesystem block from `buf` (which must be exactly one block).
    pub(crate) fn write_fs_block(&mut self, block: u64, buf: &[u8]) -> Result<(), Error> {
        let block_size = self.block_size;
        if buf.len() != block_size as usize {
            return Err(Error::InvalidArgument);
        }
        if block >= self.superblock.blocks_count() {
            return Err(Error::OutOfBounds);
        }
        let device_block_size = self.device.block_size();
        if block_size >= device_block_size && block_size % device_block_size == 0 {
            let first = block
                .checked_mul(u64::from(block_size / device_block_size))
                .ok_or(Error::OutOfBounds)?;
            self.device.write_blocks(first, buf)
        } else {
            let offset = block
                .checked_mul(u64::from(block_size))
                .ok_or(Error::OutOfBounds)?;
            device::write_range(&mut self.device, offset, buf)
        }
    }

    /// Flush all pending metadata and file data to stable storage.
    pub fn flush(&mut self) -> Result<(), Error> {
        self.device.barrier()
    }
}
