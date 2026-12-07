use crate::app::VitrailApp;
use crate::components::primitives::{self, IconButton};
use crate::theme;
use gpui_kit::assets::IconName as LucideIcon;
use gpui_kit::component::StyledExt as _;
use gpui_kit::*;

struct ShortcutRow {
    keys: &'static [&'static str],
    description: &'static str,
}

struct ShortcutGroup {
    title: &'static str,
    icon: LucideIcon,
    rows: &'static [ShortcutRow],
}

const SHORTCUT_GROUPS: &[ShortcutGroup] = &[
    ShortcutGroup {
        title: "NAVIGATION",
        icon: LucideIcon::Compass,
        rows: &[
            ShortcutRow {
                keys: &["1", "2", "3", "4"],
                description: "Switch between Library, Favorites, Workshop, and Rules",
            },
            ShortcutRow {
                keys: &["/"],
                description: "Focus search bar",
            },
            ShortcutRow {
                keys: &["Arrows"],
                description: "Move selection across wallpaper grid",
            },
        ],
    },
    ShortcutGroup {
        title: "WALLPAPER ACTIONS",
        icon: LucideIcon::Sparkles,
        rows: &[
            ShortcutRow {
                keys: &["Enter"],
                description: "Apply selected wallpaper to active target",
            },
            ShortcutRow {
                keys: &["Space"],
                description: "Toggle instant live preview",
            },
            ShortcutRow {
                keys: &["F"],
                description: "Toggle favorite on selected wallpaper",
            },
            ShortcutRow {
                keys: &["P"],
                description: "Pause or resume all wallpapers",
            },
        ],
    },
    ShortcutGroup {
        title: "VIEW & GENERAL",
        icon: LucideIcon::SlidersHorizontal,
        rows: &[
            ShortcutRow {
                keys: &["I"],
                description: "Toggle right Inspector panel",
            },
            ShortcutRow {
                keys: &["[", "B"],
                description: "Collapse or expand left sidebar",
            },
            ShortcutRow {
                keys: &["D"],
                description: "Collapse or expand bottom Display Dock",
            },
            ShortcutRow {
                keys: &["?"],
                description: "Open or close keyboard shortcuts",
            },
            ShortcutRow {
                keys: &["Esc"],
                description: "Close modal, blur search, or revert live preview",
            },
        ],
    },
];

/// Renders the centered obsidian-glass Keyboard Shortcuts modal overlay.
pub fn render_shortcuts_modal(
    _app: &VitrailApp,
    cx: &mut Context<VitrailApp>,
) -> impl IntoElement + use<> {
    let groups_col = SHORTCUT_GROUPS
        .iter()
        .fold(div().v_flex().gap_4(), |col, group| {
            let rows_col = group
                .rows
                .iter()
                .fold(div().v_flex().gap_2(), |rcol, row| {
                    let keys_row = row.keys.iter().fold(
                        div().h_flex().items_center().gap_1(),
                        |krow, k| krow.child(primitives::keycap(*k)),
                    );
                    rcol.child(
                        div()
                            .h_flex()
                            .items_center()
                            .justify_between()
                            .gap_4()
                            .py_0p5()
                            .child(
                                div()
                                    .text_size(px(theme::FONT_BODY_SM))
                                    .text_color(theme::text_secondary())
                                    .child(row.description),
                            )
                            .child(keys_row),
                    )
                });

            col.child(
                div()
                    .v_flex()
                    .gap_2()
                    .child(primitives::section_header(
                        group.title,
                        Some(group.icon),
                        None,
                        None,
                    ))
                    .child(rows_col),
            )
        });

    div()
        .id("shortcuts-modal-backdrop")
        .absolute()
        .inset_0()
        .bg(theme::nsfw_veil_bg())
        .flex()
        .items_center()
        .justify_center()
        .p_6()
        .on_click(cx.listener(|this, _, _, cx| {
            this.shortcuts_modal_open = false;
            cx.notify();
        }))
        .child(
            div()
                .id("shortcuts-modal-dialog")
                .relative()
                .v_flex()
                .w(px(520.0))
                .max_w_full()
                .rounded(px(theme::RADIUS_INSPECTOR))
                .bg(theme::bg_popover())
                .border_1()
                .border_color(theme::border_strong())
                .overflow_hidden()
                .on_click(|_, _, cx| cx.stop_propagation())
                .child(
                    div()
                        .absolute()
                        .top_0()
                        .left_0()
                        .right_0()
                        .h(px(1.0))
                        .bg(theme::specular_top_line()),
                )
                .child(
                    div()
                        .h_flex()
                        .items_center()
                        .justify_between()
                        .px_5()
                        .py_4()
                        .border_b_1()
                        .border_color(theme::border_subtle())
                        .child(
                            div()
                                .h_flex()
                                .items_center()
                                .gap_2()
                                .child(theme::lucide(
                                    LucideIcon::Keyboard,
                                    theme::ICON_MD,
                                    theme::accent_cobalt(),
                                ))
                                .child(
                                    div()
                                        .text_size(px(theme::FONT_TITLE_SM))
                                        .font_semibold()
                                        .text_color(theme::text_primary())
                                        .child("Keyboard Shortcuts"),
                                ),
                        )
                        .child(
                            IconButton::new("shortcuts-modal-close", LucideIcon::X, "Close (Esc)")
                                .size(28.0, theme::ICON_SM)
                                .rounded_full()
                                .on_click(cx.listener(|this, _, _, cx| {
                                    this.shortcuts_modal_open = false;
                                    cx.notify();
                                })),
                        ),
                )
                .child(div().p_5().child(groups_col)),
        )
}
