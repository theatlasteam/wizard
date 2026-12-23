use rune::Color;
use rune_kit::Kit;

/// Samsung brand highlights paired with `rune-theme-opencode`'s obsidian dark semantic palette.
pub const SAMSUNG_BLUE: Color = Color { r: 0.00913, g: 0.20864, b: 0.53948, a: 1.0 }; // #187EC2
pub const SAMSUNG_CYAN: Color = Color { r: 0.03310, g: 0.46208, b: 0.78354, a: 1.0 }; // #33B5E5

/// Subtle Pebble Blue & metallic silver rim tones reserved for the physical Galaxy phone bezel.
pub const BEZEL_PEBBLE: Color = Color { r: 0.01298, g: 0.02315, b: 0.04519, a: 1.0 }; // #1E2A3C
pub const BEZEL_RIM: Color = Color { r: 0.25415, g: 0.31855, b: 0.41254, a: 1.0 }; // #8A99AC

/// Returns the active OpenCode dark `rune_kit::Kit` resolved for the current window blend mode.
pub fn studio_kit() -> &'static Kit {
    rune_theme_opencode::kit(true)
}
