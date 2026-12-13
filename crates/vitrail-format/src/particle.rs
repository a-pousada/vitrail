use serde_json::Value;

use crate::scene::{parse_vec2, parse_vec3};

#[derive(Debug, Clone, Default)]
pub struct ParticleDocument {
    pub material: String,
    pub maxcount: u32,
    pub starttime: f32,
    pub sequencemultiplier: f32,
    pub flags: u32,
    pub emitters: Vec<ParticleEmitter>,
    pub initializers: Vec<ParticleInitializer>,
    pub operators: Vec<ParticleOperator>,
    pub renderers: Vec<ParticleRenderer>,
    pub controlpoints: Vec<ParticleControlPoint>,
    pub children: Vec<ParticleChild>,
}

#[derive(Debug, Clone)]
pub struct ParticleEmitter {
    pub kind: String,
    pub rate: f32,
    pub instantaneous: u32,
    pub origin: [f32; 3],
    pub distance_min: [f32; 3],
    pub distance_max: [f32; 3],
    pub directions: [f32; 3],
    pub audio_mode: u32,
    pub audio_bounds: [f32; 2],
    pub controlpoint: i32,
}

#[derive(Debug, Clone)]
pub enum ParticleInitializer {
    LifetimeRandom {
        min: f32,
        max: f32,
    },
    SizeRandom {
        min: f32,
        max: f32,
        exponent: f32,
    },
    ColorRandom {
        min: [f32; 3],
        max: [f32; 3],
    },
    VelocityRandom {
        min: [f32; 3],
        max: [f32; 3],
    },
    RotationRandom {
        min: [f32; 3],
        max: [f32; 3],
    },
    AlphaRandom {
        min: f32,
        max: f32,
    },
    TurbulentVelocityRandom {
        speed_min: f32,
        speed_max: f32,
        scale: f32,
        timescale: f32,
        offset: f32,
        forward: [f32; 3],
        right: [f32; 3],
    },
    AngularVelocityRandom {
        min: [f32; 3],
        max: [f32; 3],
    },
    Unknown(String),
}

#[derive(Debug, Clone)]
pub enum ParticleOperator {
    Movement {
        gravity: [f32; 3],
        drag: f32,
    },
    AlphaFade {
        fade_in_time: f32,
        fade_out_time: f32,
    },
    SizeChange {
        start_time: f32,
        end_time: f32,
        start_value: f32,
        end_value: f32,
    },
    AlphaChange {
        start_time: f32,
        end_time: f32,
        start_value: f32,
        end_value: f32,
    },
    ColorChange {
        start_time: f32,
        end_time: f32,
        start_value: [f32; 3],
        end_value: [f32; 3],
    },
    Turbulence {
        speed_min: f32,
        speed_max: f32,
        timescale: f32,
        scale: f32,
        audio_mode: u32,
        audio_bounds: [f32; 2],
    },
    OscillateAlpha {
        frequency_min: f32,
        frequency_max: f32,
        scale_min: f32,
        scale_max: f32,
    },
    OscillateSize {
        frequency_min: f32,
        frequency_max: f32,
        scale_min: f32,
        scale_max: f32,
    },
    OscillatePosition {
        frequency_min: f32,
        frequency_max: f32,
        scale_min: f32,
        scale_max: f32,
    },
    AngularMovement {
        force: [f32; 3],
        drag: f32,
    },
    ControlPointAttract {
        controlpoint: i32,
        origin: [f32; 3],
        scale: f32,
        threshold: f32,
    },
    Vortex {
        controlpoint: i32,
        axis: [f32; 3],
        offset: [f32; 3],
        distance_inner: f32,
        distance_outer: f32,
        speed_inner: f32,
        speed_outer: f32,
        audio_mode: u32,
        audio_bounds: [f32; 2],
    },
    CapVelocity {
        max_speed: f32,
    },
    Boids {
        radius: f32,
        separation: f32,
        alignment: f32,
        cohesion: f32,
        max_speed: f32,
    },
    PlaneCollide {
        normal: [f32; 3],
        distance: f32,
        bounce: f32,
        behavior: String,
    },
    SphereCollide {
        controlpoint: i32,
        origin: [f32; 3],
        radius: f32,
        bounce: f32,
        behavior: String,
    },
    BoxCollide {
        controlpoint: i32,
        origin: [f32; 3],
        min: [f32; 3],
        max: [f32; 3],
        bounce: f32,
        behavior: String,
    },
    Unknown(String),
}

#[derive(Debug, Clone)]
pub struct ParticleRenderer {
    pub kind: String,
    pub length: f32,
    pub max_length: f32,
    pub min_length: f32,
    pub segments: u32,
    pub subdivision: u32,
    pub uv_scale: f32,
}

#[derive(Debug, Clone, Default)]
pub struct ParticleControlPoint {
    pub id: i32,
    pub flags: u32,
    pub offset: [f32; 3],
    pub lock_to_pointer: bool,
}

#[derive(Debug, Clone, Default)]
pub struct ParticleChild {
    pub name: String,
    pub kind: String,
    pub origin: [f32; 3],
    pub scale: [f32; 3],
    pub angles: [f32; 3],
    pub maxcount: u32,
    pub probability: f32,
}

impl ParticleDocument {
    pub fn from_json_str(raw: &str) -> Result<Self, serde_json::Error> {
        let clean = raw.trim_start_matches('\u{feff}');
        let root: Value = serde_json::from_str(clean)?;
        let Some(obj) = root.as_object() else {
            return Ok(Self::default());
        };

        let material = obj
            .get("material")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_string();
        let maxcount = read_u32(obj.get("maxcount"), 100).clamp(1, 4096);
        let starttime = read_f32(obj.get("starttime"), 0.0).max(0.0);
        let animation_mode = obj
            .get("animationmode")
            .and_then(Value::as_str)
            .unwrap_or("")
            .trim()
            .to_ascii_lowercase();
        let sequencemultiplier = if animation_mode == "randomframe" {
            0.0
        } else {
            read_f32(obj.get("sequencemultiplier"), 1.0)
        };
        let flags = read_u32(obj.get("flags"), 0);

        let emitters = obj
            .get("emitter")
            .and_then(Value::as_array)
            .map(|arr| arr.iter().filter_map(parse_emitter).collect())
            .unwrap_or_default();

        let initializers = obj
            .get("initializer")
            .and_then(Value::as_array)
            .map(|arr| arr.iter().filter_map(parse_initializer).collect())
            .unwrap_or_default();

        let operators = obj
            .get("operator")
            .and_then(Value::as_array)
            .map(|arr| arr.iter().filter_map(parse_operator).collect())
            .unwrap_or_default();

        let renderers = obj
            .get("renderer")
            .and_then(Value::as_array)
            .map(|arr| arr.iter().filter_map(parse_renderer).collect())
            .unwrap_or_default();

        let controlpoints = obj
            .get("controlpoint")
            .and_then(Value::as_array)
            .map(|arr| arr.iter().filter_map(parse_controlpoint).collect())
            .unwrap_or_default();

        let children = obj
            .get("children")
            .and_then(Value::as_array)
            .map(|arr| arr.iter().filter_map(parse_child).collect())
            .unwrap_or_default();

        Ok(Self {
            material,
            maxcount,
            starttime,
            sequencemultiplier,
            flags,
            emitters,
            initializers,
            operators,
            renderers,
            controlpoints,
            children,
        })
    }

    pub fn uses_pointer(&self) -> bool {
        self.controlpoints
            .iter()
            .any(|cp| cp.lock_to_pointer || (cp.flags & 0x1) != 0)
    }

    pub fn uses_audio(&self) -> bool {
        self.emitters.iter().any(|e| e.audio_mode > 0)
            || self.operators.iter().any(|op| match op {
                ParticleOperator::Turbulence { audio_mode, .. }
                | ParticleOperator::Vortex { audio_mode, .. } => *audio_mode > 0,
                _ => false,
            })
    }
}

fn parse_emitter(v: &Value) -> Option<ParticleEmitter> {
    let m = v.as_object()?;
    let kind = m
        .get("name")
        .and_then(Value::as_str)
        .unwrap_or("sphererandom")
        .to_ascii_lowercase();
    Some(ParticleEmitter {
        kind,
        rate: read_f32(m.get("rate"), 10.0).max(0.0),
        instantaneous: read_u32(m.get("instantaneous"), 0),
        origin: read_vec3(m.get("origin"), [0.0, 0.0, 0.0]),
        distance_min: read_vec3_or_scalar(m.get("distancemin"), [0.0, 0.0, 0.0]),
        distance_max: read_vec3_or_scalar(m.get("distancemax"), [64.0, 64.0, 0.0]),
        directions: read_vec3(m.get("directions"), [1.0, 1.0, 0.0]),
        audio_mode: read_u32(m.get("audioprocessingmode"), 0),
        audio_bounds: read_vec2(m.get("audioprocessingbounds"), [0.0, 1.0]),
        controlpoint: read_i32(m.get("controlpoint"), 0),
    })
}

fn parse_initializer(v: &Value) -> Option<ParticleInitializer> {
    let m = v.as_object()?;
    let name = m
        .get("name")
        .and_then(Value::as_str)
        .unwrap_or_default()
        .to_ascii_lowercase();
    Some(match name.as_str() {
        "lifetimerandom" => ParticleInitializer::LifetimeRandom {
            min: read_f32(m.get("min"), 1.0).max(0.05),
            max: read_f32(m.get("max"), 2.0).max(0.05),
        },
        "sizerandom" => ParticleInitializer::SizeRandom {
            min: read_f32(m.get("min"), 16.0).max(0.1),
            max: read_f32(m.get("max"), 32.0).max(0.1),
            exponent: read_f32(m.get("exponent"), 1.0).max(0.05),
        },
        "colorrandom" => ParticleInitializer::ColorRandom {
            min: normalize_color(read_vec3(m.get("min"), [255.0, 255.0, 255.0])),
            max: normalize_color(read_vec3(m.get("max"), [255.0, 255.0, 255.0])),
        },
        "velocityrandom" => ParticleInitializer::VelocityRandom {
            min: read_vec3(m.get("min"), [0.0, 0.0, 0.0]),
            max: read_vec3(m.get("max"), [0.0, 0.0, 0.0]),
        },
        "rotationrandom" => ParticleInitializer::RotationRandom {
            min: read_vec3(m.get("min"), [0.0, 0.0, 0.0]),
            max: read_vec3(m.get("max"), [0.0, 0.0, 0.0]),
        },
        "alpharandom" => ParticleInitializer::AlphaRandom {
            min: read_f32(m.get("min"), 0.0).clamp(0.0, 1.0),
            max: read_f32(m.get("max"), 1.0).clamp(0.0, 1.0),
        },
        "turbulentvelocityrandom" => ParticleInitializer::TurbulentVelocityRandom {
            speed_min: read_f32(m.get("speedmin"), 10.0),
            speed_max: read_f32(m.get("speedmax"), 50.0),
            scale: read_f32(m.get("scale"), 1.0),
            timescale: read_f32(m.get("timescale"), 1.0),
            offset: read_f32(m.get("offset"), 0.0),
            forward: read_vec3(m.get("forward"), [0.0, 1.0, 0.0]),
            right: read_vec3(m.get("right"), [1.0, 0.0, 0.0]),
        },
        "angularvelocityrandom" => ParticleInitializer::AngularVelocityRandom {
            min: read_vec3(m.get("min"), [0.0, 0.0, 0.0]),
            max: read_vec3(m.get("max"), [0.0, 0.0, 0.0]),
        },
        other => ParticleInitializer::Unknown(other.to_string()),
    })
}

fn parse_operator(v: &Value) -> Option<ParticleOperator> {
    let m = v.as_object()?;
    let name = m
        .get("name")
        .and_then(Value::as_str)
        .unwrap_or_default()
        .to_ascii_lowercase();
    Some(match name.as_str() {
        "movement" => ParticleOperator::Movement {
            gravity: read_vec3(m.get("gravity"), [0.0, 0.0, 0.0]),
            drag: read_f32(m.get("drag"), 0.0).max(0.0),
        },
        "alphafade" => ParticleOperator::AlphaFade {
            fade_in_time: read_f32(m.get("fadeintime"), 0.2).clamp(0.0, 1.0),
            fade_out_time: read_f32(m.get("fadeouttime"), 0.8).clamp(0.0, 1.0),
        },
        "sizechange" => ParticleOperator::SizeChange {
            start_time: read_f32(m.get("starttime"), 0.0).clamp(0.0, 1.0),
            end_time: read_f32(m.get("endtime"), 1.0).clamp(0.0, 1.0),
            start_value: read_f32(m.get("startvalue"), 1.0),
            end_value: read_f32(m.get("endvalue"), 1.0),
        },
        "alphachange" => ParticleOperator::AlphaChange {
            start_time: read_f32(m.get("starttime"), 0.0).clamp(0.0, 1.0),
            end_time: read_f32(m.get("endtime"), 1.0).clamp(0.0, 1.0),
            start_value: read_f32(m.get("startvalue"), 1.0),
            end_value: read_f32(m.get("endvalue"), 0.0),
        },
        "colorchange" => ParticleOperator::ColorChange {
            start_time: read_f32(m.get("starttime"), 0.0).clamp(0.0, 1.0),
            end_time: read_f32(m.get("endtime"), 1.0).clamp(0.0, 1.0),
            start_value: normalize_color(read_vec3(m.get("startvalue"), [1.0, 1.0, 1.0])),
            end_value: normalize_color(read_vec3(m.get("endvalue"), [1.0, 1.0, 1.0])),
        },
        "turbulence" => ParticleOperator::Turbulence {
            speed_min: read_f32(m.get("speedmin"), 10.0),
            speed_max: read_f32(m.get("speedmax"), 50.0),
            timescale: read_f32(m.get("timescale"), 1.0),
            scale: read_f32(m.get("scale"), 0.01),
            audio_mode: read_u32(m.get("audioprocessingmode"), 0),
            audio_bounds: read_vec2(m.get("audioprocessingbounds"), [0.0, 1.0]),
        },
        "oscillatealpha" => ParticleOperator::OscillateAlpha {
            frequency_min: read_f32(m.get("frequencymin"), 1.0),
            frequency_max: read_f32(m.get("frequencymax"), 3.0),
            scale_min: read_f32(m.get("scalemin"), 0.2),
            scale_max: read_f32(m.get("scalemax"), 1.0),
        },
        "oscillatesize" => ParticleOperator::OscillateSize {
            frequency_min: read_f32(m.get("frequencymin"), 1.0),
            frequency_max: read_f32(m.get("frequencymax"), 3.0),
            scale_min: read_f32(m.get("scalemin"), 0.8),
            scale_max: read_f32(m.get("scalemax"), 1.2),
        },
        "oscillateposition" => ParticleOperator::OscillatePosition {
            frequency_min: read_f32(m.get("frequencymin"), 1.0),
            frequency_max: read_f32(m.get("frequencymax"), 3.0),
            scale_min: read_f32(m.get("scalemin"), 5.0),
            scale_max: read_f32(m.get("scalemax"), 20.0),
        },
        "angularmovement" => ParticleOperator::AngularMovement {
            force: read_vec3(m.get("force"), [0.0, 0.0, 0.0]),
            drag: read_f32(m.get("drag"), 0.0).max(0.0),
        },
        "controlpointattract" => ParticleOperator::ControlPointAttract {
            controlpoint: read_i32(m.get("controlpoint"), 0),
            origin: read_vec3(m.get("origin"), [0.0, 0.0, 0.0]),
            scale: read_f32(m.get("scale"), 100.0),
            threshold: read_f32(m.get("threshold"), 256.0).max(1.0),
        },
        "vortex" => ParticleOperator::Vortex {
            controlpoint: read_i32(m.get("controlpoint"), 0),
            axis: read_vec3(m.get("axis"), [0.0, 0.0, 1.0]),
            offset: read_vec3(m.get("offset"), [0.0, 0.0, 0.0]),
            distance_inner: read_f32(m.get("distanceinner"), 0.0),
            distance_outer: read_f32(m.get("distanceouter"), 256.0).max(1.0),
            speed_inner: read_f32(m.get("speedinner"), 100.0),
            speed_outer: read_f32(m.get("speedouter"), 0.0),
            audio_mode: read_u32(m.get("audioprocessingmode"), 0),
            audio_bounds: read_vec2(m.get("audioprocessingbounds"), [0.0, 1.0]),
        },
        "capvelocity" => ParticleOperator::CapVelocity {
            max_speed: read_f32(m.get("maxspeed").or_else(|| m.get("maxvelocity")), 500.0).max(0.0),
        },
        "boids" => ParticleOperator::Boids {
            radius: read_f32(m.get("radius").or_else(|| m.get("distance")), 80.0).max(1.0),
            separation: read_f32(m.get("separation").or_else(|| m.get("avoidance")), 1.0),
            alignment: read_f32(m.get("alignment"), 0.5),
            cohesion: read_f32(m.get("cohesion"), 0.5),
            max_speed: read_f32(m.get("maxspeed"), 300.0).max(1.0),
        },
        "planecollide" | "colliderplane" | "plane" => ParticleOperator::PlaneCollide {
            normal: read_vec3(m.get("plane").or_else(|| m.get("normal")), [0.0, 1.0, 0.0]),
            distance: read_f32(m.get("distance"), 0.0),
            bounce: read_f32(m.get("bounce"), 0.6).clamp(0.0, 2.0),
            behavior: read_str(m.get("behavior"), "bounce"),
        },
        "spherecollide" | "collidersphere" => ParticleOperator::SphereCollide {
            controlpoint: read_i32(m.get("controlpoint"), -1),
            origin: read_vec3(m.get("origin"), [0.0, 0.0, 0.0]),
            radius: read_f32(m.get("radius"), 100.0).max(1.0),
            bounce: read_f32(m.get("bounce"), 0.6).clamp(0.0, 2.0),
            behavior: read_str(m.get("behavior"), "bounce"),
        },
        "boxcollide" | "colliderbox" => ParticleOperator::BoxCollide {
            controlpoint: read_i32(m.get("controlpoint"), -1),
            origin: read_vec3(m.get("origin"), [0.0, 0.0, 0.0]),
            min: read_vec3(m.get("min"), [-100.0, -100.0, -100.0]),
            max: read_vec3(m.get("max"), [100.0, 100.0, 100.0]),
            bounce: read_f32(m.get("bounce"), 0.6).clamp(0.0, 2.0),
            behavior: read_str(m.get("behavior"), "bounce"),
        },
        other => ParticleOperator::Unknown(other.to_string()),
    })
}

fn parse_renderer(v: &Value) -> Option<ParticleRenderer> {
    let m = v.as_object()?;
    let kind = m
        .get("name")
        .and_then(Value::as_str)
        .unwrap_or("sprite")
        .to_ascii_lowercase();
    Some(ParticleRenderer {
        kind,
        length: read_f32(m.get("length"), 0.05),
        max_length: read_f32(m.get("maxlength"), 100.0),
        min_length: read_f32(m.get("minlength"), 0.0),
        segments: read_u32(m.get("segments"), 4).clamp(1, 32),
        subdivision: read_u32(m.get("subdivision"), 1).clamp(1, 8),
        uv_scale: read_f32(m.get("uvscale"), 1.0),
    })
}

fn parse_controlpoint(v: &Value) -> Option<ParticleControlPoint> {
    let m = v.as_object()?;
    let flags = read_u32(m.get("flags"), 0);
    let lock_to_pointer = m
        .get("locktopointer")
        .and_then(Value::as_bool)
        .unwrap_or((flags & 0x1) != 0);
    Some(ParticleControlPoint {
        id: read_i32(m.get("id"), 0),
        flags,
        offset: read_vec3(m.get("offset"), [0.0, 0.0, 0.0]),
        lock_to_pointer,
    })
}

fn parse_child(v: &Value) -> Option<ParticleChild> {
    let m = v.as_object()?;
    let name = m
        .get("name")
        .and_then(Value::as_str)
        .unwrap_or_default()
        .to_string();
    if name.is_empty() {
        return None;
    }
    Some(ParticleChild {
        name,
        kind: m
            .get("type")
            .and_then(Value::as_str)
            .unwrap_or("static")
            .to_ascii_lowercase(),
        origin: read_vec3(m.get("origin"), [0.0, 0.0, 0.0]),
        scale: read_vec3(m.get("scale"), [1.0, 1.0, 1.0]),
        angles: read_vec3(m.get("angles"), [0.0, 0.0, 0.0]),
        maxcount: read_u32(m.get("maxcount"), 0),
        probability: read_f32(m.get("probability"), 1.0),
    })
}

fn normalize_color(c: [f32; 3]) -> [f32; 3] {
    if c[0] > 1.0 || c[1] > 1.0 || c[2] > 1.0 {
        [
            (c[0] / 255.0).clamp(0.0, 1.0),
            (c[1] / 255.0).clamp(0.0, 1.0),
            (c[2] / 255.0).clamp(0.0, 1.0),
        ]
    } else {
        [
            c[0].clamp(0.0, 1.0),
            c[1].clamp(0.0, 1.0),
            c[2].clamp(0.0, 1.0),
        ]
    }
}

fn read_str(v: Option<&Value>, default: &str) -> String {
    match unwrap_value(v) {
        Some(Value::String(s)) => s.trim().to_ascii_lowercase(),
        _ => default.to_string(),
    }
}

fn unwrap_value(v: Option<&Value>) -> Option<&Value> {
    match v {
        Some(Value::Object(m)) => m.get("value").or(v),
        other => other,
    }
}

fn read_f32(v: Option<&Value>, default: f32) -> f32 {
    match unwrap_value(v) {
        Some(Value::Number(n)) => n.as_f64().map(|f| f as f32).unwrap_or(default),
        Some(Value::String(s)) => s.trim().parse::<f32>().unwrap_or(default),
        Some(Value::Bool(b)) => {
            if *b {
                1.0
            } else {
                0.0
            }
        }
        _ => default,
    }
}

fn read_u32(v: Option<&Value>, default: u32) -> u32 {
    match unwrap_value(v) {
        Some(Value::Number(n)) => n.as_u64().map(|x| x as u32).unwrap_or(default),
        Some(Value::String(s)) => s.trim().parse::<u32>().unwrap_or(default),
        Some(Value::Bool(b)) => u32::from(*b),
        _ => default,
    }
}

fn read_i32(v: Option<&Value>, default: i32) -> i32 {
    match unwrap_value(v) {
        Some(Value::Number(n)) => n.as_i64().map(|x| x as i32).unwrap_or(default),
        Some(Value::String(s)) => s.trim().parse::<i32>().unwrap_or(default),
        _ => default,
    }
}

fn read_vec2(v: Option<&Value>, default: [f32; 2]) -> [f32; 2] {
    match unwrap_value(v) {
        Some(Value::String(s)) => parse_vec2(s, default),
        Some(Value::Array(arr)) if arr.len() >= 2 => [
            read_f32(arr.first(), default[0]),
            read_f32(arr.get(1), default[1]),
        ],
        Some(Value::Number(n)) => {
            let x = n.as_f64().map(|f| f as f32).unwrap_or(default[0]);
            [x, x]
        }
        _ => default,
    }
}

fn read_vec3(v: Option<&Value>, default: [f32; 3]) -> [f32; 3] {
    match unwrap_value(v) {
        Some(Value::String(s)) => parse_vec3(s, default),
        Some(Value::Array(arr)) if arr.len() >= 3 => [
            read_f32(arr.first(), default[0]),
            read_f32(arr.get(1), default[1]),
            read_f32(arr.get(2), default[2]),
        ],
        Some(Value::Number(n)) => {
            let x = n.as_f64().map(|f| f as f32).unwrap_or(default[0]);
            [x, x, x]
        }
        _ => default,
    }
}

fn read_vec3_or_scalar(v: Option<&Value>, default: [f32; 3]) -> [f32; 3] {
    match unwrap_value(v) {
        Some(Value::Number(n)) => {
            let x = n.as_f64().map(|f| f as f32).unwrap_or(default[0]);
            [x, x, x]
        }
        Some(Value::String(s)) => {
            let parts: Vec<f32> = s
                .split_whitespace()
                .filter_map(|t| t.parse::<f32>().ok())
                .collect();
            match parts.len() {
                0 => default,
                1 => [parts[0], parts[0], parts[0]],
                2 => [parts[0], parts[1], 0.0],
                _ => [parts[0], parts[1], parts[2]],
            }
        }
        other => read_vec3(other, default),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_particle_document_with_audio_and_pointer() {
        let json = r#"{
            "material": "materials/particle/spark.json",
            "maxcount": 250,
            "starttime": 2.0,
            "emitter": [
                {
                    "name": "sphererandom",
                    "rate": 30,
                    "distancemax": 128,
                    "audioprocessingmode": 1,
                    "audioprocessingbounds": "0.1 0.8"
                }
            ],
            "initializer": [
                { "name": "lifetimerandom", "min": 1.0, "max": 3.0 },
                { "name": "colorrandom", "min": "128 0 255", "max": "255 255 255" }
            ],
            "operator": [
                { "name": "movement", "gravity": "0 -20 0", "drag": 0.5 },
                { "name": "alphafade", "fadeintime": 0.1, "fadeouttime": 0.8 },
                { "name": "turbulence", "speedmin": 10, "speedmax": 40 }
            ],
            "renderer": [
                { "name": "spritetrail", "length": 0.1, "maxlength": 80 }
            ],
            "controlpoint": [
                { "id": 0, "flags": 1, "locktopointer": true }
            ]
        }"#;
        let doc = ParticleDocument::from_json_str(json).expect("parse particle");
        assert_eq!(doc.maxcount, 250);
        assert!(doc.uses_pointer());
        assert!(doc.uses_audio());
        assert_eq!(doc.emitters.len(), 1);
        assert_eq!(doc.initializers.len(), 2);
        assert_eq!(doc.operators.len(), 3);
        assert_eq!(doc.renderers[0].kind, "spritetrail");
        if let ParticleInitializer::ColorRandom { min, .. } = &doc.initializers[1] {
            assert!((min[0] - 128.0 / 255.0).abs() < 1e-3);
            assert!((min[2] - 1.0).abs() < 1e-3);
        } else {
            panic!("expected ColorRandom");
        }
    }

    #[test]
    fn parses_capvelocity_boids_and_colliders() {
        let json = r#"{
            "maxcount": 64,
            "operator": [
                { "name": "capvelocity", "maxspeed": 220 },
                { "name": "boids", "radius": 90, "separation": 1.5, "alignment": 0.4, "cohesion": 0.3, "maxspeed": 180 },
                { "name": "planecollide", "plane": "0 1 0", "distance": -50, "bounce": 0.7, "behavior": "bounce" },
                { "name": "spherecollide", "controlpoint": 0, "origin": "10 20 0", "radius": 60, "behavior": "stop" },
                { "name": "boxcollide", "min": "-40 -40 -40", "max": "40 40 40", "behavior": "kill" }
            ]
        }"#;
        let doc = ParticleDocument::from_json_str(json).expect("parse extended particle ops");
        assert!(matches!(
            doc.operators[0],
            ParticleOperator::CapVelocity { max_speed } if (max_speed - 220.0).abs() < 1e-3
        ));
        assert!(matches!(
            doc.operators[1],
            ParticleOperator::Boids { radius, .. } if (radius - 90.0).abs() < 1e-3
        ));
        assert!(matches!(
            &doc.operators[2],
            ParticleOperator::PlaneCollide { distance, behavior, .. } if (*distance + 50.0).abs() < 1e-3 && behavior == "bounce"
        ));
        assert!(matches!(
            &doc.operators[3],
            ParticleOperator::SphereCollide { controlpoint, radius, behavior, .. } if *controlpoint == 0 && (*radius - 60.0).abs() < 1e-3 && behavior == "stop"
        ));
        assert!(matches!(
            &doc.operators[4],
            ParticleOperator::BoxCollide { behavior, .. } if behavior == "kill"
        ));
    }

    #[test]
    fn animationmode_randomframe_locks_spritesheet_to_static_random_frame() {
        let json = r#"{
            "animationmode": "randomframe",
            "sequencemultiplier": null,
            "maxcount": 1000
        }"#;
        let doc = ParticleDocument::from_json_str(json).expect("parse randomframe particle");
        assert_eq!(doc.sequencemultiplier, 0.0);

        let seq_json = r#"{
            "animationmode": "sequence",
            "sequencemultiplier": 2.0,
            "maxcount": 1000
        }"#;
        let seq_doc = ParticleDocument::from_json_str(seq_json).expect("parse sequence particle");
        assert!((seq_doc.sequencemultiplier - 2.0).abs() < 1e-6);
    }

    #[test]
    fn alpharandom_defaults_missing_min_to_zero() {
        let json = r#"{
            "initializer": [
                { "name": "alpharandom", "max": 1.0 }
            ]
        }"#;
        let doc = ParticleDocument::from_json_str(json).expect("parse alpharandom");
        assert!(matches!(
            doc.initializers[0],
            ParticleInitializer::AlphaRandom { min, max }
                if min.abs() < 1e-6 && (max - 1.0).abs() < 1e-6
        ));
    }
}
