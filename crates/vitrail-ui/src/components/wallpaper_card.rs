use crate::app::VitrailApp;
use crate::components::primitives::{self, IconButton};
use crate::image_caches::{BoundedLruImageCache, SingleHoverGifCache};
use crate::theme;
use gpui_kit::assets::IconName as LucideIcon;
use gpui_kit::component::StyledExt as _;
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use std::path::PathBuf;
use vitrail_catalog::CatalogEntry;
use vitrail_steam::WorkshopWallpaperType;

/// Returns true if a wallpaper is marked Mature or Questionable (or tagged NSFW/Mature).
pub fn is_mature_entry(entry: &CatalogEntry) -> bool {
    if let Some(rating) = &entry.content_rating {
        let r = rating.trim().to_ascii_lowercase();
        if r == "mature" || r == "questionable" || r == "nsfw" {
            return true;
        }
    }
    entry.tags.iter().any(|t| {
        let tl = t.trim().to_ascii_lowercase();
        tl == "mature" || tl == "nsfw" || tl == "questionable"
    })
}

pub fn format_size(bytes: u64) -> String {
    let mb = bytes as f64 / (1024.0 * 1024.0);
    if mb >= 1024.0 {
        format!("{:.1} GB", mb / 1024.0)
    } else if mb >= 10.0 {
        format!("{:.0} MB", mb)
    } else if mb >= 0.1 {
        format!("{:.1} MB", mb)
    } else {
        let kb = (bytes as f64 / 1024.0).max(1.0);
        format!("{:.0} KB", kb)
    }
}

#[allow(dead_code)]
pub fn wallpaper_type_label(t: WorkshopWallpaperType) -> &'static str {
    match t {
        WorkshopWallpaperType::Scene => "Scene",
        WorkshopWallpaperType::Video => "Video",
        WorkshopWallpaperType::Web => "Web",
        WorkshopWallpaperType::Application => "App",
        WorkshopWallpaperType::Unknown => "Other",
    }
}

pub struct CardRenderProps {
    pub card_height: f32,
    pub is_selected: bool,
    pub is_active_on_target: bool,
    pub is_previewing: bool,
    pub is_hovered: bool,
    #[allow(dead_code)]
    pub show_type_badge_always: bool,
    pub blur_nsfw: bool,
    pub hover_gif: Option<PathBuf>,
    pub thumb_cache: Entity<BoundedLruImageCache>,
    pub hover_gif_cache: Entity<SingleHoverGifCache>,
}

/// Renders a Swiss Brutalist *Contact Sheet* wallpaper card (`1px #222228`, `5px` radius):
/// - Top: 100% unobstructed 16:9 thumbnail (no media pills or text over artwork; subtle hover-only actions)
/// - Bottom: opaque `#111114` 2-line footer (title + monospace `SCENE · 2.4 MB` left / `ACTIVE` cobalt right)
/// - Crisp `1px` cobalt border when active/previewing, `#F4F4F5` border when inspected
pub fn render_wallpaper_card(
    entry: &CatalogEntry,
    props: CardRenderProps,
    app_entity: Entity<VitrailApp>,
    cx: &App,
) -> impl IntoElement + use<> {
    let mono = theme::mono_font(cx);
    let is_mature = is_mature_entry(entry);
    let veil_mature = props.blur_nsfw && is_mature;
    let is_playable = matches!(
        entry.wallpaper_type,
        WorkshopWallpaperType::Scene | WorkshopWallpaperType::Video | WorkshopWallpaperType::Web
    );
    let show_fav_btn = entry.is_favorite || props.is_hovered;
    let show_hover_preview = is_playable && (props.is_hovered || props.is_previewing);

    let thumb_h = (props.card_height - theme::CARD_FOOTER_HEIGHT).max(80.0);

    let base_artwork: AnyElement = if veil_mature {
        div()
            .size_full()
            .bg(theme::nsfw_veil_bg())
            .flex()
            .flex_col()
            .items_center()
            .justify_center()
            .gap_1p5()
            .child(theme::lucide(LucideIcon::EyeOff, 18.0, theme::text_muted()))
            .child(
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
                    .child("MATURE"),
            )
            .into_any_element()
    } else if let Some(static_path) = &entry.thumb_static_path {
        img(static_path.clone())
            .image_cache(&props.thumb_cache)
            .id(SharedString::from(format!("thumb-{}", entry.id)))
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

    // Layer the animated hover GIF on top of the already-decoded static thumbnail so
    // async multi-frame GIF decoding never flashes an empty dark frame underneath.
    let hover_gif_overlay = (!veil_mature).then_some(props.hover_gif).flatten();

    let meta_left = format!(
        "{} · {}",
        primitives::media_label_upper(entry.wallpaper_type),
        format_size(entry.file_size_bytes)
    );

    let hover_id = entry.id.clone();
    let hover_anim = entry.has_animated_preview && !veil_mature;
    let app_for_hover = app_entity.clone();

    let click_entry = entry.clone();
    let app_for_click = app_entity.clone();

    let fav_id = entry.id.clone();
    let app_for_fav = app_entity.clone();
    let preview_entry = entry.clone();
    let app_for_preview = app_entity;
    let is_previewing_flag = props.is_previewing;

    let border_col = if props.is_previewing || props.is_active_on_target {
        theme::accent_cobalt()
    } else if props.is_selected {
        theme::selection_ring()
    } else if props.is_hovered {
        theme::border_strong()
    } else {
        theme::border_subtle()
    };

    div()
        .id(SharedString::from(format!("wcard-{}", entry.id)))
        .v_flex()
        .flex_1()
        .min_w_0()
        .h(px(props.card_height))
        .rounded(px(theme::RADIUS_CARD))
        .overflow_hidden()
        .bg(theme::bg_card_footer())
        .border_1()
        .border_color(border_col)
        .cursor_pointer()
        .on_hover(move |hovered, window, cx| {
            app_for_hover.update(cx, |this, cx| {
                this.on_card_hover(hover_id.clone(), hover_anim, *hovered, window, cx);
            });
        })
        .on_click(move |ev: &ClickEvent, window, cx| {
            let clicks = ev.click_count();
            app_for_click.update(cx, |this, cx| {
                this.select_catalog_entry(click_entry.id.clone(), window, cx);
                if clicks >= 2 {
                    this.apply_catalog_item(&click_entry, false, window, cx);
                }
            });
        })
        // Zone 1: 100% unobstructed 16:9 thumbnail (static base + seamless animated GIF overlay)
        .child(
            div()
                .relative()
                .w_full()
                .h(px(thumb_h))
                .overflow_hidden()
                .bg(theme::bg_elevated())
                .child(base_artwork)
                .when_some(hover_gif_overlay, |d, gif_path| {
                    d.child(
                        div().absolute().inset_0().size_full().child(
                            img(gif_path)
                                .image_cache(&props.hover_gif_cache)
                                .id(SharedString::from(format!("gif-{}", entry.id)))
                                .size_full()
                                .object_fit(ObjectFit::Cover),
                        ),
                    )
                })
                // Discreet hover-only actions (or subtle favorite corner when pinned)
                .when(show_fav_btn || show_hover_preview, |d| {
                    let is_fav = entry.is_favorite;
                    d.child(
                        div()
                            .absolute()
                            .top(px(6.0))
                            .right(px(6.0))
                            .h_flex()
                            .items_center()
                            .gap_1()
                            .when(show_hover_preview, |row| {
                                row.child(
                                    div()
                                        .on_mouse_down(MouseButton::Left, |_, _, cx| {
                                            cx.stop_propagation();
                                        })
                                        .child(
                                            IconButton::new(
                                                SharedString::from(format!(
                                                    "wcard-prev-{}",
                                                    entry.id
                                                )),
                                                if is_previewing_flag {
                                                    LucideIcon::EyeOff
                                                } else {
                                                    LucideIcon::Eye
                                                },
                                                if is_previewing_flag {
                                                    "Stop live preview (Space)"
                                                } else {
                                                    "Quick live preview (Space)"
                                                },
                                            )
                                            .size(24.0, theme::ICON_XS)
                                            .frosted()
                                            .active(is_previewing_flag)
                                            .on_click(
                                                move |_, window, cx| {
                                                    cx.stop_propagation();
                                                    app_for_preview.update(cx, |this, cx| {
                                                        if is_previewing_flag {
                                                            this.revert_live_preview(window, cx);
                                                        } else {
                                                            this.apply_catalog_item(
                                                                &preview_entry,
                                                                true,
                                                                window,
                                                                cx,
                                                            );
                                                        }
                                                    });
                                                },
                                            ),
                                        ),
                                )
                            })
                            .when(show_fav_btn, |row| {
                                row.child(
                                    div()
                                        .on_mouse_down(MouseButton::Left, |_, _, cx| {
                                            cx.stop_propagation();
                                        })
                                        .child({
                                            let btn = IconButton::new(
                                                SharedString::from(format!(
                                                    "wcard-fav-{}",
                                                    entry.id
                                                )),
                                                LucideIcon::Heart,
                                                if is_fav {
                                                    "Remove from favorites (F)"
                                                } else {
                                                    "Add to favorites (F)"
                                                },
                                            )
                                            .size(24.0, theme::ICON_XS)
                                            .frosted()
                                            .on_click(move |_, _, cx| {
                                                cx.stop_propagation();
                                                app_for_fav.update(cx, |this, cx| {
                                                    this.toggle_favorite(fav_id.clone(), cx);
                                                });
                                            });
                                            if is_fav {
                                                btn.accent(theme::favorite_heart())
                                            } else {
                                                btn
                                            }
                                        }),
                                )
                            }),
                    )
                }),
        )
        // Zone 2: Opaque `#111114` contact-sheet metadata footer
        .child(
            div()
                .v_flex()
                .w_full()
                .h(px(theme::CARD_FOOTER_HEIGHT))
                .justify_center()
                .px_2p5()
                .gap_0p5()
                .bg(theme::bg_card_footer())
                .border_t_1()
                .border_color(theme::border_subtle())
                .child(
                    div()
                        .text_size(px(theme::FONT_BODY_SM))
                        .font_medium()
                        .text_color(theme::text_primary())
                        .truncate()
                        .child(entry.title.clone()),
                )
                .child(
                    div()
                        .h_flex()
                        .items_center()
                        .justify_between()
                        .gap_2()
                        .child(
                            div()
                                .font_family(mono.clone())
                                .text_size(px(10.5))
                                .text_color(theme::text_muted())
                                .truncate()
                                .child(meta_left),
                        )
                        .when(props.is_previewing, |d| {
                            d.child(
                                div()
                                    .font_family(mono.clone())
                                    .text_size(px(10.5))
                                    .font_semibold()
                                    .text_color(theme::status_warn())
                                    .flex_shrink_0()
                                    .child("PREVIEW"),
                            )
                        })
                        .when(props.is_active_on_target && !props.is_previewing, |d| {
                            d.child(
                                div()
                                    .font_family(mono)
                                    .text_size(px(10.5))
                                    .font_semibold()
                                    .text_color(theme::accent_cobalt())
                                    .flex_shrink_0()
                                    .child("ACTIVE"),
                            )
                        }),
                ),
        )
}
