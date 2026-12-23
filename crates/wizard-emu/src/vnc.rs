//! Pure-Rust RFB 3.8 (VNC) client for streaming live QEMU framebuffers and input events.

use std::io::{self, Read, Write};
use std::net::{Shutdown, TcpStream};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use crate::framebuffer::Framebuffer;
use crate::qemu::EmuError;

const RFB_CLIENT_VERSION: &[u8; 12] = b"RFB 003.008\n";
const SECURITY_TYPE_NONE: u8 = 1;
const MSG_SET_PIXEL_FORMAT: u8 = 0;
const MSG_SET_ENCODINGS: u8 = 2;
const MSG_FRAMEBUFFER_UPDATE_REQUEST: u8 = 3;
const MSG_KEY_EVENT: u8 = 4;
const MSG_POINTER_EVENT: u8 = 5;

const S2C_FRAMEBUFFER_UPDATE: u8 = 0;
const S2C_SET_COLOUR_MAP_ENTRIES: u8 = 1;
const S2C_BELL: u8 = 2;
const S2C_SERVER_CUT_TEXT: u8 = 3;

const ENCODING_RAW: i32 = 0;
const ENCODING_DESKTOP_SIZE: i32 = -223;

const MAX_DESKTOP_NAME_LEN: usize = 64 * 1024;
const MAX_RECT_BYTES: usize = 64 * 1024 * 1024;
const READ_POLL_TIMEOUT: Duration = Duration::from_millis(50);
const FRAME_REQUEST_INTERVAL: Duration = Duration::from_millis(33); // ~30 Hz

/// Live RFB 3.8 VNC client connected to a QEMU VNC server.
pub struct VncClient {
    writer: Arc<Mutex<TcpStream>>,
    framebuffer: Arc<Mutex<Framebuffer>>,
    frame_count: Arc<AtomicU64>,
    disconnected: Arc<AtomicBool>,
    reader_handle: Mutex<Option<JoinHandle<()>>>,
    desktop_name: String,
    port: u16,
}

impl VncClient {
    /// Connects to `127.0.0.1:<port>`, retrying until `connect_timeout` elapses.
    pub fn connect(port: u16, connect_timeout: Duration) -> Result<Self, EmuError> {
        let addr = format!("127.0.0.1:{port}");
        let mut stream = connect_with_retry(&addr, port, connect_timeout)?;
        let _ = stream.set_nodelay(true);
        stream
            .set_read_timeout(Some(Duration::from_secs(5)))
            .map_err(EmuError::Io)?;
        stream
            .set_write_timeout(Some(Duration::from_secs(5)))
            .map_err(EmuError::Io)?;

        let (width, height, desktop_name) = perform_handshake(&mut stream)?;

        // Configure 32-bit little-endian RGBA8 pixel format and Raw + DesktopSize encodings.
        send_set_pixel_format_rgba8(&mut stream).map_err(vnc_io_err)?;
        send_set_encodings(&mut stream, &[ENCODING_RAW, ENCODING_DESKTOP_SIZE])
            .map_err(vnc_io_err)?;

        let mut reader_stream = stream.try_clone().map_err(EmuError::Io)?;
        reader_stream
            .set_read_timeout(Some(READ_POLL_TIMEOUT))
            .map_err(EmuError::Io)?;

        let writer = Arc::new(Mutex::new(stream));
        let framebuffer = Arc::new(Mutex::new(Framebuffer::filled(
            width as u32,
            height as u32,
            [0, 0, 0, 255],
        )));
        let frame_count = Arc::new(AtomicU64::new(0));
        let disconnected = Arc::new(AtomicBool::new(false));

        let reader_writer = Arc::clone(&writer);
        let reader_fb = Arc::clone(&framebuffer);
        let reader_frames = Arc::clone(&frame_count);
        let reader_stop = Arc::clone(&disconnected);

        let handle = thread::Builder::new()
            .name(format!("wizard-vnc-{port}"))
            .spawn(move || {
                reader_loop(
                    &mut reader_stream,
                    reader_writer,
                    reader_fb,
                    reader_frames,
                    reader_stop,
                    width,
                    height,
                );
            })
            .map_err(EmuError::Io)?;

        Ok(Self {
            writer,
            framebuffer,
            frame_count,
            disconnected,
            reader_handle: Mutex::new(Some(handle)),
            desktop_name,
            port,
        })
    }

    /// Returns the TCP port this client is connected to.
    pub fn port(&self) -> u16 {
        self.port
    }

    /// Returns the desktop name advertised by the VNC server during `ServerInit`.
    pub fn desktop_name(&self) -> &str {
        &self.desktop_name
    }

    /// Returns true while the background reader thread has not disconnected.
    pub fn is_connected(&self) -> bool {
        !self.disconnected.load(Ordering::Acquire)
    }

    /// Returns the total number of pixel-bearing `FramebufferUpdate` messages processed.
    pub fn frame_count(&self) -> u64 {
        self.frame_count.load(Ordering::Acquire)
    }

    /// Returns the current framebuffer dimensions `(width, height)`.
    pub fn dimensions(&self) -> (u32, u32) {
        let fb = self
            .framebuffer
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        (fb.width, fb.height)
    }

    /// Returns a cloned snapshot `(frame_count, framebuffer)`.
    pub fn snapshot(&self) -> (u64, Framebuffer) {
        let fb = self
            .framebuffer
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .clone();
        let count = self.frame_count.load(Ordering::Acquire);
        (count, fb)
    }

    /// Sends an RFB `PointerEvent` (message type 5).
    ///
    /// `buttons` is a bitmask where bit 0 is left button / touch down.
    pub fn send_pointer(&self, x: u16, y: u16, buttons: u8) -> io::Result<()> {
        let [x_hi, x_lo] = x.to_be_bytes();
        let [y_hi, y_lo] = y.to_be_bytes();
        let pkt = [MSG_POINTER_EVENT, buttons, x_hi, x_lo, y_hi, y_lo];
        let mut w = self
            .writer
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        w.write_all(&pkt)?;
        w.flush()
    }

    /// Sends an RFB `KeyEvent` (message type 4) using an X11 keysym.
    pub fn send_key(&self, keysym: u32, down: bool) -> io::Result<()> {
        let [k0, k1, k2, k3] = keysym.to_be_bytes();
        let pkt = [MSG_KEY_EVENT, u8::from(down), 0, 0, k0, k1, k2, k3];
        let mut w = self
            .writer
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        w.write_all(&pkt)?;
        w.flush()
    }

    /// Disconnects from the server and joins the background reader thread.
    pub fn disconnect(&self) {
        self.disconnected.store(true, Ordering::Release);
        if let Ok(w) = self.writer.lock() {
            let _ = w.shutdown(Shutdown::Both);
        }
        if let Ok(mut guard) = self.reader_handle.lock()
            && let Some(handle) = guard.take()
        {
            let _ = handle.join();
        }
    }
}

impl Drop for VncClient {
    fn drop(&mut self) {
        self.disconnect();
    }
}

fn vnc_io_err(err: io::Error) -> EmuError {
    EmuError::VncError(err.to_string())
}

fn connect_with_retry(addr: &str, port: u16, timeout: Duration) -> Result<TcpStream, EmuError> {
    let deadline = Instant::now() + timeout;
    loop {
        match TcpStream::connect(addr) {
            Ok(stream) => return Ok(stream),
            Err(err) => {
                if Instant::now() >= deadline {
                    return Err(EmuError::ConnectionTimeout {
                        service: "VNC",
                        port,
                    });
                }
                let _ = err;
                thread::sleep(Duration::from_millis(50));
            }
        }
    }
}

fn perform_handshake(stream: &mut TcpStream) -> Result<(u16, u16, String), EmuError> {
    // 1. Server ProtocolVersion (12 bytes)
    let mut server_ver = [0u8; 12];
    stream.read_exact(&mut server_ver).map_err(vnc_io_err)?;
    if !server_ver.starts_with(b"RFB ") {
        return Err(EmuError::VncError(format!(
            "invalid RFB server banner: {:?}",
            String::from_utf8_lossy(&server_ver)
        )));
    }

    // 2. Reply RFB 3.8
    stream.write_all(RFB_CLIENT_VERSION).map_err(vnc_io_err)?;
    stream.flush().map_err(vnc_io_err)?;

    // 3. Security types negotiation
    let mut count_buf = [0u8; 1];
    stream.read_exact(&mut count_buf).map_err(vnc_io_err)?;
    let num_types = count_buf[0] as usize;
    if num_types == 0 {
        let reason = read_rfb_string(stream).map_err(vnc_io_err)?;
        return Err(EmuError::VncError(format!(
            "server rejected connection: {reason}"
        )));
    }
    let mut sec_types = vec![0u8; num_types];
    stream.read_exact(&mut sec_types).map_err(vnc_io_err)?;
    if !sec_types.contains(&SECURITY_TYPE_NONE) {
        return Err(EmuError::VncError(format!(
            "server does not offer SecurityType None (offered: {sec_types:?})"
        )));
    }
    stream
        .write_all(&[SECURITY_TYPE_NONE])
        .map_err(vnc_io_err)?;
    stream.flush().map_err(vnc_io_err)?;

    // 4. SecurityResult (4-byte BE u32)
    let mut sec_res = [0u8; 4];
    stream.read_exact(&mut sec_res).map_err(vnc_io_err)?;
    let code = u32::from_be_bytes(sec_res);
    if code != 0 {
        let reason = read_rfb_string(stream).unwrap_or_else(|_| "unknown reason".to_string());
        return Err(EmuError::VncError(format!(
            "security handshake failed (code {code}): {reason}"
        )));
    }

    // 5. ClientInit (shared = 1)
    stream.write_all(&[1u8]).map_err(vnc_io_err)?;
    stream.flush().map_err(vnc_io_err)?;

    // 6. ServerInit: width(2) + height(2) + pixel_format(16) + name_len(4) + name
    let mut header = [0u8; 24];
    stream.read_exact(&mut header).map_err(vnc_io_err)?;
    let width = u16::from_be_bytes([header[0], header[1]]);
    let height = u16::from_be_bytes([header[2], header[3]]);
    let name_len = u32::from_be_bytes([header[20], header[21], header[22], header[23]]) as usize;
    if name_len > MAX_DESKTOP_NAME_LEN {
        return Err(EmuError::VncError(format!(
            "desktop name too large: {name_len} bytes"
        )));
    }
    let mut name_buf = vec![0u8; name_len];
    if name_len > 0 {
        stream.read_exact(&mut name_buf).map_err(vnc_io_err)?;
    }
    let desktop_name = String::from_utf8_lossy(&name_buf).into_owned();

    Ok((width, height, desktop_name))
}

fn read_rfb_string(stream: &mut TcpStream) -> io::Result<String> {
    let mut len_buf = [0u8; 4];
    stream.read_exact(&mut len_buf)?;
    let len = (u32::from_be_bytes(len_buf) as usize).min(MAX_DESKTOP_NAME_LEN);
    let mut buf = vec![0u8; len];
    if len > 0 {
        stream.read_exact(&mut buf)?;
    }
    Ok(String::from_utf8_lossy(&buf).into_owned())
}

fn send_set_pixel_format_rgba8(stream: &mut TcpStream) -> io::Result<()> {
    let r_max = 255u16.to_be_bytes();
    let g_max = 255u16.to_be_bytes();
    let b_max = 255u16.to_be_bytes();
    let pkt = [
        MSG_SET_PIXEL_FORMAT,
        0,
        0,
        0, // padding
        32,
        24, // bpp, depth
        0,  // big-endian-flag = 0 (little-endian)
        1,  // true-colour-flag = 1
        r_max[0],
        r_max[1],
        g_max[0],
        g_max[1],
        b_max[0],
        b_max[1],
        0, // red-shift
        8, // green-shift
        16, // blue-shift
        0,
        0,
        0, // padding
    ];
    stream.write_all(&pkt)?;
    stream.flush()
}

fn send_set_encodings(stream: &mut TcpStream, encodings: &[i32]) -> io::Result<()> {
    let count = (encodings.len() as u16).to_be_bytes();
    let mut pkt = Vec::with_capacity(4 + encodings.len() * 4);
    pkt.push(MSG_SET_ENCODINGS);
    pkt.push(0); // padding
    pkt.extend_from_slice(&count);
    for &enc in encodings {
        pkt.extend_from_slice(&enc.to_be_bytes());
    }
    stream.write_all(&pkt)?;
    stream.flush()
}

fn send_fb_update_request(
    writer: &Arc<Mutex<TcpStream>>,
    incremental: bool,
    width: u16,
    height: u16,
) -> io::Result<()> {
    let [w_hi, w_lo] = width.to_be_bytes();
    let [h_hi, h_lo] = height.to_be_bytes();
    let pkt = [
        MSG_FRAMEBUFFER_UPDATE_REQUEST,
        u8::from(incremental),
        0,
        0, // x = 0
        0,
        0, // y = 0
        w_hi,
        w_lo,
        h_hi,
        h_lo,
    ];
    let mut w = writer
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    w.write_all(&pkt)?;
    w.flush()
}

fn read_exact_interruptible(
    stream: &mut TcpStream,
    buf: &mut [u8],
    stop: &AtomicBool,
) -> io::Result<bool> {
    let mut offset = 0;
    while offset < buf.len() {
        if stop.load(Ordering::Acquire) {
            return Ok(false);
        }
        match stream.read(&mut buf[offset..]) {
            Ok(0) => {
                return Err(io::Error::new(
                    io::ErrorKind::UnexpectedEof,
                    "VNC server closed connection",
                ));
            }
            Ok(n) => offset += n,
            Err(ref e)
                if e.kind() == io::ErrorKind::WouldBlock
                    || e.kind() == io::ErrorKind::TimedOut
                    || e.kind() == io::ErrorKind::Interrupted =>
            {
                continue;
            }
            Err(e) => return Err(e),
        }
    }
    Ok(true)
}

fn skip_bytes_interruptible(
    stream: &mut TcpStream,
    mut remaining: usize,
    stop: &AtomicBool,
) -> io::Result<bool> {
    let mut discard = [0u8; 4096];
    while remaining > 0 {
        let chunk = remaining.min(discard.len());
        if !read_exact_interruptible(stream, &mut discard[..chunk], stop)? {
            return Ok(false);
        }
        remaining -= chunk;
    }
    Ok(true)
}

fn reader_loop(
    stream: &mut TcpStream,
    writer: Arc<Mutex<TcpStream>>,
    framebuffer: Arc<Mutex<Framebuffer>>,
    frame_count: Arc<AtomicU64>,
    disconnected: Arc<AtomicBool>,
    mut cur_w: u16,
    mut cur_h: u16,
) {
    let mut need_full_update = true;
    let mut scratch: Vec<u8> = Vec::new();
    let mut request_pending = false;

    while !disconnected.load(Ordering::Acquire) {
        if !request_pending {
            if send_fb_update_request(&writer, !need_full_update, cur_w, cur_h).is_err() {
                break;
            }
            need_full_update = false;
            request_pending = true;
        }

        let mut msg_type_buf = [0u8; 1];
        match read_exact_interruptible(stream, &mut msg_type_buf, &disconnected) {
            Ok(true) => {}
            Ok(false) | Err(_) => break,
        }

        match msg_type_buf[0] {
            S2C_FRAMEBUFFER_UPDATE => {
                let mut hdr = [0u8; 3];
                match read_exact_interruptible(stream, &mut hdr, &disconnected) {
                    Ok(true) => {}
                    Ok(false) | Err(_) => break,
                }
                let num_rects = u16::from_be_bytes([hdr[1], hdr[2]]);
                let mut got_pixels = false;
                let mut resized = false;
                let mut failed = false;

                for _ in 0..num_rects {
                    let mut rect_hdr = [0u8; 12];
                    match read_exact_interruptible(stream, &mut rect_hdr, &disconnected) {
                        Ok(true) => {}
                        Ok(false) | Err(_) => {
                            failed = true;
                            break;
                        }
                    }
                    let rx = u16::from_be_bytes([rect_hdr[0], rect_hdr[1]]);
                    let ry = u16::from_be_bytes([rect_hdr[2], rect_hdr[3]]);
                    let rw = u16::from_be_bytes([rect_hdr[4], rect_hdr[5]]);
                    let rh = u16::from_be_bytes([rect_hdr[6], rect_hdr[7]]);
                    let encoding =
                        i32::from_be_bytes([rect_hdr[8], rect_hdr[9], rect_hdr[10], rect_hdr[11]]);

                    match encoding {
                        ENCODING_DESKTOP_SIZE => {
                            cur_w = rw;
                            cur_h = rh;
                            resized = true;
                            if let Ok(mut fb) = framebuffer.lock() {
                                *fb = Framebuffer::filled(
                                    rw as u32,
                                    rh as u32,
                                    [0, 0, 0, 255],
                                );
                            }
                        }
                        ENCODING_RAW => {
                            let byte_len = (rw as usize)
                                .saturating_mul(rh as usize)
                                .saturating_mul(4);
                            if byte_len > MAX_RECT_BYTES {
                                failed = true;
                                break;
                            }
                            scratch.resize(byte_len, 0);
                            match read_exact_interruptible(
                                stream,
                                &mut scratch[..byte_len],
                                &disconnected,
                            ) {
                                Ok(true) => {}
                                Ok(false) | Err(_) => {
                                    failed = true;
                                    break;
                                }
                            }
                            if let Ok(mut fb) = framebuffer.lock() {
                                blit_raw_rgba_opaque(&mut fb, rx, ry, rw, rh, &scratch[..byte_len]);
                            }
                            got_pixels = true;
                        }
                        _ => {
                            failed = true;
                            break;
                        }
                    }
                }

                if failed {
                    break;
                }

                if got_pixels {
                    frame_count.fetch_add(1, Ordering::Release);
                }

                request_pending = false;
                if resized {
                    need_full_update = true;
                } else if !sleep_interruptible(FRAME_REQUEST_INTERVAL, &disconnected) {
                    break;
                }
            }
            S2C_SET_COLOUR_MAP_ENTRIES => {
                let mut hdr = [0u8; 5];
                match read_exact_interruptible(stream, &mut hdr, &disconnected) {
                    Ok(true) => {}
                    Ok(false) | Err(_) => break,
                }
                let num_colors = u16::from_be_bytes([hdr[3], hdr[4]]) as usize;
                match skip_bytes_interruptible(stream, num_colors * 6, &disconnected) {
                    Ok(true) => {}
                    Ok(false) | Err(_) => break,
                }
            }
            S2C_BELL => {}
            S2C_SERVER_CUT_TEXT => {
                let mut hdr = [0u8; 7];
                match read_exact_interruptible(stream, &mut hdr, &disconnected) {
                    Ok(true) => {}
                    Ok(false) | Err(_) => break,
                }
                let len = u32::from_be_bytes([hdr[3], hdr[4], hdr[5], hdr[6]]) as usize;
                match skip_bytes_interruptible(stream, len, &disconnected) {
                    Ok(true) => {}
                    Ok(false) | Err(_) => break,
                }
            }
            _ => break,
        }
    }

    disconnected.store(true, Ordering::Release);
}

fn blit_raw_rgba_opaque(fb: &mut Framebuffer, rx: u16, ry: u16, rw: u16, rh: u16, src: &[u8]) {
    let dst_w = fb.width as usize;
    let dst_h = fb.height as usize;
    let rx = rx as usize;
    let ry = ry as usize;
    let rw = rw as usize;
    let rh = rh as usize;

    if rx >= dst_w || ry >= dst_h || rw == 0 || rh == 0 {
        return;
    }

    let copy_w = rw.min(dst_w - rx);
    let copy_h = rh.min(dst_h - ry);
    let src_stride = rw * 4;
    let dst_stride = dst_w * 4;

    for row in 0..copy_h {
        let s_start = row * src_stride;
        let s_end = s_start + copy_w * 4;
        if s_end > src.len() {
            break;
        }
        let d_start = (ry + row) * dst_stride + rx * 4;
        let d_end = d_start + copy_w * 4;
        if d_end > fb.pixels.len() {
            break;
        }
        let dst_row = &mut fb.pixels[d_start..d_end];
        dst_row.copy_from_slice(&src[s_start..s_end]);
        // Force alpha channel to 255 (opaque) since RFB XRGB leaves byte 3 undefined/0.
        for px in dst_row.as_chunks_mut::<4>().0 {
            px[3] = 255;
        }
    }
}

fn sleep_interruptible(duration: Duration, stop: &AtomicBool) -> bool {
    let deadline = Instant::now() + duration;
    loop {
        if stop.load(Ordering::Acquire) {
            return false;
        }
        let now = Instant::now();
        if now >= deadline {
            return true;
        }
        let remaining = deadline - now;
        thread::sleep(remaining.min(Duration::from_millis(10)));
    }
}
