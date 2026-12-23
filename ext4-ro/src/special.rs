// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 X Linux contributors
//
//! Special-file (FIFO, character, block, socket and empty regular) creation.

use crate::write::CreateOptions;
use crate::{Error, Ext4, FileType, Inode, WritableBlockDevice, WriteError};

impl<D: WritableBlockDevice> Ext4<D> {
    /// Create a special inode inside a directory identified by inode number.
    ///
    /// `file_type` selects the inode type; `dev` is the already encoded ext4
    /// device number stored in `i_block[0]` for character and block nodes.
    /// Regular files are created empty and directories or symlinks are
    /// rejected (use [`Ext4::mkdir_at`] and [`Ext4::symlink_at`]).
    pub fn mknod_at(
        &mut self,
        parent_ino: u32,
        name: &str,
        file_type: FileType,
        dev: u32,
        options: &CreateOptions,
    ) -> Result<Inode, WriteError> {
        self.mknod_at_inner(parent_ino, name, file_type, dev, options, true)
    }

    /// Create a special inode at a name the caller already verified is absent.
    ///
    /// The caller must hold a cache or lock that excludes another creation of
    /// `name`; duplicate directory entries otherwise corrupt the directory.
    pub fn mknod_at_assuming_absent(
        &mut self,
        parent_ino: u32,
        name: &str,
        file_type: FileType,
        dev: u32,
        options: &CreateOptions,
    ) -> Result<Inode, WriteError> {
        self.mknod_at_inner(parent_ino, name, file_type, dev, options, false)
    }

    fn mknod_at_inner(
        &mut self,
        parent_ino: u32,
        name: &str,
        file_type: FileType,
        dev: u32,
        options: &CreateOptions,
        check_absent: bool,
    ) -> Result<Inode, WriteError> {
        self.ensure_write_supported()?;
        Self::validate_child_name(name)?;
        let parent = self.parent_for_mutation(parent_ino)?;
        let mode_type = match file_type {
            FileType::Regular => 0o100000u16,
            FileType::Fifo => 0o010000u16,
            FileType::Character => 0o020000u16,
            FileType::Block => 0o060000u16,
            FileType::Socket => 0o140000u16,
            FileType::Directory => return Err(Error::NotAFile.into()),
            FileType::Symlink => return Err(Error::NotASymlink.into()),
            FileType::Unknown => return Err(Error::InvalidInode.into()),
        };
        if check_absent {
            self.ensure_absent_in(&parent, name.as_bytes())?;
        }
        let ino = self.allocate_inode()?;
        let mut block = [0u8; 60];
        if matches!(file_type, FileType::Character | FileType::Block) {
            let raw = dev.to_le_bytes();
            if let Some(slot) = block.get_mut(..4) {
                slot.copy_from_slice(&raw);
            }
        }
        let generation = self.next_inode_generation(ino)?;
        let inode = Inode {
            ino,
            mode: mode_type | (options.mode & 0o7777),
            uid: options.uid,
            gid: options.gid,
            size: 0,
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
        if let Err(error) = self.write_new_inode(ino, &inode) {
            let _ = self.free_inode(ino);
            return Err(error.into());
        }
        let dir_type = match self.dir_type_of(&inode) {
            Ok(kind) => kind,
            Err(error) => {
                let _ = self.free_inode(ino);
                return Err(error.into());
            }
        };
        if let Err(error) =
            self.insert_dir_entry(&parent, name.as_bytes(), ino, dir_type, options.time)
        {
            let _ = self.free_inode(ino);
            return Err(error);
        }
        self.flush()?;
        Ok(self.inode(ino)?)
    }

    /// Create a special inode by path below a linear parent directory.
    pub fn mknod(
        &mut self,
        path: &str,
        file_type: FileType,
        dev: u32,
        options: &CreateOptions,
    ) -> Result<Inode, WriteError> {
        self.ensure_write_supported()?;
        let (parent, name) = self.write_parent(path)?;
        let name = core::str::from_utf8(&name).map_err(|_| Error::InvalidName)?;
        let parent_ino = parent.ino;
        self.mknod_at(parent_ino, name, file_type, dev, options)
    }
}
