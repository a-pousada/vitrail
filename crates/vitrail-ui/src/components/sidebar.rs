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
use vitrail_proto::{OutputPowerPolicy, Request};

/// Renders Zone A — Collapsible Left Sidebar (*Lead Rail*, `212px` expanded / `60px` collapsed):
/// Wireframe emblem + lowercase monospace `vitrail` wordmark & version, vertical navigation with
/// 2px cobalt left active indicator, and compact monospace daemon telemetry footer.
pub fn render_sidebar(app: &VitrailApp, cx: &mut Context<VitrailApp>) -> impl IntoElement + use<> {
    let collapsed = app.sidebar_collapsed;
    let connected = app.status.is_some();
    let mono = theme::mono_font(cx);
    let globally_paused = app
        .status
        .as_ref()
        .and_then(|s| s.global_paused_override)
        .unwrap_or(false);
    let fav_count = app.favorites_count();

    let daemon_fps_line = if let Some(st) = &app.status {
        let active_fps = st
            .outputs
            .iter()
            .filter(|o| matches!(o.policy, OutputPowerPolicy::Active))
            .map(|o| o.estimated_fps)
            .fold(0.0_f32, f32::max);
        if globally_paused {
            "vitraild · PAUSED".to_string()
        } else if active_fps >= 1.0 {
            format!("vitraild · {:.0} FPS", active_fps.round())
        } else {
            "vitraild · IDLE".to_string()
        }
    } else {
        "vitraild · OFFLINE".to_string()
    };

    let collapse_btn = IconButton::new(
        "sidebar-collapse-toggle",
        if collapsed {
            LucideIcon::PanelLeftOpen
        } else {
            LucideIcon::PanelLeftClose
        },
        if collapsed {
            "Expand sidebar ([)"
        } else {
            "Collapse sidebar ([)"
        },
    )
    .size(24.0, theme::ICON_XS)
    .on_click(cx.listener(|this, _, _, cx| {
        this.sidebar_collapsed = !this.sidebar_collapsed;
        cx.notify();
    }));

    let brand: AnyElement = if collapsed {
        div()
            .v_flex()
            .items_center()
            .gap_2()
            .py_3()
            .border_b_1()
            .border_color(theme::border_subtle())
            .child(theme::brand_logo_color(24.0))
            .child(collapse_btn)
            .into_any_element()
    } else {
        div()
            .h_flex()
            .h(px(48.0))
            .flex_shrink_0()
            .items_center()
            .justify_between()
            .px_3p5()
            .border_b_1()
            .border_color(theme::border_subtle())
            .child(
                div()
                    .h_flex()
                    .items_center()
                    .gap_2p5()
                    .child(theme::brand_logo_color(26.0))
                    .child(
                        div()
                            .v_flex()
                            .gap_0()
                            .child(
                                div()
                                    .font_family(mono.clone())
                                    .text_size(px(theme::FONT_TITLE_SM))
                                    .font_semibold()
                                    .text_color(theme::text_primary())
                                    .line_height(px(16.0))
                                    .child("vitrail"),
                            )
                            .child(
                                div()
                                    .font_family(mono.clone())
                                    .text_size(px(10.0))
                                    .text_color(theme::text_muted())
                                    .line_height(px(13.0))
                                    .child(format!("v{}", env!("CARGO_PKG_VERSION"))),
                            ),
                    ),
            )
            .child(collapse_btn)
            .into_any_element()
    };

    let nav_items: [(
        ActiveTab,
        LucideIcon,
        &'static str,
        &'static str,
        Option<usize>,
    ); 5] = [
        (
            ActiveTab::Library,
            LucideIcon::LayoutGrid,
            "Library",
            "1",
            None,
        ),
        (
            ActiveTab::Favorites,
            LucideIcon::Heart,
            "Favorites",
            "2",
            (fav_count > 0).then_some(fav_count),
        ),
        (
            ActiveTab::Workshop,
            LucideIcon::Compass,
            "Workshop",
            "3",
            None,
        ),
        (
            ActiveTab::Rules,
            LucideIcon::SlidersHorizontal,
            "Rules",
            "4",
            None,
        ),
        (
            ActiveTab::Playlists,
            LucideIcon::Layers,
            "Playlists",
            "5",
            None,
        ),
    ];

    let nav = nav_items.into_iter().fold(
        div().v_flex().gap_0p5().pt_2p5().px_2(),
        |col, (tab, icon, label, shortcut_key, badge_count)| {
            let active = app.active_tab == tab;
            let mono_badge = mono.clone();
            col.child(
                div()
                    .id(SharedString::from(format!("nav-{label}")))
                    .relative()
                    .h_flex()
                    .items_center()
                    .when(collapsed, |d| d.justify_center())
                    .when(!collapsed, |d| d.justify_between().pl_3().pr_2p5())
                    .h(px(34.0))
                    .rounded(px(theme::RADIUS_SM))
                    .cursor_pointer()
                    .when(collapsed, |d| {
                        let tip = match badge_count {
                            Some(n) => format!("{label} ({n}) · {shortcut_key}"),
                            None => format!("{label} ({shortcut_key})"),
                        };
                        d.tooltip(primitives::tooltip_fn(tip))
                    })
                    .when(active, |d| {
                        d.bg(theme::bg_elevated()).child(
                            div()
                                .absolute()
                                .left_0()
                                .top(px(5.0))
                                .bottom(px(5.0))
                                .w(px(2.0))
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
                                theme::ICON_SM,
                                if active {
                                    theme::accent_cobalt()
                                } else {
                                    theme::text_muted()
                                },
                            ))
                            .when(!collapsed, |d| {
                                d.child(
                                    div()
                                        .text_size(px(theme::FONT_BODY))
                                        .when(active, |d| d.font_medium())
                                        .text_color(if active {
                                            theme::text_primary()
                                        } else {
                                            theme::text_secondary()
                                        })
                                        .child(label),
                                )
                            }),
                    )
                    .when(!collapsed, |d| {
                        d.when_some(badge_count, |d, cnt| {
                            d.child(
                                div()
                                    .px_1p5()
                                    .py(px(1.0))
                                    .rounded(px(theme::RADIUS_XS))
                                    .bg(theme::bg_elevated())
                                    .border_1()
                                    .border_color(theme::border_subtle())
                                    .font_family(mono_badge)
                                    .text_size(px(10.0))
                                    .text_color(theme::text_secondary())
                                    .child(cnt.to_string()),
                            )
                        })
                    }),
            )
        },
    );

    let app_entity = cx.entity().clone();
    let status_dot_col = if !connected {
        theme::status_err()
    } else if globally_paused {
        theme::status_warn()
    } else {
        theme::accent_cobalt()
    };

    let status_trigger = PopoverTrigger::new(
        div()
            .id("sidebar-diagnostics-trigger")
            .h_flex()
            .items_center()
            .gap_1p5()
            .px_1p5()
            .py_1()
            .rounded(px(theme::RADIUS_SM))
            .cursor_pointer()
            .tooltip(primitives::tooltip_fn(if connected {
                "Daemon connected (click for diagnostics)"
            } else {
                "Daemon disconnected (click for diagnostics)"
            }))
            .hover(|s| s.bg(theme::bg_hover()))
            .child(
                div()
                    .w(px(6.0))
                    .h(px(6.0))
                    .flex_shrink_0()
                    .rounded_full()
                    .bg(status_dot_col),
            )
            .when(!collapsed, |d| {
                d.child(
                    div()
                        .font_family(mono.clone())
                        .text_size(px(10.5))
                        .text_color(theme::text_secondary())
                        .child(daemon_fps_line),
                )
            }),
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
    .size(24.0, theme::ICON_XS)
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
    .size(24.0, theme::ICON_XS)
    .active(app.shortcuts_modal_open)
    .on_click(cx.listener(|this, _, _, cx| {
        this.shortcuts_modal_open = !this.shortcuts_modal_open;
        cx.notify();
    }));

    let footer: AnyElement = if collapsed {
        div()
            .v_flex()
            .items_center()
            .gap_1p5()
            .py_2p5()
            .border_t_1()
            .border_color(theme::border_subtle())
            .child(diagnostics_popover)
            .child(shortcuts_button)
            .child(pause_button)
            .into_any_element()
    } else if !app.display_dock_expanded {
        div()
            .h_flex()
            .h(px(theme::BOTTOM_BAR_COLLAPSED_HEIGHT))
            .flex_shrink_0()
            .items_center()
            .justify_between()
            .gap_1()
            .px_2p5()
            .border_t_1()
            .border_color(theme::border_subtle())
            .child(diagnostics_popover)
            .child(
                div()
                    .h_flex()
                    .items_center()
                    .gap_1()
                    .flex_shrink_0()
                    .child(shortcuts_button)
                    .child(pause_button),
            )
            .into_any_element()
    } else {
        div()
            .v_flex()
            .h(px(theme::BOTTOM_BAR_HEIGHT))
            .flex_shrink_0()
            .justify_center()
            .gap_0p5()
            .px_2p5()
            .border_t_1()
            .border_color(theme::border_subtle())
            .child(
                div()
                    .h_flex()
                    .w_full()
                    .items_center()
                    .justify_between()
                    .gap_1()
                    .child(diagnostics_popover)
                    .child(
                        div()
                            .h_flex()
                            .items_center()
                            .gap_1()
                            .flex_shrink_0()
                            .child(shortcuts_button)
                            .child(pause_button),
                    ),
            )
            .child(
                div()
                    .px_1p5()
                    .font_family(mono)
                    .text_size(px(10.0))
                    .text_color(if connected {
                        theme::text_muted()
                    } else {
                        theme::status_err()
                    })
                    .truncate()
                    .child(if connected {
                        "Connected · Unix Socket"
                    } else {
                        "Disconnected"
                    }),
            )
            .into_any_element()
    };

    let sidebar_w = if collapsed {
        theme::SIDEBAR_COLLAPSED_WIDTH
    } else {
        theme::SIDEBAR_WIDTH
    };

    div()
        .v_flex()
        .w(px(sidebar_w))
        .flex_shrink_0()
        .h_full()
        .bg(theme::bg_rail())
        .border_r_1()
        .border_color(theme::border_subtle())
        .child(brand)
        .child(nav)
        .child(div().flex_1())
        .child(footer)
}
