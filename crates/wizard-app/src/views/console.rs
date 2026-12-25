use rune::{Color, El, ScrollSpec, TextStyle, col, el, row, text};
use rune_kit::{Button, ButtonVariant, ControlSize, Divider, Kit, SegmentedControl, SegmentedMetrics};

use crate::format::log_level_color;
use crate::state::{LogFilter, State};

pub fn view(s: &State, k: &Kit) -> El {
    let filtered = s.filtered_logs();
    let total_count = s.logs.len();
    let visible_count = filtered.len();

    // Exact 28px height on both SegmentedControl and Clear button for crisp toolbar harmony.
    let mut seg_kit = k.clone();
    seg_kit.metrics.segmented = Some(SegmentedMetrics {
        height: 28.0,
        padding_x: 12.0,
        radius: k.radius.md,
        inset: 2.0,
        gap: 0.0,
    });

    let filter_bar = row()
        .key("console-filter-bar")
        .w_full()
        .h(48.0)
        .px(20.0)
        .items_center()
        .justify_between()
        .gap(12.0)
        .fill(k.c.bg_base)
        .child(
            SegmentedControl::new(
                &["All", "Logcat", "Odin", "Kernel", "Warn/Err"],
                Some(s.log_filter.index()),
            )
            .key("console-filter-seg")
            .label("Log filter")
            .fit()
            .on_pick(|s: &mut State, idx: usize, _tx| {
                s.log_filter = LogFilter::from_index(idx);
            })
            .build(&seg_kit),
        )
        .child(
            row()
                .items_center()
                .gap(14.0)
                .child(
                    text(format!("{visible_count}/{total_count} lines • {}", s.active_model_code()))
                        .font(TextStyle::new(11.5, 450.0).mono().features("'tnum' 1"))
                        .color(k.c.text_faint)
                        .single_line(),
                )
                .child(
                    Button::new("Clear")
                        .variant(ButtonVariant::GhostMuted)
                        .control_size(ControlSize::Large)
                        .on_press(|s: &mut State| s.clear_console())
                        .build(k)
                        .key("clear-console"),
                ),
        );

    let mut log_rows = col().w_full().py(10.0);
    if filtered.is_empty() {
        log_rows = log_rows.child(
            col()
                .w_full()
                .py(80.0)
                .center()
                .gap(6.0)
                .child(
                    text("No console output")
                        .font(k.ty.body_medium)
                        .color(k.c.text_muted),
                )
                .child(
                    text("Boot TouchWiz to stream live logcat, kernel, and Odin telemetry.")
                        .font(k.ty.text_xsmall)
                        .color(k.c.text_faint),
                ),
        );
    } else {
        for (idx, line) in filtered.iter().enumerate() {
            let secs = line.timestamp_ms / 1000;
            let ms = line.timestamp_ms % 1000;
            let (lvl_tag, lvl_fg) = log_level_color(k, line.level);

            let entry = row()
                .key(format!("log-line-{idx}"))
                .w_full()
                .px(20.0)
                .py(4.0)
                .items_start()
                .gap(12.0)
                .fill(if idx % 2 == 1 {
                    Color { r: 1.0, g: 1.0, b: 1.0, a: 0.015 }
                } else {
                    Color::TRANSPARENT
                })
                .child(
                    el().w(74.0).child(
                        text(format!("[{secs:>3}.{ms:03}]"))
                            .font(TextStyle::new(12.0, 440.0).mono().lh(18.0).features("'tnum' 1"))
                            .color(k.c.text_faint)
                            .single_line(),
                    ),
                )
                .child(
                    el().w(44.0).child(
                        text(lvl_tag)
                            .font(TextStyle::new(11.0, 620.0).mono().lh(18.0))
                            .color(lvl_fg)
                            .single_line(),
                    ),
                )
                // Calm muted source column (no competing semantic color, no redundant trailing colon).
                .child(
                    el().w(68.0).child(
                        text(line.source.clone())
                            .font(TextStyle::new(12.0, 480.0).mono().lh(18.0))
                            .color(k.c.text_muted)
                            .single_line(),
                    ),
                )
                .child(
                    row().grow(1.0).min_w(0.0).child(
                        text(line.message.clone())
                            .grow(1.0)
                            .min_w(0.0)
                            .font(TextStyle::new(12.0, 430.0).mono().lh(18.0))
                            .color(k.c.text_base)
                            .wrap(),
                    ),
                );
            log_rows = log_rows.child(entry);
        }
    }

    let terminal = col()
        .grow(1.0)
        .min_h(0.0)
        .w_full()
        .fill(k.c.bg_deep)
        .scroll(ScrollSpec { stick_bottom: true })
        .child(log_rows);

    // Sleek 34px bottom console status bar for clean studio framing.
    let transport = s.live_transport.map(|t| t.label()).unwrap_or_else(|| {
        if s.is_showing_android() {
            let api = s.displayed_rom().map(|r| r.api_level()).unwrap_or(19);
            if api >= 16 { "Console GPU" } else { "ADB Framebuffer" }
        } else if s.emu.is_live_qemu() {
            "VirtIO-GPU"
        } else {
            "Idle"
        }
    });
    let serial = s.android_serial.as_deref().unwrap_or("—");
    let right_meta = if let Some(rom) = s.displayed_rom() {
        format!(
            "{} • Android {} • {}×{}",
            rom.model_code, rom.android_version, rom.lcd_width, rom.lcd_height
        )
    } else {
        s.active_model_code().to_string()
    };

    let status_bar = row()
        .key("console-status-bar")
        .w_full()
        .h(34.0)
        .px(20.0)
        .items_center()
        .justify_between()
        .fill(k.c.bg_base)
        .child(
            text(format!(
                "Transport: {transport} • Serial: {serial} • Filter: {}",
                s.log_filter.label()
            ))
            .font(TextStyle::new(11.0, 460.0).mono().features("'tnum' 1"))
            .color(k.c.text_faint)
            .single_line(),
        )
        .child(
            text(right_meta)
                .font(TextStyle::new(11.0, 460.0).mono().features("'tnum' 1"))
                .color(k.c.text_faint)
                .single_line(),
        );

    col()
        .key("console-view")
        .w_full()
        .h_full()
        .min_h(0.0)
        .child(filter_bar)
        .child(Divider::horizontal().build(k))
        .child(terminal)
        .child(Divider::horizontal().build(k))
        .child(status_bar)
}
