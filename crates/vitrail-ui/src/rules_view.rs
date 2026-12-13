use crate::app::VitrailApp;
use crate::components::primitives::{
    self, ButtonSize, ButtonVariant, NoticeTone, SegmentedItem, VitrailButton,
};
use crate::theme;
use gpui_kit::assets::IconName as LucideIcon;
use gpui_kit::component::scroll::ScrollableElement as _;
use gpui_kit::component::slider::Slider;
use gpui_kit::component::switch::Switch;
use gpui_kit::component::{Sizable as _, StyledExt as _};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use vitrail_proto::{
    MatugenConfig, MatugenMode, MatugenRuntimeStatus, MatugenScheme, MatugenSource, PauseRules,
    ProceduralPreset, QualityConfig, QualityPreset, TransitionConfig, TransitionEasing,
    TransitionKind, TransitionOriginMode, WallpaperSpec,
};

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

/// Renders the `Rules` tab (Wallpaper Quality + GPU Transitions + Hyprland & Power Policy +
/// Matugen Theme Sync + Procedural Shader Studio) aligned with Vitrail's obsidian dark-glass theme.
pub fn render_rules_tab(
    app: &VitrailApp,
    rules: PauseRules,
    quality: QualityConfig,
    transition: TransitionConfig,
    matugen: MatugenConfig,
    matugen_status: MatugenRuntimeStatus,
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

    let app_for_quality_preset = cx.entity().clone();
    let quality_for_preset = quality.clone();
    let quality_preset_items = QualityPreset::ALL
        .into_iter()
        .map(|preset| SegmentedItem {
            id: SharedString::from(format!("rules-quality-preset-{preset}")),
            value: preset,
            label: SharedString::from(preset.display_name()),
            icon: None,
        })
        .collect();
    let quality_preset_segmented = primitives::segmented_control(
        quality_preset_items,
        &quality.preset,
        26.0,
        move |preset, _, cx| {
            let next = if preset == QualityPreset::Custom {
                let mut q = quality_for_preset.clone();
                q.preset = QualityPreset::Custom;
                q
            } else {
                QualityConfig::from_preset(preset)
            };
            app_for_quality_preset.update(cx, |this, cx| {
                this.push_quality(next.clone());
                cx.notify();
            });
        },
    );

    let app_for_fps_cap = cx.entity().clone();
    let quality_for_fps_cap = quality.clone();
    let current_fps_cap = match quality.fps_cap {
        0 => 0u16,
        1..=45 => 30u16,
        46..=90 => 60u16,
        _ => 120u16,
    };
    let fps_cap_items = [30u16, 60, 120, 0]
        .into_iter()
        .map(|fps| SegmentedItem {
            id: SharedString::from(format!("rules-quality-fps-{fps}")),
            value: fps,
            label: SharedString::from(if fps == 0 {
                "Native".to_string()
            } else {
                format!("{fps} FPS")
            }),
            icon: None,
        })
        .collect();
    let fps_cap_segmented =
        primitives::segmented_control(fps_cap_items, &current_fps_cap, 26.0, move |fps, _, cx| {
            let mut next = quality_for_fps_cap.clone();
            next.fps_cap = fps;
            next.preset = QualityPreset::Custom;
            app_for_fps_cap.update(cx, |this, cx| {
                this.push_quality(next.clone().sanitized());
                cx.notify();
            });
        });

    let app_for_max_tex = cx.entity().clone();
    let quality_for_max_tex = quality.clone();
    let current_max_tex = if quality.max_texture_dim <= 1024 {
        1024u32
    } else if quality.max_texture_dim <= 2048 {
        2048u32
    } else if quality.max_texture_dim <= 4096 {
        4096u32
    } else {
        8192u32
    };
    let max_tex_items = [(1024u32, "1K"), (2048, "2K"), (4096, "4K"), (8192, "8K")]
        .into_iter()
        .map(|(dim, label)| SegmentedItem {
            id: SharedString::from(format!("rules-quality-tex-{dim}")),
            value: dim,
            label: SharedString::from(label),
            icon: None,
        })
        .collect();
    let max_tex_segmented =
        primitives::segmented_control(max_tex_items, &current_max_tex, 26.0, move |dim, _, cx| {
            let mut next = quality_for_max_tex.clone();
            next.max_texture_dim = dim;
            next.preset = QualityPreset::Custom;
            app_for_max_tex.update(cx, |this, cx| {
                this.push_quality(next.clone().sanitized());
                cx.notify();
            });
        });

    let app_for_fbo = cx.entity().clone();
    let quality_for_fbo = quality.clone();
    let current_fbo_bucket: u8 = if !quality.match_monitor_resolution {
        3
    } else if quality.fbo_scale <= 0.62 {
        0
    } else if quality.fbo_scale <= 0.88 {
        1
    } else {
        2
    };
    let fbo_items = [(0u8, "50%"), (1, "75%"), (2, "100%"), (3, "Ortho 4K")]
        .into_iter()
        .map(|(bucket, label)| SegmentedItem {
            id: SharedString::from(format!("rules-quality-fbo-{bucket}")),
            value: bucket,
            label: SharedString::from(label),
            icon: None,
        })
        .collect();
    let fbo_segmented = primitives::segmented_control(
        fbo_items,
        &current_fbo_bucket,
        26.0,
        move |bucket, _, cx| {
            let mut next = quality_for_fbo.clone();
            match bucket {
                0 => {
                    next.match_monitor_resolution = true;
                    next.fbo_scale = 0.50;
                }
                1 => {
                    next.match_monitor_resolution = true;
                    next.fbo_scale = 0.75;
                }
                2 => {
                    next.match_monitor_resolution = true;
                    next.fbo_scale = 1.0;
                }
                _ => {
                    next.match_monitor_resolution = false;
                    next.fbo_scale = 1.0;
                }
            }
            next.preset = QualityPreset::Custom;
            app_for_fbo.update(cx, |this, cx| {
                this.push_quality(next.clone().sanitized());
                cx.notify();
            });
        },
    );

    let app_for_bloom = cx.entity().clone();
    let quality_for_bloom = quality.clone();
    let current_bloom_bucket: u8 = if quality.bloom_tier == 0 {
        0
    } else if !quality.hdr_fp16 {
        1
    } else if quality.bloom_tier >= 2 {
        3
    } else {
        2
    };
    let bloom_items = [(0u8, "Off"), (1, "SDR 1/4"), (2, "HDR 1/4"), (3, "HDR 1/2")]
        .into_iter()
        .map(|(bucket, label)| SegmentedItem {
            id: SharedString::from(format!("rules-quality-bloom-{bucket}")),
            value: bucket,
            label: SharedString::from(label),
            icon: None,
        })
        .collect();
    let bloom_segmented = primitives::segmented_control(
        bloom_items,
        &current_bloom_bucket,
        26.0,
        move |bucket, _, cx| {
            let mut next = quality_for_bloom.clone();
            match bucket {
                0 => {
                    next.hdr_fp16 = false;
                    next.bloom_tier = 0;
                }
                1 => {
                    next.hdr_fp16 = false;
                    next.bloom_tier = 1;
                }
                2 => {
                    next.hdr_fp16 = true;
                    next.bloom_tier = 1;
                }
                _ => {
                    next.hdr_fp16 = true;
                    next.bloom_tier = 2;
                }
            }
            next.preset = QualityPreset::Custom;
            app_for_bloom.update(cx, |this, cx| {
                this.push_quality(next.clone().sanitized());
                cx.notify();
            });
        },
    );

    let app_for_particles = cx.entity().clone();
    let quality_for_particles = quality.clone();
    let current_particle_bucket: u32 = if quality.particle_density <= 0.55 {
        35
    } else if quality.particle_density <= 0.88 {
        75
    } else {
        100
    };
    let particle_items = [35u32, 75, 100]
        .into_iter()
        .map(|pct| SegmentedItem {
            id: SharedString::from(format!("rules-quality-particles-{pct}")),
            value: pct,
            label: SharedString::from(format!("{pct}%")),
            icon: None,
        })
        .collect();
    let particle_segmented = primitives::segmented_control(
        particle_items,
        &current_particle_bucket,
        26.0,
        move |pct, _, cx| {
            let mut next = quality_for_particles.clone();
            next.particle_density = pct as f32 / 100.0;
            next.preset = QualityPreset::Custom;
            app_for_particles.update(cx, |this, cx| {
                this.push_quality(next.clone().sanitized());
                cx.notify();
            });
        },
    );

    let app_for_override = cx.entity().clone();
    let current_override = app.editing_assignment.quality_override;
    let override_items = [
        (None, "Global"),
        (Some(QualityPreset::Eco), "Eco"),
        (Some(QualityPreset::Balanced), "Balanced"),
        (Some(QualityPreset::High), "High"),
        (Some(QualityPreset::Ultra), "Ultra"),
    ]
    .into_iter()
    .map(|(val, label)| SegmentedItem {
        id: SharedString::from(match val {
            None => "rules-quality-override-global".to_string(),
            Some(p) => format!("rules-quality-override-{p}"),
        }),
        value: val,
        label: SharedString::from(label),
        icon: None,
    })
    .collect();
    let override_segmented = primitives::segmented_control(
        override_items,
        &current_override,
        26.0,
        move |val, _, cx| {
            app_for_override.update(cx, |this, cx| {
                this.editing_assignment.quality_override = val;
                this.push_assignment();
                cx.notify();
            });
        },
    );

    let quality_for_mipmaps = quality.clone();
    let quality_for_vram = quality.clone();

    let quality_card =
        div()
            .v_flex()
            .gap_4()
            .p_5()
            .rounded(px(theme::RADIUS_CARD))
            .bg(theme::bg_rail())
            .border_1()
            .border_color(theme::border_subtle())
            .child(primitives::section_header(
                "WALLPAPER QUALITY",
                Some(LucideIcon::SlidersHorizontal),
                None,
                None,
            ))
            .child(
                div()
                    .v_flex()
                    .gap_2()
                    .child(
                        div()
                            .h_flex()
                            .items_center()
                            .justify_between()
                            .gap_3()
                            .child(
                                div()
                                    .text_sm()
                                    .text_color(theme::text_primary())
                                    .child("Global Profile"),
                            )
                            .child(quality_preset_segmented),
                    )
                    .child(
                        div()
                            .text_xs()
                            .text_color(theme::text_muted())
                            .child(quality.preset.short_summary()),
                    ),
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
                                    .child("Target FPS Cap"),
                            )
                            .child(
                                div()
                                    .text_xs()
                                    .text_color(theme::text_muted())
                                    .child("Global pacing ceiling when output FPS limit is unset."),
                            ),
                    )
                    .child(fps_cap_segmented),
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
                                    .child("Max Texture Cap"),
                            )
                            .child(
                                div()
                                    .text_xs()
                                    .text_color(theme::text_muted())
                                    .child("Downscale oversized scene textures before GPU upload."),
                            ),
                    )
                    .child(max_tex_segmented),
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
                                    .child("Scene FBO Resolution"),
                            )
                            .child(
                                div().text_xs().text_color(theme::text_muted()).child(
                                    "Match monitor physical size or keep native scene ortho.",
                                ),
                            ),
                    )
                    .child(fbo_segmented),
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
                                    .child("Bloom & HDR"),
                            )
                            .child(
                                div()
                                    .text_xs()
                                    .text_color(theme::text_muted())
                                    .child("SDR Rgba8Unorm vs FP16 HDR and bloom resolution."),
                            ),
                    )
                    .child(bloom_segmented),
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
                                    .child("Particle Density"),
                            )
                            .child(
                                div()
                                    .text_xs()
                                    .text_color(theme::text_muted())
                                    .child("Scale active particle budgets and emission rates."),
                            ),
                    )
                    .child(particle_segmented),
            )
            .child(
                div()
                    .pt_2()
                    .border_t_1()
                    .border_color(theme::border_subtle())
                    .child(rule_switch_row(
                        "rule-quality-mipmaps",
                        "Texture Mipmaps",
                        "Disable mipmap chains to save roughly 33% texture VRAM.",
                        quality.mipmaps,
                        cx.listener(move |this, checked, _, cx| {
                            let mut next = quality_for_mipmaps.clone();
                            next.mipmaps = *checked;
                            next.preset = QualityPreset::Custom;
                            this.push_quality(next.sanitized());
                            cx.notify();
                        }),
                    )),
            )
            .child(rule_switch_row(
                "rule-quality-free-vram",
                "Unload VRAM When Fullscreen",
                "Release GPU textures and FBOs after remaining paused behind fullscreen windows.",
                quality.free_vram_on_fullscreen,
                cx.listener(move |this, checked, _, cx| {
                    let mut next = quality_for_vram.clone();
                    next.free_vram_on_fullscreen = *checked;
                    this.push_quality(next.sanitized());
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
                                    .child("Selected Target Override"),
                            )
                            .child(div().text_xs().text_color(theme::text_muted()).child(
                                "Override global quality for the currently selected monitor.",
                            )),
                    )
                    .child(override_segmented),
            );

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

    let transitions_card = build_transitions_card(transition, cx);
    let matugen_card = build_matugen_card(app, matugen, matugen_status, cx);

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
                                        .child("Control wallpaper quality profiles, power-saving pause policies, render scaling, and native WGSL presets."),
                                ),
                        )
                        .child(quality_card)
                        .child(transitions_card)
                        .child(policy_card)
                        .child(matugen_card)
                        .child(procedural_card),
                ),
        )
        .vertical_scrollbar(&app.rules_scroll)
}

fn build_transitions_card(
    transition: TransitionConfig,
    cx: &mut Context<VitrailApp>,
) -> impl IntoElement + use<> {
    let app_for_toggle = cx.entity().clone();
    let tr_for_toggle = transition.clone();

    let mut style_chips = div().h_flex().flex_wrap().gap_2();
    for kind in TransitionKind::ALL {
        let is_selected = transition.kind == kind;
        let app_for_kind = cx.entity().clone();
        let tr_for_kind = transition.clone();
        let chip = VitrailButton::new(
            SharedString::from(format!("rules-transition-kind-{kind}")),
            kind.display_name(),
        )
        .variant(if is_selected {
            ButtonVariant::Accent
        } else {
            ButtonVariant::Secondary
        })
        .size(ButtonSize::Sm)
        .tooltip(kind.short_description())
        .on_click(move |_, _, cx| {
            let mut next = tr_for_kind.clone();
            next.kind = kind;
            next.enabled = kind != TransitionKind::None;
            app_for_kind.update(cx, |this, cx| {
                this.push_transition(next.clone().sanitized());
                cx.notify();
            });
        });
        style_chips = style_chips.child(chip);
    }

    let app_for_duration = cx.entity().clone();
    let tr_for_duration = transition.clone();
    let duration_presets: [u32; 5] = [300, 500, 800, 1200, 2000];
    let current_duration = duration_presets
        .iter()
        .copied()
        .min_by_key(|d| d.abs_diff(transition.duration_ms))
        .unwrap_or(800);
    let duration_items = duration_presets
        .into_iter()
        .map(|ms| SegmentedItem {
            id: SharedString::from(format!("rules-transition-dur-{ms}")),
            value: ms,
            label: SharedString::from(format!("{ms}ms")),
            icon: None,
        })
        .collect();
    let duration_segmented =
        primitives::segmented_control(duration_items, &current_duration, 26.0, move |ms, _, cx| {
            let mut next = tr_for_duration.clone();
            next.duration_ms = ms;
            app_for_duration.update(cx, |this, cx| {
                this.push_transition(next.clone().sanitized());
                cx.notify();
            });
        });

    let app_for_easing = cx.entity().clone();
    let tr_for_easing = transition.clone();
    let easing_items = TransitionEasing::ALL
        .into_iter()
        .map(|easing| SegmentedItem {
            id: SharedString::from(format!("rules-transition-easing-{easing}")),
            value: easing,
            label: SharedString::from(easing.display_name()),
            icon: None,
        })
        .collect();
    let easing_segmented = primitives::segmented_control(
        easing_items,
        &transition.easing,
        26.0,
        move |easing, _, cx| {
            let mut next = tr_for_easing.clone();
            next.easing = easing;
            app_for_easing.update(cx, |this, cx| {
                this.push_transition(next.clone().sanitized());
                cx.notify();
            });
        },
    );

    let app_for_origin = cx.entity().clone();
    let tr_for_origin = transition.clone();
    let origin_items = TransitionOriginMode::ALL
        .into_iter()
        .map(|mode| SegmentedItem {
            id: SharedString::from(format!("rules-transition-origin-{mode}")),
            value: mode,
            label: SharedString::from(mode.display_name()),
            icon: None,
        })
        .collect();
    let origin_segmented = primitives::segmented_control(
        origin_items,
        &transition.origin_mode,
        26.0,
        move |mode, _, cx| {
            let mut next = tr_for_origin.clone();
            next.origin_mode = mode;
            app_for_origin.update(cx, |this, cx| {
                this.push_transition(next.clone().sanitized());
                cx.notify();
            });
        },
    );

    let app_for_angle = cx.entity().clone();
    let tr_for_angle = transition.clone();
    let angle_presets: [i32; 4] = [0, 45, 90, 180];
    let norm_angle = transition.angle_deg.rem_euclid(360.0).round() as i32;
    let current_angle = angle_presets
        .iter()
        .copied()
        .min_by_key(|a| (a - norm_angle).abs())
        .unwrap_or(0);
    let angle_items = [
        (0i32, "0 deg"),
        (45, "45 deg"),
        (90, "90 deg"),
        (180, "180 deg"),
    ]
    .into_iter()
    .map(|(deg, label)| SegmentedItem {
        id: SharedString::from(format!("rules-transition-angle-{deg}")),
        value: deg,
        label: SharedString::from(label),
        icon: None,
    })
    .collect();
    let angle_segmented =
        primitives::segmented_control(angle_items, &current_angle, 26.0, move |deg, _, cx| {
            let mut next = tr_for_angle.clone();
            next.angle_deg = deg as f32;
            app_for_angle.update(cx, |this, cx| {
                this.push_transition(next.clone().sanitized());
                cx.notify();
            });
        });

    let app_for_preview = cx.entity().clone();
    let tr_for_preview = transition.clone();
    let preview_disabled = transition.kind == TransitionKind::None;
    let summary = format!(
        "{} | {}ms | {} | origin: {}",
        transition.kind.display_name(),
        transition.duration_ms,
        transition.easing.display_name(),
        transition.origin_mode.display_name(),
    );

    div()
        .v_flex()
        .gap_4()
        .p_5()
        .rounded(px(theme::RADIUS_CARD))
        .bg(theme::bg_rail())
        .border_1()
        .border_color(theme::border_subtle())
        .child(primitives::section_header(
            "TRANSITIONS",
            Some(LucideIcon::Sparkles),
            None,
            None,
        ))
        .child(rule_switch_row(
            "rules-transition-enabled",
            "Enable GPU Transitions",
            "Animate clean-room WGSL shader transitions on wallpaper changes (0 MiB retained at idle).",
            transition.enabled,
            move |checked, _, cx| {
                let mut next = tr_for_toggle.clone();
                next.enabled = *checked;
                if *checked && next.kind == TransitionKind::None {
                    next.kind = TransitionKind::VitrailPrism;
                }
                app_for_toggle.update(cx, |this, cx| {
                    this.push_transition(next.clone().sanitized());
                    cx.notify();
                });
            },
        ))
        .child(
            div()
                .v_flex()
                .gap_2()
                .pt_2()
                .border_t_1()
                .border_color(theme::border_subtle())
                .child(
                    div()
                        .text_sm()
                        .text_color(theme::text_primary())
                        .child("Transition Style"),
                )
                .child(style_chips)
                .child(
                    div()
                        .text_xs()
                        .text_color(theme::text_muted())
                        .child(transition.kind.short_description()),
                ),
        )
        .child(
            div()
                .h_flex()
                .items_center()
                .justify_between()
                .gap_3()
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
                                .child("Duration"),
                        )
                        .child(
                            div()
                                .text_xs()
                                .text_color(theme::text_muted())
                                .child("Total animation length after destination frame is ready."),
                        ),
                )
                .child(duration_segmented),
        )
        .child(
            div()
                .h_flex()
                .items_center()
                .justify_between()
                .gap_3()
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
                                .child("Easing Curve"),
                        )
                        .child(
                            div()
                                .text_xs()
                                .text_color(theme::text_muted())
                                .child("Motion timing curve applied to transition progress."),
                        ),
                )
                .child(easing_segmented),
        )
        .child(
            div()
                .h_flex()
                .items_center()
                .justify_between()
                .gap_3()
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
                                .child("Origin Point"),
                        )
                        .child(
                            div()
                                .text_xs()
                                .text_color(theme::text_muted())
                                .child("Start radial effects from cursor position on each monitor or screen center."),
                        ),
                )
                .child(origin_segmented),
        )
        .child(
            div()
                .h_flex()
                .items_center()
                .justify_between()
                .gap_3()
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
                                .child("Direction Angle"),
                        )
                        .child(
                            div()
                                .text_xs()
                                .text_color(theme::text_muted())
                                .child("Sweep axis for directional effects (Wipe, Prism, Slats, Relay)."),
                        ),
                )
                .child(angle_segmented),
        )
        .child(
            div()
                .h_flex()
                .items_center()
                .justify_between()
                .gap_3()
                .pt_2()
                .border_t_1()
                .border_color(theme::border_subtle())
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .text_xs()
                        .text_color(theme::text_muted())
                        .truncate()
                        .child(summary),
                )
                .child(
                    VitrailButton::new("rules-transition-preview", "Preview")
                        .variant(ButtonVariant::Primary)
                        .size(ButtonSize::Sm)
                        .icon(LucideIcon::Play)
                        .disabled(preview_disabled)
                        .tooltip("Play a live GPU transition preview without modifying active.toml or Matugen")
                        .on_click(move |_, _, cx| {
                            app_for_preview.update(cx, |this, cx| {
                                this.preview_transition(Some(tr_for_preview.clone()));
                                cx.notify();
                            });
                        }),
                ),
        )
}

fn build_matugen_card(
    app: &VitrailApp,
    matugen: MatugenConfig,
    matugen_status: MatugenRuntimeStatus,
    cx: &mut Context<VitrailApp>,
) -> impl IntoElement + use<> {
    let app_for_mode = cx.entity().clone();
    let matugen_for_mode = matugen.clone();
    let mode_items = MatugenMode::ALL
        .into_iter()
        .map(|mode| SegmentedItem {
            id: SharedString::from(format!("rules-matugen-mode-{mode}")),
            value: mode,
            label: SharedString::from(mode.display_name()),
            icon: None,
        })
        .collect();
    let mode_segmented =
        primitives::segmented_control(mode_items, &matugen.mode, 26.0, move |mode, _, cx| {
            let mut next = matugen_for_mode.clone();
            next.mode = mode;
            app_for_mode.update(cx, |this, cx| {
                this.push_matugen(next.clone().sanitized());
                cx.notify();
            });
        });

    let app_for_source = cx.entity().clone();
    let matugen_for_source = matugen.clone();
    let source_items = MatugenSource::ALL
        .into_iter()
        .map(|src| SegmentedItem {
            id: SharedString::from(format!("rules-matugen-src-{src}")),
            value: src,
            label: SharedString::from(src.display_name()),
            icon: None,
        })
        .collect();
    let source_segmented =
        primitives::segmented_control(source_items, &matugen.source, 26.0, move |src, _, cx| {
            let mut next = matugen_for_source.clone();
            next.source = src;
            app_for_source.update(cx, |this, cx| {
                this.push_matugen(next.clone().sanitized());
                cx.notify();
            });
        });

    let app_for_contrast = cx.entity().clone();
    let matugen_for_contrast = matugen.clone();
    let current_contrast_centis: i16 = if matugen.contrast <= -0.25 {
        -50
    } else if matugen.contrast < 0.25 {
        0
    } else if matugen.contrast < 0.75 {
        50
    } else {
        100
    };
    let contrast_items = [(-50i16, "-0.5"), (0, "0.0"), (50, "+0.5"), (100, "+1.0")]
        .into_iter()
        .map(|(val, label)| SegmentedItem {
            id: SharedString::from(format!("rules-matugen-contrast-{val}")),
            value: val,
            label: SharedString::from(label),
            icon: None,
        })
        .collect();
    let contrast_segmented = primitives::segmented_control(
        contrast_items,
        &current_contrast_centis,
        26.0,
        move |val, _, cx| {
            let mut next = matugen_for_contrast.clone();
            next.contrast = (val as f32) / 100.0;
            app_for_contrast.update(cx, |this, cx| {
                this.push_matugen(next.clone().sanitized());
                cx.notify();
            });
        },
    );

    let app_for_monitor = cx.entity().clone();
    let matugen_for_monitor = matugen.clone();
    let mut monitor_choices: Vec<Option<String>> = vec![None];
    if let Some(status) = &app.status {
        for out in &status.outputs {
            if !monitor_choices
                .iter()
                .any(|m| m.as_deref() == Some(&out.name))
            {
                monitor_choices.push(Some(out.name.clone()));
            }
        }
    }
    if let Some(pinned) = &matugen.source_output
        && !monitor_choices
            .iter()
            .any(|m| m.as_deref() == Some(pinned.as_str()))
    {
        monitor_choices.push(Some(pinned.clone()));
    }
    let monitor_items = monitor_choices
        .into_iter()
        .map(|choice| {
            let id_suffix = choice.clone().unwrap_or_else(|| "auto".to_string());
            let label = choice.clone().unwrap_or_else(|| "Auto".to_string());
            SegmentedItem {
                id: SharedString::from(format!("rules-matugen-output-{id_suffix}")),
                value: choice,
                label: SharedString::from(label),
                icon: None,
            }
        })
        .collect();
    let monitor_segmented = primitives::segmented_control(
        monitor_items,
        &matugen.source_output,
        26.0,
        move |choice, _, cx| {
            let mut next = matugen_for_monitor.clone();
            next.source_output = choice.clone();
            app_for_monitor.update(cx, |this, cx| {
                this.push_matugen(next.clone().sanitized());
                cx.notify();
            });
        },
    );

    let scheme_pills =
        MatugenScheme::ALL
            .into_iter()
            .fold(div().h_flex().gap_1p5().flex_wrap(), |row, scheme| {
                let is_active = matugen.scheme == scheme;
                let matugen_clone = matugen.clone();
                row.child(
                    div()
                        .id(SharedString::from(format!("rules-matugen-scheme-{scheme}")))
                        .px_2p5()
                        .py_1()
                        .rounded_full()
                        .cursor_pointer()
                        .bg(if is_active {
                            theme::tint_bg(theme::accent_cobalt())
                        } else {
                            theme::bg_elevated()
                        })
                        .border_1()
                        .border_color(if is_active {
                            theme::accent_cobalt()
                        } else {
                            theme::border_subtle()
                        })
                        .text_size(px(theme::FONT_CAPTION))
                        .font_medium()
                        .text_color(if is_active {
                            theme::text_primary()
                        } else {
                            theme::text_secondary()
                        })
                        .hover(|s| s.bg(theme::bg_hover()).text_color(theme::text_primary()))
                        .on_click(cx.listener(move |this, _, _, cx| {
                            let mut next = matugen_clone.clone();
                            next.scheme = scheme;
                            this.push_matugen(next.sanitized());
                            cx.notify();
                        }))
                        .child(scheme.display_name()),
                )
            });

    let (status_color, status_label) = if matugen_status.running {
        (theme::status_warn(), "Running")
    } else if !matugen_status.binary_found {
        (theme::status_warn(), "Binary Missing")
    } else if matugen_status.last_ok == Some(false) {
        (theme::status_err(), "Last Run Failed")
    } else if matugen.enabled {
        (theme::status_ok(), "Active")
    } else {
        (theme::text_muted(), "Disabled")
    };

    let status_badge = primitives::status_indicator(status_color, status_label).into_any_element();

    let matugen_for_toggle = matugen.clone();
    let app_for_apply = cx.entity().clone();
    let apply_disabled = !matugen_status.binary_found || matugen_status.running;
    let apply_tooltip = if !matugen_status.binary_found {
        "Install matugen or configure a custom binary path in active.toml"
    } else if matugen_status.running {
        "Matugen is currently running"
    } else {
        "Run Matugen immediately using the selected monitor's current wallpaper"
    };

    let last_summary = if let Some(wp) = &matugen_status.last_wallpaper_id {
        let out_name = matugen_status.last_output.as_deref().unwrap_or("default");
        format!(
            "Last sync: {wp} ({out_name}) — {} run(s)",
            matugen_status.run_count
        )
    } else if let Some(bin) = &matugen_status.resolved_binary {
        format!("Resolved binary: {bin}")
    } else {
        "Waiting for first wallpaper sync.".to_string()
    };

    div()
        .v_flex()
        .gap_4()
        .p_5()
        .rounded(px(theme::RADIUS_CARD))
        .bg(theme::bg_rail())
        .border_1()
        .border_color(theme::border_subtle())
        .child(primitives::section_header(
            "MATUGEN & THEME SYNC",
            Some(LucideIcon::Palette),
            None,
            Some(status_badge),
        ))
        .when(!matugen_status.binary_found, |d| {
            d.child(primitives::notice_banner(
                NoticeTone::Warning,
                "matugen was not found in PATH or Nix profiles. Install matugen or set matugen.binary in active.toml.",
                Vec::new(),
                None,
                None,
            ))
        })
        .when_some(
            matugen_status
                .last_error
                .as_ref()
                .filter(|_| matugen_status.last_ok == Some(false))
                .cloned(),
            |d, err_msg| {
                d.child(primitives::notice_banner(
                    NoticeTone::Error,
                    err_msg,
                    Vec::new(),
                    None,
                    None,
                ))
            },
        )
        .child(rule_switch_row(
            "rule-matugen-enabled",
            "Auto-Sync on Wallpaper Change",
            "Invoke external matugen asynchronously (200 ms debounce, zero false triggers on resume/VRAM reload).",
            matugen.enabled,
            cx.listener(move |this, checked, _, cx| {
                let mut next = matugen_for_toggle.clone();
                next.enabled = *checked;
                this.push_matugen(next.sanitized());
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
                                .child("Color Mode"),
                        )
                        .child(
                            div()
                                .text_xs()
                                .text_color(theme::text_muted())
                                .child("Palette polarity passed via matugen -m."),
                        ),
                )
                .child(mode_segmented),
        )
        .child(
            div()
                .v_flex()
                .gap_2()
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
                                .child("Color Scheme"),
                        )
                        .child(
                            div()
                                .text_xs()
                                .text_color(theme::text_muted())
                                .child("Material You scheme passed via matugen -t."),
                        ),
                )
                .child(scheme_pills),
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
                                .child("Contrast"),
                        )
                        .child(
                            div()
                                .text_xs()
                                .text_color(theme::text_muted())
                                .child("Passed via --contrast when non-zero."),
                        ),
                )
                .child(contrast_segmented),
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
                                .child("Source Strategy"),
                        )
                        .child(
                            div()
                                .text_xs()
                                .text_color(theme::text_muted())
                                .child("Auto uses preview or GIF/video frame 0, falling back to color hex."),
                        ),
                )
                .child(source_segmented),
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
                                .child("Source Monitor"),
                        )
                        .child(
                            div()
                                .text_xs()
                                .text_color(theme::text_muted())
                                .child("Pin one display or track the most recently updated monitor."),
                        ),
                )
                .child(monitor_segmented),
        )
        .child(
            div()
                .h_flex()
                .items_center()
                .justify_between()
                .gap_3()
                .pt_2()
                .border_t_1()
                .border_color(theme::border_subtle())
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .text_xs()
                        .text_color(theme::text_muted())
                        .truncate()
                        .child(last_summary),
                )
                .child(
                    VitrailButton::new("rules-matugen-apply-now", "Apply Now")
                        .variant(ButtonVariant::Primary)
                        .size(ButtonSize::Sm)
                        .icon(LucideIcon::Sparkles)
                        .disabled(apply_disabled)
                        .tooltip(apply_tooltip)
                        .on_click(move |_, _, cx| {
                            app_for_apply.update(cx, |this, cx| {
                                this.trigger_matugen(None);
                                cx.notify();
                            });
                        }),
                ),
        )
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
