use gpui_kit::assets::IconName as LucideIcon;
use gpui_kit::component::{Icon, Theme, ThemeMode};
use gpui_kit::*;

/// Layout dimensions
pub const SIDEBAR_WIDTH: f32 = 220.0;
pub const INSPECTOR_WIDTH: f32 = 330.0;
pub const INSPECTOR_INSET: f32 = 12.0;
pub const GALLERY_PADDING: f32 = 20.0;
pub const GRID_GAP: f32 = 14.0;
pub const MIN_CARD_WIDTH: f32 = 236.0;

/// Radii
pub const RADIUS_SM: f32 = 6.0;
pub const RADIUS_MD: f32 = 10.0;
pub const RADIUS_CARD: f32 = 12.0;
pub const RADIUS_INSPECTOR: f32 = 16.0;

/// Default ambient glow accent when no dominant thumbnail color is available.
pub const AMBIENT_FALLBACK_RGB: u32 = 0x7C3AED;

/// Layered obsidian surfaces
#[inline]
pub fn bg_canvas() -> Hsla {
    rgb(0x0A0B0E).into()
}

#[inline]
pub fn bg_rail() -> Hsla {
    rgb(0x0F1116).into()
}

#[inline]
pub fn bg_inspector() -> Hsla {
    rgba(0x13151BF5).into()
}

#[inline]
pub fn bg_popover() -> Hsla {
    rgba(0x14171FFA).into()
}

#[inline]
pub fn bg_elevated() -> Hsla {
    rgb(0x1B1E26).into()
}

#[inline]
pub fn bg_hover() -> Hsla {
    rgb(0x232732).into()
}

#[inline]
pub fn bg_input() -> Hsla {
    rgba(0x161922E6).into()
}

/// Borders and specular edges
#[inline]
pub fn border_subtle() -> Hsla {
    rgba(0xFFFFFF0F).into() // ~6% white
}

#[inline]
pub fn border_medium() -> Hsla {
    rgba(0xFFFFFF1A).into() // ~10% white
}

#[inline]
pub fn border_strong() -> Hsla {
    rgba(0xFFFFFF24).into() // ~14% white
}

#[inline]
pub fn selection_ring() -> Hsla {
    rgba(0xFFFFFFE6).into() // 90% white
}

/// Typography
#[inline]
pub fn text_primary() -> Hsla {
    rgb(0xF2F4F8).into()
}

#[inline]
pub fn text_secondary() -> Hsla {
    rgb(0x8E95A5).into()
}

#[inline]
pub fn text_muted() -> Hsla {
    rgb(0x5B6270).into()
}

/// High-contrast monochrome primary CTA (Linear / Raycast pill)
#[inline]
pub fn cta_primary_bg() -> Hsla {
    rgb(0xF4F5F8).into()
}

#[inline]
pub fn cta_primary_hover() -> Hsla {
    rgb(0xE4E7EE).into()
}

#[inline]
pub fn cta_primary_text() -> Hsla {
    rgb(0x0A0B0E).into()
}

/// Semantic statuses
#[inline]
pub fn status_ok() -> Hsla {
    rgb(0x34D399).into()
}

#[inline]
pub fn status_warn() -> Hsla {
    rgb(0xF59E0B).into()
}

#[inline]
pub fn status_err() -> Hsla {
    rgb(0xF87171).into()
}

#[inline]
pub fn favorite_heart() -> Hsla {
    rgb(0xFB7185).into()
}

/// Frosted dark badge pill over thumbnails
#[inline]
pub fn pill_frosted_bg() -> Hsla {
    rgba(0x0F1116B8).into() // ~72% opacity
}

/// Smoked glass veil for NSFW / Mature blurred cards
#[inline]
pub fn nsfw_veil_bg() -> Hsla {
    rgba(0x13151BF0).into()
}

/// Convert `0x00RRGGBB` to GPUI `Hsla`.
#[inline]
pub fn rgb_u32_to_hsla(color: u32) -> Hsla {
    rgb(color & 0x00FF_FFFF).into()
}

/// Convert normalized `[0.0..=1.0; 3]` RGB to GPUI `Hsla`.
#[inline]
pub fn rgb_f32_to_hsla(c: [f32; 3]) -> Hsla {
    Rgba {
        r: c[0].clamp(0.0, 1.0),
        g: c[1].clamp(0.0, 1.0),
        b: c[2].clamp(0.0, 1.0),
        a: 1.0,
    }
    .into()
}

/// Convert GPUI `Hsla` back to normalized `[0.0..=1.0; 3]` RGB.
#[inline]
pub fn hsla_to_rgb_f32(color: Hsla) -> [f32; 3] {
    let rgba_col: Rgba = color.into();
    [
        rgba_col.r.clamp(0.0, 1.0),
        rgba_col.g.clamp(0.0, 1.0),
        rgba_col.b.clamp(0.0, 1.0),
    ]
}

/// Subtle bottom vignette over 16:9 wallpaper cards (`transparent` -> `rgba(10,11,14,0.88)`).
pub fn card_vignette_bg() -> Background {
    linear_gradient(
        180.0,
        linear_color_stop(rgba(0x0A0B0E00), 0.0),
        linear_color_stop(rgba(0x0A0B0EE0), 1.0),
    )
}

/// Subtle ambient glow gradient behind the Inspector hero preview.
pub fn ambient_glow_bg(dominant_rgb: Option<u32>) -> Background {
    let base = rgb_u32_to_hsla(dominant_rgb.unwrap_or(AMBIENT_FALLBACK_RGB));
    linear_gradient(
        180.0,
        linear_color_stop(base.opacity(0.16), 0.0),
        linear_color_stop(base.opacity(0.0), 1.0),
    )
}

/// Renders a crisp monochrome Lucide icon at exact size and color.
pub fn lucide(name: LucideIcon, size_px: f32, color: Hsla) -> Icon {
    Icon::new(name)
        .w(px(size_px))
        .h(px(size_px))
        .text_color(color)
}

/// Faceted stained-glass prism "V" ("Vitrail") brand mark SVG (optical small-size mono variant).
pub const VITRAIL_LOGO_SVG: &[u8] = br#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 512 512" fill="none"><path d="M 60 104 L 166 104 L 242 235.6 L 189 327.4 Z" fill="currentColor" fill-opacity="0.90"/><path d="M 346 104 L 452 104 L 323 327.4 L 270 235.6 Z" fill="currentColor" fill-opacity="0.64"/><path d="M 256 247.4 L 309 339.2 L 256 431.0 L 203 339.2 Z" fill="currentColor" fill-opacity="0.78"/><path d="M 256 73.5 L 311 128.5 L 256 223.8 L 201 128.5 Z" fill="currentColor"/></svg>"#;

pub fn brand_logo(size_px: f32, color: Hsla) -> Icon {
    Icon::default()
        .data(VITRAIL_LOGO_SVG)
        .w(px(size_px))
        .h(px(size_px))
        .text_color(color)
}

/// Installs Vitrail's high-contrast obsidian dark palette into `gpui-component`'s global Theme
/// so built-in `Input`, `Slider`, `Switch`, `Popover`, and `ColorPicker` controls blend natively.
pub fn install_vitrail_theme(cx: &mut App) {
    Theme::change(ThemeMode::Dark, None, cx);
    Theme::update(cx, |theme| {
        theme.radius = px(RADIUS_MD);
        theme.radius_lg = px(RADIUS_INSPECTOR);
        theme.focus_ring = false;

        let c = &mut theme.colors;
        c.background = bg_canvas();
        c.foreground = text_primary();
        c.muted = bg_elevated();
        c.muted_foreground = text_secondary();
        c.border = border_subtle();
        c.input = border_strong();
        c.ring = border_strong();
        c.caret = text_primary();
        c.selection = rgba(0xFFFFFF26).into();

        c.sidebar = bg_rail();
        c.sidebar_foreground = text_primary();
        c.sidebar_border = border_subtle();
        c.sidebar_accent = bg_elevated();
        c.sidebar_accent_foreground = text_primary();

        c.popover = bg_popover();
        c.popover_foreground = text_primary();

        c.primary = cta_primary_bg();
        c.primary_hover = cta_primary_hover();
        c.primary_active = rgb(0xD8DCE6).into();
        c.primary_foreground = cta_primary_text();

        c.secondary = bg_elevated();
        c.secondary_hover = bg_hover();
        c.secondary_active = rgb(0x2B303E).into();
        c.secondary_foreground = text_primary();

        c.accent = bg_hover();
        c.accent_foreground = text_primary();

        c.button = bg_elevated();
        c.button_hover = bg_hover();
        c.button_active = rgb(0x2B303E).into();
        c.button_foreground = text_primary();
        c.button_primary = cta_primary_bg();
        c.button_primary_hover = cta_primary_hover();
        c.button_primary_active = rgb(0xD8DCE6).into();
        c.button_primary_foreground = cta_primary_text();

        c.slider_bar = cta_primary_bg();
        c.slider_thumb = cta_primary_bg();
        c.switch = rgb(0x272B36).into();
        c.switch_thumb = cta_primary_bg();

        c.success = status_ok();
        c.success_foreground = cta_primary_text();
        c.warning = status_warn();
        c.warning_foreground = cta_primary_text();
        c.danger = status_err();
        c.danger_foreground = cta_primary_text();

        c.scrollbar = rgba(0x00000000).into();
        c.scrollbar_thumb = rgba(0xFFFFFF22).into();
        c.scrollbar_thumb_hover = rgba(0xFFFFFF40).into();
    });
}
