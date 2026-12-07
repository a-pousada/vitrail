use crate::app::{ActiveTab, VitrailApp};
use crate::components::PopoverTrigger;
use crate::components::diagnostics_popover::render_diagnostics_content;
use crate::components::primitives::{self, IconButton};
use crate::ipc_client::send_command_async;
use crate::theme;
use gpui_kit::assets::IconName as LucideIcon;
use gpui_kit::component::StyledExt as _;
use gpui_kit::component::popover::Popover;
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use vitrail_proto::{OutputPowerPolicy, OutputStatus, OutputTarget, Request, WallpaperSpec};

/// Renders Zone A — Left Sidebar (`220px`, `bg_rail`, subtle right border):
/// Brand header, vertical navigation (`Library`, `Favorites`, `Workshop`, `Rules`),
/// proportional `MONITORS` visual mini-map with active wallpaper thumbnails,
/// and discreet footer with `Connected` diagnostics popover + Pause/Resume button.
pub fn render_sidebar(app: &VitrailApp, cx: &mut Context<VitrailApp>) -> impl IntoElement + use<> {
    let connected = app.status.is_some();
    let globally_paused = app
        .status
        .as_ref()
        .and_then(|s| s.global_paused_override)
        .unwrap_or(false);
    let fav_count = app.favorites_count();

    let brand = div()
        .h_flex()
        .items_center()
        .gap_2p5()
        .px_4()
        .pt_5()
        .pb_4()
        .child(theme::brand_logo(20.0, theme::text_primary()))
        .child(
            div()
                .text_base()
                .font_semibold()
                .text_color(theme::text_primary())
                .child("Vitrail"),
        );

    let nav_items: [(ActiveTab, LucideIcon, &'static str, Option<usize>); 4] = [
        (ActiveTab::Library, LucideIcon::LayoutGrid, "Library", None),
        (
            ActiveTab::Favorites,
            LucideIcon::Heart,
            "Favorites",
            (fav_count > 0).then_some(fav_count),
        ),
        (ActiveTab::Workshop, LucideIcon::Compass, "Workshop", None),
        (
            ActiveTab::Rules,
            LucideIcon::SlidersHorizontal,
            "Rules",
            None,
        ),
    ];

    let nav = nav_items.into_iter().fold(
        div().v_flex().gap_1().px_3(),
        |col, (tab, icon, label, badge_count)| {
            let active = app.active_tab == tab;
            col.child(
                div()
                    .id(SharedString::from(format!("nav-{label}")))
                    .relative()
                    .h_flex()
                    .items_center()
                    .justify_between()
                    .h(px(34.0))
                    .px_2p5()
                    .rounded(px(theme::RADIUS_MD))
                    .cursor_pointer()
                    .when(active, |d| {
                        d.bg(theme::bg_elevated())
                            .border_1()
                            .border_color(theme::border_subtle())
                            .child(
                                div()
                                    .absolute()
                                    .left_0()
                                    .top(px(7.0))
                                    .bottom(px(7.0))
                                    .w(px(2.5))
                                    .rounded_full()
                                    .bg(theme::accent_cobalt()),
                            )
                    })
                    .when(!active, |d| d.hover(|s| s.bg(theme::bg_hover())))
                    .on_click(cx.listener(move |this, _, window, cx| {
                        this.switch_tab(tab, window, cx);
                    }))
                    .child(
                        div()
                            .h_flex()
                            .items_center()
                            .gap_2p5()
                            .child(theme::lucide(
                                icon,
                                theme::ICON_MD,
                                if active {
                                    theme::accent_cobalt()
                                } else {
                                    theme::text_secondary()
                                },
                            ))
                            .child(
                                div()
                                    .text_size(px(theme::FONT_BODY))
                                    .when(active, |d| d.font_medium())
                                    .text_color(if active {
                                        theme::text_primary()
                                    } else {
                                        theme::text_secondary()
                                    })
                                    .child(label),
                            ),
                    )
                    .when_some(badge_count, |d, cnt| {
                        d.child(
                            div()
                                .text_size(px(theme::FONT_CAPTION))
                                .text_color(theme::text_muted())
                                .child(cnt.to_string()),
                        )
                    }),
            )
        },
    );

    let monitors_widget = render_monitors_minimap(app, cx);

    let app_entity = cx.entity().clone();
    let status_trigger = PopoverTrigger::new(
        div()
            .id("sidebar-diagnostics-trigger")
            .h_flex()
            .items_center()
            .gap_2()
            .px_2()
            .py_1()
            .rounded(px(theme::RADIUS_SM))
            .cursor_pointer()
            .hover(|s| s.bg(theme::bg_hover()))
            .child(div().w(px(7.0)).h(px(7.0)).rounded_full().bg(if connected {
                theme::status_ok()
            } else {
                theme::status_err()
            }))
            .child(
                div()
                    .text_xs()
                    .font_medium()
                    .text_color(if connected {
                        theme::text_secondary()
                    } else {
                        theme::status_err()
                    })
                    .child(if connected {
                        "Connected"
                    } else {
                        "Disconnected"
                    }),
            ),
    );

    let diagnostics_popover = Popover::new("diagnostics-popover")
        .anchor(Anchor::BottomLeft)
        .offset(px(8.0))
        .appearance(false)
        .trigger(status_trigger)
        .content(move |_state, _window, cx| render_diagnostics_content(app_entity.clone(), cx));

    let sock_for_pause = app.socket_path.clone();
    let pause_button = IconButton::new(
        "sidebar-pause-toggle",
        if globally_paused {
            LucideIcon::Play
        } else {
            LucideIcon::Pause
        },
        if !connected {
            "Daemon disconnected"
        } else if globally_paused {
            "Resume all wallpapers (P)"
        } else {
            "Pause all wallpapers (P)"
        },
    )
    .size(28.0, theme::ICON_SM)
    .rounded_full()
    .active(globally_paused)
    .disabled(!connected)
    .on_click(move |_, _, _| {
        send_command_async(
            sock_for_pause.clone(),
            Request::SetGlobalOverride {
                paused: if globally_paused { None } else { Some(true) },
            },
        );
    });

    let shortcuts_button = IconButton::new(
        "sidebar-shortcuts-btn",
        LucideIcon::Keyboard,
        "Keyboard shortcuts (?)",
    )
    .size(28.0, theme::ICON_SM)
    .rounded_full()
    .active(app.shortcuts_modal_open)
    .on_click(cx.listener(|this, _, _, cx| {
        this.shortcuts_modal_open = !this.shortcuts_modal_open;
        cx.notify();
    }));

    let footer = div()
        .h_flex()
        .items_center()
        .justify_between()
        .px_3()
        .py_3()
        .border_t_1()
        .border_color(theme::border_subtle())
        .child(diagnostics_popover)
        .child(
            div()
                .h_flex()
                .items_center()
                .gap_1p5()
                .child(shortcuts_button)
                .child(pause_button),
        );

    div()
        .v_flex()
        .w(px(theme::SIDEBAR_WIDTH))
        .flex_shrink_0()
        .h_full()
        .bg(theme::bg_rail())
        .border_r_1()
        .border_color(theme::border_subtle())
        .child(brand)
        .child(nav)
        .child(div().flex_1())
        .child(monitors_widget)
        .child(footer)
}

fn render_monitors_minimap(
    app: &VitrailApp,
    cx: &mut Context<VitrailApp>,
) -> impl IntoElement + use<> {
    let all_selected = app.selected_target == OutputTarget::All;
    let outputs: Vec<OutputStatus> = app
        .status
        .as_ref()
        .map(|s| s.outputs.clone())
        .unwrap_or_default();

    let all_toggle = div()
        .id("monitors-all-toggle")
        .px_2()
        .py_0p5()
        .rounded_full()
        .text_size(px(theme::FONT_CAPTION))
        .font_medium()
        .cursor_pointer()
        .when(all_selected, |d| {
            d.bg(theme::cta_primary_bg())
                .text_color(theme::cta_primary_text())
        })
        .when(!all_selected, |d| {
            d.bg(theme::bg_elevated())
                .text_color(theme::text_secondary())
                .border_1()
                .border_color(theme::border_subtle())
                .hover(|s| s.bg(theme::bg_hover()))
        })
        .on_click(cx.listener(|this, _, window, cx| {
            this.select_target(OutputTarget::All, window, cx);
        }))
        .child("All")
        .into_any_element();

    let header = primitives::section_header(
        "MONITORS",
        Some(LucideIcon::Monitor),
        None,
        Some(all_toggle),
    );

    let silhouettes: AnyElement = if outputs.is_empty() {
        div()
            .h(px(64.0))
            .rounded(px(theme::RADIUS_MD))
            .bg(theme::bg_elevated())
            .border_1()
            .border_color(theme::border_subtle())
            .flex()
            .items_center()
            .justify_center()
            .text_xs()
            .text_color(theme::text_muted())
            .child(if app.status.is_some() {
                "No outputs"
            } else {
                "Daemon offline"
            })
            .into_any_element()
    } else {
        // Compute proportional silhouette widths inside ~188px inner sidebar width.
        let inner_w: f32 = theme::SIDEBAR_WIDTH - 32.0;
        let gap: f32 = 8.0;
        let total_gaps = gap * (outputs.len().saturating_sub(1) as f32);
        let usable_w = (inner_w - total_gaps).max(60.0);

        let raw_aspects: Vec<f32> = outputs
            .iter()
            .map(|o| {
                let w = o.logical_size[0].max(1) as f32;
                let h = o.logical_size[1].max(1) as f32;
                (w / h).clamp(0.55, 2.6)
            })
            .collect();
        let aspect_sum: f32 = raw_aspects.iter().sum::<f32>().max(0.5);
        let max_h: f32 = 54.0;

        let mut row = div().h_flex().items_end().justify_center().gap(px(gap));
        for (out, aspect) in outputs.iter().zip(raw_aspects) {
            let w_px = (usable_w * (aspect / aspect_sum)).clamp(42.0, usable_w);
            let h_px = (w_px / aspect).clamp(32.0, max_h);
            let selected_single =
                matches!(&app.selected_target, OutputTarget::Output(n) if n == &out.name);
            let selected = all_selected || selected_single;
            let out_name = out.name.clone();
            let thumb_path = app.resolve_wallpaper_thumb(&out.assignment.wallpaper);
            let active_title = app.resolve_wallpaper_title(&out.assignment.wallpaper);
            let policy_dot_color = match out.policy {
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
            let sock_for_clear = app.socket_path.clone();
            let clear_name = out.name.clone();

            let screen_fill: AnyElement = if let Some(path) = thumb_path {
                img(path)
                    .image_cache(&app.thumb_cache)
                    .id(SharedString::from(format!("mon-thumb-{}", out.name)))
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
                        14.0,
                        theme::text_muted(),
                    ))
                    .into_any_element()
            };

            row = row.child(
                div()
                    .id(SharedString::from(format!("minimap-{}", out.name)))
                    .v_flex()
                    .items_center()
                    .gap_1()
                    .cursor_pointer()
                    .tooltip(primitives::tooltip_fn(tip_text))
                    .on_click(cx.listener(move |this, _, window, cx| {
                        this.select_target(OutputTarget::Output(out_name.clone()), window, cx);
                    }))
                    .child(
                        div()
                            .relative()
                            .w(px(w_px))
                            .h(px(h_px))
                            .rounded(px(theme::RADIUS_SM))
                            .overflow_hidden()
                            .bg(theme::bg_elevated())
                            .border(if selected { px(1.5) } else { px(1.0) })
                            .border_color(if selected {
                                theme::selection_ring()
                            } else {
                                theme::border_medium()
                            })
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
                                                SharedString::from(format!(
                                                    "clear-out-{}",
                                                    clear_name
                                                )),
                                                LucideIcon::MonitorOff,
                                                format!("Clear wallpaper on {clear_name}"),
                                            )
                                            .size(20.0, 11.0)
                                            .rounded_full()
                                            .frosted()
                                            .on_click(move |_, _, cx| {
                                                cx.stop_propagation();
                                                send_command_async(
                                                    sock_for_clear.clone(),
                                                    Request::ClearOutput {
                                                        target: OutputTarget::Output(
                                                            clear_name.clone(),
                                                        ),
                                                    },
                                                );
                                            }),
                                        ),
                                )
                            }),
                    )
                    .child(
                        div()
                            .h_flex()
                            .items_center()
                            .gap_1()
                            .child(div().w(px(5.0)).h(px(5.0)).rounded_full().bg(policy_dot_color))
                            .child(
                                div()
                                    .text_size(px(theme::FONT_CAPTION))
                                    .when(selected, |d| d.font_medium())
                                    .text_color(if selected {
                                        theme::text_primary()
                                    } else {
                                        theme::text_muted()
                                    })
                                    .child(out.name.clone()),
                            ),
                    ),
            );
        }
        row.into_any_element()
    };

    div()
        .v_flex()
        .gap_2p5()
        .px_3()
        .pb_3()
        .child(header)
        .child(silhouettes)
}
