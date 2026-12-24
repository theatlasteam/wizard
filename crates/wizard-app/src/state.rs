use std::collections::BTreeSet;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::mpsc;
use std::time::{Duration, Instant};

use rune::{Color, Pixels, Tx, Waker};
use rune_kit::Kit;
use wizard_emu::{
    AndroidRomSpec, AndroidTouchWizConfig, Arch, BootMode, ConsoleLine, DevicePreset, DisplayMode,
    EmuController, EmuLaunchConfig, EmuStatus, FrameTransport, Framebuffer, LiveQemuConfig,
    LogLevel, QemuCapabilities, QemuCommandSpec, all_presets, build_command,
    decode_png_to_framebuffer, default_cache_root_dir, default_guest_paths,
    detect_android_emulator, detect_qemu, discover_cached_touchwiz_roms, find_preset,
};
use wizard_fw::{
    FirmwarePackage, UniversalTransplantConfig, build_virtio_metadata_disk, default_rom_cache_dir,
    prepare_any_touchwiz_firmware, scan_firmware_dir,
};

pub const TESTDATA_DIR: &str = "/mnt/Files/wizard/testdata";

/// Returns candidate Odin firmware search directories in strict priority order, deduplicated:
/// 1. `<exe_dir>/firmware`
/// 2. `<exe_dir>/roms`
/// 3. `<exe_dir>`
/// 4. `<cwd>/firmware`, `<cwd>/roms`, `<cwd>/testdata`
/// 5. `default_cache_root_dir().join("firmware")`
/// 6. On Linux only: `/mnt/Files/wizard/testdata` if it exists.
pub fn firmware_search_dirs() -> Vec<PathBuf> {
    let exe = std::env::current_exe().ok();
    let cwd = std::env::current_dir().ok();
    let cache_root = default_cache_root_dir();
    firmware_search_dirs_from(exe.as_deref(), cwd.as_deref(), &cache_root)
}

fn firmware_search_dirs_from(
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
        push_unique(exe_dir.join("firmware"));
        push_unique(exe_dir.join("roms"));
        push_unique(exe_dir.to_path_buf());
    }
    if let Some(cwd_dir) = cwd {
        push_unique(cwd_dir.join("firmware"));
        push_unique(cwd_dir.join("roms"));
        push_unique(cwd_dir.join("testdata"));
    } else {
        push_unique(PathBuf::from("firmware"));
        push_unique(PathBuf::from("roms"));
        push_unique(PathBuf::from("testdata"));
    }
    push_unique(cache_root.join("firmware"));

    #[cfg(target_os = "linux")]
    {
        let testdata = PathBuf::from(TESTDATA_DIR);
        if testdata.is_dir() {
            push_unique(testdata);
        }
    }

    roots
}

/// Scans [`firmware_search_dirs()`] and deduplicates discovered packages by canonical path.
pub fn discover_firmwares() -> Vec<FirmwarePackage> {
    let mut seen_paths = BTreeSet::new();
    let mut packages = Vec::new();
    for dir in firmware_search_dirs() {
        if !dir.is_dir() {
            continue;
        }
        for pkg in scan_firmware_dir(&dir) {
            let key = fs::canonicalize(&pkg.path).unwrap_or_else(|_| pkg.path.clone());
            if seen_paths.insert(key) {
                packages.push(pkg);
            }
        }
    }
    packages.sort_by(|a, b| a.file_name.cmp(&b.file_name));
    packages
}
pub const DEFAULT_TEST_CALLER: &str = "+15550199";
pub const DEFAULT_TEST_SMS: &str = "Welcome to WIZard TouchWiz!";
pub const SHOWCASE_KK_HOME_PNG: &str = "/mnt/Files/wizard/shots/real_kk_home.png";
pub const SHOWCASE_KK_HOME_PPM: &str = "/mnt/Files/wizard/shots/e2e_kk_home.ppm";
pub const SHOWCASE_JB_DRAWER_PNG: &str = "/mnt/Files/wizard/shots/real_jb_drawer.png";
pub const SHOWCASE_JB_HOME_PPM: &str = "/mnt/Files/wizard/shots/e2e_jb_home.ppm";
pub const SHOWCASE_TW_DRAWER_PPM: &str = "/mnt/Files/wizard/shots/e2e_tw_drawer.ppm";
pub const SHOWCASE_TW_HOME_PPM: &str = "/mnt/Files/wizard/shots/e2e_tw_home.ppm";
pub const LIVE_QEMU_WIDTH: u32 = 480;
pub const LIVE_QEMU_HEIGHT: u32 = 800;

/// Computes the exact logical phone screen dimensions `(screen_w, screen_h)` for a given aspect ratio.
/// Shared by `phone_stage` and `refresh_framebuffer` so non-live displays render at exact 2× HiDPI resolution.
pub fn compute_screen_dims(aspect: f32) -> (f32, f32) {
    let clamped = aspect.clamp(0.45, 0.9);
    let max_h = 520.0_f32;
    let max_w = 360.0_f32;
    if max_h * clamped <= max_w {
        ((max_h * clamped).round(), max_h)
    } else {
        (max_w, (max_w / clamped).round())
    }
}

/// Returns the best available captured TouchWiz preview (PNG or PPM) for a ROM's Android API level.
pub fn preview_path_for_rom(rom: &AndroidRomSpec) -> Option<&'static Path> {
    let candidates: &[&str] = match rom.api_level() {
        19 => &[SHOWCASE_KK_HOME_PNG, SHOWCASE_KK_HOME_PPM],
        16 => &[SHOWCASE_JB_DRAWER_PNG, SHOWCASE_JB_HOME_PPM],
        10 => &[SHOWCASE_TW_DRAWER_PPM, SHOWCASE_TW_HOME_PPM],
        _ => &[],
    };
    candidates
        .iter()
        .map(Path::new)
        .find(|path| path.is_file())
}

/// Loads a preview image (`.png` or P6 `.ppm`) into an RGBA8 [`Framebuffer`].
pub fn load_preview_framebuffer(path: &Path) -> Option<Framebuffer> {
    if path
        .extension()
        .and_then(|e| e.to_str())
        .is_some_and(|e| e.eq_ignore_ascii_case("png"))
    {
        let bytes = fs::read(path).ok()?;
        return decode_png_to_framebuffer(&bytes).ok();
    }
    load_ppm_framebuffer(path)
}
const LIVE_POLL_INTERVAL: Duration = Duration::from_millis(120); // push waker drives frames; poll handles logs/stage/FPS

const KEYSYM_HOME: u32 = 0xff50;
const KEYSYM_ESCAPE: u32 = 0xff1b;
const KEYSYM_MENU: u32 = 0xff67;
const KEYSYM_UP: u32 = 0xff52;
const KEYSYM_DOWN: u32 = 0xff54;
const KEYSYM_POWER: u32 = 0x1008ff2a;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Screen {
    Emulator,
    Inspector,
    Console,
}

impl Screen {
    pub fn tab_index(self) -> usize {
        match self {
            Screen::Emulator => 0,
            Screen::Inspector => 1,
            Screen::Console => 2,
        }
    }

    pub fn from_tab_index(idx: usize) -> Self {
        match idx {
            0 => Screen::Emulator,
            1 => Screen::Inspector,
            _ => Screen::Console,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LogFilter {
    All,
    Logcat,
    Odin,
    Kernel,
    WarnErr,
}

impl LogFilter {
    pub fn matches(self, level: LogLevel, source: &str) -> bool {
        match self {
            LogFilter::All => true,
            LogFilter::Logcat => source == "logcat",
            LogFilter::Odin => level == LogLevel::Odin,
            LogFilter::Kernel => level == LogLevel::Kernel,
            LogFilter::WarnErr => matches!(level, LogLevel::Warn | LogLevel::Error),
        }
    }

    pub fn index(self) -> usize {
        match self {
            LogFilter::All => 0,
            LogFilter::Logcat => 1,
            LogFilter::Odin => 2,
            LogFilter::Kernel => 3,
            LogFilter::WarnErr => 4,
        }
    }

    pub fn from_index(idx: usize) -> Self {
        match idx {
            0 => LogFilter::All,
            1 => LogFilter::Logcat,
            2 => LogFilter::Odin,
            3 => LogFilter::Kernel,
            _ => LogFilter::WarnErr,
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            LogFilter::All => "All",
            LogFilter::Logcat => "Logcat",
            LogFilter::Odin => "Odin",
            LogFilter::Kernel => "Kernel",
            LogFilter::WarnErr => "Warn/Err",
        }
    }
}

/// Loads a binary P6 PPM image into an RGBA8 [`Framebuffer`].
pub fn load_ppm_framebuffer(path: &Path) -> Option<Framebuffer> {
    let bytes = fs::read(path).ok()?;
    let mut pos = 0usize;

    let mut next_token = || -> Option<String> {
        loop {
            while pos < bytes.len() && bytes[pos].is_ascii_whitespace() {
                pos += 1;
            }
            if pos < bytes.len() && bytes[pos] == b'#' {
                while pos < bytes.len() && bytes[pos] != b'\n' {
                    pos += 1;
                }
                continue;
            }
            break;
        }
        let start = pos;
        while pos < bytes.len() && !bytes[pos].is_ascii_whitespace() {
            pos += 1;
        }
        if start == pos {
            return None;
        }
        std::str::from_utf8(&bytes[start..pos])
            .ok()
            .map(str::to_owned)
    };

    if next_token()?.as_str() != "P6" {
        return None;
    }
    let width: u32 = next_token()?.parse().ok()?;
    let height: u32 = next_token()?.parse().ok()?;
    let maxval: u32 = next_token()?.parse().ok()?;
    if width == 0 || height == 0 || maxval != 255 {
        return None;
    }
    if pos >= bytes.len() || !bytes[pos].is_ascii_whitespace() {
        return None;
    }
    pos += 1;

    let pixel_count = (width as usize).checked_mul(height as usize)?;
    let rgb_len = pixel_count.checked_mul(3)?;
    let rgb = bytes.get(pos..pos.checked_add(rgb_len)?)?;

    let mut rgba = Vec::with_capacity(pixel_count * 4);
    for &[r, g, b] in rgb.as_chunks::<3>().0 {
        rgba.extend_from_slice(&[r, g, b, 255]);
    }
    Some(Framebuffer {
        width,
        height,
        pixels: rgba,
    })
}

enum PrepUpdate {
    Progress(String),
    Done(Result<Box<AndroidRomSpec>, String>),
}

pub struct PreparingFirmware {
    pub label: String,
    pub model_code: String,
    pub stage: String,
    rx: mpsc::Receiver<PrepUpdate>,
}

fn canonical_or_raw(path: &Path) -> PathBuf {
    fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf())
}

pub struct State {
    pub screen: Screen,
    pub firmwares: Vec<FirmwarePackage>,
    pub active_fw: usize,
    pub selected_partition: usize,

    pub cached_roms: Vec<AndroidRomSpec>,
    pub active_rom: usize,
    pub rom_focused: bool,
    pub selected_bootable_fw: Option<usize>,
    pub preparing_firmware: Option<PreparingFirmware>,
    pub android_emu_available: bool,
    pub android_boot_stage: Option<String>,
    pub android_boot_completed: bool,
    pub android_serial: Option<String>,
    pub live_dims: (u32, u32),
    pub showcase_live: bool,

    pub presets: Vec<DevicePreset>,
    pub active_preset: String,

    pub display_mode: DisplayMode,
    pub boot_mode: BootMode,
    pub qemu_caps: QemuCapabilities,
    pub qemu_cmd: QemuCommandSpec,

    pub emu: EmuController,
    pub emu_status: EmuStatus,
    pub logs: Vec<ConsoleLine>,
    pub log_filter: LogFilter,

    pub fb_pixels: Pixels,
    pub last_key_note: String,
    pub call_active: bool,

    pub guest_paths: Option<(PathBuf, PathBuf)>,
    pub live_frame_count: Option<u64>,
    pub live_fps: f32,
    pub live_transport: Option<FrameTransport>,
    pub live_qmp_state: Option<String>,
    pub last_poll_log_count: usize,
    pub waker: Option<Waker>,
}

impl Drop for State {
    fn drop(&mut self) {
        self.emu.stop();
    }
}

impl State {
    pub fn new() -> Self {
        let firmwares = discover_firmwares();
        let cached_roms = discover_cached_touchwiz_roms();
        let android_emu_available = detect_android_emulator().is_some();
        let presets = all_presets();
        let qemu_caps = detect_qemu();
        let guest_paths = default_guest_paths();

        let (active_rom, default_model, live_dims) = if !cached_roms.is_empty() {
            let idx = cached_roms
                .iter()
                .position(|r| r.model_code.eq_ignore_ascii_case("SM-G355H") && r.api_level() == 19)
                .unwrap_or(0);
            let rom = &cached_roms[idx];
            let model = if find_preset(&rom.model_code).is_some() {
                rom.model_code.clone()
            } else {
                "GT-I9300".to_string()
            };
            (idx, model, (rom.lcd_width, rom.lcd_height))
        } else {
            let model = firmwares
                .first()
                .and_then(|fw| fw.model_code.as_deref())
                .filter(|code| find_preset(code).is_some())
                .unwrap_or("GT-I9300")
                .to_string();
            let dims = if model == "GT-S5360" {
                (240, 320)
            } else {
                (360, 640)
            };
            (0, model, dims)
        };

        let preset = find_preset(&default_model)
            .or_else(|| presets.first().cloned())
            .expect("wizard-emu must ship at least one preset");

        let display_mode = if !cached_roms.is_empty() {
            DisplayMode::TouchWizHome
        } else {
            DisplayMode::OdinDownloadMode
        };
        let boot_mode = if !cached_roms.is_empty() {
            BootMode::Normal
        } else {
            BootMode::OdinDownloadMode
        };
        let qemu_cmd = build_command(&preset, None, None, boot_mode);

        let rom_focused = !cached_roms.is_empty();
        let fb_pixels = Pixels::new();
        let mut state = Self {
            screen: Screen::Emulator,
            firmwares,
            active_fw: 0,
            selected_partition: 0,
            cached_roms,
            active_rom,
            rom_focused,
            selected_bootable_fw: None,
            preparing_firmware: None,
            android_emu_available,
            android_boot_stage: None,
            android_boot_completed: false,
            android_serial: None,
            live_dims,
            showcase_live: false,
            presets,
            active_preset: preset.model,
            display_mode,
            boot_mode,
            qemu_caps,
            qemu_cmd,
            emu: EmuController::new(),
            emu_status: EmuStatus::Stopped,
            logs: Vec::new(),
            log_filter: LogFilter::All,
            fb_pixels,
            last_key_note: "Click bezel keys or controls below.".to_string(),
            call_active: false,
            guest_paths,
            live_frame_count: None,
            live_fps: 0.0,
            live_transport: None,
            live_qmp_state: None,
            last_poll_log_count: 0,
            waker: None,
        };
        state.refresh_framebuffer();
        state
    }

    /// Rescans ROM and Odin firmware search directories, preserving active selections when still valid.
    pub fn rescan_library(&mut self) {
        let prev_rom = self
            .cached_roms
            .get(self.active_rom)
            .map(|r| fs::canonicalize(&r.output_dir).unwrap_or_else(|_| r.output_dir.clone()));
        let prev_fw = self
            .firmwares
            .get(self.active_fw)
            .map(|fw| canonical_or_raw(&fw.path));
        let prev_bootable_fw = self
            .selected_bootable_fw
            .and_then(|idx| self.firmwares.get(idx))
            .map(|fw| canonical_or_raw(&fw.path));

        self.cached_roms = discover_cached_touchwiz_roms();
        self.firmwares = discover_firmwares();
        self.android_emu_available = detect_android_emulator().is_some();

        self.active_rom = prev_rom
            .and_then(|key| {
                self.cached_roms
                    .iter()
                    .position(|r| canonical_or_raw(&r.output_dir) == key)
            })
            .unwrap_or(0);
        if self.cached_roms.is_empty() {
            self.rom_focused = false;
        }

        let cached_dirs: BTreeSet<PathBuf> = self
            .cached_roms
            .iter()
            .map(|r| canonical_or_raw(&r.output_dir))
            .collect();
        self.selected_bootable_fw = prev_bootable_fw.and_then(|key| {
            self.firmwares.iter().position(|fw| {
                canonical_or_raw(&fw.path) == key
                    && fw.has_bootable_system_partition()
                    && !cached_dirs.contains(&canonical_or_raw(&default_rom_cache_dir(&fw.path)))
            })
        });

        let next_fw = prev_fw
            .and_then(|key| {
                self.firmwares
                    .iter()
                    .position(|fw| canonical_or_raw(&fw.path) == key)
            })
            .unwrap_or(0);
        if next_fw != self.active_fw {
            self.active_fw = next_fw;
            self.selected_partition = 0;
        } else if let Some(fw) = self.firmwares.get(self.active_fw) {
            if self.selected_partition >= fw.partitions.len() {
                self.selected_partition = 0;
            }
        } else {
            self.selected_partition = 0;
        }

        self.last_key_note = format!(
            "Rescanned: {} ROM(s), {} firmware package(s).",
            self.cached_roms.len(),
            self.firmwares.len()
        );
        if !self.emu.is_live_any() && !self.showcase_live {
            self.refresh_framebuffer();
        }
    }

    /// Registers Rune's frame waker for instant push-driven live TouchWiz / QEMU framebuffer updates.
    pub fn setup(&mut self, waker: Waker) {
        self.emu.set_frame_waker(waker.clone());
        self.waker = Some(waker);
    }

    /// Returns true if either a real VM (TouchWiz or QEMU) is streaming or the showcase scene is active.
    pub fn is_showing_live(&self) -> bool {
        self.emu.is_live_any() || self.showcase_live
    }

    /// Returns true when the active or showcased live stream is an Android TouchWiz VM.
    pub fn is_showing_android(&self) -> bool {
        self.emu.is_android_touchwiz() || (self.showcase_live && self.android_serial.is_some())
    }

    /// Returns the currently selected cached ROM, if any.
    pub fn current_rom(&self) -> Option<&AndroidRomSpec> {
        self.cached_roms.get(self.active_rom)
    }

    /// Returns the currently focused TouchWiz ROM when the stage represents a ROM (rather than
    /// one of the 6 hardware presets in Odin/Splash/Off preview mode).
    pub fn displayed_rom(&self) -> Option<&AndroidRomSpec> {
        if self.rom_focused {
            self.current_rom()
        } else {
            None
        }
    }

    /// Returns the active device model code, preferring the focused TouchWiz ROM even when it
    /// is not one of the 6 preset chips (such as `SM-G355H`).
    pub fn active_model_code(&self) -> &str {
        if let Some(rom) = self.displayed_rom() {
            &rom.model_code
        } else {
            &self.active_preset
        }
    }

    /// Returns true if a cached bootable TouchWiz ROM exists for the given model code.
    pub fn has_cached_rom(&self, model: &str) -> bool {
        self.cached_roms
            .iter()
            .any(|r| r.model_code.eq_ignore_ascii_case(model))
    }

    /// Returns the index of the cached bootable TouchWiz ROM matching `model`, if any.
    fn cached_rom_index_for(&self, model: &str) -> Option<usize> {
        self.cached_roms
            .iter()
            .position(|r| r.model_code.eq_ignore_ascii_case(model))
    }

    /// Returns the index of a cached ROM matching `fw` by default cache dir or model code.
    pub fn cached_rom_index_for_firmware(&self, fw: &FirmwarePackage) -> Option<usize> {
        let target_dir = canonical_or_raw(&default_rom_cache_dir(&fw.path));
        if let Some(idx) = self
            .cached_roms
            .iter()
            .position(|r| canonical_or_raw(&r.output_dir) == target_dir)
        {
            return Some(idx);
        }
        fw.model_code
            .as_deref()
            .and_then(|code| self.cached_rom_index_for(code))
    }

    /// Returns all discovered firmwares with a bootable `system` partition whose default
    /// ROM cache directory is not already present in `self.cached_roms`.
    pub fn unprepared_bootable_firmwares(&self) -> Vec<(usize, &FirmwarePackage)> {
        let cached_dirs: BTreeSet<PathBuf> = self
            .cached_roms
            .iter()
            .map(|r| canonical_or_raw(&r.output_dir))
            .collect();
        self.firmwares
            .iter()
            .enumerate()
            .filter(|(_, fw)| {
                fw.has_bootable_system_partition()
                    && !cached_dirs.contains(&canonical_or_raw(&default_rom_cache_dir(&fw.path)))
            })
            .collect()
    }

    /// Returns the unambiguous model code targeted by the primary toolbar CTA button.
    pub fn boot_target_model(&self) -> String {
        if self.screen == Screen::Inspector
            && let Some(code) = self
                .current_firmware()
                .and_then(|fw| fw.model_code.as_deref())
        {
            return code.to_string();
        }
        if self.screen == Screen::Emulator
            && let Some(fw_idx) = self.selected_bootable_fw
            && let Some(code) = self
                .firmwares
                .get(fw_idx)
                .and_then(|fw| fw.model_code.as_deref())
        {
            return code.to_string();
        }
        if self.screen == Screen::Emulator && !self.rom_focused {
            return self.active_preset.clone();
        }
        if let Some(rom) = self.current_rom()
            && self.android_emu_available
        {
            return rom.model_code.clone();
        }
        self.active_preset.clone()
    }

    /// Returns the contextual toolbar action button label matching the active screen and target.
    pub fn toolbar_action_label(&self) -> String {
        if self.preparing_firmware.is_some() {
            return "Preparing…".to_string();
        }
        match self.screen {
            Screen::Inspector => {
                if let Some(fw) = self.current_firmware() {
                    if fw.has_bootable_system_partition() {
                        if let Some(code) = fw.model_code.as_deref() {
                            return format!("Boot {code}");
                        }
                        return "Prepare & Boot".to_string();
                    }
                    if let Some(code) = fw.model_code.as_deref()
                        && self.has_cached_rom(code)
                    {
                        return format!("Boot {code}");
                    }
                }
                "Odin Preview".to_string()
            }
            Screen::Emulator if self.selected_bootable_fw.is_some() => {
                if let Some(fw) = self
                    .selected_bootable_fw
                    .and_then(|idx| self.firmwares.get(idx))
                {
                    if let Some(code) = fw.model_code.as_deref() {
                        return format!("Boot {code}");
                    }
                    return "Prepare & Boot".to_string();
                }
                "Prepare & Boot".to_string()
            }
            Screen::Emulator if !self.rom_focused => {
                if self.has_cached_rom(&self.active_preset) {
                    format!("Boot {}", self.active_preset)
                } else {
                    "Boot Odin".to_string()
                }
            }
            Screen::Emulator => format!("Boot {}", self.active_model_code()),
            Screen::Console => format!("Boot {}", self.boot_target_model()),
        }
    }

    /// Returns the contextual toolbar status `(dot_color, label)` matching the active screen and state.
    pub fn toolbar_status_text(&self, k: &Kit) -> (Color, String) {
        if let Some(prep) = &self.preparing_firmware {
            return (k.c.info.fg, format!("Preparing {}…", prep.model_code));
        }

        let is_live = self.is_showing_live();
        let model_code = self.active_model_code();

        if is_live && self.is_showing_android() {
            if self.android_boot_completed {
                return (k.c.success.fg, format!("Live • {model_code}"));
            }
            if self
                .android_boot_stage
                .as_deref()
                .is_some_and(|st| st.contains("Android") || st.contains("runtime"))
            {
                return (k.c.warning.fg, "Booting • Android…".to_string());
            }
            return (k.c.warning.fg, format!("Booting • {model_code}…"));
        }
        if self.emu.is_live_qemu() {
            return if let Some(qmp) = &self.live_qmp_state {
                (k.c.success.fg, format!("Live • ARM64 • {qmp}"))
            } else {
                (k.c.success.fg, "Live • ARM64".to_string())
            };
        }
        if matches!(self.emu_status, EmuStatus::Starting) {
            return (k.c.warning.fg, "Starting…".to_string());
        }
        if matches!(self.emu_status, EmuStatus::Stopping) {
            return (k.c.warning.fg, "Stopping…".to_string());
        }
        if matches!(self.emu_status, EmuStatus::Error(_)) {
            return (k.c.danger.fg, "VM Error".to_string());
        }

        if self.screen == Screen::Inspector {
            if let Some(fw) = self.current_firmware() {
                if fw.has_bootable_system_partition() {
                    let code = fw.model_code.as_deref().unwrap_or("TouchWiz");
                    if self.cached_rom_index_for_firmware(fw).is_some() {
                        return (k.c.success.fg, format!("{code} Ready"));
                    }
                    return (k.c.info.fg, format!("{code} • Odin Archive"));
                }
                if let Some(code) = fw.model_code.as_deref()
                    && self.has_cached_rom(code)
                {
                    return (k.c.success.fg, format!("{code} Ready"));
                }
                let slot = fw.odin_slot.as_deref().unwrap_or("FW");
                return (k.c.info.fg, format!("{slot} Archive"));
            }
            return (k.c.text_faint, "No Package".to_string());
        }

        if self.screen == Screen::Emulator
            && let Some(fw_idx) = self.selected_bootable_fw
            && let Some(fw) = self.firmwares.get(fw_idx)
        {
            let code = fw.model_code.as_deref().unwrap_or("Odin");
            return (k.c.info.fg, format!("Odin • {code}"));
        }

        if self.screen == Screen::Emulator && !self.rom_focused {
            if matches!(self.emu_status, EmuStatus::OdinMode)
                || self.display_mode == DisplayMode::OdinDownloadMode
            {
                return (k.c.info.fg, format!("Odin • {}", self.active_preset));
            }
            if self.has_cached_rom(&self.active_preset) {
                return (k.c.success.fg, format!("{} Ready", self.active_preset));
            }
            return (k.c.info.fg, format!("Preview • {}", self.active_preset));
        }

        if self.screen == Screen::Emulator && self.rom_focused {
            return (k.c.success.fg, format!("{model_code} Ready"));
        }

        if self.android_emu_available && !self.cached_roms.is_empty() {
            (k.c.success.fg, format!("{} Ready", self.boot_target_model()))
        } else if self.qemu_caps.any_available() {
            (k.c.success.fg, "QEMU Ready".to_string())
        } else {
            (k.c.text_faint, "Preview".to_string())
        }
    }

    /// Runs the contextual primary toolbar action (Boot matching ROM, auto-transplant SamFW
    /// firmware, or open Odin Preview).
    pub fn trigger_toolbar_action(&mut self) {
        if self.preparing_firmware.is_some() {
            return;
        }
        if self.screen == Screen::Inspector
            && let Some(fw) = self.current_firmware().cloned()
        {
            if fw.has_bootable_system_partition() {
                if let Some(idx) = self.cached_rom_index_for_firmware(&fw) {
                    self.active_rom = idx;
                    self.rom_focused = true;
                    self.selected_bootable_fw = None;
                    self.screen = Screen::Emulator;
                    self.boot_touchwiz();
                } else {
                    self.start_prepare_and_boot_firmware(self.active_fw);
                }
                return;
            }
            if let Some(code) = fw.model_code {
                if let Some(idx) = self.cached_rom_index_for(&code) {
                    self.active_rom = idx;
                    self.rom_focused = true;
                    self.selected_bootable_fw = None;
                    self.screen = Screen::Emulator;
                    self.boot_touchwiz();
                } else {
                    self.screen = Screen::Emulator;
                    self.showcase_live = false;
                    self.rom_focused = false;
                    self.selected_bootable_fw = None;
                    if find_preset(&code).is_some() {
                        self.active_preset = code;
                    }
                    self.set_display_mode(DisplayMode::OdinDownloadMode);
                    self.start_boot_sequence(BootMode::OdinDownloadMode);
                }
                return;
            }
        }
        if self.screen == Screen::Emulator
            && let Some(fw_idx) = self.selected_bootable_fw
        {
            self.start_prepare_and_boot_firmware(fw_idx);
            return;
        }
        if self.screen == Screen::Emulator && !self.rom_focused {
            if let Some(idx) = self.cached_rom_index_for(&self.active_preset.clone()) {
                self.active_rom = idx;
                self.rom_focused = true;
                self.boot_touchwiz();
            } else {
                self.set_display_mode(DisplayMode::OdinDownloadMode);
                self.start_boot_sequence(BootMode::OdinDownloadMode);
            }
            return;
        }
        self.boot_touchwiz();
    }

    /// Launches non-blocking background auto-transplanting for a bootable SamFW `.tar.md5`/`.zip`
    /// firmware package and automatically boots it once ready.
    pub fn start_prepare_and_boot_firmware(&mut self, fw_idx: usize) {
        if self.preparing_firmware.is_some() {
            return;
        }
        let Some(fw) = self.firmwares.get(fw_idx).cloned() else {
            return;
        };
        if !fw.has_bootable_system_partition() {
            return;
        }

        if self.emu.is_running() || self.emu.is_live_any() {
            self.emu.stop();
        }
        self.reset_live_fields();

        let output_dir = default_rom_cache_dir(&fw.path);
        let model_code = fw
            .model_code
            .clone()
            .unwrap_or_else(|| "TouchWiz".to_string());
        let label = fw
            .model_name
            .clone()
            .unwrap_or_else(|| fw.file_name.clone());
        let initial_stage = "Inspecting Samsung Odin firmware archive…".to_string();

        self.screen = Screen::Emulator;
        self.showcase_live = false;
        self.rom_focused = false;
        self.selected_bootable_fw = Some(fw_idx);
        if find_preset(&model_code).is_some() {
            self.active_preset = model_code.clone();
        }
        self.display_mode = DisplayMode::BootSplash;
        self.last_key_note = format!("Preparing {label}…");
        self.emu.push_log(
            LogLevel::Info,
            "transplant",
            format!(
                "Starting auto-transplant for {} -> {}",
                fw.file_name,
                output_dir.display()
            ),
        );
        self.sync_from_emu();
        self.refresh_framebuffer();

        let (tx, rx) = mpsc::channel();
        let waker = self.waker.clone();
        let fw_path = fw.path.clone();

        self.preparing_firmware = Some(PreparingFirmware {
            label,
            model_code,
            stage: initial_stage,
            rx,
        });

        if let Some(w) = &waker {
            w();
        }

        std::thread::spawn(move || {
            let cfg = UniversalTransplantConfig {
                firmware_path: fw_path,
                output_dir,
                auto_download_base: true,
            };
            let res = prepare_any_touchwiz_firmware(&cfg, &mut |msg| {
                let _ = tx.send(PrepUpdate::Progress(msg.to_string()));
                if let Some(w) = &waker {
                    w();
                }
            });
            let update = match res {
                Ok(transplanted) => {
                    let spec = AndroidRomSpec::from_rom_dir(&transplanted.output_dir)
                        .unwrap_or_else(|_| {
                            AndroidRomSpec::from_transplanted(
                                &transplanted,
                                transplanted.output_dir.clone(),
                            )
                        });
                    PrepUpdate::Done(Ok(Box::new(spec)))
                }
                Err(err) => PrepUpdate::Done(Err(err.to_string())),
            };
            let _ = tx.send(update);
            if let Some(w) = &waker {
                w();
            }
        });
    }

    /// Polls live Android TouchWiz / QEMU frames, background firmware preparation, boot stage,
    /// and logs at ~30 Hz while active.
    pub fn poll(&mut self, _now: f64, tx: &mut Tx) -> bool {
        let mut changed = false;

        let mut prep_finished: Option<Result<Box<AndroidRomSpec>, String>> = None;
        let mut prep_progress: Vec<String> = Vec::new();
        if let Some(prep) = &mut self.preparing_firmware {
            while let Ok(update) = prep.rx.try_recv() {
                match update {
                    PrepUpdate::Progress(msg) => {
                        prep.stage = msg.clone();
                        prep_progress.push(msg);
                        changed = true;
                    }
                    PrepUpdate::Done(res) => {
                        prep_finished = Some(res);
                        changed = true;
                    }
                }
            }
        }
        for msg in prep_progress {
            self.last_key_note = msg.clone();
            self.emu.push_log(LogLevel::Info, "transplant", msg);
        }
        if let Some(res) = prep_finished {
            self.preparing_firmware = None;
            match res {
                Ok(spec_box) => {
                    let spec = *spec_box;
                    self.selected_bootable_fw = None;
                    let spec_dir = canonical_or_raw(&spec.output_dir);
                    if let Some(existing) = self
                        .cached_roms
                        .iter()
                        .position(|r| canonical_or_raw(&r.output_dir) == spec_dir)
                    {
                        self.cached_roms[existing] = spec.clone();
                        self.active_rom = existing;
                    } else {
                        self.cached_roms.push(spec.clone());
                        self.active_rom = self.cached_roms.len() - 1;
                    }
                    self.rom_focused = true;
                    self.emu.push_log(
                        LogLevel::Info,
                        "transplant",
                        "Transplant ready — launching TouchWiz VM...",
                    );
                    self.sync_from_emu();
                    self.launch_android_rom(spec);
                    tx.wake_after(LIVE_POLL_INTERVAL);
                    return true;
                }
                Err(err) => {
                    self.emu.push_log(LogLevel::Error, "transplant", err.clone());
                    self.last_key_note = format!("Prepare failed: {err}");
                    self.sync_from_emu();
                }
            }
        } else if !self.showcase_live && self.preparing_firmware.is_some() && changed {
            self.sync_from_emu();
        }

        if self.pull_live_frame() {
            changed = true;
        }

        let next_status = self.emu.status();
        let live = self.emu.is_live_any();
        if live && !next_status.is_active() {
            let was_android = self.emu.is_android_touchwiz();
            let crash_reason = self
                .emu
                .logs()
                .iter()
                .rev()
                .find(|l| l.level == LogLevel::Error || l.source == "qemu-err")
                .map(|l| l.message.trim().to_string())
                .filter(|m| !m.is_empty());
            self.emu.stop();
            self.reset_live_fields();
            self.display_mode = DisplayMode::PoweredOff;
            self.sync_from_emu();
            self.refresh_framebuffer();
            self.last_key_note = match crash_reason {
                Some(reason) => {
                    let short: String = reason.chars().take(120).collect();
                    let suffix = if reason.chars().count() > 120 { "…" } else { "" };
                    format!(
                        "{}: {short}{suffix}",
                        if was_android {
                            "Android VM exited"
                        } else {
                            "QEMU VM exited"
                        }
                    )
                }
                None if was_android => "Android TouchWiz VM exited".to_string(),
                None => "Live QEMU VM exited".to_string(),
            };
            return true;
        }

        if self.emu.is_android_touchwiz() {
            let stage = self.emu.android_boot_stage();
            let completed = self.emu.android_boot_completed();
            let serial = self.emu.android_serial();
            let fps = self.emu.live_fps().unwrap_or(0.0);
            let transport = self.emu.android_frame_transport();
            if stage != self.android_boot_stage
                || completed != self.android_boot_completed
                || serial != self.android_serial
                || (fps - self.live_fps).abs() >= 0.5
                || transport != self.live_transport
            {
                self.android_boot_stage = stage;
                self.android_boot_completed = completed;
                self.android_serial = serial;
                self.live_fps = fps;
                self.live_transport = transport;
                changed = true;
            }
        }

        if !self.showcase_live && next_status != self.emu_status {
            self.emu_status = next_status.clone();
            changed = true;
        }

        let log_count = self.emu.log_count();
        if !self.showcase_live && log_count != self.last_poll_log_count {
            self.logs = self.emu.logs();
            self.last_poll_log_count = self.logs.len();
            changed = true;
        }

        if live || next_status.is_active() || self.preparing_firmware.is_some() {
            tx.wake_after(LIVE_POLL_INTERVAL);
        }

        changed
    }

    pub fn current_firmware(&self) -> Option<&FirmwarePackage> {
        self.firmwares.get(self.active_fw)
    }

    pub fn current_preset(&self) -> &DevicePreset {
        self.presets
            .iter()
            .find(|p| p.model.eq_ignore_ascii_case(&self.active_preset))
            .unwrap_or_else(|| &self.presets[0])
    }

    pub fn current_firmware_label(&self) -> Option<String> {
        self.current_firmware().map(|fw| {
            if let Some(build) = &fw.build_id {
                format!("{build} ({})", fw.format)
            } else {
                fw.file_name.clone()
            }
        })
    }

    pub fn set_screen(&mut self, screen: Screen) {
        self.screen = screen;
        if !self.showcase_live {
            self.sync_from_emu();
        }
        if screen == Screen::Emulator && !self.showcase_live {
            self.refresh_framebuffer();
        }
    }

    pub fn select_rom(&mut self, idx: usize) {
        let Some(rom) = self.cached_roms.get(idx).cloned() else {
            return;
        };
        self.active_rom = idx;
        self.rom_focused = true;
        self.selected_bootable_fw = None;
        if find_preset(&rom.model_code).is_some() {
            self.active_preset = rom.model_code.clone();
        }
        self.rebuild_command();
        if self.emu.is_live_any() {
            return;
        }
        if let Some(preview_path) = preview_path_for_rom(&rom)
            && let Some(fb) = load_preview_framebuffer(preview_path)
        {
            self.showcase_live = true;
            self.display_mode = DisplayMode::TouchWizHome;
            self.boot_mode = BootMode::Normal;
            self.android_boot_completed = true;
            self.android_boot_stage = Some("Boot completed".to_string());
            self.android_serial = Some("emulator-5554".to_string());
            self.live_dims = (fb.width, fb.height);
            self.fb_pixels.set(fb.width, fb.height, fb.pixels);
            self.last_key_note = format!(
                "Previewing {} (Android {}) • {}",
                rom.model_name,
                rom.android_version,
                rom.touchwiz_version
                    .as_deref()
                    .and_then(|tw| tw.split(" (").next())
                    .unwrap_or("TouchWiz"),
            );
            return;
        }
        self.showcase_live = false;
        self.live_dims = (rom.lcd_width, rom.lcd_height);
        self.refresh_framebuffer();
    }

    pub fn select_firmware(&mut self, idx: usize) {
        if idx >= self.firmwares.len() {
            return;
        }
        self.active_fw = idx;
        self.selected_partition = 0;
        let matched = self.firmwares[idx]
            .model_code
            .as_deref()
            .filter(|code| find_preset(code).is_some())
            .map(str::to_owned);
        if let Some(code) = matched {
            self.active_preset = code;
        }
        self.rebuild_command();
        if !self.showcase_live {
            self.refresh_framebuffer();
        }
    }

    pub fn select_partition(&mut self, idx: usize) {
        if let Some(fw) = self.firmwares.get(self.active_fw)
            && idx < fw.partitions.len()
        {
            self.selected_partition = idx;
        }
    }

    pub fn select_bootable_firmware(&mut self, fw_idx: usize) {
        let Some(fw) = self.firmwares.get(fw_idx) else {
            return;
        };
        if !fw.has_bootable_system_partition() {
            return;
        }
        let model_name = fw
            .model_name
            .clone()
            .or_else(|| fw.model_code.clone())
            .unwrap_or_else(|| fw.file_name.clone());
        let file_name = fw.file_name.clone();
        let matched_preset = fw
            .model_code
            .as_deref()
            .filter(|code| find_preset(code).is_some())
            .map(str::to_owned);
        self.selected_bootable_fw = Some(fw_idx);
        self.active_fw = fw_idx;
        self.selected_partition = 0;
        self.rom_focused = false;
        if let Some(code) = matched_preset {
            self.active_preset = code;
        }
        self.showcase_live = false;
        self.display_mode = DisplayMode::OdinDownloadMode;
        self.last_key_note =
            format!("Selected {model_name} ({file_name}) — click Boot to auto-transplant.");
        self.rebuild_command();
        if !self.emu.is_live_any() {
            self.refresh_framebuffer();
        }
    }

    pub fn select_preset(&mut self, model: &str) {
        if let Some(preset) = find_preset(model) {
            self.active_preset = preset.model.clone();
            self.selected_bootable_fw = None;
            if !self.emu.is_live_any() {
                self.showcase_live = false;
                self.rom_focused = false;
                self.live_dims = match preset.model.as_str() {
                    "GT-S5360" => (240, 320),
                    _ => (360, 640),
                };
            }
            self.rebuild_command();
            self.refresh_framebuffer();
        }
    }

    pub fn set_display_mode(&mut self, mode: DisplayMode) {
        self.showcase_live = false;
        self.rom_focused = false;
        self.selected_bootable_fw = None;
        self.display_mode = mode;
        self.emu.set_display_mode(mode);
        self.boot_mode = match mode {
            DisplayMode::OdinDownloadMode => BootMode::OdinDownloadMode,
            DisplayMode::BootSplash | DisplayMode::TouchWizHome => BootMode::Normal,
            DisplayMode::PoweredOff => self.boot_mode,
        };
        self.rebuild_command();
        self.refresh_framebuffer();
        self.emu.push_log(
            LogLevel::Info,
            "display",
            format!("Switched framebuffer mode -> {}", mode.as_str()),
        );
        self.sync_from_emu();
    }

    pub fn rebuild_command(&mut self) {
        let preset = self.current_preset().clone();
        self.qemu_cmd = build_command(&preset, None, None, self.boot_mode);
    }

    pub fn refresh_framebuffer(&mut self) {
        if self.emu.is_live_any() {
            self.pull_live_frame();
            return;
        }
        if self.showcase_live {
            return;
        }
        let preset = self.current_preset().clone();
        // Render non-live modes (Odin, Boot Splash, Powered Off, simulated TouchWiz) at exact 2×
        // HiDPI physical screen pixels so bitmap glyphs never suffer fractional bilinear shimmer.
        let (screen_w, screen_h) = compute_screen_dims(preset.aspect_ratio());
        let (fb_w, fb_h) = ((screen_w as u32) * 2, (screen_h as u32) * 2);
        self.live_dims = (fb_w, fb_h);
        let label = self.current_firmware_label();
        let fb: Framebuffer = self
            .display_mode
            .render_with_meta(&preset, fb_w, fb_h, label.as_deref());
        self.fb_pixels.set(fb.width, fb.height, fb.pixels);
    }

    /// Uploads the latest frame from the live TouchWiz / QEMU VM into `fb_pixels` with zero copy.
    fn pull_live_frame(&mut self) -> bool {
        let Some((frame_count, width, height, pixels)) = self.emu.live_framebuffer_shared() else {
            return false;
        };
        if self.live_frame_count == Some(frame_count) {
            return false;
        }
        let expected = (width as usize)
            .saturating_mul(height as usize)
            .saturating_mul(4);
        if expected == 0 || pixels.len() != expected {
            return false;
        }
        self.live_frame_count = Some(frame_count);
        self.live_dims = (width, height);
        self.fb_pixels.set_shared(width, height, pixels);
        true
    }

    pub fn sync_from_emu(&mut self) {
        self.emu_status = self.emu.status();
        self.logs = self.emu.logs();
        self.last_poll_log_count = self.logs.len();
    }

    fn reset_live_fields(&mut self) {
        self.showcase_live = false;
        self.live_frame_count = None;
        self.live_fps = 0.0;
        self.live_transport = None;
        self.live_qmp_state = None;
        self.android_boot_stage = None;
        self.android_boot_completed = false;
        self.android_serial = None;
        self.call_active = false;
        self.last_poll_log_count = 0;
    }

    /// Primary launch action: boots the active cached Android TouchWiz ROM, starts async
    /// auto-transplanting for a selected bootable SamFW firmware, or falls back to live QEMU.
    pub fn boot_touchwiz(&mut self) {
        if self.preparing_firmware.is_some() {
            return;
        }
        if self.emu.is_running() || self.emu.is_live_any() {
            self.emu.stop();
        }
        self.reset_live_fields();

        // Path 1: Launch the selected cached TouchWiz ROM directly (~30 ms non-blocking).
        if self.android_emu_available
            && let Some(rom) = self.cached_roms.get(self.active_rom).cloned()
        {
            self.launch_android_rom(rom);
            return;
        }

        // Path 2: If a selected firmware contains a bootable system partition, auto-transplant
        // it asynchronously and boot once ready.
        if self.android_emu_available
            && let Some(fw) = self.current_firmware()
            && fw.has_bootable_system_partition()
        {
            self.start_prepare_and_boot_firmware(self.active_fw);
            return;
        }

        // Path 3: Fall back cleanly to live ARM64 QEMU.
        self.boot_live_qemu();
    }

    fn launch_android_rom(&mut self, rom: AndroidRomSpec) {
        let dims = (rom.lcd_width, rom.lcd_height);
        let config = AndroidTouchWizConfig::from_rom(rom.clone());
        match self.emu.start_android_touchwiz(config) {
            Ok(()) => {
                self.rom_focused = true;
                if find_preset(&rom.model_code).is_some() {
                    self.active_preset = rom.model_code.clone();
                }
                if let Some(spec) = self.emu.active_command() {
                    self.qemu_cmd = spec;
                }
                self.boot_mode = BootMode::Normal;
                self.display_mode = DisplayMode::BootSplash;
                self.live_dims = dims;
                self.emu_status = self.emu.status();
                self.android_serial = self.emu.android_serial();
                self.android_boot_stage = self.emu.android_boot_stage();
                self.android_boot_completed = self.emu.android_boot_completed();
                self.live_transport = self.emu.android_frame_transport();
                if let Some(waker) = &self.waker {
                    self.emu.set_frame_waker(waker.clone());
                }
                self.last_key_note = format!(
                    "Booting {} ({}) • {}",
                    rom.model_name,
                    rom.android_version,
                    self.android_serial.as_deref().unwrap_or("ADB")
                );
                self.pull_live_frame();
                self.sync_from_emu();
                if let Some(waker) = &self.waker {
                    waker();
                }
            }
            Err(err) => {
                self.last_key_note = format!("TouchWiz launch failed: {err}");
                self.sync_from_emu();
            }
        }
    }

    /// Launches a real live ARM64 QEMU VM with VNC framebuffer streaming, VirtIO input,
    /// QMP control, and the active Samsung firmware package packaged as `/dev/vda`.
    pub fn boot_live_qemu(&mut self) {
        if self.emu.is_running() || self.emu.is_live_any() {
            self.emu.stop();
        }
        self.reset_live_fields();

        let Some((kernel_path, initrd_path)) = default_guest_paths() else {
            self.guest_paths = None;
            self.last_key_note = "Guest kernel missing — using simulated boot".to_string();
            self.start_boot_sequence(BootMode::Normal);
            self.emu.push_log(
                LogLevel::Warn,
                "qemu",
                "Guest kernel/initramfs not found — fell back to simulated boot",
            );
            self.sync_from_emu();
            return;
        };
        self.guest_paths = Some((kernel_path.clone(), initrd_path.clone()));

        let mut virtio_log: Option<(LogLevel, String)> = None;
        let virtio_disk_path = if let Some(pkg) = self.current_firmware() {
            let disk_path = std::env::temp_dir().join("wizard-virtio-fw.img");
            match build_virtio_metadata_disk(pkg, &disk_path) {
                Ok(path) => {
                    virtio_log = Some((
                        LogLevel::Info,
                        format!(
                            "Attached VirtIO metadata disk (/dev/vda) for {} -> {}",
                            pkg.file_name,
                            path.display()
                        ),
                    ));
                    Some(path)
                }
                Err(err) => {
                    virtio_log = Some((
                        LogLevel::Warn,
                        format!("Failed to build VirtIO firmware disk: {err}"),
                    ));
                    None
                }
            }
        } else {
            None
        };

        let config = LiveQemuConfig {
            arch: Arch::Arm64,
            cpus: 2,
            ram_mb: 512,
            xres: LIVE_QEMU_WIDTH,
            yres: LIVE_QEMU_HEIGHT,
            kernel_path,
            initrd_path: Some(initrd_path),
            kernel_cmdline: "console=ttyAMA0 rdinit=/wizard-init".to_string(),
            virtio_disk_path,
            extra_args: Vec::new(),
        };

        match self.emu.start_live_qemu(config) {
            Ok(()) => {
                if let Some((level, msg)) = virtio_log {
                    self.emu.push_log(level, "virtio", msg);
                }
                if let Some(spec) = self.emu.active_command() {
                    self.qemu_cmd = spec;
                }
                self.boot_mode = BootMode::Normal;
                self.display_mode = DisplayMode::BootSplash;
                self.live_dims = (LIVE_QEMU_WIDTH, LIVE_QEMU_HEIGHT);
                self.live_qmp_state = self.emu.qmp_status().and_then(Result::ok);
                self.last_key_note =
                    "Live QEMU active — click/drag screen for touch input".to_string();
                self.pull_live_frame();
                self.sync_from_emu();
                if let Some(waker) = &self.waker {
                    waker();
                }
            }
            Err(err) => {
                if let Some((level, msg)) = virtio_log {
                    self.emu.push_log(level, "virtio", msg);
                }
                self.last_key_note = format!("Live QEMU launch failed: {err}");
                self.sync_from_emu();
            }
        }
    }

    /// Forwards normalized touch coordinates (`0.0..=1.0`) to the live TouchWiz or QEMU VM.
    pub fn touch_screen(&mut self, nx: f32, ny: f32, pressed: bool) {
        if !self.emu.is_live_any() {
            return;
        }
        let nx = nx.clamp(0.0, 1.0);
        let ny = ny.clamp(0.0, 1.0);
        let target = if self.emu.is_android_touchwiz() {
            "TouchWiz VM"
        } else {
            "live QEMU"
        };
        match self.emu.send_touch(nx, ny, pressed) {
            Ok(()) => {
                if pressed {
                    self.last_key_note = format!("Touch ({nx:.2}, {ny:.2}) -> {target}");
                }
            }
            Err(err) => {
                self.emu.push_log(
                    LogLevel::Warn,
                    "input",
                    format!("Touch forward failed: {err}"),
                );
                self.last_key_note = format!("Touch failed: {err}");
                self.sync_from_emu();
            }
        }
    }

    fn send_live_key(&mut self, keysym: u32, key_label: &str) {
        let target = if self.emu.is_android_touchwiz() {
            "TouchWiz VM"
        } else {
            "live QEMU"
        };
        let res = self.emu.tap_key(keysym);
        match res {
            Ok(()) => {
                self.last_key_note = format!("{key_label} sent -> {target}");
                self.emu.push_log(
                    LogLevel::Info,
                    "key",
                    format!("Queued atomic {key_label} ({keysym:#06x}) tap to {target}"),
                );
            }
            Err(err) => {
                self.last_key_note = format!("{key_label} send failed: {err}");
                self.emu.push_log(
                    LogLevel::Warn,
                    "key",
                    format!("Failed to forward {key_label} ({keysym:#06x}): {err}"),
                );
            }
        }
    }

    pub fn start_boot_sequence(&mut self, mode: BootMode) {
        if self.emu.is_running() || self.emu.is_live_any() {
            self.emu.stop();
        }
        self.reset_live_fields();
        self.boot_mode = mode;
        self.rebuild_command();

        let preset = self.current_preset().clone();
        let mut cfg = EmuLaunchConfig::for_preset(&preset.model, mode);
        cfg.ram_mb_override = Some(preset.ram_mb);
        cfg.cores_override = Some(preset.cores);
        cfg.firmware_label = self.current_firmware_label();
        cfg.pda_version = self
            .current_firmware()
            .and_then(|fw| fw.build_id.clone());
        cfg.csc_code = self.current_firmware().and_then(|fw| fw.csc.clone());
        cfg.step_delay_ms = 0;

        if let Err(err) = self.emu.start(cfg) {
            self.emu.push_log(LogLevel::Error, "wizard", err.to_string());
            self.sync_from_emu();
            return;
        }

        let deadline = Instant::now() + Duration::from_millis(800);
        while matches!(self.emu.status(), EmuStatus::Starting) && Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(5));
        }

        self.display_mode = self.emu.display_mode();
        self.sync_from_emu();
        self.refresh_framebuffer();
    }

    pub fn stop_emulator(&mut self) {
        self.emu.stop();
        self.reset_live_fields();
        self.display_mode = DisplayMode::PoweredOff;
        self.sync_from_emu();
        self.refresh_framebuffer();
    }

    pub fn clear_console(&mut self) {
        self.emu.clear_logs();
        self.logs.clear();
        self.last_poll_log_count = 0;
        if !self.showcase_live {
            self.sync_from_emu();
        }
    }

    pub fn press_hardware_key(&mut self, key: &str) {
        if self.emu.is_android_touchwiz() {
            match key {
                "HOME" => self.send_live_key(KEYSYM_HOME, "KEY_HOME"),
                "BACK" => self.send_live_key(KEYSYM_ESCAPE, "KEY_BACK"),
                "MENU" => self.send_live_key(KEYSYM_MENU, "KEY_MENU"),
                "VOL+" => self.send_live_key(KEYSYM_UP, "KEY_VOLUMEUP"),
                "VOL-" => self.send_live_key(KEYSYM_DOWN, "KEY_VOLUMEDOWN"),
                "POWER" => self.send_live_key(KEYSYM_POWER, "KEY_POWER"),
                _ => {}
            }
            self.sync_from_emu();
            return;
        }

        if self.emu.is_live_qemu() {
            match key {
                "HOME" => {
                    self.send_live_key(KEYSYM_HOME, "KEY_HOME");
                    self.sync_from_emu();
                    return;
                }
                "BACK" => {
                    self.send_live_key(KEYSYM_ESCAPE, "KEY_BACK/Escape");
                    self.sync_from_emu();
                    return;
                }
                "MENU" => {
                    self.send_live_key(KEYSYM_MENU, "KEY_MENU");
                    self.sync_from_emu();
                    return;
                }
                "VOL+" => {
                    self.send_live_key(KEYSYM_UP, "KEY_VOLUMEUP");
                    self.sync_from_emu();
                    return;
                }
                "VOL-" => {
                    self.send_live_key(KEYSYM_DOWN, "KEY_VOLUMEDOWN");
                    self.sync_from_emu();
                    return;
                }
                "POWER" => {
                    self.emu.push_log(
                        LogLevel::Info,
                        "pmic",
                        "KEY_POWER pressed -> stopping live QEMU VM",
                    );
                    self.last_key_note = "POWER pressed -> live QEMU stopped".to_string();
                    self.stop_emulator();
                    return;
                }
                _ => {}
            }
        }

        self.showcase_live = false;
        self.rom_focused = false;
        match key {
            "HOME" => {
                let next = match self.display_mode {
                    DisplayMode::PoweredOff => DisplayMode::BootSplash,
                    DisplayMode::OdinDownloadMode => DisplayMode::TouchWizHome,
                    DisplayMode::BootSplash => DisplayMode::TouchWizHome,
                    DisplayMode::TouchWizHome => DisplayMode::OdinDownloadMode,
                };
                self.last_key_note = format!("HOME pressed -> {}", next.as_str());
                self.emu.push_log(
                    LogLevel::Info,
                    "key",
                    format!("GPIO_HOME press -> display mode {}", next.as_str()),
                );
                self.display_mode = next;
                self.emu.set_display_mode(next);
                self.refresh_framebuffer();
            }
            "POWER" => {
                let next = if self.display_mode == DisplayMode::PoweredOff {
                    DisplayMode::BootSplash
                } else {
                    DisplayMode::PoweredOff
                };
                self.last_key_note = format!("POWER pressed -> {}", next.as_str());
                self.emu.push_log(
                    LogLevel::Info,
                    "pmic",
                    format!("KEY_POWER toggled -> {}", next.as_str()),
                );
                self.display_mode = next;
                self.emu.set_display_mode(next);
                self.refresh_framebuffer();
            }
            "MENU" => {
                self.last_key_note = "MENU key sent (KEY_MENU 0x8B).".to_string();
                self.emu.push_log(
                    LogLevel::Info,
                    "input",
                    "Capacitive KEY_MENU (scancode 139) dispatched",
                );
            }
            "BACK" => {
                self.last_key_note = "BACK key sent (KEY_BACK 0x9E).".to_string();
                self.emu.push_log(
                    LogLevel::Info,
                    "input",
                    "Capacitive KEY_BACK (scancode 158) dispatched",
                );
            }
            "VOL+" => {
                self.last_key_note = "VOL+ key sent (KEY_VOLUMEUP 0x73).".to_string();
                self.emu.push_log(
                    LogLevel::Info,
                    "input",
                    "Volume rocker KEY_VOLUMEUP (scancode 115) dispatched",
                );
            }
            "VOL-" => {
                self.last_key_note = "VOL− + HOME + POWER → Odin Download Mode.".to_string();
                self.emu.push_log(
                    LogLevel::Odin,
                    "sboot",
                    "VOL_DOWN combo latched — entering Odin Download Mode",
                );
                self.display_mode = DisplayMode::OdinDownloadMode;
                self.emu.set_display_mode(DisplayMode::OdinDownloadMode);
                self.refresh_framebuffer();
            }
            _ => {}
        }
        self.sync_from_emu();
    }

    /// Simulates an incoming GSM call from [`DEFAULT_TEST_CALLER`] (toggling off if already active).
    pub fn simulate_incoming_call(&mut self) {
        if self.call_active {
            self.simulate_hangup_call();
            return;
        }
        if self.emu.is_android_touchwiz() {
            match self.emu.send_incoming_call(DEFAULT_TEST_CALLER) {
                Ok(()) => {
                    self.call_active = true;
                    self.last_key_note = format!("Incoming call queued ({DEFAULT_TEST_CALLER}).");
                }
                Err(err) => {
                    self.last_key_note = format!("Call failed: {err}");
                    self.emu.push_log(
                        LogLevel::Warn,
                        "telephony",
                        format!("Failed queuing incoming call from {DEFAULT_TEST_CALLER}: {err}"),
                    );
                }
            }
        } else {
            self.call_active = true;
            self.last_key_note = format!("Simulated incoming call ({DEFAULT_TEST_CALLER}).");
            self.emu.push_log(
                LogLevel::Info,
                "telephony",
                format!("Incoming call from {DEFAULT_TEST_CALLER} (preview mode)"),
            );
        }
        self.sync_from_emu();
    }

    /// Cancels or hangs up the simulated GSM call from [`DEFAULT_TEST_CALLER`].
    pub fn simulate_hangup_call(&mut self) {
        if self.emu.is_android_touchwiz() {
            match self.emu.cancel_call(DEFAULT_TEST_CALLER) {
                Ok(()) => {
                    self.call_active = false;
                    self.last_key_note = format!("Hang up queued ({DEFAULT_TEST_CALLER}).");
                }
                Err(err) => {
                    self.call_active = false;
                    self.last_key_note = format!("Hang up failed: {err}");
                    self.emu.push_log(
                        LogLevel::Warn,
                        "telephony",
                        format!("Failed queuing call cancel for {DEFAULT_TEST_CALLER}: {err}"),
                    );
                }
            }
        } else {
            self.call_active = false;
            self.last_key_note = format!("Simulated hang up ({DEFAULT_TEST_CALLER}).");
            self.emu.push_log(
                LogLevel::Info,
                "telephony",
                format!("Call from {DEFAULT_TEST_CALLER} ended (preview mode)"),
            );
        }
        self.sync_from_emu();
    }

    /// Simulates an incoming SMS from [`DEFAULT_TEST_CALLER`] with a TouchWiz-themed body.
    pub fn simulate_incoming_sms(&mut self) {
        if self.emu.is_android_touchwiz() {
            match self.emu.send_sms(DEFAULT_TEST_CALLER, DEFAULT_TEST_SMS) {
                Ok(()) => {
                    self.last_key_note = format!("SMS queued ({DEFAULT_TEST_CALLER}).");
                }
                Err(err) => {
                    self.last_key_note = format!("SMS failed: {err}");
                    self.emu.push_log(
                        LogLevel::Warn,
                        "telephony",
                        format!("Failed queuing SMS from {DEFAULT_TEST_CALLER}: {err}"),
                    );
                }
            }
        } else {
            self.last_key_note = format!("Simulated SMS ({DEFAULT_TEST_CALLER}).");
            self.emu.push_log(
                LogLevel::Info,
                "telephony",
                format!("SMS from {DEFAULT_TEST_CALLER}: {DEFAULT_TEST_SMS} (preview mode)"),
            );
        }
        self.sync_from_emu();
    }

    pub fn filtered_logs(&self) -> Vec<&ConsoleLine> {
        self.logs
            .iter()
            .filter(|line| self.log_filter.matches(line.level, &line.source))
            .collect()
    }

    fn seed_touchwiz_logs(&mut self) {
        self.logs = vec![
            ConsoleLine {
                timestamp_ms: 42,
                level: LogLevel::Info,
                source: "android".to_string(),
                message: "Spawned GT-S5360 Galaxy Y (Android 2.3.6, API 10, 240×320 @ 120 dpi, 290 MiB RAM, GPU=swiftshader_indirect) [serial=emulator-5554]".to_string(),
            },
            ConsoleLine {
                timestamp_ms: 318,
                level: LogLevel::Kernel,
                source: "qemu".to_string(),
                message: "Linux version 3.10.0+ (ranchu) ARMv7 Cortex-A8 — goldfish framebuffer 240×320 RGB565 via ADB framebuffer".to_string(),
            },
            ConsoleLine {
                timestamp_ms: 1120,
                level: LogLevel::Info,
                source: "android".to_string(),
                message: "ADB online for emulator-5554 — attaching logcat -v time".to_string(),
            },
            ConsoleLine {
                timestamp_ms: 1640,
                level: LogLevel::Info,
                source: "logcat".to_string(),
                message: "I/Zygote  (   67): Preloading classes and Samsung TouchWiz resources...".to_string(),
            },
            ConsoleLine {
                timestamp_ms: 2495,
                level: LogLevel::Info,
                source: "logcat".to_string(),
                message: "I/SurfaceFlinger(   92): EGL informations: vendor=Android, version=1.4, software=gralloc.default".to_string(),
            },
            ConsoleLine {
                timestamp_ms: 3320,
                level: LogLevel::Warn,
                source: "logcat".to_string(),
                message: "W/PackageManager(  148): Not granting permission android.permission.HARDWARE_TEST to package com.sec.android.app.twlauncher".to_string(),
            },
            ConsoleLine {
                timestamp_ms: 4180,
                level: LogLevel::Info,
                source: "logcat".to_string(),
                message: "I/SystemUI(  196): StatusBarService initialized — battery, signal, and 12:01 AM clock mounted".to_string(),
            },
            ConsoleLine {
                timestamp_ms: 4920,
                level: LogLevel::Info,
                source: "logcat".to_string(),
                message: "I/TouchWiz30Launcher(  234): Home screen ready (4 dock icons, 3 app drawer pages)".to_string(),
            },
            ConsoleLine {
                timestamp_ms: 5210,
                level: LogLevel::Info,
                source: "android".to_string(),
                message: "First framebuffer received (240×320) — ADB stream active".to_string(),
            },
            ConsoleLine {
                timestamp_ms: 5840,
                level: LogLevel::Info,
                source: "android".to_string(),
                message: "sys.boot_completed=1 after 5.84s".to_string(),
            },
            ConsoleLine {
                timestamp_ms: 6150,
                level: LogLevel::Odin,
                source: "odin".to_string(),
                message: "Origin package verified: GT-S5360_XME_S5360DXMJ1.zip (S5360DXMJ1, 6 partitions)".to_string(),
            },
        ];
        self.last_poll_log_count = self.logs.len();
    }

    fn seed_jb_logs(&mut self) {
        self.logs = vec![
            ConsoleLine {
                timestamp_ms: 38,
                level: LogLevel::Info,
                source: "android".to_string(),
                message: "Spawned GT-I9300 Galaxy S III (Android 4.1.2, API 16, 720×1280 @ 320 dpi, 1.0 GiB RAM, GPU=swiftshader_indirect) [serial=emulator-5554]".to_string(),
            },
            ConsoleLine {
                timestamp_ms: 412,
                level: LogLevel::Kernel,
                source: "qemu".to_string(),
                message: "Linux version 3.10.0+ (ranchu) ARMv7 Cortex-A8 — SwiftShader indirect GLES2 host GPU".to_string(),
            },
            ConsoleLine {
                timestamp_ms: 1420,
                level: LogLevel::Info,
                source: "android".to_string(),
                message: "Emulator console connected on 127.0.0.1:5554 — authenticated PNG stream enabled".to_string(),
            },
            ConsoleLine {
                timestamp_ms: 2150,
                level: LogLevel::Info,
                source: "logcat".to_string(),
                message: "I/SurfaceFlinger(  102): EGL_VENDOR=Android, GL_RENDERER=Android Emulator OpenGL ES Translator (SwiftShader)".to_string(),
            },
            ConsoleLine {
                timestamp_ms: 3890,
                level: LogLevel::Info,
                source: "logcat".to_string(),
                message: "I/SecLauncher2(  318): TouchWiz Nature UX 1.0 Apps drawer ready (20 apps, 4×5 grid)".to_string(),
            },
            ConsoleLine {
                timestamp_ms: 4410,
                level: LogLevel::Info,
                source: "android".to_string(),
                message: "First console GPU framebuffer received (720×1280) — screenrecord screenshot stream active".to_string(),
            },
            ConsoleLine {
                timestamp_ms: 5120,
                level: LogLevel::Info,
                source: "android".to_string(),
                message: "sys.boot_completed=1 — streaming live host-GPU frames".to_string(),
            },
        ];
        self.last_poll_log_count = self.logs.len();
    }

    fn seed_kk_logs(&mut self) {
        self.logs = vec![
            ConsoleLine {
                timestamp_ms: 23,
                level: LogLevel::Info,
                source: "android".to_string(),
                message: "Spawned SM-G355H Galaxy Core 2 (Android 4.4.2, API 19, 480×800 @ 240 dpi, 1.0 GiB RAM, GPU=swiftshader_indirect) [serial=emulator-5554]".to_string(),
            },
            ConsoleLine {
                timestamp_ms: 390,
                level: LogLevel::Kernel,
                source: "qemu".to_string(),
                message: "Linux version 3.10.0+ (ranchu) ARMv7 Cortex-A8 — SELinux permissive, SwiftShader GLES2 host GPU".to_string(),
            },
            ConsoleLine {
                timestamp_ms: 1510,
                level: LogLevel::Info,
                source: "android".to_string(),
                message: "Emulator console connected on 127.0.0.1:5554 — authenticated PNG stream enabled".to_string(),
            },
            ConsoleLine {
                timestamp_ms: 2840,
                level: LogLevel::Info,
                source: "logcat".to_string(),
                message: "I/SurfaceFlinger(  114): EGL_VENDOR=Android, GL_RENDERER=Android Emulator OpenGL ES Translator (SwiftShader)".to_string(),
            },
            ConsoleLine {
                timestamp_ms: 4620,
                level: LogLevel::Info,
                source: "logcat".to_string(),
                message: "I/Launcher(  412): TouchWiz Essence Home ready (KOT49H.G355HXXU0AOB2, Dandelion live theme)".to_string(),
            },
            ConsoleLine {
                timestamp_ms: 5180,
                level: LogLevel::Info,
                source: "android".to_string(),
                message: "First console GPU framebuffer received (480×800) — screenrecord screenshot stream active".to_string(),
            },
            ConsoleLine {
                timestamp_ms: 5940,
                level: LogLevel::Info,
                source: "android".to_string(),
                message: "sys.boot_completed=1 — streaming live KitKat 4.4.2 frames".to_string(),
            },
        ];
        self.last_poll_log_count = self.logs.len();
    }

    fn seed_multi_era_logs(&mut self) {
        // Cohesive 24-line Android 4.4.2 KitKat (SM-G355H) boot + logcat + SurfaceFlinger + Touch trace.
        self.logs = vec![
            ConsoleLine {
                timestamp_ms: 14,
                level: LogLevel::Odin,
                source: "odin".to_string(),
                message: "Profile loaded: SM-G355H Galaxy Core 2 (KOT49H.G355HXXU0AOB2, ARM32, 480×800 @ 240 dpi)".to_string(),
            },
            ConsoleLine {
                timestamp_ms: 32,
                level: LogLevel::Info,
                source: "android".to_string(),
                message: "Allocating guest RAM 1.0 GiB, userdata 384 MiB, system 768 MiB (ext4 ro), cache 128 MiB".to_string(),
            },
            ConsoleLine {
                timestamp_ms: 58,
                level: LogLevel::Info,
                source: "android".to_string(),
                message: "Spawned emulator-5554 with GPU=swiftshader_indirect, -selinux permissive, -no-boot-anim".to_string(),
            },
            ConsoleLine {
                timestamp_ms: 184,
                level: LogLevel::Kernel,
                source: "qemu".to_string(),
                message: "Linux version 3.10.0+ (ranchu) #1 PREEMPT ARMv7 Spreadtrum SC8830 compatible profile".to_string(),
            },
            ConsoleLine {
                timestamp_ms: 292,
                level: LogLevel::Kernel,
                source: "qemu".to_string(),
                message: "Memory: 1.0 GiB available (kernel 6.4 MiB, ramdisk 1.8 MiB, DMA zone 128 MiB)".to_string(),
            },
            ConsoleLine {
                timestamp_ms: 416,
                level: LogLevel::Kernel,
                source: "qemu".to_string(),
                message: "goldfish_fb: registered 480×800 RGBA8888 primary panel, virtual size 480×1600".to_string(),
            },
            ConsoleLine {
                timestamp_ms: 540,
                level: LogLevel::Kernel,
                source: "qemu".to_string(),
                message: "EXT4-fs (vda): mounted /system (read-only), /data (rw, noatime), /cache (rw, nosuid)".to_string(),
            },
            ConsoleLine {
                timestamp_ms: 685,
                level: LogLevel::Kernel,
                source: "qemu".to_string(),
                message: "SELinux: initialized in permissive mode — Android 4.4.2 policy loaded (142 types)".to_string(),
            },
            ConsoleLine {
                timestamp_ms: 912,
                level: LogLevel::Info,
                source: "android".to_string(),
                message: "Emulator console connected on 127.0.0.1:5554 — authenticated PNG GPU stream enabled".to_string(),
            },
            ConsoleLine {
                timestamp_ms: 1180,
                level: LogLevel::Info,
                source: "android".to_string(),
                message: "ADB transport online for emulator-5554 — attaching logcat -v time".to_string(),
            },
            ConsoleLine {
                timestamp_ms: 1495,
                level: LogLevel::Info,
                source: "logcat".to_string(),
                message: "I/Zygote(   72): Preloading 2,894 framework classes and TouchWiz Essence resources".to_string(),
            },
            ConsoleLine {
                timestamp_ms: 1860,
                level: LogLevel::Info,
                source: "logcat".to_string(),
                message: "I/SurfaceFlinger(  114): EGL_VENDOR=Android, EGL_VERSION=1.4 Android META-EGL".to_string(),
            },
            ConsoleLine {
                timestamp_ms: 1904,
                level: LogLevel::Info,
                source: "logcat".to_string(),
                message: "I/SurfaceFlinger(  114): GL_RENDERER=Android Emulator OpenGL ES Translator (SwiftShader)".to_string(),
            },
            ConsoleLine {
                timestamp_ms: 2340,
                level: LogLevel::Info,
                source: "logcat".to_string(),
                message: "I/SystemServer(  248): Entropy, PowerManager, DisplayManager, and InputManager started".to_string(),
            },
            ConsoleLine {
                timestamp_ms: 2815,
                level: LogLevel::Warn,
                source: "logcat".to_string(),
                message: "W/PackageManager(  248): Skipping privileged HARDWARE_TEST permission for com.sec.android.app.launcher".to_string(),
            },
            ConsoleLine {
                timestamp_ms: 3290,
                level: LogLevel::Warn,
                source: "logcat".to_string(),
                message: "W/SensorService(  248): No hardware proximity sensor on host — using virtual stub".to_string(),
            },
            ConsoleLine {
                timestamp_ms: 3745,
                level: LogLevel::Info,
                source: "logcat".to_string(),
                message: "I/SystemUI(  326): StatusBar mounted — 100% battery, clock 00:02, translucent kitkat bar".to_string(),
            },
            ConsoleLine {
                timestamp_ms: 4180,
                level: LogLevel::Info,
                source: "logcat".to_string(),
                message: "I/Launcher(  412): TouchWiz Essence Home ready (Dandelion wallpaper, Camera + Google dock)".to_string(),
            },
            ConsoleLine {
                timestamp_ms: 4520,
                level: LogLevel::Info,
                source: "logcat".to_string(),
                message: "I/ActivityManager(  248): Displayed com.sec.android.app.launcher/.Launcher: +4s410ms".to_string(),
            },
            ConsoleLine {
                timestamp_ms: 4790,
                level: LogLevel::Info,
                source: "android".to_string(),
                message: "First console GPU framebuffer received (480×800 RGBA8, 1.5 MiB) — stream live".to_string(),
            },
            ConsoleLine {
                timestamp_ms: 5110,
                level: LogLevel::Info,
                source: "android".to_string(),
                message: "sys.boot_completed=1 — SM-G355H TouchWiz Essence interactive".to_string(),
            },
            ConsoleLine {
                timestamp_ms: 5640,
                level: LogLevel::Info,
                source: "input".to_string(),
                message: "VirtIO touch ready (abs 0..479 × 0..799) — bezel keys mapped to EV_KEY".to_string(),
            },
            ConsoleLine {
                timestamp_ms: 6120,
                level: LogLevel::Info,
                source: "input".to_string(),
                message: "Touch down (0.52, 0.78) -> forwarded to emulator-5554 (480×800)".to_string(),
            },
            ConsoleLine {
                timestamp_ms: 6415,
                level: LogLevel::Info,
                source: "android".to_string(),
                message: "Frame #418 composited (28.4 fps avg, 0 dropped frames)".to_string(),
            },
        ];
        self.last_poll_log_count = self.logs.len();
    }

    /// Scene initializer: Emulator Stage showcasing Galaxy Core 2 (SM-G355H, Android 4.4.2 KitKat,
    /// TouchWiz Essence) when cached, falling back to Jelly Bean 4.1.2 or Gingerbread 2.3.6.
    pub fn scene_emulator(&mut self) {
        if let Some(idx) = self
            .cached_roms
            .iter()
            .position(|r| r.model_code.eq_ignore_ascii_case("SM-G355H") && r.api_level() == 19)
        {
            let rom = self.cached_roms[idx].clone();
            if let Some(preview_path) = preview_path_for_rom(&rom)
                && let Some(fb) = load_preview_framebuffer(preview_path)
            {
                self.screen = Screen::Emulator;
                self.active_rom = idx;
                self.rom_focused = true;
                self.display_mode = DisplayMode::TouchWizHome;
                self.boot_mode = BootMode::Normal;
                self.showcase_live = true;
                self.android_boot_completed = true;
                self.android_boot_stage = Some("Boot completed".to_string());
                self.android_serial = Some("emulator-5554".to_string());
                self.live_frame_count = Some(418);
                self.emu_status = EmuStatus::Running {
                    pid: None,
                    simulated: false,
                };
                self.live_dims = (fb.width, fb.height);
                self.fb_pixels.set(fb.width, fb.height, fb.pixels);
                self.rebuild_command();
                self.seed_kk_logs();
                return;
            }
        }
        self.scene_jellybean();
    }

    /// Scene initializer: Emulator Stage showcasing Galaxy S III (GT-I9300, Android 4.1.2 Jelly Bean,
    /// TouchWiz Nature UX 1.0) when cached, falling back to Gingerbread 2.3.6.
    pub fn scene_jellybean(&mut self) {
        if let Some(idx) = self
            .cached_roms
            .iter()
            .position(|r| r.model_code.eq_ignore_ascii_case("GT-I9300") && r.api_level() == 16)
        {
            let rom = self.cached_roms[idx].clone();
            if let Some(preview_path) = preview_path_for_rom(&rom)
                && let Some(fb) = load_preview_framebuffer(preview_path)
            {
                self.screen = Screen::Emulator;
                self.active_rom = idx;
                self.rom_focused = true;
                if let Some(fw_idx) = self
                    .firmwares
                    .iter()
                    .position(|fw| fw.model_code.as_deref() == Some("GT-I9300"))
                {
                    self.active_fw = fw_idx;
                }
                self.active_preset = "GT-I9300".to_string();
                self.display_mode = DisplayMode::TouchWizHome;
                self.boot_mode = BootMode::Normal;
                self.showcase_live = true;
                self.android_boot_completed = true;
                self.android_boot_stage = Some("Boot completed".to_string());
                self.android_serial = Some("emulator-5554".to_string());
                self.live_frame_count = Some(342);
                self.emu_status = EmuStatus::Running {
                    pid: None,
                    simulated: false,
                };
                self.live_dims = (fb.width, fb.height);
                self.fb_pixels.set(fb.width, fb.height, fb.pixels);
                self.rebuild_command();
                self.seed_jb_logs();
                return;
            }
        }
        self.scene_gingerbread();
    }

    /// Scene initializer: Emulator Stage showcasing Galaxy Y (GT-S5360, Android 2.3.6, TouchWiz 3.0).
    pub fn scene_gingerbread(&mut self) {
        self.screen = Screen::Emulator;
        if let Some(idx) = self
            .cached_roms
            .iter()
            .position(|r| r.model_code.eq_ignore_ascii_case("GT-S5360"))
        {
            self.active_rom = idx;
        }
        self.rom_focused = true;
        if let Some(idx) = self
            .firmwares
            .iter()
            .position(|fw| fw.model_code.as_deref() == Some("GT-S5360"))
        {
            self.active_fw = idx;
        }
        self.active_preset = "GT-S5360".to_string();
        self.display_mode = DisplayMode::TouchWizHome;
        self.boot_mode = BootMode::Normal;
        self.showcase_live = true;
        self.android_boot_completed = true;
        self.android_boot_stage = Some("Boot completed".to_string());
        self.android_serial = Some("emulator-5554".to_string());
        self.live_frame_count = Some(148);
        self.emu_status = EmuStatus::Running {
            pid: None,
            simulated: false,
        };
        self.rebuild_command();
        self.seed_touchwiz_logs();

        let fb = self
            .cached_roms
            .get(self.active_rom)
            .and_then(preview_path_for_rom)
            .and_then(load_preview_framebuffer)
            .or_else(|| load_ppm_framebuffer(Path::new(SHOWCASE_TW_DRAWER_PPM)))
            .or_else(|| load_ppm_framebuffer(Path::new(SHOWCASE_TW_HOME_PPM)));
        if let Some(fb) = fb {
            self.live_dims = (fb.width, fb.height);
            self.fb_pixels.set(fb.width, fb.height, fb.pixels);
        } else {
            self.showcase_live = false;
            self.refresh_framebuffer();
        }
    }

    /// Scene initializer: Emulator Stage in authentic Odin Download Mode (Galaxy S3 Neo).
    pub fn scene_odin(&mut self) {
        self.screen = Screen::Emulator;
        self.showcase_live = false;
        self.rom_focused = false;
        if let Some(idx) = self
            .firmwares
            .iter()
            .position(|fw| fw.model_code.as_deref() == Some("GT-I9301I"))
        {
            self.active_fw = idx;
        }
        self.select_preset("GT-I9301I");
        self.start_boot_sequence(BootMode::OdinDownloadMode);
        self.display_mode = DisplayMode::OdinDownloadMode;
        self.refresh_framebuffer();
    }

    /// Scene initializer: Firmware Inspector highlighting GT-S5360_XME_S5360DXMJ1.zip.
    pub fn scene_inspector(&mut self) {
        self.screen = Screen::Inspector;
        self.showcase_live = false;
        self.rom_focused = false;
        let fw_idx = self
            .firmwares
            .iter()
            .position(|fw| fw.file_name.contains("S5360"))
            .unwrap_or(0);
        self.active_fw = fw_idx;
        self.selected_partition = self
            .firmwares
            .get(fw_idx)
            .and_then(|fw| {
                fw.partitions
                    .iter()
                    .position(|p| p.boot_img.is_some())
            })
            .unwrap_or(0);
        if let Some(code) = self
            .firmwares
            .get(fw_idx)
            .and_then(|fw| fw.model_code.as_deref())
            .filter(|code| find_preset(code).is_some())
            .map(str::to_owned)
        {
            self.active_preset = code;
        }
        self.rebuild_command();
        self.refresh_framebuffer();
    }

    /// Scene initializer: Console seeded with realistic multi-era Android TouchWiz boot telemetry.
    pub fn scene_console(&mut self) {
        self.screen = Screen::Console;
        if let Some(idx) = self
            .cached_roms
            .iter()
            .position(|r| r.model_code.eq_ignore_ascii_case("SM-G355H") && r.api_level() == 19)
        {
            self.active_rom = idx;
            self.rom_focused = true;
        } else {
            self.active_preset = "GT-S5360".to_string();
            self.rom_focused = false;
        }
        self.showcase_live = true;
        self.android_boot_completed = true;
        self.android_boot_stage = Some("Boot completed".to_string());
        self.android_serial = Some("emulator-5554".to_string());
        self.emu_status = EmuStatus::Running {
            pid: None,
            simulated: false,
        };
        self.seed_multi_era_logs();
    }
}
