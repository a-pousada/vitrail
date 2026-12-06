//! Sanitizes Wallpaper Engine `project.json` property keys and labels into clean,
//! human-readable English display titles for the Vitrail Inspector.

/// Known Wallpaper Engine internal i18n keys mapped to clean English labels.
const KNOWN_I18N_KEYS: &[(&str, &str)] = &[
    ("ui_browse_properties_scheme_color", "Scheme Color"),
    ("ui_browse_properties_alignment", "Alignment"),
    ("ui_browse_properties_alignment_position", "Position"),
    ("ui_browse_properties_playback_rate", "Playback Speed"),
    ("ui_browse_properties_volume", "Volume"),
    ("ui_browse_properties_audio_recording", "Audio Reactivity"),
    ("ui_browse_properties_bloom", "Bloom"),
    ("ui_browse_properties_cameraparallax", "Camera Parallax"),
    (
        "ui_browse_properties_cameraparallaxamount",
        "Parallax Strength",
    ),
    ("ui_browse_properties_cameraparallaxdelay", "Parallax Delay"),
    (
        "ui_browse_properties_cameraparallaxmouseinfluence",
        "Mouse Influence",
    ),
    ("ui_browse_properties_camerashake", "Camera Shake"),
    (
        "ui_browse_properties_camerashakeamplitude",
        "Shake Amplitude",
    ),
    (
        "ui_browse_properties_camerashakeroughness",
        "Shake Roughness",
    ),
    ("ui_browse_properties_camerashakespeed", "Shake Speed"),
    ("ui_editor_effect_local_contrast_title", "Local Contrast"),
    (
        "ui_editor_effect_local_contrast_strength",
        "Local Contrast Strength",
    ),
    ("ui_editor_effect_bloom_title", "Bloom"),
    ("ui_editor_effect_blur_title", "Blur"),
    ("ui_editor_effect_blur_precise_title", "Precise Blur"),
    ("ui_editor_effect_chroma_key_title", "Chroma Key"),
    (
        "ui_editor_effect_chromatic_aberration_title",
        "Chromatic Aberration",
    ),
    ("ui_editor_effect_clouds_title", "Clouds"),
    ("ui_editor_effect_color_key_title", "Color Key"),
    ("ui_editor_effect_color_tint_title", "Color Tint"),
    ("ui_editor_effect_cursor_ripple_title", "Cursor Ripple"),
    ("ui_editor_effect_depth_parallax_title", "Depth Parallax"),
    ("ui_editor_effect_edge_detection_title", "Edge Detection"),
    ("ui_editor_effect_film_grain_title", "Film Grain"),
    ("ui_editor_effect_fire_title", "Fire"),
    ("ui_editor_effect_fisheye_title", "Fisheye"),
    ("ui_editor_effect_foliage_sway_title", "Foliage Sway"),
    ("ui_editor_effect_glitch_title", "Glitch"),
    ("ui_editor_effect_god_rays_title", "God Rays"),
    ("ui_editor_effect_iris_movement_title", "Iris Movement"),
    ("ui_editor_effect_light_shafts_title", "Light Shafts"),
    ("ui_editor_effect_motion_blur_title", "Motion Blur"),
    ("ui_editor_effect_nitro_title", "Nitro Glow"),
    ("ui_editor_effect_opacity_title", "Opacity"),
    ("ui_editor_effect_perspective_title", "Perspective"),
    ("ui_editor_effect_pulse_title", "Audio Pulse"),
    ("ui_editor_effect_reflection_title", "Reflection"),
    ("ui_editor_effect_refraction_title", "Refraction"),
    ("ui_editor_effect_scroll_title", "Scroll"),
    ("ui_editor_effect_shake_title", "Shake"),
    ("ui_editor_effect_shine_title", "Shine"),
    ("ui_editor_effect_spin_title", "Spin"),
    ("ui_editor_effect_tint_title", "Tint"),
    ("ui_editor_effect_transform_title", "Transform"),
    ("ui_editor_effect_twirl_title", "Twirl"),
    ("ui_editor_effect_vignette_title", "Vignette"),
    ("ui_editor_effect_water_flow_title", "Water Flow"),
    ("ui_editor_effect_water_ripple_title", "Water Ripple"),
    ("ui_editor_effect_water_waves_title", "Water Waves"),
    ("ui_editor_effect_xray_title", "X-Ray"),
    ("ui_editor_properties_alpha", "Opacity"),
    ("ui_editor_properties_brightness", "Brightness"),
    ("ui_editor_properties_color", "Color"),
    ("ui_editor_properties_contrast", "Contrast"),
    ("ui_editor_properties_hue_shift", "Hue Shift"),
    ("ui_editor_properties_saturation", "Saturation"),
    ("ui_editor_properties_speed", "Speed"),
    ("ui_editor_properties_strength", "Strength"),
    ("ui_editor_properties_visible", "Visible"),
];

const INTERNAL_PREFIXES: &[&str] = &[
    "ui_editor_effect_",
    "ui_editor_properties_",
    "ui_editor_property_",
    "ui_browse_properties_",
    "ui_browse_",
    "ui_editor_",
];

const INTERNAL_SUFFIXES: &[&str] = &["_title", "_label", "_header", "_desc", "_description"];

const ACRONYMS: &[&str] = &[
    "2d", "3d", "4k", "8k", "rgb", "rgba", "hsl", "hsv", "hdr", "fps", "fx", "vfx", "sfx", "uv",
    "ui", "hud", "led", "crt", "fft", "bpm", "eq", "gpu", "cpu", "msaa", "fxaa",
];

/// Strips HTML tags (`<br>`, `<font color=...>`, `<b>`, etc.) and decodes common HTML entities.
pub fn strip_html_and_entities(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    let mut in_tag = false;

    for ch in input.chars() {
        match ch {
            '<' => {
                in_tag = true;
                if !out.ends_with(' ') && !out.is_empty() {
                    out.push(' ');
                }
            }
            '>' => {
                in_tag = false;
            }
            _ if in_tag => {}
            _ => out.push(ch),
        }
    }

    let decoded = out
        .replace("&amp;", "&")
        .replace("&nbsp;", " ")
        .replace("&lt;", "<")
        .replace("&gt;", ">")
        .replace("&quot;", "\"")
        .replace("&#39;", "'");

    decoded.split_whitespace().collect::<Vec<_>>().join(" ")
}

fn title_case_word(word: &str) -> String {
    if word.is_empty() {
        return String::new();
    }
    let lower = word.to_ascii_lowercase();
    if ACRONYMS.contains(&lower.as_str()) {
        return lower.to_ascii_uppercase();
    }
    let mut chars = word.chars();
    let Some(first) = chars.next() else {
        return String::new();
    };
    if first.is_ascii_alphabetic() {
        format!(
            "{}{}",
            first.to_ascii_uppercase(),
            chars.as_str().to_ascii_lowercase()
        )
    } else {
        word.to_string()
    }
}

fn humanize_identifier(raw: &str) -> String {
    let mut normalized = raw.trim().to_ascii_lowercase();

    for prefix in INTERNAL_PREFIXES {
        if let Some(rest) = normalized.strip_prefix(prefix) {
            normalized = rest.to_string();
            break;
        }
    }
    for suffix in INTERNAL_SUFFIXES {
        if let Some(rest) = normalized.strip_suffix(suffix)
            && !rest.is_empty()
        {
            normalized = rest.to_string();
            break;
        }
    }

    let mut spaced = String::with_capacity(normalized.len() + 8);
    let source = if raw.contains('_') || raw.contains('-') || raw.contains(' ') {
        normalized.as_str()
    } else {
        raw.trim()
    };

    let mut prev_lower = false;
    for ch in source.chars() {
        if ch == '_' || ch == '-' || ch == '.' {
            spaced.push(' ');
            prev_lower = false;
        } else if ch.is_ascii_uppercase() && prev_lower {
            spaced.push(' ');
            spaced.push(ch);
            prev_lower = false;
        } else {
            spaced.push(ch);
            prev_lower = ch.is_ascii_lowercase();
        }
    }

    spaced
        .split_whitespace()
        .map(title_case_word)
        .collect::<Vec<_>>()
        .join(" ")
}

fn looks_like_internal_key(text: &str) -> bool {
    let trimmed = text.trim();
    if trimmed.is_empty() {
        return true;
    }
    let lower = trimmed.to_ascii_lowercase();
    if lower.starts_with("ui_editor_") || lower.starts_with("ui_browse_") {
        return true;
    }
    if !trimmed.contains(' ') && trimmed.contains('_') && trimmed.is_ascii() {
        return true;
    }
    if lower.starts_with("ui editor ") || lower.starts_with("ui browse ") {
        return true;
    }
    false
}

/// Produces a clean, human-readable label for a Wallpaper Engine property given its
/// raw `key` and parsed `label` (which may still contain HTML, internal i18n keys, or `snake_case`).
pub fn sanitize_property_label(key: &str, raw_label: &str) -> String {
    let stripped = strip_html_and_entities(raw_label);
    let candidate = if stripped.is_empty() {
        key.trim().to_string()
    } else {
        stripped
    };

    let lookup = candidate.to_ascii_lowercase().replace(' ', "_");
    for (known_key, human) in KNOWN_I18N_KEYS {
        if lookup == *known_key {
            return (*human).to_string();
        }
    }

    let key_lower = key.trim().to_ascii_lowercase();
    if key_lower == "schemecolor" && candidate.eq_ignore_ascii_case("scheme color") {
        return "Scheme Color".to_string();
    }
    if candidate.eq_ignore_ascii_case(&key_lower) {
        if key_lower == "schemecolor" {
            return "Scheme Color".to_string();
        }
        return humanize_identifier(&candidate);
    }

    if looks_like_internal_key(&candidate) {
        let cleaned = humanize_identifier(&lookup);
        if !cleaned.is_empty() {
            return cleaned;
        }
    }

    let trimmed = candidate
        .trim_matches(|c: char| matches!(c, ':' | '-' | '—' | '•' | '|'))
        .trim();

    if trimmed.is_empty() {
        humanize_identifier(key)
    } else if trimmed.chars().all(|c| c.is_ascii_lowercase() || c == ' ')
        && trimmed.split_whitespace().count() <= 4
    {
        trimmed
            .split_whitespace()
            .map(title_case_word)
            .collect::<Vec<_>>()
            .join(" ")
    } else {
        trimmed.to_string()
    }
}

/// Sanitizes combo option labels (stripping HTML/i18n keys while keeping concise human names).
pub fn sanitize_option_label(raw_label: &str) -> String {
    sanitize_property_label(raw_label, raw_label)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn maps_known_wallpaper_engine_i18n_keys() {
        assert_eq!(
            sanitize_property_label("localcontrast", "ui_editor_effect_local_contrast_title"),
            "Local Contrast"
        );
        assert_eq!(
            sanitize_property_label("schemecolor", "ui_browse_properties_scheme_color"),
            "Scheme Color"
        );
        assert_eq!(
            sanitize_property_label("localcontrast", "ui editor effect local contrast title"),
            "Local Contrast"
        );
        assert_eq!(
            sanitize_property_label("schemecolor", "scheme color"),
            "Scheme Color"
        );
    }

    #[test]
    fn strips_html_tags_and_entities() {
        assert_eq!(
            sanitize_property_label(
                "rain",
                "<font color=\"#00ccff\"><b>Enable</b><br/>Rain &amp; Mist</font>"
            ),
            "Enable Rain & Mist"
        );
        assert_eq!(
            sanitize_property_label("glow_strength", "   <i>  </i>  "),
            "Glow Strength"
        );
    }

    #[test]
    fn humanizes_unknown_internal_and_snake_case_keys() {
        assert_eq!(
            sanitize_property_label("x", "ui_editor_effect_custom_hdr_bloom_title"),
            "Custom HDR Bloom"
        );
        assert_eq!(
            sanitize_property_label("parallax_depth_3d", "parallax_depth_3d"),
            "Parallax Depth 3D"
        );
        assert_eq!(
            sanitize_property_label("cameraSpeed", "cameraSpeed"),
            "Camera Speed"
        );
    }

    #[test]
    fn preserves_bilingual_cjk_and_english_labels() {
        assert_eq!(
            sanitize_property_label("audio_bar", "音频响应 / Audio Visualizer"),
            "音频响应 / Audio Visualizer"
        );
        assert_eq!(
            sanitize_property_label("clock", "<b>时钟显示 (Clock)</b>"),
            "时钟显示 (Clock)"
        );
    }
}
