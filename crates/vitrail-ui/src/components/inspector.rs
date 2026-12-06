use crate::app::VitrailApp;
use crate::components::property_controls::{render_scene_properties, render_video_properties};
use crate::components::wallpaper_card::{format_size, is_mature_entry, wallpaper_type_label};
use crate::theme;
use gpui_kit::assets::IconName as LucideIcon;
use gpui_kit::component::StyledExt as _;
use gpui_kit::component::scroll::ScrollableElement as _;
use gpui_kit::component::slider::Slider;
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use vitrail_catalog::CatalogEntry;
use vitrail_proto::{OutputTarget, VideoFitMode};
use vitrail_steam::WorkshopWallpaperType;

fn extract_resolution_tag(entry: &CatalogEntry) -> Option<&'static str> {
    for tag in &entry.tags {
        let lower = tag.trim().to_ascii_lowercase();
        if lower.contains("8k") || lower.contains("7680") {
            return Some("8K");
        }
        if lower.contains("4k") || lower.contains("3840") || lower.contains("2160") {
            return Some("4K");
        }
        if lower.contains("2k") || lower.contains("1440") || lower.contains("2560") {
            return Some("2K");
        }
        if lower.contains("ultrawide") || lower.contains("3440") {
            return Some("Ultrawide");
        }
        if lower.contains("1080") || lower.contains("full hd") {
            return Some("1080p");
        }
    }
    None
}

/// Renders Zone C — Floating Right Inspector (`330px`, `12px` inset, `rounded-2xl`, `bg_inspector`):
/// - Dynamic ambient glow behind top hero area derived from dominant thumbnail color
/// - Sharp 16:9 Hero Preview
/// - Real title + Favorite button + clean metadata subtitle (`Scene · 25 MB · 4K`)
/// - Single-row primary CTA white pill (`Apply to DP-3` / `Apply to All Monitors` / `Applied ✓`)
///   + circular Instant Live Preview eye button
/// - Minimalist segmented `Fit` control (`Cover | Contain | Stretch`)
/// - Independently scrollable `Properties` section with count and `Reset` action
pub fn render_inspector(
    app: &VitrailApp,
    cx: &mut Context<VitrailApp>,
) -> impl IntoElement + use<> {
    let Some(entry) = app.inspected_entry().cloned() else {
        return div()
            .h_full()
            .w(px(theme::INSPECTOR_WIDTH + theme::INSPECTOR_INSET))
            .flex_shrink_0()
            .py(px(theme::INSPECTOR_INSET))
            .pr(px(theme::INSPECTOR_INSET))
            .child(
                div()
                    .v_flex()
                    .size_full()
                    .min_h_0()
                    .rounded(px(theme::RADIUS_INSPECTOR))
                    .bg(theme::bg_inspector())
                    .border_1()
                    .border_color(theme::border_subtle())
                    .items_center()
                    .justify_center()
                    .p_6()
                    .gap_2()
                    .child(theme::lucide(LucideIcon::Layers, 24.0, theme::text_muted()))
                    .child(
                        div()
                            .text_sm()
                            .font_medium()
                            .text_color(theme::text_secondary())
                            .child("Select a wallpaper"),
                    )
                    .child(
                        div()
                            .text_xs()
                            .text_color(theme::text_muted())
                            .text_center()
                            .child(
                                "Click any card in the gallery to inspect and customize properties.",
                            ),
                    ),
            )
            .into_any_element();
    };

    let veil_mature = app.blur_nsfw && is_mature_entry(&entry);
    let is_playable = matches!(
        entry.wallpaper_type,
        WorkshopWallpaperType::Scene | WorkshopWallpaperType::Video | WorkshopWallpaperType::Web
    );
    let is_applied = app.is_entry_applied_on_target(&entry);
    let is_previewing = app.is_entry_in_live_preview(&entry);

    let hero_preview: AnyElement = if veil_mature {
        div()
            .size_full()
            .bg(theme::nsfw_veil_bg())
            .flex()
            .flex_col()
            .items_center()
            .justify_center()
            .gap_1p5()
            .child(theme::lucide(LucideIcon::EyeOff, 22.0, theme::text_muted()))
            .child(
                div()
                    .text_xs()
                    .text_color(theme::text_secondary())
                    .child("Mature content hidden"),
            )
            .into_any_element()
    } else if let Some(path) = entry
        .thumb_static_path
        .as_ref()
        .or(entry.preview_path.as_ref())
    {
        img(path.clone())
            .image_cache(&app.thumb_cache)
            .id(SharedString::from(format!("insp-hero-{}", entry.id)))
            .size_full()
            .object_fit(ObjectFit::Cover)
            .into_any_element()
    } else {
        div()
            .size_full()
            .bg(theme::bg_elevated())
            .flex()
            .items_center()
            .justify_center()
            .child(theme::lucide(LucideIcon::Image, 24.0, theme::text_muted()))
            .into_any_element()
    };

    let mut subtitle_parts = vec![
        wallpaper_type_label(entry.wallpaper_type).to_string(),
        format_size(entry.file_size_bytes),
    ];
    if let Some(res) = extract_resolution_tag(&entry) {
        subtitle_parts.push(res.to_string());
    }
    let subtitle = subtitle_parts.join(" · ");

    let apply_label = if !is_playable {
        "Unsupported (.exe)".to_string()
    } else if is_applied && !is_previewing {
        "Applied".to_string()
    } else {
        match &app.selected_target {
            OutputTarget::All => "Apply to All Monitors".to_string(),
            OutputTarget::Output(name) => format!("Apply to {name}"),
        }
    };

    let entry_for_apply = entry.clone();
    let entry_for_preview = entry.clone();
    let fav_id = entry.id.clone();
    let is_fav = entry.is_favorite;

    let current_fit = app.inspected_fit();
    let fit_control = VideoFitMode::ALL.into_iter().fold(
        div()
            .h_flex()
            .p(px(2.0))
            .gap_0p5()
            .rounded_full()
            .bg(theme::bg_canvas())
            .border_1()
            .border_color(theme::border_subtle()),
        |seg, mode| {
            let active = current_fit == mode;
            seg.child(
                div()
                    .id(SharedString::from(format!("insp-fit-{mode}")))
                    .h(px(24.0))
                    .px_2p5()
                    .rounded_full()
                    .flex()
                    .items_center()
                    .justify_center()
                    .text_size(px(11.0))
                    .cursor_pointer()
                    .when(active, |d| {
                        d.bg(theme::bg_elevated())
                            .font_medium()
                            .text_color(theme::text_primary())
                    })
                    .when(!active, |d| {
                        d.text_color(theme::text_secondary())
                            .hover(|s| s.text_color(theme::text_primary()))
                    })
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.set_inspected_fit(mode, cx);
                    }))
                    .child(mode.display_name()),
            )
        },
    );

    let (prop_count, props_body): (usize, AnyElement) = match entry.wallpaper_type {
        WorkshopWallpaperType::Scene | WorkshopWallpaperType::Web => {
            let defs = &app.inspected_scene_prop_defs;
            let vals = app.inspected_scene_values();
            if defs.is_empty() {
                (
                    0,
                    div()
                        .py_6()
                        .flex()
                        .items_center()
                        .justify_center()
                        .text_xs()
                        .text_color(theme::text_muted())
                        .child("No customizable properties")
                        .into_any_element(),
                )
            } else {
                (
                    defs.len(),
                    render_scene_properties(app, defs, &vals, cx).into_any_element(),
                )
            }
        }
        WorkshopWallpaperType::Video => {
            let (speed, muted, volume) = app.inspected_video_params();
            (
                3,
                render_video_properties(app, speed, muted, volume, cx).into_any_element(),
            )
        }
        _ => (
            0,
            div()
                .py_6()
                .flex()
                .items_center()
                .justify_center()
                .text_xs()
                .text_color(theme::text_muted())
                .child("Windows Application (.exe) wallpapers are not natively supported on Linux.")
                .into_any_element(),
        ),
    };

    div()
        .h_full()
        .w(px(theme::INSPECTOR_WIDTH + theme::INSPECTOR_INSET))
        .flex_shrink_0()
        .py(px(theme::INSPECTOR_INSET))
        .pr(px(theme::INSPECTOR_INSET))
        .child(
            div()
                .relative()
                .v_flex()
                .size_full()
                .min_h_0()
                .rounded(px(theme::RADIUS_INSPECTOR))
                .bg(theme::bg_inspector())
                .border_1()
                .border_color(theme::border_subtle())
                .overflow_hidden()
                // Ambient glow behind the top hero section derived from dominant thumbnail color
                .child(
                    div()
                        .absolute()
                        .top_0()
                        .left_0()
                        .right_0()
                        .h(px(210.0))
                        .bg(theme::ambient_glow_bg(entry.dominant_color)),
                )
                // Top non-scrolling block: Hero + Title + Primary Actions + Fit
                .child(
                    div()
                        .v_flex()
                        .flex_shrink_0()
                        .p_4()
                        .gap_3p5()
                        // 16:9 Hero Preview (298x168 inside 330px inspector)
                        .child(
                            div()
                                .relative()
                                .w_full()
                                .h(px(168.0))
                                .rounded(px(theme::RADIUS_CARD))
                                .overflow_hidden()
                                .bg(theme::bg_elevated())
                                .border_1()
                                .border_color(theme::border_medium())
                                .child(hero_preview)
                                .when(is_previewing, |d| {
                                    d.child(
                                        div()
                                            .absolute()
                                            .top(px(8.0))
                                            .left(px(8.0))
                                            .h_flex()
                                            .items_center()
                                            .gap_1()
                                            .px_2()
                                            .py_0p5()
                                            .rounded_full()
                                            .bg(theme::pill_frosted_bg())
                                            .border_1()
                                            .border_color(theme::border_strong())
                                            .child(
                                                div()
                                                    .w(px(6.0))
                                                    .h(px(6.0))
                                                    .rounded_full()
                                                    .bg(theme::status_warn()),
                                            )
                                            .child(
                                                div()
                                                    .text_size(px(10.0))
                                                    .font_medium()
                                                    .text_color(theme::text_primary())
                                                    .child("Live Preview"),
                                            ),
                                    )
                                }),
                        )
                        // Title + Favorite button + clean subtitle
                        .child(
                            div()
                                .v_flex()
                                .gap_1()
                                .child(
                                    div()
                                        .h_flex()
                                        .items_start()
                                        .justify_between()
                                        .gap_2()
                                        .child(
                                            div()
                                                .flex_1()
                                                .min_w_0()
                                                .text_base()
                                                .font_semibold()
                                                .text_color(theme::text_primary())
                                                .line_clamp(2)
                                                .child(entry.title.clone()),
                                        )
                                        .child(
                                            div()
                                                .id("insp-fav-btn")
                                                .flex_shrink_0()
                                                .w(px(28.0))
                                                .h(px(28.0))
                                                .rounded_full()
                                                .bg(theme::bg_elevated())
                                                .border_1()
                                                .border_color(theme::border_subtle())
                                                .flex()
                                                .items_center()
                                                .justify_center()
                                                .cursor_pointer()
                                                .hover(|s| s.bg(theme::bg_hover()))
                                                .on_click(cx.listener(move |this, _, _, cx| {
                                                    this.toggle_favorite(fav_id.clone(), cx);
                                                }))
                                                .child(theme::lucide(
                                                    LucideIcon::Heart,
                                                    13.0,
                                                    if is_fav {
                                                        theme::favorite_heart()
                                                    } else {
                                                        theme::text_secondary()
                                                    },
                                                )),
                                        ),
                                )
                                .child(
                                    div()
                                        .text_xs()
                                        .text_color(theme::text_secondary())
                                        .child(subtitle),
                                ),
                        )
                        // Primary CTA pill + Instant Live Preview circular eye button
                        .child(
                            div()
                                .h_flex()
                                .items_center()
                                .gap_2()
                                .child(
                                    div()
                                        .id("insp-apply-cta")
                                        .h_flex()
                                        .flex_1()
                                        .h(px(36.0))
                                        .px_4()
                                        .rounded_full()
                                        .items_center()
                                        .justify_center()
                                        .gap_1p5()
                                        .text_xs()
                                        .font_semibold()
                                        .when(!is_playable, |d| {
                                            d.bg(theme::bg_elevated())
                                                .text_color(theme::text_muted())
                                                .border_1()
                                                .border_color(theme::border_subtle())
                                        })
                                        .when(is_playable && is_applied && !is_previewing, |d| {
                                            d.bg(theme::bg_elevated())
                                                .text_color(theme::text_primary())
                                                .border_1()
                                                .border_color(theme::border_strong())
                                                .cursor_pointer()
                                                .hover(|s| s.bg(theme::bg_hover()))
                                        })
                                        .when(is_playable && (!is_applied || is_previewing), |d| {
                                            d.bg(theme::cta_primary_bg())
                                                .text_color(theme::cta_primary_text())
                                                .cursor_pointer()
                                                .hover(|s| s.bg(theme::cta_primary_hover()))
                                        })
                                        .on_click(cx.listener(move |this, _, window, cx| {
                                            if is_playable {
                                                this.apply_catalog_item(
                                                    &entry_for_apply,
                                                    false,
                                                    window,
                                                    cx,
                                                );
                                            }
                                        }))
                                        .when(is_playable && is_applied && !is_previewing, |d| {
                                            d.child(theme::lucide(
                                                LucideIcon::Check,
                                                13.0,
                                                theme::status_ok(),
                                            ))
                                        })
                                        .child(apply_label),
                                )
                                .when(is_playable, |row| {
                                    row.child(
                                        div()
                                            .id("insp-preview-btn")
                                            .flex_shrink_0()
                                            .w(px(36.0))
                                            .h(px(36.0))
                                            .rounded_full()
                                            .flex()
                                            .items_center()
                                            .justify_center()
                                            .cursor_pointer()
                                            .when(is_previewing, |d| {
                                                d.bg(theme::bg_hover())
                                                    .border(px(1.5))
                                                    .border_color(theme::selection_ring())
                                            })
                                            .when(!is_previewing, |d| {
                                                d.bg(theme::bg_elevated())
                                                    .border_1()
                                                    .border_color(theme::border_subtle())
                                                    .hover(|s| s.bg(theme::bg_hover()))
                                            })
                                            .on_click(cx.listener(move |this, _, window, cx| {
                                                if is_previewing {
                                                    this.revert_live_preview(window, cx);
                                                } else {
                                                    this.apply_catalog_item(
                                                        &entry_for_preview,
                                                        true,
                                                        window,
                                                        cx,
                                                    );
                                                }
                                            }))
                                            .child(theme::lucide(
                                                if is_previewing {
                                                    LucideIcon::EyeOff
                                                } else {
                                                    LucideIcon::Eye
                                                },
                                                15.0,
                                                if is_previewing {
                                                    theme::text_primary()
                                                } else {
                                                    theme::text_secondary()
                                                },
                                            )),
                                    )
                                }),
                        )
                        // Fit segmented control
                        .when(is_playable, |d| {
                            d.child(
                                div()
                                    .h_flex()
                                    .items_center()
                                    .justify_between()
                                    .pt_1()
                                    .child(
                                        div()
                                            .text_xs()
                                            .text_color(theme::text_secondary())
                                            .child("Fit"),
                                    )
                                    .child(fit_control),
                            )
                        })
                        // Compact Scene / Web Audio row (Mute toggle + master volume slider)
                        .when(
                            matches!(
                                entry.wallpaper_type,
                                WorkshopWallpaperType::Scene | WorkshopWallpaperType::Web
                            ),
                            |d| {
                                let (scene_muted, scene_vol) = app.inspected_scene_audio();
                                d.child(
                                    div()
                                        .h_flex()
                                        .items_center()
                                        .gap_2()
                                        .child(
                                            div()
                                                .id("insp-scene-mute")
                                                .flex_shrink_0()
                                                .w(px(26.0))
                                                .h(px(26.0))
                                                .rounded_full()
                                                .bg(theme::bg_elevated())
                                                .border_1()
                                                .border_color(theme::border_subtle())
                                                .flex()
                                                .items_center()
                                                .justify_center()
                                                .cursor_pointer()
                                                .hover(|s| s.bg(theme::bg_hover()))
                                                .on_click(cx.listener(move |this, _, _, cx| {
                                                    this.set_inspected_scene_muted(
                                                        !scene_muted,
                                                        cx,
                                                    );
                                                }))
                                                .child(theme::lucide(
                                                    if scene_muted {
                                                        LucideIcon::VolumeX
                                                    } else {
                                                        LucideIcon::Volume2
                                                    },
                                                    13.0,
                                                    if scene_muted {
                                                        theme::text_muted()
                                                    } else {
                                                        theme::text_primary()
                                                    },
                                                )),
                                        )
                                        .child(
                                            div()
                                                .flex_1()
                                                .min_w_0()
                                                .when(scene_muted, |s| s.opacity(0.45))
                                                .child(Slider::new(&app.volume_slider)),
                                        )
                                        .child(
                                            div()
                                                .w(px(32.0))
                                                .text_right()
                                                .text_xs()
                                                .text_color(theme::text_secondary())
                                                .child(format!(
                                                    "{}%",
                                                    (scene_vol * 100.0).round() as u32
                                                )),
                                        ),
                                )
                            },
                        ),
                )
                // Properties header + independent vertical scroll area
                .child(
                    div()
                        .v_flex()
                        .flex_1()
                        .min_h_0()
                        .overflow_hidden()
                        .border_t_1()
                        .border_color(theme::border_subtle())
                        .child(
                            div()
                                .h_flex()
                                .flex_shrink_0()
                                .items_center()
                                .justify_between()
                                .px_4()
                                .pt_3()
                                .pb_2()
                                .child(
                                    div()
                                        .h_flex()
                                        .items_center()
                                        .gap_1p5()
                                        .child(
                                            div()
                                                .text_xs()
                                                .font_semibold()
                                                .text_color(theme::text_primary())
                                                .child("Properties"),
                                        )
                                        .when(prop_count > 0, |d| {
                                            d.child(
                                                div()
                                                    .px_1p5()
                                                    .rounded_full()
                                                    .bg(theme::bg_elevated())
                                                    .text_size(px(10.0))
                                                    .text_color(theme::text_muted())
                                                    .child(prop_count.to_string()),
                                            )
                                        }),
                                )
                                .when(prop_count > 0, |d| {
                                    d.child(
                                        div()
                                            .id("insp-reset-props")
                                            .h_flex()
                                            .items_center()
                                            .gap_1()
                                            .px_1p5()
                                            .py_0p5()
                                            .rounded(px(theme::RADIUS_SM))
                                            .text_xs()
                                            .text_color(theme::text_secondary())
                                            .cursor_pointer()
                                            .hover(|s| {
                                                s.bg(theme::bg_hover())
                                                    .text_color(theme::text_primary())
                                            })
                                            .on_click(cx.listener(|this, _, window, cx| {
                                                this.reset_inspected_properties(window, cx);
                                            }))
                                            .child(theme::lucide(
                                                LucideIcon::RotateCcw,
                                                11.0,
                                                theme::text_muted(),
                                            ))
                                            .child("Reset"),
                                    )
                                }),
                        )
                        .child(
                            div()
                                .relative()
                                .flex_1()
                                .min_h_0()
                                .w_full()
                                .overflow_hidden()
                                .child(
                                    div()
                                        .id("inspector-properties-scroll")
                                        .size_full()
                                        .overflow_y_scroll()
                                        .track_scroll(&app.inspector_scroll)
                                        .px_4()
                                        .pb_4()
                                        .child(props_body),
                                )
                                .vertical_scrollbar(&app.inspector_scroll),
                        ),
                ),
        )
        .into_any_element()
}
