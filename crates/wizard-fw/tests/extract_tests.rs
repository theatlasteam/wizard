use std::fs::{self, File};
use std::io::Read;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use wizard_fw::bootimg::{BOOT_MAGIC, MIN_BOOT_IMG_HEADER_SIZE};
use wizard_fw::extract::{
    CHUNK_TYPE_CRC32, CHUNK_TYPE_DONT_CARE, CHUNK_TYPE_FILL, CHUNK_TYPE_RAW,
};
use wizard_fw::sparse::{SPARSE_HEADER_MAGIC, SPARSE_HEADER_SIZE};
use wizard_fw::{
    FirmwareError, FirmwareFormat, FirmwarePackage, Md5Status, PartitionKind,
    VIRTIO_FW_DISK_MIN_SIZE, VIRTIO_FW_MAGIC, build_virtio_metadata_disk, extract_firmware,
    inspect_firmware, unpack_boot_img, unsparse_image,
};

static COUNTER: AtomicU64 = AtomicU64::new(0);

struct TempDir {
    path: PathBuf,
}

impl TempDir {
    fn new(label: &str) -> Self {
        let id = COUNTER.fetch_add(1, Ordering::Relaxed);
        let path = std::env::temp_dir().join(format!(
            "wizard_fw_extract_{}_{}_{}",
            std::process::id(),
            label,
            id
        ));
        let _ = fs::remove_dir_all(&path);
        fs::create_dir_all(&path).expect("create temp dir");
        Self { path }
    }

    fn path(&self) -> &Path {
        &self.path
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.path);
    }
}

fn testdata_dir() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("..")
        .join("..")
        .join("testdata")
}

fn push_chunk_header(buf: &mut Vec<u8>, chunk_type: u16, chunk_sz: u32, data_sz: u32) {
    let total_sz = 12u32 + data_sz;
    buf.extend_from_slice(&chunk_type.to_le_bytes());
    buf.extend_from_slice(&0u16.to_le_bytes()); // reserved
    buf.extend_from_slice(&chunk_sz.to_le_bytes());
    buf.extend_from_slice(&total_sz.to_le_bytes());
}

#[test]
fn extracts_filtered_partitions_from_real_bl_i9301i_tar_md5() {
    let fw_path = testdata_dir().join("BL_I9301IXXUANF5.tar.md5");
    if !fw_path.exists() {
        eprintln!("skipping test: {:?} not found", fw_path);
        return;
    }

    let tmp = TempDir::new("bl_filtered");
    let extracted = extract_firmware(&fw_path, tmp.path(), Some(&["aboot.mbn", "tz.mbn"]))
        .expect("extract aboot.mbn and tz.mbn");

    assert_eq!(extracted.package.format, FirmwareFormat::TarMd5);
    assert!(matches!(extracted.package.md5_status, Md5Status::Valid { .. }));
    assert_eq!(extracted.package.partitions.len(), 6);
    assert_eq!(extracted.extracted_files.len(), 2);

    // Ensure no unfiltered partition files were created on disk.
    let mut disk_names: Vec<String> = fs::read_dir(tmp.path())
        .unwrap()
        .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
        .collect();
    disk_names.sort();
    assert_eq!(disk_names, vec!["aboot.mbn", "tz.mbn"]);

    let aboot = extracted
        .extracted_files
        .iter()
        .find(|p| p.name == "aboot.mbn")
        .expect("aboot.mbn extracted");
    assert_eq!(aboot.kind, PartitionKind::Bootloader);
    assert_eq!(aboot.size, 959_680);
    assert_eq!(fs::metadata(&aboot.path).unwrap().len(), 959_680);
    let mut aboot_head = [0u8; 8];
    File::open(&aboot.path)
        .unwrap()
        .read_exact(&mut aboot_head)
        .unwrap();
    // Qualcomm MBN header: image_id = 5 (APPSBL), flash_parti_ver = 3.
    assert_eq!(aboot_head, [0x05, 0x00, 0x00, 0x00, 0x03, 0x00, 0x00, 0x00]);

    let tz = extracted
        .extracted_files
        .iter()
        .find(|p| p.name == "tz.mbn")
        .expect("tz.mbn extracted");
    assert_eq!(tz.kind, PartitionKind::TrustZone);
    assert_eq!(tz.size, 357_544);
    assert_eq!(fs::metadata(&tz.path).unwrap().len(), 357_544);
    let mut tz_head = [0u8; 4];
    File::open(&tz.path)
        .unwrap()
        .read_exact(&mut tz_head)
        .unwrap();
    // ELF magic.
    assert_eq!(&tz_head, b"\x7fELF");
}

#[test]
fn extracts_all_partitions_when_filter_is_none() {
    let fw_path = testdata_dir().join("BL_I9301IXXUANF5.tar.md5");
    if !fw_path.exists() {
        eprintln!("skipping test: {:?} not found", fw_path);
        return;
    }

    let tmp = TempDir::new("bl_all");
    let extracted = extract_firmware(&fw_path, tmp.path(), None).expect("extract all");
    assert_eq!(extracted.extracted_files.len(), 6);
    for part in &extracted.extracted_files {
        assert_eq!(fs::metadata(&part.path).unwrap().len(), part.size);
    }
}

#[test]
fn extracts_and_unpacks_real_gt_s5360_boot_img() {
    let fw_path = testdata_dir().join("GT-S5360_XME_S5360DXMJ1.zip");
    if !fw_path.exists() {
        eprintln!("skipping test: {:?} not found", fw_path);
        return;
    }

    let tmp = TempDir::new("s5360_boot");
    let extracted_dir = tmp.path().join("extracted");
    let boot_out_dir = tmp.path().join("boot_unpacked");

    let extracted = extract_firmware(&fw_path, &extracted_dir, Some(&["boot.img"]))
        .expect("extract boot.img from nested legacy Odin tar.md5");
    assert_eq!(extracted.package.format, FirmwareFormat::Zip);
    assert!(matches!(extracted.package.md5_status, Md5Status::Valid { .. }));
    assert_eq!(extracted.extracted_files.len(), 1);

    let boot_part = &extracted.extracted_files[0];
    assert_eq!(boot_part.name, "boot.img");
    assert_eq!(boot_part.kind, PartitionKind::Kernel);
    assert_eq!(fs::metadata(&boot_part.path).unwrap().len(), boot_part.size);

    let unpacked = unpack_boot_img(&boot_part.path, &boot_out_dir).expect("unpack real boot.img");
    assert_eq!(unpacked.header.magic, "ANDROID!");
    assert_eq!(unpacked.header.kernel_size, 3_266_596);
    assert_eq!(unpacked.header.ramdisk_size, 1_270_345);
    assert_eq!(unpacked.header.page_size, 4096);
    assert!(unpacked.second_path.is_none());

    let kernel_len = fs::metadata(&unpacked.kernel_path).unwrap().len();
    let ramdisk_len = fs::metadata(&unpacked.ramdisk_path).unwrap().len();
    assert_eq!(kernel_len, u64::from(unpacked.header.kernel_size));
    assert_eq!(ramdisk_len, u64::from(unpacked.header.ramdisk_size));
    assert!(kernel_len > 1_000_000, "kernel too small: {kernel_len}");
    assert!(ramdisk_len > 100_000, "ramdisk too small: {ramdisk_len}");

    // Verify extracted ramdisk starts with gzip magic (1f 8b) or cpio/lzma header.
    let mut ramdisk_head = [0u8; 2];
    File::open(&unpacked.ramdisk_path)
        .unwrap()
        .read_exact(&mut ramdisk_head)
        .unwrap();
    assert_eq!(ramdisk_head, [0x1f, 0x8b], "expected gzipped ramdisk");
}

#[test]
fn unpacks_synthetic_boot_img_with_second_stage() {
    let tmp = TempDir::new("boot_second");
    let page_size = 2048usize;
    let kernel_data: Vec<u8> = (0..2500).map(|i| (i % 251) as u8).collect();
    let ramdisk_data: Vec<u8> = (0..1100).map(|i| ((i * 3) % 241) as u8).collect();
    let second_data: Vec<u8> = (0..500).map(|i| ((i * 7) % 239) as u8).collect();

    let mut boot = vec![0u8; page_size];
    assert!(page_size >= MIN_BOOT_IMG_HEADER_SIZE);
    boot[..8].copy_from_slice(BOOT_MAGIC);
    boot[8..12].copy_from_slice(&(kernel_data.len() as u32).to_le_bytes());
    boot[16..20].copy_from_slice(&(ramdisk_data.len() as u32).to_le_bytes());
    boot[24..28].copy_from_slice(&(second_data.len() as u32).to_le_bytes());
    boot[36..40].copy_from_slice(&(page_size as u32).to_le_bytes());

    let push_padded = |buf: &mut Vec<u8>, data: &[u8]| {
        buf.extend_from_slice(data);
        let pad = (page_size - (data.len() % page_size)) % page_size;
        buf.resize(buf.len() + pad, 0);
    };
    push_padded(&mut boot, &kernel_data);
    push_padded(&mut boot, &ramdisk_data);
    push_padded(&mut boot, &second_data);

    let boot_path = tmp.path().join("boot.img");
    fs::write(&boot_path, &boot).unwrap();

    let out_dir = tmp.path().join("out");
    let unpacked = unpack_boot_img(&boot_path, &out_dir).expect("unpack boot.img with second");
    assert_eq!(fs::read(&unpacked.kernel_path).unwrap(), kernel_data);
    assert_eq!(fs::read(&unpacked.ramdisk_path).unwrap(), ramdisk_data);
    let second_path = unpacked.second_path.expect("second.img should be extracted");
    assert_eq!(fs::read(&second_path).unwrap(), second_data);
}

#[test]
fn unsparses_synthetic_image_with_all_chunk_types() {
    let tmp = TempDir::new("sparse_all");
    let blk_sz = 4096u32;
    let total_blks = 6u32; // 1 RAW + 2 FILL + 2 DONT_CARE + 1 RAW (+ 1 CRC32)
    let total_chunks = 5u32;

    let mut sparse = Vec::with_capacity(SPARSE_HEADER_SIZE + 16 * 1024);
    sparse.extend_from_slice(&SPARSE_HEADER_MAGIC.to_le_bytes());
    sparse.extend_from_slice(&1u16.to_le_bytes()); // major
    sparse.extend_from_slice(&0u16.to_le_bytes()); // minor
    sparse.extend_from_slice(&(SPARSE_HEADER_SIZE as u16).to_le_bytes());
    sparse.extend_from_slice(&12u16.to_le_bytes()); // chunk_hdr_sz
    sparse.extend_from_slice(&blk_sz.to_le_bytes());
    sparse.extend_from_slice(&total_blks.to_le_bytes());
    sparse.extend_from_slice(&total_chunks.to_le_bytes());
    sparse.extend_from_slice(&0u32.to_le_bytes()); // image_checksum

    // Chunk 0: RAW (1 block)
    let raw0: Vec<u8> = (0..blk_sz as usize).map(|i| (i & 0xFF) as u8).collect();
    push_chunk_header(&mut sparse, CHUNK_TYPE_RAW, 1, blk_sz);
    sparse.extend_from_slice(&raw0);

    // Chunk 1: FILL (2 blocks of 0xDEADBEEF)
    let fill_pattern = [0xDE, 0xAD, 0xBE, 0xEF];
    push_chunk_header(&mut sparse, CHUNK_TYPE_FILL, 2, 4);
    sparse.extend_from_slice(&fill_pattern);

    // Chunk 2: DONT_CARE (2 blocks of zeros)
    push_chunk_header(&mut sparse, CHUNK_TYPE_DONT_CARE, 2, 0);

    // Chunk 3: CRC32 (4-byte checksum trailer)
    push_chunk_header(&mut sparse, CHUNK_TYPE_CRC32, 0, 4);
    sparse.extend_from_slice(&0x1234_5678u32.to_le_bytes());

    // Chunk 4: RAW (1 block)
    let raw1: Vec<u8> = (0..blk_sz as usize).map(|i| ((i * 5 + 17) & 0xFF) as u8).collect();
    push_chunk_header(&mut sparse, CHUNK_TYPE_RAW, 1, blk_sz);
    sparse.extend_from_slice(&raw1);

    let sparse_path = tmp.path().join("system.sparse.img");
    let raw_out_path = tmp.path().join("system.raw.img");
    fs::write(&sparse_path, &sparse).unwrap();

    let stats = unsparse_image(&sparse_path, &raw_out_path).expect("unsparse all chunk types");
    assert_eq!(stats.blocks_written, u64::from(total_blks));
    assert_eq!(stats.bytes_written, u64::from(total_blks) * u64::from(blk_sz));
    assert_eq!(stats.raw_chunks, 2);
    assert_eq!(stats.fill_chunks, 1);
    assert_eq!(stats.dont_care_chunks, 1);

    let mut expected = Vec::with_capacity(stats.bytes_written as usize);
    expected.extend_from_slice(&raw0);
    for _ in 0..(2 * blk_sz as usize / 4) {
        expected.extend_from_slice(&fill_pattern);
    }
    expected.resize(expected.len() + 2 * blk_sz as usize, 0);
    expected.extend_from_slice(&raw1);

    let actual = fs::read(&raw_out_path).unwrap();
    assert_eq!(actual.len(), expected.len());
    assert_eq!(actual, expected);
}

#[test]
fn unsparse_rejects_trailing_dont_care_mismatch_and_bad_chunk() {
    let tmp = TempDir::new("sparse_err");

    // Valid trailing DONT_CARE should still extend logical file length cleanly.
    let blk_sz = 512u32;
    let mut trailing_dc = Vec::new();
    trailing_dc.extend_from_slice(&SPARSE_HEADER_MAGIC.to_le_bytes());
    trailing_dc.extend_from_slice(&1u16.to_le_bytes());
    trailing_dc.extend_from_slice(&0u16.to_le_bytes());
    trailing_dc.extend_from_slice(&28u16.to_le_bytes());
    trailing_dc.extend_from_slice(&12u16.to_le_bytes());
    trailing_dc.extend_from_slice(&blk_sz.to_le_bytes());
    trailing_dc.extend_from_slice(&3u32.to_le_bytes()); // total_blks
    trailing_dc.extend_from_slice(&1u32.to_le_bytes()); // total_chunks
    trailing_dc.extend_from_slice(&0u32.to_le_bytes());
    push_chunk_header(&mut trailing_dc, CHUNK_TYPE_DONT_CARE, 3, 0);

    let dc_path = tmp.path().join("dc.img");
    let dc_out = tmp.path().join("dc.raw");
    fs::write(&dc_path, &trailing_dc).unwrap();
    let stats = unsparse_image(&dc_path, &dc_out).expect("trailing DONT_CARE");
    assert_eq!(stats.bytes_written, 3 * 512);
    assert_eq!(fs::read(&dc_out).unwrap(), vec![0u8; 3 * 512]);

    // Unknown chunk type must return InvalidSparse.
    let mut bad = trailing_dc;
    bad[28..30].copy_from_slice(&0xBEEFu16.to_le_bytes());
    let bad_path = tmp.path().join("bad.img");
    fs::write(&bad_path, &bad).unwrap();
    assert!(matches!(
        unsparse_image(&bad_path, &tmp.path().join("bad.raw")),
        Err(FirmwareError::InvalidSparse(_))
    ));
}

#[test]
fn builds_virtio_metadata_disk_round_trip_from_real_firmware() {
    let fw_path = testdata_dir().join("BL_I9301IXXUANF5.tar.md5");
    if !fw_path.exists() {
        eprintln!("skipping test: {:?} not found", fw_path);
        return;
    }

    let pkg = inspect_firmware(&fw_path).expect("inspect BL_I9301IXXUANF5.tar.md5");
    let tmp = TempDir::new("virtio_disk");
    let disk_path = tmp.path().join("fw_meta.img");

    let returned_path =
        build_virtio_metadata_disk(&pkg, &disk_path).expect("build virtio metadata disk");
    assert_eq!(returned_path, disk_path);

    let bytes = fs::read(&disk_path).unwrap();
    assert!(bytes.len() >= VIRTIO_FW_DISK_MIN_SIZE);
    assert_eq!(bytes.len() % 512, 0, "disk image must be 512-byte aligned");
    assert_eq!(&bytes[..16], VIRTIO_FW_MAGIC);

    let json_len = u32::from_le_bytes([bytes[16], bytes[17], bytes[18], bytes[19]]) as usize;
    assert!(json_len > 0);
    assert!(20 + json_len <= bytes.len());
    assert!(
        bytes[20 + json_len..].iter().all(|&b| b == 0),
        "trailing padding must be zeroed"
    );

    let decoded: FirmwarePackage =
        serde_json::from_slice(&bytes[20..20 + json_len]).expect("decode FirmwarePackage JSON");
    assert_eq!(decoded, pkg);
}
