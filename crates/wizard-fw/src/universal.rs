//! Universal multi-era Samsung TouchWiz auto-transplanter.
//!
//! Handles both:
//! - **Gingerbread (API 10) FAT32/RFS** firmware archives (delegating to
//!   [`prepare_touchwiz_rom`]), and
//! - **ICS / Jelly Bean / KitKat / Lollipop+ (API 14–24) ext4** firmware
//!   archives (raw or Android sparse), patching `system.img` in-place via
//!   `debugfs` with Ranchu/Goldfish HAL overlays, `egl.cfg`, and emulator
//!   properties while preserving authentic Samsung TouchWiz binaries, symlinks,
//!   and permissions.

use std::collections::HashSet;
use std::fs::{self, File};
use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::Command;

use serde::{Deserialize, Serialize};

use crate::aosp_base::{ensure_aosp_base, find_cached_api_base_dir};
use crate::extract::{extract_firmware, unsparse_image};
use crate::odin::inspect_firmware;
use crate::sparse::is_sparse_image;
use crate::transplant::{
    TempWorkDir, TransplantConfig, TransplantedRom, create_ext4_image, prepare_touchwiz_rom,
    read_prop_value,
};
use crate::{FirmwareError, FirmwarePackage, PartitionKind};

/// Cache metadata filename stored inside [`UniversalTransplantConfig::output_dir`].
const CACHE_META_FILE: &str = "transplant_meta.json";

/// Extra free space appended to Samsung ext4 `system.img` before injecting Ranchu HALs.
const SYSTEM_GROW_BYTES: u64 = 64 * 1024 * 1024;

/// Ext4 superblock magic (`0xEF53`) little-endian byte offset.
const EXT4_MAGIC_OFFSET: usize = 0x438;

/// Default ext4 cache partition size in MiB.
const DEFAULT_CACHE_SIZE_MB: u32 = 64;

/// Marker file written once `ranchu-overlay` extraction finishes cleanly.
const OVERLAY_COMPLETE_MARKER: &str = ".complete";

/// Ranchu/Goldfish HAL binaries, libraries, and configs extracted from an AOSP
/// base `system.img` and injected into Samsung's ext4 `system.img`.
const RANCHU_HAL_OVERLAY_FILES: &[&str] = &[
    "bin/qemud",
    "bin/qemu-props",
    "bin/rild",
    "etc/init.goldfish.sh",
    "lib/libreference-ril.so",
    "lib/libril.so",
    "lib/libOpenglSystemCommon.so",
    "lib/lib_renderControl_enc.so",
    "lib/libGLESv1_enc.so",
    "lib/libGLESv2_enc.so",
    "lib/libGLESv2_dec.so",
    "lib/egl/libEGL_emulation.so",
    "lib/egl/libGLESv1_CM_emulation.so",
    "lib/egl/libGLESv2_emulation.so",
    "lib/egl/libGLES_android.so",
    "lib/hw/gralloc.goldfish.so",
    "lib/hw/gralloc.ranchu.so",
    "lib/hw/gralloc.default.so",
    "lib/hw/hwcomposer.ranchu.so",
    "lib/hw/hwcomposer.goldfish.so",
    "lib/hw/gps.goldfish.so",
    "lib/hw/gps.ranchu.so",
    "lib/hw/sensors.goldfish.so",
    "lib/hw/sensors.ranchu.so",
    "lib/hw/audio.primary.goldfish.so",
    "lib/hw/audio.primary.ranchu.so",
    "lib/hw/audio.primary.default.so",
    "lib/hw/audio_policy.default.so",
    "lib/hw/camera.goldfish.so",
    "lib/hw/camera.ranchu.so",
    "lib/hw/lights.goldfish.so",
    "lib/hw/power.goldfish.so",
    "lib/hw/power.ranchu.so",
];

/// Vendor GPU/display HAL modules removed so SurfaceFlinger selects Ranchu emulation.
const CONFLICTING_VENDOR_HALS: &[&str] = &[
    "lib/egl/libEGL_mali.so",
    "lib/egl/libGLESv1_CM_mali.so",
    "lib/egl/libGLESv2_mali.so",
    "lib/egl/libEGL_adreno.so",
    "lib/egl/libEGL_adreno200.so",
    "lib/egl/libEGL_POWERVR_SGX540_120.so",
    "lib/hw/gralloc.exynos4.so",
    "lib/hw/gralloc.exynos5.so",
    "lib/hw/gralloc.smdk4x12.so",
    "lib/hw/gralloc.msm8974.so",
    "lib/hw/gralloc.msm8226.so",
    "lib/hw/gralloc.sc8830.so",
    "lib/hw/hwcomposer.exynos4.so",
    "lib/hw/hwcomposer.exynos5.so",
    "lib/hw/hwcomposer.smdk4x12.so",
    "lib/hw/hwcomposer.msm8974.so",
    "lib/hw/hwcomposer.sc8830.so",
];

/// Configuration for [`prepare_any_touchwiz_firmware`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct UniversalTransplantConfig {
    pub firmware_path: PathBuf,
    pub output_dir: PathBuf,
    pub auto_download_base: bool,
}

/// Parsed device and display identity extracted from an ext4 TouchWiz `build.prop`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Ext4BuildInfo {
    pub api_level: u32,
    pub android_version: String,
    pub model_code: String,
    pub model_name: String,
    pub lcd_width: u32,
    pub lcd_height: u32,
    pub lcd_density: u32,
    pub build_id: Option<String>,
}

/// Flat-plus-nested `transplant_meta.json` schema compatible with both
/// `wizard-fw` cache hits and `wizard-emu`'s `AndroidRomSpec::from_rom_dir`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
struct UniversalCacheMeta {
    firmware_file_name: String,
    firmware_size: u64,
    model_code: String,
    model_name: String,
    android_version: String,
    api_level: u32,
    touchwiz_version: String,
    lcd_width: u32,
    lcd_height: u32,
    lcd_density: u32,
    ram_mb: u32,
    vm_heap_mb: u32,
    gpu_mode: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    build_id: Option<String>,
    rom: TransplantedRom,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum SystemFsFormat {
    Ext4,
    FatOrRfs,
    Unknown,
}

/// Automatically inspects, extracts, unsparses, transplants, and caches any
/// supported Samsung Odin TouchWiz firmware archive (`.tar.md5`, `.tar`, or `.zip`).
pub fn prepare_any_touchwiz_firmware(
    cfg: &UniversalTransplantConfig,
    on_progress: &mut dyn FnMut(&str),
) -> Result<TransplantedRom, FirmwareError> {
    let fw_meta = fs::metadata(&cfg.firmware_path)?;
    let firmware_file_name = cfg
        .firmware_path
        .file_name()
        .and_then(|s| s.to_str())
        .unwrap_or_default()
        .to_string();
    let firmware_size = fw_meta.len();

    // 1. Cache hit check.
    if let Some(cached) = load_cached_universal_rom(&cfg.output_dir, &firmware_file_name, firmware_size)
    {
        on_progress(&format!(
            "Using cached transplanted ROM ({})",
            cfg.output_dir.display()
        ));
        return Ok(cached);
    }

    // 2. Inspect archive and locate the bootable system partition.
    on_progress("Inspecting Samsung Odin firmware archive...");
    let pkg = inspect_firmware(&cfg.firmware_path)?;
    let sys_name = select_system_partition_name(&pkg).ok_or_else(|| {
        FirmwareError::Transplant(format!(
            "firmware archive '{}' does not contain a bootable system partition (bootloader/modem-only archive?)",
            cfg.firmware_path.display()
        ))
    })?;

    fs::create_dir_all(&cfg.output_dir)?;
    let work = TempWorkDir::create(cfg.output_dir.join(".work"))?;
    let extract_dir = work.path().join("extracted");
    fs::create_dir_all(&extract_dir)?;

    on_progress(&format!("Extracting {sys_name}..."));
    let extracted = extract_firmware(&cfg.firmware_path, &extract_dir, Some(&[sys_name.as_str()]))?;
    let extracted_sys = extracted
        .extracted_files
        .iter()
        .find(|p| p.name == sys_name || p.kind == PartitionKind::System)
        .map(|p| p.path.clone())
        .ok_or_else(|| {
            FirmwareError::Transplant(format!(
                "failed to extract '{sys_name}' from '{}'",
                cfg.firmware_path.display()
            ))
        })?;

    // 3. Detect & decode image format (pure Rust).
    let head = read_head_bytes(&extracted_sys, 2048)?;
    let raw_sys_path = work.path().join("system.raw.img");
    if is_sparse_image(&head) {
        on_progress("Unsparsing Android sparse system.img...");
        unsparse_image(&extracted_sys, &raw_sys_path)?;
        let _ = fs::remove_file(&extracted_sys);
    } else {
        fs::rename(&extracted_sys, &raw_sys_path).or_else(|_| {
            fs::copy(&extracted_sys, &raw_sys_path)?;
            let _ = fs::remove_file(&extracted_sys);
            Ok::<_, std::io::Error>(())
        })?;
    }

    let raw_head = read_head_bytes(&raw_sys_path, 2048)?;
    match detect_fs_format(&raw_head) {
        SystemFsFormat::FatOrRfs => {
            // Clean up our temporary work dir before delegating so prepare_touchwiz_rom
            // can reuse `<output_dir>/.work`.
            drop(work);
            let base_dir = if cfg.auto_download_base {
                ensure_aosp_base(10, on_progress)?
            } else {
                find_cached_api_base_dir(10).ok_or_else(|| {
                    FirmwareError::Transplant(
                        "API 10 AOSP base image not cached and auto_download_base is false"
                            .to_string(),
                    )
                })?
            };
            on_progress("Transplanting Gingerbread FAT32/RFS TouchWiz firmware...");
            let gb_cfg = TransplantConfig {
                firmware_path: cfg.firmware_path.clone(),
                base_dir,
                output_dir: cfg.output_dir.clone(),
                lcd_density: 120,
                system_size_mb: 280,
                userdata_size_mb: 256,
            };
            prepare_touchwiz_rom(&gb_cfg)
        }
        SystemFsFormat::Ext4 => transplant_ext4_system(
            cfg,
            &pkg,
            &work,
            &raw_sys_path,
            &firmware_file_name,
            firmware_size,
            on_progress,
        ),
        SystemFsFormat::Unknown => {
            let preview: String = raw_head
                .iter()
                .take(8)
                .map(|b| format!("{b:02x}"))
                .collect();
            Err(FirmwareError::UnsupportedFormat(format!(
                "unrecognized system image filesystem format for '{sys_name}' (magic: {preview})"
            )))
        }
    }
}

fn transplant_ext4_system(
    cfg: &UniversalTransplantConfig,
    pkg: &FirmwarePackage,
    work: &TempWorkDir,
    raw_sys_path: &Path,
    firmware_file_name: &str,
    firmware_size: u64,
    on_progress: &mut dyn FnMut(&str),
) -> Result<TransplantedRom, FirmwareError> {
    require_ext4_tools()?;

    // Read Samsung build.prop via debugfs (try root `build.prop`, then `system/build.prop`).
    on_progress("Reading build.prop from Samsung ext4 system.img...");
    let (raw_build_prop, sys_prefix) = read_build_prop_from_ext4(raw_sys_path)?;
    let info = parse_ext4_build_prop_and_infer_display(&raw_build_prop, pkg.model_code.as_deref());

    on_progress(&format!(
        "Detected {} ({}) — Android {} (API {}), {}x{} @ {}dpi",
        info.model_name,
        info.model_code,
        info.android_version,
        info.api_level,
        info.lcd_width,
        info.lcd_height,
        info.lcd_density
    ));

    // Obtain matching AOSP base image.
    let base_dir = if cfg.auto_download_base {
        ensure_aosp_base(info.api_level, on_progress)?
    } else {
        find_cached_api_base_dir(info.api_level).ok_or_else(|| {
            FirmwareError::Transplant(format!(
                "AOSP API {} base image not cached and auto_download_base is false",
                info.api_level
            ))
        })?
    };

    let base_kernel = if base_dir.join("kernel-ranchu").is_file() {
        base_dir.join("kernel-ranchu")
    } else {
        base_dir.join("kernel-qemu")
    };
    let base_ramdisk = base_dir.join("ramdisk.img");
    let base_system = base_dir.join("system.img");
    for required in [&base_kernel, &base_ramdisk, &base_system] {
        if !required.is_file() {
            return Err(FirmwareError::Transplant(format!(
                "missing required AOSP base file: {}",
                required.display()
            )));
        }
    }

    // Extract (or reuse cached) Ranchu HAL overlay from base_dir/system.img.
    on_progress(&format!(
        "Preparing Ranchu HAL overlay from API {} base...",
        info.api_level
    ));
    let overlay_files =
        prepare_ranchu_overlay(&base_dir, &base_system, work.path(), on_progress)?;

    // Grow Samsung's system.raw.img by +64 MiB so injected HALs always fit.
    on_progress("Expanding Samsung ext4 system.img (+64 MiB)...");
    grow_ext4_image(raw_sys_path, SYSTEM_GROW_BYTES)?;

    // Prepare patched egl.cfg and build.prop staging files.
    let stage_dir = work.path().join("stage");
    fs::create_dir_all(&stage_dir)?;
    let egl_cfg_content = if info.api_level >= 16 {
        "0 0 emulation\n"
    } else {
        "0 0 android\n"
    };
    let egl_cfg_path = stage_dir.join("egl.cfg");
    fs::write(&egl_cfg_path, egl_cfg_content)?;

    let patched_prop = patch_ext4_build_prop(&raw_build_prop, info.lcd_density);
    let patched_prop_path = stage_dir.join("build.prop");
    fs::write(&patched_prop_path, &patched_prop)?;

    // Patch Samsung's ext4 system.img in-place via a single debugfs batch script.
    on_progress(&format!(
        "Injecting {} Ranchu HAL files into system.img...",
        overlay_files.len()
    ));
    let cmds_path = work.path().join("patch_system.debugfs");
    let mut script = String::with_capacity(4096);

    for hal in CONFLICTING_VENDOR_HALS {
        script.push_str(&format!("rm {sys_prefix}{hal}\n"));
    }

    if !sys_prefix.is_empty() {
        script.push_str(&format!("mkdir {}\n", sys_prefix.trim_end_matches('/')));
    }
    for dir in ["bin", "etc", "lib", "lib/egl", "lib/hw"] {
        script.push_str(&format!("mkdir {sys_prefix}{dir}\n"));
    }

    let mut hal_files_overlaid = 0usize;
    for (rel, host_path) in &overlay_files {
        let mode = if rel.starts_with("bin/")
            || (rel.starts_with("etc/init") && rel.ends_with(".sh"))
        {
            "0100755"
        } else {
            "0100644"
        };
        let guest_path = format!("{sys_prefix}{rel}");
        script.push_str(&format!("rm {guest_path}\n"));
        script.push_str(&format!("write \"{}\" {guest_path}\n", host_path.display()));
        script.push_str(&format!("set_inode_field {guest_path} mode {mode}\n"));
        hal_files_overlaid += 1;
    }

    let guest_egl_cfg = format!("{sys_prefix}lib/egl/egl.cfg");
    script.push_str(&format!("rm {guest_egl_cfg}\n"));
    script.push_str(&format!(
        "write \"{}\" {guest_egl_cfg}\n",
        egl_cfg_path.display()
    ));
    script.push_str(&format!("set_inode_field {guest_egl_cfg} mode 0100644\n"));

    let guest_prop = format!("{sys_prefix}build.prop");
    script.push_str(&format!("rm {guest_prop}\n"));
    script.push_str(&format!(
        "write \"{}\" {guest_prop}\n",
        patched_prop_path.display()
    ));
    script.push_str(&format!("set_inode_field {guest_prop} mode 0100644\n"));

    fs::write(&cmds_path, &script)?;
    run_debugfs_script(raw_sys_path, &cmds_path, true)?;

    // Run final consistency check and move into output_dir.
    run_e2fsck_fix(raw_sys_path)?;

    let system_img = cfg.output_dir.join("system.img");
    if system_img.exists() {
        fs::remove_file(&system_img)?;
    }
    fs::rename(raw_sys_path, &system_img).or_else(|_| {
        fs::copy(raw_sys_path, &system_img)?;
        let _ = fs::remove_file(raw_sys_path);
        Ok::<_, std::io::Error>(())
    })?;

    // Save patched build.prop alongside output images.
    fs::write(cfg.output_dir.join("build.prop"), &patched_prop)?;

    // Copy kernel and ramdisk.
    let kernel_path = cfg.output_dir.join("kernel-ranchu");
    let ramdisk_path = cfg.output_dir.join("ramdisk.img");
    fs::copy(&base_kernel, &kernel_path)?;
    fs::copy(&base_ramdisk, &ramdisk_path)?;

    // Create fresh Ranchu-compatible userdata.img and cache.img.
    let userdata_size_mb = if info.api_level >= 16 { 512 } else { 256 };
    on_progress(&format!(
        "Creating userdata.img ({userdata_size_mb} MiB) and cache.img ({DEFAULT_CACHE_SIZE_MB} MiB)..."
    ));
    let userdata_img = cfg.output_dir.join("userdata.img");
    let cache_img = cfg.output_dir.join("cache.img");
    create_ext4_image(&userdata_img, userdata_size_mb, None)?;
    create_ext4_image(&cache_img, DEFAULT_CACHE_SIZE_MB, None)?;

    let ram_mb = default_ram_mb(info.api_level);
    let vm_heap_mb = if ram_mb <= 512 { 64 } else { 128 };
    let touchwiz_version = infer_touchwiz_version(&info.android_version).to_string();

    let rom = TransplantedRom {
        output_dir: cfg.output_dir.clone(),
        kernel_path,
        ramdisk_path,
        system_img,
        userdata_img,
        cache_img,
        model_code: info.model_code.clone(),
        model_name: info.model_name.clone(),
        android_version: info.android_version.clone(),
        lcd_width: info.lcd_width,
        lcd_height: info.lcd_height,
        lcd_density: info.lcd_density,
        symlinks_decoded: 0,
        hal_files_overlaid,
        cached: false,
    };

    let meta = UniversalCacheMeta {
        firmware_file_name: firmware_file_name.to_string(),
        firmware_size,
        model_code: info.model_code,
        model_name: info.model_name,
        android_version: info.android_version,
        api_level: info.api_level,
        touchwiz_version,
        lcd_width: info.lcd_width,
        lcd_height: info.lcd_height,
        lcd_density: info.lcd_density,
        ram_mb,
        vm_heap_mb,
        gpu_mode: "swiftshader_indirect".to_string(),
        build_id: info.build_id,
        rom: rom.clone(),
    };
    let meta_json = serde_json::to_string_pretty(&meta)?;
    fs::write(cfg.output_dir.join(CACHE_META_FILE), meta_json)?;

    on_progress("TouchWiz ROM transplant complete.");
    Ok(rom)
}

fn load_cached_universal_rom(
    output_dir: &Path,
    firmware_file_name: &str,
    firmware_size: u64,
) -> Option<TransplantedRom> {
    let meta_path = output_dir.join(CACHE_META_FILE);
    if !meta_path.is_file() {
        return None;
    }

    let required_files = [
        "kernel-ranchu",
        "ramdisk.img",
        "system.img",
        "userdata.img",
        "cache.img",
    ];
    if !required_files.iter().all(|name| output_dir.join(name).is_file()) {
        return None;
    }

    let raw = fs::read_to_string(&meta_path).ok()?;
    let value: serde_json::Value = serde_json::from_str(&raw).ok()?;

    // Verify source archive matches when recorded in metadata.
    if let Some(meta_name) = value.get("firmware_file_name").and_then(|v| v.as_str())
        && meta_name != firmware_file_name
    {
        return None;
    }
    if let Some(meta_size) = value.get("firmware_size").and_then(|v| v.as_u64())
        && meta_size != firmware_size
    {
        return None;
    }

    let mut rom: TransplantedRom = if let Some(rom_val) = value.get("rom") {
        serde_json::from_value(rom_val.clone()).ok()?
    } else {
        let model_code = value.get("model_code")?.as_str()?.to_string();
        let model_name = value
            .get("model_name")
            .and_then(|v| v.as_str())
            .unwrap_or(&model_code)
            .to_string();
        let android_version = value
            .get("android_version")
            .and_then(|v| v.as_str())
            .unwrap_or("4.1.2")
            .to_string();
        let lcd_width = value
            .get("lcd_width")
            .and_then(|v| v.as_u64())
            .unwrap_or(720) as u32;
        let lcd_height = value
            .get("lcd_height")
            .and_then(|v| v.as_u64())
            .unwrap_or(1280) as u32;
        let lcd_density = value
            .get("lcd_density")
            .and_then(|v| v.as_u64())
            .unwrap_or(320) as u32;

        TransplantedRom {
            output_dir: output_dir.to_path_buf(),
            kernel_path: output_dir.join("kernel-ranchu"),
            ramdisk_path: output_dir.join("ramdisk.img"),
            system_img: output_dir.join("system.img"),
            userdata_img: output_dir.join("userdata.img"),
            cache_img: output_dir.join("cache.img"),
            model_code,
            model_name,
            android_version,
            lcd_width,
            lcd_height,
            lcd_density,
            symlinks_decoded: 0,
            hal_files_overlaid: 0,
            cached: true,
        }
    };

    rom.output_dir = output_dir.to_path_buf();
    rom.kernel_path = output_dir.join("kernel-ranchu");
    rom.ramdisk_path = output_dir.join("ramdisk.img");
    rom.system_img = output_dir.join("system.img");
    rom.userdata_img = output_dir.join("userdata.img");
    rom.cache_img = output_dir.join("cache.img");
    rom.cached = true;
    Some(rom)
}

fn select_system_partition_name(pkg: &FirmwarePackage) -> Option<String> {
    let mut best: Option<(u8, String)> = None;
    for part in &pkg.partitions {
        if part.kind != PartitionKind::System {
            continue;
        }
        let base = part
            .name
            .rsplit('/')
            .next()
            .unwrap_or(&part.name)
            .to_ascii_lowercase();
        let priority = match base.as_str() {
            "system.img" | "system.img.ext4" | "factoryfs.rfs" | "factoryfs.img" | "system.rfs" => {
                3
            }
            s if s.starts_with("system.") => 2,
            _ => 1,
        };
        let replace = match &best {
            None => true,
            Some((prev_prio, _)) => priority > *prev_prio,
        };
        if replace {
            best = Some((priority, part.name.clone()));
        }
    }
    best.map(|(_, name)| name)
}

fn read_head_bytes(path: &Path, max_len: usize) -> Result<Vec<u8>, FirmwareError> {
    let mut file = File::open(path)?;
    let mut buf = vec![0u8; max_len];
    let mut total = 0usize;
    while total < max_len {
        let n = file.read(&mut buf[total..])?;
        if n == 0 {
            break;
        }
        total += n;
    }
    buf.truncate(total);
    Ok(buf)
}

fn detect_fs_format(head: &[u8]) -> SystemFsFormat {
    if head.len() >= EXT4_MAGIC_OFFSET + 2 {
        let magic = u16::from_le_bytes([head[EXT4_MAGIC_OFFSET], head[EXT4_MAGIC_OFFSET + 1]]);
        if magic == 0xEF53 {
            return SystemFsFormat::Ext4;
        }
    }
    let has_mbr_sig = head.len() >= 512 && head[510] == 0x55 && head[511] == 0xAA;
    let has_fat_label = (head.len() >= 62 && head[54..62].windows(3).any(|w| w == b"FAT"))
        || (head.len() >= 90 && head[82..90].windows(3).any(|w| w == b"FAT"));
    if has_mbr_sig || has_fat_label {
        return SystemFsFormat::FatOrRfs;
    }
    SystemFsFormat::Unknown
}

fn require_ext4_tools() -> Result<(), FirmwareError> {
    for tool in ["debugfs", "e2fsck", "resize2fs", "mke2fs"] {
        if !tool_exists(tool) {
            return Err(FirmwareError::Transplant(format!(
                "required e2fsprogs tool '{tool}' not found on PATH; install e2fsprogs to transplant ext4 TouchWiz images"
            )));
        }
    }
    Ok(())
}

fn tool_exists(tool: &str) -> bool {
    let exe_name = if cfg!(windows) {
        format!("{tool}.exe")
    } else {
        tool.to_string()
    };

    if let Some(path_var) = std::env::var_os("PATH") {
        for dir in std::env::split_paths(&path_var) {
            if dir.join(&exe_name).is_file() {
                return true;
            }
        }
    }

    #[cfg(unix)]
    {
        for fallback in ["/sbin", "/usr/sbin", "/usr/bin", "/bin"] {
            if Path::new(fallback).join(&exe_name).is_file() {
                return true;
            }
        }
    }

    false
}

fn read_build_prop_from_ext4(img_path: &Path) -> Result<(String, &'static str), FirmwareError> {
    for (guest_path, prefix) in [("build.prop", ""), ("system/build.prop", "system/")] {
        let cmd_str = format!("cat {guest_path}");
        let out = Command::new("debugfs")
            .args(["-R", &cmd_str])
            .arg(img_path)
            .output()
            .map_err(|e| FirmwareError::Transplant(format!("failed to execute debugfs: {e}")))?;

        if out.status.success() && !out.stdout.is_empty() {
            let text = String::from_utf8_lossy(&out.stdout).into_owned();
            if text.contains('=') {
                return Ok((text, prefix));
            }
        }
    }

    Err(FirmwareError::Transplant(format!(
        "could not read build.prop (or system/build.prop) from ext4 image '{}'",
        img_path.display()
    )))
}

/// Parses an ext4 Samsung TouchWiz `build.prop` and infers the authentic display
/// resolution and density.
pub fn parse_ext4_build_prop_and_infer_display(
    build_prop: &str,
    package_model_code: Option<&str>,
) -> Ext4BuildInfo {
    let release_prop = read_prop_value(build_prop, "ro.build.version.release");
    let api_level = read_prop_value(build_prop, "ro.build.version.sdk")
        .and_then(|s| s.parse::<u32>().ok())
        .or_else(|| release_prop.as_deref().map(infer_api_from_release))
        .unwrap_or(16);

    let android_version = release_prop
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| default_release_for_api(api_level).to_string());

    let model_code = read_prop_value(build_prop, "ro.product.model")
        .filter(|s| !s.is_empty())
        .or_else(|| package_model_code.map(str::to_string))
        .unwrap_or_else(|| "UNKNOWN".to_string());

    let product_name = read_prop_value(build_prop, "ro.product.name").filter(|s| !s.is_empty());
    let model_name = lookup_friendly_model_name(&model_code)
        .map(str::to_string)
        .or(product_name)
        .unwrap_or_else(|| format!("Samsung {model_code}"));

    let explicit_density = read_prop_value(build_prop, "ro.sf.lcd_density")
        .and_then(|s| s.parse::<u32>().ok())
        .filter(|&d| d > 0);

    let (lcd_width, lcd_height, default_density) =
        infer_display_for_model(&model_code, explicit_density);
    let lcd_density = explicit_density.unwrap_or(default_density);

    let build_id = read_prop_value(build_prop, "ro.build.display.id")
        .filter(|s| !s.is_empty())
        .or_else(|| read_prop_value(build_prop, "ro.build.id").filter(|s| !s.is_empty()));

    Ext4BuildInfo {
        api_level,
        android_version,
        model_code,
        model_name,
        lcd_width,
        lcd_height,
        lcd_density,
        build_id,
    }
}

/// Patches a Samsung ext4 `build.prop` for Ranchu/Goldfish emulation while
/// preserving all authentic Samsung model, TouchWiz, and CSC properties.
pub fn patch_ext4_build_prop(original: &str, lcd_density: u32) -> String {
    let density_str = lcd_density.to_string();
    let overrides: &[(&str, &str)] = &[
        ("ro.kernel.qemu", "1"),
        ("ro.kernel.qemu.gles", "1"),
        ("ro.hardware", "ranchu"),
        ("ro.opengles.version", "131072"),
        ("debug.sf.nobootanimation", "1"),
        ("rild.libpath", "/system/lib/libreference-ril.so"),
        ("rild.libargs", "-d /dev/ttyS0"),
        ("qemu.sf.lcd_density", &density_str),
        ("ro.sf.lcd_density", &density_str),
        ("ro.config.tima", "0"),
        ("ro.config.knox", "0"),
    ];

    let mut out = String::with_capacity(original.len() + 256);
    let mut seen: HashSet<&str> = HashSet::new();

    for line in original.lines() {
        let trimmed = line.trim();
        if !trimmed.is_empty()
            && !trimmed.starts_with('#')
            && let Some((raw_key, _)) = trimmed.split_once('=')
        {
            let key = raw_key.trim();
            if let Some(&(ok, ov)) = overrides.iter().find(|(k, _)| *k == key) {
                if seen.insert(ok) {
                    out.push_str(ok);
                    out.push('=');
                    out.push_str(ov);
                    out.push('\n');
                }
                continue;
            }
        }
        out.push_str(line);
        out.push('\n');
    }

    for &(key, val) in overrides {
        if seen.insert(key) {
            out.push_str(key);
            out.push('=');
            out.push_str(val);
            out.push('\n');
        }
    }

    out
}

fn infer_api_from_release(release: &str) -> u32 {
    let r = release.trim();
    if r.starts_with("2.3") {
        10
    } else if r.starts_with("4.0.3") || r.starts_with("4.0.4") {
        15
    } else if r.starts_with("4.0") {
        14
    } else if r.starts_with("4.1") {
        16
    } else if r.starts_with("4.2") {
        17
    } else if r.starts_with("4.3") {
        18
    } else if r.starts_with("4.4") {
        19
    } else if r.starts_with("5.0") {
        21
    } else if r.starts_with("5.1") {
        22
    } else if r.starts_with("6.") || r == "6" {
        23
    } else if r.starts_with("7.") || r == "7" {
        24
    } else {
        16
    }
}

fn default_release_for_api(api: u32) -> &'static str {
    match api {
        10..=13 => "2.3.7",
        14 => "4.0.2",
        15 => "4.0.4",
        16 => "4.1.2",
        17 => "4.2.2",
        18 => "4.3",
        19 | 20 => "4.4.2",
        21 => "5.0",
        22 => "5.1",
        23 => "6.0",
        24 => "7.0",
        _ => "4.1.2",
    }
}

fn infer_display_for_model(model_code: &str, explicit_density: Option<u32>) -> (u32, u32, u32) {
    let upper = model_code.to_ascii_uppercase();
    if matches!(upper.as_str(), "GT-I9300" | "GT-I9301I" | "GT-N7100") {
        return (720, 1280, 320);
    }
    if matches!(upper.as_str(), "GT-I9500" | "GT-I9505" | "SM-G900F")
        || upper.starts_with("SM-N900")
        || upper.starts_with("SM-G930")
    {
        return (1080, 1920, 480);
    }
    if matches!(upper.as_str(), "SM-G355H" | "GT-I9100" | "GT-I8190") {
        return (480, 800, 240);
    }

    let density = explicit_density.unwrap_or(240);
    let (w, h) = match density {
        0..=120 => (240, 320),
        121..=160 => (320, 480),
        161..=240 => (480, 800),
        241..=320 => (720, 1280),
        _ => (1080, 1920),
    };
    (w, h, density)
}

fn lookup_friendly_model_name(model_code: &str) -> Option<&'static str> {
    let upper = model_code.to_ascii_uppercase();
    match upper.as_str() {
        "GT-S5360" => Some("Galaxy Y"),
        "GT-I9000" => Some("Galaxy S"),
        "GT-I9100" => Some("Galaxy S II"),
        "GT-I8190" => Some("Galaxy S III Mini"),
        "GT-I9300" => Some("Galaxy S III"),
        "GT-I9301I" => Some("Galaxy S3 Neo"),
        "GT-I9305" => Some("Galaxy S III LTE"),
        "GT-N7000" => Some("Galaxy Note"),
        "GT-N7100" => Some("Galaxy Note II"),
        "GT-I9500" => Some("Galaxy S4"),
        "GT-I9505" => Some("Galaxy S4 LTE"),
        "SM-G355H" => Some("Galaxy Core 2"),
        "SM-G900F" => Some("Galaxy S5"),
        "SM-N900" | "SM-N9005" | "SM-N9000" => Some("Galaxy Note 3"),
        "SM-G920F" => Some("Galaxy S6"),
        "SM-G925F" => Some("Galaxy S6 Edge"),
        "SM-G930F" | "SM-G930V" | "SM-G930T" => Some("Galaxy S7"),
        "SM-G935F" => Some("Galaxy S7 Edge"),
        _ => None,
    }
}

fn default_ram_mb(api_level: u32) -> u32 {
    if api_level <= 13 { 512 } else { 1024 }
}

fn infer_touchwiz_version(android_version: &str) -> &'static str {
    let v = android_version.trim();
    if v.starts_with("2.3") {
        "TouchWiz 3.0"
    } else if v.starts_with("4.0") {
        "TouchWiz 4.0"
    } else if v.starts_with("4.1") || v.starts_with("4.2") || v.starts_with("4.3") {
        "TouchWiz Nature UX 1.0"
    } else if v.starts_with("4.4") {
        "TouchWiz Nature UX 2.5"
    } else if v.starts_with('5') {
        "TouchWiz Nature UX 5.0"
    } else if v.starts_with('6') {
        "TouchWiz 6.0"
    } else if v.starts_with('7') {
        "Samsung Experience 8.0"
    } else {
        "TouchWiz"
    }
}

fn prepare_ranchu_overlay(
    base_dir: &Path,
    base_system: &Path,
    work_dir: &Path,
    on_progress: &mut dyn FnMut(&str),
) -> Result<Vec<(String, PathBuf)>, FirmwareError> {
    let preferred_overlay_dir = base_dir.join("ranchu-overlay");
    let marker = preferred_overlay_dir.join(OVERLAY_COMPLETE_MARKER);

    if marker.is_file() {
        let cached = collect_overlay_files(&preferred_overlay_dir);
        return Ok(cached);
    }

    // If base_dir is read-only (e.g. bundled next to binary), fall back to work_dir.
    let overlay_dir = match fs::create_dir_all(&preferred_overlay_dir) {
        Ok(()) => preferred_overlay_dir,
        Err(_) => {
            let fallback = work_dir.join("ranchu-overlay");
            fs::create_dir_all(&fallback)?;
            fallback
        }
    };

    // Unsparse base_system when needed (some official AOSP system.img files are sparse).
    let base_head = read_head_bytes(base_system, 64)?;
    let raw_base_sys = if is_sparse_image(&base_head) {
        on_progress("Unsparsing AOSP base system.img for HAL extraction...");
        let tmp_raw = work_dir.join("base-system.raw.img");
        unsparse_image(base_system, &tmp_raw)?;
        tmp_raw
    } else {
        base_system.to_path_buf()
    };

    // Detect optional `system/` prefix inside the AOSP base ext4 image.
    let base_prefix = match read_build_prop_from_ext4(&raw_base_sys) {
        Ok((_, prefix)) => prefix,
        Err(_) => "",
    };

    // Create destination subdirectories and batch-dump all present overlay files.
    let mut script = String::with_capacity(4096);
    for rel in RANCHU_HAL_OVERLAY_FILES {
        let dst = overlay_dir.join(rel);
        if let Some(parent) = dst.parent() {
            fs::create_dir_all(parent)?;
        }
        script.push_str(&format!(
            "dump {base_prefix}{rel} \"{}\"\n",
            dst.display()
        ));
    }

    let cmds_path = work_dir.join("extract_overlay.debugfs");
    fs::write(&cmds_path, &script)?;
    run_debugfs_script(&raw_base_sys, &cmds_path, false)?;

    // Clean up empty placeholder files if debugfs created any for missing entries.
    for rel in RANCHU_HAL_OVERLAY_FILES {
        let dst = overlay_dir.join(rel);
        if dst.is_file() && fs::metadata(&dst).map(|m| m.len()).unwrap_or(0) == 0 {
            let _ = fs::remove_file(&dst);
        }
    }

    let files = collect_overlay_files(&overlay_dir);
    let _ = fs::write(overlay_dir.join(OVERLAY_COMPLETE_MARKER), "ok\n");
    Ok(files)
}

fn collect_overlay_files(overlay_dir: &Path) -> Vec<(String, PathBuf)> {
    let mut out = Vec::new();
    for rel in RANCHU_HAL_OVERLAY_FILES {
        let path = overlay_dir.join(rel);
        if path.is_file() {
            out.push(((*rel).to_string(), path));
        }
    }
    out
}

fn grow_ext4_image(img_path: &Path, extra_bytes: u64) -> Result<(), FirmwareError> {
    let current_len = fs::metadata(img_path)?.len();
    let new_len = current_len
        .checked_add(extra_bytes)
        .ok_or_else(|| FirmwareError::Transplant("ext4 image resize overflow".to_string()))?;

    let file = fs::OpenOptions::new().write(true).open(img_path)?;
    file.set_len(new_len)?;
    drop(file);

    run_e2fsck_fix(img_path)?;

    let out = Command::new("resize2fs")
        .arg(img_path)
        .output()
        .map_err(|e| FirmwareError::Transplant(format!("failed to execute resize2fs: {e}")))?;
    if !out.status.success() {
        return Err(FirmwareError::Transplant(format!(
            "resize2fs failed on {}: {}",
            img_path.display(),
            String::from_utf8_lossy(&out.stderr).trim()
        )));
    }
    Ok(())
}

fn run_e2fsck_fix(img_path: &Path) -> Result<(), FirmwareError> {
    let out = Command::new("e2fsck")
        .args(["-fy"])
        .arg(img_path)
        .output()
        .map_err(|e| FirmwareError::Transplant(format!("failed to execute e2fsck: {e}")))?;
    // e2fsck returns 0 (clean), 1 (errors corrected), or 2 (errors corrected, reboot).
    let code = out.status.code().unwrap_or(-1);
    if !matches!(code, 0..=2) {
        return Err(FirmwareError::Transplant(format!(
            "e2fsck -fy failed (exit {code}) on {}: {}",
            img_path.display(),
            String::from_utf8_lossy(&out.stderr).trim()
        )));
    }
    Ok(())
}

fn run_debugfs_script(
    img_path: &Path,
    cmds_path: &Path,
    writable: bool,
) -> Result<(), FirmwareError> {
    let mut cmd = Command::new("debugfs");
    if writable {
        cmd.arg("-w");
    }
    cmd.arg("-f").arg(cmds_path).arg(img_path);

    let out = cmd
        .output()
        .map_err(|e| FirmwareError::Transplant(format!("failed to execute debugfs: {e}")))?;
    if !out.status.success() {
        return Err(FirmwareError::Transplant(format!(
            "debugfs script failed on {}: {}",
            img_path.display(),
            String::from_utf8_lossy(&out.stderr).trim()
        )));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{FirmwareFormat, Md5Status, PartitionInfo};

    #[test]
    fn parse_ext4_build_prop_and_infer_display_known_and_unknown_models() {
        let s3_prop = "\
ro.product.model=GT-I9300
ro.product.name=m0xx
ro.build.version.release=4.1.2
ro.build.version.sdk=16
ro.build.display.id=JZO54K.I9300XXEMB5
ro.sf.lcd_density=320
";
        let s3 = parse_ext4_build_prop_and_infer_display(s3_prop, None);
        assert_eq!(s3.model_code, "GT-I9300");
        assert_eq!(s3.model_name, "Galaxy S III");
        assert_eq!(s3.api_level, 16);
        assert_eq!(s3.android_version, "4.1.2");
        assert_eq!((s3.lcd_width, s3.lcd_height, s3.lcd_density), (720, 1280, 320));
        assert_eq!(s3.build_id.as_deref(), Some("JZO54K.I9300XXEMB5"));

        let s5_prop = "\
ro.product.model=SM-G900F
ro.build.version.release=4.4.2
ro.build.version.sdk=19
ro.build.id=KOT49H
ro.sf.lcd_density=480
";
        let s5 = parse_ext4_build_prop_and_infer_display(s5_prop, None);
        assert_eq!(s5.model_code, "SM-G900F");
        assert_eq!(s5.model_name, "Galaxy S5");
        assert_eq!(s5.api_level, 19);
        assert_eq!(s5.android_version, "4.4.2");
        assert_eq!(
            (s5.lcd_width, s5.lcd_height, s5.lcd_density),
            (1080, 1920, 480)
        );
        assert_eq!(s5.build_id.as_deref(), Some("KOT49H"));

        let core2_prop = "\
ro.product.model=SM-G355H
ro.build.version.release=4.4.2
ro.sf.lcd_density=240
";
        let core2 = parse_ext4_build_prop_and_infer_display(core2_prop, None);
        assert_eq!(core2.model_code, "SM-G355H");
        assert_eq!(core2.model_name, "Galaxy Core 2");
        assert_eq!(core2.api_level, 19);
        assert_eq!(
            (core2.lcd_width, core2.lcd_height, core2.lcd_density),
            (480, 800, 240)
        );

        // Unknown model falls back to density-based dimensions.
        for (density, expected_w, expected_h) in [
            (120, 240, 320),
            (160, 320, 480),
            (240, 480, 800),
            (320, 720, 1280),
            (480, 1080, 1920),
        ] {
            let prop = format!(
                "ro.product.model=SM-Z999X\nro.product.name=testdev\nro.build.version.sdk=18\nro.sf.lcd_density={density}\n"
            );
            let info = parse_ext4_build_prop_and_infer_display(&prop, None);
            assert_eq!(info.model_code, "SM-Z999X");
            assert_eq!(info.model_name, "testdev");
            assert_eq!(info.android_version, "4.3");
            assert_eq!(
                (info.lcd_width, info.lcd_height, info.lcd_density),
                (expected_w, expected_h, density)
            );
        }
    }

    #[test]
    fn patch_ext4_build_prop_sets_ranchu_and_preserves_samsung_props() {
        let orig = "\
# Samsung Galaxy S III build.prop
ro.product.model=GT-I9300
ro.product.brand=samsung
ro.build.PDA=I9300XXEMB5
ro.csc.sales_code=BTU
ro.kernel.qemu=0
ro.sf.lcd_density=240
rild.libpath=/system/lib/libsec-ril.so
rild.libargs=-d /dev/ttyS1
ro.config.tima=1
ro.config.knox=1
";
        let patched = patch_ext4_build_prop(orig, 320);

        // Authentic Samsung properties preserved.
        assert!(patched.contains("ro.product.model=GT-I9300\n"));
        assert!(patched.contains("ro.product.brand=samsung\n"));
        assert!(patched.contains("ro.build.PDA=I9300XXEMB5\n"));
        assert!(patched.contains("ro.csc.sales_code=BTU\n"));

        // Ranchu overrides enforced.
        assert!(patched.contains("ro.kernel.qemu=1\n"));
        assert!(patched.contains("ro.kernel.qemu.gles=1\n"));
        assert!(patched.contains("ro.hardware=ranchu\n"));
        assert!(patched.contains("ro.opengles.version=131072\n"));
        assert!(patched.contains("debug.sf.nobootanimation=1\n"));
        assert!(patched.contains("rild.libpath=/system/lib/libreference-ril.so\n"));
        assert!(patched.contains("rild.libargs=-d /dev/ttyS0\n"));
        assert!(patched.contains("qemu.sf.lcd_density=320\n"));
        assert!(patched.contains("ro.sf.lcd_density=320\n"));
        assert!(patched.contains("ro.config.tima=0\n"));
        assert!(patched.contains("ro.config.knox=0\n"));

        // Old conflicting values removed.
        assert!(!patched.contains("libsec-ril.so"));
        assert!(!patched.contains("ro.kernel.qemu=0"));
        assert!(!patched.contains("ro.config.tima=1"));
        assert!(!patched.contains("ro.config.knox=1"));
    }

    #[test]
    fn select_system_partition_prefers_primary_system_image() {
        let make_part = |name: &str, kind: PartitionKind| PartitionInfo {
            name: name.to_string(),
            size: 100,
            kind,
            boot_img: None,
            sparse: None,
            pit: None,
            magic_hex: String::new(),
        };
        let pkg = FirmwarePackage {
            path: PathBuf::from("test.tar.md5"),
            file_name: "test.tar.md5".to_string(),
            file_size: 1000,
            format: FirmwareFormat::TarMd5,
            archive_name: None,
            model_code: None,
            model_name: None,
            csc: None,
            odin_slot: None,
            architecture: None,
            build_id: None,
            md5_status: Md5Status::NotPresent,
            partitions: vec![
                make_part("boot.img", PartitionKind::Kernel),
                make_part("vendor.img", PartitionKind::System),
                make_part("system.img.ext4", PartitionKind::System),
            ],
            total_unpacked_bytes: 300,
        };
        assert!(pkg.has_bootable_system_partition());
        assert_eq!(
            select_system_partition_name(&pkg).as_deref(),
            Some("system.img.ext4")
        );

        let bl_only = FirmwarePackage {
            partitions: vec![make_part("aboot.mbn", PartitionKind::Bootloader)],
            ..pkg
        };
        assert!(!bl_only.has_bootable_system_partition());
        assert_eq!(select_system_partition_name(&bl_only), None);
    }
}
