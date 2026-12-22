// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 X Linux contributors
//
//! Safe fallback for htree (`INDEX_FL`) directories.
//!
//! A depth-0 htree is laid out as a linear directory whose first block keeps
//! the normal `.` and `..` entries (with `..` covering the rest of the block)
//! and whose remaining blocks are ordinary linear leaf blocks. The hash index
//! data hides inside the slack of `..`, so clearing `INDEX_FL` yields a valid
//! linear directory. Deeper trees use index-node blocks that are not linear
//! directory blocks; those are rejected instead of being misparsed.

use crate::dir;
use crate::inode::{INDEX_FL, map_block};
use crate::{Error, Ext4, Inode, WritableBlockDevice, WriteError};

impl<D: WritableBlockDevice> Ext4<D> {
    /// Convert a depth-0 htree directory to a linear directory.
    ///
    /// Does nothing when `INDEX_FL` is clear. Returns
    /// [`Error::UnsupportedFeature`] for multi-level indexes so callers never
    /// corrupt a directory they cannot mutate safely.
    pub(crate) fn make_linear_directory(
        &mut self,
        directory: &mut Inode,
    ) -> Result<(), WriteError> {
        if directory.flags & INDEX_FL == 0 {
            return Ok(());
        }
        if !directory.is_dir() {
            return Err(Error::NotADirectory.into());
        }
        let block_size = self.block_size as usize;
        let physical = map_block(self, directory, 0)?.ok_or(Error::Corrupted)?;
        let block = self.read_block_vec(physical)?;
        if block.len() != block_size || block_size < 32 {
            return Err(Error::Corrupted.into());
        }
        // Validate the `.` and `..` entries before trusting the dx header.
        let dot_inode = crate::le_u32(&block, 0)?;
        let dot_rec = usize::from(crate::le_u16(&block, 4)?);
        let dot_name_len = usize::from(block[6]);
        let dot_dot_rec = usize::from(crate::le_u16(&block, 16)?);
        let dot_dot_name_len = usize::from(block[18]);
        if dot_inode == 0
            || dot_rec != 12
            || dot_name_len != 1
            || block.get(8) != Some(&b'.')
            || dot_dot_rec < block_size - 12
            || dot_dot_name_len != 2
            || block.get(20..22) != Some(b"..".as_slice())
            || block[22] != 0
            || block[23] != 0
        {
            return Err(Error::Corrupted.into());
        }
        let info_length = block[29];
        let indirect_levels = block[30];
        if info_length < 8 || indirect_levels != 0 {
            return Err(Error::UnsupportedFeature.into());
        }
        // Rebuild the root block as a linear directory block: the htree root
        // hides its index in the slack of `..` and ends with a dx tail, so
        // reinitializing `.`/`..` and the metadata_csum directory tail keeps
        // the block valid for the linear insertion path.
        let dot_inode = crate::le_u32(&block, 0)?;
        let parent_ino = crate::le_u32(&block, 12)?;
        if parent_ino == 0 {
            return Err(Error::Corrupted.into());
        }
        let mut linear = crate::device::zeroed_vec(block_size)?;
        let tail = self.superblock.has_metadata_csum();
        dir::init_dir_block(
            &mut linear,
            dot_inode,
            parent_ino,
            self.dir_dir_type(),
            tail,
        )?;
        crate::checksum::dirblock_set(
            &self.superblock,
            directory.ino,
            directory.generation,
            &mut linear,
        )?;
        self.write_fs_block(physical, &linear)?;
        let updated = self.update_inode(directory.ino, |inode| {
            inode.flags &= !INDEX_FL;
            Ok(())
        })?;
        directory.flags = updated.flags;
        Ok(())
    }
}
