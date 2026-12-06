use crate::app::VitrailApp;
use crate::ipc_client::{send_command_async, spawn_daemon_process};
use crate::theme;
use gpui_kit::assets::IconName as LucideIcon;
use gpui_kit::component::StyledExt as _;
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use vitrail_proto::{OutputPowerPolicy, Request};

/// Renders the contents of the footer `DiagnosticsPopover`:
/// daemon PID, compositor version, per-output telemetry (resolution, scale, backend,
/// real-time FPS/Hz, cursor mode, power policy), plus `Rescan Steam` and `Reload Daemon`.
pub fn render_diagnostics_content(
    app_entity: Entity<VitrailApp>,
    cx: &App,
) -> impl IntoElement + use<> {
    let app = app_entity.read(cx);
    let status = app.status.clone();
    let disconnect_reason = app.disconnect_reason.clone();
    let scanning = app.scanning_catalog;
    let socket_path = app.socket_path.clone();
    let sync_summary = app.sync_summary.clone();

    let (status_color, status_title, status_sub) = if let Some(st) = &status {
        (
            theme::status_ok(),
            format!("Daemon PID {}", st.pid),
            st.compositor.clone(),
        )
    } else {
        (
            theme::status_err(),
            "Daemon Disconnected".to_string(),
            disconnect_reason.unwrap_or_else(|| "vitraild offline".to_string()),
        )
    };

    let mut outputs_col = div().v_flex().gap_2();
    if let Some(st) = &status {
        for out in &st.outputs {
            let (policy_color, policy_label) = match out.policy {
                OutputPowerPolicy::Active => (theme::status_ok(), "Active".to_string()),
                OutputPowerPolicy::Throttled { fps } => {
                    (theme::status_warn(), format!("{fps} FPS"))
                }
                OutputPowerPolicy::Paused => (theme::text_muted(), "Paused".to_string()),
                OutputPowerPolicy::Suspended => (theme::status_warn(), "Suspended".to_string()),
            };
            let backend_label = match &out.video_backend {
                Some(dec) => format!("Video ({dec})"),
                None if !out.presentation_path.is_empty() => out.presentation_path.clone(),
                None => "wgpu".to_string(),
            };
            let active_title = app.resolve_wallpaper_title(&out.assignment.wallpaper);

            outputs_col = outputs_col.child(
                div()
                    .v_flex()
                    .gap_1()
                    .p_2p5()
                    .rounded(px(theme::RADIUS_MD))
                    .bg(theme::bg_elevated())
                    .border_1()
                    .border_color(theme::border_subtle())
                    .child(
                        div()
                            .h_flex()
                            .justify_between()
                            .items_center()
                            .gap_2()
                            .child(
                                div()
                                    .h_flex()
                                    .items_center()
                                    .gap_2()
                                    .child(
                                        div().w(px(6.0)).h(px(6.0)).rounded_full().bg(policy_color),
                                    )
                                    .child(
                                        div()
                                            .text_xs()
                                            .font_semibold()
                                            .text_color(theme::text_primary())
                                            .child(out.name.clone()),
                                    )
                                    .child(
                                        div()
                                            .text_xs()
                                            .text_color(theme::text_muted())
                                            .truncate()
                                            .max_w(px(150.0))
                                            .child(active_title),
                                    ),
                            )
                            .child(div().text_xs().text_color(policy_color).child(policy_label)),
                    )
                    .child(
                        div()
                            .h_flex()
                            .justify_between()
                            .items_center()
                            .text_xs()
                            .text_color(theme::text_secondary())
                            .child(format!(
                                "{}×{} → {}×{} ({:.2}×)",
                                out.logical_size[0],
                                out.logical_size[1],
                                out.physical_size[0],
                                out.physical_size[1],
                                out.scale_factor
                            ))
                            .child(format!(
                                "{:.1} / {:.0} Hz",
                                out.estimated_fps, out.refresh_hz
                            )),
                    )
                    .child(
                        div()
                            .h_flex()
                            .justify_between()
                            .items_center()
                            .text_xs()
                            .text_color(theme::text_muted())
                            .child(backend_label)
                            .child(format!("Cursor: {}", out.cursor_tracking_mode.label())),
                    ),
            );
        }
    }

    let app_for_rescan = app_entity.clone();
    let sock_for_reload = socket_path.clone();

    div()
        .v_flex()
        .w(px(340.0))
        .gap_3()
        .p_3()
        .rounded(px(theme::RADIUS_CARD))
        .bg(theme::bg_popover())
        .border_1()
        .border_color(theme::border_strong())
        .child(
            div()
                .h_flex()
                .justify_between()
                .items_center()
                .child(
                    div()
                        .v_flex()
                        .gap_0p5()
                        .child(
                            div()
                                .h_flex()
                                .items_center()
                                .gap_2()
                                .child(div().w(px(7.0)).h(px(7.0)).rounded_full().bg(status_color))
                                .child(
                                    div()
                                        .text_sm()
                                        .font_semibold()
                                        .text_color(theme::text_primary())
                                        .child(status_title),
                                ),
                        )
                        .child(
                            div()
                                .text_xs()
                                .text_color(theme::text_secondary())
                                .child(status_sub),
                        ),
                )
                .when_some(sync_summary, |d, s| {
                    d.child(
                        div()
                            .text_xs()
                            .text_color(theme::text_muted())
                            .child(format!("{} items", s.total_discovered)),
                    )
                }),
        )
        .when(status.is_some(), |d| d.child(outputs_col))
        .child(
            div()
                .h_flex()
                .gap_2()
                .pt_2()
                .border_t_1()
                .border_color(theme::border_subtle())
                .child(
                    div()
                        .id("diag-rescan-steam")
                        .h_flex()
                        .flex_1()
                        .items_center()
                        .justify_center()
                        .gap_1p5()
                        .h(px(30.0))
                        .px_2p5()
                        .rounded(px(theme::RADIUS_SM))
                        .bg(theme::bg_elevated())
                        .border_1()
                        .border_color(theme::border_subtle())
                        .text_xs()
                        .text_color(theme::text_primary())
                        .cursor_pointer()
                        .hover(|s| s.bg(theme::bg_hover()))
                        .on_click(move |_, _, cx| {
                            app_for_rescan.update(cx, |this, cx| {
                                this.trigger_steam_scan(cx);
                            });
                        })
                        .child(theme::lucide(
                            LucideIcon::RefreshCw,
                            12.0,
                            theme::text_secondary(),
                        ))
                        .child(if scanning {
                            "Scanning..."
                        } else {
                            "Rescan Steam"
                        }),
                )
                .when(status.is_some(), |d| {
                    d.child(
                        div()
                            .id("diag-reload-daemon")
                            .h_flex()
                            .flex_1()
                            .items_center()
                            .justify_center()
                            .gap_1p5()
                            .h(px(30.0))
                            .px_2p5()
                            .rounded(px(theme::RADIUS_SM))
                            .bg(theme::bg_elevated())
                            .border_1()
                            .border_color(theme::border_subtle())
                            .text_xs()
                            .text_color(theme::text_primary())
                            .cursor_pointer()
                            .hover(|s| s.bg(theme::bg_hover()))
                            .on_click(move |_, _, _| {
                                send_command_async(sock_for_reload.clone(), Request::ReloadConfig);
                            })
                            .child(theme::lucide(
                                LucideIcon::RotateCcw,
                                12.0,
                                theme::text_secondary(),
                            ))
                            .child("Reload Daemon"),
                    )
                })
                .when(status.is_none(), |d| {
                    d.child(
                        div()
                            .id("diag-start-daemon")
                            .h_flex()
                            .flex_1()
                            .items_center()
                            .justify_center()
                            .gap_1p5()
                            .h(px(30.0))
                            .px_2p5()
                            .rounded(px(theme::RADIUS_SM))
                            .bg(theme::cta_primary_bg())
                            .text_xs()
                            .font_semibold()
                            .text_color(theme::cta_primary_text())
                            .cursor_pointer()
                            .hover(|s| s.bg(theme::cta_primary_hover()))
                            .on_click(|_, _, _| {
                                if let Err(err) = spawn_daemon_process() {
                                    tracing::error!(%err, "failed to launch vitraild");
                                }
                            })
                            .child(theme::lucide(
                                LucideIcon::Power,
                                12.0,
                                theme::cta_primary_text(),
                            ))
                            .child("Start vitraild"),
                    )
                }),
        )
}
