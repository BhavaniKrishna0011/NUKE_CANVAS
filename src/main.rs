mod memory;
mod app;
use nuke_desktop::board;
mod chat;
mod proc_scan;
mod theme;

use app::NukeApp;

fn main() -> eframe::Result<()> {
    memory::limit_pools();
    let native_options = eframe::NativeOptions {
        vsync: false,
        viewport: egui::ViewportBuilder::default()
            .with_title("NUKE")
            .with_app_id("nuke")
            .with_inner_size([1360.0, 820.0])
            .with_min_inner_size([820.0, 520.0]),
        ..Default::default()
    };

    eframe::run_native(
        "NUKE",
        native_options,
        Box::new(|cc| Ok(Box::new(NukeApp::new(cc)))),
    )
}
