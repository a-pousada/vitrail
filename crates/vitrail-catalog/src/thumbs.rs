use anyhow::{Context, Result};
use image::codecs::gif::{GifDecoder, GifEncoder, Repeat};
use image::codecs::jpeg::JpegEncoder;
use image::imageops::FilterType;
use image::{AnimationDecoder, Delay, DynamicImage, Frame, ImageReader, RgbImage};
use std::fs::{self, File};
use std::io::BufReader;
use std::path::{Path, PathBuf};

pub const STATIC_THUMB_MAX_W: u32 = 320;
pub const STATIC_THUMB_MAX_H: u32 = 180;
pub const HOVER_GIF_MAX_W: u32 = 256;
pub const HOVER_GIF_MAX_H: u32 = 144;
pub const HOVER_GIF_MAX_FRAMES: usize = 28;

pub fn sanitize_id_for_filename(id: &str) -> String {
    id.chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == '-' || c == '_' {
                c
            } else {
                '_'
            }
        })
        .collect()
}

fn atomic_write_file<F>(dest: &Path, write_fn: F) -> Result<()>
where
    F: FnOnce(&Path) -> Result<()>,
{
    if let Some(parent) = dest.parent() {
        fs::create_dir_all(parent)
            .with_context(|| format!("creating thumbnail dir {}", parent.display()))?;
    }
    let tmp = dest.with_extension(format!(
        "tmp.{}.{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.subsec_nanos())
            .unwrap_or(0)
    ));
    let res = write_fn(&tmp);
    if res.is_err() {
        let _ = fs::remove_file(&tmp);
        return res;
    }
    fs::rename(&tmp, dest)
        .with_context(|| format!("renaming {} -> {}", tmp.display(), dest.display()))?;
    Ok(())
}

/// Generates a compact Tier-1 static `320x180` JPEG thumbnail.
/// For animated `.gif` previews, decodes ONLY Frame 0 so scanning hundreds of Workshop items
/// finishes in milliseconds without reading entire 30 MB GIF streams.
pub fn generate_static_thumb(preview_path: &Path, thumbs_dir: &Path, id: &str) -> Result<PathBuf> {
    let dest = thumbs_dir.join(format!("{}.jpg", sanitize_id_for_filename(id)));

    let is_gif = preview_path
        .extension()
        .and_then(|e| e.to_str())
        .map(|e| e.eq_ignore_ascii_case("gif"))
        .unwrap_or(false);

    let first_frame: DynamicImage = if is_gif {
        let file = File::open(preview_path)
            .with_context(|| format!("opening GIF preview {}", preview_path.display()))?;
        let decoder = GifDecoder::new(BufReader::new(file))
            .with_context(|| format!("decoding GIF header {}", preview_path.display()))?;
        let frame = decoder
            .into_frames()
            .next()
            .transpose()
            .with_context(|| format!("decoding frame 0 of {}", preview_path.display()))?
            .context("GIF preview contained 0 frames")?;
        DynamicImage::ImageRgba8(frame.into_buffer())
    } else {
        ImageReader::open(preview_path)
            .with_context(|| format!("opening preview {}", preview_path.display()))?
            .with_guessed_format()
            .context("guessing preview image format")?
            .decode()
            .with_context(|| format!("decoding preview {}", preview_path.display()))?
    };

    let resized = first_frame
        .resize(STATIC_THUMB_MAX_W, STATIC_THUMB_MAX_H, FilterType::Triangle)
        .to_rgb8();

    atomic_write_file(&dest, |tmp| {
        let mut out = File::create(tmp)?;
        let mut encoder = JpegEncoder::new_with_quality(&mut out, 82);
        encoder
            .encode_image(&DynamicImage::ImageRgb8(resized))
            .context("encoding static JPEG thumbnail")?;
        Ok(())
    })?;

    Ok(dest)
}

/// Generates a bounded Tier-2 animated hover GIF (`<= 256x144`, `<= 28` frames) on demand
/// so hovering a single card never loads huge multi-megabyte full-resolution Workshop GIFs
/// into GPUI's GPU sprite atlas.
pub fn generate_hover_gif(preview_gif: &Path, thumbs_dir: &Path, id: &str) -> Result<PathBuf> {
    let dest = thumbs_dir.join(format!("{}_hover.gif", sanitize_id_for_filename(id)));
    if dest.is_file() {
        return Ok(dest);
    }

    let file = File::open(preview_gif)
        .with_context(|| format!("opening GIF {}", preview_gif.display()))?;
    let decoder = GifDecoder::new(BufReader::new(file))
        .with_context(|| format!("decoding GIF {}", preview_gif.display()))?;

    let all_frames: Vec<Frame> = decoder
        .into_frames()
        .collect::<Result<Vec<_>, _>>()
        .with_context(|| format!("reading GIF frames from {}", preview_gif.display()))?;

    if all_frames.is_empty() {
        anyhow::bail!("GIF {} contained 0 frames", preview_gif.display());
    }

    let total = all_frames.len();
    let stride = total.div_ceil(HOVER_GIF_MAX_FRAMES).max(1);

    let mut out_frames = Vec::with_capacity(total.min(HOVER_GIF_MAX_FRAMES));
    for (idx, frame) in all_frames.into_iter().enumerate() {
        if idx % stride != 0 {
            continue;
        }
        let (num, den) = frame.delay().numer_denom_ms();
        let scaled_num = (num.max(20)).saturating_mul(stride as u32);
        let delay = Delay::from_numer_denom_ms(scaled_num, den.max(1));
        let rgba = DynamicImage::ImageRgba8(frame.into_buffer())
            .resize(HOVER_GIF_MAX_W, HOVER_GIF_MAX_H, FilterType::Triangle)
            .to_rgba8();
        out_frames.push(Frame::from_parts(rgba, 0, 0, delay));
    }

    atomic_write_file(&dest, |tmp| {
        let out = File::create(tmp)?;
        let mut encoder = GifEncoder::new_with_speed(out, 15);
        encoder.set_repeat(Repeat::Infinite)?;
        encoder
            .encode_frames(out_frames)
            .context("encoding downscaled hover GIF")?;
        Ok(())
    })?;

    Ok(dest)
}

/// Extracts a pleasant dominant RGB color (`0x00RRGGBB`) from an image for ambient UI glows.
/// Favors saturated mid-tone pixels over near-black or near-white backgrounds, falling back
/// to the average color when the image is predominantly monochrome.
pub fn extract_dominant_rgb(img: &RgbImage) -> u32 {
    let mut sat_r: f64 = 0.0;
    let mut sat_g: f64 = 0.0;
    let mut sat_b: f64 = 0.0;
    let mut sat_weight: f64 = 0.0;

    let mut all_r: f64 = 0.0;
    let mut all_g: f64 = 0.0;
    let mut all_b: f64 = 0.0;
    let mut all_count: f64 = 0.0;

    let step_x = (img.width() / 32).max(1);
    let step_y = (img.height() / 18).max(1);

    for y in (0..img.height()).step_by(step_y as usize) {
        for x in (0..img.width()).step_by(step_x as usize) {
            let p = img.get_pixel(x, y);
            let r = p[0] as f64 / 255.0;
            let g = p[1] as f64 / 255.0;
            let b = p[2] as f64 / 255.0;

            all_r += r;
            all_g += g;
            all_b += b;
            all_count += 1.0;

            let max_c = r.max(g).max(b);
            let min_c = r.min(g).min(b);
            let lum = 0.5 * (max_c + min_c);
            let sat = if max_c > min_c {
                (max_c - min_c) / (1.0 - (2.0 * lum - 1.0).abs()).max(0.001)
            } else {
                0.0
            };

            if sat > 0.18 && (0.14..=0.86).contains(&lum) {
                let w = sat * sat * (1.0 - (lum - 0.5).abs());
                sat_r += r * w;
                sat_g += g * w;
                sat_b += b * w;
                sat_weight += w;
            }
        }
    }

    let (r, g, b) = if sat_weight > 0.01 {
        (sat_r / sat_weight, sat_g / sat_weight, sat_b / sat_weight)
    } else if all_count > 0.0 {
        (all_r / all_count, all_g / all_count, all_b / all_count)
    } else {
        return 0x7C3AED;
    };

    let rb = (r.clamp(0.0, 1.0) * 255.0).round() as u32;
    let gb = (g.clamp(0.0, 1.0) * 255.0).round() as u32;
    let bb = (b.clamp(0.0, 1.0) * 255.0).round() as u32;
    (rb << 16) | (gb << 8) | bb
}

/// Decodes a thumbnail on disk and extracts its dominant RGB color (`0x00RRGGBB`).
pub fn extract_dominant_rgb_from_path(path: &Path) -> Option<u32> {
    let img = ImageReader::open(path)
        .ok()?
        .with_guessed_format()
        .ok()?
        .decode()
        .ok()?;
    Some(extract_dominant_rgb(&img.to_rgb8()))
}

#[cfg(test)]
mod tests {
    use super::*;
    use image::RgbaImage;

    #[test]
    fn generates_static_frame0_and_hover_gif_from_multiframe_gif() {
        let tmp = std::env::temp_dir().join(format!("vitrail-thumb-test-{}", std::process::id()));
        let _ = fs::remove_dir_all(&tmp);
        fs::create_dir_all(&tmp).unwrap();

        let src_gif = tmp.join("preview.gif");
        {
            let file = File::create(&src_gif).unwrap();
            let mut enc = GifEncoder::new(file);
            enc.set_repeat(Repeat::Infinite).unwrap();
            let frames: Vec<Frame> = (0..40)
                .map(|i| {
                    let img = RgbaImage::from_pixel(
                        400,
                        225,
                        image::Rgba([(i * 6) as u8, 120, 200, 255]),
                    );
                    Frame::from_parts(img, 0, 0, Delay::from_numer_denom_ms(33, 1))
                })
                .collect();
            enc.encode_frames(frames).unwrap();
        }

        let thumbs = tmp.join("thumbs");
        let static_jpg = generate_static_thumb(&src_gif, &thumbs, "steam:12345").unwrap();
        assert!(static_jpg.is_file());
        let img = ImageReader::open(&static_jpg).unwrap().decode().unwrap();
        assert!(img.width() <= STATIC_THUMB_MAX_W && img.height() <= STATIC_THUMB_MAX_H);

        let hover_gif = generate_hover_gif(&src_gif, &thumbs, "steam:12345").unwrap();
        assert!(hover_gif.is_file());
        let dec = GifDecoder::new(BufReader::new(File::open(&hover_gif).unwrap())).unwrap();
        let hover_frames: Vec<_> = dec.into_frames().collect::<Result<_, _>>().unwrap();
        assert!(hover_frames.len() <= HOVER_GIF_MAX_FRAMES);
        assert!(hover_frames[0].buffer().width() <= HOVER_GIF_MAX_W);

        let _ = fs::remove_dir_all(&tmp);
    }
}
