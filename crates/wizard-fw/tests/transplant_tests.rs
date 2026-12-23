use std::fs::File;
use std::io::{Read, Seek, SeekFrom};
use std::path::Path;

use wizard_fw::{
    TransplantConfig, default_api10_base_dir, default_rom_cache_dir, prepare_touchwiz_rom,
};

fn read_ext4_magic(path: &Path) -> u16 {
    let mut f = File::open(path).expect("open ext4 image");
    f.seek(SeekFrom::Start(0x438)).expect("seek ext4 superblock");
    let mut buf = [0u8; 2];
    f.read_exact(&mut buf).expect("read ext4 magic");
    u16::from_le_bytes(buf)
}

#[test]
fn prepare_touchwiz_rom_s5360_builds_and_caches_valid_ext4_images() {
    let fw_path = Path::new("/mnt/Files/wizard/testdata/GT-S5360_XME_S5360DXMJ1.zip");
    if !fw_path.is_file() {
        eprintln!("skipping: test firmware missing at {}", fw_path.display());
        return;
    }

    let Some(base_dir) = default_api10_base_dir() else {
        eprintln!("skipping: api10-base directory not present");
        return;
    };

    let output_dir = default_rom_cache_dir(fw_path);
    let config = TransplantConfig {
        firmware_path: fw_path.to_path_buf(),
        base_dir,
        output_dir,
        lcd_density: 120,
        system_size_mb: 280,
        userdata_size_mb: 256,
    };

    let rom = prepare_touchwiz_rom(&config).expect("prepare_touchwiz_rom");
    assert_eq!(rom.model_code, "GT-S5360");
    assert_eq!(rom.android_version, "2.3.6");
    assert_eq!(rom.lcd_width, 240);
    assert_eq!(rom.lcd_height, 320);
    assert_eq!(rom.lcd_density, 120);
    assert!(
        rom.symlinks_decoded >= 50,
        "expected >= 50 decoded RFS symlinks, got {}",
        rom.symlinks_decoded
    );
    assert!(
        rom.hal_files_overlaid >= 12,
        "expected >= 12 overlaid HAL/emulator files, got {}",
        rom.hal_files_overlaid
    );

    assert!(rom.kernel_path.is_file());
    assert!(rom.ramdisk_path.is_file());
    for img in [&rom.system_img, &rom.userdata_img, &rom.cache_img] {
        assert!(img.is_file(), "missing image {}", img.display());
        assert_eq!(
            read_ext4_magic(img),
            0xEF53,
            "invalid ext4 magic in {}",
            img.display()
        );
    }

    // Second call must hit the cache.
    let cached = prepare_touchwiz_rom(&config).expect("prepare_touchwiz_rom cached");
    assert!(cached.cached);
    assert_eq!(cached.system_img, rom.system_img);
    assert_eq!(cached.symlinks_decoded, rom.symlinks_decoded);
}
