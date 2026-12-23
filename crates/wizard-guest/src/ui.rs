//! Interactive TouchWiz / Odin Mode guest desktop UI rendered straight to `/dev/fb0`.

use crate::canvas::{Canvas, FONT_H};
use crate::input::{
    GuestEvent, InputManager, KEY_1, KEY_2, KEY_3, KEY_4, KEY_BACK, KEY_ESC, KEY_HOME, KEY_POWER,
    key_name,
};
use crate::sysinfo::{FirmwareDiskInfo, KernelStats};
use std::time::{Duration, Instant};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Screen {
    Splash,
    Home,
    Firmware,
    OdinMode,
    Diagnostics,
}

#[derive(Debug, Clone, Copy)]
struct Rect {
    x: i32,
    y: i32,
    w: i32,
    h: i32,
}

impl Rect {
    fn contains(&self, px: i32, py: i32) -> bool {
        px >= self.x && py >= self.y && px < self.x + self.w && py < self.y + self.h
    }
}

struct Ripple {
    x: i32,
    y: i32,
    born: Instant,
}

struct HitTarget {
    rect: Rect,
    action: Screen,
}

struct TrailDot {
    x: i32,
    y: i32,
    born: Instant,
}

pub struct GuestUi {
    pub screen: Screen,
    boot_at: Instant,
    splash_done: bool,
    ripples: Vec<Ripple>,
    trail: Vec<TrailDot>,
    hit_targets: Vec<HitTarget>,
    has_seen_pointer: bool,
    pad_rect: Option<Rect>,
    pub last_transition: Option<String>,
}

impl GuestUi {
    pub fn new() -> Self {
        Self {
            screen: Screen::Splash,
            boot_at: Instant::now(),
            splash_done: false,
            ripples: Vec::new(),
            trail: Vec::new(),
            hit_targets: Vec::new(),
            has_seen_pointer: false,
            pad_rect: None,
            last_transition: None,
        }
    }

    /// Advances splash timer and prunes expired visual effects. Returns true if animation active.
    pub fn tick(&mut self, now: Instant) -> bool {
        if !self.splash_done && now.duration_since(self.boot_at) >= Duration::from_millis(1000) {
            self.splash_done = true;
            if self.screen == Screen::Splash {
                self.screen = Screen::Home;
                self.last_transition = Some("Splash -> Home".to_string());
                return true;
            }
        }
        let before_r = self.ripples.len();
        self.ripples
            .retain(|r| now.duration_since(r.born) < Duration::from_millis(550));
        let before_t = self.trail.len();
        self.trail
            .retain(|d| now.duration_since(d.born) < Duration::from_millis(1800));

        self.screen == Screen::Splash
            || self.screen == Screen::OdinMode
            || !self.ripples.is_empty()
            || !self.trail.is_empty()
            || before_r != self.ripples.len()
            || before_t != self.trail.len()
    }

    pub fn handle_event(&mut self, ev: GuestEvent, now: Instant) -> bool {
        match ev {
            GuestEvent::PointerMove { x, y } => {
                self.has_seen_pointer = true;
                if self.screen == Screen::Diagnostics
                    && self.pad_rect.is_some_and(|r| r.contains(x, y))
                {
                    self.trail.push(TrailDot { x, y, born: now });
                    if self.trail.len() > 80 {
                        self.trail.remove(0);
                    }
                }
                true
            }
            GuestEvent::PointerDown { x, y } => {
                self.has_seen_pointer = true;
                self.ripples.push(Ripple { x, y, born: now });
                if self.screen == Screen::Splash {
                    self.splash_done = true;
                    self.screen = Screen::Home;
                    self.last_transition = Some("tap -> Home".to_string());
                    return true;
                }
                if self.screen == Screen::Diagnostics
                    && self.pad_rect.is_some_and(|r| r.contains(x, y))
                {
                    self.trail.push(TrailDot { x, y, born: now });
                    return true;
                }
                for target in &self.hit_targets {
                    if target.rect.contains(x, y) {
                        let next = target.action;
                        if next != self.screen {
                            self.last_transition =
                                Some(format!("{:?} -> {:?}", self.screen, next));
                            self.screen = next;
                        }
                        break;
                    }
                }
                true
            }
            GuestEvent::PointerUp => true,
            GuestEvent::KeyPress { code } => {
                match code {
                    KEY_HOME | KEY_ESC | KEY_BACK => {
                        self.splash_done = true;
                        self.screen = Screen::Home;
                        self.last_transition = Some(format!("{} -> Home", key_name(code)));
                    }
                    KEY_POWER => {
                        self.splash_done = true;
                        self.screen = match self.screen {
                            Screen::OdinMode => Screen::Home,
                            _ => Screen::OdinMode,
                        };
                    }
                    KEY_1 => {
                        self.splash_done = true;
                        self.screen = Screen::Home;
                    }
                    KEY_2 => {
                        self.splash_done = true;
                        self.screen = Screen::Firmware;
                    }
                    KEY_3 => {
                        self.splash_done = true;
                        self.screen = Screen::OdinMode;
                    }
                    KEY_4 => {
                        self.splash_done = true;
                        self.screen = Screen::Diagnostics;
                    }
                    _ => {}
                }
                true
            }
        }
    }

    pub fn render(
        &mut self,
        canvas: &mut Canvas,
        fw: &FirmwareDiskInfo,
        stats: &KernelStats,
        input: &InputManager,
        now: Instant,
    ) {
        self.hit_targets.clear();
        self.pad_rect = None;

        match self.screen {
            Screen::Splash => self.render_splash(canvas, fw, stats),
            Screen::Home => self.render_home(canvas, fw, stats),
            Screen::Firmware => self.render_firmware(canvas, fw, stats),
            Screen::OdinMode => self.render_odin(canvas, fw, now),
            Screen::Diagnostics => self.render_diagnostics(canvas, fw, stats, input, now),
        }

        // Live touch ripple rings and cursor reticle on top of every interactive screen.
        for ripple in &self.ripples {
            let age = now.duration_since(ripple.born).as_secs_f32() / 0.55;
            if age < 1.0 {
                let r = 10.0 + age * 38.0;
                let a = ((1.0 - age) * 220.0) as u8;
                canvas.fill_ring(ripple.x, ripple.y, r - 2.5, r, [255, 255, 255, a]);
                canvas.fill_ring(ripple.x, ripple.y, r * 0.5, r * 0.5 + 1.5, [110, 224, 255, a / 2]);
            }
        }

        if self.has_seen_pointer && self.screen != Screen::Splash {
            let cx = input.cursor_x;
            let cy = input.cursor_y;
            let fill = if input.pointer_down {
                [80, 220, 255, 190]
            } else {
                [255, 255, 255, 165]
            };
            canvas.fill_circle(cx, cy, 7, [0, 0, 0, 110]);
            canvas.fill_ring(cx, cy, 5.5, 8.0, [255, 255, 255, 235]);
            canvas.fill_circle(cx, cy, 3, fill);
        }
    }

    fn render_status_bar(&self, canvas: &mut Canvas, stats: &KernelStats) {
        let w = canvas.width as i32;
        let h = canvas.height as i32;
        let bar_h = (h / 24).clamp(24, 38);
        canvas.fill_rect(0, 0, w, bar_h, [0, 0, 0, 255]);
        canvas.fill_rect(0, bar_h - 1, w, 1, [255, 255, 255, 28]);

        let scale = (bar_h / 15).clamp(1, 2);
        let ty = (bar_h - FONT_H * scale) / 2;
        let margin = (w / 32).max(10);

        let clock = format!("UP {}", stats.uptime_clock());
        canvas.draw_text(margin, ty, &clock, scale, [242, 246, 252, 255]);

        let tag = "ARM64 / QEMU";
        let tag_w = Canvas::measure_text_width(tag, scale);
        canvas.draw_text((w - tag_w) / 2, ty, tag, scale, [120, 206, 255, 235]);

        // Signal bars
        let sig_x = w - margin - 44;
        for i in 0..4 {
            let bh = 5 + i * 3;
            let bx = sig_x + i * 5;
            let by = bar_h - (bar_h - 16) / 2 - bh;
            canvas.fill_rect(bx, by, 3, bh, [235, 244, 252, 240]);
        }

        // Green TouchWiz battery
        let bat_x = w - margin - 20;
        let bat_h = 12;
        let bat_y = (bar_h - bat_h) / 2;
        canvas.stroke_rect(bat_x, bat_y, 18, bat_h, 1, [240, 248, 255, 235]);
        canvas.fill_rect(bat_x + 18, bat_y + 3, 2, 6, [240, 248, 255, 235]);
        canvas.fill_rect(bat_x + 2, bat_y + 2, 13, bat_h - 4, [72, 224, 98, 255]);
    }

    fn render_splash(&self, canvas: &mut Canvas, fw: &FirmwareDiskInfo, stats: &KernelStats) {
        let w = canvas.width as i32;
        let h = canvas.height as i32;
        canvas.clear([0, 0, 0, 255]);

        let cx = w / 2;
        let cy = h * 45 / 100;
        let halo_r = (w * 38 / 100).max(40);
        canvas.fill_circle(cx, cy, halo_r, [24, 88, 176, 70]);
        canvas.fill_circle(cx, cy, halo_r * 70 / 100, [48, 132, 232, 55]);
        canvas.fill_ring(cx, cy, halo_r as f32 * 0.90, halo_r as f32 * 0.94, [110, 184, 255, 90]);

        let max_w = w - 32;
        let brand = "SAMSUNG";
        let bs = Canvas::fit_scale(brand, max_w, (w / 76).clamp(3, 8));
        let by = cy - FONT_H * bs / 2 - 22;
        canvas.draw_text_centered(by, brand, bs, [248, 250, 255, 255]);

        let model = &fw.model;
        let ms = Canvas::fit_scale(model, max_w, (w / 140).clamp(2, 5));
        canvas.draw_text_centered(by + (FONT_H + 8) * bs, model, ms, [180, 214, 250, 255]);

        let ktext = &stats.version_short;
        let ks = Canvas::fit_scale(ktext, max_w, 2);
        canvas.draw_text_centered(by + (FONT_H + 8) * bs + (FONT_H + 8) * ms, ktext, ks, [112, 152, 196, 255]);

        let foot_y = h - 76;
        canvas.draw_android_robot(w / 2, foot_y - 34, 42, [126, 204, 68, 255], [0, 0, 0, 255]);
        canvas.draw_text_centered(foot_y, "Powered by android", 2, [202, 212, 224, 255]);
    }

    fn render_home(&mut self, canvas: &mut Canvas, fw: &FirmwareDiskInfo, stats: &KernelStats) {
        let w = canvas.width as i32;
        let h = canvas.height as i32;

        // Nature UX blue sky -> emerald water gradient wallpaper
        canvas.fill_gradient_v(0, 0, w, h * 58 / 100, [24, 134, 214, 255], [22, 168, 196, 255]);
        canvas.fill_gradient_v(0, h * 58 / 100, w, h - h * 58 / 100, [22, 168, 196, 255], [16, 118, 92, 255]);

        // Soft ambient sunlight glow and concentric water ripples
        canvas.fill_circle(w * 20 / 100, h * 22 / 100, w / 3, [190, 240, 255, 28]);
        let rcx = w * 66 / 100;
        let rcy = h * 52 / 100;
        for i in 1..=5 {
            let r = (w * i / 7) as f32;
            let a = (38 - i * 6).max(8) as u8;
            canvas.fill_ring(rcx, rcy, r, r + 3.0, [205, 248, 255, a]);
        }

        self.render_status_bar(canvas, stats);

        let bar_h = (h / 24).clamp(24, 38);
        let margin = (w / 22).max(16);
        let card_w = w - margin * 2;

        // TouchWiz Glass Clock + Weather Card
        let card_y = bar_h + (h / 30).max(18);
        let card_h = (h * 19 / 100).clamp(112, 162);
        canvas.fill_rounded_rect(margin, card_y, card_w, card_h, 18, [10, 28, 48, 118]);
        canvas.stroke_rounded_rect(margin, card_y, card_w, card_h, 18, 1.5, [255, 255, 255, 62]);
        canvas.fill_rounded_rect(margin + 2, card_y + 2, card_w - 4, card_h / 3, 14, [255, 255, 255, 18]);

        let clock = stats.uptime_clock();
        let cs = Canvas::fit_scale(&clock, card_w * 58 / 100, (w / 72).clamp(3, 6));
        let cx = margin + 22;
        let cy = card_y + 22;
        canvas.draw_text(cx, cy, &clock, cs, [250, 252, 255, 255]);

        let model_y = cy + FONT_H * cs + 14;
        let model_line = if fw.model_name.is_empty() {
            format!("MODEL: {}", fw.model_code)
        } else {
            format!("{} / {}", fw.model_code, fw.model_name)
        };
        canvas.draw_text_clipped(cx, model_y, &model_line, 2, card_w * 64 / 100, [186, 228, 255, 255]);

        let fw_badge = if fw.valid_header {
            format!("WIZARDFW {} {}", fw.odin_slot, fw.architecture)
        } else {
            "LIVE LINUX 6.12".to_string()
        };
        let badge_y = model_y + 22;
        let badge_color = if fw.valid_header {
            [42, 186, 112, 210]
        } else {
            [40, 134, 214, 210]
        };
        let bw = (Canvas::measure_text_width(&fw_badge, 1) + 18).min(card_w * 64 / 100);
        canvas.fill_rounded_rect(cx, badge_y, bw, 18, 9, badge_color);
        canvas.draw_text_clipped(cx + 9, badge_y + 5, &fw_badge, 1, bw - 14, [255, 255, 255, 255]);

        // Weather sun + cloud icon on right side of card
        let wx = margin + card_w * 80 / 100;
        let wy = card_y + card_h * 40 / 100;
        let sr = (card_h / 6).clamp(16, 26);
        canvas.fill_circle(wx, wy, sr, [255, 214, 72, 255]);
        canvas.fill_circle(wx + sr * 4 / 10, wy + sr * 5 / 10, sr * 7 / 10, [242, 248, 255, 245]);
        canvas.fill_circle(wx - sr * 3 / 10, wy + sr * 6 / 10, sr * 6 / 10, [232, 244, 255, 245]);
        let wlbl = format!("{} CORE", stats.cpu_cores);
        let wl = Canvas::measure_text_width(&wlbl, 1);
        canvas.draw_text(wx - wl / 2, card_y + card_h * 74 / 100, &wlbl, 1, [244, 250, 255, 255]);

        // 2x2 Interactive App Grid
        let dock_h = (h * 11 / 100).clamp(64, 96);
        let dock_y = h - dock_h;
        let grid_top = card_y + card_h + (h / 24).max(20);
        let grid_bot = dock_y - 34;
        let grid_h = (grid_bot - grid_top).max(160);
        let col_w = card_w / 2;
        let row_h = grid_h / 2;
        let icon_s = (col_w * 48 / 100).min(row_h * 60 / 100).clamp(64, 108);

        let apps: [(&str, [u8; 4], [u8; 4], Screen, u8); 4] = [
            ("Firmware", [24, 134, 218, 255], [14, 86, 158, 255], Screen::Firmware, 0),
            ("Odin Mode", [232, 82, 58, 255], [164, 34, 28, 255], Screen::OdinMode, 1),
            ("Kernel", [38, 168, 112, 255], [18, 108, 72, 255], Screen::Diagnostics, 2),
            ("Touch Pad", [124, 92, 224, 255], [76, 48, 156, 255], Screen::Diagnostics, 3),
        ];

        for (i, (label, c_top, c_bot, target, kind)) in apps.iter().enumerate() {
            let col = (i % 2) as i32;
            let row = (i / 2) as i32;
            let cell_x = margin + col * col_w;
            let cell_y = grid_top + row * row_h;
            let ix = cell_x + (col_w - icon_s) / 2;
            let iy = cell_y + (row_h - icon_s - 28) / 2;
            let rad = icon_s / 4;

            // Shadow + squircle icon body
            canvas.fill_rounded_rect(ix + 2, iy + 5, icon_s, icon_s, rad, [0, 0, 0, 82]);
            canvas.fill_rounded_rect(ix, iy, icon_s, icon_s, rad, *c_top);
            canvas.fill_rounded_rect(ix + 2, iy + icon_s / 2, icon_s - 4, icon_s / 2 - 2, rad - 2, *c_bot);
            canvas.fill_rounded_rect(ix + 4, iy + 4, icon_s - 8, icon_s / 3, rad / 2, [255, 255, 255, 58]);
            canvas.stroke_rounded_rect(ix, iy, icon_s, icon_s, rad, 1.5, [255, 255, 255, 95]);

            draw_app_glyph(canvas, ix + icon_s / 2, iy + icon_s / 2, icon_s, *kind);

            let ls = Canvas::fit_scale(label, col_w - 12, 2);
            let lw = Canvas::measure_text_width(label, ls);
            let lx = cell_x + (col_w - lw) / 2;
            let ly = iy + icon_s + 10;
            canvas.draw_text(lx + 1, ly + 1, label, ls, [0, 0, 0, 150]);
            canvas.draw_text(lx, ly, label, ls, [250, 252, 255, 255]);

            self.hit_targets.push(HitTarget {
                rect: Rect { x: cell_x + 4, y: cell_y + 4, w: col_w - 8, h: row_h - 8 },
                action: *target,
            });
        }

        // Page indicator dots
        let dot_y = dock_y - 16;
        for i in -1..=1 {
            let a = if i == 0 { 240 } else { 95 };
            canvas.fill_circle(w / 2 + i * 16, dot_y, if i == 0 { 4 } else { 3 }, [255, 255, 255, a]);
        }

        self.render_dock(canvas, dock_y, dock_h, Screen::Home);
    }

    fn render_dock(&mut self, canvas: &mut Canvas, dock_y: i32, dock_h: i32, active: Screen) {
        let w = canvas.width as i32;
        canvas.fill_rect(0, dock_y, w, dock_h, [8, 16, 26, 210]);
        canvas.fill_rect(0, dock_y, w, 1, [255, 255, 255, 72]);

        let items: [(&str, [u8; 4], Screen); 4] = [
            ("Home", [42, 168, 232, 255], Screen::Home),
            ("FW", [48, 196, 128, 255], Screen::Firmware),
            ("Odin", [232, 76, 58, 255], Screen::OdinMode),
            ("Diag", [148, 108, 240, 255], Screen::Diagnostics),
        ];

        let cell_w = w / 4;
        for (i, (label, color, target)) in items.iter().enumerate() {
            let cx = i as i32 * cell_w;
            let pill_w = (cell_w - 18).max(40);
            let pill_h = (dock_h - 20).clamp(32, 54);
            let px = cx + (cell_w - pill_w) / 2;
            let py = dock_y + (dock_h - pill_h) / 2;

            let is_active = *target == active;
            let bg = if is_active {
                [color[0], color[1], color[2], 235]
            } else {
                [255, 255, 255, 26]
            };
            canvas.fill_rounded_rect(px, py, pill_w, pill_h, 12, bg);
            if is_active {
                canvas.stroke_rounded_rect(px, py, pill_w, pill_h, 12, 1.5, [255, 255, 255, 160]);
            }
            let ls = Canvas::fit_scale(label, pill_w - 8, 2);
            let lw = Canvas::measure_text_width(label, ls);
            canvas.draw_text(
                px + (pill_w - lw) / 2,
                py + (pill_h - FONT_H * ls) / 2,
                label,
                ls,
                [248, 252, 255, 255],
            );

            self.hit_targets.push(HitTarget {
                rect: Rect { x: cx, y: dock_y, w: cell_w, h: dock_h },
                action: *target,
            });
        }
    }

    fn render_app_header(&mut self, canvas: &mut Canvas, title: &str, stats: &KernelStats) -> i32 {
        let w = canvas.width as i32;
        let h = canvas.height as i32;
        self.render_status_bar(canvas, stats);
        let sb_h = (h / 24).clamp(24, 38);
        let bar_h = 52;
        canvas.fill_rect(0, sb_h, w, bar_h, [18, 34, 54, 255]);
        canvas.fill_rect(0, sb_h + bar_h - 2, w, 2, [58, 152, 232, 255]);

        // Back button hit area
        canvas.fill_rounded_rect(12, sb_h + 10, 84, 32, 8, [255, 255, 255, 32]);
        canvas.draw_text(22, sb_h + 19, "< Back", 2, [242, 248, 255, 255]);
        self.hit_targets.push(HitTarget {
            rect: Rect { x: 0, y: sb_h, w: 108, h: bar_h },
            action: Screen::Home,
        });

        let ts = Canvas::fit_scale(title, w - 132, 2);
        canvas.draw_text(114, sb_h + (bar_h - FONT_H * ts) / 2, title, ts, [250, 252, 255, 255]);
        sb_h + bar_h
    }

    fn render_firmware(&mut self, canvas: &mut Canvas, fw: &FirmwareDiskInfo, stats: &KernelStats) {
        let w = canvas.width as i32;
        let h = canvas.height as i32;
        canvas.fill_gradient_v(0, 0, w, h, [14, 22, 34, 255], [10, 14, 22, 255]);

        let top = self.render_app_header(canvas, "Firmware Inspector", stats);
        let dock_h = (h * 11 / 100).clamp(64, 96);
        let dock_y = h - dock_h;
        let margin = 16;
        let card_w = w - margin * 2;
        let mut y = top + 16;

        // Status banner
        let (banner_bg, banner_txt) = if fw.valid_header {
            ([24, 128, 76, 255], "WIZARDFW /dev/vda VERIFIED")
        } else if fw.vda_present {
            ([148, 96, 24, 255], "/dev/vda RAW (NO WIZARDFW)")
        } else {
            ([64, 78, 98, 255], "NO /dev/vda DISK ATTACHED")
        };
        canvas.fill_rounded_rect(margin, y, card_w, 40, 10, banner_bg);
        let bs = Canvas::fit_scale(banner_txt, card_w - 24, 2);
        let bw = Canvas::measure_text_width(banner_txt, bs);
        canvas.draw_text(margin + (card_w - bw) / 2, y + (40 - FONT_H * bs) / 2, banner_txt, bs, [255, 255, 255, 255]);
        y += 54;

        // Metadata card
        let model_display = if fw.model_name.is_empty() {
            fw.model_code.clone()
        } else {
            format!("{} ({})", fw.model_code, fw.model_name)
        };
        let rows: [(&str, String); 7] = [
            ("MODEL", model_display),
            ("FILE", fw.file_name.clone()),
            ("FORMAT", fw.format.clone()),
            ("MD5", fw.md5_status.clone()),
            ("SLOT / ARCH", format!("{} / {}", fw.odin_slot, fw.architecture)),
            ("PDA / CSC", format!("{} / {}", fw.pda, fw.csc)),
            ("VDA SIZE", format!("{} KB", fw.vda_size_bytes / 1024)),
        ];
        let row_h = 30;
        let card_h = rows.len() as i32 * row_h + 14;
        canvas.fill_rounded_rect(margin, y, card_w, card_h, 12, [22, 34, 52, 255]);
        canvas.stroke_rounded_rect(margin, y, card_w, card_h, 12, 1.0, [88, 134, 184, 90]);

        for (idx, (k, v)) in rows.iter().enumerate() {
            let ry = y + 7 + idx as i32 * row_h;
            canvas.draw_text(margin + 14, ry + 8, k, 2, [132, 182, 228, 255]);
            canvas.draw_text_clipped(margin + 160, ry + 8, v, 2, card_w - 174, [242, 248, 255, 255]);
            if idx + 1 < rows.len() {
                canvas.fill_rect(margin + 12, ry + row_h - 1, card_w - 24, 1, [255, 255, 255, 20]);
            }
        }
        y += card_h + 16;

        // Partitions / raw preview section
        canvas.draw_text(margin, y, "PARTITIONS / PAYLOAD", 2, [142, 196, 248, 255]);
        y += 24;

        let list_h = (dock_y - y - 14).max(80);
        canvas.fill_rounded_rect(margin, y, card_w, list_h, 12, [18, 28, 44, 255]);
        canvas.stroke_rounded_rect(margin, y, card_w, list_h, 12, 1.0, [88, 134, 184, 70]);

        let lines: &[String] = if !fw.partitions.is_empty() {
            &fw.partitions
        } else {
            &fw.raw_lines
        };
        let mut ly = y + 12;
        for (i, line) in lines.iter().enumerate() {
            if ly + 22 > y + list_h - 8 {
                break;
            }
            let prefix = if !fw.partitions.is_empty() {
                format!("{:02}. {}", i + 1, line)
            } else {
                line.clone()
            };
            canvas.draw_text_clipped(margin + 14, ly, &prefix, 2, card_w - 28, [224, 236, 248, 255]);
            ly += 24;
        }

        self.render_dock(canvas, dock_y, dock_h, Screen::Firmware);
    }

    fn render_odin(&mut self, canvas: &mut Canvas, fw: &FirmwareDiskInfo, now: Instant) {
        let w = canvas.width as i32;
        let h = canvas.height as i32;
        let bg = [0, 0, 0, 255];
        canvas.clear(bg);

        let margin = 20;
        let max_w = w - margin * 2;
        let red = [238, 48, 36, 255];
        let white = [242, 246, 250, 255];
        let grey = [164, 176, 188, 255];
        let blue_grey = [126, 172, 212, 255];
        let teal = [0, 188, 216, 255];
        let cyan = [56, 216, 250, 255];
        let soft_cyan = [152, 230, 248, 255];

        let mut y = 26;
        let hs = Canvas::fit_scale("ODIN MODE", max_w, 3);
        canvas.draw_text(margin, y, "ODIN MODE", hs, red);
        y += (FONT_H + 8) * hs;

        let product_line = if fw.model_name.is_empty() {
            format!("PRODUCT NAME: {}", fw.model_code)
        } else {
            format!("PRODUCT: {} {}", fw.model_code, fw.model_name)
        };
        let info_lines = [
            (product_line, white),
            ("CURRENT BINARY: Samsung Official".to_string(), white),
            (format!("SLOT: {}  ARCH: {}", fw.odin_slot, fw.architecture), white),
            (format!("MD5 STATUS: {}", fw.md5_status), white),
            ("SECURE DOWNLOAD : ENABLE".to_string(), blue_grey),
            (format!("AP: {}", fw.pda), grey),
        ];
        for (line, color) in &info_lines {
            let s = Canvas::fit_scale(line, max_w, 2);
            canvas.draw_text_clipped(margin, y, line, s, max_w, *color);
            y += (FONT_H + 5) * s;
        }

        // Teal Android robot with white download arrow
        let robot_size = (w * 44 / 100).min(h * 34 / 100).max(96);
        let robot_cx = w / 2;
        let robot_cy = (h * 52 / 100).max(y + robot_size / 2 + 12);
        canvas.draw_android_robot(robot_cx, robot_cy, robot_size, teal, bg);

        let arrow_y = robot_cy + robot_size * 2 / 100;
        let arrow_w = (robot_size / 14).max(6);
        let arrow_h = (robot_size / 10).max(12);
        canvas.fill_rect(robot_cx - arrow_w / 2, arrow_y, arrow_w, arrow_h, [240, 252, 255, 255]);
        let head_half = arrow_w + (robot_size / 26).max(5);
        for row in 0..=head_half {
            let span = head_half - row;
            canvas.fill_rect(robot_cx - span, arrow_y + arrow_h + row, span * 2 + 1, 1, [240, 252, 255, 255]);
        }

        let dl_y = robot_cy + robot_size * 46 / 100 + 14;
        let ds = Canvas::fit_scale("Downloading...", max_w, 4);
        canvas.draw_text_centered(dl_y, "Downloading...", ds, cyan);

        let warn_y = dl_y + (FONT_H + 7) * ds;
        let ws = Canvas::fit_scale("Do not turn off target!!", max_w, 2);
        canvas.draw_text_centered(warn_y, "Do not turn off target!!", ws, soft_cyan);

        // Animated progress bar rail
        let bar_w = w * 68 / 100;
        let bar_h = 10;
        let bar_x = (w - bar_w) / 2;
        let bar_y = h - 108;
        canvas.fill_rounded_rect(bar_x, bar_y, bar_w, bar_h, 5, [24, 36, 46, 255]);
        let phase = (now.duration_since(self.boot_at).as_millis() / 35) % 100;
        let seg_w = bar_w / 4;
        let seg_x = bar_x + ((bar_w - seg_w) * phase as i32) / 100;
        canvas.fill_rounded_rect(seg_x, bar_y, seg_w, bar_h, 5, teal);

        // Clickable bottom bar to return Home
        let exit_h = 72;
        let exit_y = h - exit_h;
        canvas.fill_rect(0, exit_y, w, exit_h, [14, 20, 26, 255]);
        canvas.fill_rect(0, exit_y, w, 1, [64, 108, 128, 255]);
        canvas.draw_text_centered(exit_y + 28, "TAP HERE FOR HOME", 2, [196, 224, 238, 255]);
        self.hit_targets.push(HitTarget {
            rect: Rect { x: 0, y: exit_y, w, h: exit_h },
            action: Screen::Home,
        });
    }

    fn render_diagnostics(
        &mut self,
        canvas: &mut Canvas,
        fw: &FirmwareDiskInfo,
        stats: &KernelStats,
        input: &InputManager,
        now: Instant,
    ) {
        let w = canvas.width as i32;
        let h = canvas.height as i32;
        canvas.fill_gradient_v(0, 0, w, h, [14, 20, 30, 255], [8, 12, 18, 255]);

        let top = self.render_app_header(canvas, "Kernel & Live Input", stats);
        let dock_h = (h * 11 / 100).clamp(64, 96);
        let dock_y = h - dock_h;
        let margin = 16;
        let card_w = w - margin * 2;
        let mut y = top + 14;

        // Kernel card
        let kh = 148;
        canvas.fill_rounded_rect(margin, y, card_w, kh, 12, [20, 30, 46, 255]);
        canvas.stroke_rounded_rect(margin, y, card_w, kh, 12, 1.0, [68, 168, 128, 110]);
        canvas.draw_text(margin + 14, y + 12, "KERNEL TELEMETRY", 2, [96, 224, 164, 255]);
        canvas.draw_text_clipped(margin + 14, y + 36, &stats.version_full, 1, card_w - 28, [212, 228, 244, 255]);
        canvas.draw_text(
            margin + 14,
            y + 56,
            &format!("ARCH: {}  CORES: {}", stats.cpu_arch, stats.cpu_cores),
            2,
            [236, 244, 252, 255],
        );
        let used = stats.mem_used_mb();
        let total = stats.mem_total_mb().max(1);
        canvas.draw_text(
            margin + 14,
            y + 80,
            &format!("MEM: {} / {} MB", used, total),
            2,
            [236, 244, 252, 255],
        );
        let mb_w = card_w - 28;
        canvas.fill_rounded_rect(margin + 14, y + 102, mb_w, 10, 5, [36, 52, 72, 255]);
        let fill_w = ((used as f32 / total as f32) * mb_w as f32).round() as i32;
        canvas.fill_rounded_rect(margin + 14, y + 102, fill_w.clamp(6, mb_w), 10, 5, [58, 206, 134, 255]);
        canvas.draw_text_clipped(margin + 14, y + 122, &fw.summary_line(), 1, card_w - 28, [160, 198, 228, 255]);
        y += kh + 14;

        // Live evdev input card
        let ih = 152;
        canvas.fill_rounded_rect(margin, y, card_w, ih, 12, [22, 28, 46, 255]);
        canvas.stroke_rounded_rect(margin, y, card_w, ih, 12, 1.0, [132, 108, 232, 120]);
        canvas.draw_text(
            margin + 14,
            y + 12,
            &format!("EVDEV INPUT ({} DEVS)", input.device_count()),
            2,
            [184, 158, 255, 255],
        );
        let coords = format!(
            "X:{}  Y:{}  {}",
            input.cursor_x,
            input.cursor_y,
            if input.pointer_down { "DOWN" } else { "UP" }
        );
        canvas.draw_text(margin + 14, y + 36, &coords, 2, [246, 250, 255, 255]);
        let klabel = input.last_key.map(key_name).unwrap_or("NONE");
        let stats_line = format!(
            "TAPS:{}  EV:{}  KEY:{}",
            input.tap_count, input.event_count, klabel
        );
        canvas.draw_text_clipped(margin + 14, y + 60, &stats_line, 2, card_w - 28, [172, 218, 248, 255]);

        let mut dy = y + 86;
        let devs = input.device_summaries();
        if devs.is_empty() {
            canvas.draw_text_clipped(
                margin + 14,
                dy,
                "No /dev/input/event* nodes (check evdev driver)",
                1,
                card_w - 28,
                [248, 196, 110, 255],
            );
        } else {
            for dev in devs.iter().take(4) {
                canvas.draw_text_clipped(margin + 14, dy, dev, 1, card_w - 28, [198, 212, 232, 255]);
                dy += 14;
            }
        }
        y += ih + 14;

        // Interactive live Touch Pad canvas
        let pad_h = (dock_y - y - 14).max(96);
        let pad = Rect { x: margin, y, w: card_w, h: pad_h };
        self.pad_rect = Some(pad);
        canvas.fill_rounded_rect(pad.x, pad.y, pad.w, pad.h, 12, [12, 18, 28, 255]);
        canvas.stroke_rounded_rect(pad.x, pad.y, pad.w, pad.h, 12, 1.5, [64, 188, 242, 150]);

        // Subtle grid lines
        let step = 40;
        let mut gx = pad.x + step;
        while gx < pad.x + pad.w {
            canvas.fill_rect(gx, pad.y + 4, 1, pad.h - 8, [255, 255, 255, 16]);
            gx += step;
        }
        let mut gy = pad.y + step;
        while gy < pad.y + pad.h {
            canvas.fill_rect(pad.x + 4, gy, pad.w - 8, 1, [255, 255, 255, 16]);
            gy += step;
        }
        canvas.draw_text(pad.x + 12, pad.y + 10, "LIVE TOUCH PAD", 1, [118, 214, 248, 220]);

        for dot in &self.trail {
            let age = now.duration_since(dot.born).as_secs_f32() / 1.8;
            if age < 1.0 {
                let a = ((1.0 - age) * 230.0) as u8;
                canvas.fill_circle(dot.x, dot.y, 6, [64, 224, 255, a]);
            }
        }
        if pad.contains(input.cursor_x, input.cursor_y) {
            canvas.fill_rect(pad.x + 2, input.cursor_y, pad.w - 4, 1, [80, 220, 255, 95]);
            canvas.fill_rect(input.cursor_x, pad.y + 2, 1, pad.h - 4, [80, 220, 255, 95]);
        }

        self.render_dock(canvas, dock_y, dock_h, Screen::Diagnostics);
    }
}

fn draw_app_glyph(canvas: &mut Canvas, cx: i32, cy: i32, icon_s: i32, kind: u8) {
    let w = [250, 252, 255, 245];
    let r = (icon_s / 5).max(12);
    match kind {
        // TouchWiz rounded app icons look cleaner when inner chip matches dark blue base
        0 => {
            canvas.fill_rounded_rect(cx - r, cy - r, r * 2, r * 2, 5, w);
            canvas.fill_rounded_rect(cx - r / 2, cy - r / 2, r, r, 3, [20, 118, 198, 255]);
            for off in [-r / 2, 0, r / 2] {
                canvas.fill_rect(cx + off - 2, cy - r - 6, 4, 6, w);
                canvas.fill_rect(cx + off - 2, cy + r, 4, 6, w);
                canvas.fill_rect(cx - r - 6, cy + off - 2, 6, 4, w);
                canvas.fill_rect(cx + r, cy + off - 2, 6, 4, w);
            }
        }
        // Odin download arrow glyph
        1 => {
            let sw = (r / 2).max(6);
            canvas.fill_rect(cx - sw / 2, cy - r, sw, r, w);
            let hw = r;
            for row in 0..=hw {
                let span = hw - row;
                canvas.fill_rect(cx - span, cy + row - 2, span * 2 + 1, 1, w);
            }
            canvas.fill_rect(cx - r, cy + r + 2, r * 2, 4, w);
        }
        // Kernel terminal prompt glyph
        2 => {
            canvas.draw_line(cx - r, cy - r / 2, cx - 2, cy, 4, w);
            canvas.draw_line(cx - r, cy + r / 2, cx - 2, cy, 4, w);
            canvas.fill_rect(cx + 2, cy + r / 2 - 2, r, 4, w);
        }
        // Touch Pad crosshair glyph
        _ => {
            canvas.fill_ring(cx, cy, r as f32 - 3.0, r as f32, w);
            canvas.fill_circle(cx, cy, 4, w);
            canvas.fill_rect(cx - r - 5, cy - 1, 6, 3, w);
            canvas.fill_rect(cx + r - 1, cy - 1, 6, 3, w);
            canvas.fill_rect(cx - 1, cy - r - 5, 3, 6, w);
            canvas.fill_rect(cx - 1, cy + r - 1, 3, 6, w);
        }
    }
}
