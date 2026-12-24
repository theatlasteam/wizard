use rune::{Color, El};
use rune_kit::{Badge, BadgeVariant, Kit};
use wizard_emu::LogLevel;
use wizard_fw::{Md5Status, PartitionKind};

/// Formats a byte count into a human-readable IEC label.
pub fn format_bytes(bytes: u64) -> String {
    const KIB: f64 = 1024.0;
    const MIB: f64 = KIB * 1024.0;
    const GIB: f64 = MIB * 1024.0;
    let b = bytes as f64;
    if bytes >= 1024 * 1024 * 1024 {
        format!("{:.2} GiB", b / GIB)
    } else if bytes >= 1024 * 1024 {
        format!("{:.1} MiB", b / MIB)
    } else if bytes >= 1024 {
        format!("{:.1} KiB", b / KIB)
    } else {
        format!("{bytes} B")
    }
}

/// Formats RAM megabytes using consistent IEC units (e.g. `290 MiB`, `1.0 GiB`, `1.5 GiB`, `2.0 GiB`).
pub fn format_ram(ram_mb: u32) -> String {
    if ram_mb >= 1024 {
        let gib = ram_mb as f32 / 1024.0;
        format!("{gib:.1} GiB")
    } else {
        format!("{ram_mb} MiB")
    }
}

/// Formats a 32-bit physical address as zero-padded hex (`0x00008000`).
pub fn format_hex_addr(addr: u32) -> String {
    format!("0x{addr:08X}")
}

/// Formats a magic byte hex string as uppercase space-grouped bytes, with an ASCII hint when printable.
/// Example: `"414e44524f494421"` -> `"41 4E 44 52 4F 49 44 21  \"ANDROID!\""`.
pub fn format_magic_bytes(hex: &str) -> String {
    let clean: String = hex.chars().filter(|c| c.is_ascii_hexdigit()).collect();
    if clean.len() < 2 {
        return hex.to_ascii_uppercase();
    }
    let mut bytes = Vec::with_capacity(clean.len() / 2);
    let mut chunks = Vec::with_capacity(clean.len() / 2);
    let raw = clean.as_bytes();
    for pair in raw.as_chunks::<2>().0 {
        if let Ok(s) = std::str::from_utf8(pair)
            && let Ok(b) = u8::from_str_radix(s, 16)
        {
            bytes.push(b);
            chunks.push(format!("{b:02X}"));
        }
    }
    if chunks.is_empty() {
        return hex.to_ascii_uppercase();
    }
    let grouped = chunks.join(" ");
    if bytes.len() >= 4 && bytes.iter().all(|b| (0x20..=0x7E).contains(b)) {
        let ascii: String = bytes.iter().map(|&b| b as char).collect();
        format!("{grouped}  \"{ascii}\"")
    } else {
        grouped
    }
}

/// Formats a compact uppercase space-grouped hex string without ASCII suffix (for dense table columns).
pub fn format_magic_hex_compact(hex: &str) -> String {
    let clean: String = hex.chars().filter(|c| c.is_ascii_hexdigit()).collect();
    if clean.len() < 2 {
        return hex.to_ascii_uppercase();
    }
    let mut chunks = Vec::with_capacity(clean.len() / 2);
    for pair in clean.as_bytes().as_chunks::<2>().0 {
        if let Ok(s) = std::str::from_utf8(pair) {
            chunks.push(s.to_ascii_uppercase());
        }
    }
    chunks.join(" ")
}

/// Translucent Samsung Blue pill colors matching dark `Success`/`Warning` outlined badges.
pub fn accent_badge_colors() -> (Color, Color, Color) {
    (
        Color::srgba_u8(0x1B, 0x74, 0xD8, 0x26),
        Color::srgb_u8(0x6E, 0xB8, 0xFF),
        Color::srgba_u8(0x38, 0x98, 0xF5, 0x5C),
    )
}

/// Builds a unified translucent Samsung Blue outlined monospace badge.
pub fn accent_badge(k: &Kit, label: impl Into<String>, mono: bool) -> El {
    let (fill, fg, border) = accent_badge_colors();
    let badge = Badge::new(label)
        .variant(BadgeVariant::Neutral)
        .colors(fill, fg, Some(border));
    if mono {
        badge.mono().build(k)
    } else {
        badge.build(k)
    }
}

/// Builds a partition role badge with translucent outlined styling across all roles.
pub fn partition_role_badge_el(k: &Kit, kind: PartitionKind) -> El {
    let (label, variant) = partition_role_badge(kind);
    if kind == PartitionKind::System {
        accent_badge(k, label, true)
    } else {
        Badge::new(label).variant(variant).mono().build(k)
    }
}

/// Returns a muted studio segment color for the firmware proportional layout map.
pub fn partition_segment_color(kind: PartitionKind, selected: bool) -> Color {
    if selected {
        return Color::srgb_u8(0x38, 0x98, 0xF5);
    }
    match kind {
        PartitionKind::Bootloader => Color::srgb_u8(0x5B, 0x67, 0x7A),
        PartitionKind::Kernel => Color::srgb_u8(0x3A, 0x8A, 0x54),
        PartitionKind::Recovery => Color::srgb_u8(0x9C, 0x72, 0x2E),
        PartitionKind::System => Color::srgb_u8(0x27, 0x4E, 0x7D),
        PartitionKind::Cache => Color::srgb_u8(0x4B, 0x6B, 0x7A),
        PartitionKind::Modem => Color::srgb_u8(0x6D, 0x56, 0x8C),
        PartitionKind::Pit => Color::srgb_u8(0x8C, 0x70, 0x35),
        PartitionKind::TrustZone => Color::srgb_u8(0x8F, 0x44, 0x4E),
        PartitionKind::Other => Color::srgb_u8(0x48, 0x50, 0x5E),
    }
}

/// Maps a partition role to a concise label and `rune_kit::BadgeVariant`.
pub fn partition_role_badge(kind: PartitionKind) -> (&'static str, BadgeVariant) {
    match kind {
        PartitionKind::Bootloader => ("BOOT", BadgeVariant::Neutral),
        PartitionKind::Kernel => ("KERNEL", BadgeVariant::Success),
        PartitionKind::Recovery => ("RECOVERY", BadgeVariant::Warning),
        PartitionKind::System => ("SYSTEM", BadgeVariant::Accent),
        PartitionKind::Cache => ("CACHE", BadgeVariant::Subtle),
        PartitionKind::Modem => ("MODEM", BadgeVariant::Subtle),
        PartitionKind::Pit => ("PIT", BadgeVariant::Warning),
        PartitionKind::TrustZone => ("TRUSTZONE", BadgeVariant::Danger),
        PartitionKind::Other => ("OTHER", BadgeVariant::Subtle),
    }
}

/// Maps a firmware MD5 status to a concise label and `rune_kit::BadgeVariant`.
pub fn md5_badge(status: &Md5Status) -> (&'static str, BadgeVariant) {
    match status {
        Md5Status::Valid { .. } => ("MD5 Verified", BadgeVariant::Success),
        Md5Status::Skipped { .. } => ("MD5 Skipped", BadgeVariant::Warning),
        Md5Status::Mismatch { .. } => ("MD5 Mismatch", BadgeVariant::Danger),
        Md5Status::NotPresent => ("No MD5", BadgeVariant::Neutral),
    }
}

/// Returns `(tag, ink_color)` for a serial console log severity level using `Kit` semantic tokens.
pub fn log_level_color(k: &Kit, level: LogLevel) -> (&'static str, Color) {
    match level {
        LogLevel::Odin => ("ODIN", k.c.info.fg),
        LogLevel::Kernel => ("KERN", k.c.success.fg),
        LogLevel::Info => ("INFO", k.c.text_muted),
        LogLevel::Warn => ("WARN", k.c.warning.fg),
        LogLevel::Error => ("ERR", k.c.danger.fg),
    }
}

/// Parses a `#RRGGBB` preset accent triple into a linear-light Rune `Color`.
pub fn preset_accent_color(rgb: [u8; 3]) -> Color {
    Color::srgb_u8(rgb[0], rgb[1], rgb[2])
}
