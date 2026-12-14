use crate::app::VitrailApp;
use crate::components::primitives::{self, IconButton};
use crate::ipc_client::send_command_async;
use crate::theme;
use gpui_kit::assets::IconName as LucideIcon;
use gpui_kit::component::StyledExt as _;
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use vitrail_proto::{OutputPowerPolicy, OutputStatus, OutputTarget, Request, WallpaperSpec};

fn policy_short_label(policy: OutputPowerPolicy) -> (&'static str, Hsla) {
    match policy {
        OutputPowerPolicy::Active => ("Active", theme::accent_cobalt()),
        OutputPowerPolicy::Throttled { .. } => ("Throttled", theme::status_warn()),
        OutputPowerPolicy::Suspended => ("Suspended", theme::status_warn()),
        OutputPowerPolicy::Paused => ("Idle", theme::text_muted()),
    }
}

/// Renders the compact flush Bottom Display Bar (`~54px` expanded / `34px` collapsed):
/// - Left: monospace `DISPLAYS · N` header + rectangular inverted `ALL MONITORS` button
/// - Center: horizontal compact monitor chips with thumbnail + monospace `DP-1 · 144Hz · Active`
/// - Right: collapse/expand toggle (`D`)
pub fn render_display_dock(
    app: &VitrailApp,
    cx: &mut Context<VitrailApp>,
) -> impl IntoElement + use<> {
    let mono = theme::mono_font(cx);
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
                    .font_family(mono.clone())
                    .text_size(px(10.5))
                    .font_semibold()
                    .text_color(theme::text_muted())
                    .child(format!("DISPLAYS · {}", outputs.len())),
            )
            .child(
                div()
                    .id("dock-slim-all")
                    .h(px(22.0))
                    .px_2()
                    .rounded(px(theme::RADIUS_SM))
                    .flex()
                    .items_center()
                    .font_family(mono.clone())
                    .text_size(px(10.5))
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
                    .child("ALL MONITORS"),
            );

        for out in &outputs {
            let selected_single =
                matches!(&app.selected_target, OutputTarget::Output(n) if n == &out.name);
            let selected = all_selected || selected_single;
            let out_name = out.name.clone();
            let (state_lbl, policy_dot) = policy_short_label(out.policy);
            left = left.child(
                div()
                    .id(SharedString::from(format!("dock-slim-{}", out.name)))
                    .h(px(22.0))
                    .px_2()
                    .rounded(px(theme::RADIUS_SM))
                    .h_flex()
                    .items_center()
                    .gap_1p5()
                    .cursor_pointer()
                    .when(selected, |d| {
                        d.bg(theme::bg_elevated())
                            .border_1()
                            .border_color(theme::accent_cobalt())
                            .text_color(theme::text_primary())
                    })
                    .when(!selected, |d| {
                        d.bg(theme::bg_elevated())
                            .border_1()
                            .border_color(theme::border_subtle())
                            .text_color(theme::text_secondary())
                            .hover(|s| s.bg(theme::bg_hover()).text_color(theme::text_primary()))
                    })
                    .on_click(cx.listener(move |this, _, window, cx| {
                        this.select_target(OutputTarget::Output(out_name.clone()), window, cx);
                    }))
                    .child(div().w(px(5.0)).h(px(5.0)).rounded_full().bg(policy_dot))
                    .child(
                        div()
                            .font_family(mono.clone())
                            .text_size(px(10.5))
                            .child(format!(
                                "{} · {:.0}Hz · {}",
                                out.name, out.refresh_hz, state_lbl
                            )),
                    ),
            );
        }

        return div()
            .h_flex()
            .w_full()
            .h(px(theme::BOTTOM_BAR_COLLAPSED_HEIGHT))
            .px(px(theme::GALLERY_PADDING))
            .justify_between()
            .items_center()
            .gap_3()
            .bg(theme::bg_rail())
            .border_t_1()
            .border_color(theme::border_subtle())
            .flex_shrink_0()
            .child(left)
            .child(
                IconButton::new(
                    "dock-expand-btn",
                    LucideIcon::ChevronUp,
                    "Expand Display Dock (D)",
                )
                .size(24.0, theme::ICON_XS)
                .on_click(cx.listener(|this, _, _, cx| {
                    this.display_dock_expanded = true;
                    cx.notify();
                })),
            )
            .into_any_element();
    }

    // Expanded Compact Display Bar (~58px)
    let all_btn = div()
        .id("dock-all-toggle")
        .h(px(24.0))
        .px_2p5()
        .rounded(px(theme::RADIUS_SM))
        .h_flex()
        .items_center()
        .justify_center()
        .font_family(mono.clone())
        .text_size(px(10.5))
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
        .child("ALL MONITORS");

    let left_col = div()
        .v_flex()
        .flex_shrink_0()
        .gap_1()
        .child(
            div()
                .font_family(mono.clone())
                .text_size(px(10.0))
                .font_semibold()
                .text_color(theme::text_muted())
                .child(format!("DISPLAYS · {}", outputs.len())),
        )
        .child(all_btn);

    let monitors_row: AnyElement = if outputs.is_empty() {
        div()
            .h(px(46.0))
            .flex_1()
            .rounded(px(theme::RADIUS_MD))
            .bg(theme::bg_elevated())
            .border_1()
            .border_color(theme::border_subtle())
            .h_flex()
            .items_center()
            .justify_center()
            .gap_2()
            .font_family(mono)
            .text_size(px(theme::FONT_CAPTION))
            .text_color(theme::text_muted())
            .child(theme::lucide(
                LucideIcon::MonitorOff,
                theme::ICON_XS,
                theme::text_muted(),
            ))
            .child(if app.status.is_some() {
                "No active outputs detected"
            } else {
                "Daemon offline — start vitraild to manage displays"
            })
            .into_any_element()
    } else {
        let mut row = div()
            .h_flex()
            .flex_1()
            .min_w_0()
            .items_center()
            .gap_2()
            .overflow_hidden();

        for out in &outputs {
            let selected_single =
                matches!(&app.selected_target, OutputTarget::Output(n) if n == &out.name);
            let selected = all_selected || selected_single;
            let out_name = out.name.clone();
            let clear_name = out.name.clone();
            let sock_for_clear = app.socket_path.clone();
            let thumb_path = app.resolve_wallpaper_thumb(&out.assignment.wallpaper);
            let active_title = app.resolve_wallpaper_title(&out.assignment.wallpaper);
            let (state_lbl, policy_dot) = policy_short_label(out.policy);
            let tip_text = format!(
                "{} ({}x{} @ {:.0} Hz) — {}",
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
                        theme::ICON_SM,
                        theme::text_muted(),
                    ))
                    .into_any_element()
            };

            row = row.child(
                div()
                    .id(SharedString::from(format!("dock-mon-{}", out.name)))
                    .relative()
                    .w(px(164.0))
                    .min_w(px(124.0))
                    .h(px(46.0))
                    .flex_shrink(1.0)
                    .rounded(px(theme::RADIUS_MD))
                    .overflow_hidden()
                    .bg(theme::bg_elevated())
                    .border_1()
                    .border_color(if selected_single {
                        theme::accent_cobalt()
                    } else if selected {
                        theme::border_strong()
                    } else {
                        theme::border_subtle()
                    })
                    .cursor_pointer()
                    .tooltip(primitives::tooltip_fn(tip_text))
                    .on_click(cx.listener(move |this, _, window, cx| {
                        this.select_target(OutputTarget::Output(out_name.clone()), window, cx);
                    }))
                    .child(screen_fill)
                    .when(selected_single, |d| {
                        d.child(
                            div()
                                .absolute()
                                .top(px(3.0))
                                .right(px(3.0))
                                .on_mouse_down(MouseButton::Left, |_, _, cx| {
                                    cx.stop_propagation();
                                })
                                .child(
                                    IconButton::new(
                                        SharedString::from(format!("dock-clear-{}", clear_name)),
                                        LucideIcon::MonitorOff,
                                        format!("Clear wallpaper on {clear_name}"),
                                    )
                                    .size(18.0, 10.0)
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
                            .h_flex()
                            .items_center()
                            .gap_1()
                            .px_1p5()
                            .py(px(2.0))
                            .bg(theme::pill_frosted_bg())
                            .border_t_1()
                            .border_color(theme::border_subtle())
                            .child(
                                div()
                                    .w(px(5.0))
                                    .h(px(5.0))
                                    .flex_shrink_0()
                                    .rounded_full()
                                    .bg(policy_dot),
                            )
                            .child(
                                div()
                                    .font_family(mono.clone())
                                    .text_size(px(9.5))
                                    .text_color(theme::text_primary())
                                    .truncate()
                                    .child(format!(
                                        "{} · {:.0}Hz · {}",
                                        out.name, out.refresh_hz, state_lbl
                                    )),
                            ),
                    ),
            );
        }
        row.into_any_element()
    };

    div()
        .h_flex()
        .w_full()
        .h(px(theme::BOTTOM_BAR_HEIGHT))
        .px(px(theme::GALLERY_PADDING))
        .gap_3()
        .items_center()
        .bg(theme::bg_rail())
        .border_t_1()
        .border_color(theme::border_subtle())
        .flex_shrink_0()
        .child(left_col)
        .child(monitors_row)
        .child(
            div().flex_shrink_0().child(
                IconButton::new(
                    "dock-collapse-btn",
                    LucideIcon::ChevronDown,
                    "Collapse Display Dock (D)",
                )
                .size(24.0, theme::ICON_XS)
                .on_click(cx.listener(|this, _, _, cx| {
                    this.display_dock_expanded = false;
                    cx.notify();
                })),
            ),
        )
        .into_any_element()
}
