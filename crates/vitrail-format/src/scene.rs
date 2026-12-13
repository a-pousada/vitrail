use serde::de::{self, Deserializer};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::BTreeMap;
use vitrail_proto::ScenePropertyValue;

/// A single keyframe inside a Wallpaper Engine timeline `animation` channel (`c0`..`c3`).
#[derive(Debug, Clone, PartialEq)]
pub struct SceneKeyframe {
    pub frame: f32,
    pub value: f32,
}

/// Playback mode for Wallpaper Engine timeline animations.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum TimelineMode {
    #[default]
    Loop,
    Single,
    Mirror,
}

/// Keyframe timeline animation attached to a `SceneValue` or shader constant.
#[derive(Debug, Clone, PartialEq)]
pub struct SceneTimelineAnimation {
    pub channels: Vec<Vec<SceneKeyframe>>,
    pub fps: f32,
    pub length: f32,
    pub mode: TimelineMode,
    pub start_paused: bool,
    pub relative: bool,
}

impl SceneTimelineAnimation {
    /// Returns `true` if this timeline automatically animates over time.
    pub fn is_active(&self) -> bool {
        !self.start_paused && self.channels.iter().any(|c| c.len() >= 2)
    }

    /// Evaluates channel `ch` (`0 = c0`, `1 = c1`, `2 = c2`, `3 = c3`) at `elapsed_secs`.
    /// Returns `None` if paused or if the channel has no keyframes.
    pub fn sample_channel(&self, ch: usize, elapsed_secs: f32) -> Option<f32> {
        if self.start_paused {
            return None;
        }
        let keys = self.channels.get(ch)?;
        if keys.is_empty() {
            return None;
        }
        if keys.len() == 1 {
            return Some(keys[0].value);
        }

        let raw_frame = elapsed_secs.max(0.0) * self.fps.max(0.001);
        let len = if self.length > 0.0 {
            self.length
        } else {
            keys.last().map(|k| k.frame).unwrap_or(0.0)
        };
        let frame = if len <= 0.0 {
            0.0
        } else {
            match self.mode {
                TimelineMode::Single => raw_frame.min(len),
                TimelineMode::Loop => raw_frame % len,
                TimelineMode::Mirror => {
                    let period = len * 2.0;
                    let p = raw_frame % period;
                    if p <= len { p } else { period - p }
                }
            }
        };

        if frame <= keys[0].frame {
            return Some(keys[0].value);
        }
        for pair in keys.windows(2) {
            let (k0, k1) = (&pair[0], &pair[1]);
            if frame <= k1.frame {
                let span = (k1.frame - k0.frame).max(1e-6);
                let t = ((frame - k0.frame) / span).clamp(0.0, 1.0);
                // Smooth Hermite ease matches WE's default flat-tangent Bezier handles.
                let s = t * t * (3.0 - 2.0 * t);
                return Some(k0.value + (k1.value - k0.value) * s);
            }
        }
        keys.last().map(|k| k.value)
    }
}

/// Parses a Wallpaper Engine `"animation": { "c0": [...], "options": { ... }, "relative": ... }`
/// object into a `SceneTimelineAnimation`.
pub fn parse_timeline_animation(raw: &Value) -> Option<SceneTimelineAnimation> {
    let obj = raw.as_object()?;
    let mut channels = Vec::new();
    for key in ["c0", "c1", "c2", "c3"] {
        let Some(arr) = obj.get(key).and_then(Value::as_array) else {
            break;
        };
        let mut keys: Vec<SceneKeyframe> = arr
            .iter()
            .filter_map(|item| {
                let m = item.as_object()?;
                let frame = m.get("frame").and_then(Value::as_f64)? as f32;
                let value = m.get("value").and_then(Value::as_f64)? as f32;
                if frame.is_finite() && value.is_finite() {
                    Some(SceneKeyframe { frame, value })
                } else {
                    None
                }
            })
            .collect();
        keys.sort_by(|a, b| a.frame.total_cmp(&b.frame));
        channels.push(keys);
    }
    if channels.is_empty() || channels.iter().all(Vec::is_empty) {
        return None;
    }

    let opts = obj.get("options").and_then(Value::as_object);
    let fps = opts
        .and_then(|o| o.get("fps"))
        .and_then(Value::as_f64)
        .map(|v| v as f32)
        .filter(|v| v.is_finite() && *v > 0.0)
        .unwrap_or(30.0);
    let length = opts
        .and_then(|o| o.get("length"))
        .and_then(Value::as_f64)
        .map(|v| v as f32)
        .filter(|v| v.is_finite() && *v >= 0.0)
        .unwrap_or(0.0);
    let mode = match opts
        .and_then(|o| o.get("mode"))
        .and_then(Value::as_str)
        .map(|s| s.to_ascii_lowercase())
        .as_deref()
    {
        Some("single") => TimelineMode::Single,
        Some("mirror") => TimelineMode::Mirror,
        _ => TimelineMode::Loop,
    };
    let start_paused = opts
        .and_then(|o| o.get("startpaused"))
        .and_then(Value::as_bool)
        .unwrap_or(false);
    let relative = obj
        .get("relative")
        .and_then(Value::as_bool)
        .unwrap_or(false);

    Some(SceneTimelineAnimation {
        channels,
        fps,
        length,
        mode,
        start_paused,
        relative,
    })
}

/// Polymorphic value used throughout Wallpaper Engine JSON manifests:
/// accepts either a plain JSON value (`0.5`, `true`, `"1 0 0"`) OR a property-bound
/// object `{ "value": ..., "user": "prop_name" }` / `{ "value": ..., "script": "..." }` /
/// `{ "value": ..., "animation": { ... } }`.
#[derive(Debug, Clone, PartialEq)]
pub struct SceneValue<T> {
    pub value: Option<T>,
    pub user_property: Option<String>,
    pub user_condition: Option<String>,
    pub script: Option<String>,
    pub script_properties: BTreeMap<String, Value>,
    pub animation: Option<SceneTimelineAnimation>,
}

impl<T> Default for SceneValue<T> {
    fn default() -> Self {
        Self {
            value: None,
            user_property: None,
            user_condition: None,
            script: None,
            script_properties: BTreeMap::new(),
            animation: None,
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
                let animation = map
                    .remove("animation")
                    .as_ref()
                    .and_then(parse_timeline_animation);
                let value = map
                    .remove("value")
                    .and_then(|v| serde_json::from_value::<T>(v).ok());
                Ok(Self {
                    value,
                    user_property,
                    user_condition,
                    script,
                    script_properties,
                    animation,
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
                    animation: None,
                })
            }
        }
    }
}

fn matches_user_condition(ov: &ScenePropertyValue, cond: &str) -> Option<bool> {
    let c = cond.trim();
    if c.is_empty() {
        return None;
    }
    Some(match ov {
        ScenePropertyValue::String(s) => s.trim() == c,
        ScenePropertyValue::Bool(b) => {
            (*b && (c == "1" || c.eq_ignore_ascii_case("true")))
                || (!*b && (c == "0" || c.eq_ignore_ascii_case("false")))
        }
        ScenePropertyValue::Float(f) => c
            .parse::<f32>()
            .ok()
            .map(|target| (f - target).abs() < 1e-3)
            .unwrap_or(false),
        ScenePropertyValue::Color(_) => return None,
    })
}

impl SceneValue<bool> {
    pub fn resolve(&self, default: bool, overrides: &BTreeMap<String, ScenePropertyValue>) -> bool {
        if let Some(key) = &self.user_property
            && let Some(ov) = overrides.get(key)
        {
            if let Some(cond) = &self.user_condition
                && let Some(matched) = matches_user_condition(ov, cond)
            {
                return matched;
            }
            return match ov {
                ScenePropertyValue::Bool(v) => *v,
                ScenePropertyValue::Float(v) => v.abs() > 1e-6,
                ScenePropertyValue::String(s) => {
                    let t = s.trim();
                    !t.is_empty() && t != "0" && !t.eq_ignore_ascii_case("false")
                }
                ScenePropertyValue::Color(_) => self.value.unwrap_or(default),
            };
        }
        self.value.unwrap_or(default)
    }
}

impl SceneValue<f32> {
    pub fn resolve(&self, default: f32, overrides: &BTreeMap<String, ScenePropertyValue>) -> f32 {
        if let Some(key) = &self.user_property
            && let Some(ov) = overrides.get(key)
        {
            if let Some(cond) = &self.user_condition
                && let Some(matched) = matches_user_condition(ov, cond)
            {
                return if matched { 1.0 } else { 0.0 };
            }
            match ov {
                ScenePropertyValue::Float(v) => return *v,
                ScenePropertyValue::Bool(b) => return if *b { 1.0 } else { 0.0 },
                ScenePropertyValue::String(s) => {
                    if let Ok(v) = s.trim().parse::<f32>() {
                        return v;
                    }
                }
                ScenePropertyValue::Color(_) => {}
            }
        }
        self.value.unwrap_or(default)
    }

    pub fn resolve_animated(
        &self,
        default: f32,
        overrides: &BTreeMap<String, ScenePropertyValue>,
        elapsed_secs: f32,
    ) -> f32 {
        let base = self.resolve(default, overrides);
        if let Some(anim) = &self.animation
            && let Some(v) = anim.sample_channel(0, elapsed_secs)
        {
            return if anim.relative { base + v } else { v };
        }
        base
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

    pub fn resolve_vec3(
        &self,
        default: [f32; 3],
        overrides: &BTreeMap<String, ScenePropertyValue>,
    ) -> [f32; 3] {
        if let Some(key) = &self.user_property
            && let Some(ov) = overrides.get(key)
        {
            return match ov {
                ScenePropertyValue::Float(v) => [*v, *v, *v],
                ScenePropertyValue::Color(c) => *c,
                ScenePropertyValue::String(s) => parse_vec3(s, default),
                ScenePropertyValue::Bool(b) => {
                    if *b {
                        [1.0, 1.0, 1.0]
                    } else {
                        [0.0, 0.0, 0.0]
                    }
                }
            };
        }
        self.value
            .as_deref()
            .map(|s| parse_vec3(s, default))
            .unwrap_or(default)
    }

    pub fn resolve_vec3_animated(
        &self,
        default: [f32; 3],
        overrides: &BTreeMap<String, ScenePropertyValue>,
        elapsed_secs: f32,
    ) -> [f32; 3] {
        let mut base = self.resolve_vec3(default, overrides);
        if let Some(anim) = &self.animation {
            for (ch, slot) in base.iter_mut().enumerate() {
                if let Some(v) = anim.sample_channel(ch, elapsed_secs) {
                    if anim.relative {
                        *slot += v;
                    } else {
                        *slot = v;
                    }
                }
            }
        }
        base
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
            let animation = map
                .remove("animation")
                .as_ref()
                .and_then(parse_timeline_animation);
            let value = map.get("value").and_then(extract_f32);
            Ok(SceneValue {
                value,
                user_property,
                user_condition,
                script,
                script_properties,
                animation,
            })
        }
        other => Ok(SceneValue {
            value: extract_f32(&other),
            user_property: None,
            user_condition: None,
            script: None,
            script_properties: BTreeMap::new(),
            animation: None,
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

#[derive(Debug, Clone, Deserialize)]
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
    pub perspective: bool,
    #[serde(default = "default_fov")]
    pub fov: f32,
    #[serde(default = "default_nearz")]
    pub nearz: f32,
    #[serde(default = "default_farz")]
    pub farz: f32,
    #[serde(
        deserialize_with = "deserialize_vec3_or_default_ambient",
        default = "default_ambient"
    )]
    pub ambientcolor: [f32; 3],
    #[serde(
        deserialize_with = "deserialize_vec3_or_default_skylight",
        default = "default_skylight"
    )]
    pub skylightcolor: [f32; 3],
    #[serde(deserialize_with = "deserialize_vec3_or_default_zero", default)]
    pub fogcolor: [f32; 3],
    pub fogstart: f32,
    pub fogend: f32,
}

fn default_fov() -> f32 {
    50.0
}
fn default_nearz() -> f32 {
    0.01
}
fn default_farz() -> f32 {
    10000.0
}
fn default_ambient() -> [f32; 3] {
    [0.2, 0.2, 0.2]
}
fn default_skylight() -> [f32; 3] {
    [0.3, 0.3, 0.3]
}
fn default_up() -> [f32; 3] {
    [0.0, 1.0, 0.0]
}

fn deserialize_vec3_with_fallback<'de, D>(
    deserializer: D,
    fallback: [f32; 3],
) -> Result<[f32; 3], D::Error>
where
    D: Deserializer<'de>,
{
    let val = Value::deserialize(deserializer)?;
    match val {
        Value::String(s) => Ok(parse_vec3(&s, fallback)),
        Value::Array(arr) if arr.len() >= 3 => Ok([
            arr[0].as_f64().unwrap_or(fallback[0] as f64) as f32,
            arr[1].as_f64().unwrap_or(fallback[1] as f64) as f32,
            arr[2].as_f64().unwrap_or(fallback[2] as f64) as f32,
        ]),
        Value::Object(m) => {
            if let Some(v) = m.get("value").and_then(Value::as_str) {
                Ok(parse_vec3(v, fallback))
            } else {
                Ok(fallback)
            }
        }
        _ => Ok(fallback),
    }
}

fn deserialize_vec3_or_default_ambient<'de, D>(d: D) -> Result<[f32; 3], D::Error>
where
    D: Deserializer<'de>,
{
    deserialize_vec3_with_fallback(d, default_ambient())
}

fn deserialize_vec3_or_default_skylight<'de, D>(d: D) -> Result<[f32; 3], D::Error>
where
    D: Deserializer<'de>,
{
    deserialize_vec3_with_fallback(d, default_skylight())
}

fn deserialize_vec3_or_default_zero<'de, D>(d: D) -> Result<[f32; 3], D::Error>
where
    D: Deserializer<'de>,
{
    deserialize_vec3_with_fallback(d, [0.0, 0.0, 0.0])
}

fn deserialize_vec3_or_default_up<'de, D>(d: D) -> Result<[f32; 3], D::Error>
where
    D: Deserializer<'de>,
{
    deserialize_vec3_with_fallback(d, default_up())
}

fn deserialize_vec3_or_default_one<'de, D>(d: D) -> Result<[f32; 3], D::Error>
where
    D: Deserializer<'de>,
{
    deserialize_vec3_with_fallback(d, [1.0, 1.0, 1.0])
}

impl Default for SceneGeneral {
    fn default() -> Self {
        Self {
            orthogonalprojection: None,
            clearcolor: SceneValue::default(),
            cameraparallax: SceneValue::default(),
            cameraparallaxamount: SceneValue::default(),
            cameraparallaxdelay: SceneValue::default(),
            cameraparallaxmouseinfluence: SceneValue::default(),
            camerashake: SceneValue::default(),
            camerashakeamplitude: SceneValue::default(),
            camerashakeroughness: SceneValue::default(),
            camerashakespeed: SceneValue::default(),
            bloom: SceneValue::default(),
            bloomstrength: SceneValue::default(),
            bloomthreshold: SceneValue::default(),
            perspective: false,
            fov: default_fov(),
            nearz: default_nearz(),
            farz: default_farz(),
            ambientcolor: default_ambient(),
            skylightcolor: default_skylight(),
            fogcolor: [0.0, 0.0, 0.0],
            fogstart: 0.0,
            fogend: 0.0,
        }
    }
}

#[derive(Debug, Clone, Deserialize)]
#[serde(default)]
pub struct SceneCameraKeyframe {
    pub time: f32,
    #[serde(deserialize_with = "deserialize_vec3_or_default_zero", default)]
    pub eye: [f32; 3],
    #[serde(deserialize_with = "deserialize_vec3_or_default_zero", default)]
    pub center: [f32; 3],
    #[serde(
        deserialize_with = "deserialize_vec3_or_default_up",
        default = "default_up"
    )]
    pub up: [f32; 3],
}

impl Default for SceneCameraKeyframe {
    fn default() -> Self {
        Self {
            time: 0.0,
            eye: [0.0, 0.0, 100.0],
            center: [0.0, 0.0, 0.0],
            up: default_up(),
        }
    }
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(default)]
pub struct SceneCameraPath {
    pub name: String,
    pub duration: f32,
    #[serde(default)]
    pub keyframes: Vec<SceneCameraKeyframe>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(default)]
pub struct SceneCamera {
    #[serde(deserialize_with = "deserialize_vec3_or_default_zero", default)]
    pub eye: [f32; 3],
    #[serde(deserialize_with = "deserialize_vec3_or_default_zero", default)]
    pub center: [f32; 3],
    #[serde(
        deserialize_with = "deserialize_vec3_or_default_up",
        default = "default_up"
    )]
    pub up: [f32; 3],
    #[serde(default = "default_fov")]
    pub fov: f32,
    #[serde(default = "default_nearz")]
    pub nearz: f32,
    #[serde(default = "default_farz")]
    pub farz: f32,
    #[serde(default)]
    pub paths: Vec<SceneCameraPath>,
}

impl Default for SceneCamera {
    fn default() -> Self {
        Self {
            eye: [0.0, 0.0, 100.0],
            center: [0.0, 0.0, 0.0],
            up: default_up(),
            fov: default_fov(),
            nearz: default_nearz(),
            farz: default_farz(),
            paths: Vec::new(),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum SceneLightKind {
    #[default]
    Point,
    Spot,
    Directional,
    Tube,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(default)]
pub struct SceneLight {
    pub name: String,
    #[serde(rename = "light")]
    pub kind: SceneLightKind,
    #[serde(deserialize_with = "deserialize_vec3_or_default_zero", default)]
    pub origin: [f32; 3],
    #[serde(deserialize_with = "deserialize_vec3_or_default_zero", default)]
    pub angles: [f32; 3],
    #[serde(
        deserialize_with = "deserialize_vec3_or_default_one",
        default = "default_white"
    )]
    pub color: [f32; 3],
    #[serde(default = "default_fbo_scale")]
    pub intensity: f32,
    #[serde(default = "default_light_radius")]
    pub radius: f32,
    #[serde(default = "default_cone_angle")]
    pub cone_angle: f32,
    pub cast_shadows: bool,
}

fn default_white() -> [f32; 3] {
    [1.0, 1.0, 1.0]
}
fn default_light_radius() -> f32 {
    500.0
}
fn default_cone_angle() -> f32 {
    45.0
}

impl Default for SceneLight {
    fn default() -> Self {
        Self {
            name: String::new(),
            kind: SceneLightKind::Point,
            origin: [0.0, 0.0, 0.0],
            angles: [0.0, 0.0, 0.0],
            color: default_white(),
            intensity: 1.0,
            radius: default_light_radius(),
            cone_angle: default_cone_angle(),
            cast_shadows: false,
        }
    }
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
    pub attachment: Option<String>,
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
    pub camera: Option<SceneCamera>,
    #[serde(default)]
    pub lights: Vec<SceneLight>,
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
    pub usershadervalues: BTreeMap<String, String>,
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
    let (inner, user_key, user_cond) = match raw {
        Value::Object(map) => {
            let (key, cond) = match map.get("user") {
                Some(Value::String(s)) => (Some(s.as_str()), None),
                Some(Value::Object(uo)) => {
                    let k = uo.get("name").and_then(|n| n.as_str());
                    let c = uo.get("condition").and_then(|v| v.as_str());
                    (k, c)
                }
                _ => (None, None),
            };
            (map.get("value").unwrap_or(raw), key, cond)
        }
        other => (other, None, None),
    };

    if let Some(key) = user_key
        && let Some(ov) = overrides.get(key)
    {
        if let Some(cond) = user_cond
            && let Some(matched) = matches_user_condition(ov, cond)
        {
            return Some(vec![if matched { 1.0 } else { 0.0 }]);
        }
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

/// Resolves a `constantshadervalues` JSON entry, evaluating any attached timeline `animation`
/// at `elapsed_secs` when present (falling back to static/user-overridden values).
pub fn resolve_shader_constant_animated(
    raw: &Value,
    overrides: &BTreeMap<String, ScenePropertyValue>,
    elapsed_secs: f32,
) -> Option<Vec<f32>> {
    let mut base = resolve_shader_constant(raw, overrides);
    if let Some(anim) = raw
        .as_object()
        .and_then(|m| m.get("animation"))
        .and_then(parse_timeline_animation)
        && anim.is_active()
    {
        let mut out = base
            .take()
            .unwrap_or_else(|| vec![0.0; anim.channels.len()]);
        if out.len() < anim.channels.len() {
            out.resize(anim.channels.len(), 0.0);
        }
        for (ch, slot) in out.iter_mut().enumerate() {
            if let Some(v) = anim.sample_channel(ch, elapsed_secs) {
                if anim.relative {
                    *slot += v;
                } else {
                    *slot = v;
                }
            }
        }
        return Some(out);
    }
    base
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

    #[test]
    fn evaluates_timeline_animations_single_relative_mirror_and_paused() {
        let json = r#"{
            "objects": [
                {
                    "id": 1,
                    "name": "FadeCover",
                    "alpha": {
                        "animation": {
                            "c0": [
                                { "frame": 0, "value": 1.0 },
                                { "frame": 120, "value": 0.0 }
                            ],
                            "options": { "fps": 30, "length": 120, "mode": "single" }
                        },
                        "value": 1.0
                    },
                    "origin": {
                        "animation": {
                            "c0": [ { "frame": 0, "value": 0.0 }, { "frame": 60, "value": 0.0 } ],
                            "c1": [ { "frame": 0, "value": -200.0 }, { "frame": 60, "value": 0.0 } ],
                            "c2": [ { "frame": 0, "value": 0.0 }, { "frame": 60, "value": 0.0 } ],
                            "options": { "fps": 30, "length": 60, "mode": "single" },
                            "relative": true
                        },
                        "value": "500 300 0"
                    }
                },
                {
                    "id": 2,
                    "name": "Paused",
                    "alpha": {
                        "animation": {
                            "c0": [ { "frame": 0, "value": 0.0 }, { "frame": 30, "value": 1.0 } ],
                            "options": { "fps": 30, "length": 30, "mode": "single", "startpaused": true }
                        },
                        "value": 0.75
                    }
                }
            ]
        }"#;
        let doc: SceneDocument = parse_json_lenient(json).expect("anim parse");
        let props = BTreeMap::new();
        let o0 = &doc.objects[0];
        assert!((o0.alpha.resolve_animated(1.0, &props, 0.0) - 1.0).abs() < 1e-4);
        assert!((o0.alpha.resolve_animated(1.0, &props, 2.0) - 0.5).abs() < 1e-4);
        assert!((o0.alpha.resolve_animated(1.0, &props, 5.0) - 0.0).abs() < 1e-4);

        let pos0 = o0.origin.resolve_vec3_animated([0.0; 3], &props, 0.0);
        assert!((pos0[0] - 500.0).abs() < 1e-3 && (pos0[1] - 100.0).abs() < 1e-3);
        let pos_done = o0.origin.resolve_vec3_animated([0.0; 3], &props, 3.0);
        assert!((pos_done[0] - 500.0).abs() < 1e-3 && (pos_done[1] - 300.0).abs() < 1e-3);

        // startpaused stays at static value
        let o1 = &doc.objects[1];
        assert!((o1.alpha.resolve_animated(1.0, &props, 2.0) - 0.75).abs() < 1e-4);

        // mirror mode shader constant
        let raw_const: Value = serde_json::json!({
            "animation": {
                "c0": [ { "frame": 0, "value": 0.2 }, { "frame": 10, "value": 0.8 } ],
                "options": { "fps": 10, "length": 10, "mode": "mirror" }
            },
            "value": 1.0
        });
        let mid = resolve_shader_constant_animated(&raw_const, &props, 1.0).unwrap();
        let back = resolve_shader_constant_animated(&raw_const, &props, 2.0).unwrap();
        assert!((mid[0] - 0.8).abs() < 1e-4);
        assert!((back[0] - 0.2).abs() < 1e-4);
    }

    #[test]
    fn parses_3d_camera_paths_lights_and_fog() {
        let json = r#"{
            "general": {
                "perspective": true,
                "fov": 60.0,
                "nearz": 0.1,
                "farz": 5000.0,
                "ambientcolor": "0.1 0.15 0.2",
                "skylightcolor": "0.4 0.5 0.6",
                "fogcolor": "0.05 0.06 0.08",
                "fogstart": 50.0,
                "fogend": 900.0
            },
            "camera": {
                "eye": "0 20 120",
                "center": "0 0 0",
                "up": "0 1 0",
                "fov": 60.0,
                "paths": [
                    {
                        "name": "orbit",
                        "duration": 10.0,
                        "keyframes": [
                            { "time": 0.0, "eye": "0 20 120", "center": "0 0 0", "up": "0 1 0" },
                            { "time": 10.0, "eye": "120 20 0", "center": "0 0 0", "up": "0 1 0" }
                        ]
                    }
                ]
            },
            "lights": [
                { "name": "key", "light": "directional", "color": "1 0.9 0.8", "intensity": 2.0, "cast_shadows": true },
                { "name": "fill", "light": "point", "origin": "10 30 20", "radius": 400.0 },
                { "name": "rim", "light": "spot", "cone_angle": 30.0 },
                { "name": "neon", "light": "tube" }
            ]
        }"#;
        let doc: SceneDocument = parse_json_lenient(json).expect("3d scene parse");
        assert!(doc.general.perspective);
        assert!((doc.general.fov - 60.0).abs() < 1e-4);
        assert!((doc.general.fogend - 900.0).abs() < 1e-4);
        let cam = doc.camera.expect("camera");
        assert_eq!(cam.paths.len(), 1);
        assert_eq!(cam.paths[0].keyframes.len(), 2);
        assert_eq!(doc.lights.len(), 4);
        assert_eq!(doc.lights[0].kind, SceneLightKind::Directional);
        assert!(doc.lights[0].cast_shadows);
        assert_eq!(doc.lights[3].kind, SceneLightKind::Tube);
    }

    #[test]
    fn resolves_vec3_scale_and_shader_constant_conditions() {
        let scale: SceneValue<String> =
            parse_json_lenient(r#"{ "user": "stretch_size", "value": "1.65 1.65 1.65" }"#).unwrap();
        let mut props = BTreeMap::new();
        assert_eq!(
            scale.resolve_vec3([1.0, 1.0, 1.0], &props),
            [1.65, 1.65, 1.65]
        );

        props.insert("stretch_size".into(), ScenePropertyValue::Float(2.0));
        assert_eq!(scale.resolve_vec3([1.0, 1.0, 1.0], &props), [2.0, 2.0, 2.0]);

        let raw_const: Value = serde_json::json!({
            "user": { "name": "mode", "condition": "2" },
            "value": 0.0
        });
        props.insert("mode".into(), ScenePropertyValue::String("1".into()));
        assert_eq!(resolve_shader_constant(&raw_const, &props), Some(vec![0.0]));
        props.insert("mode".into(), ScenePropertyValue::String("2".into()));
        assert_eq!(resolve_shader_constant(&raw_const, &props), Some(vec![1.0]));
    }
}
