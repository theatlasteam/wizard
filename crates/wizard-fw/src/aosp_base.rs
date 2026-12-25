//! On-demand downloader and cache lookup for Google's official AOSP ARMv7
//! Ranchu/Goldfish emulator base system images (`API 10` through `API 24`).

use std::fs::{self, File};
use std::io;
use std::path::{Path, PathBuf};
#[cfg(not(target_os = "android"))]
use std::process::Command;

use zip::ZipArchive;

use crate::FirmwareError;
use crate::transplant::default_wizard_cache_root;

/// Metadata for an official Google AOSP ARMv7 system image archive.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct AospBaseSpec {
    pub api_level: u32,
    pub android_label: &'static str,
    pub archive_name: &'static str,
    pub url: &'static str,
}

const AOSP_BASE_SPECS: &[AospBaseSpec] = &[
    AospBaseSpec {
        api_level: 10,
        android_label: "Android 2.3.7 Gingerbread",
        archive_name: "armeabi-v7a-10_r05.zip",
        url: "https://dl.google.com/android/repository/sys-img/android/armeabi-v7a-10_r05.zip",
    },
    AospBaseSpec {
        api_level: 14,
        android_label: "Android 4.0.2 Ice Cream Sandwich",
        archive_name: "sysimg_armv7a-14_r02.zip",
        url: "https://dl.google.com/android/repository/sys-img/android/sysimg_armv7a-14_r02.zip",
    },
    AospBaseSpec {
        api_level: 15,
        android_label: "Android 4.0.4 Ice Cream Sandwich",
        archive_name: "armeabi-v7a-15_r05.zip",
        url: "https://dl.google.com/android/repository/sys-img/android/armeabi-v7a-15_r05.zip",
    },
    AospBaseSpec {
        api_level: 16,
        android_label: "Android 4.1.2 Jelly Bean",
        archive_name: "armeabi-v7a-16_r06.zip",
        url: "https://dl.google.com/android/repository/sys-img/android/armeabi-v7a-16_r06.zip",
    },
    AospBaseSpec {
        api_level: 17,
        android_label: "Android 4.2.2 Jelly Bean",
        archive_name: "armeabi-v7a-17_r06.zip",
        url: "https://dl.google.com/android/repository/sys-img/android/armeabi-v7a-17_r06.zip",
    },
    AospBaseSpec {
        api_level: 18,
        android_label: "Android 4.3 Jelly Bean",
        archive_name: "armeabi-v7a-18_r05.zip",
        url: "https://dl.google.com/android/repository/sys-img/android/armeabi-v7a-18_r05.zip",
    },
    AospBaseSpec {
        api_level: 19,
        android_label: "Android 4.4.2 KitKat",
        archive_name: "armeabi-v7a-19_r05.zip",
        url: "https://dl.google.com/android/repository/sys-img/android/armeabi-v7a-19_r05.zip",
    },
    AospBaseSpec {
        api_level: 21,
        android_label: "Android 5.0 Lollipop",
        archive_name: "armeabi-v7a-21_r04.zip",
        url: "https://dl.google.com/android/repository/sys-img/android/armeabi-v7a-21_r04.zip",
    },
    AospBaseSpec {
        api_level: 22,
        android_label: "Android 5.1 Lollipop",
        archive_name: "armeabi-v7a-22_r02.zip",
        url: "https://dl.google.com/android/repository/sys-img/android/armeabi-v7a-22_r02.zip",
    },
    AospBaseSpec {
        api_level: 23,
        android_label: "Android 6.0 Marshmallow",
        archive_name: "armeabi-v7a-23_r06.zip",
        url: "https://dl.google.com/android/repository/sys-img/android/armeabi-v7a-23_r06.zip",
    },
    AospBaseSpec {
        api_level: 24,
        android_label: "Android 7.0 Nougat",
        archive_name: "armeabi-v7a-24_r07.zip",
        url: "https://dl.google.com/android/repository/sys-img/android/armeabi-v7a-24_r07.zip",
    },
];

/// Resolves an Android API level to the matching official AOSP ARMv7 base image.
///
/// API `11..=13` (Honeycomb) maps to API `10`, and API `20` (KitKat Wear) maps to API `19`.
pub fn aosp_base_for_api(api_level: u32) -> Option<AospBaseSpec> {
    let mapped = match api_level {
        10..=13 => 10,
        20 => 19,
        other => other,
    };
    AOSP_BASE_SPECS
        .iter()
        .copied()
        .find(|spec| spec.api_level == mapped)
}

/// Returns the default cache directory for an AOSP base image:
/// `<wizard_cache_root>/api{api_level}-base`.
pub fn default_api_base_dir(api_level: u32) -> PathBuf {
    default_wizard_cache_root().join(format!("api{api_level}-base"))
}

/// Checks known runtime and cache locations for a complete AOSP base image
/// containing `kernel-ranchu` (or `kernel-qemu`), `ramdisk.img`, and `system.img`.
pub fn find_cached_api_base_dir(api_level: u32) -> Option<PathBuf> {
    let mut candidates = Vec::with_capacity(6);
    let runtime_sub = Path::new("runtime").join("bases").join(format!("api{api_level}"));

    if let Ok(exe) = std::env::current_exe()
        && let Some(exe_dir) = exe.parent()
    {
        candidates.push(exe_dir.join(&runtime_sub));
        if let Some(parent_dir) = exe_dir.parent() {
            candidates.push(parent_dir.join(&runtime_sub));
        }
    }
    if let Ok(cwd) = std::env::current_dir() {
        candidates.push(cwd.join(&runtime_sub));
    }
    candidates.push(default_api_base_dir(api_level));

    #[cfg(target_os = "linux")]
    candidates.push(PathBuf::from(format!(
        "/home/atlas/.cache/wizard-android/api{api_level}-base"
    )));

    candidates.into_iter().find(|dir| is_complete_base_dir(dir))
}

/// Returns `true` if `dir` contains the minimum files required to boot/transplant
/// an AOSP base image.
fn is_complete_base_dir(dir: &Path) -> bool {
    let has_kernel = dir.join("kernel-ranchu").is_file() || dir.join("kernel-qemu").is_file();
    has_kernel && dir.join("ramdisk.img").is_file() && dir.join("system.img").is_file()
}

/// Ensures the official AOSP ARMv7 base image for `api_level` is available locally,
/// downloading and extracting it on demand when absent.
pub fn ensure_aosp_base(
    api_level: u32,
    on_progress: &mut dyn FnMut(&str),
) -> Result<PathBuf, FirmwareError> {
    let spec = aosp_base_for_api(api_level).ok_or_else(|| {
        FirmwareError::UnsupportedFormat(format!(
            "unsupported Android API level {api_level} (supported: 10-24)"
        ))
    })?;

    if let Some(dir) = find_cached_api_base_dir(spec.api_level) {
        on_progress(&format!(
            "Using cached AOSP API {} base ({})",
            spec.api_level,
            dir.display()
        ));
        return Ok(dir);
    }
    if api_level != spec.api_level
        && let Some(dir) = find_cached_api_base_dir(api_level)
    {
        on_progress(&format!(
            "Using cached AOSP API {} base ({})",
            api_level,
            dir.display()
        ));
        return Ok(dir);
    }

    let target_dir = default_api_base_dir(spec.api_level);
    fs::create_dir_all(&target_dir)?;

    let tmp_zip = target_dir.join(format!(".download-{}.zip", spec.api_level));
    let _cleanup = TempFileGuard(tmp_zip.clone());

    on_progress(&format!(
        "Downloading AOSP {} base ({})...",
        spec.android_label, spec.archive_name
    ));
    download_with_curl(spec.url, &tmp_zip)?;

    on_progress(&format!(
        "Extracting AOSP API {} base images...",
        spec.api_level
    ));
    extract_base_zip(&tmp_zip, &target_dir)?;

    if !is_complete_base_dir(&target_dir) {
        return Err(FirmwareError::Transplant(format!(
            "downloaded archive {} did not contain required kernel-ranchu/kernel-qemu, ramdisk.img, and system.img",
            spec.archive_name
        )));
    }

    on_progress(&format!(
        "AOSP API {} base ready at {}",
        spec.api_level,
        target_dir.display()
    ));
    Ok(target_dir)
}

/// RAII guard that removes a temporary file on drop.
struct TempFileGuard(PathBuf);

impl Drop for TempFileGuard {
    fn drop(&mut self) {
        let _ = fs::remove_file(&self.0);
    }
}

#[cfg(target_os = "android")]
fn download_with_curl(url: &str, dest_path: &Path) -> Result<(), FirmwareError> {
    // Android app sandboxes cannot exec a system `curl`; use the in-process HTTPS client.
    let response = ureq::get(url)
        .timeout(std::time::Duration::from_secs(900))
        .call()
        .map_err(|e| FirmwareError::Transplant(format!("download failed for {url}: {e}")))?;
    let mut reader = response.into_reader();
    let mut out = File::create(dest_path)?;
    let bytes = io::copy(&mut reader, &mut out)
        .map_err(|e| FirmwareError::Transplant(format!("failed writing download: {e}")))?;
    out.sync_all()?;
    if bytes == 0 {
        return Err(FirmwareError::Transplant(format!(
            "download from {url} was empty"
        )));
    }
    Ok(())
}

#[cfg(not(target_os = "android"))]
fn download_with_curl(url: &str, dest_path: &Path) -> Result<(), FirmwareError> {
    let mut cmd = Command::new("curl");
    cmd.args(["-fSL", "--retry", "2", "--connect-timeout", "20", "-o"])
        .arg(dest_path)
        .arg(url);
    #[cfg(target_os = "windows")]
    {
        use std::os::windows::process::CommandExt;
        cmd.creation_flags(0x0800_0000);
    }

    let out = cmd.output().map_err(|e| {
        if e.kind() == io::ErrorKind::NotFound {
            FirmwareError::Transplant(
                "required tool 'curl' not found on PATH; cannot download AOSP base image"
                    .to_string(),
            )
        } else {
            FirmwareError::Transplant(format!("failed to execute curl: {e}"))
        }
    })?;

    if !out.status.success() {
        return Err(FirmwareError::Transplant(format!(
            "curl failed downloading {url}: {}",
            String::from_utf8_lossy(&out.stderr).trim()
        )));
    }
    Ok(())
}

fn extract_base_zip(zip_path: &Path, target_dir: &Path) -> Result<(), FirmwareError> {
    let file = File::open(zip_path)?;
    let mut archive = ZipArchive::new(file)?;
    let mut extracted_kernel_ranchu = false;

    for i in 0..archive.len() {
        let mut entry = archive.by_index(i)?;
        if entry.is_dir() {
            continue;
        }
        let name = entry.name().to_string();
        let base = name.rsplit('/').next().unwrap_or(&name);

        let dest_name = match base {
            "kernel-ranchu" => {
                extracted_kernel_ranchu = true;
                "kernel-ranchu"
            }
            "kernel-qemu" => {
                if extracted_kernel_ranchu {
                    continue;
                }
                "kernel-ranchu"
            }
            "ramdisk.img" => "ramdisk.img",
            "build.prop" => "build.prop",
            "system.img" => "system.img",
            _ => continue,
        };

        let dest_path = target_dir.join(dest_name);
        let tmp_path = target_dir.join(format!(".tmp-{dest_name}"));
        let mut out = File::create(&tmp_path)?;
        io::copy(&mut entry, &mut out)?;
        drop(out);

        if dest_name == "kernel-ranchu" {
            set_exec_mode(&tmp_path)?;
        }
        fs::rename(&tmp_path, &dest_path)?;
    }

    Ok(())
}

#[cfg(unix)]
fn set_exec_mode(path: &Path) -> Result<(), FirmwareError> {
    use std::os::unix::fs::PermissionsExt;
    fs::set_permissions(path, fs::Permissions::from_mode(0o755))?;
    Ok(())
}

#[cfg(not(unix))]
fn set_exec_mode(_path: &Path) -> Result<(), FirmwareError> {
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn aosp_base_for_api_maps_supported_levels() {
        let expected = [
            (10, 10, "armeabi-v7a-10_r05.zip"),
            (11, 10, "armeabi-v7a-10_r05.zip"),
            (13, 10, "armeabi-v7a-10_r05.zip"),
            (14, 14, "sysimg_armv7a-14_r02.zip"),
            (15, 15, "armeabi-v7a-15_r05.zip"),
            (16, 16, "armeabi-v7a-16_r06.zip"),
            (17, 17, "armeabi-v7a-17_r06.zip"),
            (18, 18, "armeabi-v7a-18_r05.zip"),
            (19, 19, "armeabi-v7a-19_r05.zip"),
            (20, 19, "armeabi-v7a-19_r05.zip"),
            (21, 21, "armeabi-v7a-21_r04.zip"),
            (22, 22, "armeabi-v7a-22_r02.zip"),
            (23, 23, "armeabi-v7a-23_r06.zip"),
            (24, 24, "armeabi-v7a-24_r07.zip"),
        ];

        for (query_api, mapped_api, archive_name) in expected {
            let spec = aosp_base_for_api(query_api)
                .unwrap_or_else(|| panic!("expected spec for API {query_api}"));
            assert_eq!(spec.api_level, mapped_api);
            assert_eq!(spec.archive_name, archive_name);
            assert!(spec.url.starts_with("https://dl.google.com/android/repository/sys-img/android/"));
            assert!(spec.url.ends_with(archive_name));
        }

        assert!(aosp_base_for_api(9).is_none());
        assert!(aosp_base_for_api(25).is_none());
        assert!(aosp_base_for_api(34).is_none());
    }

    #[test]
    fn default_api_base_dir_uses_expected_suffix() {
        let dir = default_api_base_dir(16);
        assert_eq!(
            dir.file_name().and_then(|s| s.to_str()),
            Some("api16-base")
        );
    }
}
