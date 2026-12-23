use rune::{El, TextStyle, el, row, text};
use rune_kit::{Button, ButtonVariant, ControlSize, Kit, SegmentedControl};
use wizard_emu::EmuStatus;

use crate::logo::wizard_logo;
use crate::state::{Screen, State};
use crate::widgets::status_indicator;

pub fn view(s: &State, k: &Kit) -> El {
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

    // Center: Clean 3-tab segmented switcher (Emulator, Firmware, Console)
    let tabs = SegmentedControl::new(&["Emulator", "Firmware", "Console"], Some(s.screen.tab_index()))
        .key("top-nav")
        .label("Workspace view")
        .as_tabs()
        .fit()
        .on_pick(|s: &mut State, idx: usize, _tx| {
            s.set_screen(Screen::from_tab_index(idx));
        })
        .build(k);

    // Right: Crisp status dot + concise label + single primary action button
    let (dot_color, status_text) = if is_live && s.is_showing_android() {
        if s.android_boot_completed {
            (k.c.success.fg, format!("Live • {}", s.active_preset))
        } else if s
            .android_boot_stage
            .as_deref()
            .is_some_and(|st| st.contains("Android") || st.contains("runtime"))
        {
            (k.c.warning.fg, "Booting • Android…".to_string())
        } else {
            (k.c.warning.fg, format!("Booting • {}…", s.active_preset))
        }
    } else if s.emu.is_live_qemu() {
        if let Some(qmp) = &s.live_qmp_state {
            (k.c.success.fg, format!("Live • ARM64 • {qmp}"))
        } else {
            (k.c.success.fg, "Live • ARM64".to_string())
        }
    } else if matches!(s.emu_status, EmuStatus::Starting) {
        (k.c.warning.fg, "Starting…".to_string())
    } else if matches!(s.emu_status, EmuStatus::Stopping) {
        (k.c.warning.fg, "Stopping…".to_string())
    } else if matches!(s.emu_status, EmuStatus::OdinMode) {
        (k.c.info.fg, format!("Odin • {}", s.active_preset))
    } else if matches!(s.emu_status, EmuStatus::Error(_)) {
        (k.c.danger.fg, "VM Error".to_string())
    } else if s.android_emu_available && !s.cached_roms.is_empty() {
        (k.c.success.fg, "TouchWiz Ready".to_string())
    } else if s.qemu_caps.any_available() {
        (k.c.success.fg, "QEMU Ready".to_string())
    } else {
        (k.c.text_faint, "Preview".to_string())
    };

    let action_btn = if is_live || is_running_emu {
        Button::new("Stop")
            .variant(ButtonVariant::Danger)
            .control_size(ControlSize::Large)
            .on_press(|s: &mut State| s.stop_emulator())
            .build(k)
            .key("toolbar-stop")
    } else {
        Button::new("Boot TouchWiz")
            .variant(ButtonVariant::Contrast)
            .control_size(ControlSize::Large)
            .on_press(|s: &mut State| s.boot_touchwiz())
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
        .px(18.0)
        .items_center()
        .fill(k.c.bg_deep)
        .child(brand)
        .child(el().center().child(tabs))
        .child(right)
}
