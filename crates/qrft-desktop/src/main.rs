// リリースビルドではコンソールウィンドウを出さない
#![cfg_attr(all(windows, not(debug_assertions)), windows_subsystem = "windows")]

mod app;
mod camera;
mod fonts;

fn main() -> eframe::Result {
    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_title("QR File Transfer")
            .with_inner_size([1100.0, 760.0])
            .with_min_inner_size([640.0, 480.0])
            .with_drag_and_drop(true),
        // Windows on ARM は DirectX 12 (wgpu)、それ以外は OpenGL (glow)
        #[cfg(all(windows, target_arch = "aarch64"))]
        renderer: eframe::Renderer::Wgpu,
        ..Default::default()
    };
    eframe::run_native(
        "QR File Transfer",
        options,
        Box::new(|cc| {
            fonts::install_japanese_font(&cc.egui_ctx);
            Ok(Box::new(app::App::new(cc)))
        }),
    )
}
