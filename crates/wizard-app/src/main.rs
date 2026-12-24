#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod format;
mod logo;
mod mockups;
mod state;
mod theme;
mod views;
mod widgets;

use rune::{App, AppSpec, Titlebar};

use crate::state::State;

fn main() {
    let _ = rune::set_app_icon(include_bytes!("../../../assets/icon-256.png").to_vec());

    App::new(AppSpec::<State> {
        min_size: Some((1024.0, 680.0)),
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
    })
    .app_id("dev.theatlasteam.wizard")
    .titlebar(Titlebar::new(50.0).own_frame(true))
    .run();
}
