use crate::app::VitrailApp;
use crate::components::primitives::{
    self, ButtonSize, ButtonVariant, IconButton, NoticeTone, SegmentedItem, VitrailButton,
};
use crate::components::property_controls::{render_scene_properties, render_video_properties};
use crate::components::wallpaper_card::{format_size, is_mature_entry, wallpaper_type_label};
use crate::property_sanitizer::sanitize_property_label;
use crate::theme;
use gpui_kit::assets::IconName as LucideIcon;
use gpui_kit::component::input::Input;
use gpui_kit::component::scroll::ScrollableElement as _;
use gpui_kit::component::slider::Slider;
use gpui_kit::component::{Sizable as _, StyledExt as _};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use vitrail_catalog::CatalogEntry;
use vitrail_format::properties::{ProjectPropertyDef, evaluate_property_condition};
use vitrail_proto::{OutputTarget, QualityPreset, VideoFitMode};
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

/// Strips common Steam Workshop BBCode tags (`[url=...]`, `[b]`, `[i]`, `[h1]`, `[img]...[/img]`,
/// `[list]`, `[*]`, `[quote]`, etc.) while preserving readable inner text.
fn strip_bbcode(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len());
    let mut rest = raw;
    let mut inside_img = false;

    while let Some(open_idx) = rest.find('[') {
        if !inside_img {
            out.push_str(&rest[..open_idx]);
        }
        let after_open = &rest[open_idx + 1..];
        let Some(close_rel) = after_open.find(']') else {
            if !inside_img {
                out.push_str(&rest[open_idx..]);
            }
            return out;
        };
        let tag_body = &after_open[..close_rel];
        let lower = tag_body.trim().to_ascii_lowercase();
        let tag_name = lower
            .strip_prefix('/')
            .unwrap_or(&lower)
            .split(['=', ' '])
            .next()
            .unwrap_or("");
        let is_closing = lower.starts_with('/');

        let is_known_bbcode = matches!(
            tag_name,
            "b" | "i"
                | "u"
                | "s"
                | "strike"
                | "url"
                | "img"
                | "h1"
                | "h2"
                | "h3"
                | "list"
                | "olist"
                | "*"
                | "code"
                | "quote"
                | "spoiler"
                | "noparse"
                | "hr"
                | "table"
                | "tr"
                | "th"
                | "td"
                | "color"
                | "size"
                | "center"
        );

        if is_known_bbcode {
            if tag_name == "img" {
                inside_img = !is_closing;
            } else if matches!(tag_name, "h1" | "h2" | "h3" | "*" | "hr" | "br")
                && !out.is_empty()
                && !out.ends_with(' ')
            {
                out.push(' ');
            }
        } else if !inside_img {
            out.push('[');
            out.push_str(tag_body);
            out.push(']');
        }
        rest = &after_open[close_rel + 1..];
    }

    if !inside_img {
        out.push_str(rest);
    }
    out
}

/// Collapses multi-line Steam Workshop descriptions (stripping BBCode and Braille/divider ASCII
/// art) into a single bounded summary string so it never expands a flex header off-screen.
fn compact_description(raw: &str, max_chars: usize) -> String {
    let cleaned = strip_bbcode(raw);
    let mut out = String::new();
    for tok in cleaned.split_whitespace() {
        let is_art = tok.chars().all(|c| {
            ('\u{2800}'..='\u{28FF}').contains(&c)
                || matches!(c, '-' | '_' | '=' | '*' | '~' | '─' | '━' | '═')
        });
        if is_art {
            continue;
        }
        if !out.is_empty() {
            out.push(' ');
        }
        out.push_str(tok);
        if out.chars().count() >= max_chars {
            break;
        }
    }
    let char_count = out.chars().count();
    if char_count > max_chars {
        let mut truncated: String = out.chars().take(max_chars.saturating_sub(3)).collect();
        truncated.push_str("...");
        truncated
    } else {
        out
    }
}

/// Renders Zone C — Floating Right Inspector (`330px`, `12px` inset, `rounded-2xl`, `bg_inspector`):
/// - Dynamic ambient glow behind top hero area derived from dominant thumbnail color
/// - Sharp 16:9 Hero Preview
/// - Real title + Favorite button + clean metadata subtitle (`Scene · 25 MB · 4K`)
/// - Single-row primary CTA white pill (`Apply to DP-3` / `Apply to All Monitors` / `Applied`)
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
    let entry_for_banner_apply = entry.clone();
    let entry_for_preview = entry.clone();
    let fav_id = entry.id.clone();
    let is_fav = entry.is_favorite;
    let root_dir_for_open = entry.root_dir.clone();
    let workshop_id_for_copy = entry.workshop_id.clone();

    let current_fit = app.inspected_fit();
    let app_for_fit = cx.entity().clone();
    let fit_items = VideoFitMode::ALL
        .into_iter()
        .map(|mode| SegmentedItem {
            id: SharedString::from(format!("insp-fit-{mode}")),
            value: mode,
            label: SharedString::from(mode.display_name()),
            icon: None,
        })
        .collect();
    let fit_control =
        primitives::segmented_control(fit_items, &current_fit, 24.0, move |mode, _, cx| {
            app_for_fit.update(cx, |this, cx| {
                this.set_inspected_fit(mode, cx);
            });
        });

    let prop_filter_q = app
        .property_filter_input
        .read(cx)
        .value()
        .trim()
        .to_ascii_lowercase();
    let total_scene_props = app.inspected_scene_prop_defs.len();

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
                let visible_defs: Vec<ProjectPropertyDef> = defs
                    .iter()
                    .filter(|d| {
                        d.condition
                            .as_deref()
                            .map(|cond| evaluate_property_condition(cond, &vals))
                            .unwrap_or(true)
                    })
                    .cloned()
                    .collect();
                let visible_count = visible_defs.len();
                let filtered_defs: Vec<ProjectPropertyDef> = if prop_filter_q.is_empty() {
                    visible_defs
                } else {
                    visible_defs
                        .into_iter()
                        .filter(|d| {
                            let lbl =
                                sanitize_property_label(&d.key, &d.label).to_ascii_lowercase();
                            lbl.contains(&prop_filter_q)
                                || d.key.to_ascii_lowercase().contains(&prop_filter_q)
                        })
                        .collect()
                };
                let presets = app.entry_presets(&entry);
                let preset_bar = div()
                    .w_full()
                    .flex()
                    .flex_wrap()
                    .items_center()
                    .gap_1p5()
                    .pb_2()
                    .child(
                        VitrailButton::new("insp-save-preset", "+ Save Preset")
                            .size(ButtonSize::Sm)
                            .variant(ButtonVariant::Ghost)
                            .on_click(cx.listener(|app, _, _window, cx| {
                                app.save_current_property_preset(cx);
                            })),
                    )
                    .children(presets.into_iter().enumerate().map(|(pi, preset)| {
                        let apply_name = preset.name.clone();
                        let del_name = preset.name.clone();
                        div()
                            .flex()
                            .items_center()
                            .gap_1()
                            .child(
                                VitrailButton::new(
                                    SharedString::from(format!("insp-preset-apply-{pi}")),
                                    preset.name.clone(),
                                )
                                .size(ButtonSize::Sm)
                                .variant(ButtonVariant::Secondary)
                                .on_click(cx.listener(
                                    move |app, _, window, cx| {
                                        app.apply_property_preset(&apply_name, window, cx);
                                    },
                                )),
                            )
                            .child(
                                IconButton::new(
                                    SharedString::from(format!("insp-preset-del-{pi}")),
                                    LucideIcon::X,
                                    "Delete preset",
                                )
                                .on_click(cx.listener(
                                    move |app, _, _window, cx| {
                                        app.delete_property_preset(&del_name, cx);
                                    },
                                )),
                            )
                    }));
                let body = if filtered_defs.is_empty() {
                    div()
                        .py_6()
                        .flex()
                        .items_center()
                        .justify_center()
                        .text_xs()
                        .text_color(theme::text_muted())
                        .child("No matching properties")
                        .into_any_element()
                } else {
                    div()
                        .v_flex()
                        .w_full()
                        .child(preset_bar)
                        .child(render_scene_properties(app, &filtered_defs, &vals, cx))
                        .into_any_element()
                };
                (visible_count, body)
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

    let quality_override = app.inspected_quality_override(&entry);
    let inherited_quality = app.inherited_quality_label();
    let has_live_overrides = app
        .entry_prefs(&entry)
        .is_some_and(|p| p.has_live_overrides());
    let app_for_wp_quality = cx.entity().clone();
    let wp_quality_items = [
        (None, "Auto"),
        (Some(QualityPreset::Eco), "Eco"),
        (Some(QualityPreset::Balanced), "Bal"),
        (Some(QualityPreset::High), "High"),
        (Some(QualityPreset::Ultra), "Ultra"),
    ]
    .into_iter()
    .map(|(val, label)| SegmentedItem {
        id: SharedString::from(match val {
            None => "insp-quality-auto".to_string(),
            Some(p) => format!("insp-quality-{p}"),
        }),
        value: val,
        label: SharedString::from(label),
        icon: None,
    })
    .collect();
    let wp_quality_control = primitives::segmented_control(
        wp_quality_items,
        &quality_override,
        26.0,
        move |val, _, cx| {
            app_for_wp_quality.update(cx, |this, cx| {
                this.set_inspected_quality(val, cx);
            });
        },
    );
    let quality_status_hint = match quality_override {
        Some(q) => format!("Override: {}", q.display_name()),
        None => format!("Auto ({inherited_quality})"),
    };

    let description_summary = compact_description(&entry.description, 150);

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
                .border_color(theme::border_medium())
                .overflow_hidden()
                // Ambient glow behind the top hero section derived from dominant thumbnail color
                .child(
                    div()
                        .absolute()
                        .top_0()
                        .left_0()
                        .right_0()
                        .h(px(210.0))
                        .rounded_t(px(theme::RADIUS_INSPECTOR))
                        .bg(theme::ambient_glow_bg(entry.dominant_color)),
                )
                // Full-panel vertical scroll container so Hero, Actions, Fit/Audio, and
                // Properties are always reachable even on compact screens or tall descriptions.
                .child(
                    div()
                        .id("inspector-scroll")
                        .size_full()
                        .overflow_y_scroll()
                        .track_scroll(&app.inspector_scroll)
                        .child(
                            div()
                                .v_flex()
                                .w_full()
                                .min_w_0()
                                // Top block: Hero + Title + Primary Actions + Fit + Audio
                                .child(
                                    div()
                                        .v_flex()
                                        .w_full()
                                        .min_w_0()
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
                                                .child(
                                                    div()
                                                        .absolute()
                                                        .top(px(8.0))
                                                        .right(px(8.0))
                                                        .child(
                                                            IconButton::new(
                                                                "insp-close-btn",
                                                                LucideIcon::X,
                                                                "Close Inspector (I)",
                                                            )
                                                            .size(26.0, theme::ICON_XS)
                                                            .rounded_full()
                                                            .frosted()
                                                            .on_click(cx.listener(
                                                                |this, _, _, cx| {
                                                                    this.inspector_open = false;
                                                                    cx.notify();
                                                                },
                                                            )),
                                                        ),
                                                )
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
                                                                    .text_color(
                                                                        theme::text_primary(),
                                                                    )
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
                                                                .h_flex()
                                                                .items_center()
                                                                .gap_1()
                                                                .flex_shrink_0()
                                                                .child(
                                                                    IconButton::new(
                                                                        "insp-open-dir",
                                                                        LucideIcon::FolderOpen,
                                                                        "Open wallpaper folder",
                                                                    )
                                                                    .size(28.0, theme::ICON_SM)
                                                                    .rounded_full()
                                                                    .on_click(move |_, _, _| {
                                                                        let _ =
                                                            std::process::Command::new("xdg-open")
                                                                .arg(&root_dir_for_open)
                                                                .spawn();
                                                                    }),
                                                                )
                                                                .when_some(
                                                                    workshop_id_for_copy,
                                                                    |row, wid| {
                                                                        row.child(
                                                        IconButton::new(
                                                            "insp-copy-wid",
                                                            LucideIcon::Copy,
                                                            format!("Copy Workshop ID ({wid})"),
                                                        )
                                                        .size(28.0, theme::ICON_SM)
                                                        .rounded_full()
                                                        .on_click(move |_, _, cx| {
                                                            cx.write_to_clipboard(
                                                                ClipboardItem::new_string(
                                                                    wid.clone(),
                                                                ),
                                                            );
                                                        }),
                                                    )
                                                                    },
                                                                )
                                                                .child({
                                                                    let btn = IconButton::new(
                                                        "insp-fav-btn",
                                                        LucideIcon::Heart,
                                                        if is_fav {
                                                            "Remove from favorites (F)"
                                                        } else {
                                                            "Add to favorites (F)"
                                                        },
                                                    )
                                                    .size(28.0, theme::ICON_SM)
                                                    .rounded_full()
                                                    .on_click(cx.listener(move |this, _, _, cx| {
                                                        this.toggle_favorite(fav_id.clone(), cx);
                                                    }));
                                                                    if is_fav {
                                                                        btn.accent(
                                                                            theme::favorite_heart(),
                                                                        )
                                                                    } else {
                                                                        btn
                                                                    }
                                                                }),
                                                        ),
                                                )
                                                .child(
                                                    div()
                                                        .text_xs()
                                                        .text_color(theme::text_secondary())
                                                        .child(subtitle),
                                                )
                                                .when(!description_summary.is_empty(), |d| {
                                                    d.child(
                                                        div()
                                                            .w_full()
                                                            .min_w_0()
                                                            .overflow_hidden()
                                                            .text_size(px(theme::FONT_CAPTION))
                                                            .text_color(theme::text_muted())
                                                            .line_clamp(2)
                                                            .child(description_summary),
                                                    )
                                                })
                                                .when(!entry.tags.is_empty(), |d| {
                                                    let tags_row = entry.tags.iter().take(6).fold(
                                                        div()
                                                            .h_flex()
                                                            .items_center()
                                                            .gap_1()
                                                            .flex_wrap()
                                                            .pt_0p5(),
                                                        |row, tag| {
                                                            let tag_c = tag.clone();
                                                            let is_active_tag = app
                                                                .library_selected_tags
                                                                .iter()
                                                                .any(|t| {
                                                                    t.eq_ignore_ascii_case(&tag_c)
                                                                });
                                                            row.child(
                                                div()
                                                    .id(SharedString::from(format!(
                                                        "insp-tag-{tag}"
                                                    )))
                                                    .px_2()
                                                    .py_0p5()
                                                    .rounded_full()
                                                    .text_size(px(10.0))
                                                    .cursor_pointer()
                                                    .when(is_active_tag, |c| {
                                                        c.bg(theme::tint_bg(theme::accent_cobalt()))
                                                            .border_1()
                                                            .border_color(theme::tint_border(
                                                                theme::accent_cobalt(),
                                                            ))
                                                            .text_color(theme::text_primary())
                                                    })
                                                    .when(!is_active_tag, |c| {
                                                        c.bg(theme::bg_elevated())
                                                            .border_1()
                                                            .border_color(theme::border_subtle())
                                                            .text_color(theme::text_muted())
                                                            .hover(|s| {
                                                                s.bg(theme::bg_hover()).text_color(
                                                                    theme::text_primary(),
                                                                )
                                                            })
                                                    })
                                                    .on_click(cx.listener(move |this, _, _, cx| {
                                                        if let Some(pos) = this
                                                            .library_selected_tags
                                                            .iter()
                                                            .position(|t| t == &tag_c)
                                                        {
                                                            this.library_selected_tags.remove(pos);
                                                        } else {
                                                            this.library_selected_tags
                                                                .push(tag_c.clone());
                                                        }
                                                        this.reload_catalog_view(cx);
                                                        cx.notify();
                                                    }))
                                                    .child(tag.clone()),
                                            )
                                                        },
                                                    );
                                                    d.child(tags_row)
                                                }),
                                        )
                                        .when(is_previewing, |d| {
                                            d.child(primitives::notice_banner(
                                                NoticeTone::Preview,
                                                "Live preview active",
                                                vec![
                                                    VitrailButton::new(
                                                        "insp-banner-apply",
                                                        "Apply",
                                                    )
                                                    .variant(ButtonVariant::Primary)
                                                    .size(ButtonSize::Sm)
                                                    .on_click(cx.listener(
                                                        move |this, _, window, cx| {
                                                            this.apply_catalog_item(
                                                                &entry_for_banner_apply,
                                                                false,
                                                                window,
                                                                cx,
                                                            );
                                                        },
                                                    ))
                                                    .into_any_element(),
                                                    VitrailButton::new(
                                                        "insp-banner-revert",
                                                        "Revert",
                                                    )
                                                    .variant(ButtonVariant::Ghost)
                                                    .size(ButtonSize::Sm)
                                                    .on_click(cx.listener(|this, _, window, cx| {
                                                        this.revert_live_preview(window, cx);
                                                    }))
                                                    .into_any_element(),
                                                ],
                                                None,
                                                None,
                                            ))
                                        })
                                        // Primary CTA pill + Instant Live Preview circular eye button
                                        .child(
                                            div()
                                                .h_flex()
                                                .items_center()
                                                .gap_2()
                                                .child(
                                                    div().flex_1().min_w_0().child(
                                                        VitrailButton::new(
                                                            "insp-apply-cta",
                                                            apply_label,
                                                        )
                                                        .variant(
                                                            if !is_playable
                                                                || (is_applied && !is_previewing)
                                                            {
                                                                ButtonVariant::Secondary
                                                            } else {
                                                                ButtonVariant::Primary
                                                            },
                                                        )
                                                        .size(ButtonSize::Lg)
                                                        .icon(if !is_playable {
                                                            LucideIcon::Ban
                                                        } else if is_applied && !is_previewing {
                                                            LucideIcon::Check
                                                        } else {
                                                            LucideIcon::Sparkles
                                                        })
                                                        .disabled(!is_playable)
                                                        .full_width(true)
                                                        .on_click(cx.listener(
                                                            move |this, _, window, cx| {
                                                                if is_playable {
                                                                    this.apply_catalog_item(
                                                                        &entry_for_apply,
                                                                        false,
                                                                        window,
                                                                        cx,
                                                                    );
                                                                }
                                                            },
                                                        )),
                                                    ),
                                                )
                                                .when(is_playable, |row| {
                                                    row.child(
                                                        IconButton::new(
                                                            "insp-preview-btn",
                                                            if is_previewing {
                                                                LucideIcon::EyeOff
                                                            } else {
                                                                LucideIcon::Eye
                                                            },
                                                            if is_previewing {
                                                                "Stop live preview (Esc)"
                                                            } else {
                                                                "Instant live preview"
                                                            },
                                                        )
                                                        .size(36.0, theme::ICON_MD)
                                                        .rounded_full()
                                                        .active(is_previewing)
                                                        .on_click(cx.listener(
                                                            move |this, _, window, cx| {
                                                                if is_previewing {
                                                                    this.revert_live_preview(
                                                                        window, cx,
                                                                    );
                                                                } else {
                                                                    this.apply_catalog_item(
                                                                        &entry_for_preview,
                                                                        true,
                                                                        window,
                                                                        cx,
                                                                    );
                                                                }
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
                                                WorkshopWallpaperType::Scene
                                                    | WorkshopWallpaperType::Web
                                            ),
                                            |d| {
                                                let (scene_muted, scene_vol) =
                                                    app.inspected_scene_audio();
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
                                        )
                                        // Per-wallpaper Quality override selector + optional Reset All
                                        .when(is_playable, |d| {
                                            d.child(
                                                div()
                                                    .v_flex()
                                                    .gap_1p5()
                                                    .pt_1()
                                                    .child(
                                                        div()
                                                            .h_flex()
                                                            .items_center()
                                                            .justify_between()
                                                            .gap_2()
                                                            .child(
                                                                div()
                                                                    .h_flex()
                                                                    .items_center()
                                                                    .gap_1p5()
                                                                    .child(
                                                                        div()
                                                                            .text_xs()
                                                                            .text_color(
                                                                                theme::text_secondary(
                                                                                ),
                                                                            )
                                                                            .child("Quality"),
                                                                    )
                                                                    .child(
                                                                        div()
                                                                            .text_size(px(
                                                                                theme::FONT_CAPTION,
                                                                            ))
                                                                            .text_color(
                                                                                if quality_override
                                                                                    .is_some()
                                                                                {
                                                                                    theme::accent_cobalt()
                                                                                } else {
                                                                                    theme::text_muted()
                                                                                },
                                                                            )
                                                                            .child(
                                                                                quality_status_hint,
                                                                            ),
                                                                    ),
                                                            )
                                                            .when(has_live_overrides, |row| {
                                                                row.child(
                                                                    VitrailButton::new(
                                                                        "insp-reset-all-prefs",
                                                                        "Reset All",
                                                                    )
                                                                    .variant(ButtonVariant::Ghost)
                                                                    .size(ButtonSize::Sm)
                                                                    .icon(LucideIcon::RotateCcw)
                                                                    .tooltip(
                                                                        "Reset fit, audio, quality, and properties (keeps saved presets)",
                                                                    )
                                                                    .on_click(cx.listener(
                                                                        |this, _, window, cx| {
                                                                            this.reset_inspected_all_prefs(
                                                                                window, cx,
                                                                            );
                                                                        },
                                                                    )),
                                                                )
                                                            }),
                                                    )
                                                    .child(wp_quality_control),
                                            )
                                        }),
                                )
                                // Properties section inside the full inspector scroll container
                                .child(
                                    div()
                                        .v_flex()
                                        .w_full()
                                        .min_w_0()
                                        .border_t_1()
                                        .border_color(theme::border_subtle())
                                        .child(div().px_4().pt_3().pb_2().child(
                                            primitives::section_header(
                                                "PROPERTIES",
                                                Some(LucideIcon::SlidersHorizontal),
                                                (prop_count > 0).then_some(prop_count),
                                                (prop_count > 0).then(|| {
                                                    VitrailButton::new("insp-reset-props", "Reset")
                                                        .variant(ButtonVariant::Ghost)
                                                        .size(ButtonSize::Sm)
                                                        .icon(LucideIcon::RotateCcw)
                                                        .tooltip(
                                                            "Reset properties to defaults (keeps fit, audio, quality, and presets)",
                                                        )
                                                        .on_click(cx.listener(
                                                            |this, _, window, cx| {
                                                                this.reset_inspected_properties(
                                                                    window, cx,
                                                                );
                                                            },
                                                        ))
                                                        .into_any_element()
                                                }),
                                            ),
                                        ))
                                        .when(
                                            matches!(
                                                entry.wallpaper_type,
                                                WorkshopWallpaperType::Scene
                                                    | WorkshopWallpaperType::Web
                                            ) && total_scene_props > 8,
                                            |d| {
                                                d.child(
                                                    div().px_4().pb_2().child(
                                                        div()
                                                            .h_flex()
                                                            .items_center()
                                                            .gap_1p5()
                                                            .h(px(28.0))
                                                            .px_2()
                                                            .rounded(px(theme::RADIUS_SM))
                                                            .bg(theme::bg_input())
                                                            .border_1()
                                                            .border_color(theme::border_subtle())
                                                            .child(theme::lucide(
                                                                LucideIcon::Search,
                                                                theme::ICON_XS,
                                                                theme::text_muted(),
                                                            ))
                                                            .child(
                                                                div().flex_1().min_w_0().child(
                                                                    Input::new(
                                                                        &app.property_filter_input,
                                                                    )
                                                                    .small()
                                                                    .appearance(false),
                                                                ),
                                                            ),
                                                    ),
                                                )
                                            },
                                        )
                                        .child(
                                            div()
                                                .w_full()
                                                .min_w_0()
                                                .px_4()
                                                .pb_4()
                                                .child(props_body),
                                        ),
                                ),
                        ),
                )
                .vertical_scrollbar(&app.inspector_scroll),
        )
        .into_any_element()
}

/// Renders Zone C when a Steam Workshop card is selected (preview before downloading).
pub fn render_workshop_inspector(
    app: &VitrailApp,
    cx: &mut Context<VitrailApp>,
) -> impl IntoElement + use<> {
    let Some(wid) = app.workshop.selected_workshop_id else {
        return div().into_any_element();
    };
    let Some(item) = app
        .workshop
        .items
        .iter()
        .find(|i| i.published_file_id == wid)
        .cloned()
    else {
        return div().into_any_element();
    };

    let wid_str = wid.to_string();
    let installed_entry = app
        .all_catalog_entries
        .iter()
        .find(|e| e.workshop_id.as_deref() == Some(wid_str.as_str()))
        .cloned();
    let dl_progress = app.workshop.active_downloads.get(&wid).cloned();

    let hero: AnyElement = if let Some(path) = app.workshop.preview_paths.get(&wid) {
        img(path.clone())
            .image_cache(&app.thumb_cache)
            .id(SharedString::from(format!("ws-insp-hero-{wid}")))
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

    let subtitle = format!(
        "{} · {} · {} subs",
        wallpaper_type_label(item.inferred_type),
        format_size(item.file_size_bytes),
        item.subscriptions
    );

    let tags_row = item.tags.iter().take(10).fold(
        div().h_flex().items_center().gap_1().flex_wrap(),
        |row, tag| {
            row.child(
                div()
                    .px_2()
                    .py_0p5()
                    .rounded_full()
                    .bg(theme::bg_elevated())
                    .border_1()
                    .border_color(theme::border_subtle())
                    .text_size(px(10.0))
                    .text_color(theme::text_secondary())
                    .child(tag.clone()),
            )
        },
    );

    let wid_copy = wid_str.clone();
    let item_dl = item.clone();
    let item_dl_apply = item.clone();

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
                .border_color(theme::border_medium())
                .overflow_hidden()
                .child(
                    div()
                        .id("workshop-inspector-scroll")
                        .size_full()
                        .overflow_y_scroll()
                        .track_scroll(&app.inspector_scroll)
                        .child(
                            div()
                                .v_flex()
                                .w_full()
                                .min_w_0()
                                .p_4()
                                .gap_3p5()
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
                                        .child(hero)
                                        .child(
                                            div().absolute().top(px(8.0)).right(px(8.0)).child(
                                                IconButton::new(
                                                    "ws-insp-close",
                                                    LucideIcon::X,
                                                    "Close details",
                                                )
                                                .size(26.0, theme::ICON_XS)
                                                .rounded_full()
                                                .frosted()
                                                .on_click(cx.listener(|this, _, _, cx| {
                                                    this.workshop.selected_workshop_id = None;
                                                    cx.notify();
                                                })),
                                            ),
                                        ),
                                )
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
                                                        .child(item.title.clone()),
                                                )
                                                .child(
                                                    IconButton::new(
                                                        "ws-insp-copy",
                                                        LucideIcon::Copy,
                                                        format!("Copy Workshop ID ({wid_copy})"),
                                                    )
                                                    .size(28.0, theme::ICON_SM)
                                                    .rounded_full()
                                                    .on_click(move |_, _, cx| {
                                                        cx.write_to_clipboard(
                                                            ClipboardItem::new_string(
                                                                wid_copy.clone(),
                                                            ),
                                                        );
                                                    }),
                                                ),
                                        )
                                        .child(
                                            div()
                                                .text_xs()
                                                .text_color(theme::text_secondary())
                                                .child(subtitle),
                                        ),
                                )
                                .child(if let Some(prog) = dl_progress {
                                    let pct = prog.percent.unwrap_or(0);
                                    let ratio = (pct as f32 / 100.0).clamp(0.0, 1.0);
                                    div()
                                        .v_flex()
                                        .gap_1p5()
                                        .p_2p5()
                                        .rounded(px(theme::RADIUS_MD))
                                        .bg(theme::bg_elevated())
                                        .border_1()
                                        .border_color(theme::border_subtle())
                                        .child(
                                            div()
                                                .h_flex()
                                                .justify_between()
                                                .text_xs()
                                                .text_color(theme::text_secondary())
                                                .child(prog.status)
                                                .child(format!("{pct}%")),
                                        )
                                        .child(
                                            div()
                                                .w_full()
                                                .h(px(4.0))
                                                .rounded_full()
                                                .bg(theme::bg_canvas())
                                                .overflow_hidden()
                                                .child(
                                                    div()
                                                        .h_full()
                                                        .w(relative(ratio))
                                                        .bg(theme::accent_cobalt()),
                                                ),
                                        )
                                        .into_any_element()
                                } else if let Some(entry) = installed_entry {
                                    VitrailButton::new("ws-insp-apply", "Apply Installed Wallpaper")
                                        .variant(ButtonVariant::Primary)
                                        .size(ButtonSize::Lg)
                                        .icon(LucideIcon::Sparkles)
                                        .full_width(true)
                                        .on_click(cx.listener(move |this, _, window, cx| {
                                            this.apply_catalog_item(&entry, false, window, cx);
                                        }))
                                        .into_any_element()
                                } else {
                                    div()
                                        .h_flex()
                                        .items_center()
                                        .gap_2()
                                        .child(
                                            div().flex_1().min_w_0().child(
                                                VitrailButton::new(
                                                    "ws-insp-get-apply",
                                                    "Get & Apply",
                                                )
                                                .variant(ButtonVariant::Primary)
                                                .size(ButtonSize::Lg)
                                                .icon(LucideIcon::Download)
                                                .full_width(true)
                                                .on_click(cx.listener(
                                                    move |this, _, window, cx| {
                                                        this.start_workshop_download(
                                                            item_dl_apply.clone(),
                                                            true,
                                                            window,
                                                            cx,
                                                        );
                                                    },
                                                )),
                                            ),
                                        )
                                        .child(
                                            IconButton::new(
                                                "ws-insp-dl",
                                                LucideIcon::Download,
                                                "Download to library only",
                                            )
                                            .size(36.0, theme::ICON_MD)
                                            .rounded_full()
                                            .on_click(
                                                cx.listener(move |this, _, window, cx| {
                                                    this.start_workshop_download(
                                                        item_dl.clone(),
                                                        false,
                                                        window,
                                                        cx,
                                                    );
                                                }),
                                            ),
                                        )
                                        .into_any_element()
                                })
                                .when(!item.short_description.trim().is_empty(), |d| {
                                    d.child(
                                        div()
                                            .v_flex()
                                            .gap_1()
                                            .pt_1()
                                            .border_t_1()
                                            .border_color(theme::border_subtle())
                                            .child(
                                                div()
                                                    .text_size(px(theme::FONT_CAPTION))
                                                    .font_semibold()
                                                    .text_color(theme::text_muted())
                                                    .child("DESCRIPTION"),
                                            )
                                            .child(
                                                div()
                                                    .w_full()
                                                    .min_w_0()
                                                    .overflow_hidden()
                                                    .text_size(px(theme::FONT_BODY_SM))
                                                    .text_color(theme::text_secondary())
                                                    .child(compact_description(
                                                        &item.short_description,
                                                        420,
                                                    )),
                                            ),
                                    )
                                })
                                .when(!item.tags.is_empty(), |d| {
                                    d.child(
                                        div()
                                            .v_flex()
                                            .gap_1p5()
                                            .pt_1()
                                            .border_t_1()
                                            .border_color(theme::border_subtle())
                                            .child(
                                                div()
                                                    .text_size(px(theme::FONT_CAPTION))
                                                    .font_semibold()
                                                    .text_color(theme::text_muted())
                                                    .child("TAGS"),
                                            )
                                            .child(tags_row),
                                    )
                                }),
                        ),
                )
                .vertical_scrollbar(&app.inspector_scroll),
        )
        .into_any_element()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[::core::prelude::v1::test]
    fn strip_bbcode_cleans_steam_markup_and_img_blocks() {
        let raw = "[h1]Cyber City[/h1]\n[b]4K[/b] scene by [url=https://example.com/art]Artist[/url] [img]https://cdn.example.com/banner.png[/img] [i]with audio[/i] [1080p]";
        let cleaned = compact_description(raw, 200);
        assert_eq!(cleaned, "Cyber City 4K scene by Artist with audio [1080p]");
    }

    #[::core::prelude::v1::test]
    fn strip_bbcode_handles_nested_lists_and_braille_dividers() {
        let raw = "⣿⣿⣿ [list][*]Parallax[*]Clock[/list] =====";
        let cleaned = compact_description(raw, 200);
        assert_eq!(cleaned, "Parallax Clock");
    }
}
