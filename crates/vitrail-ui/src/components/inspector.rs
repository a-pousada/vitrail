use crate::app::{InspectorTab, VitrailApp};
use crate::components::primitives::{
    self, ButtonSize, ButtonVariant, IconButton, NoticeTone, SegmentedItem, VitrailButton,
    VitrailSlider,
};
use crate::components::property_controls::{render_scene_properties, render_video_properties};
use crate::components::wallpaper_card::{format_size, is_mature_entry};
use crate::property_sanitizer::sanitize_property_label;
use crate::theme;
use gpui_kit::assets::IconName as LucideIcon;
use gpui_kit::component::input::Input;
use gpui_kit::component::scroll::ScrollableElement as _;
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
            return Some("ULTRAWIDE");
        }
        if lower.contains("1080") || lower.contains("full hd") {
            return Some("1080P");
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

/// Resolves the active Inspector tab, enforcing `Display` whenever a wallpaper has 0 properties.
fn resolve_inspector_tab(selected: InspectorTab, prop_count: usize) -> InspectorTab {
    if prop_count == 0 {
        InspectorTab::Display
    } else {
        selected
    }
}

/// Renders Zone C — Flush Right Inspector (`336px`, `#0F0F12`, `border-l 1px #222228`):
/// - `1px` specular refraction hairline across top (`Cobalt #2563EB -> Amber #D97706`)
/// - Fixed compact header: 16:9 preview with discreet icon actions, truncated title, monospace meta, full-width CTA
/// - 2-tab switcher (`DISPLAY` | `PROPERTIES · N`) with `2px` cobalt active indicator
/// - Independently scrollable tab body so 18+ properties always have generous vertical space
pub fn render_inspector(
    app: &VitrailApp,
    cx: &mut Context<VitrailApp>,
) -> impl IntoElement + use<> {
    let mono = theme::mono_font(cx);

    let Some(entry) = app.inspected_entry().cloned() else {
        return div()
            .v_flex()
            .h_full()
            .w(px(theme::INSPECTOR_WIDTH))
            .flex_shrink_0()
            .bg(theme::bg_inspector())
            .border_l_1()
            .border_color(theme::border_subtle())
            .child(
                div()
                    .w_full()
                    .h(px(1.0))
                    .flex_shrink_0()
                    .bg(theme::specular_top_line()),
            )
            .child(
                div()
                    .v_flex()
                    .flex_1()
                    .items_center()
                    .justify_center()
                    .p_6()
                    .gap_2()
                    .child(theme::lucide(LucideIcon::Layers, 22.0, theme::text_muted()))
                    .child(
                        div()
                            .text_size(px(theme::FONT_BODY))
                            .font_medium()
                            .text_color(theme::text_secondary())
                            .child("Select a wallpaper"),
                    )
                    .child(
                        div()
                            .text_size(px(theme::FONT_CAPTION))
                            .text_color(theme::text_muted())
                            .text_center()
                            .child("Click any card in the gallery to inspect and configure."),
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
            .child(theme::lucide(LucideIcon::EyeOff, 20.0, theme::text_muted()))
            .child(
                div()
                    .font_family(mono.clone())
                    .text_size(px(theme::FONT_CAPTION))
                    .text_color(theme::text_secondary())
                    .child("MATURE CONTENT HIDDEN"),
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
            .child(theme::lucide(LucideIcon::Image, 22.0, theme::text_muted()))
            .into_any_element()
    };

    let mut subtitle_parts = vec![
        primitives::media_label_upper(entry.wallpaper_type).to_string(),
        format_size(entry.file_size_bytes),
    ];
    if let Some(res) = extract_resolution_tag(&entry) {
        subtitle_parts.push(res.to_string());
    }
    let subtitle = subtitle_parts.join(" · ");

    let apply_label = if !is_playable {
        "UNSUPPORTED (.EXE)".to_string()
    } else {
        match &app.selected_target {
            OutputTarget::All => "APPLY TO ALL MONITORS".to_string(),
            OutputTarget::Output(name) => format!("APPLY TO {}", name.to_uppercase()),
        }
    };

    let entry_for_apply = entry.clone();
    let entry_for_banner_apply = entry.clone();
    let entry_for_preview = entry.clone();
    let fav_id = entry.id.clone();
    let is_fav = entry.is_favorite;
    let root_dir_for_open = entry.root_dir.clone();
    let workshop_id_for_copy = entry.workshop_id.clone();

    // Compute visible properties count & body
    let prop_filter_q = app
        .property_filter_input
        .read(cx)
        .value()
        .trim()
        .to_ascii_lowercase();
    let is_scene_or_web = matches!(
        entry.wallpaper_type,
        WorkshopWallpaperType::Scene | WorkshopWallpaperType::Web
    );

    let (prop_count, props_list_el, presets_el): (usize, AnyElement, Option<AnyElement>) =
        match entry.wallpaper_type {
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
                            .font_family(mono.clone())
                            .text_size(px(theme::FONT_CAPTION))
                            .text_color(theme::text_muted())
                            .child("No customizable properties")
                            .into_any_element(),
                        None,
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
                                let lbl = sanitize_property_label(&d.key, &d.label)
                                    .to_ascii_lowercase();
                                lbl.contains(&prop_filter_q)
                                    || d.key.to_ascii_lowercase().contains(&prop_filter_q)
                            })
                            .collect()
                    };
                    let presets = app.entry_presets(&entry);
                    let presets_strip = (!presets.is_empty()).then(|| {
                        div()
                            .h_flex()
                            .w_full()
                            .flex_wrap()
                            .items_center()
                            .gap_1()
                            .pb_2p5()
                            .children(presets.into_iter().enumerate().map(|(pi, preset)| {
                                let apply_name = preset.name.clone();
                                let del_name = preset.name.clone();
                                div()
                                    .h_flex()
                                    .items_center()
                                    .rounded(px(theme::RADIUS_SM))
                                    .bg(theme::bg_elevated())
                                    .border_1()
                                    .border_color(theme::border_subtle())
                                    .overflow_hidden()
                                    .child(
                                        div()
                                            .id(SharedString::from(format!(
                                                "insp-preset-apply-{pi}"
                                            )))
                                            .h(px(22.0))
                                            .px_2()
                                            .flex()
                                            .items_center()
                                            .text_size(px(theme::FONT_CAPTION))
                                            .text_color(theme::text_primary())
                                            .cursor_pointer()
                                            .hover(|s| s.bg(theme::bg_hover()))
                                            .on_click(cx.listener(move |app, _, window, cx| {
                                                app.apply_property_preset(&apply_name, window, cx);
                                            }))
                                            .child(preset.name),
                                    )
                                    .child(
                                        div()
                                            .id(SharedString::from(format!("insp-preset-del-{pi}")))
                                            .h(px(22.0))
                                            .w(px(20.0))
                                            .flex()
                                            .items_center()
                                            .justify_center()
                                            .border_l_1()
                                            .border_color(theme::border_subtle())
                                            .cursor_pointer()
                                            .hover(|s| s.bg(theme::bg_hover()))
                                            .tooltip(primitives::tooltip_fn("Delete preset"))
                                            .on_click(cx.listener(move |app, _, _window, cx| {
                                                app.delete_property_preset(&del_name, cx);
                                            }))
                                            .child(theme::lucide(
                                                LucideIcon::X,
                                                10.0,
                                                theme::text_muted(),
                                            )),
                                    )
                            }))
                            .into_any_element()
                    });

                    let body = if filtered_defs.is_empty() {
                        div()
                            .py_6()
                            .flex()
                            .items_center()
                            .justify_center()
                            .font_family(mono.clone())
                            .text_size(px(theme::FONT_CAPTION))
                            .text_color(theme::text_muted())
                            .child("No matching properties")
                            .into_any_element()
                    } else {
                        render_scene_properties(app, &filtered_defs, &vals, cx).into_any_element()
                    };
                    (visible_count, body, presets_strip)
                }
            }
            WorkshopWallpaperType::Video => {
                let (speed, muted, volume) = app.inspected_video_params();
                (
                    3,
                    render_video_properties(app, speed, muted, volume, cx).into_any_element(),
                    None,
                )
            }
            _ => (
                0,
                div()
                    .py_6()
                    .flex()
                    .items_center()
                    .justify_center()
                    .text_size(px(theme::FONT_CAPTION))
                    .text_color(theme::text_muted())
                    .child(
                        "Windows Application (.exe) wallpapers are not natively supported on Linux.",
                    )
                    .into_any_element(),
                None,
            ),
        };

    // Enforce DISPLAY tab when wallpaper has 0 configurable properties
    let effective_tab = resolve_inspector_tab(app.inspector_tab, prop_count);

    // DISPLAY tab controls
    let current_fit = app.inspected_fit();
    let app_for_fit = cx.entity().clone();
    let fit_items = VideoFitMode::ALL
        .into_iter()
        .map(|mode| SegmentedItem {
            id: SharedString::from(format!("insp-fit-{mode}")),
            value: mode,
            label: SharedString::from(mode.display_name().to_uppercase()),
            icon: None,
        })
        .collect();
    let fit_control = div()
        .font_family(mono.clone())
        .child(primitives::segmented_control(
            fit_items,
            &current_fit,
            24.0,
            move |mode, _, cx| {
                app_for_fit.update(cx, |this, cx| {
                    this.set_inspected_fit(mode, cx);
                });
            },
        ));

    let quality_override = app.inspected_quality_override(&entry);
    let inherited_quality = app.inherited_quality_label();
    let has_live_overrides = app
        .entry_prefs(&entry)
        .is_some_and(|p| p.has_live_overrides());
    let app_for_wp_quality = cx.entity().clone();
    let wp_quality_items = [
        (None, "AUTO"),
        (Some(QualityPreset::Eco), "ECO"),
        (Some(QualityPreset::Balanced), "BAL"),
        (Some(QualityPreset::High), "HIGH"),
        (Some(QualityPreset::Ultra), "ULTRA"),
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
    let wp_quality_control = div()
        .font_family(mono.clone())
        .child(primitives::segmented_control(
            wp_quality_items,
            &quality_override,
            24.0,
            move |val, _, cx| {
                app_for_wp_quality.update(cx, |this, cx| {
                    this.set_inspected_quality(val, cx);
                });
            },
        ));
    let quality_status_hint = match quality_override {
        Some(q) => format!("OVERRIDE: {}", q.display_name().to_uppercase()),
        None => format!("AUTO ({})", inherited_quality.to_uppercase()),
    };

    let description_summary = compact_description(&entry.description, 180);

    // Full-width rectangular CTA button (inverted white when unapplied; dark with cobalt dot when applied)
    let cta_el: AnyElement = if !is_playable {
        div()
            .id("insp-apply-cta")
            .w_full()
            .h(px(34.0))
            .rounded(px(theme::RADIUS_SM))
            .bg(theme::bg_elevated())
            .border_1()
            .border_color(theme::border_subtle())
            .flex()
            .items_center()
            .justify_center()
            .gap_1p5()
            .opacity(0.45)
            .cursor_not_allowed()
            .font_family(mono.clone())
            .text_size(px(theme::FONT_CAPTION))
            .font_semibold()
            .text_color(theme::text_muted())
            .child(theme::lucide(
                LucideIcon::Ban,
                theme::ICON_XS,
                theme::text_muted(),
            ))
            .child(apply_label)
            .into_any_element()
    } else if is_applied && !is_previewing {
        div()
            .id("insp-apply-cta")
            .w_full()
            .h(px(34.0))
            .rounded(px(theme::RADIUS_SM))
            .bg(theme::bg_elevated())
            .border_1()
            .border_color(theme::border_medium())
            .h_flex()
            .items_center()
            .justify_center()
            .gap_2()
            .cursor_pointer()
            .hover(|s| s.bg(theme::bg_hover()).border_color(theme::border_strong()))
            .on_click(cx.listener(move |this, _, window, cx| {
                this.apply_catalog_item(&entry_for_apply, false, window, cx);
            }))
            .child(
                div()
                    .w(px(6.0))
                    .h(px(6.0))
                    .rounded_full()
                    .bg(theme::accent_cobalt()),
            )
            .child(
                div()
                    .font_family(mono.clone())
                    .text_size(px(theme::FONT_CAPTION))
                    .font_semibold()
                    .text_color(theme::text_primary())
                    .child("APPLIED"),
            )
            .into_any_element()
    } else {
        div()
            .id("insp-apply-cta")
            .w_full()
            .h(px(34.0))
            .rounded(px(theme::RADIUS_SM))
            .bg(theme::cta_primary_bg())
            .h_flex()
            .items_center()
            .justify_center()
            .cursor_pointer()
            .hover(|s| s.bg(theme::cta_primary_hover()))
            .active(|s| s.bg(theme::bg_active()).text_color(theme::text_primary()))
            .on_click(cx.listener(move |this, _, window, cx| {
                this.apply_catalog_item(&entry_for_apply, false, window, cx);
            }))
            .child(
                div()
                    .font_family(mono.clone())
                    .text_size(px(theme::FONT_CAPTION))
                    .font_semibold()
                    .text_color(theme::cta_primary_text())
                    .child(apply_label),
            )
            .into_any_element()
    };

    // 2-Tab Switcher: DISPLAY | PROPERTIES · N
    let props_tab_label = if prop_count > 0 {
        format!("PROPERTIES · {prop_count}")
    } else {
        "PROPERTIES".to_string()
    };
    let is_display_tab = effective_tab == InspectorTab::Display;
    let is_props_tab = effective_tab == InspectorTab::Properties;
    let props_disabled = prop_count == 0;

    let tab_bar = div()
        .h_flex()
        .w_full()
        .flex_shrink_0()
        .border_t_1()
        .border_b_1()
        .border_color(theme::border_subtle())
        .child(
            div()
                .id("insp-tab-display")
                .relative()
                .flex_1()
                .h(px(34.0))
                .flex()
                .items_center()
                .justify_center()
                .cursor_pointer()
                .font_family(mono.clone())
                .text_size(px(theme::FONT_CAPTION))
                .when(is_display_tab, |d| {
                    d.font_semibold().text_color(theme::text_primary()).child(
                        div()
                            .absolute()
                            .bottom_0()
                            .left_0()
                            .right_0()
                            .h(px(2.0))
                            .bg(theme::accent_cobalt()),
                    )
                })
                .when(!is_display_tab, |d| {
                    d.text_color(theme::text_muted())
                        .hover(|s| s.text_color(theme::text_secondary()))
                })
                .on_click(cx.listener(|this, _, _, cx| {
                    this.inspector_tab = InspectorTab::Display;
                    cx.notify();
                }))
                .child("DISPLAY"),
        )
        .child(
            div()
                .id("insp-tab-properties")
                .relative()
                .flex_1()
                .h(px(34.0))
                .flex()
                .items_center()
                .justify_center()
                .font_family(mono.clone())
                .text_size(px(theme::FONT_CAPTION))
                .when(props_disabled, |d| {
                    d.opacity(0.38)
                        .cursor_not_allowed()
                        .text_color(theme::text_muted())
                })
                .when(!props_disabled && is_props_tab, |d| {
                    d.cursor_pointer()
                        .font_semibold()
                        .text_color(theme::text_primary())
                        .child(
                            div()
                                .absolute()
                                .bottom_0()
                                .left_0()
                                .right_0()
                                .h(px(2.0))
                                .bg(theme::accent_cobalt()),
                        )
                })
                .when(!props_disabled && !is_props_tab, |d| {
                    d.cursor_pointer()
                        .text_color(theme::text_muted())
                        .hover(|s| s.text_color(theme::text_secondary()))
                })
                .when(!props_disabled, |d| {
                    d.on_click(cx.listener(|this, _, _, cx| {
                        this.inspector_tab = InspectorTab::Properties;
                        cx.notify();
                    }))
                })
                .child(props_tab_label),
        );

    // Tab body content
    let tab_body: AnyElement = match effective_tab {
        InspectorTab::Display => {
            let mut body = div().v_flex().w_full().min_w_0().p_3p5().gap_3p5();

            if is_playable {
                // Fit control
                body = body.child(
                    div()
                        .v_flex()
                        .gap_1p5()
                        .child(
                            div()
                                .font_family(mono.clone())
                                .text_size(px(10.5))
                                .font_semibold()
                                .text_color(theme::text_muted())
                                .child("FIT MODE"),
                        )
                        .child(fit_control),
                );

                // Quality override selector
                body = body.child(
                    div()
                        .v_flex()
                        .gap_1p5()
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
                                                .font_family(mono.clone())
                                                .text_size(px(10.5))
                                                .font_semibold()
                                                .text_color(theme::text_muted())
                                                .child("QUALITY"),
                                        )
                                        .child(
                                            div()
                                                .font_family(mono.clone())
                                                .text_size(px(10.0))
                                                .text_color(if quality_override.is_some() {
                                                    theme::accent_gold()
                                                } else {
                                                    theme::text_muted()
                                                })
                                                .child(quality_status_hint),
                                        ),
                                )
                                .when(has_live_overrides, |row| {
                                    row.child(
                                        VitrailButton::new("insp-reset-all-prefs", "RESET ALL")
                                            .variant(ButtonVariant::Ghost)
                                            .size(ButtonSize::Sm)
                                            .mono()
                                            .tooltip(
                                                "Reset fit, audio, quality, and properties (keeps saved presets)",
                                            )
                                            .on_click(cx.listener(|this, _, window, cx| {
                                                this.reset_inspected_all_prefs(window, cx);
                                            })),
                                    )
                                }),
                        )
                        .child(wp_quality_control),
                );

                // Scene / Web master audio row
                if is_scene_or_web {
                    let (scene_muted, scene_vol) = app.inspected_scene_audio();
                    body = body.child(
                        div()
                            .v_flex()
                            .gap_1()
                            .child(
                                div()
                                    .h_flex()
                                    .items_center()
                                    .justify_between()
                                    .child(
                                        div()
                                            .font_family(mono.clone())
                                            .text_size(px(10.5))
                                            .font_semibold()
                                            .text_color(theme::text_muted())
                                            .child("AUDIO"),
                                    )
                                    .child(
                                        div()
                                            .font_family(mono.clone())
                                            .text_size(px(theme::FONT_CAPTION))
                                            .text_color(theme::text_primary())
                                            .child(if scene_muted {
                                                "MUTED".to_string()
                                            } else {
                                                format!("{}%", (scene_vol * 100.0).round() as u32)
                                            }),
                                    ),
                            )
                            .child(
                                div()
                                    .h_flex()
                                    .items_center()
                                    .gap_2()
                                    .child(
                                        IconButton::new(
                                            "insp-scene-mute",
                                            if scene_muted {
                                                LucideIcon::VolumeX
                                            } else {
                                                LucideIcon::Volume2
                                            },
                                            if scene_muted {
                                                "Unmute wallpaper audio"
                                            } else {
                                                "Mute wallpaper audio"
                                            },
                                        )
                                        .size(26.0, theme::ICON_XS)
                                        .active(scene_muted)
                                        .on_click(
                                            cx.listener(move |this, _, _, cx| {
                                                this.set_inspected_scene_muted(!scene_muted, cx);
                                            }),
                                        ),
                                    )
                                    .child(
                                        div()
                                            .flex_1()
                                            .min_w_0()
                                            .when(scene_muted, |s| s.opacity(0.45))
                                            .child(VitrailSlider::new(&app.volume_slider)),
                                    ),
                            ),
                    );
                }
            }

            // Description
            if !description_summary.is_empty() {
                body = body.child(
                    div()
                        .v_flex()
                        .gap_1()
                        .pt_2()
                        .border_t_1()
                        .border_color(theme::border_subtle())
                        .child(
                            div()
                                .font_family(mono.clone())
                                .text_size(px(10.5))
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
                                .line_clamp(4)
                                .child(description_summary),
                        ),
                );
            }

            // Clickable rectangular tags
            if !entry.tags.is_empty() {
                let tags_row = entry.tags.iter().take(8).fold(
                    div().h_flex().items_center().gap_1().flex_wrap(),
                    |row, tag| {
                        let tag_c = tag.clone();
                        let is_active_tag = app
                            .library_selected_tags
                            .iter()
                            .any(|t| t.eq_ignore_ascii_case(&tag_c));
                        row.child(
                            div()
                                .id(SharedString::from(format!("insp-tag-{tag}")))
                                .px_1p5()
                                .py_0p5()
                                .rounded(px(theme::RADIUS_XS))
                                .font_family(mono.clone())
                                .text_size(px(10.0))
                                .cursor_pointer()
                                .when(is_active_tag, |c| {
                                    c.bg(theme::tint_bg(theme::accent_cobalt()))
                                        .border_1()
                                        .border_color(theme::tint_border(theme::accent_cobalt()))
                                        .text_color(theme::text_primary())
                                })
                                .when(!is_active_tag, |c| {
                                    c.bg(theme::bg_elevated())
                                        .border_1()
                                        .border_color(theme::border_subtle())
                                        .text_color(theme::text_muted())
                                        .hover(|s| {
                                            s.bg(theme::bg_hover())
                                                .text_color(theme::text_primary())
                                        })
                                })
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    if let Some(pos) =
                                        this.library_selected_tags.iter().position(|t| t == &tag_c)
                                    {
                                        this.library_selected_tags.remove(pos);
                                    } else {
                                        this.library_selected_tags.push(tag_c.clone());
                                    }
                                    this.reload_catalog_view(cx);
                                    cx.notify();
                                }))
                                .child(tag.clone()),
                        )
                    },
                );
                body = body.child(
                    div()
                        .v_flex()
                        .gap_1p5()
                        .pt_2()
                        .border_t_1()
                        .border_color(theme::border_subtle())
                        .child(
                            div()
                                .font_family(mono.clone())
                                .text_size(px(10.5))
                                .font_semibold()
                                .text_color(theme::text_muted())
                                .child("TAGS"),
                        )
                        .child(tags_row),
                );
            }

            body.into_any_element()
        }
        InspectorTab::Properties => {
            // Single-line horizontal toolbar: Filter properties... | + PRESET | RESET
            let toolbar = div()
                .h_flex()
                .w_full()
                .items_center()
                .gap_1p5()
                .pb_3()
                .when(is_scene_or_web, |row| {
                    row.child(
                        div()
                            .h_flex()
                            .flex_1()
                            .min_w_0()
                            .items_center()
                            .gap_1p5()
                            .h(px(26.0))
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
                                    Input::new(&app.property_filter_input)
                                        .small()
                                        .appearance(false),
                                ),
                            ),
                    )
                    .child(
                        div()
                            .id("insp-save-preset")
                            .h(px(26.0))
                            .px_1p5()
                            .rounded(px(theme::RADIUS_SM))
                            .flex()
                            .items_center()
                            .flex_shrink_0()
                            .font_family(mono.clone())
                            .text_size(px(10.5))
                            .text_color(theme::text_secondary())
                            .cursor_pointer()
                            .tooltip(primitives::tooltip_fn(
                                "Save current property values as preset",
                            ))
                            .hover(|s| s.bg(theme::bg_hover()).text_color(theme::text_primary()))
                            .on_click(cx.listener(|app, _, _window, cx| {
                                app.save_current_property_preset(cx);
                            }))
                            .child("+ PRESET"),
                    )
                })
                .when(!is_scene_or_web, |row| row.child(div().flex_1()))
                .child(
                    div()
                        .id("insp-reset-props")
                        .h(px(26.0))
                        .px_1p5()
                        .rounded(px(theme::RADIUS_SM))
                        .flex()
                        .items_center()
                        .flex_shrink_0()
                        .font_family(mono.clone())
                        .text_size(px(10.5))
                        .text_color(theme::text_secondary())
                        .cursor_pointer()
                        .tooltip(primitives::tooltip_fn(
                            "Reset properties to defaults (keeps fit, audio, quality, and presets)",
                        ))
                        .hover(|s| s.bg(theme::bg_hover()).text_color(theme::text_primary()))
                        .on_click(cx.listener(|this, _, window, cx| {
                            this.reset_inspected_properties(window, cx);
                        }))
                        .child("RESET"),
                );

            div()
                .v_flex()
                .w_full()
                .min_w_0()
                .p_3p5()
                .child(toolbar)
                .when_some(presets_el, |d, p| d.child(p))
                .child(props_list_el)
                .into_any_element()
        }
    };

    div()
        .v_flex()
        .h_full()
        .w(px(theme::INSPECTOR_WIDTH))
        .flex_shrink_0()
        .bg(theme::bg_inspector())
        .border_l_1()
        .border_color(theme::border_subtle())
        .overflow_hidden()
        // 1px specular refraction hairline (Cobalt #2563EB -> Amber #D97706)
        .child(
            div()
                .w_full()
                .h(px(1.0))
                .flex_shrink_0()
                .bg(theme::specular_top_line()),
        )
        // Fixed compact Inspector header
        .child(
            div()
                .v_flex()
                .w_full()
                .min_w_0()
                .flex_shrink_0()
                .p_3p5()
                .gap_2p5()
                // 16:9 Hero preview with discreet top-right icon actions
                .child(
                    div()
                        .relative()
                        .w_full()
                        .h(px(164.0))
                        .rounded(px(theme::RADIUS_MD))
                        .overflow_hidden()
                        .bg(theme::bg_elevated())
                        .border_1()
                        .border_color(theme::border_subtle())
                        .child(hero_preview)
                        .when(is_previewing, |d| {
                            d.child(
                                div()
                                    .absolute()
                                    .top(px(6.0))
                                    .left(px(6.0))
                                    .h_flex()
                                    .items_center()
                                    .gap_1()
                                    .px_1p5()
                                    .py_0p5()
                                    .rounded(px(theme::RADIUS_XS))
                                    .bg(theme::pill_frosted_bg())
                                    .border_1()
                                    .border_color(theme::tint_border(theme::status_warn()))
                                    .child(
                                        div()
                                            .w(px(5.0))
                                            .h(px(5.0))
                                            .rounded_full()
                                            .bg(theme::status_warn()),
                                    )
                                    .child(
                                        div()
                                            .font_family(mono.clone())
                                            .text_size(px(9.5))
                                            .font_semibold()
                                            .text_color(theme::text_primary())
                                            .child("PREVIEW"),
                                    ),
                            )
                        })
                        .child(
                            div()
                                .absolute()
                                .top(px(6.0))
                                .right(px(6.0))
                                .h_flex()
                                .items_center()
                                .gap_1()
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
                                    .size(24.0, theme::ICON_XS)
                                    .frosted()
                                    .on_click(cx.listener(move |this, _, _, cx| {
                                        this.toggle_favorite(fav_id.clone(), cx);
                                    }));
                                    if is_fav {
                                        btn.accent(theme::favorite_heart())
                                    } else {
                                        btn
                                    }
                                })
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
                                                "Instant live preview (Space)"
                                            },
                                        )
                                        .size(24.0, theme::ICON_XS)
                                        .frosted()
                                        .active(is_previewing)
                                        .on_click(
                                            cx.listener(move |this, _, window, cx| {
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
                                            }),
                                        ),
                                    )
                                })
                                .child(
                                    IconButton::new(
                                        "insp-open-dir",
                                        LucideIcon::FolderOpen,
                                        "Open wallpaper folder",
                                    )
                                    .size(24.0, theme::ICON_XS)
                                    .frosted()
                                    .on_click(
                                        move |_, _, _| {
                                            let _ = std::process::Command::new("xdg-open")
                                                .arg(&root_dir_for_open)
                                                .spawn();
                                        },
                                    ),
                                )
                                .when_some(workshop_id_for_copy, |row, wid| {
                                    row.child(
                                        IconButton::new(
                                            "insp-copy-wid",
                                            LucideIcon::Copy,
                                            format!("Copy Workshop ID ({wid})"),
                                        )
                                        .size(24.0, theme::ICON_XS)
                                        .frosted()
                                        .on_click(
                                            move |_, _, cx| {
                                                cx.write_to_clipboard(ClipboardItem::new_string(
                                                    wid.clone(),
                                                ));
                                            },
                                        ),
                                    )
                                })
                                .child(
                                    IconButton::new(
                                        "insp-close-btn",
                                        LucideIcon::X,
                                        "Close Inspector (I)",
                                    )
                                    .size(24.0, theme::ICON_XS)
                                    .frosted()
                                    .on_click(cx.listener(
                                        |this, _, _, cx| {
                                            this.inspector_open = false;
                                            cx.notify();
                                        },
                                    )),
                                ),
                        ),
                )
                // Clean truncated title + monospace metadata (zero icon collision)
                .child(
                    div()
                        .v_flex()
                        .w_full()
                        .min_w_0()
                        .gap_0p5()
                        .child(
                            div()
                                .w_full()
                                .min_w_0()
                                .text_size(px(theme::FONT_TITLE_SM))
                                .font_semibold()
                                .text_color(theme::text_primary())
                                .truncate()
                                .child(entry.title.clone()),
                        )
                        .child(
                            div()
                                .font_family(mono.clone())
                                .text_size(px(theme::FONT_CAPTION))
                                .text_color(theme::text_muted())
                                .truncate()
                                .child(subtitle),
                        ),
                )
                .when(is_previewing, |d| {
                    d.child(primitives::notice_banner(
                        NoticeTone::Preview,
                        "Live preview active",
                        vec![
                            VitrailButton::new("insp-banner-apply", "Apply")
                                .variant(ButtonVariant::Primary)
                                .size(ButtonSize::Sm)
                                .on_click(cx.listener(move |this, _, window, cx| {
                                    this.apply_catalog_item(
                                        &entry_for_banner_apply,
                                        false,
                                        window,
                                        cx,
                                    );
                                }))
                                .into_any_element(),
                            VitrailButton::new("insp-banner-revert", "Revert")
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
                // Full-width rectangular CTA
                .child(cta_el),
        )
        // 2-Tab Switcher: DISPLAY | PROPERTIES · N
        .child(tab_bar)
        // Independently scrollable tab content
        .child(
            div()
                .relative()
                .flex_1()
                .min_h_0()
                .w_full()
                .overflow_hidden()
                .child(
                    div()
                        .id("inspector-scroll")
                        .size_full()
                        .overflow_y_scroll()
                        .track_scroll(&app.inspector_scroll)
                        .child(tab_body),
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
    let mono = theme::mono_font(cx);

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
            .child(theme::lucide(LucideIcon::Image, 22.0, theme::text_muted()))
            .into_any_element()
    };

    let subtitle = format!(
        "{} · {} · {} SUBS",
        primitives::media_label_upper(item.inferred_type),
        format_size(item.file_size_bytes),
        item.subscriptions
    );

    let tags_row = item.tags.iter().take(10).fold(
        div().h_flex().items_center().gap_1().flex_wrap(),
        |row, tag| {
            row.child(
                div()
                    .px_1p5()
                    .py_0p5()
                    .rounded(px(theme::RADIUS_XS))
                    .bg(theme::bg_elevated())
                    .border_1()
                    .border_color(theme::border_subtle())
                    .font_family(mono.clone())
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
        .v_flex()
        .h_full()
        .w(px(theme::INSPECTOR_WIDTH))
        .flex_shrink_0()
        .bg(theme::bg_inspector())
        .border_l_1()
        .border_color(theme::border_subtle())
        .overflow_hidden()
        .child(
            div()
                .w_full()
                .h(px(1.0))
                .flex_shrink_0()
                .bg(theme::specular_top_line()),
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
                        .id("workshop-inspector-scroll")
                        .size_full()
                        .overflow_y_scroll()
                        .track_scroll(&app.inspector_scroll)
                        .child(
                            div()
                                .v_flex()
                                .w_full()
                                .min_w_0()
                                .p_3p5()
                                .gap_3()
                                .child(
                                    div()
                                        .relative()
                                        .w_full()
                                        .h(px(164.0))
                                        .rounded(px(theme::RADIUS_MD))
                                        .overflow_hidden()
                                        .bg(theme::bg_elevated())
                                        .border_1()
                                        .border_color(theme::border_subtle())
                                        .child(hero)
                                        .child(
                                            div()
                                                .absolute()
                                                .top(px(6.0))
                                                .right(px(6.0))
                                                .h_flex()
                                                .items_center()
                                                .gap_1()
                                                .child(
                                                    IconButton::new(
                                                        "ws-insp-copy",
                                                        LucideIcon::Copy,
                                                        format!("Copy Workshop ID ({wid_copy})"),
                                                    )
                                                    .size(24.0, theme::ICON_XS)
                                                    .frosted()
                                                    .on_click(move |_, _, cx| {
                                                        cx.write_to_clipboard(
                                                            ClipboardItem::new_string(
                                                                wid_copy.clone(),
                                                            ),
                                                        );
                                                    }),
                                                )
                                                .child(
                                                    IconButton::new(
                                                        "ws-insp-close",
                                                        LucideIcon::X,
                                                        "Close details",
                                                    )
                                                    .size(24.0, theme::ICON_XS)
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
                                        .w_full()
                                        .min_w_0()
                                        .gap_0p5()
                                        .child(
                                            div()
                                                .w_full()
                                                .min_w_0()
                                                .text_size(px(theme::FONT_TITLE_SM))
                                                .font_semibold()
                                                .text_color(theme::text_primary())
                                                .truncate()
                                                .child(item.title.clone()),
                                        )
                                        .child(
                                            div()
                                                .font_family(mono.clone())
                                                .text_size(px(theme::FONT_CAPTION))
                                                .text_color(theme::text_muted())
                                                .truncate()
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
                                                .font_family(mono.clone())
                                                .text_size(px(theme::FONT_CAPTION))
                                                .text_color(theme::text_secondary())
                                                .child(prog.status)
                                                .child(format!("{pct}%")),
                                        )
                                        .child(
                                            div()
                                                .w_full()
                                                .h(px(3.0))
                                                .rounded(px(theme::RADIUS_MICRO))
                                                .bg(theme::border_medium())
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
                                    VitrailButton::new("ws-insp-apply", "APPLY INSTALLED")
                                        .variant(ButtonVariant::Primary)
                                        .size(ButtonSize::Lg)
                                        .mono()
                                        .full_width(true)
                                        .on_click(cx.listener(move |this, _, window, cx| {
                                            this.apply_catalog_item(&entry, false, window, cx);
                                        }))
                                        .into_any_element()
                                } else {
                                    div()
                                        .h_flex()
                                        .items_center()
                                        .gap_1p5()
                                        .child(
                                            div().flex_1().min_w_0().child(
                                                VitrailButton::new(
                                                    "ws-insp-get-apply",
                                                    "GET & APPLY",
                                                )
                                                .variant(ButtonVariant::Primary)
                                                .size(ButtonSize::Lg)
                                                .mono()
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
                                            .pt_2()
                                            .border_t_1()
                                            .border_color(theme::border_subtle())
                                            .child(
                                                div()
                                                    .font_family(mono.clone())
                                                    .text_size(px(10.5))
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
                                            .pt_2()
                                            .border_t_1()
                                            .border_color(theme::border_subtle())
                                            .child(
                                                div()
                                                    .font_family(mono)
                                                    .text_size(px(10.5))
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
    use super::{InspectorTab, compact_description, resolve_inspector_tab};

    #[test]
    fn strip_bbcode_cleans_steam_markup_and_img_blocks() {
        let raw = "[h1]Hello[/h1] [b]World[/b] [img]https://example.com/a.gif[/img] [url=https://x]Link[/url]";
        let cleaned = compact_description(raw, 120);
        assert_eq!(cleaned, "Hello World Link");
    }

    #[test]
    fn strip_bbcode_handles_nested_lists_and_braille_dividers() {
        let raw = "⣿⣿⣿ ──── [list][*]First item[*]Second item[/list]";
        let cleaned = compact_description(raw, 120);
        assert_eq!(cleaned, "First item Second item");
    }

    #[test]
    fn inspector_tab_falls_back_to_display_when_no_properties() {
        assert_eq!(
            resolve_inspector_tab(InspectorTab::Properties, 0),
            InspectorTab::Display
        );
        assert_eq!(
            resolve_inspector_tab(InspectorTab::Properties, 18),
            InspectorTab::Properties
        );
        assert_eq!(
            resolve_inspector_tab(InspectorTab::Display, 18),
            InspectorTab::Display
        );
    }
}
