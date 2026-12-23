//! Live ARM64 Linux `/proc` telemetry and `/dev/vda` `WIZARDFW` metadata disk parser.

use std::fs::{self, File};
use std::io::Read;

const WIZARDFW_MAGIC: &[u8; 16] = b"WIZARDFW\0\0\0\0\0\0\0\0";
const MAX_JSON_BYTES: usize = 4 * 1024 * 1024;

/// Parsed Samsung firmware metadata read straight from `/dev/vda`.
#[derive(Debug, Clone)]
pub struct FirmwareDiskInfo {
    pub vda_present: bool,
    pub vda_size_bytes: u64,
    pub valid_header: bool,
    pub model: String,
    pub model_code: String,
    pub model_name: String,
    pub file_name: String,
    pub format: String,
    pub odin_slot: String,
    pub architecture: String,
    pub build_id: String,
    pub md5_status: String,
    pub pda: String,
    pub csc: String,
    pub partitions: Vec<String>,
    pub raw_lines: Vec<String>,
}

impl FirmwareDiskInfo {
    pub fn load() -> Self {
        Self::load_from_path("/dev/vda")
    }

    pub fn load_from_path(path: &str) -> Self {
        let vda_present = fs::metadata(path).is_ok();
        let vda_size_bytes = if path == "/dev/vda" {
            fs::read_to_string("/sys/class/block/vda/size")
                .ok()
                .and_then(|s| s.trim().parse::<u64>().ok())
                .map(|sectors| sectors.saturating_mul(512))
                .unwrap_or(0)
        } else {
            fs::metadata(path).map(|m| m.len()).unwrap_or(0)
        };

        let mut info = Self::empty(vda_present, vda_size_bytes);
        if !vda_present {
            info.raw_lines
                .push("No /dev/vda block device detected".to_string());
            return info;
        }

        let Ok(mut file) = File::open(path) else {
            info.raw_lines.push("Failed to open /dev/vda".to_string());
            return info;
        };

        let mut buf = vec![0u8; 64 * 1024];
        let mut total = 0usize;
        while total < buf.len() {
            match file.read(&mut buf[total..]) {
                Ok(0) => break,
                Ok(n) => total += n,
                Err(_) => break,
            }
        }
        buf.truncate(total);

        if buf.len() >= 20 && &buf[..16] == WIZARDFW_MAGIC {
            let json_len = u32::from_le_bytes([buf[16], buf[17], buf[18], buf[19]]) as usize;
            if json_len > 0 && json_len <= MAX_JSON_BYTES {
                let needed = 20usize.saturating_add(json_len);
                if buf.len() < needed && total == 64 * 1024 {
                    buf.resize(needed, 0);
                    let mut pos = total;
                    while pos < needed {
                        match file.read(&mut buf[pos..needed]) {
                            Ok(0) => break,
                            Ok(n) => pos += n,
                            Err(_) => break,
                        }
                    }
                    buf.truncate(pos);
                }
            }
        }

        info.populate_from_bytes(&buf);
        info
    }

    fn empty(vda_present: bool, vda_size_bytes: u64) -> Self {
        Self {
            vda_present,
            vda_size_bytes,
            valid_header: false,
            model: "GT-I9301I".to_string(),
            model_code: "GT-I9301I".to_string(),
            model_name: String::new(),
            file_name: "None attached".to_string(),
            format: "VirtIO Block".to_string(),
            odin_slot: "N/A".to_string(),
            architecture: "ARM64".to_string(),
            build_id: String::new(),
            md5_status: "N/A".to_string(),
            pda: "ARM64-LINUX".to_string(),
            csc: "QEMU".to_string(),
            partitions: Vec::new(),
            raw_lines: Vec::new(),
        }
    }

    pub fn populate_from_bytes(&mut self, buf: &[u8]) {
        if buf.len() < 16 || &buf[..16] != WIZARDFW_MAGIC {
            if buf.len() < 8 || &buf[..8] != b"WIZARDFW" {
                self.raw_lines
                    .push(format!("/dev/vda present ({} bytes)", self.vda_size_bytes));
                self.raw_lines
                    .push("Magic mismatch (expected WIZARDFW)".to_string());
                return;
            }
        }

        self.valid_header = true;
        let payload = extract_payload(&buf[16..]);
        let text = String::from_utf8_lossy(payload);
        let trimmed = text.trim_matches(|c: char| c == '\0' || c.is_whitespace());

        if trimmed.starts_with('{') {
            parse_json_metadata(trimmed, self);
        } else {
            parse_kv_metadata(trimmed, self);
        }

        if self.raw_lines.is_empty() && !trimmed.is_empty() {
            for line in trimmed.lines().take(16) {
                let clean = line.trim();
                if !clean.is_empty() {
                    self.raw_lines.push(clean.to_string());
                }
            }
        }
    }

    pub fn summary_line(&self) -> String {
        if self.valid_header {
            format!(
                "vda WIZARDFW OK model={} slot={} md5={} parts={}",
                self.model_code,
                self.odin_slot,
                self.md5_status,
                self.partitions.len()
            )
        } else if self.vda_present {
            format!(
                "vda raw ({} KB, no WIZARDFW header)",
                self.vda_size_bytes / 1024
            )
        } else {
            "vda not attached".to_string()
        }
    }
}

/// Extracts payload bytes following the 16-byte `WIZARDFW\0...` magic.
///
/// Matches `wizard_fw::build_virtio_metadata_disk` first:
/// `[json_len: u32 LE][UTF-8 JSON bytes...]`.
/// Also keeps fallback support for `[version: u32 LE][length: u32 LE][utf8 bytes]`
/// and raw null-terminated UTF-8 text.
fn extract_payload(after_magic: &[u8]) -> &[u8] {
    if after_magic.len() >= 5 {
        let len0 = u32::from_le_bytes([
            after_magic[0],
            after_magic[1],
            after_magic[2],
            after_magic[3],
        ]) as usize;
        if len0 > 0
            && len0 <= after_magic.len() - 4
            && after_magic[4] == b'{'
        {
            return &after_magic[4..4 + len0];
        }
    }
    if after_magic.len() >= 9 {
        let len4 = u32::from_le_bytes([
            after_magic[4],
            after_magic[5],
            after_magic[6],
            after_magic[7],
        ]) as usize;
        if len4 > 0
            && len4 <= after_magic.len() - 8
            && after_magic[8] == b'{'
        {
            return &after_magic[8..8 + len4];
        }
    }
    let end = after_magic
        .iter()
        .position(|&b| b == 0)
        .unwrap_or(after_magic.len());
    &after_magic[..end]
}

fn format_human_bytes(bytes: u64) -> String {
    if bytes >= 1024 * 1024 * 1024 {
        format!("{:.1} GB", bytes as f64 / (1024.0 * 1024.0 * 1024.0))
    } else if bytes >= 1024 * 1024 {
        format!("{:.1} MB", bytes as f64 / (1024.0 * 1024.0))
    } else if bytes >= 1024 {
        format!("{} KB", (bytes + 512) / 1024)
    } else {
        format!("{bytes} B")
    }
}

fn format_fw_format(raw: &str) -> String {
    match raw {
        "TarMd5" => "TAR.MD5".to_string(),
        "Tar" => "TAR".to_string(),
        "Zip" => "ZIP".to_string(),
        other => other.to_string(),
    }
}

fn parse_kv_metadata(text: &str, info: &mut FirmwareDiskInfo) {
    let mut in_partitions = false;
    for raw in text.lines() {
        let line = raw.trim();
        if line.is_empty() {
            continue;
        }
        info.raw_lines.push(line.to_string());
        if let Some((k, v)) = line.split_once('=').or_else(|| line.split_once(':')) {
            let key = k.trim().to_ascii_lowercase();
            let val = v.trim();
            in_partitions = false;
            match key.as_str() {
                "model" | "model_code" | "product" => {
                    if !val.is_empty() {
                        info.model = val.to_string();
                        info.model_code = val.to_string();
                    }
                }
                "model_name" | "product_name" => {
                    if !val.is_empty() {
                        info.model_name = val.to_string();
                    }
                }
                "file" | "file_name" | "filename" | "name" => {
                    if !val.is_empty() {
                        info.file_name = val.to_string();
                    }
                }
                "format" | "type" => {
                    if !val.is_empty() {
                        info.format = format_fw_format(val);
                    }
                }
                "odin_slot" | "slot" => {
                    if !val.is_empty() {
                        info.odin_slot = val.to_string();
                    }
                }
                "architecture" | "arch" => {
                    if !val.is_empty() {
                        info.architecture = val.to_string();
                    }
                }
                "build_id" => {
                    if !val.is_empty() {
                        info.build_id = val.to_string();
                        info.pda = val.to_string();
                    }
                }
                "md5" | "md5_status" | "checksum" => {
                    if !val.is_empty() {
                        info.md5_status = val.to_string();
                    }
                }
                "pda" | "ap" => {
                    if !val.is_empty() {
                        info.pda = val.to_string();
                    }
                }
                "csc" => {
                    if !val.is_empty() {
                        info.csc = val.to_string();
                    }
                }
                "partition" | "part" => {
                    if !val.is_empty() {
                        info.partitions.push(val.to_string());
                    }
                }
                "partitions" => {
                    if val.is_empty() {
                        in_partitions = true;
                    } else {
                        for p in val.split(',') {
                            let pt = p.trim();
                            if !pt.is_empty() {
                                info.partitions.push(pt.to_string());
                            }
                        }
                    }
                }
                _ => {}
            }
        } else if in_partitions || line.starts_with('-') {
            let pt = line.trim_start_matches('-').trim();
            if !pt.is_empty() {
                info.partitions.push(pt.to_string());
            }
        }
    }
}

fn parse_json_metadata(text: &str, info: &mut FirmwareDiskInfo) {
    let Some(root) = parse_json(text) else {
        info.raw_lines.push("Failed to parse WIZARDFW JSON".to_string());
        return;
    };

    if let Some(v) = root.get_str("file_name")
        .or_else(|| root.get_str("file"))
        .or_else(|| root.get_str("filename"))
        .or_else(|| root.get_str("name"))
    {
        info.file_name = v.to_string();
    }

    if let Some(v) = root.get_str("model_code")
        .or_else(|| root.get_str("model"))
        .or_else(|| root.get_str("product"))
    {
        info.model_code = v.to_string();
        info.model = v.to_string();
    }

    if let Some(v) = root.get_str("model_name")
        .or_else(|| root.get_str("product_name"))
    {
        info.model_name = v.to_string();
    }

    if let Some(v) = root.get_str("format") {
        info.format = format_fw_format(v);
    }

    if let Some(v) = root.get_str("odin_slot") {
        info.odin_slot = v.to_string();
    }

    if let Some(v) = root.get_str("architecture") {
        info.architecture = v.to_string();
    }

    if let Some(v) = root.get_str("build_id") {
        info.build_id = v.to_string();
        info.pda = v.to_string();
    } else if let Some(v) = root.get_str("pda") {
        info.pda = v.to_string();
    } else if info.odin_slot != "N/A" {
        info.pda = info.odin_slot.clone();
    }

    if let Some(v) = root.get_str("csc") {
        info.csc = v.to_string();
    } else {
        info.csc = "N/A".to_string();
    }

    if let Some(md5_val) = root.get("md5_status").or_else(|| root.get("md5")) {
        info.md5_status = format_md5_status(md5_val);
    }

    if let Some(JsonValue::Array(parts)) = root.get("partitions") {
        for part in parts {
            match part {
                JsonValue::String(s) => {
                    if !s.trim().is_empty() {
                        info.partitions.push(s.trim().to_string());
                    }
                }
                JsonValue::Object(_) => {
                    let name = part.get_str("name").unwrap_or("unknown");
                    let size = part
                        .get("size")
                        .and_then(|v| match v {
                            JsonValue::Number(n) => n.parse::<u64>().ok(),
                            JsonValue::String(s) => s.parse::<u64>().ok(),
                            _ => None,
                        });
                    let kind = part.get_str("kind").unwrap_or("");
                    let entry = match (size, kind.is_empty()) {
                        (Some(sz), false) => format!("{name} ({}, {kind})", format_human_bytes(sz)),
                        (Some(sz), true) => format!("{name} ({})", format_human_bytes(sz)),
                        (None, false) => format!("{name} ({kind})"),
                        (None, true) => name.to_string(),
                    };
                    info.partitions.push(entry);
                }
                _ => {}
            }
        }
    }
}

fn format_md5_status(val: &JsonValue) -> String {
    match val {
        JsonValue::String(s) => match s.as_str() {
            "NotPresent" => "NOT PRESENT".to_string(),
            other => other.to_string(),
        },
        JsonValue::Object(entries) => {
            if let Some((variant, inner)) = entries.first() {
                match variant.as_str() {
                    "Valid" => {
                        if let Some(exp) = inner.get_str("expected") {
                            let short: String = exp.chars().take(8).collect();
                            format!("VALID ({short}..)")
                        } else {
                            "VALID".to_string()
                        }
                    }
                    "Mismatch" => "MISMATCH".to_string(),
                    "Skipped" => "SKIPPED".to_string(),
                    other => other.to_string(),
                }
            } else {
                "N/A".to_string()
            }
        }
        _ => "N/A".to_string(),
    }
}

// --- Minimal zero-dependency JSON parser ---

#[derive(Debug, Clone)]
#[allow(dead_code)]
enum JsonValue {
    Null,
    Bool(bool),
    Number(String),
    String(String),
    Array(Vec<JsonValue>),
    Object(Vec<(String, JsonValue)>),
}

impl JsonValue {
    fn get(&self, key: &str) -> Option<&JsonValue> {
        match self {
            JsonValue::Object(entries) => entries.iter().find(|(k, _)| k == key).map(|(_, v)| v),
            _ => None,
        }
    }

    fn get_str(&self, key: &str) -> Option<&str> {
        match self.get(key) {
            Some(JsonValue::String(s)) => Some(s.as_str()),
            _ => None,
        }
    }
}

struct JsonParser<'a> {
    bytes: &'a [u8],
    pos: usize,
}

fn parse_json(input: &str) -> Option<JsonValue> {
    let mut p = JsonParser {
        bytes: input.as_bytes(),
        pos: 0,
    };
    let val = p.parse_value()?;
    Some(val)
}

impl<'a> JsonParser<'a> {
    fn skip_ws(&mut self) {
        while self.pos < self.bytes.len() {
            match self.bytes[self.pos] {
                b' ' | b'\t' | b'\r' | b'\n' => self.pos += 1,
                _ => break,
            }
        }
    }

    fn peek(&self) -> Option<u8> {
        self.bytes.get(self.pos).copied()
    }

    fn parse_value(&mut self) -> Option<JsonValue> {
        self.skip_ws();
        match self.peek()? {
            b'{' => self.parse_object(),
            b'[' => self.parse_array(),
            b'"' => self.parse_string().map(JsonValue::String),
            b't' => self.expect_bytes(b"true").map(|()| JsonValue::Bool(true)),
            b'f' => self.expect_bytes(b"false").map(|()| JsonValue::Bool(false)),
            b'n' => self.expect_bytes(b"null").map(|()| JsonValue::Null),
            b'-' | b'0'..=b'9' => self.parse_number().map(JsonValue::Number),
            _ => None,
        }
    }

    fn expect_bytes(&mut self, expected: &[u8]) -> Option<()> {
        if self.bytes.get(self.pos..self.pos + expected.len()) == Some(expected) {
            self.pos += expected.len();
            Some(())
        } else {
            None
        }
    }

    fn parse_object(&mut self) -> Option<JsonValue> {
        self.pos += 1; // '{'
        let mut entries = Vec::new();
        self.skip_ws();
        if self.peek() == Some(b'}') {
            self.pos += 1;
            return Some(JsonValue::Object(entries));
        }
        loop {
            self.skip_ws();
            let key = self.parse_string()?;
            self.skip_ws();
            if self.peek() != Some(b':') {
                return None;
            }
            self.pos += 1;
            let val = self.parse_value()?;
            entries.push((key, val));
            self.skip_ws();
            match self.peek()? {
                b',' => self.pos += 1,
                b'}' => {
                    self.pos += 1;
                    return Some(JsonValue::Object(entries));
                }
                _ => return None,
            }
        }
    }

    fn parse_array(&mut self) -> Option<JsonValue> {
        self.pos += 1; // '['
        let mut items = Vec::new();
        self.skip_ws();
        if self.peek() == Some(b']') {
            self.pos += 1;
            return Some(JsonValue::Array(items));
        }
        loop {
            let val = self.parse_value()?;
            items.push(val);
            self.skip_ws();
            match self.peek()? {
                b',' => self.pos += 1,
                b']' => {
                    self.pos += 1;
                    return Some(JsonValue::Array(items));
                }
                _ => return None,
            }
        }
    }

    fn parse_string(&mut self) -> Option<String> {
        if self.peek() != Some(b'"') {
            return None;
        }
        self.pos += 1;
        let mut out = String::new();
        while self.pos < self.bytes.len() {
            let b = self.bytes[self.pos];
            self.pos += 1;
            match b {
                b'"' => return Some(out),
                b'\\' => {
                    let esc = *self.bytes.get(self.pos)?;
                    self.pos += 1;
                    match esc {
                        b'"' => out.push('"'),
                        b'\\' => out.push('\\'),
                        b'/' => out.push('/'),
                        b'b' => out.push('\u{0008}'),
                        b'f' => out.push('\u{000C}'),
                        b'n' => out.push('\n'),
                        b'r' => out.push('\r'),
                        b't' => out.push('\t'),
                        b'u' => {
                            let hex = self.bytes.get(self.pos..self.pos + 4)?;
                            self.pos += 4;
                            let s = std::str::from_utf8(hex).ok()?;
                            let code = u16::from_str_radix(s, 16).ok()?;
                            if let Some(ch) = char::from_u32(code as u32) {
                                out.push(ch);
                            }
                        }
                        _ => return None,
                    }
                }
                byte => {
                    if byte < 0x80 {
                        out.push(byte as char);
                    } else {
                        // Collect full UTF-8 sequence starting at self.pos - 1.
                        let start = self.pos - 1;
                        let width = if byte & 0xE0 == 0xC0 {
                            2
                        } else if byte & 0xF0 == 0xE0 {
                            3
                        } else if byte & 0xF8 == 0xF0 {
                            4
                        } else {
                            return None;
                        };
                        let end = start + width;
                        let s = std::str::from_utf8(self.bytes.get(start..end)?).ok()?;
                        out.push_str(s);
                        self.pos = end;
                    }
                }
            }
        }
        None
    }

    fn parse_number(&mut self) -> Option<String> {
        let start = self.pos;
        if self.peek() == Some(b'-') {
            self.pos += 1;
        }
        while let Some(b) = self.peek() {
            if b.is_ascii_digit() || matches!(b, b'.' | b'e' | b'E' | b'+' | b'-') {
                self.pos += 1;
            } else {
                break;
            }
        }
        std::str::from_utf8(&self.bytes[start..self.pos])
            .ok()
            .map(str::to_string)
    }
}

/// Live Linux kernel telemetry sampled from `/proc`.
#[derive(Debug, Clone)]
pub struct KernelStats {
    pub version_short: String,
    pub version_full: String,
    pub cpu_arch: String,
    pub cpu_cores: usize,
    pub mem_total_kb: u64,
    pub mem_avail_kb: u64,
    pub uptime_secs: u64,
}

impl KernelStats {
    pub fn sample() -> Self {
        let version_full = fs::read_to_string("/proc/version")
            .map(|s| s.trim().to_string())
            .unwrap_or_else(|_| "Linux (unknown)".to_string());
        let version_short = version_full
            .split_whitespace()
            .take(3)
            .collect::<Vec<_>>()
            .join(" ");

        let cpuinfo = fs::read_to_string("/proc/cpuinfo").unwrap_or_default();
        let cpu_cores = cpuinfo
            .lines()
            .filter(|l| l.starts_with("processor"))
            .count()
            .max(1);
        let cpu_arch = cpuinfo
            .lines()
            .find_map(|l| {
                if l.starts_with("CPU architecture") {
                    l.split_once(':').map(|(_, v)| format!("ARMv{}", v.trim()))
                } else {
                    None
                }
            })
            .unwrap_or_else(|| "ARM64 (aarch64)".to_string());

        let meminfo = fs::read_to_string("/proc/meminfo").unwrap_or_default();
        let mem_total_kb = parse_mem_kb(&meminfo, "MemTotal:");
        let mem_avail_kb = parse_mem_kb(&meminfo, "MemAvailable:")
            .max(parse_mem_kb(&meminfo, "MemFree:"));

        let uptime_secs = fs::read_to_string("/proc/uptime")
            .ok()
            .and_then(|s| s.split_whitespace().next().map(str::to_string))
            .and_then(|s| s.split('.').next()?.parse::<u64>().ok())
            .unwrap_or(0);

        Self {
            version_short,
            version_full,
            cpu_arch,
            cpu_cores,
            mem_total_kb,
            mem_avail_kb,
            uptime_secs,
        }
    }

    pub fn uptime_clock(&self) -> String {
        let h = self.uptime_secs / 3600;
        let m = (self.uptime_secs % 3600) / 60;
        let s = self.uptime_secs % 60;
        if h > 0 {
            format!("{h:02}:{m:02}:{s:02}")
        } else {
            format!("{m:02}:{s:02}")
        }
    }

    pub fn mem_used_mb(&self) -> u64 {
        self.mem_total_kb.saturating_sub(self.mem_avail_kb) / 1024
    }

    pub fn mem_total_mb(&self) -> u64 {
        self.mem_total_kb / 1024
    }
}

fn parse_mem_kb(meminfo: &str, prefix: &str) -> u64 {
    meminfo
        .lines()
        .find(|l| l.starts_with(prefix))
        .and_then(|l| l.split_whitespace().nth(1))
        .and_then(|v| v.parse::<u64>().ok())
        .unwrap_or(0)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_exact_wizardfw_package_json_even_when_len_lo_byte_is_ascii() {
        let json = r#"{"path":"/mnt/Files/wizard/testdata/BL_I9301IXXUANF5.tar.md5","file_name":"BL_I9301IXXUANF5.tar.md5","file_size":8775774,"format":"TarMd5","archive_name":"BL_I9301IXXUANF5.tar.md5","model_code":"GT-I9301I","model_name":"Galaxy S3 Neo","csc":null,"odin_slot":"BL","architecture":"ARM32","build_id":"I9301IXXUANF5","md5_status":{"Valid":{"expected":"abcdef0123456789","actual":"abcdef0123456789"}},"partitions":[{"name":"sboot.bin","size":1234567,"kind":"Bootloader","boot_img":null,"sparse":null,"pit":null,"magic_hex":"00112233"},{"name":"tz.img","size":262144,"kind":"TrustZone","boot_img":null,"sparse":null,"pit":null,"magic_hex":"44556677"}],"total_unpacked_bytes":1496711}"#;
        // Pad json slightly so low byte of len can be checked as ASCII graphic too.
        let json_bytes = json.as_bytes();
        let len = json_bytes.len() as u32;
        let mut img = vec![0u8; 64 * 1024];
        img[..16].copy_from_slice(WIZARDFW_MAGIC);
        img[16..20].copy_from_slice(&len.to_le_bytes());
        img[20..20 + json_bytes.len()].copy_from_slice(json_bytes);

        let mut info = FirmwareDiskInfo::empty(true, img.len() as u64);
        info.populate_from_bytes(&img);

        assert!(info.valid_header);
        assert_eq!(info.file_name, "BL_I9301IXXUANF5.tar.md5");
        assert_eq!(info.model_code, "GT-I9301I");
        assert_eq!(info.model_name, "Galaxy S3 Neo");
        assert_eq!(info.format, "TAR.MD5");
        assert_eq!(info.odin_slot, "BL");
        assert_eq!(info.architecture, "ARM32");
        assert_eq!(info.build_id, "I9301IXXUANF5");
        assert_eq!(info.pda, "I9301IXXUANF5");
        assert_eq!(info.md5_status, "VALID (abcdef01..)");
        assert_eq!(info.partitions.len(), 2);
        assert_eq!(info.partitions[0], "sboot.bin (1.2 MB, Bootloader)");
        assert_eq!(info.partitions[1], "tz.img (256 KB, TrustZone)");
        assert!(info.summary_line().starts_with("vda WIZARDFW OK model=GT-I9301I"));
    }
}
