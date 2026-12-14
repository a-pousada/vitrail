use gpui_kit::assets::IconName as LucideIcon;
use gpui_kit::component::{ActiveTheme as _, Icon, Theme, ThemeMode};
use gpui_kit::*;
use std::sync::{Arc, OnceLock};
use vitrail_steam::WorkshopWallpaperType;

/// Layout dimensions (Swiss Brutalist structural grid)
pub const SIDEBAR_WIDTH: f32 = 212.0;
pub const SIDEBAR_COLLAPSED_WIDTH: f32 = 60.0;
pub const INSPECTOR_WIDTH: f32 = 336.0;
pub const INSPECTOR_INSET: f32 = 0.0;
pub const GALLERY_PADDING: f32 = 16.0;
pub const GRID_GAP: f32 = 12.0;
pub const MIN_CARD_WIDTH: f32 = 224.0;
pub const CARD_FOOTER_HEIGHT: f32 = 52.0;
pub const BOTTOM_BAR_HEIGHT: f32 = 62.0;
pub const BOTTOM_BAR_COLLAPSED_HEIGHT: f32 = 36.0;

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

/// Dry architectural radii (Swiss Brutalism — zero pill buttons)
pub const RADIUS_MICRO: f32 = 1.0;
pub const RADIUS_XS: f32 = 2.0;
pub const RADIUS_SM: f32 = 3.0;
pub const RADIUS_MD: f32 = 4.0;
pub const RADIUS_CARD: f32 = 5.0;
pub const RADIUS_INSPECTOR: f32 = 6.0;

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

/// Default ambient glow accent when no dominant thumbnail color is available (Chartres Cobalt).
pub const AMBIENT_FALLBACK_RGB: u32 = 0x2563EB;

/// Pure Zinc / Obsidian surfaces (zero blue cast)
#[inline]
pub fn bg_canvas() -> Hsla {
    rgb(0x09090B).into()
}

#[inline]
pub fn bg_rail() -> Hsla {
    rgb(0x0D0D10).into()
}

#[inline]
pub fn bg_inspector() -> Hsla {
    rgb(0x0F0F12).into()
}

#[inline]
pub fn bg_popover() -> Hsla {
    rgba(0x141418FA).into()
}

/// Opaque card metadata footer surface (`#111114`).
#[inline]
pub fn bg_card_footer() -> Hsla {
    rgb(0x111114).into()
}

#[inline]
pub fn bg_elevated() -> Hsla {
    rgb(0x16161A).into()
}

#[inline]
pub fn bg_hover() -> Hsla {
    rgb(0x1E1E24).into()
}

#[inline]
pub fn bg_active() -> Hsla {
    rgb(0x27272A).into()
}

#[inline]
pub fn bg_input() -> Hsla {
    rgb(0x141418).into()
}

/// Structural lead-came 1px borders (`#222228` standard, `#3F3F46` focus/hover)
#[inline]
pub fn border_subtle() -> Hsla {
    rgb(0x222228).into()
}

#[inline]
pub fn border_medium() -> Hsla {
    rgb(0x27272A).into()
}

#[inline]
pub fn border_strong() -> Hsla {
    rgb(0x3F3F46).into()
}

#[allow(dead_code)]
#[inline]
pub fn border_specular() -> Hsla {
    rgba(0xFFFFFF2E).into()
}

#[inline]
pub fn selection_ring() -> Hsla {
    rgb(0xF4F4F5).into()
}

/// Typography (WCAG AA >= 4.5:1 verified on `#09090B` and `#111114`)
#[inline]
pub fn text_primary() -> Hsla {
    rgb(0xF4F4F5).into()
}

#[inline]
pub fn text_secondary() -> Hsla {
    rgb(0xA1A1AA).into()
}

#[inline]
pub fn text_muted() -> Hsla {
    rgb(0x7E7E8A).into()
}

/// Inverted monochrome primary CTA (`#F4F4F5` surface / `#09090B` ink)
#[inline]
pub fn cta_primary_bg() -> Hsla {
    rgb(0xF4F4F5).into()
}

#[inline]
pub fn cta_primary_hover() -> Hsla {
    rgb(0xE4E4E7).into()
}

#[inline]
pub fn cta_primary_text() -> Hsla {
    rgb(0x09090B).into()
}

/// Selective Refraction accents — Chartres Cobalt & Cathedral Amber
#[inline]
pub fn accent_cobalt() -> Hsla {
    rgb(0x3B82F6).into()
}

/// Deep Chartres Cobalt fill for toggles ON, active bars, and specular rim start.
#[inline]
pub fn accent_cobalt_fill() -> Hsla {
    rgb(0x2563EB).into()
}

#[inline]
pub fn accent_gold() -> Hsla {
    rgb(0xF59E0B).into()
}

/// Deep Cathedral Amber fill for specular rim end and emphasis.
#[inline]
pub fn accent_amber_fill() -> Hsla {
    rgb(0xD97706).into()
}

#[allow(dead_code)]
#[inline]
pub fn accent_ruby() -> Hsla {
    rgb(0xE11D48).into()
}

#[allow(dead_code)]
#[inline]
pub fn accent_amethyst() -> Hsla {
    rgb(0xA1A1AA).into()
}

/// Semantic statuses (mint-green retired in favor of Chartres Cobalt)
#[inline]
pub fn status_ok() -> Hsla {
    accent_cobalt()
}

#[inline]
pub fn status_warn() -> Hsla {
    accent_gold()
}

#[inline]
pub fn status_err() -> Hsla {
    rgb(0xEF4444).into()
}

#[inline]
pub fn status_preview() -> Hsla {
    accent_cobalt()
}

#[inline]
pub fn favorite_heart() -> Hsla {
    rgb(0xF43F5E).into()
}

/// Semantic accent color per wallpaper media type (disciplined Grisaille & Refraction spectrum).
#[allow(dead_code)]
#[inline]
pub fn media_accent(kind: WorkshopWallpaperType) -> Hsla {
    match kind {
        WorkshopWallpaperType::Scene => accent_cobalt(),
        WorkshopWallpaperType::Video => text_primary(),
        WorkshopWallpaperType::Web => accent_gold(),
        WorkshopWallpaperType::Application | WorkshopWallpaperType::Unknown => text_secondary(),
    }
}

/// Low-glare tinted badge background (14% alpha).
#[inline]
pub fn tint_bg(color: Hsla) -> Hsla {
    color.opacity(0.14)
}

/// Crisp tinted badge border (36% alpha).
#[inline]
pub fn tint_border(color: Hsla) -> Hsla {
    color.opacity(0.36)
}

/// Smoked obsidian overlay for floating icon controls over artwork.
#[inline]
pub fn pill_frosted_bg() -> Hsla {
    rgba(0x0D0D10D9).into()
}

/// Smoked obsidian veil for NSFW / Mature blurred cards & modal backdrops.
#[inline]
pub fn nsfw_veil_bg() -> Hsla {
    rgba(0x09090BF0).into()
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

/// Subtle bottom vignette used where text overlays a compact monitor thumbnail.
#[allow(dead_code)]
pub fn card_vignette_bg() -> Background {
    linear_gradient(
        180.0,
        linear_color_stop(rgba(0x09090B00), 0.0),
        linear_color_stop(rgba(0x09090BE8), 1.0),
    )
}

/// Subtle ambient glow gradient behind the Inspector hero preview.
#[allow(dead_code)]
pub fn ambient_glow_bg(dominant_rgb: Option<u32>) -> Background {
    let base = rgb_u32_to_hsla(dominant_rgb.unwrap_or(AMBIENT_FALLBACK_RGB));
    linear_gradient(
        180.0,
        linear_color_stop(base.opacity(0.14), 0.0),
        linear_color_stop(base.opacity(0.0), 1.0),
    )
}

/// 1px specular refraction hairline across the top of the Inspector (`Cobalt -> Amber`).
pub fn specular_top_line() -> Background {
    linear_gradient(
        90.0,
        linear_color_stop(accent_cobalt_fill(), 0.0),
        linear_color_stop(accent_amber_fill(), 1.0),
    )
}

/// Active monospace font family resolved by the global GPUI theme (prefers JetBrains Mono).
#[inline]
pub fn mono_font(cx: &App) -> SharedString {
    cx.theme().mono_font_family.clone()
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

/// Gothic rosette + hollow double-stroke "V" ("Vitrail") symbolic SVG from canonical `packaging/icons/`.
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

/// Subtle Refraction brand mark rasterized from `assets/brand/vitrail-mark.svg`.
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

/// Installs Vitrail's Grisaille & Refraction dark palette into `gpui-component`'s global Theme
/// so built-in `Input`, `Popover`, `Tooltip`, and `ColorPicker` blend seamlessly.
pub fn install_vitrail_theme(cx: &mut App) {
    Theme::change(ThemeMode::Dark, None, cx);

    // Prefer JetBrains Mono when installed locally, falling back to gpui-component's resolved mono font.
    let installed_fonts = cx.text_system().all_font_names();
    let preferred_mono = [
        "JetBrains Mono",
        "JetBrainsMonoNL Nerd Font Mono",
        "JetBrainsMono Nerd Font Mono",
        "Roboto Mono",
    ]
    .into_iter()
    .find(|candidate| installed_fonts.iter().any(|f| f == candidate));

    Theme::update(cx, |theme| {
        if let Some(mono) = preferred_mono {
            theme.mono_font_family = SharedString::from(mono);
        }
        theme.radius = px(RADIUS_SM);
        theme.radius_lg = px(RADIUS_INSPECTOR);
        theme.focus_ring = true;

        let c = &mut theme.colors;
        c.background = bg_canvas();
        c.foreground = text_primary();
        c.muted = bg_elevated();
        c.muted_foreground = text_secondary();
        c.border = border_subtle();
        c.input = border_medium();
        c.ring = accent_cobalt().opacity(0.70);
        c.caret = text_primary();
        c.selection = accent_cobalt_fill().opacity(0.28);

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
        c.button_primary_active = rgb(0xD4D4D8).into();
        c.button_primary_foreground = cta_primary_text();

        c.slider_bar = text_primary();
        c.slider_thumb = text_primary();
        c.switch = bg_elevated();
        c.switch_thumb = text_primary();

        c.success = status_ok();
        c.success_foreground = cta_primary_text();
        c.warning = status_warn();
        c.warning_foreground = cta_primary_text();
        c.danger = status_err();
        c.danger_foreground = text_primary();

        c.scrollbar = rgba(0x00000000).into();
        c.scrollbar_thumb = rgba(0xFFFFFF22).into();
        c.scrollbar_thumb_hover = rgba(0xFFFFFF40).into();
    });
}
