// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 X Linux contributors
//
//! Block-device abstraction and byte-range helpers.

use alloc::vec::Vec;

use crate::Error;

/// Block-addressed read-only device.
///
/// The kernel implements this on top of virtio-blk in F3. Host tests use a
/// file-backed implementation. `buf.len()` must be a multiple of
/// [`BlockDevice::block_size`]; implementations may return
/// [`Error::InvalidArgument`] otherwise.
pub trait BlockDevice {
    /// Logical block size in bytes (typically 512 or 4096).
    fn block_size(&self) -> u32;

    /// Read whole blocks starting at block `first` into `buf`.
    fn read_blocks(&mut self, first: u64, buf: &mut [u8]) -> Result<(), Error>;
}

/// Block-addressed read-write device.
///
/// This is the writable extension used by [`crate::Ext4`] mutating operations.
/// Implementations must keep [`BlockDevice::read_blocks`] semantics and, in
/// addition, write whole device blocks. `buf.len()` must be a multiple of
/// [`BlockDevice::block_size`]. `barrier` must flush every previously written
/// block to stable storage; the default implementation is a no-op for
/// devices with no write cache.
pub trait WritableBlockDevice: BlockDevice {
    /// Write whole blocks starting at block `first` from `buf`.
    fn write_blocks(&mut self, first: u64, buf: &[u8]) -> Result<(), Error>;

    /// Flush all previously written blocks to stable storage.
    fn barrier(&mut self) -> Result<(), Error> {
        Ok(())
    }
}

/// Validate the device block size accepted by this crate.
pub(crate) fn validate_device_block_size(block_size: u32) -> Result<(), Error> {
    if !(512..=(1 << 20)).contains(&block_size) || !block_size.is_power_of_two() {
        return Err(Error::InvalidArgument);
    }
    Ok(())
}

/// Allocate a zero-filled vector, returning [`Error::NoMemory`] instead of
/// aborting when allocation fails.
pub(crate) fn zeroed_vec(len: usize) -> Result<Vec<u8>, Error> {
    let mut vec = Vec::new();
    vec.try_reserve_exact(len).map_err(|_| Error::NoMemory)?;
    vec.resize(len, 0);
    Ok(vec)
}

/// Read an arbitrary byte range, handling device blocks smaller or larger than
/// the filesystem block size.
pub(crate) fn read_range<D: BlockDevice>(
    device: &mut D,
    offset: u64,
    out: &mut [u8],
) -> Result<(), Error> {
    if out.is_empty() {
        return Ok(());
    }
    validate_device_block_size(device.block_size())?;
    let block_size = u64::from(device.block_size());
    let end = offset
        .checked_add(out.len() as u64)
        .ok_or(Error::InvalidArgument)?;
    let first = offset / block_size;
    let last = (end - 1) / block_size;
    let span = (last - first + 1)
        .checked_mul(block_size)
        .ok_or(Error::OutOfBounds)?;
    let span = usize::try_from(span).map_err(|_| Error::OutOfBounds)?;
    let mut buffer = zeroed_vec(span)?;
    device.read_blocks(first, &mut buffer)?;
    let start = usize::try_from(offset % block_size).map_err(|_| Error::OutOfBounds)?;
    let end = start.checked_add(out.len()).ok_or(Error::OutOfBounds)?;
    let source = buffer.get(start..end).ok_or(Error::OutOfBounds)?;
    out.copy_from_slice(source);
    Ok(())
}

/// Write an arbitrary byte range by reading, patching and writing whole
/// device blocks. Safe for unaligned offsets and lengths.
pub(crate) fn write_range<D: WritableBlockDevice>(
    device: &mut D,
    offset: u64,
    data: &[u8],
) -> Result<(), Error> {
    if data.is_empty() {
        return Ok(());
    }
    validate_device_block_size(device.block_size())?;
    let block_size = u64::from(device.block_size());
    let end = offset
        .checked_add(data.len() as u64)
        .ok_or(Error::OutOfBounds)?;
    let span_start = offset - offset % block_size;
    let span_end =
        end.checked_add(block_size - 1).ok_or(Error::OutOfBounds)? / block_size * block_size;
    let span = span_end.checked_sub(span_start).ok_or(Error::OutOfBounds)?;
    let span = usize::try_from(span).map_err(|_| Error::OutOfBounds)?;
    let mut buffer = zeroed_vec(span)?;
    let first = span_start / block_size;
    let start = usize::try_from(offset % block_size).map_err(|_| Error::OutOfBounds)?;
    let end = start.checked_add(data.len()).ok_or(Error::OutOfBounds)?;
    if offset % block_size != 0 || data.len() != span {
        device.read_blocks(first, &mut buffer)?;
    }
    let destination = buffer.get_mut(start..end).ok_or(Error::OutOfBounds)?;
    destination.copy_from_slice(data);
    device.write_blocks(first, &buffer)
}

/// Internal read interface used by the extent and legacy block mappers.
pub(crate) trait BlockSource {
    fn block_size(&self) -> u32;
    fn blocks_count(&self) -> u64;
    fn read_block(&mut self, block: u64, buf: &mut [u8]) -> Result<(), Error>;
}
