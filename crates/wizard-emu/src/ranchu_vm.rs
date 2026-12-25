//! On-device Android TouchWiz VM engine backed by bundled `libqemu_exec.so` (`-M ranchu`).
//!
//! Uses Unix-domain QMP sockets for input/control, a triple-buffered shared-memory RGBA8
//! framebuffer (`frame.shm`) with QMP `screendump` P6 PPM fallback, and a serial-console
//! milestone/boot-status prober.

#![cfg(unix)]

use std::collections::VecDeque;
use std::fs::{self, File};
use std::io::{self, BufRead, BufReader, Read, Seek, SeekFrom, Write};
use std::os::unix::io::AsRawFd;
use std::os::unix::net::UnixStream;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::ptr::NonNull;
use std::sync::atomic::{AtomicBool, AtomicU8, AtomicU32, AtomicU64, Ordering, fence};
use std::sync::mpsc::{self, RecvTimeoutError, Sender};
use std::sync::{Arc, Mutex};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use crate::android::{AndroidRomSpec, AndroidTouchWizConfig, FrameTransport};
use crate::emu_console::x11_keysym_to_evdev;
use crate::framebuffer::Framebuffer;
use crate::grpc_emu::{evdev_name_to_code, x11_keysym_to_evdev_code};
use crate::qemu::{
    BootMode, ConsoleLine, EmuError, LogLevel, QemuCommandSpec, configure_hidden_command,
};
use crate::qmp::QmpClient;

/// Magic header value (`"VMFR"` little-endian) for `frame.shm`.
pub const VM_FRAME_SHM_MAGIC: u32 = 0x564D_4652;
/// Supported `frame.shm` header layout version.
pub const VM_FRAME_SHM_VERSION: u32 = 1;
/// Fixed header size in bytes preceding pixel buffer slot 0.
pub const VM_FRAME_SHM_HDR_SIZE: usize = 64;
/// Maximum accepted framebuffer width or height for `frame.shm` and P6 PPM parsing.
pub const VM_FRAME_SHM_MAX_DIM: u32 = 8192;

const SHM_OFF_MAGIC: usize = 0;
const SHM_OFF_VERSION: usize = 4;
const SHM_OFF_NBUFS: usize = 8;
const SHM_OFF_STRIDE_CAP: usize = 12;
const SHM_OFF_SEQ: usize = 24;
const SHM_OFF_SLOT: usize = 28;
const SHM_OFF_WIDTH: usize = 32;
const SHM_OFF_HEIGHT: usize = 36;
const SHM_OFF_FORMAT: usize = 40;
const SHM_FORMAT_RGBA8888: u32 = 0;

const SHM_POLL_INTERVAL: Duration = Duration::from_millis(8);
const SHM_OPEN_RETRY_INTERVAL: Duration = Duration::from_millis(100);
const QMP_DUMP_INTERVAL_INITIAL: Duration = Duration::from_millis(200);
const QMP_DUMP_INTERVAL_ACTIVE: Duration = Duration::from_millis(66);
const QMP_CONNECT_TIMEOUT: Duration = Duration::from_millis(600);
const QMP_CONNECT_RETRY_BACKOFF: Duration = Duration::from_millis(250);
const TOUCH_MOVE_THROTTLE: Duration = Duration::from_millis(8);
const ATOMIC_TAP_DURATION: Duration = Duration::from_millis(25);
const SERIAL_POLL_INTERVAL: Duration = Duration::from_millis(100);
const BOOT_PROBE_INTERVAL: Duration = Duration::from_millis(2500);
const FPS_WINDOW: Duration = Duration::from_secs(1);
const MAX_LOG_LINES: usize = 4096;

const BOOT_PROBE_CMD: &[u8] = b"echo WIZ_BOOT=$(getprop sys.boot_completed) WIZ_SF=$(getprop init.svc.surfaceflinger) WIZ_ZYG=$(getprop init.svc.zygote)\n";
const STAYON_CMD: &[u8] = b"svc power stayon true\n";

static RUN_DIR_COUNTER: AtomicU64 = AtomicU64::new(0);

type FrameWaker = Arc<dyn Fn() + Send + Sync>;

/// Located on-device native library directory and QEMU executable paths.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OnDeviceQemuPaths {
    pub lib_dir: PathBuf,
    pub qemu_bin: PathBuf,
    pub sigfix_lib: Option<PathBuf>,
}

/// Detects the bundled on-device `libqemu_exec.so` runtime.
///
/// Resolution order:
/// 1. `WIZARD_NATIVE_LIB_DIR` environment variable (if set and contains `libqemu_exec.so`).
/// 2. Parent directory of `/libwizard_app.so` or `/dev.theatlasteam.wizard/.../lib/arm64`
///    entries discovered in `/proc/self/maps`.
pub fn detect_on_device_qemu() -> Option<OnDeviceQemuPaths> {
    if let Some(dir_os) = std::env::var_os("WIZARD_NATIVE_LIB_DIR")
        && !dir_os.is_empty()
    {
        let dir = PathBuf::from(dir_os);
        if let Some(paths) = probe_lib_dir(&dir) {
            return Some(paths);
        }
    }

    let maps = fs::read_to_string("/proc/self/maps").ok()?;
    for candidate in parse_lib_dirs_from_proc_maps(&maps) {
        if let Some(paths) = probe_lib_dir(&candidate) {
            return Some(paths);
        }
    }
    None
}

fn probe_lib_dir(lib_dir: &Path) -> Option<OnDeviceQemuPaths> {
    let qemu_bin = lib_dir.join("libqemu_exec.so");
    if !qemu_bin.is_file() {
        return None;
    }
    let sigfix_candidate = lib_dir.join("libsigfix.so");
    let sigfix_lib = sigfix_candidate.is_file().then_some(sigfix_candidate);
    Some(OnDeviceQemuPaths {
        lib_dir: lib_dir.to_path_buf(),
        qemu_bin,
        sigfix_lib,
    })
}

fn parse_lib_dirs_from_proc_maps(maps: &str) -> Vec<PathBuf> {
    let mut dirs = Vec::new();
    let mut push_unique = |p: PathBuf| {
        if !p.as_os_str().is_empty() && !dirs.contains(&p) {
            dirs.push(p);
        }
    };

    for line in maps.lines() {
        let Some(slash_idx) = line.find('/') else {
            continue;
        };
        let raw_path = line[slash_idx..].trim_end();
        let path_str = raw_path
            .strip_suffix(" (deleted)")
            .unwrap_or(raw_path)
            .trim_end();

        if path_str.contains("/libwizard_app.so") || path_str.contains("/libwizard_jni.so") {
            if let Some(parent) = Path::new(path_str).parent() {
                push_unique(parent.to_path_buf());
            }
        } else if path_str.contains("/dev.theatlasteam.wizard")
            && let Some(idx) = path_str.find("/lib/arm64")
        {
            let end = idx + "/lib/arm64".len();
            let boundary_ok = path_str
                .as_bytes()
                .get(end)
                .is_none_or(|&b| b == b'/' || b == b' ');
            if boundary_ok {
                push_unique(PathBuf::from(&path_str[..end]));
            }
        }
    }
    dirs
}

/// Read-only `mmap` reader for the triple-buffered `frame.shm` RGBA8888 framebuffer.
pub struct FrameShmReader {
    ptr: NonNull<u8>,
    len: usize,
    nbufs: u32,
    stride_cap: usize,
    last_seq: u32,
}

// SAFETY: `FrameShmReader` owns a private read-only `PROT_READ | MAP_SHARED` mapping and only
// exposes `&mut self` polling plus `Drop`. It is safe to move across threads (`Send`), not `Sync`.
unsafe impl Send for FrameShmReader {}

impl FrameShmReader {
    /// Opens and validates an existing `frame.shm` file via read-only `MAP_SHARED` `mmap`.
    pub fn open(path: &Path) -> Result<Self, EmuError> {
        let file = File::open(path).map_err(EmuError::Io)?;
        let file_len = usize::try_from(file.metadata().map_err(EmuError::Io)?.len())
            .map_err(|_| EmuError::AndroidError("frame.shm exceeds addressable size".into()))?;
        if file_len < VM_FRAME_SHM_HDR_SIZE {
            return Err(EmuError::AndroidError(format!(
                "frame.shm too small ({file_len} bytes < {VM_FRAME_SHM_HDR_SIZE})"
            )));
        }

        // SAFETY: Valid read-only file descriptor, non-zero `file_len` checked above.
        let raw_ptr = unsafe {
            libc::mmap(
                std::ptr::null_mut(),
                file_len,
                libc::PROT_READ,
                libc::MAP_SHARED,
                file.as_raw_fd(),
                0,
            )
        };
        if raw_ptr == libc::MAP_FAILED {
            return Err(EmuError::Io(io::Error::last_os_error()));
        }
        let ptr = NonNull::new(raw_ptr.cast::<u8>()).ok_or_else(|| {
            // SAFETY: Unlikely null return guard; nothing to unmap if null.
            EmuError::AndroidError("mmap returned null pointer for frame.shm".into())
        })?;

        // Construct `Self` early so `munmap` always runs on header validation errors.
        let mut reader = Self {
            ptr,
            len: file_len,
            nbufs: 0,
            stride_cap: 0,
            last_seq: 0,
        };

        let magic = reader.load_u32(SHM_OFF_MAGIC, Ordering::Acquire);
        let version = reader.load_u32(SHM_OFF_VERSION, Ordering::Relaxed);
        let nbufs = reader.load_u32(SHM_OFF_NBUFS, Ordering::Relaxed);
        let stride_cap_u32 = reader.load_u32(SHM_OFF_STRIDE_CAP, Ordering::Relaxed);
        let stride_cap = stride_cap_u32 as usize;

        if magic != VM_FRAME_SHM_MAGIC {
            return Err(EmuError::AndroidError(format!(
                "invalid frame.shm magic: {magic:#010x}"
            )));
        }
        if version != VM_FRAME_SHM_VERSION {
            return Err(EmuError::AndroidError(format!(
                "unsupported frame.shm version: {version}"
            )));
        }
        if nbufs < 1 {
            return Err(EmuError::AndroidError(
                "invalid frame.shm nbufs (must be >= 1)".into(),
            ));
        }
        if stride_cap == 0 {
            return Err(EmuError::AndroidError(
                "invalid frame.shm stride_cap (must be > 0)".into(),
            ));
        }
        let total_needed = (nbufs as usize)
            .checked_mul(stride_cap)
            .and_then(|v| v.checked_add(VM_FRAME_SHM_HDR_SIZE))
            .ok_or_else(|| EmuError::AndroidError("frame.shm header size overflow".into()))?;
        if total_needed > file_len {
            return Err(EmuError::AndroidError(format!(
                "frame.shm truncated ({file_len} bytes < required {total_needed})"
            )));
        }

        reader.nbufs = nbufs;
        reader.stride_cap = stride_cap;
        Ok(reader)
    }

    /// Polls for a newly published RGBA8888 frame.
    ///
    /// Returns `None` if no frame has been published (`seq == 0`), the sequence number is
    /// unchanged, the header metadata is out of bounds, or `seq` changed mid-copy.
    pub fn poll(&mut self) -> Option<(u32, u32, Arc<[u8]>)> {
        let seq = self.load_u32(SHM_OFF_SEQ, Ordering::Acquire);
        if seq == 0 {
            return None;
        }
        if seq < self.last_seq {
            self.last_seq = 0;
        }
        if seq == self.last_seq {
            return None;
        }

        let nbufs = self.load_u32(SHM_OFF_NBUFS, Ordering::Relaxed);
        let stride_cap = self.load_u32(SHM_OFF_STRIDE_CAP, Ordering::Relaxed) as usize;
        let slot = self.load_u32(SHM_OFF_SLOT, Ordering::Relaxed);
        let width = self.load_u32(SHM_OFF_WIDTH, Ordering::Relaxed);
        let height = self.load_u32(SHM_OFF_HEIGHT, Ordering::Relaxed);
        let format = self.load_u32(SHM_OFF_FORMAT, Ordering::Relaxed);

        if nbufs == 0
            || nbufs > self.nbufs
            || stride_cap == 0
            || stride_cap > self.stride_cap
            || slot >= nbufs
            || format != SHM_FORMAT_RGBA8888
            || !(1..=VM_FRAME_SHM_MAX_DIM).contains(&width)
            || !(1..=VM_FRAME_SHM_MAX_DIM).contains(&height)
        {
            return None;
        }

        let byte_len = (width as usize)
            .checked_mul(height as usize)?
            .checked_mul(4)?;
        if byte_len > stride_cap {
            return None;
        }
        let offset = (slot as usize)
            .checked_mul(stride_cap)?
            .checked_add(VM_FRAME_SHM_HDR_SIZE)?;
        let end = offset.checked_add(byte_len)?;
        if end > self.len {
            return None;
        }

        let mut buf = vec![0u8; byte_len];
        // SAFETY: `offset..end` is bounds-checked within `0..self.len`, and `buf` has length
        // `byte_len`. The seqlock re-check below discards any copy torn by a concurrent producer.
        unsafe {
            std::ptr::copy_nonoverlapping(
                self.ptr.as_ptr().add(offset),
                buf.as_mut_ptr(),
                byte_len,
            );
        }

        // Prevent the pixel copy from reordering past the closing sequence check.
        fence(Ordering::Acquire);
        let seq_after = self.load_u32(SHM_OFF_SEQ, Ordering::Relaxed);
        if seq_after != seq {
            return None;
        }

        self.last_seq = seq;
        Some((width, height, Arc::from(buf)))
    }

    #[inline]
    fn load_u32(&self, offset: usize, order: Ordering) -> u32 {
        debug_assert!(offset % 4 == 0 && offset + 4 <= self.len);
        // SAFETY: `mmap` returns page-aligned memory (>= 4-byte aligned), all header offsets are
        // multiples of 4, and `open()` verifies `self.len >= VM_FRAME_SHM_HDR_SIZE` (64).
        let atom = unsafe { &*(self.ptr.as_ptr().add(offset).cast::<AtomicU32>()) };
        u32::from_le(atom.load(order))
    }
}

impl Drop for FrameShmReader {
    fn drop(&mut self) {
        // SAFETY: `self.ptr` and `self.len` came directly from `libc::mmap` in `open()`.
        unsafe {
            let _ = libc::munmap(self.ptr.as_ptr().cast::<libc::c_void>(), self.len);
        }
    }
}

/// Parses a binary P6 PPM image into top-down RGBA8888 pixel bytes (`alpha = 255`).
///
/// Tolerates ASCII whitespace and `# ...` comment lines between header tokens, requires
/// `maxval == 255`, and guards dimensions to `1..=VM_FRAME_SHM_MAX_DIM`.
pub fn parse_ppm_p6_to_rgba(data: &[u8]) -> Option<(u32, u32, Vec<u8>)> {
    let mut pos = 0usize;

    let magic = read_ppm_token(data, &mut pos)?;
    if magic != b"P6" {
        return None;
    }
    let width = parse_ppm_u32(read_ppm_token(data, &mut pos)?)?;
    let height = parse_ppm_u32(read_ppm_token(data, &mut pos)?)?;
    let maxval = parse_ppm_u32(read_ppm_token(data, &mut pos)?)?;
    if maxval != 255
        || !(1..=VM_FRAME_SHM_MAX_DIM).contains(&width)
        || !(1..=VM_FRAME_SHM_MAX_DIM).contains(&height)
    {
        return None;
    }

    // Per the P6 PPM spec, exactly one whitespace byte separates `maxval` from binary RGB data.
    let sep = *data.get(pos)?;
    if !sep.is_ascii_whitespace() {
        return None;
    }
    pos = pos.checked_add(1)?;

    let pixel_count = (width as usize).checked_mul(height as usize)?;
    let rgb_len = pixel_count.checked_mul(3)?;
    let rgba_len = pixel_count.checked_mul(4)?;
    let rgb_end = pos.checked_add(rgb_len)?;
    let rgb_bytes = data.get(pos..rgb_end)?;

    let mut rgba = Vec::with_capacity(rgba_len);
    for rgb in rgb_bytes.as_chunks::<3>().0 {
        rgba.extend_from_slice(&[rgb[0], rgb[1], rgb[2], 255]);
    }
    Some((width, height, rgba))
}

fn skip_ppm_ws_and_comments(data: &[u8], pos: &mut usize) {
    while let Some(&b) = data.get(*pos) {
        if b == b'#' {
            *pos += 1;
            while let Some(&c) = data.get(*pos) {
                *pos += 1;
                if c == b'\n' {
                    break;
                }
            }
        } else if b.is_ascii_whitespace() {
            *pos += 1;
        } else {
            break;
        }
    }
}

fn read_ppm_token<'a>(data: &'a [u8], pos: &mut usize) -> Option<&'a [u8]> {
    skip_ppm_ws_and_comments(data, pos);
    let start = *pos;
    while let Some(&b) = data.get(*pos) {
        if b.is_ascii_whitespace() || b == b'#' {
            break;
        }
        *pos += 1;
    }
    (*pos > start).then_some(&data[start..*pos])
}

fn parse_ppm_u32(tok: &[u8]) -> Option<u32> {
    if tok.is_empty() || !tok.iter().all(u8::is_ascii_digit) {
        return None;
    }
    std::str::from_utf8(tok).ok()?.parse::<u32>().ok()
}

/// Builds the exact QEMU command-line arguments required by `libqemu_exec.so` (`-M ranchu`).
///
/// Notable invariants:
/// - Never passes `-g WxH`.
/// - Adds `virtio-blk-device` drives in reverse order (`ddata` -> vdc, optional `dcache` -> vdb,
///   `dsys` -> vda) because the kernel probes `virtio-mmio` devices last-added first.
/// - Attaches `system.img` with `snapshot=on,cache=unsafe` (without `readonly=on`).
pub fn build_ranchu_args(rom: &AndroidRomSpec, ram_mb: u32, run_dir: &Path) -> Vec<String> {
    let api = rom.api_level();
    let gles = if api >= 16 { 1 } else { 0 };
    let mut cmdline = format!(
        "console=ttyAMA0 androidboot.hardware=ranchu androidboot.console=ttyAMA0 android.checkjni=0 ndns=1 qemu=1 qemu.gles={gles} audit=0"
    );
    if api >= 19 {
        cmdline.push_str(" androidboot.selinux=permissive");
    }

    let qmp_input = escape_qemu_opt(&run_dir.join("qmp-input.sock").to_string_lossy());
    let qmp_ctrl = escape_qemu_opt(&run_dir.join("qmp-ctrl.sock").to_string_lossy());
    let console_sock = escape_qemu_opt(&run_dir.join("console.sock").to_string_lossy());
    let serial_log = escape_qemu_opt(&run_dir.join("serial.log").to_string_lossy());

    let mut args = vec![
        "-M".to_string(),
        "ranchu".to_string(),
        "-cpu".to_string(),
        "cortex-a15".to_string(),
        "-smp".to_string(),
        "1".to_string(),
        "-m".to_string(),
        ram_mb.to_string(),
        "-accel".to_string(),
        "tcg,thread=multi".to_string(),
        "-tb-size".to_string(),
        "256".to_string(),
        "-global".to_string(),
        "virtio-mmio.force_legacy=on".to_string(),
        "-global".to_string(),
        "goldfish-events.have-touch=on".to_string(),
        "-global".to_string(),
        "goldfish-events.have-multitouch=off".to_string(),
        "-global".to_string(),
        "goldfish-events.have-keyboard=on".to_string(),
        "-kernel".to_string(),
        rom.kernel_path.to_string_lossy().into_owned(),
        "-initrd".to_string(),
        rom.ramdisk_path.to_string_lossy().into_owned(),
        "-append".to_string(),
        cmdline,
    ];

    // Reverse virtio-mmio order: userdata (vdc), optional cache (vdb), system (vda).
    let userdata_str = escape_qemu_opt(&rom.userdata_img.to_string_lossy());
    args.push("-drive".to_string());
    args.push(format!("if=none,id=ddata,file={userdata_str},format=raw"));
    args.push("-device".to_string());
    args.push("virtio-blk-device,drive=ddata".to_string());

    if !rom.cache_img.as_os_str().is_empty() && rom.cache_img.is_file() {
        let cache_str = escape_qemu_opt(&rom.cache_img.to_string_lossy());
        args.push("-drive".to_string());
        args.push(format!("if=none,id=dcache,file={cache_str},format=raw"));
        args.push("-device".to_string());
        args.push("virtio-blk-device,drive=dcache".to_string());
    }

    let system_str = escape_qemu_opt(&rom.system_img.to_string_lossy());
    args.push("-drive".to_string());
    args.push(format!(
        "if=none,id=dsys,file={system_str},format=raw,snapshot=on,cache=unsafe"
    ));
    args.push("-device".to_string());
    args.push("virtio-blk-device,drive=dsys".to_string());

    args.extend([
        "-qmp".to_string(),
        format!("unix:{qmp_input},server,nowait"),
        "-qmp".to_string(),
        format!("unix:{qmp_ctrl},server,nowait"),
        "-chardev".to_string(),
        format!(
            "socket,id=ser0,path={console_sock},server,nowait,logfile={serial_log},logappend=on"
        ),
        "-serial".to_string(),
        "chardev:ser0".to_string(),
        "-display".to_string(),
        "none".to_string(),
        "-no-reboot".to_string(),
    ]);

    args
}

fn escape_qemu_opt(value: &str) -> String {
    value.replace(',', ",,")
}

/// Parsed reply fields from our periodic `console.sock` boot-status probe.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct BootProbeStatus {
    pub boot_completed: bool,
    pub surfaceflinger_running: bool,
    pub zygote_running: bool,
}

impl BootProbeStatus {
    fn milestone(self) -> Option<(u8, &'static str)> {
        if self.boot_completed {
            Some((6, "Boot completed"))
        } else if self.surfaceflinger_running {
            Some((5, "SurfaceFlinger up — starting system services..."))
        } else if self.zygote_running {
            Some((4, "Zygote running — launching framework..."))
        } else {
            None
        }
    }
}

/// Parses a `WIZ_BOOT=... WIZ_SF=... WIZ_ZYG=...` probe response line.
///
/// Ignores echoed shell commands containing `$(getprop`.
pub fn parse_boot_probe_reply(line: &str) -> Option<BootProbeStatus> {
    if line.contains("$(getprop") {
        return None;
    }
    let mut matched = false;
    let mut status = BootProbeStatus::default();
    for tok in line.split_whitespace() {
        if let Some(val) = tok.strip_prefix("WIZ_BOOT=") {
            matched = true;
            if val == "1" {
                status.boot_completed = true;
            }
        } else if let Some(val) = tok.strip_prefix("WIZ_SF=") {
            matched = true;
            if val == "running" {
                status.surfaceflinger_running = true;
            }
        } else if let Some(val) = tok.strip_prefix("WIZ_ZYG=") {
            matched = true;
            if val == "running" {
                status.zygote_running = true;
            }
        }
    }
    matched.then_some(status)
}

fn parse_boot_milestone(line: &str) -> Option<(u8, &'static str)> {
    if let Some(probe) = parse_boot_probe_reply(line)
        && let Some(ms) = probe.milestone()
    {
        return Some(ms);
    }
    let lower = line.to_ascii_lowercase();
    if lower.contains("starting 'surfaceflinger'") || lower.contains("starting surfaceflinger") {
        return Some((4, "SurfaceFlinger starting..."));
    }
    if lower.contains("starting 'zygote'") || lower.contains("starting zygote") {
        return Some((3, "Zygote starting..."));
    }
    if line.contains("Freeing unused kernel memory") || line.contains("Freeing init memory") {
        return Some((3, "Starting Android init..."));
    }
    if line.contains("EXT4-fs (vda)") {
        return Some((2, "System partition mounted (vda)"));
    }
    if line.contains("Linux version ") {
        return Some((1, "Linux kernel booting..."));
    }
    None
}

/// Maps a kernel/Android serial log line to a human-readable boot stage milestone, if any.
pub fn parse_boot_stage_from_line(line: &str) -> Option<&'static str> {
    parse_boot_milestone(line).map(|(_, label)| label)
}

fn is_userspace_ready_for_probe(line: &str) -> bool {
    line.contains("EXT4-fs (vda)")
        || line.contains("Freeing unused kernel memory")
        || line.contains("Freeing init memory")
}

struct SharedFbState {
    count: u64,
    width: u32,
    height: u32,
    pixels: Arc<[u8]>,
}

struct LogRing {
    lines: VecDeque<ConsoleLine>,
    base_index: usize,
}

impl LogRing {
    fn new() -> Self {
        Self {
            lines: VecDeque::with_capacity(256),
            base_index: 0,
        }
    }

    fn push(&mut self, line: ConsoleLine) {
        if self.lines.len() >= MAX_LOG_LINES {
            self.lines.pop_front();
            self.base_index = self.base_index.saturating_add(1);
        }
        self.lines.push_back(line);
    }

    fn all(&self) -> Vec<ConsoleLine> {
        self.lines.iter().cloned().collect()
    }

    fn since(&self, index: usize) -> Vec<ConsoleLine> {
        let start = index.saturating_sub(self.base_index);
        if start >= self.lines.len() {
            Vec::new()
        } else {
            self.lines.iter().skip(start).cloned().collect()
        }
    }

    fn total_count(&self) -> usize {
        self.base_index.saturating_add(self.lines.len())
    }
}

enum InputCommand {
    TouchDown { abs_x: u16, abs_y: u16 },
    TouchMove { abs_x: u16, abs_y: u16 },
    TouchUp { abs_x: u16, abs_y: u16 },
    TapKey { code: i32 },
    Key { code: i32, down: bool },
    Stop,
}

/// Running on-device Android TouchWiz VM backed by `libqemu_exec.so` (`-M ranchu`).
///
/// Mirrors the public API of [`crate::android::AndroidTouchWizVm`].
pub struct RanchuOnDeviceVm {
    pid: u32,
    serial: String,
    rom: AndroidRomSpec,
    gpu_mode: String,
    command_spec: QemuCommandSpec,
    run_dir: PathBuf,
    child: Mutex<Option<Child>>,
    ctrl_qmp: Arc<Mutex<Option<QmpClient>>>,
    input_tx: Mutex<Option<Sender<InputCommand>>>,
    touch_is_down: AtomicBool,
    fb: Arc<Mutex<SharedFbState>>,
    frame_times: Arc<Mutex<VecDeque<Instant>>>,
    frame_waker: Arc<Mutex<Option<FrameWaker>>>,
    frame_transport: Arc<AtomicU8>,
    logs: Arc<Mutex<LogRing>>,
    boot_completed: Arc<AtomicBool>,
    boot_stage: Arc<Mutex<String>>,
    stop_flag: Arc<AtomicBool>,
    threads: Mutex<Vec<JoinHandle<()>>>,
    stopped: AtomicBool,
    started_at: Instant,
}

impl RanchuOnDeviceVm {
    /// Spawns `libqemu_exec.so` (or `WIZARD_QEMU_WRAPPER` for host testing) and starts background
    /// workers for stdout/stderr capture, serial milestone/boot-status probing, QMP input, and
    /// `frame.shm` / QMP `screendump` framebuffer streaming.
    pub fn start(config: AndroidTouchWizConfig) -> Result<Self, EmuError> {
        let wrapper = std::env::var("WIZARD_QEMU_WRAPPER")
            .ok()
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty());
        let detected = detect_on_device_qemu();

        let (spawn_binary, lib_dir, sigfix_lib) = match (&wrapper, &detected) {
            (Some(w), Some(paths)) => (
                PathBuf::from(w),
                Some(paths.lib_dir.clone()),
                paths.sigfix_lib.clone(),
            ),
            (Some(w), None) => (PathBuf::from(w), None, None),
            (None, Some(paths)) => (
                paths.qemu_bin.clone(),
                Some(paths.lib_dir.clone()),
                paths.sigfix_lib.clone(),
            ),
            (None, None) => {
                return Err(EmuError::AndroidError(
                    "on-device QEMU binary `libqemu_exec.so` not found (set WIZARD_NATIVE_LIB_DIR or WIZARD_QEMU_WRAPPER)".into(),
                ));
            }
        };

        let rom = config.rom;
        validate_ranchu_rom_files(&rom)?;

        let ram_mb = config.ram_mb_override.unwrap_or(rom.ram_mb);
        let run_dir = create_run_dir()?;
        let tmp_dir = run_dir.join("tmp");
        let qmp_input_sock = run_dir.join("qmp-input.sock");
        let qmp_ctrl_sock = run_dir.join("qmp-ctrl.sock");
        let console_sock = run_dir.join("console.sock");
        let serial_log_path = run_dir.join("serial.log");
        let frame_shm_path = run_dir.join("frame.shm");
        let fb_ppm_path = run_dir.join("fb.ppm");

        let mut args = build_ranchu_args(&rom, ram_mb, &run_dir);
        args.extend(config.extra_args.iter().cloned());

        let binary_str = spawn_binary.to_string_lossy().into_owned();
        let command_spec = build_ranchu_command_spec(&binary_str, &args);
        let gpu_mode = if rom.api_level() >= 16 {
            "gfxstream-egl".to_string()
        } else {
            "goldfish-fb-sw".to_string()
        };

        let mut cmd = Command::new(&spawn_binary);
        configure_hidden_command(&mut cmd);
        cmd.args(&args)
            .env("TMPDIR", &tmp_dir)
            .env("VMHOST_FRAME_DIR", &run_dir)
            .env("VMHOST_GFX_W", rom.lcd_width.max(320).to_string())
            .env("VMHOST_GFX_H", rom.lcd_height.max(320).to_string())
            .env("VMHOST_GFX_DEBUG", "0")
            .env("VMHOST_PIN_MODE", "balanced")
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());

        if let Some(ref dir) = lib_dir {
            #[cfg(target_os = "android")]
            {
                cmd.env("LD_LIBRARY_PATH", dir);
            }
            #[cfg(not(target_os = "android"))]
            {
                let mut ld_path = dir.as_os_str().to_os_string();
                if let Some(existing) = std::env::var_os("LD_LIBRARY_PATH")
                    && !existing.is_empty()
                {
                    ld_path.push(":");
                    ld_path.push(existing);
                }
                cmd.env("LD_LIBRARY_PATH", ld_path);
            }
        }

        #[cfg(target_os = "android")]
        if let Some(ref sigfix) = sigfix_lib {
            cmd.env("LD_PRELOAD", sigfix);
        }
        #[cfg(not(target_os = "android"))]
        let _ = &sigfix_lib;

        let mut child = match cmd.spawn() {
            Ok(child) => child,
            Err(source) => {
                let _ = fs::remove_dir_all(&run_dir);
                return Err(EmuError::SpawnFailed {
                    binary: binary_str,
                    source,
                });
            }
        };

        let pid = child.id();
        let serial = format!("ranchu-{pid}");
        let stdout = child.stdout.take();
        let stderr = child.stderr.take();
        let started_at = Instant::now();

        let logs = Arc::new(Mutex::new(LogRing::new()));
        let ctrl_qmp: Arc<Mutex<Option<QmpClient>>> = Arc::new(Mutex::new(None));
        let init_len = (rom.lcd_width as usize)
            .saturating_mul(rom.lcd_height as usize)
            .saturating_mul(4);
        let fb = Arc::new(Mutex::new(SharedFbState {
            count: 0,
            width: rom.lcd_width,
            height: rom.lcd_height,
            pixels: Arc::from(vec![0u8; init_len]),
        }));
        let frame_times = Arc::new(Mutex::new(VecDeque::with_capacity(120)));
        let frame_waker: Arc<Mutex<Option<FrameWaker>>> = Arc::new(Mutex::new(None));
        let frame_transport = Arc::new(AtomicU8::new(FrameTransport::Connecting as u8));
        let boot_completed = Arc::new(AtomicBool::new(false));
        let boot_stage = Arc::new(Mutex::new("Starting ranchu kernel...".to_string()));
        let stop_flag = Arc::new(AtomicBool::new(false));

        let (input_tx, input_rx) = mpsc::channel::<InputCommand>();

        push_log_line(
            &logs,
            started_at,
            LogLevel::Info,
            "ranchu",
            format!(
                "Spawned {} {} (Android {}, API {}, {}x{} @ {}dpi, {} MB RAM, GPU={gpu_mode}) [pid={pid}, serial={serial}, run_dir={}]",
                rom.model_code,
                rom.model_name,
                rom.android_version,
                rom.api_level(),
                rom.lcd_width,
                rom.lcd_height,
                rom.lcd_density,
                ram_mb,
                run_dir.display()
            ),
        );
        if !rom.cache_img.as_os_str().is_empty() && !rom.cache_img.is_file() {
            push_log_line(
                &logs,
                started_at,
                LogLevel::Warn,
                "ranchu",
                format!(
                    "Optional cache.img missing ({}) — continuing without dcache",
                    rom.cache_img.display()
                ),
            );
        }

        let mut threads = Vec::new();

        // Worker 1: stdout & stderr pipe readers.
        if let Some(out) = stdout {
            let logs_ref = Arc::clone(&logs);
            threads.push(thread::spawn(move || {
                for line in BufReader::new(out).lines().map_while(Result::ok) {
                    let clean = line.trim_end_matches('\r').to_string();
                    if !clean.is_empty() {
                        push_log_line(&logs_ref, started_at, LogLevel::Kernel, "qemu", clean);
                    }
                }
            }));
        }
        if let Some(err) = stderr {
            let logs_ref = Arc::clone(&logs);
            threads.push(thread::spawn(move || {
                for line in BufReader::new(err).lines().map_while(Result::ok) {
                    let clean = line.trim_end_matches('\r').to_string();
                    if clean.is_empty() {
                        continue;
                    }
                    let level = if clean.to_ascii_lowercase().contains("error") {
                        LogLevel::Error
                    } else {
                        LogLevel::Warn
                    };
                    push_log_line(&logs_ref, started_at, level, "qemu-err", clean);
                }
            }));
        }

        // Worker 2: serial.log tailer + console.sock boot-status prober.
        {
            let logs_ref = Arc::clone(&logs);
            let boot_flag = Arc::clone(&boot_completed);
            let stage_ref = Arc::clone(&boot_stage);
            let stop_ref = Arc::clone(&stop_flag);
            threads.push(thread::spawn(move || {
                run_serial_and_probe_worker(
                    serial_log_path,
                    console_sock,
                    logs_ref,
                    boot_flag,
                    stage_ref,
                    stop_ref,
                    started_at,
                );
            }));
        }

        // Worker 3: dedicated QMP input worker with Move coalescing and 8ms throttle.
        {
            let logs_ref = Arc::clone(&logs);
            let stop_ref = Arc::clone(&stop_flag);
            threads.push(thread::spawn(move || {
                run_input_worker(qmp_input_sock, input_rx, logs_ref, stop_ref, started_at);
            }));
        }

        // Worker 4: FrameShmReader (8ms poll) with QMP screendump P6 PPM fallback.
        {
            let ctrl_ref = Arc::clone(&ctrl_qmp);
            let fb_ref = Arc::clone(&fb);
            let times_ref = Arc::clone(&frame_times);
            let waker_ref = Arc::clone(&frame_waker);
            let transport_ref = Arc::clone(&frame_transport);
            let logs_ref = Arc::clone(&logs);
            let stop_ref = Arc::clone(&stop_flag);
            threads.push(thread::spawn(move || {
                run_framebuffer_worker(
                    frame_shm_path,
                    qmp_ctrl_sock,
                    fb_ppm_path,
                    ctrl_ref,
                    fb_ref,
                    times_ref,
                    waker_ref,
                    transport_ref,
                    logs_ref,
                    stop_ref,
                    started_at,
                );
            }));
        }

        Ok(Self {
            pid,
            serial,
            rom,
            gpu_mode,
            command_spec,
            run_dir,
            child: Mutex::new(Some(child)),
            ctrl_qmp,
            input_tx: Mutex::new(Some(input_tx)),
            touch_is_down: AtomicBool::new(false),
            fb,
            frame_times,
            frame_waker,
            frame_transport,
            logs,
            boot_completed,
            boot_stage,
            stop_flag,
            threads: Mutex::new(threads),
            stopped: AtomicBool::new(false),
            started_at,
        })
    }

    /// Returns the OS process ID of the spawned QEMU process.
    pub fn pid(&self) -> u32 {
        self.pid
    }

    /// Returns the synthetic serial identifier (e.g., `"ranchu-12345"`).
    pub fn serial(&self) -> &str {
        &self.serial
    }

    /// Returns the active [`AndroidRomSpec`].
    pub fn rom_spec(&self) -> &AndroidRomSpec {
        &self.rom
    }

    /// Returns the effective graphics mode label (`"gfxstream-egl"` or `"goldfish-fb-sw"`).
    pub fn gpu_mode(&self) -> &str {
        &self.gpu_mode
    }

    /// Returns the constructed QEMU command specification.
    pub fn command_spec(&self) -> &QemuCommandSpec {
        &self.command_spec
    }

    /// Returns true if the spawned QEMU process is still alive.
    pub fn is_running(&self) -> bool {
        let mut guard = self
            .child
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let Some(child) = guard.as_mut() else {
            return false;
        };
        matches!(child.try_wait(), Ok(None))
    }

    /// Returns true once `sys.boot_completed` equals `"1"`.
    pub fn boot_completed(&self) -> bool {
        self.boot_completed.load(Ordering::Acquire)
    }

    /// Returns a human-readable boot stage description.
    pub fn boot_stage(&self) -> String {
        self.boot_stage
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .clone()
    }

    /// Returns the currently active framebuffer streaming transport.
    pub fn frame_transport(&self) -> FrameTransport {
        frame_transport_from_u8(self.frame_transport.load(Ordering::Acquire))
    }

    /// Returns the measured live FPS over the trailing 1-second window.
    pub fn live_fps(&self) -> f32 {
        let now = Instant::now();
        let mut guard = self
            .frame_times
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        while let Some(&front) = guard.front() {
            if now.duration_since(front) > FPS_WINDOW {
                guard.pop_front();
            } else {
                break;
            }
        }
        guard.len() as f32
    }

    /// Registers a wakeup callback invoked immediately whenever a new framebuffer arrives.
    pub fn set_frame_waker(&self, waker: FrameWaker) {
        if let Ok(mut guard) = self.frame_waker.lock() {
            *guard = Some(waker);
        }
    }

    /// Returns the latest framebuffer dimensions `(width, height)`.
    pub fn dimensions(&self) -> (u32, u32) {
        let guard = self
            .fb
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        (guard.width, guard.height)
    }

    /// Returns the latest `(frame_count, Framebuffer)` snapshot.
    pub fn framebuffer(&self) -> (u64, Framebuffer) {
        let (count, width, height, pixels) = self.live_framebuffer_shared();
        (
            count,
            Framebuffer {
                width,
                height,
                pixels: pixels.to_vec(),
            },
        )
    }

    /// Returns a zero-copy `(frame_count, width, height, Arc<[u8]>)` snapshot of the latest frame.
    pub fn live_framebuffer_shared(&self) -> (u64, u32, u32, Arc<[u8]>) {
        let guard = self
            .fb
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        (
            guard.count,
            guard.width,
            guard.height,
            Arc::clone(&guard.pixels),
        )
    }

    /// Returns a snapshot of captured console/serial lines in the ring buffer.
    pub fn logs(&self) -> Vec<ConsoleLine> {
        self.logs
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .all()
    }

    /// Returns captured console/serial lines starting at logical `index`.
    pub fn logs_since(&self, index: usize) -> Vec<ConsoleLine> {
        self.logs
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .since(index)
    }

    /// Returns the total logical number of captured console lines.
    pub fn log_count(&self) -> usize {
        self.logs
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .total_count()
    }

    /// Returns elapsed time since VM launch.
    pub fn elapsed(&self) -> Duration {
        self.started_at.elapsed()
    }

    /// Enqueues a normalized touch/drag event (`nx`, `ny` in `0.0..=1.0`, scaled to `0..=0x7FFF`).
    pub fn send_touch_normalized(&self, nx: f32, ny: f32, pressed: bool) -> Result<(), EmuError> {
        let abs_x = normalized_to_abs_u16(nx);
        let abs_y = normalized_to_abs_u16(ny);

        let cmd = if pressed {
            let was_down = self.touch_is_down.swap(true, Ordering::AcqRel);
            if was_down {
                InputCommand::TouchMove { abs_x, abs_y }
            } else {
                InputCommand::TouchDown { abs_x, abs_y }
            }
        } else {
            self.touch_is_down.store(false, Ordering::Release);
            InputCommand::TouchUp { abs_x, abs_y }
        };
        self.enqueue_input(cmd)
    }

    /// Enqueues an atomic X11 keysym tap (`DOWN` -> `25ms` -> `UP`) on the dedicated input thread.
    pub fn tap_key(&self, keysym: u32) -> Result<(), EmuError> {
        let Some(code) = map_x11_keysym_to_evdev(keysym) else {
            return Ok(());
        };
        self.enqueue_input(InputCommand::TapKey { code })
    }

    /// Enqueues an atomic Linux/Android key tap (`DOWN` -> `25ms` -> `UP`) by evdev key name.
    pub fn tap_android_key(&self, name: &str) -> Result<(), EmuError> {
        let Some(code) = map_evdev_name_to_code(name) else {
            return Ok(());
        };
        self.enqueue_input(InputCommand::TapKey { code })
    }

    /// Enqueues an X11 keysym press/release event without blocking the UI thread.
    pub fn send_key(&self, keysym: u32, down: bool) -> Result<(), EmuError> {
        let Some(code) = map_x11_keysym_to_evdev(keysym) else {
            return Ok(());
        };
        self.enqueue_input(InputCommand::Key { code, down })
    }

    /// Enqueues an explicit Linux/Android key event (e.g. `"KEY_HOME"`) without blocking the UI thread.
    pub fn send_android_key(&self, name: &str, down: bool) -> Result<(), EmuError> {
        let Some(code) = map_evdev_name_to_code(name) else {
            return Ok(());
        };
        self.enqueue_input(InputCommand::Key { code, down })
    }

    fn enqueue_input(&self, cmd: InputCommand) -> Result<(), EmuError> {
        let guard = self
            .input_tx
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let Some(tx) = guard.as_ref() else {
            return Err(EmuError::AndroidError("input worker is stopped".into()));
        };
        tx.send(cmd)
            .map_err(|_| EmuError::AndroidError("input worker disconnected".into()))
    }

    /// Cleanly stops worker threads, sends best-effort QMP `quit`, kills/reaps the child process,
    /// and removes the per-run temporary directory.
    pub fn stop(&self) {
        if self.stopped.swap(true, Ordering::AcqRel) {
            return;
        }
        self.stop_flag.store(true, Ordering::Release);

        if let Ok(mut guard) = self.input_tx.lock()
            && let Some(tx) = guard.take()
        {
            let _ = tx.send(InputCommand::Stop);
        }

        // Best-effort QMP `quit` without blocking indefinitely if the FB worker is mid-screendump.
        let quit_deadline = Instant::now() + Duration::from_millis(150);
        loop {
            match self.ctrl_qmp.try_lock() {
                Ok(mut guard) => {
                    if let Some(client) = guard.take() {
                        let _ = client.quit();
                    }
                    break;
                }
                Err(std::sync::TryLockError::WouldBlock) => {
                    if Instant::now() >= quit_deadline {
                        break;
                    }
                    thread::sleep(Duration::from_millis(15));
                }
                Err(std::sync::TryLockError::Poisoned(poisoned)) => {
                    if let Some(client) = poisoned.into_inner().take() {
                        let _ = client.quit();
                    }
                    break;
                }
            }
        }

        if let Ok(mut guard) = self.child.lock()
            && let Some(mut child) = guard.take()
        {
            let deadline = Instant::now() + Duration::from_secs(2);
            let mut exited = false;
            while Instant::now() < deadline {
                if matches!(child.try_wait(), Ok(Some(_))) {
                    exited = true;
                    break;
                }
                thread::sleep(Duration::from_millis(25));
            }
            if !exited {
                let _ = child.kill();
                let _ = child.wait();
            }
        }

        if let Ok(mut handles) = self.threads.lock() {
            for handle in handles.drain(..) {
                let _ = handle.join();
            }
        }

        let _ = fs::remove_dir_all(&self.run_dir);
    }
}

impl Drop for RanchuOnDeviceVm {
    fn drop(&mut self) {
        self.stop();
    }
}

fn validate_ranchu_rom_files(rom: &AndroidRomSpec) -> Result<(), EmuError> {
    for (label, path) in [
        ("kernel", &rom.kernel_path),
        ("ramdisk", &rom.ramdisk_path),
        ("system.img", &rom.system_img),
        ("userdata.img", &rom.userdata_img),
    ] {
        if !path.is_file() {
            return Err(EmuError::AndroidError(format!(
                "missing ROM {label} file: {}",
                path.display()
            )));
        }
    }
    Ok(())
}

fn create_run_dir() -> Result<PathBuf, EmuError> {
    let counter = RUN_DIR_COUNTER.fetch_add(1, Ordering::Relaxed);
    let pid = std::process::id();
    #[cfg(target_os = "android")]
    let run_dir = std::env::var_os("WIZARD_CACHE_DIR")
        .filter(|v| !v.is_empty())
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("/data/user/0/dev.theatlasteam.wizard/cache"))
        .join(format!("vm-run-{pid}-{counter}"));
    #[cfg(not(target_os = "android"))]
    let run_dir = std::env::temp_dir().join(format!("wizard-vm-run-{pid}-{counter}"));

    fs::create_dir_all(run_dir.join("tmp")).map_err(EmuError::Io)?;
    for name in [
        "qmp-input.sock",
        "qmp-ctrl.sock",
        "console.sock",
        "frame.shm",
        "fb.ppm",
        "serial.log",
    ] {
        let _ = fs::remove_file(run_dir.join(name));
    }
    Ok(run_dir)
}

fn build_ranchu_command_spec(binary: &str, args: &[String]) -> QemuCommandSpec {
    let mut parts = Vec::with_capacity(args.len() + 1);
    parts.push(binary.to_string());
    parts.extend(args.iter().cloned());
    let display_command = parts.join(" ");

    let mut lines = vec![binary.to_string()];
    let mut i = 0;
    while i < args.len() {
        if args[i].starts_with('-') && i + 1 < args.len() && !args[i + 1].starts_with('-') {
            lines.push(format!("  {} {}", args[i], args[i + 1]));
            i += 2;
        } else {
            lines.push(format!("  {}", args[i]));
            i += 1;
        }
    }
    let pretty_command = lines.join(" \\\n");

    QemuCommandSpec {
        binary: binary.to_string(),
        args: args.to_vec(),
        display_command,
        pretty_command,
        boot_mode: BootMode::Normal,
        has_kernel: true,
        has_system_img: true,
    }
}

fn frame_transport_from_u8(val: u8) -> FrameTransport {
    match val {
        1 => FrameTransport::GrpcRgba,
        2 => FrameTransport::ConsolePng,
        3 => FrameTransport::AdbFramebuffer,
        4 => FrameTransport::SharedMemoryRgba,
        5 => FrameTransport::QmpScreendump,
        _ => FrameTransport::Connecting,
    }
}

fn normalized_to_abs_u16(n: f32) -> u16 {
    if !n.is_finite() {
        return 0;
    }
    (n.clamp(0.0, 1.0) * 32767.0).round() as u16
}

fn map_x11_keysym_to_evdev(keysym: u32) -> Option<i32> {
    if let Some(code) = x11_keysym_to_evdev_code(keysym) {
        return Some(code);
    }
    if let Some(name) = x11_keysym_to_evdev(keysym)
        && let Some(code) = map_evdev_name_to_code(name)
    {
        return Some(code);
    }
    match keysym {
        0xff0d => Some(28),      // KEY_ENTER
        0xff08 => Some(14),      // KEY_BACKSPACE
        0xff51 => Some(105),     // KEY_LEFT
        0xff53 => Some(106),     // KEY_RIGHT
        0x1008ff1b => Some(217), // KEY_SEARCH
        0x1008ff13 => Some(115), // XF86AudioRaiseVolume -> KEY_VOLUMEUP
        0x1008ff11 => Some(114), // XF86AudioLowerVolume -> KEY_VOLUMEDOWN
        _ => None,
    }
}

fn map_evdev_name_to_code(name: &str) -> Option<i32> {
    if let Some(code) = evdev_name_to_code(name) {
        return Some(code);
    }
    match name {
        "KEY_ENTER" => Some(28),
        "KEY_BACKSPACE" => Some(14),
        "KEY_LEFT" => Some(105),
        "KEY_RIGHT" => Some(106),
        "KEY_SEARCH" => Some(217),
        _ => None,
    }
}

fn apply_boot_probe(
    probe: BootProbeStatus,
    stage_rank: &mut u8,
    boot_completed: &Arc<AtomicBool>,
    boot_stage: &Arc<Mutex<String>>,
    logs: &Arc<Mutex<LogRing>>,
    started_at: Instant,
) {
    if let Some((rank, label)) = probe.milestone()
        && rank > *stage_rank
    {
        *stage_rank = rank;
        set_stage(boot_stage, label);
    }
    if probe.boot_completed && !boot_completed.swap(true, Ordering::AcqRel) {
        set_stage(boot_stage, "Boot completed");
        *stage_rank = 6;
        push_log_line(
            logs,
            started_at,
            LogLevel::Info,
            "ranchu",
            format!(
                "sys.boot_completed=1 after {:.2}s",
                started_at.elapsed().as_secs_f32()
            ),
        );
    }
}

fn run_serial_and_probe_worker(
    serial_log_path: PathBuf,
    console_sock: PathBuf,
    logs: Arc<Mutex<LogRing>>,
    boot_completed: Arc<AtomicBool>,
    boot_stage: Arc<Mutex<String>>,
    stop_flag: Arc<AtomicBool>,
    started_at: Instant,
) {
    let mut serial_offset = 0u64;
    let mut serial_partial = Vec::<u8>::new();
    let mut userspace_ready = false;
    let mut console_stream: Option<UnixStream> = None;
    let mut console_partial = String::new();
    let mut console_buf = [0u8; 4096];
    let mut last_console_try: Option<Instant> = None;
    let mut last_probe_sent: Option<Instant> = None;
    let mut stayon_sent = false;
    let mut stage_rank = 0u8;

    while !stop_flag.load(Ordering::Acquire) {
        // 1. Tail `serial.log` for kernel/init milestones and log output.
        if let Ok(mut file) = File::open(&serial_log_path)
            && let Ok(meta) = file.metadata()
        {
            let file_len = meta.len();
            if file_len < serial_offset {
                serial_offset = 0;
                serial_partial.clear();
            }
            if file_len > serial_offset && file.seek(SeekFrom::Start(serial_offset)).is_ok() {
                let mut chunk = Vec::new();
                if file.read_to_end(&mut chunk).is_ok() && !chunk.is_empty() {
                    serial_offset = serial_offset.saturating_add(chunk.len() as u64);
                    serial_partial.extend_from_slice(&chunk);
                    while let Some(nl) = serial_partial.iter().position(|&b| b == b'\n') {
                        let line_bytes: Vec<u8> = serial_partial.drain(..=nl).collect();
                        let text = String::from_utf8_lossy(&line_bytes[..line_bytes.len() - 1]);
                        let clean = text.trim_end_matches('\r');
                        if !userspace_ready && is_userspace_ready_for_probe(clean) {
                            userspace_ready = true;
                        }
                        if let Some(probe) = parse_boot_probe_reply(clean) {
                            apply_boot_probe(
                                probe,
                                &mut stage_rank,
                                &boot_completed,
                                &boot_stage,
                                &logs,
                                started_at,
                            );
                            continue;
                        }
                        if let Some((rank, label)) = parse_boot_milestone(clean)
                            && rank > stage_rank
                        {
                            stage_rank = rank;
                            set_stage(&boot_stage, label);
                        }
                        if !clean.is_empty() && !clean.contains("$(getprop") {
                            let level = parse_dmesg_level(clean);
                            push_log_line(&logs, started_at, level, "serial", clean.to_string());
                        }
                    }
                }
            }
        }

        // 2. Once userspace is mounted, connect to `console.sock` to probe boot status and
        // keep the display awake once booted.
        if userspace_ready {
            if console_stream.is_none()
                && last_console_try.is_none_or(|t| t.elapsed() >= Duration::from_secs(1))
            {
                last_console_try = Some(Instant::now());
                if let Ok(stream) = UnixStream::connect(&console_sock) {
                    let _ = stream.set_nonblocking(true);
                    console_stream = Some(stream);
                }
            }

            if let Some(stream) = console_stream.as_mut() {
                // Drain output so QEMU's chardev buffer never stalls, and inspect probe replies.
                let mut disconnected = false;
                loop {
                    match stream.read(&mut console_buf) {
                        Ok(0) => {
                            disconnected = true;
                            break;
                        }
                        Ok(n) => {
                            let text = String::from_utf8_lossy(&console_buf[..n]);
                            console_partial.push_str(&text);
                            while let Some(nl) = console_partial.find('\n') {
                                let line = console_partial[..nl].trim_end_matches('\r').to_string();
                                console_partial.drain(..=nl);
                                if let Some(probe) = parse_boot_probe_reply(&line) {
                                    apply_boot_probe(
                                        probe,
                                        &mut stage_rank,
                                        &boot_completed,
                                        &boot_stage,
                                        &logs,
                                        started_at,
                                    );
                                }
                            }
                            if console_partial.len() > 8192 {
                                console_partial.clear();
                            }
                        }
                        Err(ref e) if e.kind() == io::ErrorKind::WouldBlock => break,
                        Err(_) => {
                            disconnected = true;
                            break;
                        }
                    }
                }

                if !disconnected
                    && !boot_completed.load(Ordering::Acquire)
                    && last_probe_sent.is_none_or(|t| t.elapsed() >= BOOT_PROBE_INTERVAL)
                {
                    match stream.write_all(BOOT_PROBE_CMD) {
                        Ok(()) => {
                            let _ = stream.flush();
                            last_probe_sent = Some(Instant::now());
                        }
                        Err(ref e) if e.kind() == io::ErrorKind::WouldBlock => {}
                        Err(_) => disconnected = true,
                    }
                }

                if !disconnected && boot_completed.load(Ordering::Acquire) && !stayon_sent {
                    match stream.write_all(STAYON_CMD) {
                        Ok(()) => {
                            let _ = stream.flush();
                            stayon_sent = true;
                        }
                        Err(ref e) if e.kind() == io::ErrorKind::WouldBlock => {}
                        Err(_) => disconnected = true,
                    }
                }

                if disconnected {
                    console_stream = None;
                }
            }
        }

        sleep_interruptible(&stop_flag, SERIAL_POLL_INTERVAL);
    }
}

fn run_input_worker(
    qmp_input_sock: PathBuf,
    input_rx: mpsc::Receiver<InputCommand>,
    logs: Arc<Mutex<LogRing>>,
    stop_flag: Arc<AtomicBool>,
    started_at: Instant,
) {
    let mut client: Option<QmpClient> = None;
    let mut last_connect_fail: Option<Instant> = None;
    let mut pending: Option<InputCommand> = None;
    let mut touch_down = false;
    let mut last_move_sent: Option<Instant> = None;
    let mut last_err_log: Option<Instant> = None;

    let ensure_connected =
        |slot: &mut Option<QmpClient>, fail_at: &mut Option<Instant>| -> Result<(), EmuError> {
            if slot.is_some() {
                return Ok(());
            }
            if let Some(t) = *fail_at
                && t.elapsed() < QMP_CONNECT_RETRY_BACKOFF
            {
                return Err(EmuError::QmpError("qmp-input backoff active".into()));
            }
            match QmpClient::connect_unix(&qmp_input_sock, QMP_CONNECT_TIMEOUT) {
                Ok(c) => {
                    *slot = Some(c);
                    *fail_at = None;
                    Ok(())
                }
                Err(err) => {
                    *fail_at = Some(Instant::now());
                    Err(err)
                }
            }
        };

    loop {
        if stop_flag.load(Ordering::Acquire) {
            break;
        }
        let cmd = match pending.take() {
            Some(c) => c,
            None => match input_rx.recv() {
                Ok(c) => c,
                Err(_) => break,
            },
        };
        if stop_flag.load(Ordering::Acquire) {
            break;
        }

        match cmd {
            InputCommand::Stop => break,
            InputCommand::TouchDown { abs_x, abs_y } => {
                if ensure_connected(&mut client, &mut last_connect_fail).is_ok()
                    && let Some(c) = client.as_ref()
                {
                    match c.input_send_touch(abs_x, abs_y, true, touch_down) {
                        Ok(()) => {
                            touch_down = true;
                            last_move_sent = Some(Instant::now());
                        }
                        Err(err) => {
                            client = None;
                            log_input_warn(
                                &logs,
                                started_at,
                                &mut last_err_log,
                                "touch",
                                format!("QMP touch down failed: {err}"),
                            );
                        }
                    }
                }
            }
            InputCommand::TouchMove {
                mut abs_x,
                mut abs_y,
            } => {
                // Coalesce consecutive TouchMove events immediately.
                while let Ok(next) = input_rx.try_recv() {
                    match next {
                        InputCommand::TouchMove {
                            abs_x: nx,
                            abs_y: ny,
                        } => {
                            abs_x = nx;
                            abs_y = ny;
                        }
                        other => {
                            pending = Some(other);
                            break;
                        }
                    }
                }

                // Throttle moves to 8ms while still allowing newer moves or TouchUp to preempt.
                if pending.is_none()
                    && let Some(last) = last_move_sent
                {
                    while !stop_flag.load(Ordering::Acquire) {
                        let elapsed = last.elapsed();
                        if elapsed >= TOUCH_MOVE_THROTTLE {
                            break;
                        }
                        match input_rx.recv_timeout(TOUCH_MOVE_THROTTLE - elapsed) {
                            Ok(InputCommand::TouchMove {
                                abs_x: nx,
                                abs_y: ny,
                            }) => {
                                abs_x = nx;
                                abs_y = ny;
                            }
                            Ok(other) => {
                                pending = Some(other);
                                break;
                            }
                            Err(RecvTimeoutError::Timeout) => break,
                            Err(RecvTimeoutError::Disconnected) => return,
                        }
                    }
                }

                if stop_flag.load(Ordering::Acquire) {
                    break;
                }

                if ensure_connected(&mut client, &mut last_connect_fail).is_ok()
                    && let Some(c) = client.as_ref()
                {
                    match c.input_send_touch(abs_x, abs_y, true, touch_down) {
                        Ok(()) => {
                            touch_down = true;
                            last_move_sent = Some(Instant::now());
                        }
                        Err(err) => {
                            client = None;
                            log_input_warn(
                                &logs,
                                started_at,
                                &mut last_err_log,
                                "touch",
                                format!("QMP touch move failed: {err}"),
                            );
                        }
                    }
                }
            }
            InputCommand::TouchUp { abs_x, abs_y } => {
                if ensure_connected(&mut client, &mut last_connect_fail).is_ok()
                    && let Some(c) = client.as_ref()
                {
                    let res = c.input_send_touch(abs_x, abs_y, false, touch_down);
                    touch_down = false;
                    if let Err(err) = res {
                        client = None;
                        log_input_warn(
                            &logs,
                            started_at,
                            &mut last_err_log,
                            "touch",
                            format!("QMP touch up failed: {err}"),
                        );
                    }
                } else {
                    touch_down = false;
                }
            }
            InputCommand::TapKey { code } => {
                if ensure_connected(&mut client, &mut last_connect_fail).is_ok()
                    && let Some(c) = client.as_ref()
                {
                    if let Err(err) = c.input_send_key_number(code, true) {
                        client = None;
                        log_input_warn(
                            &logs,
                            started_at,
                            &mut last_err_log,
                            "key",
                            format!("QMP key down ({code}) failed: {err}"),
                        );
                        continue;
                    }
                    sleep_interruptible(&stop_flag, ATOMIC_TAP_DURATION);
                    if let Err(err) = c.input_send_key_number(code, false) {
                        client = None;
                        log_input_warn(
                            &logs,
                            started_at,
                            &mut last_err_log,
                            "key",
                            format!("QMP key up ({code}) failed: {err}"),
                        );
                    }
                }
            }
            InputCommand::Key { code, down } => {
                if ensure_connected(&mut client, &mut last_connect_fail).is_ok()
                    && let Some(c) = client.as_ref()
                    && let Err(err) = c.input_send_key_number(code, down)
                {
                    client = None;
                    log_input_warn(
                        &logs,
                        started_at,
                        &mut last_err_log,
                        "key",
                        format!("QMP key ({code}, down={down}) failed: {err}"),
                    );
                }
            }
        }
    }
}

fn log_input_warn(
    logs: &Arc<Mutex<LogRing>>,
    started_at: Instant,
    last_err_log: &mut Option<Instant>,
    source: &str,
    msg: String,
) {
    if last_err_log.is_none_or(|t| t.elapsed() >= Duration::from_secs(1)) {
        *last_err_log = Some(Instant::now());
        push_log_line(logs, started_at, LogLevel::Warn, source, msg);
    }
}

#[allow(clippy::too_many_arguments)]
fn run_framebuffer_worker(
    frame_shm_path: PathBuf,
    qmp_ctrl_sock: PathBuf,
    fb_ppm_path: PathBuf,
    ctrl_qmp: Arc<Mutex<Option<QmpClient>>>,
    fb_ref: Arc<Mutex<SharedFbState>>,
    times_ref: Arc<Mutex<VecDeque<Instant>>>,
    waker_ref: Arc<Mutex<Option<FrameWaker>>>,
    transport_ref: Arc<AtomicU8>,
    logs_ref: Arc<Mutex<LogRing>>,
    stop_flag: Arc<AtomicBool>,
    started_at: Instant,
) {
    let mut shm_reader: Option<FrameShmReader> = None;
    let mut last_shm_open_try: Option<Instant> = None;
    let mut has_shm_frame = false;
    let mut last_qmp_dump: Option<Instant> = None;
    let mut last_qmp_connect_fail: Option<Instant> = None;
    let mut saw_non_black_qmp = false;
    let mut published_any_qmp = false;
    let mut logged_shm_active = false;
    let mut logged_qmp_active = false;

    while !stop_flag.load(Ordering::Acquire) {
        if shm_reader.is_none()
            && last_shm_open_try.is_none_or(|t| t.elapsed() >= SHM_OPEN_RETRY_INTERVAL)
        {
            last_shm_open_try = Some(Instant::now());
            if frame_shm_path.is_file()
                && let Ok(reader) = FrameShmReader::open(&frame_shm_path)
            {
                shm_reader = Some(reader);
            }
        }

        if let Some(reader) = shm_reader.as_mut()
            && let Some((w, h, pixels)) = reader.poll()
        {
            has_shm_frame = true;
            transport_ref.store(FrameTransport::SharedMemoryRgba as u8, Ordering::Release);
            if !logged_shm_active {
                logged_shm_active = true;
                push_log_line(
                    &logs_ref,
                    started_at,
                    LogLevel::Info,
                    "ranchu",
                    format!(
                        "First frame.shm RGBA8 frame received ({w}x{h}) after {:.2}s",
                        started_at.elapsed().as_secs_f32()
                    ),
                );
            }
            publish_frame(&fb_ref, &times_ref, &waker_ref, w, h, pixels);
        }

        if !has_shm_frame {
            let interval = if saw_non_black_qmp {
                QMP_DUMP_INTERVAL_ACTIVE
            } else {
                QMP_DUMP_INTERVAL_INITIAL
            };
            if last_qmp_dump.is_none_or(|t| t.elapsed() >= interval) {
                last_qmp_dump = Some(Instant::now());
                let mut need_connect = false;
                let mut dump_ok = false;

                if let Ok(mut guard) = ctrl_qmp.lock() {
                    if guard.is_none() {
                        need_connect = true;
                    } else if let Some(client) = guard.as_ref() {
                        match client.screendump(&fb_ppm_path) {
                            Ok(()) => dump_ok = true,
                            Err(_) => {
                                *guard = None;
                                need_connect = true;
                            }
                        }
                    }
                }

                if need_connect
                    && last_qmp_connect_fail
                        .is_none_or(|t| t.elapsed() >= QMP_CONNECT_RETRY_BACKOFF)
                {
                    match QmpClient::connect_unix(&qmp_ctrl_sock, QMP_CONNECT_TIMEOUT) {
                        Ok(client) => {
                            last_qmp_connect_fail = None;
                            if client.screendump(&fb_ppm_path).is_ok() {
                                dump_ok = true;
                            }
                            if let Ok(mut guard) = ctrl_qmp.lock() {
                                *guard = Some(client);
                            }
                        }
                        Err(_) => {
                            last_qmp_connect_fail = Some(Instant::now());
                        }
                    }
                }

                if dump_ok
                    && let Ok(bytes) = fs::read(&fb_ppm_path)
                    && let Some((w, h, rgba)) = parse_ppm_p6_to_rgba(&bytes)
                {
                    let all_black = is_all_black_rgba(&rgba);
                    if !all_black {
                        saw_non_black_qmp = true;
                    }
                    transport_ref.store(FrameTransport::QmpScreendump as u8, Ordering::Release);
                    if !logged_qmp_active && !all_black {
                        logged_qmp_active = true;
                        push_log_line(
                            &logs_ref,
                            started_at,
                            LogLevel::Info,
                            "ranchu",
                            format!(
                                "First non-black QMP screendump frame received ({w}x{h}) after {:.2}s",
                                started_at.elapsed().as_secs_f32()
                            ),
                        );
                    }
                    if !all_black || !published_any_qmp {
                        published_any_qmp = true;
                        publish_frame(&fb_ref, &times_ref, &waker_ref, w, h, Arc::from(rgba));
                    }
                }
            }
        }

        sleep_interruptible(&stop_flag, SHM_POLL_INTERVAL);
    }
}

fn is_all_black_rgba(pixels: &[u8]) -> bool {
    pixels
        .as_chunks::<4>()
        .0
        .iter()
        .all(|px| px[0] == 0 && px[1] == 0 && px[2] == 0)
}

fn publish_frame(
    fb_ref: &Arc<Mutex<SharedFbState>>,
    times_ref: &Arc<Mutex<VecDeque<Instant>>>,
    waker_ref: &Arc<Mutex<Option<FrameWaker>>>,
    width: u32,
    height: u32,
    pixels: Arc<[u8]>,
) {
    let now = Instant::now();
    {
        let mut times = times_ref
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        times.push_back(now);
        while let Some(&front) = times.front() {
            if now.duration_since(front) > FPS_WINDOW {
                times.pop_front();
            } else {
                break;
            }
        }
    }
    {
        let mut guard = fb_ref
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        guard.count = guard.count.saturating_add(1);
        guard.width = width;
        guard.height = height;
        guard.pixels = pixels;
    }
    let waker = waker_ref
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
        .clone();
    if let Some(wake) = waker {
        wake();
    }
}

fn push_log_line(
    logs: &Arc<Mutex<LogRing>>,
    started_at: Instant,
    level: LogLevel,
    source: &str,
    message: impl Into<String>,
) {
    let timestamp_ms = started_at.elapsed().as_millis() as u64;
    if let Ok(mut guard) = logs.lock() {
        guard.push(ConsoleLine {
            timestamp_ms,
            level,
            source: source.to_string(),
            message: message.into(),
        });
    }
}

fn set_stage(stage: &Arc<Mutex<String>>, text: &str) {
    if let Ok(mut guard) = stage.lock() {
        guard.clear();
        guard.push_str(text);
    }
}

fn parse_dmesg_level(line: &str) -> LogLevel {
    let trimmed = line.trim_start();
    if trimmed.starts_with("<0>")
        || trimmed.starts_with("<1>")
        || trimmed.starts_with("<2>")
        || trimmed.starts_with("<3>")
    {
        return LogLevel::Error;
    }
    if trimmed.starts_with("<4>") {
        return LogLevel::Warn;
    }
    let lower = trimmed.to_ascii_lowercase();
    if lower.contains("panic")
        || lower.contains("fatal")
        || lower.contains("segfault")
        || lower.contains("out of memory")
    {
        return LogLevel::Error;
    }
    if lower.contains("error") || lower.contains("failed") || lower.contains("warn") {
        return LogLevel::Warn;
    }
    LogLevel::Kernel
}

fn sleep_interruptible(stop_flag: &AtomicBool, dur: Duration) {
    let deadline = Instant::now() + dur;
    while !stop_flag.load(Ordering::Acquire) {
        let now = Instant::now();
        if now >= deadline {
            return;
        }
        thread::sleep((deadline - now).min(Duration::from_millis(25)));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_test_dir(tag: &str) -> PathBuf {
        let n = RUN_DIR_COUNTER.fetch_add(1, Ordering::Relaxed);
        let dir = std::env::temp_dir().join(format!(
            "wizard-ranchu-unit-{}-{tag}-{n}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).expect("create temp test dir");
        dir
    }

    fn write_u32_le(buf: &mut [u8], off: usize, val: u32) {
        buf[off..off + 4].copy_from_slice(&val.to_le_bytes());
    }

    fn sample_rom(dir: &Path, android_version: &str, with_cache: bool) -> AndroidRomSpec {
        let kernel = dir.join("kernel-ranchu");
        let ramdisk = dir.join("ramdisk.img");
        let system = dir.join("system.img");
        let userdata = dir.join("userdata.img");
        let cache = dir.join("cache.img");

        for p in [&kernel, &ramdisk, &system, &userdata] {
            fs::write(p, b"img").expect("write rom image");
        }
        if with_cache {
            fs::write(&cache, b"img").expect("write cache image");
        }

        AndroidRomSpec {
            output_dir: dir.to_path_buf(),
            kernel_path: kernel,
            ramdisk_path: ramdisk,
            system_img: system,
            userdata_img: userdata,
            cache_img: cache,
            sysdir: dir.to_path_buf(),
            model_code: "GT-I9500".to_string(),
            model_name: "Galaxy S4".to_string(),
            android_version: android_version.to_string(),
            touchwiz_version: Some("TouchWiz Nature UX 2.5".to_string()),
            lcd_width: 480,
            lcd_height: 800,
            lcd_density: 240,
            ram_mb: 1024,
            vm_heap_mb: 128,
            gpu_mode: "swiftshader_indirect".to_string(),
        }
    }

    #[test]
    fn frame_shm_reader_validates_cycles_slots_and_resets_seq() {
        let dir = temp_test_dir("shm");
        let shm_path = dir.join("frame.shm");
        let nbufs = 3u32;
        let stride_cap = 64usize; // enough for 4x4 RGBA8888 (64 bytes)
        let total = VM_FRAME_SHM_HDR_SIZE + nbufs as usize * stride_cap;
        let mut backing = vec![0u8; total];

        write_u32_le(&mut backing, SHM_OFF_MAGIC, VM_FRAME_SHM_MAGIC);
        write_u32_le(&mut backing, SHM_OFF_VERSION, VM_FRAME_SHM_VERSION);
        write_u32_le(&mut backing, SHM_OFF_NBUFS, nbufs);
        write_u32_le(&mut backing, SHM_OFF_STRIDE_CAP, stride_cap as u32);
        write_u32_le(&mut backing, 16, 4); // disp_w
        write_u32_le(&mut backing, 20, 4); // disp_h
        write_u32_le(&mut backing, SHM_OFF_SEQ, 0);
        write_u32_le(&mut backing, SHM_OFF_FORMAT, 0);
        fs::write(&shm_path, &backing).expect("write shm");

        let mut reader = FrameShmReader::open(&shm_path).expect("open valid shm");
        assert!(reader.poll().is_none(), "seq == 0 must yield None");

        // Helper writing a frame directly to the backing file (visible through MAP_SHARED).
        let write_frame = |seq: u32, slot: u32, w: u32, h: u32, px: [u8; 4]| {
            let mut file = fs::OpenOptions::new()
                .read(true)
                .write(true)
                .open(&shm_path)
                .expect("open shm rw");
            if (slot as usize) < nbufs as usize {
                let data_off = VM_FRAME_SHM_HDR_SIZE + slot as usize * stride_cap;
                let bytes = px.repeat((w * h) as usize);
                if bytes.len() <= stride_cap {
                    file.seek(SeekFrom::Start(data_off as u64)).unwrap();
                    file.write_all(&bytes).unwrap();
                }
            }
            file.seek(SeekFrom::Start(SHM_OFF_SLOT as u64)).unwrap();
            file.write_all(&slot.to_le_bytes()).unwrap();
            file.write_all(&w.to_le_bytes()).unwrap();
            file.write_all(&h.to_le_bytes()).unwrap();
            file.write_all(&0u32.to_le_bytes()).unwrap();
            file.seek(SeekFrom::Start(SHM_OFF_SEQ as u64)).unwrap();
            file.write_all(&seq.to_le_bytes()).unwrap();
            file.flush().unwrap();
        };

        // Cycle through all 3 slots.
        for (seq, slot, px) in [
            (1u32, 0u32, [255, 0, 0, 255]),
            (2u32, 1u32, [0, 255, 0, 255]),
            (3u32, 2u32, [0, 0, 255, 255]),
        ] {
            write_frame(seq, slot, 2, 2, px);
            let (w, h, pixels) = reader.poll().expect("new frame");
            assert_eq!((w, h), (2, 2));
            assert_eq!(&pixels[..4], &px);
            assert!(reader.poll().is_none(), "unchanged seq must yield None");
        }

        // Sequence reset (new_seq < last_seq) must emit the frame again.
        write_frame(1, 0, 2, 2, [10, 20, 30, 255]);
        let (w, h, pixels) = reader.poll().expect("seq reset frame");
        assert_eq!((w, h), (2, 2));
        assert_eq!(&pixels[..4], &[10, 20, 30, 255]);

        // Out-of-bounds slot rejected.
        write_frame(4, 3, 2, 2, [1, 2, 3, 255]);
        assert!(reader.poll().is_none(), "slot >= nbufs must be rejected");

        // Out-of-bounds dimensions rejected (both > MAX_DIM and > stride_cap).
        write_frame(5, 0, VM_FRAME_SHM_MAX_DIM + 1, 1, [1, 2, 3, 255]);
        assert!(reader.poll().is_none(), "dim > MAX_DIM must be rejected");
        write_frame(6, 0, 5, 5, [1, 2, 3, 255]); // 100 > stride_cap (64)
        assert!(
            reader.poll().is_none(),
            "frame > stride_cap must be rejected"
        );

        // Invalid header magic rejected on open.
        let bad_path = dir.join("bad.shm");
        write_u32_le(&mut backing, SHM_OFF_MAGIC, 0xDEAD_BEEF);
        fs::write(&bad_path, &backing).expect("write bad shm");
        assert!(FrameShmReader::open(&bad_path).is_err());

        // Truncated file rejected on open.
        let trunc_path = dir.join("trunc.shm");
        write_u32_le(&mut backing, SHM_OFF_MAGIC, VM_FRAME_SHM_MAGIC);
        fs::write(&trunc_path, &backing[..total - 1]).expect("write trunc shm");
        assert!(FrameShmReader::open(&trunc_path).is_err());

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn parse_ppm_p6_handles_comments_and_rejects_invalid_inputs() {
        let mut ppm = Vec::new();
        ppm.extend_from_slice(b"P6\n# QEMU screendump\n2 # width\n2\n# maxval\n255\n");
        ppm.extend_from_slice(&[
            255, 0, 0, // red
            0, 255, 0, // green
            0, 0, 255, // blue
            12, 34, 56, // custom
        ]);

        let (w, h, rgba) = parse_ppm_p6_to_rgba(&ppm).expect("valid P6");
        assert_eq!((w, h), (2, 2));
        assert_eq!(
            rgba,
            vec![
                255, 0, 0, 255, //
                0, 255, 0, 255, //
                0, 0, 255, 255, //
                12, 34, 56, 255,
            ]
        );

        // Wrong magic (P3).
        assert!(parse_ppm_p6_to_rgba(b"P3\n1 1\n255\n1 2 3").is_none());
        // Wrong maxval (65535).
        assert!(parse_ppm_p6_to_rgba(b"P6\n1 1\n65535\n\x00\x00\x00\x00\x00\x00").is_none());
        // Truncated RGB payload.
        assert!(parse_ppm_p6_to_rgba(b"P6\n2 2\n255\n\x01\x02\x03").is_none());
        // Zero / oversized dimensions.
        assert!(parse_ppm_p6_to_rgba(b"P6\n0 1\n255\n").is_none());
        assert!(parse_ppm_p6_to_rgba(b"P6\n9000 1\n255\n").is_none());
    }

    #[test]
    fn build_ranchu_args_api10_and_api19_invariants() {
        let dir = temp_test_dir("args");
        let run_dir = dir.join("run");
        fs::create_dir_all(&run_dir).unwrap();

        let rom10 = sample_rom(&dir, "2.3.6", true);
        let args10 = build_ranchu_args(&rom10, 512, &run_dir);
        let joined10 = args10.join(" ");

        assert!(!args10.iter().any(|a| a == "-g"), "must never pass -g");
        assert!(args10.contains(&"-display".to_string()));
        assert!(args10.contains(&"none".to_string()));
        assert!(args10.contains(&"-no-reboot".to_string()));
        assert!(joined10.contains("qemu.gles=0"));
        assert!(!joined10.contains("androidboot.selinux=permissive"));

        // Reverse drive order: ddata -> dcache -> dsys.
        let pos_data = args10
            .iter()
            .position(|a| a.contains("id=ddata"))
            .expect("ddata present");
        let pos_cache = args10
            .iter()
            .position(|a| a.contains("id=dcache"))
            .expect("dcache present");
        let pos_sys = args10
            .iter()
            .position(|a| a.contains("id=dsys"))
            .expect("dsys present");
        assert!(pos_data < pos_cache && pos_cache < pos_sys);
        assert!(args10[pos_sys].contains("snapshot=on,cache=unsafe"));
        assert!(!args10[pos_sys].contains("readonly=on"));

        assert!(joined10.contains("qmp-input.sock,server,nowait"));
        assert!(joined10.contains("qmp-ctrl.sock,server,nowait"));
        assert!(joined10.contains("console.sock,server,nowait"));
        assert!(joined10.contains("serial.log"));

        // API 19 adds qemu.gles=1 and permissive SELinux; missing cache omits dcache cleanly.
        let dir19 = temp_test_dir("args19");
        let rom19 = sample_rom(&dir19, "4.4.2", false);
        let args19 = build_ranchu_args(&rom19, 1024, &run_dir);
        let joined19 = args19.join(" ");
        assert!(joined19.contains("qemu.gles=1"));
        assert!(joined19.contains("androidboot.selinux=permissive"));
        assert!(!args19.iter().any(|a| a.contains("id=dcache")));
        assert!(args19.iter().any(|a| a.contains("id=ddata")));
        assert!(args19.iter().any(|a| a.contains("id=dsys")));

        let _ = fs::remove_dir_all(&dir);
        let _ = fs::remove_dir_all(&dir19);
    }

    #[test]
    fn boot_stage_milestones_and_probe_parsing() {
        assert_eq!(
            parse_boot_stage_from_line("[    0.000000] Linux version 3.10.0+"),
            Some("Linux kernel booting...")
        );
        assert_eq!(
            parse_boot_stage_from_line("[    1.234] EXT4-fs (vda): mounted filesystem"),
            Some("System partition mounted (vda)")
        );
        assert!(is_userspace_ready_for_probe(
            "EXT4-fs (vda): mounted filesystem"
        ));
        assert!(is_userspace_ready_for_probe(
            "Freeing unused kernel memory: 256K"
        ));
        assert_eq!(
            parse_boot_stage_from_line("[    2.000] Freeing unused kernel memory: 256K"),
            Some("Starting Android init...")
        );
        assert_eq!(
            parse_boot_stage_from_line("init: starting 'zygote'"),
            Some("Zygote starting...")
        );
        assert_eq!(
            parse_boot_stage_from_line("init: starting 'surfaceflinger'"),
            Some("SurfaceFlinger starting...")
        );

        // Echoed command line must not trigger false boot completion.
        assert_eq!(
            parse_boot_probe_reply(
                "echo WIZ_BOOT=$(getprop sys.boot_completed) WIZ_SF=$(getprop init.svc.surfaceflinger)"
            ),
            None
        );
        assert_eq!(
            parse_boot_probe_reply("WIZ_BOOT=0 WIZ_SF=running WIZ_ZYG=running"),
            Some(BootProbeStatus {
                boot_completed: false,
                surfaceflinger_running: true,
                zygote_running: true,
            })
        );
        assert_eq!(
            parse_boot_stage_from_line("WIZ_BOOT=0 WIZ_SF=running WIZ_ZYG=running"),
            Some("SurfaceFlinger up — starting system services...")
        );
        assert_eq!(
            parse_boot_stage_from_line("WIZ_BOOT=1 WIZ_SF=running WIZ_ZYG=running"),
            Some("Boot completed")
        );
    }

    #[test]
    fn proc_maps_parser_extracts_unique_arm64_lib_dirs() {
        let maps = "\
7f0000-7f1000 r-xp 00000000 fe:00 1 /data/app/~~abc==/dev.theatlasteam.wizard-xyz==/lib/arm64/libwizard_app.so\n\
7f2000-7f3000 r-xp 00000000 fe:00 2 /data/app/~~abc==/dev.theatlasteam.wizard-xyz==/lib/arm64/libsigfix.so (deleted)\n\
7f4000-7f5000 r-xp 00000000 fe:00 3 /system/lib64/libc.so\n\
7f6000-7f7000 r-xp 00000000 fe:00 4 /opt/custom/libwizard_app.so\n\
7f8000-7f9000 r-xp 00000000 fe:00 5 /opt/jni/libwizard_jni.so\n";
        let dirs = parse_lib_dirs_from_proc_maps(maps);
        assert_eq!(
            dirs,
            vec![
                PathBuf::from("/data/app/~~abc==/dev.theatlasteam.wizard-xyz==/lib/arm64"),
                PathBuf::from("/opt/custom"),
                PathBuf::from("/opt/jni"),
            ]
        );
    }
}
