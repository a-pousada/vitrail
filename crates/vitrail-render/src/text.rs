use cosmic_text::{
    Align, Attrs, Buffer, Color, Family, FontSystem, Metrics, Shaping, SwashCache, Wrap,
};
use std::collections::HashMap;
use std::sync::Arc;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum TextHAlign {
    Left,
    #[default]
    Center,
    Right,
}

impl TextHAlign {
    pub fn from_str_opt(s: Option<&str>) -> Self {
        match s.map(|v| v.trim().to_ascii_lowercase()).as_deref() {
            Some("left") => Self::Left,
            Some("right") => Self::Right,
            _ => Self::Center,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum TextVAlign {
    Top,
    #[default]
    Center,
    Bottom,
}

impl TextVAlign {
    pub fn from_str_opt(s: Option<&str>) -> Self {
        match s.map(|v| v.trim().to_ascii_lowercase()).as_deref() {
            Some("top") => Self::Top,
            Some("bottom") => Self::Bottom,
            _ => Self::Center,
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct TextDropShadow {
    pub alpha: f32,
    pub color: [f32; 3],
    pub distance: f32,
    pub direction_deg: f32,
}

#[derive(Debug, Clone, PartialEq)]
pub struct TextLayerStyle {
    pub font: Option<String>,
    pub pointsize: f32,
    pub horizontal_align: TextHAlign,
    pub vertical_align: TextVAlign,
    pub padding: f32,
    pub max_width: Option<f32>,
    pub max_rows: Option<u32>,
    pub opaque_background: bool,
    pub background_color: [f32; 3],
    pub drop_shadow: Option<TextDropShadow>,
}

impl Default for TextLayerStyle {
    fn default() -> Self {
        Self {
            font: None,
            pointsize: 32.0,
            horizontal_align: TextHAlign::Center,
            vertical_align: TextVAlign::Center,
            padding: 0.0,
            max_width: None,
            max_rows: None,
            opaque_background: false,
            background_color: [0.0, 0.0, 0.0],
            drop_shadow: None,
        }
    }
}

#[derive(Debug, Clone)]
pub struct RasterizedText {
    pub width: u32,
    pub height: u32,
    pub rgba: Vec<u8>,
}

pub struct TextRasterizer {
    font_system: FontSystem,
    swash_cache: SwashCache,
    vfs_font_families: HashMap<String, String>,
}

impl Default for TextRasterizer {
    fn default() -> Self {
        Self::new()
    }
}

impl TextRasterizer {
    pub fn new() -> Self {
        Self {
            font_system: FontSystem::new(),
            swash_cache: SwashCache::new(),
            vfs_font_families: HashMap::new(),
        }
    }

    /// Registers a `.ttf`/`.otf` font loaded from the scene VFS and caches its primary family name.
    pub fn register_vfs_font(&mut self, vfs_path: &str, bytes: Vec<u8>) -> Option<String> {
        let key = vfs_path.trim().to_ascii_lowercase();
        if let Some(existing) = self.vfs_font_families.get(&key) {
            return Some(existing.clone());
        }
        let ids = self
            .font_system
            .db_mut()
            .load_font_source(cosmic_text::fontdb::Source::Binary(Arc::new(bytes)));
        let family = ids.into_iter().find_map(|id| {
            self.font_system
                .db()
                .face(id)
                .and_then(|face| face.families.first().map(|(name, _)| name.clone()))
        });
        if let Some(ref fam) = family {
            self.vfs_font_families.insert(key, fam.clone());
        }
        family
    }

    fn resolve_family<'a>(&'a self, font_spec: Option<&'a str>) -> Family<'a> {
        let Some(raw) = font_spec.map(str::trim).filter(|s| !s.is_empty()) else {
            return Family::SansSerif;
        };
        if let Some(fam) = self.vfs_font_families.get(&raw.to_ascii_lowercase()) {
            return Family::Name(fam.as_str());
        }
        if let Some(sys_name) = raw.strip_prefix("systemfont_") {
            let trimmed = sys_name.trim();
            if !trimmed.is_empty() {
                return Family::Name(trimmed);
            }
        }
        Family::Name(raw)
    }

    /// Rasterizes text into an RGBA8 buffer. Glyphs are drawn in white `(255, 255, 255, a)`
    /// so `SceneLayer`'s `g_Color4` tinting applies cleanly without double-multiplication.
    pub fn rasterize(
        &mut self,
        text: &str,
        style: &TextLayerStyle,
        target_size: [f32; 2],
    ) -> RasterizedText {
        // Wallpaper Engine rasterizes `pointsize` at 300 DPI (`300 / 72 ≈ 4.167 px/pt`) in
        // orthographic scene units (e.g. pt=36 -> ~150px em, pt=18 -> ~75px em on 3840x2160).
        let font_size = (style.pointsize * (300.0 / 72.0)).clamp(4.0, 1024.0);
        let line_height = (font_size * 1.25).ceil();
        let padding = style.padding.clamp(0.0, 256.0);

        if self.font_system.db().is_empty() {
            let out_w = (if target_size[0] > 1.0 {
                target_size[0].ceil() as u32
            } else {
                (padding * 2.0).ceil().max(1.0) as u32
            })
            .clamp(1, 4096);
            let out_h = (if target_size[1] > 1.0 {
                target_size[1].ceil() as u32
            } else {
                (line_height + padding * 2.0).ceil().max(1.0) as u32
            })
            .clamp(1, 4096);
            let mut rgba = vec![0u8; (out_w as usize) * (out_h as usize) * 4];
            if style.opaque_background {
                let br = (style.background_color[0].clamp(0.0, 1.0) * 255.0).round() as u8;
                let bg = (style.background_color[1].clamp(0.0, 1.0) * 255.0).round() as u8;
                let bb = (style.background_color[2].clamp(0.0, 1.0) * 255.0).round() as u8;
                for px in rgba.as_chunks_mut::<4>().0 {
                    px[0] = br;
                    px[1] = bg;
                    px[2] = bb;
                    px[3] = 255;
                }
            }
            return RasterizedText {
                width: out_w,
                height: out_h,
                rgba,
            };
        }

        let mut buffer = Buffer::new(&mut self.font_system, Metrics::new(font_size, line_height));
        let wrap_width = style.max_width.filter(|&w| w > 1.0);
        if let Some(w) = wrap_width {
            buffer.set_size(Some(w), None);
            buffer.set_wrap(Wrap::WordOrGlyph);
        } else {
            buffer.set_size(None, None);
            buffer.set_wrap(Wrap::None);
        }

        let family = self.resolve_family(style.font.as_deref());
        let attrs = Attrs::new().family(family);
        let align = match style.horizontal_align {
            TextHAlign::Left => Some(Align::Left),
            TextHAlign::Center => Some(Align::Center),
            TextHAlign::Right => Some(Align::Right),
        };
        buffer.set_text(text, &attrs, Shaping::Advanced, align);
        buffer.shape_until_scroll(&mut self.font_system, false);

        let max_rows = style.max_rows.filter(|&r| r > 0).map(|r| r as usize);
        let mut measured_w = 1.0f32;
        let mut total_lines = 0usize;
        for run in buffer.layout_runs() {
            if max_rows.is_some_and(|m| total_lines >= m) {
                break;
            }
            measured_w = measured_w.max(run.line_w);
            total_lines += 1;
        }
        let measured_h = (total_lines.max(1) as f32) * line_height;

        let out_w = if target_size[0] > 1.0 {
            target_size[0].ceil() as u32
        } else {
            // Add a 2px safety epsilon so subpixel width rounding never triggers an extra wrap
            // when re-shaping inside `content_w` below.
            (measured_w.ceil() + padding * 2.0 + 2.0).max(1.0) as u32
        }
        .clamp(1, 4096);

        let out_h = if target_size[1] > 1.0 {
            target_size[1].ceil() as u32
        } else {
            (measured_h.ceil() + padding * 2.0).max(1.0) as u32
        }
        .clamp(1, 4096);

        let mut rgba = vec![0u8; (out_w as usize) * (out_h as usize) * 4];
        if style.opaque_background {
            let br = (style.background_color[0].clamp(0.0, 1.0) * 255.0).round() as u8;
            let bg = (style.background_color[1].clamp(0.0, 1.0) * 255.0).round() as u8;
            let bb = (style.background_color[2].clamp(0.0, 1.0) * 255.0).round() as u8;
            for px in rgba.as_chunks_mut::<4>().0 {
                px[0] = br;
                px[1] = bg;
                px[2] = bb;
                px[3] = 255;
            }
        }

        if text.is_empty() {
            return RasterizedText {
                width: out_w,
                height: out_h,
                rgba,
            };
        }

        // Re-shape the buffer to the actual interior box width so horizontal alignment
        // (`Left`/`Center`/`Right`) aligns within the output texture instead of a much wider
        // `max_width` wrap box (which would shift centered text right and clip it).
        let content_w = (out_w as f32 - padding * 2.0).max(1.0);
        if wrap_width.is_none_or(|w| (w - content_w).abs() > 0.5) {
            buffer.set_size(Some(content_w), None);
            buffer.shape_until_scroll(&mut self.font_system, false);
        }

        let content_h = (out_h as f32 - padding * 2.0).max(0.0);
        let y_offset = match style.vertical_align {
            TextVAlign::Top => padding,
            TextVAlign::Center => padding + (content_h - measured_h) * 0.5,
            TextVAlign::Bottom => padding + (content_h - measured_h),
        };
        let x_offset = padding;

        if let Some(ds) = &style.drop_shadow {
            let rad = ds.direction_deg.to_radians();
            let dx = rad.cos() * ds.distance;
            let dy = rad.sin() * ds.distance;
            let sr = (ds.color[0].clamp(0.0, 1.0) * 255.0).round() as u8;
            let sg = (ds.color[1].clamp(0.0, 1.0) * 255.0).round() as u8;
            let sb = (ds.color[2].clamp(0.0, 1.0) * 255.0).round() as u8;
            let sa = (ds.alpha.clamp(0.0, 1.0) * 255.0).round() as u8;
            let shadow_col = Color::rgba(sr, sg, sb, sa);
            draw_buffer_into_rgba(
                &mut buffer,
                &mut self.font_system,
                &mut self.swash_cache,
                shadow_col,
                x_offset + dx,
                y_offset + dy,
                max_rows,
                out_w,
                out_h,
                &mut rgba,
            );
        }

        draw_buffer_into_rgba(
            &mut buffer,
            &mut self.font_system,
            &mut self.swash_cache,
            Color::rgba(255, 255, 255, 255),
            x_offset,
            y_offset,
            max_rows,
            out_w,
            out_h,
            &mut rgba,
        );

        RasterizedText {
            width: out_w,
            height: out_h,
            rgba,
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn draw_buffer_into_rgba(
    buffer: &mut Buffer,
    font_system: &mut FontSystem,
    swash_cache: &mut SwashCache,
    color: Color,
    x_off: f32,
    y_off: f32,
    max_rows: Option<usize>,
    out_w: u32,
    out_h: u32,
    rgba: &mut [u8],
) {
    let max_y = max_rows.map(|rows| y_off + (rows as f32) * buffer.metrics().line_height);
    buffer.draw(font_system, swash_cache, color, |x, y, w, h, c| {
        if w == 0 || h == 0 || c.a() == 0 {
            return;
        }
        let px_x = x + x_off.round() as i32;
        let px_y = y + y_off.round() as i32;
        if let Some(limit_y) = max_y
            && (px_y as f32) >= limit_y
        {
            return;
        }
        if px_x < 0 || px_y < 0 || px_x >= out_w as i32 || px_y >= out_h as i32 {
            return;
        }
        let idx = ((px_y as usize) * (out_w as usize) + (px_x as usize)) * 4;
        blend_pixel(&mut rgba[idx..idx + 4], [c.r(), c.g(), c.b(), c.a()]);
    });
}

fn blend_pixel(dst: &mut [u8], src: [u8; 4]) {
    let sa = src[3] as f32 / 255.0;
    let inv = 1.0 - sa;
    let da = dst[3] as f32 / 255.0;
    let out_a = sa + da * inv;
    if out_a <= 1e-6 {
        dst.copy_from_slice(&[0, 0, 0, 0]);
        return;
    }
    for c in 0..3 {
        let s = src[c] as f32 / 255.0;
        let d = dst[c] as f32 / 255.0;
        let out_c = (s * sa + d * da * inv) / out_a;
        dst[c] = (out_c.clamp(0.0, 1.0) * 255.0).round() as u8;
    }
    dst[3] = (out_a.clamp(0.0, 1.0) * 255.0).round() as u8;
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rasterizes_non_empty_text_to_rgba() {
        let mut rast = TextRasterizer::new();
        let style = TextLayerStyle {
            pointsize: 36.0,
            horizontal_align: TextHAlign::Center,
            vertical_align: TextVAlign::Center,
            padding: 8.0,
            ..Default::default()
        };
        let out = rast.rasterize("12:34", &style, [256.0, 128.0]);
        assert_eq!(out.width, 256);
        assert_eq!(out.height, 128);
        assert_eq!(out.rgba.len(), 256 * 128 * 4);
        assert!(out.rgba.as_chunks::<4>().0.iter().any(|px| px[3] > 0));
    }

    #[test]
    fn empty_text_and_opaque_background_do_not_panic() {
        let mut rast = TextRasterizer::new();
        let style = TextLayerStyle {
            opaque_background: true,
            background_color: [0.2, 0.4, 0.6],
            ..Default::default()
        };
        let out = rast.rasterize("", &style, [0.0, 0.0]);
        assert!(out.width >= 1 && out.height >= 1);
        assert_eq!(out.rgba[3], 255);
    }

    #[test]
    fn larger_pointsize_produces_larger_rasterized_bounds() {
        let mut rast = TextRasterizer::new();
        let small = rast.rasterize(
            "12:34",
            &TextLayerStyle {
                pointsize: 18.0,
                ..Default::default()
            },
            [0.0, 0.0],
        );
        let large = rast.rasterize(
            "12:34",
            &TextLayerStyle {
                pointsize: 54.0,
                ..Default::default()
            },
            [0.0, 0.0],
        );
        assert!(large.height > small.height);
    }

    #[test]
    fn centered_short_text_with_large_max_width_is_centered_not_clipped() {
        let mut rast = TextRasterizer::new();
        let style = TextLayerStyle {
            pointsize: 32.0,
            horizontal_align: TextHAlign::Center,
            vertical_align: TextVAlign::Top,
            padding: 35.0,
            max_width: Some(1723.6572),
            ..Default::default()
        };
        let out = rast.rasterize("Home", &style, [0.0, 0.0]);
        assert!(out.width < 1000, "short text should auto-size tightly");
        let mut min_x = out.width;
        let mut max_x = 0u32;
        for y in 0..out.height {
            for x in 0..out.width {
                let a = out.rgba[((y * out.width + x) * 4 + 3) as usize];
                if a > 32 {
                    min_x = min_x.min(x);
                    max_x = max_x.max(x);
                }
            }
        }
        assert!(min_x < max_x, "expected visible glyphs");
        let center_x = (min_x + max_x) as f32 * 0.5;
        let expected_center = out.width as f32 * 0.5;
        assert!(
            (center_x - expected_center).abs() < 24.0,
            "glyph center {center_x} drifted far from texture center {expected_center}"
        );
    }

    #[test]
    fn multiline_wrapped_text_grows_height_without_bottom_clipping() {
        let mut rast = TextRasterizer::new();
        let single_style = TextLayerStyle {
            pointsize: 32.0,
            horizontal_align: TextHAlign::Center,
            vertical_align: TextVAlign::Top,
            padding: 35.0,
            max_width: Some(900.0),
            ..Default::default()
        };
        let single = rast.rasterize("Home", &single_style, [0.0, 0.0]);
        let multi = rast.rasterize(
            "Love Me Back (Fayahh Beat) - Slowed + Reverb",
            &single_style,
            [0.0, 0.0],
        );
        assert!(
            multi.height >= single.height * 2 - 70,
            "wrapped multi-line text ({}) should grow taller than single-line ({})",
            multi.height,
            single.height
        );
    }
}
