mod console;
mod emulator;
mod inspector;
mod toolbar;

use rune::{Cx, El, col};
use rune_kit::Divider;

use crate::state::{Screen, State};
use crate::theme::studio_kit;

pub fn view(s: &State, cx: &mut Cx<State>) -> El {
    let k = studio_kit();
    cx.caption_color(k.c.text_base);
    cx.titlebar_height(50.0);
    let insets = cx.chrome_insets();

    let body = match s.screen {
        Screen::Emulator => emulator::view(s, k),
        Screen::Inspector => inspector::view(s, k),
        Screen::Console => console::view(s, k),
    };

    col()
        .key("root")
        .w_full()
        .h_full()
        .fill(k.c.page)
        .child(toolbar::view(s, k, insets))
        .child(Divider::horizontal().build(k))
        .child(
            col()
                .key("workspace")
                .grow(1.0)
                .min_w(0.0)
                .min_h(0.0)
                .w_full()
                .child(body),
        )
}
