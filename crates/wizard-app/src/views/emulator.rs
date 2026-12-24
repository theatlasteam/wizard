use rune::{Color, Cursor, Drag, El, ImageFilter, Phase, ScrollSpec, TextStyle, col, el, row, text};
use rune_kit::{
    Badge, BadgeVariant, Button, ButtonSkin, ButtonVariant, ControlSize, Divider, Kit, ListRow,
    SegmentedControl, SegmentedMetrics,
};
use wizard_emu::{DevicePreset, DisplayMode};

use crate::format::{format_ram, preset_accent_color};
use crate::state::State;
use crate::theme::{BEZEL_PEBBLE, BEZEL_RIM, SAMSUNG_CYAN};
use crate::widgets::{section_heading, status_dot};

pub fn view(s: &State, k: &Kit) -> El {
    let preset = s.current_preset();

    row()
        .key("emulator-view")
        .w_full()
        .h_full()
        .min_h(0.0)
        .child(phone_stage(s, k, preset))
        .child(Divider::vertical().build(k))
        .child(inspector_panel(s, k, preset))
}

fn phone_stage(s: &State, k: &Kit, preset: &DevicePreset) -> El {
    let is_live = s.is_showing_live();
    let (src_w, src_h) = s.live_dims;
    let aspect = if src_w > 0 && src_h > 0 && (is_live || preset.model == "GT-S5360") {
        (src_w as f32 / src_h as f32).clamp(0.45, 0.9)
    } else {
        preset.aspect_ratio().clamp(0.45, 0.9)
    };

    // 360x480 logical for 240x320 gives an exact 3.0x integer scale at 2x HiDPI (--scale 2).
    let max_h = 520.0_f32;
    let max_w = 360.0_f32;
    let (screen_w, screen_h) = if max_h * aspect <= max_w {
        ((max_h * aspect).round(), max_h)
    } else {
        (max_w, (max_w / aspect).round())
    };
    let chassis_w = screen_w + 34.0;
    let led_active = s.display_mode != DisplayMode::PoweredOff || is_live;
    let filter = if src_w <= 320 {
        ImageFilter::Nearest
    } else {
        ImageFilter::Linear
    };

    let bezel_tint = preset_accent_color(preset.accent_rgb());
    let chassis_color = Color {
        r: (BEZEL_PEBBLE.r * 0.68 + bezel_tint.r * 0.32).min(1.0),
        g: (BEZEL_PEBBLE.g * 0.68 + bezel_tint.g * 0.32).min(1.0),
        b: (BEZEL_PEBBLE.b * 0.68 + bezel_tint.b * 0.32).min(1.0),
        a: 1.0,
    };

    let top_bezel = col()
        .w_full()
        .pt(16.0)
        .pb(11.0)
        .items_center()
        .gap(8.0)
        .child(
            row()
                .items_center()
                .justify_center()
                .gap(16.0)
                // Notification LED
                .child(
                    el().size(7.0, 7.0)
                        .radius(3.5)
                        .fill(if led_active {
                            SAMSUNG_CYAN
                        } else {
                            Color::srgb_u8(0x1E, 0x26, 0x33)
                        })
                        .border(1.0, Color { a: 0.32, ..BEZEL_RIM }),
                )
                // Proximity sensors
                .child(
                    row()
                        .gap(4.0)
                        .child(el().size(5.0, 5.0).radius(2.5).fill(Color::srgb_u8(0x0A, 0x0D, 0x12)))
                        .child(el().size(5.0, 5.0).radius(2.5).fill(Color::srgb_u8(0x0A, 0x0D, 0x12))),
                )
                // Earpiece speaker slot
                .child(
                    el().size(60.0, 5.0)
                        .radius(3.0)
                        .fill(Color::srgb_u8(0x0E, 0x11, 0x17))
                        .border(1.0, Color { a: 0.42, ..BEZEL_RIM }),
                )
                // Front camera lens
                .child(
                    el().size(11.0, 11.0)
                        .radius(5.5)
                        .fill(Color::srgb_u8(0x0B, 0x12, 0x1F))
                        .border(1.5, Color { a: 0.52, ..BEZEL_RIM })
                        .center()
                        .child(
                            el().size(4.0, 4.0)
                                .radius(2.0)
                                .fill(Color::srgba_u8(0x2B, 0x67, 0xA8, 0xE0)),
                        ),
                ),
        )
        .child(
            text("SAMSUNG")
                .font(TextStyle::new(11.5, 750.0).tracking(2.8))
                .color(Color::srgba_u8(0xCC, 0xDA, 0xEB, 0xE0))
                .single_line(),
        );

    let screen = el()
        .key("emu-framebuffer")
        .size(screen_w, screen_h)
        .radius(4.0)
        .fill(Color::srgb_u8(0, 0, 0))
        .border(1.0, Color::srgb_u8(6, 8, 12))
        .clip_rounded(4.0)
        .cursor(if s.emu.is_live_any() {
            Cursor::Pointer
        } else {
            Cursor::Default
        })
        .pixels(&s.fb_pixels)
        .image_filter(filter)
        .on_drag(move |s: &mut State, d: &mut Drag, tx| {
            let w = if d.w > 0.0 { d.w } else { screen_w };
            let h = if d.h > 0.0 { d.h } else { screen_h };
            let nx = (d.x / w).clamp(0.0, 1.0);
            let ny = (d.y / h).clamp(0.0, 1.0);
            match d.phase {
                Phase::Down => s.touch_screen(nx, ny, true),
                Phase::Move => {
                    s.touch_screen(nx, ny, true);
                    tx.instant();
                }
                Phase::Up => s.touch_screen(nx, ny, false),
            }
        });

    let bottom_bezel = row()
        .w_full()
        .pt(13.0)
        .pb(15.0)
        .px(18.0)
        .items_center()
        .justify_between()
        // Capacitive Menu key
        .child(
            row()
                .key("hw-key-menu")
                .size(50.0, 30.0)
                .center()
                .radius(6.0)
                .hover_fill(Color { r: 1.0, g: 1.0, b: 1.0, a: 0.06 })
                .cursor(Cursor::Pointer)
                .on_press(|s: &mut State| s.press_hardware_key("MENU"))
                .child(
                    text("MENU")
                        .font(TextStyle::new(9.0, 620.0).tracking(0.9))
                        .color(Color { a: 0.72, ..BEZEL_RIM })
                        .single_line(),
                ),
        )
        // Iconic oval physical Home pill button
        .child(
            row()
                .key("hw-key-home")
                .size(76.0, 26.0)
                .radius(13.0)
                .fill(Color::srgb_u8(0x0D, 0x11, 0x18))
                .hover_fill(Color::srgb_u8(0x16, 0x1F, 0x2E))
                .press_fill(Color::srgb_u8(0x08, 0x0B, 0x10))
                .border(1.5, BEZEL_RIM)
                .center()
                .cursor(Cursor::Pointer)
                .on_press(|s: &mut State| s.press_hardware_key("HOME"))
                .child(
                    el().size(28.0, 2.5)
                        .radius(1.5)
                        .fill(Color { a: 0.36, ..BEZEL_RIM }),
                ),
        )
        // Capacitive Back key
        .child(
            row()
                .key("hw-key-back")
                .size(50.0, 30.0)
                .center()
                .radius(6.0)
                .hover_fill(Color { r: 1.0, g: 1.0, b: 1.0, a: 0.06 })
                .cursor(Cursor::Pointer)
                .on_press(|s: &mut State| s.press_hardware_key("BACK"))
                .child(
                    text("BACK")
                        .font(TextStyle::new(9.0, 620.0).tracking(0.9))
                        .color(Color { a: 0.72, ..BEZEL_RIM })
                        .single_line(),
                ),
        );

    let chassis = col()
        .w(chassis_w)
        .radius(34.0)
        .continuous_corners()
        .fill(chassis_color)
        .border(1.5, Color { a: 0.85, ..BEZEL_RIM })
        .shadow(24.0, 58.0, Color { r: 0.0, g: 0.0, b: 0.0, a: 0.68 })
        .items_center()
        .child(top_bezel)
        .child(screen)
        .child(bottom_bezel);

    let phone_with_side_keys = row()
        .items_center()
        // Left volume down key
        .child(
            col()
                .pb(128.0)
                .child(
                    el().key("hw-key-vol-down")
                        .size(4.0, 68.0)
                        .corners([3.0, 0.0, 0.0, 3.0])
                        .fill(Color { a: 0.85, ..BEZEL_RIM })
                        .hover_fill(SAMSUNG_CYAN)
                        .cursor(Cursor::Pointer)
                        .on_press(|s: &mut State| s.press_hardware_key("VOL-")),
                ),
        )
        .child(chassis)
        // Right power key
        .child(
            col()
                .pb(176.0)
                .child(
                    el().key("hw-key-power")
                        .size(4.0, 48.0)
                        .corners([0.0, 3.0, 3.0, 0.0])
                        .fill(Color { a: 0.85, ..BEZEL_RIM })
                        .hover_fill(SAMSUNG_CYAN)
                        .cursor(Cursor::Pointer)
                        .on_press(|s: &mut State| s.press_hardware_key("POWER")),
                ),
        );

    let caption = if let Some(rom) = s
        .current_rom()
        .filter(|r| r.model_code.eq_ignore_ascii_case(&preset.model))
    {
        format!(
            "{} • {} • Android {} • {}×{} • {} dpi",
            rom.model_code,
            rom.model_name,
            rom.android_version,
            rom.lcd_width,
            rom.lcd_height,
            rom.lcd_density,
        )
    } else {
        let dpi = match preset.model.as_str() {
            "GT-S5360" => 120,
            "GT-I9300" | "GT-I9301I" => 320,
            "GT-I9500" | "SM-G900F" => 440,
            _ => 577,
        };
        format!(
            "{} • {} • Android {} • {} • {} dpi",
            preset.model,
            preset.name,
            preset.android_version,
            preset.resolution_label(),
            dpi,
        )
    };

    col()
        .grow(1.0)
        .min_w(0.0)
        .h_full()
        .fill(k.c.page)
        .center()
        .gap(18.0)
        .child(phone_with_side_keys)
        .child(
            text(caption)
                .font(TextStyle::new(11.5, 450.0).mono().features("'tnum' 1"))
                .color(k.c.text_faint)
                .single_line(),
        )
}

fn inspector_panel(s: &State, k: &Kit, preset: &DevicePreset) -> El {
    // 1. TOUCHWIZ ROMS
    let mut rom_rows = col().w_full().gap(2.0);
    if s.cached_roms.is_empty() {
        rom_rows = rom_rows.child(
            text("No cached TouchWiz ROMs found")
                .font(k.ty.text_xsmall)
                .color(k.c.text_faint),
        );
    } else {
        for (idx, rom) in s.cached_roms.iter().enumerate() {
            let active = idx == s.active_rom
                && rom.model_code.eq_ignore_ascii_case(&preset.model);
            let tw = rom
                .touchwiz_version
                .as_deref()
                .unwrap_or("TouchWiz");
            let desc = format!("{} • {tw}", rom.model_code);
            let badge_variant = if active {
                BadgeVariant::Accent
            } else {
                BadgeVariant::Subtle
            };

            rom_rows = rom_rows.child(
                ListRow::new(rom.model_name.clone())
                    .key(format!("rom-row-{idx}"))
                    .description(desc)
                    .control_size(ControlSize::Regular)
                    .selected(active)
                    .trailing_accessory(
                        Badge::new(rom.android_version.clone())
                            .variant(badge_variant)
                            .mono()
                            .build(k),
                    )
                    .on_press(move |s: &mut State| s.select_rom(idx))
                    .build(k),
            );
        }
    }

    let rom_section = col()
        .w_full()
        .px(18.0)
        .py(18.0)
        .gap(10.0)
        .child(
            row()
                .w_full()
                .items_center()
                .justify_between()
                .child(section_heading(k, "TOUCHWIZ ROMS"))
                .child(
                    text(format!("{}", s.cached_roms.len()))
                        .font(TextStyle::new(11.0, 500.0).mono().features("'tnum' 1"))
                        .color(k.c.text_faint)
                        .single_line(),
                ),
        )
        .child(
            rom_rows
                .max_h(196.0)
                .scroll(ScrollSpec { stick_bottom: false }),
        );

    // 2. DEVICE PRESET (compact 2x3 grid + 1-line hardware spec summary)
    let mut row1 = row().w_full().gap(6.0);
    let mut row2 = row().w_full().gap(6.0);
    for (idx, p) in s.presets.iter().enumerate() {
        let active = p.model.eq_ignore_ascii_case(&s.active_preset);
        let btn = preset_button(k, p, active);
        if idx < 3 {
            row1 = row1.child(btn);
        } else {
            row2 = row2.child(btn);
        }
    }

    let spec_summary = format!(
        "{} • {} • {} • {}",
        preset.soc,
        format_ram(preset.ram_mb),
        preset.resolution_label(),
        preset.touchwiz_version,
    );

    let preset_section = col()
        .w_full()
        .px(18.0)
        .py(18.0)
        .gap(12.0)
        .child(
            row()
                .w_full()
                .items_center()
                .justify_between()
                .child(section_heading(k, "DEVICE PRESET"))
                .child(
                    Badge::new(preset.arch.as_str())
                        .variant(BadgeVariant::Subtle)
                        .mono()
                        .build(k),
                ),
        )
        .child(col().w_full().gap(6.0).child(row1).child(row2))
        .child(
            text(spec_summary)
                .font(TextStyle::new(11.5, 440.0).lh(16.0))
                .color(k.c.text_muted)
                .wrap(),
        );

    // 3. SESSION (live TouchWiz/QEMU telemetry) or DISPLAY (idle preview switcher)
    let session_section = if s.is_showing_live() {
        let is_android = s.is_showing_android();
        let (w, h) = s.live_dims;
        let api_level = s
            .current_rom()
            .filter(|r| r.model_code.eq_ignore_ascii_case(&preset.model))
            .map(|r| r.api_level())
            .unwrap_or_else(|| if preset.model == "GT-S5360" { 10 } else { 16 });
        let stream_headline = if is_android {
            if api_level >= 16 {
                format!("Console GPU Stream • {w}×{h} • Touch Ready")
            } else {
                format!("ADB Framebuffer • {w}×{h} • Touch Ready")
            }
        } else {
            format!("VirtIO-GPU {w}×{h} • Touch Active")
        };
        let stage_val = if is_android {
            s.android_boot_stage
                .clone()
                .unwrap_or_else(|| "Starting…".to_string())
        } else {
            s.live_qmp_state
                .clone()
                .unwrap_or_else(|| "running".to_string())
        };
        let serial_val = if is_android {
            s.android_serial
                .clone()
                .unwrap_or_else(|| "connecting…".to_string())
        } else {
            "vnc://127.0.0.1".to_string()
        };
        let frames_val = s
            .live_frame_count
            .map(|n| format!("{n}"))
            .unwrap_or_else(|| "0".to_string());

        col()
            .w_full()
            .px(18.0)
            .py(18.0)
            .gap(12.0)
            .child(
                row()
                    .w_full()
                    .items_center()
                    .justify_between()
                    .child(section_heading(k, "SESSION"))
                    .child(
                        Badge::new("LIVE")
                            .variant(BadgeVariant::Success)
                            .mono()
                            .build(k),
                    ),
            )
            .child(
                row()
                    .w_full()
                    .items_center()
                    .gap(8.0)
                    .child(status_dot(k.c.success.fg, 6.5))
                    .child(
                        text(stream_headline)
                            .font(TextStyle::new(11.5, 520.0))
                            .color(k.c.text_base)
                            .single_line(),
                    ),
            )
            .child(
                col()
                    .w_full()
                    .gap(7.0)
                    .child(telemetry_row(k, "Stage", stage_val))
                    .child(telemetry_row(k, "Serial", serial_val))
                    .child(telemetry_row(k, "Frames", frames_val)),
            )
    } else {
        let mode_idx = match s.display_mode {
            DisplayMode::TouchWizHome => 0,
            DisplayMode::OdinDownloadMode => 1,
            DisplayMode::BootSplash => 2,
            DisplayMode::PoweredOff => 3,
        };
        let mut mode_kit = k.clone();
        mode_kit.ty.text_xsmall_medium = TextStyle::new(11.0, 520.0);
        mode_kit.ty.text_small_medium = TextStyle::new(11.0, 520.0);
        mode_kit.metrics.segmented = Some(SegmentedMetrics {
            height: 28.0,
            padding_x: 3.0,
            radius: k.radius.md,
            inset: 2.0,
            gap: 0.0,
        });
        col()
            .w_full()
            .px(18.0)
            .py(18.0)
            .gap(12.0)
            .child(section_heading(k, "DISPLAY"))
            .child(
                SegmentedControl::new(&["TouchWiz", "Odin", "Splash", "Off"], Some(mode_idx))
                    .key("display-mode-seg")
                    .label("Display mode")
                    .width(None)
                    .on_pick(|s: &mut State, idx: usize, _tx| {
                        let next = match idx {
                            0 => DisplayMode::TouchWizHome,
                            1 => DisplayMode::OdinDownloadMode,
                            2 => DisplayMode::BootSplash,
                            _ => DisplayMode::PoweredOff,
                        };
                        s.set_display_mode(next);
                    })
                    .build(&mode_kit),
            )
            .child(
                text(s.last_key_note.clone())
                    .font(TextStyle::new(11.0, 440.0).lh(15.5))
                    .color(k.c.text_faint)
                    .wrap(),
            )
    };

    col()
        .key("emulator-inspector")
        .w(336.0)
        .h_full()
        .fill(k.c.bg_base)
        .child(rom_section)
        .child(Divider::horizontal().build(k))
        .child(preset_section)
        .child(Divider::horizontal().build(k))
        .child(session_section)
        .child(el().grow(1.0))
}

fn telemetry_row(k: &Kit, label: &'static str, value: String) -> El {
    row()
        .w_full()
        .items_center()
        .justify_between()
        .gap(10.0)
        .child(
            text(label)
                .font(TextStyle::new(11.5, 440.0))
                .color(k.c.text_faint)
                .single_line(),
        )
        .child(
            text(value)
                .font(TextStyle::new(11.5, 500.0).mono().features("'tnum' 1"))
                .color(k.c.text_muted)
                .single_line()
                .elide_middle(),
        )
}

fn preset_button(k: &Kit, preset: &DevicePreset, active: bool) -> El {
    let model = preset.model.clone();
    let label = preset.model.clone();
    let text_label = preset.model.clone();
    let dot_color = if active {
        SAMSUNG_CYAN
    } else {
        preset_accent_color(preset.accent_rgb())
    };

    let btn = if active {
        let skin = ButtonSkin::for_variant(k, ButtonVariant::Neutral)
            .fill(k.c.layer_03)
            .ring(Some((1.0, k.c.border_strong)))
            .ink(k.c.text_base);
        Button::new(label)
            .variant(ButtonVariant::Neutral)
            .skin(skin)
            .control_size(ControlSize::Large)
            .leading(
                el().size(6.0, 6.0)
                    .radius(3.0)
                    .fill(dot_color)
                    .border(0.5, Color { r: 1.0, g: 1.0, b: 1.0, a: 0.25 }),
            )
            .label_with(move |_font, ink| {
                text(text_label)
                    .font(TextStyle::new(10.5, 580.0).mono())
                    .color(ink)
                    .single_line()
            })
            .on_press(move |s: &mut State| s.select_preset(&model))
            .build(k)
    } else {
        Button::new(label)
            .variant(ButtonVariant::GhostMuted)
            .control_size(ControlSize::Large)
            .label_with(move |_font, ink| {
                text(text_label)
                    .font(TextStyle::new(10.5, 480.0).mono())
                    .color(ink)
                    .single_line()
            })
            .on_press(move |s: &mut State| s.select_preset(&model))
            .build(k)
            .border(1.0, k.c.border_muted)
            .radius(k.radius.md)
    };

    btn.key(format!("preset-btn-{}", preset.model))
        .grow(1.0)
        .min_w(0.0)
        .px(4.0)
}
