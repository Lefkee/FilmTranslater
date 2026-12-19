mod app;
mod theme;

fn main() -> eframe::Result<()> {
    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_title("Local Dub Studio")
            .with_inner_size([1180.0, 760.0])
            .with_min_inner_size([620.0, 480.0])
            .with_decorations(false)
            .with_resizable(true),
        ..Default::default()
    };
    eframe::run_native(
        "Local Dub Studio",
        options,
        Box::new(|cc| Ok(Box::new(app::DubApp::new(cc)))),
    )
}
