//! Samsung Odin firmware unpacker and analyzer.

use std::fmt;
use std::path::PathBuf;

use serde::{Deserialize, Serialize};
use thiserror::Error;

pub mod aosp_base;
pub mod bootimg;
pub mod extract;
pub mod odin;
pub mod pit;
pub mod pure_fs;
pub mod sparse;
pub mod transplant;
pub mod universal;

pub use aosp_base::{
    AospBaseSpec, aosp_base_for_api, default_api_base_dir, ensure_aosp_base,
    find_cached_api_base_dir,
};
pub use bootimg::BootImgHeader;
pub use extract::{
    ExtractedFirmware, ExtractedPartition, UnpackedBootImg, UnsparseStats,
    VIRTIO_FW_DISK_MIN_SIZE, VIRTIO_FW_MAGIC, build_virtio_metadata_disk, extract_firmware,
    unpack_boot_img, unsparse_image,
};
pub use odin::{inspect_firmware, scan_firmware_dir};
pub use pit::PitInfo;
pub use sparse::SparseHeader;
pub use transplant::{
    RFS_SYMLINK_MAGIC, TransplantConfig, TransplantedRom, decode_rfs_symlink,
    default_api10_base_dir, default_rom_cache_dir, patch_build_prop, prepare_touchwiz_rom,
};
pub use universal::{UniversalTransplantConfig, prepare_any_touchwiz_firmware};

/// Returns the crate version.
pub fn version() -> &'static str {
    env!("CARGO_PKG_VERSION")
}

/// Errors produced while inspecting or parsing firmware archives and headers.
#[derive(Debug, Error)]
pub enum FirmwareError {
    #[error("I/O error: {0}")]
    Io(#[from] std::io::Error),
    #[error("ZIP archive error: {0}")]
    Zip(#[from] zip::result::ZipError),
    #[error("invalid TAR archive: {0}")]
    InvalidTar(String),
    #[error("invalid Android boot image: {0}")]
    InvalidBootImg(String),
    #[error("invalid Android sparse image: {0}")]
    InvalidSparse(String),
    #[error("invalid Samsung PIT header: {0}")]
    InvalidPit(String),
    #[error("unsupported firmware format: {0}")]
    UnsupportedFormat(String),
    #[error("no firmware archive found: {0}")]
    NoFirmwareArchive(String),
    #[error("JSON serialization error: {0}")]
    Json(#[from] serde_json::Error),
    #[error("ROM transplant error: {0}")]
    Transplant(String),
}

/// Container format of a firmware package.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum FirmwareFormat {
    Tar,
    TarMd5,
    Zip,
}

impl fmt::Display for FirmwareFormat {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let s = match self {
            Self::Tar => "TAR",
            Self::TarMd5 => "TAR.MD5",
            Self::Zip => "ZIP",
        };
        f.write_str(s)
    }
}

/// Verification result for an Odin `.tar.md5` trailer checksum.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum Md5Status {
    Valid { expected: String, actual: String },
    Mismatch { expected: String, actual: String },
    Skipped { expected: String, reason: String },
    NotPresent,
}

/// Logical role of a partition image inside an Odin firmware archive.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum PartitionKind {
    Bootloader,
    Kernel,
    Recovery,
    System,
    Cache,
    Modem,
    Pit,
    TrustZone,
    Other,
}

impl fmt::Display for PartitionKind {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let s = match self {
            Self::Bootloader => "Bootloader",
            Self::Kernel => "Kernel",
            Self::Recovery => "Recovery",
            Self::System => "System",
            Self::Cache => "Cache",
            Self::Modem => "Modem",
            Self::Pit => "PIT",
            Self::TrustZone => "TrustZone",
            Self::Other => "Other",
        };
        f.write_str(s)
    }
}

/// Metadata and optional parsed header details for a single archive entry.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PartitionInfo {
    pub name: String,
    pub size: u64,
    pub kind: PartitionKind,
    pub boot_img: Option<BootImgHeader>,
    pub sparse: Option<SparseHeader>,
    pub pit: Option<PitInfo>,
    pub magic_hex: String,
}

/// Top-level inspection summary for a Samsung Odin firmware package.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FirmwarePackage {
    pub path: PathBuf,
    pub file_name: String,
    pub file_size: u64,
    pub format: FirmwareFormat,
    pub archive_name: Option<String>,
    pub model_code: Option<String>,
    pub model_name: Option<String>,
    pub csc: Option<String>,
    pub odin_slot: Option<String>,
    pub architecture: Option<String>,
    pub build_id: Option<String>,
    pub md5_status: Md5Status,
    pub partitions: Vec<PartitionInfo>,
    pub total_unpacked_bytes: u64,
}

impl FirmwarePackage {
    /// Returns `true` if any partition in this package is classified as [`PartitionKind::System`].
    pub fn has_bootable_system_partition(&self) -> bool {
        self.partitions
            .iter()
            .any(|p| p.kind == PartitionKind::System)
    }
}
