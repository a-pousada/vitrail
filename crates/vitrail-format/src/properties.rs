use crate::scene::parse_vec3;
use anyhow::Result;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::BTreeMap;
use std::path::Path;
use vitrail_proto::ScenePropertyValue;

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub enum ProjectPropertyKind {
    Slider {
        min: f32,
        max: f32,
        step: f32,
        default: f32,
    },
    Bool {
        default: bool,
    },
    Color {
        default: [f32; 3],
    },
    Combo {
        options: Vec<(String, String)>,
        default: String,
    },
    Text {
        default: String,
    },
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ProjectPropertyDef {
    pub key: String,
    pub label: String,
    pub order: i32,
    #[serde(default)]
    pub condition: Option<String>,
    pub kind: ProjectPropertyKind,
}

impl ProjectPropertyDef {
    pub fn default_value(&self) -> ScenePropertyValue {
        match &self.kind {
            ProjectPropertyKind::Slider { default, .. } => ScenePropertyValue::Float(*default),
            ProjectPropertyKind::Bool { default } => ScenePropertyValue::Bool(*default),
            ProjectPropertyKind::Color { default } => ScenePropertyValue::Color(*default),
            ProjectPropertyKind::Combo { default, .. } => {
                ScenePropertyValue::String(default.clone())
            }
            ProjectPropertyKind::Text { default } => ScenePropertyValue::String(default.clone()),
        }
    }
}

fn strip_html_tags(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    let mut in_tag = false;
    for ch in input.chars() {
        match ch {
            '<' => in_tag = true,
            '>' => in_tag = false,
            _ if !in_tag => out.push(ch),
            _ => {}
        }
    }
    out.split_whitespace().collect::<Vec<_>>().join(" ")
}

fn clean_label(key: &str, raw_text: Option<&str>) -> String {
    let Some(text) = raw_text else {
        return key.to_string();
    };
    let stripped = strip_html_tags(text);
    let trimmed = stripped.trim();
    if trimmed.is_empty() || trimmed.starts_with("ui_browse_") || trimmed.starts_with("ui_editor_")
    {
        // Strip verbose i18n keys into readable labels.
        let nice = trimmed
            .trim_start_matches("ui_browse_properties_")
            .trim_start_matches("ui_editor_properties_")
            .replace('_', " ");
        if nice.is_empty() {
            key.to_string()
        } else {
            nice
        }
    } else {
        trimmed.to_string()
    }
}

/// Parses `project.json` -> `general.properties` into UI-ready property definitions.
pub fn parse_project_properties(project_json_path: &Path) -> Result<Vec<ProjectPropertyDef>> {
    if !project_json_path.is_file() {
        return Ok(Vec::new());
    }
    let raw = std::fs::read_to_string(project_json_path)?;
    parse_project_properties_str(&raw)
}

pub fn parse_project_properties_str(raw: &str) -> Result<Vec<ProjectPropertyDef>> {
    let root: Value = serde_json::from_str(raw.trim_start_matches('\u{feff}'))?;
    let Some(props_obj) = root
        .get("general")
        .and_then(|g| g.get("properties"))
        .and_then(|p| p.as_object())
    else {
        return Ok(Vec::new());
    };

    let mut defs = Vec::new();
    for (key, prop) in props_obj {
        let Some(obj) = prop.as_object() else {
            continue;
        };
        let prop_type = obj
            .get("type")
            .and_then(|t| t.as_str())
            .unwrap_or("")
            .trim()
            .to_ascii_lowercase();
        let order = obj.get("order").and_then(|o| o.as_i64()).unwrap_or(1000) as i32;
        let condition = obj
            .get("condition")
            .and_then(|c| c.as_str())
            .map(str::trim)
            .filter(|c| !c.is_empty())
            .map(str::to_string);
        let raw_text = obj.get("text").and_then(|t| t.as_str());
        // Skip decorative HTML-only separator items (e.g. `<img src=...>` with no visible text).
        if let Some(rt) = raw_text
            && rt.contains("<img")
            && strip_html_tags(rt).is_empty()
        {
            continue;
        }
        let label = clean_label(key, raw_text);

        let kind = match prop_type.as_str() {
            "slider" => {
                let min = obj.get("min").and_then(|v| v.as_f64()).unwrap_or(0.0) as f32;
                let max = obj.get("max").and_then(|v| v.as_f64()).unwrap_or(100.0) as f32;
                let default = obj
                    .get("value")
                    .and_then(|v| {
                        v.as_f64()
                            .or_else(|| v.as_str().and_then(|s| s.parse::<f64>().ok()))
                    })
                    .unwrap_or(min as f64) as f32;
                let span = (max - min).abs().max(0.01);
                let explicit_step = obj
                    .get("step")
                    .and_then(|v| {
                        v.as_f64()
                            .or_else(|| v.as_str().and_then(|s| s.parse::<f64>().ok()))
                    })
                    .filter(|s| s.is_finite() && *s > 0.0)
                    .map(|s| s as f32);
                let is_integer = obj.get("fraction").and_then(|v| v.as_bool()) == Some(false);
                let step = if let Some(s) = explicit_step {
                    if is_integer { s.max(1.0).round() } else { s }
                } else if is_integer {
                    1.0
                } else if span <= 2.0 {
                    0.05
                } else if span <= 20.0 {
                    0.25
                } else {
                    1.0
                };
                let (lo, hi) = if max >= min { (min, max) } else { (max, min) };
                let hi = if hi > lo { hi } else { lo + 1.0 };
                ProjectPropertyKind::Slider {
                    min: lo,
                    max: hi,
                    step,
                    default: default.clamp(lo, hi),
                }
            }
            "bool" | "checkbox" => {
                let default = obj
                    .get("value")
                    .and_then(|v| {
                        v.as_bool()
                            .or_else(|| v.as_i64().map(|n| n != 0))
                            .or_else(|| v.as_str().map(|s| s == "true" || s == "1"))
                    })
                    .unwrap_or(false);
                ProjectPropertyKind::Bool { default }
            }
            "color" => {
                let default = obj
                    .get("value")
                    .and_then(|v| v.as_str())
                    .map(|s| parse_vec3(s, [0.0, 0.0, 0.0]))
                    .unwrap_or([0.0, 0.0, 0.0]);
                ProjectPropertyKind::Color { default }
            }
            "combo" => {
                let mut options = Vec::new();
                if let Some(arr) = obj.get("options").and_then(|v| v.as_array()) {
                    for opt in arr {
                        let lbl = opt
                            .get("label")
                            .and_then(|v| v.as_str())
                            .unwrap_or("")
                            .to_string();
                        let val = opt
                            .get("value")
                            .map(|v| match v {
                                Value::String(s) => s.clone(),
                                other => other.to_string(),
                            })
                            .unwrap_or_default();
                        if !val.is_empty() {
                            options.push((if lbl.is_empty() { val.clone() } else { lbl }, val));
                        }
                    }
                }
                let default = obj
                    .get("value")
                    .map(|v| match v {
                        Value::String(s) => s.clone(),
                        other => other.to_string(),
                    })
                    .unwrap_or_default();
                ProjectPropertyKind::Combo { options, default }
            }
            "textinput" => {
                let default = obj
                    .get("value")
                    .and_then(|v| v.as_str())
                    .unwrap_or("")
                    .to_string();
                ProjectPropertyKind::Text { default }
            }
            // Skip static display-only `text`/`group` headers.
            _ => continue,
        };

        defs.push(ProjectPropertyDef {
            key: key.clone(),
            label,
            order,
            condition,
            kind,
        });
    }

    defs.sort_by(|a, b| a.order.cmp(&b.order).then_with(|| a.key.cmp(&b.key)));
    Ok(defs)
}

pub fn default_property_map(defs: &[ProjectPropertyDef]) -> BTreeMap<String, ScenePropertyValue> {
    defs.iter()
        .map(|d| (d.key.clone(), d.default_value()))
        .collect()
}

/// Evaluates a Wallpaper Engine `project.json` property `condition` expression
/// (e.g. `insidering.value == true`, `style_left.value == "cycle" && mode_combo.value == "dual"`,
/// `mouse1.value`) against the current property values.
/// Fails open (`true`) for unrecognized syntax or missing referenced keys so valid properties
/// are never hidden unexpectedly.
pub fn evaluate_property_condition(
    expr: &str,
    values: &BTreeMap<String, ScenePropertyValue>,
) -> bool {
    let trimmed = strip_outer_parens(expr.trim());
    if trimmed.is_empty() {
        return true;
    }
    if let Some(parts) = split_top_level_op(trimmed, "||") {
        return parts
            .into_iter()
            .any(|p| evaluate_property_condition(p, values));
    }
    if let Some(parts) = split_top_level_op(trimmed, "&&") {
        return parts
            .into_iter()
            .all(|p| evaluate_property_condition(p, values));
    }
    if let Some(rest) = trimmed.strip_prefix('!')
        && !rest.starts_with('=')
    {
        return !evaluate_property_condition(rest, values);
    }

    for op in ["==", "!=", "<=", ">=", "<", ">"] {
        if let Some((lhs, rhs)) = split_top_level_binary(trimmed, op) {
            return eval_condition_comparison(lhs.trim(), op, rhs.trim(), values);
        }
    }

    // Bare truthy check: e.g. `mouse1.value` or `steamonoff`
    let key = trimmed.strip_suffix(".value").unwrap_or(trimmed).trim();
    match values.get(key) {
        Some(ScenePropertyValue::Bool(b)) => *b,
        Some(ScenePropertyValue::Float(f)) => f.abs() > 1e-6,
        Some(ScenePropertyValue::String(s)) => {
            let t = s.trim();
            !t.is_empty() && t != "0" && !t.eq_ignore_ascii_case("false")
        }
        Some(ScenePropertyValue::Color(_)) | None => true,
    }
}

fn strip_outer_parens(mut s: &str) -> &str {
    loop {
        if !(s.starts_with('(') && s.ends_with(')')) {
            return s;
        }
        let mut depth = 0i32;
        let mut in_quote: Option<char> = None;
        let mut wraps_entire = true;
        let bytes = s.as_bytes();
        for (i, ch) in s.char_indices() {
            if let Some(q) = in_quote {
                if ch == q && (i == 0 || bytes[i - 1] != b'\\') {
                    in_quote = None;
                }
                continue;
            }
            match ch {
                '"' | '\'' => in_quote = Some(ch),
                '(' => depth += 1,
                ')' => {
                    depth -= 1;
                    if depth == 0 && i < s.len() - 1 {
                        wraps_entire = false;
                        break;
                    }
                }
                _ => {}
            }
        }
        if wraps_entire && depth == 0 {
            s = s[1..s.len() - 1].trim();
        } else {
            return s;
        }
    }
}

fn split_top_level_op<'a>(s: &'a str, op: &str) -> Option<Vec<&'a str>> {
    let mut parts = Vec::new();
    let mut start = 0usize;
    let mut depth = 0i32;
    let mut in_quote: Option<char> = None;
    let bytes = s.as_bytes();
    let op_bytes = op.as_bytes();
    let mut i = 0usize;
    while i < bytes.len() {
        let b = bytes[i];
        if let Some(q) = in_quote {
            if b as char == q && (i == 0 || bytes[i - 1] != b'\\') {
                in_quote = None;
            }
            i += 1;
            continue;
        }
        match b {
            b'"' | b'\'' => {
                in_quote = Some(b as char);
                i += 1;
            }
            b'(' => {
                depth += 1;
                i += 1;
            }
            b')' => {
                depth -= 1;
                i += 1;
            }
            _ if depth == 0 && bytes[i..].starts_with(op_bytes) => {
                parts.push(&s[start..i]);
                i += op_bytes.len();
                start = i;
            }
            _ => i += 1,
        }
    }
    if parts.is_empty() {
        None
    } else {
        parts.push(&s[start..]);
        Some(parts)
    }
}

fn split_top_level_binary<'a>(s: &'a str, op: &str) -> Option<(&'a str, &'a str)> {
    let mut depth = 0i32;
    let mut in_quote: Option<char> = None;
    let bytes = s.as_bytes();
    let op_bytes = op.as_bytes();
    let mut i = 0usize;
    while i < bytes.len() {
        let b = bytes[i];
        if let Some(q) = in_quote {
            if b as char == q && (i == 0 || bytes[i - 1] != b'\\') {
                in_quote = None;
            }
            i += 1;
            continue;
        }
        match b {
            b'"' | b'\'' => {
                in_quote = Some(b as char);
                i += 1;
            }
            b'(' => {
                depth += 1;
                i += 1;
            }
            b')' => {
                depth -= 1;
                i += 1;
            }
            _ if depth == 0 && bytes[i..].starts_with(op_bytes) => {
                // Avoid matching single `<`/`>` as prefix of `<=`/`>=`.
                if op.len() == 1 && bytes.get(i + 1) == Some(&b'=') {
                    i += 2;
                    continue;
                }
                return Some((&s[..i], &s[i + op_bytes.len()..]));
            }
            _ => i += 1,
        }
    }
    None
}

fn unquote_literal(s: &str) -> &str {
    let t = s.trim();
    if t.len() >= 2
        && ((t.starts_with('"') && t.ends_with('"')) || (t.starts_with('\'') && t.ends_with('\'')))
    {
        &t[1..t.len() - 1]
    } else {
        t
    }
}

fn eval_condition_comparison(
    lhs: &str,
    op: &str,
    rhs: &str,
    values: &BTreeMap<String, ScenePropertyValue>,
) -> bool {
    let key = lhs.strip_suffix(".value").unwrap_or(lhs).trim();
    let Some(val) = values.get(key) else {
        return true;
    };
    let lit = unquote_literal(rhs);
    match val {
        ScenePropertyValue::Bool(b) => {
            let rhs_bool = if lit.eq_ignore_ascii_case("true") || lit == "1" {
                true
            } else if lit.eq_ignore_ascii_case("false") || lit == "0" {
                false
            } else {
                return true;
            };
            match op {
                "==" => *b == rhs_bool,
                "!=" => *b != rhs_bool,
                _ => true,
            }
        }
        ScenePropertyValue::Float(f) => {
            let Ok(rhs_f) = lit.parse::<f32>() else {
                return true;
            };
            match op {
                "==" => (*f - rhs_f).abs() < 1e-4,
                "!=" => (*f - rhs_f).abs() >= 1e-4,
                "<" => *f < rhs_f,
                "<=" => *f <= rhs_f + 1e-4,
                ">" => *f > rhs_f,
                ">=" => *f >= rhs_f - 1e-4,
                _ => true,
            }
        }
        ScenePropertyValue::String(s) => {
            if let (Ok(lf), Ok(rf)) = (s.trim().parse::<f32>(), lit.parse::<f32>())
                && matches!(op, "<" | "<=" | ">" | ">=")
            {
                return match op {
                    "<" => lf < rf,
                    "<=" => lf <= rf + 1e-4,
                    ">" => lf > rf,
                    ">=" => lf >= rf - 1e-4,
                    _ => true,
                };
            }
            match op {
                "==" => s.trim() == lit,
                "!=" => s.trim() != lit,
                _ => true,
            }
        }
        ScenePropertyValue::Color(_) => true,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_project_properties_ordered() {
        let json = r#"{
            "general": {
                "properties": {
                    "rain_toggle": { "order": 2, "text": "Enable Rain", "type": "bool", "value": true },
                    "speed": { "order": 1, "text": "Animation Speed", "type": "slider", "min": 0, "max": 2, "value": 1.2 },
                    "schemecolor": { "order": 0, "text": "ui_browse_properties_scheme_color", "type": "color", "value": "0.1 0.4 0.8" }
                }
            }
        }"#;
        let defs = parse_project_properties_str(json).unwrap();
        assert_eq!(defs.len(), 3);
        assert_eq!(defs[0].key, "schemecolor");
        assert_eq!(defs[1].key, "speed");
        assert_eq!(defs[2].key, "rain_toggle");
    }

    #[test]
    fn normalizes_inverted_slider_min_max_without_clamping_default_to_bound() {
        let json = r#"{
            "general": {
                "properties": {
                    "eyemaxdistance": { "order": 1, "text": "Eye Max Distance", "type": "slider", "min": 100, "max": -100, "value": 10 }
                }
            }
        }"#;
        let defs = parse_project_properties_str(json).unwrap();
        assert_eq!(defs.len(), 1);
        match &defs[0].kind {
            ProjectPropertyKind::Slider {
                min, max, default, ..
            } => {
                assert_eq!(*min, -100.0);
                assert_eq!(*max, 100.0);
                assert_eq!(*default, 10.0);
            }
            other => panic!("expected Slider, got {other:?}"),
        }
    }

    #[test]
    fn parses_property_conditions_and_explicit_slider_step() {
        let json = r#"{
            "general": {
                "properties": {
                    "insidering": { "order": 1, "text": "Inside Ring", "type": "bool", "value": false },
                    "audiovisualizercolor": { "order": 2, "text": "Audio Visualizer Color", "type": "color", "value": "0.5 0 0.5", "condition": "insidering.value == true" },
                    "volume": { "order": 3, "text": "Music", "type": "slider", "min": 0, "max": 1, "step": 0.1, "fraction": true, "value": 0.7 },
                    "count": { "order": 4, "text": "Count", "type": "slider", "min": 1, "max": 10, "fraction": false, "value": 5 }
                }
            }
        }"#;
        let defs = parse_project_properties_str(json).unwrap();
        assert_eq!(
            defs[1].condition.as_deref(),
            Some("insidering.value == true")
        );
        match &defs[2].kind {
            ProjectPropertyKind::Slider { step, .. } => assert!((*step - 0.1).abs() < 1e-5),
            other => panic!("expected Slider, got {other:?}"),
        }
        match &defs[3].kind {
            ProjectPropertyKind::Slider { step, .. } => assert!((*step - 1.0).abs() < 1e-5),
            other => panic!("expected Slider, got {other:?}"),
        }
    }

    #[test]
    fn evaluates_property_conditions() {
        let mut vals = BTreeMap::new();
        vals.insert("insidering".into(), ScenePropertyValue::Bool(false));
        vals.insert(
            "mode_combo".into(),
            ScenePropertyValue::String("dual".into()),
        );
        vals.insert(
            "style_left".into(),
            ScenePropertyValue::String("cycle".into()),
        );
        vals.insert("mouse1".into(), ScenePropertyValue::Bool(true));

        assert!(!evaluate_property_condition(
            "insidering.value == true",
            &vals
        ));
        vals.insert("insidering".into(), ScenePropertyValue::Bool(true));
        assert!(evaluate_property_condition(
            "insidering.value == true",
            &vals
        ));

        assert!(evaluate_property_condition(
            r#"style_left.value == "cycle" && mode_combo.value == "dual""#,
            &vals
        ));
        assert!(!evaluate_property_condition(
            r#"mode_combo.value == "stretched""#,
            &vals
        ));
        assert!(evaluate_property_condition(
            r#"style_left.value != "big""#,
            &vals
        ));
        assert!(evaluate_property_condition("mouse1.value", &vals));
        assert!(!evaluate_property_condition("!mouse1.value", &vals));
        // Unknown referenced keys fail open so valid properties are not hidden.
        assert!(evaluate_property_condition("unknown_group.value", &vals));
    }
}
