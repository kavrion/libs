// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 X Linux contributors
//
//! Namespace mutations: `mkdir`, `symlink`, `hardlink`, `unlink` and `rmdir`.
//!
//! The operations keep group/superblock counters, directory link counts and
//! `bg_used_dirs_count` consistent, and free data/metadata blocks before
//! releasing the inode. There is no journal and no crash-consistency promise:
//! a power loss in the middle of an operation can leave the image dirty.
//!
//! Every operation is available by path and by parent inode number: the
//! inode-addressed entry points skip path resolution and parent re-lookups for
//! callers that already hold the directory inode.

use crate::checksum;
use crate::device::zeroed_vec;
use crate::dir;
use crate::extent::ExtentRun;
use crate::inode::{EXTENTS_FL, FAST_SYMLINK_MAX};
use crate::write::CreateOptions;
use crate::{
    EXT4_LINK_MAX, Error, Ext4, Inode, MAX_SYMLINK_TARGET, WritableBlockDevice, WriteError,
};

impl<D: WritableBlockDevice> Ext4<D> {
    /// Create a directory with `.` and `..` entries.
    ///
    /// The new inode starts with `links_count == 2`; the parent gains one link
    /// and one `bg_used_dirs_count` unit.
    pub fn mkdir(&mut self, path: &str, options: &CreateOptions) -> Result<Inode, WriteError> {
        self.ensure_write_supported()?;
        let (parent, name) = self.write_parent(path)?;
        self.mkdir_in(&parent, &name, options, true)
    }

    /// Create a directory inside a parent identified by inode number.
    pub fn mkdir_at(
        &mut self,
        parent_ino: u32,
        name: &str,
        options: &CreateOptions,
    ) -> Result<Inode, WriteError> {
        self.ensure_write_supported()?;
        Self::validate_child_name(name)?;
        let parent = self.parent_for_mutation(parent_ino)?;
        self.mkdir_in(&parent, name.as_bytes(), options, true)
    }

    /// Create a directory at a name the caller already verified is absent.
    ///
    /// The caller must hold a cache or lock that excludes another creation of
    /// `name`; duplicate directory entries otherwise corrupt the directory.
    pub fn mkdir_at_assuming_absent(
        &mut self,
        parent_ino: u32,
        name: &str,
        options: &CreateOptions,
    ) -> Result<Inode, WriteError> {
        self.ensure_write_supported()?;
        Self::validate_child_name(name)?;
        let parent = self.parent_for_mutation(parent_ino)?;
        self.mkdir_in(&parent, name.as_bytes(), options, false)
    }

    fn mkdir_in(
        &mut self,
        parent: &Inode,
        name: &[u8],
        options: &CreateOptions,
        check_absent: bool,
    ) -> Result<Inode, WriteError> {
        if check_absent {
            self.ensure_absent_in(parent, name)?;
        }
        let ino = self.allocate_inode()?;
        let generation = self.next_inode_generation(ino)?;
        let block_size = self.block_size as usize;
        let data_block = match self.allocate_block() {
            Ok(block) => block,
            Err(error) => {
                let _ = self.free_inode(ino);
                return Err(error);
            }
        };
        let mut data = match zeroed_vec(block_size) {
            Ok(data) => data,
            Err(error) => {
                let _ = self.free_block(data_block);
                let _ = self.free_inode(ino);
                return Err(error.into());
            }
        };
        let initialized = dir::init_dir_block(
            &mut data,
            ino,
            parent.ino,
            self.dir_dir_type(),
            self.superblock.has_metadata_csum(),
        )
        .and_then(|()| checksum::dirblock_set(&self.superblock, ino, generation, &mut data));
        if let Err(error) = initialized {
            let _ = self.free_block(data_block);
            let _ = self.free_inode(ino);
            return Err(error.into());
        }
        if let Err(error) = self.write_fs_block(data_block, &data) {
            let _ = self.free_block(data_block);
            let _ = self.free_inode(ino);
            return Err(error.into());
        }
        let runs = [ExtentRun {
            logical: 0,
            physical: data_block,
            len: 1,
        }];
        let extents = self.extents_enabled();
        let built = match self.build_map(&runs, extents) {
            Ok(built) => built,
            Err(error) => {
                let _ = self.free_block(data_block);
                let _ = self.free_inode(ino);
                return Err(error);
            }
        };
        let blocks = match self.inode_blocks_for(&runs, built.metadata_blocks) {
            Ok(blocks) => blocks,
            Err(error) => {
                self.discard_map(&built);
                let _ = self.free_block(data_block);
                let _ = self.free_inode(ino);
                return Err(error);
            }
        };
        let inode = Inode {
            ino,
            mode: 0o040000 | (options.mode & 0o7777),
            uid: options.uid,
            gid: options.gid,
            size: block_size as u64,
            atime: options.time,
            ctime: options.time,
            mtime: options.time,
            dtime: 0,
            links_count: 2,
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
            let _ = self.free_block(data_block);
            let _ = self.free_inode(ino);
            return Err(error.into());
        }
        let file_type = match self.dir_type_of(&inode) {
            Ok(file_type) => file_type,
            Err(error) => {
                let _ = self.free_inode_data(&inode);
                let _ = self.free_inode(ino);
                return Err(error.into());
            }
        };
        if let Err(error) = self.adjust_inode_links(parent.ino, 1, options.time) {
            let _ = self.free_inode_data(&inode);
            let _ = self.free_inode(ino);
            return Err(error.into());
        }
        if let Err(error) = self.adjust_used_dirs(ino, true) {
            let _ = self.adjust_inode_links(parent.ino, -1, options.time);
            let _ = self.free_inode_data(&inode);
            let _ = self.free_inode(ino);
            return Err(error.into());
        }
        if let Err(error) = self.insert_dir_entry(parent, name, ino, file_type, options.time) {
            let _ = self.adjust_used_dirs(ino, false);
            let _ = self.adjust_inode_links(parent.ino, -1, options.time);
            let _ = self.free_inode_data(&inode);
            let _ = self.free_inode(ino);
            return Err(error);
        }
        self.flush()?;
        Ok(self.inode(ino)?)
    }

    /// Create a symbolic link.
    ///
    /// Targets of at most [`FAST_SYMLINK_MAX`] bytes live inside `i_block`;
    /// longer targets (up to [`MAX_SYMLINK_TARGET`]) use data blocks.
    pub fn symlink(
        &mut self,
        path: &str,
        target: &str,
        options: &CreateOptions,
    ) -> Result<Inode, WriteError> {
        self.ensure_write_supported()?;
        let (parent, name) = self.write_parent(path)?;
        self.symlink_in(&parent, &name, target, options, true)
    }

    /// Create a symbolic link inside a parent identified by inode number.
    pub fn symlink_at(
        &mut self,
        parent_ino: u32,
        name: &str,
        target: &str,
        options: &CreateOptions,
    ) -> Result<Inode, WriteError> {
        self.ensure_write_supported()?;
        Self::validate_child_name(name)?;
        let parent = self.parent_for_mutation(parent_ino)?;
        self.symlink_in(&parent, name.as_bytes(), target, options, true)
    }

    /// Create a symbolic link at a name the caller already verified is absent.
    ///
    /// The caller must hold a cache or lock that excludes another creation of
    /// `name`; duplicate directory entries otherwise corrupt the directory.
    pub fn symlink_at_assuming_absent(
        &mut self,
        parent_ino: u32,
        name: &str,
        target: &str,
        options: &CreateOptions,
    ) -> Result<Inode, WriteError> {
        self.ensure_write_supported()?;
        Self::validate_child_name(name)?;
        let parent = self.parent_for_mutation(parent_ino)?;
        self.symlink_in(&parent, name.as_bytes(), target, options, false)
    }

    fn symlink_in(
        &mut self,
        parent: &Inode,
        name: &[u8],
        target: &str,
        options: &CreateOptions,
        check_absent: bool,
    ) -> Result<Inode, WriteError> {
        if target.is_empty() || target.len() > MAX_SYMLINK_TARGET || target.as_bytes().contains(&0)
        {
            return Err(Error::InvalidArgument.into());
        }
        if check_absent {
            self.ensure_absent_in(parent, name)?;
        }
        let ino = self.allocate_inode()?;
        let inode = match self.build_new_symlink(ino, options, target.as_bytes()) {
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

    fn build_new_symlink(
        &mut self,
        ino: u32,
        options: &CreateOptions,
        target: &[u8],
    ) -> Result<Inode, WriteError> {
        let extents = self.extents_enabled();
        let block_size = self.block_size as usize;
        let mode = 0o120000 | (options.mode & 0o7777);
        if target.len() <= FAST_SYMLINK_MAX as usize {
            let mut block = [0u8; 60];
            block
                .get_mut(..target.len())
                .ok_or(Error::Corrupted)?
                .copy_from_slice(target);
            let generation = self.next_inode_generation(ino)?;
            let inode = Inode {
                ino,
                mode,
                uid: options.uid,
                gid: options.gid,
                size: u64::try_from(target.len()).map_err(|_| WriteError::FileTooLarge)?,
                atime: options.time,
                ctime: options.time,
                mtime: options.time,
                dtime: 0,
                links_count: 1,
                blocks: 0,
                flags: 0,
                generation,
                file_acl: 0,
                block,
                extra_isize: self.new_extra_isize(),
                projid: 0,
            };
            self.write_new_inode(ino, &inode)?;
            return Ok(inode);
        }
        let needed = u32::try_from(target.len().div_ceil(block_size))
            .map_err(|_| WriteError::FileTooLarge)?;
        let runs = self.allocate_data_runs(0, needed, false)?;
        if let Err(error) = self.write_runs_data(&runs, target) {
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
        let generation = self.next_inode_generation(ino)?;
        let inode = Inode {
            ino,
            mode,
            uid: options.uid,
            gid: options.gid,
            size: u64::try_from(target.len()).map_err(|_| WriteError::FileTooLarge)?,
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

    /// Create a hard link to an existing non-directory inode.
    pub fn hardlink(
        &mut self,
        existing: &str,
        new_path: &str,
        time: u32,
    ) -> Result<Inode, WriteError> {
        self.ensure_write_supported()?;
        let source = self.resolve_path(existing, false)?;
        let (parent, name) = self.write_parent(new_path)?;
        self.hardlink_in(&source, &parent, &name, time, true)
    }

    /// Create a hard link by source inode number and destination parent inode.
    pub fn hardlink_at(
        &mut self,
        source_ino: u32,
        new_parent_ino: u32,
        name: &str,
        time: u32,
    ) -> Result<Inode, WriteError> {
        self.ensure_write_supported()?;
        Self::validate_child_name(name)?;
        let source = self.inode(source_ino)?;
        let parent = self.parent_for_mutation(new_parent_ino)?;
        self.hardlink_in(&source, &parent, name.as_bytes(), time, true)
    }

    /// Create a hard link at a name the caller already verified is absent.
    ///
    /// The caller must hold a cache or lock that excludes another creation of
    /// `name`; duplicate directory entries otherwise corrupt the directory.
    pub fn hardlink_at_assuming_absent(
        &mut self,
        source_ino: u32,
        new_parent_ino: u32,
        name: &str,
        time: u32,
    ) -> Result<Inode, WriteError> {
        self.ensure_write_supported()?;
        Self::validate_child_name(name)?;
        let source = self.inode(source_ino)?;
        let parent = self.parent_for_mutation(new_parent_ino)?;
        self.hardlink_in(&source, &parent, name.as_bytes(), time, false)
    }

    fn hardlink_in(
        &mut self,
        source: &Inode,
        parent: &Inode,
        name: &[u8],
        time: u32,
        check_absent: bool,
    ) -> Result<Inode, WriteError> {
        if source.is_dir() {
            return Err(WriteError::IsADirectory);
        }
        if source.links_count >= EXT4_LINK_MAX {
            return Err(WriteError::TooManyLinks);
        }
        if check_absent {
            self.ensure_absent_in(parent, name)?;
        }
        let file_type = self.dir_type_of(source)?;
        let updated = self.adjust_inode_links(source.ino, 1, time)?;
        if let Err(error) = self.insert_dir_entry(parent, name, source.ino, file_type, time) {
            let _ = self.adjust_inode_links(source.ino, -1, time);
            return Err(error);
        }
        self.flush()?;
        Ok(updated)
    }

    /// Remove a non-directory name. When the link count reaches zero the
    /// inode and all of its blocks are freed.
    pub fn unlink(&mut self, path: &str, time: u32) -> Result<(), WriteError> {
        self.ensure_write_supported()?;
        let (parent, name) = self.write_parent(path)?;
        self.unlink_in(&parent, &name, time)
    }

    /// Remove a non-directory entry from a parent identified by inode number.
    pub fn unlink_at(&mut self, parent_ino: u32, name: &str, time: u32) -> Result<(), WriteError> {
        self.ensure_write_supported()?;
        Self::validate_child_name(name)?;
        let parent = self.parent_for_mutation(parent_ino)?;
        self.unlink_in(&parent, name.as_bytes(), time)
    }

    fn unlink_in(&mut self, parent: &Inode, name: &[u8], time: u32) -> Result<(), WriteError> {
        let target = self.lookup_in_parent(parent, name)?;
        if target.is_dir() {
            return Err(WriteError::IsADirectory);
        }
        let layout = if target.links_count <= 1 {
            Some(self.read_file_layout(&target)?)
        } else {
            None
        };
        let (removed, _file_type) = self.remove_dir_entry(parent, name, time)?;
        if removed != target.ino {
            return Err(Error::Corrupted.into());
        }
        match layout {
            Some(layout) => {
                self.free_file_layout(&layout)?;
                self.free_inode(target.ino)?;
            }
            None => {
                self.adjust_inode_links(target.ino, -1, time)?;
            }
        }
        self.flush()?;
        Ok(())
    }

    /// Remove an empty directory, updating the parent link count and the
    /// group's used-directory count.
    pub fn rmdir(&mut self, path: &str, time: u32) -> Result<(), WriteError> {
        self.ensure_write_supported()?;
        let (parent, name) = self.write_parent(path)?;
        self.rmdir_in(&parent, &name, time)
    }

    /// Remove an empty directory entry from a parent identified by inode.
    pub fn rmdir_at(&mut self, parent_ino: u32, name: &str, time: u32) -> Result<(), WriteError> {
        self.ensure_write_supported()?;
        Self::validate_child_name(name)?;
        let parent = self.parent_for_mutation(parent_ino)?;
        self.rmdir_in(&parent, name.as_bytes(), time)
    }

    fn rmdir_in(&mut self, parent: &Inode, name: &[u8], time: u32) -> Result<(), WriteError> {
        let mut target = self.lookup_in_parent(parent, name)?;
        if !target.is_dir() {
            return Err(Error::NotADirectory.into());
        }
        if target.flags & crate::INDEX_FL != 0 {
            self.make_linear_directory(&mut target)?;
        }
        if !self.dir_is_empty(&target)? {
            return Err(WriteError::NotEmpty);
        }
        let layout = self.read_file_layout(&target)?;
        let (removed, _file_type) = self.remove_dir_entry(parent, name, time)?;
        if removed != target.ino {
            return Err(Error::Corrupted.into());
        }
        self.free_file_layout(&layout)?;
        self.free_inode(target.ino)?;
        self.adjust_inode_links(parent.ino, -1, time)?;
        self.adjust_used_dirs(target.ino, false)?;
        self.flush()?;
        Ok(())
    }

    /// Whether a directory contains only `.` and `..`.
    pub(crate) fn dir_is_empty(&mut self, directory: &Inode) -> Result<bool, Error> {
        let data = self.read_dir_data(directory)?;
        let block_size = self.block_size as usize;
        let mut empty = true;
        dir::for_each_entry(&data, block_size, |entry| {
            if entry.name != b"." && entry.name != b".." {
                empty = false;
            }
            Ok(())
        })?;
        Ok(empty)
    }
}
