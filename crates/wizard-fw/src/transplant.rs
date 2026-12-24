//! Samsung TouchWiz Gingerbread ROM transplant pipeline onto Android API 10
//! ARMv7 Ranchu/Goldfish emulator images.
//!
//! This module automates the verified end-to-end recipe for booting a real
//! Samsung Galaxy Y (`GT-S5360`, Android 2.3.6, TouchWiz 3.0) Odin firmware
//! package on `qemu-system-armel-headless`:
//!
//! 1. Extracts `system.img` from the Odin archive using [`extract_firmware`].
//! 2. Unpacks the FAT32/RFS image with `mcopy`.
//! 3. Converts Samsung RFS symlink stubs (`99 86 a7 df` magic, UTF-16LE target)
//!    into real POSIX symlinks.
//! 4. Overlays the minimal Ranchu/Goldfish emulator binaries plus the matched
//!    AOSP 2.3.7 display/input stack (`gralloc.default.so`, `libsurfaceflinger.so`,
//!    `libui.so`, `libGLES_android.so`, `libandroid_servers.so`, `libutils.so`)
//!    so `TouchWiz30Launcher`, `SystemUI`, and `InputDispatcher` run without
//!    Broadcom `/dev/v3d` or `/dev/gememalloc` dependencies.
//! 5. Wraps `qemu-props` so `dalvik.vm.heapsize=32m` is enforced before Zygote
//!    starts (preventing the 128 MB Dalvik heap from colliding with prelinked
//!    `libstagefright.so` at `0xa2f00000`).
//! 6. Patches `build.prop` and writes `lib/egl/egl.cfg` (`0 0 android`).
//! 7. Normalizes POSIX permissions and packs Linux 3.10-compatible ext4 images
//!    (`system.img`, `userdata.img`, `cache.img`) with `mke2fs`.

use std::collections::HashSet;
use std::fs::{self, File};
use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::Command;

use serde::{Deserialize, Serialize};

use crate::extract::extract_firmware;
use crate::{FirmwareError, PartitionKind};

/// 4-byte magic header marking a Samsung RFS symlink stub inside FAT32/RFS images.
pub const RFS_SYMLINK_MAGIC: [u8; 4] = [0x99, 0x86, 0xa7, 0xdf];

/// Maximum stub file size inspected when decoding Samsung RFS symlinks.
const RFS_SYMLINK_MAX_BYTES: usize = 1024;

/// Default ext4 cache partition size in MiB.
const DEFAULT_CACHE_SIZE_MB: u32 = 64;

/// Cache metadata filename stored inside [`TransplantConfig::output_dir`].
const CACHE_META_FILE: &str = "transplant_meta.json";

/// Linux 3.10 `kernel-ranchu`-compatible ext4 feature flags passed to `mke2fs`.
const RANCHU_EXT4_FEATURES: &str = "^ext_attr,^dir_index,^64bit,^flex_bg,^metadata_csum,^metadata_csum_seed,^orphan_file,^huge_file,^dir_nlink,^extra_isize";

/// Files copied from `api10-base/system.img` directly into matching paths in the
/// transplanted Samsung `/system` tree.
///
/// The six display/input libraries share identical prelink base addresses with
/// Samsung `GT-S5360` 2.3.6 and have zero missing symbols referenced by other
/// Samsung libraries:
/// - `gralloc.default.so` (ashmem-backed; Samsung's requires `/dev/gememalloc`)
/// - `libsurfaceflinger.so` (`0xac500000`; Samsung's requires `/dev/v3d`)
/// - `libui.so` (`0xab900000`; matches AOSP `framebuffer_device_t` layout)
/// - `libGLES_android.so` (matches AOSP `libui.so` `GraphicBuffer` ABI)
/// - `libandroid_servers.so` (`0xae200000`; matches AOSP `InputDispatcher` vtable)
/// - `libutils.so` (`0xa8100000`; matches AOSP `epoll`/`SortedVector` `Looper`)
const API10_OVERLAY_FILES: &[&str] = &[
    "bin/qemud",
    "bin/rild",
    "lib/libreference-ril.so",
    "lib/hw/gps.goldfish.so",
    "lib/hw/gps.ranchu.so",
    "lib/hw/sensors.goldfish.so",
    "lib/hw/sensors.ranchu.so",
    "lib/hw/gralloc.default.so",
    "lib/libsurfaceflinger.so",
    "lib/libui.so",
    "lib/egl/libGLES_android.so",
    "lib/libandroid_servers.so",
    "lib/libutils.so",
];

/// Broadcom/Ranchu-pipe files removed from the transplanted `/system` tree.
const REMOVED_HW_FILES: &[&str] = &[
    "lib/hw/gps.bcm21553.so",
    "lib/hw/lights.bcm21553.so",
    "lib/hw/gralloc.ranchu.so",
    "lib/hw/gralloc.goldfish.so",
    "lib/egl/libGLES_hgl.so",
];

/// Race-free wrapper replacing `/system/bin/qemu-props` so `dalvik.vm.heapsize`
/// is forced to `32m` before `zygote` starts.
const QEMU_PROPS_WRAPPER: &str = "\
#!/system/bin/sh
/system/bin/qemu-props.bin
setprop dalvik.vm.heapsize 32m
";

/// Minimal `/system/etc/init.goldfish.sh` reinforcing emulator networking and
/// properties on boot.
const INIT_GOLDFISH_SH: &str = "\
#!/system/bin/sh
ifconfig eth0 10.0.2.15 netmask 255.255.255.0 up
route add default gw 10.0.2.2 dev eth0

qemud=`getprop ro.kernel.android.qemud`
case \"$qemud\" in
    \"\")
    radio_ril=`getprop ro.kernel.android.ril`
    case \"$radio_ril\" in
        \"\")
        setprop ro.radio.noril yes
        stop ril-daemon
        ;;
    esac
    ;;
esac

boot_anim=`getprop ro.kernel.android.bootanim`
case \"$boot_anim\" in
    0)  setprop debug.sf.nobootanimation 1
    ;;
esac

/system/bin/qemu-props.bin
setprop dalvik.vm.heapsize 32m
setprop ro.setupwizard.mode DISABLED
setprop ro.qemu.init.completed 1
";

/// Configuration for [`prepare_touchwiz_rom`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TransplantConfig {
    pub firmware_path: PathBuf,
    pub base_dir: PathBuf,
    pub output_dir: PathBuf,
    pub lcd_density: u32,
    pub system_size_mb: u32,
    pub userdata_size_mb: u32,
}

/// Output bundle returned by [`prepare_touchwiz_rom`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TransplantedRom {
    pub output_dir: PathBuf,
    pub kernel_path: PathBuf,
    pub ramdisk_path: PathBuf,
    pub system_img: PathBuf,
    pub userdata_img: PathBuf,
    pub cache_img: PathBuf,
    pub model_code: String,
    pub model_name: String,
    pub android_version: String,
    pub lcd_width: u32,
    pub lcd_height: u32,
    pub lcd_density: u32,
    pub symlinks_decoded: usize,
    pub hal_files_overlaid: usize,
    pub cached: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
struct CacheMeta {
    firmware_file_name: String,
    firmware_size: u64,
    lcd_density: u32,
    system_size_mb: u32,
    userdata_size_mb: u32,
    rom: TransplantedRom,
}

/// RAII guard that removes a temporary working directory on drop.
pub(crate) struct TempWorkDir(PathBuf);

impl TempWorkDir {
    pub(crate) fn create(path: PathBuf) -> Result<Self, FirmwareError> {
        if path.exists() {
            fs::remove_dir_all(&path)?;
        }
        fs::create_dir_all(&path)?;
        Ok(Self(path))
    }

    pub(crate) fn path(&self) -> &Path {
        &self.0
    }
}

impl Drop for TempWorkDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

/// Decodes a Samsung RFS symlink stub file into its target path.
///
/// Format:
/// - Bytes `0..4`: `[0x99, 0x86, 0xa7, 0xdf]`
/// - Bytes `4..6`: entry type/version (`0x64, 0x00`)
/// - Bytes `6..8`: little-endian `u16` character length (`char_len`)
/// - Bytes `8 .. 8 + char_len * 2`: UTF-16LE symlink target string
/// - Trailing NUL terminator and checksum bytes
pub fn decode_rfs_symlink(bytes: &[u8]) -> Option<String> {
    if bytes.len() < 10 || bytes.len() > RFS_SYMLINK_MAX_BYTES {
        return None;
    }
    if bytes[..4] != RFS_SYMLINK_MAGIC {
        return None;
    }

    let char_len = u16::from_le_bytes([bytes[6], bytes[7]]) as usize;
    if char_len == 0 {
        return None;
    }

    let end = 8usize.checked_add(char_len.checked_mul(2)?)?;
    if end > bytes.len() {
        return None;
    }

    let units: Vec<u16> = bytes[8..end]
        .as_chunks::<2>()
        .0
        .iter()
        .map(|&pair| u16::from_le_bytes(pair))
        .collect();

    let mut target = String::with_capacity(char_len);
    for decoded in char::decode_utf16(units) {
        let ch = decoded.ok()?;
        if ch == '\0' {
            return None;
        }
        target.push(ch);
    }

    (!target.is_empty()).then_some(target)
}

/// Patches a Samsung Gingerbread `build.prop` for booting on Ranchu/Goldfish
/// while preserving authentic device identity fields.
pub fn patch_build_prop(original: &str, lcd_density: u32, use_software_egl: bool) -> String {
    let density_str = lcd_density.to_string();
    let sf_hw = if use_software_egl { "0" } else { "1" };

    let overrides: &[(&str, &str)] = &[
        ("rild.libpath", "/system/lib/libreference-ril.so"),
        ("rild.libargs", "-d /dev/ttyS0"),
        ("ro.kernel.qemu", "1"),
        ("ro.setupwizard.mode", "DISABLED"),
        ("ro.sf.lcd_density", &density_str),
        ("debug.sf.hw", sf_hw),
        ("DEVICE_PROVISIONED", "1"),
        ("keyguard.no_require_sim", "true"),
        ("ro.kernel.android.checkjni", "0"),
        ("dalvik.vm.heapsize", "32m"),
    ];

    let drop_keys = ["debug.composition.type"];

    let mut out = String::with_capacity(original.len() + 256);
    let mut seen: HashSet<&str> = HashSet::new();

    for line in original.lines() {
        let trimmed = line.trim();
        if trimmed.starts_with("+=wifi.interface") {
            continue;
        }
        if !trimmed.is_empty()
            && !trimmed.starts_with('#')
            && let Some((raw_key, _)) = trimmed.split_once('=')
        {
            let key = raw_key.trim();
            if drop_keys.contains(&key) {
                continue;
            }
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

pub(crate) fn default_wizard_cache_root() -> PathBuf {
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
        if let Some(home) = std::env::var_os("HOME")
            && !home.is_empty()
        {
            return PathBuf::from(home).join(".cache/wizard-android");
        }
        preferred
    }
}

/// Returns the default local directory containing the official API 10 ARMv7
/// Ranchu base image (`kernel-ranchu`, `ramdisk.img`, `system.img`).
pub fn default_api10_base_dir() -> Option<PathBuf> {
    let mut candidates = Vec::with_capacity(6);
    if let Ok(exe) = std::env::current_exe()
        && let Some(exe_dir) = exe.parent()
    {
        candidates.push(exe_dir.join("runtime").join("bases").join("api10"));
        if let Some(parent_dir) = exe_dir.parent() {
            candidates.push(parent_dir.join("runtime").join("bases").join("api10"));
        }
    }
    if let Ok(cwd) = std::env::current_dir() {
        candidates.push(cwd.join("runtime").join("bases").join("api10"));
    }
    candidates.push(default_wizard_cache_root().join("api10-base"));

    #[cfg(target_os = "linux")]
    candidates.push(PathBuf::from("/home/atlas/.cache/wizard-android/api10-base"));

    candidates.into_iter().find(|dir| {
        dir.join("kernel-ranchu").is_file()
            && dir.join("ramdisk.img").is_file()
            && dir.join("system.img").is_file()
    })
}

/// Returns the default cache directory for a transplanted firmware image under
/// the OS cache root (`<cache_root>/roms/<sanitized-name>`).
pub fn default_rom_cache_dir(firmware_path: &Path) -> PathBuf {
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
    let dir_name = if sanitized.is_empty() {
        "touchwiz-rom".to_string()
    } else {
        sanitized
    };

    default_wizard_cache_root().join("roms").join(dir_name)
}

/// Builds (or returns a valid cached copy of) a bootable TouchWiz ARMv7 Ranchu
/// ROM bundle from a Samsung Odin firmware archive.
pub fn prepare_touchwiz_rom(config: &TransplantConfig) -> Result<TransplantedRom, FirmwareError> {
    let fw_meta = fs::metadata(&config.firmware_path)?;
    let firmware_file_name = config
        .firmware_path
        .file_name()
        .and_then(|s| s.to_str())
        .unwrap_or_default()
        .to_string();
    let firmware_size = fw_meta.len();

    if let Some(cached) =
        load_cached_rom(config, &firmware_file_name, firmware_size)?
    {
        return Ok(cached);
    }

    let base_kernel = config.base_dir.join("kernel-ranchu");
    let base_ramdisk = config.base_dir.join("ramdisk.img");
    let base_system = config.base_dir.join("system.img");
    for required in [&base_kernel, &base_ramdisk, &base_system] {
        if !required.is_file() {
            return Err(FirmwareError::Transplant(format!(
                "missing required API 10 base file: {}",
                required.display()
            )));
        }
    }

    fs::create_dir_all(&config.output_dir)?;
    let work = TempWorkDir::create(config.output_dir.join(".work"))?;
    let extract_dir = work.path().join("extracted");
    let sysroot_dir = work.path().join("sysroot");
    fs::create_dir_all(&sysroot_dir)?;

    // 1. Extract system.img (or factoryfs.rfs / system.rfs) from the Samsung Odin archive.
    let extracted = extract_firmware(
        &config.firmware_path,
        &extract_dir,
        Some(&["system.img", "factoryfs.rfs", "system.rfs"]),
    )?;
    let system_src = extracted
        .extracted_files
        .iter()
        .find(|p| {
            p.kind == PartitionKind::System
                || p.name
                    .rsplit('/')
                    .next()
                    .is_some_and(|base| base.eq_ignore_ascii_case("system.img"))
        })
        .map(|p| p.path.clone())
        .ok_or_else(|| {
            FirmwareError::Transplant(format!(
                "firmware archive '{}' does not contain system.img",
                config.firmware_path.display()
            ))
        })?;

    // 2. Unpack FAT32/RFS system.img with mcopy.
    unpack_rfs_system_image(&system_src, &sysroot_dir)?;

    // 3. Convert Samsung RFS symlink stubs to real POSIX symlinks.
    let symlinks_decoded = convert_rfs_symlinks(&sysroot_dir)?;

    // 4. Overlay Ranchu/Goldfish emulator glue and matched AOSP 2.3.7 display/input stack.
    let mut hal_files_overlaid = 0usize;
    for rel in API10_OVERLAY_FILES {
        let dst = sysroot_dir.join(rel);
        dump_from_ext4(&base_system, &format!("/{rel}"), &dst)?;
        hal_files_overlaid += 1;
    }

    // Wrap qemu-props so dalvik.vm.heapsize=32m runs before Zygote starts.
    let qemu_props_bin = sysroot_dir.join("bin/qemu-props.bin");
    dump_from_ext4(&base_system, "/bin/qemu-props", &qemu_props_bin)?;
    fs::write(sysroot_dir.join("bin/qemu-props"), QEMU_PROPS_WRAPPER)?;
    hal_files_overlaid += 1;

    // Install clean init.goldfish.sh reinforcing dalvik.vm.heapsize and setup wizard bypass.
    fs::write(sysroot_dir.join("etc/init.goldfish.sh"), INIT_GOLDFISH_SH)?;
    hal_files_overlaid += 1;

    // Remove Broadcom-only hardware modules and ranchu pipe gralloc modules.
    for rel in REMOVED_HW_FILES {
        let target = sysroot_dir.join(rel);
        if target.exists() || target.is_symlink() {
            let _ = fs::remove_file(&target);
        }
    }

    // Configure software PixelFlinger 1.4 rendering straight to /dev/graphics/fb0.
    let egl_dir = sysroot_dir.join("lib/egl");
    fs::create_dir_all(&egl_dir)?;
    fs::write(egl_dir.join("egl.cfg"), "0 0 android\n")?;

    // Apply GT-S5360 telephony fixes so RIL connects over Ranchu's qemu_pipe
    // without crashing com.android.phone or InCallScreen.
    let libril_path = sysroot_dir.join("lib/libril.so");
    if libril_path.is_file() {
        let mut libril_bytes = fs::read(&libril_path)?;
        if patch_gb_libril_bytes(&mut libril_bytes) {
            fs::write(&libril_path, libril_bytes)?;
        }
    }
    let phone_apk_path = sysroot_dir.join("app/Phone.apk");
    if phone_apk_path.is_file() {
        let _ = patch_gb_phone_apk(&phone_apk_path)?;
    }

    // 5. Patch build.prop and read authentic model/version identity.
    let build_prop_path = sysroot_dir.join("build.prop");
    let raw_prop = fs::read_to_string(&build_prop_path)?;
    let patched_prop = patch_build_prop(&raw_prop, config.lcd_density, true);
    fs::write(&build_prop_path, &patched_prop)?;

    let model_code = read_prop_value(&patched_prop, "ro.product.model")
        .or_else(|| extracted.package.model_code.clone())
        .unwrap_or_else(|| "GT-S5360".to_string());
    let model_name = extracted
        .package
        .model_name
        .clone()
        .unwrap_or_else(|| format!("Samsung {model_code}"));
    let android_version = read_prop_value(&patched_prop, "ro.build.version.release")
        .unwrap_or_else(|| "2.3.6".to_string());

    // 6. Normalize POSIX permissions before packing ext4.
    normalize_permissions(&sysroot_dir, &sysroot_dir)?;

    // 7. Pack Ranchu-compatible ext4 partition images.
    let system_img = config.output_dir.join("system.img");
    let userdata_img = config.output_dir.join("userdata.img");
    let cache_img = config.output_dir.join("cache.img");

    create_ext4_image(&system_img, config.system_size_mb, Some(&sysroot_dir))?;
    create_ext4_image(&userdata_img, config.userdata_size_mb, None)?;
    create_ext4_image(&cache_img, DEFAULT_CACHE_SIZE_MB, None)?;

    // 8. Copy kernel and ramdisk alongside the partition images.
    let kernel_path = config.output_dir.join("kernel-ranchu");
    let ramdisk_path = config.output_dir.join("ramdisk.img");
    fs::copy(&base_kernel, &kernel_path)?;
    fs::copy(&base_ramdisk, &ramdisk_path)?;

    let (lcd_width, lcd_height) = dimensions_for_density(config.lcd_density);
    let rom = TransplantedRom {
        output_dir: config.output_dir.clone(),
        kernel_path,
        ramdisk_path,
        system_img,
        userdata_img,
        cache_img,
        model_code,
        model_name,
        android_version,
        lcd_width,
        lcd_height,
        lcd_density: config.lcd_density,
        symlinks_decoded,
        hal_files_overlaid,
        cached: false,
    };

    let meta = CacheMeta {
        firmware_file_name,
        firmware_size,
        lcd_density: config.lcd_density,
        system_size_mb: config.system_size_mb,
        userdata_size_mb: config.userdata_size_mb,
        rom: rom.clone(),
    };
    let meta_json = serde_json::to_string_pretty(&meta)?;
    fs::write(config.output_dir.join(CACHE_META_FILE), meta_json)?;

    // `work` drops here, removing extracted/ and sysroot/.
    Ok(rom)
}

fn load_cached_rom(
    config: &TransplantConfig,
    firmware_file_name: &str,
    firmware_size: u64,
) -> Result<Option<TransplantedRom>, FirmwareError> {
    let meta_path = config.output_dir.join(CACHE_META_FILE);
    if !meta_path.is_file() {
        return Ok(None);
    }

    let raw = match fs::read_to_string(&meta_path) {
        Ok(s) => s,
        Err(_) => return Ok(None),
    };
    let meta: CacheMeta = match serde_json::from_str(&raw) {
        Ok(m) => m,
        Err(_) => return Ok(None),
    };

    if meta.firmware_file_name != firmware_file_name
        || meta.firmware_size != firmware_size
        || meta.lcd_density != config.lcd_density
        || meta.system_size_mb != config.system_size_mb
        || meta.userdata_size_mb != config.userdata_size_mb
    {
        return Ok(None);
    }

    let mut rom = meta.rom;
    let all_present = rom.kernel_path.is_file()
        && rom.ramdisk_path.is_file()
        && rom.system_img.is_file()
        && rom.userdata_img.is_file()
        && rom.cache_img.is_file();
    if !all_present {
        return Ok(None);
    }

    rom.cached = true;
    Ok(Some(rom))
}

fn unpack_rfs_system_image(system_img: &Path, dst_dir: &Path) -> Result<(), FirmwareError> {
    let list_out = Command::new("mdir")
        .args(["-b", "-i"])
        .arg(system_img)
        .arg("::")
        .output()
        .map_err(|e| FirmwareError::Transplant(format!("failed to execute mdir: {e}")))?;

    if !list_out.status.success() {
        return Err(FirmwareError::Transplant(format!(
            "mdir failed on {}: {}",
            system_img.display(),
            String::from_utf8_lossy(&list_out.stderr).trim()
        )));
    }

    let entries: Vec<String> = String::from_utf8_lossy(&list_out.stdout)
        .lines()
        .map(str::trim)
        .filter(|line| !line.is_empty())
        .map(ToOwned::to_owned)
        .collect();

    if entries.is_empty() {
        return Err(FirmwareError::Transplant(format!(
            "no entries found in FAT32/RFS image {}",
            system_img.display()
        )));
    }

    let mut cmd = Command::new("mcopy");
    cmd.args(["-s", "-i"]).arg(system_img);
    for entry in &entries {
        cmd.arg(entry);
    }
    cmd.arg(dst_dir);

    let out = cmd
        .output()
        .map_err(|e| FirmwareError::Transplant(format!("failed to execute mcopy: {e}")))?;
    if !out.status.success() {
        return Err(FirmwareError::Transplant(format!(
            "mcopy failed on {}: {}",
            system_img.display(),
            String::from_utf8_lossy(&out.stderr).trim()
        )));
    }

    Ok(())
}

fn convert_rfs_symlinks(dir: &Path) -> Result<usize, FirmwareError> {
    let mut decoded_count = 0usize;

    for entry_res in fs::read_dir(dir)? {
        let entry = entry_res?;
        let path = entry.path();
        let meta = fs::symlink_metadata(&path)?;
        let file_type = meta.file_type();

        if file_type.is_symlink() {
            continue;
        }
        if file_type.is_dir() {
            decoded_count += convert_rfs_symlinks(&path)?;
            continue;
        }
        if !file_type.is_file() {
            continue;
        }

        let len = meta.len();
        if len < 10 || len > RFS_SYMLINK_MAX_BYTES as u64 {
            continue;
        }

        let mut buf = Vec::with_capacity(len as usize);
        File::open(&path)?.read_to_end(&mut buf)?;

        if let Some(target) = decode_rfs_symlink(&buf) {
            fs::remove_file(&path)?;
            create_symlink(&target, &path)?;
            decoded_count += 1;
        }
    }

    Ok(decoded_count)
}

#[cfg(unix)]
fn create_symlink(target: &str, link_path: &Path) -> Result<(), FirmwareError> {
    std::os::unix::fs::symlink(target, link_path)?;
    Ok(())
}

#[cfg(not(unix))]
fn create_symlink(_target: &str, link_path: &Path) -> Result<(), FirmwareError> {
    Err(FirmwareError::Transplant(format!(
        "POSIX symlinks are unsupported on this platform: {}",
        link_path.display()
    )))
}

fn dump_from_ext4(img_path: &Path, guest_path: &str, dst_path: &Path) -> Result<(), FirmwareError> {
    if let Some(parent) = dst_path.parent() {
        fs::create_dir_all(parent)?;
    }

    let dump_cmd = format!("dump {guest_path} {}", dst_path.display());
    let out = Command::new("debugfs")
        .args(["-R", &dump_cmd])
        .arg(img_path)
        .output()
        .map_err(|e| FirmwareError::Transplant(format!("failed to execute debugfs: {e}")))?;

    if !out.status.success() || !dst_path.is_file() {
        return Err(FirmwareError::Transplant(format!(
            "debugfs failed to extract '{guest_path}' from {}: {}",
            img_path.display(),
            String::from_utf8_lossy(&out.stderr).trim()
        )));
    }

    Ok(())
}

fn normalize_permissions(root: &Path, dir: &Path) -> Result<(), FirmwareError> {
    set_mode(dir, 0o755)?;

    for entry_res in fs::read_dir(dir)? {
        let entry = entry_res?;
        let path = entry.path();
        let meta = fs::symlink_metadata(&path)?;
        let file_type = meta.file_type();

        if file_type.is_symlink() {
            continue;
        }
        if file_type.is_dir() {
            normalize_permissions(root, &path)?;
            continue;
        }

        let rel = path.strip_prefix(root).unwrap_or(&path);
        let rel_str = rel.to_string_lossy();
        let is_exec = rel_str.starts_with("bin/")
            || rel_str.starts_with("xbin/")
            || (rel_str.starts_with("etc/init") && rel_str.ends_with(".sh"));
        set_mode(&path, if is_exec { 0o755 } else { 0o644 })?;
    }

    Ok(())
}

#[cfg(unix)]
fn set_mode(path: &Path, mode: u32) -> Result<(), FirmwareError> {
    use std::os::unix::fs::PermissionsExt;
    fs::set_permissions(path, fs::Permissions::from_mode(mode))?;
    Ok(())
}

#[cfg(not(unix))]
fn set_mode(_path: &Path, _mode: u32) -> Result<(), FirmwareError> {
    Ok(())
}

pub(crate) fn create_ext4_image(
    img_path: &Path,
    size_mb: u32,
    source_dir: Option<&Path>,
) -> Result<(), FirmwareError> {
    if img_path.exists() {
        fs::remove_file(img_path)?;
    }

    let size_bytes = u64::from(size_mb)
        .checked_mul(1024 * 1024)
        .ok_or_else(|| FirmwareError::Transplant("ext4 image size overflow".to_string()))?;
    let file = File::create(img_path)?;
    file.set_len(size_bytes)?;
    drop(file);

    let mut cmd = Command::new("mke2fs");
    cmd.args(["-q", "-t", "ext4", "-b", "4096", "-I", "256", "-O", RANCHU_EXT4_FEATURES]);
    if let Some(dir) = source_dir {
        cmd.arg("-d").arg(dir);
    }
    cmd.arg("-F").arg(img_path);

    let out = cmd
        .output()
        .map_err(|e| FirmwareError::Transplant(format!("failed to execute mke2fs: {e}")))?;
    if !out.status.success() {
        return Err(FirmwareError::Transplant(format!(
            "mke2fs failed for {}: {}",
            img_path.display(),
            String::from_utf8_lossy(&out.stderr).trim()
        )));
    }

    Ok(())
}

pub(crate) fn read_prop_value(props: &str, key: &str) -> Option<String> {
    for line in props.lines() {
        let trimmed = line.trim();
        if trimmed.is_empty() || trimmed.starts_with('#') {
            continue;
        }
        if let Some((k, v)) = trimmed.split_once('=')
            && k.trim() == key
        {
            return Some(v.trim().to_string());
        }
    }
    None
}

fn dimensions_for_density(lcd_density: u32) -> (u32, u32) {
    match lcd_density {
        0..=140 => (240, 320),
        141..=200 => (320, 480),
        _ => (480, 800),
    }
}

/// Patches Samsung `GT-S5360` `libril.so` (`S5360DXMJ1`) so it works with
/// AOSP API 10 `libreference-ril.so` on Ranchu:
/// 1. `RIL_register` (`0x5c38`): `cmp r2, #1` -> `cmp r2, #2` to accept `RIL_VERSION == 4`
///    while preserving Samsung's OEM request table (e.g. `10014` `LOCK_INFO`).
/// 2. `dispatchRaw` (`0x4784`, `OEM_HOOK_RAW`): return `RIL_E_REQUEST_NOT_SUPPORTED` (6)
///    instead of echoing Samsung's 4-byte `[06 05 00 04]` PIN-retry query back to
///    `IccCard.getPinRemainingDone(IccCard.java:906)`, which indexes `byte[4..8]`.
///
/// Only mutates bytes when the exact expected `S5360DXMJ1` signatures match.
fn patch_gb_libril_bytes(bytes: &mut [u8]) -> bool {
    const VERSION_CHECK_OFF: usize = 0x5c38;
    const DISPATCH_RAW_OFF: usize = 0x4784;
    const EXPECTED_DISPATCH_PROLOGUE: [u8; 16] = [
        0x70, 0xb5, 0x82, 0xb0, 0x10, 0x4c, 0x0d, 0x1c, 0x00, 0x23, 0x01, 0xa9, 0x7c, 0x44, 0x06,
        0x1c,
    ];
    // push {lr}; movs r0, r1; movs r1, #6; movs r2, #0; movs r3, #0;
    // bl RIL_onRequestComplete (0x41dc); pop {pc}
    const DISPATCH_RAW_STUB: [u8; 16] = [
        0x00, 0xb5, 0x08, 0x1c, 0x06, 0x21, 0x00, 0x22, 0x00, 0x23, 0xff, 0xf7, 0x25, 0xfd, 0x00,
        0xbd,
    ];

    if bytes.len() <= VERSION_CHECK_OFF + 2 || bytes.len() <= DISPATCH_RAW_OFF + 16 {
        return false;
    }
    if bytes[VERSION_CHECK_OFF..VERSION_CHECK_OFF + 2] != [0x01, 0x2a]
        || bytes[DISPATCH_RAW_OFF..DISPATCH_RAW_OFF + 16] != EXPECTED_DISPATCH_PROLOGUE
    {
        return false;
    }

    bytes[VERSION_CHECK_OFF] = 0x02;
    bytes[DISPATCH_RAW_OFF..DISPATCH_RAW_OFF + 16].copy_from_slice(&DISPATCH_RAW_STUB);
    true
}

/// Replaces `@0x02050000..02050002` TouchWiz color resource references in a compiled
/// Android binary XML buffer with literal `TYPE_INT_COLOR_RGB8` (`0x1d`) values so
/// `Phone.apk`'s `InCallScreen` renders without preloading `twframework-res.apk`.
fn inline_twframework_colors_in_xml(buf: &mut [u8]) -> usize {
    const COLOR_MAP: [(u32, u32); 3] = [
        (0x0205_0000, 0xffff_ffff),
        (0x0205_0001, 0xff00_0000),
        (0x0205_0002, 0xff46_aeff),
    ];

    let mut replaced = 0usize;
    if buf.len() < 8 {
        return 0;
    }
    for off in 0..=buf.len() - 8 {
        if buf[off..off + 4] == [0x08, 0x00, 0x00, 0x01] {
            let val = u32::from_le_bytes([buf[off + 4], buf[off + 5], buf[off + 6], buf[off + 7]]);
            if let Some(&(_, argb)) = COLOR_MAP.iter().find(|(res_id, _)| *res_id == val) {
                buf[off + 3] = 0x1d;
                buf[off + 4..off + 8].copy_from_slice(&argb.to_le_bytes());
                replaced += 1;
            }
        }
    }
    replaced
}

fn patch_gb_phone_apk(apk_path: &Path) -> Result<usize, FirmwareError> {
    use std::io::Write;
    use zip::write::SimpleFileOptions;

    let src_bytes = fs::read(apk_path)?;
    let reader = std::io::Cursor::new(&src_bytes);
    let mut archive = zip::ZipArchive::new(reader)
        .map_err(|e| FirmwareError::Transplant(format!("failed to open Phone.apk: {e}")))?;

    let tmp_path = apk_path.with_extension("apk.tmp");
    let out_file = File::create(&tmp_path)?;
    let mut writer = zip::ZipWriter::new(out_file);
    let mut total_replaced = 0usize;

    for idx in 0..archive.len() {
        let mut entry = archive
            .by_index(idx)
            .map_err(|e| FirmwareError::Transplant(format!("failed to read Phone.apk entry: {e}")))?;
        let name = entry.name().to_string();
        let method = entry.compression();
        let mut data = Vec::with_capacity(entry.size() as usize);
        entry.read_to_end(&mut data)?;

        if name.starts_with("res/") && name.ends_with(".xml") {
            total_replaced += inline_twframework_colors_in_xml(&mut data);
        }

        let opts = SimpleFileOptions::default().compression_method(method);
        writer
            .start_file(&name, opts)
            .map_err(|e| FirmwareError::Transplant(format!("failed to write Phone.apk entry: {e}")))?;
        writer.write_all(&data)?;
    }

    writer
        .finish()
        .map_err(|e| FirmwareError::Transplant(format!("failed to finalize Phone.apk: {e}")))?;

    if total_replaced > 0 {
        fs::rename(&tmp_path, apk_path)?;
    } else {
        let _ = fs::remove_file(&tmp_path);
    }

    Ok(total_replaced)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn decode_rfs_symlink_toolbox_exact_bytes() {
        // Real Samsung GT-S5360 RFS symlink bytes for /system/bin/rm -> toolbox.
        let bytes: [u8; 30] = [
            0x99, 0x86, 0xa7, 0xdf, 0x64, 0x00, 0x07, 0x00, 0x74, 0x00, 0x6f, 0x00, 0x6f, 0x00,
            0x6c, 0x00, 0x62, 0x00, 0x6f, 0x00, 0x78, 0x00, 0x00, 0x00, 0xc3, 0xa7, 0x82, 0x17,
            0xcd, 0x8a,
        ];
        assert_eq!(decode_rfs_symlink(&bytes).as_deref(), Some("toolbox"));
    }

    #[test]
    fn decode_rfs_symlink_rejects_non_magic_and_truncated() {
        assert_eq!(decode_rfs_symlink(b"not a symlink"), None);
        assert_eq!(decode_rfs_symlink(&[0x99, 0x86, 0xa7, 0xdf, 0x64, 0x00]), None);

        // Claims length 10 chars (20 bytes) but only 4 bytes follow.
        let truncated = [
            0x99, 0x86, 0xa7, 0xdf, 0x64, 0x00, 0x0a, 0x00, 0x74, 0x00, 0x6f, 0x00,
        ];
        assert_eq!(decode_rfs_symlink(&truncated), None);
    }

    #[test]
    fn patch_build_prop_preserves_identity_and_applies_overrides() {
        let orig = "\
# Samsung S5360 build.prop
ro.product.model=GT-S5360
ro.product.brand=samsung
ro.product.manufacturer=samsung
ro.build.display.id=GINGERBREAD.DXMJ1
ro.build.version.release=2.3.6
ro.build.version.sdk=10
rild.libpath=/system/lib/libbrcm_ril.so
rild.libargs=-d /dev/smd0
debug.sf.hw=1
debug.composition.type=mdp
dalvik.vm.heapsize=64m
ro.sf.lcd_density=120
ro.kernel.qemu=0
ro.setupwizard.mode=OPTIONAL
+=wifi.interface=wl0.1
";
        let patched = patch_build_prop(orig, 120, true);
        assert!(patched.contains("ro.product.model=GT-S5360\n"));
        assert!(patched.contains("ro.product.brand=samsung\n"));
        assert!(patched.contains("ro.build.display.id=GINGERBREAD.DXMJ1\n"));
        assert!(patched.contains("ro.build.version.release=2.3.6\n"));
        assert!(patched.contains("rild.libpath=/system/lib/libreference-ril.so\n"));
        assert!(patched.contains("rild.libargs=-d /dev/ttyS0\n"));
        assert!(patched.contains("ro.kernel.qemu=1\n"));
        assert!(patched.contains("ro.setupwizard.mode=DISABLED\n"));
        assert!(patched.contains("ro.sf.lcd_density=120\n"));
        assert!(patched.contains("debug.sf.hw=0\n"));
        assert!(patched.contains("dalvik.vm.heapsize=32m\n"));
        assert!(patched.contains("ro.kernel.android.checkjni=0\n"));
        assert!(!patched.contains("debug.composition.type"));
        assert!(!patched.contains("+=wifi.interface"));
        assert!(!patched.contains("libbrcm_ril.so"));
    }

    #[test]
    fn cache_meta_roundtrip() {
        let rom = TransplantedRom {
            output_dir: PathBuf::from("/tmp/out"),
            kernel_path: PathBuf::from("/tmp/out/kernel-ranchu"),
            ramdisk_path: PathBuf::from("/tmp/out/ramdisk.img"),
            system_img: PathBuf::from("/tmp/out/system.img"),
            userdata_img: PathBuf::from("/tmp/out/userdata.img"),
            cache_img: PathBuf::from("/tmp/out/cache.img"),
            model_code: "GT-S5360".to_string(),
            model_name: "Samsung Galaxy Y".to_string(),
            android_version: "2.3.6".to_string(),
            lcd_width: 240,
            lcd_height: 320,
            lcd_density: 120,
            symlinks_decoded: 55,
            hal_files_overlaid: 14,
            cached: false,
        };
        let meta = CacheMeta {
            firmware_file_name: "GT-S5360_XME_S5360DXMJ1.zip".to_string(),
            firmware_size: 123_456,
            lcd_density: 120,
            system_size_mb: 280,
            userdata_size_mb: 256,
            rom,
        };
        let json = serde_json::to_string(&meta).unwrap();
        let parsed: CacheMeta = serde_json::from_str(&json).unwrap();
        assert_eq!(meta, parsed);
    }

    #[test]
    fn patch_gb_libril_guards_and_patches_exact_signature() {
        let mut unknown = vec![0u8; 0x6000];
        assert!(!patch_gb_libril_bytes(&mut unknown));

        let mut matching = vec![0u8; 0x6000];
        matching[0x5c38..0x5c3a].copy_from_slice(&[0x01, 0x2a]);
        matching[0x4784..0x4794].copy_from_slice(&[
            0x70, 0xb5, 0x82, 0xb0, 0x10, 0x4c, 0x0d, 0x1c, 0x00, 0x23, 0x01, 0xa9, 0x7c, 0x44,
            0x06, 0x1c,
        ]);
        assert!(patch_gb_libril_bytes(&mut matching));
        assert_eq!(&matching[0x5c38..0x5c3a], &[0x02, 0x2a]);
        assert_eq!(&matching[0x4784..0x478a], &[0x00, 0xb5, 0x08, 0x1c, 0x06, 0x21]);
        // Idempotent: second run returns false.
        assert!(!patch_gb_libril_bytes(&mut matching));
    }

    #[test]
    fn inline_twframework_colors_replaces_known_ids() {
        let mut buf = [
            0x08, 0x00, 0x00, 0x01, 0x02, 0x00, 0x05, 0x02, // @0x02050002 -> #ff46aeff
            0x08, 0x00, 0x00, 0x01, 0x99, 0x00, 0x05, 0x01, // untouched
        ];
        assert_eq!(inline_twframework_colors_in_xml(&mut buf), 1);
        assert_eq!(
            &buf[0..8],
            &[0x08, 0x00, 0x00, 0x1d, 0xff, 0xae, 0x46, 0xff]
        );
        assert_eq!(
            &buf[8..16],
            &[0x08, 0x00, 0x00, 0x01, 0x99, 0x00, 0x05, 0x01]
        );
    }
}
