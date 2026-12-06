use crate::app::VitrailApp;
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
    pub is_hovered: bool,
    pub show_type_badge_always: bool,
    pub blur_nsfw: bool,
    pub hover_gif: Option<PathBuf>,
    pub thumb_cache: Entity<BoundedLruImageCache>,
    pub hover_gif_cache: Entity<SingleHoverGifCache>,
}

/// Renders a clean, border-light 16:9 full-bleed wallpaper card:
/// - No solid black footer and no duplicated Apply/Preview buttons
/// - Smooth bottom dark vignette with 1-line truncated title & discreet size/GIF metadata
/// - Frosted-dark type pill in top-right (visible on hover, selection, or when filter is `All`)
/// - Favorite heart button in top-left (visible on hover or when favorited)
/// - Crisp 1.5px white `selection_ring` when selected, emerald dot when active on selected monitor
/// - Single click selects (updates Inspector), double click applies immediately
pub fn render_wallpaper_card(
    entry: &CatalogEntry,
    props: CardRenderProps,
    app_entity: Entity<VitrailApp>,
) -> impl IntoElement + use<> {
    let is_mature = is_mature_entry(entry);
    let veil_mature = props.blur_nsfw && is_mature;
    let show_type_pill = props.show_type_badge_always || props.is_hovered || props.is_selected;
    let show_fav_btn = entry.is_favorite || props.is_hovered || props.is_selected;

    let artwork: AnyElement = if veil_mature {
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
                    .px_2()
                    .py_0p5()
                    .rounded_full()
                    .bg(theme::bg_elevated())
                    .border_1()
                    .border_color(theme::border_subtle())
                    .text_size(px(10.0))
                    .font_medium()
                    .text_color(theme::text_secondary())
                    .child("Mature"),
            )
            .into_any_element()
    } else if let Some(gif_path) = props.hover_gif {
        img(gif_path)
            .image_cache(&props.hover_gif_cache)
            .id(SharedString::from(format!("gif-{}", entry.id)))
            .size_full()
            .object_fit(ObjectFit::Cover)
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

    let meta_text = if entry.has_animated_preview {
        format!("{} · GIF", format_size(entry.file_size_bytes))
    } else {
        format_size(entry.file_size_bytes)
    };

    let hover_id = entry.id.clone();
    let hover_anim = entry.has_animated_preview && !veil_mature;
    let app_for_hover = app_entity.clone();

    let click_entry = entry.clone();
    let app_for_click = app_entity.clone();

    let fav_id = entry.id.clone();
    let app_for_fav = app_entity;

    let border_col = if props.is_selected {
        theme::selection_ring()
    } else if props.is_hovered {
        theme::border_strong()
    } else {
        theme::border_subtle()
    };

    let vignette_h = (props.card_height * 0.42).max(58.0);

    div()
        .id(SharedString::from(format!("wcard-{}", entry.id)))
        .relative()
        .flex_1()
        .min_w_0()
        .h(px(props.card_height))
        .rounded(px(theme::RADIUS_CARD))
        .overflow_hidden()
        .bg(theme::bg_elevated())
        .border(if props.is_selected { px(1.5) } else { px(1.0) })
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
        .child(artwork)
        // Top-left: Favorite toggle (shown on hover, selected, or favorited)
        .when(show_fav_btn, |d| {
            let is_fav = entry.is_favorite;
            d.child(
                div()
                    .id(SharedString::from(format!("wcard-fav-{}", entry.id)))
                    .absolute()
                    .top(px(8.0))
                    .left(px(8.0))
                    .w(px(26.0))
                    .h(px(26.0))
                    .rounded_full()
                    .bg(theme::pill_frosted_bg())
                    .border_1()
                    .border_color(theme::border_subtle())
                    .flex()
                    .items_center()
                    .justify_center()
                    .cursor_pointer()
                    .hover(|s| s.bg(theme::bg_hover()))
                    .on_mouse_down(MouseButton::Left, |_, _, cx| {
                        cx.stop_propagation();
                    })
                    .on_click(move |_, _, cx| {
                        cx.stop_propagation();
                        app_for_fav.update(cx, |this, cx| {
                            this.toggle_favorite(fav_id.clone(), cx);
                        });
                    })
                    .child(theme::lucide(
                        LucideIcon::Heart,
                        12.0,
                        if is_fav {
                            theme::favorite_heart()
                        } else {
                            theme::text_secondary()
                        },
                    )),
            )
        })
        // Top-right: Frosted type pill (+ active dot when applied on current target)
        .when(show_type_pill || props.is_active_on_target, |d| {
            d.child(
                div()
                    .absolute()
                    .top(px(8.0))
                    .right(px(8.0))
                    .h_flex()
                    .items_center()
                    .gap_1p5()
                    .when(props.is_active_on_target, |row| {
                        row.child(
                            div()
                                .h_flex()
                                .items_center()
                                .gap_1()
                                .px_2()
                                .py_0p5()
                                .rounded_full()
                                .bg(theme::pill_frosted_bg())
                                .border_1()
                                .border_color(theme::border_subtle())
                                .child(
                                    div()
                                        .w(px(6.0))
                                        .h(px(6.0))
                                        .rounded_full()
                                        .bg(theme::status_ok()),
                                )
                                .child(
                                    div()
                                        .text_size(px(10.0))
                                        .font_medium()
                                        .text_color(theme::text_primary())
                                        .child("Active"),
                                ),
                        )
                    })
                    .when(show_type_pill, |row| {
                        row.child(
                            div()
                                .px_2()
                                .py_0p5()
                                .rounded_full()
                                .bg(theme::pill_frosted_bg())
                                .border_1()
                                .border_color(theme::border_subtle())
                                .text_size(px(10.0))
                                .font_medium()
                                .text_color(theme::text_secondary())
                                .child(wallpaper_type_label(entry.wallpaper_type)),
                        )
                    }),
            )
        })
        // Bottom ~38% smooth vignette with 1-line title + discreet metadata
        .child(
            div()
                .absolute()
                .bottom_0()
                .left_0()
                .right_0()
                .h(px(vignette_h))
                .bg(theme::card_vignette_bg())
                .v_flex()
                .justify_end()
                .px_3()
                .pb_2p5()
                .gap_0p5()
                .child(
                    div()
                        .text_xs()
                        .font_semibold()
                        .text_color(theme::text_primary())
                        .truncate()
                        .child(entry.title.clone()),
                )
                .child(
                    div()
                        .text_size(px(11.0))
                        .text_color(theme::text_secondary())
                        .truncate()
                        .child(meta_text),
                ),
        )
}
