//! Real end-to-end QEMU runner combining live serial logs, VNC framebuffer streaming, and QMP control.

use std::io::{self, BufRead, BufReader};
use std::net::TcpListener;
use std::path::PathBuf;
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicBool, AtomicU16, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use crate::framebuffer::Framebuffer;
use crate::presets::{Arch, DevicePreset};
use crate::qemu::{ConsoleLine, EmuError, LogLevel, configure_hidden_command, detect_qemu};
use crate::qmp::QmpClient;
use crate::vnc::VncClient;

const VNC_PORT_BASE: u16 = 5900;
const VNC_PROBE_START: u16 = 5920;
const VNC_PROBE_COUNT: u16 = 80; // 5920..=5999
const CONNECT_TIMEOUT: Duration = Duration::from_secs(10);

static NEXT_VNC_OFFSET: AtomicU16 = AtomicU16::new(0);

/// Configuration for launching a real live QEMU VM with VirtIO GPU, input, VNC, and QMP.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LiveQemuConfig {
    pub arch: Arch,
    pub cpus: u8,
    pub ram_mb: u32,
    pub xres: u32,
    pub yres: u32,
    pub kernel_path: PathBuf,
    pub initrd_path: Option<PathBuf>,
    pub kernel_cmdline: String,
    pub virtio_disk_path: Option<PathBuf>,
    pub extra_args: Vec<String>,
}

impl LiveQemuConfig {
    /// Builds a live ARM64 VirtIO config suitable for booting a Linux kernel + initramfs.
    pub fn default_arm64(kernel_path: PathBuf, initrd_path: Option<PathBuf>) -> Self {
        Self {
            arch: Arch::Arm64,
            cpus: 2,
            ram_mb: 512,
            xres: 720,
            yres: 1280,
            kernel_path,
            initrd_path,
            kernel_cmdline: "console=ttyAMA0 earlycon".to_string(),
            virtio_disk_path: None,
            extra_args: Vec::new(),
        }
    }

    /// Derives a live QEMU config from a [`DevicePreset`] and kernel/initrd paths.
    pub fn for_preset(
        preset: &DevicePreset,
        kernel_path: PathBuf,
        initrd_path: Option<PathBuf>,
    ) -> Self {
        Self {
            arch: preset.arch,
            cpus: preset.cores.clamp(1, 4),
            ram_mb: preset.ram_mb.clamp(256, 2048),
            xres: preset.screen_width.max(320),
            yres: preset.screen_height.max(240),
            kernel_path,
            initrd_path,
            kernel_cmdline: format!("console=ttyAMA0 earlycon androidboot.hardware={}", preset.codename),
            virtio_disk_path: None,
            extra_args: Vec::new(),
        }
    }

    /// Returns the QEMU binary name (`qemu-system-aarch64` or `qemu-system-arm`).
    pub fn binary(&self) -> &'static str {
        self.arch.qemu_binary()
    }

    /// Constructs the full QEMU argument vector for the given VNC display index and QMP port.
    pub fn build_qemu_args(&self, vnc_display: u16, qmp_port: u16) -> Vec<String> {
        let cpu = match self.arch {
            Arch::Arm64 => "cortex-a53",
            Arch::Arm32 => "cortex-a15",
        };
        let mut args = vec![
            "-machine".to_string(),
            "virt".to_string(),
            "-cpu".to_string(),
            cpu.to_string(),
            "-m".to_string(),
            self.ram_mb.max(64).to_string(),
            "-smp".to_string(),
            self.cpus.max(1).to_string(),
            "-kernel".to_string(),
            self.kernel_path.to_string_lossy().into_owned(),
        ];

        if let Some(ref initrd) = self.initrd_path {
            args.push("-initrd".to_string());
            args.push(initrd.to_string_lossy().into_owned());
        }

        if !self.kernel_cmdline.is_empty() {
            args.push("-append".to_string());
            args.push(self.kernel_cmdline.clone());
        }

        args.extend([
            "-device".to_string(),
            format!(
                "virtio-gpu-pci,xres={},yres={}",
                self.xres.max(64),
                self.yres.max(64)
            ),
            "-device".to_string(),
            "virtio-keyboard-pci".to_string(),
            "-device".to_string(),
            "virtio-tablet-pci".to_string(),
        ]);

        if let Some(ref disk) = self.virtio_disk_path {
            args.push("-drive".to_string());
            args.push(format!(
                "if=none,id=fw0,file={},format=raw",
                disk.to_string_lossy()
            ));
            args.push("-device".to_string());
            args.push("virtio-blk-pci,drive=fw0".to_string());
        }

        args.extend([
            "-vnc".to_string(),
            format!("127.0.0.1:{vnc_display}"),
            "-qmp".to_string(),
            format!("tcp:127.0.0.1:{qmp_port},server=on,wait=off"),
            "-serial".to_string(),
            "stdio".to_string(),
            "-monitor".to_string(),
            "none".to_string(),
            "-no-reboot".to_string(),
        ]);

        args.extend(self.extra_args.iter().cloned());
        args
    }
}

/// Searches for a default cached ARM64 guest kernel and initramfs on this host.
///
/// Prefers `wizard-initramfs.cpio.gz` when present, falling back to `initramfs-virt`.
pub fn default_guest_paths() -> Option<(PathBuf, PathBuf)> {
    let mut candidate_dirs = vec![PathBuf::from("/home/atlas/.cache/wizard-guest")];
    if let Some(home) = std::env::var_os("HOME") {
        let dir = PathBuf::from(home).join(".cache/wizard-guest");
        if !candidate_dirs.contains(&dir) {
            candidate_dirs.push(dir);
        }
    }

    for dir in candidate_dirs {
        let kernel = dir.join("vmlinuz-virt");
        if !kernel.is_file() {
            continue;
        }
        let custom_initrd = dir.join("wizard-initramfs.cpio.gz");
        if custom_initrd.is_file() {
            return Some((kernel, custom_initrd));
        }
        let fallback_initrd = dir.join("initramfs-virt");
        if fallback_initrd.is_file() {
            return Some((kernel, fallback_initrd));
        }
    }
    None
}

/// Running QEMU virtual machine with live VNC framebuffer streaming, QMP control, and serial logs.
pub struct LiveQemuVm {
    pid: u32,
    vnc_port: u16,
    qmp_port: u16,
    args: Vec<String>,
    binary: String,
    child: Mutex<Option<Child>>,
    vnc: VncClient,
    qmp: QmpClient,
    logs: Arc<Mutex<Vec<ConsoleLine>>>,
    reader_handles: Mutex<Vec<JoinHandle<()>>>,
    stopped: AtomicBool,
}

impl LiveQemuVm {
    /// Spawns a real QEMU process, attaches serial log readers, and connects QMP + VNC.
    pub fn start(config: LiveQemuConfig) -> Result<Self, EmuError> {
        if !config.kernel_path.exists() {
            return Err(EmuError::KernelNotFound(config.kernel_path));
        }
        if let Some(ref initrd) = config.initrd_path
            && !initrd.exists()
        {
            return Err(EmuError::KernelNotFound(initrd.clone()));
        }

        let binary = config.binary().to_string();
        let caps = detect_qemu();
        if !caps.supports(config.arch) {
            return Err(EmuError::QemuUnavailable(binary));
        }

        let (vnc_display, vnc_port) = pick_free_vnc_port()?;
        let qmp_port = pick_free_ephemeral_port(Some(vnc_port))?;
        let args = config.build_qemu_args(vnc_display, qmp_port);

        let mut child_cmd = Command::new(&binary);
        configure_hidden_command(&mut child_cmd);
        let mut child = child_cmd
            .args(&args)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .map_err(|source| EmuError::SpawnFailed {
                binary: binary.clone(),
                source,
            })?;

        let pid = child.id();
        let stdout = child.stdout.take();
        let stderr = child.stderr.take();
        let started_at = Instant::now();
        let logs = Arc::new(Mutex::new(Vec::new()));
        let mut reader_handles = Vec::new();

        if let Some(out) = stdout {
            let log_buf = Arc::clone(&logs);
            reader_handles.push(thread::spawn(move || {
                for line in BufReader::new(out).lines().map_while(Result::ok) {
                    let clean = line.trim_end_matches('\r').to_string();
                    let timestamp_ms = started_at.elapsed().as_millis() as u64;
                    if let Ok(mut buf) = log_buf.lock() {
                        buf.push(ConsoleLine {
                            timestamp_ms,
                            level: LogLevel::Kernel,
                            source: "serial".to_string(),
                            message: clean,
                        });
                    }
                }
            }));
        }

        if let Some(err) = stderr {
            let log_buf = Arc::clone(&logs);
            reader_handles.push(thread::spawn(move || {
                for line in BufReader::new(err).lines().map_while(Result::ok) {
                    let clean = line.trim_end_matches('\r').to_string();
                    let timestamp_ms = started_at.elapsed().as_millis() as u64;
                    let level = if clean.to_ascii_lowercase().contains("error") {
                        LogLevel::Error
                    } else {
                        LogLevel::Warn
                    };
                    if let Ok(mut buf) = log_buf.lock() {
                        buf.push(ConsoleLine {
                            timestamp_ms,
                            level,
                            source: "qemu-err".to_string(),
                            message: clean,
                        });
                    }
                }
            }));
        }

        // Guard ensures the spawned QEMU child is killed & reaped if QMP/VNC connect fails.
        let mut child_guard = ChildCleanupGuard::new(child);

        let qmp = match QmpClient::connect(qmp_port, CONNECT_TIMEOUT) {
            Ok(c) => c,
            Err(err) => {
                child_guard.kill_and_reap();
                for h in reader_handles {
                    let _ = h.join();
                }
                return Err(err);
            }
        };

        let vnc = match VncClient::connect(vnc_port, CONNECT_TIMEOUT) {
            Ok(c) => c,
            Err(err) => {
                let _ = qmp.quit();
                child_guard.kill_and_reap();
                for h in reader_handles {
                    let _ = h.join();
                }
                return Err(err);
            }
        };

        let child = child_guard.disarm();
        Ok(Self {
            pid,
            vnc_port,
            qmp_port,
            args,
            binary,
            child: Mutex::new(Some(child)),
            vnc,
            qmp,
            logs,
            reader_handles: Mutex::new(reader_handles),
            stopped: AtomicBool::new(false),
        })
    }

    /// Returns the OS process ID of the running QEMU child.
    pub fn pid(&self) -> u32 {
        self.pid
    }

    /// Returns the local TCP port bound by QEMU's VNC server.
    pub fn vnc_port(&self) -> u16 {
        self.vnc_port
    }

    /// Returns the local TCP port bound by QEMU's QMP server.
    pub fn qmp_port(&self) -> u16 {
        self.qmp_port
    }

    /// Returns the QEMU executable name used for this VM.
    pub fn binary(&self) -> &str {
        &self.binary
    }

    /// Returns the command-line arguments passed to QEMU.
    pub fn args(&self) -> &[String] {
        &self.args
    }

    /// Returns the latest `(frame_count, framebuffer)` snapshot from the VNC client.
    pub fn framebuffer(&self) -> (u64, Framebuffer) {
        self.vnc.snapshot()
    }

    /// Forwards a normalized touch/pointer event (`nx`, `ny` in `0.0..=1.0`) over VNC.
    pub fn send_touch_normalized(&self, nx: f32, ny: f32, pressed: bool) -> io::Result<()> {
        let (w, h) = self.vnc.dimensions();
        let max_x = w.saturating_sub(1).min(u16::MAX as u32) as f32;
        let max_y = h.saturating_sub(1).min(u16::MAX as u32) as f32;
        let x = (nx.clamp(0.0, 1.0) * max_x).round() as u16;
        let y = (ny.clamp(0.0, 1.0) * max_y).round() as u16;
        let buttons = u8::from(pressed);
        self.vnc.send_pointer(x, y, buttons)
    }

    /// Forwards an X11 keysym press/release event over VNC.
    pub fn send_key(&self, keysym: u32, down: bool) -> io::Result<()> {
        self.vnc.send_key(keysym, down)
    }

    /// Queries the live VM runstate via QMP (`"running"`, `"paused"`, etc.).
    pub fn qmp_status(&self) -> Result<String, EmuError> {
        self.qmp.query_status()
    }

    /// Returns a reference to the underlying [`QmpClient`].
    pub fn qmp(&self) -> &QmpClient {
        &self.qmp
    }

    /// Returns a reference to the underlying [`VncClient`].
    pub fn vnc(&self) -> &VncClient {
        &self.vnc
    }

    /// Returns a snapshot of all captured serial & QEMU stderr console lines.
    pub fn logs(&self) -> Vec<ConsoleLine> {
        self.logs
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .clone()
    }

    /// Returns captured console lines starting at `index`.
    pub fn logs_since(&self, index: usize) -> Vec<ConsoleLine> {
        let buf = self
            .logs
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        if index >= buf.len() {
            Vec::new()
        } else {
            buf[index..].to_vec()
        }
    }

    /// Returns true if the QEMU child process has not yet exited.
    pub fn is_alive(&self) -> bool {
        let mut guard = self
            .child
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let Some(child) = guard.as_mut() else {
            return false;
        };
        matches!(child.try_wait(), Ok(None))
    }

    /// Cleanly disconnects VNC, quits/kills & reaps the QEMU process, and joins log reader threads.
    pub fn stop(&self) {
        if self.stopped.swap(true, Ordering::AcqRel) {
            return;
        }

        self.vnc.disconnect();
        let _ = self.qmp.quit();

        if let Ok(mut guard) = self.child.lock()
            && let Some(mut child) = guard.take()
        {
            let deadline = Instant::now() + Duration::from_millis(500);
            let mut exited = false;
            while Instant::now() < deadline {
                if matches!(child.try_wait(), Ok(Some(_))) {
                    exited = true;
                    break;
                }
                thread::sleep(Duration::from_millis(20));
            }
            if !exited {
                let _ = child.kill();
                let _ = child.wait();
            }
        }

        if let Ok(mut handles) = self.reader_handles.lock() {
            for handle in handles.drain(..) {
                let _ = handle.join();
            }
        }
    }
}

impl Drop for LiveQemuVm {
    fn drop(&mut self) {
        self.stop();
    }
}

struct ChildCleanupGuard {
    child: Option<Child>,
}

impl ChildCleanupGuard {
    fn new(child: Child) -> Self {
        Self { child: Some(child) }
    }

    fn kill_and_reap(&mut self) {
        if let Some(mut c) = self.child.take() {
            let _ = c.kill();
            let _ = c.wait();
        }
    }

    fn disarm(mut self) -> Child {
        self.child.take().expect("child already taken")
    }
}

impl Drop for ChildCleanupGuard {
    fn drop(&mut self) {
        self.kill_and_reap();
    }
}

fn pick_free_vnc_port() -> Result<(u16, u16), EmuError> {
    let base_offset =
        ((std::process::id() as u16).wrapping_add(NEXT_VNC_OFFSET.fetch_add(1, Ordering::Relaxed)))
            % VNC_PROBE_COUNT;
    for step in 0..VNC_PROBE_COUNT {
        let port = VNC_PROBE_START + ((base_offset + step) % VNC_PROBE_COUNT);
        if let Ok(listener) = TcpListener::bind(("127.0.0.1", port)) {
            let bound = listener.local_addr().map_err(EmuError::Io)?.port();
            drop(listener);
            let display = bound.saturating_sub(VNC_PORT_BASE);
            return Ok((display, bound));
        }
    }
    Err(EmuError::VncError(
        "no free VNC TCP port available in 5920..=5999".into(),
    ))
}

fn pick_free_ephemeral_port(avoid: Option<u16>) -> Result<u16, EmuError> {
    for _ in 0..8 {
        let listener = TcpListener::bind(("127.0.0.1", 0)).map_err(EmuError::Io)?;
        let port = listener.local_addr().map_err(EmuError::Io)?.port();
        drop(listener);
        if Some(port) != avoid {
            return Ok(port);
        }
    }
    Err(EmuError::QmpError(
        "failed to allocate a distinct ephemeral QMP TCP port".into(),
    ))
}
