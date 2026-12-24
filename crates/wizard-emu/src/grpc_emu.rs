//! Pure-Rust HTTP/2 cleartext (h2c) + protobuf client for the Android Emulator gRPC service
//! (`android.emulation.control.EmulatorController` via `-grpc <port>` without JWT).

use std::fs;
use std::io::{self, Read, Write};
use std::net::{SocketAddr, TcpListener, TcpStream};
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};

use crate::framebuffer::Framebuffer;
use crate::qemu::EmuError;

/// Candidate localhost ports for the Android Emulator gRPC control service.
pub const CANDIDATE_GRPC_PORTS: std::ops::RangeInclusive<u16> = 8554..=8599;

const H2_CLIENT_PREFACE: &[u8] = b"PRI * HTTP/2.0\r\n\r\nSM\r\n\r\n";
const H2_FRAME_DATA: u8 = 0x0;
const H2_FRAME_HEADERS: u8 = 0x1;
const H2_FRAME_RST_STREAM: u8 = 0x3;
const H2_FRAME_SETTINGS: u8 = 0x4;
const H2_FRAME_PING: u8 = 0x6;
const H2_FRAME_GOAWAY: u8 = 0x7;
const H2_FRAME_WINDOW_UPDATE: u8 = 0x8;

const H2_FLAG_ACK: u8 = 0x1;
const H2_FLAG_END_STREAM: u8 = 0x1;
const H2_FLAG_END_HEADERS: u8 = 0x4;

const H2_INITIAL_WINDOW: u32 = 16 * 1024 * 1024; // 16 MiB
const H2_MAX_FRAME_SIZE: u32 = 1024 * 1024; // 1 MiB
const H2_WINDOW_UPDATE_THRESHOLD: u32 = 256 * 1024;
const MAX_GRPC_MSG_BYTES: usize = 64 * 1024 * 1024;

const RPC_GET_SCREENSHOT: &str = "/android.emulation.control.EmulatorController/getScreenshot";
const RPC_STREAM_SCREENSHOT: &str =
    "/android.emulation.control.EmulatorController/streamScreenshot";
const RPC_SEND_KEY: &str = "/android.emulation.control.EmulatorController/sendKey";
const RPC_SEND_TOUCH: &str = "/android.emulation.control.EmulatorController/sendTouch";
const RPC_SEND_PHONE: &str = "/android.emulation.control.EmulatorController/sendPhone";
const RPC_SEND_SMS: &str = "/android.emulation.control.EmulatorController/sendSms";

/// `ImageFormat.ImgFormat` enum values from `emulator_controller.proto`.
pub const IMG_FORMAT_RGBA8888: u64 = 1;

/// `ImageTransport.TransportChannel` enum values from `emulator_controller.proto`.
pub const TRANSPORT_CHANNEL_MMAP: u64 = 1;

/// `KeyboardEvent.KeyCodeType.Evdev` enum value.
const KEY_CODE_TYPE_EVDEV: u64 = 1;

/// `KeyboardEvent.KeyEventType` values from `emulator_controller.proto`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u64)]
pub enum GrpcKeyEventType {
    KeyDown = 0,
    KeyUp = 1,
    KeyPress = 2,
}

/// `PhoneCall.Operation` values from `emulator_controller.proto`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u64)]
pub enum GrpcPhoneOp {
    Init = 0,
    Accept = 1,
    Reject = 2,
    RejectBusy = 3,
    Terminate = 4,
    Hold = 5,
    Unhold = 6,
}

/// Decoded `Image` protobuf response from `getScreenshot` / `streamScreenshot`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GrpcImage {
    pub width: u32,
    pub height: u32,
    pub format: u64,
    pub seq: u32,
    pub timestamp_us: u64,
    pub pixels: Vec<u8>,
}

/// Picks an unused localhost TCP port in `8554..=8599` for `-grpc`.
pub fn pick_free_grpc_port() -> Result<u16, EmuError> {
    for port in CANDIDATE_GRPC_PORTS {
        if let Ok(listener) = TcpListener::bind(("127.0.0.1", port)) {
            drop(listener);
            return Ok(port);
        }
    }
    Err(EmuError::AndroidError(
        "no free Android emulator gRPC port available in 8554..=8599".into(),
    ))
}

/// Maps an X11 keysym to its Linux evdev keycode matching `qwerty.kl`.
pub fn x11_keysym_to_evdev_code(keysym: u32) -> Option<i32> {
    match keysym {
        0xff50 => Some(102),     // KEY_HOME
        0xff1b => Some(158),     // KEY_BACK
        0xff67 => Some(139),     // KEY_MENU
        0xff52 => Some(115),     // KEY_VOLUMEUP
        0xff54 => Some(114),     // KEY_VOLUMEDOWN
        0x1008ff2a => Some(116), // KEY_POWER
        _ => None,
    }
}

/// Maps a Linux key name (e.g. `"KEY_HOME"`) to its evdev keycode matching `qwerty.kl`.
pub fn evdev_name_to_code(name: &str) -> Option<i32> {
    match name {
        "KEY_HOME" => Some(102),
        "KEY_BACK" => Some(158),
        "KEY_MENU" => Some(139),
        "KEY_VOLUMEUP" => Some(115),
        "KEY_VOLUMEDOWN" => Some(114),
        "KEY_POWER" => Some(116),
        _ => None,
    }
}

/// Flips a tightly packed RGBA8 buffer vertically in place (bottom-up <-> top-down).
pub fn flip_rgba_vertical_inplace(pixels: &mut [u8], width: u32, height: u32) {
    let stride = (width as usize).saturating_mul(4);
    let h = height as usize;
    if stride == 0 || h <= 1 || pixels.len() < stride.saturating_mul(h) {
        return;
    }
    let half = h / 2;
    for y in 0..half {
        let top_start = y * stride;
        let bot_start = (h - 1 - y) * stride;
        let (head, tail) = pixels.split_at_mut(bot_start);
        head[top_start..top_start + stride].swap_with_slice(&mut tail[..stride]);
    }
}

/// Forces every pixel's alpha byte to `255` so translucent compositor surfaces stay opaque.
#[inline]
pub fn force_opaque_alpha(pixels: &mut [u8]) {
    for px in pixels.as_chunks_mut::<4>().0 {
        px[3] = 255;
    }
}

type H2Frame = (u8, u8, u32, Vec<u8>);

struct H2Conn {
    stream: TcpStream,
    port: u16,
    next_stream_id: u32,
    conn_window_consumed: u32,
}

impl H2Conn {
    fn connect(port: u16, timeout: Duration) -> Result<Self, EmuError> {
        let addr: SocketAddr = format!("127.0.0.1:{port}")
            .parse()
            .map_err(|e| EmuError::AndroidError(format!("invalid gRPC addr: {e}")))?;

        let deadline = Instant::now() + timeout;
        let stream = loop {
            match TcpStream::connect_timeout(&addr, Duration::from_millis(400)) {
                Ok(s) => break s,
                Err(_) => {
                    if Instant::now() >= deadline {
                        return Err(EmuError::ConnectionTimeout {
                            service: "emulator gRPC",
                            port,
                        });
                    }
                    thread::sleep(Duration::from_millis(100));
                }
            }
        };

        let _ = stream.set_nodelay(true);
        let _ = stream.set_read_timeout(Some(Duration::from_secs(3)));
        let _ = stream.set_write_timeout(Some(Duration::from_secs(3)));

        let mut conn = Self {
            stream,
            port,
            next_stream_id: 1,
            conn_window_consumed: 0,
        };
        conn.send_preface()?;
        Ok(conn)
    }

    fn send_preface(&mut self) -> Result<(), EmuError> {
        let mut init = Vec::with_capacity(H2_CLIENT_PREFACE.len() + 9 + 18 + 9 + 4);
        init.extend_from_slice(H2_CLIENT_PREFACE);

        let mut settings = Vec::with_capacity(18);
        // ENABLE_PUSH = 0
        settings.extend_from_slice(&2u16.to_be_bytes());
        settings.extend_from_slice(&0u32.to_be_bytes());
        // INITIAL_WINDOW_SIZE = 16 MiB
        settings.extend_from_slice(&4u16.to_be_bytes());
        settings.extend_from_slice(&H2_INITIAL_WINDOW.to_be_bytes());
        // MAX_FRAME_SIZE = 1 MiB
        settings.extend_from_slice(&5u16.to_be_bytes());
        settings.extend_from_slice(&H2_MAX_FRAME_SIZE.to_be_bytes());
        push_h2_frame(&mut init, H2_FRAME_SETTINGS, 0, 0, &settings);

        // Connection-level flow-control window boost (+16 MiB).
        push_h2_frame(
            &mut init,
            H2_FRAME_WINDOW_UPDATE,
            0,
            0,
            &H2_INITIAL_WINDOW.to_be_bytes(),
        );

        self.write_all(&init)
    }

    fn open_grpc_stream(&mut self, path: &str, request_proto: &[u8]) -> Result<u32, EmuError> {
        let sid = self.next_stream_id;
        self.next_stream_id = self.next_stream_id.wrapping_add(2) | 1;

        let mut hdrs = Vec::with_capacity(128);
        hdrs.push(0x83); // :method POST (static table idx 3)
        hdrs.push(0x86); // :scheme http (static table idx 6)
        push_hpack_literal(&mut hdrs, ":path", path);
        let authority = format!("127.0.0.1:{}", self.port);
        push_hpack_literal(&mut hdrs, ":authority", &authority);
        push_hpack_literal(&mut hdrs, "content-type", "application/grpc");
        push_hpack_literal(&mut hdrs, "te", "trailers");

        let mut grpc_payload = Vec::with_capacity(5 + request_proto.len());
        grpc_payload.push(0u8); // uncompressed
        grpc_payload.extend_from_slice(&(request_proto.len() as u32).to_be_bytes());
        grpc_payload.extend_from_slice(request_proto);

        let mut buf = Vec::with_capacity(18 + hdrs.len() + grpc_payload.len());
        push_h2_frame(&mut buf, H2_FRAME_HEADERS, H2_FLAG_END_HEADERS, sid, &hdrs);
        push_h2_frame(&mut buf, H2_FRAME_DATA, H2_FLAG_END_STREAM, sid, &grpc_payload);
        self.write_all(&buf)?;
        Ok(sid)
    }

    fn send_window_update(&mut self, sid: u32, inc: u32) -> Result<(), EmuError> {
        if inc == 0 {
            return Ok(());
        }
        let mut buf = Vec::with_capacity(13);
        push_h2_frame(&mut buf, H2_FRAME_WINDOW_UPDATE, 0, sid, &inc.to_be_bytes());
        self.write_all(&buf)
    }

    fn send_settings_ack(&mut self) -> Result<(), EmuError> {
        let mut buf = Vec::with_capacity(9);
        push_h2_frame(&mut buf, H2_FRAME_SETTINGS, H2_FLAG_ACK, 0, &[]);
        self.write_all(&buf)
    }

    fn send_ping_ack(&mut self, payload: &[u8]) -> Result<(), EmuError> {
        let mut buf = Vec::with_capacity(9 + payload.len());
        push_h2_frame(&mut buf, H2_FRAME_PING, H2_FLAG_ACK, 0, payload);
        self.write_all(&buf)
    }

    fn write_all(&mut self, bytes: &[u8]) -> Result<(), EmuError> {
        self.stream
            .write_all(bytes)
            .map_err(|e| EmuError::AndroidError(format!("gRPC write failed: {e}")))?;
        self.stream
            .flush()
            .map_err(|e| EmuError::AndroidError(format!("gRPC flush failed: {e}")))
    }

    fn read_frame(&mut self) -> io::Result<H2Frame> {
        let mut hdr = [0u8; 9];
        self.stream.read_exact(&mut hdr)?;
        let len = ((hdr[0] as usize) << 16) | ((hdr[1] as usize) << 8) | (hdr[2] as usize);
        let ftype = hdr[3];
        let flags = hdr[4];
        let sid = u32::from_be_bytes([hdr[5], hdr[6], hdr[7], hdr[8]]) & 0x7fff_ffff;
        let mut payload = vec![0u8; len];
        if len > 0 {
            self.stream.read_exact(&mut payload)?;
        }
        Ok((ftype, flags, sid, payload))
    }

    /// Reads one complete HTTP/2 frame while tolerating socket read timeouts across partial
    /// header and payload reads so the stream can never lose framing alignment.
    ///
    /// Returns `Ok(None)` when `stop_flag` is observed before or during the frame read.
    fn read_frame_interruptible(&mut self, stop_flag: &AtomicBool) -> io::Result<Option<H2Frame>> {
        let mut hdr = [0u8; 9];
        if !read_exact_interruptible(&mut self.stream, &mut hdr, stop_flag)? {
            return Ok(None);
        }
        let len = ((hdr[0] as usize) << 16) | ((hdr[1] as usize) << 8) | (hdr[2] as usize);
        if len > MAX_GRPC_MSG_BYTES {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                format!("HTTP/2 frame payload exceeds limit: {len} bytes"),
            ));
        }
        let ftype = hdr[3];
        let flags = hdr[4];
        let sid = u32::from_be_bytes([hdr[5], hdr[6], hdr[7], hdr[8]]) & 0x7fff_ffff;
        let mut payload = vec![0u8; len];
        if len > 0 && !read_exact_interruptible(&mut self.stream, &mut payload, stop_flag)? {
            return Ok(None);
        }
        Ok(Some((ftype, flags, sid, payload)))
    }

    fn unary_call(&mut self, path: &str, req_proto: &[u8]) -> Result<Vec<u8>, EmuError> {
        let sid = self.open_grpc_stream(path, req_proto)?;
        let mut grpc_buf = Vec::new();
        let mut stream_win_consumed = 0u32;
        let mut result_msg: Option<Vec<u8>> = None;

        loop {
            let (ftype, flags, fsid, payload) = self
                .read_frame()
                .map_err(|e| EmuError::AndroidError(format!("gRPC read failed: {e}")))?;
            match ftype {
                H2_FRAME_SETTINGS if flags & H2_FLAG_ACK == 0 => {
                    self.send_settings_ack()?;
                }
                H2_FRAME_PING if flags & H2_FLAG_ACK == 0 => {
                    self.send_ping_ack(&payload)?;
                }
                H2_FRAME_GOAWAY => {
                    return Err(EmuError::AndroidError("gRPC server sent GOAWAY".into()));
                }
                H2_FRAME_RST_STREAM if fsid == sid => {
                    let code = if payload.len() >= 4 {
                        u32::from_be_bytes([payload[0], payload[1], payload[2], payload[3]])
                    } else {
                        0
                    };
                    return Err(EmuError::AndroidError(format!(
                        "gRPC stream reset (code={code}) on {path}"
                    )));
                }
                H2_FRAME_DATA if fsid == sid => {
                    let len = payload.len() as u32;
                    if len > 0 {
                        self.conn_window_consumed = self.conn_window_consumed.saturating_add(len);
                        stream_win_consumed = stream_win_consumed.saturating_add(len);
                        if self.conn_window_consumed >= H2_WINDOW_UPDATE_THRESHOLD {
                            let inc = self.conn_window_consumed;
                            self.conn_window_consumed = 0;
                            self.send_window_update(0, inc)?;
                        }
                        if stream_win_consumed >= H2_WINDOW_UPDATE_THRESHOLD
                            && flags & H2_FLAG_END_STREAM == 0
                        {
                            let inc = stream_win_consumed;
                            stream_win_consumed = 0;
                            self.send_window_update(sid, inc)?;
                        }
                        grpc_buf.extend_from_slice(&payload);
                    }
                    if let Some(msg) = pop_grpc_message(&mut grpc_buf)? {
                        result_msg = Some(msg);
                    }
                    if flags & H2_FLAG_END_STREAM != 0 {
                        break;
                    }
                }
                H2_FRAME_HEADERS if fsid == sid && flags & H2_FLAG_END_STREAM != 0 => {
                    break;
                }
                _ => {}
            }
        }

        if self.conn_window_consumed > 0 {
            let inc = self.conn_window_consumed;
            self.conn_window_consumed = 0;
            let _ = self.send_window_update(0, inc);
        }

        Ok(result_msg.unwrap_or_default())
    }
}

/// Thread-safe persistent unary gRPC client for `EmulatorController` input RPCs.
pub struct GrpcEmuClient {
    port: u16,
    unary_conn: Mutex<Option<H2Conn>>,
}

impl GrpcEmuClient {
    /// Creates a client bound to `127.0.0.1:<port>` (connects lazily on first call).
    pub fn new(port: u16) -> Self {
        Self {
            port,
            unary_conn: Mutex::new(None),
        }
    }

    /// Connects eagerly to verify the gRPC server is listening.
    pub fn connect(port: u16, timeout: Duration) -> Result<Self, EmuError> {
        let conn = H2Conn::connect(port, timeout)?;
        Ok(Self {
            port,
            unary_conn: Mutex::new(Some(conn)),
        })
    }

    /// Returns the localhost TCP port.
    pub fn port(&self) -> u16 {
        self.port
    }

    /// Sends a single `KeyboardEvent` using Linux evdev keycodes.
    pub fn send_key_evdev(
        &self,
        evdev_code: i32,
        event_type: GrpcKeyEventType,
    ) -> Result<(), EmuError> {
        let req = encode_keyboard_event(evdev_code, event_type);
        let _ = self.unary_call_retrying(RPC_SEND_KEY, &req)?;
        Ok(())
    }

    /// Sends a single-contact `TouchEvent` at absolute screen pixels `(x, y)`.
    pub fn send_touch_px(&self, x: i32, y: i32, pressed: bool) -> Result<(), EmuError> {
        let req = encode_touch_event(x, y, pressed);
        let _ = self.unary_call_retrying(RPC_SEND_TOUCH, &req)?;
        Ok(())
    }

    /// Sends a simulated GSM `PhoneCall` via `EmulatorController/sendPhone`.
    pub fn send_phone_call(&self, number: &str, op: GrpcPhoneOp) -> Result<(), EmuError> {
        let clean_num = number.trim();
        if clean_num.is_empty() {
            return Err(EmuError::AndroidError(
                "gRPC sendPhone number cannot be empty".into(),
            ));
        }
        let req = encode_phone_call(clean_num, op);
        let resp = self.unary_call_retrying(RPC_SEND_PHONE, &req)?;
        check_phone_response("sendPhone", &resp)
    }

    /// Sends a simulated incoming SMS via `EmulatorController/sendSms`.
    pub fn send_sms(&self, sender: &str, text: &str) -> Result<(), EmuError> {
        let clean_sender = sender.trim();
        let clean_text = text.trim();
        if clean_sender.is_empty() {
            return Err(EmuError::AndroidError(
                "gRPC sendSms sender cannot be empty".into(),
            ));
        }
        if clean_text.is_empty() {
            return Err(EmuError::AndroidError(
                "gRPC sendSms text cannot be empty".into(),
            ));
        }
        let req = encode_sms_message(clean_sender, clean_text);
        let resp = self.unary_call_retrying(RPC_SEND_SMS, &req)?;
        check_phone_response("sendSms", &resp)
    }

    /// Fetches a single raw `RGBA8888` frame via `getScreenshot`.
    pub fn get_screenshot(&self, flip_vertical: bool) -> Result<Framebuffer, EmuError> {
        let req = encode_image_format(IMG_FORMAT_RGBA8888, None);
        let msg = self.unary_call_retrying(RPC_GET_SCREENSHOT, &req)?;
        let mut img = decode_image_message(&msg)?;
        let expected = (img.width as usize)
            .saturating_mul(img.height as usize)
            .saturating_mul(4);
        if expected == 0 || img.pixels.len() != expected {
            return Err(EmuError::AndroidError(format!(
                "gRPC getScreenshot empty or mismatched: {}x{}, {} bytes",
                img.width,
                img.height,
                img.pixels.len()
            )));
        }
        if flip_vertical {
            flip_rgba_vertical_inplace(&mut img.pixels, img.width, img.height);
        }
        force_opaque_alpha(&mut img.pixels);
        Ok(Framebuffer {
            width: img.width,
            height: img.height,
            pixels: img.pixels,
        })
    }

    /// Streams push-driven raw `RGBA8888` frames via `streamScreenshot` until `stop_flag` is set
    /// or the server closes the stream.
    ///
    /// When `shm_path` is `Some`, requests `ImageTransport.MMAP` backed by `file://<shm_path>`
    /// and reads raw pixels from RAM tmpfs on each frame notification.
    /// When `shm_path` is `None`, receives inline `RGBA8888` pixels over HTTP/2.
    pub fn stream_screenshot<F>(
        &self,
        shm_path: Option<&Path>,
        stop_flag: &AtomicBool,
        flip_vertical: bool,
        mut on_frame: F,
    ) -> Result<(), EmuError>
    where
        F: FnMut(u32, u32, Arc<[u8]>),
    {
        let mut conn = H2Conn::connect(self.port, Duration::from_secs(5))?;
        let _ = conn.stream.set_read_timeout(Some(Duration::from_millis(200)));

        let handle_uri = shm_path.map(|p| format!("file://{}", p.display()));
        let req = encode_image_format(IMG_FORMAT_RGBA8888, handle_uri.as_deref());
        let sid = conn.open_grpc_stream(RPC_STREAM_SCREENSHOT, &req)?;

        let mut grpc_buf = Vec::with_capacity(2 * 1024 * 1024);
        let mut stream_win_consumed = 0u32;

        while !stop_flag.load(Ordering::Acquire) {
            let (ftype, flags, fsid, payload) = match conn.read_frame_interruptible(stop_flag) {
                Ok(Some(frame)) => frame,
                Ok(None) => return Ok(()),
                Err(e) => {
                    return Err(EmuError::AndroidError(format!(
                        "gRPC streamScreenshot read failed: {e}"
                    )));
                }
            };

            match ftype {
                H2_FRAME_SETTINGS if flags & H2_FLAG_ACK == 0 => {
                    conn.send_settings_ack()?;
                }
                H2_FRAME_PING if flags & H2_FLAG_ACK == 0 => {
                    conn.send_ping_ack(&payload)?;
                }
                H2_FRAME_GOAWAY => {
                    return Err(EmuError::AndroidError(
                        "gRPC streamScreenshot received GOAWAY".into(),
                    ));
                }
                H2_FRAME_RST_STREAM if fsid == sid => {
                    let code = if payload.len() >= 4 {
                        u32::from_be_bytes([payload[0], payload[1], payload[2], payload[3]])
                    } else {
                        0
                    };
                    return Err(EmuError::AndroidError(format!(
                        "gRPC streamScreenshot reset (code={code})"
                    )));
                }
                H2_FRAME_DATA if fsid == sid => {
                    let len = payload.len() as u32;
                    if len > 0 {
                        conn.conn_window_consumed = conn.conn_window_consumed.saturating_add(len);
                        stream_win_consumed = stream_win_consumed.saturating_add(len);
                        if conn.conn_window_consumed >= H2_WINDOW_UPDATE_THRESHOLD {
                            let inc = conn.conn_window_consumed;
                            conn.conn_window_consumed = 0;
                            conn.send_window_update(0, inc)?;
                        }
                        if stream_win_consumed >= H2_WINDOW_UPDATE_THRESHOLD
                            && flags & H2_FLAG_END_STREAM == 0
                        {
                            let inc = stream_win_consumed;
                            stream_win_consumed = 0;
                            conn.send_window_update(sid, inc)?;
                        }
                        grpc_buf.extend_from_slice(&payload);
                    }

                    while let Some(msg) = pop_grpc_message(&mut grpc_buf)? {
                        let mut img = decode_image_message(&msg)?;
                        let expected = (img.width as usize)
                            .saturating_mul(img.height as usize)
                            .saturating_mul(4);
                        if expected == 0 {
                            // Empty frame indicates inactive/sleeping display.
                            on_frame(0, 0, Arc::from([]));
                            continue;
                        }
                        let mut pixels = if let Some(path) = shm_path {
                            let bytes = fs::read(path).map_err(|e| {
                                EmuError::AndroidError(format!(
                                    "failed reading gRPC MMAP buffer {}: {e}",
                                    path.display()
                                ))
                            })?;
                            if bytes.len() < expected {
                                continue;
                            }
                            if bytes.len() == expected {
                                bytes
                            } else {
                                bytes[..expected].to_vec()
                            }
                        } else if img.pixels.len() == expected {
                            std::mem::take(&mut img.pixels)
                        } else {
                            continue;
                        };

                        if flip_vertical {
                            flip_rgba_vertical_inplace(&mut pixels, img.width, img.height);
                        }
                        force_opaque_alpha(&mut pixels);
                        on_frame(img.width, img.height, Arc::from(pixels));
                    }

                    // Flush remaining flow-control credit right after draining messages.
                    if flags & H2_FLAG_END_STREAM != 0 {
                        return Ok(());
                    }
                    if conn.conn_window_consumed > 0 {
                        let inc = conn.conn_window_consumed;
                        conn.conn_window_consumed = 0;
                        conn.send_window_update(0, inc)?;
                    }
                    if stream_win_consumed > 0 {
                        let inc = stream_win_consumed;
                        stream_win_consumed = 0;
                        conn.send_window_update(sid, inc)?;
                    }
                }
                H2_FRAME_HEADERS if fsid == sid && flags & H2_FLAG_END_STREAM != 0 => {
                    return Ok(());
                }
                _ => {}
            }
        }
        Ok(())
    }

    fn unary_call_retrying(&self, path: &str, req_proto: &[u8]) -> Result<Vec<u8>, EmuError> {
        let mut guard = self
            .unary_conn
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        if guard.is_none() {
            *guard = Some(H2Conn::connect(self.port, Duration::from_secs(2))?);
        }
        let first_err = match guard.as_mut().unwrap().unary_call(path, req_proto) {
            Ok(msg) => return Ok(msg),
            Err(err) => err,
        };
        // Reconnect once if the idle HTTP/2 socket was dropped by the server.
        *guard = None;
        let mut fresh = H2Conn::connect(self.port, Duration::from_secs(2)).map_err(|_| first_err)?;
        let msg = fresh.unary_call(path, req_proto)?;
        *guard = Some(fresh);
        Ok(msg)
    }
}

fn read_exact_interruptible(
    reader: &mut impl Read,
    buf: &mut [u8],
    stop_flag: &AtomicBool,
) -> io::Result<bool> {
    let mut filled = 0usize;
    while filled < buf.len() {
        if stop_flag.load(Ordering::Acquire) {
            return Ok(false);
        }
        match reader.read(&mut buf[filled..]) {
            Ok(0) => {
                return Err(io::Error::new(
                    io::ErrorKind::UnexpectedEof,
                    format!(
                        "stream closed after {filled}/{} bytes",
                        buf.len()
                    ),
                ));
            }
            Ok(n) => {
                filled += n;
            }
            Err(ref e)
                if matches!(
                    e.kind(),
                    io::ErrorKind::TimedOut | io::ErrorKind::WouldBlock | io::ErrorKind::Interrupted
                ) =>
            {
                // Keep `filled` intact and continue reading so zero bytes are lost or misaligned.
                continue;
            }
            Err(e) => return Err(e),
        }
    }
    Ok(true)
}

fn push_h2_frame(out: &mut Vec<u8>, ftype: u8, flags: u8, sid: u32, payload: &[u8]) {
    let len = payload.len();
    out.push(((len >> 16) & 0xff) as u8);
    out.push(((len >> 8) & 0xff) as u8);
    out.push((len & 0xff) as u8);
    out.push(ftype);
    out.push(flags);
    out.extend_from_slice(&(sid & 0x7fff_ffff).to_be_bytes());
    out.extend_from_slice(payload);
}

fn push_hpack_literal(out: &mut Vec<u8>, name: &str, value: &str) {
    out.push(0x00); // literal header field without indexing, new name
    encode_varint_into(name.len() as u64, out);
    out.extend_from_slice(name.as_bytes());
    encode_varint_into(value.len() as u64, out);
    out.extend_from_slice(value.as_bytes());
}

fn pop_grpc_message(buf: &mut Vec<u8>) -> Result<Option<Vec<u8>>, EmuError> {
    if buf.len() < 5 {
        return Ok(None);
    }
    let compressed = buf[0];
    if compressed != 0 {
        return Err(EmuError::AndroidError(format!(
            "unsupported compressed gRPC message flag: {compressed}"
        )));
    }
    let msg_len = u32::from_be_bytes([buf[1], buf[2], buf[3], buf[4]]) as usize;
    if msg_len > MAX_GRPC_MSG_BYTES {
        return Err(EmuError::AndroidError(format!(
            "gRPC message exceeds max size: {msg_len} bytes"
        )));
    }
    if buf.len() < 5 + msg_len {
        return Ok(None);
    }
    let msg = buf[5..5 + msg_len].to_vec();
    buf.drain(..5 + msg_len);
    Ok(Some(msg))
}

fn encode_varint_into(mut n: u64, out: &mut Vec<u8>) {
    while n >= 0x80 {
        out.push(((n as u8) & 0x7f) | 0x80);
        n >>= 7;
    }
    out.push(n as u8);
}

fn encode_pb_varint(field_num: u32, val: u64, out: &mut Vec<u8>) {
    encode_varint_into((field_num as u64) << 3, out);
    encode_varint_into(val, out);
}

fn encode_pb_bytes(field_num: u32, bytes: &[u8], out: &mut Vec<u8>) {
    encode_varint_into(((field_num as u64) << 3) | 2, out);
    encode_varint_into(bytes.len() as u64, out);
    out.extend_from_slice(bytes);
}

fn decode_pb_varint(data: &[u8], pos: &mut usize) -> Result<u64, EmuError> {
    let mut val = 0u64;
    let mut shift = 0u32;
    loop {
        let Some(&b) = data.get(*pos) else {
            return Err(EmuError::AndroidError("truncated protobuf varint".into()));
        };
        *pos += 1;
        val |= ((b & 0x7f) as u64) << shift;
        if b & 0x80 == 0 {
            return Ok(val);
        }
        shift += 7;
        if shift >= 64 {
            return Err(EmuError::AndroidError("protobuf varint overflow".into()));
        }
    }
}

/// Encodes `ImageFormat { format, transport: optional MMAP file URI }`.
pub fn encode_image_format(format: u64, mmap_uri: Option<&str>) -> Vec<u8> {
    let mut out = Vec::with_capacity(64);
    encode_pb_varint(1, format, &mut out);
    if let Some(uri) = mmap_uri {
        let mut transport = Vec::with_capacity(uri.len() + 8);
        encode_pb_varint(1, TRANSPORT_CHANNEL_MMAP, &mut transport);
        encode_pb_bytes(2, uri.as_bytes(), &mut transport);
        encode_pb_bytes(6, &transport, &mut out);
    }
    out
}

/// Encodes `KeyboardEvent { codeType: Evdev, eventType, keyCode }`.
pub fn encode_keyboard_event(evdev_code: i32, event_type: GrpcKeyEventType) -> Vec<u8> {
    let mut out = Vec::with_capacity(16);
    encode_pb_varint(1, KEY_CODE_TYPE_EVDEV, &mut out);
    encode_pb_varint(2, event_type as u64, &mut out);
    encode_pb_varint(3, evdev_code as u64, &mut out);
    out
}

/// Encodes `TouchEvent { touches: [Touch { x, y, identifier: 0, pressure: 1024 or 0, touch_major: 16 or 0 }] }`.
pub fn encode_touch_event(x: i32, y: i32, pressed: bool) -> Vec<u8> {
    let mut touch = Vec::with_capacity(24);
    encode_pb_varint(1, x.max(0) as u64, &mut touch);
    encode_pb_varint(2, y.max(0) as u64, &mut touch);
    encode_pb_varint(3, 0, &mut touch); // identifier = 0
    encode_pb_varint(4, if pressed { 1024 } else { 0 }, &mut touch); // pressure (ABS_MT_PRESSURE 0..1024)
    encode_pb_varint(5, if pressed { 16 } else { 0 }, &mut touch); // touch_major
    let mut event = Vec::with_capacity(touch.len() + 4);
    encode_pb_bytes(1, &touch, &mut event);
    event
}

/// Encodes `PhoneCall { operation = 1, number = 2 }` per `emulator_controller.proto`.
pub fn encode_phone_call(number: &str, op: GrpcPhoneOp) -> Vec<u8> {
    let mut out = Vec::with_capacity(number.len() + 8);
    encode_pb_varint(1, op as u64, &mut out);
    encode_pb_bytes(2, number.as_bytes(), &mut out);
    out
}

/// Encodes `SmsMessage { srcAddress = 1, text = 2 }` per `emulator_controller.proto`.
pub fn encode_sms_message(sender: &str, text: &str) -> Vec<u8> {
    let mut out = Vec::with_capacity(sender.len() + text.len() + 8);
    encode_pb_bytes(1, sender.as_bytes(), &mut out);
    encode_pb_bytes(2, text.as_bytes(), &mut out);
    out
}

/// Decodes `PhoneResponse { response = 1 }` (`OK = 0` if empty or omitted in proto3).
pub fn decode_phone_response(data: &[u8]) -> Result<u64, EmuError> {
    let mut pos = 0usize;
    let mut code = 0u64;
    while pos < data.len() {
        let tag = decode_pb_varint(data, &mut pos)?;
        let field = (tag >> 3) as u32;
        let wire_type = (tag & 7) as u8;
        match wire_type {
            0 => {
                let val = decode_pb_varint(data, &mut pos)?;
                if field == 1 {
                    code = val;
                }
            }
            2 => {
                let len = decode_pb_varint(data, &mut pos)? as usize;
                pos = pos
                    .checked_add(len)
                    .filter(|&e| e <= data.len())
                    .ok_or_else(|| EmuError::AndroidError("truncated PhoneResponse bytes".into()))?;
            }
            1 => {
                pos = pos
                    .checked_add(8)
                    .filter(|&e| e <= data.len())
                    .ok_or_else(|| {
                        EmuError::AndroidError("truncated PhoneResponse fixed64".into())
                    })?;
            }
            5 => {
                pos = pos
                    .checked_add(4)
                    .filter(|&e| e <= data.len())
                    .ok_or_else(|| {
                        EmuError::AndroidError("truncated PhoneResponse fixed32".into())
                    })?;
            }
            other => {
                return Err(EmuError::AndroidError(format!(
                    "unsupported PhoneResponse wire type {other}"
                )));
            }
        }
    }
    Ok(code)
}

fn check_phone_response(rpc_name: &str, data: &[u8]) -> Result<(), EmuError> {
    let code = decode_phone_response(data)?;
    let label = match code {
        0 => return Ok(()),
        1 => "BadOperation",
        2 => "BadNumber",
        3 => "InvalidAction",
        4 => "ActionFailed",
        5 => "RadioOff",
        _ => "UnknownError",
    };
    Err(EmuError::AndroidError(format!(
        "gRPC {rpc_name} returned PhoneResponse.{label} ({code})"
    )))
}

/// Decodes an `Image` protobuf message returned by `getScreenshot` / `streamScreenshot`.
pub fn decode_image_message(data: &[u8]) -> Result<GrpcImage, EmuError> {
    let mut pos = 0usize;
    let mut deprecated_w = 0u32;
    let mut deprecated_h = 0u32;
    let mut fmt_w = 0u32;
    let mut fmt_h = 0u32;
    let mut format = 0u64;
    let mut seq = 0u32;
    let mut timestamp_us = 0u64;
    let mut pixels = Vec::new();

    while pos < data.len() {
        let tag = decode_pb_varint(data, &mut pos)?;
        let field = (tag >> 3) as u32;
        let wire_type = (tag & 7) as u8;
        match wire_type {
            0 => {
                let val = decode_pb_varint(data, &mut pos)?;
                match field {
                    2 => deprecated_w = val as u32,
                    3 => deprecated_h = val as u32,
                    5 => seq = val as u32,
                    6 => timestamp_us = val,
                    _ => {}
                }
            }
            2 => {
                let len = decode_pb_varint(data, &mut pos)? as usize;
                let end = pos
                    .checked_add(len)
                    .filter(|&e| e <= data.len())
                    .ok_or_else(|| EmuError::AndroidError("truncated protobuf bytes field".into()))?;
                let slice = &data[pos..end];
                pos = end;
                match field {
                    1 => {
                        let (f, w, h) = decode_image_format_message(slice)?;
                        format = f;
                        fmt_w = w;
                        fmt_h = h;
                    }
                    4 => pixels = slice.to_vec(),
                    _ => {}
                }
            }
            1 => {
                pos = pos
                    .checked_add(8)
                    .filter(|&e| e <= data.len())
                    .ok_or_else(|| EmuError::AndroidError("truncated protobuf fixed64".into()))?;
            }
            5 => {
                pos = pos
                    .checked_add(4)
                    .filter(|&e| e <= data.len())
                    .ok_or_else(|| EmuError::AndroidError("truncated protobuf fixed32".into()))?;
            }
            other => {
                return Err(EmuError::AndroidError(format!(
                    "unsupported protobuf wire type {other} on field {field}"
                )));
            }
        }
    }

    Ok(GrpcImage {
        width: if fmt_w > 0 { fmt_w } else { deprecated_w },
        height: if fmt_h > 0 { fmt_h } else { deprecated_h },
        format,
        seq,
        timestamp_us,
        pixels,
    })
}

fn decode_image_format_message(data: &[u8]) -> Result<(u64, u32, u32), EmuError> {
    let mut pos = 0usize;
    let mut format = 0u64;
    let mut width = 0u32;
    let mut height = 0u32;
    while pos < data.len() {
        let tag = decode_pb_varint(data, &mut pos)?;
        let field = (tag >> 3) as u32;
        let wire_type = (tag & 7) as u8;
        match wire_type {
            0 => {
                let val = decode_pb_varint(data, &mut pos)?;
                match field {
                    1 => format = val,
                    3 => width = val as u32,
                    4 => height = val as u32,
                    _ => {}
                }
            }
            2 => {
                let len = decode_pb_varint(data, &mut pos)? as usize;
                pos = pos
                    .checked_add(len)
                    .filter(|&e| e <= data.len())
                    .ok_or_else(|| EmuError::AndroidError("truncated ImageFormat bytes".into()))?;
            }
            1 => {
                pos = pos
                    .checked_add(8)
                    .filter(|&e| e <= data.len())
                    .ok_or_else(|| EmuError::AndroidError("truncated ImageFormat fixed64".into()))?;
            }
            5 => {
                pos = pos
                    .checked_add(4)
                    .filter(|&e| e <= data.len())
                    .ok_or_else(|| EmuError::AndroidError("truncated ImageFormat fixed32".into()))?;
            }
            other => {
                return Err(EmuError::AndroidError(format!(
                    "unsupported ImageFormat wire type {other}"
                )));
            }
        }
    }
    Ok((format, width, height))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn build_mock_image_msg(w: u32, h: u32, seq: u32, pixels: &[u8]) -> Vec<u8> {
        let mut fmt = Vec::new();
        encode_pb_varint(1, IMG_FORMAT_RGBA8888, &mut fmt);
        encode_pb_varint(3, w as u64, &mut fmt);
        encode_pb_varint(4, h as u64, &mut fmt);
        let mut msg = Vec::new();
        encode_pb_bytes(1, &fmt, &mut msg);
        encode_pb_bytes(4, pixels, &mut msg);
        encode_pb_varint(5, seq as u64, &mut msg);
        msg
    }

    fn read_h2_frame_raw(sock: &mut TcpStream) -> (u8, u8, u32, Vec<u8>) {
        let mut hdr = [0u8; 9];
        sock.read_exact(&mut hdr).unwrap();
        let len = ((hdr[0] as usize) << 16) | ((hdr[1] as usize) << 8) | (hdr[2] as usize);
        let ftype = hdr[3];
        let flags = hdr[4];
        let sid = u32::from_be_bytes([hdr[5], hdr[6], hdr[7], hdr[8]]) & 0x7fff_ffff;
        let mut payload = vec![0u8; len];
        if len > 0 {
            sock.read_exact(&mut payload).unwrap();
        }
        (ftype, flags, sid, payload)
    }

    #[test]
    fn protobuf_roundtrip_and_row_flip() {
        let pixels = vec![
            10, 20, 30, 100, 40, 50, 60, 120, // row 0 (top)
            70, 80, 90, 140, 100, 110, 120, 160, // row 1 (bottom)
        ];
        let encoded = build_mock_image_msg(2, 2, 7, &pixels);
        let decoded = decode_image_message(&encoded).expect("decode Image");
        assert_eq!(decoded.width, 2);
        assert_eq!(decoded.height, 2);
        assert_eq!(decoded.format, IMG_FORMAT_RGBA8888);
        assert_eq!(decoded.seq, 7);
        assert_eq!(decoded.pixels, pixels);

        let mut flipped = decoded.pixels.clone();
        flip_rgba_vertical_inplace(&mut flipped, 2, 2);
        force_opaque_alpha(&mut flipped);
        assert_eq!(
            flipped,
            vec![
                70, 80, 90, 255, 100, 110, 120, 255,
                10, 20, 30, 255, 40, 50, 60, 255,
            ]
        );
    }

    #[test]
    fn keysym_and_evdev_code_mapping() {
        assert_eq!(x11_keysym_to_evdev_code(0xff50), Some(102));
        assert_eq!(x11_keysym_to_evdev_code(0xff1b), Some(158));
        assert_eq!(x11_keysym_to_evdev_code(0xff67), Some(139));
        assert_eq!(x11_keysym_to_evdev_code(0xff52), Some(115));
        assert_eq!(x11_keysym_to_evdev_code(0xff54), Some(114));
        assert_eq!(x11_keysym_to_evdev_code(0x1008ff2a), Some(116));
        assert_eq!(x11_keysym_to_evdev_code(0x0041), None);
        assert_eq!(evdev_name_to_code("KEY_POWER"), Some(116));
        assert_eq!(evdev_name_to_code("KEY_UNKNOWN"), None);
    }

    #[test]
    fn mock_h2c_stream_screenshot_handles_large_frames_and_window_update() {
        let listener = TcpListener::bind("127.0.0.1:0").expect("bind mock h2c");
        let port = listener.local_addr().unwrap().port();

        // 128x256 RGBA8 = 131,072 bytes (> 64 KiB default HTTP/2 window!).
        let w = 128u32;
        let h = 256u32;
        let frame_a: Vec<u8> = (0..(w * h * 4)).map(|i| (i % 251) as u8).collect();
        let frame_b: Vec<u8> = (0..(w * h * 4)).map(|i| ((i + 77) % 251) as u8).collect();
        let msg_a = build_mock_image_msg(w, h, 0, &frame_a);
        let msg_b = build_mock_image_msg(w, h, 1, &frame_b);

        let server = thread::spawn(move || {
            let (mut sock, _) = listener.accept().expect("accept");
            let mut preface = [0u8; H2_CLIENT_PREFACE.len()];
            sock.read_exact(&mut preface).unwrap();
            assert_eq!(&preface, H2_CLIENT_PREFACE);

            // Read SETTINGS, WINDOW_UPDATE, HEADERS, DATA.
            let mut saw_win_update = false;
            let stream_id = loop {
                let (ft, fl, sid, _pl) = read_h2_frame_raw(&mut sock);
                if ft == H2_FRAME_WINDOW_UPDATE && sid == 0 {
                    saw_win_update = true;
                }
                if ft == H2_FRAME_DATA && fl & H2_FLAG_END_STREAM != 0 {
                    break sid;
                }
            };
            assert!(saw_win_update, "client must send stream-0 WINDOW_UPDATE");
            assert_eq!(stream_id, 1);

            let mut reply = Vec::new();
            push_h2_frame(&mut reply, H2_FRAME_SETTINGS, 0, 0, &[]);
            push_h2_frame(&mut reply, H2_FRAME_PING, 0, 0, b"12345678");
            push_h2_frame(&mut reply, H2_FRAME_HEADERS, H2_FLAG_END_HEADERS, 1, &[0x88]);
            for (idx, msg) in [msg_a, msg_b].iter().enumerate() {
                let mut grpc = Vec::with_capacity(5 + msg.len());
                grpc.push(0);
                grpc.extend_from_slice(&(msg.len() as u32).to_be_bytes());
                grpc.extend_from_slice(msg);
                for (ci, chunk) in grpc.chunks(32 * 1024).enumerate() {
                    let is_last = idx == 1 && (ci + 1) * 32 * 1024 >= grpc.len();
                    let flags = if is_last { H2_FLAG_END_STREAM } else { 0 };
                    push_h2_frame(&mut reply, H2_FRAME_DATA, flags, 1, chunk);
                }
            }
            sock.write_all(&reply).unwrap();
            sock.flush().unwrap();
            let _ = sock.shutdown(std::net::Shutdown::Write);
            let mut drain = [0u8; 4096];
            while sock.read(&mut drain).unwrap_or(0) > 0 {}
        });

        let client = GrpcEmuClient::new(port);
        let stop = AtomicBool::new(false);
        let mut received = Vec::new();
        client
            .stream_screenshot(None, &stop, false, |fw, fh, px| {
                received.push((fw, fh, px.len(), px[0], px[3]));
            })
            .expect("stream_screenshot");
        server.join().unwrap();

        assert_eq!(received.len(), 2);
        assert_eq!(received[0], (w, h, (w * h * 4) as usize, 0, 255));
        assert_eq!(received[1], (w, h, (w * h * 4) as usize, 77, 255));
    }

    #[test]
    fn mock_h2c_unary_send_key_and_touch() {
        let listener = TcpListener::bind("127.0.0.1:0").expect("bind mock h2c");
        let port = listener.local_addr().unwrap().port();

        let server = thread::spawn(move || {
            let (mut sock, _) = listener.accept().expect("accept");
            let mut preface = [0u8; H2_CLIENT_PREFACE.len()];
            sock.read_exact(&mut preface).unwrap();
            let mut rpcs = 0usize;
            while rpcs < 2 {
                let (ft, fl, sid, _pl) = read_h2_frame_raw(&mut sock);
                if ft == H2_FRAME_DATA && fl & H2_FLAG_END_STREAM != 0 {
                    rpcs += 1;
                    let mut reply = Vec::new();
                    push_h2_frame(&mut reply, H2_FRAME_HEADERS, H2_FLAG_END_HEADERS, sid, &[0x88]);
                    let empty_grpc = [0u8, 0, 0, 0, 0];
                    push_h2_frame(&mut reply, H2_FRAME_DATA, H2_FLAG_END_STREAM, sid, &empty_grpc);
                    sock.write_all(&reply).unwrap();
                    sock.flush().unwrap();
                }
            }
        });

        let client = GrpcEmuClient::connect(port, Duration::from_secs(2)).expect("connect");
        client
            .send_key_evdev(102, GrpcKeyEventType::KeyPress)
            .expect("sendKey");
        client.send_touch_px(240, 400, true).expect("sendTouch");
        server.join().unwrap();
    }

    #[test]
    fn encode_touch_event_sets_expected_protobuf_fields() {
        let down = encode_touch_event(360, 640, true);
        let up = encode_touch_event(-5, 1280, false);

        fn parse_touch(event: &[u8]) -> (u64, u64, u64, u64, u64) {
            let mut pos = 0usize;
            let tag = decode_pb_varint(event, &mut pos).unwrap();
            assert_eq!(tag, (1 << 3) | 2); // repeated Touch touches = 1
            let len = decode_pb_varint(event, &mut pos).unwrap() as usize;
            let touch = &event[pos..pos + len];
            let (mut x, mut y, mut id, mut pressure, mut touch_major) = (0, 0, 99, 99, 99);
            let mut tpos = 0usize;
            while tpos < touch.len() {
                let t = decode_pb_varint(touch, &mut tpos).unwrap();
                let v = decode_pb_varint(touch, &mut tpos).unwrap();
                match t >> 3 {
                    1 => x = v,
                    2 => y = v,
                    3 => id = v,
                    4 => pressure = v,
                    5 => touch_major = v,
                    other => panic!("unexpected Touch field {other}"),
                }
            }
            (x, y, id, pressure, touch_major)
        }

        assert_eq!(parse_touch(&down), (360, 640, 0, 1024, 16));
        assert_eq!(parse_touch(&up), (0, 1280, 0, 0, 0));
    }

    #[test]
    fn mock_h2c_stream_screenshot_survives_partial_header_and_payload_timeouts() {
        let listener = TcpListener::bind("127.0.0.1:0").expect("bind mock h2c");
        let port = listener.local_addr().unwrap().port();

        // Exact Galaxy S III (GT-I9300) frame size: 720x1280x4 = 3,686,400 bytes!
        let w = 720u32;
        let h = 1280u32;
        let px_len = (w * h * 4) as usize;
        let frame_a: Vec<u8> = (0..px_len).map(|i| ((i * 3) % 251) as u8).collect();
        let frame_b: Vec<u8> = (0..px_len).map(|i| ((i * 5 + 19) % 251) as u8).collect();
        let msg_a = build_mock_image_msg(w, h, 0, &frame_a);
        let msg_b = build_mock_image_msg(w, h, 1, &frame_b);

        let expected_a = frame_a.clone();
        let expected_b = frame_b.clone();

        let server = thread::spawn(move || {
            let (mut sock, _) = listener.accept().expect("accept");
            let mut preface = [0u8; H2_CLIENT_PREFACE.len()];
            sock.read_exact(&mut preface).unwrap();
            let stream_id = loop {
                let (ft, fl, sid, _pl) = read_h2_frame_raw(&mut sock);
                if ft == H2_FRAME_DATA && fl & H2_FLAG_END_STREAM != 0 {
                    break sid;
                }
            };
            assert_eq!(stream_id, 1);

            let mut reply = Vec::new();
            push_h2_frame(&mut reply, H2_FRAME_HEADERS, H2_FLAG_END_HEADERS, 1, &[0x88]);
            sock.write_all(&reply).unwrap();
            sock.flush().unwrap();

            // Build DATA frames for both full 3.68 MB messages (1 MiB max H2 frame size).
            let mut data_stream = Vec::new();
            for (idx, msg) in [msg_a, msg_b].iter().enumerate() {
                let mut grpc = Vec::with_capacity(5 + msg.len());
                grpc.push(0);
                grpc.extend_from_slice(&(msg.len() as u32).to_be_bytes());
                grpc.extend_from_slice(msg);
                let chunks: Vec<&[u8]> = grpc.chunks(H2_MAX_FRAME_SIZE as usize).collect();
                for (ci, chunk) in chunks.iter().enumerate() {
                    let is_last = idx == 1 && ci + 1 == chunks.len();
                    let flags = if is_last { H2_FLAG_END_STREAM } else { 0 };
                    push_h2_frame(&mut data_stream, H2_FRAME_DATA, flags, 1, chunk);
                }
            }

            // Deliberately trickle bytes across >200ms socket read timeouts:
            // 1) split inside the VERY FIRST 9-byte H2 frame header (at byte 3)
            sock.write_all(&data_stream[..3]).unwrap();
            sock.flush().unwrap();
            thread::sleep(Duration::from_millis(260));

            // 2) finish first header and split partway through the first 1 MiB DATA payload
            sock.write_all(&data_stream[3..50_000]).unwrap();
            sock.flush().unwrap();
            thread::sleep(Duration::from_millis(260));

            // 3) split across another timeout mid-second-frame
            let mid = data_stream.len() / 2 + 4; // misaligned inside a header/payload
            sock.write_all(&data_stream[50_000..mid]).unwrap();
            sock.flush().unwrap();
            thread::sleep(Duration::from_millis(260));

            // 4) send the remainder
            sock.write_all(&data_stream[mid..]).unwrap();
            sock.flush().unwrap();
            let _ = sock.shutdown(std::net::Shutdown::Write);
            let mut drain = [0u8; 4096];
            while sock.read(&mut drain).unwrap_or(0) > 0 {}
        });

        let client = GrpcEmuClient::new(port);
        let stop = AtomicBool::new(false);
        let mut received: Vec<(u32, u32, Arc<[u8]>)> = Vec::new();
        client
            .stream_screenshot(None, &stop, false, |fw, fh, px| {
                received.push((fw, fh, px));
            })
            .expect("stream_screenshot must survive partial header/payload timeouts");
        server.join().unwrap();

        assert_eq!(received.len(), 2);
        assert_eq!(received[0].0, w);
        assert_eq!(received[0].1, h);
        assert_eq!(received[0].2.len(), px_len);
        assert_eq!(received[1].0, w);
        assert_eq!(received[1].1, h);
        assert_eq!(received[1].2.len(), px_len);

        // Verify byte-for-byte integrity (with alpha forced to 255).
        for (idx, expected) in [(0, &expected_a), (1, &expected_b)] {
            let actual = &received[idx].2;
            for (i, (&a, &e)) in actual.iter().zip(expected.iter()).enumerate() {
                let want = if i % 4 == 3 { 255 } else { e };
                assert_eq!(a, want, "frame {idx} byte mismatch at offset {i}");
            }
        }
    }

    #[test]
    fn encode_phone_call_and_sms_message_set_expected_protobuf_fields() {
        fn parse_phone_call(msg: &[u8]) -> (Option<u64>, Option<String>) {
            let mut pos = 0usize;
            let mut op = None;
            let mut number = None;
            while pos < msg.len() {
                let tag = decode_pb_varint(msg, &mut pos).unwrap();
                let field = tag >> 3;
                let wire = tag & 7;
                match (field, wire) {
                    (1, 0) => op = Some(decode_pb_varint(msg, &mut pos).unwrap()),
                    (2, 2) => {
                        let len = decode_pb_varint(msg, &mut pos).unwrap() as usize;
                        number = Some(String::from_utf8(msg[pos..pos + len].to_vec()).unwrap());
                        pos += len;
                    }
                    other => panic!("unexpected PhoneCall field/wire {other:?}"),
                }
            }
            (op, number)
        }

        fn parse_sms(msg: &[u8]) -> (Option<String>, Option<String>) {
            let mut pos = 0usize;
            let mut src = None;
            let mut text = None;
            while pos < msg.len() {
                let tag = decode_pb_varint(msg, &mut pos).unwrap();
                let field = tag >> 3;
                let wire = tag & 7;
                match (field, wire) {
                    (1, 2) => {
                        let len = decode_pb_varint(msg, &mut pos).unwrap() as usize;
                        src = Some(String::from_utf8(msg[pos..pos + len].to_vec()).unwrap());
                        pos += len;
                    }
                    (2, 2) => {
                        let len = decode_pb_varint(msg, &mut pos).unwrap() as usize;
                        text = Some(String::from_utf8(msg[pos..pos + len].to_vec()).unwrap());
                        pos += len;
                    }
                    other => panic!("unexpected SmsMessage field/wire {other:?}"),
                }
            }
            (src, text)
        }

        for (op, expected_num) in [
            (GrpcPhoneOp::Init, 0u64),
            (GrpcPhoneOp::Accept, 1),
            (GrpcPhoneOp::Reject, 2),
            (GrpcPhoneOp::RejectBusy, 3),
            (GrpcPhoneOp::Terminate, 4),
            (GrpcPhoneOp::Hold, 5),
            (GrpcPhoneOp::Unhold, 6),
        ] {
            let encoded = encode_phone_call("+15550199", op);
            let (got_op, got_num) = parse_phone_call(&encoded);
            assert_eq!(got_op, Some(expected_num));
            assert_eq!(got_num.as_deref(), Some("+15550199"));
        }

        let sms = encode_sms_message("+15550199", "Welcome to WIZard TouchWiz!");
        let (got_src, got_text) = parse_sms(&sms);
        assert_eq!(got_src.as_deref(), Some("+15550199"));
        assert_eq!(got_text.as_deref(), Some("Welcome to WIZard TouchWiz!"));

        // PhoneResponse decode checks
        assert_eq!(decode_phone_response(&[]).unwrap(), 0);
        let mut ok_resp = Vec::new();
        encode_pb_varint(1, 0, &mut ok_resp);
        assert!(check_phone_response("sendPhone", &ok_resp).is_ok());
        let mut radio_off = Vec::new();
        encode_pb_varint(1, 5, &mut radio_off);
        let err = check_phone_response("sendSms", &radio_off).unwrap_err();
        assert!(err.to_string().contains("RadioOff"));
    }

    #[test]
    fn mock_h2c_unary_send_phone_and_sms() {
        let listener = TcpListener::bind("127.0.0.1:0").expect("bind mock h2c");
        let port = listener.local_addr().unwrap().port();

        let server = thread::spawn(move || {
            let (mut sock, _) = listener.accept().expect("accept");
            let mut preface = [0u8; H2_CLIENT_PREFACE.len()];
            sock.read_exact(&mut preface).unwrap();

            let mut received: Vec<(Vec<u8>, Vec<u8>)> = Vec::new();
            let mut last_headers = Vec::new();
            let mut rpcs = 0usize;
            while rpcs < 3 {
                let (ft, fl, sid, pl) = read_h2_frame_raw(&mut sock);
                if ft == H2_FRAME_HEADERS {
                    last_headers = pl;
                } else if ft == H2_FRAME_DATA && fl & H2_FLAG_END_STREAM != 0 {
                    rpcs += 1;
                    // Strip 5-byte gRPC frame prefix.
                    assert!(pl.len() >= 5);
                    assert_eq!(pl[0], 0);
                    let msg_len = u32::from_be_bytes([pl[1], pl[2], pl[3], pl[4]]) as usize;
                    received.push((last_headers.clone(), pl[5..5 + msg_len].to_vec()));

                    let mut resp_pb = Vec::new();
                    if rpcs == 3 {
                        // Return PhoneResponse.InvalidAction (3) on the 3rd RPC.
                        encode_pb_varint(1, 3, &mut resp_pb);
                    } else {
                        encode_pb_varint(1, 0, &mut resp_pb);
                    }
                    let mut grpc = Vec::with_capacity(5 + resp_pb.len());
                    grpc.push(0);
                    grpc.extend_from_slice(&(resp_pb.len() as u32).to_be_bytes());
                    grpc.extend_from_slice(&resp_pb);

                    let mut reply = Vec::new();
                    push_h2_frame(&mut reply, H2_FRAME_HEADERS, H2_FLAG_END_HEADERS, sid, &[0x88]);
                    push_h2_frame(&mut reply, H2_FRAME_DATA, H2_FLAG_END_STREAM, sid, &grpc);
                    sock.write_all(&reply).unwrap();
                    sock.flush().unwrap();
                }
            }
            received
        });

        let client = GrpcEmuClient::connect(port, Duration::from_secs(2)).expect("connect");
        client
            .send_phone_call("+15550199", GrpcPhoneOp::Init)
            .expect("sendPhone Init");
        client
            .send_sms("+15550199", "Welcome to WIZard TouchWiz!")
            .expect("sendSms");
        let err = client
            .send_phone_call("+15550199", GrpcPhoneOp::Terminate)
            .expect_err("expected InvalidAction error");
        assert!(err.to_string().contains("InvalidAction"));

        let received = server.join().unwrap();
        assert_eq!(received.len(), 3);
        let hdr0 = String::from_utf8_lossy(&received[0].0);
        let hdr1 = String::from_utf8_lossy(&received[1].0);
        let hdr2 = String::from_utf8_lossy(&received[2].0);
        assert!(hdr0.contains(RPC_SEND_PHONE));
        assert!(hdr1.contains(RPC_SEND_SMS));
        assert!(hdr2.contains(RPC_SEND_PHONE));
        assert_eq!(received[0].1, encode_phone_call("+15550199", GrpcPhoneOp::Init));
        assert_eq!(
            received[1].1,
            encode_sms_message("+15550199", "Welcome to WIZard TouchWiz!")
        );
        assert_eq!(
            received[2].1,
            encode_phone_call("+15550199", GrpcPhoneOp::Terminate)
        );
    }
}
