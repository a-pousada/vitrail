use crate::app::VitrailApp;
use crate::components::primitives::{self, IconButton};
use crate::ipc_client::send_command_async;
use crate::theme;
use gpui_kit::assets::IconName as LucideIcon;
use gpui_kit::component::StyledExt as _;
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use vitrail_proto::{OutputPowerPolicy, OutputStatus, OutputTarget, Request, WallpaperSpec};

/// Renders the friendly Bottom Display Dock across the center column:
/// - Expanded (`display_dock_expanded == true`): generous proportional monitor silhouettes
///   with live wallpaper thumbnails, resolution/Hz, semantic policy dot, and clear action.
/// - Collapsed (`display_dock_expanded == false`): slim 34px bar with inline clickable pills.
pub fn render_display_dock(
    app: &VitrailApp,
    cx: &mut Context<VitrailApp>,
) -> impl IntoElement + use<> {
    let all_selected = app.selected_target == OutputTarget::All;
    let outputs: Vec<OutputStatus> = app
        .status
        .as_ref()
        .map(|s| s.outputs.clone())
        .unwrap_or_default();

    if !app.display_dock_expanded {
        let mut left = div()
            .h_flex()
            .items_center()
            .gap_2()
            .flex_1()
            .min_w_0()
            .overflow_hidden()
            .child(
                div()
                    .h_flex()
                    .items_center()
                    .gap_1p5()
                    .child(theme::lucide(
                        LucideIcon::Monitor,
                        theme::ICON_XS,
                        theme::text_muted(),
                    ))
                    .child(
                        div()
                            .text_size(px(theme::FONT_CAPTION))
                            .font_semibold()
                            .text_color(theme::text_muted())
                            .child("DISPLAYS"),
                    ),
            )
            .child(
                div()
                    .id("dock-slim-all")
                    .h(px(24.0))
                    .px_2p5()
                    .rounded_full()
                    .flex()
                    .items_center()
                    .text_size(px(theme::FONT_CAPTION))
                    .cursor_pointer()
                    .when(all_selected, |d| {
                        d.bg(theme::cta_primary_bg())
                            .font_semibold()
                            .text_color(theme::cta_primary_text())
                    })
                    .when(!all_selected, |d| {
                        d.bg(theme::bg_elevated())
                            .border_1()
                            .border_color(theme::border_subtle())
                            .text_color(theme::text_secondary())
                            .hover(|s| s.bg(theme::bg_hover()))
                    })
                    .on_click(cx.listener(|this, _, window, cx| {
                        this.select_target(OutputTarget::All, window, cx);
                    }))
                    .child("All"),
            );

        for out in &outputs {
            let selected_single =
                matches!(&app.selected_target, OutputTarget::Output(n) if n == &out.name);
            let selected = all_selected || selected_single;
            let out_name = out.name.clone();
            let active_title = app.resolve_wallpaper_title(&out.assignment.wallpaper);
            let policy_dot = match out.policy {
                OutputPowerPolicy::Active => theme::status_ok(),
                OutputPowerPolicy::Throttled { .. } | OutputPowerPolicy::Suspended => {
                    theme::status_warn()
                }
                OutputPowerPolicy::Paused => theme::text_muted(),
            };
            left = left.child(
                div()
                    .id(SharedString::from(format!("dock-slim-{}", out.name)))
                    .h(px(24.0))
                    .px_2p5()
                    .rounded_full()
                    .h_flex()
                    .items_center()
                    .gap_1p5()
                    .max_w(px(210.0))
                    .cursor_pointer()
                    .when(selected, |d| {
                        d.bg(theme::bg_elevated())
                            .border_1()
                            .border_color(theme::selection_ring())
                            .text_color(theme::text_primary())
                    })
                    .when(!selected, |d| {
                        d.bg(theme::bg_elevated())
                            .border_1()
                            .border_color(theme::border_subtle())
                            .text_color(theme::text_secondary())
                            .hover(|s| s.bg(theme::bg_hover()))
                    })
                    .on_click(cx.listener(move |this, _, window, cx| {
                        this.select_target(OutputTarget::Output(out_name.clone()), window, cx);
                    }))
                    .child(div().w(px(6.0)).h(px(6.0)).rounded_full().bg(policy_dot))
                    .child(
                        div()
                            .text_size(px(theme::FONT_CAPTION))
                            .font_medium()
                            .child(out.name.clone()),
                    )
                    .child(
                        div()
                            .text_size(px(theme::FONT_CAPTION))
                            .text_color(theme::text_muted())
                            .truncate()
                            .child(active_title),
                    ),
            );
        }

        return div()
            .w_full()
            .px(px(theme::INSPECTOR_INSET))
            .pb(px(theme::INSPECTOR_INSET))
            .child(
                div()
                    .h_flex()
                    .w_full()
                    .h(px(40.0))
                    .px_3p5()
                    .justify_between()
                    .items_center()
                    .gap_3()
                    .rounded(px(theme::RADIUS_INSPECTOR))
                    .bg(theme::bg_inspector())
                    .border_1()
                    .border_color(theme::border_subtle())
                    .child(left)
                    .child(
                        IconButton::new(
                            "dock-expand-btn",
                            LucideIcon::ChevronUp,
                            "Expand Display Dock (D)",
                        )
                        .size(26.0, theme::ICON_SM)
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.display_dock_expanded = true;
                            cx.notify();
                        })),
                    ),
            )
            .into_any_element();
    }

    // Expanded Display Dock
    let all_btn = div()
        .id("dock-all-toggle")
        .h(px(28.0))
        .px_3()
        .rounded_full()
        .h_flex()
        .items_center()
        .gap_1p5()
        .text_size(px(theme::FONT_BODY_SM))
        .cursor_pointer()
        .when(all_selected, |d| {
            d.bg(theme::cta_primary_bg())
                .font_semibold()
                .text_color(theme::cta_primary_text())
        })
        .when(!all_selected, |d| {
            d.bg(theme::bg_elevated())
                .border_1()
                .border_color(theme::border_subtle())
                .text_color(theme::text_secondary())
                .hover(|s| s.bg(theme::bg_hover()).text_color(theme::text_primary()))
        })
        .on_click(cx.listener(|this, _, window, cx| {
            this.select_target(OutputTarget::All, window, cx);
        }))
        .child(theme::lucide(
            LucideIcon::Monitor,
            theme::ICON_XS,
            if all_selected {
                theme::cta_primary_text()
            } else {
                theme::text_secondary()
            },
        ))
        .child("All Monitors");

    let left_col = div()
        .v_flex()
        .flex_shrink_0()
        .gap_2()
        .child(primitives::section_header(
            "DISPLAYS",
            Some(LucideIcon::Monitor),
            (!outputs.is_empty()).then_some(outputs.len()),
            None,
        ))
        .child(all_btn);

    let monitors_row: AnyElement = if outputs.is_empty() {
        div()
            .h(px(68.0))
            .flex_1()
            .rounded(px(theme::RADIUS_MD))
            .bg(theme::bg_elevated())
            .border_1()
            .border_color(theme::border_subtle())
            .h_flex()
            .items_center()
            .justify_center()
            .gap_2()
            .text_size(px(theme::FONT_BODY_SM))
            .text_color(theme::text_muted())
            .child(theme::lucide(
                LucideIcon::MonitorOff,
                theme::ICON_SM,
                theme::text_muted(),
            ))
            .child(if app.status.is_some() {
                "No active outputs detected"
            } else {
                "Daemon offline — connect vitraild to manage displays"
            })
            .into_any_element()
    } else {
        let mut row = div()
            .h_flex()
            .flex_1()
            .min_w_0()
            .items_center()
            .gap_2p5()
            .overflow_hidden();
        for out in &outputs {
            let w = out.logical_size[0].max(1) as f32;
            let h = out.logical_size[1].max(1) as f32;
            let aspect = (w / h).clamp(0.65, 2.5);
            let card_h: f32 = 64.0;
            let card_w = (card_h * aspect).clamp(96.0, 168.0);

            let selected_single =
                matches!(&app.selected_target, OutputTarget::Output(n) if n == &out.name);
            let selected = all_selected || selected_single;
            let out_name = out.name.clone();
            let clear_name = out.name.clone();
            let sock_for_clear = app.socket_path.clone();
            let thumb_path = app.resolve_wallpaper_thumb(&out.assignment.wallpaper);
            let active_title = app.resolve_wallpaper_title(&out.assignment.wallpaper);
            let policy_dot = match out.policy {
                OutputPowerPolicy::Active => theme::status_ok(),
                OutputPowerPolicy::Throttled { .. } | OutputPowerPolicy::Suspended => {
                    theme::status_warn()
                }
                OutputPowerPolicy::Paused => theme::text_muted(),
            };
            let tip_text = format!(
                "{} ({}x{} @ {:.0} Hz) - {}",
                out.name, out.logical_size[0], out.logical_size[1], out.refresh_hz, active_title
            );

            let screen_fill: AnyElement = if let Some(path) = thumb_path {
                img(path)
                    .image_cache(&app.thumb_cache)
                    .id(SharedString::from(format!("dock-thumb-{}", out.name)))
                    .size_full()
                    .object_fit(ObjectFit::Cover)
                    .into_any_element()
            } else if let WallpaperSpec::Procedural {
                primary_color,
                accent_color,
                ..
            } = out.assignment.wallpaper
            {
                div()
                    .size_full()
                    .bg(linear_gradient(
                        135.0,
                        linear_color_stop(theme::rgb_f32_to_hsla(primary_color), 0.0),
                        linear_color_stop(theme::rgb_f32_to_hsla(accent_color), 1.0),
                    ))
                    .into_any_element()
            } else {
                div()
                    .size_full()
                    .bg(theme::bg_elevated())
                    .flex()
                    .items_center()
                    .justify_center()
                    .child(theme::lucide(
                        LucideIcon::Monitor,
                        theme::ICON_MD,
                        theme::text_muted(),
                    ))
                    .into_any_element()
            };

            row = row.child(
                div()
                    .id(SharedString::from(format!("dock-mon-{}", out.name)))
                    .relative()
                    .w(px(card_w))
                    .min_w(px(88.0))
                    .h(px(card_h))
                    .flex_shrink(1.0)
                    .rounded(px(theme::RADIUS_MD))
                    .overflow_hidden()
                    .bg(theme::bg_elevated())
                    .border(if selected { px(1.5) } else { px(1.0) })
                    .border_color(if selected {
                        theme::selection_ring()
                    } else {
                        theme::border_medium()
                    })
                    .cursor_pointer()
                    .tooltip(primitives::tooltip_fn(tip_text))
                    .on_click(cx.listener(move |this, _, window, cx| {
                        this.select_target(OutputTarget::Output(out_name.clone()), window, cx);
                    }))
                    .child(screen_fill)
                    .child(
                        div()
                            .absolute()
                            .top(px(6.0))
                            .left(px(6.0))
                            .h_flex()
                            .items_center()
                            .gap_1()
                            .px_1p5()
                            .py_0p5()
                            .rounded_full()
                            .bg(theme::pill_frosted_bg())
                            .border_1()
                            .border_color(theme::border_subtle())
                            .child(div().w(px(6.0)).h(px(6.0)).rounded_full().bg(policy_dot))
                            .child(
                                div()
                                    .text_size(px(10.0))
                                    .font_semibold()
                                    .text_color(theme::text_primary())
                                    .child(out.name.clone()),
                            ),
                    )
                    .when(selected_single, |d| {
                        d.child(
                            div()
                                .absolute()
                                .top(px(5.0))
                                .right(px(5.0))
                                .on_mouse_down(MouseButton::Left, |_, _, cx| {
                                    cx.stop_propagation();
                                })
                                .child(
                                    IconButton::new(
                                        SharedString::from(format!("dock-clear-{}", clear_name)),
                                        LucideIcon::MonitorOff,
                                        format!("Clear wallpaper on {clear_name}"),
                                    )
                                    .size(22.0, theme::ICON_XS)
                                    .rounded_full()
                                    .frosted()
                                    .on_click(
                                        move |_, _, cx| {
                                            cx.stop_propagation();
                                            send_command_async(
                                                sock_for_clear.clone(),
                                                Request::ClearOutput {
                                                    target: OutputTarget::Output(
                                                        clear_name.clone(),
                                                    ),
                                                },
                                            );
                                        },
                                    ),
                                ),
                        )
                    })
                    .child(
                        div()
                            .absolute()
                            .bottom_0()
                            .left_0()
                            .right_0()
                            .h(px(34.0))
                            .bg(theme::card_vignette_bg())
                            .v_flex()
                            .justify_end()
                            .px_2()
                            .pb_1p5()
                            .child(
                                div()
                                    .text_size(px(10.0))
                                    .font_medium()
                                    .text_color(theme::text_primary())
                                    .truncate()
                                    .child(active_title),
                            )
                            .child(
                                div()
                                    .text_size(px(9.0))
                                    .text_color(theme::text_secondary())
                                    .truncate()
                                    .child(format!(
                                        "{}x{} · {:.0} Hz",
                                        out.logical_size[0], out.logical_size[1], out.refresh_hz
                                    )),
                            ),
                    ),
            );
        }
        row.into_any_element()
    };

    div()
        .w_full()
        .px(px(theme::INSPECTOR_INSET))
        .pb(px(theme::INSPECTOR_INSET))
        .child(
            div()
                .h_flex()
                .w_full()
                .px_4()
                .py_2p5()
                .gap_3()
                .items_center()
                .rounded(px(theme::RADIUS_INSPECTOR))
                .bg(theme::bg_inspector())
                .border_1()
                .border_color(theme::border_subtle())
                .child(left_col)
                .child(monitors_row)
                .child(
                    div().flex_shrink_0().child(
                        IconButton::new(
                            "dock-collapse-btn",
                            LucideIcon::ChevronDown,
                            "Collapse Display Dock (D)",
                        )
                        .size(28.0, theme::ICON_SM)
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.display_dock_expanded = false;
                            cx.notify();
                        })),
                    ),
                ),
        )
        .into_any_element()
}
