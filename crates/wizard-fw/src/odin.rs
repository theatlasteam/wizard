//! Samsung Odin `.tar`, `.tar.md5`, and `.zip` streaming archive parser.

use std::fs::{self, File};
use std::io::{self, Read, Seek, SeekFrom, Write};
use std::path::Path;

use md5::{Digest, Md5};
use tar::Archive;
use zip::ZipArchive;

use crate::bootimg::parse_boot_img_header;
use crate::extract::{ExtractedPartition, safe_output_path};
use crate::pit::parse_pit_header;
use crate::sparse::parse_sparse_header;
use crate::{
    FirmwareError, FirmwareFormat, FirmwarePackage, Md5Status, PartitionInfo, PartitionKind,
};

/// Optional extraction sink threaded through streaming archive parsers so
/// inspection and selective extraction happen in a single pass.
pub(crate) struct ExtractSink<'a> {
    pub(crate) out_dir: &'a Path,
    pub(crate) filter: Option<&'a [&'a str]>,
    pub(crate) extracted: Vec<ExtractedPartition>,
}

impl ExtractSink<'_> {
    fn should_extract(&self, entry_name: &str) -> bool {
        match self.filter {
            None => true,
            Some(names) => {
                let base = entry_name.rsplit('/').next().unwrap_or(entry_name);
                names.iter().any(|&f| f == entry_name || f == base)
            }
        }
    }

    fn create_file(&self, entry_name: &str) -> Result<(std::path::PathBuf, File), FirmwareError> {
        let out_path = safe_output_path(self.out_dir, entry_name)?;
        if let Some(parent) = out_path.parent()
            && !parent.as_os_str().is_empty()
        {
            fs::create_dir_all(parent)?;
        }
        let file = File::create(&out_path)?;
        Ok((out_path, file))
    }
}

/// Maximum payload size (512 MiB) for which full MD5 verification runs.
pub const MAX_FULL_MD5_BYTES: u64 = 512 * 1024 * 1024;

/// Maximum number of header bytes read from each tar entry for format detection.
const PARTITION_PROBE_BYTES: usize = 2048;

/// Chunk size used when draining tar entry payloads for streaming MD5 hashing.
const DRAIN_BUF_SIZE: usize = 64 * 1024;

/// Maximum tail window scanned on disk when locating an Odin MD5 trailer.
const TAIL_SCAN_BYTES: u64 = 512;

/// Streaming reader wrapper that feeds all read bytes into an `Md5` hasher.
struct HashingReader<R> {
    inner: R,
    hasher: Md5,
    bytes_read: u64,
}

impl<R: Read> HashingReader<R> {
    fn new(inner: R) -> Self {
        Self {
            inner,
            hasher: Md5::new(),
            bytes_read: 0,
        }
    }

    fn finalize_hex(self) -> String {
        to_lower_hex(&self.hasher.finalize())
    }
}

impl<R: Read> Read for HashingReader<R> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        let n = self.inner.read(buf)?;
        if n > 0 {
            self.hasher.update(&buf[..n]);
            self.bytes_read += n as u64;
        }
        Ok(n)
    }
}

/// Inspects a Samsung Odin firmware archive (`.tar`, `.tar.md5`, or `.zip`).
pub fn inspect_firmware(path: &Path) -> Result<FirmwarePackage, FirmwareError> {
    inspect_and_extract_firmware(path, None)
}

/// Inspects a Samsung Odin firmware archive, optionally writing matching
/// partition images to `extract` during the same streaming pass.
pub(crate) fn inspect_and_extract_firmware(
    path: &Path,
    extract: Option<&mut ExtractSink<'_>>,
) -> Result<FirmwarePackage, FirmwareError> {
    let file_name = path
        .file_name()
        .map(|s| s.to_string_lossy().into_owned())
        .unwrap_or_default();
    let format = detect_format(&file_name).ok_or_else(|| {
        FirmwareError::UnsupportedFormat(format!(
            "unsupported firmware extension for '{}'",
            path.display()
        ))
    })?;

    let mut file = File::open(path)?;
    let file_size = file.metadata()?.len();

    let (archive_name, md5_status, partitions) = match format {
        FirmwareFormat::Tar => {
            let partitions = inspect_tar_stream(&mut file, None, extract)?;
            (None, Md5Status::NotPresent, partitions)
        }
        FirmwareFormat::TarMd5 => inspect_tar_md5_file(&mut file, file_size, extract)?,
        FirmwareFormat::Zip => inspect_zip_file(file, extract)?,
    };

    let total_unpacked_bytes = partitions.iter().map(|p| p.size).sum();
    let meta = infer_metadata(&file_name, archive_name.as_deref());

    Ok(FirmwarePackage {
        path: path.to_path_buf(),
        file_name,
        file_size,
        format,
        archive_name,
        model_code: meta.model_code,
        model_name: meta.model_name,
        csc: meta.csc,
        odin_slot: meta.odin_slot,
        architecture: meta.architecture,
        build_id: meta.build_id,
        md5_status,
        partitions,
        total_unpacked_bytes,
    })
}

/// Scans a directory (non-recursively) for valid Odin firmware archives.
pub fn scan_firmware_dir(dir: &Path) -> Vec<FirmwarePackage> {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return Vec::new();
    };

    let mut packages = Vec::new();
    for entry in entries.flatten() {
        let path = entry.path();
        if !path.is_file() {
            continue;
        }
        let name = entry.file_name().to_string_lossy().into_owned();
        if detect_format(&name).is_none() {
            continue;
        }
        if let Ok(pkg) = inspect_firmware(&path) {
            packages.push(pkg);
        }
    }
    packages.sort_by(|a, b| a.file_name.cmp(&b.file_name));
    packages
}

/// Detects the Odin archive format from its filename extension.
pub fn detect_format(file_name: &str) -> Option<FirmwareFormat> {
    let lower = file_name.to_ascii_lowercase();
    if lower.ends_with(".tar.md5") {
        Some(FirmwareFormat::TarMd5)
    } else if lower.ends_with(".tar") {
        Some(FirmwareFormat::Tar)
    } else if lower.ends_with(".zip") {
        Some(FirmwareFormat::Zip)
    } else {
        None
    }
}

fn inspect_tar_md5_file(
    file: &mut File,
    file_size: u64,
    extract: Option<&mut ExtractSink<'_>>,
) -> Result<(Option<String>, Md5Status, Vec<PartitionInfo>), FirmwareError> {
    let tail_len = file_size.min(TAIL_SCAN_BYTES);
    let tail_start = file_size - tail_len;
    file.seek(SeekFrom::Start(tail_start))?;
    let mut tail = vec![0u8; tail_len as usize];
    file.read_exact(&mut tail)?;

    let trailer = find_md5_trailer_in_tail(&tail, tail_start);
    let (payload_len, expected_md5) = match trailer {
        Some((offset, hex)) => (offset, Some(hex)),
        None => (file_size, None),
    };

    file.seek(SeekFrom::Start(0))?;
    let md5_status: Md5Status;
    let partitions: Vec<PartitionInfo>;

    match expected_md5 {
        Some(expected) if payload_len > MAX_FULL_MD5_BYTES => {
            let mut bounded = file.take(payload_len);
            partitions = inspect_tar_stream(&mut bounded, None, extract)?;
            md5_status = Md5Status::Skipped {
                expected,
                reason: format!("payload ({payload_len} bytes) exceeds 512 MiB verification limit"),
            };
        }
        Some(expected) => {
            let mut hasher = HashingReader::new(file.take(payload_len));
            partitions = inspect_tar_stream(&mut hasher, None, extract)?;
            drain_to_eof(&mut hasher)?;
            let actual = hasher.finalize_hex();
            md5_status = if actual.eq_ignore_ascii_case(&expected) {
                Md5Status::Valid { expected, actual }
            } else {
                Md5Status::Mismatch { expected, actual }
            };
        }
        None => {
            let mut bounded = file.take(payload_len);
            partitions = inspect_tar_stream(&mut bounded, None, extract)?;
            md5_status = Md5Status::NotPresent;
        }
    }

    Ok((None, md5_status, partitions))
}

fn inspect_zip_file(
    file: File,
    extract: Option<&mut ExtractSink<'_>>,
) -> Result<(Option<String>, Md5Status, Vec<PartitionInfo>), FirmwareError> {
    let mut zip = ZipArchive::new(file)?;

    // Locate the best nested `.tar.md5` or `.tar` entry (skipping macOS metadata).
    // Prefer SamFW `AP_*.tar.md5` or legacy `*_HOME.tar.md5` archives over BL/CP/CSC,
    // breaking ties by largest uncompressed size.
    let mut chosen: Option<(usize, String, u64, bool, bool)> = None;
    for i in 0..zip.len() {
        let entry = zip.by_index(i)?;
        if entry.is_dir() {
            continue;
        }
        let name = entry.name().to_string();
        if name.starts_with("__MACOSX/") {
            continue;
        }
        let lower = name.to_ascii_lowercase();
        let is_tar_md5 = lower.ends_with(".tar.md5");
        let is_tar = lower.ends_with(".tar");
        if !is_tar_md5 && !is_tar {
            continue;
        }
        let size = entry.size();
        let preferred = is_preferred_ap_archive(&name);
        let replace = match &chosen {
            None => true,
            Some((_, _, prev_size, _, prev_preferred)) => {
                (preferred, size) > (*prev_preferred, *prev_size)
            }
        };
        if replace {
            chosen = Some((i, name, size, is_tar_md5, preferred));
        }
    }

    let Some((index, entry_name, entry_size, is_tar_md5, _)) = chosen else {
        return Err(FirmwareError::NoFirmwareArchive(
            "zip contains no nested .tar or .tar.md5 archive".to_string(),
        ));
    };

    let mut entry = zip.by_index(index)?;
    let verify_md5 = is_tar_md5 && entry_size <= MAX_FULL_MD5_BYTES;

    if verify_md5 {
        let mut trailer_buf = Vec::new();
        let mut hasher = Md5::new();
        let partitions =
            inspect_zip_tar_md5_stream(&mut entry, &mut hasher, &mut trailer_buf, extract)?;
        let expected_md5 = parse_odin_md5_trailer(&trailer_buf);
        let md5_status = match expected_md5 {
            Some(expected) => {
                let actual = to_lower_hex(&hasher.finalize());
                if actual.eq_ignore_ascii_case(&expected) {
                    Md5Status::Valid { expected, actual }
                } else {
                    Md5Status::Mismatch { expected, actual }
                }
            }
            None => Md5Status::NotPresent,
        };
        Ok((Some(entry_name), md5_status, partitions))
    } else if is_tar_md5 {
        let partitions = inspect_tar_stream(&mut entry, None, extract)?;
        let md5_status = Md5Status::Skipped {
            expected: String::new(),
            reason: format!("nested archive ({entry_size} bytes) exceeds 512 MiB verification limit"),
        };
        Ok((Some(entry_name), md5_status, partitions))
    } else {
        let partitions = inspect_tar_stream(&mut entry, None, extract)?;
        Ok((Some(entry_name), Md5Status::NotPresent, partitions))
    }
}

/// Returns `true` for SamFW `AP_*` or legacy Samsung `*_HOME` archives
/// containing the system partition (excluding `HOME_CSC_*` packages).
fn is_preferred_ap_archive(name: &str) -> bool {
    let base_upper = name
        .rsplit('/')
        .next()
        .unwrap_or(name)
        .to_ascii_uppercase();
    if base_upper.starts_with("HOME_CSC_") {
        return false;
    }
    base_upper.starts_with("AP_") || base_upper.contains("_HOME")
}

/// Streams a `.tar.md5` directly out of a zip entry while simultaneously
/// computing the MD5 digest over the tar payload and isolating the trailer.
fn inspect_zip_tar_md5_stream<R: Read>(
    reader: &mut R,
    hasher: &mut Md5,
    trailer_buf: &mut Vec<u8>,
    extract: Option<&mut ExtractSink<'_>>,
) -> Result<Vec<PartitionInfo>, FirmwareError> {
    let mut first_block = [0u8; 512];
    let n = read_full_or_eof(reader, &mut first_block)?;
    if n == 0 {
        return Ok(Vec::new());
    }
    if n < 512 {
        trailer_buf.extend_from_slice(&first_block[..n]);
        return Ok(Vec::new());
    }

    if is_legacy_odin_tar_header(&first_block) {
        return inspect_legacy_odin_tar(
            &first_block,
            reader,
            Some(hasher),
            Some(trailer_buf),
            extract,
        );
    }

    // Standard ustar/POSIX tar: parse entries while hashing, then separate any
    // trailing zero EOF/padding bytes (part of MD5 payload) from the trailer.
    let mut hash_reader = HashingReader::new((&first_block[..]).chain(reader));
    let partitions = parse_standard_tar_archive(&mut hash_reader, extract)?;

    // Read whatever remains after `tar::Archive` finished. Leading zero bytes
    // are tar padding blocks that belong to the hashed payload; the first
    // non-zero byte starts the Odin MD5 trailer.
    let mut remainder = Vec::new();
    hash_reader.inner.read_to_end(&mut remainder)?;
    if let Some(first_nz) = remainder.iter().position(|&b| b != 0) {
        hash_reader.hasher.update(&remainder[..first_nz]);
        trailer_buf.extend_from_slice(&remainder[first_nz..]);
    } else {
        hash_reader.hasher.update(&remainder);
    }
    *hasher = hash_reader.hasher;
    Ok(partitions)
}

/// Parses a tar stream, automatically handling both standard ustar/GNU tar
/// archives and legacy Samsung Odin minimal tar headers (zeroed checksum).
fn inspect_tar_stream<R: Read>(
    reader: &mut R,
    mut trailer_out: Option<&mut Vec<u8>>,
    extract: Option<&mut ExtractSink<'_>>,
) -> Result<Vec<PartitionInfo>, FirmwareError> {
    let mut first_block = [0u8; 512];
    let n = read_full_or_eof(reader, &mut first_block)?;
    if n == 0 {
        return Ok(Vec::new());
    }
    if n < 512 {
        if let Some(t) = trailer_out.as_deref_mut() {
            t.extend_from_slice(&first_block[..n]);
        }
        return Ok(Vec::new());
    }

    if is_legacy_odin_tar_header(&first_block) {
        return inspect_legacy_odin_tar(&first_block, reader, None, trailer_out, extract);
    }

    let chained = (&first_block[..]).chain(reader);
    parse_standard_tar_archive(chained, extract)
}

fn parse_standard_tar_archive<R: Read>(
    reader: R,
    mut extract: Option<&mut ExtractSink<'_>>,
) -> Result<Vec<PartitionInfo>, FirmwareError> {
    let mut archive = Archive::new(reader);
    let mut partitions = Vec::new();
    let mut probe = vec![0u8; PARTITION_PROBE_BYTES];
    let mut drain_buf = vec![0u8; DRAIN_BUF_SIZE];

    let entries = archive
        .entries()
        .map_err(|e| FirmwareError::InvalidTar(e.to_string()))?;

    for entry_res in entries {
        let mut entry = entry_res.map_err(|e| FirmwareError::InvalidTar(e.to_string()))?;
        let name = entry
            .path()
            .map_err(|e| FirmwareError::InvalidTar(e.to_string()))?
            .to_string_lossy()
            .into_owned();
        let size = entry.size();
        if entry.header().entry_type().is_dir() {
            continue;
        }

        let probed_len = read_up_to(&mut entry, &mut probe)?;
        let info = build_partition_info(name.clone(), size, &probe[..probed_len]);

        if let Some(sink) = extract.as_deref_mut()
            && sink.should_extract(&name)
        {
            let (out_path, mut out_file) = sink.create_file(&name)?;
            out_file.write_all(&probe[..probed_len])?;
            let mut written = probed_len as u64;
            loop {
                let n = entry.read(&mut drain_buf)?;
                if n == 0 {
                    break;
                }
                out_file.write_all(&drain_buf[..n])?;
                written += n as u64;
            }
            out_file.flush()?;
            if written != size {
                return Err(FirmwareError::InvalidTar(format!(
                    "short read extracting '{name}': expected {size} bytes, got {written}"
                )));
            }
            sink.extracted.push(ExtractedPartition {
                name,
                path: out_path,
                size: written,
                kind: info.kind,
            });
        } else {
            drain_with_buf(&mut entry, &mut drain_buf)?;
        }

        partitions.push(info);
    }

    Ok(partitions)
}

/// Returns `true` when a 512-byte block looks like a legacy Samsung Odin tar
/// header (all-zero checksum field, non-empty ASCII name, valid octal size).
fn is_legacy_odin_tar_header(hdr: &[u8; 512]) -> bool {
    if !hdr[148..156].iter().all(|&b| b == 0) {
        return false;
    }
    let name_end = hdr[..100].iter().position(|&b| b == 0).unwrap_or(100);
    if name_end == 0 {
        return false;
    }
    if !hdr[..name_end].iter().all(|&b| (0x20..0x7f).contains(&b)) {
        return false;
    }
    parse_tar_octal(&hdr[124..136]).is_some()
}

/// Streaming parser for legacy Samsung Odin tar archives whose 512-byte headers
/// omit checksums and may omit trailing zero EOF blocks before the MD5 trailer.
fn inspect_legacy_odin_tar<R: Read>(
    first_block: &[u8; 512],
    reader: &mut R,
    mut hasher: Option<&mut Md5>,
    mut trailer_out: Option<&mut Vec<u8>>,
    mut extract: Option<&mut ExtractSink<'_>>,
) -> Result<Vec<PartitionInfo>, FirmwareError> {
    let mut partitions = Vec::new();
    let mut hdr = *first_block;
    let mut have_hdr = true;
    let mut drain_buf = vec![0u8; DRAIN_BUF_SIZE];
    let mut probe = vec![0u8; PARTITION_PROBE_BYTES];

    loop {
        if !have_hdr {
            let n = read_full_or_eof(reader, &mut hdr)?;
            if n == 0 {
                break;
            }
            if n < 512 {
                // Short trailing block after the last entry — treat as MD5 trailer
                // if it parses as one, otherwise hash it as part of the payload.
                if let Some(t) = trailer_out.as_deref_mut() {
                    if looks_like_md5_trailer_start(&hdr[..n]) {
                        t.extend_from_slice(&hdr[..n]);
                        reader.read_to_end(t)?;
                    } else if let Some(h) = hasher.as_deref_mut() {
                        h.update(&hdr[..n]);
                        let mut rest = Vec::new();
                        reader.read_to_end(&mut rest)?;
                        h.update(&rest);
                    }
                } else if let Some(h) = hasher.as_deref_mut() {
                    h.update(&hdr[..n]);
                    let mut rest = Vec::new();
                    reader.read_to_end(&mut rest)?;
                    h.update(&rest);
                }
                break;
            }
        }
        have_hdr = false;

        if hdr.iter().all(|&b| b == 0) {
            // Standard zero EOF block reached.
            if let Some(h) = hasher.as_deref_mut() {
                h.update(hdr);
            }
            let mut rest = Vec::new();
            reader.read_to_end(&mut rest)?;
            if let Some(first_nz) = rest.iter().position(|&b| b != 0) {
                if let Some(h) = hasher.as_deref_mut() {
                    h.update(&rest[..first_nz]);
                }
                if let Some(t) = trailer_out.as_deref_mut() {
                    t.extend_from_slice(&rest[first_nz..]);
                }
            } else if let Some(h) = hasher.as_deref_mut() {
                h.update(&rest);
            }
            break;
        }

        if looks_like_md5_trailer_start(&hdr) {
            if let Some(t) = trailer_out.as_deref_mut() {
                t.extend_from_slice(&hdr);
                reader.read_to_end(t)?;
            }
            break;
        }

        let name_end = hdr[..100].iter().position(|&b| b == 0).unwrap_or(100);
        let name = String::from_utf8_lossy(&hdr[..name_end]).into_owned();
        let size = parse_tar_octal(&hdr[124..136]).ok_or_else(|| {
            FirmwareError::InvalidTar(format!("invalid octal size in header for '{name}'"))
        })?;

        if let Some(h) = hasher.as_deref_mut() {
            h.update(hdr);
        }

        let mut out_target = if let Some(sink) = extract.as_deref()
            && sink.should_extract(&name)
        {
            Some(sink.create_file(&name)?)
        } else {
            None
        };

        let to_probe = (size as usize).min(PARTITION_PROBE_BYTES);
        let probed_len = if to_probe > 0 {
            read_exact_or_err(reader, &mut probe[..to_probe])?;
            if let Some(h) = hasher.as_deref_mut() {
                h.update(&probe[..to_probe]);
            }
            if let Some((_, ref mut out_file)) = out_target {
                out_file.write_all(&probe[..to_probe])?;
            }
            to_probe
        } else {
            0
        };

        let mut remaining = size - probed_len as u64;
        while remaining > 0 {
            let chunk_len = remaining.min(drain_buf.len() as u64) as usize;
            let n = reader.read(&mut drain_buf[..chunk_len])?;
            if n == 0 {
                return Err(FirmwareError::InvalidTar(format!(
                    "unexpected EOF reading entry '{name}'"
                )));
            }
            if let Some(h) = hasher.as_deref_mut() {
                h.update(&drain_buf[..n]);
            }
            if let Some((_, ref mut out_file)) = out_target {
                out_file.write_all(&drain_buf[..n])?;
            }
            remaining -= n as u64;
        }

        let pad = (512 - (size % 512)) % 512;
        if pad > 0 {
            let pad_usize = pad as usize;
            read_exact_or_err(reader, &mut drain_buf[..pad_usize])?;
            if let Some(h) = hasher.as_deref_mut() {
                h.update(&drain_buf[..pad_usize]);
            }
        }

        let info = build_partition_info(name.clone(), size, &probe[..probed_len]);
        if let Some((out_path, mut out_file)) = out_target {
            out_file.flush()?;
            if let Some(sink) = extract.as_deref_mut() {
                sink.extracted.push(ExtractedPartition {
                    name,
                    path: out_path,
                    size,
                    kind: info.kind,
                });
            }
        }
        partitions.push(info);
    }

    Ok(partitions)
}

fn parse_tar_octal(field: &[u8]) -> Option<u64> {
    let trimmed_end = field.iter().position(|&b| b == 0).unwrap_or(field.len());
    let s = std::str::from_utf8(&field[..trimmed_end]).ok()?.trim();
    if s.is_empty() {
        return Some(0);
    }
    u64::from_str_radix(s, 8).ok()
}

fn build_partition_info(name: String, size: u64, head: &[u8]) -> PartitionInfo {
    let kind = classify_partition(&name);
    let boot_img = parse_boot_img_header(head).ok();
    let sparse = parse_sparse_header(head).ok();
    let pit = parse_pit_header(head).ok();
    let magic_hex = to_lower_hex(&head[..head.len().min(8)]);

    PartitionInfo {
        name,
        size,
        kind,
        boot_img,
        sparse,
        pit,
        magic_hex,
    }
}

/// Parses an Odin MD5 trailer in either standard or legacy format.
///
/// Supported formats:
/// - Standard: `<32-hex>  <filename>\n` (or single space)
/// - Legacy: `<32-hex>\0\0<filename>`
pub fn parse_odin_md5_trailer(trailer: &[u8]) -> Option<String> {
    if trailer.len() < 32 {
        return None;
    }
    let hex_bytes = &trailer[..32];
    if !hex_bytes.iter().all(u8::is_ascii_hexdigit) {
        return None;
    }
    let rest = &trailer[32..];
    let valid_sep = rest.is_empty()
        || rest.starts_with(b"  ")
        || rest.starts_with(b" ")
        || rest.starts_with(b"\x00\x00")
        || rest.starts_with(b"\n")
        || rest.starts_with(b"\r\n");
    if !valid_sep {
        return None;
    }
    std::str::from_utf8(hex_bytes)
        .ok()
        .map(str::to_ascii_lowercase)
}

fn looks_like_md5_trailer_start(bytes: &[u8]) -> bool {
    parse_odin_md5_trailer(bytes).is_some()
}

/// Locates the start offset (in file coordinates) and expected MD5 hex string
/// within the trailing window of a `.tar.md5` file.
fn find_md5_trailer_in_tail(tail: &[u8], tail_start: u64) -> Option<(u64, String)> {
    // Only consider offsets aligned to 512 bytes in the file, which eliminates
    // false positives from arbitrary payload bytes.
    let mut i = 0;
    while i + 32 <= tail.len() {
        let abs_offset = tail_start + i as u64;
        if abs_offset.is_multiple_of(512) {
            let candidate = &tail[i..];
            if let Some(hex) = parse_odin_md5_trailer(candidate)
                && trailer_filename_looks_valid(&candidate[32..])
            {
                return Some((abs_offset, hex));
            }
        }
        i += 1;
    }
    None
}

fn trailer_filename_looks_valid(after_hex: &[u8]) -> bool {
    let trimmed = after_hex
        .iter()
        .skip_while(|&&b| b == b' ' || b == 0)
        .copied()
        .collect::<Vec<_>>();
    let end = trimmed
        .iter()
        .position(|&b| b == b'\n' || b == b'\r' || b == 0)
        .unwrap_or(trimmed.len());
    let name = &trimmed[..end];
    !name.is_empty() && name.iter().all(|&b| (0x20..0x7f).contains(&b))
}

/// Classifies a tar member name into a [`PartitionKind`].
pub fn classify_partition(name: &str) -> PartitionKind {
    let base = name
        .rsplit('/')
        .next()
        .unwrap_or(name)
        .to_ascii_lowercase();
    let base = base.strip_suffix(".lz4").unwrap_or(&base);
    let base = base.strip_suffix(".gz").unwrap_or(base);

    if base.ends_with(".pit") {
        PartitionKind::Pit
    } else if matches!(
        base,
        "aboot.mbn"
            | "sbl1.mbn"
            | "sbl2.mbn"
            | "sbl3.mbn"
            | "sbl.bin"
            | "sboot.bin"
            | "boot.bin"
            | "rpm.mbn"
            | "sdi.mbn"
            | "xbl.elf"
            | "xbl_config.elf"
            | "abl.elf"
            | "hyp.mbn"
            | "devcfg.mbn"
            | "apdp.mbn"
            | "msadp.mbn"
            | "lksecapp.mbn"
            | "cmnlib.mbn"
            | "cmnlib64.mbn"
            | "keymaster.mbn"
            | "storsec.mbn"
            | "dbl.mbn"
            | "osbl.mbn"
            | "pbl.mbn"
            | "emmc_appsboot.mbn"
    ) || base.starts_with("sbl")
        || base.starts_with("sboot")
        || base.starts_with("aboot")
        || base.starts_with("xbl")
        || base.starts_with("u-boot")
        || base.starts_with("bootloader")
    {
        PartitionKind::Bootloader
    } else if matches!(
        base,
        "tz.mbn" | "tzar.mbn" | "tzsw.img" | "tz.img" | "ldfw.img" | "el2.bin" | "keystorage.bin"
    ) || base.starts_with("tz.")
        || base.starts_with("tz_")
    {
        PartitionKind::TrustZone
    } else if matches!(
        base,
        "boot.img" | "zimage" | "kernel.img" | "kernel" | "init_boot.img" | "vendor_boot.img" | "dtbo.img"
    ) {
        PartitionKind::Kernel
    } else if matches!(base, "recovery.img" | "recovery") {
        PartitionKind::Recovery
    } else if matches!(
        base,
        "system.img"
            | "system.img.ext4"
            | "system.rfs"
            | "super.img"
            | "vendor.img"
            | "product.img"
            | "odm.img"
            | "factoryfs.img"
            | "factoryfs.rfs"
    ) || base.starts_with("system.")
        || base.starts_with("super.")
    {
        PartitionKind::System
    } else if matches!(
        base,
        "cache.img"
            | "cache.img.ext4"
            | "cache.rfs"
            | "hidden.img"
            | "hidden.img.ext4"
            | "optics.img"
            | "prism.img"
            | "omr.img"
            | "csc.img"
            | "csc.rfs"
            | "csc.img.ext4"
    ) || base.starts_with("cache.")
        || base.starts_with("hidden.")
        || base.starts_with("csc.")
    {
        PartitionKind::Cache
    } else if matches!(
        base,
        "modem.bin"
            | "non-hlos.bin"
            | "bcmcp.img"
            | "cp.bin"
            | "radio.img"
            | "amss.mbn"
            | "dsp.mbn"
            | "modemst1.bin"
            | "modemst2.bin"
            | "apnhlos.bin"
            | "lte.bin"
    ) || base.starts_with("modem")
        || base.starts_with("non-hlos")
        || base.starts_with("bcmcp")
    {
        PartitionKind::Modem
    } else {
        PartitionKind::Other
    }
}

/// Inferred Samsung device and build metadata parsed from archive filenames.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct InferredMetadata {
    pub model_code: Option<String>,
    pub model_name: Option<String>,
    pub csc: Option<String>,
    pub odin_slot: Option<String>,
    pub architecture: Option<String>,
    pub build_id: Option<String>,
}

/// Infers Samsung model, CSC, Odin slot, build ID, and CPU architecture from
/// an outer archive filename and optional nested tar filename.
pub fn infer_metadata(file_name: &str, nested_name: Option<&str>) -> InferredMetadata {
    let outer_stem = strip_firmware_ext(file_name);
    let inner_stem = nested_name.map(strip_firmware_ext);

    let odin_slot = infer_odin_slot(outer_stem)
        .or_else(|| inner_stem.and_then(infer_odin_slot))
        .map(str::to_string);

    let build_id = extract_build_id(outer_stem)
        .or_else(|| inner_stem.and_then(extract_build_id));

    let model_code = extract_explicit_model_code(outer_stem)
        .or_else(|| inner_stem.and_then(extract_explicit_model_code))
        .or_else(|| build_id.as_deref().and_then(model_code_from_build_id));

    let (model_name, architecture) = model_code
        .as_deref()
        .and_then(lookup_model_info)
        .map(|(name, arch)| (Some(name.to_string()), Some(arch.to_string())))
        .unwrap_or((None, None));

    let csc = extract_csc(outer_stem, model_code.as_deref())
        .or_else(|| inner_stem.and_then(|s| extract_csc(s, model_code.as_deref())));

    InferredMetadata {
        model_code,
        model_name,
        csc,
        odin_slot,
        architecture,
        build_id,
    }
}

fn strip_firmware_ext(name: &str) -> &str {
    let base = name.rsplit('/').next().unwrap_or(name);
    let lower = base.to_ascii_lowercase();
    if lower.ends_with(".tar.md5") {
        &base[..base.len() - 8]
    } else if lower.ends_with(".tar") || lower.ends_with(".zip") {
        &base[..base.len() - 4]
    } else {
        base
    }
}

fn infer_odin_slot(stem: &str) -> Option<&'static str> {
    let upper = stem.to_ascii_uppercase();
    if upper.starts_with("BL_") {
        Some("BL")
    } else if upper.starts_with("AP_") || upper.starts_with("PDA_") {
        Some("AP")
    } else if upper.starts_with("CP_") || upper.starts_with("PHONE_") || upper.starts_with("MODEM_") {
        Some("CP")
    } else if upper.starts_with("HOME_CSC_") || upper.ends_with("_HOME") || upper.contains("_HOME_") {
        Some("HOME")
    } else if upper.starts_with("CSC_") {
        Some("CSC")
    } else {
        None
    }
}

fn extract_explicit_model_code(stem: &str) -> Option<String> {
    const PREFIXES: &[&str] = &["GT-", "SM-", "SHV-", "SGH-", "SCH-", "SPH-", "SC-"];
    let upper = stem.to_ascii_uppercase();
    for token in upper.split(['_', ' ']) {
        if PREFIXES.iter().any(|p| token.starts_with(p)) && token.len() >= 6 {
            return Some(token.to_string());
        }
    }
    None
}

fn extract_build_id(stem: &str) -> Option<String> {
    let upper = stem.to_ascii_uppercase();
    for token in upper.split(['_', ' ']) {
        if token.len() >= 8
            && !token.starts_with("GT-")
            && !token.starts_with("SM-")
            && !token.starts_with("HOME")
            && !token.starts_with("MULTI")
            && token.chars().all(|c| c.is_ascii_alphanumeric())
            && token.chars().any(|c| c.is_ascii_digit())
            && token.chars().any(|c| c.is_ascii_alphabetic())
        {
            return Some(token.to_string());
        }
    }
    None
}

fn model_code_from_build_id(build_id: &str) -> Option<String> {
    const KNOWN_PREFIXES: &[(&str, &str)] = &[
        ("I9301I", "GT-I9301I"),
        ("I9300", "GT-I9300"),
        ("I9305", "GT-I9305"),
        ("I9500", "GT-I9500"),
        ("I9505", "GT-I9505"),
        ("I9100", "GT-I9100"),
        ("I9000", "GT-I9000"),
        ("S5360", "GT-S5360"),
        ("N7000", "GT-N7000"),
        ("N7100", "GT-N7100"),
        ("N9005", "SM-N9005"),
        ("N910F", "SM-N910F"),
        ("N920C", "SM-N920C"),
        ("G900F", "SM-G900F"),
        ("G920F", "SM-G920F"),
        ("G925F", "SM-G925F"),
        ("G930F", "SM-G930F"),
        ("G935F", "SM-G935F"),
        ("G950F", "SM-G950F"),
        ("G960F", "SM-G960F"),
        ("G970F", "SM-G970F"),
        ("G973F", "SM-G973F"),
        ("G980F", "SM-G980F"),
        ("G991B", "SM-G991B"),
        ("S901B", "SM-S901B"),
        ("S911B", "SM-S911B"),
        ("S921B", "SM-S921B"),
    ];
    for &(prefix, code) in KNOWN_PREFIXES {
        if build_id.starts_with(prefix) {
            return Some(code.to_string());
        }
    }
    None
}

fn lookup_model_info(model_code: &str) -> Option<(&'static str, &'static str)> {
    match model_code {
        "GT-I9301I" => Some(("Galaxy S3 Neo", "ARMv7")),
        "GT-S5360" => Some(("Galaxy Y", "ARMv6")),
        "GT-I9300" => Some(("Galaxy S III", "ARMv7")),
        "GT-I9305" => Some(("Galaxy S III LTE", "ARMv7")),
        "GT-I9500" => Some(("Galaxy S4", "ARMv7")),
        "GT-I9505" => Some(("Galaxy S4 LTE", "ARMv7")),
        "GT-I9100" => Some(("Galaxy S II", "ARMv7")),
        "GT-I9000" => Some(("Galaxy S", "ARMv7")),
        "GT-N7000" => Some(("Galaxy Note", "ARMv7")),
        "GT-N7100" => Some(("Galaxy Note II", "ARMv7")),
        "SM-N9005" => Some(("Galaxy Note 3", "ARMv7")),
        "SM-N910F" => Some(("Galaxy Note 4", "ARMv7")),
        "SM-N920C" => Some(("Galaxy Note 5", "ARM64")),
        "SM-G900F" => Some(("Galaxy S5", "ARMv7")),
        "SM-G920F" => Some(("Galaxy S6", "ARM64")),
        "SM-G925F" => Some(("Galaxy S6 Edge", "ARM64")),
        "SM-G930F" => Some(("Galaxy S7", "ARM64")),
        "SM-G935F" => Some(("Galaxy S7 Edge", "ARM64")),
        "SM-G950F" => Some(("Galaxy S8", "ARM64")),
        "SM-G960F" => Some(("Galaxy S9", "ARM64")),
        "SM-G970F" => Some(("Galaxy S10e", "ARM64")),
        "SM-G973F" => Some(("Galaxy S10", "ARM64")),
        "SM-G980F" => Some(("Galaxy S20", "ARM64")),
        "SM-G991B" => Some(("Galaxy S21", "ARM64")),
        "SM-S901B" => Some(("Galaxy S22", "ARM64")),
        "SM-S911B" => Some(("Galaxy S23", "ARM64")),
        "SM-S921B" => Some(("Galaxy S24", "ARM64")),
        _ => None,
    }
}

fn extract_csc(stem: &str, model_code: Option<&str>) -> Option<String> {
    let tokens: Vec<String> = stem
        .to_ascii_uppercase()
        .split(['_', ' '])
        .map(str::to_string)
        .collect();

    // Direct 3-letter CSC code token (e.g. GT-S5360_XME_S5360DXMJ1 or CSC_OMC_OXM_...).
    for (i, tok) in tokens.iter().enumerate() {
        if tok.len() == 3
            && tok.chars().all(|c| c.is_ascii_alphabetic())
            && !matches!(tok.as_str(), "PDA" | "CSC" | "OMC" | "REV" | "TAR" | "MD5" | "ZIP")
        {
            // Prefer tokens right after model/CSC/OMC markers.
            let prev = i.checked_sub(1).and_then(|idx| tokens.get(idx)).map(String::as_str);
            if prev.is_some_and(|p| p.contains('-') || p == "CSC" || p == "OMC") {
                return Some(tok.clone());
            }
        }
    }

    // Fallback: extract embedded 3-letter CSC from the second segment of an old
    // Samsung multi-segment tar name like S5360DXMJ1_S5360OLBMJ1_S5360DXMI1_HOME.
    if let Some(code) = model_code {
        let short = code.split_once('-').map_or(code, |(_, rest)| rest);
        if tokens.len() >= 2
            && tokens[0].starts_with(short)
            && tokens[1].starts_with(short)
            && tokens[1].len() >= short.len() + 3
        {
            let candidate = &tokens[1][short.len()..short.len() + 3];
            if candidate.chars().all(|c| c.is_ascii_alphabetic()) {
                return Some(candidate.to_string());
            }
        }
    }

    None
}

fn read_up_to<R: Read>(reader: &mut R, buf: &mut [u8]) -> io::Result<usize> {
    let mut total = 0;
    while total < buf.len() {
        let n = reader.read(&mut buf[total..])?;
        if n == 0 {
            break;
        }
        total += n;
    }
    Ok(total)
}

fn read_full_or_eof<R: Read>(reader: &mut R, buf: &mut [u8]) -> io::Result<usize> {
    read_up_to(reader, buf)
}

fn read_exact_or_err<R: Read>(reader: &mut R, buf: &mut [u8]) -> Result<(), FirmwareError> {
    reader
        .read_exact(buf)
        .map_err(|e| FirmwareError::InvalidTar(format!("unexpected EOF: {e}")))
}

fn drain_with_buf<R: Read>(reader: &mut R, buf: &mut [u8]) -> io::Result<()> {
    loop {
        if reader.read(buf)? == 0 {
            break;
        }
    }
    Ok(())
}

fn drain_to_eof<R: Read>(reader: &mut R) -> io::Result<()> {
    let mut buf = vec![0u8; DRAIN_BUF_SIZE];
    drain_with_buf(reader, &mut buf)
}

fn to_lower_hex(bytes: &[u8]) -> String {
    let mut out = String::with_capacity(bytes.len() * 2);
    for &b in bytes {
        use std::fmt::Write;
        let _ = write!(&mut out, "{b:02x}");
    }
    out
}
