//! Samsung firmware extraction, Android `boot.img` unpacking, sparse image
//! decoding, and VirtIO metadata disk packaging.

use std::fs::{self, File};
use std::io::{self, Read, Seek, SeekFrom, Write};
use std::path::{Component, Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::bootimg::{BootImgHeader, parse_boot_img_header};
use crate::odin::{ExtractSink, inspect_and_extract_firmware};
use crate::sparse::{SPARSE_HEADER_SIZE, parse_sparse_header};
use crate::{FirmwareError, FirmwarePackage, PartitionKind};

/// Android sparse image chunk type: raw uncompressed block data.
pub const CHUNK_TYPE_RAW: u16 = 0xCAC1;
/// Android sparse image chunk type: 4-byte fill pattern repeated across blocks.
pub const CHUNK_TYPE_FILL: u16 = 0xCAC2;
/// Android sparse image chunk type: omitted zero/don't-care region.
pub const CHUNK_TYPE_DONT_CARE: u16 = 0xCAC3;
/// Android sparse image chunk type: 4-byte CRC32 checksum trailer.
pub const CHUNK_TYPE_CRC32: u16 = 0xCAC4;

/// 16-byte magic header written at offset 0 of a VirtIO firmware metadata disk.
pub const VIRTIO_FW_MAGIC: &[u8; 16] = b"WIZARDFW\0\0\0\0\0\0\0\0";

/// Minimum size (64 KiB) of a VirtIO firmware metadata raw disk image.
pub const VIRTIO_FW_DISK_MIN_SIZE: usize = 64 * 1024;

/// Sector alignment (512 bytes) for raw VirtIO block device images.
pub const VIRTIO_FW_SECTOR_SIZE: usize = 512;

/// Streaming buffer size used for sparse decoding and boot image extraction.
const COPY_BUF_SIZE: usize = 64 * 1024;

/// Maximum header bytes read when parsing an Android `boot.img` header.
const BOOT_HEADER_READ_BYTES: u64 = 4096;

/// Size in bytes of a standard Android sparse chunk header.
const CHUNK_HEADER_SIZE: usize = 12;

/// Record describing a single partition image written during extraction.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ExtractedPartition {
    pub name: String,
    pub path: PathBuf,
    pub size: u64,
    pub kind: PartitionKind,
}

/// Summary returned by [`extract_firmware`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ExtractedFirmware {
    pub package: FirmwarePackage,
    pub out_dir: PathBuf,
    pub extracted_files: Vec<ExtractedPartition>,
}

/// Result returned by [`unpack_boot_img`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct UnpackedBootImg {
    pub header: BootImgHeader,
    pub kernel_path: PathBuf,
    pub ramdisk_path: PathBuf,
    pub second_path: Option<PathBuf>,
}

/// Statistics returned by [`unsparse_image`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct UnsparseStats {
    pub blocks_written: u64,
    pub bytes_written: u64,
    pub raw_chunks: u32,
    pub fill_chunks: u32,
    pub dont_care_chunks: u32,
}

/// Extracts partition images from a Samsung Odin `.tar`, `.tar.md5`, or `.zip`
/// archive (including legacy zeroed-checksum nested Odin tars) into `out_dir`.
///
/// When `filter` is `Some(names)`, only partitions whose full archive path or
/// basename matches an entry in `names` are written to disk.
pub fn extract_firmware(
    path: &Path,
    out_dir: &Path,
    filter: Option<&[&str]>,
) -> Result<ExtractedFirmware, FirmwareError> {
    fs::create_dir_all(out_dir)?;

    let mut sink = ExtractSink {
        out_dir,
        filter,
        extracted: Vec::new(),
    };
    let package = inspect_and_extract_firmware(path, Some(&mut sink))?;

    Ok(ExtractedFirmware {
        package,
        out_dir: out_dir.to_path_buf(),
        extracted_files: sink.extracted,
    })
}

/// Unpacks an Android `boot.img` (or `recovery.img`) into page-aligned payload
/// files (`kernel`, `ramdisk.img`, and optionally `second.img`) inside `out_dir`.
pub fn unpack_boot_img(boot_img_path: &Path, out_dir: &Path) -> Result<UnpackedBootImg, FirmwareError> {
    fs::create_dir_all(out_dir)?;

    let mut file = File::open(boot_img_path)?;
    let file_len = file.metadata()?.len();

    let hdr_len = file_len.min(BOOT_HEADER_READ_BYTES) as usize;
    let mut hdr_buf = vec![0u8; hdr_len];
    file.read_exact(&mut hdr_buf)?;

    let header = parse_boot_img_header(&hdr_buf)?;
    let page = u64::from(header.page_size);
    if page == 0 {
        return Err(FirmwareError::InvalidBootImg(
            "page_size cannot be zero".to_string(),
        ));
    }

    let kernel_offset = page;
    let kernel_size = u64::from(header.kernel_size);
    let kernel_end = kernel_offset
        .checked_add(kernel_size)
        .ok_or_else(|| FirmwareError::InvalidBootImg("kernel offset overflow".to_string()))?;
    if kernel_end > file_len {
        return Err(FirmwareError::InvalidBootImg(format!(
            "boot image truncated: kernel ends at {kernel_end}, file is {file_len} bytes"
        )));
    }

    let ramdisk_offset = page_align_end(kernel_offset, kernel_size, page)?;
    let ramdisk_size = u64::from(header.ramdisk_size);
    let ramdisk_end = ramdisk_offset
        .checked_add(ramdisk_size)
        .ok_or_else(|| FirmwareError::InvalidBootImg("ramdisk offset overflow".to_string()))?;
    if ramdisk_end > file_len {
        return Err(FirmwareError::InvalidBootImg(format!(
            "boot image truncated: ramdisk ends at {ramdisk_end}, file is {file_len} bytes"
        )));
    }

    let kernel_path = out_dir.join("kernel");
    let ramdisk_path = out_dir.join("ramdisk.img");
    copy_file_range(&mut file, kernel_offset, kernel_size, &kernel_path)?;
    copy_file_range(&mut file, ramdisk_offset, ramdisk_size, &ramdisk_path)?;

    let second_path = if header.second_size > 0 {
        let second_offset = page_align_end(ramdisk_offset, ramdisk_size, page)?;
        let second_size = u64::from(header.second_size);
        let second_end = second_offset
            .checked_add(second_size)
            .ok_or_else(|| FirmwareError::InvalidBootImg("second offset overflow".to_string()))?;
        if second_end > file_len {
            return Err(FirmwareError::InvalidBootImg(format!(
                "boot image truncated: second ends at {second_end}, file is {file_len} bytes"
            )));
        }
        let path = out_dir.join("second.img");
        copy_file_range(&mut file, second_offset, second_size, &path)?;
        Some(path)
    } else {
        None
    };

    Ok(UnpackedBootImg {
        header,
        kernel_path,
        ramdisk_path,
        second_path,
    })
}

/// Decodes an Android Sparse Image (`0xED26FF3A`) into a raw disk image using
/// streaming I/O across all four standard chunk types (`RAW`, `FILL`,
/// `DONT_CARE`, `CRC32`).
pub fn unsparse_image(sparse_path: &Path, out_path: &Path) -> Result<UnsparseStats, FirmwareError> {
    if let Some(parent) = out_path.parent()
        && !parent.as_os_str().is_empty()
    {
        fs::create_dir_all(parent)?;
    }

    let mut input = File::open(sparse_path)?;
    let mut hdr_buf = [0u8; SPARSE_HEADER_SIZE];
    input.read_exact(&mut hdr_buf).map_err(|e| {
        FirmwareError::InvalidSparse(format!("failed to read sparse file header: {e}"))
    })?;
    let hdr = parse_sparse_header(&hdr_buf)?;
    if hdr.blk_sz == 0 {
        return Err(FirmwareError::InvalidSparse(
            "block size cannot be zero".to_string(),
        ));
    }

    let extra_file_hdr = usize::from(hdr.file_hdr_sz) - SPARSE_HEADER_SIZE;
    if extra_file_hdr > 0 {
        skip_exact(&mut input, extra_file_hdr as u64, "sparse file header padding")?;
    }

    let mut output = File::create(out_path)?;
    let mut chunk_hdr_buf = [0u8; CHUNK_HEADER_SIZE];
    let mut copy_buf = vec![0u8; COPY_BUF_SIZE];
    let extra_chunk_hdr = usize::from(hdr.chunk_hdr_sz) - CHUNK_HEADER_SIZE;

    let mut blocks_written = 0u64;
    let mut bytes_written = 0u64;
    let mut raw_chunks = 0u32;
    let mut fill_chunks = 0u32;
    let mut dont_care_chunks = 0u32;

    for chunk_idx in 0..hdr.total_chunks {
        input.read_exact(&mut chunk_hdr_buf).map_err(|e| {
            FirmwareError::InvalidSparse(format!(
                "failed to read chunk header {chunk_idx}/{}: {e}",
                hdr.total_chunks
            ))
        })?;
        let chunk_type = u16::from_le_bytes([chunk_hdr_buf[0], chunk_hdr_buf[1]]);
        let chunk_sz = u32::from_le_bytes([
            chunk_hdr_buf[4],
            chunk_hdr_buf[5],
            chunk_hdr_buf[6],
            chunk_hdr_buf[7],
        ]);
        let total_sz = u32::from_le_bytes([
            chunk_hdr_buf[8],
            chunk_hdr_buf[9],
            chunk_hdr_buf[10],
            chunk_hdr_buf[11],
        ]);

        if extra_chunk_hdr > 0 {
            skip_exact(
                &mut input,
                extra_chunk_hdr as u64,
                "sparse chunk header padding",
            )?;
        }

        let chunk_hdr_sz_u32 = u32::from(hdr.chunk_hdr_sz);
        if total_sz < chunk_hdr_sz_u32 {
            return Err(FirmwareError::InvalidSparse(format!(
                "chunk {chunk_idx} total_sz ({total_sz}) smaller than chunk_hdr_sz ({chunk_hdr_sz_u32})"
            )));
        }
        let data_sz = u64::from(total_sz - chunk_hdr_sz_u32);
        let out_len = u64::from(chunk_sz)
            .checked_mul(u64::from(hdr.blk_sz))
            .ok_or_else(|| {
                FirmwareError::InvalidSparse(format!("chunk {chunk_idx} output size overflow"))
            })?;

        match chunk_type {
            CHUNK_TYPE_RAW => {
                if data_sz != out_len {
                    return Err(FirmwareError::InvalidSparse(format!(
                        "RAW chunk {chunk_idx} payload size ({data_sz}) does not match expected ({out_len})"
                    )));
                }
                copy_exact(&mut input, &mut output, data_sz, &mut copy_buf)?;
                blocks_written = blocks_written
                    .checked_add(u64::from(chunk_sz))
                    .ok_or_else(|| FirmwareError::InvalidSparse("block count overflow".into()))?;
                bytes_written = bytes_written
                    .checked_add(out_len)
                    .ok_or_else(|| FirmwareError::InvalidSparse("byte count overflow".into()))?;
                raw_chunks += 1;
            }
            CHUNK_TYPE_FILL => {
                if data_sz != 4 {
                    return Err(FirmwareError::InvalidSparse(format!(
                        "FILL chunk {chunk_idx} payload size ({data_sz}) must be 4 bytes"
                    )));
                }
                let mut pattern = [0u8; 4];
                input.read_exact(&mut pattern).map_err(|e| {
                    FirmwareError::InvalidSparse(format!(
                        "failed to read FILL pattern for chunk {chunk_idx}: {e}"
                    ))
                })?;
                write_fill_pattern(&mut output, pattern, out_len, &mut copy_buf)?;
                blocks_written = blocks_written
                    .checked_add(u64::from(chunk_sz))
                    .ok_or_else(|| FirmwareError::InvalidSparse("block count overflow".into()))?;
                bytes_written = bytes_written
                    .checked_add(out_len)
                    .ok_or_else(|| FirmwareError::InvalidSparse("byte count overflow".into()))?;
                fill_chunks += 1;
            }
            CHUNK_TYPE_DONT_CARE => {
                if data_sz != 0 {
                    return Err(FirmwareError::InvalidSparse(format!(
                        "DONT_CARE chunk {chunk_idx} payload size ({data_sz}) must be 0 bytes"
                    )));
                }
                let new_pos = bytes_written
                    .checked_add(out_len)
                    .ok_or_else(|| FirmwareError::InvalidSparse("byte count overflow".into()))?;
                if out_len > 0 {
                    output.seek(SeekFrom::Start(new_pos))?;
                    output.set_len(new_pos)?;
                }
                blocks_written = blocks_written
                    .checked_add(u64::from(chunk_sz))
                    .ok_or_else(|| FirmwareError::InvalidSparse("block count overflow".into()))?;
                bytes_written = new_pos;
                dont_care_chunks += 1;
            }
            CHUNK_TYPE_CRC32 => {
                if data_sz != 4 {
                    return Err(FirmwareError::InvalidSparse(format!(
                        "CRC32 chunk {chunk_idx} payload size ({data_sz}) must be 4 bytes"
                    )));
                }
                let mut crc_buf = [0u8; 4];
                input.read_exact(&mut crc_buf).map_err(|e| {
                    FirmwareError::InvalidSparse(format!(
                        "failed to read CRC32 payload for chunk {chunk_idx}: {e}"
                    ))
                })?;
            }
            other => {
                return Err(FirmwareError::InvalidSparse(format!(
                    "unknown sparse chunk type {other:#06x} at chunk {chunk_idx}"
                )));
            }
        }
    }

    if blocks_written != u64::from(hdr.total_blks) {
        return Err(FirmwareError::InvalidSparse(format!(
            "block count mismatch: decoded {blocks_written} blocks, header declares {}",
            hdr.total_blks
        )));
    }

    output.flush()?;

    Ok(UnsparseStats {
        blocks_written,
        bytes_written,
        raw_chunks,
        fill_chunks,
        dont_care_chunks,
    })
}

/// Builds a compact, 512-byte sector-aligned raw disk image (minimum 64 KiB)
/// containing a [`VIRTIO_FW_MAGIC`] header, a 4-byte little-endian JSON length,
/// and the UTF-8 JSON serialization of `pkg`.
pub fn build_virtio_metadata_disk(
    pkg: &FirmwarePackage,
    out_img: &Path,
) -> Result<PathBuf, FirmwareError> {
    if let Some(parent) = out_img.parent()
        && !parent.as_os_str().is_empty()
    {
        fs::create_dir_all(parent)?;
    }

    let json = serde_json::to_vec(pkg)?;
    let json_len = u32::try_from(json.len()).map_err(|_| {
        FirmwareError::UnsupportedFormat(
            "serialized FirmwarePackage exceeds u32::MAX bytes".to_string(),
        )
    })?;

    let header_len = VIRTIO_FW_MAGIC.len() + 4;
    let payload_end = header_len.checked_add(json.len()).ok_or_else(|| {
        FirmwareError::UnsupportedFormat("metadata disk size overflow".to_string())
    })?;
    let disk_len = payload_end
        .max(VIRTIO_FW_DISK_MIN_SIZE)
        .next_multiple_of(VIRTIO_FW_SECTOR_SIZE);

    let mut image = vec![0u8; disk_len];
    image[..VIRTIO_FW_MAGIC.len()].copy_from_slice(VIRTIO_FW_MAGIC);
    image[VIRTIO_FW_MAGIC.len()..header_len].copy_from_slice(&json_len.to_le_bytes());
    image[header_len..payload_end].copy_from_slice(&json);

    fs::write(out_img, &image)?;
    Ok(out_img.to_path_buf())
}

/// Resolves an archive member path inside `out_dir`, rejecting traversal or
/// absolute path components.
pub(crate) fn safe_output_path(out_dir: &Path, entry_name: &str) -> Result<PathBuf, FirmwareError> {
    let mut clean = PathBuf::new();
    for component in Path::new(entry_name).components() {
        match component {
            Component::Normal(part) => clean.push(part),
            Component::CurDir => {}
            Component::ParentDir | Component::RootDir | Component::Prefix(_) => {
                return Err(FirmwareError::InvalidTar(format!(
                    "unsafe archive entry path '{entry_name}'"
                )));
            }
        }
    }
    if clean.as_os_str().is_empty() {
        return Err(FirmwareError::InvalidTar(format!(
            "empty archive entry path '{entry_name}'"
        )));
    }
    Ok(out_dir.join(clean))
}

fn page_align_end(start: u64, size: u64, page: u64) -> Result<u64, FirmwareError> {
    let pages = size.div_ceil(page);
    let span = pages
        .checked_mul(page)
        .ok_or_else(|| FirmwareError::InvalidBootImg("page alignment overflow".to_string()))?;
    start
        .checked_add(span)
        .ok_or_else(|| FirmwareError::InvalidBootImg("section offset overflow".to_string()))
}

fn copy_file_range(
    src: &mut File,
    offset: u64,
    size: u64,
    dest_path: &Path,
) -> Result<(), FirmwareError> {
    src.seek(SeekFrom::Start(offset))?;
    let mut dest = File::create(dest_path)?;
    let mut limited = src.take(size);
    let copied = io::copy(&mut limited, &mut dest)?;
    if copied != size {
        return Err(FirmwareError::InvalidBootImg(format!(
            "short read extracting '{}': expected {size} bytes, got {copied}",
            dest_path.display()
        )));
    }
    dest.flush()?;
    Ok(())
}

fn skip_exact<R: Read>(reader: &mut R, mut count: u64, label: &str) -> Result<(), FirmwareError> {
    let mut scratch = [0u8; 256];
    while count > 0 {
        let to_read = count.min(scratch.len() as u64) as usize;
        let n = reader.read(&mut scratch[..to_read])?;
        if n == 0 {
            return Err(FirmwareError::InvalidSparse(format!(
                "unexpected EOF skipping {label}"
            )));
        }
        count -= n as u64;
    }
    Ok(())
}

fn copy_exact<R: Read, W: Write>(
    reader: &mut R,
    writer: &mut W,
    mut remaining: u64,
    buf: &mut [u8],
) -> Result<(), FirmwareError> {
    while remaining > 0 {
        let chunk = remaining.min(buf.len() as u64) as usize;
        let n = reader.read(&mut buf[..chunk])?;
        if n == 0 {
            return Err(FirmwareError::InvalidSparse(
                "unexpected EOF reading RAW chunk data".to_string(),
            ));
        }
        writer.write_all(&buf[..n])?;
        remaining -= n as u64;
    }
    Ok(())
}

fn write_fill_pattern<W: Write>(
    writer: &mut W,
    pattern: [u8; 4],
    mut remaining: u64,
    buf: &mut [u8],
) -> Result<(), FirmwareError> {
    // Keep buffer length a multiple of 4 so pattern phase stays aligned across chunks.
    let usable_len = (buf.len() / 4) * 4;
    let fill_len = remaining.min(usable_len as u64) as usize;
    let aligned_fill = (fill_len / 4) * 4;
    for chunk in buf[..aligned_fill].as_chunks_mut::<4>().0 {
        *chunk = pattern;
    }

    while remaining >= aligned_fill as u64 && aligned_fill > 0 {
        writer.write_all(&buf[..aligned_fill])?;
        remaining -= aligned_fill as u64;
    }

    if remaining > 0 {
        let tail_len = remaining as usize;
        for (i, byte) in buf[..tail_len].iter_mut().enumerate() {
            *byte = pattern[i % 4];
        }
        writer.write_all(&buf[..tail_len])?;
    }

    Ok(())
}
