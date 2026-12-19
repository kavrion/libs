// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 X Linux contributors
//
//! `rename` for files, symlinks and directories, with target replacement.
//!
//! Directory moves update the moved inode's `..` entry and the link counts of
//! both parents. Moves into the source's own subtree are refused with
//! [`WriteError::InvalidRename`]. Journaling is not implemented, so ordering
//! only aims to keep in-memory state consistent on errors, not across crashes.

use crate::dir;
use crate::{EXT4_ROOT_INO, Error, Ext4, Inode, WritableBlockDevice, WriteError};

impl<D: WritableBlockDevice> Ext4<D> {
    /// Rename `old_path` to `new_path`.
    ///
    /// An existing target is replaced: files lose one link (and are freed when
    /// it reaches zero) and directories must be empty. Renaming a name onto
    /// another hard link of the same inode is a successful no-op.
    pub fn rename(
        &mut self,
        old_path: &str,
        new_path: &str,
        time: u32,
    ) -> Result<Inode, WriteError> {
        self.ensure_write_supported()?;
        let (old_parent, old_name) = self.write_parent(old_path)?;
        let (new_parent, new_name) = self.write_parent(new_path)?;
        self.rename_in(&old_parent, &old_name, &new_parent, &new_name, time)
    }

    /// Rename one entry between parent directories identified by inode number.
    pub fn rename_at(
        &mut self,
        old_parent_ino: u32,
        old_name: &str,
        new_parent_ino: u32,
        new_name: &str,
        time: u32,
    ) -> Result<Inode, WriteError> {
        self.ensure_write_supported()?;
        Self::validate_child_name(old_name)?;
        Self::validate_child_name(new_name)?;
        let old_parent = self.parent_for_mutation(old_parent_ino)?;
        let new_parent = self.parent_for_mutation(new_parent_ino)?;
        self.rename_in(
            &old_parent,
            old_name.as_bytes(),
            &new_parent,
            new_name.as_bytes(),
            time,
        )
    }

    fn rename_in(
        &mut self,
        old_parent: &Inode,
        old_name: &[u8],
        new_parent: &Inode,
        new_name: &[u8],
        time: u32,
    ) -> Result<Inode, WriteError> {
        let source = self.lookup_in_parent(old_parent, old_name)?;
        if source.ino == EXT4_ROOT_INO {
            return Err(WriteError::InvalidRename);
        }
        if source.is_dir() && source.flags & crate::INDEX_FL != 0 {
            return Err(Error::UnsupportedFeature.into());
        }
        let target = match self.lookup_in_parent(new_parent, new_name) {
            Ok(inode) => Some(inode),
            Err(WriteError::Filesystem(Error::NotFound)) => None,
            Err(error) => return Err(error),
        };
        if let Some(target) = &target {
            if target.ino == source.ino {
                return Ok(source);
            }
            if source.is_dir() != target.is_dir() {
                return Err(if source.is_dir() {
                    Error::NotADirectory.into()
                } else {
                    WriteError::IsADirectory
                });
            }
            if source.is_dir() {
                if target.flags & crate::INDEX_FL != 0 {
                    return Err(Error::UnsupportedFeature.into());
                }
                if !self.dir_is_empty(target)? {
                    return Err(WriteError::NotEmpty);
                }
            }
        }
        if source.is_dir() && self.is_same_or_descendant(source.ino, new_parent.ino)? {
            return Err(WriteError::InvalidRename);
        }
        let target_layout = match &target {
            Some(target) if target.is_dir() || target.links_count <= 1 => {
                Some(self.read_file_layout(target)?)
            }
            _ => None,
        };
        let source_type = self.dir_type_of(&source)?;
        let target_was_dir = target.as_ref().map(|inode| inode.is_dir()).unwrap_or(false);

        // Publish the destination first, then drop the source name. Replacing
        // an existing name is a single in-block patch, so the target inode is
        // never unlinked before the new mapping is visible.
        if target.is_some() {
            self.set_dir_entry(new_parent, new_name, source.ino, source_type, time)?;
        } else {
            self.insert_dir_entry(new_parent, new_name, source.ino, source_type, time)?;
        }
        if let Err(error) = self.remove_dir_entry(old_parent, old_name, time) {
            if let Some(target) = &target {
                if let Ok(target_type) = self.dir_type_of(target) {
                    let _ = self.set_dir_entry(new_parent, new_name, target.ino, target_type, time);
                }
            } else {
                let _ = self.remove_dir_entry(new_parent, new_name, time);
            }
            return Err(error);
        }

        if source.is_dir() && new_parent.ino != old_parent.ino {
            let dir_type = self.dir_type_of(&source)?;
            self.set_dir_entry(&source, b"..", new_parent.ino, dir_type, time)?;
        }

        if source.is_dir() {
            if old_parent.ino == new_parent.ino {
                if target_was_dir {
                    self.adjust_inode_links(old_parent.ino, -1, time)?;
                }
            } else {
                self.adjust_inode_links(old_parent.ino, -1, time)?;
                if !target_was_dir {
                    self.adjust_inode_links(new_parent.ino, 1, time)?;
                }
            }
        }

        if let Some(target) = target {
            match target_layout {
                Some(layout) => {
                    self.free_file_layout(&layout)?;
                    self.free_inode(target.ino)?;
                }
                None => {
                    self.adjust_inode_links(target.ino, -1, time)?;
                }
            }
            if target_was_dir {
                self.adjust_used_dirs(target.ino, false)?;
            }
        }

        let updated = self.update_inode(source.ino, |inode| {
            inode.ctime = time;
            inode.mtime = time;
            Ok(())
        })?;
        self.flush()?;
        Ok(updated)
    }

    /// Whether `current` is `ancestor` or below it, walking `..` entries.
    fn is_same_or_descendant(&mut self, ancestor: u32, mut current: u32) -> Result<bool, Error> {
        let block_size = self.block_size as usize;
        let mut steps = 0usize;
        loop {
            if current == ancestor {
                return Ok(true);
            }
            if current == EXT4_ROOT_INO {
                return Ok(false);
            }
            let directory = self.inode(current)?;
            if !directory.is_dir() {
                return Ok(false);
            }
            let data = self.read_dir_data(&directory)?;
            let parent = dir::lookup_in(&data, block_size, b"..")?.ok_or(Error::Corrupted)?;
            if parent == current {
                return Ok(false);
            }
            current = parent;
            steps += 1;
            if steps > crate::MAX_PATH_LEN {
                return Err(Error::Corrupted);
            }
        }
    }
}
