//! Multi-version Android TouchWiz VM engine backed by Android Emulator (`qemu-system-armel-headless`).

use std::collections::{BTreeSet, HashSet, VecDeque};
use std::fs;
use std::io::{BufRead, BufReader};
use std::net::TcpListener;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicBool, AtomicU8, Ordering};
use std::sync::mpsc::{self, Sender};
use std::sync::{Arc, Mutex};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};
use wizard_fw::TransplantedRom;

use crate::adb_fb::{adb_shell, ensure_adb_server, fetch_framebuffer, find_adb_binary};
use crate::emu_console::{EmuConsoleClient, decode_png_to_framebuffer, x11_keysym_to_evdev};
use crate::framebuffer::Framebuffer;
use crate::grpc_emu::{
    GrpcEmuClient, GrpcKeyEventType, GrpcPhoneOp, evdev_name_to_code, pick_free_grpc_port,
};
use crate::qemu::{
    BootMode, ConsoleLine, EmuError, LogLevel, QemuCommandSpec, configure_hidden_command,
};
use crate::qmp::{JsonValue, parse_json};

/// Console ports safe for dynamic allocation (deliberately excludes `5560` and `5562`).
const CANDIDATE_CONSOLE_PORTS: &[u16] = &[
    5554, 5556, 5558, 5564, 5566, 5568, 5570, 5572, 5574, 5576, 5578, 5580, 5582, 5584,
];
const FRAME_INTERVAL: Duration = Duration::from_millis(33); // ~30 FPS cap (ADB raw framebuffer)
const CONSOLE_PNG_INTERVAL: Duration = Duration::from_millis(25); // fallback console GPU PNG stream
const CONSOLE_CONNECT_TIMEOUT: Duration = Duration::from_secs(20);
const ATOMIC_TAP_DURATION: Duration = Duration::from_millis(25);
const FPS_WINDOW: Duration = Duration::from_secs(1);

/// Active framebuffer transport used by [`AndroidTouchWizVm`] and on-device Ranchu VMs.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[repr(u8)]
pub enum FrameTransport {
    Connecting = 0,
    GrpcRgba = 1,
    ConsolePng = 2,
    AdbFramebuffer = 3,
    SharedMemoryRgba = 4,
    QmpScreendump = 5,
}

impl FrameTransport {
    /// Returns a concise UI-friendly label for the active stream transport.
    pub fn label(self) -> &'static str {
        match self {
            FrameTransport::Connecting => "Connecting…",
            FrameTransport::GrpcRgba => "gRPC RGBA8 Stream",
            FrameTransport::ConsolePng => "Console GPU Stream",
            FrameTransport::AdbFramebuffer => "ADB Framebuffer",
            FrameTransport::SharedMemoryRgba => "Host GPU SHM Stream",
            FrameTransport::QmpScreendump => "Goldfish FB (QMP)",
        }
    }

    fn from_u8(val: u8) -> Self {
        match val {
            1 => FrameTransport::GrpcRgba,
            2 => FrameTransport::ConsolePng,
            3 => FrameTransport::AdbFramebuffer,
            4 => FrameTransport::SharedMemoryRgba,
            5 => FrameTransport::QmpScreendump,
            _ => FrameTransport::Connecting,
        }
    }
}

/// Detected Android SDK emulator runtime paths.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AndroidEmulatorPaths {
    pub sdk_root: PathBuf,
    pub emulator_bin: PathBuf,
    pub ld_library_path: String,
    pub avd_home: PathBuf,
    pub adb_bin: PathBuf,
}

/// Returns candidate portable runtime directories bundled alongside the WIZard executable,
/// in strict priority order:
/// 1. `<current_exe_dir>/runtime`
/// 2. `<current_exe_dir>/../runtime`
/// 3. `./runtime` (current working directory)
pub(crate) fn bundled_runtime_roots() -> Vec<PathBuf> {
    let exe = std::env::current_exe().ok();
    let cwd = std::env::current_dir().ok();
    bundled_runtime_roots_from(exe.as_deref(), cwd.as_deref())
}

fn bundled_runtime_roots_from(exe_path: Option<&Path>, cwd: Option<&Path>) -> Vec<PathBuf> {
    let mut roots = Vec::new();
    let mut push_unique = |path: PathBuf| {
        if !roots.contains(&path) {
            roots.push(path);
        }
    };

    if let Some(exe_dir) = exe_path.and_then(Path::parent) {
        push_unique(exe_dir.join("runtime"));
        if let Some(parent_dir) = exe_dir.parent() {
            push_unique(parent_dir.join("runtime"));
        }
    }
    if let Some(cwd_dir) = cwd {
        push_unique(cwd_dir.join("runtime"));
    } else {
        push_unique(PathBuf::from("runtime"));
    }
    roots
}

/// Returns candidate Android SDK roots from environment variables and standard OS locations.
pub(crate) fn system_android_sdk_roots() -> Vec<PathBuf> {
    let mut roots = Vec::new();
    let mut push_unique = |path: PathBuf| {
        if !path.as_os_str().is_empty() && !roots.contains(&path) {
            roots.push(path);
        }
    };

    for env_key in ["ANDROID_SDK_ROOT", "ANDROID_HOME"] {
        if let Some(val) = std::env::var_os(env_key) {
            push_unique(PathBuf::from(val));
        }
    }
    if let Some(home) = std::env::var_os("HOME").or_else(|| std::env::var_os("USERPROFILE")) {
        let home_path = PathBuf::from(home);
        push_unique(home_path.join("Android").join("Sdk"));
        push_unique(home_path.join("Library").join("Android").join("sdk"));
    }
    if let Some(local_app_data) = std::env::var_os("LOCALAPPDATA") {
        push_unique(PathBuf::from(local_app_data).join("Android").join("Sdk"));
    }
    push_unique(PathBuf::from("/mnt/Files/Android/sdk"));
    push_unique(PathBuf::from("/run/media/atlas/Files/Android/sdk"));
    roots
}

/// Relative paths to the headless ARMel QEMU binary inside an SDK or bundled `runtime/` root.
fn qemu_armel_candidates() -> &'static [&'static str] {
    #[cfg(target_os = "linux")]
    {
        &["emulator/qemu/linux-x86_64/qemu-system-armel-headless"]
    }
    #[cfg(target_os = "windows")]
    {
        &["emulator/qemu/windows-x86_64/qemu-system-armel-headless.exe"]
    }
    #[cfg(all(target_os = "macos", target_arch = "aarch64"))]
    {
        &[
            "emulator/qemu/darwin-aarch64/qemu-system-armel-headless",
            "emulator/qemu/darwin-x86_64/qemu-system-armel-headless",
        ]
    }
    #[cfg(all(target_os = "macos", target_arch = "x86_64"))]
    {
        &["emulator/qemu/darwin-x86_64/qemu-system-armel-headless"]
    }
    #[cfg(not(any(
        target_os = "linux",
        target_os = "windows",
        all(target_os = "macos", any(target_arch = "aarch64", target_arch = "x86_64"))
    )))]
    {
        &["emulator/qemu/linux-x86_64/qemu-system-armel-headless"]
    }
}

fn format_library_search_path(lib64: &Path, swift: &Path) -> String {
    let sep = if cfg!(target_os = "windows") { ";" } else { ":" };
    format!("{}{sep}{}", lib64.display(), swift.display())
}

#[cfg(target_os = "windows")]
fn prepend_to_path(prefix: &str, existing: Option<&std::ffi::OsStr>) -> std::ffi::OsString {
    let mut out = std::ffi::OsString::from(prefix);
    if let Some(prev) = existing
        && !prev.is_empty()
    {
        out.push(";");
        out.push(prev);
    }
    out
}

fn detect_android_emulator_in(
    sdk_candidates: &[PathBuf],
    adb_bin: PathBuf,
) -> Option<AndroidEmulatorPaths> {
    #[cfg(target_os = "linux")]
    let avd_home = {
        let shm_dir = PathBuf::from("/dev/shm");
        let shm_avd = shm_dir.join("wizard-avd");
        if shm_dir.is_dir() && fs::create_dir_all(&shm_avd).is_ok() {
            shm_avd
        } else {
            default_android_cache_root().join("avd")
        }
    };
    #[cfg(not(target_os = "linux"))]
    let avd_home = default_android_cache_root().join("avd");

    for sdk_root in sdk_candidates {
        for rel in qemu_armel_candidates() {
            let emulator_bin = sdk_root.join(rel);
            if emulator_bin.is_file() {
                let lib64 = sdk_root.join("emulator").join("lib64");
                let swift = lib64.join("gles_swiftshader");
                let ld_library_path = format_library_search_path(&lib64, &swift);
                return Some(AndroidEmulatorPaths {
                    sdk_root: sdk_root.clone(),
                    emulator_bin,
                    ld_library_path,
                    avd_home,
                    adb_bin,
                });
            }
        }
    }
    None
}

/// Probes bundled `<exe_dir>/runtime/` roots first, then `ANDROID_SDK_ROOT`/`ANDROID_HOME`
/// and standard OS SDK locations for `qemu-system-armel-headless(.exe)`.
#[cfg(not(target_os = "android"))]
pub fn detect_android_emulator() -> Option<AndroidEmulatorPaths> {
    let mut sdk_candidates = bundled_runtime_roots();
    for root in system_android_sdk_roots() {
        if !sdk_candidates.contains(&root) {
            sdk_candidates.push(root);
        }
    }
    let adb_bin = find_adb_binary();
    detect_android_emulator_in(&sdk_candidates, adb_bin)
}

/// Delegates on-device runtime discovery to [`crate::ranchu_vm::detect_on_device_qemu`].
#[cfg(target_os = "android")]
pub fn detect_android_emulator() -> Option<AndroidEmulatorPaths> {
    let paths = crate::ranchu_vm::detect_on_device_qemu()?;
    let ld_library_path = paths.lib_dir.to_string_lossy().into_owned();
    Some(AndroidEmulatorPaths {
        sdk_root: paths.lib_dir,
        emulator_bin: paths.qemu_bin,
        ld_library_path,
        avd_home: default_android_cache_root().join("avd"),
        adb_bin: find_adb_binary(),
    })
}

/// Full specification for booting a transplanted Android TouchWiz ROM (API 10 GB through API 21 LP).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AndroidRomSpec {
    pub output_dir: PathBuf,
    pub kernel_path: PathBuf,
    pub ramdisk_path: PathBuf,
    pub system_img: PathBuf,
    pub userdata_img: PathBuf,
    pub cache_img: PathBuf,
    pub sysdir: PathBuf,
    pub model_code: String,
    pub model_name: String,
    pub android_version: String,
    pub touchwiz_version: Option<String>,
    pub lcd_width: u32,
    pub lcd_height: u32,
    pub lcd_density: u32,
    pub ram_mb: u32,
    pub vm_heap_mb: u32,
    pub gpu_mode: String,
}

impl AndroidRomSpec {
    /// Builds a boot specification from a [`TransplantedRom`] returned by `wizard-fw`.
    pub fn from_transplanted(rom: &TransplantedRom, sysdir: PathBuf) -> Self {
        let resolved_sysdir = if rom.output_dir.join("build.prop").is_file() {
            rom.output_dir.clone()
        } else {
            sysdir
        };
        let ram_mb = default_ram_mb_for_version(&rom.android_version);
        let vm_heap_mb = default_vm_heap_for_ram(ram_mb);
        Self {
            output_dir: rom.output_dir.clone(),
            kernel_path: rom.kernel_path.clone(),
            ramdisk_path: rom.ramdisk_path.clone(),
            system_img: rom.system_img.clone(),
            userdata_img: rom.userdata_img.clone(),
            cache_img: rom.cache_img.clone(),
            sysdir: resolved_sysdir,
            model_code: rom.model_code.clone(),
            model_name: rom.model_name.clone(),
            android_version: rom.android_version.clone(),
            touchwiz_version: infer_touchwiz_version(&rom.android_version).map(str::to_string),
            lcd_width: rom.lcd_width,
            lcd_height: rom.lcd_height,
            lcd_density: rom.lcd_density,
            ram_mb,
            vm_heap_mb,
            gpu_mode: "swiftshader_indirect".to_string(),
        }
    }

    /// Loads an [`AndroidRomSpec`] from a directory containing `transplant_meta.json` and ROM images.
    ///
    /// Supports both `wizard-fw`'s nested `{ "rom": { ... } }` format and flat metadata objects.
    pub fn from_rom_dir(dir: &Path) -> Result<Self, EmuError> {
        let meta_path = dir.join("transplant_meta.json");
        let content = fs::read_to_string(&meta_path).map_err(|e| {
            EmuError::AndroidError(format!("failed reading {}: {e}", meta_path.display()))
        })?;
        let parsed = parse_json(&content).map_err(|e| {
            EmuError::AndroidError(format!("invalid JSON in {}: {e}", meta_path.display()))
        })?;

        let rom_obj = parsed.get("rom").unwrap_or(&parsed);

        let model_code = json_str(rom_obj, "model_code")
            .or_else(|| json_str(&parsed, "model_code"))
            .unwrap_or_else(|| "UNKNOWN".to_string());
        let model_name = json_str(rom_obj, "model_name")
            .or_else(|| json_str(&parsed, "model_name"))
            .unwrap_or_else(|| model_code.clone());
        let android_version = json_str(rom_obj, "android_version")
            .or_else(|| json_str(&parsed, "android_version"))
            .unwrap_or_else(|| "2.3.6".to_string());
        let touchwiz_version = json_str(rom_obj, "touchwiz_version")
            .or_else(|| json_str(&parsed, "touchwiz_version"))
            .or_else(|| infer_touchwiz_version(&android_version).map(str::to_string));

        let lcd_width = json_u32(rom_obj, "lcd_width")
            .or_else(|| json_u32(&parsed, "lcd_width"))
            .unwrap_or(240);
        let lcd_height = json_u32(rom_obj, "lcd_height")
            .or_else(|| json_u32(&parsed, "lcd_height"))
            .unwrap_or(320);
        let lcd_density = json_u32(rom_obj, "lcd_density")
            .or_else(|| json_u32(&parsed, "lcd_density"))
            .unwrap_or(120);

        let default_ram = default_ram_mb_for_version(&android_version);
        let ram_mb = json_u32(rom_obj, "ram_mb")
            .or_else(|| json_u32(&parsed, "ram_mb"))
            .unwrap_or(default_ram);
        let vm_heap_mb = json_u32(rom_obj, "vm_heap_mb")
            .or_else(|| json_u32(&parsed, "vm_heap_mb"))
            .unwrap_or_else(|| default_vm_heap_for_ram(ram_mb));
        let gpu_mode = json_str(rom_obj, "gpu_mode")
            .or_else(|| json_str(&parsed, "gpu_mode"))
            .unwrap_or_else(|| "swiftshader_indirect".to_string());

        let resolve_file = |field: &str, default_name: &str| -> PathBuf {
            json_str(rom_obj, field)
                .map(PathBuf::from)
                .filter(|p| p.is_file())
                .unwrap_or_else(|| dir.join(default_name))
        };

        let kernel_path = resolve_file("kernel_path", "kernel-ranchu");
        let ramdisk_path = resolve_file("ramdisk_path", "ramdisk.img");
        let system_img = resolve_file("system_img", "system.img");
        let userdata_img = resolve_file("userdata_img", "userdata.img");
        let cache_img = resolve_file("cache_img", "cache.img");

        for (label, path) in [
            ("kernel-ranchu", &kernel_path),
            ("ramdisk.img", &ramdisk_path),
            ("system.img", &system_img),
            ("userdata.img", &userdata_img),
            ("cache.img", &cache_img),
        ] {
            if !path.is_file() {
                return Err(EmuError::AndroidError(format!(
                    "ROM directory {} is missing required file `{label}` ({})",
                    dir.display(),
                    path.display()
                )));
            }
        }

        let sysdir = resolve_sysdir(dir, &android_version);

        Ok(Self {
            output_dir: dir.to_path_buf(),
            kernel_path,
            ramdisk_path,
            system_img,
            userdata_img,
            cache_img,
            sysdir,
            model_code,
            model_name,
            android_version,
            touchwiz_version,
            lcd_width,
            lcd_height,
            lcd_density,
            ram_mb,
            vm_heap_mb,
            gpu_mode,
        })
    }

    /// Returns the Android API level inferred from `android_version`.
    pub fn api_level(&self) -> u32 {
        android_api_level_from_version(&self.android_version)
    }

    /// Returns a filesystem-safe base AVD slug for this ROM.
    pub fn avd_name(&self) -> String {
        let slug: String = self
            .model_code
            .chars()
            .map(|c| {
                if c.is_ascii_alphanumeric() {
                    c.to_ascii_lowercase()
                } else {
                    '-'
                }
            })
            .collect();
        let trimmed = slug.trim_matches('-');
        if trimmed.is_empty() {
            "wizard-android".to_string()
        } else {
            format!("wizard-{trimmed}")
        }
    }

    /// Returns the approximate userdata partition size label (e.g., `"256M"` or `"512M"`).
    pub fn data_partition_size_label(&self) -> String {
        if let Ok(meta) = fs::metadata(&self.userdata_img) {
            let mb = (meta.len() / (1024 * 1024)).max(128);
            return format!("{mb}M");
        }
        if self.api_level() >= 16 {
            "512M".to_string()
        } else {
            "256M".to_string()
        }
    }
}

/// Returns the cross-platform OS cache root directory used for WIZard Android data:
/// - Windows: `%LOCALAPPDATA%\wizard-android` (falling back to `%USERPROFILE%\.cache\wizard-android`)
/// - macOS: `~/Library/Caches/wizard-android`
/// - Linux: `/home/atlas/.cache/wizard-android` if present, otherwise `$HOME/.cache/wizard-android`
pub fn default_cache_root_dir() -> PathBuf {
    default_android_cache_root()
}

/// Returns candidate TouchWiz ROM search directories in strict priority order, deduplicated:
/// 1. `<exe_dir>/roms`
/// 2. `<exe_dir>`
/// 3. `<exe_dir>/../roms`
/// 4. `<cwd>/roms`
/// 5. `default_cache_root_dir().join("roms")`
/// 6. On Linux only: `/home/atlas/.cache/wizard-android/roms` fallback if not already listed.
pub fn rom_search_dirs() -> Vec<PathBuf> {
    let exe = std::env::current_exe().ok();
    let cwd = std::env::current_dir().ok();
    let cache_root = default_android_cache_root();
    rom_search_dirs_from(exe.as_deref(), cwd.as_deref(), &cache_root)
}

fn rom_search_dirs_from(
    exe_path: Option<&Path>,
    cwd: Option<&Path>,
    cache_root: &Path,
) -> Vec<PathBuf> {
    let mut roots = Vec::new();
    let mut push_unique = |path: PathBuf| {
        if !path.as_os_str().is_empty() && !roots.contains(&path) {
            roots.push(path);
        }
    };

    if let Some(exe_dir) = exe_path.and_then(Path::parent) {
        push_unique(exe_dir.join("roms"));
        push_unique(exe_dir.to_path_buf());
        if let Some(parent_dir) = exe_dir.parent() {
            push_unique(parent_dir.join("roms"));
        }
    }
    if let Some(cwd_dir) = cwd {
        push_unique(cwd_dir.join("roms"));
    } else {
        push_unique(PathBuf::from("roms"));
    }
    push_unique(cache_root.join("roms"));

    #[cfg(target_os = "linux")]
    push_unique(PathBuf::from("/home/atlas/.cache/wizard-android/roms"));

    roots
}

/// Scans the given root directories (one level deep) for valid transplanted TouchWiz ROM
/// directories containing `transplant_meta.json` and images, deduplicating by canonical path.
pub(crate) fn discover_touchwiz_roms_in_dirs(roots: &[PathBuf]) -> Vec<AndroidRomSpec> {
    let mut seen_dirs = BTreeSet::new();
    let mut specs = Vec::new();
    for root in roots {
        let Ok(entries) = fs::read_dir(root) else {
            continue;
        };
        for entry in entries.flatten() {
            let path = entry.path();
            if !path.is_dir() {
                continue;
            }
            let dedup_key = fs::canonicalize(&path).unwrap_or_else(|_| path.clone());
            if !seen_dirs.insert(dedup_key) {
                continue;
            }
            if !path.join("transplant_meta.json").is_file() {
                continue;
            }
            if let Ok(spec) = AndroidRomSpec::from_rom_dir(&path) {
                specs.push(spec);
            }
        }
    }

    specs.sort_by(|a, b| {
        b.api_level()
            .cmp(&a.api_level())
            .then_with(|| a.model_code.cmp(&b.model_code))
            .then_with(|| a.output_dir.cmp(&b.output_dir))
    });
    specs
}

/// Scans [`rom_search_dirs()`] for valid transplanted TouchWiz ROM directories containing
/// `transplant_meta.json` and images, deduplicating overlapping directories cleanly.
pub fn discover_cached_touchwiz_roms() -> Vec<AndroidRomSpec> {
    discover_touchwiz_roms_in_dirs(&rom_search_dirs())
}

/// Launch configuration for [`AndroidTouchWizVm`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AndroidTouchWizConfig {
    pub rom: AndroidRomSpec,
    pub console_port: Option<u16>,
    pub gpu_mode_override: Option<String>,
    pub ram_mb_override: Option<u32>,
    pub extra_args: Vec<String>,
}

impl AndroidTouchWizConfig {
    /// Creates a launch configuration from an [`AndroidRomSpec`] with automatic free port selection.
    pub fn from_rom(rom: AndroidRomSpec) -> Self {
        Self {
            rom,
            console_port: None,
            gpu_mode_override: None,
            ram_mb_override: None,
            extra_args: Vec::new(),
        }
    }

    /// Creates a launch configuration from a `wizard-fw` [`TransplantedRom`].
    pub fn from_transplanted(rom: &TransplantedRom, sysdir: PathBuf) -> Self {
        Self::from_rom(AndroidRomSpec::from_transplanted(rom, sysdir))
    }
}

struct SharedFbState {
    count: u64,
    width: u32,
    height: u32,
    pixels: Arc<[u8]>,
}

enum InputCommand {
    TouchDown { x: i32, y: i32 },
    TouchMove { x: i32, y: i32 },
    TouchUp { x: i32, y: i32 },
    TapKey { key_name: String },
    Key { key_name: String, down: bool },
    GsmCall { number: String },
    GsmCancel { number: String },
    SendSms { sender: String, message: String },
    Stop,
}

type FrameWaker = Arc<dyn Fn() + Send + Sync>;

/// Running multi-version Android TouchWiz VM managed via:
/// - Push-driven gRPC `streamScreenshot(inline RGBA8888)` (API >= 16), falling back gracefully
///   to Console GPU PNG (`screenrecord screenshot`) if gRPC disconnects.
/// - Pure-Rust ADB `framebuffer:` (API < 16).
/// - Dedicated non-blocking input worker thread with its own separate Emulator Console TCP socket
///   (and gRPC `sendKey`/`sendTouch` support) that NEVER shares a mutex with framebuffer capture.
pub struct AndroidTouchWizVm {
    pid: u32,
    console_port: u16,
    grpc_port: u16,
    serial: String,
    rom: AndroidRomSpec,
    gpu_mode: String,
    command_spec: QemuCommandSpec,
    child: Mutex<Option<Child>>,
    logcat_child: Arc<Mutex<Option<Child>>>,
    /// Dedicated console client strictly for shutdown (`kill`), never shared with input or FB.
    control_console: Arc<Mutex<Option<Arc<EmuConsoleClient>>>>,
    input_tx: Mutex<Option<Sender<InputCommand>>>,
    touch_is_down: AtomicBool,
    fb_temp_path: Option<PathBuf>,
    fb: Arc<Mutex<SharedFbState>>,
    frame_times: Arc<Mutex<VecDeque<Instant>>>,
    frame_waker: Arc<Mutex<Option<FrameWaker>>>,
    frame_transport: Arc<AtomicU8>,
    logs: Arc<Mutex<Vec<ConsoleLine>>>,
    boot_completed: Arc<AtomicBool>,
    boot_stage: Arc<Mutex<String>>,
    stop_flag: Arc<AtomicBool>,
    threads: Mutex<Vec<JoinHandle<()>>>,
    stopped: AtomicBool,
    started_at: Instant,
}

impl AndroidTouchWizVm {
    /// Spawns `qemu-system-armel-headless` with `-grpc <port>` and starts background threads for:
    /// 1. Dedicated non-blocking input worker (own TCP socket + gRPC `sendKey`/`sendTouch`, Move coalescing, atomic 25ms taps).
    /// 2. `sys.boot_completed` polling, `logcat` streaming, and post-boot stay-awake setup.
    /// 3. Push-driven gRPC `streamScreenshot(inline RGBA8888)` (API >= 16, fallback Console PNG) or ADB `framebuffer:` (API < 16).
    ///
    /// Returns quickly without waiting for Android boot to finish.
    pub fn start(config: AndroidTouchWizConfig) -> Result<Self, EmuError> {
        let paths = detect_android_emulator().ok_or_else(|| {
            EmuError::AndroidError(
                "Android emulator binary `qemu-system-armel-headless` not found in SDK".into(),
            )
        })?;

        let rom = config.rom;
        validate_rom_files(&rom)?;

        let console_port = match config.console_port {
            Some(port) => {
                if port % 2 != 0 {
                    return Err(EmuError::AndroidError(format!(
                        "Android console port must be even, got {port}"
                    )));
                }
                if !is_port_pair_bindable(port) {
                    return Err(EmuError::AndroidError(format!(
                        "Android console port pair ({port}, {}) is already in use",
                        port + 1
                    )));
                }
                port
            }
            None => pick_free_console_port()?,
        };
        let adb_port = console_port + 1;
        let grpc_port = pick_free_grpc_port()?;
        let serial = format!("emulator-{console_port}");

        let env_gpu_override = std::env::var("WIZARD_GPU_MODE").ok();
        let gpu_mode = resolve_gpu_mode(
            &rom.gpu_mode,
            config.gpu_mode_override.as_deref(),
            env_gpu_override.as_deref(),
        );
        let gpu_source = if config
            .gpu_mode_override
            .as_deref()
            .is_some_and(|s| !s.trim().is_empty())
        {
            "override"
        } else if env_gpu_override
            .as_deref()
            .is_some_and(|s| !s.trim().is_empty())
        {
            "WIZARD_GPU_MODE"
        } else {
            "rom default"
        };
        let ram_mb = config.ram_mb_override.unwrap_or(rom.ram_mb);
        let vm_heap_mb = default_vm_heap_for_ram(ram_mb);

        let avd_name = format!("{}-{}", rom.avd_name(), console_port);
        let mut startup_warnings = cleanup_corrupt_qcow2_overlays(&[
            &rom.system_img,
            &rom.userdata_img,
            &rom.cache_img,
        ]);
        startup_warnings.extend(ensure_avd_files(
            &paths.avd_home,
            &rom,
            &avd_name,
            &gpu_mode,
            ram_mb,
            vm_heap_mb,
        )?);

        ensure_adb_server()?;

        let mut args = vec![
            "-avd".to_string(),
            avd_name.clone(),
            "-ranchu".to_string(),
            "-ports".to_string(),
            format!("{console_port},{adb_port}"),
            "-grpc".to_string(),
            grpc_port.to_string(),
            "-sysdir".to_string(),
            rom.sysdir.to_string_lossy().into_owned(),
            "-kernel".to_string(),
            rom.kernel_path.to_string_lossy().into_owned(),
            "-ramdisk".to_string(),
            rom.ramdisk_path.to_string_lossy().into_owned(),
            "-system".to_string(),
            rom.system_img.to_string_lossy().into_owned(),
            "-data".to_string(),
            rom.userdata_img.to_string_lossy().into_owned(),
            "-cache".to_string(),
            rom.cache_img.to_string_lossy().into_owned(),
            "-no-window".to_string(),
            "-no-audio".to_string(),
            "-no-boot-anim".to_string(),
            "-no-snapshot".to_string(),
            "-read-only".to_string(),
            "-gpu".to_string(),
            gpu_mode.clone(),
        ];
        if rom.api_level() >= 19 {
            args.push("-selinux".to_string());
            args.push("permissive".to_string());
        }
        args.extend(config.extra_args.iter().cloned());

        let binary_str = paths.emulator_bin.to_string_lossy().into_owned();
        let command_spec = build_android_command_spec(&binary_str, &args);

        let mut child_cmd = Command::new(&paths.emulator_bin);
        configure_hidden_command(&mut child_cmd);
        // The headless QEMU binary derives `emulator/lib64` and `emulator/lib/*.ini` from
        // ANDROID_EMULATOR_LAUNCHER_DIR. Without it, renderer setup fails with
        // "Invalid GLES library mode 'swiftshader'" / "<unknown-launcher-dir>".
        let launcher_dir = paths.sdk_root.join("emulator");
        child_cmd
            .args(&args)
            .env("ANDROID_AVD_HOME", &paths.avd_home)
            .env("ANDROID_SDK_ROOT", &paths.sdk_root)
            .env("ANDROID_EMULATOR_LAUNCHER_DIR", &launcher_dir)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());

        #[cfg(target_os = "linux")]
        child_cmd.env("LD_LIBRARY_PATH", &paths.ld_library_path);
        #[cfg(target_os = "macos")]
        child_cmd.env("DYLD_LIBRARY_PATH", &paths.ld_library_path);
        #[cfg(target_os = "windows")]
        {
            let existing = std::env::var_os("PATH");
            child_cmd.env("PATH", prepend_to_path(&paths.ld_library_path, existing.as_deref()));
        }

        let mut child = child_cmd.spawn().map_err(|source| EmuError::SpawnFailed {
            binary: binary_str.clone(),
            source,
        })?;

        let pid = child.id();
        let stdout = child.stdout.take();
        let stderr = child.stderr.take();
        let started_at = Instant::now();

        let logs = Arc::new(Mutex::new(Vec::new()));
        let logcat_child: Arc<Mutex<Option<Child>>> = Arc::new(Mutex::new(None));
        let control_console: Arc<Mutex<Option<Arc<EmuConsoleClient>>>> = Arc::new(Mutex::new(None));
        let use_grpc_fb = rom.api_level() >= 16;
        let fb_temp_path = use_grpc_fb
            .then(|| std::env::temp_dir().join(format!("wizard-fb-{console_port}.png")));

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
        let boot_stage = Arc::new(Mutex::new("Starting QEMU kernel...".to_string()));
        let stop_flag = Arc::new(AtomicBool::new(false));

        let (input_tx, input_rx) = mpsc::channel::<InputCommand>();

        for warn in startup_warnings {
            push_log_line(&logs, started_at, LogLevel::Warn, "android", warn);
        }

        push_log_line(
            &logs,
            started_at,
            LogLevel::Info,
            "android",
            format!(
                "Spawned {} {} (Android {}, API {}, {}x{} @ {}dpi, {} MB RAM, GPU={gpu_mode} [{gpu_source}]) [pid={pid}, serial={serial}, grpc=:{grpc_port}]",
                rom.model_code,
                rom.model_name,
                rom.android_version,
                rom.api_level(),
                rom.lcd_width,
                rom.lcd_height,
                rom.lcd_density,
                ram_mb
            ),
        );

        let mut threads = Vec::new();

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

        // Background thread 1: connect dedicated shutdown/control Emulator Console TCP socket.
        {
            let control_ref = Arc::clone(&control_console);
            let logs_ref = Arc::clone(&logs);
            let stop_ref = Arc::clone(&stop_flag);
            threads.push(thread::spawn(move || {
                let deadline = Instant::now() + CONSOLE_CONNECT_TIMEOUT;
                while !stop_ref.load(Ordering::Acquire) && Instant::now() < deadline {
                    match EmuConsoleClient::connect(console_port, Duration::from_secs(2)) {
                        Ok(client) => {
                            push_log_line(
                                &logs_ref,
                                started_at,
                                LogLevel::Info,
                                "android",
                                format!("Emulator console connected on 127.0.0.1:{console_port}"),
                            );
                            if let Ok(mut guard) = control_ref.lock() {
                                *guard = Some(Arc::new(client));
                            }
                            return;
                        }
                        Err(_) => {
                            sleep_interruptible(&stop_ref, Duration::from_millis(250));
                        }
                    }
                }
                if !stop_ref.load(Ordering::Acquire) {
                    push_log_line(
                        &logs_ref,
                        started_at,
                        LogLevel::Warn,
                        "android",
                        format!(
                            "Emulator console on 127.0.0.1:{console_port} did not become ready within {}s",
                            CONSOLE_CONNECT_TIMEOUT.as_secs()
                        ),
                    );
                }
            }));
        }

        // Background thread 2: dedicated NON-BLOCKING input worker with its OWN separate TCP
        // socket (+ gRPC client for reliable key/touch delivery on API >= 16). NEVER shares a mutex
        // with framebuffer capture, so HOME/BACK/MENU/POWER taps are always atomic 25ms pulses.
        {
            let stop_ref = Arc::clone(&stop_flag);
            let logs_ref = Arc::clone(&logs);
            let serial_clone = serial.clone();
            let api_level = rom.api_level();
            threads.push(thread::spawn(move || {
                let mut console_client: Option<EmuConsoleClient> = None;
                let grpc_client = GrpcEmuClient::new(grpc_port);
                let mut pending: Option<InputCommand> = None;
                let mut last_move_err_log: Option<Instant> = None;

                fn ensure_console(
                    slot: &mut Option<EmuConsoleClient>,
                    console_port: u16,
                ) -> Result<&EmuConsoleClient, EmuError> {
                    if slot.is_none() {
                        *slot = Some(EmuConsoleClient::connect(
                            console_port,
                            Duration::from_secs(2),
                        )?);
                    }
                    Ok(slot.as_ref().unwrap())
                }

                loop {
                    if stop_ref.load(Ordering::Acquire) {
                        break;
                    }
                    let cmd = match pending.take() {
                        Some(c) => c,
                        None => match input_rx.recv() {
                            Ok(c) => c,
                            Err(_) => break,
                        },
                    };
                    match cmd {
                        InputCommand::Stop => break,
                        InputCommand::TouchDown { x, y } => {
                            dispatch_touch(
                                &mut console_client,
                                &grpc_client,
                                console_port,
                                api_level,
                                x,
                                y,
                                true,
                                false,
                                &mut last_move_err_log,
                                &logs_ref,
                                started_at,
                            );
                        }
                        InputCommand::TouchMove { mut x, mut y } => {
                            // Coalesce back-to-back Move events so drags stay instant and zero-lag.
                            while let Ok(next) = input_rx.try_recv() {
                                match next {
                                    InputCommand::TouchMove { x: nx, y: ny } => {
                                        x = nx;
                                        y = ny;
                                    }
                                    other => {
                                        pending = Some(other);
                                        break;
                                    }
                                }
                            }
                            dispatch_touch(
                                &mut console_client,
                                &grpc_client,
                                console_port,
                                api_level,
                                x,
                                y,
                                true,
                                true,
                                &mut last_move_err_log,
                                &logs_ref,
                                started_at,
                            );
                        }
                        InputCommand::TouchUp { x, y } => {
                            dispatch_touch(
                                &mut console_client,
                                &grpc_client,
                                console_port,
                                api_level,
                                x,
                                y,
                                false,
                                false,
                                &mut last_move_err_log,
                                &logs_ref,
                                started_at,
                            );
                        }
                        InputCommand::TapKey { key_name } => {
                            dispatch_atomic_key_tap(
                                &mut console_client,
                                &grpc_client,
                                console_port,
                                api_level,
                                &serial_clone,
                                &key_name,
                                &logs_ref,
                                started_at,
                            );
                        }
                        InputCommand::Key { key_name, down } => {
                            match ensure_console(&mut console_client, console_port) {
                                Ok(c) => {
                                    if let Err(err) = c.send_key_event(&key_name, down) {
                                        console_client = None;
                                        push_log_line(
                                            &logs_ref,
                                            started_at,
                                            LogLevel::Warn,
                                            "key",
                                            format!("Failed sending {key_name}: {err}"),
                                        );
                                    }
                                }
                                Err(err) => {
                                    push_log_line(
                                        &logs_ref,
                                        started_at,
                                        LogLevel::Warn,
                                        "key",
                                        format!("Console unavailable for {key_name}: {err}"),
                                    );
                                }
                            }
                        }
                        InputCommand::GsmCall { number } => {
                            dispatch_telephony_call(
                                &mut console_client,
                                &grpc_client,
                                console_port,
                                api_level,
                                &number,
                                false,
                                &logs_ref,
                                started_at,
                            );
                        }
                        InputCommand::GsmCancel { number } => {
                            dispatch_telephony_call(
                                &mut console_client,
                                &grpc_client,
                                console_port,
                                api_level,
                                &number,
                                true,
                                &logs_ref,
                                started_at,
                            );
                        }
                        InputCommand::SendSms { sender, message } => {
                            dispatch_telephony_sms(
                                &mut console_client,
                                &grpc_client,
                                console_port,
                                api_level,
                                &sender,
                                &message,
                                &logs_ref,
                                started_at,
                            );
                        }
                    }
                }
            }));
        }

        // Background thread 3: wait for ADB, probe `/dev/log/main` (attaching `adb logcat` with
        // stderr piped when available, or falling back to kernel `dmesg` polling on JB/KK Ranchu
        // kernels), poll `sys.boot_completed` + real-time boot progress, and apply stay-awake setup.
        {
            let serial_clone = serial.clone();
            let adb_bin = paths.adb_bin.clone();
            let logs_ref = Arc::clone(&logs);
            let logcat_slot = Arc::clone(&logcat_child);
            let boot_flag = Arc::clone(&boot_completed);
            let stage_ref = Arc::clone(&boot_stage);
            let stop_ref = Arc::clone(&stop_flag);

            threads.push(thread::spawn(move || {
                set_stage(&stage_ref, "Waiting for ADB...");
                let mut adb_attached = false;
                let mut use_dmesg_fallback = false;
                let mut dmesg_tracker = DmesgTracker::default();
                let mut last_dmesg_poll: Option<Instant> = None;
                let mut last_progress_poll: Option<Instant> = None;
                let mut last_stage_logged = String::new();
                let mut logcat_reader: Option<JoinHandle<()>> = None;
                let mut logcat_err_reader: Option<JoinHandle<()>> = None;

                while !stop_ref.load(Ordering::Acquire) {
                    match adb_shell(&serial_clone, "getprop sys.boot_completed", Duration::from_secs(2)) {
                        Ok(out) => {
                            if !adb_attached {
                                adb_attached = true;
                                set_stage(&stage_ref, "Android runtime starting...");
                                let has_log_main = adb_shell(
                                    &serial_clone,
                                    "[ -e /dev/log/main ] && echo YES || echo NO",
                                    Duration::from_secs(2),
                                )
                                .is_ok_and(|s| s.trim() == "YES");

                                if has_log_main {
                                    push_log_line(
                                        &logs_ref,
                                        started_at,
                                        LogLevel::Info,
                                        "android",
                                        format!("ADB online for {serial_clone} — attaching logcat"),
                                    );
                                    let mut lc_cmd = Command::new(&adb_bin);
                                    configure_hidden_command(&mut lc_cmd);
                                    match lc_cmd
                                        .args(["-s", &serial_clone, "logcat", "-v", "time"])
                                        .stdin(Stdio::null())
                                        .stdout(Stdio::piped())
                                        .stderr(Stdio::piped())
                                        .spawn()
                                    {
                                        Ok(mut lc) => {
                                            if let Some(lc_out) = lc.stdout.take() {
                                                let lc_logs = Arc::clone(&logs_ref);
                                                logcat_reader = Some(thread::spawn(move || {
                                                    for line in BufReader::new(lc_out)
                                                        .lines()
                                                        .map_while(Result::ok)
                                                    {
                                                        let clean = line.trim_end_matches('\r');
                                                        if clean.is_empty() {
                                                            continue;
                                                        }
                                                        let level = parse_logcat_level(clean);
                                                        push_log_line(
                                                            &lc_logs,
                                                            started_at,
                                                            level,
                                                            "logcat",
                                                            clean.to_string(),
                                                        );
                                                    }
                                                }));
                                            }
                                            if let Some(lc_err) = lc.stderr.take() {
                                                let lc_logs = Arc::clone(&logs_ref);
                                                logcat_err_reader = Some(thread::spawn(move || {
                                                    for line in BufReader::new(lc_err)
                                                        .lines()
                                                        .map_while(Result::ok)
                                                    {
                                                        let clean = line.trim_end_matches('\r');
                                                        if clean.is_empty() {
                                                            continue;
                                                        }
                                                        push_log_line(
                                                            &lc_logs,
                                                            started_at,
                                                            LogLevel::Warn,
                                                            "logcat-err",
                                                            clean.to_string(),
                                                        );
                                                    }
                                                }));
                                            }
                                            if let Ok(mut guard) = logcat_slot.lock() {
                                                *guard = Some(lc);
                                            }
                                        }
                                        Err(err) => {
                                            push_log_line(
                                                &logs_ref,
                                                started_at,
                                                LogLevel::Warn,
                                                "android",
                                                format!("Failed to spawn adb logcat: {err} — falling back to kernel dmesg"),
                                            );
                                            use_dmesg_fallback = true;
                                        }
                                    }
                                } else {
                                    use_dmesg_fallback = true;
                                    push_log_line(
                                        &logs_ref,
                                        started_at,
                                        LogLevel::Info,
                                        "android",
                                        format!(
                                            "ADB online for {serial_clone} — /dev/log/main absent, streaming kernel dmesg and boot progress"
                                        ),
                                    );
                                }
                            }

                            if use_dmesg_fallback
                                && last_dmesg_poll
                                    .is_none_or(|t| t.elapsed() >= Duration::from_millis(1500))
                            {
                                last_dmesg_poll = Some(Instant::now());
                                if let Ok(dmesg_out) =
                                    adb_shell(&serial_clone, "dmesg", Duration::from_secs(3))
                                {
                                    for line in dmesg_tracker.push_snapshot(&dmesg_out) {
                                        let level = parse_dmesg_level(&line);
                                        push_log_line(
                                            &logs_ref,
                                            started_at,
                                            level,
                                            "kernel",
                                            line,
                                        );
                                    }
                                }
                            }

                            if out.trim() == "1" {
                                boot_flag.store(true, Ordering::Release);
                                set_stage(&stage_ref, "Boot completed");
                                push_log_line(
                                    &logs_ref,
                                    started_at,
                                    LogLevel::Info,
                                    "android",
                                    format!(
                                        "sys.boot_completed=1 after {:.2}s",
                                        started_at.elapsed().as_secs_f32()
                                    ),
                                );
                                // Report focused window / launcher status once booted.
                                if let Ok(win_out) = adb_shell(
                                    &serial_clone,
                                    "dumpsys window windows",
                                    Duration::from_secs(3),
                                ) {
                                    if let Some(focus) = parse_focused_window(&win_out) {
                                        push_log_line(
                                            &logs_ref,
                                            started_at,
                                            LogLevel::Info,
                                            "android",
                                            format!("Focused window: {focus}"),
                                        );
                                    } else {
                                        push_log_line(
                                            &logs_ref,
                                            started_at,
                                            LogLevel::Info,
                                            "android",
                                            "Starting TouchWiz Launcher...",
                                        );
                                    }
                                }
                                // Apply stay-awake in background with retries so settings provider is ready.
                                let keep_serial = serial_clone.clone();
                                let keep_stop = Arc::clone(&stop_ref);
                                thread::spawn(move || {
                                    for attempt in 0..3 {
                                        if keep_stop.load(Ordering::Acquire) {
                                            return;
                                        }
                                        if attempt > 0 {
                                            sleep_interruptible(&keep_stop, Duration::from_secs(2));
                                        }
                                        let _ = adb_shell(
                                            &keep_serial,
                                            "svc power stayon true; settings put system screen_off_timeout 1800000 2>/dev/null",
                                            Duration::from_secs(4),
                                        );
                                    }
                                });
                                break;
                            }

                            if last_progress_poll
                                .is_none_or(|t| t.elapsed() >= Duration::from_secs(2))
                            {
                                last_progress_poll = Some(Instant::now());
                                let probe_cmd = "echo SF=$(getprop init.svc.surfaceflinger); echo ZYG=$(getprop init.svc.zygote); echo DALVIK=$(ls /data/dalvik-cache 2>/dev/null | wc -l)";
                                if let Ok(probe_out) =
                                    adb_shell(&serial_clone, probe_cmd, Duration::from_secs(2))
                                {
                                    let progress = parse_boot_progress(&probe_out);
                                    let stage_text = progress.stage_label();
                                    set_stage(&stage_ref, &stage_text);
                                    if stage_text != last_stage_logged {
                                        last_stage_logged = stage_text.clone();
                                        push_log_line(
                                            &logs_ref,
                                            started_at,
                                            LogLevel::Info,
                                            "android",
                                            stage_text,
                                        );
                                    }
                                }
                            }
                        }
                        Err(_) => {
                            // ADB not ready yet during early kernel boot.
                        }
                    }
                    sleep_interruptible(&stop_ref, Duration::from_millis(500));
                }

                // Keep kernel dmesg live after boot when `/dev/log/main` is absent.
                if use_dmesg_fallback {
                    while !stop_ref.load(Ordering::Acquire) {
                        sleep_interruptible(&stop_ref, Duration::from_secs(3));
                        if stop_ref.load(Ordering::Acquire) {
                            break;
                        }
                        if let Ok(dmesg_out) =
                            adb_shell(&serial_clone, "dmesg", Duration::from_secs(3))
                        {
                            for line in dmesg_tracker.push_snapshot(&dmesg_out) {
                                let level = parse_dmesg_level(&line);
                                push_log_line(&logs_ref, started_at, level, "kernel", line);
                            }
                        }
                    }
                }

                if let Some(h) = logcat_reader {
                    let _ = h.join();
                }
                if let Some(h) = logcat_err_reader {
                    let _ = h.join();
                }
            }));
        }

        // Background thread 4: Framebuffer streaming.
        // - API >= 16: push-driven gRPC `streamScreenshot(inline RGBA8888)` (top-down, no flip,
        //   zero PNG encode/decode, zero `/dev/shm` files), with automatic graceful fallback to
        //   a dedicated screenshot-only Console GPU PNG socket if gRPC fails persistently.
        // - API < 16 (Gingerbread): pure-Rust ADB `framebuffer:` stream.
        if use_grpc_fb {
            let tmp_path = fb_temp_path.clone().expect("tmp_path set for API >= 16");
            let fb_ref = Arc::clone(&fb);
            let times_ref = Arc::clone(&frame_times);
            let waker_ref = Arc::clone(&frame_waker);
            let transport_ref = Arc::clone(&frame_transport);
            let logs_ref = Arc::clone(&logs);
            let boot_flag = Arc::clone(&boot_completed);
            let stop_ref = Arc::clone(&stop_flag);
            let default_w = rom.lcd_width;
            let default_h = rom.lcd_height;

            threads.push(thread::spawn(move || {
                let grpc = GrpcEmuClient::new(grpc_port);
                let mut logged_first_frame = false;
                let mut grpc_ever_connected = false;
                let mut logged_waiting = false;
                let mut grpc_failures = 0u32;
                let mut fb_console: Option<EmuConsoleClient> = None;

                while !stop_ref.load(Ordering::Acquire) {
                    if grpc_failures < 3 {
                        // Fetch one immediate snapshot first so the UI paints right away even if
                        // the guest is still booting or idle and hasn't emitted a new frame.
                        match grpc.get_screenshot(false) {
                            Ok(initial) => {
                                grpc_ever_connected = true;
                                grpc_failures = 0;
                                transport_ref
                                    .store(FrameTransport::GrpcRgba as u8, Ordering::Release);
                                if !logged_first_frame {
                                    logged_first_frame = true;
                                    push_log_line(
                                        &logs_ref,
                                        started_at,
                                        LogLevel::Info,
                                        "android",
                                        format!(
                                            "First gRPC RGBA8 frame received ({}x{}) after {:.2}s — push stream active on :{grpc_port}",
                                            initial.width,
                                            initial.height,
                                            started_at.elapsed().as_secs_f32()
                                        ),
                                    );
                                }
                                publish_frame(
                                    &fb_ref,
                                    &times_ref,
                                    &waker_ref,
                                    initial.width,
                                    initial.height,
                                    Arc::from(initial.pixels),
                                );
                            }
                            Err(EmuError::ConnectionTimeout { .. }) if !grpc_ever_connected => {
                                if !logged_waiting && started_at.elapsed() >= Duration::from_secs(5)
                                {
                                    logged_waiting = true;
                                    push_log_line(
                                        &logs_ref,
                                        started_at,
                                        LogLevel::Info,
                                        "android",
                                        format!(
                                            "Waiting for emulator gRPC stream on 127.0.0.1:{grpc_port}..."
                                        ),
                                    );
                                }
                                sleep_interruptible(&stop_ref, Duration::from_millis(250));
                                continue;
                            }
                            Err(err) => {
                                if grpc_ever_connected {
                                    push_log_line(
                                        &logs_ref,
                                        started_at,
                                        LogLevel::Warn,
                                        "android",
                                        format!("gRPC getScreenshot failed: {err}"),
                                    );
                                }
                            }
                        }

                        // Enter push-driven inline RGBA8888 stream (flip_vertical = false, no MMAP).
                        let stream_res = grpc.stream_screenshot(
                            None,
                            &stop_ref,
                            false,
                            |w, h, pixels| {
                                grpc_ever_connected = true;
                                grpc_failures = 0;
                                transport_ref
                                    .store(FrameTransport::GrpcRgba as u8, Ordering::Release);
                                if w == 0 || h == 0 {
                                    // Display asleep/off — render black frame immediately.
                                    let black_len = (default_w as usize)
                                        .saturating_mul(default_h as usize)
                                        .saturating_mul(4);
                                    let mut black = vec![0u8; black_len];
                                    for px in black.as_chunks_mut::<4>().0 {
                                        px[3] = 255;
                                    }
                                    publish_frame(
                                        &fb_ref,
                                        &times_ref,
                                        &waker_ref,
                                        default_w,
                                        default_h,
                                        Arc::from(black),
                                    );
                                    return;
                                }
                                if !logged_first_frame {
                                    logged_first_frame = true;
                                    push_log_line(
                                        &logs_ref,
                                        started_at,
                                        LogLevel::Info,
                                        "android",
                                        format!(
                                            "First gRPC RGBA8 frame received ({w}x{}) after {:.2}s — push stream active on :{grpc_port}",
                                            h,
                                            started_at.elapsed().as_secs_f32()
                                        ),
                                    );
                                }
                                publish_frame(&fb_ref, &times_ref, &waker_ref, w, h, pixels);
                            },
                        );

                        if stop_ref.load(Ordering::Acquire) {
                            break;
                        }
                        if let Err(err) = stream_res {
                            let is_preboot_timeout = !grpc_ever_connected
                                && matches!(err, EmuError::ConnectionTimeout { .. });
                            if is_preboot_timeout {
                                sleep_interruptible(&stop_ref, Duration::from_millis(250));
                                continue;
                            }
                            if grpc_ever_connected || boot_flag.load(Ordering::Acquire) {
                                grpc_failures = grpc_failures.saturating_add(1);
                            }
                            push_log_line(
                                &logs_ref,
                                started_at,
                                LogLevel::Warn,
                                "android",
                                format!(
                                    "gRPC streamScreenshot error on :{grpc_port} (attempt {grpc_failures}/3): {err}"
                                ),
                            );
                            if grpc_failures == 3 {
                                push_log_line(
                                    &logs_ref,
                                    started_at,
                                    LogLevel::Warn,
                                    "android",
                                    "gRPC streamScreenshot unavailable — falling back to Console GPU PNG stream",
                                );
                            }
                            sleep_interruptible(&stop_ref, Duration::from_millis(250));
                            continue;
                        }
                        // Clean stream EOF (rare): reconnect after short delay.
                        sleep_interruptible(&stop_ref, Duration::from_millis(150));
                        continue;
                    }

                    // Fallback: dedicated screenshot-only Console GPU PNG socket (never shared with input!).
                    transport_ref.store(FrameTransport::ConsolePng as u8, Ordering::Release);
                    let tick = Instant::now();
                    if fb_console.is_none() {
                        match EmuConsoleClient::connect(console_port, Duration::from_secs(2)) {
                            Ok(c) => fb_console = Some(c),
                            Err(_) => {
                                sleep_interruptible(&stop_ref, Duration::from_millis(250));
                                continue;
                            }
                        }
                    }
                    let client = fb_console.as_ref().unwrap();
                    match client
                        .screenshot_png(&tmp_path)
                        .and_then(|bytes| decode_png_to_framebuffer(&bytes))
                    {
                        Ok(frame) => {
                            if !logged_first_frame {
                                logged_first_frame = true;
                                push_log_line(
                                    &logs_ref,
                                    started_at,
                                    LogLevel::Info,
                                    "android",
                                    format!(
                                        "First console GPU framebuffer received ({}x{}) after {:.2}s",
                                        frame.width,
                                        frame.height,
                                        started_at.elapsed().as_secs_f32()
                                    ),
                                );
                            }
                            publish_frame(
                                &fb_ref,
                                &times_ref,
                                &waker_ref,
                                frame.width,
                                frame.height,
                                Arc::from(frame.pixels),
                            );
                            let elapsed = tick.elapsed();
                            if elapsed < CONSOLE_PNG_INTERVAL {
                                sleep_interruptible(&stop_ref, CONSOLE_PNG_INTERVAL - elapsed);
                            }
                        }
                        Err(_) => {
                            fb_console = None;
                            sleep_interruptible(&stop_ref, Duration::from_millis(250));
                        }
                    }
                }
            }));
        } else {
            let serial_clone = serial.clone();
            let fb_ref = Arc::clone(&fb);
            let times_ref = Arc::clone(&frame_times);
            let waker_ref = Arc::clone(&frame_waker);
            let transport_ref = Arc::clone(&frame_transport);
            let logs_ref = Arc::clone(&logs);
            let boot_flag = Arc::clone(&boot_completed);
            let stop_ref = Arc::clone(&stop_flag);

            threads.push(thread::spawn(move || {
                let mut logged_first_frame = false;
                while !stop_ref.load(Ordering::Acquire) {
                    let tick = Instant::now();
                    let target_interval = if boot_flag.load(Ordering::Acquire) {
                        FRAME_INTERVAL
                    } else {
                        Duration::from_millis(250)
                    };
                    match fetch_framebuffer(&serial_clone) {
                        Ok(frame) => {
                            transport_ref
                                .store(FrameTransport::AdbFramebuffer as u8, Ordering::Release);
                            if !logged_first_frame {
                                logged_first_frame = true;
                                push_log_line(
                                    &logs_ref,
                                    started_at,
                                    LogLevel::Info,
                                    "android",
                                    format!(
                                        "First framebuffer received ({}x{}) after {:.2}s",
                                        frame.width,
                                        frame.height,
                                        started_at.elapsed().as_secs_f32()
                                    ),
                                );
                            }
                            publish_frame(
                                &fb_ref,
                                &times_ref,
                                &waker_ref,
                                frame.width,
                                frame.height,
                                Arc::from(frame.pixels),
                            );
                            let elapsed = tick.elapsed();
                            if elapsed < target_interval {
                                sleep_interruptible(&stop_ref, target_interval - elapsed);
                            }
                        }
                        Err(_) => {
                            sleep_interruptible(&stop_ref, Duration::from_millis(250));
                        }
                    }
                }
            }));
        }

        Ok(Self {
            pid,
            console_port,
            grpc_port,
            serial,
            rom,
            gpu_mode,
            command_spec,
            child: Mutex::new(Some(child)),
            logcat_child,
            control_console,
            input_tx: Mutex::new(Some(input_tx)),
            touch_is_down: AtomicBool::new(false),
            fb_temp_path,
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

    /// Returns the OS process ID of the spawned `qemu-system-armel-headless` process.
    pub fn pid(&self) -> u32 {
        self.pid
    }

    /// Returns the even emulator console TCP port (ADB port is `console_port + 1`).
    pub fn console_port(&self) -> u16 {
        self.console_port
    }

    /// Returns the localhost TCP port bound by the emulator's gRPC server (`-grpc <port>`).
    pub fn grpc_port(&self) -> u16 {
        self.grpc_port
    }

    /// Returns the effective `-gpu <mode>` passed to the emulator (e.g., `"host"` or `"swiftshader_indirect"`).
    pub fn gpu_mode(&self) -> &str {
        &self.gpu_mode
    }

    /// Returns the ADB serial string (e.g., `"emulator-5554"`).
    pub fn serial(&self) -> &str {
        &self.serial
    }

    /// Returns the currently active framebuffer streaming transport.
    pub fn frame_transport(&self) -> FrameTransport {
        FrameTransport::from_u8(self.frame_transport.load(Ordering::Acquire))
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

    /// Returns true if the spawned emulator process is still alive.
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

    /// Returns a zero-copy `(frame_count, width, height, Arc<[u8]>)` snapshot of the latest frame.
    pub fn live_framebuffer_shared(&self) -> (u64, u32, u32, Arc<[u8]>) {
        let guard = self
            .fb
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        (guard.count, guard.width, guard.height, Arc::clone(&guard.pixels))
    }

    /// Returns the latest `(frame_count, Framebuffer)` snapshot (copies pixel bytes into a `Vec`).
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

    /// Enqueues a normalized touch/drag event (`nx`, `ny` in `0.0..=1.0`) without blocking the UI thread.
    ///
    /// Automatically distinguishes `TouchDown`, coalesced `TouchMove`, and `TouchUp`.
    pub fn send_touch_normalized(&self, nx: f32, ny: f32, pressed: bool) -> Result<(), EmuError> {
        let (raw_w, raw_h) = self.dimensions();
        let w = if raw_w > 0 { raw_w } else { self.rom.lcd_width };
        let h = if raw_h > 0 { raw_h } else { self.rom.lcd_height };
        let max_x = w.saturating_sub(1) as f32;
        let max_y = h.saturating_sub(1) as f32;
        let x = (nx.clamp(0.0, 1.0) * max_x).round() as i32;
        let y = (ny.clamp(0.0, 1.0) * max_y).round() as i32;

        let cmd = if pressed {
            let was_down = self.touch_is_down.swap(true, Ordering::AcqRel);
            if was_down {
                InputCommand::TouchMove { x, y }
            } else {
                InputCommand::TouchDown { x, y }
            }
        } else {
            self.touch_is_down.store(false, Ordering::Release);
            InputCommand::TouchUp { x, y }
        };
        self.enqueue_input(cmd)
    }

    /// Enqueues an atomic X11 keysym tap (`DOWN` -> `25ms` -> `UP`) on the dedicated input thread.
    pub fn tap_key(&self, keysym: u32) -> Result<(), EmuError> {
        let Some(key_name) = x11_keysym_to_evdev(keysym) else {
            return Ok(());
        };
        self.tap_android_key(key_name)
    }

    /// Enqueues an atomic Linux/Android key tap (`DOWN` -> `25ms` -> `UP`) on the dedicated input thread.
    pub fn tap_android_key(&self, name: &str) -> Result<(), EmuError> {
        self.enqueue_input(InputCommand::TapKey {
            key_name: name.to_string(),
        })
    }

    /// Enqueues an X11 keysym press/release event without blocking the UI thread.
    pub fn send_key(&self, keysym: u32, down: bool) -> Result<(), EmuError> {
        let Some(key_name) = x11_keysym_to_evdev(keysym) else {
            return Ok(());
        };
        self.send_android_key(key_name, down)
    }

    /// Enqueues an explicit Linux/Android key event (e.g., `"KEY_HOME"`) without blocking the UI thread.
    pub fn send_android_key(&self, name: &str, down: bool) -> Result<(), EmuError> {
        self.enqueue_input(InputCommand::Key {
            key_name: name.to_string(),
            down,
        })
    }

    /// Enqueues a simulated incoming GSM call from `number` on the non-blocking input worker.
    pub fn send_incoming_call(&self, number: &str) -> Result<(), EmuError> {
        let trimmed = number.trim();
        if trimmed.is_empty() {
            return Err(EmuError::AndroidError(
                "telephony number cannot be empty".into(),
            ));
        }
        self.enqueue_input(InputCommand::GsmCall {
            number: trimmed.to_string(),
        })
    }

    /// Enqueues a simulated GSM call cancel/hangup for `number` on the non-blocking input worker.
    pub fn cancel_call(&self, number: &str) -> Result<(), EmuError> {
        let trimmed = number.trim();
        if trimmed.is_empty() {
            return Err(EmuError::AndroidError(
                "telephony number cannot be empty".into(),
            ));
        }
        self.enqueue_input(InputCommand::GsmCancel {
            number: trimmed.to_string(),
        })
    }

    /// Enqueues a simulated incoming SMS from `sender` with `message` on the non-blocking input worker.
    pub fn send_sms(&self, sender: &str, message: &str) -> Result<(), EmuError> {
        let trimmed_sender = sender.trim();
        let trimmed_msg = message.trim();
        if trimmed_sender.is_empty() {
            return Err(EmuError::AndroidError(
                "telephony sender cannot be empty".into(),
            ));
        }
        if trimmed_msg.is_empty() {
            return Err(EmuError::AndroidError(
                "telephony SMS message cannot be empty".into(),
            ));
        }
        self.enqueue_input(InputCommand::SendSms {
            sender: trimmed_sender.to_string(),
            message: trimmed_msg.to_string(),
        })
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

    /// Returns a snapshot of all captured emulator/logcat console lines.
    pub fn logs(&self) -> Vec<ConsoleLine> {
        self.logs
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .clone()
    }

    /// Returns captured console lines starting at `index`.
    pub fn logs_since(&self, index: usize) -> Vec<ConsoleLine> {
        let guard = self
            .logs
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        if index >= guard.len() {
            Vec::new()
        } else {
            guard[index..].to_vec()
        }
    }

    /// Returns the total number of captured console lines.
    pub fn log_count(&self) -> usize {
        self.logs
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .len()
    }

    /// Returns the constructed emulator command specification.
    pub fn command_spec(&self) -> &QemuCommandSpec {
        &self.command_spec
    }

    /// Returns the active [`AndroidRomSpec`].
    pub fn rom_spec(&self) -> &AndroidRomSpec {
        &self.rom
    }

    /// Returns elapsed time since VM launch.
    pub fn elapsed(&self) -> Duration {
        self.started_at.elapsed()
    }

    /// Cleanly stops input/capture threads, `logcat` child, sends console `kill`, and kills/reaps
    /// ONLY this VM's spawned `qemu-system-armel-headless` process PID.
    pub fn stop(&self) {
        if self.stopped.swap(true, Ordering::AcqRel) {
            return;
        }
        self.stop_flag.store(true, Ordering::Release);

        // Shut down input worker promptly.
        if let Ok(mut guard) = self.input_tx.lock()
            && let Some(tx) = guard.take()
        {
            let _ = tx.send(InputCommand::Stop);
        }

        // Stop only our own `adb logcat` child first so logcat reader thread exits promptly.
        if let Ok(mut guard) = self.logcat_child.lock()
            && let Some(mut lc) = guard.take()
        {
            let _ = lc.kill();
            let _ = lc.wait();
        }

        // Send polite `kill` via our dedicated control console socket.
        if let Ok(mut guard) = self.control_console.lock()
            && let Some(client) = guard.take()
        {
            let _ = client.kill();
        }

        // Wait briefly for graceful exit (allows QEMU to clean temp overlays), then kill & reap our own PID.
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

        if let Some(ref tmp_path) = self.fb_temp_path {
            let _ = fs::remove_file(tmp_path);
        }
    }
}

impl Drop for AndroidTouchWizVm {
    fn drop(&mut self) {
        self.stop();
    }
}

#[allow(clippy::too_many_arguments)]
fn dispatch_touch(
    console_client: &mut Option<EmuConsoleClient>,
    grpc_client: &GrpcEmuClient,
    console_port: u16,
    api_level: u32,
    x: i32,
    y: i32,
    pressed: bool,
    is_move: bool,
    last_move_err_log: &mut Option<Instant>,
    logs: &Arc<Mutex<Vec<ConsoleLine>>>,
    started_at: Instant,
) {
    let mut grpc_err: Option<EmuError> = None;

    // On API >= 16, prefer gRPC `sendTouch` (Linux Protocol B multi-touch over persistent H2).
    if api_level >= 16 {
        match grpc_client.send_touch_px(x, y, pressed) {
            Ok(()) => return,
            Err(err) => {
                grpc_err = Some(err);
            }
        }
    }

    // Fallback (or primary on API < 16): dedicated Emulator Console TCP socket (`event mouse`).
    let mut console_err: Option<EmuError> = None;
    for attempt in 0..2 {
        if console_client.is_none() {
            match EmuConsoleClient::connect(console_port, Duration::from_secs(2)) {
                Ok(c) => *console_client = Some(c),
                Err(err) => {
                    console_err = Some(err);
                    break;
                }
            }
        }
        if let Some(c) = console_client.as_ref() {
            match c.send_touch_px(x, y, pressed) {
                Ok(()) => return,
                Err(err) => {
                    *console_client = None;
                    console_err = Some(err);
                    if attempt == 1 {
                        break;
                    }
                }
            }
        }
    }

    let should_log = if is_move {
        last_move_err_log.is_none_or(|t| t.elapsed() >= Duration::from_secs(1))
    } else {
        true
    };
    if should_log {
        if is_move {
            *last_move_err_log = Some(Instant::now());
        }
        let kind = if !pressed {
            "up"
        } else if is_move {
            "move"
        } else {
            "down"
        };
        let detail = match (grpc_err, console_err) {
            (Some(ge), Some(ce)) => format!("gRPC={ge}; console={ce}"),
            (Some(ge), None) => format!("gRPC={ge}"),
            (None, Some(ce)) => format!("console={ce}"),
            (None, None) => "no transport available".to_string(),
        };
        push_log_line(
            logs,
            started_at,
            LogLevel::Warn,
            "touch",
            format!("Failed delivering touch {kind} at ({x},{y}): {detail}"),
        );
    }
}

#[allow(clippy::too_many_arguments)]
fn dispatch_atomic_key_tap(
    console_client: &mut Option<EmuConsoleClient>,
    grpc_client: &GrpcEmuClient,
    console_port: u16,
    api_level: u32,
    serial: &str,
    key_name: &str,
    logs: &Arc<Mutex<Vec<ConsoleLine>>>,
    started_at: Instant,
) {
    // Primary: dedicated uncontended Emulator Console TCP socket 25ms atomic tap
    // (`event send EV_KEY:<name>:<1|0> EV_SYN:0:0`). Verified across API 10 GB and API 19 KK
    // to reliably deliver HOME (without Task Manager long-press), MENU, BACK, VOL+/-, and
    // POWER sleep+wake (via `qwerty.kl`'s `WAKE` flag).
    if console_client.is_none()
        && let Ok(c) = EmuConsoleClient::connect(console_port, Duration::from_secs(2))
    {
        *console_client = Some(c);
    }
    if let Some(c) = console_client.as_ref() {
        let down_res = c.send_key_event(key_name, true);
        if down_res.is_ok() {
            thread::sleep(ATOMIC_TAP_DURATION);
            if c.send_key_event(key_name, false).is_ok() {
                return;
            }
        }
        *console_client = None;
    }

    // Secondary: gRPC `sendKey` on API >= 16 with explicit 25ms tap.
    if api_level >= 16
        && let Some(evdev_code) = evdev_name_to_code(key_name)
    {
        let down_ok = grpc_client
            .send_key_evdev(evdev_code, GrpcKeyEventType::KeyDown)
            .is_ok();
        if down_ok {
            thread::sleep(ATOMIC_TAP_DURATION);
            let up_ok = grpc_client
                .send_key_evdev(evdev_code, GrpcKeyEventType::KeyUp)
                .is_ok();
            if up_ok {
                return;
            }
        }
    }

    // Final safety fallback via adb shell input keyevent for hardware keys.
    let keycode = match key_name {
        "KEY_HOME" => Some(3),
        "KEY_BACK" => Some(4),
        "KEY_MENU" => Some(82),
        "KEY_VOLUMEUP" => Some(24),
        "KEY_VOLUMEDOWN" => Some(25),
        "KEY_POWER" => Some(26),
        _ => None,
    };
    if let Some(kc) = keycode {
        let cmd = format!("input keyevent {kc}");
        if let Err(err) = adb_shell(serial, &cmd, Duration::from_secs(3)) {
            push_log_line(
                logs,
                started_at,
                LogLevel::Warn,
                "key",
                format!("Failed dispatching {key_name}: {err}"),
            );
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn dispatch_telephony_call(
    console_client: &mut Option<EmuConsoleClient>,
    grpc_client: &GrpcEmuClient,
    console_port: u16,
    api_level: u32,
    number: &str,
    cancel: bool,
    logs: &Arc<Mutex<Vec<ConsoleLine>>>,
    started_at: Instant,
) {
    let mut grpc_err: Option<EmuError> = None;
    let action_label = if cancel { "cancel" } else { "incoming call" };
    let op = if cancel {
        GrpcPhoneOp::Terminate
    } else {
        GrpcPhoneOp::Init
    };

    if api_level >= 16 {
        match grpc_client.send_phone_call(number, op) {
            Ok(()) => {
                let msg = if cancel {
                    format!("Call from {number} cancelled via gRPC")
                } else {
                    format!("Incoming call from {number} dispatched via gRPC")
                };
                push_log_line(logs, started_at, LogLevel::Info, "telephony", msg);
                return;
            }
            Err(err) => {
                grpc_err = Some(err);
            }
        }
    }

    let mut console_err: Option<EmuError> = None;
    for attempt in 0..2 {
        if console_client.is_none() {
            match EmuConsoleClient::connect(console_port, Duration::from_secs(2)) {
                Ok(c) => *console_client = Some(c),
                Err(err) => {
                    console_err = Some(err);
                    break;
                }
            }
        }
        if let Some(c) = console_client.as_ref() {
            let res = if cancel {
                c.gsm_cancel(number)
            } else {
                c.gsm_call(number)
            };
            match res {
                Ok(()) => {
                    let msg = if cancel {
                        format!("Call from {number} cancelled via console")
                    } else {
                        format!("Incoming call from {number} dispatched via console")
                    };
                    push_log_line(logs, started_at, LogLevel::Info, "telephony", msg);
                    return;
                }
                Err(err) => {
                    *console_client = None;
                    console_err = Some(err);
                    if attempt == 1 {
                        break;
                    }
                }
            }
        }
    }

    let detail = match (grpc_err, console_err) {
        (Some(ge), Some(ce)) => format!("gRPC={ge}; console={ce}"),
        (Some(ge), None) => format!("gRPC={ge}"),
        (None, Some(ce)) => format!("console={ce}"),
        (None, None) => "no transport available".to_string(),
    };
    push_log_line(
        logs,
        started_at,
        LogLevel::Warn,
        "telephony",
        format!("Failed dispatching {action_label} for {number}: {detail}"),
    );
}

#[allow(clippy::too_many_arguments)]
fn dispatch_telephony_sms(
    console_client: &mut Option<EmuConsoleClient>,
    grpc_client: &GrpcEmuClient,
    console_port: u16,
    api_level: u32,
    sender: &str,
    message: &str,
    logs: &Arc<Mutex<Vec<ConsoleLine>>>,
    started_at: Instant,
) {
    let mut grpc_err: Option<EmuError> = None;

    if api_level >= 16 {
        match grpc_client.send_sms(sender, message) {
            Ok(()) => {
                push_log_line(
                    logs,
                    started_at,
                    LogLevel::Info,
                    "telephony",
                    format!("SMS from {sender} dispatched via gRPC"),
                );
                return;
            }
            Err(err) => {
                grpc_err = Some(err);
            }
        }
    }

    let mut console_err: Option<EmuError> = None;
    for attempt in 0..2 {
        if console_client.is_none() {
            match EmuConsoleClient::connect(console_port, Duration::from_secs(2)) {
                Ok(c) => *console_client = Some(c),
                Err(err) => {
                    console_err = Some(err);
                    break;
                }
            }
        }
        if let Some(c) = console_client.as_ref() {
            match c.send_sms(sender, message) {
                Ok(()) => {
                    push_log_line(
                        logs,
                        started_at,
                        LogLevel::Info,
                        "telephony",
                        format!("SMS from {sender} dispatched via console"),
                    );
                    return;
                }
                Err(err) => {
                    *console_client = None;
                    console_err = Some(err);
                    if attempt == 1 {
                        break;
                    }
                }
            }
        }
    }

    let detail = match (grpc_err, console_err) {
        (Some(ge), Some(ce)) => format!("gRPC={ge}; console={ce}"),
        (Some(ge), None) => format!("gRPC={ge}"),
        (None, Some(ce)) => format!("console={ce}"),
        (None, None) => "no transport available".to_string(),
    };
    push_log_line(
        logs,
        started_at,
        LogLevel::Warn,
        "telephony",
        format!("Failed dispatching SMS from {sender}: {detail}"),
    );
}

/// Returns `true` when both an X11 `DISPLAY` (required by Android Emulator's `GlxEngine`)
/// and a writable DRM render node (`/dev/dri/renderD128`) are available for `-gpu host`.
pub fn has_host_gpu() -> bool {
    let has_x11_display = std::env::var_os("DISPLAY").is_some_and(|v| !v.is_empty());
    let has_render_node = fs::OpenOptions::new()
        .read(true)
        .write(true)
        .open("/dev/dri/renderD128")
        .is_ok();
    should_use_host_gpu(has_x11_display, has_render_node)
}

fn should_use_host_gpu(has_x11_display: bool, has_render_node: bool) -> bool {
    has_x11_display && has_render_node
}

/// Resolves the `-gpu` mode using explicit priority:
/// 1. `config_override` (if non-empty)
/// 2. `env_override` (`WIZARD_GPU_MODE`, if non-empty)
/// 3. `rom_gpu_mode` (defaults safely to `"swiftshader_indirect"`)
pub fn resolve_gpu_mode(
    rom_gpu_mode: &str,
    config_override: Option<&str>,
    env_override: Option<&str>,
) -> String {
    if let Some(m) = config_override.map(str::trim).filter(|s| !s.is_empty()) {
        return m.to_string();
    }
    if let Some(m) = env_override.map(str::trim).filter(|s| !s.is_empty()) {
        return m.to_string();
    }
    let trimmed = rom_gpu_mode.trim();
    if trimmed.is_empty() {
        "swiftshader_indirect".to_string()
    } else {
        trimmed.to_string()
    }
}

/// Resolves the `-gpu` mode that [`AndroidTouchWizVm::start`] will pass for `rom`.
///
/// Honors `WIZARD_GPU_MODE` when set; otherwise safely defaults to `rom.gpu_mode`
/// (`swiftshader_indirect`).
pub fn effective_gpu_mode(rom: &AndroidRomSpec) -> String {
    let env_override = std::env::var("WIZARD_GPU_MODE").ok();
    resolve_gpu_mode(&rom.gpu_mode, None, env_override.as_deref())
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

/// Infers the Android API level from a release version string (e.g., `"2.3.6"` -> `10`, `"4.1.2"` -> `16`).
pub fn android_api_level_from_version(version: &str) -> u32 {
    let trimmed = version.trim();
    if trimmed.starts_with("2.3") {
        10
    } else if trimmed.starts_with("4.0") {
        15
    } else if trimmed.starts_with("4.1") {
        16
    } else if trimmed.starts_with("4.2") {
        17
    } else if trimmed.starts_with("4.3") {
        18
    } else if trimmed.starts_with("4.4") {
        19
    } else if trimmed.starts_with("5.0") {
        21
    } else if trimmed.starts_with("5.1") {
        22
    } else if trimmed.starts_with("6.0") {
        23
    } else if trimmed.starts_with("7.0") {
        24
    } else if trimmed.starts_with("7.1") {
        25
    } else if trimmed.starts_with('2') {
        10
    } else if trimmed.starts_with('4') {
        16
    } else if trimmed.starts_with('5') {
        21
    } else {
        10
    }
}

fn default_ram_mb_for_version(android_version: &str) -> u32 {
    if android_version.trim().starts_with('2') {
        512
    } else {
        1024
    }
}

fn default_vm_heap_for_ram(ram_mb: u32) -> u32 {
    if ram_mb <= 512 { 64 } else { 128 }
}

fn infer_touchwiz_version(android_version: &str) -> Option<&'static str> {
    let v = android_version.trim();
    if v.starts_with("2.3") {
        Some("TouchWiz 3.0")
    } else if v.starts_with("4.1") || v.starts_with("4.2") || v.starts_with("4.3") {
        Some("TouchWiz Nature UX 1.0")
    } else if v.starts_with("4.4") {
        Some("TouchWiz Nature UX 2.5")
    } else if v.starts_with('5') {
        Some("TouchWiz Nature UX 5.0")
    } else {
        None
    }
}

fn default_android_cache_root() -> PathBuf {
    #[cfg(target_os = "android")]
    {
        // App-private files directory; writable without runtime permissions and survives app
        // updates. Mirrors `wizard_app::platform::app_data_root`.
        let root = std::env::var_os("WIZARD_DATA_DIR")
            .filter(|v| !v.is_empty())
            .map(PathBuf::from)
            .unwrap_or_else(|| PathBuf::from("/data/user/0/dev.theatlasteam.wizard/files"));
        let _ = fs::create_dir_all(&root);
        return root;
    }
    #[cfg(target_os = "windows")]
    {
        if let Some(local_app_data) = std::env::var_os("LOCALAPPDATA") {
            return PathBuf::from(local_app_data).join("wizard-android");
        }
        if let Some(home) = std::env::var_os("USERPROFILE").or_else(|| std::env::var_os("HOME")) {
            return PathBuf::from(home).join(".cache").join("wizard-android");
        }
        return PathBuf::from("wizard-android");
    }
    #[cfg(target_os = "macos")]
    {
        if let Some(home) = std::env::var_os("HOME") {
            return PathBuf::from(home)
                .join("Library")
                .join("Caches")
                .join("wizard-android");
        }
        return PathBuf::from(".cache/wizard-android");
    }
    #[cfg(not(any(target_os = "windows", target_os = "macos")))]
    {
        let preferred = PathBuf::from("/home/atlas/.cache/wizard-android");
        if preferred.exists() {
            return preferred;
        }
        if let Some(home) = std::env::var_os("HOME") {
            return PathBuf::from(home).join(".cache/wizard-android");
        }
        preferred
    }
}

fn resolve_sysdir(rom_dir: &Path, android_version: &str) -> PathBuf {
    if rom_dir.join("build.prop").is_file() {
        return rom_dir.to_path_buf();
    }
    let cache_root = default_android_cache_root();
    let api_base = cache_root.join(format!(
        "api{}-base",
        android_api_level_from_version(android_version)
    ));
    if api_base.join("build.prop").is_file() {
        return api_base;
    }
    let api10_base = cache_root.join("api10-base");
    if api10_base.join("build.prop").is_file() {
        return api10_base;
    }
    rom_dir.to_path_buf()
}

fn validate_rom_files(rom: &AndroidRomSpec) -> Result<(), EmuError> {
    for (label, path) in [
        ("kernel", &rom.kernel_path),
        ("ramdisk", &rom.ramdisk_path),
        ("system.img", &rom.system_img),
        ("userdata.img", &rom.userdata_img),
        ("cache.img", &rom.cache_img),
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

/// Validates whether `path` has a plausible qcow2 header (`b"QFI\xfb"` magic and >= 72 bytes).
fn is_valid_qcow2_file(path: &Path) -> bool {
    use std::io::Read;
    const QCOW2_MAGIC: &[u8; 4] = b"QFI\xfb";
    const QCOW2_MIN_HEADER_LEN: u64 = 72;

    let Ok(meta) = fs::metadata(path) else {
        return true; // missing is fine
    };
    if !meta.is_file() {
        return true;
    }
    if meta.len() < QCOW2_MIN_HEADER_LEN {
        return false;
    }
    let Ok(mut file) = fs::File::open(path) else {
        return false;
    };
    let mut magic = [0u8; 4];
    file.read_exact(&mut magic).is_ok() && &magic == QCOW2_MAGIC
}

/// Removes any 0-byte, truncated, or invalid-magic sibling `<img_path>.qcow2` overlay files
/// so a prior crash/SIGKILL can never prevent QEMU from booting cleanly.
fn cleanup_corrupt_qcow2_overlays(image_paths: &[&Path]) -> Vec<String> {
    let mut warnings = Vec::new();
    for img in image_paths {
        let mut qcow2_os = img.as_os_str().to_os_string();
        qcow2_os.push(".qcow2");
        let qcow2_path = PathBuf::from(qcow2_os);
        if !qcow2_path.is_file() {
            continue;
        }
        if !is_valid_qcow2_file(&qcow2_path) {
            let size = fs::metadata(&qcow2_path).map(|m| m.len()).unwrap_or(0);
            match fs::remove_file(&qcow2_path) {
                Ok(()) => warnings.push(format!(
                    "Removed corrupt/truncated qcow2 overlay ({size} bytes): {}",
                    qcow2_path.display()
                )),
                Err(err) => warnings.push(format!(
                    "Failed removing corrupt qcow2 overlay {} ({size} bytes): {err}",
                    qcow2_path.display()
                )),
            }
        }
    }
    warnings
}

/// Removes stale `*.lock` files and any corrupt `*.qcow2` overlays inside an unused AVD directory.
fn cleanup_avd_dir(avd_dir: &Path) -> Vec<String> {
    let mut warnings = Vec::new();
    let Ok(entries) = fs::read_dir(avd_dir) else {
        return warnings;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        if !path.is_file() {
            continue;
        }
        let ext = path.extension().and_then(|e| e.to_str());
        if ext.is_some_and(|e| e.eq_ignore_ascii_case("lock")) {
            if fs::remove_file(&path).is_ok() {
                warnings.push(format!("Removed stale AVD lock file: {}", path.display()));
            }
        } else if ext.is_some_and(|e| e.eq_ignore_ascii_case("qcow2")) && !is_valid_qcow2_file(&path)
        {
            let size = fs::metadata(&path).map(|m| m.len()).unwrap_or(0);
            if fs::remove_file(&path).is_ok() {
                warnings.push(format!(
                    "Removed corrupt AVD qcow2 overlay ({size} bytes): {}",
                    path.display()
                ));
            }
        }
    }
    warnings
}

fn ensure_avd_files(
    avd_home: &Path,
    rom: &AndroidRomSpec,
    avd_name: &str,
    gpu_mode: &str,
    ram_mb: u32,
    vm_heap_mb: u32,
) -> Result<Vec<String>, EmuError> {
    let avd_dir = avd_home.join(format!("{avd_name}.avd"));
    fs::create_dir_all(&avd_dir).map_err(EmuError::Io)?;
    let warnings = cleanup_avd_dir(&avd_dir);

    let api_level = rom.api_level();
    let ini_path = avd_home.join(format!("{avd_name}.ini"));
    let ini_content = format!(
        "avd.ini.encoding=UTF-8\npath={}\npath.rel=avd/{avd_name}.avd\ntarget=android-{api_level}\n",
        avd_dir.display()
    );
    fs::write(&ini_path, ini_content).map_err(EmuError::Io)?;

    let mut sysdir_str = rom.sysdir.to_string_lossy().into_owned();
    if !sysdir_str.ends_with('/') {
        sysdir_str.push('/');
    }
    let skin = format!("{}x{}", rom.lcd_width, rom.lcd_height);
    let data_size = rom.data_partition_size_label();
    let cfg_content = format!(
        "AvdId={avd_name}\n\
PlayStore.enabled=no\n\
abi.type=armeabi-v7a\n\
avd.ini.encoding=UTF-8\n\
disk.dataPartition.size={data_size}\n\
hw.accelerometer=yes\n\
hw.audioInput=no\n\
hw.battery=yes\n\
hw.camera.back=none\n\
hw.camera.front=none\n\
hw.cpu.arch=arm\n\
hw.cpu.model=cortex-a8\n\
hw.cpu.ncore=1\n\
hw.dPad=yes\n\
hw.device.name={}\n\
hw.gps=yes\n\
hw.gpu.enabled=yes\n\
hw.gpu.mode={gpu_mode}\n\
hw.initialOrientation=Portrait\n\
hw.keyboard=yes\n\
hw.lcd.density={}\n\
hw.lcd.height={}\n\
hw.lcd.width={}\n\
hw.mainKeys=yes\n\
hw.ramSize={ram_mb}\n\
hw.sdCard=no\n\
hw.sensors.orientation=yes\n\
hw.sensors.proximity=yes\n\
hw.trackBall=no\n\
image.sysdir.1={sysdir_str}\n\
runtime.network.latency=none\n\
runtime.network.speed=full\n\
showDeviceFrame=no\n\
skin.dynamic=no\n\
skin.name={skin}\n\
tag.display=Default\n\
tag.id=default\n\
vm.heapSize={vm_heap_mb}\n",
        rom.model_code, rom.lcd_density, rom.lcd_height, rom.lcd_width
    );
    fs::write(avd_dir.join("config.ini"), cfg_content).map_err(EmuError::Io)?;
    Ok(warnings)
}

fn pick_free_console_port() -> Result<u16, EmuError> {
    for &port in CANDIDATE_CONSOLE_PORTS {
        if is_port_pair_bindable(port) {
            return Ok(port);
        }
    }
    Err(EmuError::AndroidError(
        "no free even Android console port available (checked 5554..=5558, 5564..=5584)".into(),
    ))
}

fn is_port_pair_bindable(console_port: u16) -> bool {
    let Ok(l1) = TcpListener::bind(("127.0.0.1", console_port)) else {
        return false;
    };
    let Ok(l2) = TcpListener::bind(("127.0.0.1", console_port + 1)) else {
        drop(l1);
        return false;
    };
    drop(l2);
    drop(l1);
    true
}

fn build_android_command_spec(binary: &str, args: &[String]) -> QemuCommandSpec {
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

fn push_log_line(
    logs: &Arc<Mutex<Vec<ConsoleLine>>>,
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

const MAX_DMESG_SEEN: usize = 4096;

/// Tracks `dmesg` snapshots across polls and emits only newly appended kernel log lines.
#[derive(Default)]
struct DmesgTracker {
    prev_tail: Vec<String>,
    seen: HashSet<String>,
    seen_order: VecDeque<String>,
}

impl DmesgTracker {
    fn push_snapshot(&mut self, snapshot: &str) -> Vec<String> {
        let lines: Vec<String> = snapshot
            .lines()
            .map(|l| l.trim_end_matches('\r').to_string())
            .filter(|l| !l.trim().is_empty())
            .collect();
        if lines.is_empty() {
            return Vec::new();
        }

        // Fast path: match the longest suffix of `prev_tail` that appears as a prefix of `lines`
        // (exact overlap) or search backwards if the kernel ring buffer dropped old head lines.
        let start_idx = if self.prev_tail.is_empty() {
            0
        } else if lines.starts_with(&self.prev_tail) {
            self.prev_tail.len()
        } else {
            let max_overlap = self.prev_tail.len().min(lines.len());
            let mut matched = None;
            for k in (1..=max_overlap).rev() {
                if self.prev_tail[self.prev_tail.len() - k..] == lines[..k] {
                    matched = Some(k);
                    break;
                }
            }
            if let Some(k) = matched {
                k
            } else if let Some(last) = self.prev_tail.last()
                && let Some(pos) = lines.iter().rposition(|l| l == last)
            {
                pos + 1
            } else {
                0
            }
        };

        let mut emitted = Vec::new();
        for line in &lines[start_idx..] {
            if self.seen.insert(line.clone()) {
                self.seen_order.push_back(line.clone());
                if self.seen_order.len() > MAX_DMESG_SEEN
                    && let Some(old) = self.seen_order.pop_front()
                {
                    self.seen.remove(&old);
                }
                emitted.push(line.clone());
            }
        }

        let keep = lines.len().min(64);
        self.prev_tail = lines[lines.len() - keep..].to_vec();
        emitted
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

#[derive(Debug, Clone, PartialEq, Eq)]
struct BootProgress {
    surfaceflinger_running: bool,
    zygote_running: bool,
    dalvik_count: usize,
}

impl BootProgress {
    fn stage_label(&self) -> String {
        if self.surfaceflinger_running && self.dalvik_count > 0 {
            format!(
                "SurfaceFlinger up — optimizing apps ({} APKs)...",
                self.dalvik_count
            )
        } else if self.surfaceflinger_running {
            "SurfaceFlinger up — starting system services...".to_string()
        } else if self.zygote_running {
            "Zygote running — launching framework...".to_string()
        } else {
            "Android runtime starting...".to_string()
        }
    }
}

fn parse_boot_progress(output: &str) -> BootProgress {
    let mut sf = false;
    let mut zyg = false;
    let mut dalvik = 0usize;
    for line in output.lines() {
        let line = line.trim();
        if let Some(val) = line.strip_prefix("SF=") {
            sf = val.trim() == "running";
        } else if let Some(val) = line.strip_prefix("ZYG=") {
            zyg = val.trim() == "running";
        } else if let Some(val) = line.strip_prefix("DALVIK=") {
            dalvik = val.trim().parse::<usize>().unwrap_or(0);
        }
    }
    BootProgress {
        surfaceflinger_running: sf,
        zygote_running: zyg,
        dalvik_count: dalvik,
    }
}

fn parse_focused_window(dumpsys_windows: &str) -> Option<String> {
    for line in dumpsys_windows.lines() {
        let trimmed = line.trim();
        if let Some(rest) = trimmed.strip_prefix("mCurrentFocus=") {
            let val = rest.trim();
            if val != "null" && !val.is_empty() {
                return Some(val.to_string());
            }
        }
    }
    None
}

fn parse_logcat_level(line: &str) -> LogLevel {
    // `-v time` format: `MM-DD HH:MM:SS.mmm E/Tag( 123): msg`
    if let Some(after_ts) = line.split_whitespace().nth(2) {
        if after_ts.starts_with("E/") || after_ts.starts_with("F/") {
            return LogLevel::Error;
        }
        if after_ts.starts_with("W/") {
            return LogLevel::Warn;
        }
    }
    LogLevel::Info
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

fn json_str(val: &JsonValue, key: &str) -> Option<String> {
    val.get(key).and_then(JsonValue::as_str).map(str::to_string)
}

fn json_u32(val: &JsonValue, key: &str) -> Option<u32> {
    match val.get(key)? {
        JsonValue::Number(n) if *n >= 0.0 && n.is_finite() => Some(*n as u32),
        JsonValue::String(s) => s.trim().parse::<u32>().ok(),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn api_level_and_defaults_cover_gb_jb_kk_lp() {
        assert_eq!(android_api_level_from_version("2.3.6"), 10);
        assert_eq!(android_api_level_from_version("4.1.2"), 16);
        assert_eq!(android_api_level_from_version("4.4.2"), 19);
        assert_eq!(android_api_level_from_version("5.0.1"), 21);

        assert_eq!(default_ram_mb_for_version("2.3.6"), 512);
        assert_eq!(default_ram_mb_for_version("4.1.2"), 1024);
        assert_eq!(default_ram_mb_for_version("4.4.2"), 1024);
        assert_eq!(default_ram_mb_for_version("5.0"), 1024);
    }

    #[test]
    fn frame_transport_roundtrip_and_labels() {
        assert_eq!(FrameTransport::from_u8(0), FrameTransport::Connecting);
        assert_eq!(FrameTransport::from_u8(1), FrameTransport::GrpcRgba);
        assert_eq!(FrameTransport::from_u8(2), FrameTransport::ConsolePng);
        assert_eq!(FrameTransport::from_u8(3), FrameTransport::AdbFramebuffer);
        assert_eq!(
            FrameTransport::from_u8(4),
            FrameTransport::SharedMemoryRgba
        );
        assert_eq!(FrameTransport::from_u8(5), FrameTransport::QmpScreendump);
        assert_eq!(FrameTransport::from_u8(99), FrameTransport::Connecting);
        assert_eq!(FrameTransport::GrpcRgba.label(), "gRPC RGBA8 Stream");
        assert_eq!(FrameTransport::ConsolePng.label(), "Console GPU Stream");
        assert_eq!(FrameTransport::AdbFramebuffer.label(), "ADB Framebuffer");
        assert_eq!(
            FrameTransport::SharedMemoryRgba.label(),
            "Host GPU SHM Stream"
        );
        assert_eq!(FrameTransport::QmpScreendump.label(), "Goldfish FB (QMP)");
    }

    #[test]
    fn parse_logcat_level_handles_time_format() {
        assert_eq!(
            parse_logcat_level("12-24 01:00:00.123 E/SurfaceFlinger(  123): boom"),
            LogLevel::Error
        );
        assert_eq!(
            parse_logcat_level("12-24 01:00:00.123 W/WindowManager(  123): slow"),
            LogLevel::Warn
        );
        assert_eq!(
            parse_logcat_level("12-24 01:00:00.123 I/ActivityManager(  123): ready"),
            LogLevel::Info
        );
    }

    #[test]
    fn flat_and_nested_transplant_meta_load_cleanly() {
        let dir = std::env::temp_dir().join(format!("wizard-emu-meta-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        for name in ["kernel-ranchu", "ramdisk.img", "system.img", "userdata.img", "cache.img"] {
            fs::write(dir.join(name), b"stub").unwrap();
        }
        fs::write(
            dir.join("transplant_meta.json"),
            r#"{
                "model_code": "GT-I9300",
                "model_name": "Galaxy S III",
                "android_version": "4.1.2",
                "lcd_width": 720,
                "lcd_height": 1280,
                "lcd_density": 320
            }"#,
        )
        .unwrap();

        let spec = AndroidRomSpec::from_rom_dir(&dir).expect("load flat meta");
        assert_eq!(spec.model_code, "GT-I9300");
        assert_eq!(spec.android_version, "4.1.2");
        assert_eq!(spec.api_level(), 16);
        assert_eq!(spec.ram_mb, 1024);
        assert_eq!(spec.vm_heap_mb, 128);
        assert_eq!(spec.gpu_mode, "swiftshader_indirect");
        assert_eq!(spec.avd_name(), "wizard-gt-i9300");

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn host_gpu_requires_both_x11_display_and_render_node() {
        assert!(should_use_host_gpu(true, true));
        assert!(!should_use_host_gpu(false, true));
        assert!(!should_use_host_gpu(true, false));
        assert!(!should_use_host_gpu(false, false));
    }

    #[test]
    fn resolve_gpu_mode_priority_and_safe_default() {
        assert_eq!(
            resolve_gpu_mode("swiftshader_indirect", None, None),
            "swiftshader_indirect"
        );
        assert_eq!(
            resolve_gpu_mode("swiftshader_indirect", None, Some("host")),
            "host"
        );
        assert_eq!(
            resolve_gpu_mode("swiftshader_indirect", Some("angle_indirect"), Some("host")),
            "angle_indirect"
        );
        assert_eq!(
            resolve_gpu_mode("swiftshader_indirect", Some("  "), Some("  ")),
            "swiftshader_indirect"
        );
        assert_eq!(resolve_gpu_mode("", None, None), "swiftshader_indirect");
    }

    #[test]
    fn dmesg_tracker_dedups_and_handles_ring_wrap() {
        let mut tracker = DmesgTracker::default();
        let snap1 = "<6>[    0.000000] Booting Linux\n<4>[    0.100000] warn msg\n";
        let e1 = tracker.push_snapshot(snap1);
        assert_eq!(e1.len(), 2);
        assert_eq!(parse_dmesg_level(&e1[0]), LogLevel::Kernel);
        assert_eq!(parse_dmesg_level(&e1[1]), LogLevel::Warn);

        // Identical snapshot produces nothing.
        assert!(tracker.push_snapshot(snap1).is_empty());

        // Appended line after ring-buffer drop of the first line still emits only the new line.
        let snap2 = "<4>[    0.100000] warn msg\n<3>[    0.200000] init error\n";
        let e2 = tracker.push_snapshot(snap2);
        assert_eq!(e2, vec!["<3>[    0.200000] init error"]);
        assert_eq!(parse_dmesg_level(&e2[0]), LogLevel::Error);
    }

    #[test]
    fn boot_progress_and_focused_window_parsing() {
        let p0 = parse_boot_progress("SF=stopped\nZYG=stopped\nDALVIK=0\n");
        assert_eq!(p0.stage_label(), "Android runtime starting...");

        let p1 = parse_boot_progress("SF=stopped\nZYG=running\nDALVIK=0\n");
        assert_eq!(p1.stage_label(), "Zygote running — launching framework...");

        let p2 = parse_boot_progress("SF=running\nZYG=running\nDALVIK=0\n");
        assert_eq!(
            p2.stage_label(),
            "SurfaceFlinger up — starting system services..."
        );

        let p3 = parse_boot_progress("SF=running\nZYG=running\nDALVIK=64\n");
        assert_eq!(
            p3.stage_label(),
            "SurfaceFlinger up — optimizing apps (64 APKs)..."
        );

        let win = "  mCurrentFocus=Window{4182a3b0 com.sec.android.app.launcher/com.android.launcher2.Launcher}";
        assert_eq!(
            parse_focused_window(win),
            Some("Window{4182a3b0 com.sec.android.app.launcher/com.android.launcher2.Launcher}".to_string())
        );
        assert_eq!(parse_focused_window("  mCurrentFocus=null\n"), None);
    }

    #[test]
    fn bundled_runtime_roots_order_and_dedup() {
        let exe = Path::new("/opt/wizard/bin/wizard");
        let cwd = Path::new("/home/user/work");
        let roots = bundled_runtime_roots_from(Some(exe), Some(cwd));
        assert_eq!(
            roots,
            vec![
                PathBuf::from("/opt/wizard/bin/runtime"),
                PathBuf::from("/opt/wizard/runtime"),
                PathBuf::from("/home/user/work/runtime"),
            ]
        );

        let same_cwd = Path::new("/opt/wizard/bin");
        let deduped = bundled_runtime_roots_from(Some(exe), Some(same_cwd));
        assert_eq!(
            deduped,
            vec![
                PathBuf::from("/opt/wizard/bin/runtime"),
                PathBuf::from("/opt/wizard/runtime"),
            ]
        );
    }

    #[test]
    fn detect_android_emulator_prefers_bundled_runtime_over_system_sdk() {
        let base = std::env::temp_dir().join(format!(
            "wizard-emu-rt-prio-{}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&base);
        let bundled = base.join("runtime");
        let system = base.join("system-sdk");
        let rel = qemu_armel_candidates()[0];

        for root in [&bundled, &system] {
            let emu_bin = root.join(rel);
            fs::create_dir_all(emu_bin.parent().unwrap()).unwrap();
            fs::write(&emu_bin, b"stub").unwrap();
        }

        let adb_stub = bundled.join("platform-tools").join(crate::adb_fb::adb_binary_name());
        let detected = detect_android_emulator_in(
            &[bundled.clone(), system.clone()],
            adb_stub.clone(),
        )
        .expect("should detect bundled runtime emulator");

        assert_eq!(detected.sdk_root, bundled);
        assert_eq!(detected.emulator_bin, bundled.join(rel));
        assert_eq!(detected.adb_bin, adb_stub);
        let sep = if cfg!(target_os = "windows") { ";" } else { ":" };
        let expected_lib_path = format!(
            "{}{sep}{}",
            bundled.join("emulator").join("lib64").display(),
            bundled
                .join("emulator")
                .join("lib64")
                .join("gles_swiftshader")
                .display()
        );
        assert_eq!(detected.ld_library_path, expected_lib_path);

        let _ = fs::remove_dir_all(&base);
    }

    #[test]
    fn cleanup_corrupt_qcow2_and_stale_locks_keeps_valid_files() {
        let dir = std::env::temp_dir().join(format!(
            "wizard-emu-qcow2-clean-{}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();

        let sys_img = dir.join("system.img");
        let data_img = dir.join("userdata.img");
        let cache_img = dir.join("cache.img");
        fs::write(&sys_img, b"raw").unwrap();
        fs::write(&data_img, b"raw").unwrap();
        fs::write(&cache_img, b"raw").unwrap();

        // 0-byte userdata.img.qcow2 -> must be removed.
        let data_qcow2 = dir.join("userdata.img.qcow2");
        fs::write(&data_qcow2, b"").unwrap();

        // Truncated/corrupt magic cache.img.qcow2 -> must be removed.
        let cache_qcow2 = dir.join("cache.img.qcow2");
        fs::write(&cache_qcow2, vec![b'B'; 128]).unwrap();

        // Valid qcow2 header (>= 72 bytes starting with QFI\xfb) -> must stay!
        let sys_qcow2 = dir.join("system.img.qcow2");
        let mut valid_hdr = vec![0u8; 104];
        valid_hdr[..4].copy_from_slice(b"QFI\xfb");
        fs::write(&sys_qcow2, &valid_hdr).unwrap();

        let warnings = cleanup_corrupt_qcow2_overlays(&[&sys_img, &data_img, &cache_img]);
        assert_eq!(warnings.len(), 2);
        assert!(!data_qcow2.exists());
        assert!(!cache_qcow2.exists());
        assert!(sys_qcow2.exists());

        // Stale AVD lock file + corrupt AVD qcow2 -> both removed.
        let lock_file = dir.join("multiinstance.lock");
        fs::write(&lock_file, b"").unwrap();
        let avd_bad_qcow2 = dir.join("extra.qcow2");
        fs::write(&avd_bad_qcow2, b"bad").unwrap();
        let avd_warnings = cleanup_avd_dir(&dir);
        assert_eq!(avd_warnings.len(), 2);
        assert!(!lock_file.exists());
        assert!(!avd_bad_qcow2.exists());
        assert!(sys_qcow2.exists());

        let _ = fs::remove_dir_all(&dir);
    }

    fn write_stub_rom(dir: &Path, model_code: &str, model_name: &str, android_version: &str) {
        fs::create_dir_all(dir).unwrap();
        for name in ["kernel-ranchu", "ramdisk.img", "system.img", "userdata.img", "cache.img"] {
            fs::write(dir.join(name), b"stub").unwrap();
        }
        fs::write(
            dir.join("transplant_meta.json"),
            format!(
                r#"{{
                    "model_code": "{model_code}",
                    "model_name": "{model_name}",
                    "android_version": "{android_version}",
                    "lcd_width": 480,
                    "lcd_height": 800,
                    "lcd_density": 240
                }}"#
            ),
        )
        .unwrap();
    }

    #[test]
    fn rom_search_dirs_priority_and_dedup() {
        let exe = Path::new("/opt/wizard/bin/wizard");
        let cwd = Path::new("/home/user/work");
        let cache = Path::new("/home/user/.cache/wizard-android");
        let dirs = rom_search_dirs_from(Some(exe), Some(cwd), cache);

        assert_eq!(dirs[0], PathBuf::from("/opt/wizard/bin/roms"));
        assert_eq!(dirs[1], PathBuf::from("/opt/wizard/bin"));
        assert_eq!(dirs[2], PathBuf::from("/opt/wizard/roms"));
        assert_eq!(dirs[3], PathBuf::from("/home/user/work/roms"));
        assert_eq!(dirs[4], PathBuf::from("/home/user/.cache/wizard-android/roms"));

        let same_cwd = Path::new("/opt/wizard/bin");
        let deduped = rom_search_dirs_from(Some(exe), Some(same_cwd), cache);
        assert_eq!(
            deduped.iter().filter(|p| *p == Path::new("/opt/wizard/bin/roms")).count(),
            1
        );
    }

    #[test]
    fn discover_touchwiz_roms_finds_nested_and_flat_and_dedups() {
        let base = std::env::temp_dir().join(format!(
            "wizard-emu-rom-discover-{}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&base);
        let roms_subdir = base.join("roms");
        write_stub_rom(&roms_subdir.join("sm-g355h"), "SM-G355H", "Galaxy Core 2", "4.4.2");
        write_stub_rom(&base.join("gt-s5360"), "GT-S5360", "Galaxy Y", "2.3.6");
        // Non-ROM sibling folder must be skipped cleanly.
        fs::create_dir_all(base.join("firmware")).unwrap();
        fs::create_dir_all(base.join("runtime")).unwrap();

        let fake_exe = base.join("wizard");
        let cache_root = base.join("cache");
        let roots = rom_search_dirs_from(Some(&fake_exe), Some(&base), &cache_root);
        let mut scan_roots = vec![roms_subdir.clone(), base.clone()];
        // Include overlapping/duplicate roots and a parent-dot path resolving to the same directory.
        scan_roots.push(roms_subdir.clone());
        scan_roots.push(base.join("roms").join(".."));
        scan_roots.push(roots[0].clone());

        let found = discover_touchwiz_roms_in_dirs(&scan_roots);
        assert_eq!(found.len(), 2, "expected 2 unique ROMs, got {found:?}");
        assert_eq!(found[0].model_code, "SM-G355H");
        assert_eq!(found[0].api_level(), 19);
        assert_eq!(found[1].model_code, "GT-S5360");
        assert_eq!(found[1].api_level(), 10);

        let _ = fs::remove_dir_all(&base);
    }
}
