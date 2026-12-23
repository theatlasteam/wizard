use rune::{Color, El, TextStyle, el, row, text};
use rune_kit::Kit;

/// Crisp circular status indicator dot.
pub fn status_dot(color: Color, size: f32) -> El {
    el().size(size, size).radius(size * 0.5).fill(color)
}

/// Quiet uppercase section heading following OpenCode / Linear visual hierarchy.
pub fn section_heading(k: &Kit, label: &'static str) -> El {
    text(label)
        .font(TextStyle::new(10.5, 600.0).tracking(0.6))
        .color(k.c.text_faint)
        .single_line()
}

/// Compact key/value metadata block used in the firmware partition detail bar.
pub fn detail_cell(k: &Kit, label: &'static str, value: String, mono: bool) -> El {
    let val_style = if mono {
        TextStyle::new(11.5, 480.0).mono().lh(17.0)
    } else {
        TextStyle::new(11.5, 500.0).lh(17.0)
    };
    rune::col()
        .gap(3.0)
        .min_w(0.0)
        .clip_x()
        .child(section_heading(k, label))
        .child(
            text(value)
                .w_full()
                .min_w(0.0)
                .font(val_style)
                .color(k.c.text_base)
                .single_line()
                .elide_middle(),
        )
}

/// Subtle inline dot-separated status group.
pub fn status_indicator(k: &Kit, dot_color: Color, label: impl Into<String>) -> El {
    row()
        .items_center()
        .gap(6.0)
        .child(status_dot(dot_color, 6.5))
        .child(
            text(label.into())
                .font(k.ty.text_xsmall_medium)
                .color(k.c.text_muted)
                .single_line(),
        )
}
