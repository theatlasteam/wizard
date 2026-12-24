//! Pure-Rust, cross-platform filesystem helpers for Samsung Odin firmware
//! transplanting (zero `e2fsprogs` or `mtools` dependencies).
//!
//! - **ext4 reading**: [`ext4_view::Ext4`]
//! - **ext4 creation / rebuilding**: built-in Linux 3.10-native
//!   [`Ext4ImageBuilder`] (classic self-contained block groups with
//!   `SPARSE_SUPER`, zero `FLEX_BG`, zero `SPARSE_SUPER2`, zero `64bit`, zero
//!   `metadata_csum`, zero `orphan_file` — passes `e2fsck -fn` cleanly across
//!   **all** image sizes from 16 MiB to multi-GiB)
//! - **FAT12/16/32 & Samsung RFS reading**: [`fatfs::FileSystem`] with inline
//!   Samsung RFS symlink stub decoding into an in-memory map (so Windows never
//!   hits `ERROR_PRIVILEGE_NOT_HELD` trying to create POSIX symlinks on NTFS).

use std::collections::{HashMap, HashSet};
use std::fs::{self, File, OpenOptions};
use std::io::{self, BufReader, Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::SystemTime;

use ext4_view::{Ext4, Ext4Error, FileType as ViewFileType};
use fatfs::{FileSystem as FatFileSystem, FsOptions as FatFsOptions};

use crate::FirmwareError;
use crate::transplant::{RFS_SYMLINK_MAX_BYTES, decode_rfs_symlink};

// ---------------------------------------------------------------------------
// ext4 on-disk constants (canonical Linux ext4 disk layout)
// ---------------------------------------------------------------------------

const EXT4_SUPER_MAGIC: u16 = 0xEF53;
const EXT4_EXTENT_MAGIC: u16 = 0xF30A;
const EXT4_SUPERBLOCK_OFFSET: u64 = 1024;
const EXT4_SUPERBLOCK_SIZE: usize = 1024;
const EXT4_GD_SIZE: usize = 32;
const EXT4_BLOCK_SIZE: u32 = 4096;
const EXT4_BLOCKS_PER_GROUP: u32 = 32768; // 128 MiB per block group
const EXT4_INODE_SIZE: u32 = 256;
const EXT4_EXTRA_ISIZE: u16 = 32;
const EXT4_ROOT_INO: u32 = 2;
const EXT4_FIRST_INO: u32 = 11;
const EXT4_LPF_INO: u32 = 11;
const EXT4_MAX_EXTENT_LEN: u32 = 0x8000;

const EXT4_FEATURE_INCOMPAT_FILETYPE: u32 = 0x0002;
const EXT4_FEATURE_INCOMPAT_EXTENTS: u32 = 0x0040;
const EXT4_FEATURE_RO_COMPAT_SPARSE_SUPER: u32 = 0x0001;
const EXT4_FEATURE_RO_COMPAT_LARGE_FILE: u32 = 0x0002;
const EXT4_FEATURE_RO_COMPAT_HUGE_FILE: u32 = 0x0008;
const EXT4_FEATURE_RO_COMPAT_EXTRA_ISIZE: u32 = 0x0040;

const EXT4_EXTENTS_FL: u32 = 0x0008_0000;

const S_IFDIR: u16 = 0x4000;
const S_IFREG: u16 = 0x8000;
const S_IFLNK: u16 = 0xA000;

const FT_REG_FILE: u8 = 1;
const FT_DIR: u8 = 2;
const FT_SYMLINK: u8 = 7;

/// Extra headroom added when rebuilding a transplanted ext4 `system.img`.
const SYSTEM_REBUILD_HEADROOM_BYTES: u64 = 64 * 1024 * 1024;

/// Maximum FAT file size probed for Samsung RFS symlink stubs.
const RFS_MAX_LEN: u64 = RFS_SYMLINK_MAX_BYTES as u64;

// ---------------------------------------------------------------------------
// Public path & read helpers
// ---------------------------------------------------------------------------

/// Normalizes an ext4 inner path to always start with a single `/` and use
/// forward slashes without trailing slashes (except root `/`).
fn normalize_ext4_path(path: &str) -> String {
    let trimmed = path.replace('\\', "/");
    let trimmed = trimmed.trim_matches('/');
    if trimmed.is_empty() {
        "/".to_string()
    } else {
        format!("/{trimmed}")
    }
}

/// Normalizes a relative path string to forward slashes with no leading or
/// trailing slashes.
fn normalize_rel_path(path: &str) -> String {
    path.replace('\\', "/").trim_matches('/').to_string()
}

/// Reads a single file from an ext4 image in pure Rust.
pub fn read_ext4_file(img_path: &Path, inner_path: &str) -> Result<Vec<u8>, FirmwareError> {
    let fs = Ext4::load_from_path(img_path).map_err(|e| {
        FirmwareError::Transplant(format!(
            "failed to open ext4 image '{}': {e}",
            img_path.display()
        ))
    })?;
    let norm = normalize_ext4_path(inner_path);
    fs.read(norm.as_str()).map_err(|e| {
        FirmwareError::Transplant(format!(
            "failed to read '{norm}' from ext4 image '{}': {e}",
            img_path.display()
        ))
    })
}

/// Extracts a list of files from an ext4 image into `out_dir` preserving their
/// relative paths.
///
/// Missing entries (or directories/special files) are skipped silently. Returns
/// the list of normalized relative paths (no leading `/`) that were extracted.
pub fn extract_ext4_files(
    img_path: &Path,
    inner_paths: &[&str],
    out_dir: &Path,
) -> Result<Vec<String>, FirmwareError> {
    extract_ext4_files_with_prefix(img_path, inner_paths, "", out_dir)
}

/// Extracts `inner_paths` from an ext4 image, automatically handling both `/`
/// and `/system/` root layouts (used for AOSP Ranchu base `system.img` images).
///
/// Each file is written to `out_dir/<rel>` (without the optional `system/`
/// prefix). Returns the list of normalized relative paths extracted.
pub fn extract_ext4_files_with_prefix(
    img_path: &Path,
    inner_paths: &[&str],
    prefix: &str,
    out_dir: &Path,
) -> Result<Vec<String>, FirmwareError> {
    let fs = Ext4::load_from_path(img_path).map_err(|e| {
        FirmwareError::Transplant(format!(
            "failed to open ext4 image '{}': {e}",
            img_path.display()
        ))
    })?;
    let clean_prefix = normalize_rel_path(prefix);
    let mut extracted = Vec::new();

    for &raw_rel in inner_paths {
        let rel = normalize_rel_path(raw_rel);
        if rel.is_empty() {
            continue;
        }
        let guest_path = if clean_prefix.is_empty() {
            format!("/{rel}")
        } else {
            format!("/{clean_prefix}/{rel}")
        };

        let data = match fs.read(guest_path.as_str()) {
            Ok(bytes) => bytes,
            Err(Ext4Error::NotFound)
            | Err(Ext4Error::IsADirectory)
            | Err(Ext4Error::IsASpecialFile) => continue,
            Err(e) => {
                return Err(FirmwareError::Transplant(format!(
                    "failed to extract '{guest_path}' from ext4 image: {e}"
                )));
            }
        };

        let dst = out_dir.join(rel.replace('/', std::path::MAIN_SEPARATOR_STR));
        if let Some(parent) = dst.parent() {
            fs::create_dir_all(parent)?;
        }
        fs::write(&dst, &data)?;
        extracted.push(rel);
    }

    Ok(extracted)
}

/// Returns `true` if the path (relative to the Android system root, e.g.
/// `lib/egl/libEGL_mali.so` or `lib/hw/gralloc.msm7627a.so`) is a vendor
/// graphics or display HAL that conflicts with Ranchu/Goldfish emulation.
pub fn is_conflicting_vendor_hal(rel_under_sys: &str) -> bool {
    let norm = normalize_rel_path(rel_under_sys);

    if let Some(name) = norm.strip_prefix("lib/egl/")
        && !name.contains('/')
    {
        if name == "egl.cfg" {
            return true;
        }
        if matches!(
            name,
            "libEGL_emulation.so"
                | "libGLESv1_CM_emulation.so"
                | "libGLESv2_emulation.so"
                | "libGLES_android.so"
        ) {
            return false;
        }
        return name.ends_with(".so")
            && (name.starts_with("libEGL_")
                || name.starts_with("libGLESv1_CM_")
                || name.starts_with("libGLESv2_")
                || name.starts_with("libGLESv2S3D_"));
    }

    if let Some(name) = norm.strip_prefix("lib/hw/")
        && !name.contains('/')
        && name.ends_with(".so")
        && (name.starts_with("gralloc.") || name.starts_with("hwcomposer."))
    {
        return !(name.ends_with(".goldfish.so")
            || name.ends_with(".ranchu.so")
            || name.ends_with(".default.so"));
    }

    false
}

// ---------------------------------------------------------------------------
// Low-level ext4 helpers
// ---------------------------------------------------------------------------

/// Returns `true` if `group` holds a backup superblock and group descriptor
/// table when `EXT4_FEATURE_RO_COMPAT_SPARSE_SUPER` is enabled (groups `0`,
/// `1`, and powers of `3`, `5`, or `7`).
fn is_sparse_super_group(group: u32) -> bool {
    if group <= 1 {
        return true;
    }
    for base in [3u32, 5, 7] {
        let mut n = group;
        while n.is_multiple_of(base) {
            n /= base;
        }
        if n == 1 {
            return true;
        }
    }
    false
}

fn unix_now_u32() -> u32 {
    SystemTime::now()
        .duration_since(SystemTime::UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs()
        .min(u32::MAX as u64) as u32
}

fn generate_uuid_v4() -> [u8; 16] {
    static COUNTER: AtomicU64 = AtomicU64::new(1);
    let nanos = SystemTime::now()
        .duration_since(SystemTime::UNIX_EPOCH)
        .unwrap_or_default()
        .as_nanos() as u64;
    let pid = u64::from(std::process::id());
    let seq = COUNTER.fetch_add(1, Ordering::Relaxed);
    let mix = |mut x: u64| -> u64 {
        x = x.wrapping_add(0x9e37_79b9_7f4a_7c15);
        x = (x ^ (x >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
        x = (x ^ (x >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
        x ^ (x >> 31)
    };
    let a = mix(nanos ^ pid.rotate_left(17));
    let b = mix(seq ^ nanos.rotate_right(13) ^ (&seq as *const u64 as u64));
    let mut bytes = [0u8; 16];
    bytes[..8].copy_from_slice(&a.to_le_bytes());
    bytes[8..].copy_from_slice(&b.to_le_bytes());
    bytes[6] = (bytes[6] & 0x0f) | 0x40;
    bytes[8] = (bytes[8] & 0x3f) | 0x80;
    bytes
}

#[inline]
fn set_bit(bitmap: &mut [u8], idx: u32) {
    bitmap[(idx / 8) as usize] |= 1u8 << (idx % 8);
}

#[inline]
fn put_u16(buf: &mut [u8], off: usize, v: u16) {
    buf[off..off + 2].copy_from_slice(&v.to_le_bytes());
}

#[inline]
fn put_u32(buf: &mut [u8], off: usize, v: u32) {
    buf[off..off + 4].copy_from_slice(&v.to_le_bytes());
}

fn write_ext4_dirent(
    block: &mut [u8],
    offset: usize,
    inode: u32,
    name: &str,
    file_type: u8,
    rec_len: usize,
) {
    let name_bytes = name.as_bytes();
    put_u32(block, offset, inode);
    put_u16(block, offset + 4, rec_len as u16);
    block[offset + 6] = name_bytes.len() as u8;
    block[offset + 7] = file_type;
    block[offset + 8..offset + 8 + name_bytes.len()].copy_from_slice(name_bytes);
}

fn dirent_min_len(name_len: usize) -> usize {
    (8 + name_len).next_multiple_of(4)
}

/// Encodes a 256-byte ext4 inode matching the canonical Linux layout.
#[allow(clippy::too_many_arguments)]
fn encode_inode(
    mode: u16,
    uid: u32,
    gid: u32,
    size: u64,
    links_count: u16,
    blocks_sectors: u32,
    flags: u32,
    now: u32,
    block_field: &[u8; 60],
) -> [u8; EXT4_INODE_SIZE as usize] {
    let mut buf = [0u8; EXT4_INODE_SIZE as usize];
    put_u16(&mut buf, 0x00, mode);
    put_u16(&mut buf, 0x02, uid as u16);
    put_u32(&mut buf, 0x04, size as u32);
    put_u32(&mut buf, 0x08, now); // atime
    put_u32(&mut buf, 0x0C, now); // ctime
    put_u32(&mut buf, 0x10, now); // mtime
    put_u16(&mut buf, 0x18, gid as u16);
    put_u16(&mut buf, 0x1A, links_count);
    put_u32(&mut buf, 0x1C, blocks_sectors);
    put_u32(&mut buf, 0x20, flags);
    buf[0x28..0x64].copy_from_slice(block_field);
    put_u32(&mut buf, 0x6C, (size >> 32) as u32); // i_size_high
    put_u16(&mut buf, 0x78, (uid >> 16) as u16); // i_uid_high
    put_u16(&mut buf, 0x7A, (gid >> 16) as u16); // i_gid_high
    put_u16(&mut buf, 0x80, EXT4_EXTRA_ISIZE); // i_extra_isize
    put_u32(&mut buf, 0x90, now); // i_crtime
    buf
}

fn encode_group_desc(
    block_bitmap: u32,
    inode_bitmap: u32,
    inode_table: u32,
    free_blocks: u16,
    free_inodes: u16,
    used_dirs: u16,
) -> [u8; EXT4_GD_SIZE] {
    let mut buf = [0u8; EXT4_GD_SIZE];
    put_u32(&mut buf, 0x00, block_bitmap);
    put_u32(&mut buf, 0x04, inode_bitmap);
    put_u32(&mut buf, 0x08, inode_table);
    put_u16(&mut buf, 0x0C, free_blocks);
    put_u16(&mut buf, 0x0E, free_inodes);
    put_u16(&mut buf, 0x10, used_dirs);
    buf
}

#[allow(clippy::too_many_arguments)]
fn encode_superblock(
    inodes_count: u32,
    blocks_count: u32,
    free_blocks_count: u32,
    free_inodes_count: u32,
    inodes_per_group: u32,
    now: u32,
    block_group_nr: u16,
    uuid: &[u8; 16],
) -> [u8; EXT4_SUPERBLOCK_SIZE] {
    let mut sb = [0u8; EXT4_SUPERBLOCK_SIZE];
    let log_bs = (EXT4_BLOCK_SIZE / 1024).trailing_zeros(); // 2 for 4096
    put_u32(&mut sb, 0x00, inodes_count);
    put_u32(&mut sb, 0x04, blocks_count);
    put_u32(&mut sb, 0x08, 0); // r_blocks_count_lo
    put_u32(&mut sb, 0x0C, free_blocks_count);
    put_u32(&mut sb, 0x10, free_inodes_count);
    put_u32(&mut sb, 0x14, 0); // first_data_block (0 for 4 KiB blocks)
    put_u32(&mut sb, 0x18, log_bs);
    put_u32(&mut sb, 0x1C, log_bs); // log_cluster_size
    put_u32(&mut sb, 0x20, EXT4_BLOCKS_PER_GROUP);
    put_u32(&mut sb, 0x24, EXT4_BLOCKS_PER_GROUP); // clusters_per_group
    put_u32(&mut sb, 0x28, inodes_per_group);
    put_u32(&mut sb, 0x2C, 0); // mtime
    put_u32(&mut sb, 0x30, now); // wtime
    put_u16(&mut sb, 0x34, 0); // mount_count
    put_u16(&mut sb, 0x36, u16::MAX); // max_mount_count
    put_u16(&mut sb, 0x38, EXT4_SUPER_MAGIC);
    put_u16(&mut sb, 0x3A, 1); // state = clean
    put_u16(&mut sb, 0x3C, 1); // errors = continue
    put_u16(&mut sb, 0x3E, 0); // minor_rev_level
    put_u32(&mut sb, 0x40, now); // lastcheck
    put_u32(&mut sb, 0x44, 0); // check_interval
    put_u32(&mut sb, 0x48, 0); // creator_os = Linux
    put_u32(&mut sb, 0x4C, 1); // rev_level = DYNAMIC_REV
    put_u16(&mut sb, 0x50, 0); // def_resuid
    put_u16(&mut sb, 0x52, 0); // def_resgid
    put_u32(&mut sb, 0x54, EXT4_FIRST_INO);
    put_u16(&mut sb, 0x58, EXT4_INODE_SIZE as u16);
    put_u16(&mut sb, 0x5A, block_group_nr);
    put_u32(&mut sb, 0x5C, 0); // feature_compat (zero FLEX_BG/SPARSE_SUPER2)
    put_u32(
        &mut sb,
        0x60,
        EXT4_FEATURE_INCOMPAT_FILETYPE | EXT4_FEATURE_INCOMPAT_EXTENTS,
    );
    put_u32(
        &mut sb,
        0x64,
        EXT4_FEATURE_RO_COMPAT_SPARSE_SUPER
            | EXT4_FEATURE_RO_COMPAT_LARGE_FILE
            | EXT4_FEATURE_RO_COMPAT_HUGE_FILE
            | EXT4_FEATURE_RO_COMPAT_EXTRA_ISIZE,
    );
    sb[0x68..0x78].copy_from_slice(uuid);
    put_u32(&mut sb, 0x108, now); // mkfs_time
    put_u16(&mut sb, 0x15C, EXT4_EXTRA_ISIZE); // min_extra_isize
    put_u16(&mut sb, 0x15E, EXT4_EXTRA_ISIZE); // want_extra_isize
    sb
}

fn dir_entry_ft(mode: u16) -> u8 {
    match mode & 0xF000 {
        S_IFDIR => FT_DIR,
        S_IFLNK => FT_SYMLINK,
        _ => FT_REG_FILE,
    }
}

/// Counts exact 4 KiB blocks needed to encode a directory containing `.`, `..`,
/// and `child_names`.
fn count_dir_blocks(child_names: &[&str]) -> u32 {
    let bs = EXT4_BLOCK_SIZE as usize;
    let mut blocks = 1u32;
    let mut used = dirent_min_len(1) + dirent_min_len(2); // "." + ".."
    for name in child_names {
        let need = dirent_min_len(name.len());
        if used + need > bs {
            blocks += 1;
            used = need;
        } else {
            used += need;
        }
    }
    blocks
}

// ---------------------------------------------------------------------------
// Unified pure-Rust ext4 image builder (self-contained block groups)
// ---------------------------------------------------------------------------

enum PendingPayload {
    Dir { children: Vec<usize> },
    HostFile(PathBuf),
    Ext4File(String),
    Bytes(Vec<u8>),
    Symlink(String),
}

struct PendingNode {
    name: String,
    mode: u16,
    uid: u32,
    gid: u32,
    size: u64,
    parent_idx: usize,
    inode_num: u32,
    payload: PendingPayload,
}

struct GroupState {
    group_start: u32,
    blocks_in_group: u32,
    bb_blk: u32,
    ib_blk: u32,
    it_blk: u32,
    next_free_rel: u32,
    used_blocks: u32,
    used_inodes: u32,
    used_dirs: u16,
    block_bm: Vec<u8>,
    inode_bm: Vec<u8>,
}

struct Ext4ImageBuilder {
    nodes: Vec<PendingNode>,
    /// Maps normalized absolute path (e.g. `"/system/lib"`) -> index in `nodes`.
    path_index: HashMap<String, usize>,
}

impl Ext4ImageBuilder {
    fn new() -> Self {
        let mut path_index = HashMap::new();
        path_index.insert("/".to_string(), 0);
        path_index.insert("/lost+found".to_string(), 1);
        let nodes = vec![
            PendingNode {
                name: "/".to_string(),
                mode: S_IFDIR | 0o755,
                uid: 0,
                gid: 0,
                size: 0,
                parent_idx: 0,
                inode_num: EXT4_ROOT_INO,
                payload: PendingPayload::Dir { children: vec![1] },
            },
            PendingNode {
                name: "lost+found".to_string(),
                mode: S_IFDIR | 0o700,
                uid: 0,
                gid: 0,
                size: 0,
                parent_idx: 0,
                inode_num: EXT4_LPF_INO,
                payload: PendingPayload::Dir {
                    children: Vec::new(),
                },
            },
        ];
        Self { nodes, path_index }
    }

    fn split_parent_and_name(norm_path: &str) -> (&str, &str) {
        match norm_path.rfind('/') {
            Some(0) => ("/", &norm_path[1..]),
            Some(pos) => (&norm_path[..pos], &norm_path[pos + 1..]),
            None => ("/", norm_path),
        }
    }

    fn ensure_dir(&mut self, path: &str, mode: u16, uid: u32, gid: u32) -> usize {
        let norm = normalize_ext4_path(path);
        if let Some(&idx) = self.path_index.get(&norm) {
            if let PendingPayload::Dir { .. } = self.nodes[idx].payload {
                self.nodes[idx].mode = S_IFDIR | (mode & 0o7777);
                self.nodes[idx].uid = uid;
                self.nodes[idx].gid = gid;
            }
            return idx;
        }
        let (parent_path, name) = Self::split_parent_and_name(&norm);
        let name = name.to_string();
        let parent_idx = self.ensure_dir(parent_path, 0o755, 0, 0);
        let new_idx = self.nodes.len();
        self.nodes.push(PendingNode {
            name,
            mode: S_IFDIR | (mode & 0o7777),
            uid,
            gid,
            size: 0,
            parent_idx,
            inode_num: 0,
            payload: PendingPayload::Dir {
                children: Vec::new(),
            },
        });
        if let PendingPayload::Dir { children } = &mut self.nodes[parent_idx].payload {
            children.push(new_idx);
        }
        self.path_index.insert(norm, new_idx);
        new_idx
    }

    fn add_entry(
        &mut self,
        path: &str,
        mode: u16,
        uid: u32,
        gid: u32,
        size: u64,
        payload: PendingPayload,
    ) {
        let norm = normalize_ext4_path(path);
        if norm == "/" || norm == "/lost+found" {
            return;
        }
        // Replace existing non-directory entry if shadowed (e.g. HAL overlay).
        if let Some(&existing_idx) = self.path_index.get(&norm) {
            if !matches!(self.nodes[existing_idx].payload, PendingPayload::Dir { .. }) {
                self.nodes[existing_idx].mode = mode;
                self.nodes[existing_idx].uid = uid;
                self.nodes[existing_idx].gid = gid;
                self.nodes[existing_idx].size = size;
                self.nodes[existing_idx].payload = payload;
            }
            return;
        }

        let (parent_path, name) = Self::split_parent_and_name(&norm);
        let name = name.to_string();
        let parent_idx = self.ensure_dir(parent_path, 0o755, 0, 0);
        let new_idx = self.nodes.len();
        self.nodes.push(PendingNode {
            name,
            mode,
            uid,
            gid,
            size,
            parent_idx,
            inode_num: 0,
            payload,
        });
        if let PendingPayload::Dir { children } = &mut self.nodes[parent_idx].payload {
            children.push(new_idx);
        }
        self.path_index.insert(norm, new_idx);
    }

    /// Computes total required data blocks and assigns contiguous inode numbers.
    fn prepare_metadata(&mut self) -> (u32, u32) {
        // Assign inode numbers: root=2, lost+found=11, rest=12..
        let mut next_ino = EXT4_LPF_INO + 1;
        for (idx, node) in self.nodes.iter_mut().enumerate() {
            if idx == 0 {
                node.inode_num = EXT4_ROOT_INO;
            } else if idx == 1 {
                node.inode_num = EXT4_LPF_INO;
            } else {
                node.inode_num = next_ino;
                next_ino += 1;
            }
        }
        let max_inode_num = next_ino - 1;

        let mut total_data_blocks = 0u64;
        for idx in 0..self.nodes.len() {
            let blks = match &self.nodes[idx].payload {
                PendingPayload::Dir { children } => {
                    let names: Vec<&str> = children
                        .iter()
                        .map(|&c| self.nodes[c].name.as_str())
                        .collect();
                    u64::from(count_dir_blocks(&names))
                }
                PendingPayload::Symlink(target) => {
                    if target.len() < 60 {
                        0
                    } else {
                        (target.len() as u64).div_ceil(u64::from(EXT4_BLOCK_SIZE))
                    }
                }
                PendingPayload::HostFile(_)
                | PendingPayload::Ext4File(_)
                | PendingPayload::Bytes(_) => {
                    self.nodes[idx].size.div_ceil(u64::from(EXT4_BLOCK_SIZE))
                }
            };
            total_data_blocks += blks;
        }
        // Small slack for potential depth-1 extent index blocks on huge fragmented files.
        let slack = (self.nodes.len() as u64).min(64) + 16;
        (max_inode_num, (total_data_blocks + slack) as u32)
    }

    fn compute_layout(
        min_size_bytes: u64,
        exact_size: bool,
        max_inode_num: u32,
        needed_data_blocks: u32,
    ) -> Result<(u32, u32, u32), FirmwareError> {
        let bs_u64 = u64::from(EXT4_BLOCK_SIZE);
        let inodes_per_block = EXT4_BLOCK_SIZE / EXT4_INODE_SIZE; // 16

        let mut size_bytes = min_size_bytes.max(4 * 1024 * 1024).next_multiple_of(bs_u64);
        loop {
            let total_blocks = (size_bytes / bs_u64) as u32;
            let num_groups = total_blocks.div_ceil(EXT4_BLOCKS_PER_GROUP);
            let gd_blocks =
                (num_groups as usize * EXT4_GD_SIZE).div_ceil(EXT4_BLOCK_SIZE as usize) as u32;

            let size_mb = (size_bytes / (1024 * 1024)) as u32;
            let min_total_inodes: u32 = if size_mb >= 512 {
                32768
            } else if size_mb >= 128 {
                16384
            } else if size_mb >= 32 {
                8192
            } else {
                4096
            };
            let needed_inodes = max_inode_num.max(min_total_inodes);
            let ipg = needed_inodes
                .div_ceil(num_groups)
                .max(if size_mb >= 32 { 8192 } else { 4096 })
                .next_multiple_of(inodes_per_block);

            if ipg > EXT4_BLOCKS_PER_GROUP {
                if exact_size {
                    return Err(FirmwareError::Transplant(format!(
                        "ext4 image ({size_mb} MiB) cannot hold {max_inode_num} inodes"
                    )));
                }
                size_bytes += 64 * 1024 * 1024;
                continue;
            }

            let inode_table_blocks = (ipg * EXT4_INODE_SIZE).div_ceil(EXT4_BLOCK_SIZE);
            let mut total_capacity = 0u64;
            let mut last_ok = true;
            for g in 0..num_groups {
                let blocks_in_group = if g == num_groups - 1 {
                    let rem = total_blocks % EXT4_BLOCKS_PER_GROUP;
                    if rem == 0 { EXT4_BLOCKS_PER_GROUP } else { rem }
                } else {
                    EXT4_BLOCKS_PER_GROUP
                };
                let meta = (if is_sparse_super_group(g) {
                    1 + gd_blocks
                } else {
                    0
                }) + 2
                    + inode_table_blocks;
                if meta + 4 >= blocks_in_group {
                    last_ok = false;
                    break;
                }
                total_capacity += u64::from(blocks_in_group - meta);
            }

            if last_ok && total_capacity >= u64::from(needed_data_blocks) {
                return Ok((total_blocks, num_groups, ipg));
            }
            if exact_size {
                return Err(FirmwareError::Transplant(format!(
                    "ext4 image size ({size_mb} MiB) too small for {needed_data_blocks} data blocks"
                )));
            }
            size_bytes = size_bytes
                .saturating_add(32 * 1024 * 1024)
                .next_multiple_of(bs_u64);
        }
    }

    fn write_to(
        mut self,
        out_path: &Path,
        min_size_bytes: u64,
        exact_size: bool,
        src_ext4: Option<&Ext4>,
    ) -> Result<(), FirmwareError> {
        if let Some(parent) = out_path.parent()
            && !parent.as_os_str().is_empty()
        {
            fs::create_dir_all(parent)?;
        }

        let (max_inode_num, needed_data_blocks) = self.prepare_metadata();
        let (total_blocks, num_groups, inodes_per_group) = Self::compute_layout(
            min_size_bytes,
            exact_size,
            max_inode_num,
            needed_data_blocks,
        )?;
        let inode_table_blocks = (inodes_per_group * EXT4_INODE_SIZE).div_ceil(EXT4_BLOCK_SIZE);
        let gd_blocks =
            (num_groups as usize * EXT4_GD_SIZE).div_ceil(EXT4_BLOCK_SIZE as usize) as u32;
        let bs_u64 = u64::from(EXT4_BLOCK_SIZE);
        let image_bytes = u64::from(total_blocks) * bs_u64;

        let mut file = OpenOptions::new()
            .read(true)
            .write(true)
            .create(true)
            .truncate(true)
            .open(out_path)?;
        file.set_len(image_bytes)?;

        // Initialize per-group metadata & bitmaps (100% self-contained groups).
        let mut groups = Vec::with_capacity(num_groups as usize);
        for g in 0..num_groups {
            let group_start = g * EXT4_BLOCKS_PER_GROUP;
            let blocks_in_group = if g == num_groups - 1 {
                let rem = total_blocks % EXT4_BLOCKS_PER_GROUP;
                if rem == 0 { EXT4_BLOCKS_PER_GROUP } else { rem }
            } else {
                EXT4_BLOCKS_PER_GROUP
            };
            let meta_prefix = if is_sparse_super_group(g) {
                1 + gd_blocks
            } else {
                0
            };
            let bb_blk = group_start + meta_prefix;
            let ib_blk = bb_blk + 1;
            let it_blk = ib_blk + 1;
            let data_start_rel = meta_prefix + 2 + inode_table_blocks;

            let mut block_bm = vec![0u8; EXT4_BLOCK_SIZE as usize];
            for b in 0..data_start_rel {
                set_bit(&mut block_bm, b);
            }
            for b in blocks_in_group..EXT4_BLOCKS_PER_GROUP {
                set_bit(&mut block_bm, b);
            }

            let mut inode_bm = vec![0u8; EXT4_BLOCK_SIZE as usize];
            // Mark reserved inodes 1..=10 as used in group 0.
            let mut used_inodes = 0u32;
            if g == 0 {
                for i in 0..10u32 {
                    set_bit(&mut inode_bm, i);
                }
                used_inodes = 10;
            }
            for i in inodes_per_group..EXT4_BLOCKS_PER_GROUP {
                set_bit(&mut inode_bm, i);
            }

            groups.push(GroupState {
                group_start,
                blocks_in_group,
                bb_blk,
                ib_blk,
                it_blk,
                next_free_rel: data_start_rel,
                used_blocks: data_start_rel,
                used_inodes,
                used_dirs: 0,
                block_bm,
                inode_bm,
            });
        }

        let mut cur_group = 0usize;
        let alloc_run = |groups: &mut [GroupState],
                         cur_g: &mut usize,
                         want: u32|
         -> Result<(u32, u32), FirmwareError> {
            while *cur_g < groups.len() {
                let g = &mut groups[*cur_g];
                let avail = g.blocks_in_group.saturating_sub(g.next_free_rel);
                if avail == 0 {
                    *cur_g += 1;
                    continue;
                }
                let take = avail.min(want);
                let rel_start = g.next_free_rel;
                for b in rel_start..rel_start + take {
                    set_bit(&mut g.block_bm, b);
                }
                g.next_free_rel += take;
                g.used_blocks += take;
                return Ok((g.group_start + rel_start, take));
            }
            Err(FirmwareError::Transplant(
                "out of free blocks while building ext4 image".to_string(),
            ))
        };

        let alloc_extents = |groups: &mut [GroupState],
                             cur_g: &mut usize,
                             num_blocks: u32|
         -> Result<Vec<(u32, u32, u32)>, FirmwareError> {
            let mut extents = Vec::new();
            let mut logical = 0u32;
            let mut rem = num_blocks;
            while rem > 0 {
                let want = rem.min(EXT4_MAX_EXTENT_LEN);
                let (phys, take) = alloc_run(groups, cur_g, want)?;
                extents.push((logical, phys, take));
                logical += take;
                rem -= take;
            }
            Ok(extents)
        };

        let build_extent_field = |file: &mut File,
                                  groups: &mut [GroupState],
                                  cur_g: &mut usize,
                                  extents: &[(u32, u32, u32)]|
         -> Result<([u8; 60], u32), FirmwareError> {
            let mut field = [0u8; 60];
            if extents.len() <= 4 {
                put_u16(&mut field, 0, EXT4_EXTENT_MAGIC);
                put_u16(&mut field, 2, extents.len() as u16);
                put_u16(&mut field, 4, 4);
                put_u16(&mut field, 6, 0); // depth 0
                for (i, &(logical, phys, len)) in extents.iter().enumerate() {
                    let off = 12 + i * 12;
                    put_u32(&mut field, off, logical);
                    put_u16(&mut field, off + 4, len as u16);
                    put_u16(&mut field, off + 6, 0);
                    put_u32(&mut field, off + 8, phys);
                }
                Ok((field, 0))
            } else {
                // Depth-1 extent tree: up to 4 * 340 = 1360 extents (>170 GiB!).
                let max_per_block = (EXT4_BLOCK_SIZE as usize - 12) / 12; // 340
                let chunks: Vec<&[(u32, u32, u32)]> = extents.chunks(max_per_block).collect();
                if chunks.len() > 4 {
                    return Err(FirmwareError::Transplant(
                        "file exceeds depth-1 ext4 extent index capacity".to_string(),
                    ));
                }
                put_u16(&mut field, 0, EXT4_EXTENT_MAGIC);
                put_u16(&mut field, 2, chunks.len() as u16);
                put_u16(&mut field, 4, 4);
                put_u16(&mut field, 6, 1); // depth 1
                let mut meta_blocks = 0u32;
                for (ci, chunk) in chunks.iter().enumerate() {
                    let (idx_phys, _) = alloc_run(groups, cur_g, 1)?;
                    meta_blocks += 1;
                    let mut blk = vec![0u8; EXT4_BLOCK_SIZE as usize];
                    put_u16(&mut blk, 0, EXT4_EXTENT_MAGIC);
                    put_u16(&mut blk, 2, chunk.len() as u16);
                    put_u16(&mut blk, 4, max_per_block as u16);
                    put_u16(&mut blk, 6, 0);
                    for (li, &(logical, phys, len)) in chunk.iter().enumerate() {
                        let off = 12 + li * 12;
                        put_u32(&mut blk, off, logical);
                        put_u16(&mut blk, off + 4, len as u16);
                        put_u16(&mut blk, off + 6, 0);
                        put_u32(&mut blk, off + 8, phys);
                    }
                    file.seek(SeekFrom::Start(u64::from(idx_phys) * bs_u64))?;
                    file.write_all(&blk)?;

                    let off = 12 + ci * 12;
                    put_u32(&mut field, off, chunk[0].0); // ei_block
                    put_u32(&mut field, off + 4, idx_phys); // ei_leaf_lo
                    put_u16(&mut field, off + 8, 0); // ei_leaf_hi
                }
                Ok((field, meta_blocks))
            }
        };

        // Precompute directory link counts (2 + number of child directories).
        let mut child_dir_counts = vec![0u16; self.nodes.len()];
        for (idx, node) in self.nodes.iter().enumerate() {
            if idx != 0 && (node.mode & 0xF000) == S_IFDIR {
                child_dir_counts[node.parent_idx] =
                    child_dir_counts[node.parent_idx].saturating_add(1);
            }
        }

        let now = unix_now_u32();
        let mut copy_buf = vec![0u8; 64 * 1024];

        // Write every node's data + inode!
        for (idx, node) in self.nodes.iter().enumerate() {
            let ino_num = node.inode_num;
            let mode = node.mode;
            let uid = node.uid;
            let gid = node.gid;
            let parent_ino = self.nodes[node.parent_idx].inode_num;

            let (size, links_count, flags, blocks_sectors, block_field) = match &node.payload {
                PendingPayload::Dir { children } => {
                    let bs = EXT4_BLOCK_SIZE as usize;
                    let mut dir_blocks: Vec<Vec<u8>> = Vec::new();
                    let mut cur_blk = vec![0u8; bs];
                    let mut off = 0usize;
                    let mut last_off = 0usize;

                    let mut push_entry = |entry_ino: u32, name: &str, ft: u8| {
                        let min_len = dirent_min_len(name.len());
                        if off > 0 && off + min_len > bs {
                            // Stretch previous entry to end of block.
                            put_u16(&mut cur_blk, last_off + 4, (bs - last_off) as u16);
                            dir_blocks.push(std::mem::replace(&mut cur_blk, vec![0u8; bs]));
                            off = 0;
                        }
                        last_off = off;
                        write_ext4_dirent(&mut cur_blk, off, entry_ino, name, ft, min_len);
                        off += min_len;
                    };

                    push_entry(ino_num, ".", FT_DIR);
                    push_entry(parent_ino, "..", FT_DIR);
                    for &child_idx in children {
                        let child = &self.nodes[child_idx];
                        push_entry(child.inode_num, &child.name, dir_entry_ft(child.mode));
                    }
                    put_u16(&mut cur_blk, last_off + 4, (bs - last_off) as u16);
                    dir_blocks.push(cur_blk);

                    let num_blks = dir_blocks.len() as u32;
                    let extents = alloc_extents(&mut groups, &mut cur_group, num_blks)?;
                    let mut bi = 0usize;
                    for &(_, phys, len) in &extents {
                        file.seek(SeekFrom::Start(u64::from(phys) * bs_u64))?;
                        for _ in 0..len {
                            file.write_all(&dir_blocks[bi])?;
                            bi += 1;
                        }
                    }
                    let (field, meta_blks) =
                        build_extent_field(&mut file, &mut groups, &mut cur_group, &extents)?;
                    let total_sec = (num_blks + meta_blks) * (EXT4_BLOCK_SIZE / 512);
                    let links = 2u16.saturating_add(child_dir_counts[idx]);
                    (
                        u64::from(num_blks) * bs_u64,
                        links,
                        EXT4_EXTENTS_FL,
                        total_sec,
                        field,
                    )
                }
                PendingPayload::Symlink(target) => {
                    let bytes = target.as_bytes();
                    if bytes.len() < 60 {
                        let mut field = [0u8; 60];
                        field[..bytes.len()].copy_from_slice(bytes);
                        (bytes.len() as u64, 1, 0, 0, field)
                    } else {
                        let num_blks = (bytes.len() as u64).div_ceil(bs_u64) as u32;
                        let extents = alloc_extents(&mut groups, &mut cur_group, num_blks)?;
                        write_stream_to_extents(
                            &mut file,
                            &extents,
                            &mut std::io::Cursor::new(bytes),
                            &mut copy_buf,
                        )?;
                        let (field, meta_blks) =
                            build_extent_field(&mut file, &mut groups, &mut cur_group, &extents)?;
                        let total_sec = (num_blks + meta_blks) * (EXT4_BLOCK_SIZE / 512);
                        (bytes.len() as u64, 1, EXT4_EXTENTS_FL, total_sec, field)
                    }
                }
                PendingPayload::HostFile(host_path) => {
                    let fsize = node.size;
                    if fsize == 0 {
                        let (field, _) =
                            build_extent_field(&mut file, &mut groups, &mut cur_group, &[])?;
                        (0, 1, EXT4_EXTENTS_FL, 0, field)
                    } else {
                        let num_blks = fsize.div_ceil(bs_u64) as u32;
                        let extents = alloc_extents(&mut groups, &mut cur_group, num_blks)?;
                        let mut src = BufReader::new(File::open(host_path)?);
                        write_stream_to_extents(&mut file, &extents, &mut src, &mut copy_buf)?;
                        let (field, meta_blks) =
                            build_extent_field(&mut file, &mut groups, &mut cur_group, &extents)?;
                        let total_sec = (num_blks + meta_blks) * (EXT4_BLOCK_SIZE / 512);
                        (fsize, 1, EXT4_EXTENTS_FL, total_sec, field)
                    }
                }
                PendingPayload::Ext4File(guest_path) => {
                    let fsize = node.size;
                    if fsize == 0 {
                        let (field, _) =
                            build_extent_field(&mut file, &mut groups, &mut cur_group, &[])?;
                        (0, 1, EXT4_EXTENTS_FL, 0, field)
                    } else {
                        let fs_view = src_ext4.ok_or_else(|| {
                            FirmwareError::Transplant(
                                "missing source ext4 reader for Ext4File".to_string(),
                            )
                        })?;
                        let ext4_f = fs_view.open(guest_path.as_str()).map_err(|e| {
                            FirmwareError::Transplant(format!(
                                "failed to open '{guest_path}' in source ext4: {e}"
                            ))
                        })?;
                        let mut src = Ext4ViewReader(ext4_f);
                        let num_blks = fsize.div_ceil(bs_u64) as u32;
                        let extents = alloc_extents(&mut groups, &mut cur_group, num_blks)?;
                        write_stream_to_extents(&mut file, &extents, &mut src, &mut copy_buf)?;
                        let (field, meta_blks) =
                            build_extent_field(&mut file, &mut groups, &mut cur_group, &extents)?;
                        let total_sec = (num_blks + meta_blks) * (EXT4_BLOCK_SIZE / 512);
                        (fsize, 1, EXT4_EXTENTS_FL, total_sec, field)
                    }
                }
                PendingPayload::Bytes(data) => {
                    let fsize = data.len() as u64;
                    if fsize == 0 {
                        let (field, _) =
                            build_extent_field(&mut file, &mut groups, &mut cur_group, &[])?;
                        (0, 1, EXT4_EXTENTS_FL, 0, field)
                    } else {
                        let num_blks = fsize.div_ceil(bs_u64) as u32;
                        let extents = alloc_extents(&mut groups, &mut cur_group, num_blks)?;
                        let mut cursor = std::io::Cursor::new(data.as_slice());
                        write_stream_to_extents(&mut file, &extents, &mut cursor, &mut copy_buf)?;
                        let (field, meta_blks) =
                            build_extent_field(&mut file, &mut groups, &mut cur_group, &extents)?;
                        let total_sec = (num_blks + meta_blks) * (EXT4_BLOCK_SIZE / 512);
                        (fsize, 1, EXT4_EXTENTS_FL, total_sec, field)
                    }
                }
            };

            let g_idx = ((ino_num - 1) / inodes_per_group) as usize;
            let local_idx = (ino_num - 1) % inodes_per_group;
            let grp = &mut groups[g_idx];
            let byte_idx = (local_idx / 8) as usize;
            let bit_mask = 1u8 << (local_idx % 8);
            let was_used = (grp.inode_bm[byte_idx] & bit_mask) != 0;
            grp.inode_bm[byte_idx] |= bit_mask;
            // Root inode 2 is already marked used in group 0's reserved range
            // (inodes 1..=10), so only count genuinely newly allocated inodes.
            if !was_used {
                grp.used_inodes += 1;
            }
            if (mode & 0xF000) == S_IFDIR {
                grp.used_dirs += 1;
            }

            let raw_inode = encode_inode(
                mode,
                uid,
                gid,
                size,
                links_count,
                blocks_sectors,
                flags,
                now,
                &block_field,
            );
            let ino_off =
                u64::from(grp.it_blk) * bs_u64 + u64::from(local_idx) * u64::from(EXT4_INODE_SIZE);
            file.seek(SeekFrom::Start(ino_off))?;
            file.write_all(&raw_inode)?;
        }

        // Write bitmaps and build group descriptor table.
        let mut gdt_buf = vec![0u8; gd_blocks as usize * EXT4_BLOCK_SIZE as usize];
        let mut total_free_blocks = 0u32;
        let mut total_used_inodes = 0u32;
        for (g, grp) in groups.iter().enumerate() {
            file.seek(SeekFrom::Start(u64::from(grp.bb_blk) * bs_u64))?;
            file.write_all(&grp.block_bm)?;
            file.seek(SeekFrom::Start(u64::from(grp.ib_blk) * bs_u64))?;
            file.write_all(&grp.inode_bm)?;

            let free_blocks = grp.blocks_in_group.saturating_sub(grp.used_blocks);
            let free_inodes = inodes_per_group.saturating_sub(grp.used_inodes);
            total_free_blocks += free_blocks;
            total_used_inodes += grp.used_inodes;

            let gd = encode_group_desc(
                grp.bb_blk,
                grp.ib_blk,
                grp.it_blk,
                free_blocks as u16,
                free_inodes as u16,
                grp.used_dirs,
            );
            let start = g * EXT4_GD_SIZE;
            gdt_buf[start..start + EXT4_GD_SIZE].copy_from_slice(&gd);
        }

        // Write primary + sparse backup superblocks and GDTs.
        let total_inodes = num_groups * inodes_per_group;
        let free_inodes_total = total_inodes.saturating_sub(total_used_inodes);
        let uuid = generate_uuid_v4();
        for g in 0..num_groups {
            if !is_sparse_super_group(g) {
                continue;
            }
            let sb = encode_superblock(
                total_inodes,
                total_blocks,
                total_free_blocks,
                free_inodes_total,
                inodes_per_group,
                now,
                g as u16,
                &uuid,
            );
            let sb_off = if g == 0 {
                EXT4_SUPERBLOCK_OFFSET
            } else {
                u64::from(g * EXT4_BLOCKS_PER_GROUP) * bs_u64
            };
            file.seek(SeekFrom::Start(sb_off))?;
            file.write_all(&sb)?;

            let gdt_off = u64::from(g * EXT4_BLOCKS_PER_GROUP + 1) * bs_u64;
            file.seek(SeekFrom::Start(gdt_off))?;
            file.write_all(&gdt_buf)?;
        }

        file.flush()?;
        Ok(())
    }
}

fn write_stream_to_extents<R: Read>(
    out_file: &mut File,
    extents: &[(u32, u32, u32)],
    src: &mut R,
    buf: &mut [u8],
) -> Result<(), FirmwareError> {
    let bs_u64 = u64::from(EXT4_BLOCK_SIZE);
    for &(_, phys, len) in extents {
        out_file.seek(SeekFrom::Start(u64::from(phys) * bs_u64))?;
        let mut remaining = u64::from(len) * bs_u64;
        while remaining > 0 {
            let want = remaining.min(buf.len() as u64) as usize;
            let n = src.read(&mut buf[..want])?;
            if n == 0 {
                // Zero-pad the tail of the final block (sparse file already zeroed,
                // so simply advancing is enough).
                break;
            }
            out_file.write_all(&buf[..n])?;
            remaining -= n as u64;
        }
    }
    Ok(())
}

/// Adapter exposing [`ext4_view::File`] as a standard [`std::io::Read`] so
/// large APKs and `.odex` files stream cleanly without full-file buffering.
struct Ext4ViewReader(ext4_view::File);

impl Read for Ext4ViewReader {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        self.0.read_bytes(buf).map_err(io::Error::other)
    }
}

// ---------------------------------------------------------------------------
// Public pure-Rust ext4 creation & rebuilding API
// ---------------------------------------------------------------------------

/// Formats a clean, writable, Linux 3.10 `kernel-ranchu`-compatible empty ext4
/// image of **exact** size `size_mb` MiB with abundant free blocks and inodes.
///
/// Inode targets:
/// - `>= 512 MiB`: at least `32,768` inodes
/// - `>= 128 MiB`: at least `16,384` inodes
/// - `>= 32 MiB`: at least `8,192` inodes (e.g. `cache.img` at `64 MiB`)
/// - `< 32 MiB`: at least `4,096` inodes
pub fn create_empty_ext4_image(out_path: &Path, size_mb: u32) -> Result<(), FirmwareError> {
    if size_mb < 4 {
        return Err(FirmwareError::Transplant(format!(
            "empty ext4 image size ({size_mb} MiB) must be at least 4 MiB"
        )));
    }
    let size_bytes = u64::from(size_mb)
        .checked_mul(1024 * 1024)
        .ok_or_else(|| FirmwareError::Transplant("ext4 image size overflow".to_string()))?;
    Ext4ImageBuilder::new().write_to(out_path, size_bytes, true, None)
}

/// Rebuilds a transplanted ext4 `system.img` in 100% pure Rust.
///
/// Copies every directory, regular file, and symlink from `src_ext4` (preserving
/// exact Unix `mode`, `uid`, `gid`, and symlink targets) while:
/// - skipping `lost+found` at root (recreated cleanly),
/// - filtering conflicting vendor GPU/display HALs via [`is_conflicting_vendor_hal`],
/// - skipping any file overridden by `overlay_dir`, `lib/egl/egl.cfg`, or `build.prop`,
/// - injecting all files under `overlay_dir`, `egl_cfg`, and `patched_build_prop`,
/// - preserving whether `src_ext4` uses `/` or `/system/` layout, and
/// - emitting Linux 3.10-native self-contained block groups (`SPARSE_SUPER`, zero `FLEX_BG`).
pub fn rebuild_transplanted_ext4_system(
    src_ext4: &Path,
    out_ext4: &Path,
    overlay_dir: &Path,
    egl_cfg: &str,
    patched_build_prop: &str,
) -> Result<(), FirmwareError> {
    let src_size = fs::metadata(src_ext4)?.len();
    let min_size = src_size.saturating_add(SYSTEM_REBUILD_HEADROOM_BYTES);

    let fs_view = Ext4::load_from_path(src_ext4).map_err(|e| {
        FirmwareError::Transplant(format!(
            "failed to open source ext4 image '{}': {e}",
            src_ext4.display()
        ))
    })?;

    let sys_prefix = if fs_view.exists("/build.prop").unwrap_or(false) {
        ""
    } else if fs_view.exists("/system/build.prop").unwrap_or(false) {
        "system/"
    } else {
        ""
    };

    let mut overlay_files: Vec<(String, PathBuf)> = Vec::new();
    collect_host_files(overlay_dir, overlay_dir, &mut overlay_files)?;
    overlay_files.sort_by(|a, b| a.0.cmp(&b.0));

    let mut skip_paths: HashSet<String> = HashSet::with_capacity(overlay_files.len() + 2);
    for (rel, _) in &overlay_files {
        skip_paths.insert(format!("/{sys_prefix}{rel}"));
    }
    let guest_egl_cfg = format!("/{sys_prefix}lib/egl/egl.cfg");
    let guest_build_prop = format!("/{sys_prefix}build.prop");
    skip_paths.insert(guest_egl_cfg.clone());
    skip_paths.insert(guest_build_prop.clone());

    let mut builder = Ext4ImageBuilder::new();
    collect_ext4_tree(&fs_view, "/", sys_prefix, &skip_paths, &mut builder)?;

    if !sys_prefix.is_empty() {
        builder.ensure_dir(
            &format!("/{}", sys_prefix.trim_end_matches('/')),
            0o755,
            0,
            0,
        );
    }
    for dir in ["bin", "etc", "lib", "lib/egl", "lib/hw"] {
        builder.ensure_dir(&format!("/{sys_prefix}{dir}"), 0o755, 0, 0);
    }

    for (rel, host_path) in &overlay_files {
        let guest_path = format!("/{sys_prefix}{rel}");
        let perm = if is_exec_android_path(rel) {
            0o755
        } else {
            0o644
        };
        let fsize = fs::metadata(host_path)?.len();
        builder.add_entry(
            &guest_path,
            S_IFREG | perm,
            0,
            0,
            fsize,
            PendingPayload::HostFile(host_path.clone()),
        );
    }

    let egl_bytes = egl_cfg.as_bytes().to_vec();
    builder.add_entry(
        &guest_egl_cfg,
        S_IFREG | 0o644,
        0,
        0,
        egl_bytes.len() as u64,
        PendingPayload::Bytes(egl_bytes),
    );

    let prop_bytes = patched_build_prop.as_bytes().to_vec();
    builder.add_entry(
        &guest_build_prop,
        S_IFREG | 0o644,
        0,
        0,
        prop_bytes.len() as u64,
        PendingPayload::Bytes(prop_bytes),
    );

    builder.write_to(out_ext4, min_size, false, Some(&fs_view))
}

fn collect_ext4_tree(
    fs_view: &Ext4,
    dir_path: &str,
    sys_prefix: &str,
    skip_paths: &HashSet<String>,
    builder: &mut Ext4ImageBuilder,
) -> Result<(), FirmwareError> {
    let entries = fs_view.read_dir(dir_path).map_err(|e| {
        FirmwareError::Transplant(format!("failed to read ext4 dir '{dir_path}': {e}"))
    })?;

    for entry_res in entries {
        let entry = entry_res.map_err(|e| {
            FirmwareError::Transplant(format!("failed to iterate ext4 dir '{dir_path}': {e}"))
        })?;
        let name = match entry.file_name().as_str() {
            Ok(s) => s.to_string(),
            Err(_) => continue,
        };
        if name == "." || name == ".." {
            continue;
        }
        if dir_path == "/" && name == "lost+found" {
            continue;
        }

        let guest_path = if dir_path == "/" {
            format!("/{name}")
        } else {
            format!("{dir_path}/{name}")
        };

        let meta = match fs_view.symlink_metadata(guest_path.as_str()) {
            Ok(m) => m,
            Err(_) => continue,
        };
        let ftype = meta.file_type();
        let rel_no_slash = guest_path.trim_start_matches('/');
        let rel_under_sys = if sys_prefix.is_empty() {
            rel_no_slash
        } else {
            rel_no_slash
                .strip_prefix(sys_prefix)
                .unwrap_or(rel_no_slash)
        };

        if !ftype.is_dir()
            && (skip_paths.contains(&guest_path) || is_conflicting_vendor_hal(rel_under_sys))
        {
            continue;
        }

        let perm = meta.mode();
        let uid = meta.uid();
        let gid = meta.gid();

        match ftype {
            ViewFileType::Directory => {
                builder.ensure_dir(&guest_path, perm, uid, gid);
                collect_ext4_tree(fs_view, &guest_path, sys_prefix, skip_paths, builder)?;
            }
            ViewFileType::Regular => {
                builder.add_entry(
                    &guest_path,
                    S_IFREG | perm,
                    uid,
                    gid,
                    meta.len(),
                    PendingPayload::Ext4File(guest_path.clone()),
                );
            }
            ViewFileType::Symlink => {
                let target = fs_view.read_link(guest_path.as_str()).map_err(|e| {
                    FirmwareError::Transplant(format!(
                        "failed to read ext4 symlink '{guest_path}': {e}"
                    ))
                })?;
                let target_str = String::from_utf8_lossy(target.as_ref()).into_owned();
                let tlen = target_str.len() as u64;
                builder.add_entry(
                    &guest_path,
                    S_IFLNK | 0o777,
                    uid,
                    gid,
                    tlen,
                    PendingPayload::Symlink(target_str),
                );
            }
            _ => {
                // Skip special device/FIFO/socket nodes (not used in Android /system).
            }
        }
    }

    Ok(())
}

/// Collects all regular files beneath `dir`, returning `(normalized_rel_path, full_path)`.
fn collect_host_files(
    root: &Path,
    dir: &Path,
    out: &mut Vec<(String, PathBuf)>,
) -> Result<(), FirmwareError> {
    if !dir.is_dir() {
        return Ok(());
    }
    for entry_res in fs::read_dir(dir)? {
        let entry = entry_res?;
        let path = entry.path();
        let meta = fs::symlink_metadata(&path)?;
        let ftype = meta.file_type();
        if ftype.is_dir() {
            collect_host_files(root, &path, out)?;
        } else if ftype.is_file() {
            let rel = path
                .strip_prefix(root)
                .unwrap_or(&path)
                .to_string_lossy()
                .replace('\\', "/");
            let rel = normalize_rel_path(&rel);
            if !rel.is_empty() && !rel.starts_with('.') {
                out.push((rel, path));
            }
        }
    }
    Ok(())
}

/// Returns `true` if a relative path inside `/system` should be packed with
/// executable permissions (`0o755`).
fn is_exec_android_path(rel_no_slash: &str) -> bool {
    let norm = normalize_rel_path(rel_no_slash);
    norm.starts_with("bin/")
        || norm.starts_with("xbin/")
        || (norm.starts_with("etc/init") && norm.ends_with(".sh"))
}

/// Packs a host directory plus an explicit in-memory `symlink_map` into a
/// Linux 3.10-compatible ext4 image in 100% pure Rust (replaces `mke2fs -d`).
///
/// Using `symlink_map` allows Gingerbread RFS symlinks to be packed directly
/// into ext4 symlink inodes without creating OS symlinks on the host (fixing
/// unprivileged Windows NTFS builds).
pub fn pack_host_dir_to_ext4(
    src_dir: &Path,
    out_ext4: &Path,
    size_mb: u32,
    symlink_map: &HashMap<PathBuf, String>,
) -> Result<(), FirmwareError> {
    let size_bytes = u64::from(size_mb)
        .checked_mul(1024 * 1024)
        .ok_or_else(|| FirmwareError::Transplant("ext4 image size overflow".to_string()))?;

    let mut norm_symlinks: HashMap<String, String> = HashMap::with_capacity(symlink_map.len());
    for (k, v) in symlink_map {
        let key = normalize_rel_path(&k.to_string_lossy());
        if !key.is_empty() {
            norm_symlinks.insert(key, v.clone());
        }
    }

    let mut builder = Ext4ImageBuilder::new();
    let mut written_symlinks: HashSet<String> = HashSet::new();
    collect_host_tree(
        src_dir,
        src_dir,
        &norm_symlinks,
        &mut written_symlinks,
        &mut builder,
    )?;

    let mut remaining: Vec<(&String, &String)> = norm_symlinks
        .iter()
        .filter(|(k, _)| !written_symlinks.contains(*k))
        .collect();
    remaining.sort_by_key(|(k, _)| *k);
    for (rel, target) in remaining {
        let guest_path = format!("/{rel}");
        builder.add_entry(
            &guest_path,
            S_IFLNK | 0o777,
            0,
            0,
            target.len() as u64,
            PendingPayload::Symlink(target.clone()),
        );
    }

    builder.write_to(out_ext4, size_bytes, true, None)
}

fn collect_host_tree(
    root: &Path,
    dir: &Path,
    norm_symlinks: &HashMap<String, String>,
    written_symlinks: &mut HashSet<String>,
    builder: &mut Ext4ImageBuilder,
) -> Result<(), FirmwareError> {
    let mut entries: Vec<_> = fs::read_dir(dir)?.collect::<Result<Vec<_>, _>>()?;
    entries.sort_by_key(|e| e.file_name());

    for entry in entries {
        let path = entry.path();
        let meta = fs::symlink_metadata(&path)?;
        let ftype = meta.file_type();
        let rel = normalize_rel_path(&path.strip_prefix(root).unwrap_or(&path).to_string_lossy());
        if rel.is_empty() || rel == "lost+found" {
            continue;
        }
        let guest_path = format!("/{rel}");

        if let Some(target) = norm_symlinks.get(&rel) {
            builder.add_entry(
                &guest_path,
                S_IFLNK | 0o777,
                0,
                0,
                target.len() as u64,
                PendingPayload::Symlink(target.clone()),
            );
            written_symlinks.insert(rel);
            continue;
        }

        if ftype.is_symlink() {
            let target = fs::read_link(&path)?;
            let target_str = target.to_string_lossy().replace('\\', "/");
            let tlen = target_str.len() as u64;
            builder.add_entry(
                &guest_path,
                S_IFLNK | 0o777,
                0,
                0,
                tlen,
                PendingPayload::Symlink(target_str),
            );
            written_symlinks.insert(rel);
        } else if ftype.is_dir() {
            builder.ensure_dir(&guest_path, 0o755, 0, 0);
            collect_host_tree(root, &path, norm_symlinks, written_symlinks, builder)?;
        } else if ftype.is_file() {
            let perm = if is_exec_android_path(&rel) {
                0o755
            } else {
                0o644
            };
            builder.add_entry(
                &guest_path,
                S_IFREG | perm,
                0,
                0,
                meta.len(),
                PendingPayload::HostFile(path),
            );
        }
    }

    Ok(())
}

// ---------------------------------------------------------------------------
// Pure-Rust FAT12/16/32 & Samsung RFS reader
// ---------------------------------------------------------------------------

/// Wrapper making a read-only [`Seek`] + [`Read`] stream satisfy
/// `fatfs`'s `Read + Write + Seek` bound without ever needing write access.
struct ReadOnlySeekStream<S> {
    inner: S,
    base_offset: u64,
    pos: u64,
}

impl<S: Read + Seek> ReadOnlySeekStream<S> {
    fn new(mut inner: S, base_offset: u64) -> io::Result<Self> {
        inner.seek(SeekFrom::Start(base_offset))?;
        Ok(Self {
            inner,
            base_offset,
            pos: 0,
        })
    }
}

impl<S: Read> Read for ReadOnlySeekStream<S> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        let n = self.inner.read(buf)?;
        self.pos += n as u64;
        Ok(n)
    }
}

impl<S> Write for ReadOnlySeekStream<S> {
    fn write(&mut self, _buf: &[u8]) -> io::Result<usize> {
        Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            "read-only FAT/RFS stream",
        ))
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

impl<S: Seek> Seek for ReadOnlySeekStream<S> {
    fn seek(&mut self, pos: SeekFrom) -> io::Result<u64> {
        let target = match pos {
            SeekFrom::Start(n) => self
                .base_offset
                .checked_add(n)
                .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "seek overflow"))?,
            SeekFrom::Current(delta) => {
                let cur = self.base_offset.saturating_add(self.pos) as i128;
                let next = cur + delta as i128;
                if next < self.base_offset as i128 {
                    return Err(io::Error::new(
                        io::ErrorKind::InvalidInput,
                        "seek before partition start",
                    ));
                }
                next as u64
            }
            SeekFrom::End(delta) => {
                let abs = self.inner.seek(SeekFrom::End(delta))?;
                if abs < self.base_offset {
                    return Err(io::Error::new(
                        io::ErrorKind::InvalidInput,
                        "seek before partition start",
                    ));
                }
                self.pos = abs - self.base_offset;
                return Ok(self.pos);
            }
        };
        let abs = self.inner.seek(SeekFrom::Start(target))?;
        self.pos = abs - self.base_offset;
        Ok(self.pos)
    }
}

fn detect_mbr_first_partition_offset(file: &mut File) -> io::Result<Option<u64>> {
    let mut sector = [0u8; 512];
    file.seek(SeekFrom::Start(0))?;
    if file.read(&mut sector)? < 512 {
        return Ok(None);
    }
    if sector[510] != 0x55 || sector[511] != 0xAA {
        return Ok(None);
    }
    let part_type = sector[446 + 4];
    let lba_start = u32::from_le_bytes([
        sector[446 + 8],
        sector[446 + 9],
        sector[446 + 10],
        sector[446 + 11],
    ]);
    if part_type != 0 && lba_start > 0 {
        Ok(Some(u64::from(lba_start) * 512))
    } else {
        Ok(None)
    }
}

/// Unpacks a FAT12/16/32 or Samsung RFS image into `out_dir` in 100% pure Rust
/// (replaces `mdir` / `mcopy`).
///
/// Samsung RFS symlink stubs (`99 86 a7 df` magic) are decoded inline and
/// returned in the returned `symlink_map` (relative path -> target) **without**
/// writing stub files or creating OS symlinks on disk.
pub fn unpack_fat_rfs_image(
    img_path: &Path,
    out_dir: &Path,
) -> Result<HashMap<PathBuf, String>, FirmwareError> {
    fs::create_dir_all(out_dir)?;

    let open_fat = |base_offset: u64| -> Result<
        FatFileSystem<ReadOnlySeekStream<BufReader<File>>>,
        io::Error,
    > {
        let file = File::open(img_path)?;
        let reader = BufReader::with_capacity(64 * 1024, file);
        let stream = ReadOnlySeekStream::new(reader, base_offset)?;
        FatFileSystem::new(stream, FatFsOptions::new())
    };

    let fs = match open_fat(0) {
        Ok(fs) => fs,
        Err(first_err) => {
            let mut probe = File::open(img_path)?;
            if let Some(part_off) = detect_mbr_first_partition_offset(&mut probe)? {
                open_fat(part_off).map_err(|e| {
                    FirmwareError::Transplant(format!(
                        "failed to open FAT/RFS image '{}' (offset {part_off}): {e}",
                        img_path.display()
                    ))
                })?
            } else {
                return Err(FirmwareError::Transplant(format!(
                    "failed to open FAT/RFS image '{}': {first_err}",
                    img_path.display()
                )));
            }
        }
    };

    let mut symlink_map = HashMap::new();
    let root = fs.root_dir();
    unpack_fat_dir(root, Path::new(""), out_dir, &mut symlink_map)?;
    Ok(symlink_map)
}

fn unpack_fat_dir<T: Read + Write + Seek>(
    dir: fatfs::Dir<'_, T>,
    rel_prefix: &Path,
    out_root: &Path,
    symlink_map: &mut HashMap<PathBuf, String>,
) -> Result<(), FirmwareError> {
    for entry_res in dir.iter() {
        let entry = entry_res.map_err(|e| {
            FirmwareError::Transplant(format!("failed to read FAT/RFS directory entry: {e}"))
        })?;
        let name = entry.file_name();
        if name == "." || name == ".." || name.is_empty() {
            continue;
        }
        let rel_path = rel_prefix.join(&name);
        let dst_path = out_root.join(&rel_path);

        if entry.is_dir() {
            fs::create_dir_all(&dst_path)?;
            unpack_fat_dir(entry.to_dir(), &rel_path, out_root, symlink_map)?;
        } else if entry.is_file() {
            let file_len = entry.len();
            let mut src = entry.to_file();

            if (10..=RFS_MAX_LEN).contains(&file_len) {
                let mut buf = Vec::with_capacity(file_len as usize);
                src.read_to_end(&mut buf)?;
                if let Some(target) = decode_rfs_symlink(&buf) {
                    symlink_map.insert(rel_path, target);
                    continue;
                }
                if let Some(parent) = dst_path.parent() {
                    fs::create_dir_all(parent)?;
                }
                fs::write(&dst_path, &buf)?;
            } else {
                if let Some(parent) = dst_path.parent() {
                    fs::create_dir_all(parent)?;
                }
                let mut out_file = File::create(&dst_path)?;
                io::copy(&mut src, &mut out_file)?;
            }
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn conflicting_vendor_hal_pattern_matching() {
        assert!(is_conflicting_vendor_hal("lib/egl/libEGL_mali.so"));
        assert!(is_conflicting_vendor_hal("lib/egl/libGLESv1_CM_mali.so"));
        assert!(is_conflicting_vendor_hal("lib/egl/libGLESv2_mali.so"));
        assert!(is_conflicting_vendor_hal("lib/egl/libEGL_adreno200.so"));
        assert!(is_conflicting_vendor_hal("lib/egl/libGLESv2_adreno.so"));
        assert!(is_conflicting_vendor_hal(
            "lib/egl/libGLESv2S3D_adreno200.so"
        ));
        assert!(is_conflicting_vendor_hal(
            "lib/egl/libEGL_POWERVR_SGX540_120.so"
        ));
        assert!(is_conflicting_vendor_hal("lib/egl/egl.cfg"));

        assert!(!is_conflicting_vendor_hal("lib/egl/libEGL_emulation.so"));
        assert!(!is_conflicting_vendor_hal(
            "lib/egl/libGLESv1_CM_emulation.so"
        ));
        assert!(!is_conflicting_vendor_hal("lib/egl/libGLESv2_emulation.so"));
        assert!(!is_conflicting_vendor_hal("lib/egl/libGLES_android.so"));

        assert!(is_conflicting_vendor_hal("lib/hw/gralloc.msm7627a.so"));
        assert!(is_conflicting_vendor_hal("lib/hw/hwcomposer.msm7627a.so"));
        assert!(is_conflicting_vendor_hal("lib/hw/gralloc.exynos4.so"));
        assert!(is_conflicting_vendor_hal("lib/hw/gralloc.sc8830.so"));
        assert!(is_conflicting_vendor_hal("lib/hw/hwcomposer.smdk4x12.so"));

        assert!(!is_conflicting_vendor_hal("lib/hw/gralloc.goldfish.so"));
        assert!(!is_conflicting_vendor_hal("lib/hw/gralloc.ranchu.so"));
        assert!(!is_conflicting_vendor_hal("lib/hw/gralloc.default.so"));
        assert!(!is_conflicting_vendor_hal("lib/hw/hwcomposer.ranchu.so"));
        assert!(!is_conflicting_vendor_hal("lib/hw/hwcomposer.goldfish.so"));
        assert!(!is_conflicting_vendor_hal("lib/hw/hwcomposer.default.so"));

        assert!(!is_conflicting_vendor_hal(
            "lib/hw/audio.primary.default.so"
        ));
        assert!(!is_conflicting_vendor_hal("lib/libreference-ril.so"));
    }

    #[test]
    fn sparse_super_group_detection() {
        for g in [0, 1, 3, 5, 7, 9, 25, 27, 49, 81] {
            assert!(is_sparse_super_group(g), "expected sparse SB in group {g}");
        }
        for g in [2, 4, 6, 8, 10, 11, 15, 21] {
            assert!(
                !is_sparse_super_group(g),
                "unexpected sparse SB in group {g}"
            );
        }
    }

    #[test]
    fn empty_ext4_image_readable_by_ext4_view_and_exact_size() {
        let dir = std::env::temp_dir().join(format!("wizard-purefs-empty-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        let img = dir.join("cache.img");

        create_empty_ext4_image(&img, 64).unwrap();
        assert_eq!(fs::metadata(&img).unwrap().len(), 64 * 1024 * 1024);

        let fs_view = Ext4::load_from_path(&img).expect("ext4-view should load empty ext4 image");
        assert!(fs_view.exists("/lost+found").unwrap());

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn pack_dir_and_symlink_map_roundtrip_including_long_symlink() {
        let dir = std::env::temp_dir().join(format!("wizard-purefs-pack-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        let src = dir.join("src");
        fs::create_dir_all(src.join("bin")).unwrap();
        fs::write(src.join("bin/hello"), b"HELLO_BIN").unwrap();
        fs::write(src.join("bin/empty"), b"").unwrap();
        fs::write(src.join("build.prop"), b"ro.product.model=GT-TEST\n").unwrap();

        let long_target = format!("/system/lib/{}.so", "a".repeat(80));
        let mut symlinks = HashMap::new();
        symlinks.insert(PathBuf::from("bin/hi"), "hello".to_string());
        symlinks.insert(PathBuf::from("bin/longlink"), long_target.clone());

        let img = dir.join("sys.img");
        pack_host_dir_to_ext4(&src, &img, 16, &symlinks).unwrap();

        assert_eq!(read_ext4_file(&img, "bin/hello").unwrap(), b"HELLO_BIN");
        assert_eq!(read_ext4_file(&img, "bin/empty").unwrap(), b"");
        assert_eq!(
            read_ext4_file(&img, "build.prop").unwrap(),
            b"ro.product.model=GT-TEST\n"
        );
        let fs_view = Ext4::load_from_path(&img).unwrap();
        assert_eq!(fs_view.read_link("/bin/hi").unwrap().as_ref(), b"hello");
        assert_eq!(
            fs_view.read_link("/bin/longlink").unwrap().as_ref(),
            long_target.as_bytes()
        );
        assert_eq!(fs_view.metadata("/bin/hello").unwrap().mode(), 0o755);
        assert_eq!(fs_view.metadata("/build.prop").unwrap().mode(), 0o644);

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn packed_ext4_superblock_free_counts_match_group_bitmaps() {
        let dir = std::env::temp_dir().join(format!("wizard-purefs-counts-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        let src = dir.join("src");
        fs::create_dir_all(src.join("bin")).unwrap();
        fs::create_dir_all(src.join("lib/egl")).unwrap();
        fs::write(src.join("bin/app"), vec![0xABu8; 9000]).unwrap();
        fs::write(src.join("lib/egl/egl.cfg"), b"0 0 android\n").unwrap();
        let mut symlinks = HashMap::new();
        symlinks.insert(PathBuf::from("bin/applink"), "app".to_string());

        let img = dir.join("counts.img");
        pack_host_dir_to_ext4(&src, &img, 16, &symlinks).unwrap();

        let mut f = File::open(&img).unwrap();
        let mut sb = [0u8; EXT4_SUPERBLOCK_SIZE];
        f.seek(SeekFrom::Start(EXT4_SUPERBLOCK_OFFSET)).unwrap();
        f.read_exact(&mut sb).unwrap();
        let rd32 = |off: usize| u32::from_le_bytes(sb[off..off + 4].try_into().unwrap());
        let rd16 = |off: usize| u16::from_le_bytes(sb[off..off + 2].try_into().unwrap());

        assert_eq!(rd16(0x38), EXT4_SUPER_MAGIC);
        let total_inodes = rd32(0x00);
        let total_blocks = rd32(0x04);
        let sb_free_blocks = rd32(0x0C);
        let sb_free_inodes = rd32(0x10);
        let block_size = 1024usize << rd32(0x18);
        let blocks_per_group = rd32(0x20);
        let inodes_per_group = rd32(0x28);
        assert_eq!(block_size, EXT4_BLOCK_SIZE as usize);
        let num_groups = total_blocks.div_ceil(blocks_per_group);
        assert!(num_groups >= 1);

        let mut gdt = vec![0u8; num_groups as usize * EXT4_GD_SIZE];
        f.seek(SeekFrom::Start(u64::from(EXT4_BLOCK_SIZE))).unwrap();
        f.read_exact(&mut gdt).unwrap();

        let mut sum_free_blocks = 0u32;
        let mut sum_free_inodes = 0u32;
        for g in 0..num_groups as usize {
            let gd = &gdt[g * EXT4_GD_SIZE..(g + 1) * EXT4_GD_SIZE];
            let rd_gd32 = |off: usize| u32::from_le_bytes(gd[off..off + 4].try_into().unwrap());
            let rd_gd16 = |off: usize| u16::from_le_bytes(gd[off..off + 2].try_into().unwrap());
            let bb = rd_gd32(0x00);
            let ib = rd_gd32(0x04);
            let gd_free_blocks = u32::from(rd_gd16(0x0C));
            let gd_free_inodes = u32::from(rd_gd16(0x0E));

            let group_start = g as u32 * blocks_per_group;
            let blocks_in_group = (total_blocks - group_start).min(blocks_per_group);

            let mut block_bm = vec![0u8; block_size];
            f.seek(SeekFrom::Start(u64::from(bb) * block_size as u64))
                .unwrap();
            f.read_exact(&mut block_bm).unwrap();
            let used_blocks: u32 = (0..blocks_in_group)
                .filter(|&b| (block_bm[(b / 8) as usize] & (1u8 << (b % 8))) != 0)
                .count() as u32;
            assert_eq!(
                blocks_in_group - used_blocks,
                gd_free_blocks,
                "block free count mismatch in group {g}"
            );

            let mut inode_bm = vec![0u8; block_size];
            f.seek(SeekFrom::Start(u64::from(ib) * block_size as u64))
                .unwrap();
            f.read_exact(&mut inode_bm).unwrap();
            let used_inodes: u32 = (0..inodes_per_group)
                .filter(|&i| (inode_bm[(i / 8) as usize] & (1u8 << (i % 8))) != 0)
                .count() as u32;
            assert_eq!(
                inodes_per_group - used_inodes,
                gd_free_inodes,
                "inode free count mismatch in group {g}"
            );

            sum_free_blocks += gd_free_blocks;
            sum_free_inodes += gd_free_inodes;
        }

        assert_eq!(sum_free_blocks, sb_free_blocks);
        assert_eq!(sum_free_inodes, sb_free_inodes);
        assert_eq!(total_inodes, num_groups * inodes_per_group);
        assert!(total_inodes - sb_free_inodes >= 11);

        let _ = fs::remove_dir_all(&dir);
    }
}
