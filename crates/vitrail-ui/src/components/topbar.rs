use crate::app::{GridDensity, VitrailApp};
use crate::components::PopoverTrigger;
use crate::components::primitives::{
    self, ButtonSize, ButtonVariant, IconButton, SegmentedItem, VitrailButton,
};
use crate::theme;
use gpui_kit::assets::IconName as LucideIcon;
use gpui_kit::component::StyledExt as _;
use gpui_kit::component::input::Input;
use gpui_kit::component::popover::Popover;
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use vitrail_catalog::{AgeRatingFilter, CatalogSort};
use vitrail_steam::WorkshopWallpaperType;

pub fn sort_label(sort: CatalogSort) -> &'static str {
    match sort {
        CatalogSort::NewestFirst => "RECENT",
        CatalogSort::TitleAsc => "NAME A–Z",
        CatalogSort::SizeDesc => "SIZE",
        CatalogSort::FavoritesFirst => "FAVORITES",
    }
}

/// Renders Zone B's unified Swiss Brutalist top bar (~48px, `border-b 1px #222228`):
/// - Dark search box with monospace `/` keycap
/// - Rectangular inverted segmented type filter (`ALL | SCENES | VIDEOS | WEB`)
/// - Monospace item counter (`211 ITEMS`) + `Filters` drawer toggle
/// - Sort popover (`RECENT v`), `S · M · L` grid density, NSFW veil, and Inspector toggle
pub fn render_gallery_topbar(
    app: &VitrailApp,
    compact: bool,
    cx: &mut Context<VitrailApp>,
) -> impl IntoElement + use<> {
    let mono = theme::mono_font(cx);
    let has_search = !app.search_input.read(cx).value().trim().is_empty();
    let active_facet_count = app.library_selected_tags.len()
        + usize::from(app.library_age_rating != AgeRatingFilter::All)
        + usize::from(app.library_orientation.is_some());
    let has_filters = app.type_filter.is_some() || has_search || active_facet_count > 0;
    let item_count = app.catalog_entries.len();

    let search_box = div()
        .h_flex()
        .items_center()
        .gap_2()
        .h(px(30.0))
        .px_2p5()
        .flex_1()
        .min_w(px(150.0))
        .max_w(px(400.0))
        .rounded(px(theme::RADIUS_MD))
        .bg(theme::bg_input())
        .border_1()
        .border_color(theme::border_subtle())
        .child(theme::lucide(
            LucideIcon::Search,
            theme::ICON_SM,
            theme::text_muted(),
        ))
        .child(
            div()
                .flex_1()
                .min_w_0()
                .child(Input::new(&app.search_input).appearance(false)),
        )
        .child(if has_search {
            IconButton::new("gal-search-clear", LucideIcon::X, "Clear search")
                .size(20.0, theme::ICON_XS)
                .on_click(cx.listener(|this, _, window, cx| {
                    this.search_input
                        .update(cx, |inp, cx| inp.set_value("", window, cx));
                    this.reload_catalog_view(cx);
                    cx.notify();
                }))
                .into_any_element()
        } else {
            primitives::keycap_mono("/", cx).into_any_element()
        });

    let type_items = [
        (None, "ALL"),
        (Some(WorkshopWallpaperType::Scene), "SCENES"),
        (Some(WorkshopWallpaperType::Video), "VIDEOS"),
        (Some(WorkshopWallpaperType::Web), "WEB"),
    ]
    .into_iter()
    .map(|(kind, label)| SegmentedItem {
        id: SharedString::from(format!("gal-filter-{label}")),
        value: kind,
        label: SharedString::from(label),
        icon: None,
    })
    .collect();
    let app_for_type = cx.entity().clone();
    let type_segmented = div()
        .font_family(mono.clone())
        .child(primitives::segmented_control(
            type_items,
            &app.type_filter,
            24.0,
            move |kind, _, cx| {
                app_for_type.update(cx, |this, cx| {
                    if this.type_filter != kind {
                        this.type_filter = kind;
                        this.reload_catalog_view(cx);
                        cx.notify();
                    }
                });
            },
        ));

    let count_label = div()
        .font_family(mono.clone())
        .text_size(px(theme::FONT_CAPTION))
        .text_color(theme::text_muted())
        .flex_shrink_0()
        .child(format!("{item_count} ITEMS"));

    let filters_btn_label = if active_facet_count > 0 {
        format!("Filters ({active_facet_count})")
    } else {
        "Filters".to_string()
    };
    let filters_toggle = VitrailButton::new("gal-filters-drawer-toggle", filters_btn_label)
        .variant(if app.library_filters_open || active_facet_count > 0 {
            ButtonVariant::Accent
        } else {
            ButtonVariant::Secondary
        })
        .size(ButtonSize::Sm)
        .icon(LucideIcon::SlidersHorizontal)
        .on_click(cx.listener(|this, _, _, cx| {
            this.library_filters_open = !this.library_filters_open;
            cx.notify();
        }));

    let app_for_sort = cx.entity().clone();
    let current_sort = app.catalog_sort;
    let sort_trigger = PopoverTrigger::new(
        div()
            .id("gal-sort-trigger")
            .h_flex()
            .items_center()
            .gap_1p5()
            .h(px(28.0))
            .px_2p5()
            .rounded(px(theme::RADIUS_SM))
            .bg(theme::bg_elevated())
            .border_1()
            .border_color(theme::border_subtle())
            .font_family(mono.clone())
            .text_size(px(theme::FONT_CAPTION))
            .font_medium()
            .text_color(theme::text_primary())
            .cursor_pointer()
            .tooltip(primitives::tooltip_fn("Sort wallpapers"))
            .hover(|s| s.bg(theme::bg_hover()).border_color(theme::border_strong()))
            .child(sort_label(current_sort))
            .child(theme::lucide(
                LucideIcon::ChevronDown,
                theme::ICON_XS,
                theme::text_muted(),
            )),
    );

    let sort_popover = Popover::new("gallery-sort-popover")
        .anchor(Anchor::TopRight)
        .offset(px(6.0))
        .appearance(false)
        .trigger(sort_trigger)
        .content(move |state, _window, cx| {
            let active_sort = app_for_sort.read(cx).catalog_sort;
            let state_entity = cx.entity().clone();
            let pop_mono = theme::mono_font(cx);
            let options = [
                CatalogSort::NewestFirst,
                CatalogSort::TitleAsc,
                CatalogSort::SizeDesc,
                CatalogSort::FavoritesFirst,
            ];
            let _ = state;
            options.into_iter().fold(
                div()
                    .v_flex()
                    .w(px(148.0))
                    .p_1()
                    .gap_0p5()
                    .rounded(px(theme::RADIUS_MD))
                    .bg(theme::bg_popover())
                    .border_1()
                    .border_color(theme::border_strong()),
                |menu, sort_opt| {
                    let is_sel = active_sort == sort_opt;
                    let app_clone = app_for_sort.clone();
                    let pop_state = state_entity.clone();
                    menu.child(
                        div()
                            .id(SharedString::from(format!(
                                "sort-opt-{}",
                                sort_label(sort_opt)
                            )))
                            .h_flex()
                            .items_center()
                            .justify_between()
                            .h(px(26.0))
                            .px_2()
                            .rounded(px(theme::RADIUS_SM))
                            .font_family(pop_mono.clone())
                            .text_size(px(theme::FONT_CAPTION))
                            .cursor_pointer()
                            .when(is_sel, |d| {
                                d.bg(theme::bg_elevated())
                                    .font_medium()
                                    .text_color(theme::text_primary())
                            })
                            .when(!is_sel, |d| {
                                d.text_color(theme::text_secondary()).hover(|s| {
                                    s.bg(theme::bg_hover()).text_color(theme::text_primary())
                                })
                            })
                            .on_click(move |_, window, cx| {
                                app_clone.update(cx, |this, cx| {
                                    this.catalog_sort = sort_opt;
                                    this.reload_catalog_view(cx);
                                    cx.notify();
                                });
                                pop_state.update(cx, |s, cx| s.dismiss(window, cx));
                            })
                            .child(sort_label(sort_opt))
                            .when(is_sel, |d| {
                                d.child(theme::lucide(
                                    LucideIcon::Check,
                                    theme::ICON_XS,
                                    theme::accent_cobalt(),
                                ))
                            }),
                    )
                },
            )
        });

    let app_for_density = cx.entity().clone();
    let density_items = [
        GridDensity::Compact,
        GridDensity::Comfortable,
        GridDensity::Large,
    ]
    .into_iter()
    .map(|d| SegmentedItem {
        id: SharedString::from(format!("gal-density-{}", d.label())),
        value: d,
        label: SharedString::from(d.label()),
        icon: None,
    })
    .collect();
    let density_control = div().font_family(mono).child(primitives::segmented_control(
        density_items,
        &app.grid_density,
        24.0,
        move |density, _, cx| {
            app_for_density.update(cx, |this, cx| {
                this.grid_density = density;
                cx.notify();
            });
        },
    ));

    let blur_active = app.blur_nsfw;
    let nsfw_toggle = IconButton::new(
        "gal-nsfw-blur-toggle",
        if blur_active {
            LucideIcon::EyeOff
        } else {
            LucideIcon::Eye
        },
        if blur_active {
            "Show mature wallpapers"
        } else {
            "Hide mature wallpapers"
        },
    )
    .size(28.0, theme::ICON_SM)
    .active(blur_active)
    .on_click(cx.listener(|this, _, _, cx| {
        this.blur_nsfw = !this.blur_nsfw;
        cx.notify();
    }));

    let inspector_open = app.inspector_open;
    let inspector_toggle = IconButton::new(
        "gal-inspector-toggle",
        if inspector_open {
            LucideIcon::PanelRightClose
        } else {
            LucideIcon::PanelRightOpen
        },
        "Toggle Inspector (I)",
    )
    .size(28.0, theme::ICON_SM)
    .on_click(cx.listener(|this, _, _, cx| {
        this.inspector_open = !this.inspector_open;
        cx.notify();
    }));

    let clear_btn = has_filters.then(|| {
        VitrailButton::new("gal-clear-filters", "Clear")
            .variant(ButtonVariant::Ghost)
            .size(ButtonSize::Sm)
            .on_click(cx.listener(|this, _, window, cx| {
                this.type_filter = None;
                this.library_selected_tags.clear();
                this.library_age_rating = AgeRatingFilter::All;
                this.library_orientation = None;
                this.search_input
                    .update(cx, |inp, cx| inp.set_value("", window, cx));
                this.reload_catalog_view(cx);
                cx.notify();
            }))
    });

    let right_controls = div()
        .h_flex()
        .items_center()
        .gap_2()
        .flex_shrink_0()
        .child(type_segmented)
        .child(count_label)
        .when_some(clear_btn, |d, b| d.child(b))
        .child(filters_toggle)
        .child(sort_popover)
        .child(density_control)
        .child(nsfw_toggle)
        .child(inspector_toggle);

    div()
        .h_flex()
        .w_full()
        .min_h(px(48.0))
        .px(px(theme::GALLERY_PADDING))
        .py_2()
        .items_center()
        .justify_between()
        .gap_2p5()
        .when(compact, |d| d.flex_wrap())
        .bg(theme::bg_canvas())
        .border_b_1()
        .border_color(theme::border_subtle())
        .flex_shrink_0()
        .child(search_box)
        .child(right_controls)
}
