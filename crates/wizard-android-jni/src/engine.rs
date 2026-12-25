use std::collections::BTreeSet;
use std::fs;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Condvar, Mutex, MutexGuard, OnceLock};
use std::thread;
use std::time::Duration;

use serde::Serialize;
use wizard_emu::{
    AndroidRomSpec, AndroidTouchWizConfig, DisplayMode, EmuController, EmuStatus, Framebuffer,
    LogLevel, all_presets, discover_cached_touchwiz_roms, find_preset,
};
use wizard_fw::{
    FirmwarePackage, Md5Status, UniversalTransplantConfig, inspect_firmware,
    prepare_any_touchwiz_firmware, scan_firmware_dir,
};

const MISSING_QEMU_ERROR: &str =
    "On-device ARM64 QEMU (libqemu_exec.so) is not bundled in this build.";

static ENGINE: OnceLock<WizardEngine> = OnceLock::new();

pub fn engine() -> &'static WizardEngine {
    ENGINE.get_or_init(WizardEngine::new)
}

#[derive(Debug, Clone, Default)]
struct RuntimePaths {
    #[allow(dead_code)]
    native_lib_dir: PathBuf,
    data_dir: PathBuf,
    cache_dir: PathBuf,
}

#[derive(Debug, Clone)]
struct LibraryState {
    cached_roms: Vec<AndroidRomSpec>,
    firmwares: Vec<FirmwarePackage>,
    active_preset_model: String,
    active_rom_dir: Option<PathBuf>,
    last_error: Option<String>,
    display_mode: DisplayMode,
}

impl Default for LibraryState {
    fn default() -> Self {
        let active_preset_model = all_presets()
            .into_iter()
            .next()
            .map(|p| p.model)
            .unwrap_or_else(|| "GT-I9300".to_string());
        Self {
            cached_roms: Vec::new(),
            firmwares: Vec::new(),
            active_preset_model,
            active_rom_dir: None,
            last_error: None,
            display_mode: DisplayMode::PoweredOff,
        }
    }
}

#[derive(Debug, Clone, Default)]
struct PrepareState {
    active: bool,
    stage: String,
    model_code: String,
    label: String,
    error: Option<String>,
}

pub struct WizardEngine {
    paths: Mutex<RuntimePaths>,
    emu: Mutex<EmuController>,
    library: Mutex<LibraryState>,
    preparing: Mutex<PrepareState>,
    frame_notify: Arc<(Mutex<u64>, Condvar)>,
}

impl Default for WizardEngine {
    fn default() -> Self {
        Self::new()
    }
}

impl WizardEngine {
    pub fn new() -> Self {
        let frame_notify = Arc::new((Mutex::new(0u64), Condvar::new()));
        let mut emu = EmuController::new();
        let notify = Arc::clone(&frame_notify);
        emu.set_frame_waker(Arc::new(move || signal_frame_notify(&notify)));

        Self {
            paths: Mutex::new(RuntimePaths::default()),
            emu: Mutex::new(emu),
            library: Mutex::new(LibraryState::default()),
            preparing: Mutex::new(PrepareState::default()),
            frame_notify,
        }
    }

    pub fn init(&self, native_lib_dir: &str, data_dir: &str, cache_dir: &str) -> String {
        let lib_trimmed = native_lib_dir.trim();
        let data_trimmed = data_dir.trim();
        let cache_trimmed = cache_dir.trim();

        // SAFETY: Called during Android app initialization before worker threads rely on these
        // variables; values are only set when non-empty.
        unsafe {
            if !lib_trimmed.is_empty() {
                std::env::set_var("WIZARD_NATIVE_LIB_DIR", lib_trimmed);
            }
            if !data_trimmed.is_empty() {
                std::env::set_var("WIZARD_DATA_DIR", data_trimmed);
            }
            if !cache_trimmed.is_empty() {
                std::env::set_var("WIZARD_CACHE_DIR", cache_trimmed);
            }
        }

        let new_paths = RuntimePaths {
            native_lib_dir: PathBuf::from(lib_trimmed),
            data_dir: PathBuf::from(data_trimmed),
            cache_dir: PathBuf::from(cache_trimmed),
        };

        if !new_paths.data_dir.as_os_str().is_empty() {
            let _ = fs::create_dir_all(new_paths.data_dir.join("roms"));
            let _ = fs::create_dir_all(new_paths.data_dir.join("firmware"));
        }
        if !new_paths.cache_dir.as_os_str().is_empty() {
            let _ = fs::create_dir_all(&new_paths.cache_dir);
        }

        *lock_unpoisoned(&self.paths) = new_paths;

        let notify = Arc::clone(&self.frame_notify);
        lock_unpoisoned(&self.emu).set_frame_waker(Arc::new(move || signal_frame_notify(&notify)));

        self.scan_and_store_library();
        self.snapshot_json()
    }

    pub fn snapshot_json(&self) -> String {
        let (qemu_available, qemu_binary_path) = detect_qemu_info();

        let presets: Vec<PresetDto> = all_presets()
            .into_iter()
            .map(|p| PresetDto {
                model: p.model,
                name: p.name,
                codename: p.codename,
                soc: p.soc,
                arch: p.arch.as_str().to_string(),
                cores: p.cores,
                ram_mb: p.ram_mb,
                screen_width: p.screen_width,
                screen_height: p.screen_height,
                touchwiz_version: p.touchwiz_version,
                android_version: p.android_version,
                color_name: p.color_name,
                accent_hex: p.accent_hex,
            })
            .collect();

        let (cached_roms, firmwares, active_preset_model, active_rom_dir, last_error) = {
            let lib = lock_unpoisoned(&self.library);
            (
                lib.cached_roms.iter().map(CachedRomDto::from_spec).collect(),
                lib.firmwares.iter().map(FirmwareDto::from_pkg).collect(),
                lib.active_preset_model.clone(),
                lib.active_rom_dir
                    .as_ref()
                    .map(|p| p.to_string_lossy().into_owned()),
                lib.last_error.clone(),
            )
        };

        let (vm, log_count) = {
            let emu = lock_unpoisoned(&self.emu);
            let status = emu.status();
            let transport = emu.android_frame_transport();
            let frame_count = emu
                .live_framebuffer_shared()
                .map(|(count, _, _, _)| count)
                .unwrap_or(0);
            let error_message = match &status {
                EmuStatus::Error(msg) => Some(msg.clone()),
                _ => last_error,
            };
            let vm_dto = VmDto {
                running: emu.is_running(),
                is_android_touch_wiz: emu.is_android_touchwiz(),
                status_label: status.label().to_string(),
                display_mode: display_mode_to_i32(emu.display_mode()),
                active_preset_model,
                active_rom_dir,
                boot_completed: emu.android_boot_completed(),
                boot_stage: emu.android_boot_stage(),
                serial: emu.android_serial(),
                transport_code: transport.map(|t| t as u8),
                transport_label: transport.map(|t| t.label().to_string()),
                gpu_mode: emu.android_gpu_mode(),
                fps: emu.live_fps().unwrap_or(0.0),
                frame_count,
                command_line: emu.active_command().map(|s| s.display_command),
                error_message,
            };
            (vm_dto, emu.log_count())
        };

        let preparing = {
            let prep = lock_unpoisoned(&self.preparing);
            PreparingDto {
                active: prep.active,
                stage: prep.stage.clone(),
                model_code: prep.model_code.clone(),
                label: prep.label.clone(),
                error: prep.error.clone(),
            }
        };

        let snapshot = SnapshotDto {
            qemu_available,
            qemu_binary_path,
            presets,
            cached_roms,
            firmwares,
            vm,
            preparing,
            log_count,
        };

        serde_json::to_string(&snapshot).unwrap_or_else(|e| {
            serde_json::json!({ "error": format!("snapshot serialization failed: {e}") }).to_string()
        })
    }

    pub fn rescan_library(&self) -> String {
        self.scan_and_store_library();
        self.snapshot_json()
    }

    pub fn import_firmware(&self, file_path: &str) -> String {
        let trimmed = file_path.trim();
        if trimmed.is_empty() {
            return import_result_json(false, "Firmware path is empty.", -1);
        }
        let src_path = Path::new(trimmed);
        if !src_path.is_file() {
            return import_result_json(
                false,
                &format!("Firmware file not found: {}", src_path.display()),
                -1,
            );
        }

        let pkg = match inspect_firmware(src_path) {
            Ok(pkg) => pkg,
            Err(err) => {
                return import_result_json(
                    false,
                    &format!("Invalid firmware archive: {err}"),
                    -1,
                );
            }
        };

        let data_dir = lock_unpoisoned(&self.paths).data_dir.clone();
        let target_path = if !data_dir.as_os_str().is_empty() {
            let fw_dir = data_dir.join("firmware");
            if let Err(err) = fs::create_dir_all(&fw_dir) {
                return import_result_json(
                    false,
                    &format!("Failed to create firmware directory: {err}"),
                    -1,
                );
            }

            if is_inside_dir(src_path, &fw_dir) {
                src_path.to_path_buf()
            } else {
                let file_name = match src_path.file_name() {
                    Some(name) => name,
                    None => {
                        return import_result_json(false, "Firmware path has no file name.", -1);
                    }
                };
                let dest = fw_dir.join(file_name);
                let tmp = fw_dir.join(format!("{}.importing", file_name.to_string_lossy()));
                if let Err(err) = fs::copy(src_path, &tmp) {
                    let _ = fs::remove_file(&tmp);
                    return import_result_json(
                        false,
                        &format!("Failed to copy firmware archive: {err}"),
                        -1,
                    );
                }
                if let Err(err) = fs::rename(&tmp, &dest) {
                    let _ = fs::remove_file(&tmp);
                    return import_result_json(
                        false,
                        &format!("Failed to finalize imported firmware: {err}"),
                        -1,
                    );
                }
                dest
            }
        } else {
            src_path.to_path_buf()
        };

        self.scan_and_store_library();

        let target_key = canonical_key(&target_path);
        let idx = {
            let mut lib = lock_unpoisoned(&self.library);
            if let Some(pos) = lib
                .firmwares
                .iter()
                .position(|fw| canonical_key(&fw.path) == target_key)
            {
                pos as i64
            } else if data_dir.as_os_str().is_empty() {
                lib.firmwares.push(pkg.clone());
                lib.firmwares.sort_by(|a, b| a.file_name.cmp(&b.file_name));
                lib.firmwares
                    .iter()
                    .position(|fw| canonical_key(&fw.path) == target_key)
                    .map(|p| p as i64)
                    .unwrap_or(-1)
            } else {
                -1
            }
        };

        import_result_json(
            true,
            &format!("Imported {} ({})", pkg.file_name, pkg.format),
            idx,
        )
    }

    pub fn select_preset(&self, model: &str, display_mode: i32) {
        let maybe_preset = find_preset(model);
        let maybe_mode = display_mode_from_i32(display_mode);

        {
            let mut lib = lock_unpoisoned(&self.library);
            if let Some(preset) = maybe_preset {
                lib.active_preset_model = preset.model;
            }
            if let Some(mode) = maybe_mode {
                lib.display_mode = mode;
            }
        }

        if let Some(mode) = maybe_mode {
            lock_unpoisoned(&self.emu).set_display_mode(mode);
        }
    }

    pub fn boot_rom(&self, rom_dir: &str) -> String {
        match self.boot_rom_inner(rom_dir) {
            Ok(()) => ok_err_json(true, None),
            Err(err) => ok_err_json(false, Some(&err)),
        }
    }

    fn boot_rom_inner(&self, rom_dir: &str) -> Result<(), String> {
        let trimmed = rom_dir.trim();
        if trimmed.is_empty() {
            let err = "ROM directory path is empty.".to_string();
            lock_unpoisoned(&self.library).last_error = Some(err.clone());
            return Err(err);
        }

        let spec = match AndroidRomSpec::from_rom_dir(Path::new(trimmed)) {
            Ok(spec) => spec,
            Err(e) => {
                let err = e.to_string();
                lock_unpoisoned(&self.library).last_error = Some(err.clone());
                return Err(err);
            }
        };

        if !can_boot_on_device_qemu() {
            let err = MISSING_QEMU_ERROR.to_string();
            lock_unpoisoned(&self.library).last_error = Some(err.clone());
            return Err(err);
        }

        #[cfg(unix)]
        {
            let config = AndroidTouchWizConfig::from_rom(spec.clone());
            let notify = Arc::clone(&self.frame_notify);
            let res = {
                let mut emu = lock_unpoisoned(&self.emu);
                emu.set_frame_waker(Arc::new(move || signal_frame_notify(&notify)));
                emu.start_on_device_touchwiz(config)
            };
            match res {
                Ok(()) => {
                    let mut lib = lock_unpoisoned(&self.library);
                    lib.active_rom_dir = Some(spec.output_dir);
                    lib.active_preset_model = spec.model_code;
                    lib.display_mode = DisplayMode::TouchWizHome;
                    lib.last_error = None;
                    Ok(())
                }
                Err(e) => {
                    let err = e.to_string();
                    lock_unpoisoned(&self.library).last_error = Some(err.clone());
                    Err(err)
                }
            }
        }

        #[cfg(not(unix))]
        {
            let _ = spec;
            let err = MISSING_QEMU_ERROR.to_string();
            lock_unpoisoned(&self.library).last_error = Some(err.clone());
            Err(err)
        }
    }

    pub fn prepare_and_boot_firmware(&'static self, firmware_path: &str) -> String {
        let trimmed = firmware_path.trim();
        if trimmed.is_empty() {
            return ok_err_json(false, Some("Firmware path is empty."));
        }
        let fw_path = PathBuf::from(trimmed);
        if !fw_path.is_file() {
            return ok_err_json(
                false,
                Some(&format!("Firmware file not found: {}", fw_path.display())),
            );
        }

        if lock_unpoisoned(&self.preparing).active {
            return ok_err_json(false, Some("A firmware transplant is already in progress."));
        }

        let pkg = match inspect_firmware(&fw_path) {
            Ok(pkg) => pkg,
            Err(err) => return ok_err_json(false, Some(&format!("Invalid firmware archive: {err}"))),
        };
        if !pkg.has_bootable_system_partition() {
            return ok_err_json(
                false,
                Some("Firmware archive does not contain a bootable system partition."),
            );
        }

        let data_dir = lock_unpoisoned(&self.paths).data_dir.clone();
        let output_dir = if !data_dir.as_os_str().is_empty() {
            data_dir.join("roms").join(sanitized_rom_stem(&fw_path))
        } else {
            wizard_fw::default_rom_cache_dir(&fw_path)
        };

        let model_code = pkg
            .model_code
            .clone()
            .unwrap_or_else(|| "TouchWiz".to_string());
        let label = pkg
            .model_name
            .clone()
            .unwrap_or_else(|| pkg.file_name.clone());
        let initial_stage = "Inspecting Samsung Odin firmware archive…".to_string();

        {
            let mut prep = lock_unpoisoned(&self.preparing);
            if prep.active {
                return ok_err_json(false, Some("A firmware transplant is already in progress."));
            }
            prep.active = true;
            prep.stage = initial_stage.clone();
            prep.model_code = model_code.clone();
            prep.label = label;
            prep.error = None;
        }

        lock_unpoisoned(&self.library).last_error = None;
        lock_unpoisoned(&self.emu).push_log(
            LogLevel::Odin,
            "transplant",
            format!(
                "Starting auto-transplant for {} -> {}",
                pkg.file_name,
                output_dir.display()
            ),
        );

        thread::spawn(move || {
            let outcome = catch_unwind(AssertUnwindSafe(|| {
                let cfg = UniversalTransplantConfig {
                    firmware_path: fw_path,
                    output_dir,
                    auto_download_base: true,
                };
                let res = prepare_any_touchwiz_firmware(&cfg, &mut |msg| {
                    lock_unpoisoned(&self.preparing).stage = msg.to_string();
                    lock_unpoisoned(&self.emu).push_log(LogLevel::Odin, "transplant", msg);
                });

                match res {
                    Ok(transplanted) => {
                        self.scan_and_store_library();
                        lock_unpoisoned(&self.emu).push_log(
                            LogLevel::Odin,
                            "transplant",
                            "Transplant complete — booting ROM…",
                        );
                        let rom_dir_str = transplanted.output_dir.to_string_lossy().into_owned();
                        match self.boot_rom_inner(&rom_dir_str) {
                            Ok(()) => {
                                let mut prep = lock_unpoisoned(&self.preparing);
                                prep.active = false;
                                prep.stage = "Booting…".to_string();
                                prep.error = None;
                            }
                            Err(err) => {
                                lock_unpoisoned(&self.emu).push_log(
                                    LogLevel::Error,
                                    "transplant",
                                    err.clone(),
                                );
                                let mut prep = lock_unpoisoned(&self.preparing);
                                prep.active = false;
                                prep.stage = "Failed".to_string();
                                prep.error = Some(err);
                            }
                        }
                    }
                    Err(err) => {
                        let msg = err.to_string();
                        lock_unpoisoned(&self.emu).push_log(
                            LogLevel::Error,
                            "transplant",
                            msg.clone(),
                        );
                        lock_unpoisoned(&self.library).last_error = Some(msg.clone());
                        let mut prep = lock_unpoisoned(&self.preparing);
                        prep.active = false;
                        prep.stage = "Failed".to_string();
                        prep.error = Some(msg);
                    }
                }
            }));

            if outcome.is_err() {
                let msg = "Unexpected panic during firmware transplant.".to_string();
                lock_unpoisoned(&self.library).last_error = Some(msg.clone());
                let mut prep = lock_unpoisoned(&self.preparing);
                prep.active = false;
                prep.stage = "Failed".to_string();
                prep.error = Some(msg);
            }
        });

        ok_err_json(true, None)
    }

    pub fn stop_vm(&self) {
        lock_unpoisoned(&self.emu).stop();
        let mut lib = lock_unpoisoned(&self.library);
        lib.active_rom_dir = None;
        lib.last_error = None;
        lib.display_mode = DisplayMode::PoweredOff;
    }

    pub fn wait_for_frame(&self, last_count: u64, timeout_ms: u32) -> bool {
        let start_seq = *lock_unpoisoned(&self.frame_notify.0);

        let current_frame = lock_unpoisoned(&self.emu)
            .live_framebuffer_shared()
            .map(|(count, _, _, _)| count)
            .unwrap_or(0);
        if current_frame > 0 && current_frame != last_count {
            return true;
        }
        if timeout_ms == 0 {
            return false;
        }

        let (lock, cvar) = &*self.frame_notify;
        let guard = lock_unpoisoned(lock);
        let (guard, wait_res) = cvar
            .wait_timeout_while(guard, Duration::from_millis(u64::from(timeout_ms)), |seq| {
                *seq == start_seq
            })
            .unwrap_or_else(|e| e.into_inner());

        *guard != start_seq || !wait_res.timed_out()
    }

    pub fn poll_frame(&self, last_count: u64, dst: &mut [u8]) -> (i64, [i32; 4]) {
        let emu = lock_unpoisoned(&self.emu);
        if !emu.is_live_any() {
            return (0, [0, 0, 0, 0]);
        }

        let Some((count, width, height, pixels)) = emu.live_framebuffer_shared() else {
            return (0, [0, 0, 1, 0]);
        };
        if count == 0 {
            return (0, [0, 0, 1, 0]);
        }

        let Some(needed) = (width as usize)
            .checked_mul(height as usize)
            .and_then(|n| n.checked_mul(4))
        else {
            return (0, [0, 0, 1, 0]);
        };
        let (Ok(w_i32), Ok(h_i32), Ok(needed_i32)) = (
            i32::try_from(width),
            i32::try_from(height),
            i32::try_from(needed),
        ) else {
            return (0, [0, 0, 1, 0]);
        };
        if pixels.len() < needed {
            return (0, [0, 0, 1, 0]);
        }

        if count == last_count {
            return (last_count as i64, [w_i32, h_i32, 1, needed_i32]);
        }
        if dst.len() < needed {
            return (-1, [w_i32, h_i32, 1, needed_i32]);
        }

        dst[..needed].copy_from_slice(&pixels[..needed]);
        (count as i64, [w_i32, h_i32, 1, needed_i32])
    }

    pub fn render_static_display(
        &self,
        display_mode: i32,
        preset_model: &str,
        width: u32,
        height: u32,
        dst: &mut [u8],
    ) -> bool {
        if width == 0 || height == 0 {
            return false;
        }
        let mode = match display_mode_from_i32(display_mode) {
            Some(DisplayMode::OdinDownloadMode) => DisplayMode::OdinDownloadMode,
            Some(DisplayMode::PoweredOff) => DisplayMode::PoweredOff,
            // Non-live TouchWizHome MUST remain blank rather than rendering fabricated artwork.
            Some(DisplayMode::TouchWizHome) | None => return false,
        };

        let Some(needed) = (width as usize)
            .checked_mul(height as usize)
            .and_then(|n| n.checked_mul(4))
        else {
            return false;
        };
        if dst.len() < needed {
            return false;
        }

        let Some(preset) = find_preset(preset_model).or_else(|| all_presets().into_iter().next())
        else {
            return false;
        };

        let fb = Framebuffer::render(mode, &preset, width, height);
        if fb.pixels.len() < needed {
            return false;
        }
        dst[..needed].copy_from_slice(&fb.pixels[..needed]);
        true
    }

    pub fn send_touch(&self, nx: f32, ny: f32, pressed: bool) {
        if !nx.is_finite() || !ny.is_finite() {
            return;
        }
        let _ = lock_unpoisoned(&self.emu).send_touch(nx.clamp(0.0, 1.0), ny.clamp(0.0, 1.0), pressed);
    }

    pub fn tap_android_key(&self, key_name: &str) {
        if let Some(keysym) = android_key_to_keysym(key_name) {
            let _ = lock_unpoisoned(&self.emu).tap_key(keysym);
        }
    }

    pub fn send_android_key(&self, key_name: &str, down: bool) {
        if let Some(keysym) = android_key_to_keysym(key_name) {
            let _ = lock_unpoisoned(&self.emu).send_key(keysym, down);
        }
    }

    pub fn poll_logs_json(&self, since_index: usize) -> String {
        let (total, lines) = {
            let emu = lock_unpoisoned(&self.emu);
            (emu.log_count(), emu.logs_since(since_index))
        };

        let dtos: Vec<LogLineDto> = lines
            .into_iter()
            .map(|line| LogLineDto {
                ts_ms: line.timestamp_ms,
                level: log_level_code(line.level),
                source: line.source,
                message: line.message,
            })
            .collect();

        let next_index = if since_index > total {
            total
        } else {
            total.max(since_index.saturating_add(dtos.len()))
        };

        let payload = LogsPollDto {
            next_index,
            lines: dtos,
        };
        serde_json::to_string(&payload)
            .unwrap_or_else(|_| r#"{"nextIndex":0,"lines":[]}"#.to_string())
    }

    pub fn clear_logs(&self) {
        lock_unpoisoned(&self.emu).clear_logs();
    }

    fn scan_and_store_library(&self) {
        let paths = lock_unpoisoned(&self.paths).clone();

        // Scan ROM directories outside all mutexes so frame polling never blocks on disk I/O.
        let mut seen_roms = BTreeSet::new();
        let mut roms = Vec::new();
        if !paths.data_dir.as_os_str().is_empty() {
            let roms_dir = paths.data_dir.join("roms");
            if let Ok(entries) = fs::read_dir(&roms_dir) {
                for entry in entries.flatten() {
                    let path = entry.path();
                    if !path.is_dir() || !path.join("transplant_meta.json").is_file() {
                        continue;
                    }
                    let key = canonical_key(&path);
                    if !seen_roms.insert(key) {
                        continue;
                    }
                    if let Ok(spec) = AndroidRomSpec::from_rom_dir(&path) {
                        roms.push(spec);
                    }
                }
            }
        }
        for spec in discover_cached_touchwiz_roms() {
            let key = canonical_key(&spec.output_dir);
            if seen_roms.insert(key) {
                roms.push(spec);
            }
        }
        roms.sort_by(|a, b| {
            b.api_level()
                .cmp(&a.api_level())
                .then_with(|| a.model_code.cmp(&b.model_code))
                .then_with(|| a.output_dir.cmp(&b.output_dir))
        });

        // Scan firmware directories outside all mutexes.
        let mut seen_fws = BTreeSet::new();
        let mut firmwares = Vec::new();
        if !paths.data_dir.as_os_str().is_empty() {
            let fw_dirs = [
                paths.data_dir.join("firmware"),
                paths.data_dir.join("roms"),
                paths.data_dir.clone(),
            ];
            for dir in &fw_dirs {
                if !dir.is_dir() {
                    continue;
                }
                for pkg in scan_firmware_dir(dir) {
                    let key = canonical_key(&pkg.path);
                    if seen_fws.insert(key) {
                        firmwares.push(pkg);
                    }
                }
            }
        }
        firmwares.sort_by(|a, b| a.file_name.cmp(&b.file_name));

        let mut lib = lock_unpoisoned(&self.library);
        lib.cached_roms = roms;
        lib.firmwares = firmwares;
    }
}

pub(crate) fn android_key_to_keysym(key_name: &str) -> Option<u32> {
    match key_name.trim().to_ascii_uppercase().as_str() {
        "HOME" => Some(0xff50),                 // evdev 102 (KEY_HOME)
        "BACK" => Some(0xff1b),                 // evdev 158 (KEY_BACK)
        "MENU" => Some(0xff67),                 // evdev 139 (KEY_MENU)
        "VOL+" | "VOLUME_UP" => Some(0xff52),   // evdev 115 (KEY_VOLUMEUP)
        "VOL-" | "VOLUME_DOWN" => Some(0xff54), // evdev 114 (KEY_VOLUMEDOWN)
        "POWER" => Some(0x1008_ff2a),           // evdev 116 (KEY_POWER)
        _ => None,
    }
}

fn signal_frame_notify(notify: &(Mutex<u64>, Condvar)) {
    let (lock, cvar) = notify;
    let mut seq = lock_unpoisoned(lock);
    *seq = seq.wrapping_add(1);
    cvar.notify_all();
}

fn lock_unpoisoned<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(|e| e.into_inner())
}

fn display_mode_to_i32(mode: DisplayMode) -> i32 {
    match mode {
        DisplayMode::OdinDownloadMode => 0,
        DisplayMode::TouchWizHome => 1,
        DisplayMode::PoweredOff => 2,
    }
}

fn display_mode_from_i32(value: i32) -> Option<DisplayMode> {
    match value {
        0 => Some(DisplayMode::OdinDownloadMode),
        1 => Some(DisplayMode::TouchWizHome),
        2 => Some(DisplayMode::PoweredOff),
        _ => None,
    }
}

fn log_level_code(level: LogLevel) -> &'static str {
    match level {
        LogLevel::Odin => "ODIN",
        LogLevel::Kernel => "KERN",
        LogLevel::Info => "INFO",
        LogLevel::Warn => "WARN",
        LogLevel::Error => "ERR",
    }
}

fn detect_qemu_info() -> (bool, Option<String>) {
    #[cfg(unix)]
    {
        if let Some(paths) = wizard_emu::detect_on_device_qemu() {
            return (true, Some(paths.qemu_bin.to_string_lossy().into_owned()));
        }
        (false, None)
    }
    #[cfg(not(unix))]
    {
        (false, None)
    }
}

fn has_qemu_wrapper_env() -> bool {
    std::env::var("WIZARD_QEMU_WRAPPER")
        .ok()
        .is_some_and(|s| !s.trim().is_empty())
}

fn can_boot_on_device_qemu() -> bool {
    #[cfg(unix)]
    {
        wizard_emu::detect_on_device_qemu().is_some() || has_qemu_wrapper_env()
    }
    #[cfg(not(unix))]
    {
        let _ = has_qemu_wrapper_env;
        false
    }
}

fn canonical_key(path: &Path) -> PathBuf {
    fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf())
}

fn is_inside_dir(path: &Path, dir: &Path) -> bool {
    canonical_key(path).starts_with(canonical_key(dir))
}

fn sanitized_rom_stem(firmware_path: &Path) -> String {
    let stem = firmware_path
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or("touchwiz-rom");
    let sanitized: String = stem
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == '-' || c == '_' {
                c
            } else {
                '_'
            }
        })
        .collect();
    if sanitized.is_empty() {
        "touchwiz-rom".to_string()
    } else {
        sanitized
    }
}

fn ok_err_json(ok: bool, error: Option<&str>) -> String {
    serde_json::json!({
        "ok": ok,
        "error": error,
    })
    .to_string()
}

fn import_result_json(ok: bool, message: &str, firmware_index: i64) -> String {
    serde_json::json!({
        "ok": ok,
        "message": message,
        "firmwareIndex": firmware_index,
    })
    .to_string()
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct SnapshotDto {
    qemu_available: bool,
    qemu_binary_path: Option<String>,
    presets: Vec<PresetDto>,
    cached_roms: Vec<CachedRomDto>,
    firmwares: Vec<FirmwareDto>,
    vm: VmDto,
    preparing: PreparingDto,
    log_count: usize,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct PresetDto {
    model: String,
    name: String,
    codename: String,
    soc: String,
    arch: String,
    cores: u8,
    ram_mb: u32,
    screen_width: u32,
    screen_height: u32,
    touchwiz_version: String,
    android_version: String,
    color_name: String,
    accent_hex: String,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct CachedRomDto {
    output_dir: String,
    model_code: String,
    model_name: String,
    android_version: String,
    api_level: u32,
    touchwiz_version: Option<String>,
    lcd_width: u32,
    lcd_height: u32,
    lcd_density: u32,
    ram_mb: u32,
}

impl CachedRomDto {
    fn from_spec(spec: &AndroidRomSpec) -> Self {
        Self {
            output_dir: spec.output_dir.to_string_lossy().into_owned(),
            model_code: spec.model_code.clone(),
            model_name: spec.model_name.clone(),
            android_version: spec.android_version.clone(),
            api_level: spec.api_level(),
            touchwiz_version: spec.touchwiz_version.clone(),
            lcd_width: spec.lcd_width,
            lcd_height: spec.lcd_height,
            lcd_density: spec.lcd_density,
            ram_mb: spec.ram_mb,
        }
    }
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct FirmwareDto {
    path: String,
    file_name: String,
    file_size: u64,
    total_unpacked_bytes: u64,
    format: String,
    model_code: Option<String>,
    model_name: Option<String>,
    csc: Option<String>,
    odin_slot: Option<String>,
    architecture: Option<String>,
    build_id: Option<String>,
    md5_kind: &'static str,
    md5_detail: String,
    has_bootable_system: bool,
    partitions: Vec<PartitionDto>,
}

impl FirmwareDto {
    fn from_pkg(pkg: &FirmwarePackage) -> Self {
        let (md5_kind, md5_detail) = match &pkg.md5_status {
            Md5Status::Valid { expected, actual } => (
                "Valid",
                format!("expected {expected}, actual {actual}"),
            ),
            Md5Status::Mismatch { expected, actual } => (
                "Mismatch",
                format!("expected {expected}, actual {actual}"),
            ),
            Md5Status::Skipped { expected, reason } => (
                "Skipped",
                format!("{reason} (expected {expected})"),
            ),
            Md5Status::NotPresent => ("NotPresent", String::new()),
        };

        let partitions = pkg
            .partitions
            .iter()
            .map(|p| PartitionDto {
                name: p.name.clone(),
                size: p.size,
                kind: p.kind.to_string(),
                magic_hex: p.magic_hex.clone(),
                boot_img: p.boot_img.as_ref().map(|b| BootImgDto {
                    magic: b.magic.clone(),
                    kernel_size: b.kernel_size,
                    kernel_addr: b.kernel_addr,
                    ramdisk_size: b.ramdisk_size,
                    page_size: b.page_size,
                    header_version: b.header_version,
                    os_version_string: b.os_version_string.clone(),
                    board_name: b.board_name.clone(),
                    cmdline: b.cmdline.clone(),
                }),
                sparse: p.sparse.as_ref().map(|s| SparseDto {
                    major_version: s.major_version,
                    minor_version: s.minor_version,
                    blk_sz: s.blk_sz,
                    total_blks: s.total_blks,
                    total_chunks: s.total_chunks,
                    uncompressed_bytes: s.uncompressed_bytes,
                }),
                pit: p.pit.as_ref().map(|pit| PitDto {
                    entry_count: pit.entry_count,
                    gang_name: pit.gang_name.clone(),
                    project_name: pit.project_name.clone(),
                }),
            })
            .collect();

        Self {
            path: pkg.path.to_string_lossy().into_owned(),
            file_name: pkg.file_name.clone(),
            file_size: pkg.file_size,
            total_unpacked_bytes: pkg.total_unpacked_bytes,
            format: pkg.format.to_string(),
            model_code: pkg.model_code.clone(),
            model_name: pkg.model_name.clone(),
            csc: pkg.csc.clone(),
            odin_slot: pkg.odin_slot.clone(),
            architecture: pkg.architecture.clone(),
            build_id: pkg.build_id.clone(),
            md5_kind,
            md5_detail,
            has_bootable_system: pkg.has_bootable_system_partition(),
            partitions,
        }
    }
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct PartitionDto {
    name: String,
    size: u64,
    kind: String,
    magic_hex: String,
    boot_img: Option<BootImgDto>,
    sparse: Option<SparseDto>,
    pit: Option<PitDto>,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct BootImgDto {
    magic: String,
    kernel_size: u32,
    kernel_addr: u32,
    ramdisk_size: u32,
    page_size: u32,
    header_version: u32,
    os_version_string: Option<String>,
    board_name: String,
    cmdline: String,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct SparseDto {
    major_version: u16,
    minor_version: u16,
    blk_sz: u32,
    total_blks: u32,
    total_chunks: u32,
    uncompressed_bytes: u64,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct PitDto {
    entry_count: u32,
    gang_name: String,
    project_name: String,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct VmDto {
    running: bool,
    is_android_touch_wiz: bool,
    status_label: String,
    display_mode: i32,
    active_preset_model: String,
    active_rom_dir: Option<String>,
    boot_completed: bool,
    boot_stage: Option<String>,
    serial: Option<String>,
    transport_code: Option<u8>,
    transport_label: Option<String>,
    gpu_mode: Option<String>,
    fps: f32,
    frame_count: u64,
    command_line: Option<String>,
    error_message: Option<String>,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct PreparingDto {
    active: bool,
    stage: String,
    model_code: String,
    label: String,
    error: Option<String>,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct LogsPollDto {
    next_index: usize,
    lines: Vec<LogLineDto>,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct LogLineDto {
    ts_ms: u64,
    level: &'static str,
    source: String,
    message: String,
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::Value;
    use wizard_emu::{evdev_name_to_code, x11_keysym_to_evdev, x11_keysym_to_evdev_code};

    #[test]
    fn snapshot_json_has_expected_schema_and_presets() {
        let eng = WizardEngine::new();
        let raw = eng.snapshot_json();
        let val: Value = serde_json::from_str(&raw).expect("valid snapshot json");

        assert!(val.get("qemuAvailable").is_some_and(Value::is_boolean));
        assert!(val.get("qemuBinaryPath").is_some());
        assert!(val.get("cachedRoms").is_some_and(Value::is_array));
        assert!(val.get("firmwares").is_some_and(Value::is_array));
        assert!(val.get("logCount").is_some_and(Value::is_u64));

        let presets = val["presets"].as_array().expect("presets array");
        assert_eq!(presets.len(), all_presets().len());
        let first = &presets[0];
        for key in [
            "model",
            "name",
            "codename",
            "soc",
            "arch",
            "cores",
            "ramMb",
            "screenWidth",
            "screenHeight",
            "touchwizVersion",
            "androidVersion",
            "colorName",
            "accentHex",
        ] {
            assert!(first.get(key).is_some(), "missing preset key {key}");
        }
        assert!(matches!(first["arch"].as_str(), Some("ARM32" | "ARM64")));

        let vm = val["vm"].as_object().expect("vm object");
        for key in [
            "running",
            "isAndroidTouchWiz",
            "statusLabel",
            "displayMode",
            "activePresetModel",
            "activeRomDir",
            "bootCompleted",
            "bootStage",
            "serial",
            "transportCode",
            "transportLabel",
            "gpuMode",
            "fps",
            "frameCount",
            "commandLine",
            "errorMessage",
        ] {
            assert!(vm.contains_key(key), "missing vm key {key}");
        }

        let prep = val["preparing"].as_object().expect("preparing object");
        for key in ["active", "stage", "modelCode", "label", "error"] {
            assert!(prep.contains_key(key), "missing preparing key {key}");
        }
    }

    #[test]
    fn static_display_renders_odin_and_off_but_keeps_touchwiz_home_blank() {
        let eng = WizardEngine::new();
        let w = 120u32;
        let h = 200u32;
        let mut buf = vec![0u8; (w * h * 4) as usize];

        assert!(eng.render_static_display(0, "GT-I9300", w, h, &mut buf));
        assert!(buf.iter().any(|&b| b != 0));
        let odin_copy = buf.clone();

        buf.fill(0xAA);
        assert!(!eng.render_static_display(1, "GT-I9300", w, h, &mut buf));
        // Buffer untouched when TouchWizHome refuses to render a fake non-live screen.
        assert!(buf.iter().all(|&b| b == 0xAA));

        assert!(eng.render_static_display(2, "GT-I9300", w, h, &mut buf));
        assert_ne!(buf, odin_copy);

        // Buffer too small returns false cleanly.
        let mut tiny = vec![0u8; 16];
        assert!(!eng.render_static_display(0, "GT-I9300", w, h, &mut tiny));
    }

    #[test]
    fn android_key_mapping_matches_evdev_codes() {
        let cases = [
            ("HOME", 0xff50, "KEY_HOME", 102),
            ("BACK", 0xff1b, "KEY_BACK", 158),
            ("MENU", 0xff67, "KEY_MENU", 139),
            ("VOL+", 0xff52, "KEY_VOLUMEUP", 115),
            ("VOLUME_UP", 0xff52, "KEY_VOLUMEUP", 115),
            ("VOL-", 0xff54, "KEY_VOLUMEDOWN", 114),
            ("VOLUME_DOWN", 0xff54, "KEY_VOLUMEDOWN", 114),
            ("POWER", 0x1008_ff2a, "KEY_POWER", 116),
        ];

        for (name, expected_ks, expected_evdev_name, expected_code) in cases {
            let ks = android_key_to_keysym(name).unwrap_or_else(|| panic!("missing key {name}"));
            assert_eq!(ks, expected_ks, "keysym mismatch for {name}");
            assert_eq!(x11_keysym_to_evdev(ks), Some(expected_evdev_name));
            assert_eq!(evdev_name_to_code(expected_evdev_name), Some(expected_code));
            assert_eq!(x11_keysym_to_evdev_code(ks), Some(expected_code));
        }

        assert_eq!(android_key_to_keysym("home"), Some(0xff50));
        assert_eq!(android_key_to_keysym("UNKNOWN"), None);
    }

    #[test]
    fn frame_notify_waker_signals_waiter() {
        let eng = Arc::new(WizardEngine::new());
        let waiter_eng = Arc::clone(&eng);
        let notify = Arc::clone(&eng.frame_notify);

        let handle = thread::spawn(move || waiter_eng.wait_for_frame(0, 500));
        thread::sleep(Duration::from_millis(25));
        signal_frame_notify(&notify);

        assert!(handle.join().expect("waiter thread panicked"));
        assert!(!eng.wait_for_frame(0, 20));
    }

    #[test]
    fn boot_rom_missing_dir_returns_json_error() {
        let eng = WizardEngine::new();
        let raw = eng.boot_rom("/nonexistent/wizard-jni-missing-rom-dir");
        let val: Value = serde_json::from_str(&raw).expect("valid json");
        assert_eq!(val["ok"].as_bool(), Some(false));
        assert!(val["error"].as_str().is_some_and(|s| !s.is_empty()));

        let snap: Value = serde_json::from_str(&eng.snapshot_json()).expect("valid snapshot");
        assert!(
            snap["vm"]["errorMessage"]
                .as_str()
                .is_some_and(|s| !s.is_empty())
        );
    }
}
