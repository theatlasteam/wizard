use serde::{Deserialize, Serialize};
use std::fmt;

/// Target CPU architecture for an emulated Samsung device.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum Arch {
    Arm32,
    Arm64,
}

impl Arch {
    /// Returns the QEMU system binary name for this architecture.
    pub fn qemu_binary(self) -> &'static str {
        match self {
            Arch::Arm32 => "qemu-system-arm",
            Arch::Arm64 => "qemu-system-aarch64",
        }
    }

    /// Returns a human-readable label for this architecture.
    pub fn as_str(self) -> &'static str {
        match self {
            Arch::Arm32 => "ARM32",
            Arch::Arm64 => "ARM64",
        }
    }
}

impl fmt::Display for Arch {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// Authentic hardware and firmware profile for a supported Samsung device.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DevicePreset {
    /// Samsung model identifier (e.g., `"GT-I9300"`).
    pub model: String,
    /// Marketing name (e.g., `"Galaxy S III"`).
    pub name: String,
    /// Internal Samsung board codename (e.g., `"m0"`).
    pub codename: String,
    /// System-on-Chip name (e.g., `"Exynos 4412 Quad"`).
    pub soc: String,
    /// CPU architecture.
    pub arch: Arch,
    /// Authentic CPU core family (e.g., `"Cortex-A9"`).
    pub cpu: String,
    /// QEMU `-cpu` argument compatible with `qemu_machine`.
    pub qemu_cpu: String,
    /// Number of emulated CPU cores.
    pub cores: u8,
    /// RAM size in megabytes.
    pub ram_mb: u32,
    /// Native display width in pixels.
    pub screen_width: u32,
    /// Native display height in pixels.
    pub screen_height: u32,
    /// TouchWiz UX edition shipped with this preset.
    pub touchwiz_version: String,
    /// Android version string.
    pub android_version: String,
    /// Signature chassis color name.
    pub color_name: String,
    /// Signature chassis accent hex color (e.g., `"#1c2d42"`).
    pub accent_hex: String,
    /// QEMU `-machine` target.
    pub qemu_machine: String,
    /// Primary Samsung bootloader name (`"sboot"` or `"aboot"`).
    pub bootloader: String,
    /// Whether Samsung Knox warranty flags apply to this model.
    pub knox_supported: bool,
}

impl DevicePreset {
    /// Returns the display aspect ratio (`width / height`).
    pub fn aspect_ratio(&self) -> f32 {
        if self.screen_height == 0 {
            return 0.0;
        }
        self.screen_width as f32 / self.screen_height as f32
    }

    /// Returns a formatted resolution string like `"720×1280"`.
    pub fn resolution_label(&self) -> String {
        format!("{}×{}", self.screen_width, self.screen_height)
    }

    /// Parses `accent_hex` into an `[r, g, b]` triple, falling back to Pebble Blue.
    pub fn accent_rgb(&self) -> [u8; 3] {
        let hex = self.accent_hex.trim().trim_start_matches('#');
        if hex.len() == 6
            && let (Ok(r), Ok(g), Ok(b)) = (
                u8::from_str_radix(&hex[0..2], 16),
                u8::from_str_radix(&hex[2..4], 16),
                u8::from_str_radix(&hex[4..6], 16),
            )
        {
            return [r, g, b];
        }
        [0x1c, 0x2d, 0x42]
    }
}

/// Returns the catalog of built-in Samsung device presets.
pub fn all_presets() -> Vec<DevicePreset> {
    vec![
        DevicePreset {
            model: "GT-I9300".to_string(),
            name: "Galaxy S III".to_string(),
            codename: "m0".to_string(),
            soc: "Exynos 4412 Quad".to_string(),
            arch: Arch::Arm32,
            cpu: "Cortex-A9".to_string(),
            // QEMU `-machine virt` supports cortex-a7 / cortex-a15 / max for ARM32.
            qemu_cpu: "cortex-a15".to_string(),
            cores: 4,
            ram_mb: 1024,
            screen_width: 720,
            screen_height: 1280,
            touchwiz_version: "TouchWiz Nature UX 1.0".to_string(),
            android_version: "4.1.2".to_string(),
            color_name: "Pebble Blue".to_string(),
            accent_hex: "#1c2d42".to_string(),
            qemu_machine: "virt".to_string(),
            bootloader: "sboot".to_string(),
            knox_supported: false,
        },
        DevicePreset {
            model: "GT-I9500".to_string(),
            name: "Galaxy S4".to_string(),
            codename: "ja3g".to_string(),
            soc: "Exynos 5410 Octa".to_string(),
            arch: Arch::Arm32,
            cpu: "Cortex-A15".to_string(),
            qemu_cpu: "cortex-a15".to_string(),
            cores: 4,
            ram_mb: 2048,
            screen_width: 1080,
            screen_height: 1920,
            touchwiz_version: "TouchWiz Nature UX 2.5".to_string(),
            android_version: "4.4.2".to_string(),
            color_name: "Black Mist".to_string(),
            accent_hex: "#23262d".to_string(),
            qemu_machine: "virt".to_string(),
            bootloader: "sboot".to_string(),
            knox_supported: true,
        },
        DevicePreset {
            model: "SM-G900F".to_string(),
            name: "Galaxy S5".to_string(),
            codename: "klte".to_string(),
            soc: "Snapdragon 801".to_string(),
            arch: Arch::Arm32,
            cpu: "Krait 400".to_string(),
            qemu_cpu: "cortex-a15".to_string(),
            cores: 4,
            ram_mb: 2048,
            screen_width: 1080,
            screen_height: 1920,
            touchwiz_version: "TouchWiz Nature UX 3.0".to_string(),
            android_version: "4.4.2".to_string(),
            color_name: "Charcoal Black".to_string(),
            accent_hex: "#1f242b".to_string(),
            qemu_machine: "virt".to_string(),
            bootloader: "aboot".to_string(),
            knox_supported: true,
        },
        DevicePreset {
            model: "SM-G930F".to_string(),
            name: "Galaxy S7".to_string(),
            codename: "herolte".to_string(),
            soc: "Exynos 8890 Octa".to_string(),
            arch: Arch::Arm64,
            cpu: "Cortex-A53".to_string(),
            qemu_cpu: "cortex-a53".to_string(),
            cores: 4,
            ram_mb: 4096,
            screen_width: 1440,
            screen_height: 2560,
            touchwiz_version: "TouchWiz Grace UX".to_string(),
            android_version: "7.0".to_string(),
            color_name: "Black Onyx".to_string(),
            accent_hex: "#14171c".to_string(),
            qemu_machine: "virt".to_string(),
            bootloader: "sboot".to_string(),
            knox_supported: true,
        },
        DevicePreset {
            model: "GT-I9301I".to_string(),
            name: "Galaxy S3 Neo".to_string(),
            codename: "s3ve3g".to_string(),
            soc: "Snapdragon 400".to_string(),
            arch: Arch::Arm32,
            cpu: "Cortex-A7".to_string(),
            qemu_cpu: "cortex-a7".to_string(),
            cores: 4,
            ram_mb: 1536,
            screen_width: 720,
            screen_height: 1280,
            touchwiz_version: "TouchWiz Nature UX 2.5".to_string(),
            android_version: "4.4.2".to_string(),
            color_name: "Pebble Blue".to_string(),
            accent_hex: "#1c2d42".to_string(),
            qemu_machine: "virt".to_string(),
            bootloader: "aboot".to_string(),
            knox_supported: false,
        },
        DevicePreset {
            model: "GT-S5360".to_string(),
            name: "Galaxy Y".to_string(),
            codename: "totoro".to_string(),
            soc: "Broadcom BCM21553".to_string(),
            arch: Arch::Arm32,
            cpu: "ARM1176JZF-S".to_string(),
            // QEMU `-machine virt` requires an ARMv7-A core; use cortex-a7 for runnable virt commands.
            qemu_cpu: "cortex-a7".to_string(),
            cores: 1,
            ram_mb: 290,
            screen_width: 240,
            screen_height: 320,
            touchwiz_version: "TouchWiz 3.0".to_string(),
            android_version: "2.3.6".to_string(),
            color_name: "Metallic Gray".to_string(),
            accent_hex: "#3a3f47".to_string(),
            qemu_machine: "virt".to_string(),
            bootloader: "sboot".to_string(),
            knox_supported: false,
        },
    ]
}

/// Finds a preset by model number (case-insensitive).
pub fn find_preset(model: &str) -> Option<DevicePreset> {
    let target = model.trim();
    all_presets()
        .into_iter()
        .find(|p| p.model.eq_ignore_ascii_case(target))
}
