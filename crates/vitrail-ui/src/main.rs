mod app;
mod components;
mod image_caches;
mod ipc_client;
mod playlists_view;
mod property_sanitizer;
mod rules_view;
mod theme;
mod workshop_view;

use app::VitrailApp;
use gpui_kit::*;

fn main() {
    tracing_subscriber::fmt()
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_default_env()
                .unwrap_or_else(|_| tracing_subscriber::EnvFilter::new("warn")),
        )
        .init();

    gpui_kit::application()
        .with_assets(gpui_kit::assets::AllAssets)
        .run(|cx| {
            cx.set_app_identity(theme::APP_ID, theme::APP_NAME);
            gpui_kit::init(cx);
            theme::install_vitrail_theme(cx);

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
                    size(px(1360.0), px(860.0)),
                    cx,
                ))),
                titlebar: Some(TitlebarOptions {
                    title: Some(theme::APP_NAME.into()),
                    ..TitlebarOptions::default()
                }),
                app_id: Some(theme::APP_ID.to_string()),
                icon: theme::window_icon_rgba(),
                ..WindowOptions::default()
            };

            gpui_kit::open_window(options, cx, |window, cx| {
                cx.new(|cx| VitrailApp::new(window, cx))
            })
            .expect("failed to open Vitrail window");
        });
}
