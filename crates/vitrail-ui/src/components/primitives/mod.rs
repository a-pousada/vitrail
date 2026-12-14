use crate::theme;
use gpui_kit::assets::IconName as LucideIcon;
use gpui_kit::base::{
    LogicalStyledExt as _, Slider as BaseSlider, SliderIndicator, SliderThumb, SliderTrack,
    Switch as BaseSwitch, SwitchThumb, SwitchTrack,
};
use gpui_kit::component::StyledExt as _;
use gpui_kit::component::slider::SliderState;
use gpui_kit::component::tooltip::Tooltip;
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use std::rc::Rc;
use vitrail_steam::WorkshopWallpaperType;

/// Builds a styled `Tooltip` closure for `StatefulInteractiveElement::tooltip`.
pub fn tooltip_fn(
    text: impl Into<SharedString>,
) -> impl Fn(&mut Window, &mut App) -> AnyView + 'static {
    let text: SharedString = text.into();
    move |window, cx| Tooltip::new(text.clone()).build(window, cx)
}

pub type ClickHandler = Rc<dyn Fn(&ClickEvent, &mut Window, &mut App)>;
pub type BoolChangeHandler = Rc<dyn Fn(&bool, &mut Window, &mut App)>;

#[allow(dead_code)]
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum ButtonVariant {
    Primary,
    Secondary,
    Ghost,
    Danger,
    Accent,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum ButtonSize {
    Sm,
    Md,
    Lg,
}

impl ButtonSize {
    fn height_px(self) -> f32 {
        match self {
            Self::Sm => 26.0,
            Self::Md => 30.0,
            Self::Lg => 36.0,
        }
    }

    fn icon_px(self) -> f32 {
        match self {
            Self::Sm => theme::ICON_XS,
            Self::Md => theme::ICON_SM,
            Self::Lg => theme::ICON_SM,
        }
    }
}

/// Swiss Brutalist rectangular button (`RADIUS_SM = 3px`) with consistent hover, active, and disabled states.
#[derive(IntoElement)]
pub struct VitrailButton {
    id: SharedString,
    label: SharedString,
    variant: ButtonVariant,
    size: ButtonSize,
    icon: Option<LucideIcon>,
    disabled: bool,
    full_width: bool,
    mono: bool,
    tooltip: Option<SharedString>,
    on_click: Option<ClickHandler>,
}

impl VitrailButton {
    pub fn new(id: impl Into<SharedString>, label: impl Into<SharedString>) -> Self {
        Self {
            id: id.into(),
            label: label.into(),
            variant: ButtonVariant::Secondary,
            size: ButtonSize::Md,
            icon: None,
            disabled: false,
            full_width: false,
            mono: false,
            tooltip: None,
            on_click: None,
        }
    }

    pub fn variant(mut self, variant: ButtonVariant) -> Self {
        self.variant = variant;
        self
    }

    pub fn size(mut self, size: ButtonSize) -> Self {
        self.size = size;
        self
    }

    pub fn icon(mut self, icon: LucideIcon) -> Self {
        self.icon = Some(icon);
        self
    }

    pub fn disabled(mut self, disabled: bool) -> Self {
        self.disabled = disabled;
        self
    }

    pub fn full_width(mut self, full: bool) -> Self {
        self.full_width = full;
        self
    }

    #[allow(dead_code)]
    pub fn mono(mut self) -> Self {
        self.mono = true;
        self
    }

    #[allow(dead_code)]
    pub fn rounded_md(self) -> Self {
        self
    }

    #[allow(dead_code)]
    pub fn tooltip(mut self, tooltip: impl Into<SharedString>) -> Self {
        self.tooltip = Some(tooltip.into());
        self
    }

    pub fn on_click(
        mut self,
        handler: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
    ) -> Self {
        self.on_click = Some(Rc::new(handler));
        self
    }
}

impl RenderOnce for VitrailButton {
    fn render(self, _window: &mut Window, cx: &mut App) -> impl IntoElement {
        let h_px = self.size.height_px();
        let icon_px = self.size.icon_px();
        let disabled = self.disabled;
        let mono_family = theme::mono_font(cx);

        let (bg, hover_bg, border_col, text_col) = match self.variant {
            ButtonVariant::Primary => (
                theme::cta_primary_bg(),
                theme::cta_primary_hover(),
                theme::cta_primary_bg(),
                theme::cta_primary_text(),
            ),
            ButtonVariant::Secondary => (
                theme::bg_elevated(),
                theme::bg_hover(),
                theme::border_subtle(),
                theme::text_primary(),
            ),
            ButtonVariant::Ghost => (
                transparent_black(),
                theme::bg_hover(),
                transparent_black(),
                theme::text_secondary(),
            ),
            ButtonVariant::Danger => (
                theme::tint_bg(theme::status_err()),
                theme::status_err().opacity(0.22),
                theme::tint_border(theme::status_err()),
                theme::status_err(),
            ),
            ButtonVariant::Accent => (
                theme::tint_bg(theme::accent_cobalt()),
                theme::accent_cobalt().opacity(0.22),
                theme::tint_border(theme::accent_cobalt()),
                theme::accent_cobalt(),
            ),
        };

        let variant = self.variant;
        let on_click = self.on_click;
        div()
            .id(self.id)
            .h(px(h_px))
            .when(self.full_width, |d| d.w_full())
            .when(self.size == ButtonSize::Sm, |d| d.px_2p5())
            .when(self.size != ButtonSize::Sm, |d| d.px_3())
            .rounded(px(theme::RADIUS_SM))
            .h_flex()
            .items_center()
            .justify_center()
            .gap_1p5()
            .text_size(px(theme::FONT_BODY_SM))
            .when(self.mono, |d| d.font_family(mono_family))
            .when(variant == ButtonVariant::Primary, |d| d.font_semibold())
            .when(variant != ButtonVariant::Primary, |d| d.font_medium())
            .bg(bg)
            .text_color(text_col)
            .when(variant != ButtonVariant::Ghost, |d| {
                d.border_1().border_color(border_col)
            })
            .when(disabled, |d| d.opacity(0.42).cursor_not_allowed())
            .when(!disabled, |d| {
                d.cursor_pointer()
                    .hover(move |s| {
                        if variant == ButtonVariant::Ghost {
                            s.bg(hover_bg).text_color(theme::text_primary())
                        } else if variant == ButtonVariant::Secondary {
                            s.bg(hover_bg).border_color(theme::border_strong())
                        } else {
                            s.bg(hover_bg)
                        }
                    })
                    .active(|s| s.bg(theme::bg_active()))
                    .when_some(on_click, |d, handler| {
                        d.on_click(move |ev, window, cx| handler(ev, window, cx))
                    })
            })
            .when_some(self.tooltip, |d, tip| d.tooltip(tooltip_fn(tip)))
            .when_some(self.icon, |d, ic| {
                d.child(theme::lucide(ic, icon_px, text_col))
            })
            .child(self.label)
    }
}

/// Square architectural icon-only button (`RADIUS_SM = 3px`) enforcing a tooltip and disabled state.
#[derive(IntoElement)]
pub struct IconButton {
    id: SharedString,
    icon: LucideIcon,
    tooltip: SharedString,
    size_px: f32,
    icon_px: f32,
    active: bool,
    disabled: bool,
    frosted: bool,
    accent_color: Option<Hsla>,
    on_click: Option<ClickHandler>,
}

impl IconButton {
    pub fn new(
        id: impl Into<SharedString>,
        icon: LucideIcon,
        tooltip: impl Into<SharedString>,
    ) -> Self {
        Self {
            id: id.into(),
            icon,
            tooltip: tooltip.into(),
            size_px: 28.0,
            icon_px: theme::ICON_SM,
            active: false,
            disabled: false,
            frosted: false,
            accent_color: None,
            on_click: None,
        }
    }

    pub fn size(mut self, size_px: f32, icon_px: f32) -> Self {
        self.size_px = size_px;
        self.icon_px = icon_px;
        self
    }

    pub fn active(mut self, active: bool) -> Self {
        self.active = active;
        self
    }

    pub fn disabled(mut self, disabled: bool) -> Self {
        self.disabled = disabled;
        self
    }

    #[allow(dead_code)]
    pub fn rounded_full(self) -> Self {
        // Retained as a compatibility no-op: Swiss Brutalist controls always use dry RADIUS_SM.
        self
    }

    pub fn frosted(mut self) -> Self {
        self.frosted = true;
        self
    }

    pub fn accent(mut self, color: Hsla) -> Self {
        self.accent_color = Some(color);
        self
    }

    pub fn on_click(
        mut self,
        handler: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
    ) -> Self {
        self.on_click = Some(Rc::new(handler));
        self
    }
}

impl RenderOnce for IconButton {
    fn render(self, _window: &mut Window, _cx: &mut App) -> impl IntoElement {
        let disabled = self.disabled;
        let accent = self.accent_color;

        let (bg, border_col, icon_col) = if self.active {
            if let Some(acc) = accent {
                (theme::tint_bg(acc), theme::tint_border(acc), acc)
            } else {
                (
                    theme::tint_bg(theme::accent_cobalt()),
                    theme::tint_border(theme::accent_cobalt()),
                    theme::accent_cobalt(),
                )
            }
        } else if self.frosted {
            (
                theme::pill_frosted_bg(),
                theme::border_subtle(),
                accent.unwrap_or_else(theme::text_primary),
            )
        } else {
            (
                theme::bg_elevated(),
                theme::border_subtle(),
                accent.unwrap_or_else(theme::text_secondary),
            )
        };

        let on_click = self.on_click;
        div()
            .id(self.id)
            .flex()
            .items_center()
            .justify_center()
            .w(px(self.size_px))
            .h(px(self.size_px))
            .rounded(px(theme::RADIUS_SM))
            .bg(bg)
            .border_1()
            .border_color(border_col)
            .when(disabled, |d| d.opacity(0.42).cursor_not_allowed())
            .when(!disabled, |d| {
                d.cursor_pointer()
                    .hover(|s| s.bg(theme::bg_hover()).border_color(theme::border_strong()))
                    .active(|s| s.bg(theme::bg_active()))
                    .when_some(on_click, |d, handler| {
                        d.on_click(move |ev, window, cx| handler(ev, window, cx))
                    })
            })
            .tooltip(tooltip_fn(self.tooltip))
            .child(theme::lucide(self.icon, self.icon_px, icon_col))
    }
}

/// Option descriptor for `segmented_control`.
pub struct SegmentedItem<T> {
    pub id: SharedString,
    pub value: T,
    pub label: SharedString,
    pub icon: Option<LucideIcon>,
}

/// Rectangular Swiss segmented control (`#16161A` track, inverted `#F4F4F5`/`#09090B` active segment).
pub fn segmented_control<T: Clone + PartialEq + 'static>(
    items: Vec<SegmentedItem<T>>,
    current: &T,
    height_px: f32,
    on_select: impl Fn(T, &mut Window, &mut App) + 'static,
) -> impl IntoElement {
    let cb = Rc::new(on_select);
    items.into_iter().fold(
        div()
            .h_flex()
            .p(px(2.0))
            .gap_0p5()
            .rounded(px(theme::RADIUS_SM))
            .bg(theme::bg_elevated())
            .border_1()
            .border_color(theme::border_subtle()),
        |track, item| {
            let active = &item.value == current;
            let val = item.value;
            let cb_clone = Rc::clone(&cb);
            let text_col = if active {
                theme::cta_primary_text()
            } else {
                theme::text_secondary()
            };
            track.child(
                div()
                    .id(item.id)
                    .h(px(height_px))
                    .px_2p5()
                    .rounded(px(theme::RADIUS_XS))
                    .h_flex()
                    .items_center()
                    .justify_center()
                    .gap_1()
                    .text_size(px(theme::FONT_CAPTION))
                    .cursor_pointer()
                    .when(active, |d| {
                        d.bg(theme::cta_primary_bg())
                            .font_semibold()
                            .text_color(theme::cta_primary_text())
                    })
                    .when(!active, |d| {
                        d.text_color(theme::text_secondary())
                            .hover(|s| s.bg(theme::bg_hover()).text_color(theme::text_primary()))
                    })
                    .on_click(move |_, window, cx| cb_clone(val.clone(), window, cx))
                    .when_some(item.icon, |d, ic| {
                        d.child(theme::lucide(ic, theme::ICON_XS, text_col))
                    })
                    .child(item.label),
            )
        },
    )
}

/// Dry rectangular toggle switch (`#2563EB` cobalt ON, `#16161A` + `1px #27272A` OFF, `3px` radius).
#[derive(IntoElement)]
pub struct VitrailSwitch {
    id: SharedString,
    checked: bool,
    disabled: bool,
    on_change: Option<BoolChangeHandler>,
}

impl VitrailSwitch {
    pub fn new(id: impl Into<SharedString>) -> Self {
        Self {
            id: id.into(),
            checked: false,
            disabled: false,
            on_change: None,
        }
    }

    pub fn checked(mut self, checked: bool) -> Self {
        self.checked = checked;
        self
    }

    #[allow(dead_code)]
    pub fn disabled(mut self, disabled: bool) -> Self {
        self.disabled = disabled;
        self
    }

    pub fn on_change(mut self, handler: impl Fn(&bool, &mut Window, &mut App) + 'static) -> Self {
        self.on_change = Some(Rc::new(handler));
        self
    }
}

impl RenderOnce for VitrailSwitch {
    fn render(self, _window: &mut Window, _cx: &mut App) -> impl IntoElement {
        let checked = self.checked;
        let disabled = self.disabled;
        let on_change = self.on_change;
        let track_bg = if checked {
            theme::accent_cobalt_fill()
        } else {
            theme::bg_elevated()
        };
        let track_border = if checked {
            theme::accent_cobalt_fill()
        } else {
            theme::border_medium()
        };

        BaseSwitch::new(self.id.clone())
            .checked(checked)
            .disabled(disabled)
            .when_some(on_change, |sw, cb| {
                sw.on_change(move |next, _, window, cx| cb(&next, window, cx))
            })
            .h_flex()
            .items_center()
            .when(disabled, |d| d.opacity(0.42).cursor_not_allowed())
            .when(!disabled, |d| d.cursor_pointer())
            .child(
                SwitchTrack::new(SharedString::from(format!("{}-track", self.id)))
                    .checked(checked)
                    .disabled(disabled)
                    .w(px(30.0))
                    .h(px(16.0))
                    .flex_shrink_0()
                    .rounded(px(theme::RADIUS_SM))
                    .bg(track_bg)
                    .border_1()
                    .border_color(track_border)
                    .p(px(1.0))
                    .flex()
                    .items_center()
                    .when(checked, |d| d.justify_end())
                    .when(!checked, |d| d.justify_start())
                    .child(
                        SwitchThumb::new(checked)
                            .w(px(12.0))
                            .h(px(12.0))
                            .rounded(px(theme::RADIUS_XS))
                            .bg(theme::text_primary()),
                    ),
            )
    }
}

/// Swiss Brutalist slider: 2px `#27272A` track, `#F4F4F5` active bar, `6x14px` vertical rectangular thumb (`1px` radius).
#[derive(IntoElement)]
pub struct VitrailSlider {
    state: Entity<SliderState>,
    disabled: bool,
}

impl VitrailSlider {
    pub fn new(state: &Entity<SliderState>) -> Self {
        Self {
            state: state.clone(),
            disabled: false,
        }
    }

    #[allow(dead_code)]
    pub fn disabled(mut self, disabled: bool) -> Self {
        self.disabled = disabled;
        self
    }
}

impl RenderOnce for VitrailSlider {
    fn render(self, _window: &mut Window, cx: &mut App) -> impl IntoElement {
        let percentage = self.state.read(cx).percentage();
        let bar_start = relative(percentage.start);
        let bar_end = relative(1.0 - percentage.end);
        let thumb_pos = relative(percentage.end);

        BaseSlider::new(&self.state)
            .axis(Axis::Horizontal)
            .disabled(self.disabled)
            .flex()
            .flex_1()
            .w_full()
            .items_center()
            .justify_center()
            .when(self.disabled, |d| d.opacity(0.42))
            .child(
                SliderTrack::new(&self.state)
                    .axis(Axis::Horizontal)
                    .disabled(self.disabled)
                    .flex()
                    .items_center()
                    .h(px(18.0))
                    .w_full()
                    .flex_shrink_0()
                    .cursor_pointer()
                    .child(
                        SliderIndicator::new(&self.state)
                            .relative()
                            .w_full()
                            .h(px(2.0))
                            .rounded(px(theme::RADIUS_MICRO))
                            .bg(theme::border_medium())
                            .child(
                                div()
                                    .absolute()
                                    .h_full()
                                    .inset_s(bar_start, cx)
                                    .inset_e(bar_end, cx)
                                    .rounded(px(theme::RADIUS_MICRO))
                                    .bg(theme::text_primary()),
                            )
                            .child(
                                SliderThumb::new(&self.state)
                                    .axis(Axis::Horizontal)
                                    .start(false)
                                    .disabled(self.disabled)
                                    .absolute()
                                    .top(px(-6.0))
                                    .inset_s(thumb_pos, cx)
                                    .ms(px(-3.0), cx)
                                    .w(px(6.0))
                                    .h(px(14.0))
                                    .rounded(px(theme::RADIUS_MICRO))
                                    .bg(theme::text_primary())
                                    .hover(|s| s.bg(theme::accent_cobalt())),
                            ),
                    ),
            )
    }
}

/// Canonical Lucide icon for each wallpaper media type.
#[allow(dead_code)]
pub fn media_icon(kind: WorkshopWallpaperType) -> LucideIcon {
    match kind {
        WorkshopWallpaperType::Scene => LucideIcon::Layers,
        WorkshopWallpaperType::Video => LucideIcon::Film,
        WorkshopWallpaperType::Web => LucideIcon::Globe,
        WorkshopWallpaperType::Application | WorkshopWallpaperType::Unknown => LucideIcon::Gem,
    }
}

/// Short display label for each wallpaper media type.
#[allow(dead_code)]
pub fn media_label(kind: WorkshopWallpaperType) -> &'static str {
    match kind {
        WorkshopWallpaperType::Scene => "Scene",
        WorkshopWallpaperType::Video => "Video",
        WorkshopWallpaperType::Web => "Web",
        WorkshopWallpaperType::Application => "App",
        WorkshopWallpaperType::Unknown => "Other",
    }
}

/// Uppercase technical label for contact-sheet monospace metadata (`SCENE`, `VIDEO`, `WEB`).
pub fn media_label_upper(kind: WorkshopWallpaperType) -> &'static str {
    match kind {
        WorkshopWallpaperType::Scene => "SCENE",
        WorkshopWallpaperType::Video => "VIDEO",
        WorkshopWallpaperType::Web => "WEB",
        WorkshopWallpaperType::Application => "APP",
        WorkshopWallpaperType::Unknown => "OTHER",
    }
}

/// Rectangular technical badge for wallpaper media types (used in Workshop / secondary views).
#[allow(dead_code)]
pub fn media_badge(kind: WorkshopWallpaperType, frosted: bool) -> impl IntoElement {
    let accent = theme::media_accent(kind);
    let bg = if frosted {
        theme::pill_frosted_bg()
    } else {
        theme::bg_elevated()
    };
    let border = if frosted {
        theme::border_subtle()
    } else {
        theme::tint_border(accent)
    };
    div()
        .h_flex()
        .items_center()
        .gap_1()
        .px_1p5()
        .py_0p5()
        .rounded(px(theme::RADIUS_XS))
        .bg(bg)
        .border_1()
        .border_color(border)
        .text_size(px(10.0))
        .font_medium()
        .text_color(theme::text_primary())
        .child(theme::lucide(media_icon(kind), theme::ICON_XS, accent))
        .child(media_label_upper(kind))
}

/// Standardized uppercase section header with optional icon, rectangular count badge, and right-aligned action.
pub fn section_header(
    title: impl Into<SharedString>,
    icon: Option<LucideIcon>,
    count: Option<usize>,
    right_action: Option<AnyElement>,
) -> impl IntoElement {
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
                .when_some(icon, |d, ic| {
                    d.child(theme::lucide(ic, theme::ICON_XS, theme::text_muted()))
                })
                .child(
                    div()
                        .text_size(px(theme::FONT_CAPTION))
                        .font_semibold()
                        .text_color(theme::text_muted())
                        .child(title.into()),
                )
                .when_some(count, |d, cnt| {
                    d.child(
                        div()
                            .px_1p5()
                            .rounded(px(theme::RADIUS_XS))
                            .bg(theme::bg_elevated())
                            .border_1()
                            .border_color(theme::border_subtle())
                            .text_size(px(theme::FONT_CAPTION))
                            .text_color(theme::text_secondary())
                            .child(cnt.to_string()),
                    )
                }),
        )
        .when_some(right_action, |d, action| d.child(action))
}

#[allow(dead_code)]
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum NoticeTone {
    Info,
    Success,
    Warning,
    Error,
    Preview,
}

impl NoticeTone {
    fn palette(self) -> (LucideIcon, Hsla) {
        match self {
            Self::Info => (LucideIcon::Info, theme::text_secondary()),
            Self::Success => (LucideIcon::CircleCheck, theme::status_ok()),
            Self::Warning => (LucideIcon::TriangleAlert, theme::status_warn()),
            Self::Error => (LucideIcon::CircleX, theme::status_err()),
            Self::Preview => (LucideIcon::Eye, theme::status_preview()),
        }
    }
}

/// Unified inline notice banner with semantic icon, message, optional actions, and optional dismiss.
pub fn notice_banner(
    tone: NoticeTone,
    message: impl Into<SharedString>,
    actions: Vec<AnyElement>,
    dismiss_id: Option<&'static str>,
    on_dismiss: Option<ClickHandler>,
) -> impl IntoElement {
    let (icon, accent) = tone.palette();
    let is_tinted = tone != NoticeTone::Info;
    let bg = if is_tinted {
        theme::tint_bg(accent)
    } else {
        theme::bg_elevated()
    };
    let border = if is_tinted {
        theme::tint_border(accent)
    } else {
        theme::border_subtle()
    };

    let mut row = div()
        .h_flex()
        .items_center()
        .justify_between()
        .gap_3()
        .px_3()
        .py_2()
        .rounded(px(theme::RADIUS_MD))
        .bg(bg)
        .border_1()
        .border_color(border)
        .child(
            div()
                .h_flex()
                .items_center()
                .gap_2()
                .flex_1()
                .min_w_0()
                .child(theme::lucide(icon, theme::ICON_SM, accent))
                .child(
                    div()
                        .text_size(px(theme::FONT_BODY_SM))
                        .text_color(if tone == NoticeTone::Error {
                            theme::status_err()
                        } else {
                            theme::text_primary()
                        })
                        .truncate()
                        .child(message.into()),
                ),
        );

    if !actions.is_empty() || on_dismiss.is_some() {
        let mut right = div().h_flex().items_center().gap_1p5().flex_shrink_0();
        for act in actions {
            right = right.child(act);
        }
        if let (Some(did), Some(cb)) = (dismiss_id, on_dismiss) {
            right = right.child(
                IconButton::new(did, LucideIcon::X, "Dismiss")
                    .size(24.0, theme::ICON_XS)
                    .on_click(move |ev, window, cx| cb(ev, window, cx)),
            );
        }
        row = row.child(right);
    }

    row
}

/// Centered empty / offline state with architectural icon frame, title, description, and optional actions.
pub fn empty_state(
    icon: LucideIcon,
    title: impl Into<SharedString>,
    description: impl Into<SharedString>,
    actions: Vec<AnyElement>,
) -> impl IntoElement {
    div()
        .v_flex()
        .flex_1()
        .size_full()
        .items_center()
        .justify_center()
        .p_6()
        .gap_3()
        .child(
            div()
                .w(px(52.0))
                .h(px(52.0))
                .rounded(px(theme::RADIUS_MD))
                .bg(theme::bg_elevated())
                .border_1()
                .border_color(theme::border_subtle())
                .flex()
                .items_center()
                .justify_center()
                .child(theme::lucide(icon, theme::ICON_XL, theme::text_muted())),
        )
        .child(
            div()
                .text_size(px(theme::FONT_TITLE_SM))
                .font_semibold()
                .text_color(theme::text_primary())
                .text_center()
                .child(title.into()),
        )
        .child(
            div()
                .max_w(px(360.0))
                .text_size(px(theme::FONT_BODY_SM))
                .text_color(theme::text_secondary())
                .text_center()
                .child(description.into()),
        )
        .when(!actions.is_empty(), |d| {
            let mut row = div().h_flex().items_center().gap_2().pt_1();
            for act in actions {
                row = row.child(act);
            }
            d.child(row)
        })
}

/// Styled monospace keyboard shortcut keycap (`/` / `Space` / `Enter` / `Esc`).
pub fn keycap(label: impl Into<SharedString>) -> impl IntoElement {
    div()
        .h(px(20.0))
        .min_w(px(20.0))
        .px_1p5()
        .flex()
        .items_center()
        .justify_center()
        .rounded(px(theme::RADIUS_XS))
        .bg(theme::bg_elevated())
        .border_1()
        .border_color(theme::border_medium())
        .text_size(px(theme::FONT_CAPTION))
        .font_medium()
        .text_color(theme::text_secondary())
        .child(label.into())
}

/// Monospace variant of `keycap` with explicit resolved mono font family.
pub fn keycap_mono(label: impl Into<SharedString>, cx: &App) -> impl IntoElement {
    div()
        .h(px(20.0))
        .min_w(px(20.0))
        .px_1p5()
        .flex()
        .items_center()
        .justify_center()
        .rounded(px(theme::RADIUS_XS))
        .bg(theme::bg_elevated())
        .border_1()
        .border_color(theme::border_medium())
        .font_family(theme::mono_font(cx))
        .text_size(px(theme::FONT_CAPTION))
        .font_medium()
        .text_color(theme::text_muted())
        .child(label.into())
}

/// Compact semantic status dot + label.
pub fn status_indicator(color: Hsla, label: impl Into<SharedString>) -> impl IntoElement {
    div()
        .h_flex()
        .items_center()
        .gap_1p5()
        .child(div().w(px(6.0)).h(px(6.0)).rounded_full().bg(color))
        .child(
            div()
                .text_size(px(theme::FONT_CAPTION))
                .font_medium()
                .text_color(theme::text_secondary())
                .child(label.into()),
        )
}
