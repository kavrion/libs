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
    BlockDevice, EXT4_ROOT_INO, Error, Ext4, Inode, MAX_NAME_LEN, MAX_PATH_LEN, MAX_SYMLINK_DEPTH,
    MAX_SYMLINK_TARGET,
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

    /// List a directory. Entries `.` and `..` are returned when present.
    pub fn readdir(&mut self, path: &str) -> Result<Vec<dir::DirEntry>, Error> {
        let inode = self.resolve_path(path, true)?;
        self.readdir_inode_checked(&inode)
    }

    /// List a directory by inode number, avoiding a path walk for callers that
    /// already resolved the directory.
    pub fn readdir_inode(&mut self, ino: u32) -> Result<Vec<dir::DirEntry>, Error> {
        let inode = self.inode(ino)?;
        self.readdir_inode_checked(&inode)
    }

    fn readdir_inode_checked(&mut self, inode: &Inode) -> Result<Vec<dir::DirEntry>, Error> {
        if !inode.is_dir() {
            return Err(Error::NotADirectory);
        }
        let data = self.read_dir_data(inode)?;
        let mut entries = Vec::new();
        dir::for_each_entry(&data, self.block_size as usize, |entry| {
            entries.push(entry);
            Ok(())
        })?;
        Ok(entries)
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

    fn lookup_child(&mut self, directory: &Inode, name: &[u8]) -> Result<Inode, Error> {
        if !directory.is_dir() {
            return Err(Error::NotADirectory);
        }
        let data = self.read_dir_data(directory)?;
        let ino = dir::lookup_in(&data, self.block_size as usize, name)?.ok_or(Error::NotFound)?;
        self.inode(ino)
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

    fn readlink_inode(&mut self, inode: &Inode) -> Result<Vec<u8>, Error> {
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
        let block_size = u64::from(self.block_size);
        let mut block = device::zeroed_vec(self.block_size as usize)?;
        let mut done = 0usize;
        while done < buf.len() {
            let done_u64 = u64::try_from(done).map_err(|_| Error::OutOfBounds)?;
            let position = offset.checked_add(done_u64).ok_or(Error::OutOfBounds)?;
            let logical = position / block_size;
            let in_block =
                usize::try_from(position % block_size).map_err(|_| Error::OutOfBounds)?;
            let remaining = buf.len() - done;
            let take = core::cmp::min(self.block_size as usize - in_block, remaining);
            let destination = buf.get_mut(done..done + take).ok_or(Error::Corrupted)?;
            match inode::map_block(self, inode, logical)? {
                Some(physical) => {
                    self.read_fs_block(physical, &mut block)?;
                    let source = block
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
