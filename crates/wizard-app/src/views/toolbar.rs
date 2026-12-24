use rune::{ChromeInsets, Color, El, TextStyle, el, row, text};
use rune_kit::{Button, ButtonSkin, ButtonVariant, ControlSize, Kit, SegmentedControl, SegmentedMetrics};
use wizard_emu::EmuStatus;

use crate::logo::wizard_logo;
use crate::state::{Screen, State};
use crate::widgets::status_indicator;

pub fn view(s: &State, k: &Kit, insets: ChromeInsets) -> El {
    let is_live = s.is_showing_live();
    let is_running_emu = matches!(
        s.emu_status,
        EmuStatus::Starting | EmuStatus::Stopping | EmuStatus::Running { .. }
    );

    // Left: Crisp refined brand mark + WIZard title
    let brand = row()
        .grow(1.0)
        .min_w(0.0)
        .items_center()
        .gap(9.0)
        .child(wizard_logo(26.0))
        .child(
            text("WIZard")
                .font(TextStyle::new(14.5, 650.0).tracking(-0.25))
                .color(k.c.text_base)
                .single_line(),
        );

    // Center: Clean 3-tab segmented switcher (Emulator, Firmware, Console) at exact 28px height
    let mut seg_kit = k.clone();
    seg_kit.metrics.segmented = Some(SegmentedMetrics {
        height: 28.0,
        padding_x: 12.0,
        radius: k.radius.md,
        inset: 2.0,
        gap: 0.0,
    });
    let tabs = SegmentedControl::new(&["Emulator", "Firmware", "Console"], Some(s.screen.tab_index()))
        .key("top-nav")
        .label("Workspace view")
        .as_tabs()
        .fit()
        .on_pick(|s: &mut State, idx: usize, _tx| {
            s.set_screen(Screen::from_tab_index(idx));
        })
        .build(&seg_kit);

    // Right: Crisp status dot + concise label + cohesive Samsung Blue studio action button (28px matching tabs)
    let (dot_color, status_text) = s.toolbar_status_text(k);

    let action_btn = if is_live || is_running_emu {
        Button::new("Stop")
            .variant(ButtonVariant::Danger)
            .control_size(ControlSize::Large)
            .on_press(|s: &mut State| s.stop_emulator())
            .build(k)
            .key("toolbar-stop")
    } else {
        let skin = ButtonSkin::for_variant(k, ButtonVariant::Neutral)
            .fill(Color::srgba_u8(0x38, 0x98, 0xF5, 0x29))
            .ring(Some((1.0, Color::srgba_u8(0x38, 0x98, 0xF5, 0x6B))))
            .ink(Color::srgb_u8(0xE8, 0xF3, 0xFF));
        Button::new(s.toolbar_action_label())
            .variant(ButtonVariant::Neutral)
            .skin(skin)
            .control_size(ControlSize::Large)
            .on_press(|s: &mut State| s.trigger_toolbar_action())
            .build(k)
            .key("toolbar-boot")
    };

    let right = row()
        .grow(1.0)
        .min_w(0.0)
        .items_center()
        .justify_end()
        .gap(12.0)
        .child(status_indicator(k, dot_color, status_text))
        .child(action_btn);

    row()
        .key("toolbar")
        .w_full()
        .h(50.0)
        .pl(18.0 + insets.leading)
        .pr(18.0 + insets.trailing)
        .items_center()
        .window_drag()
        .fill(k.c.bg_deep)
        .child(brand)
        .child(el().center().child(tabs))
        .child(right)
}
