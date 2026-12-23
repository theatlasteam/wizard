//! Linux `/dev/fb0` framebuffer device wrapper (pure Rust + minimal libc FFI).

use std::ffi::{CString, c_void};
use std::io;
use std::ptr;

const O_RDWR: i32 = 2;
const PROT_READ: i32 = 1;
const PROT_WRITE: i32 = 2;
const MAP_SHARED: i32 = 1;
const MAP_FAILED: *mut u8 = usize::MAX as *mut u8;

const FBIOGET_VSCREENINFO: u64 = 0x4600;
const FBIOGET_FSCREENINFO: u64 = 0x4602;
const FBIOPAN_DISPLAY: u64 = 0x4606;
const SEEK_SET: i32 = 0;

unsafe extern "C" {
    fn open(path: *const u8, oflag: i32, ...) -> i32;
    fn close(fd: i32) -> i32;
    fn ioctl(fd: i32, request: u64, ...) -> i32;
    fn mmap(addr: *mut u8, len: usize, prot: i32, flags: i32, fd: i32, offset: i64) -> *mut u8;
    fn munmap(addr: *mut u8, len: usize) -> i32;
    fn lseek(fd: i32, offset: i64, whence: i32) -> i64;
    fn write(fd: i32, buf: *const c_void, count: usize) -> isize;
}

/// Mirrors `struct fb_bitfield` from `<linux/fb.h>`.
#[repr(C)]
#[derive(Debug, Clone, Copy, Default)]
pub struct FbBitfield {
    pub offset: u32,
    pub length: u32,
    pub msb_right: u32,
}

/// Mirrors `struct fb_var_screeninfo` from `<linux/fb.h>` (160 bytes).
#[repr(C)]
#[derive(Debug, Clone, Copy, Default)]
pub struct FbVarScreenInfo {
    pub xres: u32,
    pub yres: u32,
    pub xres_virtual: u32,
    pub yres_virtual: u32,
    pub xoffset: u32,
    pub yoffset: u32,
    pub bits_per_pixel: u32,
    pub grayscale: u32,
    pub red: FbBitfield,
    pub green: FbBitfield,
    pub blue: FbBitfield,
    pub transp: FbBitfield,
    pub nonstd: u32,
    pub activate: u32,
    pub height: u32,
    pub width: u32,
    pub accel_flags: u32,
    pub pixclock: u32,
    pub left_margin: u32,
    pub right_margin: u32,
    pub upper_margin: u32,
    pub lower_margin: u32,
    pub hsync_len: u32,
    pub vsync_len: u32,
    pub sync: u32,
    pub vmode: u32,
    pub rotate: u32,
    pub colorspace: u32,
    pub reserved: [u32; 4],
}

/// Mirrors `struct fb_fix_screeninfo` from `<linux/fb.h>` (80 bytes on 64-bit).
#[repr(C)]
#[derive(Debug, Clone, Copy)]
pub struct FbFixScreenInfo {
    pub id: [u8; 16],
    pub smem_start: u64,
    pub smem_len: u32,
    pub type_: u32,
    pub type_aux: u32,
    pub visual: u32,
    pub xpanstep: u16,
    pub ypanstep: u16,
    pub ywrapstep: u16,
    pub _pad: u16,
    pub line_length: u32,
    pub mmio_start: u64,
    pub mmio_len: u32,
    pub accel: u32,
    pub capabilities: u16,
    pub reserved: [u16; 2],
}

impl Default for FbFixScreenInfo {
    fn default() -> Self {
        Self {
            id: [0; 16],
            smem_start: 0,
            smem_len: 0,
            type_: 0,
            type_aux: 0,
            visual: 0,
            xpanstep: 0,
            ypanstep: 0,
            ywrapstep: 0,
            _pad: 0,
            line_length: 0,
            mmio_start: 0,
            mmio_len: 0,
            accel: 0,
            capabilities: 0,
            reserved: [0; 2],
        }
    }
}

/// Active Linux framebuffer mapping and pixel format descriptor.
pub struct FramebufferDevice {
    fd: i32,
    map: *mut u8,
    map_len: usize,
    pub width: u32,
    pub height: u32,
    pub bpp: u32,
    pub line_length: usize,
    pub id: String,
    pub red: FbBitfield,
    pub green: FbBitfield,
    pub blue: FbBitfield,
    var: FbVarScreenInfo,
    scratch: Vec<u8>,
}

impl FramebufferDevice {
    /// Opens `/dev/fb0` (or the given path), queries screen info, and maps video memory.
    pub fn open(path: &str) -> io::Result<Self> {
        let c_path = CString::new(path)
            .map_err(|_| io::Error::new(io::ErrorKind::InvalidInput, "invalid fb path"))?;
        let fd = unsafe { open(c_path.as_ptr().cast::<u8>(), O_RDWR) };
        if fd < 0 {
            return Err(io::Error::last_os_error());
        }

        let mut var = FbVarScreenInfo::default();
        if unsafe { ioctl(fd, FBIOGET_VSCREENINFO, &mut var) } < 0 {
            let err = io::Error::last_os_error();
            unsafe { close(fd) };
            return Err(err);
        }

        let mut fix = FbFixScreenInfo::default();
        if unsafe { ioctl(fd, FBIOGET_FSCREENINFO, &mut fix) } < 0 {
            let err = io::Error::last_os_error();
            unsafe { close(fd) };
            return Err(err);
        }

        let line_length = if fix.line_length > 0 {
            fix.line_length as usize
        } else {
            (var.xres as usize) * ((var.bits_per_pixel as usize).max(8) / 8)
        };
        let min_len = line_length.saturating_mul(var.yres as usize);
        let map_len = (fix.smem_len as usize).max(min_len);

        let mapped = unsafe {
            mmap(
                ptr::null_mut(),
                map_len,
                PROT_READ | PROT_WRITE,
                MAP_SHARED,
                fd,
                0,
            )
        };
        let map = if mapped == MAP_FAILED {
            ptr::null_mut()
        } else {
            mapped
        };

        let id_end = fix.id.iter().position(|&b| b == 0).unwrap_or(fix.id.len());
        let id = String::from_utf8_lossy(&fix.id[..id_end]).trim().to_string();

        Ok(Self {
            fd,
            map,
            map_len,
            width: var.xres,
            height: var.yres,
            bpp: var.bits_per_pixel,
            line_length,
            id,
            red: var.red,
            green: var.green,
            blue: var.blue,
            var,
            scratch: vec![0u8; min_len],
        })
    }

    /// Returns a concise description of the active pixel layout.
    pub fn format_desc(&self) -> String {
        format!(
            "{}bpp R@{}+{} G@{}+{} B@{}+{}",
            self.bpp,
            self.red.offset,
            self.red.length,
            self.green.offset,
            self.green.length,
            self.blue.offset,
            self.blue.length
        )
    }

    /// Converts an RGBA8 pixel buffer (`width * height * 4`) and presents it to `/dev/fb0`.
    pub fn present_rgba(&mut self, rgba: &[u8]) {
        let w = self.width as usize;
        let h = self.height as usize;
        let stride = self.line_length;
        let bpp = self.bpp;
        let (red, green, blue) = (self.red, self.green, self.blue);

        let dst = if !self.map.is_null() {
            unsafe { std::slice::from_raw_parts_mut(self.map, self.map_len) }
        } else {
            &mut self.scratch
        };

        let is_xrgb8888 =
            bpp == 32 && red.offset == 16 && green.offset == 8 && blue.offset == 0;
        let is_rgba8888 =
            bpp == 32 && red.offset == 0 && green.offset == 8 && blue.offset == 16;

        let src_row_bytes = w * 4;
        for y in 0..h {
            let src_start = y * src_row_bytes;
            if src_start + src_row_bytes > rgba.len() {
                break;
            }
            let dst_start = y * stride;
            let src_row = &rgba[src_start..src_start + src_row_bytes];

            if is_xrgb8888 {
                if dst_start + src_row_bytes > dst.len() {
                    break;
                }
                let out = &mut dst[dst_start..dst_start + src_row_bytes];
                for x in 0..w {
                    let i = x * 4;
                    out[i] = src_row[i + 2];     // B
                    out[i + 1] = src_row[i + 1]; // G
                    out[i + 2] = src_row[i];     // R
                    out[i + 3] = 0xFF;           // X/A
                }
            } else if is_rgba8888 {
                if dst_start + src_row_bytes > dst.len() {
                    break;
                }
                dst[dst_start..dst_start + src_row_bytes].copy_from_slice(src_row);
            } else if bpp == 32 {
                if dst_start + src_row_bytes > dst.len() {
                    break;
                }
                let out = &mut dst[dst_start..dst_start + src_row_bytes];
                for x in 0..w {
                    let i = x * 4;
                    let word = pack_pixel(src_row[i], src_row[i + 1], src_row[i + 2], red, green, blue);
                    out[i..i + 4].copy_from_slice(&word.to_ne_bytes());
                }
            } else if bpp == 24 {
                let row_bytes = w * 3;
                if dst_start + row_bytes > dst.len() {
                    break;
                }
                let out = &mut dst[dst_start..dst_start + row_bytes];
                for x in 0..w {
                    let si = x * 4;
                    let di = x * 3;
                    if red.offset == 16 {
                        out[di] = src_row[si + 2];
                        out[di + 1] = src_row[si + 1];
                        out[di + 2] = src_row[si];
                    } else {
                        out[di] = src_row[si];
                        out[di + 1] = src_row[si + 1];
                        out[di + 2] = src_row[si + 2];
                    }
                }
            } else if bpp == 16 {
                let row_bytes = w * 2;
                if dst_start + row_bytes > dst.len() {
                    break;
                }
                let out = &mut dst[dst_start..dst_start + row_bytes];
                for x in 0..w {
                    let si = x * 4;
                    let di = x * 2;
                    let word = pack_pixel(src_row[si], src_row[si + 1], src_row[si + 2], red, green, blue) as u16;
                    out[di..di + 2].copy_from_slice(&word.to_ne_bytes());
                }
            }
        }

        if self.map.is_null() {
            unsafe {
                lseek(self.fd, 0, SEEK_SET);
                let _ = write(self.fd, self.scratch.as_ptr().cast::<c_void>(), self.scratch.len());
            }
        } else {
            // Hint DRM fbdev emulation (e.g. virtio-gpu) to flush damaged pages promptly.
            unsafe {
                let _ = ioctl(self.fd, FBIOPAN_DISPLAY, &mut self.var);
            }
        }
    }
}

#[inline]
fn pack_pixel(r: u8, g: u8, b: u8, red: FbBitfield, green: FbBitfield, blue: FbBitfield) -> u32 {
    let pack_ch = |val: u8, bf: FbBitfield| -> u32 {
        if bf.length == 0 {
            return 0;
        }
        let max_v = (1u32 << bf.length.min(8)) - 1;
        let scaled = ((val as u32) * max_v + 127) / 255;
        scaled << bf.offset
    };
    pack_ch(r, red) | pack_ch(g, green) | pack_ch(b, blue)
}

impl Drop for FramebufferDevice {
    fn drop(&mut self) {
        if !self.map.is_null() && self.map_len > 0 {
            unsafe {
                munmap(self.map, self.map_len);
            }
        }
        if self.fd >= 0 {
            unsafe {
                close(self.fd);
            }
        }
    }
}
