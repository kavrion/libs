// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 X Linux contributors
//
//! Write path: regular-file creation, data writes and directory insertion.
//!
//! Files may now span several extents (or several legacy runs) and linear
//! directories grow by appending a fresh block when no existing block has a
//! free slot. Htree-indexed directories are still rejected because the hash
//! index is not maintained.

use alloc::vec::Vec;

use crate::checksum;
use crate::device::zeroed_vec;
use crate::dir;
use crate::extent::{self, ExtentRun};
use crate::inode::{self, EXTENTS_FL, INDEX_FL};
use crate::{
    Error, Ext4, FileType, INCOMPAT_FILETYPE, Inode, MAX_NAME_LEN, MAX_PATH_LEN,
    WritableBlockDevice, WriteError,
};

/// Metadata and timestamp options for [`Ext4::create_file`], [`Ext4::mkdir`]
/// and [`Ext4::symlink`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct CreateOptions {
    /// Permission bits (`0o7777`); the type bits are added per operation.
    pub mode: u16,
    /// Owner uid.
    pub uid: u32,
    /// Owner gid.
    pub gid: u32,
    /// `atime`/`ctime`/`mtime` in seconds since the Unix epoch. The crate has
    /// no clock, so the caller supplies the value.
    pub time: u32,
}

impl Default for CreateOptions {
    fn default() -> Self {
        Self {
            mode: 0o644,
            uid: 0,
            gid: 0,
            time: 0,
        }
    }
}

impl CreateOptions {
    /// Options with `mode` and zero ids/timestamp.
    pub const fn new(mode: u16) -> Self {
        Self {
            mode,
            uid: 0,
            gid: 0,
            time: 0,
        }
    }
}

pub(crate) fn split_parent(path: &str) -> Result<(&str, &str), Error> {
    let bytes = path.as_bytes();
    if bytes.is_empty() || bytes.len() > MAX_PATH_LEN || bytes.contains(&0) || bytes.ends_with(b"/")
    {
        return Err(Error::InvalidPath);
    }
    let (parent, name) = match path.rfind('/') {
        Some(index) => (
            path.get(..=index).ok_or(Error::InvalidPath)?,
            path.get(index + 1..).ok_or(Error::InvalidPath)?,
        ),
        None => ("/", path),
    };
    if name.is_empty() || name == "." || name == ".." {
        return Err(Error::InvalidPath);
    }
    if name.len() > MAX_NAME_LEN {
        return Err(Error::NameTooLong);
    }
    Ok((parent, name))
}

impl<D: WritableBlockDevice> Ext4<D> {
    pub(crate) fn extents_enabled(&self) -> bool {
        self.superblock.feature_incompat & crate::INCOMPAT_EXTENTS != 0
    }

    /// Directory-entry type for a directory inode (`.`, `..`, subdirectories).
    pub(crate) fn dir_dir_type(&self) -> u8 {
        if self.superblock.feature_incompat & INCOMPAT_FILETYPE != 0 {
            2
        } else {
            0
        }
    }

    /// Directory-entry type for an inode, honoring the `filetype` feature.
    pub(crate) fn dir_type_of(&self, inode: &Inode) -> Result<u8, Error> {
        if self.superblock.feature_incompat & INCOMPAT_FILETYPE == 0 {
            return Ok(0);
        }
        let kind = inode.file_type().ok_or(Error::InvalidInode)?;
        Ok(match kind {
            FileType::Regular => 1,
            FileType::Directory => 2,
            FileType::Character => 3,
            FileType::Block => 4,
            FileType::Fifo => 5,
            FileType::Socket => 6,
            FileType::Symlink => 7,
            FileType::Unknown => return Err(Error::InvalidInode),
        })
    }

    /// Split a path and resolve its parent directory for mutation.
    ///
    /// Indexed (htree) parents are rejected because the write path does not
    /// update the hash index.
    pub(crate) fn write_parent(&mut self, path: &str) -> Result<(Inode, Vec<u8>), WriteError> {
        let (parent_path, name) = split_parent(path)?;
        let parent = self.resolve_path(parent_path, true)?;
        if !parent.is_dir() {
            return Err(Error::NotADirectory.into());
        }
        let mut parent = parent;
        if parent.flags & INDEX_FL != 0 {
            self.make_linear_directory(&mut parent)?;
        }
        Ok((parent, name.as_bytes().to_vec()))
    }

    /// Resolve and validate a parent directory inode for a namespace mutation.
    pub(crate) fn parent_for_mutation(&mut self, parent_ino: u32) -> Result<Inode, WriteError> {
        let mut parent = self.inode(parent_ino)?;
        if !parent.is_dir() {
            return Err(Error::NotADirectory.into());
        }
        if parent.flags & INDEX_FL != 0 {
            self.make_linear_directory(&mut parent)?;
        }
        Ok(parent)
    }

    /// Validate one child name supplied to an inode-addressed mutation.
    pub(crate) fn validate_child_name(name: &str) -> Result<(), WriteError> {
        if name.is_empty()
            || name == "."
            || name == ".."
            || name.contains('/')
            || name.contains('\0')
        {
            return Err(Error::InvalidName.into());
        }
        if name.len() > MAX_NAME_LEN {
            return Err(Error::NameTooLong.into());
        }
        Ok(())
    }

    /// Reject an existing entry when creating or linking a new name.
    pub(crate) fn ensure_absent_in(
        &mut self,
        parent: &Inode,
        name: &[u8],
    ) -> Result<(), WriteError> {
        let name_str = core::str::from_utf8(name).map_err(|_| Error::InvalidName)?;
        match self.lookup_child(parent, name_str.as_bytes()) {
            Ok(_) => Err(WriteError::AlreadyExists),
            Err(Error::NotFound) => Ok(()),
            Err(error) => Err(error.into()),
        }
    }

    /// Look up one entry in a directory that was already resolved.
    pub(crate) fn lookup_in_parent(
        &mut self,
        parent: &Inode,
        name: &[u8],
    ) -> Result<Inode, WriteError> {
        let name = core::str::from_utf8(name).map_err(|_| Error::InvalidName)?;
        Ok(self.lookup_child(parent, name.as_bytes())?)
    }

    fn build_new_file(
        &mut self,
        ino: u32,
        options: &CreateOptions,
        data: &[u8],
    ) -> Result<Inode, WriteError> {
        let extents = self.extents_enabled();
        let block_size = self.block_size as usize;
        if block_size == 0 {
            return Err(Error::InvalidSuperblock.into());
        }
        let needed = data.len().div_ceil(block_size);
        let needed = u32::try_from(needed).map_err(|_| WriteError::FileTooLarge)?;
        if !extents {
            let limit = 12usize
                .checked_add(block_size / 4)
                .ok_or(WriteError::FileTooLarge)?;
            if usize::try_from(needed).map_err(|_| WriteError::FileTooLarge)? > limit {
                return Err(WriteError::FileTooLarge);
            }
        }
        let runs = self.allocate_data_runs(0, needed, false)?;
        if let Err(error) = self.write_runs_data(&runs, data) {
            self.free_runs_quiet(&runs);
            return Err(error);
        }
        let built = match self.build_map(&runs, extents) {
            Ok(built) => built,
            Err(error) => {
                self.free_runs_quiet(&runs);
                return Err(error);
            }
        };
        let blocks = match self.inode_blocks_for(&runs, built.metadata_blocks) {
            Ok(blocks) => blocks,
            Err(error) => {
                self.discard_map(&built);
                self.free_runs_quiet(&runs);
                return Err(error);
            }
        };
        let size = u64::try_from(data.len()).map_err(|_| WriteError::FileTooLarge)?;
        let generation = self.next_inode_generation(ino)?;
        let inode = Inode {
            ino,
            mode: 0o100000 | (options.mode & 0o7777),
            uid: options.uid,
            gid: options.gid,
            size,
            atime: options.time,
            ctime: options.time,
            mtime: options.time,
            dtime: 0,
            links_count: 1,
            blocks,
            flags: if extents { EXTENTS_FL } else { 0 },
            generation,
            file_acl: 0,
            block: built.block,
            extra_isize: self.new_extra_isize(),
            projid: 0,
        };
        if let Err(error) = self.write_new_inode(ino, &inode) {
            self.discard_map(&built);
            self.free_runs_quiet(&runs);
            return Err(error.into());
        }
        Ok(inode)
    }

    /// Create an empty regular file in an existing directory.
    ///
    /// The parent must be a linear directory; it is grown by one block when
    /// needed. Indexed directories are rejected with
    /// [`Error::UnsupportedFeature`].
    pub fn create_file(
        &mut self,
        path: &str,
        options: &CreateOptions,
    ) -> Result<Inode, WriteError> {
        self.create_file_with_data(path, options, &[])
    }

    /// Create a regular file and write its initial contents.
    ///
    /// Data may span multiple extents (or legacy direct/single-indirect runs).
    /// The parent directory grows when no existing block has room.
    pub fn create_file_with_data(
        &mut self,
        path: &str,
        options: &CreateOptions,
        data: &[u8],
    ) -> Result<Inode, WriteError> {
        self.ensure_write_supported()?;
        let (parent, name) = self.write_parent(path)?;
        self.create_file_in(&parent, &name, options, data, true)
    }

    /// Create an empty regular file inside an existing directory identified by
    /// inode number, skipping path resolution.
    pub fn create_file_at(
        &mut self,
        parent_ino: u32,
        name: &str,
        options: &CreateOptions,
    ) -> Result<Inode, WriteError> {
        self.create_file_with_data_at(parent_ino, name, options, &[])
    }

    /// Create a regular file with initial contents inside a directory inode.
    pub fn create_file_with_data_at(
        &mut self,
        parent_ino: u32,
        name: &str,
        options: &CreateOptions,
        data: &[u8],
    ) -> Result<Inode, WriteError> {
        self.ensure_write_supported()?;
        Self::validate_child_name(name)?;
        let parent = self.parent_for_mutation(parent_ino)?;
        self.create_file_in(&parent, name.as_bytes(), options, data, true)
    }

    /// Create an empty regular file at a name the caller already verified is
    /// absent.
    ///
    /// This skips the directory duplicate scan used by [`Self::create_file_at`].
    /// The caller must hold a cache or lock that excludes another creation of
    /// `name`; otherwise duplicate directory entries can be produced.
    pub fn create_file_at_assuming_absent(
        &mut self,
        parent_ino: u32,
        name: &str,
        options: &CreateOptions,
    ) -> Result<Inode, WriteError> {
        self.ensure_write_supported()?;
        Self::validate_child_name(name)?;
        let parent = self.parent_for_mutation(parent_ino)?;
        self.create_file_in(&parent, name.as_bytes(), options, &[], false)
    }

    fn create_file_in(
        &mut self,
        parent: &Inode,
        name: &[u8],
        options: &CreateOptions,
        data: &[u8],
        check_absent: bool,
    ) -> Result<Inode, WriteError> {
        if check_absent {
            self.ensure_absent_in(parent, name)?;
        }
        let ino = self.allocate_inode()?;
        let inode = match self.build_new_file(ino, options, data) {
            Ok(inode) => inode,
            Err(error) => {
                let _ = self.free_inode(ino);
                return Err(error);
            }
        };
        let file_type = match self.dir_type_of(&inode) {
            Ok(file_type) => file_type,
            Err(error) => {
                let _ = self.free_inode_data(&inode);
                let _ = self.free_inode(ino);
                return Err(error.into());
            }
        };
        if let Err(error) = self.insert_dir_entry(parent, name, ino, file_type, options.time) {
            let _ = self.free_inode_data(&inode);
            let _ = self.free_inode(ino);
            return Err(error);
        }
        self.flush()?;
        Ok(self.inode(ino)?)
    }

    /// Write data to a newly created, still empty regular file.
    ///
    /// The inode must have `size == 0`, `i_blocks == 0` and an empty block
    /// map. Existing contents are never overwritten. On failure the file is
    /// left empty and any allocated blocks are returned to the bitmap.
    pub fn write_file_data(
        &mut self,
        ino: u32,
        data: &[u8],
        time: u32,
    ) -> Result<Inode, WriteError> {
        self.ensure_write_supported()?;
        let inode = self.inode(ino)?;
        if !inode.is_regular() {
            return Err(Error::NotAFile.into());
        }
        let layout = self.read_file_layout(&inode)?;
        if inode.size != 0
            || inode.blocks != 0
            || !layout.runs.is_empty()
            || !layout.metadata.is_empty()
        {
            return Err(Error::InvalidArgument.into());
        }
        let extents = inode.flags & EXTENTS_FL != 0;
        let block_size = self.block_size as usize;
        if block_size == 0 {
            return Err(Error::InvalidSuperblock.into());
        }
        let needed = data.len().div_ceil(block_size);
        let needed = u32::try_from(needed).map_err(|_| WriteError::FileTooLarge)?;
        if !extents {
            let limit = 12usize
                .checked_add(block_size / 4)
                .ok_or(WriteError::FileTooLarge)?;
            if usize::try_from(needed).map_err(|_| WriteError::FileTooLarge)? > limit {
                return Err(WriteError::FileTooLarge);
            }
        }
        if needed == 0 {
            return Ok(inode);
        }
        let runs = self.allocate_data_runs(0, needed, false)?;
        if let Err(error) = self.write_runs_data(&runs, data) {
            self.free_runs_quiet(&runs);
            return Err(error);
        }
        let size = u64::try_from(data.len()).map_err(|_| WriteError::FileTooLarge)?;
        let updated = match self.commit_new_layout(ino, &runs, extents, size, time) {
            Ok(updated) => updated,
            Err(error) => {
                self.free_runs_quiet(&runs);
                return Err(error);
            }
        };
        self.flush()?;
        Ok(updated)
    }

    /// Insert one directory entry, appending a block when no slot fits.
    pub(crate) fn insert_dir_entry(
        &mut self,
        parent: &Inode,
        name: &[u8],
        ino: u32,
        file_type: u8,
        time: u32,
    ) -> Result<(), WriteError> {
        if parent.flags & INDEX_FL != 0 {
            return Err(Error::UnsupportedFeature.into());
        }
        let block_size = self.block_size as usize;
        if block_size == 0 || parent.size % u64::from(self.block_size) != 0 {
            return Err(Error::Corrupted.into());
        }
        let blocks = parent.size / u64::from(self.block_size);
        let mut block = zeroed_vec(block_size)?;
        // Append-heavy package extraction keeps the free slack in the last
        // directory block. Scanning backwards turns the common case into one
        // block read instead of walking the whole (possibly huge) directory.
        for index in (0..blocks).rev() {
            let physical = inode::map_block(self, parent, index)?.ok_or(Error::Corrupted)?;
            self.read_fs_block(physical, &mut block)?;
            if dir::insert_entry(&mut block, name, ino, file_type)? {
                checksum::dirblock_set(
                    &self.superblock,
                    parent.ino,
                    parent.generation,
                    &mut block,
                )?;
                self.touch_inode_times(parent.ino, time)?;
                return Ok(self.write_fs_block(physical, &block)?);
            }
        }
        // No existing block has room: grow the directory by one block.
        let block = self.allocate_block()?;
        let mut buffer = match zeroed_vec(block_size) {
            Ok(buffer) => buffer,
            Err(error) => {
                let _ = self.free_block(block);
                return Err(error.into());
            }
        };
        let tail = self.superblock.has_metadata_csum();
        if let Err(error) = dir::init_free_dir_block(&mut buffer, tail) {
            let _ = self.free_block(block);
            return Err(error.into());
        }
        if let Err(error) = dir::insert_entry(&mut buffer, name, ino, file_type) {
            let _ = self.free_block(block);
            return Err(error.into());
        }
        if let Err(error) =
            checksum::dirblock_set(&self.superblock, parent.ino, parent.generation, &mut buffer)
        {
            let _ = self.free_block(block);
            return Err(error.into());
        }
        if let Err(error) = self.write_fs_block(block, &buffer) {
            let _ = self.free_block(block);
            return Err(error.into());
        }
        if let Err(error) = self.append_directory_block(parent, block, time) {
            let _ = self.free_block(block);
            return Err(error);
        }
        Ok(())
    }

    fn append_directory_block(
        &mut self,
        parent: &Inode,
        block: u64,
        time: u32,
    ) -> Result<Inode, WriteError> {
        let layout = self.read_file_layout(parent)?;
        let block_size = u64::from(self.block_size);
        if block_size == 0 || parent.size % block_size != 0 {
            return Err(Error::Corrupted.into());
        }
        let logical =
            u32::try_from(parent.size / block_size).map_err(|_| WriteError::FileTooLarge)?;
        let mut runs = layout.runs.clone();
        runs.push(ExtentRun {
            logical,
            physical: block,
            len: 1,
        });
        extent::normalize_runs(&mut runs)?;
        let size = parent
            .size
            .checked_add(block_size)
            .ok_or(WriteError::FileTooLarge)?;
        let updated = self.commit_new_layout(parent.ino, &runs, layout.extents, size, time)?;
        for metadata in &layout.metadata {
            let _ = self.free_block(*metadata);
        }
        Ok(updated)
    }

    /// Remove one entry from a linear directory.
    pub(crate) fn remove_dir_entry(
        &mut self,
        directory: &Inode,
        name: &[u8],
        time: u32,
    ) -> Result<(u32, u8), WriteError> {
        if directory.flags & INDEX_FL != 0 {
            return Err(Error::UnsupportedFeature.into());
        }
        let block_size = self.block_size as usize;
        if block_size == 0 || directory.size % u64::from(self.block_size) != 0 {
            return Err(Error::Corrupted.into());
        }
        let blocks = directory.size / u64::from(self.block_size);
        let mut block = zeroed_vec(block_size)?;
        for index in 0..blocks {
            let physical = inode::map_block(self, directory, index)?.ok_or(Error::Corrupted)?;
            self.read_fs_block(physical, &mut block)?;
            let Some(removed) = dir::remove_entry(&mut block, name)? else {
                continue;
            };
            checksum::dirblock_set(
                &self.superblock,
                directory.ino,
                directory.generation,
                &mut block,
            )?;
            self.touch_inode_times(directory.ino, time)?;
            self.write_fs_block(physical, &block)?;
            return Ok((removed.inode, removed.file_type));
        }
        Err(Error::NotFound.into())
    }

    /// Point an existing entry at another inode (used by `rename`).
    pub(crate) fn set_dir_entry(
        &mut self,
        directory: &Inode,
        name: &[u8],
        ino: u32,
        file_type: u8,
        time: u32,
    ) -> Result<(), WriteError> {
        if directory.flags & INDEX_FL != 0 {
            return Err(Error::UnsupportedFeature.into());
        }
        let block_size = self.block_size as usize;
        if block_size == 0 || directory.size % u64::from(self.block_size) != 0 {
            return Err(Error::Corrupted.into());
        }
        let blocks = directory.size / u64::from(self.block_size);
        let mut block = zeroed_vec(block_size)?;
        for index in 0..blocks {
            let physical = inode::map_block(self, directory, index)?.ok_or(Error::Corrupted)?;
            self.read_fs_block(physical, &mut block)?;
            if !dir::set_entry_inode(&mut block, name, ino, file_type)? {
                continue;
            }
            checksum::dirblock_set(
                &self.superblock,
                directory.ino,
                directory.generation,
                &mut block,
            )?;
            self.touch_inode_times(directory.ino, time)?;
            self.write_fs_block(physical, &block)?;
            return Ok(());
        }
        Err(Error::NotFound.into())
    }
}
