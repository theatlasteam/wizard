//! Software RGBA8 canvas with alpha-blended primitives, AA rings, vector icons, and 5x7 font.

pub const FONT_W: i32 = 5;
pub const FONT_H: i32 = 7;

pub struct Canvas {
    pub width: u32,
    pub height: u32,
    pub pixels: Vec<u8>,
}

impl Canvas {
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

    pub fn clear(&mut self, rgba: [u8; 4]) {
        for px in self.pixels.chunks_exact_mut(4) {
            px.copy_from_slice(&rgba);
        }
    }

    #[inline]
    pub fn set_pixel(&mut self, x: i32, y: i32, rgba: [u8; 4]) {
        if x < 0 || y < 0 || x >= self.width as i32 || y >= self.height as i32 {
            return;
        }
        let sa = rgba[3] as u32;
        if sa == 0 {
            return;
        }
        let idx = ((y as usize) * (self.width as usize) + (x as usize)) * 4;
        if sa == 255 {
            self.pixels[idx..idx + 4].copy_from_slice(&rgba);
            return;
        }
        let inv = 255 - sa;
        let dr = self.pixels[idx] as u32;
        let dg = self.pixels[idx + 1] as u32;
        let db = self.pixels[idx + 2] as u32;
        self.pixels[idx] = ((rgba[0] as u32 * sa + dr * inv + 127) / 255) as u8;
        self.pixels[idx + 1] = ((rgba[1] as u32 * sa + dg * inv + 127) / 255) as u8;
        self.pixels[idx + 2] = ((rgba[2] as u32 * sa + db * inv + 127) / 255) as u8;
        self.pixels[idx + 3] = 255;
    }

    #[inline]
    fn blend_aa(&mut self, x: i32, y: i32, rgba: [u8; 4], cov: f32) {
        let c = cov.clamp(0.0, 1.0);
        if c <= 0.004 {
            return;
        }
        let a = ((rgba[3] as f32) * c).round() as u8;
        if a > 0 {
            self.set_pixel(x, y, [rgba[0], rgba[1], rgba[2], a]);
        }
    }

    pub fn fill_rect(&mut self, x: i32, y: i32, w: i32, h: i32, rgba: [u8; 4]) {
        if w <= 0 || h <= 0 || rgba[3] == 0 {
            return;
        }
        let x0 = x.max(0);
        let y0 = y.max(0);
        let x1 = (x + w).min(self.width as i32);
        let y1 = (y + h).min(self.height as i32);
        if rgba[3] == 255 {
            let stride = self.width as usize * 4;
            for py in y0..y1 {
                let row = py as usize * stride;
                for px in x0..x1 {
                    let i = row + px as usize * 4;
                    self.pixels[i..i + 4].copy_from_slice(&rgba);
                }
            }
        } else {
            for py in y0..y1 {
                for px in x0..x1 {
                    self.set_pixel(px, py, rgba);
                }
            }
        }
    }

    pub fn stroke_rect(&mut self, x: i32, y: i32, w: i32, h: i32, t: i32, rgba: [u8; 4]) {
        let t = t.max(1);
        self.fill_rect(x, y, w, t, rgba);
        self.fill_rect(x, y + h - t, w, t, rgba);
        self.fill_rect(x, y + t, t, h - 2 * t, rgba);
        self.fill_rect(x + w - t, y + t, t, h - 2 * t, rgba);
    }

    /// Anti-aliased filled rounded rectangle using signed distance.
    pub fn fill_rounded_rect(&mut self, x: i32, y: i32, w: i32, h: i32, r: i32, rgba: [u8; 4]) {
        if w <= 0 || h <= 0 || rgba[3] == 0 {
            return;
        }
        let rad = r.max(0).min(w / 2).min(h / 2) as f32;
        if rad <= 0.5 {
            self.fill_rect(x, y, w, h, rgba);
            return;
        }
        let x0 = (x - 1).max(0);
        let y0 = (y - 1).max(0);
        let x1 = (x + w + 1).min(self.width as i32);
        let y1 = (y + h + 1).min(self.height as i32);
        let cx = x as f32 + w as f32 * 0.5;
        let cy = y as f32 + h as f32 * 0.5;
        let hx = w as f32 * 0.5 - rad;
        let hy = h as f32 * 0.5 - rad;

        for py in y0..y1 {
            let dy = ((py as f32 + 0.5) - cy).abs() - hy;
            for px in x0..x1 {
                let dx = ((px as f32 + 0.5) - cx).abs() - hx;
                let ox = dx.max(0.0);
                let oy = dy.max(0.0);
                let dist = (ox * ox + oy * oy).sqrt() + dx.max(dy).min(0.0) - rad;
                let cov = 0.5 - dist;
                if cov > 0.0 {
                    self.blend_aa(px, py, rgba, cov);
                }
            }
        }
    }

    pub fn stroke_rounded_rect(
        &mut self,
        x: i32,
        y: i32,
        w: i32,
        h: i32,
        r: i32,
        thickness: f32,
        rgba: [u8; 4],
    ) {
        if w <= 0 || h <= 0 || rgba[3] == 0 {
            return;
        }
        let rad = r.max(0).min(w / 2).min(h / 2) as f32;
        let half_t = (thickness * 0.5).max(0.5);
        let pad = half_t.ceil() as i32 + 1;
        let x0 = (x - pad).max(0);
        let y0 = (y - pad).max(0);
        let x1 = (x + w + pad).min(self.width as i32);
        let y1 = (y + h + pad).min(self.height as i32);
        let cx = x as f32 + w as f32 * 0.5;
        let cy = y as f32 + h as f32 * 0.5;
        let hx = w as f32 * 0.5 - rad;
        let hy = h as f32 * 0.5 - rad;

        for py in y0..y1 {
            let dy = ((py as f32 + 0.5) - cy).abs() - hy;
            for px in x0..x1 {
                let dx = ((px as f32 + 0.5) - cx).abs() - hx;
                let ox = dx.max(0.0);
                let oy = dy.max(0.0);
                let dist = (ox * ox + oy * oy).sqrt() + dx.max(dy).min(0.0) - rad;
                let edge = dist.abs() - half_t;
                let cov = 0.5 - edge;
                if cov > 0.0 {
                    self.blend_aa(px, py, rgba, cov);
                }
            }
        }
    }

    /// Anti-aliased filled circle.
    pub fn fill_circle(&mut self, cx: i32, cy: i32, r: i32, rgba: [u8; 4]) {
        if r <= 0 || rgba[3] == 0 {
            return;
        }
        let rf = r as f32;
        let x0 = (cx - r - 1).max(0);
        let y0 = (cy - r - 1).max(0);
        let x1 = (cx + r + 1).min(self.width as i32 - 1);
        let y1 = (cy + r + 1).min(self.height as i32 - 1);
        for py in y0..=y1 {
            let dy = py as f32 - cy as f32;
            for px in x0..=x1 {
                let dx = px as f32 - cx as f32;
                let d = (dx * dx + dy * dy).sqrt();
                let cov = rf + 0.5 - d;
                if cov > 0.0 {
                    self.blend_aa(px, py, rgba, cov);
                }
            }
        }
    }

    /// Anti-aliased ring (annulus).
    pub fn fill_ring(&mut self, cx: i32, cy: i32, inner_r: f32, outer_r: f32, rgba: [u8; 4]) {
        if outer_r <= inner_r || rgba[3] == 0 {
            return;
        }
        let pad = outer_r.ceil() as i32 + 2;
        let x0 = (cx - pad).max(0);
        let y0 = (cy - pad).max(0);
        let x1 = (cx + pad).min(self.width as i32 - 1);
        let y1 = (cy + pad).min(self.height as i32 - 1);
        for py in y0..=y1 {
            let dy = py as f32 - cy as f32;
            for px in x0..=x1 {
                let dx = px as f32 - cx as f32;
                let d = (dx * dx + dy * dy).sqrt();
                let cov_out = outer_r + 0.5 - d;
                let cov_in = d - (inner_r - 0.5);
                let cov = cov_out.min(cov_in);
                if cov > 0.0 {
                    self.blend_aa(px, py, rgba, cov);
                }
            }
        }
    }

    pub fn draw_line(&mut self, x0: i32, y0: i32, x1: i32, y1: i32, thickness: i32, rgba: [u8; 4]) {
        let steps = (x1 - x0).abs().max((y1 - y0).abs()).max(1);
        let r = (thickness / 2).max(1);
        for i in 0..=steps {
            let t = i as f32 / steps as f32;
            let px = (x0 as f32 + (x1 - x0) as f32 * t).round() as i32;
            let py = (y0 as f32 + (y1 - y0) as f32 * t).round() as i32;
            if thickness <= 1 {
                self.set_pixel(px, py, rgba);
            } else {
                self.fill_circle(px, py, r, rgba);
            }
        }
    }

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
            let py = y + row;
            if py < 0 || py >= self.height as i32 {
                continue;
            }
            let c = lerp_rgba(top, bottom, row as f32 / denom);
            self.fill_rect(x, py, w, 1, c);
        }
    }

    pub fn measure_text_width(text: &str, scale: i32) -> i32 {
        let s = scale.max(1);
        let n = text.chars().count() as i32;
        if n == 0 {
            0
        } else {
            n * (FONT_W + 1) * s - s
        }
    }

    pub fn fit_scale(text: &str, max_width: i32, preferred: i32) -> i32 {
        let mut s = preferred.max(1);
        while s > 1 && Self::measure_text_width(text, s) > max_width {
            s -= 1;
        }
        s
    }

    pub fn draw_text(&mut self, x: i32, y: i32, text: &str, scale: i32, rgba: [u8; 4]) {
        let s = scale.max(1);
        let mut cx = x;
        for ch in text.chars() {
            let g = glyph_5x7(ch);
            for (row, &bits) in g.iter().enumerate() {
                for col in 0..FONT_W {
                    if (bits >> (FONT_W - 1 - col)) & 1 == 1 {
                        self.fill_rect(cx + col * s, y + row as i32 * s, s, s, rgba);
                    }
                }
            }
            cx += (FONT_W + 1) * s;
        }
    }

    pub fn draw_text_clipped(
        &mut self,
        x: i32,
        y: i32,
        text: &str,
        scale: i32,
        max_w: i32,
        rgba: [u8; 4],
    ) {
        let s = scale.max(1);
        let char_w = (FONT_W + 1) * s;
        let max_chars = ((max_w + s) / char_w).max(0) as usize;
        if text.chars().count() <= max_chars {
            self.draw_text(x, y, text, s, rgba);
            return;
        }
        if max_chars <= 3 {
            let truncated: String = text.chars().take(max_chars).collect();
            self.draw_text(x, y, &truncated, s, rgba);
            return;
        }
        let mut truncated: String = text.chars().take(max_chars - 2).collect();
        truncated.push_str("..");
        self.draw_text(x, y, &truncated, s, rgba);
    }

    pub fn draw_text_centered(&mut self, y: i32, text: &str, scale: i32, rgba: [u8; 4]) {
        let w = Self::measure_text_width(text, scale);
        self.draw_text((self.width as i32 - w) / 2, y, text, scale, rgba);
    }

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
        let ant_t = (s / 28).max(2);

        self.draw_line(
            cx - head_r * 45 / 100,
            head_y - head_r * 78 / 100,
            cx - head_r * 72 / 100,
            head_y - head_r * 130 / 100,
            ant_t,
            body,
        );
        self.draw_line(
            cx + head_r * 45 / 100,
            head_y - head_r * 78 / 100,
            cx + head_r * 72 / 100,
            head_y - head_r * 130 / 100,
            ant_t,
            body,
        );

        self.fill_circle(cx, head_y, head_r, body);
        let gap_h = (s / 28).max(2);
        self.fill_rect(cx - head_r - 2, head_y, head_r * 2 + 4, head_r + 2, bg);

        let eye_r = (head_r / 8).max(2);
        let eye_y = head_y - head_r * 42 / 100;
        let eye_ox = head_r * 42 / 100;
        self.fill_circle(cx - eye_ox, eye_y, eye_r, bg);
        self.fill_circle(cx + eye_ox, eye_y, eye_r, bg);

        let body_w = head_r * 2;
        let body_h = s * 42 / 100;
        let body_x = cx - head_r;
        let body_y = head_y + gap_h;
        let body_r = (s / 14).max(3);
        self.fill_rounded_rect(body_x, body_y, body_w, body_h, body_r, body);
        self.fill_rect(body_x, body_y, body_w, body_r, body);

        let arm_w = (s * 12 / 100).max(4);
        let arm_h = body_h * 74 / 100;
        let arm_gap = (s * 5 / 100).max(2);
        self.fill_rounded_rect(body_x - arm_gap - arm_w, body_y, arm_w, arm_h, arm_w / 2, body);
        self.fill_rounded_rect(body_x + body_w + arm_gap, body_y, arm_w, arm_h, arm_w / 2, body);

        let leg_w = (s * 12 / 100).max(4);
        let leg_h = (s * 18 / 100).max(6);
        let leg_y = body_y + body_h - leg_h / 3;
        let leg_ox = head_r * 42 / 100;
        self.fill_rounded_rect(cx - leg_ox - leg_w / 2, leg_y, leg_w, leg_h, leg_w / 2, body);
        self.fill_rounded_rect(cx + leg_ox - leg_w / 2, leg_y, leg_w, leg_h, leg_w / 2, body);
    }
}

pub fn lerp_rgba(a: [u8; 4], b: [u8; 4], t: f32) -> [u8; 4] {
    let t = t.clamp(0.0, 1.0);
    let m = |x: u8, y: u8| (x as f32 + (y as f32 - x as f32) * t).round() as u8;
    [m(a[0], b[0]), m(a[1], b[1]), m(a[2], b[2]), m(a[3], b[3])]
}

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
        ';' => [0b00000, 0b00100, 0b00100, 0b00000, 0b00100, 0b00100, 0b01000],
        '.' => [0b00000, 0b00000, 0b00000, 0b00000, 0b00000, 0b01100, 0b01100],
        ',' => [0b00000, 0b00000, 0b00000, 0b00000, 0b00100, 0b00100, 0b01000],
        '!' => [0b00100, 0b00100, 0b00100, 0b00100, 0b00100, 0b00000, 0b00100],
        '?' => [0b01110, 0b10001, 0b00001, 0b00110, 0b00100, 0b00000, 0b00100],
        '-' => [0b00000, 0b00000, 0b00000, 0b11111, 0b00000, 0b00000, 0b00000],
        '_' => [0b00000, 0b00000, 0b00000, 0b00000, 0b00000, 0b00000, 0b11111],
        '/' => [0b00001, 0b00010, 0b00010, 0b00100, 0b01000, 0b01000, 0b10000],
        '\\' => [0b10000, 0b01000, 0b01000, 0b00100, 0b00010, 0b00010, 0b00001],
        '(' => [0b00010, 0b00100, 0b01000, 0b01000, 0b01000, 0b00100, 0b00010],
        ')' => [0b01000, 0b00100, 0b00010, 0b00010, 0b00010, 0b00100, 0b01000],
        '[' => [0b01110, 0b01000, 0b01000, 0b01000, 0b01000, 0b01000, 0b01110],
        ']' => [0b01110, 0b00010, 0b00010, 0b00010, 0b00010, 0b00010, 0b01110],
        '+' => [0b00000, 0b00100, 0b00100, 0b11111, 0b00100, 0b00100, 0b00000],
        '=' => [0b00000, 0b00000, 0b11111, 0b00000, 0b11111, 0b00000, 0b00000],
        '<' => [0b00010, 0b00100, 0b01000, 0b10000, 0b01000, 0b00100, 0b00010],
        '>' => [0b01000, 0b00100, 0b00010, 0b00001, 0b00010, 0b00100, 0b01000],
        '#' => [0b01010, 0b11111, 0b01010, 0b01010, 0b11111, 0b01010, 0b00000],
        '%' => [0b11001, 0b11010, 0b00010, 0b00100, 0b01000, 0b01011, 0b10011],
        '&' => [0b01100, 0b10010, 0b10100, 0b01000, 0b10101, 0b10010, 0b01101],
        '*' => [0b00000, 0b00100, 0b10101, 0b01110, 0b10101, 0b00100, 0b00000],
        '@' => [0b01110, 0b10001, 0b10111, 0b10101, 0b10110, 0b10000, 0b01110],
        '"' => [0b01010, 0b01010, 0b00000, 0b00000, 0b00000, 0b00000, 0b00000],
        '\'' => [0b00100, 0b00100, 0b00000, 0b00000, 0b00000, 0b00000, 0b00000],
        '|' => [0b00100, 0b00100, 0b00100, 0b00100, 0b00100, 0b00100, 0b00100],
        ' ' => [0b00000; 7],
        _ => [0b00000; 7],
    }
}
