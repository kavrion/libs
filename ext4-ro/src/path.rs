// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 X Linux contributors
//
//! Path resolution, directory iteration, symlinks and file reads.

use alloc::collections::VecDeque;
use alloc::vec::Vec;

use crate::device;
use crate::dir;
use crate::inode;
use crate::{
    BlockDevice, EXT4_ROOT_INO, Error, Ext4, FileType, Inode, MAX_NAME_LEN, MAX_PATH_LEN,
    MAX_SYMLINK_DEPTH, MAX_SYMLINK_TARGET,
};

impl<D: BlockDevice> Ext4<D> {
    /// Look up one component in a directory inode.
    pub fn lookup(&mut self, dir_ino: u32, name: &str) -> Result<Inode, Error> {
        if name.is_empty() || name.len() > MAX_NAME_LEN || name.contains('/') || name.contains('\0')
        {
            return Err(Error::InvalidName);
        }
        let directory = self.inode(dir_ino)?;
        if !directory.is_dir() {
            return Err(Error::NotADirectory);
        }
        self.lookup_child(&directory, name.as_bytes())
    }

    /// Resolve `path` and return its metadata, following a final symlink.
    pub fn stat(&mut self, path: &str) -> Result<Inode, Error> {
        self.resolve_path(path, true)
    }

    /// Resolve `path` but do not follow a symlink in the final component.
    pub fn lstat(&mut self, path: &str) -> Result<Inode, Error> {
        self.resolve_path(path, false)
    }

    /// Read a symlink target.
    pub fn readlink(&mut self, path: &str) -> Result<Vec<u8>, Error> {
        let inode = self.resolve_path(path, false)?;
        self.readlink_inode(&inode)
    }

    /// Read a symlink target by inode number.
    pub fn readlink_ino(&mut self, ino: u32) -> Result<Vec<u8>, Error> {
        let inode = self.inode(ino)?;
        self.readlink_inode(&inode)
    }

    /// List a directory. Entries `.` and `..` are returned when present.
    pub fn readdir(&mut self, path: &str) -> Result<Vec<dir::DirEntry>, Error> {
        let inode = self.resolve_path(path, true)?;
        self.readdir_inode_checked(&inode)
    }

    /// List a directory by inode number, avoiding a path walk for callers that
    /// already resolved the directory.
    pub fn readdir_inode(&mut self, ino: u32) -> Result<Vec<dir::DirEntry>, Error> {
        let mut entries = Vec::new();
        self.for_each_entry_in(ino, |inode, file_type, name| {
            entries.push(dir::DirEntry {
                inode,
                file_type,
                name: name.to_vec(),
            });
            Ok(())
        })?;
        Ok(entries)
    }

    fn readdir_inode_checked(&mut self, inode: &Inode) -> Result<Vec<dir::DirEntry>, Error> {
        self.readdir_inode(inode.ino)
    }

    /// Stream directory entries by inode without allocating one name buffer
    /// per entry and without loading the whole directory into memory.
    ///
    /// The visitor gets `(inode, file_type, name)` with a borrowed name slice
    /// that is only valid during the call. Directory data is fetched in
    /// bounded aligned chunks so large htree directories still issue bulk
    /// contiguous reads while memory use stays constant.
    pub fn for_each_entry_in(
        &mut self,
        ino: u32,
        mut visit: impl FnMut(u32, FileType, &[u8]) -> Result<(), Error>,
    ) -> Result<(), Error> {
        const CHUNK_BYTES: usize = 128 * 1024;
        let inode = self.inode(ino)?;
        if !inode.is_dir() {
            return Err(Error::NotADirectory);
        }
        let block_size_u64 = u64::from(self.block_size);
        if block_size_u64 == 0 || inode.size % block_size_u64 != 0 {
            return Err(Error::Corrupted);
        }
        let block_size = usize::try_from(block_size_u64).map_err(|_| Error::Corrupted)?;
        let total = usize::try_from(inode.size).map_err(|_| Error::Corrupted)?;
        if total == 0 {
            return Ok(());
        }
        let chunk_blocks = CHUNK_BYTES.div_ceil(block_size).max(1);
        let chunk_bytes = chunk_blocks
            .checked_mul(block_size)
            .ok_or(Error::OutOfBounds)?;
        let buffer_len = core::cmp::min(chunk_bytes, total);
        let mut buffer = device::zeroed_vec(buffer_len)?;
        let mut offset = 0usize;
        while offset < total {
            let remaining = total - offset;
            let take = core::cmp::min(remaining, buffer_len);
            let chunk = buffer.get_mut(..take).ok_or(Error::Corrupted)?;
            let offset_u64 = u64::try_from(offset).map_err(|_| Error::OutOfBounds)?;
            self.read_inode_at(&inode, offset_u64, chunk)?;
            if take % block_size != 0 {
                return Err(Error::Corrupted);
            }
            for block in chunk.chunks_exact(block_size) {
                dir::for_each_entry_block(block, &mut visit)?;
            }
            offset += take;
        }
        Ok(())
    }

    /// Read a whole regular file.
    pub fn read_file(&mut self, path: &str) -> Result<Vec<u8>, Error> {
        let mut output = Vec::new();
        self.read_file_into(path, &mut output)?;
        Ok(output)
    }

    /// Read a whole regular file into an existing buffer.
    pub fn read_file_into(&mut self, path: &str, output: &mut Vec<u8>) -> Result<(), Error> {
        let inode = self.resolve_path(path, true)?;
        if !inode.is_regular() {
            return Err(Error::NotAFile);
        }
        let size = usize::try_from(inode.size).map_err(|_| Error::NoMemory)?;
        output.clear();
        output
            .try_reserve_exact(size)
            .map_err(|_| Error::NoMemory)?;
        output.resize(size, 0);
        self.read_inode_at(&inode, 0, output)
    }

    /// Read up to `buf.len()` bytes of a regular file at `offset`.
    pub fn read_at(&mut self, inode: &Inode, offset: u64, buf: &mut [u8]) -> Result<usize, Error> {
        if !inode.is_regular() {
            return Err(Error::NotAFile);
        }
        if buf.is_empty() || offset >= inode.size {
            return Ok(0);
        }
        let available = inode.size - offset;
        let requested = u64::try_from(buf.len()).map_err(|_| Error::OutOfBounds)?;
        let count = core::cmp::min(available, requested);
        let count = usize::try_from(count).map_err(|_| Error::OutOfBounds)?;
        let destination = buf.get_mut(..count).ok_or(Error::Corrupted)?;
        self.read_inode_at(inode, offset, destination)?;
        Ok(count)
    }

    pub(crate) fn resolve_path(&mut self, path: &str, follow_final: bool) -> Result<Inode, Error> {
        let bytes = path.as_bytes();
        if bytes.is_empty() || bytes.len() > MAX_PATH_LEN || bytes.contains(&0) {
            return Err(Error::InvalidPath);
        }
        let mut queue: VecDeque<Vec<u8>> = VecDeque::new();
        for component in bytes.split(|byte| *byte == b'/') {
            if component.is_empty() {
                continue;
            }
            if component.len() > MAX_NAME_LEN {
                return Err(Error::NameTooLong);
            }
            queue.push_back(component.to_vec());
        }
        let root = self.inode(EXT4_ROOT_INO)?;
        if !root.is_dir() {
            return Err(Error::Corrupted);
        }
        if queue.is_empty() {
            return Ok(root);
        }
        let mut stack: Vec<Inode> = Vec::new();
        stack.push(root);
        let mut symlinks = 0usize;
        while let Some(component) = queue.pop_front() {
            if component.as_slice() == b"." {
                continue;
            }
            if component.as_slice() == b".." {
                if stack.len() > 1 {
                    stack.pop();
                }
                continue;
            }
            let current = stack.last().cloned().ok_or(Error::Corrupted)?;
            let child = self.lookup_child(&current, &component)?;
            let is_last = queue.is_empty();
            if child.is_symlink() && (!is_last || follow_final) {
                symlinks += 1;
                if symlinks > MAX_SYMLINK_DEPTH {
                    return Err(Error::TooManySymlinks);
                }
                let target = self.readlink_inode(&child)?;
                if target.is_empty() || target.len() > MAX_SYMLINK_TARGET || target.contains(&0) {
                    return Err(Error::InvalidPath);
                }
                if target.first() == Some(&b'/') {
                    stack.truncate(1);
                }
                let mut parts: Vec<&[u8]> = target
                    .split(|byte| *byte == b'/')
                    .filter(|part| !part.is_empty())
                    .collect();
                for part in &parts {
                    if part.len() > MAX_NAME_LEN {
                        return Err(Error::NameTooLong);
                    }
                }
                while let Some(part) = parts.pop() {
                    queue.push_front(part.to_vec());
                }
                continue;
            }
            if is_last {
                return Ok(child);
            }
            if !child.is_dir() {
                return Err(Error::NotADirectory);
            }
            stack.push(child);
        }
        stack.pop().ok_or(Error::Corrupted)
    }

    pub(crate) fn lookup_child(&mut self, directory: &Inode, name: &[u8]) -> Result<Inode, Error> {
        if !directory.is_dir() {
            return Err(Error::NotADirectory);
        }
        let block_size = u64::from(self.block_size);
        if block_size == 0 || directory.size % block_size != 0 {
            return Err(Error::Corrupted);
        }
        let blocks = directory.size / block_size;
        let mut buffer = device::zeroed_vec(self.block_size as usize)?;
        for logical in 0..blocks {
            let physical = inode::map_block(self, directory, logical)?.ok_or(Error::Corrupted)?;
            self.read_fs_block(physical, &mut buffer)?;
            if let Some(ino) = dir::lookup_in(&buffer, self.block_size as usize, name)? {
                return self.inode(ino);
            }
        }
        Err(Error::NotFound)
    }

    pub(crate) fn read_dir_data(&mut self, directory: &Inode) -> Result<Vec<u8>, Error> {
        let block_size = u64::from(self.block_size);
        if directory.size % block_size != 0 {
            return Err(Error::Corrupted);
        }
        let size = usize::try_from(directory.size).map_err(|_| Error::Corrupted)?;
        let mut data = device::zeroed_vec(size)?;
        self.read_inode_at(directory, 0, &mut data)?;
        Ok(data)
    }

    pub(crate) fn readlink_inode(&mut self, inode: &Inode) -> Result<Vec<u8>, Error> {
        if !inode.is_symlink() {
            return Err(Error::NotASymlink);
        }
        if inode.size > MAX_SYMLINK_TARGET as u64 {
            return Err(Error::Corrupted);
        }
        let size = usize::try_from(inode.size).map_err(|_| Error::Corrupted)?;
        if inode.is_fast_symlink() {
            let target = inode.block.get(..size).ok_or(Error::Corrupted)?;
            return Ok(target.to_vec());
        }
        let mut target = device::zeroed_vec(size)?;
        self.read_inode_at(inode, 0, &mut target)?;
        Ok(target)
    }

    fn read_inode_at(&mut self, inode: &Inode, offset: u64, buf: &mut [u8]) -> Result<(), Error> {
        if buf.is_empty() {
            return Ok(());
        }
        let block_size_u64 = u64::from(self.block_size);
        if block_size_u64 == 0 {
            return Err(Error::InvalidSuperblock);
        }
        let block_size = self.block_size as usize;
        let mut block: Option<Vec<u8>> = None;
        let mut done = 0usize;
        while done < buf.len() {
            let done_u64 = u64::try_from(done).map_err(|_| Error::OutOfBounds)?;
            let position = offset.checked_add(done_u64).ok_or(Error::OutOfBounds)?;
            let logical = position / block_size_u64;
            let in_block =
                usize::try_from(position % block_size_u64).map_err(|_| Error::OutOfBounds)?;
            let remaining = buf.len() - done;
            if in_block == 0 && remaining >= block_size {
                let full_blocks = remaining / block_size;
                let end_logical = logical
                    .checked_add(u64::try_from(full_blocks).map_err(|_| Error::OutOfBounds)?)
                    .ok_or(Error::OutOfBounds)?;
                let mut cursor = logical;
                while cursor < end_logical {
                    match inode::map_block(self, inode, cursor)? {
                        None => {
                            let out_index = done
                                + usize::try_from(cursor - logical)
                                    .map_err(|_| Error::OutOfBounds)?
                                    * block_size;
                            let destination = buf
                                .get_mut(out_index..out_index + block_size)
                                .ok_or(Error::Corrupted)?;
                            destination.fill(0);
                            cursor += 1;
                        }
                        Some(physical) => {
                            let mut run = 1usize;
                            while cursor
                                .checked_add(run as u64)
                                .is_some_and(|next| next < end_logical)
                            {
                                let next = inode::map_block(self, inode, cursor + run as u64)?;
                                if next == physical.checked_add(run as u64) {
                                    run += 1;
                                } else {
                                    break;
                                }
                            }
                            let out_index = done
                                + usize::try_from(cursor - logical)
                                    .map_err(|_| Error::OutOfBounds)?
                                    * block_size;
                            let out_len = run.checked_mul(block_size).ok_or(Error::Corrupted)?;
                            let destination = buf
                                .get_mut(out_index..out_index + out_len)
                                .ok_or(Error::Corrupted)?;
                            self.read_fs_blocks(physical, destination)?;
                            cursor += run as u64;
                        }
                    }
                }
                done += full_blocks * block_size;
                continue;
            }
            let take = core::cmp::min(block_size - in_block, remaining);
            let destination = buf.get_mut(done..done + take).ok_or(Error::Corrupted)?;
            let mapped = inode::map_block(self, inode, logical)?;
            match mapped {
                Some(physical) => {
                    if block.is_none() {
                        block = Some(device::zeroed_vec(block_size)?);
                    }
                    let scratch = block.as_mut().ok_or(Error::Corrupted)?;
                    self.read_fs_block(physical, scratch)?;
                    let source = scratch
                        .get(in_block..in_block + take)
                        .ok_or(Error::Corrupted)?;
                    destination.copy_from_slice(source);
                }
                None => destination.fill(0),
            }
            done += take;
        }
        Ok(())
    }
}
