mod app;
mod image_caches;
mod ipc_client;
mod workshop_view;

use app::VitrailApp;
use gpui_kit::component::{Theme, ThemeMode};
use gpui_kit::*;

fn main() {
    tracing_subscriber::fmt()
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_default_env()
                .unwrap_or_else(|_| tracing_subscriber::EnvFilter::new("warn")),
        )
        .init();

    gpui_kit::application()
        .with_assets(gpui_kit::assets::Assets)
        .run(|cx| {
            gpui_kit::init(cx);
            Theme::change(ThemeMode::Dark, None, cx);

            // Guarantee 0 MB RAM / 0 MB VRAM after closing the UI window on Linux.
            cx.on_window_closed(|cx, _window_id| {
                if cx.windows().is_empty() {
                    cx.quit();
                }
            })
            .detach();

            let options = WindowOptions {
                window_bounds: Some(WindowBounds::Windowed(Bounds::centered(
                    None,
                    size(px(1080.0), px(820.0)),
                    cx,
                ))),
                ..WindowOptions::default()
            };

            gpui_kit::open_window(options, cx, |window, cx| {
                cx.new(|cx| VitrailApp::new(window, cx))
            })
            .expect("failed to open Vitrail window");
        });
}
