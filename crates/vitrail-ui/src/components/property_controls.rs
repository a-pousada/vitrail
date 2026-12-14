use crate::app::VitrailApp;
use crate::components::PopoverTrigger;
use crate::components::primitives::{VitrailSlider, VitrailSwitch};
use crate::property_sanitizer::{sanitize_option_label, sanitize_property_label};
use crate::theme;
use gpui_kit::assets::IconName as LucideIcon;
use gpui_kit::component::color_picker::ColorPicker;
use gpui_kit::component::input::Input;
use gpui_kit::component::popover::Popover;
use gpui_kit::component::{Sizable as _, StyledExt as _};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use std::collections::BTreeMap;
use vitrail_format::properties::{ProjectPropertyDef, ProjectPropertyKind};
use vitrail_proto::ScenePropertyValue;

const QUICK_COLOR_PRESETS: [(&str, [f32; 3]); 5] = [
    ("Obsidian", [0.035, 0.035, 0.043]),
    ("White", [0.957, 0.957, 0.961]),
    ("Slate", [0.153, 0.153, 0.165]),
    ("Cobalt", [0.145, 0.388, 0.922]),
    ("Amber", [0.851, 0.467, 0.024]),
];

fn rgb_close(a: [f32; 3], b: [f32; 3]) -> bool {
    (a[0] - b[0]).abs() < 0.03 && (a[1] - b[1]).abs() < 0.03 && (a[2] - b[2]).abs() < 0.03
}

fn format_slider_value(val: f32, step: f32) -> String {
    if step >= 1.0 && (val.fract().abs() < 0.01) {
        format!("{}", val.round() as i64)
    } else if step >= 0.1 {
        format!("{val:.1}")
    } else {
        format!("{val:.2}")
    }
}

/// Renders the vertical list of sanitized scene properties inside the Inspector:
/// - Boolean -> label + dry cobalt `VitrailSwitch` (`3px` radius)
/// - Slider -> label + monospace numeric value + thin `2px` track `VitrailSlider` (`6x14px` vertical thumb)
/// - Color -> label + crisp `16x16px` square swatches (`2px` radius) + interactive ColorPicker popover
/// - Combo -> label + dry rectangular dropdown Popover
/// - Text -> label + compact Input
pub fn render_scene_properties(
    app: &VitrailApp,
    defs: &[ProjectPropertyDef],
    values: &BTreeMap<String, ScenePropertyValue>,
    cx: &mut Context<VitrailApp>,
) -> impl IntoElement + use<> {
    let mono = theme::mono_font(cx);
    let mut col = div().v_flex().gap_3();

    for def in defs {
        let label = sanitize_property_label(&def.key, &def.label);
        let key = def.key.clone();

        match &def.kind {
            ProjectPropertyKind::Bool { default } => {
                let checked = match values.get(&key) {
                    Some(ScenePropertyValue::Bool(b)) => *b,
                    _ => *default,
                };
                let k = key.clone();
                col = col.child(
                    div()
                        .h_flex()
                        .items_center()
                        .justify_between()
                        .gap_3()
                        .child(
                            div()
                                .text_size(px(theme::FONT_BODY_SM))
                                .text_color(theme::text_secondary())
                                .truncate()
                                .flex_1()
                                .child(label),
                        )
                        .child(
                            VitrailSwitch::new(SharedString::from(format!("insp-bool-{key}")))
                                .checked(checked)
                                .on_change(cx.listener(move |this, val, _, cx| {
                                    this.set_inspected_scene_property(
                                        k.clone(),
                                        ScenePropertyValue::Bool(*val),
                                        false,
                                        cx,
                                    );
                                })),
                        ),
                );
            }
            ProjectPropertyKind::Slider { step, default, .. } => {
                let cur = match values.get(&key) {
                    Some(ScenePropertyValue::Float(v)) => *v,
                    _ => *default,
                };
                if let Some(slider_state) = app.scene_slider_states.get(&key) {
                    col = col.child(
                        div()
                            .v_flex()
                            .gap_1()
                            .child(
                                div()
                                    .h_flex()
                                    .items_center()
                                    .justify_between()
                                    .gap_2()
                                    .child(
                                        div()
                                            .text_size(px(theme::FONT_BODY_SM))
                                            .text_color(theme::text_secondary())
                                            .truncate()
                                            .flex_1()
                                            .child(label),
                                    )
                                    .child(
                                        div()
                                            .font_family(mono.clone())
                                            .text_size(px(theme::FONT_CAPTION))
                                            .text_color(theme::text_primary())
                                            .child(format_slider_value(cur, *step)),
                                    ),
                            )
                            .child(VitrailSlider::new(slider_state)),
                    );
                }
            }
            ProjectPropertyKind::Color { default } => {
                let cur = match values.get(&key) {
                    Some(ScenePropertyValue::Color(rgb)) => *rgb,
                    _ => *default,
                };

                let mut swatches = div().h_flex().items_center().gap_1p5();

                // Default swatch from project.json + curated Grisaille/Refraction presets (skip near-duplicates).
                let mut presets: Vec<(&'static str, [f32; 3])> = vec![("Default", *default)];
                for (name, rgb) in QUICK_COLOR_PRESETS {
                    if !presets
                        .iter()
                        .any(|(_, existing)| rgb_close(*existing, rgb))
                    {
                        presets.push((name, rgb));
                    }
                }

                for (name, rgb) in presets.into_iter().take(5) {
                    let is_active = rgb_close(cur, rgb);
                    let k = key.clone();
                    swatches = swatches.child(
                        div()
                            .id(SharedString::from(format!("insp-sw-{key}-{name}")))
                            .w(px(16.0))
                            .h(px(16.0))
                            .rounded(px(theme::RADIUS_XS))
                            .bg(theme::rgb_f32_to_hsla(rgb))
                            .border_1()
                            .border_color(if is_active {
                                theme::selection_ring()
                            } else {
                                theme::border_strong()
                            })
                            .cursor_pointer()
                            .on_click(cx.listener(move |this, _, window, cx| {
                                this.set_inspected_scene_color(k.clone(), rgb, window, cx);
                            })),
                    );
                }

                if let Some(picker_state) = app.scene_color_pickers.get(&key) {
                    swatches = swatches.child(
                        ColorPicker::new(picker_state)
                            .xsmall()
                            .anchor(Anchor::TopRight),
                    );
                }

                col = col.child(
                    div()
                        .v_flex()
                        .gap_1p5()
                        .child(
                            div()
                                .text_size(px(theme::FONT_BODY_SM))
                                .text_color(theme::text_secondary())
                                .truncate()
                                .child(label),
                        )
                        .child(swatches),
                );
            }
            ProjectPropertyKind::Combo { options, default } => {
                let cur = match values.get(&key) {
                    Some(ScenePropertyValue::String(s)) => s.clone(),
                    _ => default.clone(),
                };
                let cur_label = options
                    .iter()
                    .find(|(_, v)| *v == cur)
                    .map(|(l, _)| sanitize_option_label(l))
                    .unwrap_or_else(|| sanitize_option_label(&cur));

                let app_entity = cx.entity().clone();
                let key_for_pop = key.clone();
                let opts_for_pop = options.clone();
                let cur_for_pop = cur.clone();

                let trigger = PopoverTrigger::new(
                    div()
                        .id(SharedString::from(format!("insp-cmb-trig-{key}")))
                        .h_flex()
                        .items_center()
                        .justify_between()
                        .gap_1p5()
                        .h(px(26.0))
                        .max_w(px(152.0))
                        .px_2()
                        .rounded(px(theme::RADIUS_SM))
                        .bg(theme::bg_elevated())
                        .border_1()
                        .border_color(theme::border_subtle())
                        .text_size(px(theme::FONT_CAPTION))
                        .text_color(theme::text_primary())
                        .cursor_pointer()
                        .hover(|s| s.bg(theme::bg_hover()).border_color(theme::border_strong()))
                        .child(div().truncate().child(cur_label))
                        .child(theme::lucide(
                            LucideIcon::ChevronDown,
                            12.0,
                            theme::text_muted(),
                        )),
                );

                let combo_popover = Popover::new(SharedString::from(format!("insp-cmb-pop-{key}")))
                    .anchor(Anchor::TopRight)
                    .offset(px(4.0))
                    .appearance(false)
                    .trigger(trigger)
                    .content(move |_state, _window, cx| {
                        let pop_entity = cx.entity().clone();
                        opts_for_pop.iter().fold(
                            div()
                                .v_flex()
                                .min_w(px(150.0))
                                .max_w(px(230.0))
                                .p_1()
                                .gap_0p5()
                                .rounded(px(theme::RADIUS_MD))
                                .bg(theme::bg_popover())
                                .border_1()
                                .border_color(theme::border_strong()),
                            |menu, (opt_lbl, opt_val)| {
                                let clean_lbl = sanitize_option_label(opt_lbl);
                                let selected = *opt_val == cur_for_pop;
                                let app_c = app_entity.clone();
                                let k = key_for_pop.clone();
                                let v = opt_val.clone();
                                let pop_c = pop_entity.clone();
                                menu.child(
                                    div()
                                        .id(SharedString::from(format!(
                                            "insp-cmb-opt-{key_for_pop}-{opt_val}"
                                        )))
                                        .h_flex()
                                        .items_center()
                                        .justify_between()
                                        .gap_2()
                                        .h(px(26.0))
                                        .px_2()
                                        .rounded(px(theme::RADIUS_SM))
                                        .text_xs()
                                        .cursor_pointer()
                                        .when(selected, |d| {
                                            d.bg(theme::bg_elevated())
                                                .font_medium()
                                                .text_color(theme::text_primary())
                                        })
                                        .when(!selected, |d| {
                                            d.text_color(theme::text_secondary()).hover(|s| {
                                                s.bg(theme::bg_hover())
                                                    .text_color(theme::text_primary())
                                            })
                                        })
                                        .on_click(move |_, window, cx| {
                                            app_c.update(cx, |this, cx| {
                                                this.set_inspected_scene_property(
                                                    k.clone(),
                                                    ScenePropertyValue::String(v.clone()),
                                                    false,
                                                    cx,
                                                );
                                            });
                                            pop_c.update(cx, |s, cx| s.dismiss(window, cx));
                                        })
                                        .child(div().truncate().child(clean_lbl))
                                        .when(selected, |d| {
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

                col = col.child(
                    div()
                        .h_flex()
                        .items_center()
                        .justify_between()
                        .gap_3()
                        .child(
                            div()
                                .text_size(px(theme::FONT_BODY_SM))
                                .text_color(theme::text_secondary())
                                .truncate()
                                .flex_1()
                                .child(label),
                        )
                        .child(combo_popover),
                );
            }
            ProjectPropertyKind::Text { .. } => {
                if let Some(input_state) = app.scene_text_inputs.get(&key) {
                    col = col.child(
                        div()
                            .v_flex()
                            .gap_1()
                            .child(
                                div()
                                    .text_size(px(theme::FONT_BODY_SM))
                                    .text_color(theme::text_secondary())
                                    .truncate()
                                    .child(label),
                            )
                            .child(
                                div()
                                    .px_2()
                                    .py_0p5()
                                    .rounded(px(theme::RADIUS_SM))
                                    .bg(theme::bg_input())
                                    .border_1()
                                    .border_color(theme::border_subtle())
                                    .child(Input::new(input_state).small().appearance(false)),
                            ),
                    );
                }
            }
        }
    }

    col
}

/// Renders Video playback controls inside the Inspector (`Speed`, `Mute`, `Volume`).
pub fn render_video_properties(
    app: &VitrailApp,
    speed: f32,
    muted: bool,
    volume: f32,
    cx: &mut Context<VitrailApp>,
) -> impl IntoElement + use<> {
    let mono = theme::mono_font(cx);
    div()
        .v_flex()
        .gap_3()
        .child(
            div()
                .v_flex()
                .gap_1()
                .child(
                    div()
                        .h_flex()
                        .justify_between()
                        .items_center()
                        .child(
                            div()
                                .text_size(px(theme::FONT_BODY_SM))
                                .text_color(theme::text_secondary())
                                .child("Playback Speed"),
                        )
                        .child(
                            div()
                                .font_family(mono.clone())
                                .text_size(px(theme::FONT_CAPTION))
                                .text_color(theme::text_primary())
                                .child(format!("{speed:.2}x")),
                        ),
                )
                .child(VitrailSlider::new(&app.speed_slider)),
        )
        .child(
            div()
                .h_flex()
                .items_center()
                .justify_between()
                .child(
                    div()
                        .h_flex()
                        .items_center()
                        .gap_1p5()
                        .child(theme::lucide(
                            if muted {
                                LucideIcon::VolumeX
                            } else {
                                LucideIcon::Volume2
                            },
                            theme::ICON_SM,
                            theme::text_muted(),
                        ))
                        .child(
                            div()
                                .text_size(px(theme::FONT_BODY_SM))
                                .text_color(theme::text_secondary())
                                .child("Mute Audio"),
                        ),
                )
                .child(
                    VitrailSwitch::new("insp-video-mute")
                        .checked(muted)
                        .on_change(cx.listener(|this, checked, _, cx| {
                            this.set_inspected_video_muted(*checked, cx);
                        })),
                ),
        )
        .child(
            div()
                .v_flex()
                .gap_1()
                .when(muted, |d| d.opacity(0.45))
                .child(
                    div()
                        .h_flex()
                        .justify_between()
                        .items_center()
                        .child(
                            div()
                                .text_size(px(theme::FONT_BODY_SM))
                                .text_color(theme::text_secondary())
                                .child("Volume"),
                        )
                        .child(
                            div()
                                .font_family(mono)
                                .text_size(px(theme::FONT_CAPTION))
                                .text_color(theme::text_primary())
                                .child(format!("{}%", (volume * 100.0).round() as u32)),
                        ),
                )
                .child(VitrailSlider::new(&app.volume_slider)),
        )
}
