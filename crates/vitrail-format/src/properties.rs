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
                let step = if span <= 2.0 {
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
}
