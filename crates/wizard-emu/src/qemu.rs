use serde::{Deserialize, Serialize};
use std::fmt;
use std::io::{BufRead, BufReader};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};
use thiserror::Error;

use crate::android::{AndroidRomSpec, AndroidTouchWizConfig, AndroidTouchWizVm, FrameTransport};
use crate::framebuffer::{DisplayMode, Framebuffer};
use crate::live::{LiveQemuConfig, LiveQemuVm};
use crate::presets::{Arch, DevicePreset, find_preset};
#[cfg(unix)]
use crate::ranchu_vm::RanchuOnDeviceVm;

/// Errors produced by the emulator controller.
#[derive(Debug, Error)]
pub enum EmuError {
    #[error("unknown device preset: {0}")]
    UnknownPreset(String),
    #[error("emulator is already running")]
    AlreadyRunning,
    #[error("failed to spawn QEMU process `{binary}`: {source}")]
    SpawnFailed {
        binary: String,
        #[source]
        source: std::io::Error,
    },
    #[error("kernel image not found: {0}")]
    KernelNotFound(PathBuf),
    #[error("QEMU binary `{0}` is not available on PATH")]
    QemuUnavailable(String),
    #[error("VNC protocol error: {0}")]
    VncError(String),
    #[error("QMP protocol error: {0}")]
    QmpError(String),
    #[error("Android emulator error: {0}")]
    AndroidError(String),
    #[error("timed out connecting to {service} on 127.0.0.1:{port}")]
    ConnectionTimeout { service: &'static str, port: u16 },
    #[error("I/O error: {0}")]
    Io(#[from] std::io::Error),
}

/// Requested boot target for a launch session.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, Default)]
pub enum BootMode {
    Normal,
    #[default]
    OdinDownloadMode,
    Recovery,
    Fastboot,
}

impl BootMode {
    /// Returns a human-readable label for this boot mode.
    pub fn as_str(self) -> &'static str {
        match self {
            BootMode::Normal => "Normal Boot",
            BootMode::OdinDownloadMode => "Odin Download Mode",
            BootMode::Recovery => "Recovery Mode",
            BootMode::Fastboot => "Fastboot Mode",
        }
    }

    /// Returns the default framebuffer [`DisplayMode`] associated with this boot target.
    pub fn initial_display_mode(self) -> DisplayMode {
        match self {
            BootMode::Normal => DisplayMode::TouchWizHome,
            BootMode::OdinDownloadMode => DisplayMode::OdinDownloadMode,
            BootMode::Recovery => DisplayMode::TouchWizHome,
            BootMode::Fastboot => DisplayMode::TouchWizHome,
        }
    }
}

impl fmt::Display for BootMode {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// Launch configuration using plain primitives so `wizard-emu` stays decoupled from `wizard-fw`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct EmuLaunchConfig {
    pub preset_model: String,
    pub boot_mode: BootMode,
    pub kernel_path: Option<PathBuf>,
    pub system_img: Option<PathBuf>,
    pub ram_mb_override: Option<u32>,
    pub cores_override: Option<u8>,
    pub firmware_label: Option<String>,
    pub pda_version: Option<String>,
    pub csc_code: Option<String>,
    pub headless: bool,
    pub step_delay_ms: u64,
}

impl EmuLaunchConfig {
    /// Creates a launch config targeting `preset_model` in `boot_mode` with sensible defaults.
    pub fn for_preset(preset_model: impl Into<String>, boot_mode: BootMode) -> Self {
        Self {
            preset_model: preset_model.into(),
            boot_mode,
            kernel_path: None,
            system_img: None,
            ram_mb_override: None,
            cores_override: None,
            firmware_label: None,
            pda_version: None,
            csc_code: None,
            headless: true,
            step_delay_ms: 140,
        }
    }
}

/// Availability and version metadata for host QEMU binaries.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct QemuCapabilities {
    pub arm32_available: bool,
    pub arm32_version: Option<String>,
    pub arm64_available: bool,
    pub arm64_version: Option<String>,
}

impl QemuCapabilities {
    /// Returns whether QEMU is available for the requested architecture.
    pub fn supports(&self, arch: Arch) -> bool {
        match arch {
            Arch::Arm32 => self.arm32_available,
            Arch::Arm64 => self.arm64_available,
        }
    }

    /// Returns the detected version string for `arch`, if installed.
    pub fn version_for(&self, arch: Arch) -> Option<&str> {
        match arch {
            Arch::Arm32 => self.arm32_version.as_deref(),
            Arch::Arm64 => self.arm64_version.as_deref(),
        }
    }

    /// Returns true if at least one ARM QEMU binary was found.
    pub fn any_available(&self) -> bool {
        self.arm32_available || self.arm64_available
    }
}

/// Probes `qemu-system-arm --version` and `qemu-system-aarch64 --version` on the host PATH.
pub fn detect_qemu() -> QemuCapabilities {
    let arm32_version = probe_qemu_version("qemu-system-arm");
    let arm64_version = probe_qemu_version("qemu-system-aarch64");
    QemuCapabilities {
        arm32_available: arm32_version.is_some(),
        arm32_version,
        arm64_available: arm64_version.is_some(),
        arm64_version,
    }
}

/// Suppresses console window creation for spawned subprocesses on Windows (`CREATE_NO_WINDOW`).
#[inline]
pub(crate) fn configure_hidden_command(cmd: &mut Command) {
    #[cfg(target_os = "windows")]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        cmd.creation_flags(CREATE_NO_WINDOW);
    }
    #[cfg(not(target_os = "windows"))]
    let _ = cmd;
}

fn probe_qemu_version(binary: &str) -> Option<String> {
    let mut cmd = Command::new(binary);
    configure_hidden_command(&mut cmd);
    let output = cmd.arg("--version").output().ok()?;
    if !output.status.success() {
        return None;
    }
    let stdout = String::from_utf8_lossy(&output.stdout);
    stdout
        .lines()
        .map(str::trim)
        .find(|line| !line.is_empty())
        .map(ToOwned::to_owned)
}

/// Fully constructed, copyable QEMU command specification.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct QemuCommandSpec {
    pub binary: String,
    pub args: Vec<String>,
    pub display_command: String,
    pub pretty_command: String,
    pub boot_mode: BootMode,
    pub has_kernel: bool,
    pub has_system_img: bool,
}

/// Builds a realistic, copyable QEMU command line using VirtIO GPU/MMIO.
pub fn build_command(
    preset: &DevicePreset,
    kernel_path: Option<&Path>,
    system_img: Option<&Path>,
    boot_mode: BootMode,
) -> QemuCommandSpec {
    build_command_inner(preset, kernel_path, system_img, boot_mode, true)
}

/// Builds a QEMU command specification honoring explicit headless/display mode.
pub fn build_command_with_display(
    preset: &DevicePreset,
    kernel_path: Option<&Path>,
    system_img: Option<&Path>,
    boot_mode: BootMode,
    headless: bool,
) -> QemuCommandSpec {
    build_command_inner(preset, kernel_path, system_img, boot_mode, headless)
}

fn build_command_inner(
    preset: &DevicePreset,
    kernel_path: Option<&Path>,
    system_img: Option<&Path>,
    boot_mode: BootMode,
    headless: bool,
) -> QemuCommandSpec {
    let binary = preset.arch.qemu_binary().to_string();
    let mut args = vec![
        "-machine".to_string(),
        preset.qemu_machine.clone(),
        "-cpu".to_string(),
        preset.qemu_cpu.clone(),
        "-m".to_string(),
        preset.ram_mb.to_string(),
        "-smp".to_string(),
        preset.cores.max(1).to_string(),
        "-device".to_string(),
        "virtio-gpu-device".to_string(),
        "-device".to_string(),
        "virtio-keyboard-device".to_string(),
    ];

    if headless {
        args.push("-nographic".to_string());
    } else {
        args.push("-display".to_string());
        args.push("default".to_string());
        args.push("-serial".to_string());
        args.push("stdio".to_string());
    }

    if let Some(kernel) = kernel_path {
        args.push("-kernel".to_string());
        args.push(kernel.to_string_lossy().into_owned());

        let append = match boot_mode {
            BootMode::Normal => format!(
                "console=ttyAMA0 root=/dev/vda ro init=/init androidboot.hardware={} androidboot.selinux=permissive",
                preset.codename
            ),
            BootMode::OdinDownloadMode => format!(
                "console=ttyAMA0 androidboot.mode=download androidboot.hardware={}",
                preset.codename
            ),
            BootMode::Recovery => format!(
                "console=ttyAMA0 androidboot.mode=recovery androidboot.hardware={}",
                preset.codename
            ),
            BootMode::Fastboot => format!(
                "console=ttyAMA0 androidboot.mode=fastboot androidboot.hardware={}",
                preset.codename
            ),
        };
        args.push("-append".to_string());
        args.push(append);
    }

    if let Some(system) = system_img {
        args.push("-drive".to_string());
        args.push(format!(
            "if=none,id=sys0,format=raw,file={}",
            system.to_string_lossy()
        ));
        args.push("-device".to_string());
        args.push("virtio-blk-device,drive=sys0".to_string());
    }

    if headless {
        // Explicit stdio serial route for copyable commands when not paired with `-display`.
        if !args.iter().any(|a| a == "-serial") {
            args.push("-serial".to_string());
            args.push("mon:stdio".to_string());
        }
    }

    let display_command = format_shell_command(&binary, &args);
    let pretty_command = format_pretty_command(&binary, &args);

    QemuCommandSpec {
        binary,
        args,
        display_command,
        pretty_command,
        boot_mode,
        has_kernel: kernel_path.is_some(),
        has_system_img: system_img.is_some(),
    }
}

fn shell_escape(arg: &str) -> String {
    if arg.is_empty() {
        return "''".to_string();
    }
    let needs_quote = arg
        .chars()
        .any(|c| c.is_whitespace() || matches!(c, '\'' | '"' | '$' | '`' | '\\' | ';' | '&' | '|'));
    if !needs_quote {
        return arg.to_string();
    }
    format!("'{}'", arg.replace('\'', "'\\''"))
}

fn format_shell_command(binary: &str, args: &[String]) -> String {
    let mut parts = Vec::with_capacity(args.len() + 1);
    parts.push(binary.to_string());
    for arg in args {
        parts.push(shell_escape(arg));
    }
    parts.join(" ")
}

fn format_pretty_command(binary: &str, args: &[String]) -> String {
    let mut lines = vec![binary.to_string()];
    let mut i = 0;
    while i < args.len() {
        if args[i].starts_with('-') && i + 1 < args.len() && !args[i + 1].starts_with('-') {
            lines.push(format!("  {} {}", args[i], shell_escape(&args[i + 1])));
            i += 2;
        } else {
            lines.push(format!("  {}", shell_escape(&args[i])));
            i += 1;
        }
    }
    lines.join(" \\\n")
}

/// Severity/stream tag for captured console lines.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum LogLevel {
    Info,
    Warn,
    Error,
    Kernel,
    Odin,
}

impl LogLevel {
    /// Returns a compact uppercase tag string.
    pub fn as_str(self) -> &'static str {
        match self {
            LogLevel::Info => "INFO",
            LogLevel::Warn => "WARN",
            LogLevel::Error => "ERROR",
            LogLevel::Kernel => "KERNEL",
            LogLevel::Odin => "ODIN",
        }
    }
}

impl fmt::Display for LogLevel {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// Single timestamped entry in the emulator console log.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ConsoleLine {
    pub timestamp_ms: u64,
    pub level: LogLevel,
    pub source: String,
    pub message: String,
}

impl ConsoleLine {
    /// Formats this entry as `[  0.142] [ODIN] odin: message`.
    pub fn format_line(&self) -> String {
        let secs = self.timestamp_ms / 1000;
        let ms = self.timestamp_ms % 1000;
        format!(
            "[{secs:>3}.{ms:03}] [{:<6}] {}: {}",
            self.level.as_str(),
            self.source,
            self.message
        )
    }
}

/// Lifecycle state of [`EmuController`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum EmuStatus {
    Stopped,
    Starting,
    Running { pid: Option<u32>, simulated: bool },
    OdinMode,
    Stopping,
    Error(String),
}

impl EmuStatus {
    /// Returns true while the emulator is starting, running, or in Odin Download Mode.
    pub fn is_active(&self) -> bool {
        matches!(
            self,
            EmuStatus::Starting | EmuStatus::Running { .. } | EmuStatus::OdinMode
        )
    }

    /// Returns a concise UI-friendly status label.
    pub fn label(&self) -> &'static str {
        match self {
            EmuStatus::Stopped => "Stopped",
            EmuStatus::Starting => "Starting",
            EmuStatus::Running { simulated: true, .. } => "Running (Simulated)",
            EmuStatus::Running {
                simulated: false, ..
            } => "Running (QEMU)",
            EmuStatus::OdinMode => "Odin Download Mode",
            EmuStatus::Stopping => "Stopping",
            EmuStatus::Error(_) => "Error",
        }
    }
}

impl fmt::Display for EmuStatus {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            EmuStatus::Error(msg) => write!(f, "Error: {msg}"),
            other => f.write_str(other.label()),
        }
    }
}

struct SharedState {
    status: EmuStatus,
    display_mode: DisplayMode,
    logs: Vec<ConsoleLine>,
    active_preset: Option<DevicePreset>,
    active_command: Option<QemuCommandSpec>,
    firmware_label: Option<String>,
    started_at: Instant,
}

impl SharedState {
    fn new() -> Self {
        Self {
            status: EmuStatus::Stopped,
            display_mode: DisplayMode::PoweredOff,
            logs: Vec::new(),
            active_preset: None,
            active_command: None,
            firmware_label: None,
            started_at: Instant::now(),
        }
    }

    fn push(&mut self, level: LogLevel, source: &str, message: impl Into<String>) {
        let timestamp_ms = self.started_at.elapsed().as_millis() as u64;
        self.logs.push(ConsoleLine {
            timestamp_ms,
            level,
            source: source.to_string(),
            message: message.into(),
        });
    }
}

/// Manages a QEMU child process, Android TouchWiz VM, or simulated Samsung boot stream and shared console logs.
pub struct EmuController {
    state: Arc<Mutex<SharedState>>,
    stop_flag: Arc<AtomicBool>,
    child: Option<Arc<Mutex<Option<Child>>>>,
    live_vm: Option<Arc<LiveQemuVm>>,
    android_vm: Option<Arc<AndroidTouchWizVm>>,
    #[cfg(unix)]
    ranchu_vm: Option<Arc<RanchuOnDeviceVm>>,
    worker: Option<JoinHandle<()>>,
    frame_waker: Option<Arc<dyn Fn() + Send + Sync>>,
}

impl Default for EmuController {
    fn default() -> Self {
        Self::new()
    }
}

impl EmuController {
    /// Creates a new stopped controller.
    pub fn new() -> Self {
        Self {
            state: Arc::new(Mutex::new(SharedState::new())),
            stop_flag: Arc::new(AtomicBool::new(false)),
            child: None,
            live_vm: None,
            android_vm: None,
            #[cfg(unix)]
            ranchu_vm: None,
            worker: None,
            frame_waker: None,
        }
    }

    /// Starts a real multi-version Android TouchWiz VM.
    ///
    /// On desktop hosts this launches `qemu-system-armel-headless` with pure-Rust ADB/gRPC
    /// framebuffer streaming, `logcat` capture, and Emulator Console TCP input. On Android
    /// devices it delegates to [`Self::start_on_device_touchwiz`].
    #[cfg(target_os = "android")]
    pub fn start_android_touchwiz(&mut self, config: AndroidTouchWizConfig) -> Result<(), EmuError> {
        self.start_on_device_touchwiz(config)
    }

    /// Starts a real multi-version Android TouchWiz VM backed by `qemu-system-armel-headless`,
    /// pure-Rust ADB `framebuffer:` streaming, `logcat` capture, and Emulator Console TCP input.
    #[cfg(not(target_os = "android"))]
    pub fn start_android_touchwiz(&mut self, config: AndroidTouchWizConfig) -> Result<(), EmuError> {
        if self.status().is_active() {
            return Err(EmuError::AlreadyRunning);
        }

        #[cfg(unix)]
        if let Some(vm) = self.ranchu_vm.take() {
            vm.stop();
        }

        if let Some(handle) = self.worker.take() {
            let _ = handle.join();
        }

        let stop_flag = Arc::new(AtomicBool::new(false));
        self.stop_flag = Arc::clone(&stop_flag);

        let rom_meta = config.rom.clone();
        let preset = preset_for_android_rom(&rom_meta);

        {
            let mut st = self.lock_state();
            st.started_at = Instant::now();
            st.logs.clear();
            st.status = EmuStatus::Starting;
            st.display_mode = DisplayMode::TouchWizHome;
            st.active_preset = Some(preset);
            st.firmware_label = Some(format!(
                "{} {}",
                rom_meta.model_code, rom_meta.android_version
            ));
            st.push(
                LogLevel::Info,
                "wizard",
                format!(
                    "Launching Android TouchWiz VM: {} {} (Android {}, {}x{} @ {}dpi)",
                    rom_meta.model_code,
                    rom_meta.model_name,
                    rom_meta.android_version,
                    rom_meta.lcd_width,
                    rom_meta.lcd_height,
                    rom_meta.lcd_density
                ),
            );
        }

        let vm = match AndroidTouchWizVm::start(config) {
            Ok(vm) => {
                if let Some(ref waker) = self.frame_waker {
                    vm.set_frame_waker(Arc::clone(waker));
                }
                Arc::new(vm)
            }
            Err(err) => {
                let mut st = self.lock_state();
                st.push(LogLevel::Error, "android", err.to_string());
                st.status = EmuStatus::Error(err.to_string());
                st.display_mode = DisplayMode::PoweredOff;
                return Err(err);
            }
        };

        let pid = vm.pid();
        let spec = vm.command_spec().clone();
        let display_command = spec.display_command.clone();
        let serial = vm.serial().to_string();

        {
            let mut st = self.lock_state();
            st.active_command = Some(spec);
            st.status = EmuStatus::Running {
                pid: Some(pid),
                simulated: false,
            };
            st.push(
                LogLevel::Info,
                "android",
                format!("Android VM started (pid {pid}, serial {serial})"),
            );
            st.push(LogLevel::Info, "wizard", format!("Command: {display_command}"));
        }

        let vm_ref = Arc::clone(&vm);
        let state = Arc::clone(&self.state);
        let watcher = thread::spawn(move || {
            let mut log_cursor = 0usize;
            let mut marked_home = false;
            loop {
                let new_lines = vm_ref.logs_since(log_cursor);
                if !new_lines.is_empty() {
                    log_cursor += new_lines.len();
                    if let Ok(mut st) = state.lock() {
                        st.logs.extend(new_lines);
                    }
                }
                if !marked_home && vm_ref.boot_completed() {
                    marked_home = true;
                    if let Ok(mut st) = state.lock() {
                        st.display_mode = DisplayMode::TouchWizHome;
                    }
                }
                if stop_flag.load(Ordering::Acquire) {
                    let tail = vm_ref.logs_since(log_cursor);
                    if !tail.is_empty()
                        && let Ok(mut st) = state.lock()
                    {
                        st.logs.extend(tail);
                    }
                    break;
                }
                if !vm_ref.is_running() {
                    let tail = vm_ref.logs_since(log_cursor);
                    if let Ok(mut st) = state.lock() {
                        st.logs.extend(tail);
                        st.push(LogLevel::Info, "android", "Android TouchWiz VM exited");
                        st.status = EmuStatus::Stopped;
                        st.display_mode = DisplayMode::PoweredOff;
                    }
                    break;
                }
                thread::sleep(Duration::from_millis(25));
            }
        });

        self.android_vm = Some(vm);
        self.worker = Some(watcher);
        Ok(())
    }

    /// Starts an on-device Android TouchWiz VM backed by bundled `libqemu_exec.so` (`-M ranchu`).
    ///
    /// Stops any existing active or attached VM before launching the new instance.
    #[cfg(unix)]
    pub fn start_on_device_touchwiz(
        &mut self,
        config: AndroidTouchWizConfig,
    ) -> Result<(), EmuError> {
        if self.status().is_active()
            || self.is_live_any()
            || self.child.is_some()
            || self.worker.is_some()
        {
            self.stop();
        }

        if let Some(handle) = self.worker.take() {
            let _ = handle.join();
        }

        let stop_flag = Arc::new(AtomicBool::new(false));
        self.stop_flag = Arc::clone(&stop_flag);

        let rom_meta = config.rom.clone();
        let preset = preset_for_android_rom(&rom_meta);

        {
            let mut st = self.lock_state();
            st.started_at = Instant::now();
            st.logs.clear();
            st.status = EmuStatus::Starting;
            st.display_mode = DisplayMode::TouchWizHome;
            st.active_preset = Some(preset);
            st.active_command = None;
            st.firmware_label = Some(format!(
                "{} {}",
                rom_meta.model_code, rom_meta.android_version
            ));
            st.push(
                LogLevel::Info,
                "wizard",
                format!(
                    "Launching on-device Android TouchWiz VM: {} {} (Android {}, {}x{} @ {}dpi)",
                    rom_meta.model_code,
                    rom_meta.model_name,
                    rom_meta.android_version,
                    rom_meta.lcd_width,
                    rom_meta.lcd_height,
                    rom_meta.lcd_density
                ),
            );
        }

        let vm = match RanchuOnDeviceVm::start(config) {
            Ok(vm) => {
                if let Some(ref waker) = self.frame_waker {
                    vm.set_frame_waker(Arc::clone(waker));
                }
                Arc::new(vm)
            }
            Err(err) => {
                let mut st = self.lock_state();
                st.push(LogLevel::Error, "ranchu", err.to_string());
                st.status = EmuStatus::Error(err.to_string());
                st.display_mode = DisplayMode::PoweredOff;
                return Err(err);
            }
        };

        let pid = vm.pid();
        let spec = vm.command_spec().clone();
        let display_command = spec.display_command.clone();
        let serial = vm.serial().to_string();

        {
            let mut st = self.lock_state();
            st.active_command = Some(spec);
            st.status = EmuStatus::Running {
                pid: Some(pid),
                simulated: false,
            };
            st.push(
                LogLevel::Info,
                "ranchu",
                format!("On-device Ranchu VM started (pid {pid}, serial {serial})"),
            );
            st.push(LogLevel::Info, "wizard", format!("Command: {display_command}"));
        }

        let vm_ref = Arc::clone(&vm);
        let state = Arc::clone(&self.state);
        let watcher = thread::spawn(move || {
            let mut log_cursor = 0usize;
            let mut marked_home = false;
            let drain_logs = |cursor: &mut usize| {
                let count_before = vm_ref.log_count();
                let new_lines = vm_ref.logs_since(*cursor);
                if !new_lines.is_empty() {
                    let dropped = count_before.saturating_sub(*cursor) > new_lines.len();
                    *cursor = if dropped {
                        count_before
                    } else {
                        cursor.saturating_add(new_lines.len())
                    };
                    if let Ok(mut st) = state.lock() {
                        st.logs.extend(new_lines);
                    }
                }
            };
            loop {
                drain_logs(&mut log_cursor);
                if !marked_home && vm_ref.boot_completed() {
                    marked_home = true;
                    if let Ok(mut st) = state.lock() {
                        st.display_mode = DisplayMode::TouchWizHome;
                    }
                }
                if stop_flag.load(Ordering::Acquire) {
                    drain_logs(&mut log_cursor);
                    break;
                }
                if !vm_ref.is_running() {
                    drain_logs(&mut log_cursor);
                    if let Ok(mut st) = state.lock() {
                        st.push(LogLevel::Info, "ranchu", "On-device Android TouchWiz VM exited");
                        st.status = EmuStatus::Stopped;
                        st.display_mode = DisplayMode::PoweredOff;
                    }
                    break;
                }
                thread::sleep(Duration::from_millis(25));
            }
        });

        self.ranchu_vm = Some(vm);
        self.worker = Some(watcher);
        Ok(())
    }

    /// Starts a real live QEMU VM with VNC framebuffer streaming, QMP control, and serial logs.
    pub fn start_live_qemu(&mut self, config: LiveQemuConfig) -> Result<(), EmuError> {
        if self.status().is_active() {
            return Err(EmuError::AlreadyRunning);
        }

        #[cfg(unix)]
        if let Some(vm) = self.ranchu_vm.take() {
            vm.stop();
        }

        if let Some(handle) = self.worker.take() {
            let _ = handle.join();
        }

        let stop_flag = Arc::new(AtomicBool::new(false));
        self.stop_flag = Arc::clone(&stop_flag);

        {
            let mut st = self.lock_state();
            st.started_at = Instant::now();
            st.logs.clear();
            st.status = EmuStatus::Starting;
            st.display_mode = DisplayMode::TouchWizHome;
            st.push(
                LogLevel::Info,
                "wizard",
                format!(
                    "Launching live {} VM ({} MB RAM, {} vCPU, {}x{})",
                    config.arch, config.ram_mb, config.cpus, config.xres, config.yres
                ),
            );
        }

        let vm = match LiveQemuVm::start(config) {
            Ok(vm) => Arc::new(vm),
            Err(err) => {
                let mut st = self.lock_state();
                st.push(LogLevel::Error, "qemu", err.to_string());
                st.status = EmuStatus::Error(err.to_string());
                st.display_mode = DisplayMode::PoweredOff;
                return Err(err);
            }
        };

        let pid = vm.pid();
        let binary = vm.binary().to_string();
        let args = vm.args().to_vec();
        let display_command = format_shell_command(&binary, &args);
        let pretty_command = format_pretty_command(&binary, &args);
        let spec = QemuCommandSpec {
            binary,
            args,
            display_command: display_command.clone(),
            pretty_command,
            boot_mode: BootMode::Normal,
            has_kernel: true,
            has_system_img: false,
        };

        {
            let mut st = self.lock_state();
            st.active_command = Some(spec);
            st.status = EmuStatus::Running {
                pid: Some(pid),
                simulated: false,
            };
            st.push(
                LogLevel::Info,
                "qemu",
                format!(
                    "Live QEMU started (pid {pid}, VNC :{}, QMP :{})",
                    vm.vnc_port(),
                    vm.qmp_port()
                ),
            );
            st.push(LogLevel::Info, "wizard", format!("Command: {display_command}"));
        }

        let vm_ref = Arc::clone(&vm);
        let state = Arc::clone(&self.state);
        let watcher = thread::spawn(move || {
            let mut log_cursor = 0usize;
            loop {
                let new_lines = vm_ref.logs_since(log_cursor);
                if !new_lines.is_empty() {
                    log_cursor += new_lines.len();
                    if let Ok(mut st) = state.lock() {
                        st.logs.extend(new_lines);
                    }
                }
                if stop_flag.load(Ordering::Acquire) {
                    break;
                }
                if !vm_ref.is_alive() {
                    let tail = vm_ref.logs_since(log_cursor);
                    if let Ok(mut st) = state.lock() {
                        st.logs.extend(tail);
                        st.push(LogLevel::Info, "qemu", "Live QEMU VM exited");
                        st.status = EmuStatus::Stopped;
                        st.display_mode = DisplayMode::PoweredOff;
                    }
                    break;
                }
                thread::sleep(Duration::from_millis(40));
            }
        });

        self.live_vm = Some(vm);
        self.worker = Some(watcher);
        Ok(())
    }

    /// Starts an emulation session from an [`EmuLaunchConfig`].
    pub fn start(&mut self, config: EmuLaunchConfig) -> Result<(), EmuError> {
        let mut preset = find_preset(&config.preset_model)
            .ok_or_else(|| EmuError::UnknownPreset(config.preset_model.clone()))?;

        if let Some(ram) = config.ram_mb_override {
            preset.ram_mb = ram.max(64);
        }
        if let Some(cores) = config.cores_override {
            preset.cores = cores.clamp(1, 8);
        }

        if self.status().is_active() {
            return Err(EmuError::AlreadyRunning);
        }

        #[cfg(unix)]
        if let Some(vm) = self.ranchu_vm.take() {
            vm.stop();
        }

        // Reap any finished worker handle from a previous run.
        if let Some(handle) = self.worker.take() {
            let _ = handle.join();
        }

        let cmd_spec = build_command_with_display(
            &preset,
            config.kernel_path.as_deref(),
            config.system_img.as_deref(),
            config.boot_mode,
            config.headless,
        );

        let stop_flag = Arc::new(AtomicBool::new(false));
        self.stop_flag = Arc::clone(&stop_flag);

        {
            let mut st = self.lock_state();
            st.started_at = Instant::now();
            st.logs.clear();
            st.status = EmuStatus::Starting;
            st.display_mode = config.boot_mode.initial_display_mode();
            st.active_preset = Some(preset.clone());
            st.active_command = Some(cmd_spec.clone());
            st.firmware_label = config.firmware_label.clone();
            st.push(
                LogLevel::Info,
                "wizard",
                format!(
                    "Launching {} ({}) — {} / {}",
                    preset.name, preset.model, preset.arch, config.boot_mode
                ),
            );
            st.push(
                LogLevel::Info,
                "wizard",
                format!("Command: {}", cmd_spec.display_command),
            );
        }

        if let Some(kernel) = config.kernel_path.as_deref() {
            if !kernel.exists() {
                let err = EmuError::KernelNotFound(kernel.to_path_buf());
                let mut st = self.lock_state();
                st.push(LogLevel::Error, "wizard", err.to_string());
                st.status = EmuStatus::Error(err.to_string());
                return Err(err);
            }
            let caps = detect_qemu();
            if caps.supports(preset.arch) {
                return self.spawn_qemu_process(cmd_spec, config.boot_mode, stop_flag);
            }
            self.push_log(
                LogLevel::Warn,
                "wizard",
                format!(
                    "{} not found on PATH — falling back to structured boot simulation",
                    cmd_spec.binary
                ),
            );
        }

        self.spawn_simulated_boot(preset, config, stop_flag);
        Ok(())
    }

    /// Convenience helper to start a preset in simulated boot mode.
    pub fn start_preset(
        &mut self,
        preset: &DevicePreset,
        boot_mode: BootMode,
    ) -> Result<(), EmuError> {
        let mut cfg = EmuLaunchConfig::for_preset(&preset.model, boot_mode);
        cfg.ram_mb_override = Some(preset.ram_mb);
        cfg.cores_override = Some(preset.cores);
        self.start(cfg)
    }

    fn spawn_qemu_process(
        &mut self,
        spec: QemuCommandSpec,
        boot_mode: BootMode,
        stop_flag: Arc<AtomicBool>,
    ) -> Result<(), EmuError> {
        let mut proc_cmd = Command::new(&spec.binary);
        configure_hidden_command(&mut proc_cmd);
        proc_cmd
            .args(&spec.args)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());

        let mut child = proc_cmd.spawn().map_err(|source| {
            let msg = format!("failed to spawn {}: {source}", spec.binary);
            let mut st = self.lock_state();
            st.push(LogLevel::Error, "qemu", msg.clone());
            st.status = EmuStatus::Error(msg);
            EmuError::SpawnFailed {
                binary: spec.binary.clone(),
                source,
            }
        })?;

        let pid = child.id();
        let stdout = child.stdout.take();
        let stderr = child.stderr.take();
        let child_slot = Arc::new(Mutex::new(Some(child)));
        self.child = Some(Arc::clone(&child_slot));

        {
            let mut st = self.lock_state();
            st.status = if boot_mode == BootMode::OdinDownloadMode {
                EmuStatus::OdinMode
            } else {
                EmuStatus::Running {
                    pid: Some(pid),
                    simulated: false,
                }
            };
            st.push(
                LogLevel::Info,
                "qemu",
                format!("Spawned {} (pid {pid})", spec.binary),
            );
        }

        if let Some(out) = stdout {
            let state = Arc::clone(&self.state);
            thread::spawn(move || {
                for line in BufReader::new(out).lines().map_while(Result::ok) {
                    if let Ok(mut st) = state.lock() {
                        st.push(LogLevel::Kernel, "qemu", line);
                    }
                }
            });
        }

        if let Some(err) = stderr {
            let state = Arc::clone(&self.state);
            thread::spawn(move || {
                for line in BufReader::new(err).lines().map_while(Result::ok) {
                    if let Ok(mut st) = state.lock() {
                        let lvl = if line.to_ascii_lowercase().contains("error") {
                            LogLevel::Error
                        } else {
                            LogLevel::Warn
                        };
                        st.push(lvl, "qemu-err", line);
                    }
                }
            });
        }

        let state = Arc::clone(&self.state);
        self.worker = Some(thread::spawn(move || {
            loop {
                if stop_flag.load(Ordering::Acquire) {
                    break;
                }
                let exit_status = child_slot
                    .lock()
                    .ok()
                    .and_then(|mut guard| guard.as_mut().and_then(|c| c.try_wait().ok().flatten()));
                if let Some(status) = exit_status {
                    if let Ok(mut guard) = child_slot.lock() {
                        *guard = None;
                    }
                    if let Ok(mut st) = state.lock() {
                        if status.success() {
                            st.push(LogLevel::Info, "qemu", format!("Process exited ({status})"));
                            st.status = EmuStatus::Stopped;
                        } else {
                            let msg = format!("QEMU exited with status {status}");
                            st.push(LogLevel::Warn, "qemu", msg.clone());
                            st.status = EmuStatus::Stopped;
                        }
                        st.display_mode = DisplayMode::PoweredOff;
                    }
                    break;
                }
                thread::sleep(Duration::from_millis(25));
            }
        }));

        Ok(())
    }

    fn spawn_simulated_boot(
        &mut self,
        preset: DevicePreset,
        config: EmuLaunchConfig,
        stop_flag: Arc<AtomicBool>,
    ) {
        let state = Arc::clone(&self.state);
        let delay = Duration::from_millis(config.step_delay_ms);

        self.worker = Some(thread::spawn(move || {
            let steps = build_boot_sequence(&preset, &config);
            for (level, source, message, next_display) in steps {
                if stop_flag.load(Ordering::Acquire) {
                    return;
                }
                if !delay.is_zero() {
                    let mut waited = Duration::ZERO;
                    while waited < delay {
                        if stop_flag.load(Ordering::Acquire) {
                            return;
                        }
                        let chunk = Duration::from_millis(10).min(delay - waited);
                        thread::sleep(chunk);
                        waited += chunk;
                    }
                }
                if stop_flag.load(Ordering::Acquire) {
                    return;
                }
                if let Ok(mut st) = state.lock() {
                    st.push(level, source, message);
                    if let Some(dm) = next_display {
                        st.display_mode = dm;
                    }
                }
            }

            if stop_flag.load(Ordering::Acquire) {
                return;
            }
            if let Ok(mut st) = state.lock() {
                st.status = match config.boot_mode {
                    BootMode::OdinDownloadMode => EmuStatus::OdinMode,
                    BootMode::Normal | BootMode::Recovery | BootMode::Fastboot => {
                        EmuStatus::Running {
                            pid: None,
                            simulated: true,
                        }
                    }
                };
            }
        }));
    }

    /// Stops any running QEMU child process or simulated boot stream and powers off the display.
    pub fn stop(&mut self) {
        self.stop_flag.store(true, Ordering::Release);

        let was_active = {
            let mut st = self.lock_state();
            let active = st.status.is_active();
            if active {
                st.status = EmuStatus::Stopping;
            }
            active
        };

        if let Some(vm) = self.android_vm.take() {
            vm.stop();
        }

        #[cfg(unix)]
        if let Some(vm) = self.ranchu_vm.take() {
            vm.stop();
        }

        if let Some(vm) = self.live_vm.take() {
            vm.stop();
        }

        if let Some(child_slot) = self.child.take()
            && let Ok(mut guard) = child_slot.lock()
            && let Some(mut child) = guard.take()
        {
            let _ = child.kill();
            let _ = child.wait();
        }

        if let Some(handle) = self.worker.take() {
            let _ = handle.join();
        }

        let mut st = self.lock_state();
        if was_active {
            st.push(LogLevel::Info, "wizard", "Emulator stopped");
        }
        st.status = EmuStatus::Stopped;
        st.display_mode = DisplayMode::PoweredOff;
    }

    /// Returns true if this controller is currently backed by a live QEMU VM.
    pub fn is_live_qemu(&self) -> bool {
        self.live_vm.is_some()
    }

    /// Returns true if this controller is currently backed by a live Android TouchWiz VM.
    pub fn is_android_touchwiz(&self) -> bool {
        if self.android_vm.is_some() {
            return true;
        }
        #[cfg(unix)]
        if self.ranchu_vm.is_some() {
            return true;
        }
        false
    }

    /// Returns true if either a live QEMU VM or a live Android TouchWiz VM is attached.
    pub fn is_live_any(&self) -> bool {
        self.live_vm.is_some() || self.is_android_touchwiz()
    }

    /// Returns true if the attached Android TouchWiz VM has completed boot (`sys.boot_completed=1`).
    pub fn android_boot_completed(&self) -> bool {
        if let Some(vm) = &self.android_vm {
            return vm.boot_completed();
        }
        #[cfg(unix)]
        if let Some(vm) = &self.ranchu_vm {
            return vm.boot_completed();
        }
        false
    }

    /// Returns the human-readable boot stage for the attached Android TouchWiz VM, if any.
    pub fn android_boot_stage(&self) -> Option<String> {
        if let Some(vm) = &self.android_vm {
            return Some(vm.boot_stage());
        }
        #[cfg(unix)]
        if let Some(vm) = &self.ranchu_vm {
            return Some(vm.boot_stage());
        }
        None
    }

    /// Returns the ADB serial (e.g., `"emulator-5554"`) for the attached Android TouchWiz VM.
    pub fn android_serial(&self) -> Option<String> {
        if let Some(vm) = &self.android_vm {
            return Some(vm.serial().to_string());
        }
        #[cfg(unix)]
        if let Some(vm) = &self.ranchu_vm {
            return Some(vm.serial().to_string());
        }
        None
    }

    /// Returns the active [`AndroidRomSpec`] if an Android TouchWiz VM is attached.
    pub fn active_android_rom(&self) -> Option<AndroidRomSpec> {
        if let Some(vm) = &self.android_vm {
            return Some(vm.rom_spec().clone());
        }
        #[cfg(unix)]
        if let Some(vm) = &self.ranchu_vm {
            return Some(vm.rom_spec().clone());
        }
        None
    }

    /// Registers a wakeup callback invoked immediately whenever a live framebuffer arrives.
    pub fn set_frame_waker(&mut self, waker: Arc<dyn Fn() + Send + Sync>) {
        if let Some(vm) = &self.android_vm {
            vm.set_frame_waker(Arc::clone(&waker));
        }
        #[cfg(unix)]
        if let Some(vm) = &self.ranchu_vm {
            vm.set_frame_waker(Arc::clone(&waker));
        }
        self.frame_waker = Some(waker);
    }

    /// Returns the live measured FPS over the trailing 1-second window, if an Android VM is running.
    pub fn live_fps(&self) -> Option<f32> {
        if let Some(vm) = &self.android_vm {
            return Some(vm.live_fps());
        }
        #[cfg(unix)]
        if let Some(vm) = &self.ranchu_vm {
            return Some(vm.live_fps());
        }
        None
    }

    /// Returns the active framebuffer transport for the attached Android TouchWiz VM, if any.
    pub fn android_frame_transport(&self) -> Option<FrameTransport> {
        if let Some(vm) = &self.android_vm {
            return Some(vm.frame_transport());
        }
        #[cfg(unix)]
        if let Some(vm) = &self.ranchu_vm {
            return Some(vm.frame_transport());
        }
        None
    }

    /// Returns the effective `-gpu <mode>` used by the attached Android TouchWiz VM, if any.
    pub fn android_gpu_mode(&self) -> Option<String> {
        if let Some(vm) = &self.android_vm {
            return Some(vm.gpu_mode().to_string());
        }
        #[cfg(unix)]
        if let Some(vm) = &self.ranchu_vm {
            return Some(vm.gpu_mode().to_string());
        }
        None
    }

    /// Returns the live `(frame_count, framebuffer)` snapshot if a live VM is running.
    pub fn live_framebuffer(&self) -> Option<(u64, Framebuffer)> {
        if let Some(vm) = &self.android_vm {
            return Some(vm.framebuffer());
        }
        #[cfg(unix)]
        if let Some(vm) = &self.ranchu_vm {
            return Some(vm.framebuffer());
        }
        self.live_vm.as_ref().map(|vm| vm.framebuffer())
    }

    /// Returns a zero-copy `(frame_count, width, height, Arc<[u8]>)` snapshot if a live VM is running.
    pub fn live_framebuffer_shared(&self) -> Option<(u64, u32, u32, Arc<[u8]>)> {
        if let Some(vm) = &self.android_vm {
            return Some(vm.live_framebuffer_shared());
        }
        #[cfg(unix)]
        if let Some(vm) = &self.ranchu_vm {
            return Some(vm.live_framebuffer_shared());
        }
        self.live_vm.as_ref().map(|vm| {
            let (count, fb) = vm.framebuffer();
            (count, fb.width, fb.height, Arc::from(fb.pixels))
        })
    }

    /// Forwards a normalized touch/pointer event (`nx`, `ny` in `0.0..=1.0`) to the live VM.
    pub fn send_touch(&self, nx: f32, ny: f32, pressed: bool) -> Result<(), EmuError> {
        if let Some(vm) = &self.android_vm {
            return vm.send_touch_normalized(nx, ny, pressed);
        }
        #[cfg(unix)]
        if let Some(vm) = &self.ranchu_vm {
            return vm.send_touch_normalized(nx, ny, pressed);
        }
        let vm = self
            .live_vm
            .as_ref()
            .ok_or_else(|| EmuError::QemuUnavailable("no live QEMU VM running".into()))?;
        vm.send_touch_normalized(nx, ny, pressed)?;
        Ok(())
    }

    /// Enqueues an atomic X11 keysym tap (`DOWN` -> `25ms` -> `UP`) on the live VM.
    pub fn tap_key(&self, keysym: u32) -> Result<(), EmuError> {
        if let Some(vm) = &self.android_vm {
            return vm.tap_key(keysym);
        }
        #[cfg(unix)]
        if let Some(vm) = &self.ranchu_vm {
            return vm.tap_key(keysym);
        }
        let vm = self
            .live_vm
            .as_ref()
            .ok_or_else(|| EmuError::QemuUnavailable("no live QEMU VM running".into()))?;
        vm.send_key(keysym, true)?;
        vm.send_key(keysym, false)?;
        Ok(())
    }

    /// Forwards an X11 keysym press/release event to the live VM.
    pub fn send_key(&self, keysym: u32, down: bool) -> Result<(), EmuError> {
        if let Some(vm) = &self.android_vm {
            return vm.send_key(keysym, down);
        }
        #[cfg(unix)]
        if let Some(vm) = &self.ranchu_vm {
            return vm.send_key(keysym, down);
        }
        let vm = self
            .live_vm
            .as_ref()
            .ok_or_else(|| EmuError::QemuUnavailable("no live QEMU VM running".into()))?;
        vm.send_key(keysym, down)?;
        Ok(())
    }

    /// Simulates an incoming GSM voice call on the live Android TouchWiz VM.
    pub fn send_incoming_call(&self, number: &str) -> Result<(), EmuError> {
        if let Some(vm) = &self.android_vm {
            return vm.send_incoming_call(number);
        }
        #[cfg(unix)]
        if self.ranchu_vm.is_some() {
            return Err(EmuError::AndroidError(
                "telephony console is unavailable on on-device Ranchu VM".into(),
            ));
        }
        Err(EmuError::AndroidError("no live Android TouchWiz VM running".into()))
    }

    /// Cancels or hangs up an active GSM voice call on the live Android TouchWiz VM.
    pub fn cancel_call(&self, number: &str) -> Result<(), EmuError> {
        if let Some(vm) = &self.android_vm {
            return vm.cancel_call(number);
        }
        #[cfg(unix)]
        if self.ranchu_vm.is_some() {
            return Err(EmuError::AndroidError(
                "telephony console is unavailable on on-device Ranchu VM".into(),
            ));
        }
        Err(EmuError::AndroidError("no live Android TouchWiz VM running".into()))
    }

    /// Simulates an incoming SMS message on the live Android TouchWiz VM.
    pub fn send_sms(&self, sender: &str, message: &str) -> Result<(), EmuError> {
        if let Some(vm) = &self.android_vm {
            return vm.send_sms(sender, message);
        }
        #[cfg(unix)]
        if self.ranchu_vm.is_some() {
            return Err(EmuError::AndroidError(
                "telephony console is unavailable on on-device Ranchu VM".into(),
            ));
        }
        Err(EmuError::AndroidError("no live Android TouchWiz VM running".into()))
    }

    /// Queries the live VM runstate via QMP, if a live QEMU VM is running.
    pub fn qmp_status(&self) -> Option<Result<String, EmuError>> {
        self.live_vm.as_ref().map(|vm| vm.qmp_status())
    }

    /// Returns the current lifecycle status.
    pub fn status(&self) -> EmuStatus {
        self.lock_state().status.clone()
    }

    /// Returns true while starting, running, or waiting in Odin Download Mode.
    pub fn is_running(&self) -> bool {
        self.status().is_active()
    }

    /// Returns the active display mode.
    pub fn display_mode(&self) -> DisplayMode {
        self.lock_state().display_mode
    }

    /// Overrides the active display mode (e.g., switching live view from the UI).
    pub fn set_display_mode(&self, mode: DisplayMode) {
        self.lock_state().display_mode = mode;
    }

    /// Returns the currently selected device preset, if any.
    pub fn active_preset(&self) -> Option<DevicePreset> {
        self.lock_state().active_preset.clone()
    }

    /// Returns the generated QEMU command specification for the current session.
    pub fn active_command(&self) -> Option<QemuCommandSpec> {
        self.lock_state().active_command.clone()
    }

    /// Returns a snapshot of all captured console lines.
    pub fn logs(&self) -> Vec<ConsoleLine> {
        self.lock_state().logs.clone()
    }

    /// Returns console lines appended at or after `index`.
    pub fn logs_since(&self, index: usize) -> Vec<ConsoleLine> {
        let st = self.lock_state();
        if index >= st.logs.len() {
            return Vec::new();
        }
        st.logs[index..].to_vec()
    }

    /// Returns the number of captured console lines.
    pub fn log_count(&self) -> usize {
        self.lock_state().logs.len()
    }

    /// Clears all captured console lines.
    pub fn clear_logs(&self) {
        self.lock_state().logs.clear();
    }

    /// Appends a custom console entry.
    pub fn push_log(&self, level: LogLevel, source: &str, message: impl Into<String>) {
        self.lock_state().push(level, source, message);
    }

    /// Renders the current display mode into a framebuffer of size `width × height`.
    ///
    /// When a live Android TouchWiz VM is attached, returns its latest ADB framebuffer once
    /// frame 1 has arrived, or a clean blank `DisplayMode::TouchWizHome` screen during early boot.
    /// When a live QEMU VM is attached, returns its latest streamed VNC framebuffer directly.
    pub fn render_framebuffer(&self, width: u32, height: u32) -> Option<Framebuffer> {
        if let Some(vm) = &self.android_vm {
            let (frame_count, fb) = vm.framebuffer();
            if frame_count > 0 {
                return Some(fb);
            }
            let st = self.lock_state();
            let preset = st.active_preset.as_ref()?;
            return Some(DisplayMode::TouchWizHome.render_with_meta(
                preset,
                width,
                height,
                st.firmware_label.as_deref(),
            ));
        }
        #[cfg(unix)]
        if let Some(vm) = &self.ranchu_vm {
            let (frame_count, fb) = vm.framebuffer();
            if frame_count > 0 {
                return Some(fb);
            }
            let st = self.lock_state();
            let preset = st.active_preset.as_ref()?;
            return Some(DisplayMode::TouchWizHome.render_with_meta(
                preset,
                width,
                height,
                st.firmware_label.as_deref(),
            ));
        }
        if let Some(vm) = &self.live_vm {
            return Some(vm.framebuffer().1);
        }
        let st = self.lock_state();
        let preset = st.active_preset.as_ref()?;
        Some(st.display_mode.render_with_meta(
            preset,
            width,
            height,
            st.firmware_label.as_deref(),
        ))
    }

    fn lock_state(&self) -> std::sync::MutexGuard<'_, SharedState> {
        self.state
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }
}

impl Drop for EmuController {
    fn drop(&mut self) {
        self.stop();
    }
}

fn preset_for_android_rom(rom_meta: &AndroidRomSpec) -> DevicePreset {
    find_preset(&rom_meta.model_code).unwrap_or_else(|| DevicePreset {
        model: rom_meta.model_code.clone(),
        name: rom_meta.model_name.clone(),
        codename: rom_meta.model_code.to_ascii_lowercase(),
        soc: "ARMv7 Ranchu".to_string(),
        arch: Arch::Arm32,
        cpu: "Cortex-A8".to_string(),
        qemu_cpu: "cortex-a8".to_string(),
        cores: 1,
        ram_mb: rom_meta.ram_mb,
        screen_width: rom_meta.lcd_width,
        screen_height: rom_meta.lcd_height,
        touchwiz_version: rom_meta
            .touchwiz_version
            .clone()
            .unwrap_or_else(|| "TouchWiz".to_string()),
        android_version: rom_meta.android_version.clone(),
        color_name: "Black".to_string(),
        accent_hex: "#1c2d42".to_string(),
        qemu_machine: "ranchu".to_string(),
        bootloader: "sboot".to_string(),
        knox_supported: false,
    })
}

type BootStep = (LogLevel, &'static str, String, Option<DisplayMode>);

fn build_boot_sequence(preset: &DevicePreset, config: &EmuLaunchConfig) -> Vec<BootStep> {
    let bl = if preset.bootloader == "aboot" {
        "aboot"
    } else {
        "sboot"
    };
    let pda = config
        .pda_version
        .clone()
        .or_else(|| config.firmware_label.clone())
        .unwrap_or_else(|| format!("{}XXUGNA8", preset.model.replace('-', "")));
    let csc = config.csc_code.clone().unwrap_or_else(|| "BTU".to_string());

    let mut steps: Vec<BootStep> = vec![
        (
            LogLevel::Info,
            bl,
            format!(
                "{bl} stage-1 initialized ({}, {} {} cores)",
                preset.soc, preset.cpu, preset.cores
            ),
            Some(DisplayMode::TouchWizHome),
        ),
        (
            LogLevel::Info,
            bl,
            format!(
                "DRAM calibration OK: {} MB LPDDR ({})",
                preset.ram_mb, preset.codename
            ),
            None,
        ),
        (
            LogLevel::Info,
            bl,
            format!(
                "eMMC GPT verified — PIT table intact (PDA={pda}, CSC={csc})"
            ),
            None,
        ),
    ];

    if preset.knox_supported {
        steps.push((
            LogLevel::Info,
            bl,
            "KNOX WARRANTY VOID: 0 (0x0000) — SECUREBOOT ENABLE".to_string(),
            None,
        ));
    }

    match config.boot_mode {
        BootMode::OdinDownloadMode => {
            steps.extend([
                (
                    LogLevel::Odin,
                    "odin",
                    "Boot reason: KEY_VOLUMEDOWN + KEY_HOME + KEY_POWER".to_string(),
                    Some(DisplayMode::OdinDownloadMode),
                ),
                (
                    LogLevel::Odin,
                    "odin",
                    format!("ODIN MODE | PRODUCT NAME: {}", preset.model),
                    None,
                ),
                (
                    LogLevel::Odin,
                    "odin",
                    "CURRENT BINARY: Samsung Official | SYSTEM STATUS: Official".to_string(),
                    None,
                ),
                (
                    LogLevel::Odin,
                    "odin",
                    "USB gadget initialized — ODIN protocol v3.10 listening".to_string(),
                    None,
                ),
                (
                    LogLevel::Odin,
                    "odin",
                    "Downloading... Do not turn off target!!".to_string(),
                    None,
                ),
            ]);
        }
        BootMode::Normal => {
            steps.extend([
                (
                    LogLevel::Kernel,
                    "kernel",
                    format!(
                        "Booting Linux on {} ({}) [VirtIO MMIO]",
                        preset.qemu_machine, preset.arch
                    ),
                    None,
                ),
                (
                    LogLevel::Kernel,
                    "kernel",
                    format!(
                        "virtio-gpu-device: framebuffer {}x{} RGBA8 ready",
                        preset.screen_width, preset.screen_height
                    ),
                    None,
                ),
                (
                    LogLevel::Kernel,
                    "kernel",
                    "EXT4-fs (vda): mounted /system, /cache, /data".to_string(),
                    None,
                ),
                (
                    LogLevel::Info,
                    "touchwiz",
                    format!(
                        "Starting Android {} runtime (Zygote / SystemServer)",
                        preset.android_version
                    ),
                    None,
                ),
                (
                    LogLevel::Info,
                    "touchwiz",
                    format!("{} launcher ready — home screen active", preset.touchwiz_version),
                    Some(DisplayMode::TouchWizHome),
                ),
            ]);
        }
        BootMode::Recovery => {
            steps.extend([
                (
                    LogLevel::Kernel,
                    "kernel",
                    "Booting recovery image (ramdisk + VirtIO console)".to_string(),
                    None,
                ),
                (
                    LogLevel::Info,
                    "recovery",
                    format!("Android system recovery <3e> — {}", preset.model),
                    None,
                ),
                (
                    LogLevel::Warn,
                    "recovery",
                    "Waiting for adb sideload or menu selection".to_string(),
                    None,
                ),
            ]);
        }
        BootMode::Fastboot => {
            steps.extend([
                (
                    LogLevel::Info,
                    "aboot",
                    format!("FASTBOOT mode enabled on {} ({})", preset.model, preset.codename),
                    None,
                ),
                (
                    LogLevel::Info,
                    "aboot",
                    "USB fastboot gadget ready — awaiting host commands".to_string(),
                    None,
                ),
            ]);
        }
    }

    steps
}
