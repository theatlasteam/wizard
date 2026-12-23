//! Samsung PIT (`0x12349876`) partition table header parser.

use serde::{Deserialize, Serialize};

use crate::FirmwareError;

/// Little-endian magic number at byte offset 0 of a Samsung PIT binary.
pub const PIT_MAGIC: u32 = 0x1234_9876;

/// Size in bytes of the fixed Samsung PIT file header.
pub const PIT_HEADER_SIZE: usize = 28;

/// Parsed Samsung PIT file header.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PitInfo {
    pub magic: u32,
    pub entry_count: u32,
    pub gang_name: String,
    pub project_name: String,
}

/// Returns `true` if `data` begins with the Samsung PIT magic.
pub fn is_pit(data: &[u8]) -> bool {
    data.len() >= 4 && read_u32_le(data, 0) == PIT_MAGIC
}

/// Parses a Samsung PIT header from the beginning of `data`.
pub fn parse_pit_header(data: &[u8]) -> Result<PitInfo, FirmwareError> {
    if data.len() < PIT_HEADER_SIZE {
        return Err(FirmwareError::InvalidPit(format!(
            "header too short: {} bytes (need at least {PIT_HEADER_SIZE})",
            data.len()
        )));
    }

    let magic = read_u32_le(data, 0);
    if magic != PIT_MAGIC {
        return Err(FirmwareError::InvalidPit(format!(
            "unexpected magic: {magic:#010x} (expected {PIT_MAGIC:#010x})"
        )));
    }

    let entry_count = read_u32_le(data, 4);
    let gang_name = read_c_string(&data[8..16]);
    let project_name = read_c_string(&data[16..24]);

    Ok(PitInfo {
        magic,
        entry_count,
        gang_name,
        project_name,
    })
}

fn read_u32_le(buf: &[u8], offset: usize) -> u32 {
    u32::from_le_bytes([
        buf[offset],
        buf[offset + 1],
        buf[offset + 2],
        buf[offset + 3],
    ])
}

fn read_c_string(slice: &[u8]) -> String {
    let end = slice.iter().position(|&b| b == 0).unwrap_or(slice.len());
    String::from_utf8_lossy(&slice[..end]).trim().to_string()
}
