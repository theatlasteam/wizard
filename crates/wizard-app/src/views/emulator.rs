use rune::{Color, Cursor, Drag, El, ImageFilter, Phase, ScrollSpec, TextStyle, col, el, row, text};
use rune_kit::{
    Badge, BadgeVariant, Button, ButtonSkin, ButtonVariant, ControlSize, Divider, Kit, ListRow,
    SegmentedControl, SegmentedMetrics,
};
use wizard_emu::{AndroidRomSpec, DevicePreset, DisplayMode};

use crate::format::{accent_badge, format_ram, preset_accent_color};
use crate::mockups::{Mockup, mockup_for_model};
use crate::state::State;
use crate::theme::{BEZEL_PEBBLE, BEZEL_RIM, SAMSUNG_ACCENT};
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

struct PhoneStageLayout {
    phone_w: f32,
    phone_h: f32,
    /// Screen glass cutout in phone-stage points: `[x, y, width, height]`.
    cutout: [f32; 4],
    /// Physical Home button in phone-stage points: `[x, y, width, height]`.
    home: [f32; 4],
    mockup: Option<&'static Mockup>,
}

/// Target rendered phone height in points; matches the previous chassis footprint in the stage.
const PHONE_STAGE_HEIGHT: f32 = 620.0;

fn phone_stage_layout(s: &State, fb_aspect: f32) -> PhoneStageLayout {
    if let Some(mockup) = mockup_for_model(s.active_model_code()) {
        let phone_h = PHONE_STAGE_HEIGHT;
        let phone_w = phone_h * mockup.width as f32 / mockup.height as f32;
        let sx = phone_w / mockup.width as f32;
        let sy = phone_h / mockup.height as f32;
        let map_rect = |r: [u32; 4]| -> [f32; 4] {
            [
                r[0] as f32 * sx,
                r[1] as f32 * sy,
                r[2] as f32 * sx,
                r[3] as f32 * sy,
            ]
        };
        PhoneStageLayout {
            phone_w,
            phone_h,
            cutout: map_rect(mockup.screen),
            home: map_rect(mockup.home),
            mockup: Some(mockup),
        }
    } else {
        // Clean minimal fallback frame for devices without a clean straight-on mockup
        // (Galaxy Y GT-S5360, Galaxy S3 Neo GT-I9301I, Galaxy Core 2 SM-G355H).
        let screen_h = 500.0_f32;
        let aspect = fb_aspect.clamp(0.45, 0.9);
        let screen_w = (screen_h * aspect).round();
        let side = 26.0_f32;
        let top = 56.0_f32;
        let bottom = 84.0_f32;
        let phone_w = screen_w + side * 2.0;
        let phone_h = screen_h + top + bottom;
        let home_w = (screen_w * 0.34).clamp(48.0, 96.0);
        let home_h = 24.0_f32;
        let home_cx = side + screen_w * 0.5;
        let home_cy = top + screen_h + bottom * 0.42;
        PhoneStageLayout {
            phone_w,
            phone_h,
            cutout: [side, top, screen_w, screen_h],
            home: [
                home_cx - home_w * 0.5,
                home_cy - home_h * 0.5,
                home_w,
                home_h,
            ],
            mockup: None,
        }
    }
}

fn phone_stage(s: &State, k: &Kit, preset: &DevicePreset) -> El {
    let active_rom = s.displayed_rom();
    let (src_w, src_h) = s.live_dims;
    let fb_aspect = if src_w > 0 && src_h > 0 {
        src_w as f32 / src_h as f32
    } else {
        preset.aspect_ratio()
    };
    let layout = phone_stage_layout(s, fb_aspect);

    // Fit the framebuffer inside the mockup's screen glass, preserving its aspect ratio.
    // The cutout itself stays at the photo's native proportions (never stretched or warped).
    let cut_x = layout.cutout[0];
    let cut_y = layout.cutout[1];
    let cut_w = layout.cutout[2];
    let cut_h = layout.cutout[3];
    let (fit_w, fit_h) = if fb_aspect > cut_w / cut_h {
        (cut_w, cut_w / fb_aspect)
    } else {
        (cut_h * fb_aspect, cut_h)
    };
    let fit_x = cut_x + (cut_w - fit_w) * 0.5;
    let fit_y = cut_y + (cut_h - fit_h) * 0.5;

    // Use Nearest for low-res Gingerbread (240px wide, exact 3.0× integer scale at 2× HiDPI)
    // and Linear for HD captures / high-DPI Odin renders.
    let filter = if src_w <= 320 {
        ImageFilter::Nearest
    } else {
        ImageFilter::Linear
    };

    let screen = el()
        .key("emu-framebuffer")
        .absolute(fit_x, fit_y)
        .size(fit_w, fit_h)
        .radius(3.0)
        .fill(Color::srgb_u8(0, 0, 0))
        .clip_rounded(3.0)
        .cursor(if s.emu.is_live_any() {
            Cursor::Pointer
        } else {
            Cursor::Default
        })
        .pixels(&s.fb_pixels)
        .image_filter(filter)
        .touch_drags_at_once()
        .on_drag(move |s: &mut State, d: &mut Drag, tx| {
            let w = if d.w > 0.0 { d.w } else { fit_w };
            let h = if d.h > 0.0 { d.h } else { fit_h };
            let nx = (d.x / w).clamp(0.0, 1.0);
            let ny = (d.y / h).clamp(0.0, 1.0);
            tx.instant();
            match d.phase {
                Phase::Down => s.touch_screen(nx, ny, true),
                Phase::Move => s.touch_screen(nx, ny, true),
                Phase::Up => s.touch_screen(nx, ny, false),
            }
        });

    let mut phone = el().size(layout.phone_w, layout.phone_h);
    if let Some(mockup) = layout.mockup {
        // Clean straight-on render: draw at its native aspect ratio, with no skew or warp.
        phone = phone.child(
            el().absolute(0.0, 0.0)
                .size(layout.phone_w, layout.phone_h)
                .pixels(mockup.pixels())
                .image_filter(ImageFilter::Linear),
        );
    } else {
        // Minimal procedural bezel for models without a clean mockup. No invented logos or art.
        let bezel_rgb = match active_rom.map(|r| r.model_code.as_str()) {
            Some("SM-G355H") => [0x4D, 0x67, 0x86],
            _ => preset.accent_rgb(),
        };
        let tint = preset_accent_color(bezel_rgb);
        let body = Color {
            r: (BEZEL_PEBBLE.r * 0.72 + tint.r * 0.28).min(1.0),
            g: (BEZEL_PEBBLE.g * 0.72 + tint.g * 0.28).min(1.0),
            b: (BEZEL_PEBBLE.b * 0.72 + tint.b * 0.28).min(1.0),
            a: 1.0,
        };
        phone = phone.child(
            el().absolute(0.0, 0.0)
                .size(layout.phone_w, layout.phone_h)
                .radius(layout.phone_h * 0.075)
                .continuous_corners()
                .fill(body)
                .border(1.5, Color { a: 0.85, ..BEZEL_RIM })
                .shadow(24.0, 58.0, Color { r: 0.0, g: 0.0, b: 0.0, a: 0.68 }),
        );
    }
    phone = phone.child(screen);

    // Hardware key hit targets overlaid on the real hardware positions. They stay invisible
    // until hovered so the clean mockup stays unobstructed, and remain keyboard/panel accessible.
    let key_overlay = |key: &'static str,
                       x: f32,
                       y: f32,
                       w: f32,
                       h: f32,
                       code: &'static str,
                       radius: f32|
     -> El {
        row()
            .key(key)
            .absolute(x, y)
            .size(w, h)
            .radius(radius)
            .hover_fill(Color { r: 1.0, g: 1.0, b: 1.0, a: 0.10 })
            .press_fill(Color { r: 1.0, g: 1.0, b: 1.0, a: 0.18 })
            .cursor(Cursor::Pointer)
            .on_press(move |s: &mut State| s.press_hardware_key(code))
    };

    // Physical Home button (expanded slightly for comfortable hit testing).
    let home_pad_x = layout.home[2] * 0.12;
    let home_pad_y = (layout.home[3] * 0.45).max(4.0);
    let home_x = (layout.home[0] - home_pad_x).max(0.0);
    let home_y = (layout.home[1] - home_pad_y).max(0.0);
    let home_w = (layout.home[2] + home_pad_x * 2.0).min(layout.phone_w - home_x);
    let home_h = (layout.home[3] + home_pad_y * 2.0)
        .max(30.0)
        .min(layout.phone_h - home_y);
    let home_cy = layout.home[1] + layout.home[3] * 0.5;

    // Capacitive Menu (left) and Back (right) keys beside the Home button.
    let cap_w = (cut_w * 0.24).clamp(44.0, 84.0);
    let cap_h = home_h;
    let menu_cx = cut_x + cut_w * 0.16;
    let back_cx = cut_x + cut_w * 0.84;
    let menu_x = (menu_cx - cap_w * 0.5).max(0.0);
    let back_x = (back_cx - cap_w * 0.5).min(layout.phone_w - cap_w);
    let cap_y = (home_cy - cap_h * 0.5).max(0.0);

    phone = phone
        .child(key_overlay(
            "hw-key-menu",
            menu_x,
            cap_y,
            cap_w,
            cap_h,
            "MENU",
            8.0,
        ))
        .child(key_overlay(
            "hw-key-home",
            home_x,
            home_y,
            home_w,
            home_h,
            "HOME",
            home_h * 0.45,
        ))
        .child(key_overlay(
            "hw-key-back",
            back_x,
            cap_y,
            cap_w,
            cap_h,
            "BACK",
            8.0,
        ));

    // Side Volume rocker (left) and Power (right) hit targets on the bezel edges.
    let side_w = 16.0_f32;
    let left_x = (cut_x - side_w).max(0.0);
    let right_x = (cut_x + cut_w).min(layout.phone_w - side_w);
    let vol_h = (layout.phone_h * 0.078).clamp(30.0, 52.0);
    let vol_plus_y = layout.phone_h * 0.29;
    let vol_minus_y = vol_plus_y + vol_h + 4.0;
    let power_h = (layout.phone_h * 0.10).clamp(36.0, 64.0);
    let power_y = layout.phone_h * 0.31;
    phone = phone
        .child(key_overlay(
            "hw-key-vol-up",
            left_x,
            vol_plus_y,
            side_w,
            vol_h,
            "VOL+",
            4.0,
        ))
        .child(key_overlay(
            "hw-key-vol-down",
            left_x,
            vol_minus_y,
            side_w,
            vol_h,
            "VOL-",
            4.0,
        ))
        .child(key_overlay(
            "hw-key-power",
            right_x,
            power_y,
            side_w,
            power_h,
            "POWER",
            4.0,
        ));

    let caption = if let Some(rom) = active_rom {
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
        .child(phone)
        .child(
            text(caption)
                .font(TextStyle::new(11.5, 450.0).mono().features("'tnum' 1"))
                .color(k.c.text_faint)
                .single_line(),
        )
}

fn inspector_panel(s: &State, k: &Kit, preset: &DevicePreset) -> El {
    let active_rom = s.displayed_rom();

    // 1. TOUCHWIZ ROMS
    let unprepared_fws = s.unprepared_bootable_firmwares();
    let total_rom_entries = s.cached_roms.len() + unprepared_fws.len();
    let mut rom_rows = col().w_full().gap(2.0);
    if total_rom_entries == 0 {
        rom_rows = rom_rows
            .gap(6.0)
            .child(
                text("Drop a Samsung .tar.md5 / .zip firmware into firmware/ or next to wizard.")
                    .font(k.ty.text_xsmall)
                    .color(k.c.text_faint)
                    .wrap(),
            )
            .child(
                row().child(
                    Button::new("Rescan")
                        .variant(ButtonVariant::GhostMuted)
                        .control_size(ControlSize::Regular)
                        .on_press(|s: &mut State| s.rescan_library())
                        .build(k)
                        .key("emu-rescan-btn")
                        .border(1.0, k.c.border_muted)
                        .radius(k.radius.md),
                ),
            );
    } else {
        for (idx, rom) in s.cached_roms.iter().enumerate() {
            let active = s.rom_focused && idx == s.active_rom;
            let tw = rom
                .touchwiz_version
                .as_deref()
                .and_then(|v| v.split(" (").next())
                .unwrap_or("TouchWiz");
            let desc = format!("{} • {tw}", rom.model_code);
            let version_badge = if active {
                accent_badge(k, rom.android_version.clone(), true)
            } else {
                Badge::new(rom.android_version.clone())
                    .variant(BadgeVariant::Subtle)
                    .mono()
                    .build(k)
            };

            rom_rows = rom_rows.child(
                ListRow::new(rom.model_name.clone())
                    .key(format!("rom-row-{idx}"))
                    .description(desc)
                    .control_size(ControlSize::Regular)
                    .selected(active)
                    .trailing_accessory(version_badge)
                    .on_press(move |s: &mut State| s.select_rom(idx))
                    .build(k),
            );
        }

        for (fw_idx, fw) in unprepared_fws {
            let active = !s.rom_focused && s.selected_bootable_fw == Some(fw_idx);
            let title = fw
                .model_name
                .clone()
                .or_else(|| fw.model_code.clone())
                .unwrap_or_else(|| fw.file_name.clone());
            let desc = if let Some(code) = fw.model_code.as_deref() {
                format!("{code} • {}", fw.format)
            } else {
                fw.file_name.clone()
            };
            let odin_badge = if active {
                accent_badge(k, "ODIN", true)
            } else {
                Badge::new("ODIN")
                    .variant(BadgeVariant::Subtle)
                    .mono()
                    .build(k)
            };

            rom_rows = rom_rows.child(
                ListRow::new(title)
                    .key(format!("fw-boot-row-{fw_idx}"))
                    .description(desc)
                    .control_size(ControlSize::Regular)
                    .selected(active)
                    .trailing_accessory(odin_badge)
                    .on_press(move |s: &mut State| s.select_bootable_firmware(fw_idx))
                    .build(k),
            );
        }
    }

    let rom_section = col()
        .w_full()
        .px(18.0)
        .py(11.0)
        .gap(7.0)
        .child(
            row()
                .w_full()
                .items_center()
                .justify_between()
                .child(section_heading(k, "TOUCHWIZ ROMS"))
                .child(
                    text(format!("{total_rom_entries}"))
                        .font(TextStyle::new(11.0, 500.0).mono().features("'tnum' 1"))
                        .color(k.c.text_faint)
                        .single_line(),
                ),
        )
        .child(
            rom_rows
                .max_h(168.0)
                .scroll(ScrollSpec { stick_bottom: false }),
        );

    // 2. When a TouchWiz ROM is focused: fixed 4-row HARDWARE PROFILE spec table (ZERO divider jump,
    //    no confusing empty preset grid, no duplicate resolution!).
    //    When in Odin / Preset Preview mode: symmetrical 2×3 HARDWARE PRESET chip grid with
    //    exact horizontal text alignment + single-line non-wrapping spec line.
    let hardware_section = if let Some(rom) = active_rom {
        hardware_profile_section(s, k, rom, preset)
    } else {
        hardware_preset_section(s, k, preset)
    };

    // 3. SESSION (when preparing, live, or ROM focused) or DISPLAY (Odin / Preset Preview mode)
    let session_or_display_section = if let Some(prep) = &s.preparing_firmware {
        col()
            .w_full()
            .px(18.0)
            .py(11.0)
            .gap(8.0)
            .child(
                row()
                    .w_full()
                    .items_center()
                    .justify_between()
                    .child(section_heading(k, "SESSION"))
                    .child(accent_badge(k, "PREPARING", true)),
            )
            .child(
                row()
                    .w_full()
                    .items_center()
                    .gap(8.0)
                    .child(status_dot(k.c.info.fg, 6.5))
                    .child(
                        text("Auto-Transplanting Firmware")
                            .font(TextStyle::new(11.5, 520.0))
                            .color(k.c.text_base)
                            .single_line(),
                    ),
            )
            .child(
                col()
                    .w_full()
                    .gap(6.0)
                    .child(telemetry_row(k, "Stage", prep.stage.clone()))
                    .child(telemetry_row(k, "Target", prep.model_code.clone()))
                    .child(telemetry_row(k, "Archive", prep.label.clone()))
                    .child(telemetry_row(
                        k,
                        "Pipeline",
                        "Extract • Unsparse • HAL".to_string(),
                    ))
                    .child(telemetry_row(
                        k,
                        "Status",
                        "Running in background".to_string(),
                    )),
            )
    } else if s.is_showing_live() || active_rom.is_some() {
        let is_live = s.is_showing_live();
        let is_android = s.is_showing_android();
        let api_level = active_rom
            .map(|r| r.api_level())
            .unwrap_or_else(|| if preset.model == "GT-S5360" { 10 } else { 16 });
        let stream_headline = if is_android {
            let transport_label = match s.live_transport {
                Some(wizard_emu::FrameTransport::GrpcRgba) => "gRPC RGBA8 Stream",
                Some(wizard_emu::FrameTransport::ConsolePng) => "Console GPU Stream",
                Some(wizard_emu::FrameTransport::AdbFramebuffer) => "ADB Framebuffer",
                Some(wizard_emu::FrameTransport::SharedMemoryRgba) => "Host GPU SHM Stream",
                Some(wizard_emu::FrameTransport::QmpScreendump) => "Goldfish FB (QMP)",
                Some(wizard_emu::FrameTransport::Connecting) | None => {
                    if api_level >= 16 {
                        "gRPC RGBA8 Stream"
                    } else {
                        "ADB Framebuffer"
                    }
                }
            };
            if s.emu.is_android_touchwiz() && s.live_fps >= 0.5 {
                format!("{transport_label} • {:.0} fps", s.live_fps)
            } else {
                format!("{transport_label} • Touch Ready")
            }
        } else if is_live {
            "VirtIO-GPU Stream • Touch Active".to_string()
        } else {
            "Idle • Ready to Boot".to_string()
        };
        let (badge_label, badge_variant, dot_color) = if is_live {
            ("LIVE", BadgeVariant::Success, k.c.success.fg)
        } else {
            ("PREVIEW", BadgeVariant::Subtle, k.c.text_faint)
        };
        let stage_val = if is_android {
            s.android_boot_stage
                .clone()
                .unwrap_or_else(|| "Starting…".to_string())
        } else if is_live {
            s.live_qmp_state
                .clone()
                .unwrap_or_else(|| "running".to_string())
        } else {
            "Ready".to_string()
        };
        let serial_val = if is_android {
            s.android_serial
                .clone()
                .unwrap_or_else(|| "connecting…".to_string())
        } else if is_live {
            "vnc://127.0.0.1".to_string()
        } else {
            "—".to_string()
        };
        let frames_val = s
            .live_frame_count
            .map(|n| format!("{n}"))
            .unwrap_or_else(|| "0".to_string());
        let input_val = if is_android {
            if api_level >= 16 {
                "gRPC + TCP worker (async)"
            } else {
                "TCP worker (async)"
            }
        } else if is_live {
            "VirtIO input • 0.4 ms"
        } else {
            "Idle"
        };
        let gpu_val = if api_level >= 16 {
            let mode = s
                .emu
                .android_gpu_mode()
                .or_else(|| active_rom.map(wizard_emu::effective_gpu_mode))
                .unwrap_or_else(|| "swiftshader_indirect".to_string());
            match mode.as_str() {
                "host" => "Host GPU (GLES 3.0)".to_string(),
                "swiftshader_indirect" => "SwiftShader GLES 2.0".to_string(),
                other => other.to_string(),
            }
        } else {
            "PixelFlinger / RGB565".to_string()
        };

        col()
            .w_full()
            .px(18.0)
            .py(11.0)
            .gap(8.0)
            .child(
                row()
                    .w_full()
                    .items_center()
                    .justify_between()
                    .child(section_heading(k, "SESSION"))
                    .child(Badge::new(badge_label).variant(badge_variant).mono().build(k)),
            )
            .child(
                row()
                    .w_full()
                    .items_center()
                    .gap(8.0)
                    .child(status_dot(dot_color, 6.5))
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
                    .gap(6.0)
                    .child(telemetry_row(k, "Stage", stage_val))
                    .child(telemetry_row(k, "Serial", serial_val))
                    .child(telemetry_row(k, "Frames", frames_val))
                    .child(telemetry_row(k, "Input", input_val.to_string()))
                    .child(telemetry_row(k, "GPU", gpu_val)),
            )
    } else {
        let mode_idx = match s.display_mode {
            DisplayMode::OdinDownloadMode => Some(0),
            DisplayMode::PoweredOff => Some(1),
            DisplayMode::TouchWizHome => None,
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
        let protocol_val = match s.display_mode {
            DisplayMode::OdinDownloadMode => "Odin v3.10 USB",
            DisplayMode::TouchWizHome => "VirtIO-GPU Preview",
            DisplayMode::PoweredOff => "PMIC Standby",
        };
        col()
            .w_full()
            .px(18.0)
            .py(11.0)
            .gap(8.0)
            .child(section_heading(k, "DISPLAY"))
            .child(
                SegmentedControl::new(&["Odin", "Off"], mode_idx)
                    .key("display-mode-seg")
                    .label("Display mode")
                    .width(None)
                    .on_pick(|s: &mut State, idx: usize, _tx| {
                        let next = match idx {
                            0 => DisplayMode::OdinDownloadMode,
                            _ => DisplayMode::PoweredOff,
                        };
                        s.set_display_mode(next);
                    })
                    .build(&mode_kit),
            )
            .child(
                text(s.last_key_note.clone())
                    .font(TextStyle::new(11.0, 440.0).lh(15.0))
                    .color(k.c.text_faint)
                    .wrap(),
            )
            .child(
                col()
                    .w_full()
                    .gap(6.0)
                    .child(telemetry_row(k, "Protocol", protocol_val.to_string()))
                    .child(telemetry_row(
                        k,
                        "Target",
                        format!("{} • {}", preset.model, preset.arch.as_str()),
                    )),
            )
    };

    // 4. Compact authentic RUNTIME COMMAND invocation block.
    let cmd_section = runtime_command_section(s, k, active_rom, preset);

    // 5. Symmetrical 3×3 tactile HARDWARE & TELEPHONY dock on all 4 emulator views.
    let keys_section = hardware_keys_section(s, k);

    col()
        .key("emulator-inspector")
        .w(336.0)
        .h_full()
        .fill(k.c.bg_base)
        .child(rom_section)
        .child(Divider::horizontal().build(k))
        .child(hardware_section)
        .child(Divider::horizontal().build(k))
        .child(session_or_display_section)
        .child(Divider::horizontal().build(k))
        .child(cmd_section)
        .child(el().grow(1.0))
        .child(Divider::horizontal().build(k))
        .child(keys_section)
}

fn hardware_profile_section(s: &State, k: &Kit, rom: &AndroidRomSpec, preset: &DevicePreset) -> El {
    let eff_gpu = s
        .emu
        .android_gpu_mode()
        .unwrap_or_else(|| wizard_emu::effective_gpu_mode(rom));
    let gles_api = match eff_gpu.as_str() {
        "host" => "GLES 3.0 / Host GPU",
        "swiftshader_indirect" => "GLES 2.0 / SwiftShader",
        _ => "GLES 2.0 / Custom",
    };
    let (chipset, mem_mb, interface, display_api) = match rom.model_code.as_str() {
        "SM-G355H" => ("Spreadtrum SC8830", rom.ram_mb, "TouchWiz Essence", gles_api),
        "GT-I9300" => (
            "Exynos 4412 Quad",
            rom.ram_mb,
            "TouchWiz Nature UX 1.0",
            gles_api,
        ),
        "GT-S5360" => (
            "Broadcom BCM21553",
            preset.ram_mb,
            "TouchWiz 3.0",
            "PixelFlinger / RGB565",
        ),
        _ => {
            let tw = rom
                .touchwiz_version
                .as_deref()
                .and_then(|v| v.split(" (").next())
                .unwrap_or("TouchWiz");
            let api = if rom.api_level() >= 16 {
                gles_api
            } else {
                "PixelFlinger / RGB565"
            };
            (preset.soc.as_str(), rom.ram_mb, tw, api)
        }
    };

    col()
        .w_full()
        .px(18.0)
        .py(11.0)
        .gap(8.0)
        .child(
            row()
                .w_full()
                .items_center()
                .justify_between()
                .child(section_heading(k, "HARDWARE PROFILE"))
                .child(
                    Badge::new("ARM32")
                        .variant(BadgeVariant::Subtle)
                        .mono()
                        .build(k),
                ),
        )
        .child(
            col()
                .w_full()
                .gap(6.0)
                .child(telemetry_row(k, "Chipset", chipset.to_string()))
                .child(telemetry_row(k, "Memory", format_ram(mem_mb)))
                .child(telemetry_row(k, "Interface", interface.to_string()))
                .child(telemetry_row(k, "Display API", display_api.to_string())),
        )
}

fn hardware_preset_section(s: &State, k: &Kit, preset: &DevicePreset) -> El {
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

    // Strip redundant "TouchWiz " prefix and omit resolution so this line never wraps onto 2 lines.
    let short_tw = preset
        .touchwiz_version
        .strip_prefix("TouchWiz ")
        .unwrap_or(&preset.touchwiz_version);
    let spec_summary = format!(
        "{} • {} • {short_tw}",
        preset.soc,
        format_ram(preset.ram_mb),
    );

    col()
        .w_full()
        .px(18.0)
        .py(11.0)
        .gap(8.0)
        .child(
            row()
                .w_full()
                .items_center()
                .justify_between()
                .child(section_heading(k, "HARDWARE PRESET"))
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
                .single_line()
                .elide_middle(),
        )
}

fn runtime_command_section(
    s: &State,
    k: &Kit,
    active_rom: Option<&AndroidRomSpec>,
    preset: &DevicePreset,
) -> El {
    let (engine_tag, cmd_text) = if let Some(rom) = active_rom {
        let slug = rom.model_code.to_ascii_lowercase();
        let active_args = s
            .emu
            .is_android_touchwiz()
            .then(|| s.emu.active_command())
            .flatten();
        let arg_val = |flag: &str| -> Option<String> {
            let spec = active_args.as_ref()?;
            spec.args
                .windows(2)
                .find(|w| w[0] == flag)
                .map(|w| w[1].clone())
        };
        let gpu_flag = arg_val("-gpu").unwrap_or_else(|| wizard_emu::effective_gpu_mode(rom));
        let grpc_flag = arg_val("-grpc").unwrap_or_else(|| "8554".to_string());
        let ports_flag = arg_val("-ports").unwrap_or_else(|| "5554,5555".to_string());
        let extra = if rom.api_level() >= 19 {
            "-selinux permissive"
        } else {
            "-read-only"
        };
        (
            "ranchu",
            format!(
                "qemu-system-armel -avd wizard-{slug}\n-ranchu -gpu {gpu_flag} -grpc {grpc_flag}\n-ports {ports_flag} {extra}"
            ),
        )
    } else {
        let mode_flag = match s.display_mode {
            DisplayMode::OdinDownloadMode => "androidboot.mode=download",
            DisplayMode::TouchWizHome => "androidboot.mode=normal",
            DisplayMode::PoweredOff => "power.state=off",
        };
        let machine = match preset.arch {
            wizard_emu::Arch::Arm64 => "qemu-system-aarch64 -M virt -cpu cortex-a53",
            wizard_emu::Arch::Arm32 => "qemu-system-arm -M virt -cpu cortex-a15",
        };
        let tag = match s.display_mode {
            DisplayMode::OdinDownloadMode => "odin",
            _ => "qemu",
        };
        (
            tag,
            format!(
                "{machine}\n-m {}M -device virtio-gpu-pci\n-append \"{mode_flag}\"",
                preset.ram_mb
            ),
        )
    };

    col()
        .w_full()
        .px(18.0)
        .py(12.0)
        .gap(8.0)
        .child(
            row()
                .w_full()
                .items_center()
                .justify_between()
                .child(section_heading(k, "RUNTIME COMMAND"))
                .child(
                    text(engine_tag)
                        .font(TextStyle::new(10.5, 480.0).mono())
                        .color(k.c.text_faint)
                        .single_line(),
                ),
        )
        .child(
            el().w_full()
                .px(11.0)
                .py(8.0)
                .fill(k.c.bg_deep)
                .border(1.0, k.c.border_muted)
                .radius(k.radius.md)
                .child(
                    text(cmd_text)
                        .w_full()
                        .min_w(0.0)
                        .font(TextStyle::new(10.5, 440.0).mono().lh(15.5))
                        .color(k.c.text_muted)
                        .wrap(),
                ),
        )
}

fn hardware_keys_section(s: &State, k: &Kit) -> El {
    let build_key_btn = |label: &'static str, code: &'static str| -> El {
        let key_code = code.to_string();
        let text_label = label.to_string();
        Button::new(label)
            .variant(ButtonVariant::GhostMuted)
            .control_size(ControlSize::Large)
            .label_with(move |_font, ink| {
                text(text_label)
                    .font(TextStyle::new(11.0, 520.0))
                    .color(ink)
                    .single_line()
            })
            .on_press(move |s: &mut State| s.press_hardware_key(&key_code))
            .build(k)
            .key(format!("panel-key-{}", code.to_lowercase()))
            .grow(1.0)
            .min_w(0.0)
            .px(4.0)
            .border(1.0, k.c.border_muted)
            .radius(k.radius.md)
    };

    let build_telephony_btn = |label: &'static str,
                               key_id: &'static str,
                               active: bool,
                               on_press: fn(&mut State)|
     -> El {
        let text_label = label.to_string();
        let btn = if active {
            let skin = ButtonSkin::for_variant(k, ButtonVariant::Neutral)
                .fill(k.c.layer_03)
                .ring(Some((1.0, SAMSUNG_ACCENT)))
                .ink(k.c.text_base);
            Button::new(label)
                .variant(ButtonVariant::Neutral)
                .skin(skin)
                .control_size(ControlSize::Large)
                .label_with(move |_font, ink| {
                    text(text_label)
                        .font(TextStyle::new(11.0, 600.0))
                        .color(ink)
                        .single_line()
                })
                .on_press(on_press)
                .build(k)
        } else {
            Button::new(label)
                .variant(ButtonVariant::GhostMuted)
                .control_size(ControlSize::Large)
                .label_with(move |_font, ink| {
                    text(text_label)
                        .font(TextStyle::new(11.0, 520.0))
                        .color(ink)
                        .single_line()
                })
                .on_press(on_press)
                .build(k)
                .border(1.0, k.c.border_muted)
                .radius(k.radius.md)
        };
        btn.key(key_id).grow(1.0).min_w(0.0).px(4.0)
    };

    let row1 = row()
        .w_full()
        .gap(6.0)
        .child(build_key_btn("Menu", "MENU"))
        .child(build_key_btn("Home", "HOME"))
        .child(build_key_btn("Back", "BACK"));

    let row2 = row()
        .w_full()
        .gap(6.0)
        .child(build_key_btn("Vol+", "VOL+"))
        .child(build_key_btn("Vol−", "VOL-"))
        .child(build_key_btn("Power", "POWER"));

    let row3 = row()
        .w_full()
        .gap(6.0)
        .child(build_telephony_btn(
            "Call",
            "panel-tel-call",
            s.call_active,
            State::simulate_incoming_call,
        ))
        .child(build_telephony_btn(
            "Hang Up",
            "panel-tel-hangup",
            false,
            State::simulate_hangup_call,
        ))
        .child(build_telephony_btn(
            "SMS",
            "panel-tel-sms",
            false,
            State::simulate_incoming_sms,
        ));

    col()
        .w_full()
        .px(18.0)
        .pt(12.0)
        .pb(16.0)
        .gap(8.0)
        .child(section_heading(k, "HARDWARE & TELEPHONY"))
        .child(col().w_full().gap(6.0).child(row1).child(row2).child(row3))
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

    // No leading dot so all 6 chip labels align horizontally to the exact pixel.
    let btn = if active {
        let skin = ButtonSkin::for_variant(k, ButtonVariant::Neutral)
            .fill(k.c.layer_03)
            .ring(Some((1.0, SAMSUNG_ACCENT)))
            .ink(k.c.text_base);
        Button::new(label)
            .variant(ButtonVariant::Neutral)
            .skin(skin)
            .control_size(ControlSize::Large)
            .label_with(move |_font, ink| {
                text(text_label)
                    .font(TextStyle::new(10.5, 600.0).mono())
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
