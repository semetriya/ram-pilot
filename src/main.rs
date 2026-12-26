#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod app;
mod autostart;
mod cleaner;
mod hotkey;
mod i18n;
mod memory;
mod processes;
mod settings;
mod tray;
mod update;

use eframe::egui;

fn main() -> eframe::Result {
    let mut viewport = egui::ViewportBuilder::default()
        .with_title("RAM Pilot")
        .with_inner_size([app::WINDOW_WIDTH, app::WINDOW_HEIGHT])
        .with_resizable(false)
        .with_transparent(true);
    if let Some(icon) = load_icon() {
        viewport = viewport.with_icon(icon);
    }

    let options = eframe::NativeOptions {
        viewport,
        centered: true,
        ..Default::default()
    };

    eframe::run_native(
        "RAM Pilot",
        options,
        Box::new(|cc| Ok(Box::new(app::RamPilotApp::new(cc)))),
    )
}

fn load_icon() -> Option<egui::IconData> {
    let image = image::load_from_memory(include_bytes!("../assets/icon.png"))
        .ok()?
        .into_rgba8();
    let (width, height) = image.dimensions();
    Some(egui::IconData {
        rgba: image.into_raw(),
        width,
        height,
    })
}
