//! Pure-Rust ADB TCP protocol client for `framebuffer:` capture and shell queries.

use std::io::{Read, Write};
use std::net::{SocketAddr, TcpStream};
use std::path::PathBuf;
use std::process::{Command, Stdio};
use std::thread;
use std::time::{Duration, Instant};

use crate::android::{bundled_runtime_roots, system_android_sdk_roots};
use crate::framebuffer::Framebuffer;
use crate::qemu::{EmuError, configure_hidden_command};

/// Default loopback address for the local ADB daemon server.
pub const ADB_SERVER_ADDR: &str = "127.0.0.1:5037";
const ADB_TIMEOUT: Duration = Duration::from_secs(4);
const MAX_FRAMEBUFFER_BYTES: usize = 64 * 1024 * 1024;

/// Decoded ADB `framebuffer:` wire header supporting both protocol v1 and v2.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FbHeader {
    pub version: u32,
    pub bpp: u32,
    pub color_space: u32,
    pub size: u32,
    pub width: u32,
    pub height: u32,
    pub red_offset: u32,
    pub red_length: u32,
    pub blue_offset: u32,
    pub blue_length: u32,
    pub green_offset: u32,
    pub green_length: u32,
    pub alpha_offset: u32,
    pub alpha_length: u32,
}

/// Ensures the local ADB server is listening on `127.0.0.1:5037`, starting it if needed.
pub fn ensure_adb_server() -> Result<(), EmuError> {
    let addr: SocketAddr = ADB_SERVER_ADDR
        .parse()
        .map_err(|e| EmuError::AndroidError(format!("invalid ADB server addr: {e}")))?;

    if TcpStream::connect_timeout(&addr, Duration::from_millis(300)).is_ok() {
        return Ok(());
    }

    let adb_bin = find_adb_binary();
    let mut cmd = Command::new(&adb_bin);
    configure_hidden_command(&mut cmd);
    let status = cmd
        .arg("start-server")
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .map_err(|e| EmuError::AndroidError(format!("failed to run `{}`: {e}", adb_bin.display())))?;

    if !status.success() {
        return Err(EmuError::AndroidError(format!(
            "`{} start-server` exited with status {status}",
            adb_bin.display()
        )));
    }

    let deadline = Instant::now() + Duration::from_secs(3);
    while Instant::now() < deadline {
        if TcpStream::connect_timeout(&addr, Duration::from_millis(250)).is_ok() {
            return Ok(());
        }
        thread::sleep(Duration::from_millis(100));
    }

    Err(EmuError::ConnectionTimeout {
        service: "adb",
        port: 5037,
    })
}

pub(crate) fn adb_binary_name() -> &'static str {
    if cfg!(target_os = "windows") {
        "adb.exe"
    } else {
        "adb"
    }
}

fn find_adb_binary_in(roots: &[PathBuf], extra_bins: &[PathBuf]) -> PathBuf {
    let adb_name = adb_binary_name();
    for root in roots {
        let candidate = root.join("platform-tools").join(adb_name);
        if candidate.is_file() {
            return candidate;
        }
    }
    for candidate in extra_bins {
        if candidate.is_file() {
            return candidate.clone();
        }
    }
    PathBuf::from(adb_name)
}

/// Locates an `adb` binary from bundled `<exe_dir>/runtime/` first, then
/// `ANDROID_SDK_ROOT`/`ANDROID_HOME`, standard OS SDK locations, `/usr/bin/adb`, or `PATH`.
pub fn find_adb_binary() -> PathBuf {
    let mut roots = bundled_runtime_roots();
    for root in system_android_sdk_roots() {
        if !roots.contains(&root) {
            roots.push(root);
        }
    }
    #[cfg(not(target_os = "windows"))]
    let extra_bins = [PathBuf::from("/usr/bin/adb")];
    #[cfg(target_os = "windows")]
    let extra_bins: [PathBuf; 0] = [];
    find_adb_binary_in(&roots, &extra_bins)
}

/// Executes a shell command on `serial` using pure-Rust ADB TCP framing.
pub fn adb_shell(serial: &str, cmd: &str, timeout: Duration) -> Result<String, EmuError> {
    let mut stream = connect_transport(serial, timeout)?;
    let req = format!("shell:{cmd}");
    send_adb_request(&mut stream, &req)?;
    read_adb_status(&mut stream)?;

    let mut out = Vec::new();
    stream.read_to_end(&mut out).map_err(|e| {
        EmuError::AndroidError(format!("failed reading shell output from {serial}: {e}"))
    })?;
    Ok(String::from_utf8_lossy(&out).into_owned())
}

/// Captures a single RGBA8 [`Framebuffer`] from `serial` via the ADB `framebuffer:` service.
///
/// Opens a fresh TCP connection to `127.0.0.1:5037` per frame to avoid the single-byte
/// continuation quirk present on older `adbd` versions (e.g., Gingerbread API 10).
pub fn fetch_framebuffer(serial: &str) -> Result<Framebuffer, EmuError> {
    let mut stream = connect_transport(serial, ADB_TIMEOUT)?;
    send_adb_request(&mut stream, "framebuffer:")?;
    read_adb_status(&mut stream)?;

    let mut ver_buf = [0u8; 4];
    stream.read_exact(&mut ver_buf).map_err(|e| {
        EmuError::AndroidError(format!("failed reading framebuffer header version: {e}"))
    })?;
    let version = u32::from_le_bytes(ver_buf);

    let rest_len = match version {
        1 => 12 * 4,
        2 => 13 * 4,
        other => {
            return Err(EmuError::AndroidError(format!(
                "unsupported ADB framebuffer protocol version: {other}"
            )));
        }
    };

    let mut rest = vec![0u8; rest_len];
    stream.read_exact(&mut rest).map_err(|e| {
        EmuError::AndroidError(format!("failed reading framebuffer v{version} header: {e}"))
    })?;

    let header = parse_fb_header(version, &rest)?;
    let size = header.size as usize;
    if size == 0 || size > MAX_FRAMEBUFFER_BYTES {
        return Err(EmuError::AndroidError(format!(
            "invalid framebuffer payload size: {size} bytes"
        )));
    }

    let mut raw = vec![0u8; size];
    stream.read_exact(&mut raw).map_err(|e| {
        EmuError::AndroidError(format!("failed reading framebuffer pixels ({size} B): {e}"))
    })?;

    decode_fb_pixels(&header, &raw)
}

/// Parses the remainder of an ADB `framebuffer:` v1 or v2 header after the `version` field.
///
/// Note the AOSP wire order puts **blue before green**:
/// `bpp, [color_space,] size, width, height, red_off, red_len, blue_off, blue_len, green_off, green_len, alpha_off, alpha_len`.
pub fn parse_fb_header(version: u32, rest: &[u8]) -> Result<FbHeader, EmuError> {
    let read_u32 = |idx: usize| -> Result<u32, EmuError> {
        let start = idx * 4;
        let slice = rest.get(start..start + 4).ok_or_else(|| {
            EmuError::AndroidError(format!(
                "truncated ADB framebuffer v{version} header at field {idx}"
            ))
        })?;
        Ok(u32::from_le_bytes([slice[0], slice[1], slice[2], slice[3]]))
    };

    let (bpp, color_space, off) = match version {
        1 => {
            if rest.len() < 12 * 4 {
                return Err(EmuError::AndroidError(format!(
                    "ADB framebuffer v1 header too short: {} bytes",
                    rest.len()
                )));
            }
            (read_u32(0)?, 0, 1)
        }
        2 => {
            if rest.len() < 13 * 4 {
                return Err(EmuError::AndroidError(format!(
                    "ADB framebuffer v2 header too short: {} bytes",
                    rest.len()
                )));
            }
            (read_u32(0)?, read_u32(1)?, 2)
        }
        other => {
            return Err(EmuError::AndroidError(format!(
                "unsupported ADB framebuffer protocol version: {other}"
            )));
        }
    };

    let size = read_u32(off)?;
    let width = read_u32(off + 1)?;
    let height = read_u32(off + 2)?;
    let red_offset = read_u32(off + 3)?;
    let red_length = read_u32(off + 4)?;
    let blue_offset = read_u32(off + 5)?;
    let blue_length = read_u32(off + 6)?;
    let green_offset = read_u32(off + 7)?;
    let green_length = read_u32(off + 8)?;
    let alpha_offset = read_u32(off + 9)?;
    let alpha_length = read_u32(off + 10)?;

    if width == 0 || height == 0 {
        return Err(EmuError::AndroidError(format!(
            "invalid framebuffer dimensions: {width}x{height}"
        )));
    }

    Ok(FbHeader {
        version,
        bpp,
        color_space,
        size,
        width,
        height,
        red_offset,
        red_length,
        blue_offset,
        blue_length,
        green_offset,
        green_length,
        alpha_offset,
        alpha_length,
    })
}

/// Converts raw ADB framebuffer bytes into an opaque RGBA8 [`Framebuffer`] using exact header bitfields.
pub fn decode_fb_pixels(header: &FbHeader, raw: &[u8]) -> Result<Framebuffer, EmuError> {
    let bytes_per_px = match header.bpp {
        16 => 2usize,
        24 => 3usize,
        32 => 4usize,
        other => {
            return Err(EmuError::AndroidError(format!(
                "unsupported framebuffer bit depth: {other} bpp"
            )));
        }
    };

    let w = header.width as usize;
    let h = header.height as usize;
    let tight_row = w.saturating_mul(bytes_per_px);
    let min_bytes = tight_row.saturating_mul(h);
    if raw.len() < min_bytes {
        return Err(EmuError::AndroidError(format!(
            "framebuffer pixel buffer too short: got {} bytes, need at least {min_bytes}",
            raw.len()
        )));
    }

    // Handle padded scanlines if present.
    let row_stride = if h > 0 && raw.len() > min_bytes && raw.len().is_multiple_of(h) {
        let candidate = raw.len() / h;
        if candidate >= tight_row {
            candidate
        } else {
            tight_row
        }
    } else {
        tight_row
    };

    let mut fb = Framebuffer::new(header.width, header.height);

    // Default bitfield masks if a quirky header leaves lengths zeroed.
    let (r_off, r_len, g_off, g_len, b_off, b_len) = if header.red_length == 0
        && header.green_length == 0
        && header.blue_length == 0
    {
        match header.bpp {
            16 => (11, 5, 5, 6, 0, 5),
            _ => (0, 8, 8, 8, 16, 8),
        }
    } else {
        (
            header.red_offset,
            header.red_length,
            header.green_offset,
            header.green_length,
            header.blue_offset,
            header.blue_length,
        )
    };

    for y in 0..h {
        let row_start = y * row_stride;
        let dst_row = y * w * 4;
        for x in 0..w {
            let src_idx = row_start + x * bytes_per_px;
            let pixel = match bytes_per_px {
                2 => u16::from_le_bytes([raw[src_idx], raw[src_idx + 1]]) as u32,
                3 => {
                    (raw[src_idx] as u32)
                        | ((raw[src_idx + 1] as u32) << 8)
                        | ((raw[src_idx + 2] as u32) << 16)
                }
                4 => u32::from_le_bytes([
                    raw[src_idx],
                    raw[src_idx + 1],
                    raw[src_idx + 2],
                    raw[src_idx + 3],
                ]),
                _ => unreachable!(),
            };

            let r = extract_channel(pixel, r_off, r_len);
            let g = extract_channel(pixel, g_off, g_len);
            let b = extract_channel(pixel, b_off, b_len);

            let dst_idx = dst_row + x * 4;
            fb.pixels[dst_idx] = r;
            fb.pixels[dst_idx + 1] = g;
            fb.pixels[dst_idx + 2] = b;
            fb.pixels[dst_idx + 3] = 255;
        }
    }

    Ok(fb)
}

#[inline]
fn extract_channel(pixel: u32, offset: u32, length: u32) -> u8 {
    if length == 0 || offset >= 32 {
        return 0;
    }
    let clamped_len = length.min(32 - offset);
    let mask = if clamped_len == 32 {
        u32::MAX
    } else {
        (1u32 << clamped_len) - 1
    };
    let val = (pixel >> offset) & mask;
    if clamped_len == 8 {
        val as u8
    } else if clamped_len < 8 {
        (((val * 255) + (mask / 2)) / mask) as u8
    } else {
        (val >> (clamped_len - 8)) as u8
    }
}

fn connect_transport(serial: &str, timeout: Duration) -> Result<TcpStream, EmuError> {
    let addr: SocketAddr = ADB_SERVER_ADDR
        .parse()
        .map_err(|e| EmuError::AndroidError(format!("invalid ADB server addr: {e}")))?;

    let mut stream = TcpStream::connect_timeout(&addr, timeout).map_err(|e| {
        EmuError::AndroidError(format!("failed to connect to ADB server at {addr}: {e}"))
    })?;
    let _ = stream.set_nodelay(true);
    let _ = stream.set_read_timeout(Some(timeout));
    let _ = stream.set_write_timeout(Some(timeout));

    let req = format!("host:transport:{serial}");
    send_adb_request(&mut stream, &req)?;
    read_adb_status(&mut stream)?;
    Ok(stream)
}

fn send_adb_request(stream: &mut TcpStream, payload: &str) -> Result<(), EmuError> {
    let framed = format!("{:04x}{payload}", payload.len());
    stream
        .write_all(framed.as_bytes())
        .map_err(|e| EmuError::AndroidError(format!("ADB write failed: {e}")))
}

fn read_adb_status(stream: &mut TcpStream) -> Result<(), EmuError> {
    let mut status = [0u8; 4];
    stream
        .read_exact(&mut status)
        .map_err(|e| EmuError::AndroidError(format!("ADB status read failed: {e}")))?;
    if &status == b"OKAY" {
        return Ok(());
    }
    if &status == b"FAIL" {
        let mut len_buf = [0u8; 4];
        stream
            .read_exact(&mut len_buf)
            .map_err(|e| EmuError::AndroidError(format!("ADB FAIL length read failed: {e}")))?;
        let len_str = std::str::from_utf8(&len_buf).unwrap_or("0000");
        let len = usize::from_str_radix(len_str, 16).unwrap_or(0).min(4096);
        let mut msg = vec![0u8; len];
        let _ = stream.read_exact(&mut msg);
        return Err(EmuError::AndroidError(format!(
            "ADB error: {}",
            String::from_utf8_lossy(&msg)
        )));
    }
    Err(EmuError::AndroidError(format!(
        "unexpected ADB status prefix: {:?}",
        String::from_utf8_lossy(&status)
    )))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn pack_u32s(fields: &[u32]) -> Vec<u8> {
        let mut out = Vec::with_capacity(fields.len() * 4);
        for f in fields {
            out.extend_from_slice(&f.to_le_bytes());
        }
        out
    }

    #[test]
    fn decode_v1_rgb565_preserves_rgb_channels() {
        // Wire order: bpp, size, width, height, red_off, red_len, blue_off, blue_len, green_off, green_len, alpha_off, alpha_len
        let rest = pack_u32s(&[16, 4 * 2, 4, 1, 11, 5, 0, 5, 5, 6, 0, 0]);
        let header = parse_fb_header(1, &rest).expect("parse v1 rgb565");
        assert_eq!(header.version, 1);
        assert_eq!(header.bpp, 16);
        assert_eq!(header.width, 4);
        assert_eq!(header.height, 1);
        assert_eq!(header.red_offset, 11);
        assert_eq!(header.green_offset, 5);
        assert_eq!(header.blue_offset, 0);

        let mut raw = Vec::new();
        // Pure red (0xF800), pure green (0x07E0), pure blue (0x001F), white (0xFFFF)
        for p in [0xF800u16, 0x07E0u16, 0x001Fu16, 0xFFFFu16] {
            raw.extend_from_slice(&p.to_le_bytes());
        }
        let fb = decode_fb_pixels(&header, &raw).expect("decode rgb565");
        assert_eq!(&fb.pixels[0..4], &[255, 0, 0, 255]);
        assert_eq!(&fb.pixels[4..8], &[0, 255, 0, 255]);
        assert_eq!(&fb.pixels[8..12], &[0, 0, 255, 255]);
        assert_eq!(&fb.pixels[12..16], &[255, 255, 255, 255]);
    }

    #[test]
    fn decode_v1_rgba8888_preserves_channels() {
        let rest = pack_u32s(&[32, 2 * 4, 2, 1, 0, 8, 16, 8, 8, 8, 24, 8]);
        let header = parse_fb_header(1, &rest).expect("parse v1 rgba8888");
        let raw = vec![
            0x11, 0x22, 0x33, 0x80, // R=0x11, G=0x22, B=0x33, A=0x80 (output forced opaque)
            0xAA, 0xBB, 0xCC, 0xFF,
        ];
        let fb = decode_fb_pixels(&header, &raw).expect("decode rgba8888");
        assert_eq!(&fb.pixels[0..4], &[0x11, 0x22, 0x33, 255]);
        assert_eq!(&fb.pixels[4..8], &[0xAA, 0xBB, 0xCC, 255]);
    }

    #[test]
    fn decode_v2_bgra8888_skips_color_space_and_swaps_br() {
        // v2 wire order: bpp, color_space, size, width, height, red_off, red_len, blue_off, blue_len, green_off, green_len, alpha_off, alpha_len
        // BGRA in LE u32: B=0..8, G=8..16, R=16..24, A=24..32
        let rest = pack_u32s(&[32, 1, 2 * 4, 2, 1, 16, 8, 0, 8, 8, 8, 24, 8]);
        let header = parse_fb_header(2, &rest).expect("parse v2 bgra8888");
        assert_eq!(header.version, 2);
        assert_eq!(header.color_space, 1);
        assert_eq!(header.red_offset, 16);
        assert_eq!(header.blue_offset, 0);
        assert_eq!(header.green_offset, 8);

        let raw = vec![
            0x10, 0x20, 0xE0, 0xFF, // B=0x10, G=0x20, R=0xE0 -> RGBA [0xE0, 0x20, 0x10, 255]
            0xFF, 0x00, 0x00, 0x40, // B=0xFF, G=0x00, R=0x00 -> RGBA [0x00, 0x00, 0xFF, 255]
        ];
        let fb = decode_fb_pixels(&header, &raw).expect("decode bgra8888");
        assert_eq!(&fb.pixels[0..4], &[0xE0, 0x20, 0x10, 255]);
        assert_eq!(&fb.pixels[4..8], &[0x00, 0x00, 0xFF, 255]);
    }

    #[test]
    fn decode_v2_handles_row_stride_padding() {
        // 2x2 RGBA8888 with 4-byte padding per row (row stride = 12 bytes, total = 24 bytes).
        let rest = pack_u32s(&[32, 0, 24, 2, 2, 0, 8, 16, 8, 8, 8, 24, 8]);
        let header = parse_fb_header(2, &rest).expect("parse padded v2");
        let raw = vec![
            10, 20, 30, 255, 40, 50, 60, 255, 0xDE, 0xAD, 0xBE, 0xEF, // row 0 + pad
            70, 80, 90, 255, 100, 110, 120, 255, 0xCA, 0xFE, 0xBA, 0xBE, // row 1 + pad
        ];
        let fb = decode_fb_pixels(&header, &raw).expect("decode padded");
        assert_eq!(&fb.pixels[0..4], &[10, 20, 30, 255]);
        assert_eq!(&fb.pixels[4..8], &[40, 50, 60, 255]);
        assert_eq!(&fb.pixels[8..12], &[70, 80, 90, 255]);
        assert_eq!(&fb.pixels[12..16], &[100, 110, 120, 255]);
    }

    #[test]
    fn parse_header_rejects_bad_version_and_truncation() {
        assert!(parse_fb_header(99, &[0; 64]).is_err());
        assert!(parse_fb_header(1, &[0; 16]).is_err());
        assert!(parse_fb_header(2, &[0; 48]).is_err());
    }

    #[test]
    fn find_adb_binary_prefers_bundled_runtime_over_system_paths() {
        let base = std::env::temp_dir().join(format!("wizard-adb-rt-prio-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&base);
        let bundled = base.join("runtime");
        let system = base.join("system-sdk");
        let extra = base.join("usr-bin-adb");
        let adb_name = adb_binary_name();

        let bundled_adb = bundled.join("platform-tools").join(adb_name);
        let system_adb = system.join("platform-tools").join(adb_name);
        for p in [&bundled_adb, &system_adb, &extra] {
            std::fs::create_dir_all(p.parent().unwrap()).unwrap();
            std::fs::write(p, b"stub").unwrap();
        }

        let found = find_adb_binary_in(&[bundled.clone(), system.clone()], std::slice::from_ref(&extra));
        assert_eq!(found, bundled_adb);

        let _ = std::fs::remove_dir_all(&base);
    }
}
