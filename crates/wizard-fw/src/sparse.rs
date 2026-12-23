//! Android Sparse Image (`0xED26FF3A`) header parser.

use serde::{Deserialize, Serialize};

use crate::FirmwareError;

/// Little-endian magic number at byte offset 0 of an Android sparse image.
pub const SPARSE_HEADER_MAGIC: u32 = 0xED26_FF3A;

/// Size in bytes of the fixed Android sparse image file header.
pub const SPARSE_HEADER_SIZE: usize = 28;

/// Minimum size in bytes of a sparse chunk header.
const MIN_CHUNK_HEADER_SIZE: u16 = 12;

/// Parsed Android Sparse Image header.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct SparseHeader {
    pub magic: u32,
    pub major_version: u16,
    pub minor_version: u16,
    pub file_hdr_sz: u16,
    pub chunk_hdr_sz: u16,
    pub blk_sz: u32,
    pub total_blks: u32,
    pub total_chunks: u32,
    pub image_checksum: u32,
    pub uncompressed_bytes: u64,
}

/// Returns `true` if `data` begins with the Android sparse image magic.
pub fn is_sparse_image(data: &[u8]) -> bool {
    data.len() >= 4 && read_u32_le(data, 0) == SPARSE_HEADER_MAGIC
}

/// Parses an Android Sparse Image header from the beginning of `data`.
pub fn parse_sparse_header(data: &[u8]) -> Result<SparseHeader, FirmwareError> {
    if data.len() < SPARSE_HEADER_SIZE {
        return Err(FirmwareError::InvalidSparse(format!(
            "header too short: {} bytes (need at least {SPARSE_HEADER_SIZE})",
            data.len()
        )));
    }

    let magic = read_u32_le(data, 0);
    if magic != SPARSE_HEADER_MAGIC {
        return Err(FirmwareError::InvalidSparse(format!(
            "unexpected magic: {magic:#010x} (expected {SPARSE_HEADER_MAGIC:#010x})"
        )));
    }

    let major_version = read_u16_le(data, 4);
    let minor_version = read_u16_le(data, 6);
    let file_hdr_sz = read_u16_le(data, 8);
    let chunk_hdr_sz = read_u16_le(data, 10);
    let blk_sz = read_u32_le(data, 12);
    let total_blks = read_u32_le(data, 16);
    let total_chunks = read_u32_le(data, 20);
    let image_checksum = read_u32_le(data, 24);

    if usize::from(file_hdr_sz) < SPARSE_HEADER_SIZE {
        return Err(FirmwareError::InvalidSparse(format!(
            "invalid file_hdr_sz: {file_hdr_sz}"
        )));
    }
    if chunk_hdr_sz < MIN_CHUNK_HEADER_SIZE {
        return Err(FirmwareError::InvalidSparse(format!(
            "invalid chunk_hdr_sz: {chunk_hdr_sz}"
        )));
    }

    let uncompressed_bytes = u64::from(blk_sz)
        .checked_mul(u64::from(total_blks))
        .ok_or_else(|| FirmwareError::InvalidSparse("uncompressed size overflow".to_string()))?;

    Ok(SparseHeader {
        magic,
        major_version,
        minor_version,
        file_hdr_sz,
        chunk_hdr_sz,
        blk_sz,
        total_blks,
        total_chunks,
        image_checksum,
        uncompressed_bytes,
    })
}

fn read_u16_le(buf: &[u8], offset: usize) -> u16 {
    u16::from_le_bytes([buf[offset], buf[offset + 1]])
}

fn read_u32_le(buf: &[u8], offset: usize) -> u32 {
    u32::from_le_bytes([
        buf[offset],
        buf[offset + 1],
        buf[offset + 2],
        buf[offset + 3],
    ])
}
