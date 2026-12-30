//! zapros: an SQL IDE for PostgreSQL, MySQL, ClickHouse, Oracle and SQLite.

// (Windows: no console window beside the program's own.)
#![cfg_attr(all(windows, not(test)), windows_subsystem = "windows")]

mod ai;
mod ai_ui;
mod app;
mod spot;
mod blob;
mod block;
mod board;
mod board_ui;
mod card_text;
mod config;
mod dash;
mod dash_ui;
mod db;
mod design;
mod design_ui;
mod dialogs;
mod card;
mod chart;
mod ran;
mod import;
mod import_ui;
mod kanban;
mod kanban_ui;
mod keys;
mod drivers;
mod sync;
mod edit;
mod edit_ui;
mod editor;
mod export;
mod fonts;
mod i18n;
mod md;
mod multi;
mod nav;
mod icons;
mod icons_data;
mod notebook_ui;
mod outline_ui;
mod plan;
mod pw;
mod diff;
mod diff_ui;
mod drift;
mod results;
mod route;
mod script;
mod sched;
mod search;
mod seats;
mod sessions_ui;
mod themes;
mod titlebar;
mod secrets;
mod side;
mod snippets;
mod snippets_ui;
mod sql;
mod ui;
#[cfg(test)]
mod ui_tests;

fn main() -> eframe::Result {
    // The desktop's title bar, or the window's own (a setting).
    let settings: config::Settings = config::load(&config::config_dir().join("settings.json"));
    // Oracle's client from the folder chosen in the settings (it's loaded
    // once, on the first connection).
    drivers::prepare(&settings.oracle_client);
    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default().with_title("zapros").with_app_id(std::env::var("FLATPAK_ID").unwrap_or_else(|_| "zapros".into())).with_inner_size([1400.0, 900.0]).with_min_inner_size([700.0, 400.0]).with_decorations(settings.system_titlebar),
        // No waiting for the display in eglSwapBuffers: on Wayland a window
        // the compositor doesn't show (another workspace or screen, behind a
        // full-screen one) gets no frame callbacks, so the wait never ended
        // and the window stopped answering ("not responding"). Frames are
        // paced in App::ui instead. (As in Polka.)
        glow_options: eframe::egui_glow::GlowConfiguration { vsync: false, ..Default::default() },
        ..Default::default()
    };
    eframe::run_native("zapros", options, Box::new(|cc| Ok(Box::new(app::App::new(cc)))))
}
