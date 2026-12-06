use serde::de::{self, Deserializer};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::BTreeMap;
use vitrail_proto::ScenePropertyValue;

/// Polymorphic value used throughout Wallpaper Engine JSON manifests:
/// accepts either a plain JSON value (`0.5`, `true`, `"1 0 0"`) OR a property-bound
/// object `{ "value": ..., "user": "prop_name" }` / `{ "value": ..., "script": "..." }`.
#[derive(Debug, Clone, PartialEq)]
pub struct SceneValue<T> {
    pub value: Option<T>,
    pub user_property: Option<String>,
    pub user_condition: Option<String>,
    pub script: Option<String>,
    pub script_properties: BTreeMap<String, Value>,
}

impl<T> Default for SceneValue<T> {
    fn default() -> Self {
        Self {
            value: None,
            user_property: None,
            user_condition: None,
            script: None,
            script_properties: BTreeMap::new(),
        }
    }
}

fn extract_script_fields(
    map: &mut serde_json::Map<String, Value>,
) -> (Option<String>, BTreeMap<String, Value>) {
    let script = map
        .remove("script")
        .and_then(|s| s.as_str().map(str::to_string))
        .filter(|s| !s.trim().is_empty());
    let script_properties = match map.remove("scriptproperties") {
        Some(Value::Object(props)) => props.into_iter().collect(),
        _ => BTreeMap::new(),
    };
    (script, script_properties)
}

impl<'de, T> Deserialize<'de> for SceneValue<T>
where
    T: de::DeserializeOwned,
{
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: Deserializer<'de>,
    {
        let raw = Value::deserialize(deserializer)?;
        match raw {
            Value::Null => Ok(Self::default()),
            Value::Object(mut map) => {
                let (user_property, user_condition) = match map.remove("user") {
                    Some(Value::String(s)) => (Some(s), None),
                    Some(Value::Object(mut uo)) => {
                        let name = uo
                            .remove("name")
                            .and_then(|n| n.as_str().map(str::to_string));
                        let cond = uo.remove("condition").and_then(|c| match c {
                            Value::String(s) => Some(s),
                            Value::Number(n) => Some(n.to_string()),
                            Value::Bool(b) => Some(if b { "1" } else { "0" }.to_string()),
                            _ => None,
                        });
                        (name, cond)
                    }
                    _ => (None, None),
                };
                let (script, script_properties) = extract_script_fields(&mut map);
                let value = map
                    .remove("value")
                    .and_then(|v| serde_json::from_value::<T>(v).ok());
                Ok(Self {
                    value,
                    user_property,
                    user_condition,
                    script,
                    script_properties,
                })
            }
            other => {
                let value = serde_json::from_value::<T>(other).ok();
                Ok(Self {
                    value,
                    user_property: None,
                    user_condition: None,
                    script: None,
                    script_properties: BTreeMap::new(),
                })
            }
        }
    }
}

impl SceneValue<bool> {
    pub fn resolve(&self, default: bool, overrides: &BTreeMap<String, ScenePropertyValue>) -> bool {
        if let Some(key) = &self.user_property
            && let Some(ov) = overrides.get(key)
        {
            if let Some(cond) = &self.user_condition {
                return match ov {
                    ScenePropertyValue::String(s) => s.trim() == cond.trim(),
                    ScenePropertyValue::Bool(b) => {
                        let c = cond.trim();
                        (*b && (c == "1" || c.eq_ignore_ascii_case("true")))
                            || (!*b && (c == "0" || c.eq_ignore_ascii_case("false")))
                    }
                    ScenePropertyValue::Float(f) => cond
                        .trim()
                        .parse::<f32>()
                        .ok()
                        .map(|c| (f - c).abs() < 1e-3)
                        .unwrap_or(false),
                    ScenePropertyValue::Color(_) => self.value.unwrap_or(default),
                };
            }
            if let ScenePropertyValue::Bool(v) = ov {
                return *v;
            }
        }
        self.value.unwrap_or(default)
    }
}

impl SceneValue<f32> {
    pub fn resolve(&self, default: f32, overrides: &BTreeMap<String, ScenePropertyValue>) -> f32 {
        if let Some(key) = &self.user_property
            && let Some(ScenePropertyValue::Float(v)) = overrides.get(key)
        {
            return *v;
        }
        self.value.unwrap_or(default)
    }
}

impl SceneValue<String> {
    pub fn resolve_color(
        &self,
        default: [f32; 3],
        overrides: &BTreeMap<String, ScenePropertyValue>,
    ) -> [f32; 3] {
        if let Some(key) = &self.user_property
            && let Some(ScenePropertyValue::Color(c)) = overrides.get(key)
        {
            return *c;
        }
        self.value
            .as_deref()
            .map(|s| parse_vec3(s, default))
            .unwrap_or(default)
    }

    pub fn resolve_string(
        &self,
        default: &str,
        overrides: &BTreeMap<String, ScenePropertyValue>,
    ) -> String {
        if let Some(key) = &self.user_property
            && let Some(ov) = overrides.get(key)
        {
            return match ov {
                ScenePropertyValue::String(s) => s.clone(),
                ScenePropertyValue::Bool(b) => b.to_string(),
                ScenePropertyValue::Float(f) => f.to_string(),
                ScenePropertyValue::Color(c) => format!("{} {} {}", c[0], c[1], c[2]),
            };
        }
        self.value.as_deref().unwrap_or(default).to_string()
    }
}

pub fn parse_vec2(raw: &str, default: [f32; 2]) -> [f32; 2] {
    let mut it = raw.split_whitespace().filter_map(|t| t.parse::<f32>().ok());
    let x = it.next().unwrap_or(default[0]);
    let y = it.next().unwrap_or(default[1]);
    [x, y]
}

pub fn parse_vec3(raw: &str, default: [f32; 3]) -> [f32; 3] {
    let mut it = raw.split_whitespace().filter_map(|t| t.parse::<f32>().ok());
    let x = it.next().unwrap_or(default[0]);
    let y = it.next().unwrap_or(default[1]);
    let z = it.next().unwrap_or(default[2]);
    [x, y, z]
}

pub fn parse_vec4(raw: &str, default: [f32; 4]) -> [f32; 4] {
    let mut it = raw.split_whitespace().filter_map(|t| t.parse::<f32>().ok());
    let x = it.next().unwrap_or(default[0]);
    let y = it.next().unwrap_or(default[1]);
    let z = it.next().unwrap_or(default[2]);
    let w = it.next().unwrap_or(default[3]);
    [x, y, z, w]
}

fn deserialize_combos<'de, D>(deserializer: D) -> Result<BTreeMap<String, i32>, D::Error>
where
    D: Deserializer<'de>,
{
    let raw = Option::<BTreeMap<String, Value>>::deserialize(deserializer)?;
    let mut out = BTreeMap::new();
    if let Some(map) = raw {
        for (k, v) in map {
            let parsed = match v {
                Value::Number(n) => n.as_i64().map(|x| x as i32),
                Value::Bool(b) => Some(i32::from(b)),
                Value::String(s) => s.trim().parse::<i32>().ok(),
                _ => None,
            };
            if let Some(val) = parsed {
                out.insert(k, val);
            }
        }
    }
    Ok(out)
}

fn deserialize_f32_flexible<'de, D>(deserializer: D) -> Result<SceneValue<f32>, D::Error>
where
    D: Deserializer<'de>,
{
    let raw = Value::deserialize(deserializer)?;
    let extract_f32 = |v: &Value| -> Option<f32> {
        match v {
            Value::Number(n) => n.as_f64().map(|f| f as f32),
            Value::String(s) => s.trim().parse::<f32>().ok(),
            Value::Bool(b) => Some(if *b { 1.0 } else { 0.0 }),
            _ => None,
        }
    };
    match raw {
        Value::Null => Ok(SceneValue::default()),
        Value::Object(mut map) => {
            let (user_property, user_condition) = match map.remove("user") {
                Some(Value::String(s)) => (Some(s), None),
                Some(Value::Object(mut uo)) => {
                    let name = uo
                        .remove("name")
                        .and_then(|n| n.as_str().map(str::to_string));
                    let cond = uo.remove("condition").and_then(|c| match c {
                        Value::String(s) => Some(s),
                        Value::Number(n) => Some(n.to_string()),
                        Value::Bool(b) => Some(if b { "1" } else { "0" }.to_string()),
                        _ => None,
                    });
                    (name, cond)
                }
                _ => (None, None),
            };
            let (script, script_properties) = extract_script_fields(&mut map);
            let value = map.get("value").and_then(extract_f32);
            Ok(SceneValue {
                value,
                user_property,
                user_condition,
                script,
                script_properties,
            })
        }
        other => Ok(SceneValue {
            value: extract_f32(&other),
            user_property: None,
            user_condition: None,
            script: None,
            script_properties: BTreeMap::new(),
        }),
    }
}

fn deserialize_null_default_u32<'de, D>(deserializer: D) -> Result<u32, D::Error>
where
    D: Deserializer<'de>,
{
    Ok(Option::<u32>::deserialize(deserializer)?.unwrap_or(0))
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(default)]
pub struct OrthoProjection {
    #[serde(deserialize_with = "deserialize_null_default_u32")]
    pub width: u32,
    #[serde(deserialize_with = "deserialize_null_default_u32")]
    pub height: u32,
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(default)]
pub struct SceneGeneral {
    pub orthogonalprojection: Option<OrthoProjection>,
    pub clearcolor: SceneValue<String>,
    pub cameraparallax: SceneValue<bool>,
    #[serde(deserialize_with = "deserialize_f32_flexible", default)]
    pub cameraparallaxamount: SceneValue<f32>,
    #[serde(deserialize_with = "deserialize_f32_flexible", default)]
    pub cameraparallaxdelay: SceneValue<f32>,
    #[serde(deserialize_with = "deserialize_f32_flexible", default)]
    pub cameraparallaxmouseinfluence: SceneValue<f32>,
    pub camerashake: SceneValue<bool>,
    #[serde(deserialize_with = "deserialize_f32_flexible", default)]
    pub camerashakeamplitude: SceneValue<f32>,
    #[serde(deserialize_with = "deserialize_f32_flexible", default)]
    pub camerashakeroughness: SceneValue<f32>,
    #[serde(deserialize_with = "deserialize_f32_flexible", default)]
    pub camerashakespeed: SceneValue<f32>,
    pub bloom: SceneValue<bool>,
    #[serde(deserialize_with = "deserialize_f32_flexible", default)]
    pub bloomstrength: SceneValue<f32>,
    #[serde(deserialize_with = "deserialize_f32_flexible", default)]
    pub bloomthreshold: SceneValue<f32>,
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(default)]
pub struct LayerEffectPassOverride {
    #[serde(deserialize_with = "deserialize_combos", default)]
    pub combos: BTreeMap<String, i32>,
    #[serde(default)]
    pub constantshadervalues: BTreeMap<String, Value>,
    #[serde(default)]
    pub textures: Vec<Option<String>>,
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(default)]
pub struct LayerEffectOverride {
    pub file: String,
    pub name: Option<String>,
    pub visible: SceneValue<bool>,
    #[serde(default)]
    pub passes: Vec<LayerEffectPassOverride>,
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(default)]
pub struct ParticleInstanceOverride {
    #[serde(deserialize_with = "deserialize_f32_flexible", default)]
    pub rate: SceneValue<f32>,
    #[serde(deserialize_with = "deserialize_f32_flexible", default)]
    pub lifetime: SceneValue<f32>,
    #[serde(deserialize_with = "deserialize_f32_flexible", default)]
    pub alpha: SceneValue<f32>,
    #[serde(deserialize_with = "deserialize_f32_flexible", default)]
    pub count: SceneValue<f32>,
    #[serde(deserialize_with = "deserialize_f32_flexible", default)]
    pub size: SceneValue<f32>,
    #[serde(deserialize_with = "deserialize_f32_flexible", default)]
    pub speed: SceneValue<f32>,
    pub colorn: SceneValue<String>,
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(default)]
pub struct AnimationLayerDef {
    pub id: Option<i64>,
    pub name: Option<String>,
    #[serde(deserialize_with = "deserialize_null_default_u32", default)]
    pub animation: u32,
    #[serde(deserialize_with = "deserialize_f32_flexible", default)]
    pub rate: SceneValue<f32>,
    #[serde(deserialize_with = "deserialize_f32_flexible", default)]
    pub blend: SceneValue<f32>,
    pub visible: SceneValue<bool>,
    pub additive: bool,
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(default)]
pub struct TextDropShadowDef {
    pub enabled: bool,
    #[serde(deserialize_with = "deserialize_f32_flexible", default)]
    pub alpha: SceneValue<f32>,
    #[serde(deserialize_with = "deserialize_f32_flexible", default)]
    pub blur: SceneValue<f32>,
    pub color: SceneValue<String>,
    #[serde(deserialize_with = "deserialize_f32_flexible", default)]
    pub distance: SceneValue<f32>,
    #[serde(deserialize_with = "deserialize_f32_flexible", default)]
    pub direction: SceneValue<f32>,
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(default)]
pub struct SceneObject {
    pub id: Option<i64>,
    pub parent: Option<i64>,
    pub name: Option<String>,
    pub image: Option<String>,
    pub particle: Option<String>,
    pub model: Option<String>,
    pub text: Option<SceneValue<String>>,
    pub font: Option<String>,
    #[serde(deserialize_with = "deserialize_f32_flexible", default)]
    pub pointsize: SceneValue<f32>,
    pub horizontalalign: Option<String>,
    pub verticalalign: Option<String>,
    #[serde(deserialize_with = "deserialize_f32_flexible", default)]
    pub padding: SceneValue<f32>,
    pub opaquebackground: SceneValue<bool>,
    pub backgroundcolor: SceneValue<String>,
    pub limitwidth: SceneValue<bool>,
    #[serde(deserialize_with = "deserialize_f32_flexible", default)]
    pub maxwidth: SceneValue<f32>,
    pub limitrows: SceneValue<bool>,
    #[serde(deserialize_with = "deserialize_f32_flexible", default)]
    pub maxrows: SceneValue<f32>,
    pub ellipsis: SceneValue<bool>,
    pub dropshadow: Option<Value>,
    pub sound: Option<Vec<Value>>,
    #[serde(default)]
    pub playbackmode: Option<String>,
    #[serde(deserialize_with = "deserialize_f32_flexible", default)]
    pub volume: SceneValue<f32>,
    #[serde(default)]
    pub mintime: f32,
    #[serde(default)]
    pub maxtime: f32,
    #[serde(default)]
    pub startsilent: bool,
    pub origin: SceneValue<String>,
    pub scale: SceneValue<String>,
    pub angles: SceneValue<String>,
    pub size: SceneValue<String>,
    #[serde(rename = "parallaxDepth", default)]
    pub parallax_depth: SceneValue<String>,
    #[serde(deserialize_with = "deserialize_f32_flexible", default)]
    pub alpha: SceneValue<f32>,
    pub color: SceneValue<String>,
    #[serde(rename = "colorBlendMode", default)]
    pub color_blend_mode: i32,
    pub visible: SceneValue<bool>,
    pub copybackground: Option<bool>,
    pub alignment: Option<String>,
    pub instanceoverride: Option<ParticleInstanceOverride>,
    #[serde(default)]
    pub animationlayers: Vec<AnimationLayerDef>,
    #[serde(default)]
    pub effects: Vec<LayerEffectOverride>,
}

impl SceneObject {
    /// Extracts all non-empty sound asset paths declared in `sound: [...]`.
    pub fn sound_paths(&self) -> Vec<String> {
        let Some(arr) = &self.sound else {
            return Vec::new();
        };
        arr.iter()
            .filter_map(|v| match v {
                Value::String(s) => {
                    let trimmed = s.trim();
                    (!trimmed.is_empty()).then(|| trimmed.to_string())
                }
                _ => None,
            })
            .collect()
    }

    /// Safely decodes `dropshadow` whether it appears as an object, boolean, or null.
    pub fn parsed_dropshadow(&self) -> Option<TextDropShadowDef> {
        let val = self.dropshadow.as_ref()?;
        match val {
            Value::Bool(true) => Some(TextDropShadowDef {
                enabled: true,
                ..Default::default()
            }),
            Value::Object(_) => serde_json::from_value::<TextDropShadowDef>(val.clone()).ok(),
            _ => None,
        }
    }
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(default)]
pub struct SceneDocument {
    pub general: SceneGeneral,
    #[serde(default)]
    pub objects: Vec<SceneObject>,
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(default)]
pub struct ModelDocument {
    pub material: String,
    pub autosize: bool,
    pub width: Option<f32>,
    pub height: Option<f32>,
    pub fullscreen: bool,
    pub solidlayer: bool,
    pub puppet: Option<String>,
    pub cropoffset: Option<String>,
}

#[derive(Debug, Clone, Default, Deserialize, Serialize)]
#[serde(default)]
pub struct MaterialPass {
    pub shader: String,
    pub blending: Option<String>,
    pub cullmode: Option<String>,
    pub depthtest: Option<String>,
    pub depthwrite: Option<String>,
    #[serde(deserialize_with = "deserialize_combos", default)]
    pub combos: BTreeMap<String, i32>,
    #[serde(default)]
    pub constantshadervalues: BTreeMap<String, Value>,
    #[serde(default)]
    pub textures: Vec<Option<String>>,
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(default)]
pub struct MaterialDocument {
    #[serde(default)]
    pub passes: Vec<MaterialPass>,
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(default)]
pub struct EffectPassRef {
    pub material: Option<String>,
    pub target: Option<String>,
    pub command: Option<String>,
    #[serde(default)]
    pub bind: Vec<EffectTextureBind>,
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(default)]
pub struct EffectTextureBind {
    pub name: String,
    pub index: usize,
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(default)]
pub struct EffectFboDef {
    pub name: String,
    #[serde(default = "default_fbo_scale")]
    pub scale: f32,
}

fn default_fbo_scale() -> f32 {
    1.0
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(default)]
pub struct EffectDocument {
    pub name: Option<String>,
    #[serde(default)]
    pub fbos: Vec<EffectFboDef>,
    #[serde(default)]
    pub passes: Vec<EffectPassRef>,
}

/// Resolves a `constantshadervalues` JSON entry (plain scalar/string OR `{value, user}` object)
/// into a 1..4 float tuple, applying runtime `project.json` overrides when bound.
pub fn resolve_shader_constant(
    raw: &Value,
    overrides: &BTreeMap<String, ScenePropertyValue>,
) -> Option<Vec<f32>> {
    let (inner, user_key) = match raw {
        Value::Object(map) => {
            let key = map.get("user").and_then(|u| match u {
                Value::String(s) => Some(s.as_str()),
                Value::Object(uo) => uo.get("name").and_then(|n| n.as_str()),
                _ => None,
            });
            (map.get("value").unwrap_or(raw), key)
        }
        other => (other, None),
    };

    if let Some(key) = user_key
        && let Some(ov) = overrides.get(key)
    {
        return match ov {
            ScenePropertyValue::Float(v) => Some(vec![*v]),
            ScenePropertyValue::Bool(b) => Some(vec![if *b { 1.0 } else { 0.0 }]),
            ScenePropertyValue::Color(c) => Some(vec![c[0], c[1], c[2]]),
            ScenePropertyValue::String(s) => {
                let nums: Vec<f32> = s
                    .split_whitespace()
                    .filter_map(|t| t.parse::<f32>().ok())
                    .collect();
                if nums.is_empty() { None } else { Some(nums) }
            }
        };
    }

    match inner {
        Value::Number(n) => n.as_f64().map(|f| vec![f as f32]),
        Value::Bool(b) => Some(vec![if *b { 1.0 } else { 0.0 }]),
        Value::String(s) => {
            let nums: Vec<f32> = s
                .split_whitespace()
                .filter_map(|t| t.parse::<f32>().ok())
                .collect();
            if nums.is_empty() { None } else { Some(nums) }
        }
        _ => None,
    }
}

/// Extracts an embedded SceneScript source + `scriptproperties` from a raw JSON
/// `constantshadervalues` value object (`{ "value": ..., "script": "...", "scriptproperties": {...} }`).
pub fn extract_shader_constant_script(raw: &Value) -> Option<(String, BTreeMap<String, Value>)> {
    let map = raw.as_object()?;
    let script = map
        .get("script")
        .and_then(|s| s.as_str())
        .map(str::to_string)
        .filter(|s| !s.trim().is_empty())?;
    let props = match map.get("scriptproperties") {
        Some(Value::Object(p)) => p.iter().map(|(k, v)| (k.clone(), v.clone())).collect(),
        _ => BTreeMap::new(),
    };
    Some((script, props))
}

pub fn parse_json_lenient<'a, T: Deserialize<'a>>(raw: &'a str) -> Result<T, serde_json::Error> {
    let clean = raw.trim_start_matches('\u{feff}');
    serde_json::from_str(clean)
}

#[allow(dead_code)]
fn _assert_de_error_used<E: de::Error>() {}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_scene_value_plain_and_property_bound() {
        let json = r#"{
            "general": {
                "orthogonalprojection": { "width": 1920, "height": 1080 },
                "clearcolor": { "value": "0.1 0.2 0.3", "user": "schemecolor" },
                "cameraparallax": true,
                "cameraparallaxamount": { "value": 0.65, "user": "parallax_amt" }
            },
            "objects": [
                {
                    "id": 1,
                    "name": "BG",
                    "image": "models/bg.json",
                    "origin": "960 540 0",
                    "size": "1920 1080",
                    "visible": { "value": true, "user": { "name": "show_bg", "condition": "1" } }
                }
            ]
        }"#;

        let doc: SceneDocument = parse_json_lenient(json).expect("scene parse");
        let mut ov = BTreeMap::new();
        ov.insert(
            "schemecolor".to_string(),
            ScenePropertyValue::Color([0.9, 0.5, 0.1]),
        );
        ov.insert("parallax_amt".to_string(), ScenePropertyValue::Float(0.25));
        ov.insert("show_bg".to_string(), ScenePropertyValue::Bool(false));

        assert_eq!(
            doc.general.clearcolor.resolve_color([0.0; 3], &ov),
            [0.9, 0.5, 0.1]
        );
        assert!((doc.general.cameraparallaxamount.resolve(0.5, &ov) - 0.25).abs() < 1e-4);
        assert!(!doc.objects[0].visible.resolve(true, &ov));
    }

    #[test]
    fn parses_sound_object_with_user_bound_volume() {
        let json = r#"{
            "objects": [
                {
                    "id": 72,
                    "name": "Music",
                    "playbackmode": "loop",
                    "mintime": 1.0,
                    "maxtime": 5.0,
                    "startsilent": false,
                    "sound": ["sounds/bgm.mp3", "sounds/bgm2.ogg"],
                    "volume": { "user": "music", "value": 0.35 }
                }
            ]
        }"#;
        let doc: SceneDocument = parse_json_lenient(json).expect("sound parse");
        let obj = &doc.objects[0];
        assert_eq!(obj.sound_paths(), vec!["sounds/bgm.mp3", "sounds/bgm2.ogg"]);
        assert_eq!(obj.playbackmode.as_deref(), Some("loop"));
        assert!((obj.volume.resolve(1.0, &BTreeMap::new()) - 0.35).abs() < 1e-4);
        let mut ov = BTreeMap::new();
        ov.insert("music".to_string(), ScenePropertyValue::Float(0.8));
        assert!((obj.volume.resolve(1.0, &ov) - 0.8).abs() < 1e-4);
    }

    #[test]
    fn parses_text_object_with_styling_and_dropshadow_variants() {
        let json = r#"{
            "objects": [
                {
                    "id": 10,
                    "name": "Clock",
                    "text": { "value": "12:34", "script": "export function update(v) { return v; }" },
                    "font": "systemfont_Arial",
                    "pointsize": 48,
                    "horizontalalign": "center",
                    "verticalalign": "center",
                    "padding": "8.0",
                    "opaquebackground": true,
                    "backgroundcolor": "0.1 0.2 0.3",
                    "limitwidth": true,
                    "maxwidth": { "value": 400.0 },
                    "limitrows": true,
                    "maxrows": 2,
                    "ellipsis": true,
                    "dropshadow": { "enabled": true, "alpha": 0.8, "blur": 4, "color": "0 0 0", "distance": 3, "direction": 45 }
                },
                {
                    "id": 11,
                    "name": "Plain",
                    "text": "Hello",
                    "dropshadow": false
                }
            ]
        }"#;
        let doc: SceneDocument = parse_json_lenient(json).expect("text parse");
        let clock = &doc.objects[0];
        assert_eq!(clock.font.as_deref(), Some("systemfont_Arial"));
        assert!((clock.pointsize.resolve(16.0, &BTreeMap::new()) - 48.0).abs() < 1e-4);
        assert_eq!(clock.horizontalalign.as_deref(), Some("center"));
        assert!(clock.opaquebackground.resolve(false, &BTreeMap::new()));
        assert!((clock.padding.resolve(0.0, &BTreeMap::new()) - 8.0).abs() < 1e-4);
        assert!((clock.maxwidth.resolve(0.0, &BTreeMap::new()) - 400.0).abs() < 1e-4);
        let ds = clock.parsed_dropshadow().expect("dropshadow object");
        assert!(ds.enabled);
        assert!((ds.distance.resolve(0.0, &BTreeMap::new()) - 3.0).abs() < 1e-4);

        let plain = &doc.objects[1];
        assert!(plain.parsed_dropshadow().is_none());
    }
}
