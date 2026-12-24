//! Embedded, straight-on Samsung phone mockups (transparent PNG renders) used by the emulator
//! stage. Geometry is never warped or stretched; see `assets/mockups/SOURCES.md` for sources and
//! licenses.

use std::sync::OnceLock;

use rune::Pixels;

/// A front-facing phone render plus the calibrated screen cutout and physical Home key rect.
pub struct Mockup {
    /// Pixel dimensions of the embedded PNG.
    pub width: u32,
    pub height: u32,
    /// Screen glass cutout in source pixels: `[x, y, width, height]`.
    pub screen: [u32; 4],
    /// Physical Home button in source pixels: `[x, y, width, height]`.
    pub home: [u32; 4],
    png: &'static [u8],
    pixels: OnceLock<Pixels>,
}

impl Mockup {
    /// Returns the decoded RGBA image, decoding once on first use.
    pub fn pixels(&self) -> &Pixels {
        self.pixels.get_or_init(|| {
            let fb = wizard_emu::decode_png_to_rgba(self.png)
                .expect("embedded Samsung mockup PNG must have RGBA pixels");
            debug_assert_eq!((fb.width, fb.height), (self.width, self.height));
            let pixels = Pixels::new();
            pixels.set(fb.width, fb.height, fb.pixels);
            pixels
        })
    }
}

static GALAXY_S3: Mockup = Mockup {
    width: 593,
    height: 1024,
    screen: [84, 101, 431, 752],
    home: [244, 901, 116, 28],
    png: include_bytes!("../../../assets/mockups/galaxy_s3.png"),
    pixels: OnceLock::new(),
};

static GALAXY_S4: Mockup = Mockup {
    width: 524,
    height: 1024,
    screen: [24, 94, 477, 837],
    home: [202, 955, 117, 35],
    png: include_bytes!("../../../assets/mockups/galaxy_s4.png"),
    pixels: OnceLock::new(),
};

static GALAXY_S5: Mockup = Mockup {
    width: 421,
    height: 774,
    screen: [39, 88, 336, 594],
    home: [165, 699, 86, 29],
    png: include_bytes!("../../../assets/mockups/galaxy_s5.png"),
    pixels: OnceLock::new(),
};

static GALAXY_S7: Mockup = Mockup {
    width: 395,
    height: 800,
    screen: [15, 85, 362, 637],
    home: [152, 735, 90, 39],
    png: include_bytes!("../../../assets/mockups/galaxy_s7.png"),
    pixels: OnceLock::new(),
};

/// Returns the clean mockup for a device model, or `None` where no clean straight-on render
/// exists (the stage then draws a minimal procedural fallback frame).
pub fn mockup_for_model(model: &str) -> Option<&'static Mockup> {
    let model = model.trim();
    if model.eq_ignore_ascii_case("GT-I9300") {
        Some(&GALAXY_S3)
    } else if model.eq_ignore_ascii_case("GT-I9500") {
        Some(&GALAXY_S4)
    } else if model.eq_ignore_ascii_case("SM-G900F") {
        Some(&GALAXY_S5)
    } else if model.eq_ignore_ascii_case("SM-G930F") {
        Some(&GALAXY_S7)
    } else {
        None
    }
}
