use crate::components::primitives::{self, ButtonSize, ButtonVariant, VitrailButton};
use crate::theme;
use gpui_kit::assets::IconName as LucideIcon;
use gpui_kit::component::StyledExt as _;
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use std::rc::Rc;
use vitrail_catalog::{AgeRatingFilter, WallpaperOrientation};

/// Resolution facets: `(display_label, steam_query_tag)`.
pub const RESOLUTION_FACETS: &[(&str, &str)] = &[
    ("1080p", "1920 x 1080"),
    ("1440p", "2560 x 1440"),
    ("3440x1440", "3440 x 1440"),
    ("4K", "3840 x 2160"),
    ("Ultrawide", "Ultrawide"),
    ("Dual Monitor", "Dual Monitor"),
    ("Triple Monitor", "Triple Monitor"),
    ("Portrait", "Portrait"),
    ("Mobile", "Mobile"),
];

/// Genre & characteristic facets (official Steam AppID 431960 tags).
pub const GENRE_FACETS: &[&str] = &[
    "Abstract",
    "Animal",
    "Anime",
    "Cartoon",
    "CGI",
    "Cyberpunk",
    "Fantasy",
    "Game",
    "Landscape",
    "Medieval",
    "Memes",
    "Minimalist",
    "MMD",
    "Music",
    "Nature",
    "Pixel Art",
    "Relaxing",
    "Retro",
    "Sci-Fi",
    "Space",
    "Sports",
    "Technology",
    "Television",
    "Vehicle",
    "Audio Responsive",
    "Customizable",
    "Clock",
    "Interactive",
    "Scripted",
];

/// Returns `true` when `label` is a resolution/layout facet (OR-combined in local Library).
pub fn is_resolution_facet(label: &str) -> bool {
    RESOLUTION_FACETS.iter().any(|(disp, _)| *disp == label)
}

/// Maps a UI resolution/tag label to its Steam Workshop query tag when applicable.
pub fn to_steam_query_tag(label: &str) -> &str {
    RESOLUTION_FACETS
        .iter()
        .find(|(disp, _)| *disp == label)
        .map(|(_, steam)| *steam)
        .unwrap_or(label)
}

fn facet_chip(
    id: impl Into<SharedString>,
    label: impl Into<SharedString>,
    active: bool,
    on_click: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
) -> impl IntoElement {
    div()
        .id(id.into())
        .h(px(24.0))
        .px_2()
        .rounded(px(theme::RADIUS_SM))
        .h_flex()
        .items_center()
        .text_size(px(theme::FONT_CAPTION))
        .cursor_pointer()
        .when(active, |d| {
            d.bg(theme::tint_bg(theme::accent_cobalt()))
                .border_1()
                .border_color(theme::tint_border(theme::accent_cobalt()))
                .font_medium()
                .text_color(theme::text_primary())
        })
        .when(!active, |d| {
            d.bg(theme::bg_elevated())
                .border_1()
                .border_color(theme::border_subtle())
                .text_color(theme::text_secondary())
                .hover(|s| s.bg(theme::bg_hover()).text_color(theme::text_primary()))
        })
        .on_click(on_click)
        .child(label.into())
}

pub type TagCallback = Rc<dyn Fn(String, &mut Window, &mut App)>;
pub type AgeCallback = Rc<dyn Fn(AgeRatingFilter, &mut Window, &mut App)>;
pub type OrientationCallback = Rc<dyn Fn(Option<WallpaperOrientation>, &mut Window, &mut App)>;

/// Collapsible Steam Tags & Characteristics Filter Drawer shared by Library & Workshop.
pub fn render_filter_drawer(
    id_prefix: &'static str,
    selected_tags: &[String],
    age_rating: AgeRatingFilter,
    orientation_filter: Option<(Option<WallpaperOrientation>, OrientationCallback)>,
    on_toggle_tag: TagCallback,
    on_set_age: AgeCallback,
    on_reset: primitives::ClickHandler,
) -> impl IntoElement {
    let age_row = [
        AgeRatingFilter::All,
        AgeRatingFilter::Everyone,
        AgeRatingFilter::Questionable,
        AgeRatingFilter::Mature,
    ]
    .into_iter()
    .fold(
        div().h_flex().items_center().gap_1p5().flex_wrap(),
        |row, rating| {
            let active = age_rating == rating;
            let cb = Rc::clone(&on_set_age);
            row.child(facet_chip(
                SharedString::from(format!("{id_prefix}-age-{}", rating.label())),
                rating.label(),
                active,
                move |_, window, cx| cb(rating, window, cx),
            ))
        },
    );

    let res_row = RESOLUTION_FACETS.iter().fold(
        div().h_flex().items_center().gap_1p5().flex_wrap(),
        |row, (disp, _)| {
            let active = selected_tags.iter().any(|t| t == disp);
            let tag_str = (*disp).to_string();
            let cb = Rc::clone(&on_toggle_tag);
            row.child(facet_chip(
                SharedString::from(format!("{id_prefix}-res-{disp}")),
                *disp,
                active,
                move |_, window, cx| cb(tag_str.clone(), window, cx),
            ))
        },
    );

    let genre_row = GENRE_FACETS.iter().fold(
        div().h_flex().items_center().gap_1p5().flex_wrap(),
        |row, tag| {
            let active = selected_tags.iter().any(|t| t == tag);
            let tag_str = (*tag).to_string();
            let cb = Rc::clone(&on_toggle_tag);
            row.child(facet_chip(
                SharedString::from(format!("{id_prefix}-tag-{tag}")),
                *tag,
                active,
                move |_, window, cx| cb(tag_str.clone(), window, cx),
            ))
        },
    );

    let has_any = !selected_tags.is_empty()
        || age_rating != AgeRatingFilter::All
        || orientation_filter
            .as_ref()
            .is_some_and(|(o, _)| o.is_some());

    let orientation_section = orientation_filter.map(|(active_orient, on_set_orient)| {
        let opts = [
            (None, "All"),
            (Some(WallpaperOrientation::Ultrawide), "Ultrawide"),
            (Some(WallpaperOrientation::Landscape), "Landscape"),
            (Some(WallpaperOrientation::Portrait), "Portrait"),
        ];
        let row = opts.into_iter().fold(
            div().h_flex().items_center().gap_1p5().flex_wrap(),
            |r, (val, label)| {
                let active = active_orient == val;
                let cb = Rc::clone(&on_set_orient);
                r.child(facet_chip(
                    SharedString::from(format!("{id_prefix}-orient-{label}")),
                    label,
                    active,
                    move |_, window, cx| cb(val, window, cx),
                ))
            },
        );
        div()
            .v_flex()
            .gap_1p5()
            .child(
                div()
                    .text_size(px(theme::FONT_CAPTION))
                    .font_medium()
                    .text_color(theme::text_muted())
                    .child("Orientation"),
            )
            .child(row)
    });

    div()
        .v_flex()
        .w_full()
        .gap_3()
        .p_3p5()
        .rounded(px(theme::RADIUS_CARD))
        .bg(theme::bg_rail())
        .border_1()
        .border_color(theme::border_subtle())
        .child(primitives::section_header(
            "STEAM TAGS & CHARACTERISTICS",
            Some(LucideIcon::SlidersHorizontal),
            (!selected_tags.is_empty()).then_some(selected_tags.len()),
            has_any.then(|| {
                let cb = Rc::clone(&on_reset);
                VitrailButton::new(format!("{id_prefix}-drawer-reset"), "Reset all")
                    .variant(ButtonVariant::Ghost)
                    .size(ButtonSize::Sm)
                    .icon(LucideIcon::RotateCcw)
                    .on_click(move |ev, window, cx| cb(ev, window, cx))
                    .into_any_element()
            }),
        ))
        .child(
            div()
                .h_flex()
                .items_start()
                .gap_4()
                .flex_wrap()
                .child(
                    div()
                        .v_flex()
                        .gap_1p5()
                        .child(
                            div()
                                .text_size(px(theme::FONT_CAPTION))
                                .font_medium()
                                .text_color(theme::text_muted())
                                .child("Age Rating"),
                        )
                        .child(age_row),
                )
                .child(
                    div()
                        .v_flex()
                        .gap_1p5()
                        .flex_1()
                        .min_w(px(240.0))
                        .child(
                            div()
                                .text_size(px(theme::FONT_CAPTION))
                                .font_medium()
                                .text_color(theme::text_muted())
                                .child("Resolution & Layout"),
                        )
                        .child(res_row),
                ),
        )
        .when_some(orientation_section, |d, sec| d.child(sec))
        .child(
            div()
                .v_flex()
                .gap_1p5()
                .child(
                    div()
                        .text_size(px(theme::FONT_CAPTION))
                        .font_medium()
                        .text_color(theme::text_muted())
                        .child("Genre & Features"),
                )
                .child(genre_row),
        )
}

/// Renders removable active filter chips below the topbar when any tag/age filter is active.
pub fn render_active_filter_chips(
    id_prefix: &'static str,
    selected_tags: &[String],
    age_rating: AgeRatingFilter,
    on_remove_tag: TagCallback,
    on_clear_age: primitives::ClickHandler,
    on_reset: primitives::ClickHandler,
) -> Option<AnyElement> {
    if selected_tags.is_empty() && age_rating == AgeRatingFilter::All {
        return None;
    }

    let mut row = div().h_flex().items_center().gap_1p5().flex_wrap();
    if age_rating != AgeRatingFilter::All {
        let cb = Rc::clone(&on_clear_age);
        row = row.child(
            div()
                .id(SharedString::from(format!("{id_prefix}-chip-age")))
                .h(px(24.0))
                .px_2()
                .rounded(px(theme::RADIUS_XS))
                .h_flex()
                .items_center()
                .gap_1()
                .bg(theme::tint_bg(theme::accent_gold()))
                .border_1()
                .border_color(theme::tint_border(theme::accent_gold()))
                .text_size(px(theme::FONT_CAPTION))
                .text_color(theme::text_primary())
                .cursor_pointer()
                .on_click(move |ev, window, cx| cb(ev, window, cx))
                .child(format!("Rating: {}", age_rating.label()))
                .child(theme::lucide(
                    LucideIcon::X,
                    theme::ICON_XS,
                    theme::text_muted(),
                )),
        );
    }

    for tag in selected_tags {
        let tag_c = tag.clone();
        let cb = Rc::clone(&on_remove_tag);
        row = row.child(
            div()
                .id(SharedString::from(format!("{id_prefix}-chip-{tag}")))
                .h(px(24.0))
                .px_2()
                .rounded(px(theme::RADIUS_XS))
                .h_flex()
                .items_center()
                .gap_1()
                .bg(theme::tint_bg(theme::accent_cobalt()))
                .border_1()
                .border_color(theme::tint_border(theme::accent_cobalt()))
                .text_size(px(theme::FONT_CAPTION))
                .text_color(theme::text_primary())
                .cursor_pointer()
                .on_click(move |_, window, cx| cb(tag_c.clone(), window, cx))
                .child(tag.clone())
                .child(theme::lucide(
                    LucideIcon::X,
                    theme::ICON_XS,
                    theme::text_muted(),
                )),
        );
    }

    let cb = Rc::clone(&on_reset);
    row = row.child(
        VitrailButton::new(format!("{id_prefix}-chips-clear"), "Reset")
            .variant(ButtonVariant::Ghost)
            .size(ButtonSize::Sm)
            .on_click(move |ev, window, cx| cb(ev, window, cx)),
    );

    Some(row.into_any_element())
}
