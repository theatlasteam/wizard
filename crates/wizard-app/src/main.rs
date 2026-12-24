mod format;
mod logo;
mod state;
mod theme;
mod views;
mod widgets;

use rune::AppSpec;

use crate::state::State;

fn main() {
    rune::run(AppSpec::<State> {
        scenes: &[
            ("emulator", State::scene_emulator),
            ("jellybean", State::scene_jellybean),
            ("gingerbread", State::scene_gingerbread),
            ("odin", State::scene_odin),
            ("live_emulator", State::scene_emulator),
            ("inspector", State::scene_inspector),
            ("console", State::scene_console),
        ],
        setup: Some(State::setup),
        poll: Some(State::poll),
        fonts: rune_theme_opencode::FONTS,
        families: rune_theme_opencode::FAMILIES,
        ..AppSpec::new("WIZard", (1280.0, 800.0), State::new, views::view)
    });
}
