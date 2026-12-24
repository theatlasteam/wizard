//! Multi-version Android TouchWiz VM engine backed by Android Emulator (`qemu-system-armel-headless`).

use std::collections::BTreeSet;
use std::fs;
use std::io::{BufRead, BufReader};
use std::net::TcpListener;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};
use wizard_fw::TransplantedRom;

use crate::adb_fb::{adb_shell, ensure_adb_server, fetch_framebuffer, find_adb_binary};
use crate::emu_console::{EmuConsoleClient, decode_png_to_framebuffer, x11_keysym_to_evdev};
use crate::framebuffer::Framebuffer;
use crate::qemu::{BootMode, ConsoleLine, EmuError, LogLevel, QemuCommandSpec};
use crate::qmp::{JsonValue, parse_json};

/// Console ports safe for dynamic allocation (deliberately excludes `5560` and `5562`).
const CANDIDATE_CONSOLE_PORTS: &[u16] = &[
    5554, 5556, 5558, 5564, 5566, 5568, 5570, 5572, 5574, 5576, 5578, 5580, 5582, 5584,
];
const FRAME_INTERVAL: Duration = Duration::from_millis(48); // ~20.8 FPS (ADB raw framebuffer)
const CONSOLE_PNG_INTERVAL: Duration = Duration::from_millis(40); // ~20-25 FPS (console GPU PNG stream)
const CONSOLE_CONNECT_TIMEOUT: Duration = Duration::from_secs(20);

/// Detected Android SDK emulator runtime paths.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AndroidEmulatorPaths {
    pub sdk_root: PathBuf,
    pub emulator_bin: PathBuf,
    pub ld_library_path: String,
    pub avd_home: PathBuf,
    pub adb_bin: PathBuf,
}

/// Probes the host environment for the Android SDK `qemu-system-armel-headless` binary.
pub fn detect_android_emulator() -> Option<AndroidEmulatorPaths> {
    let mut sdk_candidates = Vec::new();
    for env_key in ["ANDROID_SDK_ROOT", "ANDROID_HOME"] {
        if let Some(val) = std::env::var_os(env_key) {
            sdk_candidates.push(PathBuf::from(val));
        }
    }
    sdk_candidates.push(PathBuf::from("/mnt/Files/Android/sdk"));
    sdk_candidates.push(PathBuf::from("/run/media/atlas/Files/Android/sdk"));

    let avd_home = default_android_cache_root().join("avd");
    let adb_bin = find_adb_binary();

    for sdk_root in sdk_candidates {
        let emulator_bin = sdk_root.join("emulator/qemu/linux-x86_64/qemu-system-armel-headless");
        if emulator_bin.is_file() {
            let lib64 = sdk_root.join("emulator/lib64");
            let swift = lib64.join("gles_swiftshader");
            let ld_library_path = format!("{}:{}", lib64.display(), swift.display());
            return Some(AndroidEmulatorPaths {
                sdk_root,
                emulator_bin,
                ld_library_path,
                avd_home,
                adb_bin,
            });
        }
    }
    None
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

/// Scans `/home/atlas/.cache/wizard-android/roms/*/` (and `$HOME/.cache/wizard-android/roms/*/`)
/// for valid transplanted TouchWiz ROM directories containing `transplant_meta.json` and images.
pub fn discover_cached_touchwiz_roms() -> Vec<AndroidRomSpec> {
    let mut roots = vec![PathBuf::from("/home/atlas/.cache/wizard-android/roms")];
    if let Some(home) = std::env::var_os("HOME") {
        let candidate = PathBuf::from(home).join(".cache/wizard-android/roms");
        if !roots.contains(&candidate) {
            roots.push(candidate);
        }
    }

    let mut seen_dirs = BTreeSet::new();
    let mut specs = Vec::new();
    for root in roots {
        let Ok(entries) = fs::read_dir(&root) else {
            continue;
        };
        for entry in entries.flatten() {
            let path = entry.path();
            if !path.is_dir() || !seen_dirs.insert(path.clone()) {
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

/// Running multi-version Android TouchWiz VM managed via Emulator Console PNG screenshots
/// (API >= 16), ADB `framebuffer:` (API < 16), `logcat`, and the Emulator Console TCP control protocol.
pub struct AndroidTouchWizVm {
    pid: u32,
    console_port: u16,
    serial: String,
    rom: AndroidRomSpec,
    command_spec: QemuCommandSpec,
    child: Mutex<Option<Child>>,
    logcat_child: Arc<Mutex<Option<Child>>>,
    console: Arc<Mutex<Option<Arc<EmuConsoleClient>>>>,
    fb_temp_path: Option<PathBuf>,
    fb: Arc<Mutex<(u64, Framebuffer)>>,
    logs: Arc<Mutex<Vec<ConsoleLine>>>,
    boot_completed: Arc<AtomicBool>,
    boot_stage: Arc<Mutex<String>>,
    stop_flag: Arc<AtomicBool>,
    threads: Mutex<Vec<JoinHandle<()>>>,
    stopped: AtomicBool,
    started_at: Instant,
}

impl AndroidTouchWizVm {
    /// Spawns `qemu-system-armel-headless` and starts background threads for console input,
    /// `sys.boot_completed` polling, `logcat` streaming, and ~20 FPS ADB `framebuffer:` capture.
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
        let serial = format!("emulator-{console_port}");

        let gpu_mode = config
            .gpu_mode_override
            .clone()
            .unwrap_or_else(|| rom.gpu_mode.clone());
        let ram_mb = config.ram_mb_override.unwrap_or(rom.ram_mb);
        let vm_heap_mb = default_vm_heap_for_ram(ram_mb);

        let avd_name = format!("{}-{}", rom.avd_name(), console_port);
        ensure_avd_files(&paths.avd_home, &rom, &avd_name, &gpu_mode, ram_mb, vm_heap_mb)?;

        ensure_adb_server()?;

        let mut args = vec![
            "-avd".to_string(),
            avd_name.clone(),
            "-ranchu".to_string(),
            "-ports".to_string(),
            format!("{console_port},{adb_port}"),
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

        let mut child = Command::new(&paths.emulator_bin)
            .args(&args)
            .env("ANDROID_AVD_HOME", &paths.avd_home)
            .env("ANDROID_SDK_ROOT", &paths.sdk_root)
            .env("LD_LIBRARY_PATH", &paths.ld_library_path)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .map_err(|source| EmuError::SpawnFailed {
                binary: binary_str.clone(),
                source,
            })?;

        let pid = child.id();
        let stdout = child.stdout.take();
        let stderr = child.stderr.take();
        let started_at = Instant::now();

        let logs = Arc::new(Mutex::new(Vec::new()));
        let logcat_child: Arc<Mutex<Option<Child>>> = Arc::new(Mutex::new(None));
        let console: Arc<Mutex<Option<Arc<EmuConsoleClient>>>> = Arc::new(Mutex::new(None));
        let use_console_fb = rom.api_level() >= 16;
        let fb_temp_path = use_console_fb
            .then(|| std::env::temp_dir().join(format!("wizard-fb-{console_port}.png")));
        let fb = Arc::new(Mutex::new((
            0u64,
            Framebuffer::new(rom.lcd_width, rom.lcd_height),
        )));
        let boot_completed = Arc::new(AtomicBool::new(false));
        let boot_stage = Arc::new(Mutex::new("Starting QEMU kernel...".to_string()));
        let stop_flag = Arc::new(AtomicBool::new(false));

        push_log_line(
            &logs,
            started_at,
            LogLevel::Info,
            "android",
            format!(
                "Spawned {} {} (Android {}, API {}, {}x{} @ {}dpi, {} MB RAM, GPU={gpu_mode}) [pid={pid}, serial={serial}]",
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

        // Background thread 1: connect Emulator Console TCP client.
        {
            let console_ref = Arc::clone(&console);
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
                            if let Ok(mut guard) = console_ref.lock() {
                                *guard = Some(Arc::new(client));
                            }
                            return;
                        }
                        Err(_) => {
                            sleep_interruptible(&stop_ref, Duration::from_millis(250));
                        }
                    }
                }
            }));
        }

        // Background thread 2: wait for ADB, spawn `adb logcat`, and poll `sys.boot_completed`.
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
                let mut logcat_started = false;
                let mut logcat_reader: Option<JoinHandle<()>> = None;

                while !stop_ref.load(Ordering::Acquire) {
                    match adb_shell(&serial_clone, "getprop sys.boot_completed", Duration::from_secs(2)) {
                        Ok(out) => {
                            if !logcat_started {
                                logcat_started = true;
                                set_stage(&stage_ref, "Android runtime starting...");
                                push_log_line(
                                    &logs_ref,
                                    started_at,
                                    LogLevel::Info,
                                    "android",
                                    format!("ADB online for {serial_clone} — attaching logcat"),
                                );
                                if let Ok(mut lc) = Command::new(&adb_bin)
                                    .args(["-s", &serial_clone, "logcat", "-v", "time"])
                                    .stdin(Stdio::null())
                                    .stdout(Stdio::piped())
                                    .stderr(Stdio::null())
                                    .spawn()
                                {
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
                                    if let Ok(mut guard) = logcat_slot.lock() {
                                        *guard = Some(lc);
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
                                break;
                            }
                        }
                        Err(_) => {
                            // ADB not ready yet during early kernel boot.
                        }
                    }
                    sleep_interruptible(&stop_ref, Duration::from_millis(500));
                }

                // Wait for logcat reader to exit once stop() kills the logcat child.
                if let Some(h) = logcat_reader {
                    let _ = h.join();
                }
            }));
        }

        // Background thread 3:
        // - API >= 16 (Jelly Bean / KitKat / Lollipop): stream host-GPU frames via persistent
        //   authenticated Emulator Console `screenrecord screenshot <tmp.png>` -> pure-Rust PNG decode.
        // - API < 16 (Gingerbread): stream raw ADB `framebuffer:`.
        // Poll gently (~4 FPS) while booting so single-core PackageManager/dexopt isn't starved,
        // then ramp up once `sys.boot_completed=1`.
        if let Some(tmp_path) = fb_temp_path.clone() {
            let console_ref = Arc::clone(&console);
            let fb_ref = Arc::clone(&fb);
            let logs_ref = Arc::clone(&logs);
            let boot_flag = Arc::clone(&boot_completed);
            let stop_ref = Arc::clone(&stop_flag);

            threads.push(thread::spawn(move || {
                let mut logged_first_frame = false;
                while !stop_ref.load(Ordering::Acquire) {
                    // On API >= 16, defer `screenrecord screenshot` until `sys.boot_completed=1`
                    // so early boot isn't spammed with `display: 0 (0x0)` console errors/timeouts.
                    if !boot_flag.load(Ordering::Acquire) {
                        sleep_interruptible(&stop_ref, Duration::from_millis(250));
                        continue;
                    }
                    let tick = Instant::now();
                    let client = console_ref
                        .lock()
                        .unwrap_or_else(|poisoned| poisoned.into_inner())
                        .clone();
                    let Some(client) = client else {
                        sleep_interruptible(&stop_ref, Duration::from_millis(250));
                        continue;
                    };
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
                            if let Ok(mut guard) = fb_ref.lock() {
                                guard.0 = guard.0.saturating_add(1);
                                guard.1 = frame;
                            }
                            let elapsed = tick.elapsed();
                            if elapsed < CONSOLE_PNG_INTERVAL {
                                sleep_interruptible(&stop_ref, CONSOLE_PNG_INTERVAL - elapsed);
                            }
                        }
                        Err(_) => {
                            sleep_interruptible(&stop_ref, Duration::from_millis(250));
                        }
                    }
                }
            }));
        } else {
            let serial_clone = serial.clone();
            let fb_ref = Arc::clone(&fb);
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
                            if let Ok(mut guard) = fb_ref.lock() {
                                guard.0 = guard.0.saturating_add(1);
                                guard.1 = frame;
                            }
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
            serial,
            rom,
            command_spec,
            child: Mutex::new(Some(child)),
            logcat_child,
            console,
            fb_temp_path,
            fb,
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

    /// Returns the ADB serial string (e.g., `"emulator-5554"`).
    pub fn serial(&self) -> &str {
        &self.serial
    }

    /// Returns the latest framebuffer dimensions `(width, height)`.
    pub fn dimensions(&self) -> (u32, u32) {
        let guard = self
            .fb
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        (guard.1.width, guard.1.height)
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

    /// Returns the latest `(frame_count, Framebuffer)` snapshot.
    pub fn framebuffer(&self) -> (u64, Framebuffer) {
        let guard = self
            .fb
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        (guard.0, guard.1.clone())
    }

    /// Forwards a normalized touch/drag event (`nx`, `ny` in `0.0..=1.0`) over Emulator Console TCP.
    pub fn send_touch_normalized(&self, nx: f32, ny: f32, pressed: bool) -> Result<(), EmuError> {
        let (w, h) = self.dimensions();
        let max_x = w.saturating_sub(1) as f32;
        let max_y = h.saturating_sub(1) as f32;
        let x = (nx.clamp(0.0, 1.0) * max_x).round() as i32;
        let y = (ny.clamp(0.0, 1.0) * max_y).round() as i32;
        self.with_console(|client| client.send_touch_px(x, y, pressed))
    }

    /// Forwards an X11 keysym press/release event over Emulator Console TCP.
    pub fn send_key(&self, keysym: u32, down: bool) -> Result<(), EmuError> {
        let Some(key_name) = x11_keysym_to_evdev(keysym) else {
            return Ok(());
        };
        self.send_android_key(key_name, down)
    }

    /// Forwards an explicit Linux/Android key name (e.g., `"KEY_HOME"`) over Emulator Console TCP.
    pub fn send_android_key(&self, name: &str, down: bool) -> Result<(), EmuError> {
        self.with_console(|client| client.send_key_event(name, down))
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

    /// Cleanly stops this VM's `logcat` child, sends console `kill`, and kills/reaps ONLY its own
    /// spawned `qemu-system-armel-headless` process PID.
    pub fn stop(&self) {
        if self.stopped.swap(true, Ordering::AcqRel) {
            return;
        }
        self.stop_flag.store(true, Ordering::Release);

        // Stop only our own `adb logcat` child first so logcat reader thread exits promptly.
        if let Ok(mut guard) = self.logcat_child.lock()
            && let Some(mut lc) = guard.take()
        {
            let _ = lc.kill();
            let _ = lc.wait();
        }

        // Send polite `kill` via our own emulator console port.
        if let Ok(mut guard) = self.console.lock()
            && let Some(client) = guard.take()
        {
            let _ = client.kill();
        }

        // Wait briefly for graceful exit, then kill & reap our own PID.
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

    fn with_console<F, R>(&self, f: F) -> Result<R, EmuError>
    where
        F: FnOnce(&EmuConsoleClient) -> Result<R, EmuError>,
    {
        let client = {
            let mut guard = self
                .console
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            if guard.is_none() {
                let client =
                    Arc::new(EmuConsoleClient::connect(self.console_port, Duration::from_secs(5))?);
                *guard = Some(client);
            }
            guard
                .clone()
                .ok_or_else(|| EmuError::AndroidError("emulator console not connected".into()))?
        };
        f(&client)
    }
}

impl Drop for AndroidTouchWizVm {
    fn drop(&mut self) {
        self.stop();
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
    let preferred = PathBuf::from("/home/atlas/.cache/wizard-android");
    if preferred.exists() {
        return preferred;
    }
    if let Some(home) = std::env::var_os("HOME") {
        return PathBuf::from(home).join(".cache/wizard-android");
    }
    preferred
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

fn ensure_avd_files(
    avd_home: &Path,
    rom: &AndroidRomSpec,
    avd_name: &str,
    gpu_mode: &str,
    ram_mb: u32,
    vm_heap_mb: u32,
) -> Result<(), EmuError> {
    let avd_dir = avd_home.join(format!("{avd_name}.avd"));
    fs::create_dir_all(&avd_dir).map_err(EmuError::Io)?;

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
    Ok(())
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
}
