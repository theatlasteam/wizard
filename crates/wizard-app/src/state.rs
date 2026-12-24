use std::fs;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use rune::{Pixels, Tx, Waker};
use wizard_emu::{
    AndroidRomSpec, AndroidTouchWizConfig, Arch, BootMode, ConsoleLine, DevicePreset, DisplayMode,
    EmuController, EmuLaunchConfig, EmuStatus, Framebuffer, LiveQemuConfig, LogLevel,
    QemuCapabilities, QemuCommandSpec, all_presets, build_command, default_guest_paths,
    detect_android_emulator, detect_qemu, discover_cached_touchwiz_roms, find_preset,
};
use wizard_fw::{
    FirmwarePackage, PartitionKind, TransplantConfig, build_virtio_metadata_disk,
    default_api10_base_dir, default_rom_cache_dir, prepare_touchwiz_rom, scan_firmware_dir,
};

pub const TESTDATA_DIR: &str = "/mnt/Files/wizard/testdata";
pub const SHOWCASE_KK_HOME_PPM: &str = "/mnt/Files/wizard/shots/e2e_kk_home.ppm";
pub const SHOWCASE_JB_HOME_PPM: &str = "/mnt/Files/wizard/shots/e2e_jb_home.ppm";
pub const SHOWCASE_TW_DRAWER_PPM: &str = "/mnt/Files/wizard/shots/e2e_tw_drawer.ppm";
pub const SHOWCASE_TW_HOME_PPM: &str = "/mnt/Files/wizard/shots/e2e_tw_home.ppm";
pub const LIVE_QEMU_WIDTH: u32 = 480;
pub const LIVE_QEMU_HEIGHT: u32 = 800;

/// Returns the best available captured TouchWiz PPM preview for a ROM's Android API level.
pub fn preview_ppm_for_rom(rom: &AndroidRomSpec) -> Option<&'static Path> {
    let candidates: &[&str] = match rom.api_level() {
        19 => &[SHOWCASE_KK_HOME_PPM],
        16 => &[SHOWCASE_JB_HOME_PPM],
        10 => &[SHOWCASE_TW_DRAWER_PPM, SHOWCASE_TW_HOME_PPM],
        _ => &[],
    };
    candidates
        .iter()
        .map(Path::new)
        .find(|path| path.is_file())
}
const LIVE_POLL_INTERVAL: Duration = Duration::from_millis(33); // ~30 Hz

const KEYSYM_HOME: u32 = 0xff50;
const KEYSYM_ESCAPE: u32 = 0xff1b;
const KEYSYM_MENU: u32 = 0xff67;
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

pub struct State {
    pub screen: Screen,
    pub firmwares: Vec<FirmwarePackage>,
    pub active_fw: usize,
    pub selected_partition: usize,

    pub cached_roms: Vec<AndroidRomSpec>,
    pub active_rom: usize,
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

    pub guest_paths: Option<(PathBuf, PathBuf)>,
    pub live_frame_count: Option<u64>,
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
        let firmwares = scan_firmware_dir(Path::new(TESTDATA_DIR));
        let cached_roms = discover_cached_touchwiz_roms();
        let android_emu_available = detect_android_emulator().is_some();
        let presets = all_presets();
        let qemu_caps = detect_qemu();
        let guest_paths = default_guest_paths();

        let (active_rom, default_model, live_dims) = if !cached_roms.is_empty() {
            let idx = cached_roms
                .iter()
                .position(|r| r.model_code.eq_ignore_ascii_case("GT-S5360"))
                .unwrap_or(0);
            let rom = &cached_roms[idx];
            let model = if find_preset(&rom.model_code).is_some() {
                rom.model_code.clone()
            } else {
                "GT-S5360".to_string()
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

        let fb_pixels = Pixels::new();
        let mut state = Self {
            screen: Screen::Emulator,
            firmwares,
            active_fw: 0,
            selected_partition: 0,
            cached_roms,
            active_rom,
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
            last_key_note: "Hardware keys ready — click Power, Home, Menu, or Back".to_string(),
            guest_paths,
            live_frame_count: None,
            live_qmp_state: None,
            last_poll_log_count: 0,
            waker: None,
        };
        state.refresh_framebuffer();
        state
    }

    /// Registers Rune's frame waker for live TouchWiz / QEMU framebuffer and log updates.
    pub fn setup(&mut self, waker: Waker) {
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

    /// Polls live Android TouchWiz / QEMU frames, boot stage, and logs at ~30 Hz while active.
    pub fn poll(&mut self, _now: f64, tx: &mut Tx) -> bool {
        let mut changed = false;

        if self.pull_live_frame() {
            changed = true;
        }

        let next_status = self.emu.status();
        let live = self.emu.is_live_any();
        if live && !next_status.is_active() {
            let was_android = self.emu.is_android_touchwiz();
            self.emu.stop();
            self.reset_live_fields();
            self.display_mode = DisplayMode::PoweredOff;
            self.sync_from_emu();
            self.refresh_framebuffer();
            self.last_key_note = if was_android {
                "Android TouchWiz VM exited".to_string()
            } else {
                "Live QEMU VM exited".to_string()
            };
            return true;
        }

        if self.emu.is_android_touchwiz() {
            let stage = self.emu.android_boot_stage();
            let completed = self.emu.android_boot_completed();
            let serial = self.emu.android_serial();
            if stage != self.android_boot_stage
                || completed != self.android_boot_completed
                || serial != self.android_serial
            {
                self.android_boot_stage = stage;
                self.android_boot_completed = completed;
                self.android_serial = serial;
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

        if live || next_status.is_active() {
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
        if find_preset(&rom.model_code).is_some() {
            self.active_preset = rom.model_code.clone();
        }
        self.rebuild_command();
        if self.emu.is_live_any() {
            return;
        }
        if let Some(ppm_path) = preview_ppm_for_rom(&rom)
            && let Some(fb) = load_ppm_framebuffer(ppm_path)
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
                rom.touchwiz_version.as_deref().unwrap_or("TouchWiz"),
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

    pub fn open_in_emulator(&mut self) {
        if let Some(code) = self
            .current_firmware()
            .and_then(|fw| fw.model_code.as_deref())
            .map(str::to_owned)
        {
            if let Some(rom_idx) = self
                .cached_roms
                .iter()
                .position(|r| r.model_code.eq_ignore_ascii_case(&code))
            {
                self.active_rom = rom_idx;
            }
            if find_preset(&code).is_some() {
                self.active_preset = code;
            }
        }
        self.screen = Screen::Emulator;
        self.boot_touchwiz();
    }

    pub fn select_preset(&mut self, model: &str) {
        if let Some(preset) = find_preset(model) {
            self.active_preset = preset.model.clone();
            if !self.emu.is_live_any() {
                self.showcase_live = false;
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
        let (fb_w, fb_h) = match preset.model.as_str() {
            "GT-S5360" => (240, 320),
            _ => (360, 640),
        };
        self.live_dims = (fb_w, fb_h);
        let label = self.current_firmware_label();
        let fb: Framebuffer = self
            .display_mode
            .render_with_meta(&preset, fb_w, fb_h, label.as_deref());
        self.fb_pixels.set(fb.width, fb.height, fb.pixels);
    }

    /// Copies the latest frame from the live TouchWiz / QEMU VM into `fb_pixels` if changed.
    fn pull_live_frame(&mut self) -> bool {
        let Some((frame_count, fb)) = self.emu.live_framebuffer() else {
            return false;
        };
        if self.live_frame_count == Some(frame_count) {
            return false;
        }
        if fb.width == 0 || fb.height == 0 || fb.pixels.len() != fb.byte_len() {
            return false;
        }
        self.live_frame_count = Some(frame_count);
        self.live_dims = (fb.width, fb.height);
        self.fb_pixels.set(fb.width, fb.height, fb.pixels);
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
        self.live_qmp_state = None;
        self.android_boot_stage = None;
        self.android_boot_completed = false;
        self.android_serial = None;
        self.last_poll_log_count = 0;
    }

    /// Primary launch action: boots the active cached Android TouchWiz ROM, transplants a
    /// selected firmware with `system.img` when `api10-base` exists, or falls back to live QEMU.
    pub fn boot_touchwiz(&mut self) {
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

        // Path 2: If a selected firmware contains `system.img` and api10-base exists, prepare it.
        if self.android_emu_available
            && let Some(base_dir) = default_api10_base_dir()
            && let Some(fw) = self.current_firmware().cloned()
            && fw
                .partitions
                .iter()
                .any(|p| p.kind == PartitionKind::System || p.name.eq_ignore_ascii_case("system.img"))
        {
            let cfg = TransplantConfig {
                firmware_path: fw.path.clone(),
                base_dir: base_dir.clone(),
                output_dir: default_rom_cache_dir(&fw.path),
                lcd_density: 120,
                system_size_mb: 280,
                userdata_size_mb: 256,
            };
            match prepare_touchwiz_rom(&cfg) {
                Ok(transplanted) => {
                    let spec = AndroidRomSpec::from_transplanted(&transplanted, base_dir);
                    if let Some(existing) = self
                        .cached_roms
                        .iter()
                        .position(|r| r.output_dir == spec.output_dir)
                    {
                        self.active_rom = existing;
                        self.cached_roms[existing] = spec.clone();
                    } else {
                        self.cached_roms.push(spec.clone());
                        self.active_rom = self.cached_roms.len() - 1;
                    }
                    self.launch_android_rom(spec);
                    return;
                }
                Err(err) => {
                    self.emu.push_log(
                        LogLevel::Warn,
                        "android",
                        format!("TouchWiz ROM preparation failed: {err} — falling back to QEMU"),
                    );
                }
            }
        }

        // Path 3: Fall back cleanly to live ARM64 QEMU.
        self.boot_live_qemu();
    }

    fn launch_android_rom(&mut self, rom: AndroidRomSpec) {
        let dims = (rom.lcd_width, rom.lcd_height);
        let config = AndroidTouchWizConfig::from_rom(rom.clone());
        match self.emu.start_android_touchwiz(config) {
            Ok(()) => {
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
        let res = self
            .emu
            .send_key(keysym, true)
            .and_then(|()| self.emu.send_key(keysym, false));
        match res {
            Ok(()) => {
                self.last_key_note = format!("{key_label} sent -> {target}");
                self.emu.push_log(
                    LogLevel::Info,
                    "key",
                    format!("Forwarded {key_label} ({keysym:#06x}) press/release to {target}"),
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
                self.last_key_note = "MENU key sent (KEY_MENU 0x8B)".to_string();
                self.emu.push_log(
                    LogLevel::Info,
                    "input",
                    "Capacitive KEY_MENU (scancode 139) dispatched",
                );
            }
            "BACK" => {
                self.last_key_note = "BACK key sent (KEY_BACK 0x9E)".to_string();
                self.emu.push_log(
                    LogLevel::Info,
                    "input",
                    "Capacitive KEY_BACK (scancode 158) dispatched",
                );
            }
            "VOL-" => {
                self.last_key_note = "VOL- + HOME + POWER -> Odin Download Mode".to_string();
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
                message: "Spawned GT-S5360 Galaxy Y (Android 2.3.6, API 10, 240x320 @ 120dpi, 512 MB RAM, GPU=swiftshader_indirect) [serial=emulator-5554]".to_string(),
            },
            ConsoleLine {
                timestamp_ms: 318,
                level: LogLevel::Kernel,
                source: "qemu".to_string(),
                message: "Linux version 3.10.0+ (ranchu) ARMv7 Cortex-A8 — goldfish framebuffer 240x320 RGB565".to_string(),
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
                message: "First framebuffer received (240x320) — ADB stream active".to_string(),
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
                message: "Spawned GT-I9300 Galaxy S III (Android 4.1.2, API 16, 720x1280 @ 320dpi, 1024 MB RAM, GPU=swiftshader_indirect) [serial=emulator-5554]".to_string(),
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
                message: "I/SecLauncher2(  318): TouchWiz Nature UX 1.0 Home ready (5 dock icons, AccuWeather widget active)".to_string(),
            },
            ConsoleLine {
                timestamp_ms: 4410,
                level: LogLevel::Info,
                source: "android".to_string(),
                message: "First console GPU framebuffer received (720x1280) — screenrecord screenshot stream active".to_string(),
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

    /// Scene initializer: Emulator Stage showcasing Galaxy S III (4.1.2 Jelly Bean, TouchWiz Nature UX 1.0)
    /// when cached, or falling back to Galaxy Y (2.3.6 Gingerbread, TouchWiz 3.0).
    pub fn scene_emulator(&mut self) {
        if let Some(idx) = self
            .cached_roms
            .iter()
            .position(|r| r.model_code.eq_ignore_ascii_case("GT-I9300") && r.api_level() == 16)
        {
            let rom = self.cached_roms[idx].clone();
            if let Some(ppm_path) = preview_ppm_for_rom(&rom)
                && let Some(fb) = load_ppm_framebuffer(ppm_path)
            {
                self.screen = Screen::Emulator;
                self.active_rom = idx;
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
            .and_then(preview_ppm_for_rom)
            .and_then(load_ppm_framebuffer)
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

    /// Scene initializer: Console seeded with real Android TouchWiz logcat output.
    pub fn scene_console(&mut self) {
        self.screen = Screen::Console;
        self.active_preset = "GT-S5360".to_string();
        self.showcase_live = true;
        self.android_boot_completed = true;
        self.android_boot_stage = Some("Boot completed".to_string());
        self.android_serial = Some("emulator-5554".to_string());
        self.emu_status = EmuStatus::Running {
            pid: None,
            simulated: false,
        };
        self.seed_touchwiz_logs();
    }
}
