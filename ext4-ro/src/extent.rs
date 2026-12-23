// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 X Linux contributors
//
//! ext4 extent tree decoding, logical-to-physical block lookup and the
//! single-level tree builder used by the write path.

use alloc::vec::Vec;

use crate::device::{self, BlockSource};
use crate::{Error, le_u16, le_u32, put_u16, put_u32};

/// Magic of an extent tree node.
pub const EXTENT_MAGIC: u16 = 0xF30A;
/// Maximum extent tree depth supported by ext4.
pub const MAX_DEPTH: u16 = 5;
/// Entries that fit in the in-inode root node.
pub const ROOT_CAPACITY: usize = 4;

/// Extent tree node header.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct ExtentHeader {
    pub magic: u16,
    pub entries: u16,
    pub max: u16,
    pub depth: u16,
    pub generation: u32,
}

impl ExtentHeader {
    pub const SIZE: usize = 12;

    /// Decode a header. `capacity` is the number of 12-byte entries that fit in
    /// the containing node.
    pub fn parse(bytes: &[u8], capacity: usize) -> Result<Self, Error> {
        if bytes.len() < Self::SIZE {
            return Err(Error::InvalidArgument);
        }
        let header = Self {
            magic: le_u16(bytes, 0)?,
            entries: le_u16(bytes, 2)?,
            max: le_u16(bytes, 4)?,
            depth: le_u16(bytes, 6)?,
            generation: le_u32(bytes, 8)?,
        };
        if header.magic != EXTENT_MAGIC {
            return Err(Error::Corrupted);
        }
        if header.entries > header.max || header.depth > MAX_DEPTH || header.max as usize > capacity
        {
            return Err(Error::Corrupted);
        }
        Ok(header)
    }

    pub fn is_leaf(&self) -> bool {
        self.depth == 0
    }
}

/// Leaf extent: maps `[block, block + len)` to a physical start.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Extent {
    pub block: u32,
    pub len: u16,
    pub start_hi: u16,
    pub start_lo: u32,
}

impl Extent {
    pub const SIZE: usize = 12;

    pub fn parse(bytes: &[u8]) -> Result<Self, Error> {
        if bytes.len() < Self::SIZE {
            return Err(Error::InvalidArgument);
        }
        let extent = Self {
            block: le_u32(bytes, 0)?,
            len: le_u16(bytes, 4)?,
            start_hi: le_u16(bytes, 6)?,
            start_lo: le_u32(bytes, 8)?,
        };
        if extent.len_count() == 0 {
            return Err(Error::Corrupted);
        }
        Ok(extent)
    }

    /// Number of covered blocks.
    ///
    /// `ee_len` values above 32768 are unwritten extents whose length is
    /// encoded as `ee_len - 32768`; 32768 itself is a valid initialized
    /// extent of 32768 blocks.
    pub fn len_count(&self) -> u32 {
        if self.len > 0x8000 {
            u32::from(self.len - 0x8000)
        } else {
            u32::from(self.len)
        }
    }

    pub fn is_unwritten(&self) -> bool {
        self.len > 0x8000
    }

    pub fn start(&self) -> u64 {
        (u64::from(self.start_hi) << 32) | u64::from(self.start_lo)
    }
}

/// Interior extent tree entry.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct ExtentIndex {
    pub block: u32,
    pub leaf_lo: u32,
    pub leaf_hi: u16,
    pub unused: u16,
}

impl ExtentIndex {
    pub const SIZE: usize = 12;

    pub fn parse(bytes: &[u8]) -> Result<Self, Error> {
        if bytes.len() < Self::SIZE {
            return Err(Error::InvalidArgument);
        }
        Ok(Self {
            block: le_u32(bytes, 0)?,
            leaf_lo: le_u32(bytes, 4)?,
            leaf_hi: le_u16(bytes, 8)?,
            unused: le_u16(bytes, 10)?,
        })
    }

    pub fn leaf(&self) -> u64 {
        (u64::from(self.leaf_hi) << 32) | u64::from(self.leaf_lo)
    }
}

/// Map one logical file block through an inode's extent tree.
pub(crate) fn map<S: BlockSource>(
    source: &mut S,
    i_block: &[u8; 60],
    logical: u64,
) -> Result<Option<u64>, Error> {
    if logical > u64::from(u32::MAX) {
        return Ok(None);
    }
    let root = i_block.get(..60).ok_or(Error::Corrupted)?;
    let header = ExtentHeader::parse(root, ROOT_CAPACITY)?;
    if header.entries == 0 {
        return Ok(None);
    }
    let used = ExtentHeader::SIZE + header.entries as usize * Extent::SIZE;
    let entries = root.get(ExtentHeader::SIZE..used).ok_or(Error::Corrupted)?;
    walk(source, entries, header.depth, logical as u32)
}

fn walk<S: BlockSource>(
    source: &mut S,
    entries: &[u8],
    depth: u16,
    logical: u32,
) -> Result<Option<u64>, Error> {
    if depth == 0 {
        return walk_leaf(source, entries, logical);
    }
    let mut chosen: Option<ExtentIndex> = None;
    let mut previous = 0u32;
    for chunk in entries.chunks_exact(ExtentIndex::SIZE) {
        let index = ExtentIndex::parse(chunk)?;
        if index.leaf() == 0 || index.block < previous {
            return Err(Error::Corrupted);
        }
        previous = index.block;
        if index.block <= logical {
            chosen = Some(index);
        }
    }
    let Some(index) = chosen else {
        return Ok(None);
    };
    let block_size = source.block_size() as usize;
    let mut node = device::zeroed_vec(block_size)?;
    source.read_block(index.leaf(), &mut node)?;
    let capacity = block_size
        .checked_sub(ExtentHeader::SIZE)
        .ok_or(Error::Corrupted)?
        / Extent::SIZE;
    let header = ExtentHeader::parse(&node, capacity)?;
    if header.depth.checked_add(1) != Some(depth) {
        return Err(Error::Corrupted);
    }
    if header.entries == 0 {
        return Ok(None);
    }
    let used = ExtentHeader::SIZE + header.entries as usize * Extent::SIZE;
    let child = node.get(ExtentHeader::SIZE..used).ok_or(Error::Corrupted)?;
    walk(source, child, header.depth, logical)
}

fn walk_leaf<S: BlockSource>(
    source: &S,
    entries: &[u8],
    logical: u32,
) -> Result<Option<u64>, Error> {
    let mut previous_end = 0u64;
    for chunk in entries.chunks_exact(Extent::SIZE) {
        let extent = Extent::parse(chunk)?;
        let start = extent.start();
        let count = u64::from(extent.len_count());
        let end = start.checked_add(count).ok_or(Error::Corrupted)?;
        let logical_start = u64::from(extent.block);
        let logical_end = logical_start.checked_add(count).ok_or(Error::Corrupted)?;
        if end > source.blocks_count() || logical_start < previous_end {
            return Err(Error::Corrupted);
        }
        previous_end = logical_end;
        if u64::from(logical) >= logical_start && u64::from(logical) < logical_end {
            if extent.is_unwritten() {
                return Ok(None);
            }
            let delta = u64::from(logical) - logical_start;
            return Ok(Some(start + delta));
        }
    }
    Ok(None)
}

/// A contiguous logical-to-physical run used by the phase-2 write path.
///
/// `len` uses the same encoding as `ee_len`: values up to 32767 are the run
/// length and `0x8000` means 32768 blocks. The write path never produces
/// unwritten extents, but [`read_tree`] rejects them because mutation would
/// need to preserve their semantics.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct ExtentRun {
    pub logical: u32,
    pub physical: u64,
    pub len: u16,
}

impl ExtentRun {
    pub fn count(&self) -> u32 {
        u32::from(self.len)
    }

    pub fn is_unwritten(&self) -> bool {
        self.len > 0x8000
    }

    pub fn logical_end(&self) -> Option<u64> {
        u64::from(self.logical).checked_add(u64::from(self.count()))
    }
}

/// Decoded extent runs plus the leaf blocks that map them.
pub(crate) struct ExtentTree {
    pub runs: Vec<ExtentRun>,
    pub leaves: Vec<u64>,
}

fn collect_leaf<S: BlockSource>(
    source: &S,
    entries: &[u8],
    runs: &mut Vec<ExtentRun>,
) -> Result<(), Error> {
    for chunk in entries.chunks_exact(Extent::SIZE) {
        let extent = Extent::parse(chunk)?;
        if extent.is_unwritten() {
            return Err(Error::UnsupportedFeature);
        }
        let start = extent.start();
        let count = extent.len_count();
        let physical_end = start
            .checked_add(u64::from(count))
            .ok_or(Error::Corrupted)?;
        let logical_end = u64::from(extent.block)
            .checked_add(u64::from(count))
            .ok_or(Error::Corrupted)?;
        if physical_end > source.blocks_count() || logical_end > (1u64 << 32) {
            return Err(Error::Corrupted);
        }
        runs.push(ExtentRun {
            logical: extent.block,
            physical: start,
            len: extent.len,
        });
    }
    Ok(())
}

/// Recursively collect extents from one extent-tree node.
///
/// The root node lives in the inode's 60-byte `i_block`; interior and leaf
/// nodes live in filesystem blocks. Every child is validated against the
/// parent index, the advertised depth and the block range.
fn collect_node<S: BlockSource>(
    source: &mut S,
    entries: &[u8],
    depth: u16,
    runs: &mut Vec<ExtentRun>,
    leaves: &mut Vec<u64>,
) -> Result<(), Error> {
    if depth == 0 {
        return collect_leaf(source, entries, runs);
    }
    let capacity = source
        .block_size()
        .checked_sub(ExtentHeader::SIZE as u32)
        .ok_or(Error::Corrupted)?
        / Extent::SIZE as u32;
    for chunk in entries.chunks_exact(ExtentIndex::SIZE) {
        let index = ExtentIndex::parse(chunk)?;
        let child = index.leaf();
        if child == 0 || child >= source.blocks_count() {
            return Err(Error::Corrupted);
        }
        let mut node = device::zeroed_vec(source.block_size() as usize)?;
        source.read_block(child, &mut node)?;
        let child_header = ExtentHeader::parse(&node, capacity as usize)?;
        if child_header.depth.checked_add(1) != Some(depth) {
            return Err(Error::Corrupted);
        }
        let used = ExtentHeader::SIZE + child_header.entries as usize * Extent::SIZE;
        let child_entries = node.get(ExtentHeader::SIZE..used).ok_or(Error::Corrupted)?;
        let first = runs.len();
        collect_node(source, child_entries, child_header.depth, runs, leaves)?;
        let expected = runs.get(first).map(|run| run.logical).unwrap_or(0);
        if child_header.entries > 0 && index.block != expected {
            return Err(Error::Corrupted);
        }
        leaves.push(child);
    }
    Ok(())
}

/// Read the extent map of an inode.
///
/// Any depth up to [`MAX_DEPTH`] is decoded recursively; unwritten extents
/// and corrupt nodes are rejected with a typed error.
pub(crate) fn read_tree<S: BlockSource>(
    source: &mut S,
    i_block: &[u8; 60],
) -> Result<ExtentTree, Error> {
    let mut runs = Vec::new();
    let mut leaves = Vec::new();
    if i_block.iter().all(|byte| *byte == 0) {
        return Ok(ExtentTree { runs, leaves });
    }
    let header = ExtentHeader::parse(i_block, ROOT_CAPACITY)?;
    let used = ExtentHeader::SIZE + header.entries as usize * Extent::SIZE;
    let entries = i_block
        .get(ExtentHeader::SIZE..used)
        .ok_or(Error::Corrupted)?;
    collect_node(source, entries, header.depth, &mut runs, &mut leaves)?;
    normalize_runs(&mut runs)?;
    Ok(ExtentTree { runs, leaves })
}

/// Sort runs by logical block and merge physically and logically adjacent
/// runs when the result still fits in one `ee_len`.
pub(crate) fn normalize_runs(runs: &mut Vec<ExtentRun>) -> Result<(), Error> {
    if runs.is_empty() {
        return Ok(());
    }
    runs.sort_unstable_by_key(|run| run.logical);
    let mut merged: Vec<ExtentRun> = Vec::new();
    for run in runs.iter().copied() {
        if run.count() == 0 || run.is_unwritten() {
            return Err(Error::Corrupted);
        }
        let end = run.logical_end().ok_or(Error::Corrupted)?;
        if end > (1u64 << 32) {
            return Err(Error::Corrupted);
        }
        let mut extend = false;
        if let Some(last) = merged.last() {
            let last_end = last.logical_end().ok_or(Error::Corrupted)?;
            if u64::from(run.logical) < last_end {
                return Err(Error::Corrupted);
            }
            let combined = u64::from(last.count()) + u64::from(run.count());
            extend = u64::from(run.logical) == last_end
                && last.physical.checked_add(u64::from(last.count())) == Some(run.physical)
                && combined <= 0x8000;
        }
        if extend {
            if let Some(last) = merged.last_mut() {
                let combined = last
                    .count()
                    .checked_add(run.count())
                    .ok_or(Error::Corrupted)?;
                last.len = u16::try_from(combined).map_err(|_| Error::Corrupted)?;
            }
            continue;
        }
        merged.push(run);
    }
    *runs = merged;
    Ok(())
}

/// Validate that runs are sorted, non-overlapping and representable.
pub(crate) fn validate_runs(runs: &[ExtentRun]) -> Result<(), Error> {
    let mut previous_end = 0u64;
    for run in runs {
        if run.count() == 0 || run.is_unwritten() {
            return Err(Error::Corrupted);
        }
        let start = u64::from(run.logical);
        let end = run.logical_end().ok_or(Error::Corrupted)?;
        if start < previous_end || end > (1u64 << 32) {
            return Err(Error::Corrupted);
        }
        previous_end = end;
    }
    Ok(())
}

fn write_extent(buffer: &mut [u8], offset: usize, run: &ExtentRun) -> Result<(), Error> {
    let count = run.count();
    if count == 0 || count > 0x8000 {
        return Err(Error::InvalidArgument);
    }
    let len = if count == 0x8000 {
        0x8000u16
    } else {
        u16::try_from(count).map_err(|_| Error::InvalidArgument)?
    };
    if run.physical > 0x0000_FFFF_FFFF_FFFF {
        return Err(Error::OutOfBounds);
    }
    put_u32(buffer, offset, run.logical)?;
    put_u16(buffer, offset + 4, len)?;
    put_u16(buffer, offset + 6, (run.physical >> 32) as u16)?;
    put_u32(buffer, offset + 8, run.physical as u32)?;
    Ok(())
}

fn write_header(buffer: &mut [u8], entries: u16, max: u16, depth: u16) -> Result<(), Error> {
    put_u16(buffer, 0, EXTENT_MAGIC)?;
    put_u16(buffer, 2, entries)?;
    put_u16(buffer, 4, max)?;
    put_u16(buffer, 6, depth)?;
    put_u32(buffer, 8, 0)?;
    Ok(())
}

/// Encode a depth-0 root node into the 60-byte `i_block` area.
pub(crate) fn write_root_leaf(i_block: &mut [u8; 60], runs: &[ExtentRun]) -> Result<(), Error> {
    if runs.len() > ROOT_CAPACITY {
        return Err(Error::InvalidArgument);
    }
    i_block.fill(0);
    write_header(
        i_block,
        u16::try_from(runs.len()).map_err(|_| Error::InvalidArgument)?,
        ROOT_CAPACITY as u16,
        0,
    )?;
    for (index, run) in runs.iter().enumerate() {
        let offset = ExtentHeader::SIZE + index * Extent::SIZE;
        write_extent(i_block, offset, run)?;
    }
    Ok(())
}

/// Encode the root index node referencing child metadata blocks.
///
/// Each tuple is `(first logical block, child block)` and `depth` is the
/// header depth of this root node (1 for direct leaf children, 2+ for
/// multi-level trees).
pub(crate) fn write_root_index(
    i_block: &mut [u8; 60],
    leaves: &[(u32, u64)],
    depth: u16,
) -> Result<(), Error> {
    if leaves.len() > ROOT_CAPACITY || depth == 0 || depth > MAX_DEPTH {
        return Err(Error::InvalidArgument);
    }
    i_block.fill(0);
    write_header(
        i_block,
        u16::try_from(leaves.len()).map_err(|_| Error::InvalidArgument)?,
        ROOT_CAPACITY as u16,
        depth,
    )?;
    for (index, (logical, leaf)) in leaves.iter().enumerate() {
        let offset = ExtentHeader::SIZE + index * ExtentIndex::SIZE;
        put_u32(i_block, offset, *logical)?;
        put_u32(i_block, offset + 4, *leaf as u32)?;
        if *leaf > 0x0000_FFFF_FFFF_FFFF {
            return Err(Error::OutOfBounds);
        }
        put_u16(i_block, offset + 8, (*leaf >> 32) as u16)?;
        put_u16(i_block, offset + 10, 0)?;
    }
    Ok(())
}

/// Encode an interior index node in one filesystem block.
pub(crate) fn write_index(
    buffer: &mut [u8],
    entries: &[(u32, u64)],
    depth: u16,
) -> Result<(), Error> {
    let capacity = buffer
        .len()
        .checked_sub(ExtentHeader::SIZE)
        .ok_or(Error::InvalidArgument)?
        / ExtentIndex::SIZE;
    if entries.len() > capacity || depth == 0 || depth > MAX_DEPTH {
        return Err(Error::InvalidArgument);
    }
    buffer.fill(0);
    write_header(
        buffer,
        u16::try_from(entries.len()).map_err(|_| Error::InvalidArgument)?,
        u16::try_from(capacity).map_err(|_| Error::InvalidArgument)?,
        depth,
    )?;
    for (index, (logical, child)) in entries.iter().enumerate() {
        let offset = ExtentHeader::SIZE + index * ExtentIndex::SIZE;
        put_u32(buffer, offset, *logical)?;
        put_u32(buffer, offset + 4, *child as u32)?;
        if *child > 0x0000_FFFF_FFFF_FFFF {
            return Err(Error::OutOfBounds);
        }
        put_u16(buffer, offset + 8, (*child >> 32) as u16)?;
        put_u16(buffer, offset + 10, 0)?;
    }
    Ok(())
}

/// Encode a full depth-0 leaf node into one filesystem block.
pub(crate) fn write_leaf(buffer: &mut [u8], runs: &[ExtentRun]) -> Result<(), Error> {
    let capacity = buffer
        .len()
        .checked_sub(ExtentHeader::SIZE)
        .ok_or(Error::InvalidArgument)?
        / Extent::SIZE;
    if runs.len() > capacity {
        return Err(Error::InvalidArgument);
    }
    buffer.fill(0);
    write_header(
        buffer,
        u16::try_from(runs.len()).map_err(|_| Error::InvalidArgument)?,
        u16::try_from(capacity).map_err(|_| Error::InvalidArgument)?,
        0,
    )?;
    for (index, run) in runs.iter().enumerate() {
        let offset = ExtentHeader::SIZE + index * Extent::SIZE;
        write_extent(buffer, offset, run)?;
    }
    Ok(())
}
