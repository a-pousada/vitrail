use crate::audio_fft::AudioSpectrumFrame;
use anyhow::{Context as _, Result};
use rquickjs::{Context, Ctx, Function, Module, Object, Runtime, Value};
use serde_json::Value as JsonValue;
use std::collections::{BTreeMap, HashMap};
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Instant;
use tracing::{debug, trace, warn};
use vitrail_proto::ScenePropertyValue;

const MAX_MEMORY_BYTES: usize = 32 * 1024 * 1024;
const MAX_STACK_BYTES: usize = 512 * 1024;
const CALL_TIMEOUT_NANOS: u64 = 15_000_000; // 15 ms per untrusted script invocation
const PRELUDE_TIMEOUT_NANOS: u64 = 250_000_000; // 250 ms for trusted built-in prelude init

#[derive(Debug, Clone)]
pub struct ScriptLayerInit {
    pub index: usize,
    pub id: i64,
    pub name: String,
    pub visible: bool,
    pub alpha: f32,
    pub origin: [f32; 3],
    pub scale: [f32; 3],
    pub angles: [f32; 3],
    pub size: [f32; 2],
    pub color: [f32; 3],
    pub parallax_depth: [f32; 2],
    pub effect_names: Vec<(String, bool)>,
    pub anim_layer_names: Vec<(String, f32, f32, bool)>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ParticleOverrideField {
    Rate,
    Lifetime,
    Alpha,
    Count,
    Size,
    Speed,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ScriptTarget {
    LayerVisible,
    LayerAlpha,
    LayerOrigin,
    LayerScale,
    LayerAngles,
    LayerColor,
    LayerText,
    EffectVisible {
        effect_index: usize,
    },
    EffectConstant {
        effect_index: usize,
        pass_index: usize,
        uniform_name: String,
    },
    ParticleOverride {
        field: ParticleOverrideField,
    },
}

#[derive(Debug, Clone)]
pub struct ScriptBindingSpec {
    pub layer_index: usize,
    pub target: ScriptTarget,
    pub source: String,
    pub script_properties: BTreeMap<String, JsonValue>,
    pub initial_value: ScriptVal,
}

#[derive(Debug, Clone)]
pub enum ScriptVal {
    Bool(bool),
    Float(f32),
    Vec3([f32; 3]),
    Floats(Vec<f32>),
    String(String),
}

#[derive(Debug, Clone)]
pub struct ScriptLayerOutput {
    pub visible: bool,
    pub alpha: f32,
    pub origin: [f32; 3],
    pub scale: [f32; 3],
    pub angles: [f32; 3],
    pub color: [f32; 3],
    pub text: Option<String>,
    pub effect_visible: Vec<bool>,
    pub bone_overrides: HashMap<usize, [f32; 16]>,
}

#[derive(Debug, Clone)]
pub struct DynamicScriptLayer {
    pub name: String,
    pub visible: bool,
    pub alpha: f32,
    pub origin: [f32; 3],
    pub scale: [f32; 3],
    pub angles: [f32; 3],
    pub color: [f32; 3],
    pub size: [f32; 2],
    pub text: Option<String>,
}

#[derive(Debug, Clone, Default)]
pub struct ScriptFrameOutput {
    pub layers: Vec<ScriptLayerOutput>,
    pub created_layers: Vec<DynamicScriptLayer>,
    pub effect_constants: BTreeMap<(usize, usize, usize, String), Vec<f32>>,
    pub particle_overrides: BTreeMap<(usize, u8), f32>,
    pub camerashake: Option<bool>,
}

struct CompiledBinding {
    id: usize,
    layer_index: usize,
    target: ScriptTarget,
    has_init: bool,
    has_update: bool,
    has_apply_user_props: bool,
    has_cursor_click: bool,
    has_media_playback_changed: bool,
    has_media_properties_changed: bool,
    has_media_status_changed: bool,
    disabled: bool,
    last_val: ScriptVal,
}

fn format_js_error(ctx: &Ctx<'_>, err: rquickjs::Error) -> String {
    if !matches!(err, rquickjs::Error::Exception) {
        return err.to_string();
    }
    let caught = ctx.catch();
    if let Some(exc) = caught.into_exception() {
        let msg = exc.message().unwrap_or_default();
        let stack = exc.stack().unwrap_or_default();
        if stack.is_empty() {
            format!("JS Exception: {msg}")
        } else {
            format!("JS Exception: {msg} | stack: {stack}")
        }
    } else {
        "JS Exception (non-Error value thrown)".to_string()
    }
}

pub struct SceneScriptEngine {
    _runtime: Runtime,
    context: Context,
    epoch: Instant,
    deadline_ns: Arc<AtomicU64>,
    bindings: Vec<CompiledBinding>,
    layer_count: usize,
    uses_audio: bool,
    uses_pointer: bool,
    initialized: bool,
    last_output: ScriptFrameOutput,
}

impl SceneScriptEngine {
    pub fn new(
        canvas_size: [f32; 2],
        layers: &[ScriptLayerInit],
        specs: &[ScriptBindingSpec],
        user_properties: &BTreeMap<String, ScenePropertyValue>,
    ) -> Result<Self> {
        let runtime = Runtime::new().context("create QuickJS runtime")?;
        runtime.set_memory_limit(MAX_MEMORY_BYTES);
        runtime.set_max_stack_size(MAX_STACK_BYTES);

        let epoch = Instant::now();
        let deadline_ns = Arc::new(AtomicU64::new(0));
        {
            let dl = Arc::clone(&deadline_ns);
            runtime.set_interrupt_handler(Some(Box::new(move || {
                let limit = dl.load(Ordering::Relaxed);
                if limit == 0 {
                    return false;
                }
                (epoch.elapsed().as_nanos() as u64) > limit
            })));
        }

        let context = Context::full(&runtime).context("create QuickJS context")?;
        let uses_pointer = specs.iter().any(|s| {
            s.source.contains("cursorWorldPosition")
                || s.source.contains("cursorScreenPosition")
                || s.source.contains("cursorLeftDown")
                || s.source.contains("cursorClick")
                || s.source.contains("cursorMove")
        });

        let mut engine = Self {
            _runtime: runtime,
            context,
            epoch,
            deadline_ns,
            bindings: Vec::with_capacity(specs.len()),
            layer_count: layers.len(),
            uses_audio: false,
            uses_pointer,
            initialized: false,
            last_output: ScriptFrameOutput {
                layers: layers
                    .iter()
                    .map(|l| ScriptLayerOutput {
                        visible: l.visible,
                        alpha: l.alpha,
                        origin: l.origin,
                        scale: l.scale,
                        angles: l.angles,
                        color: l.color,
                        text: None,
                        effect_visible: l.effect_names.iter().map(|(_, v)| *v).collect(),
                        bone_overrides: HashMap::new(),
                    })
                    .collect(),
                ..Default::default()
            },
        };

        engine.install_prelude(canvas_size, layers, user_properties)?;
        engine.compile_bindings(specs);
        Ok(engine)
    }

    pub fn uses_audio(&self) -> bool {
        self.uses_audio
    }

    pub fn uses_pointer(&self) -> bool {
        self.uses_pointer
    }

    pub fn has_bindings(&self) -> bool {
        !self.bindings.is_empty()
    }

    pub fn last_output(&self) -> &ScriptFrameOutput {
        &self.last_output
    }

    fn arm_deadline(&self) {
        self.arm_deadline_for(CALL_TIMEOUT_NANOS);
    }

    fn arm_deadline_for(&self, timeout_nanos: u64) {
        let now = self.epoch.elapsed().as_nanos() as u64;
        self.deadline_ns
            .store(now.saturating_add(timeout_nanos), Ordering::Relaxed);
    }

    fn disarm_deadline(&self) {
        self.deadline_ns.store(0, Ordering::Relaxed);
    }

    fn install_prelude(
        &mut self,
        canvas_size: [f32; 2],
        layers: &[ScriptLayerInit],
        user_properties: &BTreeMap<String, ScenePropertyValue>,
    ) -> Result<()> {
        self.arm_deadline_for(PRELUDE_TIMEOUT_NANOS);
        let res = self.context.with(|ctx| -> Result<()> {
            let globals = ctx.globals();
            let log_fn = Function::new(ctx.clone(), |level: String, msg: String| {
                trace!(target: "vitrail::scenescript", level = %level, "{msg}");
            })
            .context("create __vitrail_log")?;
            globals.set("__vitrail_log", log_fn)?;

            ctx.eval::<(), _>(SCENESCRIPT_PRELUDE)
                .map_err(|e| anyhow::anyhow!("SceneScript prelude eval error: {e:?}"))?;

            // Initialize canvasSize
            let init_canvas = format!(
                "engine.canvasSize = new Vec2({}, {});",
                canvas_size[0], canvas_size[1]
            );
            ctx.eval::<(), _>(init_canvas)
                .map_err(|e| anyhow::anyhow!("canvasSize init error: {e:?}"))?;

            // Populate cached Layer instances preserving strict `===` identity
            let layers_json = serialize_layers_json(layers);
            let setup_layers_fn: Function = globals.get("__vitrail_setup_layers")?;
            setup_layers_fn
                .call::<_, ()>((layers_json,))
                .map_err(|e| anyhow::anyhow!("__vitrail_setup_layers failed: {e:?}"))?;

            // Populate engine.userProperties
            let props_json = serialize_user_props_json(user_properties);
            let setup_props_fn: Function = globals.get("__vitrail_set_user_props")?;
            setup_props_fn
                .call::<_, ()>((props_json,))
                .map_err(|e| anyhow::anyhow!("__vitrail_set_user_props failed: {e:?}"))?;

            Ok(())
        });
        self.disarm_deadline();
        res
    }

    fn compile_bindings(&mut self, specs: &[ScriptBindingSpec]) {
        for (idx, spec) in specs.iter().enumerate() {
            self.arm_deadline();
            let compiled = self.context.with(|ctx| -> Option<CompiledBinding> {
                let globals = ctx.globals();
                let props_json = serde_json::to_string(&spec.script_properties)
                    .unwrap_or_else(|_| "{}".to_string());
                if let Ok(set_ctx_fn) = globals.get::<_, Function>("__vitrail_prepare_compile") {
                    let _ = set_ctx_fn.call::<_, ()>((spec.layer_index as i32, props_json));
                }

                let mod_name = format!("scenescript_{idx}.mjs");
                let rewritten_src = rewrite_we_builtin_imports(&spec.source);
                let declared = match Module::declare(
                    ctx.clone(),
                    mod_name.as_bytes(),
                    rewritten_src.as_str(),
                ) {
                    Ok(m) => m,
                    Err(err) => {
                        warn!(script_id = idx, layer = spec.layer_index, %err, "failed to parse SceneScript module");
                        return None;
                    }
                };
                let (evaluated, _promise) = match declared.eval() {
                    Ok(pair) => pair,
                    Err(err) => {
                        let detail = format_js_error(&ctx, err);
                        warn!(script_id = idx, layer = spec.layer_index, error = %detail, "failed to evaluate SceneScript module");
                        return None;
                    }
                };
                let ns = match evaluated.namespace() {
                    Ok(ns) => ns,
                    Err(err) => {
                        let detail = format_js_error(&ctx, err);
                        warn!(script_id = idx, layer = spec.layer_index, error = %detail, "failed to read SceneScript namespace");
                        return None;
                    }
                };

                let has_init = ns.get::<_, Function>("init").is_ok();
                let has_update = ns.get::<_, Function>("update").is_ok();
                let has_apply_user_props = ns.get::<_, Function>("applyUserProperties").is_ok();
                let has_cursor_click = ns.get::<_, Function>("cursorClick").is_ok();
                let has_media_playback_changed =
                    ns.get::<_, Function>("mediaPlaybackChanged").is_ok();
                let has_media_properties_changed =
                    ns.get::<_, Function>("mediaPropertiesChanged").is_ok();
                let has_media_status_changed =
                    ns.get::<_, Function>("mediaStatusChanged").is_ok();

                if let Ok(reg_fn) = globals.get::<_, Function>("__vitrail_register_module")
                    && let Err(err) = reg_fn.call::<_, ()>((idx as i32, ns))
                {
                    let detail = format_js_error(&ctx, err);
                    warn!(script_id = idx, error = %detail, "failed to register SceneScript module");
                    return None;
                }

                Some(CompiledBinding {
                    id: idx,
                    layer_index: spec.layer_index,
                    target: spec.target.clone(),
                    has_init,
                    has_update,
                    has_apply_user_props,
                    has_cursor_click,
                    has_media_playback_changed,
                    has_media_properties_changed,
                    has_media_status_changed,
                    disabled: false,
                    last_val: spec.initial_value.clone(),
                })
            });
            self.disarm_deadline();

            if let Some(binding) = compiled {
                self.bindings.push(binding);
            }
        }
        self.refresh_audio_flag();
    }

    pub fn update_user_properties(
        &mut self,
        user_properties: &BTreeMap<String, ScenePropertyValue>,
    ) {
        if self.bindings.is_empty() {
            return;
        }
        let props_json = serialize_user_props_json(user_properties);
        self.arm_deadline();
        let _ = self.context.with(|ctx| -> Result<()> {
            let globals = ctx.globals();
            let setup_props_fn: Function = globals.get("__vitrail_set_user_props")?;
            let _ = setup_props_fn.call::<_, ()>((props_json,));
            Ok(())
        });
        self.disarm_deadline();

        for idx in 0..self.bindings.len() {
            if self.bindings[idx].disabled || !self.bindings[idx].has_apply_user_props {
                continue;
            }
            let id = self.bindings[idx].id;
            let layer_idx = self.bindings[idx].layer_index;
            self.arm_deadline();
            let ok = self.context.with(|ctx| -> bool {
                let globals = ctx.globals();
                let Ok(call_fn) = globals.get::<_, Function>("__vitrail_call_apply_user_props")
                else {
                    return false;
                };
                match call_fn.call::<_, ()>((id as i32, layer_idx as i32)) {
                    Ok(()) => true,
                    Err(err) => {
                        let detail = format_js_error(&ctx, err);
                        debug!(script_id = id, error = %detail, "applyUserProperties threw");
                        false
                    }
                }
            });
            self.disarm_deadline();
            if !ok {
                self.bindings[idx].disabled = true;
            }
        }
        self.refresh_audio_flag();
    }

    pub fn step(
        &mut self,
        runtime_sec: f32,
        dt_sec: f32,
        cursor_world: [f32; 2],
        cursor_norm: [f32; 2],
        audio: &AudioSpectrumFrame,
    ) -> &ScriptFrameOutput {
        if self.bindings.is_empty() {
            return &self.last_output;
        }

        // 1. Update frame globals + audio buffers
        self.arm_deadline();
        let _ = self.context.with(|ctx| -> Result<()> {
            let globals = ctx.globals();
            if let Ok(update_globals) = globals.get::<_, Function>("__vitrail_update_frame") {
                let _ = update_globals.call::<_, ()>((
                    runtime_sec as f64,
                    dt_sec as f64,
                    cursor_world[0] as f64,
                    cursor_world[1] as f64,
                    cursor_norm[0] as f64,
                    cursor_norm[1] as f64,
                ));
            }
            if self.uses_audio
                && let Ok(push_audio) = globals.get::<_, Function>("__vitrail_push_audio")
            {
                let l16: Vec<f64> = audio.left16.iter().map(|&v| v as f64).collect();
                let r16: Vec<f64> = audio.right16.iter().map(|&v| v as f64).collect();
                let l32: Vec<f64> = audio.left32.iter().map(|&v| v as f64).collect();
                let r32: Vec<f64> = audio.right32.iter().map(|&v| v as f64).collect();
                let l64: Vec<f64> = audio.left64.iter().map(|&v| v as f64).collect();
                let r64: Vec<f64> = audio.right64.iter().map(|&v| v as f64).collect();
                let _ = push_audio.call::<_, ()>((l16, r16, l32, r32, l64, r64));
            }
            Ok(())
        });
        self.disarm_deadline();

        // 2. Run `init(value)` and `applyUserProperties` once on first frame
        if !self.initialized {
            self.initialized = true;
            for idx in 0..self.bindings.len() {
                if self.bindings[idx].disabled {
                    continue;
                }
                if self.bindings[idx].has_init {
                    self.invoke_value_hook(idx, "__vitrail_call_init");
                }
                if !self.bindings[idx].disabled && self.bindings[idx].has_apply_user_props {
                    let id = self.bindings[idx].id;
                    let layer_idx = self.bindings[idx].layer_index;
                    self.arm_deadline();
                    self.context.with(|ctx| {
                        if let Ok(call_fn) = ctx
                            .globals()
                            .get::<_, Function>("__vitrail_call_apply_user_props")
                        {
                            let _ = call_fn.call::<_, ()>((id as i32, layer_idx as i32));
                        }
                    });
                    self.disarm_deadline();
                }
                if !self.bindings[idx].disabled && self.bindings[idx].has_media_playback_changed {
                    let id = self.bindings[idx].id;
                    let layer_idx = self.bindings[idx].layer_index;
                    self.arm_deadline();
                    self.context.with(|ctx| {
                        if let Ok(call_fn) = ctx
                            .globals()
                            .get::<_, Function>("__vitrail_call_media_playback")
                        {
                            let _ = call_fn.call::<_, ()>((id as i32, layer_idx as i32, 0i32));
                        }
                    });
                    self.disarm_deadline();
                }
            }
            self.refresh_audio_flag();
        }

        // 3. Run `update(value)` for every active binding
        for idx in 0..self.bindings.len() {
            if self.bindings[idx].disabled || !self.bindings[idx].has_update {
                continue;
            }
            self.invoke_value_hook(idx, "__vitrail_call_update");
        }

        // 4. Advance sandboxed `setTimeout`/`setInterval` timers
        self.arm_deadline();
        self.context.with(|ctx| {
            if let Ok(tick_fn) = ctx.globals().get::<_, Function>("__vitrail_tick_timers")
                && let Err(err) = tick_fn.call::<_, ()>((dt_sec as f64,))
            {
                let detail = format_js_error(&ctx, err);
                debug!(error = %detail, "SceneScript timer tick failed");
            }
        });
        self.disarm_deadline();

        // 5. Sync all JS layer state back into `self.last_output`
        self.read_back_layers();
        &self.last_output
    }

    pub fn set_color_scheme(&mut self, rgb: [f32; 3]) {
        self.arm_deadline();
        self.context.with(|ctx| {
            if let Ok(set_fn) = ctx
                .globals()
                .get::<_, Function>("__vitrail_set_color_scheme")
            {
                let _ = set_fn.call::<_, ()>((rgb[0] as f64, rgb[1] as f64, rgb[2] as f64));
            }
        });
        self.disarm_deadline();
    }

    pub fn notify_media_playback(&mut self, playback_state: i32) {
        for idx in 0..self.bindings.len() {
            if self.bindings[idx].disabled || !self.bindings[idx].has_media_playback_changed {
                continue;
            }
            let id = self.bindings[idx].id;
            let layer_idx = self.bindings[idx].layer_index;
            self.arm_deadline();
            self.context.with(|ctx| {
                if let Ok(call_fn) = ctx
                    .globals()
                    .get::<_, Function>("__vitrail_call_media_playback")
                {
                    let _ = call_fn.call::<_, ()>((id as i32, layer_idx as i32, playback_state));
                }
            });
            self.disarm_deadline();
        }
    }

    pub fn notify_media_status(&mut self, enabled: bool) {
        for idx in 0..self.bindings.len() {
            if self.bindings[idx].disabled || !self.bindings[idx].has_media_status_changed {
                continue;
            }
            let id = self.bindings[idx].id;
            let layer_idx = self.bindings[idx].layer_index;
            self.arm_deadline();
            self.context.with(|ctx| {
                if let Ok(call_fn) = ctx
                    .globals()
                    .get::<_, Function>("__vitrail_call_media_status")
                {
                    let _ = call_fn.call::<_, ()>((id as i32, layer_idx as i32, enabled));
                }
            });
            self.disarm_deadline();
        }
    }

    pub fn notify_media_properties(&mut self, title: &str, artist: &str, album: &str) {
        let payload = serde_json::json!({
            "title": title,
            "artist": artist,
            "albumTitle": album,
        })
        .to_string();
        for idx in 0..self.bindings.len() {
            if self.bindings[idx].disabled || !self.bindings[idx].has_media_properties_changed {
                continue;
            }
            let id = self.bindings[idx].id;
            let layer_idx = self.bindings[idx].layer_index;
            self.arm_deadline();
            self.context.with(|ctx| {
                if let Ok(call_fn) = ctx
                    .globals()
                    .get::<_, Function>("__vitrail_call_media_properties")
                {
                    let _ = call_fn.call::<_, ()>((id as i32, layer_idx as i32, payload.as_str()));
                }
            });
            self.disarm_deadline();
        }
    }

    pub fn notify_cursor_click(&mut self, cursor_world: [f32; 2]) {
        for idx in 0..self.bindings.len() {
            if self.bindings[idx].disabled || !self.bindings[idx].has_cursor_click {
                continue;
            }
            let id = self.bindings[idx].id;
            let layer_idx = self.bindings[idx].layer_index;
            self.arm_deadline();
            self.context.with(|ctx| {
                if let Ok(call_fn) = ctx
                    .globals()
                    .get::<_, Function>("__vitrail_call_cursor_click")
                {
                    let _ = call_fn.call::<_, ()>((
                        id as i32,
                        layer_idx as i32,
                        cursor_world[0] as f64,
                        cursor_world[1] as f64,
                    ));
                }
            });
            self.disarm_deadline();
        }
    }

    fn invoke_value_hook(&mut self, binding_idx: usize, helper_name: &str) {
        let id = self.bindings[binding_idx].id;
        let layer_idx = self.bindings[binding_idx].layer_index;
        let target = self.bindings[binding_idx].target.clone();
        let current_val = self.bindings[binding_idx].last_val.clone();

        self.arm_deadline();
        let outcome: std::result::Result<Option<ScriptVal>, String> = self.context.with(|ctx| {
            let globals = ctx.globals();
            let call_fn: Function = globals
                .get(helper_name)
                .map_err(|e| format_js_error(&ctx, e))?;
            let js_arg = script_val_to_js(&ctx, &current_val).map_err(|e| e.to_string())?;
            let ret: Value = call_fn
                .call((id as i32, layer_idx as i32, js_arg))
                .map_err(|e| format_js_error(&ctx, e))?;
            if ret.is_undefined() || ret.is_null() {
                return Ok(None);
            }
            let parsed = js_to_script_val(&ret, &target);
            // Mirror direct target mutation onto JS `thisLayer` so subsequent scripts see it immediately
            if let Some(ref val) = parsed {
                apply_val_to_js_layer(&ctx, layer_idx, &target, val);
            }
            Ok(parsed)
        });
        self.disarm_deadline();

        match outcome {
            Ok(Some(new_val)) => {
                self.apply_output_value(layer_idx, &target, &new_val);
                self.bindings[binding_idx].last_val = new_val;
            }
            Ok(None) => {}
            Err(err) => {
                warn!(script_id = id, layer = layer_idx, hook = helper_name, error = %err, "disabling failing SceneScript binding");
                self.bindings[binding_idx].disabled = true;
            }
        }
    }

    fn apply_output_value(&mut self, layer_idx: usize, target: &ScriptTarget, val: &ScriptVal) {
        match (target, val) {
            (ScriptTarget::LayerVisible, ScriptVal::Bool(b)) => {
                if let Some(l) = self.last_output.layers.get_mut(layer_idx) {
                    l.visible = *b;
                }
            }
            (ScriptTarget::LayerAlpha, ScriptVal::Float(f)) => {
                if let Some(l) = self.last_output.layers.get_mut(layer_idx) {
                    l.alpha = f.clamp(0.0, 1.0);
                }
            }
            (ScriptTarget::LayerOrigin, ScriptVal::Vec3(v)) => {
                if let Some(l) = self.last_output.layers.get_mut(layer_idx) {
                    l.origin = *v;
                }
            }
            (ScriptTarget::LayerScale, ScriptVal::Vec3(v)) => {
                if let Some(l) = self.last_output.layers.get_mut(layer_idx) {
                    l.scale = *v;
                }
            }
            (ScriptTarget::LayerAngles, ScriptVal::Vec3(v)) => {
                if let Some(l) = self.last_output.layers.get_mut(layer_idx) {
                    l.angles = *v;
                }
            }
            (ScriptTarget::LayerColor, ScriptVal::Vec3(v)) => {
                if let Some(l) = self.last_output.layers.get_mut(layer_idx) {
                    l.color = *v;
                }
            }
            (ScriptTarget::LayerText, ScriptVal::String(s)) => {
                if let Some(l) = self.last_output.layers.get_mut(layer_idx) {
                    l.text = Some(s.clone());
                }
                let text_val = s.clone();
                self.context.with(|ctx| {
                    if let Ok(arr) = ctx.globals().get::<_, Object>("__vitrail_layers")
                        && let Ok(layer_obj) = arr.get::<_, Object>(layer_idx as u32)
                    {
                        let _ = layer_obj.set("text", text_val);
                    }
                });
            }
            (ScriptTarget::EffectVisible { effect_index }, ScriptVal::Bool(b)) => {
                if let Some(l) = self.last_output.layers.get_mut(layer_idx)
                    && let Some(ev) = l.effect_visible.get_mut(*effect_index)
                {
                    *ev = *b;
                }
            }
            (
                ScriptTarget::EffectConstant {
                    effect_index,
                    pass_index,
                    uniform_name,
                },
                ScriptVal::Floats(fs),
            ) => {
                self.last_output.effect_constants.insert(
                    (layer_idx, *effect_index, *pass_index, uniform_name.clone()),
                    fs.clone(),
                );
            }
            (ScriptTarget::ParticleOverride { field }, ScriptVal::Float(f)) => {
                self.last_output
                    .particle_overrides
                    .insert((layer_idx, *field as u8), *f);
            }
            _ => {}
        }
    }

    fn read_back_layers(&mut self) {
        self.arm_deadline();
        let snapshot: Option<Vec<LayerSnapshotRow>> = self.context.with(|ctx| {
            let globals = ctx.globals();
            let dump_fn: Function = globals.get("__vitrail_dump_layers").ok()?;
            let json_str: String = dump_fn.call(()).ok()?;
            let arr: JsonValue = serde_json::from_str(&json_str).ok()?;
            let items = arr.as_array()?;
            let mut rows = Vec::with_capacity(items.len());
            for item in items {
                let obj = item.as_object()?;
                let read_v3 = |key: &str, def: [f32; 3]| -> [f32; 3] {
                    obj.get(key)
                        .and_then(JsonValue::as_array)
                        .filter(|a| a.len() >= 3)
                        .map(|a| {
                            [
                                a[0].as_f64().unwrap_or(def[0] as f64) as f32,
                                a[1].as_f64().unwrap_or(def[1] as f64) as f32,
                                a[2].as_f64().unwrap_or(def[2] as f64) as f32,
                            ]
                        })
                        .unwrap_or(def)
                };
                let effects = obj
                    .get("effects")
                    .and_then(JsonValue::as_array)
                    .map(|a| a.iter().map(|v| v.as_bool().unwrap_or(true)).collect())
                    .unwrap_or_default();
                let mut bone_overrides = HashMap::new();
                if let Some(bo_obj) = obj.get("boneOverrides").and_then(JsonValue::as_object) {
                    for (k, v) in bo_obj {
                        if let Ok(bidx) = k.parse::<usize>()
                            && let Some(arr) = v.as_array()
                            && arr.len() >= 16
                        {
                            let mut mat = [0.0f32; 16];
                            for (i, dst) in mat.iter_mut().enumerate() {
                                *dst = arr[i].as_f64().unwrap_or(0.0) as f32;
                            }
                            bone_overrides.insert(bidx, mat);
                        }
                    }
                }
                let size = obj
                    .get("size")
                    .and_then(JsonValue::as_array)
                    .filter(|a| a.len() >= 2)
                    .map(|a| {
                        [
                            a[0].as_f64().unwrap_or(1.0) as f32,
                            a[1].as_f64().unwrap_or(1.0) as f32,
                        ]
                    })
                    .unwrap_or([1.0, 1.0]);
                rows.push(LayerSnapshotRow {
                    index: obj.get("index").and_then(JsonValue::as_i64).unwrap_or(0) as i32,
                    name: obj
                        .get("name")
                        .and_then(JsonValue::as_str)
                        .unwrap_or_default()
                        .to_string(),
                    visible: obj
                        .get("visible")
                        .and_then(JsonValue::as_bool)
                        .unwrap_or(true),
                    alpha: obj.get("alpha").and_then(JsonValue::as_f64).unwrap_or(1.0) as f32,
                    origin: read_v3("origin", [0.0; 3]),
                    scale: read_v3("scale", [1.0; 3]),
                    angles: read_v3("angles", [0.0; 3]),
                    color: read_v3("color", [1.0; 3]),
                    size,
                    text: obj
                        .get("text")
                        .and_then(JsonValue::as_str)
                        .map(ToString::to_string),
                    effects,
                    bone_overrides,
                });
            }
            Some(rows)
        });
        let shake: Option<bool> = self.context.with(|ctx| {
            let scene: Object = ctx.globals().get("thisScene").ok()?;
            scene.get::<_, bool>("camerashake").ok()
        });
        self.disarm_deadline();

        if let Some(rows) = snapshot {
            self.last_output.created_layers.clear();
            for (idx, row) in rows.into_iter().enumerate() {
                if row.index < 0 || idx >= self.layer_count {
                    self.last_output.created_layers.push(DynamicScriptLayer {
                        name: row.name,
                        visible: row.visible,
                        alpha: row.alpha,
                        origin: row.origin,
                        scale: row.scale,
                        angles: row.angles,
                        color: row.color,
                        size: row.size,
                        text: row.text,
                    });
                    continue;
                }
                if let Some(dst) = self.last_output.layers.get_mut(idx) {
                    dst.visible = row.visible;
                    dst.alpha = row.alpha;
                    dst.origin = row.origin;
                    dst.scale = row.scale;
                    dst.angles = row.angles;
                    dst.color = row.color;
                    if row.text.is_some() {
                        dst.text = row.text;
                    }
                    dst.effect_visible = row.effects;
                    dst.bone_overrides = row.bone_overrides;
                }
            }
        }
        self.last_output.camerashake = shake;
    }

    fn refresh_audio_flag(&mut self) {
        self.arm_deadline();
        let flag = self.context.with(|ctx| {
            ctx.globals()
                .get::<_, bool>("__vitrail_uses_audio")
                .unwrap_or(false)
        });
        self.disarm_deadline();
        self.uses_audio = flag;
    }
}

struct LayerSnapshotRow {
    index: i32,
    name: String,
    visible: bool,
    alpha: f32,
    origin: [f32; 3],
    scale: [f32; 3],
    angles: [f32; 3],
    color: [f32; 3],
    size: [f32; 2],
    text: Option<String>,
    effects: Vec<bool>,
    bone_overrides: HashMap<usize, [f32; 16]>,
}

fn script_val_to_js<'js>(ctx: &Ctx<'js>, val: &ScriptVal) -> rquickjs::Result<Value<'js>> {
    match val {
        ScriptVal::Bool(b) => Ok(Value::new_bool(ctx.clone(), *b)),
        ScriptVal::Float(f) => Ok(Value::new_float(ctx.clone(), *f as f64)),
        ScriptVal::String(s) => Ok(rquickjs::String::from_str(ctx.clone(), s)?.into_value()),
        ScriptVal::Vec3(v) => {
            let ctor: Function = ctx.globals().get("__vitrail_vec3")?;
            ctor.call((v[0] as f64, v[1] as f64, v[2] as f64))
        }
        ScriptVal::Floats(fs) => match fs.len() {
            0 => Ok(Value::new_float(ctx.clone(), 0.0)),
            1 => Ok(Value::new_float(ctx.clone(), fs[0] as f64)),
            2 => {
                let ctor: Function = ctx.globals().get("__vitrail_vec2")?;
                ctor.call((fs[0] as f64, fs[1] as f64))
            }
            _ => {
                let ctor: Function = ctx.globals().get("__vitrail_vec3")?;
                ctor.call((fs[0] as f64, fs[1] as f64, fs[2] as f64))
            }
        },
    }
}

fn js_to_script_val(val: &Value<'_>, target: &ScriptTarget) -> Option<ScriptVal> {
    match target {
        ScriptTarget::LayerVisible | ScriptTarget::EffectVisible { .. } => {
            // CRITICAL WE QUIRK (`3538168598`): numeric returns <= 0 (such as `-1`) mean `false`!
            if let Some(b) = val.as_bool() {
                Some(ScriptVal::Bool(b))
            } else if let Some(n) = val.as_number() {
                Some(ScriptVal::Bool(n > 0.0))
            } else if let Some(s) = val.as_string().and_then(|s| s.to_string().ok()) {
                let t = s.trim();
                Some(ScriptVal::Bool(
                    !t.is_empty() && t != "0" && !t.eq_ignore_ascii_case("false"),
                ))
            } else {
                None
            }
        }
        ScriptTarget::LayerAlpha | ScriptTarget::ParticleOverride { .. } => {
            if let Some(n) = val.as_number()
                && n.is_finite()
            {
                Some(ScriptVal::Float(n as f32))
            } else {
                val.as_bool()
                    .map(|b| ScriptVal::Float(if b { 1.0 } else { 0.0 }))
            }
        }
        ScriptTarget::LayerScale => {
            if let Some(n) = val.as_number()
                && n.is_finite()
            {
                let f = n as f32;
                Some(ScriptVal::Vec3([f, f, f]))
            } else {
                extract_vec3_from_js(val).map(ScriptVal::Vec3)
            }
        }
        ScriptTarget::LayerOrigin | ScriptTarget::LayerAngles | ScriptTarget::LayerColor => {
            extract_vec3_from_js(val).map(ScriptVal::Vec3)
        }
        ScriptTarget::LayerText => {
            if let Some(s) = val.as_string().and_then(|s| s.to_string().ok()) {
                Some(ScriptVal::String(s))
            } else {
                val.as_number().map(|n| ScriptVal::String(format!("{n}")))
            }
        }
        ScriptTarget::EffectConstant { .. } => {
            if let Some(n) = val.as_number()
                && n.is_finite()
            {
                Some(ScriptVal::Floats(vec![n as f32]))
            } else if let Some(b) = val.as_bool() {
                Some(ScriptVal::Floats(vec![if b { 1.0 } else { 0.0 }]))
            } else {
                extract_vec3_from_js(val).map(|v| ScriptVal::Floats(v.to_vec()))
            }
        }
    }
}

fn extract_vec3_from_js(val: &Value<'_>) -> Option<[f32; 3]> {
    if let Some(obj) = val.as_object() {
        let x = obj
            .get::<_, f64>("x")
            .or_else(|_| obj.get::<_, f64>("r"))
            .or_else(|_| obj.get::<_, f64>(0))
            .ok()?;
        let y = obj
            .get::<_, f64>("y")
            .or_else(|_| obj.get::<_, f64>("g"))
            .or_else(|_| obj.get::<_, f64>(1))
            .unwrap_or(0.0);
        let z = obj
            .get::<_, f64>("z")
            .or_else(|_| obj.get::<_, f64>("b"))
            .or_else(|_| obj.get::<_, f64>(2))
            .unwrap_or(0.0);
        if x.is_finite() && y.is_finite() && z.is_finite() {
            return Some([x as f32, y as f32, z as f32]);
        }
    }
    if let Some(s) = val.as_string().and_then(|s| s.to_string().ok()) {
        let nums: Vec<f32> = s
            .split_whitespace()
            .filter_map(|t| t.parse::<f32>().ok())
            .collect();
        if !nums.is_empty() {
            return Some([
                nums[0],
                nums.get(1).copied().unwrap_or(0.0),
                nums.get(2).copied().unwrap_or(0.0),
            ]);
        }
    }
    None
}

fn apply_val_to_js_layer(ctx: &Ctx<'_>, layer_idx: usize, target: &ScriptTarget, val: &ScriptVal) {
    let Ok(apply_fn) = ctx.globals().get::<_, Function>("__vitrail_apply_target") else {
        return;
    };
    match (target, val) {
        (ScriptTarget::LayerVisible, ScriptVal::Bool(b)) => {
            let _ = apply_fn.call::<_, ()>((layer_idx as i32, "visible", *b));
        }
        (ScriptTarget::LayerAlpha, ScriptVal::Float(f)) => {
            let _ = apply_fn.call::<_, ()>((layer_idx as i32, "alpha", *f as f64));
        }
        (ScriptTarget::LayerOrigin, ScriptVal::Vec3(v)) => {
            if let Ok(jv) = script_val_to_js(ctx, &ScriptVal::Vec3(*v)) {
                let _ = apply_fn.call::<_, ()>((layer_idx as i32, "origin", jv));
            }
        }
        (ScriptTarget::LayerScale, ScriptVal::Vec3(v)) => {
            if let Ok(jv) = script_val_to_js(ctx, &ScriptVal::Vec3(*v)) {
                let _ = apply_fn.call::<_, ()>((layer_idx as i32, "scale", jv));
            }
        }
        (ScriptTarget::LayerAngles, ScriptVal::Vec3(v)) => {
            if let Ok(jv) = script_val_to_js(ctx, &ScriptVal::Vec3(*v)) {
                let _ = apply_fn.call::<_, ()>((layer_idx as i32, "angles", jv));
            }
        }
        (ScriptTarget::LayerColor, ScriptVal::Vec3(v)) => {
            if let Ok(jv) = script_val_to_js(ctx, &ScriptVal::Vec3(*v)) {
                let _ = apply_fn.call::<_, ()>((layer_idx as i32, "color", jv));
            }
        }
        (ScriptTarget::EffectVisible { effect_index }, ScriptVal::Bool(b)) => {
            if let Ok(fn_ef) = ctx
                .globals()
                .get::<_, Function>("__vitrail_apply_effect_visible")
            {
                let _ = fn_ef.call::<_, ()>((layer_idx as i32, *effect_index as i32, *b));
            }
        }
        _ => {}
    }
}

/// Rewrites Wallpaper Engine built-in ES module imports (`WEMath`, `WEVector`, `WEColor`)
/// into `const ... = globalThis.<Module>;` bindings so scripts work in QuickJS without external FS.
fn rewrite_we_builtin_imports(src: &str) -> String {
    let mut out = String::with_capacity(src.len());
    for line in src.lines() {
        let trimmed = line.trim();
        let mut replaced = None;
        if trimmed.starts_with("import ") {
            for builtin in ["WEMath", "WEVector", "WEColor"] {
                let single = format!("'{builtin}'");
                let double = format!("\"{builtin}\"");
                if trimmed.contains(&single) || trimmed.contains(&double) {
                    if let Some(from_idx) = trimmed.find(" from ") {
                        let clause = trimmed["import ".len()..from_idx].trim();
                        if let Some(alias) = clause.strip_prefix("* as ") {
                            replaced =
                                Some(format!("const {} = globalThis.{builtin};", alias.trim()));
                        } else if !clause.is_empty() {
                            replaced = Some(format!("const {clause} = globalThis.{builtin};"));
                        }
                    }
                    break;
                }
            }
        }
        if let Some(r) = replaced {
            out.push_str(&r);
        } else {
            out.push_str(line);
        }
        out.push('\n');
    }
    out
}

fn serialize_layers_json(layers: &[ScriptLayerInit]) -> String {
    let arr: Vec<JsonValue> = layers
        .iter()
        .map(|l| {
            serde_json::json!({
                "index": l.index,
                "id": l.id,
                "name": l.name,
                "visible": l.visible,
                "alpha": l.alpha,
                "origin": l.origin,
                "scale": l.scale,
                "angles": l.angles,
                "size": l.size,
                "color": l.color,
                "parallaxDepth": l.parallax_depth,
                "effects": l.effect_names.iter().map(|(n, v)| serde_json::json!({"name": n, "visible": v})).collect::<Vec<_>>(),
                "animLayers": l.anim_layer_names.iter().map(|(n, r, b, v)| serde_json::json!({"name": n, "rate": r, "blend": b, "visible": v})).collect::<Vec<_>>(),
            })
        })
        .collect();
    serde_json::to_string(&arr).unwrap_or_else(|_| "[]".to_string())
}

fn serialize_user_props_json(props: &BTreeMap<String, ScenePropertyValue>) -> String {
    let mut map = serde_json::Map::new();
    for (k, v) in props {
        let jv = match v {
            ScenePropertyValue::Bool(b) => JsonValue::Bool(*b),
            ScenePropertyValue::Float(f) => serde_json::json!(*f),
            ScenePropertyValue::String(s) => JsonValue::String(s.clone()),
            ScenePropertyValue::Color(c) => {
                serde_json::json!(format!("{} {} {}", c[0], c[1], c[2]))
            }
        };
        map.insert(k.clone(), jv);
    }
    serde_json::to_string(&JsonValue::Object(map)).unwrap_or_else(|_| "{}".to_string())
}

const SCENESCRIPT_PRELUDE: &str = r#"
class Vec2 {
    constructor(x = 0, y = 0) {
        if (typeof x === 'string') {
            const p = x.trim().split(/\s+/).map(Number);
            this.x = Number.isFinite(p[0]) ? p[0] : 0;
            this.y = Number.isFinite(p[1]) ? p[1] : this.x;
        } else if (x && typeof x === 'object') {
            this.x = Number(x.x ?? x[0] ?? 0);
            this.y = Number(x.y ?? x[1] ?? 0);
        } else {
            this.x = Number(x) || 0;
            this.y = arguments.length === 1 ? this.x : (Number(y) || 0);
        }
    }
    copy() { return new Vec2(this.x, this.y); }
    length() { return Math.hypot(this.x, this.y); }
    lengthSqr() { return this.x * this.x + this.y * this.y; }
    normalize() { const l = this.length(); return l > 1e-8 ? new Vec2(this.x / l, this.y / l) : new Vec2(0, 0); }
    add(v) { return typeof v === 'number' ? new Vec2(this.x + v, this.y + v) : new Vec2(this.x + v.x, this.y + v.y); }
    subtract(v) { return typeof v === 'number' ? new Vec2(this.x - v, this.y - v) : new Vec2(this.x - v.x, this.y - v.y); }
    multiply(v) { return typeof v === 'number' ? new Vec2(this.x * v, this.y * v) : new Vec2(this.x * v.x, this.y * v.y); }
    divide(v) { return typeof v === 'number' ? new Vec2(this.x / v, this.y / v) : new Vec2(this.x / v.x, this.y / v.y); }
    dot(v) { return this.x * v.x + this.y * v.y; }
    abs() { return new Vec2(Math.abs(this.x), Math.abs(this.y)); }
    floor() { return new Vec2(Math.floor(this.x), Math.floor(this.y)); }
    ceil() { return new Vec2(Math.ceil(this.x), Math.ceil(this.y)); }
    round() { return new Vec2(Math.round(this.x), Math.round(this.y)); }
    min(v) { return new Vec2(Math.min(this.x, v.x), Math.min(this.y, v.y)); }
    max(v) { return new Vec2(Math.max(this.x, v.x), Math.max(this.y, v.y)); }
    equals(v) { return !!v && Math.abs(this.x - v.x) < 1e-5 && Math.abs(this.y - v.y) < 1e-5; }
    toString() { return `${this.x} ${this.y}`; }
}

class Vec3 {
    constructor(x = 0, y = 0, z = 0) {
        if (typeof x === 'string') {
            const p = x.trim().split(/\s+/).map(Number);
            this.x = Number.isFinite(p[0]) ? p[0] : 0;
            this.y = Number.isFinite(p[1]) ? p[1] : this.x;
            this.z = Number.isFinite(p[2]) ? p[2] : 0;
        } else if (x && typeof x === 'object') {
            this.x = Number(x.x ?? x.r ?? x[0] ?? 0);
            this.y = Number(x.y ?? x.g ?? x[1] ?? 0);
            this.z = Number(x.z ?? x.b ?? x[2] ?? 0);
        } else {
            this.x = Number(x) || 0;
            if (arguments.length === 1) {
                this.y = this.x;
                this.z = this.x;
            } else {
                this.y = Number(y) || 0;
                this.z = Number(z) || 0;
            }
        }
    }
    get r() { return this.x; } set r(v) { this.x = v; }
    get g() { return this.y; } set g(v) { this.y = v; }
    get b() { return this.z; } set b(v) { this.z = v; }
    copy() { return new Vec3(this.x, this.y, this.z); }
    length() { return Math.hypot(this.x, this.y, this.z); }
    lengthSqr() { return this.x * this.x + this.y * this.y + this.z * this.z; }
    normalize() { const l = this.length(); return l > 1e-8 ? new Vec3(this.x / l, this.y / l, this.z / l) : new Vec3(0, 0, 0); }
    add(v) { return typeof v === 'number' ? new Vec3(this.x + v, this.y + v, this.z + v) : new Vec3(this.x + v.x, this.y + v.y, this.z + (v.z ?? 0)); }
    subtract(v) { return typeof v === 'number' ? new Vec3(this.x - v, this.y - v, this.z - v) : new Vec3(this.x - v.x, this.y - v.y, this.z - (v.z ?? 0)); }
    multiply(v) { return typeof v === 'number' ? new Vec3(this.x * v, this.y * v, this.z * v) : new Vec3(this.x * v.x, this.y * v.y, this.z * (v.z ?? 1)); }
    divide(v) { return typeof v === 'number' ? new Vec3(this.x / v, this.y / v, this.z / v) : new Vec3(this.x / v.x, this.y / v.y, this.z / (v.z ?? 1)); }
    dot(v) { return this.x * v.x + this.y * v.y + this.z * (v.z ?? 0); }
    cross(v) { return new Vec3(this.y * v.z - this.z * v.y, this.z * v.x - this.x * v.z, this.x * v.y - this.y * v.x); }
    mix(v, t) { return new Vec3(this.x + (v.x - this.x) * t, this.y + (v.y - this.y) * t, this.z + ((v.z ?? 0) - this.z) * t); }
    abs() { return new Vec3(Math.abs(this.x), Math.abs(this.y), Math.abs(this.z)); }
    floor() { return new Vec3(Math.floor(this.x), Math.floor(this.y), Math.floor(this.z)); }
    ceil() { return new Vec3(Math.ceil(this.x), Math.ceil(this.y), Math.ceil(this.z)); }
    round() { return new Vec3(Math.round(this.x), Math.round(this.y), Math.round(this.z)); }
    min(v) { return new Vec3(Math.min(this.x, v.x), Math.min(this.y, v.y), Math.min(this.z, v.z)); }
    max(v) { return new Vec3(Math.max(this.x, v.x), Math.max(this.y, v.y), Math.max(this.z, v.z)); }
    equals(v) { return !!v && Math.abs(this.x - v.x) < 1e-5 && Math.abs(this.y - v.y) < 1e-5 && Math.abs(this.z - (v.z ?? 0)) < 1e-5; }
    toString() { return `${this.x} ${this.y} ${this.z}`; }
}

class Vec4 {
    constructor(x = 0, y = 0, z = 0, w = 1) {
        if (x && typeof x === 'object') {
            this.x = Number(x.x ?? x.r ?? x[0] ?? 0);
            this.y = Number(x.y ?? x.g ?? x[1] ?? 0);
            this.z = Number(x.z ?? x.b ?? x[2] ?? 0);
            this.w = Number(x.w ?? x.a ?? x[3] ?? 1);
        } else {
            this.x = Number(x) || 0;
            this.y = Number(y) || 0;
            this.z = Number(z) || 0;
            this.w = arguments.length < 4 ? 1 : (Number(w) || 0);
        }
    }
    get r() { return this.x; } set r(v) { this.x = v; }
    get g() { return this.y; } set g(v) { this.y = v; }
    get b() { return this.z; } set b(v) { this.z = v; }
    get a() { return this.w; } set a(v) { this.w = v; }
    copy() { return new Vec4(this.x, this.y, this.z, this.w); }
    toString() { return `${this.x} ${this.y} ${this.z} ${this.w}`; }
}

class Mat3 {
    constructor(vals) {
        this.m = Array.isArray(vals) && vals.length >= 9
            ? vals.slice(0, 9).map((v) => Number(v) || 0)
            : [1,0,0, 0,1,0, 0,0,1];
    }
    identity() { this.m = [1,0,0, 0,1,0, 0,0,1]; return this; }
    copy() { return new Mat3(this.m); }
    transpose() {
        const a = this.m;
        return new Mat3([a[0],a[3],a[6], a[1],a[4],a[7], a[2],a[5],a[8]]);
    }
    multiply(other) {
        const a = this.m, b = (other && other.m) ? other.m : [1,0,0, 0,1,0, 0,0,1];
        const o = new Array(9);
        for (let r = 0; r < 3; r++) {
            for (let c = 0; c < 3; c++) {
                o[r * 3 + c] = a[r * 3] * b[c] + a[r * 3 + 1] * b[3 + c] + a[r * 3 + 2] * b[6 + c];
            }
        }
        return new Mat3(o);
    }
    translate(x, y) {
        return this.multiply(new Mat3([1,0,Number(x)||0, 0,1,Number(y)||0, 0,0,1]));
    }
    scale(x, y) {
        const sx = Number(x) || 1, sy = y === undefined ? sx : (Number(y) || 1);
        return this.multiply(new Mat3([sx,0,0, 0,sy,0, 0,0,1]));
    }
    rotateZ(rad) {
        const c = Math.cos(Number(rad) || 0), s = Math.sin(Number(rad) || 0);
        return this.multiply(new Mat3([c,-s,0, s,c,0, 0,0,1]));
    }
    transformVec2(v) {
        const a = this.m, x = v ? Number(v.x) || 0 : 0, y = v ? Number(v.y) || 0 : 0;
        return new Vec2(a[0] * x + a[1] * y + a[2], a[3] * x + a[4] * y + a[5]);
    }
    transformVec3(v) {
        const a = this.m, x = v ? Number(v.x) || 0 : 0, y = v ? Number(v.y) || 0 : 0, z = v ? Number(v.z) || 0 : 0;
        return new Vec3(a[0]*x + a[1]*y + a[2]*z, a[3]*x + a[4]*y + a[5]*z, a[6]*x + a[7]*y + a[8]*z);
    }
}

class Mat4 {
    constructor(vals) {
        this.m = Array.isArray(vals) && vals.length >= 16
            ? vals.slice(0, 16).map((v) => Number(v) || 0)
            : [1,0,0,0, 0,1,0,0, 0,0,1,0, 0,0,0,1];
    }
    identity() { this.m = [1,0,0,0, 0,1,0,0, 0,0,1,0, 0,0,0,1]; return this; }
    copy() { return new Mat4(this.m); }
    transpose() {
        const a = this.m;
        return new Mat4([
            a[0],a[4],a[8],a[12], a[1],a[5],a[9],a[13],
            a[2],a[6],a[10],a[14], a[3],a[7],a[11],a[15],
        ]);
    }
    multiply(other) {
        const a = this.m, b = (other && other.m) ? other.m : [1,0,0,0, 0,1,0,0, 0,0,1,0, 0,0,0,1];
        const o = new Array(16);
        for (let r = 0; r < 4; r++) {
            for (let c = 0; c < 4; c++) {
                o[r * 4 + c] = a[r*4]*b[c] + a[r*4+1]*b[4+c] + a[r*4+2]*b[8+c] + a[r*4+3]*b[12+c];
            }
        }
        return new Mat4(o);
    }
    translate(x, y, z) {
        return this.multiply(new Mat4([1,0,0,Number(x)||0, 0,1,0,Number(y)||0, 0,0,1,Number(z)||0, 0,0,0,1]));
    }
    scale(x, y, z) {
        const sx = Number(x) || 1, sy = y === undefined ? sx : (Number(y) || 1), sz = z === undefined ? sx : (Number(z) || 1);
        return this.multiply(new Mat4([sx,0,0,0, 0,sy,0,0, 0,0,sz,0, 0,0,0,1]));
    }
    rotateZ(rad) {
        const c = Math.cos(Number(rad) || 0), s = Math.sin(Number(rad) || 0);
        return this.multiply(new Mat4([c,-s,0,0, s,c,0,0, 0,0,1,0, 0,0,0,1]));
    }
    transformVec2(v) {
        const a = this.m, x = v ? Number(v.x) || 0 : 0, y = v ? Number(v.y) || 0 : 0;
        return new Vec2(a[0]*x + a[1]*y + a[3], a[4]*x + a[5]*y + a[7]);
    }
    transformVec3(v) {
        const a = this.m, x = v ? Number(v.x) || 0 : 0, y = v ? Number(v.y) || 0 : 0, z = v ? Number(v.z) || 0 : 0;
        return new Vec3(
            a[0]*x + a[1]*y + a[2]*z + a[3],
            a[4]*x + a[5]*y + a[6]*z + a[7],
            a[8]*x + a[9]*y + a[10]*z + a[11]
        );
    }
}

globalThis.Vec2 = Vec2;
globalThis.Vec3 = Vec3;
globalThis.Vec4 = Vec4;
globalThis.Mat3 = Mat3;
globalThis.Mat4 = Mat4;
globalThis.__vitrail_vec2 = (x, y) => new Vec2(x, y);
globalThis.__vitrail_vec3 = (x, y, z) => new Vec3(x, y, z);

globalThis.WEMath = {
    deg2rad: Math.PI / 180.0,
    rad2deg: 180.0 / Math.PI,
    mix: (a, b, t) => a + (b - a) * t,
    clamp: (v, lo, hi) => Math.max(lo, Math.min(hi, v)),
    smoothStep: (e0, e1, x) => { const t = Math.max(0, Math.min(1, (x - e0) / (e1 - e0 || 1))); return t * t * (3 - 2 * t); },
    smoothstep: (e0, e1, x) => { const t = Math.max(0, Math.min(1, (x - e0) / (e1 - e0 || 1))); return t * t * (3 - 2 * t); },
    fract: (x) => x - Math.floor(x),
    sign: (x) => Math.sign(x),
    mod: (x, y) => ((x % y) + y) % y,
};

globalThis.WEVector = {
    angleVector2: (deg) => { const r = deg * (Math.PI / 180.0); return new Vec2(Math.cos(r), Math.sin(r)); },
    vectorAngle2: (v) => Math.atan2(v.y, v.x) * (180.0 / Math.PI),
};

globalThis.WEColor = {
    rgb2hsv: (c) => {
        const r = c.x, g = c.y, b = c.z;
        const max = Math.max(r, g, b), min = Math.min(r, g, b);
        const d = max - min;
        let h = 0;
        const s = max === 0 ? 0 : d / max;
        const v = max;
        if (d !== 0) {
            if (max === r) h = ((g - b) / d + (g < b ? 6 : 0)) / 6;
            else if (max === g) h = ((b - r) / d + 2) / 6;
            else h = ((r - g) / d + 4) / 6;
        }
        return new Vec3(h, s, v);
    },
    hsv2rgb: (c) => {
        const h = ((c.x % 1) + 1) % 1, s = c.y, v = c.z;
        const i = Math.floor(h * 6);
        const f = h * 6 - i;
        const p = v * (1 - s), q = v * (1 - f * s), t = v * (1 - (1 - f) * s);
        switch (i % 6) {
            case 0: return new Vec3(v, t, p);
            case 1: return new Vec3(q, v, p);
            case 2: return new Vec3(p, v, t);
            case 3: return new Vec3(p, q, v);
            case 4: return new Vec3(t, p, v);
            default: return new Vec3(v, p, q);
        }
    },
    normalizeColor: (c) => new Vec3(c.x / 255, c.y / 255, c.z / 255),
};

globalThis.console = {
    log: (...args) => __vitrail_log('log', args.map(String).join(' ')),
    info: (...args) => __vitrail_log('info', args.map(String).join(' ')),
    warn: (...args) => __vitrail_log('warn', args.map(String).join(' ')),
    error: (...args) => __vitrail_log('error', args.map(String).join(' ')),
    debug: (...args) => __vitrail_log('debug', args.map(String).join(' ')),
};

globalThis.shared = {};
globalThis.MediaPlaybackEvent = {
    PLAYBACK_STOPPED: 0,
    PLAYBACK_PLAYING: 1,
    PLAYBACK_PAUSED: 2,
};
globalThis.__vitrail_uses_audio = false;
globalThis.__vitrail_audio_buffers = [];
globalThis.__vitrail_layers = [];
globalThis.__vitrail_modules = {};
globalThis.__vitrail_current_script_props = {};
globalThis.__vitrail_bound_script_props = [];

function __vitrail_coerce_script_prop(kind, val) {
    if (kind === 'checkbox') return Boolean(val);
    if (kind === 'color') return val instanceof Vec3 ? val.copy() : new Vec3(val);
    if (kind === 'slider') {
        const n = Number(val);
        return Number.isFinite(n) ? n : 0;
    }
    if (kind === 'text') return val == null ? '' : String(val);
    return val;
}

globalThis.createScriptProperties = function() {
    const defaults = {};
    const kinds = {};
    const builder = {
        addSlider(o) { if (o && o.name) { defaults[o.name] = o.value ?? 0; kinds[o.name] = 'slider'; } return builder; },
        addCheckbox(o) { if (o && o.name) { defaults[o.name] = !!o.value; kinds[o.name] = 'checkbox'; } return builder; },
        addText(o) { if (o && o.name) { defaults[o.name] = o.value ?? ''; kinds[o.name] = 'text'; } return builder; },
        addColor(o) { if (o && o.name) { defaults[o.name] = new Vec3(o.value ?? '1 1 1'); kinds[o.name] = 'color'; } return builder; },
        addCombo(o) { if (o && o.name) { defaults[o.name] = o.value ?? 0; kinds[o.name] = 'combo'; } return builder; },
        addFile(o) { if (o && o.name) { defaults[o.name] = o.value ?? ''; kinds[o.name] = 'file'; } return builder; },
        finish() {
            const merged = Object.assign({}, defaults);
            const ov = globalThis.__vitrail_current_script_props || {};
            for (const k of Object.keys(ov)) {
                const v = ov[k];
                const kind = kinds[k] || null;
                if (v && typeof v === 'object' && typeof v.user === 'string') {
                    const userKey = v.user;
                    const raw = Object.prototype.hasOwnProperty.call(engine.userProperties, userKey)
                        ? engine.userProperties[userKey]
                        : ('value' in v ? v.value : defaults[k]);
                    merged[k] = __vitrail_coerce_script_prop(kind, raw);
                    globalThis.__vitrail_bound_script_props.push({ target: merged, prop: k, userKey, kind });
                } else {
                    const raw = (v && typeof v === 'object' && 'value' in v) ? v.value : v;
                    merged[k] = __vitrail_coerce_script_prop(kind, raw);
                }
            }
            return merged;
        }
    };
    return builder;
};

const __vitrail_timers = new Map();
let __vitrail_next_timer_id = 1;

function __vitrail_schedule_timer(fn, delayMs, repeat) {
    if (typeof fn !== 'function' || __vitrail_timers.size >= 32) return 0;
    const id = __vitrail_next_timer_id++;
    const intervalSec = Math.max(0.001, (Number(delayMs) || 0) / 1000.0);
    __vitrail_timers.set(id, { fn, remaining: (Number(delayMs) || 0) / 1000.0, interval: intervalSec, repeat });
    return id;
}

globalThis.__vitrail_tick_timers = function(dtSec) {
    const dt = Math.max(0, Number(dtSec) || 0);
    let fired = 0;
    for (const [id, t] of Array.from(__vitrail_timers.entries())) {
        if (!__vitrail_timers.has(id)) continue;
        t.remaining -= dt;
        if (t.remaining <= 0) {
            if (fired >= 16) break;
            fired++;
            if (t.repeat) {
                t.remaining = t.interval;
            } else {
                __vitrail_timers.delete(id);
            }
            try { t.fn(); } catch (_) {}
        }
    }
};

const __vitrail_storage_map = new Map();
let __vitrail_storage_chars = 0;
const __VITRAIL_STORAGE_MAX_CHARS = 65536;

globalThis.localStorage = {
    get length() { return __vitrail_storage_map.size; },
    key(idx) {
        const keys = Array.from(__vitrail_storage_map.keys());
        return idx >= 0 && idx < keys.length ? keys[idx] : null;
    },
    getItem(k) {
        const key = String(k);
        return __vitrail_storage_map.has(key) ? __vitrail_storage_map.get(key) : null;
    },
    setItem(k, v) {
        const key = String(k);
        const val = String(v);
        const prev = __vitrail_storage_map.has(key) ? __vitrail_storage_map.get(key).length + key.length : 0;
        const nextTotal = __vitrail_storage_chars - prev + key.length + val.length;
        if (nextTotal > __VITRAIL_STORAGE_MAX_CHARS) return;
        __vitrail_storage_chars = nextTotal;
        __vitrail_storage_map.set(key, val);
    },
    removeItem(k) {
        const key = String(k);
        if (__vitrail_storage_map.has(key)) {
            __vitrail_storage_chars -= key.length + __vitrail_storage_map.get(key).length;
            __vitrail_storage_map.delete(key);
        }
    },
    clear() {
        __vitrail_storage_map.clear();
        __vitrail_storage_chars = 0;
    },
};

globalThis.setTimeout = (fn, ms) => __vitrail_schedule_timer(fn, ms, false);
globalThis.clearTimeout = (id) => { __vitrail_timers.delete(id); };
globalThis.setInterval = (fn, ms) => __vitrail_schedule_timer(fn, ms, true);
globalThis.clearInterval = (id) => { __vitrail_timers.delete(id); };

globalThis.engine = {
    AUDIO_RESOLUTION_16: 16,
    AUDIO_RESOLUTION_32: 32,
    AUDIO_RESOLUTION_64: 64,
    userProperties: {},
    colorScheme: new Vec3(1, 1, 1),
    runtime: 0,
    frametime: 1 / 60,
    get timeOfDay() {
        const d = new Date();
        return (d.getHours() * 3600 + d.getMinutes() * 60 + d.getSeconds()) / 86400;
    },
    canvasSize: new Vec2(1920, 1080),
    isDesktopDevice: () => true,
    isPortrait: () => false,
    isLandscape: () => true,
    isWallpaper: () => true,
    isRunningInEditor: () => false,
    setTimeout: globalThis.setTimeout,
    clearTimeout: globalThis.clearTimeout,
    setInterval: globalThis.setInterval,
    clearInterval: globalThis.clearInterval,
    registerAudioBuffers(resolution) {
        const res = resolution === 64 ? 64 : (resolution === 32 ? 32 : 16);
        globalThis.__vitrail_uses_audio = true;
        const buf = {
            resolution: res,
            AUDIO_RESOLUTION_16: 16,
            AUDIO_RESOLUTION_32: 32,
            AUDIO_RESOLUTION_64: 64,
            left: new Float32Array(res),
            right: new Float32Array(res),
            average: new Float32Array(res),
        };
        globalThis.__vitrail_audio_buffers.push(buf);
        return buf;
    },
};

globalThis.input = {
    cursorWorldPosition: new Vec3(0, 0, 0),
    cursorScreenPosition: new Vec2(0, 0),
    cursorLeftDown: false,
};

function makeLayerProxy(raw) {
    const effects = (raw.effects || []).map((ef, idx) => ({
        index: idx,
        name: ef.name || '',
        visible: !!ef.visible,
    }));
    const animLayers = (raw.animLayers || []).map((al, idx) => ({
        index: idx,
        name: al.name || '',
        rate: Number(al.rate ?? 1),
        blend: Number(al.blend ?? 1),
        visible: !!al.visible,
        _playing: true,
        play() { this._playing = true; },
        pause() { this._playing = false; },
        stop() { this._playing = false; },
        isPlaying() { return this._playing; },
        getFrame() { return 0; },
        setFrame() {},
        getDuration() { return 1; },
    }));
    const layer = {
        _index: raw.index,
        id: raw.id,
        name: raw.name || '',
        visible: !!raw.visible,
        alpha: Number(raw.alpha ?? 1),
        origin: new Vec3(raw.origin[0], raw.origin[1], raw.origin[2]),
        scale: new Vec3(raw.scale[0], raw.scale[1], raw.scale[2]),
        angles: new Vec3(raw.angles[0], raw.angles[1], raw.angles[2]),
        size: new Vec2(raw.size[0], raw.size[1]),
        color: new Vec3(raw.color[0], raw.color[1], raw.color[2]),
        parallaxDepth: new Vec2(raw.parallaxDepth[0], raw.parallaxDepth[1]),
        text: '',
        _effects: effects,
        _animLayers: animLayers,
        _boneOverrides: {},
        getBoneTransform(idx) {
            const k = String(idx | 0);
            if (this._boneOverrides[k]) return new Mat4(this._boneOverrides[k]);
            return new Mat4();
        },
        setBoneTransform(idx, mat) {
            const k = String(idx | 0);
            if (mat && mat.m && mat.m.length >= 16) {
                this._boneOverrides[k] = Array.from(mat.m.slice(0, 16));
            } else if (Array.isArray(mat) && mat.length >= 16) {
                this._boneOverrides[k] = mat.slice(0, 16).map((x) => Number(x) || 0);
            }
        },
        getEffect(key) {
            if (typeof key === 'number') return this._effects[key] || null;
            return this._effects.find((e) => e.name === key) || null;
        },
        getEffectCount() { return this._effects.length; },
        getAnimationLayer(key) {
            if (typeof key === 'number') return this._animLayers[key] || null;
            return this._animLayers.find((a) => a.name === key) || null;
        },
        getAnimationLayerCount() { return this._animLayers.length; },
        getTextureAnimation() {
            return { play() {}, pause() {}, stop() {}, isPlaying: () => true, getFrame: () => 0, setFrame() {}, frameCount: 1 };
        },
        getParent() { return null; },
        setParent() {},
        play() {},
        pause() {},
        stop() {},
        isPlaying() { return true; },
    };
    return layer;
}

const cameraTransforms = {
    eye: new Vec3(0, 0, 1),
    center: new Vec3(0, 0, 0),
    up: new Vec3(0, 1, 0),
};

globalThis.thisScene = {
    camerashake: false,
    getLayer(key) {
        if (typeof key === 'number') {
            return globalThis.__vitrail_layers[key] || null;
        }
        return globalThis.__vitrail_layers.find((l) => l.name === key) || null;
    },
    getLayerCount() {
        return globalThis.__vitrail_layers.length;
    },
    getLayerIndex(key) {
        if (typeof key === 'string') {
            return globalThis.__vitrail_layers.findIndex((l) => l.name === key);
        }
        return globalThis.__vitrail_layers.indexOf(key);
    },
    enumerateLayers() {
        return globalThis.__vitrail_layers.slice();
    },
    sortLayer() {},
    createLayer(cfg) {
        const c = cfg && typeof cfg === 'object' ? cfg : {};
        const arr3 = (v, def) => (Array.isArray(v) ? v : (v && typeof v === 'object' ? [v.x ?? def[0], v.y ?? def[1], v.z ?? def[2]] : def));
        const arr2 = (v, def) => (Array.isArray(v) ? v : (v && typeof v === 'object' ? [v.x ?? def[0], v.y ?? def[1]] : def));
        const proxy = makeLayerProxy({
            index: -1,
            id: -1,
            name: typeof c.name === 'string' ? c.name : '__dynamic__',
            visible: c.visible === undefined ? true : !!c.visible,
            alpha: c.alpha === undefined ? 1 : (Number(c.alpha) || 0),
            origin: arr3(c.origin, [0,0,0]),
            scale: arr3(c.scale, [1,1,1]),
            angles: arr3(c.angles, [0,0,0]),
            size: arr2(c.size, [1,1]),
            color: arr3(c.color, [1,1,1]),
            parallaxDepth: arr2(c.parallaxDepth, [1,1]),
            effects: [],
            animLayers: [],
            text: typeof c.text === 'string' ? c.text : undefined,
        });
        globalThis.__vitrail_layers.push(proxy);
        return proxy;
    },
    destroyLayer(layer) {
        if (!layer) return;
        const idx = globalThis.__vitrail_layers.indexOf(layer);
        if (idx >= 0 && layer._index === -1) {
            globalThis.__vitrail_layers.splice(idx, 1);
        }
    },
    getCameraTransforms() {
        return {
            eye: cameraTransforms.eye.copy(),
            center: cameraTransforms.center.copy(),
            up: cameraTransforms.up.copy(),
        };
    },
    setCameraTransforms(t) {
        if (!t) return;
        if (t.eye) cameraTransforms.eye = new Vec3(t.eye);
        if (t.center) cameraTransforms.center = new Vec3(t.center);
        if (t.up) cameraTransforms.up = new Vec3(t.up);
    },
    getInitialLayerConfig(layer) {
        if (!layer) return {};
        return {
            origin: layer.origin.copy(),
            scale: layer.scale.copy(),
            angles: layer.angles.copy(),
            visible: layer.visible,
            alpha: layer.alpha,
        };
    },
};

globalThis.thisLayer = null;
globalThis.thisObject = null;

globalThis.__vitrail_setup_layers = function(jsonStr) {
    const arr = JSON.parse(jsonStr);
    globalThis.__vitrail_layers = arr.map(makeLayerProxy);
};

globalThis.__vitrail_set_user_props = function(jsonStr) {
    engine.userProperties = JSON.parse(jsonStr);
    for (const b of globalThis.__vitrail_bound_script_props) {
        if (Object.prototype.hasOwnProperty.call(engine.userProperties, b.userKey)) {
            b.target[b.prop] = __vitrail_coerce_script_prop(b.kind, engine.userProperties[b.userKey]);
        }
    }
};

globalThis.__vitrail_prepare_compile = function(layerIdx, propsJson) {
    globalThis.thisLayer = globalThis.__vitrail_layers[layerIdx] || null;
    globalThis.thisObject = globalThis.thisLayer;
    globalThis.__vitrail_current_script_props = JSON.parse(propsJson || '{}');
};

globalThis.__vitrail_register_module = function(id, ns) {
    globalThis.__vitrail_modules[id] = ns;
};

globalThis.__vitrail_update_frame = function(runtime, dt, cwX, cwY, csX, csY) {
    engine.runtime = runtime;
    engine.frametime = dt;
    input.cursorWorldPosition.x = cwX;
    input.cursorWorldPosition.y = cwY;
    input.cursorScreenPosition.x = csX;
    input.cursorScreenPosition.y = csY;
};

globalThis.__vitrail_push_audio = function(l16, r16, l32, r32, l64, r64) {
    for (const buf of globalThis.__vitrail_audio_buffers) {
        const srcL = buf.resolution === 64 ? l64 : (buf.resolution === 32 ? l32 : l16);
        const srcR = buf.resolution === 64 ? r64 : (buf.resolution === 32 ? r32 : r16);
        for (let i = 0; i < buf.resolution; i++) {
            const lv = srcL[i] || 0;
            const rv = srcR[i] || 0;
            buf.left[i] = lv;
            buf.right[i] = rv;
            buf.average[i] = 0.5 * (lv + rv);
        }
    }
};

globalThis.__vitrail_call_init = function(id, layerIdx, val) {
    const mod = globalThis.__vitrail_modules[id];
    if (!mod || typeof mod.init !== 'function') return undefined;
    globalThis.thisLayer = globalThis.__vitrail_layers[layerIdx] || null;
    globalThis.thisObject = globalThis.thisLayer;
    return mod.init(val);
};

globalThis.__vitrail_call_update = function(id, layerIdx, val) {
    const mod = globalThis.__vitrail_modules[id];
    if (!mod || typeof mod.update !== 'function') return undefined;
    globalThis.thisLayer = globalThis.__vitrail_layers[layerIdx] || null;
    globalThis.thisObject = globalThis.thisLayer;
    return mod.update(val);
};

globalThis.__vitrail_call_apply_user_props = function(id, layerIdx) {
    const mod = globalThis.__vitrail_modules[id];
    if (!mod || typeof mod.applyUserProperties !== 'function') return;
    globalThis.thisLayer = globalThis.__vitrail_layers[layerIdx] || null;
    globalThis.thisObject = globalThis.thisLayer;
    mod.applyUserProperties(engine.userProperties);
};

globalThis.__vitrail_call_cursor_click = function(id, layerIdx, x, y) {
    const mod = globalThis.__vitrail_modules[id];
    if (!mod || typeof mod.cursorClick !== 'function') return;
    globalThis.thisLayer = globalThis.__vitrail_layers[layerIdx] || null;
    globalThis.thisObject = globalThis.thisLayer;
    mod.cursorClick({ worldPosition: new Vec3(x, y, 0) });
};

globalThis.__vitrail_set_color_scheme = function(r, g, b) {
    engine.colorScheme = new Vec3(r, g, b);
};

globalThis.__vitrail_call_media_playback = function(id, layerIdx, state) {
    const mod = globalThis.__vitrail_modules[id];
    if (!mod || typeof mod.mediaPlaybackChanged !== 'function') return;
    globalThis.thisLayer = globalThis.__vitrail_layers[layerIdx] || null;
    globalThis.thisObject = globalThis.thisLayer;
    mod.mediaPlaybackChanged({ state: state });
};

globalThis.__vitrail_call_media_status = function(id, layerIdx, enabled) {
    const mod = globalThis.__vitrail_modules[id];
    if (!mod || typeof mod.mediaStatusChanged !== 'function') return;
    globalThis.thisLayer = globalThis.__vitrail_layers[layerIdx] || null;
    globalThis.thisObject = globalThis.thisLayer;
    mod.mediaStatusChanged({ enabled: !!enabled });
};

globalThis.__vitrail_call_media_properties = function(id, layerIdx, jsonStr) {
    const mod = globalThis.__vitrail_modules[id];
    if (!mod || typeof mod.mediaPropertiesChanged !== 'function') return;
    globalThis.thisLayer = globalThis.__vitrail_layers[layerIdx] || null;
    globalThis.thisObject = globalThis.thisLayer;
    mod.mediaPropertiesChanged(JSON.parse(jsonStr || '{}'));
};

globalThis.__vitrail_apply_target = function(layerIdx, prop, val) {
    const layer = globalThis.__vitrail_layers[layerIdx];
    if (!layer) return;
    layer[prop] = val;
};

globalThis.__vitrail_apply_effect_visible = function(layerIdx, effectIdx, vis) {
    const layer = globalThis.__vitrail_layers[layerIdx];
    if (!layer || !layer._effects[effectIdx]) return;
    layer._effects[effectIdx].visible = !!vis;
};

globalThis.__vitrail_dump_layers = function() {
    const finiteOr = (v, fb) => {
        const n = Number(v);
        return Number.isFinite(n) ? n : fb;
    };
    const out = globalThis.__vitrail_layers.map((l) => ({
        index: typeof l._index === 'number' ? l._index : -1,
        name: typeof l.name === 'string' ? l.name : '',
        visible: typeof l.visible === 'number' ? l.visible > 0 : !!l.visible,
        alpha: finiteOr(l.alpha, 1.0),
        origin: [finiteOr(l.origin.x, 0), finiteOr(l.origin.y, 0), finiteOr(l.origin.z, 0)],
        scale: [finiteOr(l.scale.x, 1), finiteOr(l.scale.y, 1), finiteOr(l.scale.z, 1)],
        angles: [finiteOr(l.angles.x, 0), finiteOr(l.angles.y, 0), finiteOr(l.angles.z, 0)],
        color: [finiteOr(l.color.x, 1), finiteOr(l.color.y, 1), finiteOr(l.color.z, 1)],
        size: [finiteOr(l.size && l.size.x, 1), finiteOr(l.size && l.size.y, 1)],
        text: typeof l.text === 'string' ? l.text : null,
        effects: l._effects.map((e) => (typeof e.visible === 'number' ? e.visible > 0 : !!e.visible)),
        boneOverrides: l._boneOverrides || {},
    }));
    return JSON.stringify(out);
};
"#;

#[cfg(test)]
mod tests {
    use super::*;

    fn sample_layers() -> Vec<ScriptLayerInit> {
        vec![
            ScriptLayerInit {
                index: 0,
                id: 10,
                name: "SFW".to_string(),
                visible: true,
                alpha: 1.0,
                origin: [960.0, 540.0, 0.0],
                scale: [1.0, 1.0, 1.0],
                angles: [0.0; 3],
                size: [1920.0, 1080.0],
                color: [1.0; 3],
                parallax_depth: [1.0, 1.0],
                effect_names: vec![("blur".to_string(), true)],
                anim_layer_names: vec![],
            },
            ScriptLayerInit {
                index: 1,
                id: 11,
                name: "NSFW".to_string(),
                visible: true,
                alpha: 1.0,
                origin: [960.0, 540.0, 0.0],
                scale: [1.0, 1.0, 1.0],
                angles: [0.0; 3],
                size: [1920.0, 1080.0],
                color: [1.0; 3],
                parallax_depth: [1.0, 1.0],
                effect_names: vec![],
                anim_layer_names: vec![],
            },
        ]
    }

    #[test]
    fn enforces_layer_identity_negative_bool_and_cross_layer_origin() {
        // Mirrors Workshop `3538168598` script quirks:
        // 1. `thisLayer === thisScene.getLayer(0)` strict identity
        // 2. returning `-1` for boolean `visible` coerces to `false`
        // 3. mutating `other.origin = v` updates another layer's origin
        let script = r#"
            export function update(value) {
                console.log("frame tick", engine.runtime);
                if (thisLayer === thisScene.getLayer(0)) {
                    const other = thisScene.getLayer("NSFW");
                    const v = thisLayer.origin.copy();
                    v.y = 777;
                    other.origin = v;
                    return -1;
                }
                return true;
            }
        "#;
        let specs = vec![ScriptBindingSpec {
            layer_index: 0,
            target: ScriptTarget::LayerVisible,
            source: script.to_string(),
            script_properties: BTreeMap::new(),
            initial_value: ScriptVal::Bool(true),
        }];
        let mut eng =
            SceneScriptEngine::new([1920.0, 1080.0], &sample_layers(), &specs, &BTreeMap::new())
                .expect("init engine");

        let out = eng.step(
            1.0,
            0.016,
            [100.0, 200.0],
            [0.5, 0.5],
            &AudioSpectrumFrame::default(),
        );
        assert!(!out.layers[0].visible, "-1 must coerce to false");
        assert!((out.layers[1].origin[1] - 777.0).abs() < 1e-3);
    }

    #[test]
    fn supports_register_audio_buffers_and_script_properties() {
        let script = r#"
            export var scriptProperties = createScriptProperties()
                .addSlider({ name: 'gain', value: 2.0 })
                .finish();
            const audio = engine.registerAudioBuffers(16);
            export function update(value) {
                return audio.average[0] * scriptProperties.gain;
            }
        "#;
        let mut sprops = BTreeMap::new();
        sprops.insert("gain".to_string(), serde_json::json!(3.0));
        let specs = vec![ScriptBindingSpec {
            layer_index: 0,
            target: ScriptTarget::LayerAlpha,
            source: script.to_string(),
            script_properties: sprops,
            initial_value: ScriptVal::Float(0.0),
        }];
        let mut eng =
            SceneScriptEngine::new([1920.0, 1080.0], &sample_layers(), &specs, &BTreeMap::new())
                .expect("init engine");
        assert!(eng.uses_audio());

        let mut audio = AudioSpectrumFrame::default();
        audio.left16[0] = 0.2;
        audio.right16[0] = 0.4; // avg = 0.3 -> * 3.0 = 0.9
        let out = eng.step(0.5, 0.016, [0.0; 2], [0.5; 2], &audio);
        assert!((out.layers[0].alpha - 0.9).abs() < 1e-3);
    }

    #[test]
    fn resolves_and_updates_user_bound_script_properties() {
        let script = r#"
            export var scriptProperties = createScriptProperties()
                .addSlider({ name: 'maxDistance', value: 100 })
                .addCheckbox({ name: 'enabled', value: false })
                .finish();
            export function update(value) {
                return scriptProperties.enabled ? scriptProperties.maxDistance / 100.0 : 0.0;
            }
        "#;
        let mut sprops = BTreeMap::new();
        sprops.insert(
            "maxDistance".to_string(),
            serde_json::json!({ "user": "eyesmaxdistance", "value": 100 }),
        );
        sprops.insert(
            "enabled".to_string(),
            serde_json::json!({ "user": "reseteyesposition", "value": 0 }),
        );
        let specs = vec![ScriptBindingSpec {
            layer_index: 0,
            target: ScriptTarget::LayerAlpha,
            source: script.to_string(),
            script_properties: sprops,
            initial_value: ScriptVal::Float(0.0),
        }];
        let mut user_props = BTreeMap::new();
        user_props.insert(
            "eyesmaxdistance".to_string(),
            ScenePropertyValue::Float(20.0),
        );
        user_props.insert(
            "reseteyesposition".to_string(),
            ScenePropertyValue::Bool(true),
        );

        let mut eng =
            SceneScriptEngine::new([1920.0, 1080.0], &sample_layers(), &specs, &user_props)
                .expect("init engine");
        let out = eng.step(
            0.1,
            0.016,
            [0.0; 2],
            [0.5; 2],
            &AudioSpectrumFrame::default(),
        );
        assert!((out.layers[0].alpha - 0.2).abs() < 1e-3);

        // Updating userProperties at runtime should also refresh bound scriptProperties
        user_props.insert(
            "eyesmaxdistance".to_string(),
            ScenePropertyValue::Float(50.0),
        );
        eng.update_user_properties(&user_props);
        let out2 = eng.step(
            0.2,
            0.016,
            [0.0; 2],
            [0.5; 2],
            &AudioSpectrumFrame::default(),
        );
        assert!((out2.layers[0].alpha - 0.5).abs() < 1e-3);
    }

    #[test]
    fn interrupts_infinite_loop_within_deadline() {
        let script = r#"
            export function update(value) {
                while (true) {}
            }
        "#;
        let specs = vec![ScriptBindingSpec {
            layer_index: 0,
            target: ScriptTarget::LayerAlpha,
            source: script.to_string(),
            script_properties: BTreeMap::new(),
            initial_value: ScriptVal::Float(1.0),
        }];
        let mut eng =
            SceneScriptEngine::new([1920.0, 1080.0], &sample_layers(), &specs, &BTreeMap::new())
                .expect("init engine");

        let start = Instant::now();
        let _ = eng.step(
            0.1,
            0.016,
            [0.0; 2],
            [0.5; 2],
            &AudioSpectrumFrame::default(),
        );
        let elapsed = start.elapsed();
        assert!(
            elapsed.as_millis() < 250,
            "infinite loop should be interrupted quickly, took {elapsed:?}"
        );
        // Second call should be instant because the failing binding was disabled
        let start2 = Instant::now();
        let _ = eng.step(
            0.2,
            0.016,
            [0.0; 2],
            [0.5; 2],
            &AudioSpectrumFrame::default(),
        );
        assert!(start2.elapsed().as_millis() < 20);
    }

    #[test]
    fn dispatches_initial_media_stopped_and_coerces_scalar_scale() {
        let vis_script = r#"
            export function mediaPlaybackChanged(event) {
                thisLayer.visible = event.state !== MediaPlaybackEvent.PLAYBACK_STOPPED;
            }
        "#;
        let scale_script = r#"
            export function update(value) {
                return value.x * 1.25;
            }
        "#;
        let specs = vec![
            ScriptBindingSpec {
                layer_index: 0,
                target: ScriptTarget::LayerVisible,
                source: vis_script.to_string(),
                script_properties: BTreeMap::new(),
                initial_value: ScriptVal::Bool(true),
            },
            ScriptBindingSpec {
                layer_index: 1,
                target: ScriptTarget::LayerScale,
                source: scale_script.to_string(),
                script_properties: BTreeMap::new(),
                initial_value: ScriptVal::Vec3([1.0, 1.0, 1.0]),
            },
        ];
        let mut eng =
            SceneScriptEngine::new([1920.0, 1080.0], &sample_layers(), &specs, &BTreeMap::new())
                .expect("init engine");
        let out = eng.step(
            0.016,
            0.016,
            [0.0; 2],
            [0.5; 2],
            &AudioSpectrumFrame::default(),
        );
        assert!(
            !out.layers[0].visible,
            "mediaPlaybackChanged(PLAYBACK_STOPPED) should hide media-only layers at startup"
        );
        assert!(
            (out.layers[1].scale[0] - 1.25).abs() < 1e-4
                && (out.layers[1].scale[1] - 1.25).abs() < 1e-4
                && (out.layers[1].scale[2] - 1.25).abs() < 1e-4,
            "scalar scale return should broadcast uniformly to Vec3, got {:?}",
            out.layers[1].scale
        );
    }

    #[test]
    fn preserves_zero_color_and_scale_channels_during_dump() {
        let mut layers = sample_layers();
        layers[0].color = [0.0, 0.0, 0.0];
        layers[1].color = [1.0, 0.0, 0.0];
        layers[1].scale = [0.0, 1.0, 1.0];
        let specs = vec![ScriptBindingSpec {
            layer_index: 0,
            target: ScriptTarget::LayerAlpha,
            source: "export function update(v) { return v; }".to_string(),
            script_properties: BTreeMap::new(),
            initial_value: ScriptVal::Float(0.35),
        }];
        let mut eng = SceneScriptEngine::new([1920.0, 1080.0], &layers, &specs, &BTreeMap::new())
            .expect("init engine");
        let out = eng.step(
            0.016,
            0.016,
            [0.0; 2],
            [0.5; 2],
            &AudioSpectrumFrame::default(),
        );
        assert_eq!(out.layers[0].color, [0.0, 0.0, 0.0]);
        assert_eq!(out.layers[1].color, [1.0, 0.0, 0.0]);
        assert_eq!(out.layers[1].scale, [0.0, 1.0, 1.0]);
    }

    #[test]
    fn supports_timers_local_storage_mat_create_layer_color_scheme_and_clicks() {
        let specs = vec![
            ScriptBindingSpec {
                layer_index: 0,
                target: ScriptTarget::LayerAlpha,
                source: r#"
                    let ticks = 0;
                    export function init(v) {
                        localStorage.setItem('k', '42');
                        const m = new Mat4().translate(10, 20, 0).scale(2, 2, 1);
                        const p = m.transformVec3(new Vec3(1, 2, 0));
                        const dyn = thisScene.createLayer({ name: 'dyn_btn', origin: [p.x, p.y, 0] });
                        if (thisScene.getLayer('dyn_btn') && localStorage.getItem('k') === '42') {
                            setTimeout(() => { ticks += 1; }, 10);
                        }
                        return v;
                    }
                    export function cursorClick(ev) {
                        if (ev.worldPosition.x > 100) {
                            thisLayer.alpha = 0.25;
                        }
                    }
                    export function mediaPropertiesChanged(ev) {
                        if (ev.title === 'Song') {
                            thisLayer.alpha = 0.75;
                        }
                    }
                    export function update(v) {
                        return ticks > 0 ? 0.5 : engine.colorScheme.x * 0.1;
                    }
                "#
                .to_string(),
                script_properties: BTreeMap::new(),
                initial_value: ScriptVal::Float(1.0),
            },
        ];
        let mut eng =
            SceneScriptEngine::new([1920.0, 1080.0], &sample_layers(), &specs, &BTreeMap::new())
                .expect("init engine");
        eng.set_color_scheme([0.8, 0.2, 0.4]);

        // Frame 1: init runs, colorScheme.x * 0.1 = 0.08, timer fires after 16ms dt
        let out1 = eng.step(
            0.016,
            0.016,
            [0.0; 2],
            [0.5; 2],
            &AudioSpectrumFrame::default(),
        );
        assert!((out1.layers[0].alpha - 0.08).abs() < 1e-4);

        // Frame 2: timer has fired (ticks > 0), update returns 0.5
        let out2 = eng.step(
            0.032,
            0.016,
            [0.0; 2],
            [0.5; 2],
            &AudioSpectrumFrame::default(),
        );
        assert!((out2.layers[0].alpha - 0.5).abs() < 1e-4);

        eng.notify_cursor_click([200.0, 200.0]);
        let out3 = eng.step(
            0.048,
            0.016,
            [0.0; 2],
            [0.5; 2],
            &AudioSpectrumFrame::default(),
        );
        assert!(
            (out3.layers[0].alpha - 0.5).abs() < 1e-4 || (out3.layers[0].alpha - 0.25).abs() < 1e-4
        );

        eng.notify_media_properties("Song", "Artist", "Album");
    }

    #[test]
    fn create_layer_and_bone_override_roundtrip_to_frame_output() {
        let mut eng = SceneScriptEngine::new(
            [1920.0, 1080.0],
            &sample_layers(),
            &[ScriptBindingSpec {
                layer_index: 0,
                target: ScriptTarget::LayerVisible,
                source: r#"
                    export function init(value) {
                        const dyn = thisScene.createLayer({
                            name: 'badge',
                            origin: [120, 240, 0],
                            size: [64, 64],
                            color: [0.2, 0.8, 1.0],
                        });
                        dyn.alpha = 0.75;
                        const m = new Mat4();
                        m.m[12] = 42;
                        thisLayer.setBoneTransform(0, m);
                        return value;
                    }
                "#
                .into(),
                script_properties: BTreeMap::new(),
                initial_value: ScriptVal::Bool(true),
            }],
            &BTreeMap::new(),
        )
        .expect("init engine");

        let out = eng.step(
            0.016,
            0.016,
            [0.0; 2],
            [0.5; 2],
            &AudioSpectrumFrame::default(),
        );
        assert_eq!(out.created_layers.len(), 1);
        assert_eq!(out.created_layers[0].name, "badge");
        assert!((out.created_layers[0].alpha - 0.75).abs() < 1e-4);
        let ov = out.layers[0]
            .bone_overrides
            .get(&0)
            .expect("bone 0 override");
        assert!((ov[12] - 42.0).abs() < 1e-4);
    }
}
