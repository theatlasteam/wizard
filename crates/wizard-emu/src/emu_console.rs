//! Pure-Rust Android Emulator Console TCP client (`127.0.0.1:<console_port>`).

use std::fs;
use std::io::{BufRead, BufReader, Read, Write};
use std::net::{SocketAddr, TcpStream};
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::thread;
use std::time::{Duration, Instant};

use flate2::read::ZlibDecoder;

use crate::framebuffer::Framebuffer;
use crate::qemu::EmuError;

const PNG_SIGNATURE: &[u8; 8] = b"\x89PNG\r\n\x1a\n";

struct ConsoleConn {
    reader: BufReader<TcpStream>,
    writer: TcpStream,
}

/// Thread-safe TCP client for the Android Emulator Console control protocol.
pub struct EmuConsoleClient {
    conn: Mutex<ConsoleConn>,
    port: u16,
}

impl EmuConsoleClient {
    /// Connects to `127.0.0.1:<port>`, drains the greeting banner, and authenticates using
    /// `$HOME/.emulator_console_auth_token` if present.
    pub fn connect(port: u16, timeout: Duration) -> Result<Self, EmuError> {
        let addr: SocketAddr = format!("127.0.0.1:{port}")
            .parse()
            .map_err(|e| EmuError::AndroidError(format!("invalid console address: {e}")))?;

        let deadline = Instant::now() + timeout;
        let stream = loop {
            match TcpStream::connect_timeout(&addr, Duration::from_millis(500)) {
                Ok(s) => break s,
                Err(err) => {
                    if Instant::now() >= deadline {
                        return Err(EmuError::ConnectionTimeout {
                            service: "emulator console",
                            port,
                        });
                    }
                    let _ = err;
                    thread::sleep(Duration::from_millis(100));
                }
            }
        };

        let _ = stream.set_nodelay(true);
        let _ = stream.set_read_timeout(Some(Duration::from_secs(3)));
        let _ = stream.set_write_timeout(Some(Duration::from_secs(3)));

        let reader_stream = stream.try_clone().map_err(EmuError::Io)?;
        let mut conn = ConsoleConn {
            reader: BufReader::new(reader_stream),
            writer: stream,
        };

        // Drain initial banner ending in OK.
        let _banner = read_until_ok(&mut conn.reader)?;

        if let Some(token) = read_auth_token() {
            let cmd = format!("auth {token}\r\n");
            send_and_read_ok(&mut conn, &cmd)?;
        }

        Ok(Self {
            conn: Mutex::new(conn),
            port,
        })
    }

    /// Returns the local TCP console port this client is connected to.
    pub fn port(&self) -> u16 {
        self.port
    }

    /// Sends a touch/pointer event at absolute pixel coordinates (`x`, `y`).
    pub fn send_touch_px(&self, x: i32, y: i32, pressed: bool) -> Result<(), EmuError> {
        let cmd = format_touch_cmd(x, y, pressed);
        let _ = self.send_raw(&cmd)?;
        Ok(())
    }

    /// Sends a Linux `EV_KEY` event followed by `EV_SYN:SYN_REPORT:0`.
    pub fn send_key_event(&self, key_name: &str, down: bool) -> Result<(), EmuError> {
        let cmd = format_key_cmd(key_name, down);
        let _ = self.send_raw(&cmd)?;
        Ok(())
    }

    /// Maps an X11 keysym to an Android Linux key name and sends it if supported.
    ///
    /// Returns `Ok(true)` if mapped and dispatched, or `Ok(false)` if unmapped.
    pub fn send_x11_keysym(&self, keysym: u32, down: bool) -> Result<bool, EmuError> {
        let Some(key_name) = x11_keysym_to_evdev(keysym) else {
            return Ok(false);
        };
        self.send_key_event(key_name, down)?;
        Ok(true)
    }

    /// Captures the live host-GPU-rendered display via `screenrecord screenshot <out_path>`
    /// over the persistent authenticated console socket and returns the raw PNG bytes.
    pub fn screenshot_png(&self, out_path: &Path) -> Result<Vec<u8>, EmuError> {
        let mut conn = self
            .conn
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let cmd = format!("screenrecord screenshot {}\r\n", out_path.display());
        let _ = send_and_read_ok(&mut conn, &cmd)?;
        fs::read(out_path).map_err(|e| {
            EmuError::AndroidError(format!(
                "failed reading console screenshot {}: {e}",
                out_path.display()
            ))
        })
    }

    /// Sends a raw console command (appending `\r\n` if missing) and returns lines prior to `OK`.
    pub fn send_raw(&self, cmd: &str) -> Result<String, EmuError> {
        let mut conn = self
            .conn
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let wire = if cmd.ends_with('\n') {
            cmd.to_string()
        } else {
            format!("{cmd}\r\n")
        };
        send_and_read_ok(&mut conn, &wire)
    }

    /// Simulates an incoming GSM voice call from `number` via `gsm call <number>`.
    pub fn gsm_call(&self, number: &str) -> Result<(), EmuError> {
        let cmd = format_gsm_cmd("call", number)?;
        let _ = self.send_raw(&cmd)?;
        Ok(())
    }

    /// Accepts an active GSM call from `number` via `gsm accept <number>`.
    pub fn gsm_accept(&self, number: &str) -> Result<(), EmuError> {
        let cmd = format_gsm_cmd("accept", number)?;
        let _ = self.send_raw(&cmd)?;
        Ok(())
    }

    /// Cancels or disconnects a GSM call from `number` via `gsm cancel <number>`.
    pub fn gsm_cancel(&self, number: &str) -> Result<(), EmuError> {
        let cmd = format_gsm_cmd("cancel", number)?;
        let _ = self.send_raw(&cmd)?;
        Ok(())
    }

    /// Simulates an incoming SMS message from `sender` via `sms send <sender> <message>`.
    pub fn send_sms(&self, sender: &str, message: &str) -> Result<(), EmuError> {
        let cmd = format_sms_cmd(sender, message)?;
        let _ = self.send_raw(&cmd)?;
        Ok(())
    }

    /// Requests a clean shutdown of the emulator instance via `kill`.
    pub fn kill(&self) -> Result<(), EmuError> {
        let mut conn = self
            .conn
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let _ = conn.writer.write_all(b"kill\r\n");
        let _ = conn.writer.flush();
        let _ = read_until_ok(&mut conn.reader);
        Ok(())
    }
}

/// Decodes an 8-bit non-interlaced PNG (Gray, RGB, GrayAlpha, or RGBA) into an RGBA8 [`Framebuffer`]
/// with opaque alpha (`255`).
pub fn decode_png_to_framebuffer(png_bytes: &[u8]) -> Result<Framebuffer, EmuError> {
    decode_png_impl(png_bytes, false)
}

/// Decodes an 8-bit non-interlaced PNG into an RGBA8 [`Framebuffer`], preserving source alpha
/// for GrayAlpha and RGBA images (opaque white/gray/RGB pixels get alpha `255`).
pub fn decode_png_to_rgba(png_bytes: &[u8]) -> Result<Framebuffer, EmuError> {
    decode_png_impl(png_bytes, true)
}

fn decode_png_impl(png_bytes: &[u8], preserve_alpha: bool) -> Result<Framebuffer, EmuError> {
    if png_bytes.len() < PNG_SIGNATURE.len() || &png_bytes[..8] != PNG_SIGNATURE {
        return Err(EmuError::AndroidError("invalid PNG signature".into()));
    }

    let mut pos = 8usize;
    let mut header: Option<(u32, u32, u8)> = None;
    let mut idat = Vec::new();

    while pos < png_bytes.len() {
        let len_end = pos
            .checked_add(4)
            .ok_or_else(|| EmuError::AndroidError("PNG chunk offset overflow".into()))?;
        let type_end = len_end
            .checked_add(4)
            .ok_or_else(|| EmuError::AndroidError("PNG chunk header overflow".into()))?;
        if type_end > png_bytes.len() {
            return Err(EmuError::AndroidError("truncated PNG chunk header".into()));
        }

        let chunk_len = u32::from_be_bytes([
            png_bytes[pos],
            png_bytes[pos + 1],
            png_bytes[pos + 2],
            png_bytes[pos + 3],
        ]) as usize;
        let chunk_type = &png_bytes[len_end..type_end];

        let data_end = type_end
            .checked_add(chunk_len)
            .ok_or_else(|| EmuError::AndroidError("PNG chunk length overflow".into()))?;
        let next_pos = data_end
            .checked_add(4)
            .ok_or_else(|| EmuError::AndroidError("PNG chunk CRC overflow".into()))?;
        if next_pos > png_bytes.len() {
            return Err(EmuError::AndroidError("truncated PNG chunk data".into()));
        }
        let data = &png_bytes[type_end..data_end];
        pos = next_pos;

        match chunk_type {
            b"IHDR" => {
                if data.len() != 13 {
                    return Err(EmuError::AndroidError(format!(
                        "invalid PNG IHDR length: {}",
                        data.len()
                    )));
                }
                let width = u32::from_be_bytes([data[0], data[1], data[2], data[3]]);
                let height = u32::from_be_bytes([data[4], data[5], data[6], data[7]]);
                let bit_depth = data[8];
                let color_type = data[9];
                let compression = data[10];
                let filter_method = data[11];
                let interlace = data[12];
                if width == 0 || height == 0 {
                    return Err(EmuError::AndroidError("PNG has zero dimension".into()));
                }
                if bit_depth != 8 {
                    return Err(EmuError::AndroidError(format!(
                        "unsupported PNG bit depth: {bit_depth}"
                    )));
                }
                if !matches!(color_type, 0 | 2 | 4 | 6) {
                    return Err(EmuError::AndroidError(format!(
                        "unsupported PNG color type: {color_type}"
                    )));
                }
                if compression != 0 || filter_method != 0 || interlace != 0 {
                    return Err(EmuError::AndroidError(format!(
                        "unsupported PNG encoding params: comp={compression} filter={filter_method} interlace={interlace}"
                    )));
                }
                header = Some((width, height, color_type));
            }
            b"IDAT" => idat.extend_from_slice(data),
            b"IEND" => break,
            _ => {}
        }
    }

    let (width, height, color_type) =
        header.ok_or_else(|| EmuError::AndroidError("PNG missing IHDR chunk".into()))?;
    if idat.is_empty() {
        return Err(EmuError::AndroidError("PNG missing IDAT chunk".into()));
    }

    let bpp = match color_type {
        0 => 1usize,
        2 => 3usize,
        4 => 2usize,
        6 => 4usize,
        _ => unreachable!(),
    };
    let w = width as usize;
    let h = height as usize;
    let stride = w
        .checked_mul(bpp)
        .ok_or_else(|| EmuError::AndroidError("PNG stride overflow".into()))?;
    let row_bytes = stride
        .checked_add(1)
        .ok_or_else(|| EmuError::AndroidError("PNG row size overflow".into()))?;
    let expected_raw = row_bytes
        .checked_mul(h)
        .ok_or_else(|| EmuError::AndroidError("PNG image size overflow".into()))?;

    let mut raw = Vec::with_capacity(expected_raw);
    let mut decoder = ZlibDecoder::new(idat.as_slice());
    decoder
        .read_to_end(&mut raw)
        .map_err(|e| EmuError::AndroidError(format!("PNG zlib inflate failed: {e}")))?;
    if raw.len() != expected_raw {
        return Err(EmuError::AndroidError(format!(
            "PNG inflated size mismatch: got {}, expected {expected_raw}",
            raw.len()
        )));
    }

    let mut prev_row = vec![0u8; stride];
    let mut curr_row = vec![0u8; stride];
    let mut pixels = Vec::with_capacity(
        w.checked_mul(h)
            .and_then(|n| n.checked_mul(4))
            .ok_or_else(|| EmuError::AndroidError("PNG RGBA buffer overflow".into()))?,
    );

    for y in 0..h {
        let row_start = y * row_bytes;
        let filter = raw[row_start];
        let src = &raw[row_start + 1..row_start + row_bytes];
        match filter {
            0 => curr_row.copy_from_slice(src),
            1 => {
                for i in 0..stride {
                    let a = if i >= bpp { curr_row[i - bpp] } else { 0 };
                    curr_row[i] = src[i].wrapping_add(a);
                }
            }
            2 => {
                for i in 0..stride {
                    curr_row[i] = src[i].wrapping_add(prev_row[i]);
                }
            }
            3 => {
                for i in 0..stride {
                    let a = if i >= bpp { curr_row[i - bpp] } else { 0 };
                    let b = prev_row[i];
                    curr_row[i] = src[i].wrapping_add(((a as u16 + b as u16) >> 1) as u8);
                }
            }
            4 => {
                for i in 0..stride {
                    let a = if i >= bpp { curr_row[i - bpp] } else { 0 };
                    let b = prev_row[i];
                    let c = if i >= bpp { prev_row[i - bpp] } else { 0 };
                    curr_row[i] = src[i].wrapping_add(paeth_predictor(a, b, c));
                }
            }
            other => {
                return Err(EmuError::AndroidError(format!(
                    "unsupported PNG scanline filter type: {other}"
                )));
            }
        }

        match color_type {
            0 => {
                for &g in &curr_row {
                    pixels.extend_from_slice(&[g, g, g, 255]);
                }
            }
            2 => {
                for px in curr_row.as_chunks::<3>().0 {
                    pixels.extend_from_slice(&[px[0], px[1], px[2], 255]);
                }
            }
            4 => {
                for px in curr_row.as_chunks::<2>().0 {
                    let g = px[0];
                    let a = if preserve_alpha { px[1] } else { 255 };
                    pixels.extend_from_slice(&[g, g, g, a]);
                }
            }
            6 => {
                for px in curr_row.as_chunks::<4>().0 {
                    let a = if preserve_alpha { px[3] } else { 255 };
                    pixels.extend_from_slice(&[px[0], px[1], px[2], a]);
                }
            }
            _ => unreachable!(),
        }
        std::mem::swap(&mut prev_row, &mut curr_row);
    }

    Ok(Framebuffer {
        width,
        height,
        pixels,
    })
}

fn paeth_predictor(a: u8, b: u8, c: u8) -> u8 {
    let a = a as i32;
    let b = b as i32;
    let c = c as i32;
    let p = a + b - c;
    let pa = (p - a).abs();
    let pb = (p - b).abs();
    let pc = (p - c).abs();
    if pa <= pb && pa <= pc {
        a as u8
    } else if pb <= pc {
        b as u8
    } else {
        c as u8
    }
}

/// Formats an emulator console mouse/touch command.
pub fn format_touch_cmd(x: i32, y: i32, pressed: bool) -> String {
    format!("event mouse {x} {y} 0 {}\r\n", i32::from(pressed))
}

/// Formats an emulator console `EV_KEY` + `EV_SYN` command.
///
/// Android Emulator Console expects numeric code `0` (`SYN_REPORT`) rather than the symbolic
/// name `SYN_REPORT`, which otherwise fails with `KO: invalid event code in 'EV_SYN:SYN_REPORT:0'`.
pub fn format_key_cmd(key_name: &str, down: bool) -> String {
    format!(
        "event send EV_KEY:{key_name}:{} EV_SYN:0:0\r\n",
        i32::from(down)
    )
}

/// Strips CR/LF and all whitespace from a console phone number token to prevent command injection.
fn sanitize_phone_token(raw: &str, field: &str) -> Result<String, EmuError> {
    let clean: String = raw
        .chars()
        .filter(|&c| c != '\r' && c != '\n' && !c.is_whitespace())
        .collect();
    if clean.is_empty() {
        return Err(EmuError::AndroidError(format!(
            "telephony {field} cannot be empty"
        )));
    }
    Ok(clean)
}

/// Strips CR/LF from an SMS body and rejects empty messages to prevent command injection.
fn sanitize_sms_body(raw: &str) -> Result<String, EmuError> {
    let clean: String = raw
        .chars()
        .filter(|&c| c != '\r' && c != '\n')
        .collect();
    let trimmed = clean.trim();
    if trimmed.is_empty() {
        return Err(EmuError::AndroidError(
            "telephony SMS message cannot be empty".into(),
        ));
    }
    Ok(trimmed.to_string())
}

/// Formats an emulator console `gsm <action> <number>` command with injection sanitization.
pub fn format_gsm_cmd(action: &str, number: &str) -> Result<String, EmuError> {
    let clean_num = sanitize_phone_token(number, "number")?;
    Ok(format!("gsm {action} {clean_num}\r\n"))
}

/// Formats an emulator console `sms send <sender> <message>` command with injection sanitization.
pub fn format_sms_cmd(sender: &str, message: &str) -> Result<String, EmuError> {
    let clean_sender = sanitize_phone_token(sender, "sender")?;
    let clean_msg = sanitize_sms_body(message)?;
    Ok(format!("sms send {clean_sender} {clean_msg}\r\n"))
}

/// Maps common X11 keysyms to Linux evdev key names accepted by the Android emulator console.
pub fn x11_keysym_to_evdev(keysym: u32) -> Option<&'static str> {
    match keysym {
        0xff50 => Some("KEY_HOME"),
        0xff1b => Some("KEY_BACK"),
        0xff67 => Some("KEY_MENU"),
        0xff54 => Some("KEY_VOLUMEDOWN"),
        0xff52 => Some("KEY_VOLUMEUP"),
        0x1008ff2a => Some("KEY_POWER"),
        _ => None,
    }
}

fn read_auth_token() -> Option<String> {
    let mut candidates = Vec::new();
    if let Some(home) = std::env::var_os("HOME") {
        candidates.push(PathBuf::from(home).join(".emulator_console_auth_token"));
    }
    let fallback = PathBuf::from("/home/atlas/.emulator_console_auth_token");
    if !candidates.contains(&fallback) {
        candidates.push(fallback);
    }

    for path in candidates {
        if let Ok(content) = fs::read_to_string(path) {
            let trimmed = content.trim();
            if !trimmed.is_empty() {
                return Some(trimmed.to_string());
            }
        }
    }
    None
}

fn send_and_read_ok(conn: &mut ConsoleConn, cmd: &str) -> Result<String, EmuError> {
    conn.writer
        .write_all(cmd.as_bytes())
        .map_err(|e| EmuError::AndroidError(format!("console write failed: {e}")))?;
    conn.writer
        .flush()
        .map_err(|e| EmuError::AndroidError(format!("console flush failed: {e}")))?;
    read_until_ok(&mut conn.reader)
}

fn read_until_ok(reader: &mut BufReader<TcpStream>) -> Result<String, EmuError> {
    let mut collected = String::new();
    let mut line = String::new();
    loop {
        line.clear();
        let n = reader
            .read_line(&mut line)
            .map_err(|e| EmuError::AndroidError(format!("console read failed: {e}")))?;
        if n == 0 {
            return Err(EmuError::AndroidError(
                "emulator console closed connection unexpectedly".into(),
            ));
        }
        let trimmed = line.trim();
        if trimmed == "OK" {
            return Ok(collected);
        }
        if let Some(err_msg) = trimmed.strip_prefix("KO:") {
            return Err(EmuError::AndroidError(format!(
                "emulator console error: {}",
                err_msg.trim()
            )));
        }
        collected.push_str(&line);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::net::TcpListener;

    #[test]
    fn keysym_mapping_and_command_formatting() {
        assert_eq!(x11_keysym_to_evdev(0xff50), Some("KEY_HOME"));
        assert_eq!(x11_keysym_to_evdev(0xff1b), Some("KEY_BACK"));
        assert_eq!(x11_keysym_to_evdev(0xff67), Some("KEY_MENU"));
        assert_eq!(x11_keysym_to_evdev(0xff54), Some("KEY_VOLUMEDOWN"));
        assert_eq!(x11_keysym_to_evdev(0xff52), Some("KEY_VOLUMEUP"));
        assert_eq!(x11_keysym_to_evdev(0x1008ff2a), Some("KEY_POWER"));
        assert_eq!(x11_keysym_to_evdev(0x0041), None);

        assert_eq!(format_touch_cmd(120, 240, true), "event mouse 120 240 0 1\r\n");
        assert_eq!(format_touch_cmd(12, 34, false), "event mouse 12 34 0 0\r\n");
        assert_eq!(
            format_key_cmd("KEY_HOME", true),
            "event send EV_KEY:KEY_HOME:1 EV_SYN:0:0\r\n"
        );
        assert_eq!(
            format_key_cmd("KEY_BACK", false),
            "event send EV_KEY:KEY_BACK:0 EV_SYN:0:0\r\n"
        );
    }

    #[test]
    fn mock_console_handshake_input_and_kill() {
        let listener = TcpListener::bind("127.0.0.1:0").expect("bind mock console");
        let port = listener.local_addr().unwrap().port();

        let server = thread::spawn(move || {
            let (mut sock, _) = listener.accept().expect("accept client");
            sock.write_all(b"Android Console: type 'help' for a list of commands\r\nOK\r\n")
                .unwrap();

            let mut reader = BufReader::new(sock.try_clone().unwrap());
            let mut seen = Vec::new();
            let mut line = String::new();
            while reader.read_line(&mut line).unwrap() > 0 {
                let cmd = line.trim().to_string();
                seen.push(cmd.clone());
                sock.write_all(b"OK\r\n").unwrap();
                if cmd == "kill" {
                    break;
                }
                line.clear();
            }
            seen
        });

        let client = EmuConsoleClient::connect(port, Duration::from_secs(2)).expect("connect");
        assert_eq!(client.port(), port);
        client.send_touch_px(100, 150, true).unwrap();
        assert!(client.send_x11_keysym(0xff50, true).unwrap());
        assert!(!client.send_x11_keysym(0x0041, true).unwrap());
        client.kill().unwrap();

        let cmds = server.join().expect("server join");
        assert!(cmds.iter().any(|c| c == "event mouse 100 150 0 1"));
        assert!(
            cmds.iter()
                .any(|c| c == "event send EV_KEY:KEY_HOME:1 EV_SYN:0:0")
        );
        assert_eq!(cmds.last().map(String::as_str), Some("kill"));
    }

    fn build_test_png(width: u32, height: u32, color_type: u8, raw_scanlines: &[u8]) -> Vec<u8> {
        use flate2::Compression;
        use flate2::write::ZlibEncoder;

        fn push_chunk(out: &mut Vec<u8>, chunk_type: &[u8; 4], data: &[u8]) {
            out.extend_from_slice(&(data.len() as u32).to_be_bytes());
            out.extend_from_slice(chunk_type);
            out.extend_from_slice(data);
            out.extend_from_slice(&0u32.to_be_bytes()); // CRC ignored by decoder
        }

        let mut encoder = ZlibEncoder::new(Vec::new(), Compression::default());
        encoder.write_all(raw_scanlines).unwrap();
        let compressed = encoder.finish().unwrap();

        let mut png = Vec::new();
        png.extend_from_slice(PNG_SIGNATURE);
        let mut ihdr = Vec::with_capacity(13);
        ihdr.extend_from_slice(&width.to_be_bytes());
        ihdr.extend_from_slice(&height.to_be_bytes());
        ihdr.extend_from_slice(&[8, color_type, 0, 0, 0]);
        push_chunk(&mut png, b"IHDR", &ihdr);
        let mid = compressed.len() / 2;
        push_chunk(&mut png, b"IDAT", &compressed[..mid]);
        push_chunk(&mut png, b"IDAT", &compressed[mid..]);
        push_chunk(&mut png, b"IEND", &[]);
        png
    }

    fn filter_scanlines(width: usize, height: usize, bpp: usize, rows: &[Vec<u8>], filters: &[u8]) -> Vec<u8> {
        let stride = width * bpp;
        let mut raw = Vec::with_capacity(height * (stride + 1));
        let zero = vec![0u8; stride];
        for y in 0..height {
            let f = filters[y];
            let curr = &rows[y];
            let prev = if y == 0 { &zero } else { &rows[y - 1] };
            raw.push(f);
            for i in 0..stride {
                let a = if i >= bpp { curr[i - bpp] } else { 0 };
                let b = prev[i];
                let c = if i >= bpp { prev[i - bpp] } else { 0 };
                let encoded = match f {
                    0 => curr[i],
                    1 => curr[i].wrapping_sub(a),
                    2 => curr[i].wrapping_sub(b),
                    3 => curr[i].wrapping_sub(((a as u16 + b as u16) >> 1) as u8),
                    4 => curr[i].wrapping_sub(paeth_predictor(a, b, c)),
                    _ => unreachable!(),
                };
                raw.push(encoded);
            }
        }
        raw
    }

    #[test]
    fn decode_png_handles_all_five_filters_for_rgb_and_rgba() {
        let width = 4usize;
        let height = 5usize;
        let filters = [0u8, 1, 2, 3, 4];

        // Synthetic RGB (color_type = 2)
        let rgb_rows: Vec<Vec<u8>> = (0..height)
            .map(|y| {
                let mut row = Vec::with_capacity(width * 3);
                for x in 0..width {
                    row.push((x * 53 + y * 29) as u8);
                    row.push((x * 19 + y * 47 + 40) as u8);
                    row.push((x * 71 + y * 13 + 90) as u8);
                }
                row
            })
            .collect();
        let rgb_raw = filter_scanlines(width, height, 3, &rgb_rows, &filters);
        let rgb_png = build_test_png(width as u32, height as u32, 2, &rgb_raw);
        let rgb_fb = decode_png_to_framebuffer(&rgb_png).expect("decode RGB PNG");
        assert_eq!(rgb_fb.width, width as u32);
        assert_eq!(rgb_fb.height, height as u32);
        for (y, row) in rgb_rows.iter().enumerate() {
            for x in 0..width {
                let off = (y * width + x) * 4;
                assert_eq!(
                    &rgb_fb.pixels[off..off + 4],
                    &[row[x * 3], row[x * 3 + 1], row[x * 3 + 2], 255]
                );
            }
        }

        // Synthetic RGBA (color_type = 6) — verifies alpha forced to 255
        let rgba_rows: Vec<Vec<u8>> = (0..height)
            .map(|y| {
                let mut row = Vec::with_capacity(width * 4);
                for x in 0..width {
                    row.push((x * 41 + y * 37 + 12) as u8);
                    row.push((x * 61 + y * 17 + 88) as u8);
                    row.push((x * 23 + y * 73 + 5) as u8);
                    row.push((x * 30 + y * 20) as u8); // non-255 source alpha
                }
                row
            })
            .collect();
        let rgba_raw = filter_scanlines(width, height, 4, &rgba_rows, &filters);
        let rgba_png = build_test_png(width as u32, height as u32, 6, &rgba_raw);
        let rgba_fb = decode_png_to_framebuffer(&rgba_png).expect("decode RGBA PNG");
        assert_eq!(rgba_fb.width, width as u32);
        assert_eq!(rgba_fb.height, height as u32);
        for (y, row) in rgba_rows.iter().enumerate() {
            for x in 0..width {
                let off = (y * width + x) * 4;
                assert_eq!(
                    &rgba_fb.pixels[off..off + 4],
                    &[row[x * 4], row[x * 4 + 1], row[x * 4 + 2], 255]
                );
            }
        }

        // Grayscale (0) and GrayAlpha (4)
        let gray_raw = vec![0u8, 10, 128, 250];
        let gray_png = build_test_png(3, 1, 0, &gray_raw);
        let gray_fb = decode_png_to_framebuffer(&gray_png).expect("decode Gray PNG");
        assert_eq!(
            gray_fb.pixels,
            vec![10, 10, 10, 255, 128, 128, 128, 255, 250, 250, 250, 255]
        );

        let ga_raw = vec![0u8, 20, 120, 200, 64];
        let ga_png = build_test_png(2, 1, 4, &ga_raw);
        let ga_fb = decode_png_to_framebuffer(&ga_png).expect("decode GrayAlpha PNG");
        assert_eq!(ga_fb.pixels, vec![20, 20, 20, 255, 200, 200, 200, 255]);

        assert!(decode_png_to_framebuffer(b"not a png").is_err());
    }

    #[test]
    fn decode_real_jb_home_png_if_present() {
        let path = Path::new("/mnt/Files/wizard/shots/real_jb_home.png");
        if !path.is_file() {
            return;
        }
        let bytes = fs::read(path).expect("read real_jb_home.png");
        let fb = decode_png_to_framebuffer(&bytes).expect("decode real_jb_home.png");
        assert_eq!(fb.width, 720);
        assert_eq!(fb.height, 1280);
        assert_eq!(fb.pixels.len(), 720 * 1280 * 4);
        let non_black = fb
            .pixels
            .as_chunks::<4>()
            .0
            .iter()
            .filter(|px| px[0] > 4 || px[1] > 4 || px[2] > 4)
            .count();
        assert!(
            non_black > 100_000,
            "expected rich non-black TouchWiz frame, got {non_black} non-black pixels"
        );
    }

    #[test]
    fn mock_console_screenshot_png_roundtrip() {
        let listener = TcpListener::bind("127.0.0.1:0").expect("bind mock console");
        let port = listener.local_addr().unwrap().port();
        let tmp_png = std::env::temp_dir().join(format!("wizard-mock-shot-{}.png", std::process::id()));
        let expected_bytes = build_test_png(2, 1, 2, &[0, 255, 0, 0, 0, 128, 255]);

        let bytes_for_server = expected_bytes.clone();
        let server = thread::spawn(move || {
            let (mut sock, _) = listener.accept().expect("accept client");
            sock.write_all(b"Android Console: mock\r\nOK\r\n").unwrap();
            let mut reader = BufReader::new(sock.try_clone().unwrap());
            let mut line = String::new();
            while reader.read_line(&mut line).unwrap() > 0 {
                let cmd = line.trim().to_string();
                if let Some(path_str) = cmd.strip_prefix("screenrecord screenshot ") {
                    fs::write(path_str, &bytes_for_server).unwrap();
                    sock.write_all(b"OK\r\n").unwrap();
                } else {
                    sock.write_all(b"OK\r\n").unwrap();
                    if cmd == "kill" {
                        break;
                    }
                }
                line.clear();
            }
        });

        let client = EmuConsoleClient::connect(port, Duration::from_secs(2)).expect("connect");
        let got = client.screenshot_png(&tmp_png).expect("screenshot_png");
        assert_eq!(got, expected_bytes);
        let fb = decode_png_to_framebuffer(&got).expect("decode mock screenshot");
        assert_eq!(fb.pixels, vec![255, 0, 0, 255, 0, 128, 255, 255]);
        client.kill().unwrap();
        server.join().unwrap();
        let _ = fs::remove_file(&tmp_png);
    }

    #[test]
    fn telephony_command_formatting_and_sanitization() {
        assert_eq!(
            format_gsm_cmd("call", "+15550199").unwrap(),
            "gsm call +15550199\r\n"
        );
        assert_eq!(
            format_gsm_cmd("accept", " +1 555-0199\r\nkill\n").unwrap(),
            "gsm accept +1555-0199kill\r\n"
        );
        assert_eq!(
            format_gsm_cmd("cancel", "5550199").unwrap(),
            "gsm cancel 5550199\r\n"
        );
        assert_eq!(
            format_sms_cmd("+15550199\r\n", "  Welcome to\r\n WIZard!\n").unwrap(),
            "sms send +15550199 Welcome to WIZard!\r\n"
        );

        assert!(matches!(
            format_gsm_cmd("call", "   \r\n\t "),
            Err(EmuError::AndroidError(_))
        ));
        assert!(matches!(
            format_sms_cmd("", "hello"),
            Err(EmuError::AndroidError(_))
        ));
        assert!(matches!(
            format_sms_cmd("+15550199", "  \r\n  "),
            Err(EmuError::AndroidError(_))
        ));
    }

    #[test]
    fn mock_console_telephony_roundtrip() {
        let listener = TcpListener::bind("127.0.0.1:0").expect("bind mock console");
        let port = listener.local_addr().unwrap().port();

        let server = thread::spawn(move || {
            let (mut sock, _) = listener.accept().expect("accept client");
            sock.write_all(b"Android Console: mock\r\nOK\r\n").unwrap();
            let mut reader = BufReader::new(sock.try_clone().unwrap());
            let mut seen = Vec::new();
            let mut line = String::new();
            while reader.read_line(&mut line).unwrap() > 0 {
                let cmd = line.trim().to_string();
                seen.push(cmd.clone());
                sock.write_all(b"OK\r\n").unwrap();
                if cmd == "kill" {
                    break;
                }
                line.clear();
            }
            seen
        });

        let client = EmuConsoleClient::connect(port, Duration::from_secs(2)).expect("connect");
        client.gsm_call("+15550199").unwrap();
        client.gsm_accept("+15550199").unwrap();
        client.gsm_cancel("+15550199").unwrap();
        client
            .send_sms("+15550199", "Welcome to WIZard\r\nTouchWiz!")
            .unwrap();
        client.kill().unwrap();

        let cmds = server.join().expect("server join");
        assert!(cmds.iter().any(|c| c == "gsm call +15550199"));
        assert!(cmds.iter().any(|c| c == "gsm accept +15550199"));
        assert!(cmds.iter().any(|c| c == "gsm cancel +15550199"));
        assert!(
            cmds.iter()
                .any(|c| c == "sms send +15550199 Welcome to WIZardTouchWiz!")
        );
    }
}
