use crate::app::VitrailApp;
use crate::components::PopoverTrigger;
use crate::theme;
use gpui_kit::assets::IconName as LucideIcon;
use gpui_kit::component::StyledExt as _;
use gpui_kit::component::input::Input;
use gpui_kit::component::popover::Popover;
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use vitrail_catalog::CatalogSort;
use vitrail_steam::WorkshopWallpaperType;

pub fn sort_label(sort: CatalogSort) -> &'static str {
    match sort {
        CatalogSort::NewestFirst => "Recent",
        CatalogSort::TitleAsc => "Name A–Z",
        CatalogSort::SizeDesc => "Size",
        CatalogSort::FavoritesFirst => "Favorites",
    }
}

/// Renders Zone B's lean top bar:
/// - Smoked-glass search input with `/` shortcut badge
/// - Borderless type filters (`All`, `Scenes`, `Videos`, `Web`)
/// - Sort popover (`Recent`, `Name A–Z`, `Size`, `Favorites`)
/// - NSFW / Mature blur toggle
/// - Inspector collapse/expand button
pub fn render_gallery_topbar(
    app: &VitrailApp,
    compact: bool,
    cx: &mut Context<VitrailApp>,
) -> impl IntoElement + use<> {
    let search_box = div()
        .h_flex()
        .items_center()
        .gap_2()
        .h(px(36.0))
        .px_3()
        .when(compact, |d| d.w_full())
        .when(!compact, |d| d.flex_1().min_w(px(220.0)).max_w(px(420.0)))
        .rounded(px(theme::RADIUS_MD))
        .bg(theme::bg_input())
        .border_1()
        .border_color(theme::border_subtle())
        .child(theme::lucide(LucideIcon::Search, 14.0, theme::text_muted()))
        .child(
            div()
                .flex_1()
                .min_w_0()
                .child(Input::new(&app.search_input).appearance(false)),
        )
        .child(
            div()
                .flex()
                .items_center()
                .justify_center()
                .w(px(20.0))
                .h(px(20.0))
                .rounded(px(5.0))
                .bg(theme::bg_elevated())
                .border_1()
                .border_color(theme::border_subtle())
                .text_size(px(10.0))
                .font_medium()
                .text_color(theme::text_muted())
                .child("/"),
        );

    let filter_pills = [
        (None, "All"),
        (Some(WorkshopWallpaperType::Scene), "Scenes"),
        (Some(WorkshopWallpaperType::Video), "Videos"),
        (Some(WorkshopWallpaperType::Web), "Web"),
    ]
    .into_iter()
    .fold(
        div().h_flex().items_center().gap_1(),
        |row, (kind, label)| {
            let active = app.type_filter == kind;
            row.child(
                div()
                    .id(SharedString::from(format!("gal-filter-{label}")))
                    .h(px(30.0))
                    .px_2p5()
                    .flex()
                    .items_center()
                    .rounded(px(theme::RADIUS_SM))
                    .text_xs()
                    .cursor_pointer()
                    .when(active, |d| {
                        d.bg(theme::bg_elevated())
                            .border_1()
                            .border_color(theme::border_subtle())
                            .font_medium()
                            .text_color(theme::text_primary())
                    })
                    .when(!active, |d| {
                        d.text_color(theme::text_secondary())
                            .hover(|s| s.bg(theme::bg_hover()).text_color(theme::text_primary()))
                    })
                    .on_click(cx.listener(move |this, _, _, cx| {
                        if this.type_filter != kind {
                            this.type_filter = kind;
                            this.reload_catalog_view(cx);
                            cx.notify();
                        }
                    }))
                    .child(label),
            )
        },
    );

    let app_for_sort = cx.entity().clone();
    let current_sort = app.catalog_sort;
    let sort_trigger = PopoverTrigger::new(
        div()
            .id("gal-sort-trigger")
            .h_flex()
            .items_center()
            .gap_1p5()
            .h(px(30.0))
            .px_2p5()
            .rounded(px(theme::RADIUS_SM))
            .bg(theme::bg_elevated())
            .border_1()
            .border_color(theme::border_subtle())
            .text_xs()
            .text_color(theme::text_secondary())
            .cursor_pointer()
            .hover(|s| s.bg(theme::bg_hover()).text_color(theme::text_primary()))
            .child(theme::lucide(
                LucideIcon::ArrowUpDown,
                12.0,
                theme::text_muted(),
            ))
            .child(sort_label(current_sort)),
    );

    let sort_popover = Popover::new("gallery-sort-popover")
        .anchor(Anchor::TopRight)
        .offset(px(6.0))
        .appearance(false)
        .trigger(sort_trigger)
        .content(move |state, _window, cx| {
            let active_sort = app_for_sort.read(cx).catalog_sort;
            let state_entity = cx.entity().clone();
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
                    .w(px(152.0))
                    .p_1p5()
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
                            .h(px(28.0))
                            .px_2p5()
                            .rounded(px(theme::RADIUS_SM))
                            .text_xs()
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
                                    12.0,
                                    theme::text_primary(),
                                ))
                            }),
                    )
                },
            )
        });

    let blur_active = app.blur_nsfw;
    let nsfw_toggle = div()
        .id("gal-nsfw-blur-toggle")
        .flex()
        .items_center()
        .justify_center()
        .w(px(30.0))
        .h(px(30.0))
        .rounded(px(theme::RADIUS_SM))
        .cursor_pointer()
        .when(blur_active, |d| {
            d.bg(theme::bg_elevated())
                .border_1()
                .border_color(theme::border_strong())
        })
        .when(!blur_active, |d| {
            d.bg(theme::bg_elevated())
                .border_1()
                .border_color(theme::border_subtle())
                .hover(|s| s.bg(theme::bg_hover()))
        })
        .on_click(cx.listener(|this, _, _, cx| {
            this.blur_nsfw = !this.blur_nsfw;
            cx.notify();
        }))
        .child(theme::lucide(
            if blur_active {
                LucideIcon::EyeOff
            } else {
                LucideIcon::Eye
            },
            14.0,
            if blur_active {
                theme::text_primary()
            } else {
                theme::text_secondary()
            },
        ));

    let inspector_open = app.inspector_open;
    let inspector_toggle = div()
        .id("gal-inspector-toggle")
        .flex()
        .items_center()
        .justify_center()
        .w(px(30.0))
        .h(px(30.0))
        .rounded(px(theme::RADIUS_SM))
        .bg(theme::bg_elevated())
        .border_1()
        .border_color(theme::border_subtle())
        .cursor_pointer()
        .hover(|s| s.bg(theme::bg_hover()))
        .on_click(cx.listener(|this, _, _, cx| {
            this.inspector_open = !this.inspector_open;
            cx.notify();
        }))
        .child(theme::lucide(
            if inspector_open {
                LucideIcon::PanelRightClose
            } else {
                LucideIcon::PanelRightOpen
            },
            14.0,
            theme::text_secondary(),
        ));

    let right_controls = div()
        .h_flex()
        .items_center()
        .gap_1p5()
        .child(sort_popover)
        .child(nsfw_toggle)
        .child(inspector_toggle);

    let filters_row = div()
        .h_flex()
        .items_center()
        .justify_between()
        .gap_2()
        .when(compact, |d| d.w_full())
        .child(filter_pills)
        .child(right_controls);

    if compact {
        div()
            .v_flex()
            .w_full()
            .gap_2p5()
            .child(search_box)
            .child(filters_row)
    } else {
        div()
            .h_flex()
            .w_full()
            .items_center()
            .justify_between()
            .gap_3()
            .child(search_box)
            .child(filters_row)
    }
}
