use rune::Color;
use rune_kit::{BadgeVariant, Kit};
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

/// Formats RAM megabytes concisely (e.g. `1.5 GB`, `2 GB`, `290 MB`).
pub fn format_ram(ram_mb: u32) -> String {
    if ram_mb >= 1024 {
        let gb = ram_mb as f32 / 1024.0;
        if (gb - gb.round()).abs() < 0.05 {
            format!("{} GB", gb.round() as u32)
        } else {
            format!("{gb:.1} GB")
        }
    } else {
        format!("{ram_mb} MB")
    }
}

/// Formats a 32-bit physical address as zero-padded hex (`0x00008000`).
pub fn format_hex_addr(addr: u32) -> String {
    format!("0x{addr:08X}")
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
