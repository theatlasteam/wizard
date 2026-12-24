use std::fs;
use std::path::{Path, PathBuf};
use std::time::Instant;

use wizard_fw::pure_fs::{create_empty_ext4_image, rebuild_transplanted_ext4_system};
use wizard_fw::{TransplantConfig, default_api10_base_dir, prepare_touchwiz_rom};

fn main() {
    let manifest_dir = Path::new(env!("CARGO_MANIFEST_DIR"));
    let repo_root = manifest_dir
        .parent()
        .and_then(Path::parent)
        .expect("wizard-fw lives under crates/");
    let root = std::env::var_os("WIZARD_PUREFS_OUT")
        .map(PathBuf::from)
        .unwrap_or_else(|| std::env::temp_dir().join("wizard-purefs-test"));
    let _ = fs::remove_dir_all(&root);
    fs::create_dir_all(&root).unwrap();

    // 1. Real Gingerbread GT-S5360 FAT32/RFS -> pure-Rust ext4 transplant!
    let fw_s5360 = repo_root.join("testdata/GT-S5360_XME_S5360DXMJ1.zip");
    let base_dir = default_api10_base_dir().expect("api10-base required");
    let s5360_out = root.join("s5360");
    let t0 = Instant::now();
    let rom = prepare_touchwiz_rom(&TransplantConfig {
        firmware_path: fw_s5360,
        base_dir,
        output_dir: s5360_out.clone(),
        lcd_density: 120,
        system_size_mb: 280,
        userdata_size_mb: 256,
    })
    .expect("pure-Rust GT-S5360 transplant failed");
    println!(
        "GT-S5360 OK in {:.2}s: model={} android={} symlinks={} hal_overlaid={} sys={}B data={}B cache={}B",
        t0.elapsed().as_secs_f64(),
        rom.model_code,
        rom.android_version,
        rom.symlinks_decoded,
        rom.hal_files_overlaid,
        fs::metadata(&rom.system_img).unwrap().len(),
        fs::metadata(&rom.userdata_img).unwrap().len(),
        fs::metadata(&rom.cache_img).unwrap().len(),
    );

    // 2. Also create a 512M empty userdata.img (API 16+ size).
    let data512 = root.join("userdata_512m.img");
    create_empty_ext4_image(&data512, 512).expect("512M empty ext4 failed");
    println!(
        "userdata_512m.img OK: {}B",
        fs::metadata(&data512).unwrap().len()
    );

    // 3. Optional real Jelly Bean GT-I9300 ext4 system.img -> pure-Rust rebuild!
    //    Point WIZARD_JB_SYSTEM_IMG at an extracted system.img and
    //    WIZARD_JB_BUILD_PROP at its build.prop to exercise the rebuild path.
    if let (Some(jb_sys), Some(jb_prop_path)) = (
        std::env::var_os("WIZARD_JB_SYSTEM_IMG").map(PathBuf::from),
        std::env::var_os("WIZARD_JB_BUILD_PROP").map(PathBuf::from),
    ) {
        let jb_out = root.join("i9300_system.img");
        let empty_overlay = root.join("empty_overlay");
        fs::create_dir_all(&empty_overlay).unwrap();
        let jb_prop = fs::read_to_string(&jb_prop_path)
            .unwrap_or_else(|e| panic!("read {}: {e}", jb_prop_path.display()));
        let t1 = Instant::now();
        rebuild_transplanted_ext4_system(
            &jb_sys,
            &jb_out,
            &empty_overlay,
            "0 0 emulation\n",
            &jb_prop,
        )
        .expect("pure-Rust GT-I9300 ext4 rebuild failed");
        println!(
            "GT-I9300 ext4 rebuild OK in {:.2}s: {}B",
            t1.elapsed().as_secs_f64(),
            fs::metadata(&jb_out).unwrap().len()
        );
    } else {
        println!(
            "Skipping GT-I9300 ext4 rebuild (set WIZARD_JB_SYSTEM_IMG and WIZARD_JB_BUILD_PROP)"
        );
    }
}
