use crate::app::VitrailApp;
use crate::components::primitives::{self, SegmentedItem};
use crate::theme;
use gpui_kit::assets::IconName as LucideIcon;
use gpui_kit::component::scroll::ScrollableElement as _;
use gpui_kit::component::slider::Slider;
use gpui_kit::component::switch::Switch;
use gpui_kit::component::{Sizable as _, StyledExt as _};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use vitrail_proto::{PauseRules, ProceduralPreset, WallpaperSpec};

struct ColorThemePreset {
    name: &'static str,
    primary: [f32; 3],
    accent: [f32; 3],
}

const COLOR_THEMES: [ColorThemePreset; 4] = [
    ColorThemePreset {
        name: "Cathedral Cobalt",
        primary: [0.25, 0.44, 0.86],
        accent: [0.95, 0.77, 0.35],
    },
    ColorThemePreset {
        name: "Cathedral Ruby",
        primary: [0.82, 0.20, 0.32],
        accent: [0.95, 0.77, 0.35],
    },
    ColorThemePreset {
        name: "Cathedral Amethyst",
        primary: [0.52, 0.34, 0.76],
        accent: [0.43, 0.61, 1.00],
    },
    ColorThemePreset {
        name: "Obsidian Slate",
        primary: [0.22, 0.26, 0.34],
        accent: [0.62, 0.72, 0.86],
    },
];

/// Renders the `Rules` tab (Hyprland & Power Policy + Procedural Shader Studio)
/// aligned with Vitrail's obsidian dark-glass theme.
pub fn render_rules_tab(
    app: &VitrailApp,
    rules: PauseRules,
    cx: &mut Context<VitrailApp>,
) -> impl IntoElement + use<> {
    let (
        active_preset,
        active_speed,
        active_parallax,
        active_intensity,
        active_primary,
        active_accent,
    ) = match app.editing_assignment.wallpaper {
        WallpaperSpec::Procedural {
            preset,
            speed,
            parallax,
            intensity,
            primary_color,
            accent_color,
        } => (
            preset,
            speed,
            parallax,
            intensity,
            primary_color,
            accent_color,
        ),
        WallpaperSpec::Video { .. } | WallpaperSpec::Scene { .. } | WallpaperSpec::Web { .. } => (
            ProceduralPreset::StainedGlass,
            1.0,
            true,
            1.0,
            [0.14, 0.36, 0.78],
            [0.95, 0.62, 0.18],
        ),
    };

    let rules_fullscreen = rules.clone();
    let rules_maximize = rules.clone();
    let rules_parallax = rules.clone();

    let app_for_throttle = cx.entity().clone();
    let rules_for_throttle = rules.clone();
    let throttle_items = [0u16, 10, 15, 30]
        .into_iter()
        .map(|fps| SegmentedItem {
            id: SharedString::from(format!("rules-throttle-{fps}")),
            value: fps,
            label: SharedString::from(if fps == 0 {
                "Off".to_string()
            } else {
                format!("{fps} FPS")
            }),
            icon: None,
        })
        .collect();
    let throttle_segmented = primitives::segmented_control(
        throttle_items,
        &rules.throttle_occupied_fps,
        26.0,
        move |fps, _, cx| {
            let mut next_rules = rules_for_throttle.clone();
            next_rules.throttle_occupied_fps = fps;
            app_for_throttle.update(cx, |this, cx| {
                this.push_rules(next_rules.clone());
                cx.notify();
            });
        },
    );

    let app_for_scale = cx.entity().clone();
    let current_scale_pct = (app.editing_assignment.render_scale * 100.0).round() as u32;
    let current_scale_bucket = if current_scale_pct <= 60 {
        50u32
    } else if current_scale_pct <= 88 {
        75u32
    } else {
        100u32
    };
    let scale_items = [50u32, 75u32, 100u32]
        .into_iter()
        .map(|pct| SegmentedItem {
            id: SharedString::from(format!("rules-scale-{pct}")),
            value: pct,
            label: SharedString::from(format!("{pct}%")),
            icon: None,
        })
        .collect();
    let scale_segmented = primitives::segmented_control(
        scale_items,
        &current_scale_bucket,
        26.0,
        move |pct, _, cx| {
            app_for_scale.update(cx, |this, cx| {
                this.editing_assignment.render_scale = pct as f32 / 100.0;
                this.push_assignment();
                cx.notify();
            });
        },
    );

    let preset_cards = ProceduralPreset::ALL.into_iter().fold(
        div().h_flex().gap_2().flex_wrap(),
        |row, preset| {
            let is_active = matches!(
                app.editing_assignment.wallpaper,
                WallpaperSpec::Procedural { preset: p, .. } if p == preset
            );
            row.child(
                div()
                    .id(SharedString::from(format!("rules-preset-{preset}")))
                    .h(px(32.0))
                    .px_3()
                    .rounded(px(theme::RADIUS_SM))
                    .flex()
                    .items_center()
                    .text_xs()
                    .cursor_pointer()
                    .when(is_active, |d| {
                        d.bg(theme::cta_primary_bg())
                            .font_semibold()
                            .text_color(theme::cta_primary_text())
                    })
                    .when(!is_active, |d| {
                        d.bg(theme::bg_elevated())
                            .border_1()
                            .border_color(theme::border_subtle())
                            .text_color(theme::text_secondary())
                            .hover(|s| s.bg(theme::bg_hover()).text_color(theme::text_primary()))
                    })
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.live_preview = None;
                        this.editing_assignment.wallpaper = WallpaperSpec::Procedural {
                            preset,
                            speed: active_speed,
                            parallax: active_parallax,
                            intensity: active_intensity,
                            primary_color: active_primary,
                            accent_color: active_accent,
                        };
                        this.push_assignment();
                        cx.notify();
                    }))
                    .child(preset.display_name()),
            )
        },
    );

    let palette_pills = COLOR_THEMES.iter().enumerate().fold(
        div().h_flex().gap_2().flex_wrap(),
        |row, (idx, pal)| {
            let active = (active_primary[0] - pal.primary[0]).abs() < 0.02
                && (active_accent[0] - pal.accent[0]).abs() < 0.02;
            let primary = pal.primary;
            let accent = pal.accent;
            row.child(
                div()
                    .id(SharedString::from(format!("rules-pal-{idx}")))
                    .h_flex()
                    .items_center()
                    .gap_2()
                    .h(px(30.0))
                    .px_2p5()
                    .rounded_full()
                    .cursor_pointer()
                    .bg(theme::bg_elevated())
                    .border(if active { px(1.5) } else { px(1.0) })
                    .border_color(if active {
                        theme::selection_ring()
                    } else {
                        theme::border_subtle()
                    })
                    .hover(|s| s.bg(theme::bg_hover()))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        if !matches!(
                            this.editing_assignment.wallpaper,
                            WallpaperSpec::Procedural { .. }
                        ) {
                            this.editing_assignment.wallpaper = WallpaperSpec::Procedural {
                                preset: active_preset,
                                speed: active_speed,
                                parallax: active_parallax,
                                intensity: active_intensity,
                                primary_color: primary,
                                accent_color: accent,
                            };
                        } else if let WallpaperSpec::Procedural {
                            primary_color,
                            accent_color,
                            ..
                        } = &mut this.editing_assignment.wallpaper
                        {
                            *primary_color = primary;
                            *accent_color = accent;
                        }
                        this.push_assignment();
                        cx.notify();
                    }))
                    .child(
                        div()
                            .w(px(14.0))
                            .h(px(14.0))
                            .rounded_full()
                            .bg(linear_gradient(
                                135.0,
                                linear_color_stop(theme::rgb_f32_to_hsla(primary), 0.0),
                                linear_color_stop(theme::rgb_f32_to_hsla(accent), 1.0),
                            )),
                    )
                    .child(
                        div()
                            .text_xs()
                            .text_color(if active {
                                theme::text_primary()
                            } else {
                                theme::text_secondary()
                            })
                            .child(pal.name),
                    ),
            )
        },
    );

    let policy_card = div()
        .v_flex()
        .gap_4()
        .p_5()
        .rounded(px(theme::RADIUS_CARD))
        .bg(theme::bg_rail())
        .border_1()
        .border_color(theme::border_subtle())
        .child(primitives::section_header(
            "HYPRLAND & POWER POLICY",
            Some(LucideIcon::Shield),
            None,
            None,
        ))
        .child(rule_switch_row(
            "rule-fullscreen",
            "Pause on Fullscreen",
            "Drop output to 0 FPS immediately when any fullscreen window covers the monitor.",
            rules.pause_on_fullscreen,
            cx.listener(move |this, checked, _, cx| {
                let mut next = rules_fullscreen.clone();
                next.pause_on_fullscreen = *checked;
                this.push_rules(next);
                cx.notify();
            }),
        ))
        .child(rule_switch_row(
            "rule-maximize",
            "Pause on Maximized Window",
            "Freeze rendering at 0 FPS when a maximized window occludes the wallpaper.",
            rules.pause_on_maximize,
            cx.listener(move |this, checked, _, cx| {
                let mut next = rules_maximize.clone();
                next.pause_on_maximize = *checked;
                this.push_rules(next);
                cx.notify();
            }),
        ))
        .child(rule_switch_row(
            "rule-hypr-parallax",
            "Background Cursor Parallax",
            "Allow demand-driven Hyprland cursor tracking behind translucent windows (0 polling when inactive).",
            rules.hyprland_background_parallax,
            cx.listener(move |this, checked, _, cx| {
                let mut next = rules_parallax.clone();
                next.hyprland_background_parallax = *checked;
                this.push_rules(next);
                cx.notify();
            }),
        ))
        .child(
            div()
                .h_flex()
                .items_center()
                .justify_between()
                .pt_2()
                .border_t_1()
                .border_color(theme::border_subtle())
                .child(
                    div()
                        .v_flex()
                        .gap_0p5()
                        .child(
                            div()
                                .text_sm()
                                .text_color(theme::text_primary())
                                .child("Throttle Occupied Workspace"),
                        )
                        .child(
                            div()
                                .text_xs()
                                .text_color(theme::text_muted())
                                .child("Cap frame rate when non-fullscreen windows are open."),
                        ),
                )
                .child(throttle_segmented),
        )
        .child(
            div()
                .h_flex()
                .items_center()
                .justify_between()
                .pt_2()
                .border_t_1()
                .border_color(theme::border_subtle())
                .child(
                    div()
                        .v_flex()
                        .gap_0p5()
                        .child(
                            div()
                                .text_sm()
                                .text_color(theme::text_primary())
                                .child("Internal Render Scale"),
                        )
                        .child(
                            div()
                                .text_xs()
                                .text_color(theme::text_muted())
                                .child("Upscaled natively to physical resolution via wp_viewporter."),
                        ),
                )
                .child(scale_segmented),
        );

    let procedural_card = div()
        .v_flex()
        .gap_4()
        .p_5()
        .rounded(px(theme::RADIUS_CARD))
        .bg(theme::bg_rail())
        .border_1()
        .border_color(theme::border_subtle())
        .child(primitives::section_header(
            "BUILT-IN PROCEDURAL SHADERS",
            Some(LucideIcon::Gem),
            None,
            None,
        ))
        .child(preset_cards)
        .child(
            div()
                .v_flex()
                .gap_2()
                .child(primitives::section_header(
                    "CATHEDRAL PALETTE",
                    Some(LucideIcon::Palette),
                    None,
                    None,
                ))
                .child(palette_pills),
        )
        .child(
            div()
                .v_flex()
                .gap_1p5()
                .child(
                    div()
                        .h_flex()
                        .justify_between()
                        .text_xs()
                        .child(
                            div()
                                .text_color(theme::text_primary())
                                .child("Animation Speed"),
                        )
                        .child(
                            div()
                                .text_color(theme::text_secondary())
                                .child(format!("{active_speed:.2}×")),
                        ),
                )
                .child(Slider::new(&app.speed_slider)),
        )
        .child(
            div()
                .v_flex()
                .gap_1p5()
                .child(
                    div()
                        .h_flex()
                        .justify_between()
                        .text_xs()
                        .child(
                            div()
                                .text_color(theme::text_primary())
                                .child("Glow Intensity"),
                        )
                        .child(
                            div()
                                .text_color(theme::text_secondary())
                                .child(format!("{active_intensity:.2}")),
                        ),
                )
                .child(Slider::new(&app.intensity_slider)),
        )
        .child(rule_switch_row(
            "wallpaper-parallax",
            "Procedural Cursor Parallax",
            "Subtle perspective shift responding to pointer position.",
            active_parallax,
            cx.listener(|this, checked, _, cx| {
                if let WallpaperSpec::Procedural { parallax, .. } =
                    &mut this.editing_assignment.wallpaper
                {
                    *parallax = *checked;
                    this.push_assignment();
                    cx.notify();
                }
            }),
        ));

    div()
        .relative()
        .flex_1()
        .min_h_0()
        .w_full()
        .overflow_hidden()
        .child(
            div()
                .id("rules-scroll")
                .size_full()
                .overflow_y_scroll()
                .track_scroll(&app.rules_scroll)
                .child(
                    div()
                        .v_flex()
                        .max_w(px(760.0))
                        .w_full()
                        .gap_4()
                        .pb_6()
                        .child(
                            div()
                                .v_flex()
                                .gap_1()
                                .child(
                                    div()
                                        .text_lg()
                                        .font_semibold()
                                        .text_color(theme::text_primary())
                                        .child("Rules & Procedural"),
                                )
                                .child(
                                    div()
                                        .text_xs()
                                        .text_color(theme::text_secondary())
                                        .child("Control power-saving pause policies, render scaling, and native WGSL presets."),
                                ),
                        )
                        .child(policy_card)
                        .child(procedural_card),
                ),
        )
        .vertical_scrollbar(&app.rules_scroll)
}

fn rule_switch_row(
    id: &'static str,
    title: &'static str,
    desc: &'static str,
    checked: bool,
    on_change: impl Fn(&bool, &mut Window, &mut App) + 'static,
) -> impl IntoElement {
    div()
        .h_flex()
        .items_center()
        .justify_between()
        .gap_4()
        .child(
            div()
                .v_flex()
                .gap_0p5()
                .flex_1()
                .child(
                    div()
                        .text_sm()
                        .text_color(theme::text_primary())
                        .child(title),
                )
                .child(div().text_xs().text_color(theme::text_muted()).child(desc)),
        )
        .child(
            Switch::new(id)
                .small()
                .checked(checked)
                .color(theme::status_ok())
                .on_change(on_change),
        )
}
