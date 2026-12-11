use gpui_kit::assets::IconName as LucideIcon;
use gpui_kit::component::{Icon, Theme, ThemeMode};
use gpui_kit::*;
use std::sync::{Arc, OnceLock};
use vitrail_steam::WorkshopWallpaperType;

/// Layout dimensions
pub const SIDEBAR_WIDTH: f32 = 220.0;
pub const SIDEBAR_COLLAPSED_WIDTH: f32 = 64.0;
pub const INSPECTOR_WIDTH: f32 = 330.0;
pub const INSPECTOR_INSET: f32 = 12.0;
pub const GALLERY_PADDING: f32 = 20.0;
pub const GRID_GAP: f32 = 14.0;
pub const MIN_CARD_WIDTH: f32 = 236.0;

/// Spacing scale (4px grid)
#[allow(dead_code)]
pub const SPACE_1: f32 = 4.0;
#[allow(dead_code)]
pub const SPACE_2: f32 = 8.0;
#[allow(dead_code)]
pub const SPACE_3: f32 = 12.0;
#[allow(dead_code)]
pub const SPACE_4: f32 = 16.0;
#[allow(dead_code)]
pub const SPACE_5: f32 = 20.0;
#[allow(dead_code)]
pub const SPACE_6: f32 = 24.0;

/// Radii
pub const RADIUS_XS: f32 = 4.0;
pub const RADIUS_SM: f32 = 6.0;
pub const RADIUS_MD: f32 = 10.0;
pub const RADIUS_CARD: f32 = 12.0;
pub const RADIUS_INSPECTOR: f32 = 16.0;

/// Icon size scale
pub const ICON_XS: f32 = 12.0;
pub const ICON_SM: f32 = 14.0;
pub const ICON_MD: f32 = 16.0;
#[allow(dead_code)]
pub const ICON_LG: f32 = 20.0;
pub const ICON_XL: f32 = 28.0;

/// Typography size scale
pub const FONT_CAPTION: f32 = 11.0;
pub const FONT_BODY_SM: f32 = 12.0;
pub const FONT_BODY: f32 = 13.0;
pub const FONT_TITLE_SM: f32 = 15.0;
#[allow(dead_code)]
pub const FONT_TITLE_LG: f32 = 18.0;

/// Default ambient glow accent when no dominant thumbnail color is available (Cathedral Cobalt).
pub const AMBIENT_FALLBACK_RGB: u32 = 0x3F6FDB;

/// Layered obsidian surfaces
#[inline]
pub fn bg_canvas() -> Hsla {
    rgb(0x090A0E).into()
}

#[inline]
pub fn bg_rail() -> Hsla {
    rgb(0x0E1016).into()
}

#[inline]
pub fn bg_inspector() -> Hsla {
    rgba(0x12151CF5).into()
}

#[inline]
pub fn bg_popover() -> Hsla {
    rgba(0x151822FA).into()
}

#[inline]
pub fn bg_elevated() -> Hsla {
    rgb(0x1A1E28).into()
}

#[inline]
pub fn bg_hover() -> Hsla {
    rgb(0x232836).into()
}

#[inline]
pub fn bg_active() -> Hsla {
    rgb(0x2C3242).into()
}

#[inline]
pub fn bg_input() -> Hsla {
    rgba(0x141720E6).into()
}

/// Borders and lead-came specular edges
#[inline]
pub fn border_subtle() -> Hsla {
    rgba(0xFFFFFF0F).into() // ~6% white
}

#[inline]
pub fn border_medium() -> Hsla {
    rgba(0xFFFFFF1C).into() // ~11% white
}

#[inline]
pub fn border_strong() -> Hsla {
    rgba(0xFFFFFF2E).into() // ~18% white
}

#[allow(dead_code)]
#[inline]
pub fn border_specular() -> Hsla {
    rgba(0xFFFFFF3D).into() // ~24% white
}

#[inline]
pub fn selection_ring() -> Hsla {
    rgba(0xFFFFFFE6).into() // 90% white
}

/// Typography (WCAG AA >= 4.5:1 verified on obsidian surfaces)
#[inline]
pub fn text_primary() -> Hsla {
    rgb(0xF2F4F8).into()
}

#[inline]
pub fn text_secondary() -> Hsla {
    rgb(0x949CAD).into()
}

#[inline]
pub fn text_muted() -> Hsla {
    rgb(0x7A8294).into()
}

/// High-contrast monochrome primary CTA pill
#[inline]
pub fn cta_primary_bg() -> Hsla {
    rgb(0xF4F6FA).into()
}

#[inline]
pub fn cta_primary_hover() -> Hsla {
    rgb(0xE4E7EE).into()
}

#[inline]
pub fn cta_primary_text() -> Hsla {
    rgb(0x090A0E).into()
}

/// Cathedral Glass Prism accents (contextual media & focus)
#[inline]
pub fn accent_cobalt() -> Hsla {
    rgb(0x6E9BFF).into()
}

#[inline]
pub fn accent_gold() -> Hsla {
    rgb(0xF2C45A).into()
}

#[inline]
pub fn accent_ruby() -> Hsla {
    rgb(0xF06A7E).into()
}

#[inline]
pub fn accent_amethyst() -> Hsla {
    rgb(0xA887E6).into()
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
pub fn status_preview() -> Hsla {
    accent_cobalt()
}

#[inline]
pub fn favorite_heart() -> Hsla {
    rgb(0xFB7185).into()
}

/// Semantic Cathedral Glass accent color per wallpaper media type.
#[inline]
pub fn media_accent(kind: WorkshopWallpaperType) -> Hsla {
    match kind {
        WorkshopWallpaperType::Scene => accent_cobalt(),
        WorkshopWallpaperType::Video => accent_ruby(),
        WorkshopWallpaperType::Web => accent_gold(),
        WorkshopWallpaperType::Application | WorkshopWallpaperType::Unknown => accent_amethyst(),
    }
}

/// Low-glare tinted badge background (14% alpha).
#[inline]
pub fn tint_bg(color: Hsla) -> Hsla {
    color.opacity(0.14)
}

/// Crisp tinted badge border (32% alpha).
#[inline]
pub fn tint_border(color: Hsla) -> Hsla {
    color.opacity(0.32)
}

/// Frosted dark badge pill over thumbnails
#[inline]
pub fn pill_frosted_bg() -> Hsla {
    rgba(0x0E1016CC).into() // ~80% opacity
}

/// Smoked glass veil for NSFW / Mature blurred cards
#[inline]
pub fn nsfw_veil_bg() -> Hsla {
    rgba(0x12151CF0).into()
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

/// Subtle bottom vignette over 16:9 wallpaper cards (`transparent` -> `rgba(9,10,14,0.88)`).
pub fn card_vignette_bg() -> Background {
    linear_gradient(
        180.0,
        linear_color_stop(rgba(0x090A0E00), 0.0),
        linear_color_stop(rgba(0x090A0EE0), 1.0),
    )
}

/// Subtle ambient glow gradient behind the Inspector hero preview.
pub fn ambient_glow_bg(dominant_rgb: Option<u32>) -> Background {
    let base = rgb_u32_to_hsla(dominant_rgb.unwrap_or(AMBIENT_FALLBACK_RGB));
    linear_gradient(
        180.0,
        linear_color_stop(base.opacity(0.18), 0.0),
        linear_color_stop(base.opacity(0.0), 1.0),
    )
}

/// Subtle stained-glass refraction rim for top edges of floating panels.
#[allow(dead_code)]
pub fn specular_top_line() -> Background {
    linear_gradient(
        90.0,
        linear_color_stop(accent_cobalt().opacity(0.45), 0.0),
        linear_color_stop(accent_ruby().opacity(0.40), 1.0),
    )
}

/// Renders a crisp monochrome Lucide icon at exact size and color.
pub fn lucide(name: LucideIcon, size_px: f32, color: Hsla) -> Icon {
    Icon::new(name)
        .w(px(size_px))
        .h(px(size_px))
        .text_color(color)
}

/// Canonical desktop / Wayland `app_id` & X11 `WM_CLASS` (matches `vitrail.desktop`).
pub const APP_ID: &str = "vitrail";
pub const APP_NAME: &str = "Vitrail";

/// Faceted stained-glass prism "V" ("Vitrail") symbolic SVG from canonical `packaging/icons/`.
pub const VITRAIL_LOGO_SVG: &[u8] = include_bytes!("../../../packaging/icons/vitrail-symbolic.svg");

/// Embedded 128x128 RGBA app icon for X11 `_NET_WM_ICON` (Wayland resolves `Icon=vitrail` via `app_id`).
pub fn window_icon_rgba() -> Option<Arc<image::RgbaImage>> {
    static WINDOW_ICON: OnceLock<Option<Arc<image::RgbaImage>>> = OnceLock::new();
    WINDOW_ICON
        .get_or_init(|| {
            let bytes = include_bytes!("../../../packaging/icons/vitrail-128.png");
            image::load_from_memory_with_format(bytes, image::ImageFormat::Png)
                .ok()
                .map(|img| Arc::new(img.into_rgba8()))
        })
        .clone()
}

/// Full-color Cathedral Glass brand mark rasterized from `assets/brand/vitrail-mark.svg`.
pub fn brand_logo_color(size_px: f32) -> impl IntoElement {
    static MARK_IMG: OnceLock<Arc<Image>> = OnceLock::new();
    let image = MARK_IMG.get_or_init(|| {
        Arc::new(Image::from_bytes(
            ImageFormat::Png,
            include_bytes!("../../../assets/brand/vitrail-mark-128.png").to_vec(),
        ))
    });
    img(Arc::clone(image))
        .w(px(size_px))
        .h(px(size_px))
        .object_fit(ObjectFit::Contain)
}

#[allow(dead_code)]
pub fn brand_logo(size_px: f32, color: Hsla) -> Icon {
    Icon::default()
        .data(VITRAIL_LOGO_SVG)
        .w(px(size_px))
        .h(px(size_px))
        .text_color(color)
}

/// Installs Vitrail's obsidian dark palette into `gpui-component`'s global Theme
/// so built-in `Input`, `Slider`, `Switch`, `Popover`, `Tooltip`, and `ColorPicker` blend natively.
pub fn install_vitrail_theme(cx: &mut App) {
    Theme::change(ThemeMode::Dark, None, cx);
    Theme::update(cx, |theme| {
        theme.radius = px(RADIUS_MD);
        theme.radius_lg = px(RADIUS_INSPECTOR);
        theme.focus_ring = true;

        let c = &mut theme.colors;
        c.background = bg_canvas();
        c.foreground = text_primary();
        c.muted = bg_elevated();
        c.muted_foreground = text_secondary();
        c.border = border_subtle();
        c.input = border_medium();
        c.ring = accent_cobalt().opacity(0.65);
        c.caret = text_primary();
        c.selection = accent_cobalt().opacity(0.24);

        c.sidebar = bg_rail();
        c.sidebar_foreground = text_primary();
        c.sidebar_border = border_subtle();
        c.sidebar_accent = bg_elevated();
        c.sidebar_accent_foreground = text_primary();

        c.popover = bg_popover();
        c.popover_foreground = text_primary();

        c.primary = cta_primary_bg();
        c.primary_hover = cta_primary_hover();
        c.primary_active = bg_active();
        c.primary_foreground = cta_primary_text();

        c.secondary = bg_elevated();
        c.secondary_hover = bg_hover();
        c.secondary_active = bg_active();
        c.secondary_foreground = text_primary();

        c.accent = bg_hover();
        c.accent_foreground = text_primary();

        c.button = bg_elevated();
        c.button_hover = bg_hover();
        c.button_active = bg_active();
        c.button_foreground = text_primary();
        c.button_primary = cta_primary_bg();
        c.button_primary_hover = cta_primary_hover();
        c.button_primary_active = rgb(0xD8DCE6).into();
        c.button_primary_foreground = cta_primary_text();

        c.slider_bar = cta_primary_bg();
        c.slider_thumb = cta_primary_bg();
        c.switch = bg_active();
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
