//! Native desktop entry point for Rusty Voice.

mod app;
mod piano_roll;
mod views_audio;
mod views_library;
mod views_practice;
mod views_profile;
mod worker;

use eframe::egui;

fn main() -> eframe::Result<()> {
    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_title("Rusty Voice")
            .with_inner_size([1360.0, 860.0])
            .with_min_inner_size([960.0, 640.0])
            .with_drag_and_drop(true),
        ..Default::default()
    };

    eframe::run_native(
        "Rusty Voice",
        options,
        Box::new(|cc| Ok(Box::new(app::RustyVoiceApp::new(cc)))),
    )
}
