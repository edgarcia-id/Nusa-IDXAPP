#![cfg_attr(all(windows, not(debug_assertions)), windows_subsystem = "windows")]

mod detector;
mod exchange;
mod favorites;
mod news;
mod position;
mod ui;
mod worker;

pub fn brand_icon() -> Option<eframe::egui::IconData> {
    eframe::icon_data::from_png_bytes(include_bytes!("../assets/nusa-idxapp.png")).ok()
}

fn main() -> eframe::Result<()> {
    let mut viewport = eframe::egui::ViewportBuilder::default()
        .with_inner_size([1240.0, 740.0])
        .with_min_inner_size([1050.0, 700.0]);
    if let Some(icon) = brand_icon() {
        viewport = viewport.with_icon(icon);
    }
    let options = eframe::NativeOptions {
        viewport,
        ..Default::default()
    };

    eframe::run_native(
        "Nusa IDXAPP",
        options,
        Box::new(|cc| {
            let exchange = exchange::Indodax::new()?;
            let worker = worker::Worker::start(exchange, cc.egui_ctx.clone());
            Ok(Box::new(ui::App::new(cc, worker)))
        }),
    )
}
