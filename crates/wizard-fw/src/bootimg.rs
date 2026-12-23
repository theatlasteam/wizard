//! Android boot and recovery image (`"ANDROID!"`) header parser.

use serde::{Deserialize, Serialize};

use crate::FirmwareError;

/// 8-byte magic found at the start of Android boot/recovery images.
pub const BOOT_MAGIC: &[u8; 8] = b"ANDROID!";

/// Minimum header length required to parse v0/v1/v2 `boot_img_hdr` fields
/// through `cmdline` (576 bytes).
pub const MIN_BOOT_IMG_HEADER_SIZE: usize = 576;

/// Minimum header length required to parse v3/v4 `boot_img_hdr` fields
/// through `cmdline` (1580 bytes), though smaller slices still return magic
/// and the fields present.
const V3_MIN_FIELDS_SIZE: usize = 44;

/// Parsed Android `boot.img` / `recovery.img` header.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BootImgHeader {
    pub magic: String,
    pub kernel_size: u32,
    pub kernel_addr: u32,
    pub ramdisk_size: u32,
    pub ramdisk_addr: u32,
    pub second_size: u32,
    pub second_addr: u32,
    pub tags_addr: u32,
    pub page_size: u32,
    pub header_version: u32,
    pub os_version: u32,
    pub os_version_string: Option<String>,
    pub board_name: String,
    pub cmdline: String,
}

/// Returns `true` if `data` begins with the Android boot image magic.
pub fn is_boot_img(data: &[u8]) -> bool {
    data.len() >= BOOT_MAGIC.len() && &data[..BOOT_MAGIC.len()] == BOOT_MAGIC
}

/// Parses an Android `boot.img` or `recovery.img` header from `data`.
///
/// Supports header versions v0, v1, v2 (standard 576+ byte layout) and v3/v4.
pub fn parse_boot_img_header(data: &[u8]) -> Result<BootImgHeader, FirmwareError> {
    if !is_boot_img(data) {
        return Err(FirmwareError::InvalidBootImg(
            "missing ANDROID! magic".to_string(),
        ));
    }

    // Detect v3/v4 layout: offset 40 is header_version (3 or 4) and offset 20
    // is header_size (typically 1580 for v3, 1584 for v4).
    if data.len() >= V3_MIN_FIELDS_SIZE {
        let header_version = read_u32_le(data, 40);
        let maybe_header_size = read_u32_le(data, 20);
        if (header_version == 3 || header_version == 4)
            && (1580..=4096).contains(&maybe_header_size)
        {
            let kernel_size = read_u32_le(data, 8);
            let ramdisk_size = read_u32_le(data, 12);
            let os_version = read_u32_le(data, 16);
            let cmdline_end = data.len().min(44 + 1536);
            let cmdline = read_c_string(&data[44..cmdline_end]);
            return Ok(BootImgHeader {
                magic: "ANDROID!".to_string(),
                kernel_size,
                kernel_addr: 0,
                ramdisk_size,
                ramdisk_addr: 0,
                second_size: 0,
                second_addr: 0,
                tags_addr: 0,
                page_size: 4096,
                header_version,
                os_version,
                os_version_string: decode_os_version(os_version),
                board_name: String::new(),
                cmdline,
            });
        }
    }

    if data.len() < MIN_BOOT_IMG_HEADER_SIZE {
        return Err(FirmwareError::InvalidBootImg(format!(
            "header too short: {} bytes (need at least {MIN_BOOT_IMG_HEADER_SIZE})",
            data.len()
        )));
    }

    let kernel_size = read_u32_le(data, 8);
    let kernel_addr = read_u32_le(data, 12);
    let ramdisk_size = read_u32_le(data, 16);
    let ramdisk_addr = read_u32_le(data, 20);
    let second_size = read_u32_le(data, 24);
    let second_addr = read_u32_le(data, 28);
    let tags_addr = read_u32_le(data, 32);
    let page_size = read_u32_le(data, 36);
    let header_version = read_u32_le(data, 40);
    let os_version = read_u32_le(data, 44);
    let board_name = read_c_string(&data[48..64]);
    let cmdline = read_c_string(&data[64..576]);

    Ok(BootImgHeader {
        magic: "ANDROID!".to_string(),
        kernel_size,
        kernel_addr,
        ramdisk_size,
        ramdisk_addr,
        second_size,
        second_addr,
        tags_addr,
        page_size,
        header_version,
        os_version,
        os_version_string: decode_os_version(os_version),
        board_name,
        cmdline,
    })
}

/// Decodes Android's packed `os_version` field into `"A.B.C (YYYY-MM)"` when set.
pub fn decode_os_version(raw: u32) -> Option<String> {
    if raw == 0 {
        return None;
    }
    let version = raw >> 11;
    let major = (version >> 14) & 0x7f;
    let minor = (version >> 7) & 0x7f;
    let patch = version & 0x7f;
    let level = raw & 0x7ff;
    let year = (level >> 4) + 2000;
    let month = level & 0x0f;

    if (1..=12).contains(&month) {
        Some(format!("{major}.{minor}.{patch} ({year:04}-{month:02})"))
    } else if major > 0 || minor > 0 || patch > 0 {
        Some(format!("{major}.{minor}.{patch}"))
    } else {
        None
    }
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
