use std::fs::{self, File};
use std::io::{Cursor, Write};
use std::path::{Path, PathBuf};
use std::process::Command;

use md5::{Digest, Md5};
use wizard_fw::extract::{CHUNK_TYPE_DONT_CARE, CHUNK_TYPE_RAW};
use wizard_fw::sparse::{SPARSE_HEADER_MAGIC, SPARSE_HEADER_SIZE};
use wizard_fw::{
    PartitionKind, UniversalTransplantConfig, inspect_firmware, prepare_any_touchwiz_firmware,
};
use zip::write::SimpleFileOptions;

struct ShmTestDir(PathBuf);

impl ShmTestDir {
    fn new(label: &str) -> Self {
        let base = if Path::new("/dev/shm").is_dir() {
            PathBuf::from("/dev/shm")
        } else {
            std::env::temp_dir()
        };
        let path = base.join(format!("wizard-fw-test-{}-{label}", std::process::id()));
        let _ = fs::remove_dir_all(&path);
        fs::create_dir_all(&path).expect("create shm test dir");
        Self(path)
    }

    fn path(&self) -> &Path {
        &self.0
    }
}

impl Drop for ShmTestDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

struct CwdGuard(PathBuf);

impl CwdGuard {
    fn enter(dir: &Path) -> Self {
        let prev = std::env::current_dir().expect("get cwd");
        std::env::set_current_dir(dir).expect("set cwd");
        Self(prev)
    }
}

impl Drop for CwdGuard {
    fn drop(&mut self) {
        let _ = std::env::set_current_dir(&self.0);
    }
}

fn build_tar_bytes(entries: &[(&str, &[u8])]) -> Vec<u8> {
    let mut tar_bytes = Vec::new();
    {
        let mut builder = tar::Builder::new(&mut tar_bytes);
        for &(name, data) in entries {
            let mut hdr = tar::Header::new_gnu();
            hdr.set_size(data.len() as u64);
            hdr.set_mode(0o644);
            hdr.set_cksum();
            builder.append_data(&mut hdr, name, data).unwrap();
        }
        builder.finish().unwrap();
    }
    tar_bytes
}

fn build_tar_md5_bytes(tar_name: &str, entries: &[(&str, &[u8])]) -> Vec<u8> {
    let mut out = build_tar_bytes(entries);
    let digest = format!("{:x}", Md5::digest(&out));
    // Pad trailer alignment naturally (standard Odin format is `<md5>  <name>\n`).
    let trailer = format!("{digest}  {tar_name}\n");
    out.extend_from_slice(trailer.as_bytes());
    out
}

fn build_sparse_from_raw(raw: &[u8]) -> Vec<u8> {
    let blk_sz = 4096usize;
    assert_eq!(raw.len() % blk_sz, 0);
    let total_blks = (raw.len() / blk_sz) as u32;

    // Encode contiguous non-zero runs as RAW and zero blocks as DONT_CARE.
    let mut chunks: Vec<(u16, u32, &[u8])> = Vec::new();
    let mut i = 0usize;
    while i < raw.len() / blk_sz {
        let start_blk = i;
        let is_zero = raw[i * blk_sz..(i + 1) * blk_sz].iter().all(|&b| b == 0);
        if is_zero {
            while i < raw.len() / blk_sz
                && raw[i * blk_sz..(i + 1) * blk_sz].iter().all(|&b| b == 0)
            {
                i += 1;
            }
            chunks.push((CHUNK_TYPE_DONT_CARE, (i - start_blk) as u32, &[]));
        } else {
            while i < raw.len() / blk_sz
                && raw[i * blk_sz..(i + 1) * blk_sz].iter().any(|&b| b != 0)
            {
                i += 1;
            }
            chunks.push((
                CHUNK_TYPE_RAW,
                (i - start_blk) as u32,
                &raw[start_blk * blk_sz..i * blk_sz],
            ));
        }
    }

    let mut sparse = Vec::new();
    sparse.extend_from_slice(&SPARSE_HEADER_MAGIC.to_le_bytes());
    sparse.extend_from_slice(&1u16.to_le_bytes());
    sparse.extend_from_slice(&0u16.to_le_bytes());
    sparse.extend_from_slice(&(SPARSE_HEADER_SIZE as u16).to_le_bytes());
    sparse.extend_from_slice(&12u16.to_le_bytes());
    sparse.extend_from_slice(&(blk_sz as u32).to_le_bytes());
    sparse.extend_from_slice(&total_blks.to_le_bytes());
    sparse.extend_from_slice(&(chunks.len() as u32).to_le_bytes());
    sparse.extend_from_slice(&0u32.to_le_bytes());

    for (chunk_type, chunk_blks, data) in chunks {
        let total_sz = 12u32 + data.len() as u32;
        sparse.extend_from_slice(&chunk_type.to_le_bytes());
        sparse.extend_from_slice(&0u16.to_le_bytes());
        sparse.extend_from_slice(&chunk_blks.to_le_bytes());
        sparse.extend_from_slice(&total_sz.to_le_bytes());
        sparse.extend_from_slice(data);
    }

    sparse
}

fn create_mock_ext4(img_path: &Path, size_mb: u64, src_dir: &Path) {
    let f = File::create(img_path).expect("create mock ext4 file");
    f.set_len(size_mb * 1024 * 1024).expect("set mock ext4 len");
    drop(f);

    let out = Command::new("mke2fs")
        .args([
            "-q",
            "-t",
            "ext4",
            "-b",
            "4096",
            "-I",
            "256",
            "-O",
            "^ext_attr,^dir_index,^64bit,^flex_bg,^metadata_csum,^metadata_csum_seed,^orphan_file,^huge_file,^dir_nlink,^extra_isize",
            "-d",
        ])
        .arg(src_dir)
        .arg("-F")
        .arg(img_path)
        .output()
        .expect("run mke2fs");
    assert!(
        out.status.success(),
        "mke2fs failed: {}",
        String::from_utf8_lossy(&out.stderr)
    );
}

fn debugfs_cat(img_path: &Path, guest_path: &str) -> String {
    let out = Command::new("debugfs")
        .args(["-R", &format!("cat {guest_path}")])
        .arg(img_path)
        .output()
        .expect("run debugfs cat");
    assert!(out.status.success(), "debugfs failed");
    String::from_utf8_lossy(&out.stdout).into_owned()
}

fn debugfs_stat_mode(img_path: &Path, guest_path: &str) -> Option<String> {
    let out = Command::new("debugfs")
        .args(["-R", &format!("stat {guest_path}")])
        .arg(img_path)
        .output()
        .expect("run debugfs stat");
    let text = String::from_utf8_lossy(&out.stdout);
    for line in text.lines() {
        if let Some(pos) = line.find("Mode:") {
            return Some(line[pos..].trim().to_string());
        }
    }
    None
}

#[test]
fn samfw_four_file_zip_selects_ap_archive() {
    let tmp = ShmTestDir::new("samfw_zip");
    let zip_path = tmp.path().join("SM-G900F_BTU_G900FXXU1ANG2.zip");

    let bl_tar = build_tar_md5_bytes("BL_G900F.tar", &[("aboot.mbn", b"BOOTLDR")]);
    let ap_tar = build_tar_md5_bytes("AP_G900F.tar", &[("system.img.ext4", b"SYSTEMDATA")]);
    let cp_tar = build_tar_md5_bytes("CP_G900F.tar", &[("modem.bin", b"MODEM")]);
    // Deliberately make CSC larger than AP to prove AP_ wins by name priority, not size.
    let big_csc_payload = vec![0xAAu8; 32 * 1024];
    let csc_tar = build_tar_md5_bytes("CSC_OXA_G900F.tar", &[("cache.img.ext4", &big_csc_payload)]);
    let home_csc_tar =
        build_tar_md5_bytes("HOME_CSC_OXA_G900F.tar", &[("hidden.img.ext4", &big_csc_payload)]);

    let mut zip_buf = Vec::new();
    {
        let mut writer = zip::ZipWriter::new(Cursor::new(&mut zip_buf));
        let opts = SimpleFileOptions::default().compression_method(zip::CompressionMethod::Stored);
        for (name, bytes) in [
            ("BL_G900F.tar.md5", bl_tar.as_slice()),
            ("AP_G900F.tar.md5", ap_tar.as_slice()),
            ("CP_G900F.tar.md5", cp_tar.as_slice()),
            ("CSC_OXA_G900F.tar.md5", csc_tar.as_slice()),
            ("HOME_CSC_OXA_G900F.tar.md5", home_csc_tar.as_slice()),
        ] {
            writer.start_file(name, opts).unwrap();
            writer.write_all(bytes).unwrap();
        }
        writer.finish().unwrap();
    }
    fs::write(&zip_path, &zip_buf).unwrap();

    let pkg = inspect_firmware(&zip_path).expect("inspect SamFW 4-file zip");
    assert_eq!(pkg.archive_name.as_deref(), Some("AP_G900F.tar.md5"));
    assert!(pkg.has_bootable_system_partition());
    assert!(
        pkg.partitions
            .iter()
            .any(|p| p.name == "system.img.ext4" && p.kind == PartitionKind::System)
    );
}

#[test]
fn universal_pipeline_end_to_end_sparse_ext4_gt_i9300() {
    let tmp = ShmTestDir::new("e2e_i9300");

    // 1. Build mock API 16 AOSP base at `<cwd>/runtime/bases/api16`.
    let base_dir = tmp.path().join("runtime/bases/api16");
    let base_sys_tree = tmp.path().join("mock_aosp_sys");
    for rel in [
        "bin",
        "etc",
        "lib/egl",
        "lib/hw",
    ] {
        fs::create_dir_all(base_sys_tree.join(rel)).unwrap();
    }
    fs::write(base_sys_tree.join("build.prop"), "ro.build.version.sdk=16\n").unwrap();
    fs::write(base_sys_tree.join("bin/qemud"), b"MOCK_QEMUD_BIN").unwrap();
    fs::write(base_sys_tree.join("bin/qemu-props"), b"MOCK_QEMU_PROPS").unwrap();
    fs::write(base_sys_tree.join("lib/libreference-ril.so"), b"MOCK_REF_RIL").unwrap();
    fs::write(base_sys_tree.join("lib/egl/libEGL_emulation.so"), b"MOCK_EGL_EMU").unwrap();
    fs::write(base_sys_tree.join("lib/hw/gralloc.goldfish.so"), b"MOCK_GRALLOC_GF").unwrap();

    fs::create_dir_all(&base_dir).unwrap();
    fs::write(base_dir.join("kernel-ranchu"), b"MOCK_KERNEL_RANCHU").unwrap();
    fs::write(base_dir.join("ramdisk.img"), b"MOCK_RAMDISK").unwrap();
    create_mock_ext4(&base_dir.join("system.img"), 16, &base_sys_tree);

    // 2. Build mock Samsung GT-I9300 ext4 system.img containing Mali HAL to remove.
    let sam_sys_tree = tmp.path().join("mock_samsung_sys");
    for rel in ["bin", "lib/egl", "lib/hw"] {
        fs::create_dir_all(sam_sys_tree.join(rel)).unwrap();
    }
    let samsung_prop = "\
# Samsung Galaxy S III
ro.product.model=GT-I9300
ro.product.brand=samsung
ro.product.name=m0xx
ro.build.version.release=4.1.2
ro.build.version.sdk=16
ro.build.display.id=JZO54K.I9300XXEMB5
ro.csc.sales_code=BTU
ro.sf.lcd_density=320
ro.kernel.qemu=0
rild.libpath=/system/lib/libsec-ril.so
ro.config.knox=1
";
    fs::write(sam_sys_tree.join("build.prop"), samsung_prop).unwrap();
    fs::write(sam_sys_tree.join("lib/egl/libEGL_mali.so"), b"VENDOR_MALI_TO_REMOVE").unwrap();
    fs::write(sam_sys_tree.join("lib/hw/gralloc.exynos4.so"), b"VENDOR_EXYNOS_TO_REMOVE").unwrap();

    let raw_sam_img_path = tmp.path().join("samsung_raw.img");
    create_mock_ext4(&raw_sam_img_path, 16, &sam_sys_tree);
    let raw_sam_bytes = fs::read(&raw_sam_img_path).unwrap();
    let sparse_sam_bytes = build_sparse_from_raw(&raw_sam_bytes);
    assert!(sparse_sam_bytes.len() < raw_sam_bytes.len());

    // 3. Wrap sparse system.img inside a real Odin `.tar.md5`.
    let fw_path = tmp.path().join("AP_I9300XXEMB5.tar.md5");
    let tar_md5 = build_tar_md5_bytes("AP_I9300XXEMB5.tar", &[("system.img", &sparse_sam_bytes)]);
    fs::write(&fw_path, &tar_md5).unwrap();

    // 4. Reject bootloader-only `.tar.md5` cleanly.
    let bl_path = tmp.path().join("BL_I9300XXEMB5.tar.md5");
    let bl_bytes = build_tar_md5_bytes("BL_I9300XXEMB5.tar", &[("sboot.bin", b"BOOTLOADER")]);
    fs::write(&bl_path, &bl_bytes).unwrap();
    let out_bl = tmp.path().join("out_bl");
    let mut dummy_progress = |_: &str| {};
    let bl_err = prepare_any_touchwiz_firmware(
        &UniversalTransplantConfig {
            firmware_path: bl_path,
            output_dir: out_bl,
            auto_download_base: false,
        },
        &mut dummy_progress,
    )
    .expect_err("bootloader-only archive must fail");
    assert!(
        bl_err.to_string().to_ascii_lowercase().contains("system"),
        "unexpected error: {bl_err}"
    );

    // 5. Run universal transplant with CWD pointing at tmp dir so mock api16-base is resolved.
    let _cwd = CwdGuard::enter(tmp.path());
    let out_dir = tmp.path().join("out_i9300");
    let cfg = UniversalTransplantConfig {
        firmware_path: fw_path,
        output_dir: out_dir.clone(),
        auto_download_base: false,
    };
    let mut progress_log = Vec::new();
    let mut on_progress = |msg: &str| progress_log.push(msg.to_string());

    let rom = prepare_any_touchwiz_firmware(&cfg, &mut on_progress)
        .expect("prepare_any_touchwiz_firmware should succeed");
    assert!(!rom.cached);
    assert_eq!(rom.model_code, "GT-I9300");
    assert_eq!(rom.model_name, "Galaxy S III");
    assert_eq!(rom.android_version, "4.1.2");
    assert_eq!((rom.lcd_width, rom.lcd_height, rom.lcd_density), (720, 1280, 320));
    assert_eq!(rom.hal_files_overlaid, 5);
    assert!(progress_log.iter().any(|m| m.to_ascii_lowercase().contains("unspars")));

    // Check output files exist.
    assert!(rom.kernel_path.is_file());
    assert!(rom.ramdisk_path.is_file());
    assert!(rom.system_img.is_file());
    assert!(rom.userdata_img.is_file());
    assert!(rom.cache_img.is_file());
    assert!(out_dir.join("build.prop").is_file());
    assert!(out_dir.join("transplant_meta.json").is_file());
    assert!(!out_dir.join(".work").exists(), ".work must be cleaned up");

    // Verify userdata/cache sizes match API 16 spec (512 MiB / 64 MiB).
    assert_eq!(fs::metadata(&rom.userdata_img).unwrap().len(), 512 * 1024 * 1024);
    assert_eq!(fs::metadata(&rom.cache_img).unwrap().len(), 64 * 1024 * 1024);

    // Verify e2fsck -n reports clean ext4 on patched system.img.
    let fsck = Command::new("e2fsck")
        .args(["-n"])
        .arg(&rom.system_img)
        .output()
        .expect("run e2fsck -n");
    assert!(
        fsck.status.success(),
        "e2fsck -n failed: {}{}",
        String::from_utf8_lossy(&fsck.stdout),
        String::from_utf8_lossy(&fsck.stderr)
    );

    // Verify injected Ranchu HALs, executable mode, egl.cfg, patched build.prop,
    // and removed vendor GPU HALs.
    assert_eq!(debugfs_cat(&rom.system_img, "bin/qemud"), "MOCK_QEMUD_BIN");
    assert_eq!(
        debugfs_cat(&rom.system_img, "lib/egl/libEGL_emulation.so"),
        "MOCK_EGL_EMU"
    );
    assert_eq!(
        debugfs_cat(&rom.system_img, "lib/egl/egl.cfg"),
        "0 0 emulation\n"
    );
    assert!(
        debugfs_cat(&rom.system_img, "lib/egl/libEGL_mali.so").is_empty(),
        "conflicting Mali EGL library should be removed"
    );
    assert!(
        debugfs_cat(&rom.system_img, "lib/hw/gralloc.exynos4.so").is_empty(),
        "conflicting Exynos gralloc should be removed"
    );

    let bin_mode = debugfs_stat_mode(&rom.system_img, "bin/qemud").expect("stat bin/qemud");
    assert!(bin_mode.contains("0755"), "expected 0755 for bin/qemud, got {bin_mode}");
    let lib_mode =
        debugfs_stat_mode(&rom.system_img, "lib/egl/libEGL_emulation.so").expect("stat lib");
    assert!(lib_mode.contains("0644"), "expected 0644 for lib, got {lib_mode}");

    let patched_prop = debugfs_cat(&rom.system_img, "build.prop");
    assert!(patched_prop.contains("ro.product.model=GT-I9300\n"));
    assert!(patched_prop.contains("ro.csc.sales_code=BTU\n"));
    assert!(patched_prop.contains("ro.kernel.qemu=1\n"));
    assert!(patched_prop.contains("ro.hardware=ranchu\n"));
    assert!(patched_prop.contains("rild.libpath=/system/lib/libreference-ril.so\n"));
    assert!(patched_prop.contains("ro.config.knox=0\n"));

    // Verify transplant_meta.json contains flat + nested fields.
    let meta_val: serde_json::Value =
        serde_json::from_str(&fs::read_to_string(out_dir.join("transplant_meta.json")).unwrap())
            .unwrap();
    assert_eq!(meta_val["model_code"], "GT-I9300");
    assert_eq!(meta_val["api_level"], 16);
    assert_eq!(meta_val["lcd_width"], 720);
    assert_eq!(meta_val["rom"]["model_code"], "GT-I9300");

    // Verify ranchu-overlay cache marker was written in base_dir.
    assert!(base_dir.join("ranchu-overlay/.complete").is_file());

    // 6. Second call must hit cache cleanly.
    let mut cache_progress = Vec::new();
    let cached = prepare_any_touchwiz_firmware(&cfg, &mut |msg| cache_progress.push(msg.to_string()))
        .expect("second call should hit cache");
    assert!(cached.cached);
    assert_eq!(cached.system_img, rom.system_img);
    assert_eq!(cached.model_code, "GT-I9300");
    assert!(cache_progress.iter().any(|m| m.to_ascii_lowercase().contains("cached")));
}
