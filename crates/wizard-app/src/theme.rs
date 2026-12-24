use std::sync::OnceLock;

use rune::Color;
use rune_kit::Kit;

/// Unified Samsung Blue accent family (212° hue) paired with `rune-theme-opencode`'s obsidian dark palette.
/// - `SAMSUNG_ACCENT_FILL` (`#1B74D8`): filled badges/surfaces with white text (WCAG AA ~4.8:1).
/// - `SAMSUNG_ACCENT` (`#3898F5`): foreground highlights, selection bar, active borders, LED glow (~6.1:1 on obsidian).
pub const SAMSUNG_ACCENT_FILL: Color = Color { r: 0.0110, g: 0.1746, b: 0.6867, a: 1.0 }; // #1B74D8
pub const SAMSUNG_ACCENT: Color = Color { r: 0.0395, g: 0.3140, b: 0.9131, a: 1.0 }; // #3898F5

/// Subtle Pebble Blue & metallic silver rim tones reserved for the physical Galaxy phone bezel.
pub const BEZEL_PEBBLE: Color = Color { r: 0.01298, g: 0.02315, b: 0.04519, a: 1.0 }; // #1E2A3C
pub const BEZEL_RIM: Color = Color { r: 0.25415, g: 0.31855, b: 0.41254, a: 1.0 }; // #8A99AC

/// Returns the active OpenCode dark `rune_kit::Kit` with unified Samsung Blue accents.
pub fn studio_kit() -> &'static Kit {
    static KIT: OnceLock<Kit> = OnceLock::new();
    KIT.get_or_init(|| {
        let mut k = rune_theme_opencode::kit(true).clone();
        k.c.bg_accent = SAMSUNG_ACCENT_FILL;
        k.c.info.fg = SAMSUNG_ACCENT;
        k
    })
}
