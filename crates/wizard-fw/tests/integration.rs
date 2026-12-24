use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};

use md5::{Digest, Md5};
use wizard_fw::bootimg::{BOOT_MAGIC, MIN_BOOT_IMG_HEADER_SIZE, parse_boot_img_header};
use wizard_fw::odin::{classify_partition, infer_metadata, parse_odin_md5_trailer};
use wizard_fw::pit::{PIT_HEADER_SIZE, PIT_MAGIC, parse_pit_header};
use wizard_fw::sparse::{SPARSE_HEADER_MAGIC, SPARSE_HEADER_SIZE, parse_sparse_header};
use wizard_fw::{
    FirmwareError, FirmwareFormat, Md5Status, PartitionKind, inspect_firmware, scan_firmware_dir,
};

fn testdata_dir() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("..")
        .join("..")
        .join("testdata")
}

fn temp_file_path(name: &str) -> PathBuf {
    std::env::temp_dir().join(format!("wizard_fw_test_{}_{}", std::process::id(), name))
}

fn build_synthetic_boot_img() -> Vec<u8> {
    let mut buf = vec![0u8; MIN_BOOT_IMG_HEADER_SIZE];
    buf[..8].copy_from_slice(BOOT_MAGIC);
    buf[8..12].copy_from_slice(&3_266_596u32.to_le_bytes()); // kernel_size
    buf[12..16].copy_from_slice(&0x8000_8000u32.to_le_bytes()); // kernel_addr
    buf[16..20].copy_from_slice(&1_270_345u32.to_le_bytes()); // ramdisk_size
    buf[20..24].copy_from_slice(&0x8100_0000u32.to_le_bytes()); // ramdisk_addr
    buf[24..28].copy_from_slice(&0u32.to_le_bytes()); // second_size
    buf[28..32].copy_from_slice(&0x80f0_0000u32.to_le_bytes()); // second_addr
    buf[32..36].copy_from_slice(&0x8000_0100u32.to_le_bytes()); // tags_addr
    buf[36..40].copy_from_slice(&2048u32.to_le_bytes()); // page_size
    buf[40..44].copy_from_slice(&0u32.to_le_bytes()); // header_version
    // Android 4.4.2, patch level 2014-06
    let os_ver = ((4u32 << 14) | (4u32 << 7) | 2u32) << 11 | ((14u32 << 4) | 6u32);
    buf[44..48].copy_from_slice(&os_ver.to_le_bytes());
    let board = b"MSM8226";
    buf[48..48 + board.len()].copy_from_slice(board);
    let cmdline = b"console=ttyHSL0,115200,n8 androidboot.hardware=qcom";
    buf[64..64 + cmdline.len()].copy_from_slice(cmdline);
    buf
}

fn build_synthetic_boot_img_v3() -> Vec<u8> {
    let mut buf = vec![0u8; 1580];
    buf[..8].copy_from_slice(BOOT_MAGIC);
    buf[8..12].copy_from_slice(&12_345_678u32.to_le_bytes()); // kernel_size
    buf[12..16].copy_from_slice(&2_345_678u32.to_le_bytes()); // ramdisk_size
    let os_ver = (12u32 << 14) << 11 | ((22u32 << 4) | 1u32);
    buf[16..20].copy_from_slice(&os_ver.to_le_bytes());
    buf[20..24].copy_from_slice(&1580u32.to_le_bytes()); // header_size
    buf[40..44].copy_from_slice(&3u32.to_le_bytes()); // header_version
    let cmdline = b"buildvariant=user";
    buf[44..44 + cmdline.len()].copy_from_slice(cmdline);
    buf
}

fn build_synthetic_sparse() -> Vec<u8> {
    let mut buf = vec![0u8; SPARSE_HEADER_SIZE];
    buf[0..4].copy_from_slice(&SPARSE_HEADER_MAGIC.to_le_bytes());
    buf[4..6].copy_from_slice(&1u16.to_le_bytes()); // major
    buf[6..8].copy_from_slice(&0u16.to_le_bytes()); // minor
    buf[8..10].copy_from_slice(&28u16.to_le_bytes()); // file_hdr_sz
    buf[10..12].copy_from_slice(&12u16.to_le_bytes()); // chunk_hdr_sz
    buf[12..16].copy_from_slice(&4096u32.to_le_bytes()); // blk_sz
    buf[16..20].copy_from_slice(&393_216u32.to_le_bytes()); // total_blks (1.5 GiB)
    buf[20..24].copy_from_slice(&124u32.to_le_bytes()); // total_chunks
    buf[24..28].copy_from_slice(&0xCAFE_BABEu32.to_le_bytes()); // checksum
    buf
}

fn build_synthetic_pit() -> Vec<u8> {
    let mut buf = vec![0u8; PIT_HEADER_SIZE];
    buf[0..4].copy_from_slice(&PIT_MAGIC.to_le_bytes());
    buf[4..8].copy_from_slice(&27u32.to_le_bytes()); // entry_count
    buf[8..16].copy_from_slice(b"COM_TAR2");
    buf[16..23].copy_from_slice(b"MSM8226");
    buf[24..28].copy_from_slice(&0u32.to_le_bytes());
    buf
}

#[test]
fn parses_synthetic_boot_img_v0() {
    let data = build_synthetic_boot_img();
    let hdr = parse_boot_img_header(&data).expect("valid boot.img header");
    assert_eq!(hdr.magic, "ANDROID!");
    assert_eq!(hdr.kernel_size, 3_266_596);
    assert_eq!(hdr.kernel_addr, 0x8000_8000);
    assert_eq!(hdr.ramdisk_size, 1_270_345);
    assert_eq!(hdr.ramdisk_addr, 0x8100_0000);
    assert_eq!(hdr.page_size, 2048);
    assert_eq!(hdr.os_version_string.as_deref(), Some("4.4.2 (2014-06)"));
    assert_eq!(hdr.board_name, "MSM8226");
    assert_eq!(
        hdr.cmdline,
        "console=ttyHSL0,115200,n8 androidboot.hardware=qcom"
    );
}

#[test]
fn parses_synthetic_boot_img_v3() {
    let data = build_synthetic_boot_img_v3();
    let hdr = parse_boot_img_header(&data).expect("valid v3 boot.img header");
    assert_eq!(hdr.header_version, 3);
    assert_eq!(hdr.kernel_size, 12_345_678);
    assert_eq!(hdr.ramdisk_size, 2_345_678);
    assert_eq!(hdr.page_size, 4096);
    assert_eq!(hdr.os_version_string.as_deref(), Some("12.0.0 (2022-01)"));
    assert_eq!(hdr.cmdline, "buildvariant=user");
}

#[test]
fn rejects_invalid_boot_img() {
    assert!(matches!(
        parse_boot_img_header(b"NOTBOOT!"),
        Err(FirmwareError::InvalidBootImg(_))
    ));
    let mut short = vec![0u8; 32];
    short[..8].copy_from_slice(BOOT_MAGIC);
    assert!(matches!(
        parse_boot_img_header(&short),
        Err(FirmwareError::InvalidBootImg(_))
    ));
}

#[test]
fn parses_synthetic_sparse_header() {
    let data = build_synthetic_sparse();
    let hdr = parse_sparse_header(&data).expect("valid sparse header");
    assert_eq!(hdr.magic, SPARSE_HEADER_MAGIC);
    assert_eq!(hdr.major_version, 1);
    assert_eq!(hdr.minor_version, 0);
    assert_eq!(hdr.blk_sz, 4096);
    assert_eq!(hdr.total_blks, 393_216);
    assert_eq!(hdr.total_chunks, 124);
    assert_eq!(hdr.uncompressed_bytes, 4096u64 * 393_216u64);
    assert_eq!(hdr.image_checksum, 0xCAFE_BABE);
}

#[test]
fn rejects_invalid_sparse_header() {
    let bad = vec![0u8; SPARSE_HEADER_SIZE];
    assert!(matches!(
        parse_sparse_header(&bad),
        Err(FirmwareError::InvalidSparse(_))
    ));
}

#[test]
fn parses_synthetic_pit_header() {
    let data = build_synthetic_pit();
    let pit = parse_pit_header(&data).expect("valid PIT header");
    assert_eq!(pit.magic, PIT_MAGIC);
    assert_eq!(pit.entry_count, 27);
    assert_eq!(pit.gang_name, "COM_TAR2");
    assert_eq!(pit.project_name, "MSM8226");
}

#[test]
fn rejects_invalid_pit_header() {
    let bad = vec![0u8; PIT_HEADER_SIZE];
    assert!(matches!(
        parse_pit_header(&bad),
        Err(FirmwareError::InvalidPit(_))
    ));
}

#[test]
fn parses_standard_and_legacy_md5_trailers() {
    let std_trailer = b"5f17c5f357e7e55d0322b06f572aa18c  BL_I9301IXXUANF5.tar\n";
    assert_eq!(
        parse_odin_md5_trailer(std_trailer).as_deref(),
        Some("5f17c5f357e7e55d0322b06f572aa18c")
    );

    let legacy_trailer = b"B21A2E8D9351F2BD17E6FEF3D93212FC\x00\x00S5360DXMJ1_HOME.tar.";
    assert_eq!(
        parse_odin_md5_trailer(legacy_trailer).as_deref(),
        Some("b21a2e8d9351f2bd17e6fef3d93212fc")
    );

    assert_eq!(parse_odin_md5_trailer(b"not-an-md5-trailer"), None);
}

#[test]
fn classifies_common_samsung_partitions() {
    assert_eq!(classify_partition("aboot.mbn"), PartitionKind::Bootloader);
    assert_eq!(classify_partition("sbl1.mbn"), PartitionKind::Bootloader);
    assert_eq!(classify_partition("sbl.bin"), PartitionKind::Bootloader);
    assert_eq!(classify_partition("sboot.bin"), PartitionKind::Bootloader);
    assert_eq!(classify_partition("boot.img"), PartitionKind::Kernel);
    assert_eq!(classify_partition("boot.img.lz4"), PartitionKind::Kernel);
    assert_eq!(classify_partition("recovery.img"), PartitionKind::Recovery);
    assert_eq!(classify_partition("system.img"), PartitionKind::System);
    assert_eq!(classify_partition("system.img.ext4"), PartitionKind::System);
    assert_eq!(classify_partition("factoryfs.rfs"), PartitionKind::System);
    assert_eq!(classify_partition("factoryfs.img"), PartitionKind::System);
    assert_eq!(classify_partition("system.rfs"), PartitionKind::System);
    assert_eq!(classify_partition("cache.img"), PartitionKind::Cache);
    assert_eq!(classify_partition("csc.rfs"), PartitionKind::Cache);
    assert_eq!(classify_partition("modem.bin"), PartitionKind::Modem);
    assert_eq!(classify_partition("NON-HLOS.bin"), PartitionKind::Modem);
    assert_eq!(classify_partition("BcmCP.img"), PartitionKind::Modem);
    assert_eq!(classify_partition("tz.mbn"), PartitionKind::TrustZone);
    assert_eq!(classify_partition("GOLDEN.pit"), PartitionKind::Pit);
    assert_eq!(classify_partition("param.bin"), PartitionKind::Other);
}

#[test]
fn infers_model_csc_slot_and_arch() {
    let bl = infer_metadata("BL_I9301IXXUANF5.tar.md5", None);
    assert_eq!(bl.model_code.as_deref(), Some("GT-I9301I"));
    assert_eq!(bl.model_name.as_deref(), Some("Galaxy S3 Neo"));
    assert_eq!(bl.odin_slot.as_deref(), Some("BL"));
    assert_eq!(bl.architecture.as_deref(), Some("ARMv7"));
    assert_eq!(bl.build_id.as_deref(), Some("I9301IXXUANF5"));

    let s5360 = infer_metadata(
        "GT-S5360_XME_S5360DXMJ1.zip",
        Some("S5360DXMJ1_S5360OLBMJ1_S5360DXMI1_HOME.tar.md5"),
    );
    assert_eq!(s5360.model_code.as_deref(), Some("GT-S5360"));
    assert_eq!(s5360.model_name.as_deref(), Some("Galaxy Y"));
    assert_eq!(s5360.csc.as_deref(), Some("XME"));
    assert_eq!(s5360.odin_slot.as_deref(), Some("HOME"));
    assert_eq!(s5360.architecture.as_deref(), Some("ARMv6"));

    let s7 = infer_metadata("AP_G930FXXU8ETI2.tar.md5", None);
    assert_eq!(s7.model_code.as_deref(), Some("SM-G930F"));
    assert_eq!(s7.model_name.as_deref(), Some("Galaxy S7"));
    assert_eq!(s7.odin_slot.as_deref(), Some("AP"));
    assert_eq!(s7.architecture.as_deref(), Some("ARM64"));

    let s3 = infer_metadata("GT-I9300_BTU_I9300XXUGND5.zip", None);
    assert_eq!(s3.model_name.as_deref(), Some("Galaxy S III"));
    assert_eq!(s3.csc.as_deref(), Some("BTU"));

    let s4 = infer_metadata("AP_I9500XXUHOB8.tar.md5", None);
    assert_eq!(s4.model_name.as_deref(), Some("Galaxy S4"));

    let s5 = infer_metadata("BL_G900FXXU1ANG2.tar.md5", None);
    assert_eq!(s5.model_name.as_deref(), Some("Galaxy S5"));
}

#[test]
fn detects_embedded_headers_and_md5_mismatch_in_synthetic_tar_md5() {
    let path = temp_file_path("synthetic_SM-G900F.tar.md5");
    let boot = build_synthetic_boot_img();
    let sparse = build_synthetic_sparse();
    let pit = build_synthetic_pit();

    let mut tar_bytes = Vec::new();
    {
        let mut builder = tar::Builder::new(&mut tar_bytes);
        for (name, data) in [
            ("boot.img", boot.as_slice()),
            ("system.img.ext4", sparse.as_slice()),
            ("KLTE_EUR_OPEN.pit", pit.as_slice()),
        ] {
            let mut hdr = tar::Header::new_gnu();
            hdr.set_size(data.len() as u64);
            hdr.set_mode(0o644);
            hdr.set_cksum();
            builder.append_data(&mut hdr, name, data).unwrap();
        }
        builder.finish().unwrap();
    }

    let valid_md5 = format!("{:x}", Md5::digest(&tar_bytes));

    // Write valid MD5 first.
    {
        let mut f = fs::File::create(&path).unwrap();
        f.write_all(&tar_bytes).unwrap();
        writeln!(f, "{valid_md5}  synthetic.tar").unwrap();
    }
    let pkg = inspect_firmware(&path).expect("inspect synthetic valid tar.md5");
    assert_eq!(pkg.format, FirmwareFormat::TarMd5);
    assert!(matches!(pkg.md5_status, Md5Status::Valid { .. }));
    assert_eq!(pkg.partitions.len(), 3);
    assert!(pkg.partitions[0].boot_img.is_some());
    assert!(pkg.partitions[1].sparse.is_some());
    assert!(pkg.partitions[2].pit.is_some());
    assert_eq!(pkg.partitions[2].kind, PartitionKind::Pit);

    // Write corrupted MD5 and verify Mismatch detection.
    {
        let mut f = fs::File::create(&path).unwrap();
        f.write_all(&tar_bytes).unwrap();
        writeln!(f, "00000000000000000000000000000000  synthetic.tar").unwrap();
    }
    let bad_pkg = inspect_firmware(&path).expect("inspect synthetic bad md5 tar.md5");
    assert!(matches!(bad_pkg.md5_status, Md5Status::Mismatch { .. }));

    let _ = fs::remove_file(&path);
}

#[test]
fn real_bl_i9301i_tar_md5() {
    let path = testdata_dir().join("BL_I9301IXXUANF5.tar.md5");
    if !path.exists() {
        eprintln!("skipping real_bl_i9301i_tar_md5: {:?} not found", path);
        return;
    }

    let pkg = inspect_firmware(&path).expect("failed to inspect BL_I9301IXXUANF5.tar.md5");
    assert_eq!(pkg.format, FirmwareFormat::TarMd5);
    assert_eq!(pkg.model_code.as_deref(), Some("GT-I9301I"));
    assert_eq!(pkg.model_name.as_deref(), Some("Galaxy S3 Neo"));
    assert_eq!(pkg.odin_slot.as_deref(), Some("BL"));
    assert_eq!(pkg.architecture.as_deref(), Some("ARMv7"));
    assert_eq!(
        pkg.md5_status,
        Md5Status::Valid {
            expected: "5f17c5f357e7e55d0322b06f572aa18c".to_string(),
            actual: "5f17c5f357e7e55d0322b06f572aa18c".to_string(),
        }
    );

    let names: Vec<&str> = pkg.partitions.iter().map(|p| p.name.as_str()).collect();
    assert!(names.contains(&"aboot.mbn"), "got {names:?}");
    assert!(names.contains(&"sbl1.mbn"), "got {names:?}");
    assert!(names.contains(&"tz.mbn"), "got {names:?}");
    assert!(names.contains(&"NON-HLOS.bin"), "got {names:?}");
    assert_eq!(pkg.partitions.len(), 6);

    let tz = pkg.partitions.iter().find(|p| p.name == "tz.mbn").unwrap();
    assert_eq!(tz.kind, PartitionKind::TrustZone);
    let modem = pkg
        .partitions
        .iter()
        .find(|p| p.name == "NON-HLOS.bin")
        .unwrap();
    assert_eq!(modem.kind, PartitionKind::Modem);
    let aboot = pkg
        .partitions
        .iter()
        .find(|p| p.name == "aboot.mbn")
        .unwrap();
    assert_eq!(aboot.kind, PartitionKind::Bootloader);
}

#[test]
fn real_gt_s5360_zip() {
    let path = testdata_dir().join("GT-S5360_XME_S5360DXMJ1.zip");
    if !path.exists() {
        eprintln!("skipping real_gt_s5360_zip: {:?} not found", path);
        return;
    }

    let pkg = inspect_firmware(&path).expect("failed to inspect GT-S5360_XME_S5360DXMJ1.zip");
    assert_eq!(pkg.format, FirmwareFormat::Zip);
    assert_eq!(
        pkg.archive_name.as_deref(),
        Some("S5360DXMJ1_S5360OLBMJ1_S5360DXMI1_HOME.tar.md5")
    );
    assert_eq!(pkg.model_code.as_deref(), Some("GT-S5360"));
    assert_eq!(pkg.model_name.as_deref(), Some("Galaxy Y"));
    assert_eq!(pkg.csc.as_deref(), Some("XME"));
    assert_eq!(pkg.odin_slot.as_deref(), Some("HOME"));
    assert_eq!(pkg.architecture.as_deref(), Some("ARMv6"));
    assert_eq!(
        pkg.md5_status,
        Md5Status::Valid {
            expected: "b21a2e8d9351f2bd17e6fef3d93212fc".to_string(),
            actual: "b21a2e8d9351f2bd17e6fef3d93212fc".to_string(),
        }
    );

    assert_eq!(pkg.partitions.len(), 6);
    let boot = pkg.partitions.iter().find(|p| p.name == "boot.img").unwrap();
    assert_eq!(boot.kind, PartitionKind::Kernel);
    let boot_hdr = boot.boot_img.as_ref().expect("boot.img header must parse");
    assert_eq!(boot_hdr.magic, "ANDROID!");
    assert_eq!(boot_hdr.kernel_size, 3_266_596);
    assert_eq!(boot_hdr.kernel_addr, 0x8160_8000);
    assert_eq!(boot_hdr.ramdisk_size, 1_270_345);
    assert_eq!(boot_hdr.ramdisk_addr, 0x8260_0000);
    assert_eq!(boot_hdr.page_size, 4096);

    let sbl = pkg.partitions.iter().find(|p| p.name == "sbl.bin").unwrap();
    assert_eq!(sbl.kind, PartitionKind::Bootloader);
    let cp = pkg
        .partitions
        .iter()
        .find(|p| p.name == "BcmCP.img")
        .unwrap();
    assert_eq!(cp.kind, PartitionKind::Modem);
    let system = pkg
        .partitions
        .iter()
        .find(|p| p.name == "system.img")
        .unwrap();
    assert_eq!(system.kind, PartitionKind::System);
    let csc = pkg.partitions.iter().find(|p| p.name == "csc.rfs").unwrap();
    assert_eq!(csc.kind, PartitionKind::Cache);
}

#[test]
fn scans_real_testdata_dir() {
    let dir = testdata_dir();
    if !dir.exists() {
        eprintln!("skipping scans_real_testdata_dir: {:?} not found", dir);
        return;
    }

    let packages = scan_firmware_dir(&dir);
    assert!(packages.len() >= 2, "expected at least 2 real firmwares");
    assert_eq!(packages[0].file_name, "BL_I9301IXXUANF5.tar.md5");
    assert_eq!(packages[1].file_name, "GT-S5360_XME_S5360DXMJ1.zip");
}
