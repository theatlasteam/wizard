use serde::{Deserialize, Serialize};
use std::fmt;
use std::fs::File;
use std::io::{self, BufWriter, Write};
use std::path::Path;

use crate::presets::DevicePreset;

/// Screen state rendered into an RGBA8 [`Framebuffer`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum DisplayMode {
    PoweredOff,
    OdinDownloadMode,
    /// Android UI / live TouchWiz state. Without a live or captured framebuffer this renders a
    /// clean blank screen instead of fabricated TouchWiz artwork.
    TouchWizHome,
}

impl DisplayMode {
    /// Returns a human-readable label for this display mode.
    pub fn as_str(self) -> &'static str {
        match self {
            DisplayMode::PoweredOff => "Powered Off",
            DisplayMode::OdinDownloadMode => "Odin Download Mode",
            DisplayMode::TouchWizHome => "TouchWiz Home",
        }
    }

    /// Renders this display mode into a new RGBA8 framebuffer.
    pub fn render(self, preset: &DevicePreset, width: u32, height: u32) -> Framebuffer {
        self.render_with_meta(preset, width, height, None)
    }

    /// Renders this display mode with an optional firmware label overlay.
    pub fn render_with_meta(
        self,
        preset: &DevicePreset,
        width: u32,
        height: u32,
        firmware_label: Option<&str>,
    ) -> Framebuffer {
        let mut fb = Framebuffer::new(width, height);
        if width == 0 || height == 0 {
            return fb;
        }
        match self {
            DisplayMode::PoweredOff => render_powered_off(&mut fb, preset),
            DisplayMode::OdinDownloadMode => {
                render_odin_download_mode(&mut fb, preset, firmware_label)
            }
            DisplayMode::TouchWizHome => render_blank_screen(&mut fb),
        }
        fb
    }
}

impl fmt::Display for DisplayMode {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// Pure-Rust RGBA8 framebuffer suitable for direct upload to a GPU texture.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Framebuffer {
    pub width: u32,
    pub height: u32,
    /// Tightly packed RGBA8 pixel data (`width * height * 4` bytes).
    pub pixels: Vec<u8>,
}

impl Framebuffer {
    /// Creates a new zero-initialized (transparent black) framebuffer.
    pub fn new(width: u32, height: u32) -> Self {
        let len = (width as usize)
            .saturating_mul(height as usize)
            .saturating_mul(4);
        Self {
            width,
            height,
            pixels: vec![0u8; len],
        }
    }

    /// Creates a new framebuffer filled with a solid RGBA color.
    pub fn filled(width: u32, height: u32, rgba: [u8; 4]) -> Self {
        let mut fb = Self::new(width, height);
        fb.clear(rgba);
        fb
    }

    /// Convenience wrapper matching [`DisplayMode::render`].
    pub fn render(mode: DisplayMode, preset: &DevicePreset, width: u32, height: u32) -> Self {
        mode.render(preset, width, height)
    }

    /// Returns the total byte length of the pixel buffer.
    pub fn byte_len(&self) -> usize {
        self.pixels.len()
    }

    /// Writes this framebuffer as a binary PPM (`P6`) image file.
    pub fn write_ppm(&self, path: &Path) -> io::Result<()> {
        let file = File::create(path)?;
        let mut writer = BufWriter::new(file);
        writeln!(writer, "P6\n{} {}\n255", self.width, self.height)?;
        let expected = (self.width as usize)
            .saturating_mul(self.height as usize)
            .saturating_mul(4);
        let len = self.pixels.len().min(expected);
        let mut row = Vec::with_capacity((self.width as usize).saturating_mul(3));
        let stride = (self.width as usize).saturating_mul(4);
        if stride == 0 {
            return writer.flush();
        }
        for chunk in self.pixels[..len].chunks(stride) {
            row.clear();
            for px in chunk.as_chunks::<4>().0 {
                row.extend_from_slice(&px[..3]);
            }
            writer.write_all(&row)?;
        }
        writer.flush()
    }

    /// Fills the entire framebuffer with `rgba`.
    pub fn clear(&mut self, rgba: [u8; 4]) {
        for chunk in self.pixels.as_chunks_mut::<4>().0 {
            *chunk = rgba;
        }
    }

    /// Returns the RGBA pixel at `(x, y)`, or `[0, 0, 0, 0]` if out of bounds.
    pub fn get_pixel(&self, x: u32, y: u32) -> [u8; 4] {
        if x >= self.width || y >= self.height {
            return [0, 0, 0, 0];
        }
        let idx = ((y as usize) * (self.width as usize) + (x as usize)) * 4;
        [
            self.pixels[idx],
            self.pixels[idx + 1],
            self.pixels[idx + 2],
            self.pixels[idx + 3],
        ]
    }

    /// Sets a pixel with standard source-over alpha blending.
    pub fn set_pixel(&mut self, x: i32, y: i32, rgba: [u8; 4]) {
        if x < 0 || y < 0 || x >= self.width as i32 || y >= self.height as i32 {
            return;
        }
        let idx = ((y as usize) * (self.width as usize) + (x as usize)) * 4;
        let sa = rgba[3] as u32;
        if sa == 0 {
            return;
        }
        if sa == 255 {
            self.pixels[idx..idx + 4].copy_from_slice(&rgba);
            return;
        }
        let inv = 255 - sa;
        let dr = self.pixels[idx] as u32;
        let dg = self.pixels[idx + 1] as u32;
        let db = self.pixels[idx + 2] as u32;
        let da = self.pixels[idx + 3] as u32;

        self.pixels[idx] = ((rgba[0] as u32 * sa + dr * inv) / 255) as u8;
        self.pixels[idx + 1] = ((rgba[1] as u32 * sa + dg * inv) / 255) as u8;
        self.pixels[idx + 2] = ((rgba[2] as u32 * sa + db * inv) / 255) as u8;
        self.pixels[idx + 3] = (sa + (da * inv) / 255).min(255) as u8;
    }

    /// Draws a filled axis-aligned rectangle.
    pub fn fill_rect(&mut self, x: i32, y: i32, w: i32, h: i32, rgba: [u8; 4]) {
        if w <= 0 || h <= 0 {
            return;
        }
        let x0 = x.max(0);
        let y0 = y.max(0);
        let x1 = (x + w).min(self.width as i32);
        let y1 = (y + h).min(self.height as i32);
        for py in y0..y1 {
            for px in x0..x1 {
                self.set_pixel(px, py, rgba);
            }
        }
    }

    /// Draws a filled rounded rectangle with corner radius `r`.
    pub fn fill_rounded_rect(&mut self, x: i32, y: i32, w: i32, h: i32, r: i32, rgba: [u8; 4]) {
        if w <= 0 || h <= 0 {
            return;
        }
        let radius = r.max(0).min(w / 2).min(h / 2);
        if radius == 0 {
            self.fill_rect(x, y, w, h, rgba);
            return;
        }
        let r_sq = radius * radius;
        let x0 = x.max(0);
        let y0 = y.max(0);
        let x1 = (x + w).min(self.width as i32);
        let y1 = (y + h).min(self.height as i32);
        for py in y0..y1 {
            for px in x0..x1 {
                let lx = px - x;
                let ly = py - y;
                let inside = if lx < radius && ly < radius {
                    let dx = radius - lx - 1;
                    let dy = radius - ly - 1;
                    dx * dx + dy * dy <= r_sq
                } else if lx >= w - radius && ly < radius {
                    let dx = lx - (w - radius);
                    let dy = radius - ly - 1;
                    dx * dx + dy * dy <= r_sq
                } else if lx < radius && ly >= h - radius {
                    let dx = radius - lx - 1;
                    let dy = ly - (h - radius);
                    dx * dx + dy * dy <= r_sq
                } else if lx >= w - radius && ly >= h - radius {
                    let dx = lx - (w - radius);
                    let dy = ly - (h - radius);
                    dx * dx + dy * dy <= r_sq
                } else {
                    true
                };
                if inside {
                    self.set_pixel(px, py, rgba);
                }
            }
        }
    }

    /// Draws a rectangular outline.
    pub fn stroke_rect(&mut self, x: i32, y: i32, w: i32, h: i32, thickness: i32, rgba: [u8; 4]) {
        let t = thickness.max(1);
        self.fill_rect(x, y, w, t, rgba);
        self.fill_rect(x, y + h - t, w, t, rgba);
        self.fill_rect(x, y + t, t, h - 2 * t, rgba);
        self.fill_rect(x + w - t, y + t, t, h - 2 * t, rgba);
    }

    /// Draws a filled circle centered at `(cx, cy)`.
    pub fn fill_circle(&mut self, cx: i32, cy: i32, r: i32, rgba: [u8; 4]) {
        if r <= 0 {
            return;
        }
        let r_sq = (r as i64) * (r as i64);
        let y0 = (cy - r).max(0);
        let y1 = (cy + r).min(self.height as i32 - 1);
        let x0 = (cx - r).max(0);
        let x1 = (cx + r).min(self.width as i32 - 1);
        for py in y0..=y1 {
            let dy = (py - cy) as i64;
            for px in x0..=x1 {
                let dx = (px - cx) as i64;
                if dx * dx + dy * dy <= r_sq {
                    self.set_pixel(px, py, rgba);
                }
            }
        }
    }

    /// Draws a filled ring (annulus) centered at `(cx, cy)`.
    pub fn fill_ring(&mut self, cx: i32, cy: i32, inner_r: i32, outer_r: i32, rgba: [u8; 4]) {
        if outer_r <= 0 || outer_r <= inner_r {
            return;
        }
        let outer_sq = (outer_r as i64) * (outer_r as i64);
        let inner_sq = if inner_r > 0 {
            (inner_r as i64) * (inner_r as i64)
        } else {
            -1
        };
        let y0 = (cy - outer_r).max(0);
        let y1 = (cy + outer_r).min(self.height as i32 - 1);
        let x0 = (cx - outer_r).max(0);
        let x1 = (cx + outer_r).min(self.width as i32 - 1);
        for py in y0..=y1 {
            let dy = (py - cy) as i64;
            for px in x0..=x1 {
                let dx = (px - cx) as i64;
                let d2 = dx * dx + dy * dy;
                if d2 <= outer_sq && d2 >= inner_sq {
                    self.set_pixel(px, py, rgba);
                }
            }
        }
    }

    /// Draws a thick line segment using distance sampling.
    pub fn draw_line(
        &mut self,
        x0: i32,
        y0: i32,
        x1: i32,
        y1: i32,
        thickness: i32,
        rgba: [u8; 4],
    ) {
        let steps = (x1 - x0).abs().max((y1 - y0).abs()).max(1);
        let r = (thickness / 2).max(0);
        for i in 0..=steps {
            let t = i as f32 / steps as f32;
            let px = (x0 as f32 + (x1 - x0) as f32 * t).round() as i32;
            let py = (y0 as f32 + (y1 - y0) as f32 * t).round() as i32;
            if r == 0 {
                self.set_pixel(px, py, rgba);
            } else {
                self.fill_circle(px, py, r, rgba);
            }
        }
    }

    /// Draws a vertical linear gradient inside the given rectangle.
    pub fn fill_gradient_v(
        &mut self,
        x: i32,
        y: i32,
        w: i32,
        h: i32,
        top: [u8; 4],
        bottom: [u8; 4],
    ) {
        if w <= 0 || h <= 0 {
            return;
        }
        let denom = (h - 1).max(1) as f32;
        for row in 0..h {
            let t = row as f32 / denom;
            let color = lerp_rgba(top, bottom, t);
            let py = y + row;
            if py < 0 || py >= self.height as i32 {
                continue;
            }
            let x0 = x.max(0);
            let x1 = (x + w).min(self.width as i32);
            for px in x0..x1 {
                self.set_pixel(px, py, color);
            }
        }
    }

    /// Measures the pixel width of `text` rendered at integer `scale`.
    pub fn measure_text_width(text: &str, scale: i32) -> i32 {
        let s = scale.max(1);
        let count = text.chars().count() as i32;
        if count == 0 {
            return 0;
        }
        count * (FONT_W + 1) * s - s
    }

    /// Draws crisp bitmap text starting at top-left `(x, y)`.
    pub fn draw_text(&mut self, x: i32, y: i32, text: &str, scale: i32, rgba: [u8; 4]) {
        let s = scale.max(1);
        let mut cursor_x = x;
        for ch in text.chars() {
            let glyph = glyph_5x7(ch);
            for (row, &bits) in glyph.iter().enumerate() {
                for col in 0..FONT_W {
                    if (bits >> (FONT_W - 1 - col)) & 1 == 1 {
                        self.fill_rect(
                            cursor_x + col * s,
                            y + (row as i32) * s,
                            s,
                            s,
                            rgba,
                        );
                    }
                }
            }
            cursor_x += (FONT_W + 1) * s;
        }
    }

    /// Draws bitmap text horizontally centered at vertical coordinate `y`.
    pub fn draw_text_centered(&mut self, y: i32, text: &str, scale: i32, rgba: [u8; 4]) {
        let text_w = Self::measure_text_width(text, scale);
        let x = (self.width as i32 - text_w) / 2;
        self.draw_text(x, y, text, scale, rgba);
    }

    /// Draws a classic Android robot mascot centered around `(cx, cy)`.
    pub fn draw_android_robot(
        &mut self,
        cx: i32,
        cy: i32,
        size: i32,
        body: [u8; 4],
        bg: [u8; 4],
    ) {
        let s = size.max(24);
        let head_r = s * 28 / 100;
        let head_y = cy - s * 16 / 100;

        // Antennae
        let ant_t = (s / 28).max(2);
        let ant_ox = head_r * 45 / 100;
        let ant_base_y = head_y - head_r * 78 / 100;
        let ant_tip_ox = head_r * 72 / 100;
        let ant_tip_y = head_y - head_r * 130 / 100;
        self.draw_line(
            cx - ant_ox,
            ant_base_y,
            cx - ant_tip_ox,
            ant_tip_y,
            ant_t,
            body,
        );
        self.draw_line(
            cx + ant_ox,
            ant_base_y,
            cx + ant_tip_ox,
            ant_tip_y,
            ant_t,
            body,
        );

        // Dome head (circle clipped cleanly by bg gap below)
        self.fill_circle(cx, head_y, head_r, body);
        let gap_h = (s / 28).max(2);
        self.fill_rect(cx - head_r - 2, head_y, head_r * 2 + 4, head_r + 2, bg);

        // Eyes
        let eye_r = (head_r / 8).max(2);
        let eye_y = head_y - head_r * 42 / 100;
        let eye_ox = head_r * 42 / 100;
        self.fill_circle(cx - eye_ox, eye_y, eye_r, bg);
        self.fill_circle(cx + eye_ox, eye_y, eye_r, bg);

        // Torso
        let body_w = head_r * 2;
        let body_h = s * 42 / 100;
        let body_x = cx - head_r;
        let body_y = head_y + gap_h;
        let body_r = (s / 14).max(3);
        self.fill_rounded_rect(body_x, body_y, body_w, body_h, body_r, body);
        // Square off the top corners of the torso for the classic Android silhouette.
        self.fill_rect(body_x, body_y, body_w, body_r, body);

        // Arms
        let arm_w = (s * 12 / 100).max(4);
        let arm_h = body_h * 74 / 100;
        let arm_gap = (s * 5 / 100).max(2);
        let arm_r = arm_w / 2;
        self.fill_rounded_rect(body_x - arm_gap - arm_w, body_y, arm_w, arm_h, arm_r, body);
        self.fill_rounded_rect(body_x + body_w + arm_gap, body_y, arm_w, arm_h, arm_r, body);

        // Legs
        let leg_w = (s * 12 / 100).max(4);
        let leg_h = (s * 18 / 100).max(6);
        let leg_y = body_y + body_h - leg_h / 3;
        let leg_ox = head_r * 42 / 100;
        let leg_r = leg_w / 2;
        self.fill_rounded_rect(cx - leg_ox - leg_w / 2, leg_y, leg_w, leg_h, leg_r, body);
        self.fill_rounded_rect(cx + leg_ox - leg_w / 2, leg_y, leg_w, leg_h, leg_r, body);
    }
}

fn lerp_rgba(a: [u8; 4], b: [u8; 4], t: f32) -> [u8; 4] {
    let t = t.clamp(0.0, 1.0);
    let mix = |x: u8, y: u8| -> u8 { (x as f32 + (y as f32 - x as f32) * t).round() as u8 };
    [mix(a[0], b[0]), mix(a[1], b[1]), mix(a[2], b[2]), mix(a[3], b[3])]
}

fn fit_scale(text: &str, max_width: i32, preferred: i32) -> i32 {
    let mut s = preferred.max(1);
    while s > 1 && Framebuffer::measure_text_width(text, s) > max_width {
        s -= 1;
    }
    s
}

fn render_powered_off(fb: &mut Framebuffer, preset: &DevicePreset) {
    let w = fb.width as i32;
    let h = fb.height as i32;
    fb.fill_gradient_v(0, 0, w, h, [10, 12, 16, 255], [5, 6, 9, 255]);

    // Subtle glass sheen near upper edge.
    fb.fill_ring(w / 2, h / 3, w / 3, w / 3 + 2, [255, 255, 255, 8]);

    let margin = (w / 10).max(8);
    let max_w = w - 2 * margin;
    let title = "POWERED OFF";
    let scale = fit_scale(title, max_w, (w / 190).clamp(1, 5));
    let sub_scale = fit_scale(&preset.model, max_w, (w / 250).clamp(1, 4));
    let title_y = h / 2 - FONT_H * scale;
    fb.draw_text_centered(title_y, title, scale, [62, 68, 78, 255]);
    fb.draw_text_centered(
        title_y + (FONT_H + 5) * scale,
        &preset.model,
        sub_scale,
        [44, 50, 58, 255],
    );
}

fn render_odin_download_mode(
    fb: &mut Framebuffer,
    preset: &DevicePreset,
    firmware_label: Option<&str>,
) {
    let w = fb.width as i32;
    let h = fb.height as i32;
    let bg = [0, 0, 0, 255];
    fb.clear(bg);

    let margin = (w / 22).max(8);
    let max_w = w - 2 * margin;
    let header_scale = fit_scale("ODIN MODE", max_w, (w / 210).clamp(1, 6));
    let info_scale = (w / 320).clamp(1, 4);
    let line_h = (FONT_H + 4) * info_scale;

    let mut y = (h / 24).max(10);
    // Classic Samsung red ODIN MODE header.
    let red = [238, 48, 36, 255];
    let white = [242, 245, 248, 255];
    let grey = [164, 174, 184, 255];
    let blue_grey = [126, 168, 206, 255];
    let teal = [0, 182, 212, 255];
    let cyan = [44, 212, 248, 255];
    let soft_cyan = [148, 228, 248, 255];

    fb.draw_text(margin, y, "ODIN MODE", header_scale, red);
    y += (FONT_H + 6) * header_scale;

    let product_line = format!("PRODUCT NAME: {}", preset.model);
    let s1 = fit_scale(&product_line, max_w, info_scale);
    fb.draw_text(margin, y, &product_line, s1, white);
    y += line_h;

    let bin_line = "CURRENT BINARY: Samsung Official";
    let s2 = fit_scale(bin_line, max_w, info_scale);
    fb.draw_text(margin, y, bin_line, s2, white);
    y += line_h;

    let sys_line = "SYSTEM STATUS: Official";
    let s3 = fit_scale(sys_line, max_w, info_scale);
    fb.draw_text(margin, y, sys_line, s3, white);
    y += line_h;

    if preset.knox_supported {
        let knox_line = "KNOX WARRANTY VOID: 0 (0x0000)";
        let sk = fit_scale(knox_line, max_w, info_scale);
        fb.draw_text(margin, y, knox_line, sk, white);
        y += line_h;
    }

    let secure_line = if preset.bootloader == "aboot" {
        "QUALCOMM SECUREBOOT: ENABLE"
    } else {
        "SECURE DOWNLOAD : ENABLE"
    };
    let s4 = fit_scale(secure_line, max_w, info_scale);
    fb.draw_text(margin, y, secure_line, s4, blue_grey);
    y += line_h;

    if let Some(fw) = firmware_label
        && !fw.trim().is_empty()
    {
        let fw_line = format!("AP: {fw}");
        let sf = fit_scale(&fw_line, max_w, info_scale);
        fb.draw_text(margin, y, &fw_line, sf, grey);
    } else {
        let rev_line = "RP SWREV: S1, T1, R1, A1, P1";
        let sr = fit_scale(rev_line, max_w, info_scale);
        fb.draw_text(margin, y, rev_line, sr, grey);
    }

    // Centerpiece: classic teal Android robot with white downward arrow badge.
    let robot_size = (w * 46 / 100).min(h * 34 / 100).max(48);
    let robot_cx = w / 2;
    let robot_cy = (h * 52 / 100).max(y + robot_size / 2 + 12);
    fb.draw_android_robot(robot_cx, robot_cy, robot_size, teal, bg);

    // Subtle white download arrow centered on robot torso.
    let arrow_y = robot_cy + robot_size * 2 / 100;
    let arrow_w = (robot_size / 14).max(3);
    let arrow_h = (robot_size / 10).max(5);
    fb.fill_rect(robot_cx - arrow_w / 2, arrow_y, arrow_w, arrow_h, [235, 252, 255, 235]);
    let head_half = arrow_w + (robot_size / 28).max(2);
    for row in 0..=head_half {
        let span = head_half - row;
        fb.fill_rect(
            robot_cx - span,
            arrow_y + arrow_h + row,
            span * 2 + 1,
            1,
            [235, 252, 255, 235],
        );
    }

    // "Downloading..." & warning caption directly beneath the robot.
    let dl_text = "Downloading...";
    let dl_scale = fit_scale(dl_text, max_w, (w / 135).clamp(1, 7));
    let dl_y = robot_cy + robot_size * 45 / 100 + 8;
    fb.draw_text_centered(dl_y, dl_text, dl_scale, cyan);

    let warn_text = "Do not turn off target!!";
    let warn_scale = fit_scale(warn_text, max_w, (w / 215).clamp(1, 5));
    let warn_y = dl_y + (FONT_H + 5) * dl_scale;
    fb.draw_text_centered(warn_y, warn_text, warn_scale, soft_cyan);

    // Bottom Odin status rail & subtle progress bar.
    let bar_w = (w * 64 / 100).max(60);
    let bar_h = (h / 96).clamp(4, 12);
    let bar_x = (w - bar_w) / 2;
    let bar_y = h - (h / 12).max(22);
    fb.fill_rounded_rect(bar_x, bar_y, bar_w, bar_h, bar_h / 2, [24, 34, 42, 255]);
    fb.fill_rounded_rect(bar_x, bar_y, bar_w / 12, bar_h, bar_h / 2, teal);

    let hint = "ODIN PROTOCOL v3.10  USB READY";
    let hint_scale = fit_scale(hint, max_w, (w / 320).clamp(1, 3));
    fb.draw_text_centered(bar_y - (FONT_H + 4) * hint_scale, hint, hint_scale, [110, 128, 140, 255]);
}

fn render_blank_screen(fb: &mut Framebuffer) {
    // Clean blank glass with no fabricated UI or branding. Real TouchWiz content always comes
    // from the live framebuffer or a captured ROM preview; this is only the idle/off preview.
    fb.clear([3, 4, 6, 255]);
}

const FONT_W: i32 = 5;
const FONT_H: i32 = 7;

/// Compact 5×7 bitmap glyphs for printable ASCII characters.
fn glyph_5x7(ch: char) -> [u8; 7] {
    match ch {
        'A' => [0b01110, 0b10001, 0b10001, 0b11111, 0b10001, 0b10001, 0b10001],
        'B' => [0b11110, 0b10001, 0b10001, 0b11110, 0b10001, 0b10001, 0b11110],
        'C' => [0b01110, 0b10001, 0b10000, 0b10000, 0b10000, 0b10001, 0b01110],
        'D' => [0b11100, 0b10010, 0b10001, 0b10001, 0b10001, 0b10010, 0b11100],
        'E' => [0b11111, 0b10000, 0b10000, 0b11110, 0b10000, 0b10000, 0b11111],
        'F' => [0b11111, 0b10000, 0b10000, 0b11110, 0b10000, 0b10000, 0b10000],
        'G' => [0b01110, 0b10001, 0b10000, 0b10111, 0b10001, 0b10001, 0b01110],
        'H' => [0b10001, 0b10001, 0b10001, 0b11111, 0b10001, 0b10001, 0b10001],
        'I' => [0b01110, 0b00100, 0b00100, 0b00100, 0b00100, 0b00100, 0b01110],
        'J' => [0b00111, 0b00010, 0b00010, 0b00010, 0b10010, 0b10010, 0b01100],
        'K' => [0b10001, 0b10010, 0b10100, 0b11000, 0b10100, 0b10010, 0b10001],
        'L' => [0b10000, 0b10000, 0b10000, 0b10000, 0b10000, 0b10000, 0b11111],
        'M' => [0b10001, 0b11011, 0b10101, 0b10101, 0b10001, 0b10001, 0b10001],
        'N' => [0b10001, 0b11001, 0b10101, 0b10011, 0b10001, 0b10001, 0b10001],
        'O' => [0b01110, 0b10001, 0b10001, 0b10001, 0b10001, 0b10001, 0b01110],
        'P' => [0b11110, 0b10001, 0b10001, 0b11110, 0b10000, 0b10000, 0b10000],
        'Q' => [0b01110, 0b10001, 0b10001, 0b10001, 0b10101, 0b10010, 0b01101],
        'R' => [0b11110, 0b10001, 0b10001, 0b11110, 0b10100, 0b10010, 0b10001],
        'S' => [0b01111, 0b10000, 0b10000, 0b01110, 0b00001, 0b00001, 0b11110],
        'T' => [0b11111, 0b00100, 0b00100, 0b00100, 0b00100, 0b00100, 0b00100],
        'U' => [0b10001, 0b10001, 0b10001, 0b10001, 0b10001, 0b10001, 0b01110],
        'V' => [0b10001, 0b10001, 0b10001, 0b10001, 0b10001, 0b01010, 0b00100],
        'W' => [0b10001, 0b10001, 0b10001, 0b10101, 0b10101, 0b11011, 0b10001],
        'X' => [0b10001, 0b10001, 0b01010, 0b00100, 0b01010, 0b10001, 0b10001],
        'Y' => [0b10001, 0b10001, 0b01010, 0b00100, 0b00100, 0b00100, 0b00100],
        'Z' => [0b11111, 0b00001, 0b00010, 0b00100, 0b01000, 0b10000, 0b11111],
        'a' => [0b00000, 0b00000, 0b01110, 0b00001, 0b01111, 0b10001, 0b01111],
        'b' => [0b10000, 0b10000, 0b11110, 0b10001, 0b10001, 0b10001, 0b11110],
        'c' => [0b00000, 0b00000, 0b01110, 0b10000, 0b10000, 0b10001, 0b01110],
        'd' => [0b00001, 0b00001, 0b01111, 0b10001, 0b10001, 0b10001, 0b01111],
        'e' => [0b00000, 0b00000, 0b01110, 0b10001, 0b11111, 0b10000, 0b01110],
        'f' => [0b00110, 0b01001, 0b01000, 0b11100, 0b01000, 0b01000, 0b01000],
        'g' => [0b00000, 0b01111, 0b10001, 0b10001, 0b01111, 0b00001, 0b01110],
        'h' => [0b10000, 0b10000, 0b11110, 0b10001, 0b10001, 0b10001, 0b10001],
        'i' => [0b00100, 0b00000, 0b01100, 0b00100, 0b00100, 0b00100, 0b01110],
        'j' => [0b00010, 0b00000, 0b00110, 0b00010, 0b00010, 0b10010, 0b01100],
        'k' => [0b10000, 0b10000, 0b10010, 0b10100, 0b11000, 0b10100, 0b10010],
        'l' => [0b01100, 0b00100, 0b00100, 0b00100, 0b00100, 0b00100, 0b01110],
        'm' => [0b00000, 0b00000, 0b11010, 0b10101, 0b10101, 0b10001, 0b10001],
        'n' => [0b00000, 0b00000, 0b11110, 0b10001, 0b10001, 0b10001, 0b10001],
        'o' => [0b00000, 0b00000, 0b01110, 0b10001, 0b10001, 0b10001, 0b01110],
        'p' => [0b00000, 0b00000, 0b11110, 0b10001, 0b11110, 0b10000, 0b10000],
        'q' => [0b00000, 0b00000, 0b01111, 0b10001, 0b01111, 0b00001, 0b00001],
        'r' => [0b00000, 0b00000, 0b10110, 0b11001, 0b10000, 0b10000, 0b10000],
        's' => [0b00000, 0b00000, 0b01111, 0b10000, 0b01110, 0b00001, 0b11110],
        't' => [0b01000, 0b01000, 0b11100, 0b01000, 0b01000, 0b01001, 0b00110],
        'u' => [0b00000, 0b00000, 0b10001, 0b10001, 0b10001, 0b10011, 0b01101],
        'v' => [0b00000, 0b00000, 0b10001, 0b10001, 0b10001, 0b01010, 0b00100],
        'w' => [0b00000, 0b00000, 0b10001, 0b10001, 0b10101, 0b11011, 0b10001],
        'x' => [0b00000, 0b00000, 0b10001, 0b01010, 0b00100, 0b01010, 0b10001],
        'y' => [0b00000, 0b00000, 0b10001, 0b10001, 0b01111, 0b00001, 0b01110],
        'z' => [0b00000, 0b00000, 0b11111, 0b00010, 0b00100, 0b01000, 0b11111],
        '0' => [0b01110, 0b10001, 0b10011, 0b10101, 0b11001, 0b10001, 0b01110],
        '1' => [0b00100, 0b01100, 0b00100, 0b00100, 0b00100, 0b00100, 0b01110],
        '2' => [0b01110, 0b10001, 0b00001, 0b00110, 0b01000, 0b10000, 0b11111],
        '3' => [0b11110, 0b00001, 0b00001, 0b01110, 0b00001, 0b00001, 0b11110],
        '4' => [0b00010, 0b00110, 0b01010, 0b10010, 0b11111, 0b00010, 0b00010],
        '5' => [0b11111, 0b10000, 0b11110, 0b00001, 0b00001, 0b10001, 0b01110],
        '6' => [0b00110, 0b01000, 0b10000, 0b11110, 0b10001, 0b10001, 0b01110],
        '7' => [0b11111, 0b00001, 0b00010, 0b00100, 0b01000, 0b01000, 0b01000],
        '8' => [0b01110, 0b10001, 0b10001, 0b01110, 0b10001, 0b10001, 0b01110],
        '9' => [0b01110, 0b10001, 0b10001, 0b01111, 0b00001, 0b00010, 0b01100],
        ':' => [0b00000, 0b00100, 0b00100, 0b00000, 0b00100, 0b00100, 0b00000],
        '.' => [0b00000, 0b00000, 0b00000, 0b00000, 0b00000, 0b01100, 0b01100],
        ',' => [0b00000, 0b00000, 0b00000, 0b00000, 0b00100, 0b00100, 0b01000],
        '!' => [0b00100, 0b00100, 0b00100, 0b00100, 0b00100, 0b00000, 0b00100],
        '-' => [0b00000, 0b00000, 0b00000, 0b11111, 0b00000, 0b00000, 0b00000],
        '_' => [0b00000, 0b00000, 0b00000, 0b00000, 0b00000, 0b00000, 0b11111],
        '/' => [0b00001, 0b00010, 0b00010, 0b00100, 0b01000, 0b01000, 0b10000],
        '(' => [0b00010, 0b00100, 0b01000, 0b01000, 0b01000, 0b00100, 0b00010],
        ')' => [0b01000, 0b00100, 0b00010, 0b00010, 0b00010, 0b00100, 0b01000],
        '+' => [0b00000, 0b00100, 0b00100, 0b11111, 0b00100, 0b00100, 0b00000],
        '=' => [0b00000, 0b00000, 0b11111, 0b00000, 0b11111, 0b00000, 0b00000],
        '#' => [0b01010, 0b11111, 0b01010, 0b01010, 0b11111, 0b01010, 0b00000],
        ' ' => [0b00000; 7],
        _ => [0b00000; 7],
    }
}
