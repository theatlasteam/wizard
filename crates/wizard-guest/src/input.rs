//! Non-blocking Linux evdev input reader (`/dev/input/event*`).

use std::ffi::{CString, c_void};
use std::fs;
use std::path::PathBuf;

const O_RDONLY: i32 = 0;
const O_NONBLOCK: i32 = 0x800; // aarch64 Linux O_NONBLOCK

// Linux input event types
const EV_SYN: u16 = 0x00;
const EV_KEY: u16 = 0x01;
const EV_REL: u16 = 0x02;
const EV_ABS: u16 = 0x03;

// Linux key/button codes
pub const KEY_ESC: u16 = 1;
pub const KEY_1: u16 = 2;
pub const KEY_2: u16 = 3;
pub const KEY_3: u16 = 4;
pub const KEY_4: u16 = 5;
pub const KEY_HOME: u16 = 102;
pub const KEY_POWER: u16 = 116;
pub const KEY_BACK: u16 = 158;
pub const BTN_LEFT: u16 = 0x110;
pub const BTN_TOUCH: u16 = 0x14a;

// Linux axis codes
const REL_X: u16 = 0x00;
const REL_Y: u16 = 0x01;
const ABS_X: u16 = 0x00;
const ABS_Y: u16 = 0x01;
const ABS_MT_POSITION_X: u16 = 0x35;
const ABS_MT_POSITION_Y: u16 = 0x36;

// _IOR('E', 0x40 + abs, struct input_absinfo) where sizeof(input_absinfo) == 24
const fn eviocgabs(abs: u32) -> u64 {
    (2u64 << 30) | (24u64 << 16) | ((b'E' as u64) << 8) | (0x40 + abs as u64)
}

// _IOC(_IOC_READ, 'E', 0x06, len)
const fn eviocgname(len: u64) -> u64 {
    (2u64 << 30) | (len << 16) | ((b'E' as u64) << 8) | 0x06
}

unsafe extern "C" {
    fn open(path: *const u8, oflag: i32, ...) -> i32;
    fn close(fd: i32) -> i32;
    fn read(fd: i32, buf: *mut c_void, count: usize) -> isize;
    fn ioctl(fd: i32, request: u64, ...) -> i32;
}

/// 64-bit Linux `struct input_event` (24 bytes on ARM64).
#[repr(C)]
#[derive(Debug, Clone, Copy, Default)]
pub struct InputEvent {
    pub tv_sec: i64,
    pub tv_usec: i64,
    pub type_: u16,
    pub code: u16,
    pub value: i32,
}

/// Linux `struct input_absinfo` (24 bytes).
#[repr(C)]
#[derive(Debug, Clone, Copy, Default)]
struct InputAbsInfo {
    value: i32,
    minimum: i32,
    maximum: i32,
    fuzz: i32,
    flat: i32,
    resolution: i32,
}

/// High-level normalized input event consumed by the UI layer.
#[derive(Debug, Clone, Copy)]
pub enum GuestEvent {
    PointerMove { x: i32, y: i32 },
    PointerDown { x: i32, y: i32 },
    PointerUp,
    KeyPress { code: u16 },
}

struct EvdevDevice {
    path: String,
    name: String,
    fd: i32,
    abs_x_min: i32,
    abs_x_max: i32,
    abs_y_min: i32,
    abs_y_max: i32,
    has_abs: bool,
}

impl Drop for EvdevDevice {
    fn drop(&mut self) {
        if self.fd >= 0 {
            unsafe { close(self.fd) };
        }
    }
}

/// Manages all discovered `/dev/input/event*` devices in non-blocking mode.
pub struct InputManager {
    devices: Vec<EvdevDevice>,
    screen_w: i32,
    screen_h: i32,
    pub cursor_x: i32,
    pub cursor_y: i32,
    pub pointer_down: bool,
    pub tap_count: u64,
    pub event_count: u64,
    pub last_key: Option<u16>,
    pending_move: bool,
}

impl InputManager {
    pub fn new(screen_w: u32, screen_h: u32) -> Self {
        let w = screen_w.max(1) as i32;
        let h = screen_h.max(1) as i32;
        let mut mgr = Self {
            devices: Vec::new(),
            screen_w: w,
            screen_h: h,
            cursor_x: w / 2,
            cursor_y: h / 2,
            pointer_down: false,
            tap_count: 0,
            event_count: 0,
            last_key: None,
            pending_move: false,
        };
        mgr.rescan();
        mgr
    }

    /// Discovers any new `/dev/input/event*` nodes not already opened.
    pub fn rescan(&mut self) {
        let Ok(entries) = fs::read_dir("/dev/input") else {
            return;
        };
        let mut paths: Vec<PathBuf> = entries
            .filter_map(Result::ok)
            .map(|e| e.path())
            .filter(|p| {
                p.file_name()
                    .and_then(|n| n.to_str())
                    .is_some_and(|s| s.starts_with("event"))
            })
            .collect();
        paths.sort();

        for path in paths {
            let path_str = path.to_string_lossy().into_owned();
            if self.devices.iter().any(|d| d.path == path_str) {
                continue;
            }
            let Ok(c_path) = CString::new(path_str.as_str()) else {
                continue;
            };
            let fd = unsafe { open(c_path.as_ptr().cast::<u8>(), O_RDONLY | O_NONBLOCK) };
            if fd < 0 {
                continue;
            }

            let mut name_buf = [0u8; 64];
            let name = if unsafe {
                ioctl(fd, eviocgname(name_buf.len() as u64), name_buf.as_mut_ptr())
            } >= 0
            {
                let end = name_buf
                    .iter()
                    .position(|&b| b == 0)
                    .unwrap_or(name_buf.len());
                String::from_utf8_lossy(&name_buf[..end]).trim().to_string()
            } else {
                "evdev".to_string()
            };

            let mut abs_x = InputAbsInfo::default();
            let mut abs_y = InputAbsInfo::default();
            let ok_x = unsafe { ioctl(fd, eviocgabs(ABS_X as u32), &mut abs_x) } >= 0
                && abs_x.maximum > abs_x.minimum;
            let ok_y = unsafe { ioctl(fd, eviocgabs(ABS_Y as u32), &mut abs_y) } >= 0
                && abs_y.maximum > abs_y.minimum;

            let (abs_x_min, abs_x_max) = if ok_x {
                (abs_x.minimum, abs_x.maximum)
            } else {
                (0, 32767)
            };
            let (abs_y_min, abs_y_max) = if ok_y {
                (abs_y.minimum, abs_y.maximum)
            } else {
                (0, 32767)
            };

            self.devices.push(EvdevDevice {
                path: path_str,
                name,
                fd,
                abs_x_min,
                abs_x_max,
                abs_y_min,
                abs_y_max,
                has_abs: ok_x && ok_y,
            });
        }
    }

    /// Returns descriptions of all opened evdev devices.
    pub fn device_summaries(&self) -> Vec<String> {
        self.devices
            .iter()
            .map(|d| {
                let short = d.path.rsplit('/').next().unwrap_or(&d.path);
                if d.has_abs {
                    format!("{short}: {} (ABS {}x{})", d.name, d.abs_x_max, d.abs_y_max)
                } else {
                    format!("{short}: {}", d.name)
                }
            })
            .collect()
    }

    pub fn device_count(&self) -> usize {
        self.devices.len()
    }

    /// Drains all currently queued events across every open evdev device.
    pub fn poll(&mut self) -> Vec<GuestEvent> {
        let mut out = Vec::new();
        let ev_size = core::mem::size_of::<InputEvent>();
        let mut raw = [InputEvent::default(); 32];

        for dev_idx in 0..self.devices.len() {
            loop {
                let fd = self.devices[dev_idx].fd;
                let n = unsafe {
                    read(
                        fd,
                        raw.as_mut_ptr().cast::<c_void>(),
                        raw.len() * ev_size,
                    )
                };
                if n <= 0 {
                    break;
                }
                let count = (n as usize) / ev_size;
                for ev in &raw[..count] {
                    self.event_count = self.event_count.saturating_add(1);
                    let dev = &self.devices[dev_idx];
                    match ev.type_ {
                        EV_ABS => match ev.code {
                            ABS_X | ABS_MT_POSITION_X => {
                                self.cursor_x = map_axis(
                                    ev.value,
                                    dev.abs_x_min,
                                    dev.abs_x_max,
                                    self.screen_w,
                                );
                                self.pending_move = true;
                            }
                            ABS_Y | ABS_MT_POSITION_Y => {
                                self.cursor_y = map_axis(
                                    ev.value,
                                    dev.abs_y_min,
                                    dev.abs_y_max,
                                    self.screen_h,
                                );
                                self.pending_move = true;
                            }
                            _ => {}
                        },
                        EV_REL => match ev.code {
                            REL_X => {
                                self.cursor_x = (self.cursor_x + ev.value)
                                    .clamp(0, self.screen_w - 1);
                                self.pending_move = true;
                            }
                            REL_Y => {
                                self.cursor_y = (self.cursor_y + ev.value)
                                    .clamp(0, self.screen_h - 1);
                                self.pending_move = true;
                            }
                            _ => {}
                        },
                        EV_KEY => match ev.code {
                            BTN_LEFT | BTN_TOUCH => {
                                if ev.value == 1 && !self.pointer_down {
                                    self.pointer_down = true;
                                    self.tap_count = self.tap_count.saturating_add(1);
                                    out.push(GuestEvent::PointerDown {
                                        x: self.cursor_x,
                                        y: self.cursor_y,
                                    });
                                    self.pending_move = false;
                                } else if ev.value == 0 && self.pointer_down {
                                    self.pointer_down = false;
                                    out.push(GuestEvent::PointerUp);
                                    self.pending_move = false;
                                }
                            }
                            code if ev.value == 1 => {
                                self.last_key = Some(code);
                                out.push(GuestEvent::KeyPress { code });
                            }
                            _ => {}
                        },
                        EV_SYN => {
                            if self.pending_move {
                                self.pending_move = false;
                                out.push(GuestEvent::PointerMove {
                                    x: self.cursor_x,
                                    y: self.cursor_y,
                                });
                            }
                        }
                        _ => {}
                    }
                }
            }
        }

        if self.pending_move {
            self.pending_move = false;
            out.push(GuestEvent::PointerMove {
                x: self.cursor_x,
                y: self.cursor_y,
            });
        }

        out
    }
}

#[inline]
fn map_axis(value: i32, min: i32, max: i32, span: i32) -> i32 {
    let range = (max as i64 - min as i64).max(1);
    let clamped = (value as i64).clamp(min as i64, max as i64);
    (((clamped - min as i64) * (span as i64 - 1)) / range) as i32
}

/// Human-readable label for common Linux key codes.
pub fn key_name(code: u16) -> &'static str {
    match code {
        KEY_ESC => "KEY_ESC",
        KEY_HOME => "KEY_HOME",
        KEY_BACK => "KEY_BACK",
        KEY_POWER => "KEY_POWER",
        KEY_1 => "KEY_1",
        KEY_2 => "KEY_2",
        KEY_3 => "KEY_3",
        KEY_4 => "KEY_4",
        BTN_LEFT => "BTN_LEFT",
        BTN_TOUCH => "BTN_TOUCH",
        _ => "KEY",
    }
}
