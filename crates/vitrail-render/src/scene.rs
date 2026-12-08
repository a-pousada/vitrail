use crate::audio_fft::{AudioSpectrumFrame, DemandAudioMonitor};
use crate::gpu::SharedGpuTexture;
use crate::particles::{
    PARTICLE_WGSL, ParticleRuntimeOverrides, ParticleSystemInstance, ParticleUniforms,
    ParticleVertex, generate_soft_radial_glow_rgba,
};
use crate::scene_audio::{SceneAudioLease, SceneSoundTrackSpec, SoundPlaybackMode};
use crate::scenescript::{
    ParticleOverrideField, SceneScriptEngine, ScriptBindingSpec, ScriptLayerInit, ScriptTarget,
    ScriptVal,
};
use crate::text::{
    RasterizedText, TextDropShadow, TextHAlign, TextLayerStyle, TextRasterizer, TextVAlign,
};
use crate::{GpuContext, SharedVideoPool, VideoWallpaper, WallpaperInstance};
use anyhow::{Context, Result};
use bytemuck::{Pod, Zeroable};
use serde_json::Value;
use std::collections::{BTreeMap, HashMap};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, SystemTime, UNIX_EPOCH};
use tracing::{debug, info, warn};
use vitrail_format::mdl::{MdlAnimPlayback, MdlMesh};
use vitrail_format::particle::ParticleDocument;
use vitrail_format::properties::{default_property_map, parse_project_properties_str};
use vitrail_format::scene::{
    AnimationLayerDef, EffectDocument, MaterialDocument, ModelDocument, ParticleInstanceOverride,
    SceneDocument, SceneTimelineAnimation, SceneValue, extract_shader_constant_script,
    parse_json_lenient, parse_vec2, parse_vec3, resolve_shader_constant,
    resolve_shader_constant_animated,
};
use vitrail_format::tex::{TexFlags, TexFormat, TexImage, TexPayload, decode_bc_to_rgba8};
use vitrail_format::vfs::SceneVfs;
use vitrail_proto::{ScenePropertyValue, VideoFitMode, WallpaperSpec};
use vitrail_shader::{
    CompiledShaderProgram, ShaderReflection, UniformField, UniformGlslType, compile_we_shader_pair,
};

pub const SCENE_BLIT_WGSL: &str = include_str!("shaders/scene_blit.wgsl");
pub const MESH3D_WGSL: &str = include_str!("shaders/mesh3d.wgsl");

const MAX_SCENE_FBO_DIM: u32 = 3840;
const MAX_EFFECT_FBO_DIM: u32 = 3840;
/// Cap uncompressed RGBA8 texture uploads (e.g. 8000x7800 spritesheets = 238 MiB each)
/// at 4096px while preserving original logical `tex_width`/`tex_height` for normalized UVs.
const MAX_UPLOAD_RGBA8_DIM: u32 = 4096;
/// Submit and drain `wgpu` texture staging buffers after uploading this many bytes so
/// large 4K scenes do not pile up gigabytes of transient staging memory at once.
const TEXTURE_UPLOAD_FLUSH_BYTES: usize = 64 * 1024 * 1024;
const QUAD_UBO_STRIDE: u64 = 256;
const MAX_QUAD_DRAWS: usize = 2048;
const MAX_PARTICLE_DRAWS: usize = 256;
const INITIAL_PARTICLE_VB_VERTS: usize = 16_384;
const SOLID_WHITE_TEX_KEY: &str = "__vitrail_solid_white__";
const PARTICLE_GLOW_TEX_KEY: &str = "__vitrail_particle_glow__";

#[repr(C)]
#[derive(Debug, Clone, Copy, Pod, Zeroable)]
struct SceneVertex {
    position: [f32; 3],
    tex_coord: [f32; 2],
}

impl SceneVertex {
    const LAYOUT: wgpu::VertexBufferLayout<'static> = wgpu::VertexBufferLayout {
        array_stride: std::mem::size_of::<Self>() as wgpu::BufferAddress,
        step_mode: wgpu::VertexStepMode::Vertex,
        attributes: &[
            wgpu::VertexAttribute {
                offset: 0,
                shader_location: 0,
                format: wgpu::VertexFormat::Float32x3,
            },
            wgpu::VertexAttribute {
                offset: 12,
                shader_location: 1,
                format: wgpu::VertexFormat::Float32x2,
            },
        ],
    };
}

#[repr(C)]
#[derive(Debug, Clone, Copy, Pod, Zeroable)]
struct Mesh3DVertex {
    position: [f32; 3],
    normal: [f32; 3],
    tex_coord: [f32; 2],
}

impl Mesh3DVertex {
    fn desc() -> wgpu::VertexBufferLayout<'static> {
        wgpu::VertexBufferLayout {
            array_stride: std::mem::size_of::<Self>() as wgpu::BufferAddress,
            step_mode: wgpu::VertexStepMode::Vertex,
            attributes: &[
                wgpu::VertexAttribute {
                    offset: 0,
                    shader_location: 0,
                    format: wgpu::VertexFormat::Float32x3,
                },
                wgpu::VertexAttribute {
                    offset: 12,
                    shader_location: 1,
                    format: wgpu::VertexFormat::Float32x3,
                },
                wgpu::VertexAttribute {
                    offset: 24,
                    shader_location: 2,
                    format: wgpu::VertexFormat::Float32x2,
                },
            ],
        }
    }
}

#[repr(C)]
#[derive(Debug, Clone, Copy, Pod, Zeroable)]
struct Mesh3DUniforms {
    mvp: [[f32; 4]; 4],
    model: [[f32; 4]; 4],
    color_alpha: [f32; 4],
}

#[repr(C)]
#[derive(Debug, Clone, Copy, Pod, Zeroable)]
struct QuadUniforms {
    mvp: [[f32; 4]; 4],
    uv_rect: [f32; 4],
    color_alpha: [f32; 4],
    /// 0 = RGBA, 1 = RG88 (Luminance+Alpha -> rrrg), 2 = R8 (Alpha -> 1,1,1,r)
    tex_format: u32,
    _pad: [u32; 3],
}

#[repr(C)]
#[derive(Debug, Clone, Copy, Pod, Zeroable)]
struct PresentUniforms {
    surface_size: [f32; 2],
    scene_size: [f32; 2],
    fit_mode: u32,
    target_is_srgb: u32,
    align_x: f32,
    align_y: f32,
    bloom_strength: f32,
    _pad0: u32,
    _pad1: u32,
    _pad2: u32,
    span_rect: [f32; 4],
}

#[repr(C)]
#[derive(Debug, Clone, Copy, Pod, Zeroable)]
struct BloomUniforms {
    texel_size: [f32; 2],
    direction: [f32; 2],
    threshold: f32,
    _pad0: f32,
    _pad1: f32,
    _pad2: f32,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
enum BlendKind {
    Translucent,
    Additive,
    Screen,
    Lighten,
    Multiply,
    Opaque,
}

impl BlendKind {
    fn from_we(blending: Option<&str>, color_blend_mode: i32) -> Self {
        // Wallpaper Engine `colorBlendMode` overrides the base material `"translucent"` mode
        // (from `common_blending.h`: 6/10 = Lighten/Max, 7/8 = Screen/Dodge, 9/31/32 = Add, 2 = Multiply).
        match color_blend_mode {
            9 | 31 | 32 => return Self::Additive,
            6 | 10 => return Self::Lighten,
            7 | 8 => return Self::Screen,
            1 | 2 | 3 | 5 => return Self::Multiply,
            _ => {}
        }
        Self::from_we_str(blending)
    }

    fn from_we_str(raw: Option<&str>) -> Self {
        match raw.map(str::trim).map(str::to_ascii_lowercase).as_deref() {
            Some("additive") | Some("add") => Self::Additive,
            Some("screen") => Self::Screen,
            Some("lighten") => Self::Lighten,
            Some("multiply") => Self::Multiply,
            Some("opaque") | Some("none") => Self::Opaque,
            _ => Self::Translucent,
        }
    }

    /// Hardware blend state expecting **premultiplied** RGB (`vec4(rgb * a, a)`) for all
    /// non-Opaque modes so `Screen` (`P + dst*(1-P)`), `Lighten` (`max(P, dst)`), `Multiply`
    /// (`P*dst + dst*(1-a)`), `Additive` (`P + dst`), and `Translucent` (`P + dst*(1-a)`)
    /// are exact across every alpha value without dark fringes on soft/low-alpha pixels.
    fn to_wgpu(self) -> Option<wgpu::BlendState> {
        match self {
            Self::Opaque => None,
            Self::Translucent => Some(wgpu::BlendState::PREMULTIPLIED_ALPHA_BLENDING),
            Self::Additive => Some(wgpu::BlendState {
                color: wgpu::BlendComponent {
                    src_factor: wgpu::BlendFactor::One,
                    dst_factor: wgpu::BlendFactor::One,
                    operation: wgpu::BlendOperation::Add,
                },
                alpha: wgpu::BlendComponent {
                    src_factor: wgpu::BlendFactor::Zero,
                    dst_factor: wgpu::BlendFactor::One,
                    operation: wgpu::BlendOperation::Add,
                },
            }),
            Self::Screen => Some(wgpu::BlendState {
                color: wgpu::BlendComponent {
                    src_factor: wgpu::BlendFactor::One,
                    dst_factor: wgpu::BlendFactor::OneMinusSrc,
                    operation: wgpu::BlendOperation::Add,
                },
                alpha: wgpu::BlendComponent {
                    src_factor: wgpu::BlendFactor::Zero,
                    dst_factor: wgpu::BlendFactor::One,
                    operation: wgpu::BlendOperation::Add,
                },
            }),
            Self::Lighten => Some(wgpu::BlendState {
                color: wgpu::BlendComponent {
                    src_factor: wgpu::BlendFactor::One,
                    dst_factor: wgpu::BlendFactor::One,
                    operation: wgpu::BlendOperation::Max,
                },
                alpha: wgpu::BlendComponent {
                    src_factor: wgpu::BlendFactor::Zero,
                    dst_factor: wgpu::BlendFactor::One,
                    operation: wgpu::BlendOperation::Add,
                },
            }),
            Self::Multiply => Some(wgpu::BlendState {
                color: wgpu::BlendComponent {
                    src_factor: wgpu::BlendFactor::Dst,
                    dst_factor: wgpu::BlendFactor::OneMinusSrcAlpha,
                    operation: wgpu::BlendOperation::Add,
                },
                alpha: wgpu::BlendComponent {
                    src_factor: wgpu::BlendFactor::Zero,
                    dst_factor: wgpu::BlendFactor::One,
                    operation: wgpu::BlendOperation::Add,
                },
            }),
        }
    }
}

struct PreparedEffectPass {
    effect_idx: usize,
    pass_idx: usize,
    shader_name: String,
    program: CompiledShaderProgram,
    constants: BTreeMap<String, Value>,
    aux_textures: Vec<Option<String>>,
    target: Option<String>,
    bind: Vec<(usize, String)>,
    visible_prop: vitrail_format::SceneValue<bool>,
    blend: BlendKind,
}

struct PreparedPuppet {
    mesh: MdlMesh,
    anim_layers: Vec<AnimationLayerDef>,
}

struct PreparedTextLayer {
    obj_idx: usize,
    layer_idx: usize,
    tex_key: String,
    text_prop: SceneValue<String>,
    style: TextLayerStyle,
    auto_size: bool,
    last_text: String,
    current_rgba: RasterizedText,
    dirty: bool,
}

struct PreparedLayer {
    obj_idx: usize,
    name: String,
    base_tex_path: String,
    is_fullscreen_post: bool,
    is_compose_copy_bg: bool,
    compose_source_rt: Option<String>,
    target_compose_rt: Option<String>,
    /// `_rt_imageLayerComposite_<id>_*` targets that must capture this layer's rendered output.
    capture_composite_rts: Vec<String>,
    origin: [f32; 3],
    size: [f32; 2],
    scale: [f32; 3],
    angles_z_rad: f32,
    parallax_depth: [f32; 2],
    alpha_prop: vitrail_format::SceneValue<f32>,
    color_prop: vitrail_format::SceneValue<String>,
    visible_prop: vitrail_format::SceneValue<bool>,
    blend: BlendKind,
    effects: Vec<PreparedEffectPass>,
    sprite_frames: Vec<vitrail_format::TexSpriteFrame>,
    sprite_time: f32,
    sprite_idx: usize,
    cull_mode: Option<wgpu::Face>,
    puppet: Option<PreparedPuppet>,
}

struct PreparedParticleLayer {
    obj_idx: usize,
    name: String,
    origin: [f32; 3],
    child_offset: [f32; 3],
    scale: [f32; 3],
    parallax_depth: [f32; 2],
    alpha_prop: vitrail_format::SceneValue<f32>,
    color_prop: vitrail_format::SceneValue<String>,
    visible_prop: vitrail_format::SceneValue<bool>,
    instance_override: Option<ParticleInstanceOverride>,
    tex_path: String,
    target_compose_rt: Option<String>,
    sprite_frames: Vec<vitrail_format::TexSpriteFrame>,
    atlas_size: [u32; 2],
    blend: BlendKind,
    system: ParticleSystemInstance,
}

#[derive(Debug, Clone, Copy)]
enum DrawItem {
    ImageLayer(usize),
    ParticleLayer(usize),
}

struct ObjectHierarchyNode {
    parent_idx: Option<usize>,
    attachment: Option<String>,
    origin: [f32; 3],
    scale: [f32; 3],
    angles: [f32; 3],
    parallax_depth: [f32; 2],
    origin_prop: vitrail_format::SceneValue<String>,
    scale_prop: vitrail_format::SceneValue<String>,
    angles_prop: vitrail_format::SceneValue<String>,
    visible_prop: vitrail_format::SceneValue<bool>,
    alpha_prop: vitrail_format::SceneValue<f32>,
}

struct GpuPuppetBuffers {
    vb: wgpu::Buffer,
    mesh3d_vb: wgpu::Buffer,
    ib: wgpu::Buffer,
    index_count: u32,
}

struct GpuTexEntry {
    shared: Arc<SharedGpuTexture>,
    view: wgpu::TextureView,
    tex_width: u32,
    tex_height: u32,
    img_width: u32,
    img_height: u32,
    /// `ConvertTexture0Format` selector for base sprites/particles:
    /// 0 = RGBA, 1 = RG88 (`rrrg`), 2 = R8 (`1,1,1,r`).
    tex0_format: u32,
    clamp_uvs: bool,
    nearest: bool,
    video_driver: Option<VideoWallpaper>,
}

impl GpuTexEntry {
    fn from_shared(shared: Arc<SharedGpuTexture>, video_driver: Option<VideoWallpaper>) -> Self {
        let view = shared.view.clone();
        Self {
            tex_width: shared.tex_width,
            tex_height: shared.tex_height,
            img_width: shared.img_width,
            img_height: shared.img_height,
            tex0_format: shared.tex0_format,
            clamp_uvs: shared.clamp_uvs,
            nearest: shared.nearest,
            shared,
            view,
            video_driver,
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn from_parts(
        texture: wgpu::Texture,
        tex_width: u32,
        tex_height: u32,
        img_width: u32,
        img_height: u32,
        tex0_format: u32,
        clamp_uvs: bool,
        nearest: bool,
        video_driver: Option<VideoWallpaper>,
    ) -> Self {
        let view = texture.create_view(&wgpu::TextureViewDescriptor::default());
        let shared = Arc::new(SharedGpuTexture {
            texture,
            view,
            extra_views: Vec::new(),
            tex_width,
            tex_height,
            img_width,
            img_height,
            tex0_format,
            clamp_uvs,
            nearest,
        });
        Self::from_shared(shared, video_driver)
    }

    fn with_extra_views(mut self, extra_views: Vec<wgpu::TextureView>) -> Self {
        if !extra_views.is_empty()
            && let Some(shared) = Arc::get_mut(&mut self.shared)
        {
            shared.extra_views = extra_views;
        }
        self
    }

    fn view_for_image(&self, image_id: u32) -> &wgpu::TextureView {
        if image_id == 0 {
            &self.view
        } else {
            self.shared
                .extra_views
                .get((image_id - 1) as usize)
                .unwrap_or(&self.view)
        }
    }
}

struct GpuEffectPass {
    pipeline: wgpu::RenderPipeline,
    bind_group_layout: wgpu::BindGroupLayout,
    uniform_buffer: Option<wgpu::Buffer>,
}

struct RenderTargetTex {
    _texture: wgpu::Texture,
    view: wgpu::TextureView,
    width: u32,
    height: u32,
}

struct SceneGpuState {
    quad_vb: wgpu::Buffer,
    ndc_vb: wgpu::Buffer,
    quad_ib: wgpu::Buffer,
    quad_bgl: wgpu::BindGroupLayout,
    quad_pipelines: HashMap<BlendKind, wgpu::RenderPipeline>,
    quad_uniform_buf: wgpu::Buffer,
    particle_u_bgl: wgpu::BindGroupLayout,
    particle_t_bgl: wgpu::BindGroupLayout,
    particle_pipelines: HashMap<BlendKind, wgpu::RenderPipeline>,
    particle_uniform_buf: wgpu::Buffer,
    particle_vb: wgpu::Buffer,
    particle_vb_cap: usize,
    puppet_buffers: HashMap<usize, GpuPuppetBuffers>,
    mesh3d_bgl: wgpu::BindGroupLayout,
    mesh3d_pipelines: HashMap<(BlendKind, Option<wgpu::Face>), wgpu::RenderPipeline>,
    mesh3d_uniform_buf: wgpu::Buffer,
    lighting_uniform_buf: wgpu::Buffer,
    present_bgl: wgpu::BindGroupLayout,
    present_pipeline: wgpu::RenderPipeline,
    present_format: wgpu::TextureFormat,
    present_uniform_buf: wgpu::Buffer,
    bloom_bgl: wgpu::BindGroupLayout,
    bloom_extract_pipeline: wgpu::RenderPipeline,
    bloom_blur_pipeline: wgpu::RenderPipeline,
    bloom_uniform_buf: wgpu::Buffer,
    bloom_a: RenderTargetTex,
    bloom_b: RenderTargetTex,
    sampler_linear_repeat: wgpu::Sampler,
    sampler_linear_clamp: wgpu::Sampler,
    sampler_nearest_clamp: wgpu::Sampler,
    fallback_white_view: wgpu::TextureView,
    _fallback_white_tex: wgpu::Texture,
    fallback_black_view: wgpu::TextureView,
    _fallback_black_tex: wgpu::Texture,
    textures: HashMap<String, GpuTexEntry>,
    scene_fbo: RenderTargetTex,
    depth_tex: Option<RenderTargetTex>,
    ping_a: RenderTargetTex,
    ping_b: RenderTargetTex,
    named_effect_fbos: HashMap<String, RenderTargetTex>,
    /// Indexed by `(layer_idx, effect_pass_idx)` -> `Option<GpuEffectPass>` (None if pipeline failed validation).
    effect_pipelines: HashMap<(usize, usize), Option<GpuEffectPass>>,
}

struct PreparedSoundLayer {
    visible: SceneValue<bool>,
    volume: SceneValue<f32>,
}

pub struct SceneWallpaper {
    path: PathBuf,
    fit: VideoFitMode,
    align_x: f32,
    align_y: f32,
    muted: bool,
    volume: f32,
    project_default_properties: BTreeMap<String, ScenePropertyValue>,
    properties: BTreeMap<String, ScenePropertyValue>,
    video_pool: SharedVideoPool,
    scene: SceneDocument,
    ortho_width: u32,
    ortho_height: u32,
    hierarchy: Vec<ObjectHierarchyNode>,
    layers: Vec<PreparedLayer>,
    text_layers: Vec<PreparedTextLayer>,
    text_rasterizer: Option<TextRasterizer>,
    particles: Vec<PreparedParticleLayer>,
    draw_order: Vec<DrawItem>,
    sound_layers: Vec<PreparedSoundLayer>,
    sound_lease: Option<SceneAudioLease>,
    raw_textures: HashMap<String, TexImage>,
    effect_fbo_specs: BTreeMap<String, f32>,
    composite_rt_dims: BTreeMap<String, (u32, u32)>,
    isolated_compose_rts: Vec<String>,
    any_shader_uses_pointer: bool,
    any_shader_uses_audio: bool,
    any_particle_uses_pointer: bool,
    any_particle_uses_audio: bool,
    script_engine: Option<SceneScriptEngine>,
    audio_monitor: DemandAudioMonitor,
    latest_audio: AudioSpectrumFrame,
    elapsed_secs: f32,
    last_dt_secs: f32,
    last_surface_size: [u32; 2],
    pointer_target: [f32; 2],
    pointer_smoothed: [f32; 2],
    paused: bool,
    span_region: Option<[f32; 4]>,
    dynamic_script_layers: HashMap<String, usize>,
    gpu: Option<SceneGpuState>,
}

fn static_scene_value<T>(v: T) -> vitrail_format::SceneValue<T> {
    vitrail_format::SceneValue {
        value: Some(v),
        ..Default::default()
    }
}

fn resolve_scheme_color(properties: &BTreeMap<String, ScenePropertyValue>) -> Option<[f32; 3]> {
    match properties.get("schemecolor") {
        Some(ScenePropertyValue::Color(rgb)) => Some(*rgb),
        _ => None,
    }
}

fn alignment_pivot_offset(alignment: Option<&str>, size: [f32; 2], scale: [f32; 3]) -> [f32; 2] {
    let a = alignment
        .map(str::trim)
        .map(str::to_ascii_lowercase)
        .unwrap_or_default();
    let hw = (size[0] * scale[0].abs()) * 0.5;
    let hh = (size[1] * scale[1].abs()) * 0.5;
    let dx = if a.contains("left") {
        hw
    } else if a.contains("right") {
        -hw
    } else {
        0.0
    };
    let dy = if a.contains("top") {
        -hh
    } else if a.contains("bottom") {
        hh
    } else {
        0.0
    };
    [dx, dy]
}

fn shader_cache_dir() -> Option<PathBuf> {
    directories::ProjectDirs::from("org", "vitrail", "vitrail")
        .map(|d| d.cache_dir().join("shaders"))
}

fn tex_video_cache_dir() -> Option<PathBuf> {
    directories::ProjectDirs::from("org", "vitrail", "vitrail")
        .map(|d| d.cache_dir().join("tex_video"))
}

fn scene_audio_cache_dir() -> PathBuf {
    directories::ProjectDirs::from("org", "vitrail", "vitrail")
        .map(|d| d.cache_dir().join("scene_audio"))
        .unwrap_or_else(|| std::env::temp_dir().join("vitrail-scene-audio"))
}

fn resolve_sound_layer_gain(
    visible: &SceneValue<bool>,
    volume: &SceneValue<f32>,
    properties: &BTreeMap<String, ScenePropertyValue>,
) -> f32 {
    if !visible.resolve(true, properties) {
        return 0.0;
    }
    let raw = volume.resolve(1.0, properties);
    if raw > 1.5 {
        (raw / 100.0).clamp(0.0, 1.5)
    } else {
        raw.clamp(0.0, 1.5)
    }
}

fn cache_scene_audio_asset(vfs: &SceneVfs, asset_path: &str) -> Option<PathBuf> {
    let clean = asset_path.trim().replace('\\', "/");
    let bytes = vfs
        .read_bytes(&clean)
        .or_else(|| vfs.read_bytes(&format!("sounds/{clean}")))?;
    if bytes.is_empty() {
        return None;
    }
    let ext = Path::new(&clean)
        .extension()
        .and_then(|e| e.to_str())
        .filter(|e| e.len() <= 8 && e.chars().all(|c| c.is_ascii_alphanumeric()))
        .unwrap_or("bin");
    let hash = blake3::hash(&bytes).to_hex();
    let dir = scene_audio_cache_dir();
    let _ = std::fs::create_dir_all(&dir);
    let dest = dir.join(format!("{hash}.{ext}"));
    if !dest.is_file() {
        let tmp = dir.join(format!("{hash}.{}.tmp", std::process::id()));
        if std::fs::write(&tmp, &bytes).is_ok() {
            if std::fs::rename(&tmp, &dest).is_err() {
                let _ = std::fs::remove_file(&tmp);
                if !dest.is_file() {
                    return None;
                }
            }
        } else {
            return None;
        }
    }
    Some(dest)
}

fn scaled_fbo_dims(width: u32, height: u32, max_dim: u32) -> (u32, u32) {
    let w = width.max(1);
    let h = height.max(1);
    let longest = w.max(h);
    if longest <= max_dim {
        return (w, h);
    }
    let scale = max_dim as f32 / longest as f32;
    (
        ((w as f32 * scale).round() as u32).clamp(1, max_dim),
        ((h as f32 * scale).round() as u32).clamp(1, max_dim),
    )
}

fn find_ancestor_compose_rt(
    start_idx: usize,
    hierarchy: &[ObjectHierarchyNode],
    compose_map: &HashMap<usize, String>,
) -> Option<String> {
    let mut cur = hierarchy.get(start_idx).and_then(|n| n.parent_idx);
    for _ in 0..64 {
        let Some(p) = cur else {
            break;
        };
        if let Some(rt) = compose_map.get(&p) {
            return Some(rt.clone());
        }
        cur = hierarchy.get(p).and_then(|n| n.parent_idx);
    }
    None
}

fn is_descendant_of(
    mut idx: usize,
    ancestor_idx: usize,
    hierarchy: &[ObjectHierarchyNode],
) -> bool {
    for _ in 0..64 {
        let Some(p) = hierarchy.get(idx).and_then(|n| n.parent_idx) else {
            return false;
        };
        if p == ancestor_idx {
            return true;
        }
        idx = p;
    }
    false
}

fn screen_uv_to_scene_uv(
    screen_uv: [f32; 2],
    surf_aspect: f32,
    scene_aspect: f32,
    fit: VideoFitMode,
    align_x: f32,
    align_y: f32,
) -> [f32; 2] {
    let ax = align_x.clamp(0.0, 1.0);
    let ay = align_y.clamp(0.0, 1.0);
    match fit {
        VideoFitMode::Cover => {
            if surf_aspect > scene_aspect {
                let scale = scene_aspect / surf_aspect.max(1e-4);
                [screen_uv[0], screen_uv[1] * scale + (1.0 - scale) * ay]
            } else {
                let scale = surf_aspect / scene_aspect.max(1e-4);
                [screen_uv[0] * scale + (1.0 - scale) * ax, screen_uv[1]]
            }
        }
        VideoFitMode::Contain => {
            if surf_aspect > scene_aspect {
                let scale = surf_aspect / scene_aspect.max(1e-4);
                [screen_uv[0] * scale - (scale - 1.0) * ax, screen_uv[1]]
            } else {
                let scale = scene_aspect / surf_aspect.max(1e-4);
                [screen_uv[0], screen_uv[1] * scale - (scale - 1.0) * ay]
            }
        }
        VideoFitMode::Stretch => screen_uv,
    }
}

fn create_render_target(
    gpu: &GpuContext,
    label: &str,
    width: u32,
    height: u32,
    format: wgpu::TextureFormat,
) -> RenderTargetTex {
    let max_dim = gpu
        .device
        .limits()
        .max_texture_dimension_2d
        .min(MAX_SCENE_FBO_DIM);
    let w = width.clamp(1, max_dim);
    let h = height.clamp(1, max_dim);
    let texture = gpu.device.create_texture(&wgpu::TextureDescriptor {
        label: Some(label),
        size: wgpu::Extent3d {
            width: w,
            height: h,
            depth_or_array_layers: 1,
        },
        mip_level_count: 1,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format,
        usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::TEXTURE_BINDING,
        view_formats: &[],
    });
    let view = texture.create_view(&wgpu::TextureViewDescriptor::default());
    RenderTargetTex {
        _texture: texture,
        view,
        width: w,
        height: h,
    }
}

fn count_valid_mip_levels(
    mipmaps: &[vitrail_format::TexMipmap],
    base_w: u32,
    base_h: u32,
) -> usize {
    let mut count = 0usize;
    for (level, mip) in mipmaps.iter().enumerate() {
        let expected_w = (base_w >> level).max(1);
        let expected_h = (base_h >> level).max(1);
        if mip.width.max(1) != expected_w || mip.height.max(1) != expected_h || mip.data.is_empty()
        {
            break;
        }
        count += 1;
        if expected_w == 1 && expected_h == 1 {
            break;
        }
    }
    count.max(1)
}

fn downscale_rgba8_bilinear(src: &[u8], src_w: u32, src_h: u32, dst_w: u32, dst_h: u32) -> Vec<u8> {
    let sw = src_w.max(1) as usize;
    let sh = src_h.max(1) as usize;
    let dw = dst_w.max(1) as usize;
    let dh = dst_h.max(1) as usize;
    let mut out = vec![0u8; dw * dh * 4];
    if src.len() < sw * sh * 4 {
        return out;
    }

    let x_scale = sw as f32 / dw as f32;
    let y_scale = sh as f32 / dh as f32;
    let max_x = sw - 1;
    let max_y = sh - 1;

    for dy in 0..dh {
        let fy = ((dy as f32 + 0.5) * y_scale - 0.5).clamp(0.0, max_y as f32);
        let y0 = fy.floor() as usize;
        let y1 = (y0 + 1).min(max_y);
        let wy = fy - y0 as f32;
        let wy0 = 1.0 - wy;
        let row0 = y0 * sw * 4;
        let row1 = y1 * sw * 4;
        let dst_row = dy * dw * 4;

        for dx in 0..dw {
            let fx = ((dx as f32 + 0.5) * x_scale - 0.5).clamp(0.0, max_x as f32);
            let x0 = fx.floor() as usize;
            let x1 = (x0 + 1).min(max_x);
            let wx = fx - x0 as f32;
            let wx0 = 1.0 - wx;

            let i00 = row0 + x0 * 4;
            let i10 = row0 + x1 * 4;
            let i01 = row1 + x0 * 4;
            let i11 = row1 + x1 * 4;
            let di = dst_row + dx * 4;

            for c in 0..4 {
                let top = src[i00 + c] as f32 * wx0 + src[i10 + c] as f32 * wx;
                let bot = src[i01 + c] as f32 * wx0 + src[i11 + c] as f32 * wx;
                out[di + c] = (top * wy0 + bot * wy).round().clamp(0.0, 255.0) as u8;
            }
        }
    }
    out
}

fn upload_tex_image(
    gpu: &GpuContext,
    label: &str,
    tex: &TexImage,
    video_pool: &SharedVideoPool,
) -> Result<(GpuTexEntry, usize)> {
    let clamp_uvs = tex.flags.clamp_uvs();
    let nearest = tex.flags.no_interpolation();
    let (entry, mut total_bytes) = upload_tex_payload(
        gpu,
        label,
        &tex.payload,
        tex.texture_width,
        tex.texture_height,
        tex.image_width,
        tex.image_height,
        clamp_uvs,
        nearest,
        Some(video_pool),
    )?;
    if tex.extra_images.is_empty() {
        return Ok((entry, total_bytes));
    }
    let mut extra_views = Vec::with_capacity(tex.extra_images.len());
    for (idx, extra_payload) in tex.extra_images.iter().enumerate() {
        let extra_label = format!("{label}#page{}", idx + 1);
        if let Ok((extra_entry, extra_bytes)) = upload_tex_payload(
            gpu,
            &extra_label,
            extra_payload,
            tex.texture_width,
            tex.texture_height,
            tex.image_width,
            tex.image_height,
            clamp_uvs,
            nearest,
            None,
        ) {
            total_bytes += extra_bytes;
            extra_views.push(extra_entry.view);
        }
    }
    Ok((entry.with_extra_views(extra_views), total_bytes))
}

#[allow(clippy::too_many_arguments)]
fn upload_tex_payload(
    gpu: &GpuContext,
    label: &str,
    payload: &TexPayload,
    tex_width: u32,
    tex_height: u32,
    img_width: u32,
    img_height: u32,
    clamp_uvs: bool,
    nearest: bool,
    video_pool: Option<&SharedVideoPool>,
) -> Result<(GpuTexEntry, usize)> {
    let gpu_max_dim = gpu.device.limits().max_texture_dimension_2d;
    let max_rgba_dim = gpu_max_dim.min(MAX_UPLOAD_RGBA8_DIM);

    match payload {
        TexPayload::EmbeddedMp4(mp4_bytes) => {
            let w = img_width.max(tex_width).clamp(16, MAX_SCENE_FBO_DIM);
            let h = img_height.max(tex_height).clamp(16, MAX_SCENE_FBO_DIM);
            let hash = blake3::hash(mp4_bytes).to_hex().to_string();
            let cache_dir = tex_video_cache_dir()
                .unwrap_or_else(|| std::env::temp_dir().join("vitrail-tex-video"));
            let _ = std::fs::create_dir_all(&cache_dir);
            let mp4_path = cache_dir.join(format!("{hash}.mp4"));
            if !mp4_path.is_file() {
                std::fs::write(&mp4_path, mp4_bytes)
                    .with_context(|| format!("writing embedded MP4 {}", mp4_path.display()))?;
            }

            let video_spec = WallpaperSpec::Video {
                path: mp4_path,
                fit: VideoFitMode::Stretch,
                align_x: 0.5,
                align_y: 0.5,
                speed: 1.0,
                muted: true,
                volume: 0.0,
            };
            let video_driver =
                video_pool.and_then(|pool| VideoWallpaper::from_spec(&video_spec, pool).ok());
            let rt = create_render_target(gpu, label, w, h, wgpu::TextureFormat::Rgba8Unorm);
            Ok((
                GpuTexEntry::from_parts(
                    rt._texture,
                    w,
                    h,
                    w,
                    h,
                    0,
                    clamp_uvs,
                    nearest,
                    video_driver,
                ),
                0,
            ))
        }
        TexPayload::EmbeddedImage(bytes) => {
            let (orig_w, orig_h, rgba) = TexImage::decode_embedded_rgba8(bytes)
                .with_context(|| format!("decoding embedded raster texture {label}"))?;
            let (up_w, up_h, up_rgba) = if orig_w > max_rgba_dim || orig_h > max_rgba_dim {
                let (dw, dh) = scaled_fbo_dims(orig_w, orig_h, max_rgba_dim);
                debug!(
                    texture = %label,
                    orig_w,
                    orig_h,
                    dw,
                    dh,
                    "downscaling oversized embedded RGBA8 texture to save VRAM"
                );
                let scaled = downscale_rgba8_bilinear(&rgba, orig_w, orig_h, dw, dh);
                (dw, dh, std::borrow::Cow::Owned(scaled))
            } else {
                (orig_w, orig_h, std::borrow::Cow::Borrowed(rgba.as_slice()))
            };
            let texture = try_upload_rgba8_texture(gpu, label, up_w, up_h, &up_rgba)?;
            let uploaded_bytes = up_rgba.len();
            Ok((
                GpuTexEntry::from_parts(
                    texture,
                    orig_w,
                    orig_h,
                    img_width.min(orig_w).max(1),
                    img_height.min(orig_h).max(1),
                    0,
                    clamp_uvs,
                    nearest,
                    None,
                ),
                uploaded_bytes,
            ))
        }
        TexPayload::GpuMipmaps { format, mipmaps } => {
            let mip = mipmaps.first().context("TEX GpuMipmaps missing level 0")?;
            let w = mip.width.max(1);
            let h = mip.height.max(1);

            if format.is_block_compressed() {
                let block_bytes = format.block_size_bytes().unwrap_or(16);
                let blocks_x = w.div_ceil(4).max(1);
                let blocks_y = h.div_ceil(4).max(1);
                let aligned_w = blocks_x * 4;
                let aligned_h = blocks_y * 4;
                if gpu.supports_bc_compression
                    && aligned_w <= gpu_max_dim
                    && aligned_h <= gpu_max_dim
                {
                    let wgpu_fmt = match format {
                        TexFormat::Dxt1 => wgpu::TextureFormat::Bc1RgbaUnorm,
                        TexFormat::Dxt3 => wgpu::TextureFormat::Bc2RgbaUnorm,
                        TexFormat::Dxt5 => wgpu::TextureFormat::Bc3RgbaUnorm,
                        TexFormat::Bc7 => wgpu::TextureFormat::Bc7RgbaUnorm,
                        TexFormat::Bc6H => wgpu::TextureFormat::Bc6hRgbUfloat,
                        _ => unreachable!(),
                    };
                    let valid_mips = count_valid_mip_levels(mipmaps, w, h);
                    let oom_scope = gpu.device.push_error_scope(wgpu::ErrorFilter::OutOfMemory);
                    let texture = gpu.device.create_texture(&wgpu::TextureDescriptor {
                        label: Some(label),
                        size: wgpu::Extent3d {
                            width: aligned_w,
                            height: aligned_h,
                            depth_or_array_layers: 1,
                        },
                        mip_level_count: valid_mips as u32,
                        sample_count: 1,
                        dimension: wgpu::TextureDimension::D2,
                        format: wgpu_fmt,
                        usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
                        view_formats: &[],
                    });
                    if let Some(err) = pollster::block_on(oom_scope.pop()) {
                        anyhow::bail!(
                            "GPU out of memory creating BC texture {label} ({aligned_w}x{aligned_h}): {err}"
                        );
                    }
                    let mut uploaded_bytes = 0usize;
                    for (level, m) in mipmaps[..valid_mips].iter().enumerate() {
                        let mw = m.width.max(1);
                        let mh = m.height.max(1);
                        let mbx = mw.div_ceil(4).max(1);
                        let mby = mh.div_ceil(4).max(1);
                        let m_aligned_w = mbx * 4;
                        let m_aligned_h = mby * 4;
                        let m_needed = (mbx as usize) * (mby as usize) * block_bytes;
                        let m_data: std::borrow::Cow<'_, [u8]> = if m.data.len() >= m_needed {
                            std::borrow::Cow::Borrowed(&m.data[..m_needed])
                        } else {
                            let mut padded = vec![0u8; m_needed];
                            let copy_len = m.data.len().min(m_needed);
                            padded[..copy_len].copy_from_slice(&m.data[..copy_len]);
                            std::borrow::Cow::Owned(padded)
                        };
                        gpu.queue.write_texture(
                            wgpu::TexelCopyTextureInfo {
                                texture: &texture,
                                mip_level: level as u32,
                                origin: wgpu::Origin3d::ZERO,
                                aspect: wgpu::TextureAspect::All,
                            },
                            &m_data,
                            wgpu::TexelCopyBufferLayout {
                                offset: 0,
                                bytes_per_row: Some(mbx * block_bytes as u32),
                                rows_per_image: Some(mby),
                            },
                            wgpu::Extent3d {
                                width: m_aligned_w,
                                height: m_aligned_h,
                                depth_or_array_layers: 1,
                            },
                        );
                        uploaded_bytes += m_data.len();
                    }
                    return Ok((
                        GpuTexEntry::from_parts(
                            texture,
                            aligned_w,
                            aligned_h,
                            img_width.min(aligned_w).max(1),
                            img_height.min(aligned_h).max(1),
                            0,
                            clamp_uvs,
                            nearest,
                            None,
                        ),
                        uploaded_bytes,
                    ));
                } else {
                    let rgba = decode_bc_to_rgba8(*format, w, h, &mip.data);
                    let (up_w, up_h, up_rgba) = if w > max_rgba_dim || h > max_rgba_dim {
                        let (dw, dh) = scaled_fbo_dims(w, h, max_rgba_dim);
                        (
                            dw,
                            dh,
                            std::borrow::Cow::Owned(downscale_rgba8_bilinear(&rgba, w, h, dw, dh)),
                        )
                    } else {
                        (w, h, std::borrow::Cow::Borrowed(rgba.as_slice()))
                    };
                    let texture = try_upload_rgba8_texture(gpu, label, up_w, up_h, &up_rgba)?;
                    let uploaded_bytes = up_rgba.len();
                    return Ok((
                        GpuTexEntry::from_parts(
                            texture,
                            w,
                            h,
                            img_width.min(w).max(1),
                            img_height.min(h).max(1),
                            0,
                            clamp_uvs,
                            nearest,
                            None,
                        ),
                        uploaded_bytes,
                    ));
                }
            }

            // Upload raw `(R, G, 0, 255)` for `Rg88` and `(R, 0, 0, 255)` for `R8` so effect
            // shaders (flowmasks like `shake`/`waterflow`, normal maps, and opacity masks) read
            // exact hardware `.rg` / `.r` channels. Base sprites and particles apply Wallpaper
            // Engine's `ConvertTexture0Format` swizzle (`rrrg` / `1,1,1,r`) via `tex0_format`.
            if matches!(format, TexFormat::Rg88 | TexFormat::R8) {
                let px_count = (w as usize) * (h as usize);
                let mut rgba = vec![0u8; px_count * 4];
                let tex0_format = match format {
                    TexFormat::Rg88 => {
                        for i in 0..px_count {
                            let r = mip.data.get(i * 2).copied().unwrap_or(0);
                            let g = mip.data.get(i * 2 + 1).copied().unwrap_or(0);
                            rgba[i * 4] = r;
                            rgba[i * 4 + 1] = g;
                            rgba[i * 4 + 2] = 0;
                            rgba[i * 4 + 3] = 255;
                        }
                        1
                    }
                    TexFormat::R8 => {
                        for i in 0..px_count {
                            let r = mip.data.get(i).copied().unwrap_or(0);
                            rgba[i * 4] = r;
                            rgba[i * 4 + 1] = 0;
                            rgba[i * 4 + 2] = 0;
                            rgba[i * 4 + 3] = 255;
                        }
                        2
                    }
                    _ => unreachable!(),
                };
                let (up_w, up_h, up_rgba) = if w > max_rgba_dim || h > max_rgba_dim {
                    let (dw, dh) = scaled_fbo_dims(w, h, max_rgba_dim);
                    (
                        dw,
                        dh,
                        std::borrow::Cow::Owned(downscale_rgba8_bilinear(&rgba, w, h, dw, dh)),
                    )
                } else {
                    (w, h, std::borrow::Cow::Borrowed(rgba.as_slice()))
                };
                let texture = try_upload_rgba8_texture(gpu, label, up_w, up_h, &up_rgba)?;
                let uploaded_bytes = up_rgba.len();
                return Ok((
                    GpuTexEntry::from_parts(
                        texture,
                        w,
                        h,
                        img_width.min(w).max(1),
                        img_height.min(h).max(1),
                        tex0_format,
                        clamp_uvs,
                        nearest,
                        None,
                    ),
                    uploaded_bytes,
                ));
            }

            let (wgpu_fmt, bpp): (wgpu::TextureFormat, usize) = match format {
                TexFormat::Rgba8888 => (wgpu::TextureFormat::Rgba8Unorm, 4),
                TexFormat::Rgba16F => (wgpu::TextureFormat::Rgba16Float, 8),
                TexFormat::R16F => (wgpu::TextureFormat::R16Float, 2),
                _ => (wgpu::TextureFormat::Rgba8Unorm, 4),
            };
            let needed = (w as usize) * (h as usize) * bpp;
            let data_cow: std::borrow::Cow<'_, [u8]> = if mip.data.len() >= needed {
                std::borrow::Cow::Borrowed(&mip.data[..needed])
            } else {
                let mut padded = vec![0u8; needed];
                let copy_len = mip.data.len().min(needed);
                padded[..copy_len].copy_from_slice(&mip.data[..copy_len]);
                std::borrow::Cow::Owned(padded)
            };

            if wgpu_fmt == wgpu::TextureFormat::Rgba8Unorm && (w > max_rgba_dim || h > max_rgba_dim)
            {
                let (dw, dh) = scaled_fbo_dims(w, h, max_rgba_dim);
                debug!(
                    texture = %label,
                    orig_w = w,
                    orig_h = h,
                    dw,
                    dh,
                    "downscaling oversized raw RGBA8 texture to save VRAM"
                );
                let scaled = downscale_rgba8_bilinear(&data_cow, w, h, dw, dh);
                let texture = try_upload_rgba8_texture(gpu, label, dw, dh, &scaled)?;
                let uploaded_bytes = scaled.len();
                return Ok((
                    GpuTexEntry::from_parts(
                        texture,
                        w,
                        h,
                        img_width.min(w).max(1),
                        img_height.min(h).max(1),
                        0,
                        clamp_uvs,
                        nearest,
                        None,
                    ),
                    uploaded_bytes,
                ));
            }

            let valid_mips = count_valid_mip_levels(mipmaps, w, h);
            let oom_scope = gpu.device.push_error_scope(wgpu::ErrorFilter::OutOfMemory);
            let texture = gpu.device.create_texture(&wgpu::TextureDescriptor {
                label: Some(label),
                size: wgpu::Extent3d {
                    width: w,
                    height: h,
                    depth_or_array_layers: 1,
                },
                mip_level_count: valid_mips as u32,
                sample_count: 1,
                dimension: wgpu::TextureDimension::D2,
                format: wgpu_fmt,
                usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
                view_formats: &[],
            });
            if let Some(err) = pollster::block_on(oom_scope.pop()) {
                anyhow::bail!("GPU out of memory creating raw texture {label} ({w}x{h}): {err}");
            }
            let mut uploaded_bytes = 0usize;
            for (level, m) in mipmaps[..valid_mips].iter().enumerate() {
                let mw = m.width.max(1);
                let mh = m.height.max(1);
                let m_needed = (mw as usize) * (mh as usize) * bpp;
                let m_data: std::borrow::Cow<'_, [u8]> = if m.data.len() >= m_needed {
                    std::borrow::Cow::Borrowed(&m.data[..m_needed])
                } else {
                    let mut padded = vec![0u8; m_needed];
                    let copy_len = m.data.len().min(m_needed);
                    padded[..copy_len].copy_from_slice(&m.data[..copy_len]);
                    std::borrow::Cow::Owned(padded)
                };
                gpu.queue.write_texture(
                    wgpu::TexelCopyTextureInfo {
                        texture: &texture,
                        mip_level: level as u32,
                        origin: wgpu::Origin3d::ZERO,
                        aspect: wgpu::TextureAspect::All,
                    },
                    &m_data,
                    wgpu::TexelCopyBufferLayout {
                        offset: 0,
                        bytes_per_row: Some(mw * bpp as u32),
                        rows_per_image: Some(mh),
                    },
                    wgpu::Extent3d {
                        width: mw,
                        height: mh,
                        depth_or_array_layers: 1,
                    },
                );
                uploaded_bytes += m_data.len();
            }
            Ok((
                GpuTexEntry::from_parts(
                    texture,
                    w,
                    h,
                    img_width.min(w).max(1),
                    img_height.min(h).max(1),
                    0,
                    clamp_uvs,
                    nearest,
                    None,
                ),
                uploaded_bytes,
            ))
        }
    }
}

fn try_upload_rgba8_texture(
    gpu: &GpuContext,
    label: &str,
    width: u32,
    height: u32,
    rgba: &[u8],
) -> Result<wgpu::Texture> {
    let w = width.max(1);
    let h = height.max(1);
    let oom_scope = gpu.device.push_error_scope(wgpu::ErrorFilter::OutOfMemory);
    let texture = gpu.device.create_texture(&wgpu::TextureDescriptor {
        label: Some(label),
        size: wgpu::Extent3d {
            width: w,
            height: h,
            depth_or_array_layers: 1,
        },
        mip_level_count: 1,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format: wgpu::TextureFormat::Rgba8Unorm,
        usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
        view_formats: &[],
    });
    if let Some(err) = pollster::block_on(oom_scope.pop()) {
        anyhow::bail!("GPU out of memory creating RGBA8 texture {label} ({w}x{h}): {err}");
    }
    gpu.queue.write_texture(
        wgpu::TexelCopyTextureInfo {
            texture: &texture,
            mip_level: 0,
            origin: wgpu::Origin3d::ZERO,
            aspect: wgpu::TextureAspect::All,
        },
        rgba,
        wgpu::TexelCopyBufferLayout {
            offset: 0,
            bytes_per_row: Some(4 * w),
            rows_per_image: Some(h),
        },
        wgpu::Extent3d {
            width: w,
            height: h,
            depth_or_array_layers: 1,
        },
    );
    Ok(texture)
}

fn upload_rgba8_texture(
    gpu: &GpuContext,
    label: &str,
    width: u32,
    height: u32,
    rgba: &[u8],
) -> wgpu::Texture {
    let w = width.max(1);
    let h = height.max(1);
    let texture = gpu.device.create_texture(&wgpu::TextureDescriptor {
        label: Some(label),
        size: wgpu::Extent3d {
            width: w,
            height: h,
            depth_or_array_layers: 1,
        },
        mip_level_count: 1,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format: wgpu::TextureFormat::Rgba8Unorm,
        usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
        view_formats: &[],
    });
    gpu.queue.write_texture(
        wgpu::TexelCopyTextureInfo {
            texture: &texture,
            mip_level: 0,
            origin: wgpu::Origin3d::ZERO,
            aspect: wgpu::TextureAspect::All,
        },
        rgba,
        wgpu::TexelCopyBufferLayout {
            offset: 0,
            bytes_per_row: Some(w * 4),
            rows_per_image: Some(h),
        },
        wgpu::Extent3d {
            width: w,
            height: h,
            depth_or_array_layers: 1,
        },
    );
    texture
}

fn identity_mat4() -> [[f32; 4]; 4] {
    [
        [1.0, 0.0, 0.0, 0.0],
        [0.0, 1.0, 0.0, 0.0],
        [0.0, 0.0, 1.0, 0.0],
        [0.0, 0.0, 0.0, 1.0],
    ]
}

fn ortho_quad_mvp(
    ortho_w: f32,
    ortho_h: f32,
    cx: f32,
    cy: f32,
    quad_w: f32,
    quad_h: f32,
    angle_z: f32,
) -> [[f32; 4]; 4] {
    let sx = 2.0 / ortho_w.max(1.0);
    let sy = 2.0 / ortho_h.max(1.0);
    let cos_a = angle_z.cos();
    let sin_a = angle_z.sin();

    // Column-major matrix: Ortho * Translate(cx, cy) * RotateZ(angle_z) * Scale(quad_w, quad_h)
    let c0x = quad_w * cos_a * sx;
    let c0y = quad_w * sin_a * sy;
    let c1x = -quad_h * sin_a * sx;
    let c1y = quad_h * cos_a * sy;
    let tx = cx * sx - 1.0;
    let ty = cy * sy - 1.0;

    [
        [c0x, c0y, 0.0, 0.0],
        [c1x, c1y, 0.0, 0.0],
        [0.0, 0.0, 1.0, 0.0],
        [tx, ty, 0.0, 1.0],
    ]
}

fn write_f32_slice(buf: &mut [u8], offset: usize, vals: &[f32]) {
    let bytes = bytemuck::cast_slice::<f32, u8>(vals);
    if offset + bytes.len() <= buf.len() {
        buf[offset..offset + bytes.len()].copy_from_slice(bytes);
    }
}

fn write_uniform_value(buf: &mut [u8], field: &UniformField, vals: &[f32]) {
    match field.ty {
        UniformGlslType::Float => {
            if let Some(arr_len) = field.array_len {
                // GLSL std140 array elements are 16-byte aligned (stride = 16 bytes)
                for (i, &v) in vals.iter().take(arr_len).enumerate() {
                    write_f32_slice(buf, field.offset + i * 16, &[v]);
                }
            } else if let Some(&v) = vals.first() {
                write_f32_slice(buf, field.offset, &[v]);
            }
        }
        UniformGlslType::Int => {
            if let Some(&v) = vals.first() {
                let bytes = (v.round() as i32).to_ne_bytes();
                if field.offset + 4 <= buf.len() {
                    buf[field.offset..field.offset + 4].copy_from_slice(&bytes);
                }
            }
        }
        UniformGlslType::Bool => {
            if let Some(&v) = vals.first() {
                let b: u32 = if v != 0.0 { 1 } else { 0 };
                let bytes = b.to_ne_bytes();
                if field.offset + 4 <= buf.len() {
                    buf[field.offset..field.offset + 4].copy_from_slice(&bytes);
                }
            }
        }
        UniformGlslType::Vec2 => {
            let v = [
                vals.first().copied().unwrap_or(0.0),
                vals.get(1).copied().unwrap_or(0.0),
            ];
            write_f32_slice(buf, field.offset, &v);
        }
        UniformGlslType::Vec3 => {
            let v = [
                vals.first().copied().unwrap_or(0.0),
                vals.get(1).copied().unwrap_or(0.0),
                vals.get(2).copied().unwrap_or(0.0),
            ];
            write_f32_slice(buf, field.offset, &v);
        }
        UniformGlslType::Vec4 => {
            let v = [
                vals.first().copied().unwrap_or(0.0),
                vals.get(1).copied().unwrap_or(0.0),
                vals.get(2).copied().unwrap_or(0.0),
                vals.get(3).copied().unwrap_or(1.0),
            ];
            write_f32_slice(buf, field.offset, &v);
        }
        UniformGlslType::Mat2 => {
            let c0 = [
                vals.first().copied().unwrap_or(1.0),
                vals.get(1).copied().unwrap_or(0.0),
                0.0,
                0.0,
            ];
            let c1 = [
                vals.get(2).copied().unwrap_or(0.0),
                vals.get(3).copied().unwrap_or(1.0),
                0.0,
                0.0,
            ];
            write_f32_slice(buf, field.offset, &c0);
            write_f32_slice(buf, field.offset + 16, &c1);
        }
        UniformGlslType::Mat3 => {
            let id = [
                [1.0f32, 0.0, 0.0, 0.0],
                [0.0, 1.0, 0.0, 0.0],
                [0.0, 0.0, 1.0, 0.0],
            ];
            for (i, col) in id.iter().enumerate() {
                write_f32_slice(buf, field.offset + i * 16, col);
            }
        }
        UniformGlslType::Mat4 => {
            let id = identity_mat4();
            for (i, col) in id.iter().enumerate() {
                write_f32_slice(buf, field.offset + i * 16, col);
            }
        }
    }
}

fn daytime_fraction() -> f32 {
    let secs = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs()
        % 86_400;
    secs as f32 / 86_400.0
}

fn build_effect_pipeline(
    gpu: &GpuContext,
    pass: &PreparedEffectPass,
    fbo_format: wgpu::TextureFormat,
) -> Option<GpuEffectPass> {
    let error_scope = gpu.device.push_error_scope(wgpu::ErrorFilter::Validation);

    let vert_mod = gpu
        .device
        .create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some(&format!("vitrail-we-vert-{}", pass.shader_name)),
            source: wgpu::ShaderSource::Wgsl(pass.program.vert_wgsl.as_str().into()),
        });
    let frag_mod = gpu
        .device
        .create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some(&format!("vitrail-we-frag-{}", pass.shader_name)),
            source: wgpu::ShaderSource::Wgsl(pass.program.frag_wgsl.as_str().into()),
        });

    let mut entries = Vec::new();
    let uniform_buffer = if !pass.program.reflection.uniforms.is_empty() {
        entries.push(wgpu::BindGroupLayoutEntry {
            binding: 0,
            visibility: wgpu::ShaderStages::VERTEX_FRAGMENT,
            ty: wgpu::BindingType::Buffer {
                ty: wgpu::BufferBindingType::Uniform,
                has_dynamic_offset: false,
                min_binding_size: None,
            },
            count: None,
        });
        Some(gpu.device.create_buffer(&wgpu::BufferDescriptor {
            label: Some(&format!("vitrail-we-ubo-{}", pass.shader_name)),
            size: pass.program.reflection.uniform_block_size.max(16) as u64,
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        }))
    } else {
        None
    };

    for tex in &pass.program.reflection.textures {
        entries.push(wgpu::BindGroupLayoutEntry {
            binding: tex.tex_binding,
            visibility: wgpu::ShaderStages::VERTEX_FRAGMENT,
            ty: wgpu::BindingType::Texture {
                sample_type: wgpu::TextureSampleType::Float { filterable: true },
                view_dimension: wgpu::TextureViewDimension::D2,
                multisampled: false,
            },
            count: None,
        });
        entries.push(wgpu::BindGroupLayoutEntry {
            binding: tex.sampler_binding,
            visibility: wgpu::ShaderStages::VERTEX_FRAGMENT,
            ty: wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Filtering),
            count: None,
        });
    }

    let bind_group_layout = gpu
        .device
        .create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some(&format!("vitrail-we-bgl-{}", pass.shader_name)),
            entries: &entries,
        });

    let pipeline_layout = gpu
        .device
        .create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some(&format!("vitrail-we-layout-{}", pass.shader_name)),
            bind_group_layouts: &[Some(&bind_group_layout)],
            immediate_size: 0,
        });

    let pipeline = gpu
        .device
        .create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: Some(&format!("vitrail-we-pipe-{}", pass.shader_name)),
            layout: Some(&pipeline_layout),
            vertex: wgpu::VertexState {
                module: &vert_mod,
                entry_point: Some("main"),
                buffers: &[Some(SceneVertex::LAYOUT)],
                compilation_options: wgpu::PipelineCompilationOptions::default(),
            },
            fragment: Some(wgpu::FragmentState {
                module: &frag_mod,
                entry_point: Some("main"),
                targets: &[Some(wgpu::ColorTargetState {
                    format: fbo_format,
                    blend: pass.blend.to_wgpu(),
                    write_mask: wgpu::ColorWrites::ALL,
                })],
                compilation_options: wgpu::PipelineCompilationOptions::default(),
            }),
            primitive: wgpu::PrimitiveState::default(),
            depth_stencil: None,
            multisample: wgpu::MultisampleState::default(),
            multiview_mask: None,
            cache: None,
        });

    let validation_err = pollster::block_on(error_scope.pop());
    if let Some(err) = validation_err {
        warn!(
            shader = %pass.shader_name,
            error = %err,
            "skipping effect pass whose WGSL pipeline failed wgpu validation"
        );
        return None;
    }

    Some(GpuEffectPass {
        pipeline,
        bind_group_layout,
        uniform_buffer,
    })
}

fn create_quad_pipeline(
    gpu: &GpuContext,
    shader: &wgpu::ShaderModule,
    layout: &wgpu::PipelineLayout,
    blend: BlendKind,
    fbo_format: wgpu::TextureFormat,
) -> wgpu::RenderPipeline {
    gpu.device
        .create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: Some(&format!("vitrail-scene-quad-{blend:?}")),
            layout: Some(layout),
            vertex: wgpu::VertexState {
                module: shader,
                entry_point: Some("vs_quad"),
                buffers: &[Some(SceneVertex::LAYOUT)],
                compilation_options: wgpu::PipelineCompilationOptions::default(),
            },
            fragment: Some(wgpu::FragmentState {
                module: shader,
                entry_point: Some(if matches!(blend, BlendKind::Opaque) {
                    "fs_quad"
                } else {
                    "fs_quad_premul"
                }),
                targets: &[Some(wgpu::ColorTargetState {
                    format: fbo_format,
                    blend: blend.to_wgpu(),
                    write_mask: wgpu::ColorWrites::ALL,
                })],
                compilation_options: wgpu::PipelineCompilationOptions::default(),
            }),
            primitive: wgpu::PrimitiveState::default(),
            depth_stencil: None,
            multisample: wgpu::MultisampleState::default(),
            multiview_mask: None,
            cache: None,
        })
}

fn ortho_particle_mvp(ortho_w: f32, ortho_h: f32, off_x: f32, off_y: f32) -> [[f32; 4]; 4] {
    let sx = 2.0 / ortho_w.max(1.0);
    let sy = 2.0 / ortho_h.max(1.0);
    [
        [sx, 0.0, 0.0, 0.0],
        [0.0, sy, 0.0, 0.0],
        [0.0, 0.0, 1.0, 0.0],
        [off_x * sx - 1.0, off_y * sy - 1.0, 0.0, 1.0],
    ]
}

fn create_particle_pipeline(
    gpu: &GpuContext,
    shader: &wgpu::ShaderModule,
    layout: &wgpu::PipelineLayout,
    blend: BlendKind,
    fbo_format: wgpu::TextureFormat,
) -> wgpu::RenderPipeline {
    gpu.device
        .create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: Some(&format!("vitrail-scene-particle-{blend:?}")),
            layout: Some(layout),
            vertex: wgpu::VertexState {
                module: shader,
                entry_point: Some("vs_main"),
                buffers: &[Some(ParticleVertex::desc())],
                compilation_options: wgpu::PipelineCompilationOptions::default(),
            },
            fragment: Some(wgpu::FragmentState {
                module: shader,
                entry_point: Some(if matches!(blend, BlendKind::Opaque) {
                    "fs_main"
                } else {
                    "fs_premul"
                }),
                targets: &[Some(wgpu::ColorTargetState {
                    format: fbo_format,
                    blend: blend.to_wgpu(),
                    write_mask: wgpu::ColorWrites::ALL,
                })],
                compilation_options: wgpu::PipelineCompilationOptions::default(),
            }),
            primitive: wgpu::PrimitiveState::default(),
            depth_stencil: None,
            multisample: wgpu::MultisampleState::default(),
            multiview_mask: None,
            cache: None,
        })
}

fn create_present_pipeline(
    gpu: &GpuContext,
    shader: &wgpu::ShaderModule,
    layout: &wgpu::PipelineLayout,
    format: wgpu::TextureFormat,
) -> wgpu::RenderPipeline {
    gpu.device
        .create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: Some("vitrail-scene-present"),
            layout: Some(layout),
            vertex: wgpu::VertexState {
                module: shader,
                entry_point: Some("vs_present"),
                buffers: &[],
                compilation_options: wgpu::PipelineCompilationOptions::default(),
            },
            fragment: Some(wgpu::FragmentState {
                module: shader,
                entry_point: Some("fs_present"),
                targets: &[Some(wgpu::ColorTargetState {
                    format,
                    blend: None,
                    write_mask: wgpu::ColorWrites::ALL,
                })],
                compilation_options: wgpu::PipelineCompilationOptions::default(),
            }),
            primitive: wgpu::PrimitiveState::default(),
            depth_stencil: None,
            multisample: wgpu::MultisampleState::default(),
            multiview_mask: None,
            cache: None,
        })
}

impl SceneWallpaper {
    pub fn from_spec(spec: &WallpaperSpec, video_pool: &SharedVideoPool) -> Result<Self> {
        let WallpaperSpec::Scene {
            path,
            fit,
            align_x,
            align_y,
            properties,
            muted,
            volume,
        } = spec
        else {
            anyhow::bail!("SceneWallpaper requires WallpaperSpec::Scene");
        };

        let vfs = SceneVfs::open(path, None)
            .with_context(|| format!("opening scene VFS for {}", path.display()))?;
        let project_default_properties = vfs
            .read_string("project.json")
            .and_then(|raw| parse_project_properties_str(&raw).ok())
            .map(|defs| default_property_map(&defs))
            .unwrap_or_default();
        let mut effective_properties = project_default_properties.clone();
        effective_properties.extend(properties.iter().map(|(k, v)| (k.clone(), v.clone())));
        let properties = &effective_properties;

        let scene_str = vfs
            .read_scene_json()
            .with_context(|| format!("scene.json not found in {}", path.display()))?;
        let scene: SceneDocument =
            parse_json_lenient(&scene_str).context("parsing scene.json manifest")?;

        let (ortho_width, ortho_height) = scene
            .general
            .orthogonalprojection
            .as_ref()
            .map(|p| (p.width.max(1), p.height.max(1)))
            .unwrap_or((1920, 1080));

        let cache_dir = shader_cache_dir();
        let include_loader = |inc: &str| -> Option<String> {
            let clean = inc.trim().replace('\\', "/");
            vfs.read_string(&format!("shaders/{clean}"))
                .or_else(|| vfs.read_string(&clean))
        };

        let mut raw_textures: HashMap<String, TexImage> = HashMap::new();
        fn load_tex(
            vfs: &SceneVfs,
            raw_textures: &mut HashMap<String, TexImage>,
            tex_ref: &str,
        ) -> Option<String> {
            let vpath = vfs.resolve_texture_path(tex_ref)?;
            if !raw_textures.contains_key(&vpath) {
                match vfs
                    .read_bytes(&vpath)
                    .and_then(|b| TexImage::from_bytes(&b).ok())
                {
                    Some(parsed) => {
                        raw_textures.insert(vpath.clone(), parsed);
                    }
                    None => {
                        warn!(texture = %vpath, "failed to load/parse .tex asset");
                        return None;
                    }
                }
            }
            Some(vpath)
        }

        let mut layers = Vec::new();
        let mut text_layers = Vec::new();
        let mut text_rasterizer: Option<TextRasterizer> = None;
        let mut particles = Vec::new();
        let mut draw_items_with_obj: Vec<(usize, DrawItem)> = Vec::new();
        let mut deferred_compose_layers: Vec<(usize, usize)> = Vec::new();
        let mut effect_fbo_specs: BTreeMap<String, f32> = BTreeMap::new();
        let mut composite_rt_dims: BTreeMap<String, (u32, u32)> = BTreeMap::new();
        let mut isolated_compose_rts: Vec<String> = Vec::new();
        let mut compose_obj_rt: HashMap<usize, String> = HashMap::new();
        let mut composite_rt_by_obj_id: HashMap<i64, Vec<String>> = HashMap::new();
        for o in &scene.objects {
            for eff in &o.effects {
                for ov_p in &eff.passes {
                    for rt_name in ov_p.textures.iter().flatten() {
                        if let Some(rest) = rt_name.strip_prefix("_rt_imageLayerComposite_")
                            && let Some(src_id) =
                                rest.split('_').next().and_then(|s| s.parse::<i64>().ok())
                        {
                            let list = composite_rt_by_obj_id.entry(src_id).or_default();
                            if !list.iter().any(|existing| existing == rt_name) {
                                list.push(rt_name.clone());
                            }
                        }
                    }
                }
            }
        }
        let mut any_shader_uses_pointer = false;
        let mut any_shader_uses_audio = false;
        let mut any_particle_uses_pointer = false;
        let mut any_particle_uses_audio = false;
        let mut compiled_effects_count = 0usize;
        let mut skipped_effects_count = 0usize;
        let mut puppet_count = 0usize;
        let mut solid_count = 0usize;

        let id_to_obj_idx: HashMap<i64, usize> = scene
            .objects
            .iter()
            .enumerate()
            .filter_map(|(i, o)| o.id.map(|id| (id, i)))
            .collect();

        let default_center = [ortho_width as f32 * 0.5, ortho_height as f32 * 0.5, 0.0];
        let mut hierarchy = Vec::with_capacity(scene.objects.len());
        let mut script_layer_inits = Vec::with_capacity(scene.objects.len());
        let mut script_specs: Vec<ScriptBindingSpec> = Vec::new();

        for (idx, obj) in scene.objects.iter().enumerate() {
            // Child objects store a local offset relative to their parent; an omitted `origin`
            // means `(0, 0, 0)` (coincident with parent), NOT the canvas center.
            let default_origin = if obj.parent.is_some() {
                [0.0, 0.0, 0.0]
            } else {
                default_center
            };
            let origin = obj
                .origin
                .value
                .as_deref()
                .map(|s| parse_vec3(s, default_origin))
                .unwrap_or(default_origin);
            let scale = obj
                .scale
                .value
                .as_deref()
                .map(|s| parse_vec3(s, [1.0, 1.0, 1.0]))
                .unwrap_or([1.0, 1.0, 1.0]);
            let angles = obj
                .angles
                .value
                .as_deref()
                .map(|s| parse_vec3(s, [0.0, 0.0, 0.0]))
                .unwrap_or([0.0, 0.0, 0.0]);
            let parallax_depth = obj
                .parallax_depth
                .value
                .as_deref()
                .map(|s| parse_vec2(s, [1.0, 1.0]))
                .unwrap_or([1.0, 1.0]);
            let size_hint = obj
                .size
                .value
                .as_deref()
                .map(|s| parse_vec2(s, [ortho_width as f32, ortho_height as f32]))
                .unwrap_or([ortho_width as f32, ortho_height as f32]);
            let visible_init = obj.visible.resolve(true, properties);
            let alpha_init = obj.alpha.resolve(1.0, properties);
            let color_init = obj.color.resolve_color([1.0, 1.0, 1.0], properties);

            hierarchy.push(ObjectHierarchyNode {
                parent_idx: obj.parent.and_then(|pid| id_to_obj_idx.get(&pid).copied()),
                attachment: obj.attachment.clone(),
                origin,
                scale,
                angles,
                parallax_depth,
                origin_prop: obj.origin.clone(),
                scale_prop: obj.scale.clone(),
                angles_prop: obj.angles.clone(),
                visible_prop: obj.visible.clone(),
                alpha_prop: obj.alpha.clone(),
            });

            script_layer_inits.push(ScriptLayerInit {
                index: idx,
                id: obj.id.unwrap_or(idx as i64),
                name: obj.name.clone().unwrap_or_else(|| format!("layer-{idx}")),
                visible: visible_init,
                alpha: alpha_init,
                origin,
                scale,
                angles,
                size: size_hint,
                color: color_init,
                parallax_depth,
                effect_names: obj
                    .effects
                    .iter()
                    .map(|e| {
                        (
                            e.name.clone().unwrap_or_else(|| e.file.clone()),
                            e.visible.resolve(true, properties),
                        )
                    })
                    .collect(),
                anim_layer_names: obj
                    .animationlayers
                    .iter()
                    .map(|al| {
                        (
                            al.name.clone().unwrap_or_default(),
                            al.rate.resolve(1.0, properties),
                            al.blend.resolve(1.0, properties),
                            al.visible.resolve(true, properties),
                        )
                    })
                    .collect(),
            });

            // Collect SceneScript bindings on this object
            if let Some(src) = &obj.visible.script {
                script_specs.push(ScriptBindingSpec {
                    layer_index: idx,
                    target: ScriptTarget::LayerVisible,
                    source: src.clone(),
                    script_properties: obj.visible.script_properties.clone(),
                    initial_value: ScriptVal::Bool(visible_init),
                });
            }
            if let Some(src) = &obj.alpha.script {
                script_specs.push(ScriptBindingSpec {
                    layer_index: idx,
                    target: ScriptTarget::LayerAlpha,
                    source: src.clone(),
                    script_properties: obj.alpha.script_properties.clone(),
                    initial_value: ScriptVal::Float(alpha_init),
                });
            }
            if let Some(src) = &obj.origin.script {
                script_specs.push(ScriptBindingSpec {
                    layer_index: idx,
                    target: ScriptTarget::LayerOrigin,
                    source: src.clone(),
                    script_properties: obj.origin.script_properties.clone(),
                    initial_value: ScriptVal::Vec3(origin),
                });
            }
            if let Some(src) = &obj.scale.script {
                script_specs.push(ScriptBindingSpec {
                    layer_index: idx,
                    target: ScriptTarget::LayerScale,
                    source: src.clone(),
                    script_properties: obj.scale.script_properties.clone(),
                    initial_value: ScriptVal::Vec3(scale),
                });
            }
            if let Some(src) = &obj.angles.script {
                script_specs.push(ScriptBindingSpec {
                    layer_index: idx,
                    target: ScriptTarget::LayerAngles,
                    source: src.clone(),
                    script_properties: obj.angles.script_properties.clone(),
                    initial_value: ScriptVal::Vec3(angles),
                });
            }
            if let Some(src) = &obj.color.script {
                script_specs.push(ScriptBindingSpec {
                    layer_index: idx,
                    target: ScriptTarget::LayerColor,
                    source: src.clone(),
                    script_properties: obj.color.script_properties.clone(),
                    initial_value: ScriptVal::Vec3(color_init),
                });
            }
            if let Some(txt) = &obj.text
                && let Some(src) = &txt.script
            {
                script_specs.push(ScriptBindingSpec {
                    layer_index: idx,
                    target: ScriptTarget::LayerText,
                    source: src.clone(),
                    script_properties: txt.script_properties.clone(),
                    initial_value: ScriptVal::String(txt.value.clone().unwrap_or_default()),
                });
            }
            for (ei, eff_ov) in obj.effects.iter().enumerate() {
                if let Some(src) = &eff_ov.visible.script {
                    script_specs.push(ScriptBindingSpec {
                        layer_index: idx,
                        target: ScriptTarget::EffectVisible { effect_index: ei },
                        source: src.clone(),
                        script_properties: eff_ov.visible.script_properties.clone(),
                        initial_value: ScriptVal::Bool(eff_ov.visible.resolve(true, properties)),
                    });
                }
                for (pi, p_ov) in eff_ov.passes.iter().enumerate() {
                    for (uname, raw_val) in &p_ov.constantshadervalues {
                        if let Some((src, sprops)) = extract_shader_constant_script(raw_val) {
                            let init_vals = resolve_shader_constant(raw_val, properties)
                                .unwrap_or_else(|| vec![0.0]);
                            script_specs.push(ScriptBindingSpec {
                                layer_index: idx,
                                target: ScriptTarget::EffectConstant {
                                    effect_index: ei,
                                    pass_index: pi,
                                    uniform_name: uname.clone(),
                                },
                                source: src,
                                script_properties: sprops,
                                initial_value: ScriptVal::Floats(init_vals),
                            });
                        }
                    }
                }
            }
            if let Some(io) = &obj.instanceoverride {
                let mut push_part_script =
                    |sv: &vitrail_format::SceneValue<f32>, field: ParticleOverrideField| {
                        if let Some(src) = &sv.script {
                            script_specs.push(ScriptBindingSpec {
                                layer_index: idx,
                                target: ScriptTarget::ParticleOverride { field },
                                source: src.clone(),
                                script_properties: sv.script_properties.clone(),
                                initial_value: ScriptVal::Float(sv.resolve(1.0, properties)),
                            });
                        }
                    };
                push_part_script(&io.rate, ParticleOverrideField::Rate);
                push_part_script(&io.lifetime, ParticleOverrideField::Lifetime);
                push_part_script(&io.alpha, ParticleOverrideField::Alpha);
                push_part_script(&io.count, ParticleOverrideField::Count);
                push_part_script(&io.size, ParticleOverrideField::Size);
                push_part_script(&io.speed, ParticleOverrideField::Speed);
            }

            // 1. Image / Solid / Puppet layers
            if let Some(model_path) = obj.image.as_deref() {
                let Some(model_str) = vfs.read_string(model_path) else {
                    debug!(model = %model_path, "missing image model JSON");
                    continue;
                };
                let Ok(model) = parse_json_lenient::<ModelDocument>(&model_str) else {
                    warn!(model = %model_path, "failed to parse image model JSON");
                    continue;
                };
                let Some(mat_str) = vfs.read_string(&model.material) else {
                    debug!(material = %model.material, "missing material JSON");
                    continue;
                };
                let Ok(material) = parse_json_lenient::<MaterialDocument>(&mat_str) else {
                    warn!(material = %model.material, "failed to parse material JSON");
                    continue;
                };
                let Some(base_pass) = material.passes.first() else {
                    continue;
                };

                let base_tex_ref = base_pass.textures.first().and_then(|t| t.as_deref());
                // Only `models/util/fullscreenlayer.json` (`model.fullscreen == true`) is a
                // fullscreen post-process layer. `models/util/composelayer.json` (and
                // `projectlayer.json`) also reference `_rt_FullFrameBuffer` with
                // `model.fullscreen == false`:
                //   - When `copybackground == Some(false)`, it is an offscreen child-composition
                //     container (e.g. "Media Info", "Scroll Bar"); its `ObjectHierarchyNode` is
                //     already registered so children inherit its transform, and it must NOT read
                //     or overwrite `scene_fbo`.
                //   - When `copybackground != Some(false)` (true or omitted), it is a localized
                //     background-copy compose box bounded by its own `origin`/`size`/`scale`.
                let is_fullscreen_post = model.fullscreen;
                let is_compose_layer = !is_fullscreen_post
                    && (base_pass.shader.eq_ignore_ascii_case("composelayer")
                        || base_tex_ref == Some("_rt_FullFrameBuffer"));
                let is_isolated_compose = is_compose_layer && obj.copybackground == Some(false);
                let mut compose_source_rt: Option<String> = None;
                if is_isolated_compose {
                    let has_children = hierarchy
                        .iter()
                        .enumerate()
                        .any(|(ci, n)| ci != idx && n.parent_idx == Some(idx));
                    if !has_children && obj.effects.is_empty() {
                        continue;
                    }
                    let rt_name = format!("__vitrail_compose_{idx}");
                    composite_rt_dims.entry(rt_name.clone()).or_insert_with(|| {
                        scaled_fbo_dims(ortho_width, ortho_height, MAX_EFFECT_FBO_DIM)
                    });
                    isolated_compose_rts.push(rt_name.clone());
                    compose_obj_rt.insert(idx, rt_name.clone());
                    compose_source_rt = Some(rt_name);
                }
                let is_compose_copy_bg = is_compose_layer && !is_isolated_compose;
                let is_solid = !is_fullscreen_post
                    && !is_compose_layer
                    && (model.solidlayer
                        || base_pass.shader.eq_ignore_ascii_case("flat")
                        || base_tex_ref.is_none());

                let (base_tex_path, img_width, img_height, sprite_frames) = if is_fullscreen_post {
                    (
                        SOLID_WHITE_TEX_KEY.to_string(),
                        ortho_width,
                        ortho_height,
                        Vec::new(),
                    )
                } else if is_compose_layer {
                    (
                        SOLID_WHITE_TEX_KEY.to_string(),
                        if is_isolated_compose {
                            ortho_width
                        } else {
                            model.width.unwrap_or(512.0).max(1.0) as u32
                        },
                        if is_isolated_compose {
                            ortho_height
                        } else {
                            model.height.unwrap_or(512.0).max(1.0) as u32
                        },
                        Vec::new(),
                    )
                } else if is_solid {
                    solid_count += 1;
                    (
                        SOLID_WHITE_TEX_KEY.to_string(),
                        model.width.unwrap_or(100.0).max(1.0) as u32,
                        model.height.unwrap_or(100.0).max(1.0) as u32,
                        Vec::new(),
                    )
                } else {
                    let Some(tex_ref) = base_tex_ref else {
                        continue;
                    };
                    let Some(tex_path) = load_tex(&vfs, &mut raw_textures, tex_ref) else {
                        continue;
                    };
                    let tex_meta = &raw_textures[&tex_path];
                    (
                        tex_path,
                        tex_meta.image_width.max(1),
                        tex_meta.image_height.max(1),
                        tex_meta.spritesheet_frames.clone(),
                    )
                };

                let puppet = model.puppet.as_deref().and_then(|mdl_path| {
                    let bytes = vfs.read_bytes(mdl_path)?;
                    match MdlMesh::from_bytes(&bytes) {
                        Ok(mesh) => {
                            puppet_count += 1;
                            Some(PreparedPuppet {
                                mesh,
                                anim_layers: obj.animationlayers.clone(),
                            })
                        }
                        Err(err) => {
                            warn!(puppet = %mdl_path, %err, "failed to parse puppet MDL mesh");
                            None
                        }
                    }
                });

                let default_size = [
                    model.width.unwrap_or(img_width as f32),
                    model.height.unwrap_or(img_height as f32),
                ];
                let size = obj
                    .size
                    .value
                    .as_deref()
                    .map(|s| parse_vec2(s, default_size))
                    .unwrap_or(default_size);
                if let Some(init) = script_layer_inits.last_mut() {
                    init.size = size;
                }

                // Prepare effect passes for this layer (keep property-bound or scripted effects live-toggleable).
                let mut prepared_effects = Vec::new();
                for (ei, eff_ov) in obj.effects.iter().enumerate() {
                    if eff_ov.visible.user_property.is_none()
                        && eff_ov.visible.script.is_none()
                        && !eff_ov.visible.resolve(true, properties)
                    {
                        continue;
                    }
                    let Some(eff_str) = vfs.read_string(&eff_ov.file) else {
                        skipped_effects_count += 1;
                        continue;
                    };
                    let Ok(eff_doc) = parse_json_lenient::<EffectDocument>(&eff_str) else {
                        skipped_effects_count += 1;
                        continue;
                    };
                    for fbo in &eff_doc.fbos {
                        if !fbo.name.is_empty() {
                            let scale = fbo.scale.max(1.0);
                            effect_fbo_specs
                                .entry(fbo.name.clone())
                                .and_modify(|s| *s = s.min(scale))
                                .or_insert(scale);
                        }
                    }

                    for (pass_i, pass_ref) in eff_doc.passes.iter().enumerate() {
                        let Some(mat_path) = pass_ref.material.as_deref() else {
                            continue;
                        };
                        let Some(eff_mat_str) = vfs.read_string(mat_path) else {
                            skipped_effects_count += 1;
                            continue;
                        };
                        let Ok(eff_mat) = parse_json_lenient::<MaterialDocument>(&eff_mat_str)
                        else {
                            skipped_effects_count += 1;
                            continue;
                        };
                        let Some(mat_pass) = eff_mat.passes.first() else {
                            continue;
                        };

                        let mut combos = mat_pass.combos.clone();
                        let mut constants = mat_pass.constantshadervalues.clone();
                        let mut textures = mat_pass.textures.clone();
                        if let Some(ov_pass) = eff_ov.passes.get(pass_i) {
                            for (k, v) in &ov_pass.combos {
                                combos.insert(k.clone(), *v);
                            }
                            for (k, v) in &ov_pass.constantshadervalues {
                                constants.insert(k.clone(), v.clone());
                            }
                            for (slot, ov_tex) in ov_pass.textures.iter().enumerate() {
                                if slot >= textures.len() {
                                    textures.resize(slot + 1, None);
                                }
                                if ov_tex.is_some() {
                                    textures[slot] = ov_tex.clone();
                                }
                            }
                        }

                        let Some((vert_src, frag_src)) = vfs.read_shader_sources(&mat_pass.shader)
                        else {
                            skipped_effects_count += 1;
                            continue;
                        };

                        // Wallpaper Engine automatically enables `"combo": "MASK"` (and similar
                        // texture-gated combos) whenever the corresponding `textures[slot]` is bound.
                        for (slot, combo_name) in
                            vitrail_shader::preprocess::extract_texture_combos(&vert_src)
                                .into_iter()
                                .chain(vitrail_shader::preprocess::extract_texture_combos(
                                    &frag_src,
                                ))
                        {
                            let is_bound = textures
                                .get(slot)
                                .and_then(Option::as_deref)
                                .is_some_and(|s| !s.trim().is_empty());
                            if is_bound {
                                combos.entry(combo_name).or_insert(1);
                            }
                        }

                        match compile_we_shader_pair(
                            &vert_src,
                            &frag_src,
                            &combos,
                            &include_loader,
                            cache_dir.as_deref(),
                        ) {
                            Ok(program) => {
                                if program.reflection.uses_pointer {
                                    any_shader_uses_pointer = true;
                                }
                                if program.reflection.uses_audio {
                                    any_shader_uses_audio = true;
                                }
                                let max_slot = textures.len().max(
                                    program
                                        .reflection
                                        .textures
                                        .iter()
                                        .map(|tb| tb.slot as usize + 1)
                                        .max()
                                        .unwrap_or(0),
                                );
                                let mut aux_textures = Vec::with_capacity(max_slot);
                                let mut pass_binds: Vec<(usize, String)> = pass_ref
                                    .bind
                                    .iter()
                                    .map(|b| (b.index, b.name.clone()))
                                    .collect();
                                for slot in 0..max_slot {
                                    if slot == 0 {
                                        aux_textures.push(None);
                                    } else {
                                        let explicit_ref =
                                            textures.get(slot).and_then(Option::as_deref);
                                        let default_ref = program
                                            .reflection
                                            .textures
                                            .iter()
                                            .find(|tb| tb.slot as usize == slot)
                                            .and_then(|tb| tb.default_texture.as_deref());
                                        let chosen_ref = explicit_ref.or(default_ref);
                                        if let Some(rt_ref) = chosen_ref
                                            && (rt_ref.eq_ignore_ascii_case("_rt_FullFrameBuffer")
                                                || rt_ref.starts_with("_rt_imageLayerComposite_"))
                                        {
                                            if !pass_binds.iter().any(|(idx, _)| *idx == slot) {
                                                pass_binds.push((slot, rt_ref.to_string()));
                                            }
                                            aux_textures.push(None);
                                        } else {
                                            aux_textures.push(chosen_ref.and_then(|r| {
                                                load_tex(&vfs, &mut raw_textures, r)
                                            }));
                                        }
                                    }
                                }
                                compiled_effects_count += 1;
                                let pass_blend = match mat_pass.blending.as_deref().map(str::trim) {
                                    Some(b)
                                        if !b.is_empty() && !b.eq_ignore_ascii_case("normal") =>
                                    {
                                        BlendKind::from_we_str(Some(b))
                                    }
                                    _ => BlendKind::Opaque,
                                };
                                prepared_effects.push(PreparedEffectPass {
                                    effect_idx: ei,
                                    pass_idx: pass_i,
                                    shader_name: mat_pass.shader.clone(),
                                    program,
                                    constants,
                                    aux_textures,
                                    target: pass_ref.target.clone(),
                                    bind: pass_binds,
                                    visible_prop: eff_ov.visible.clone(),
                                    blend: pass_blend,
                                });
                            }
                            Err(err) => {
                                skipped_effects_count += 1;
                                warn!(
                                    shader = %mat_pass.shader,
                                    error = %err,
                                    "skipping effect pass that failed WGSL compilation"
                                );
                            }
                        }
                    }
                }

                let capture_composite_rts = obj
                    .id
                    .and_then(|id| composite_rt_by_obj_id.get(&id).cloned())
                    .unwrap_or_default();
                for rt_name in &capture_composite_rts {
                    let rw = (size[0] * scale[0].abs()).round().max(1.0) as u32;
                    let rh = (size[1] * scale[1].abs()).round().max(1.0) as u32;
                    composite_rt_dims
                        .entry(rt_name.clone())
                        .or_insert_with(|| scaled_fbo_dims(rw, rh, MAX_EFFECT_FBO_DIM));
                }

                let target_compose_rt = find_ancestor_compose_rt(idx, &hierarchy, &compose_obj_rt);
                let layer_idx = layers.len();
                layers.push(PreparedLayer {
                    obj_idx: idx,
                    name: obj.name.clone().unwrap_or_else(|| format!("layer-{idx}")),
                    base_tex_path,
                    is_fullscreen_post,
                    is_compose_copy_bg,
                    compose_source_rt: compose_source_rt.clone(),
                    target_compose_rt,
                    capture_composite_rts,
                    origin: if is_fullscreen_post {
                        [ortho_width as f32 * 0.5, ortho_height as f32 * 0.5, 0.0]
                    } else {
                        origin
                    },
                    size: if is_fullscreen_post {
                        [ortho_width as f32, ortho_height as f32]
                    } else {
                        size
                    },
                    scale: if is_fullscreen_post {
                        [1.0, 1.0, 1.0]
                    } else {
                        scale
                    },
                    angles_z_rad: if is_fullscreen_post { 0.0 } else { angles[2] },
                    parallax_depth: if is_fullscreen_post {
                        [0.0, 0.0]
                    } else {
                        parallax_depth
                    },
                    alpha_prop: obj.alpha.clone(),
                    color_prop: obj.color.clone(),
                    visible_prop: obj.visible.clone(),
                    blend: BlendKind::from_we(base_pass.blending.as_deref(), obj.color_blend_mode),
                    cull_mode: crate::scene3d::parse_cull_mode(base_pass.cullmode.as_deref()),
                    effects: prepared_effects,
                    sprite_frames,
                    sprite_time: 0.0,
                    sprite_idx: 0,
                    puppet,
                });
                if compose_source_rt.is_some() {
                    deferred_compose_layers.push((idx, layer_idx));
                } else {
                    draw_items_with_obj.push((idx, DrawItem::ImageLayer(layer_idx)));
                }
                continue;
            }

            // 1b. Text layers (rasterized via cosmic-text)
            if obj.image.is_none()
                && let Some(text_prop) = &obj.text
            {
                let rast = text_rasterizer.get_or_insert_with(TextRasterizer::new);
                if let Some(font_path) = obj.font.as_deref()
                    && let Some(font_bytes) = vfs.read_bytes(font_path)
                {
                    rast.register_vfs_font(font_path, font_bytes.into_owned());
                }

                let initial_text = text_prop.resolve_string("", properties);
                let pointsize = obj.pointsize.resolve(32.0, properties);
                let bg_color = obj
                    .backgroundcolor
                    .resolve_color([0.0, 0.0, 0.0], properties);
                let drop_shadow =
                    obj.parsed_dropshadow()
                        .filter(|ds| ds.enabled)
                        .map(|ds| TextDropShadow {
                            alpha: ds.alpha.resolve(0.75, properties),
                            color: ds.color.resolve_color([0.0, 0.0, 0.0], properties),
                            distance: ds.distance.resolve(2.0, properties),
                            direction_deg: ds.direction.resolve(45.0, properties),
                        });
                let padding = obj.padding.resolve(0.0, properties);
                let limit_width = obj.limitwidth.resolve(false, properties);
                let max_width_val = obj.maxwidth.resolve(0.0, properties);
                let limit_rows = obj.limitrows.resolve(false, properties);
                let max_rows_val = obj.maxrows.resolve(0.0, properties).max(0.0).round() as u32;
                let opaque_background = obj.opaquebackground.resolve(false, properties);
                let style = TextLayerStyle {
                    font: obj.font.clone(),
                    pointsize,
                    horizontal_align: TextHAlign::from_str_opt(obj.horizontalalign.as_deref()),
                    vertical_align: TextVAlign::from_str_opt(obj.verticalalign.as_deref()),
                    padding,
                    max_width: (limit_width && max_width_val > 1.0).then_some(max_width_val),
                    max_rows: (limit_rows && max_rows_val > 0).then_some(max_rows_val),
                    opaque_background,
                    background_color: bg_color,
                    drop_shadow,
                };

                let raw_size = parse_vec2(&obj.size.resolve_string("0 0", properties), [0.0, 0.0]);
                let auto_size = raw_size[0] <= 1.0 || raw_size[1] <= 1.0;
                let current_rgba = rast.rasterize(&initial_text, &style, raw_size);
                let layer_size = if auto_size {
                    [current_rgba.width as f32, current_rgba.height as f32]
                } else {
                    raw_size
                };

                let pivot_off = alignment_pivot_offset(obj.alignment.as_deref(), layer_size, scale);
                let mut text_origin = origin;
                text_origin[0] += pivot_off[0];
                text_origin[1] += pivot_off[1];

                // Compile any effects attached to the text layer (matching image layers).
                let mut text_effects = Vec::new();
                for (ei, eff_ov) in obj.effects.iter().enumerate() {
                    if eff_ov.visible.user_property.is_none()
                        && eff_ov.visible.script.is_none()
                        && !eff_ov.visible.resolve(true, properties)
                    {
                        continue;
                    }
                    let Some(eff_str) = vfs.read_string(&eff_ov.file) else {
                        skipped_effects_count += 1;
                        continue;
                    };
                    let Ok(eff_doc) = parse_json_lenient::<EffectDocument>(&eff_str) else {
                        skipped_effects_count += 1;
                        continue;
                    };
                    for fbo in &eff_doc.fbos {
                        if !fbo.name.is_empty() {
                            let s = fbo.scale.max(1.0);
                            effect_fbo_specs
                                .entry(fbo.name.clone())
                                .and_modify(|cur| *cur = cur.min(s))
                                .or_insert(s);
                        }
                    }
                    for (pass_i, pass_ref) in eff_doc.passes.iter().enumerate() {
                        let Some(mat_path) = pass_ref.material.as_deref() else {
                            continue;
                        };
                        let Some(mat_str) = vfs.read_string(mat_path) else {
                            skipped_effects_count += 1;
                            continue;
                        };
                        let Ok(mat_doc) = parse_json_lenient::<MaterialDocument>(&mat_str) else {
                            skipped_effects_count += 1;
                            continue;
                        };
                        let Some(mat_pass) = mat_doc.passes.first() else {
                            continue;
                        };
                        let mut combos = mat_pass.combos.clone();
                        let mut constants = mat_pass.constantshadervalues.clone();
                        if let Some(ov_pass) = eff_ov.passes.get(pass_i) {
                            for (k, v) in &ov_pass.combos {
                                combos.insert(k.clone(), *v);
                            }
                            for (k, v) in &ov_pass.constantshadervalues {
                                constants.insert(k.clone(), v.clone());
                            }
                        }
                        let Some((vert_src, frag_src)) = vfs.read_shader_sources(&mat_pass.shader)
                        else {
                            skipped_effects_count += 1;
                            continue;
                        };
                        match compile_we_shader_pair(
                            &vert_src,
                            &frag_src,
                            &combos,
                            &|inc| vfs.read_string(inc),
                            cache_dir.as_deref(),
                        ) {
                            Ok(program) => {
                                if program.reflection.uses_pointer {
                                    any_shader_uses_pointer = true;
                                }
                                if program.reflection.uses_audio {
                                    any_shader_uses_audio = true;
                                }
                                compiled_effects_count += 1;
                                text_effects.push(PreparedEffectPass {
                                    effect_idx: ei,
                                    pass_idx: pass_i,
                                    shader_name: mat_pass.shader.clone(),
                                    program,
                                    constants,
                                    aux_textures: Vec::new(),
                                    target: pass_ref.target.clone(),
                                    bind: pass_ref
                                        .bind
                                        .iter()
                                        .map(|b| (b.index, b.name.clone()))
                                        .collect(),
                                    visible_prop: eff_ov.visible.clone(),
                                    blend: BlendKind::Opaque,
                                });
                            }
                            Err(_) => {
                                skipped_effects_count += 1;
                            }
                        }
                    }
                }

                let tex_key = format!("__vitrail_text_{idx}__");
                let layer_idx = layers.len();
                layers.push(PreparedLayer {
                    obj_idx: idx,
                    name: obj.name.clone().unwrap_or_else(|| format!("text-{idx}")),
                    base_tex_path: tex_key.clone(),
                    is_fullscreen_post: false,
                    is_compose_copy_bg: false,
                    compose_source_rt: None,
                    target_compose_rt: find_ancestor_compose_rt(idx, &hierarchy, &compose_obj_rt),
                    capture_composite_rts: Vec::new(),
                    origin: text_origin,
                    size: layer_size,
                    scale,
                    angles_z_rad: angles[2],
                    parallax_depth,
                    alpha_prop: obj.alpha.clone(),
                    color_prop: obj.color.clone(),
                    visible_prop: obj.visible.clone(),
                    blend: BlendKind::Translucent,
                    cull_mode: None,
                    effects: text_effects,
                    sprite_frames: Vec::new(),
                    sprite_time: 0.0,
                    sprite_idx: 0,
                    puppet: None,
                });
                draw_items_with_obj.push((idx, DrawItem::ImageLayer(layer_idx)));
                text_layers.push(PreparedTextLayer {
                    obj_idx: idx,
                    layer_idx,
                    tex_key,
                    text_prop: text_prop.clone(),
                    style,
                    auto_size,
                    last_text: initial_text,
                    current_rgba,
                    dirty: false,
                });
                continue;
            }

            // 2. Particle systems (with recursive children sub-emitters)
            if let Some(particle_path) = obj.particle.as_deref() {
                let mut queue: Vec<(String, [f32; 3], u8)> =
                    vec![(particle_path.to_string(), [0.0, 0.0, 0.0], 0)];
                let mut sub_seed = (idx as u64 + 1).wrapping_mul(0x9e37_79b9_7f4a_7c15);
                while let Some((p_path, child_off, depth)) = queue.pop() {
                    let Some(p_str) = vfs.read_string(&p_path) else {
                        debug!(particle = %p_path, "missing particle JSON");
                        continue;
                    };
                    let Ok(p_doc) = ParticleDocument::from_json_str(&p_str) else {
                        warn!(particle = %p_path, "failed to parse particle JSON");
                        continue;
                    };

                    if depth < 2 {
                        for child in &p_doc.children {
                            queue.push((
                                child.name.clone(),
                                [
                                    child_off[0] + child.origin[0],
                                    child_off[1] + child.origin[1],
                                    child_off[2] + child.origin[2],
                                ],
                                depth + 1,
                            ));
                        }
                    }

                    let (tex_path, sprite_frames, atlas_size, blend) = if let Some(mat_str) =
                        vfs.read_string(&p_doc.material)
                        && let Ok(mat) = parse_json_lenient::<MaterialDocument>(&mat_str)
                        && let Some(pass) = mat.passes.first()
                    {
                        let blend = BlendKind::from_we_str(pass.blending.as_deref());
                        if let Some(tex_ref) = pass.textures.first().and_then(|t| t.as_deref())
                            && let Some(tp) = load_tex(&vfs, &mut raw_textures, tex_ref)
                        {
                            let meta = &raw_textures[&tp];
                            (
                                tp,
                                meta.spritesheet_frames.clone(),
                                [meta.texture_width.max(1), meta.texture_height.max(1)],
                                blend,
                            )
                        } else {
                            (
                                PARTICLE_GLOW_TEX_KEY.to_string(),
                                Vec::new(),
                                [64, 64],
                                blend,
                            )
                        }
                    } else {
                        (
                            PARTICLE_GLOW_TEX_KEY.to_string(),
                            Vec::new(),
                            [64, 64],
                            BlendKind::Additive,
                        )
                    };

                    let init_ov = resolve_particle_overrides(
                        obj.instanceoverride.as_ref(),
                        properties,
                        None,
                        idx,
                    );
                    sub_seed = sub_seed.wrapping_add(1337);
                    let sys = ParticleSystemInstance::new(p_doc, sub_seed, init_ov);
                    if sys.uses_pointer() {
                        any_particle_uses_pointer = true;
                    }
                    if sys.uses_audio() {
                        any_particle_uses_audio = true;
                    }

                    let p_idx = particles.len();
                    particles.push(PreparedParticleLayer {
                        obj_idx: idx,
                        name: obj
                            .name
                            .clone()
                            .unwrap_or_else(|| format!("particle-{idx}")),
                        origin,
                        child_offset: child_off,
                        scale,
                        parallax_depth,
                        alpha_prop: obj.alpha.clone(),
                        color_prop: obj.color.clone(),
                        visible_prop: obj.visible.clone(),
                        instance_override: obj.instanceoverride.clone(),
                        tex_path,
                        target_compose_rt: find_ancestor_compose_rt(
                            idx,
                            &hierarchy,
                            &compose_obj_rt,
                        ),
                        sprite_frames,
                        atlas_size,
                        blend,
                        system: sys,
                    });
                    draw_items_with_obj.push((idx, DrawItem::ParticleLayer(p_idx)));
                }
            }
        }

        // Insert isolated `composelayer` (`copybackground: false`) items immediately after their
        // last descendant in draw order so child layers render into the isolated FBO first.
        for (compose_obj_idx, layer_idx) in deferred_compose_layers {
            let last_desc_pos = draw_items_with_obj.iter().rposition(|(child_obj_idx, _)| {
                is_descendant_of(*child_obj_idx, compose_obj_idx, &hierarchy)
            });
            let insert_at = last_desc_pos
                .map(|p| p + 1)
                .unwrap_or(draw_items_with_obj.len());
            draw_items_with_obj.insert(
                insert_at,
                (compose_obj_idx, DrawItem::ImageLayer(layer_idx)),
            );
        }
        let draw_order: Vec<DrawItem> = draw_items_with_obj
            .into_iter()
            .map(|(_, item)| item)
            .collect();

        let script_engine = if !script_specs.is_empty() {
            match SceneScriptEngine::new(
                [ortho_width as f32, ortho_height as f32],
                &script_layer_inits,
                &script_specs,
                properties,
            ) {
                Ok(mut eng) if eng.has_bindings() => {
                    if let Some(scheme) = resolve_scheme_color(properties) {
                        eng.set_color_scheme(scheme);
                    }
                    Some(eng)
                }
                Ok(_) => None,
                Err(err) => {
                    warn!(%err, "failed to initialize SceneScript engine");
                    None
                }
            }
        } else {
            None
        };

        let mut sound_layers = Vec::new();
        let mut sound_track_specs = Vec::new();
        for obj in &scene.objects {
            let paths = obj.sound_paths();
            if paths.is_empty() {
                continue;
            }
            let cached_files: Vec<PathBuf> = paths
                .iter()
                .filter_map(|p| cache_scene_audio_asset(&vfs, p))
                .collect();
            if cached_files.is_empty() {
                continue;
            }
            let initial_gain = resolve_sound_layer_gain(&obj.visible, &obj.volume, properties);
            sound_layers.push(PreparedSoundLayer {
                visible: obj.visible.clone(),
                volume: obj.volume.clone(),
            });
            sound_track_specs.push(SceneSoundTrackSpec {
                name: obj
                    .name
                    .clone()
                    .unwrap_or_else(|| format!("sound-{}", sound_layers.len())),
                files: cached_files,
                mode: SoundPlaybackMode::parse(obj.playbackmode.as_deref()),
                min_time: obj.mintime.max(0.0),
                max_time: obj.maxtime.max(obj.mintime.max(0.0)),
                start_silent: obj.startsilent,
                initial_gain,
            });
        }
        let sound_lease =
            video_pool
                .scene_audio()
                .acquire(path, sound_track_specs, *muted, *volume);

        info!(
            path = %path.display(),
            ortho = ?(ortho_width, ortho_height),
            layers = layers.len(),
            solid_layers = solid_count,
            puppets = puppet_count,
            particles = particles.len(),
            sounds = sound_layers.len(),
            scripts = script_specs.len(),
            textures = raw_textures.len(),
            effects_ok = compiled_effects_count,
            effects_skipped = skipped_effects_count,
            audio_reactive = any_shader_uses_audio || any_particle_uses_audio || script_engine.as_ref().is_some_and(|e| e.uses_audio()),
            parallax = scene.general.cameraparallax.resolve(false, properties),
            "loaded Wallpaper Engine scene"
        );

        Ok(Self {
            path: path.clone(),
            fit: *fit,
            align_x: align_x.clamp(0.0, 1.0),
            align_y: align_y.clamp(0.0, 1.0),
            muted: *muted,
            volume: volume.clamp(0.0, 1.0),
            project_default_properties,
            properties: effective_properties,
            video_pool: video_pool.clone(),
            scene,
            ortho_width,
            ortho_height,
            hierarchy,
            layers,
            text_layers,
            text_rasterizer,
            particles,
            draw_order,
            sound_layers,
            sound_lease,
            raw_textures,
            effect_fbo_specs,
            composite_rt_dims,
            isolated_compose_rts,
            any_shader_uses_pointer,
            any_shader_uses_audio,
            any_particle_uses_pointer,
            any_particle_uses_audio,
            script_engine,
            audio_monitor: DemandAudioMonitor::new(),
            latest_audio: AudioSpectrumFrame::default(),
            elapsed_secs: 0.0,
            last_dt_secs: 1.0 / 60.0,
            last_surface_size: [ortho_width, ortho_height],
            pointer_target: [0.5, 0.5],
            pointer_smoothed: [0.5, 0.5],
            paused: false,
            span_region: None,
            dynamic_script_layers: HashMap::new(),
            gpu: None,
        })
    }

    fn refresh_text_layers(&mut self) {
        let Some(rast) = &mut self.text_rasterizer else {
            return;
        };
        let script_layers = self.script_engine.as_ref().map(|e| &e.last_output().layers);
        for tl in &mut self.text_layers {
            let next_text = script_layers
                .and_then(|ls| ls.get(tl.obj_idx))
                .and_then(|l| l.text.as_deref())
                .map(ToString::to_string)
                .unwrap_or_else(|| tl.text_prop.resolve_string("", &self.properties));
            if next_text == tl.last_text {
                continue;
            }
            let target_size = if tl.auto_size {
                [0.0, 0.0]
            } else {
                self.layers[tl.layer_idx].size
            };
            let next_rgba = rast.rasterize(&next_text, &tl.style, target_size);
            if tl.auto_size {
                self.layers[tl.layer_idx].size = [next_rgba.width as f32, next_rgba.height as f32];
            }
            tl.last_text = next_text;
            tl.current_rgba = next_rgba;
            tl.dirty = true;
        }
    }

    fn flush_dirty_text_layers(&mut self, gpu: &GpuContext) {
        let Some(state) = &mut self.gpu else {
            return;
        };
        for tl in &mut self.text_layers {
            if !tl.dirty {
                continue;
            }
            let w = tl.current_rgba.width.max(1);
            let h = tl.current_rgba.height.max(1);
            if let Some(entry) = state.textures.get_mut(&tl.tex_key)
                && entry.tex_width == w
                && entry.tex_height == h
            {
                gpu.queue.write_texture(
                    wgpu::TexelCopyTextureInfo {
                        texture: &entry.shared.texture,
                        mip_level: 0,
                        origin: wgpu::Origin3d::ZERO,
                        aspect: wgpu::TextureAspect::All,
                    },
                    &tl.current_rgba.rgba,
                    wgpu::TexelCopyBufferLayout {
                        offset: 0,
                        bytes_per_row: Some(4 * w),
                        rows_per_image: Some(h),
                    },
                    wgpu::Extent3d {
                        width: w,
                        height: h,
                        depth_or_array_layers: 1,
                    },
                );
            } else {
                let tex = upload_rgba8_texture(gpu, &tl.tex_key, w, h, &tl.current_rgba.rgba);
                state.textures.insert(
                    tl.tex_key.clone(),
                    GpuTexEntry::from_parts(tex, w, h, w, h, 0, true, false, None),
                );
            }
            tl.dirty = false;
        }
    }

    fn ensure_gpu(&mut self, gpu: &GpuContext, target_format: wgpu::TextureFormat) {
        if let Some(state) = &mut self.gpu {
            if state.present_format != target_format {
                let shader = gpu
                    .device
                    .create_shader_module(wgpu::ShaderModuleDescriptor {
                        label: Some("vitrail-scene-blit-shader"),
                        source: wgpu::ShaderSource::Wgsl(SCENE_BLIT_WGSL.into()),
                    });
                let layout = gpu
                    .device
                    .create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
                        label: Some("vitrail-scene-present-layout"),
                        bind_group_layouts: &[Some(&state.present_bgl)],
                        immediate_size: 0,
                    });
                state.present_pipeline =
                    create_present_pipeline(gpu, &shader, &layout, target_format);
                state.present_format = target_format;
            }
            return;
        }

        let unit_verts = [
            SceneVertex {
                position: [-0.5, -0.5, 0.0],
                tex_coord: [0.0, 1.0],
            },
            SceneVertex {
                position: [0.5, -0.5, 0.0],
                tex_coord: [1.0, 1.0],
            },
            SceneVertex {
                position: [0.5, 0.5, 0.0],
                tex_coord: [1.0, 0.0],
            },
            SceneVertex {
                position: [-0.5, 0.5, 0.0],
                tex_coord: [0.0, 0.0],
            },
        ];
        let ndc_verts = [
            SceneVertex {
                position: [-1.0, -1.0, 0.0],
                tex_coord: [0.0, 1.0],
            },
            SceneVertex {
                position: [1.0, -1.0, 0.0],
                tex_coord: [1.0, 1.0],
            },
            SceneVertex {
                position: [1.0, 1.0, 0.0],
                tex_coord: [1.0, 0.0],
            },
            SceneVertex {
                position: [-1.0, 1.0, 0.0],
                tex_coord: [0.0, 0.0],
            },
        ];
        let indices: [u16; 6] = [0, 1, 2, 0, 2, 3];

        let quad_vb = gpu.device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("vitrail-scene-quad-vb"),
            size: std::mem::size_of_val(&unit_verts) as u64,
            usage: wgpu::BufferUsages::VERTEX | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        gpu.queue
            .write_buffer(&quad_vb, 0, bytemuck::cast_slice(&unit_verts));

        let ndc_vb = gpu.device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("vitrail-scene-ndc-vb"),
            size: std::mem::size_of_val(&ndc_verts) as u64,
            usage: wgpu::BufferUsages::VERTEX | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        gpu.queue
            .write_buffer(&ndc_vb, 0, bytemuck::cast_slice(&ndc_verts));

        let quad_ib = gpu.device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("vitrail-scene-quad-ib"),
            size: std::mem::size_of_val(&indices) as u64,
            usage: wgpu::BufferUsages::INDEX | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        gpu.queue
            .write_buffer(&quad_ib, 0, bytemuck::cast_slice(&indices));

        let shader = gpu
            .device
            .create_shader_module(wgpu::ShaderModuleDescriptor {
                label: Some("vitrail-scene-blit-shader"),
                source: wgpu::ShaderSource::Wgsl(SCENE_BLIT_WGSL.into()),
            });

        let quad_bgl = gpu
            .device
            .create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
                label: Some("vitrail-scene-quad-bgl"),
                entries: &[
                    wgpu::BindGroupLayoutEntry {
                        binding: 0,
                        visibility: wgpu::ShaderStages::VERTEX_FRAGMENT,
                        ty: wgpu::BindingType::Buffer {
                            ty: wgpu::BufferBindingType::Uniform,
                            has_dynamic_offset: true,
                            min_binding_size: std::num::NonZeroU64::new(std::mem::size_of::<
                                QuadUniforms,
                            >(
                            )
                                as u64),
                        },
                        count: None,
                    },
                    wgpu::BindGroupLayoutEntry {
                        binding: 1,
                        visibility: wgpu::ShaderStages::FRAGMENT,
                        ty: wgpu::BindingType::Texture {
                            sample_type: wgpu::TextureSampleType::Float { filterable: true },
                            view_dimension: wgpu::TextureViewDimension::D2,
                            multisampled: false,
                        },
                        count: None,
                    },
                    wgpu::BindGroupLayoutEntry {
                        binding: 2,
                        visibility: wgpu::ShaderStages::FRAGMENT,
                        ty: wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Filtering),
                        count: None,
                    },
                ],
            });

        let quad_layout = gpu
            .device
            .create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
                label: Some("vitrail-scene-quad-layout"),
                bind_group_layouts: &[Some(&quad_bgl)],
                immediate_size: 0,
            });

        let hdr_env = std::env::var("VITRAIL_HDR_FBO")
            .is_ok_and(|v| v == "1" || v.eq_ignore_ascii_case("true"));
        let bloom_enabled = self.scene.general.bloom.resolve(false, &self.properties);
        let fbo_format = if bloom_enabled || hdr_env {
            wgpu::TextureFormat::Rgba16Float
        } else {
            wgpu::TextureFormat::Rgba8Unorm
        };

        let mut quad_pipelines = HashMap::new();
        for blend in [
            BlendKind::Translucent,
            BlendKind::Additive,
            BlendKind::Screen,
            BlendKind::Lighten,
            BlendKind::Multiply,
            BlendKind::Opaque,
        ] {
            quad_pipelines.insert(
                blend,
                create_quad_pipeline(gpu, &shader, &quad_layout, blend, fbo_format),
            );
        }

        let quad_uniform_buf = gpu.device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("vitrail-scene-quad-ubo"),
            size: QUAD_UBO_STRIDE * MAX_QUAD_DRAWS as u64,
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });

        let present_bgl = gpu
            .device
            .create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
                label: Some("vitrail-scene-present-bgl"),
                entries: &[
                    wgpu::BindGroupLayoutEntry {
                        binding: 0,
                        visibility: wgpu::ShaderStages::FRAGMENT,
                        ty: wgpu::BindingType::Buffer {
                            ty: wgpu::BufferBindingType::Uniform,
                            has_dynamic_offset: false,
                            min_binding_size: None,
                        },
                        count: None,
                    },
                    wgpu::BindGroupLayoutEntry {
                        binding: 1,
                        visibility: wgpu::ShaderStages::FRAGMENT,
                        ty: wgpu::BindingType::Texture {
                            sample_type: wgpu::TextureSampleType::Float { filterable: true },
                            view_dimension: wgpu::TextureViewDimension::D2,
                            multisampled: false,
                        },
                        count: None,
                    },
                    wgpu::BindGroupLayoutEntry {
                        binding: 2,
                        visibility: wgpu::ShaderStages::FRAGMENT,
                        ty: wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Filtering),
                        count: None,
                    },
                    wgpu::BindGroupLayoutEntry {
                        binding: 3,
                        visibility: wgpu::ShaderStages::FRAGMENT,
                        ty: wgpu::BindingType::Texture {
                            sample_type: wgpu::TextureSampleType::Float { filterable: true },
                            view_dimension: wgpu::TextureViewDimension::D2,
                            multisampled: false,
                        },
                        count: None,
                    },
                ],
            });
        let present_layout = gpu
            .device
            .create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
                label: Some("vitrail-scene-present-layout"),
                bind_group_layouts: &[Some(&present_bgl)],
                immediate_size: 0,
            });
        let present_pipeline =
            create_present_pipeline(gpu, &shader, &present_layout, target_format);
        let present_uniform_buf = gpu.device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("vitrail-scene-present-ubo"),
            size: std::mem::size_of::<PresentUniforms>() as u64,
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });

        let bloom_bgl = gpu
            .device
            .create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
                label: Some("vitrail-scene-bloom-bgl"),
                entries: &[
                    wgpu::BindGroupLayoutEntry {
                        binding: 0,
                        visibility: wgpu::ShaderStages::FRAGMENT,
                        ty: wgpu::BindingType::Buffer {
                            ty: wgpu::BufferBindingType::Uniform,
                            has_dynamic_offset: true,
                            min_binding_size: std::num::NonZeroU64::new(std::mem::size_of::<
                                BloomUniforms,
                            >(
                            )
                                as u64),
                        },
                        count: None,
                    },
                    wgpu::BindGroupLayoutEntry {
                        binding: 1,
                        visibility: wgpu::ShaderStages::FRAGMENT,
                        ty: wgpu::BindingType::Texture {
                            sample_type: wgpu::TextureSampleType::Float { filterable: true },
                            view_dimension: wgpu::TextureViewDimension::D2,
                            multisampled: false,
                        },
                        count: None,
                    },
                    wgpu::BindGroupLayoutEntry {
                        binding: 2,
                        visibility: wgpu::ShaderStages::FRAGMENT,
                        ty: wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Filtering),
                        count: None,
                    },
                ],
            });
        let bloom_layout = gpu
            .device
            .create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
                label: Some("vitrail-scene-bloom-layout"),
                bind_group_layouts: &[Some(&bloom_bgl)],
                immediate_size: 0,
            });
        let create_bloom_pipe = |label: &str, entry: &str| {
            gpu.device
                .create_render_pipeline(&wgpu::RenderPipelineDescriptor {
                    label: Some(label),
                    layout: Some(&bloom_layout),
                    vertex: wgpu::VertexState {
                        module: &shader,
                        entry_point: Some("vs_present"),
                        buffers: &[],
                        compilation_options: wgpu::PipelineCompilationOptions::default(),
                    },
                    fragment: Some(wgpu::FragmentState {
                        module: &shader,
                        entry_point: Some(entry),
                        targets: &[Some(wgpu::ColorTargetState {
                            format: wgpu::TextureFormat::Rgba16Float,
                            blend: None,
                            write_mask: wgpu::ColorWrites::ALL,
                        })],
                        compilation_options: wgpu::PipelineCompilationOptions::default(),
                    }),
                    primitive: wgpu::PrimitiveState::default(),
                    depth_stencil: None,
                    multisample: wgpu::MultisampleState::default(),
                    multiview_mask: None,
                    cache: None,
                })
        };
        let bloom_extract_pipeline =
            create_bloom_pipe("vitrail-scene-bloom-extract", "fs_bloom_extract");
        let bloom_blur_pipeline = create_bloom_pipe("vitrail-scene-bloom-blur", "fs_bloom_blur");
        let bloom_uniform_buf = gpu.device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("vitrail-scene-bloom-ubo"),
            size: QUAD_UBO_STRIDE * 3,
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });

        let sampler_linear_repeat = gpu.device.create_sampler(&wgpu::SamplerDescriptor {
            label: Some("vitrail-scene-linear-repeat"),
            address_mode_u: wgpu::AddressMode::Repeat,
            address_mode_v: wgpu::AddressMode::Repeat,
            mag_filter: wgpu::FilterMode::Linear,
            min_filter: wgpu::FilterMode::Linear,
            mipmap_filter: wgpu::MipmapFilterMode::Linear,
            ..Default::default()
        });
        let sampler_linear_clamp = gpu.device.create_sampler(&wgpu::SamplerDescriptor {
            label: Some("vitrail-scene-linear-clamp"),
            address_mode_u: wgpu::AddressMode::ClampToEdge,
            address_mode_v: wgpu::AddressMode::ClampToEdge,
            mag_filter: wgpu::FilterMode::Linear,
            min_filter: wgpu::FilterMode::Linear,
            mipmap_filter: wgpu::MipmapFilterMode::Linear,
            ..Default::default()
        });
        let sampler_nearest_clamp = gpu.device.create_sampler(&wgpu::SamplerDescriptor {
            label: Some("vitrail-scene-nearest-clamp"),
            address_mode_u: wgpu::AddressMode::ClampToEdge,
            address_mode_v: wgpu::AddressMode::ClampToEdge,
            mag_filter: wgpu::FilterMode::Nearest,
            min_filter: wgpu::FilterMode::Nearest,
            ..Default::default()
        });

        let fallback_white_tex = upload_rgba8_texture(
            gpu,
            "vitrail-scene-fallback-white",
            1,
            1,
            &[255, 255, 255, 255],
        );
        let fallback_white_view =
            fallback_white_tex.create_view(&wgpu::TextureViewDescriptor::default());
        let fallback_black_tex =
            upload_rgba8_texture(gpu, "vitrail-scene-fallback-black", 1, 1, &[0, 0, 0, 255]);
        let fallback_black_view =
            fallback_black_tex.create_view(&wgpu::TextureViewDescriptor::default());

        let mut textures = HashMap::new();
        // Built-in sentinel textures for solidlayer and procedural soft particle glow
        {
            let solid_tex = upload_rgba8_texture(
                gpu,
                "vitrail-scene-solid-white",
                1,
                1,
                &[255, 255, 255, 255],
            );
            textures.insert(
                SOLID_WHITE_TEX_KEY.to_string(),
                GpuTexEntry::from_parts(solid_tex, 1, 1, 1, 1, 0, true, false, None),
            );

            let glow_rgba = generate_soft_radial_glow_rgba(64);
            let glow_tex =
                upload_rgba8_texture(gpu, "vitrail-scene-particle-glow", 64, 64, &glow_rgba);
            textures.insert(
                PARTICLE_GLOW_TEX_KEY.to_string(),
                GpuTexEntry::from_parts(glow_tex, 64, 64, 64, 64, 0, true, false, None),
            );
        }
        let mut pending_upload_bytes: usize = 0;
        for (vpath, tex_img) in &self.raw_textures {
            let is_cacheable = !matches!(tex_img.payload, TexPayload::EmbeddedMp4(_));
            if is_cacheable && let Some(shared) = gpu.get_cached_scene_texture(&self.path, vpath) {
                textures.insert(vpath.clone(), GpuTexEntry::from_shared(shared, None));
                continue;
            }
            match upload_tex_image(gpu, vpath, tex_img, &self.video_pool) {
                Ok((entry, uploaded_bytes)) => {
                    if is_cacheable {
                        gpu.cache_scene_texture(self.path.clone(), vpath.clone(), &entry.shared);
                    }
                    textures.insert(vpath.clone(), entry);
                    pending_upload_bytes += uploaded_bytes;
                    if pending_upload_bytes >= TEXTURE_UPLOAD_FLUSH_BYTES {
                        gpu.queue.submit([]);
                        let _ = gpu.device.poll(wgpu::PollType::wait_indefinitely());
                        pending_upload_bytes = 0;
                    }
                }
                Err(err) => {
                    warn!(texture = %vpath, %err, "failed to upload scene texture to GPU");
                }
            }
        }
        if pending_upload_bytes > 0 {
            gpu.queue.submit([]);
            let _ = gpu.device.poll(wgpu::PollType::wait_indefinitely());
        }
        for tl in &mut self.text_layers {
            let tex = upload_rgba8_texture(
                gpu,
                &tl.tex_key,
                tl.current_rgba.width,
                tl.current_rgba.height,
                &tl.current_rgba.rgba,
            );
            textures.insert(
                tl.tex_key.clone(),
                GpuTexEntry::from_parts(
                    tex,
                    tl.current_rgba.width,
                    tl.current_rgba.height,
                    tl.current_rgba.width,
                    tl.current_rgba.height,
                    0,
                    true,
                    false,
                    None,
                ),
            );
            tl.dirty = false;
        }

        // Particle shader & pipelines
        let particle_shader = gpu
            .device
            .create_shader_module(wgpu::ShaderModuleDescriptor {
                label: Some("vitrail-scene-particle-shader"),
                source: wgpu::ShaderSource::Wgsl(PARTICLE_WGSL.into()),
            });
        let particle_u_bgl =
            gpu.device
                .create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
                    label: Some("vitrail-scene-particle-u-bgl"),
                    entries: &[wgpu::BindGroupLayoutEntry {
                        binding: 0,
                        visibility: wgpu::ShaderStages::VERTEX_FRAGMENT,
                        ty: wgpu::BindingType::Buffer {
                            ty: wgpu::BufferBindingType::Uniform,
                            has_dynamic_offset: true,
                            min_binding_size: std::num::NonZeroU64::new(std::mem::size_of::<
                                ParticleUniforms,
                            >(
                            )
                                as u64),
                        },
                        count: None,
                    }],
                });
        let particle_t_bgl =
            gpu.device
                .create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
                    label: Some("vitrail-scene-particle-t-bgl"),
                    entries: &[
                        wgpu::BindGroupLayoutEntry {
                            binding: 0,
                            visibility: wgpu::ShaderStages::FRAGMENT,
                            ty: wgpu::BindingType::Texture {
                                sample_type: wgpu::TextureSampleType::Float { filterable: true },
                                view_dimension: wgpu::TextureViewDimension::D2,
                                multisampled: false,
                            },
                            count: None,
                        },
                        wgpu::BindGroupLayoutEntry {
                            binding: 1,
                            visibility: wgpu::ShaderStages::FRAGMENT,
                            ty: wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Filtering),
                            count: None,
                        },
                    ],
                });
        let particle_layout = gpu
            .device
            .create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
                label: Some("vitrail-scene-particle-layout"),
                bind_group_layouts: &[Some(&particle_u_bgl), Some(&particle_t_bgl)],
                immediate_size: 0,
            });
        let mut particle_pipelines = HashMap::new();
        for blend in [
            BlendKind::Translucent,
            BlendKind::Additive,
            BlendKind::Screen,
            BlendKind::Lighten,
            BlendKind::Multiply,
            BlendKind::Opaque,
        ] {
            particle_pipelines.insert(
                blend,
                create_particle_pipeline(
                    gpu,
                    &particle_shader,
                    &particle_layout,
                    blend,
                    fbo_format,
                ),
            );
        }
        let particle_uniform_buf = gpu.device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("vitrail-scene-particle-ubo"),
            size: QUAD_UBO_STRIDE * MAX_PARTICLE_DRAWS as u64,
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let particle_vb = gpu.device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("vitrail-scene-particle-vb"),
            size: (INITIAL_PARTICLE_VB_VERTS * std::mem::size_of::<ParticleVertex>()) as u64,
            usage: wgpu::BufferUsages::VERTEX | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });

        // Puppet warp dynamic vertex & static index buffers
        let mut puppet_buffers = HashMap::new();
        for (li, layer) in self.layers.iter().enumerate() {
            if let Some(puppet) = &layer.puppet
                && !puppet.mesh.vertices.is_empty()
                && !puppet.mesh.indices.is_empty()
            {
                let vb_size = (puppet.mesh.vertices.len() * std::mem::size_of::<SceneVertex>())
                    .max(64) as u64;
                let vb = gpu.device.create_buffer(&wgpu::BufferDescriptor {
                    label: Some(&format!("vitrail-puppet-vb-{li}")),
                    size: vb_size,
                    usage: wgpu::BufferUsages::VERTEX | wgpu::BufferUsages::COPY_DST,
                    mapped_at_creation: false,
                });
                let mesh3d_vb_size = (puppet.mesh.vertices.len()
                    * std::mem::size_of::<Mesh3DVertex>())
                .max(64) as u64;
                let mesh3d_vb = gpu.device.create_buffer(&wgpu::BufferDescriptor {
                    label: Some(&format!("vitrail-puppet-3d-vb-{li}")),
                    size: mesh3d_vb_size,
                    usage: wgpu::BufferUsages::VERTEX | wgpu::BufferUsages::COPY_DST,
                    mapped_at_creation: false,
                });
                let ib_bytes: &[u8] = bytemuck::cast_slice(&puppet.mesh.indices);
                let aligned_ib = ib_bytes.len().div_ceil(4) * 4;
                let mut padded_ib = vec![0u8; aligned_ib.max(4)];
                padded_ib[..ib_bytes.len()].copy_from_slice(ib_bytes);
                let ib = gpu.device.create_buffer(&wgpu::BufferDescriptor {
                    label: Some(&format!("vitrail-puppet-ib-{li}")),
                    size: padded_ib.len() as u64,
                    usage: wgpu::BufferUsages::INDEX | wgpu::BufferUsages::COPY_DST,
                    mapped_at_creation: false,
                });
                gpu.queue.write_buffer(&ib, 0, &padded_ib);
                puppet_buffers.insert(
                    li,
                    GpuPuppetBuffers {
                        vb,
                        mesh3d_vb,
                        ib,
                        index_count: puppet.mesh.indices.len() as u32,
                    },
                );
            }
        }

        let max_fbo = gpu
            .device
            .limits()
            .max_texture_dimension_2d
            .min(MAX_SCENE_FBO_DIM);
        let max_eff = gpu
            .device
            .limits()
            .max_texture_dimension_2d
            .min(MAX_EFFECT_FBO_DIM);
        let (fbo_w, fbo_h) = scaled_fbo_dims(self.ortho_width, self.ortho_height, max_fbo);
        let scene_fbo = create_render_target(gpu, "vitrail-scene-fbo", fbo_w, fbo_h, fbo_format);
        let (ping_w, ping_h) = scaled_fbo_dims(self.ortho_width, self.ortho_height, max_eff);
        let ping_a = create_render_target(gpu, "vitrail-scene-ping-a", ping_w, ping_h, fbo_format);
        let ping_b = create_render_target(gpu, "vitrail-scene-ping-b", ping_w, ping_h, fbo_format);
        let mut named_effect_fbos = HashMap::new();
        for (name, &scale) in &self.effect_fbo_specs {
            let fw = ((ping_w as f32 / scale.max(1.0)).round() as u32).clamp(1, max_eff);
            let fh = ((ping_h as f32 / scale.max(1.0)).round() as u32).clamp(1, max_eff);
            named_effect_fbos.insert(
                name.clone(),
                create_render_target(
                    gpu,
                    &format!("vitrail-effect-fbo-{name}"),
                    fw,
                    fh,
                    fbo_format,
                ),
            );
        }
        for (name, &(rw, rh)) in &self.composite_rt_dims {
            named_effect_fbos.insert(
                name.clone(),
                create_render_target(
                    gpu,
                    &format!("vitrail-composite-rt-{name}"),
                    rw,
                    rh,
                    fbo_format,
                ),
            );
        }

        let (bloom_w, bloom_h) = ((fbo_w / 4).max(1), (fbo_h / 4).max(1));
        let bloom_a = create_render_target(
            gpu,
            "vitrail-scene-bloom-a",
            bloom_w,
            bloom_h,
            wgpu::TextureFormat::Rgba16Float,
        );
        let bloom_b = create_render_target(
            gpu,
            "vitrail-scene-bloom-b",
            bloom_w,
            bloom_h,
            wgpu::TextureFormat::Rgba16Float,
        );

        let mut effect_pipelines = HashMap::new();
        for (li, layer) in self.layers.iter().enumerate() {
            for (pi, pass) in layer.effects.iter().enumerate() {
                let built = build_effect_pipeline(gpu, pass, fbo_format);
                effect_pipelines.insert((li, pi), built);
            }
        }

        let depth_tex = if self.scene.general.perspective || self.scene.camera.is_some() {
            let dt = gpu.device.create_texture(&wgpu::TextureDescriptor {
                label: Some("vitrail-scene-depth32"),
                size: wgpu::Extent3d {
                    width: self.ortho_width.max(1),
                    height: self.ortho_height.max(1),
                    depth_or_array_layers: 1,
                },
                mip_level_count: 1,
                sample_count: 1,
                dimension: wgpu::TextureDimension::D2,
                format: wgpu::TextureFormat::Depth32Float,
                usage: wgpu::TextureUsages::RENDER_ATTACHMENT
                    | wgpu::TextureUsages::TEXTURE_BINDING,
                view_formats: &[],
            });
            let view = dt.create_view(&wgpu::TextureViewDescriptor::default());
            Some(RenderTargetTex {
                _texture: dt,
                view,
                width: self.ortho_width.max(1),
                height: self.ortho_height.max(1),
            })
        } else {
            None
        };

        let mesh3d_shader = gpu
            .device
            .create_shader_module(wgpu::ShaderModuleDescriptor {
                label: Some("vitrail-scene-mesh3d-shader"),
                source: wgpu::ShaderSource::Wgsl(MESH3D_WGSL.into()),
            });
        let mesh3d_bgl = gpu
            .device
            .create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
                label: Some("vitrail-scene-mesh3d-bgl"),
                entries: &[
                    wgpu::BindGroupLayoutEntry {
                        binding: 0,
                        visibility: wgpu::ShaderStages::VERTEX_FRAGMENT,
                        ty: wgpu::BindingType::Buffer {
                            ty: wgpu::BufferBindingType::Uniform,
                            has_dynamic_offset: false,
                            min_binding_size: None,
                        },
                        count: None,
                    },
                    wgpu::BindGroupLayoutEntry {
                        binding: 1,
                        visibility: wgpu::ShaderStages::FRAGMENT,
                        ty: wgpu::BindingType::Buffer {
                            ty: wgpu::BufferBindingType::Uniform,
                            has_dynamic_offset: false,
                            min_binding_size: None,
                        },
                        count: None,
                    },
                    wgpu::BindGroupLayoutEntry {
                        binding: 2,
                        visibility: wgpu::ShaderStages::FRAGMENT,
                        ty: wgpu::BindingType::Texture {
                            sample_type: wgpu::TextureSampleType::Float { filterable: true },
                            view_dimension: wgpu::TextureViewDimension::D2,
                            multisampled: false,
                        },
                        count: None,
                    },
                    wgpu::BindGroupLayoutEntry {
                        binding: 3,
                        visibility: wgpu::ShaderStages::FRAGMENT,
                        ty: wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Filtering),
                        count: None,
                    },
                ],
            });
        let mesh3d_layout = gpu
            .device
            .create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
                label: Some("vitrail-scene-mesh3d-layout"),
                bind_group_layouts: &[Some(&mesh3d_bgl)],
                immediate_size: 0,
            });
        let mut mesh3d_pipelines = HashMap::new();
        for kind in [
            BlendKind::Translucent,
            BlendKind::Additive,
            BlendKind::Screen,
            BlendKind::Lighten,
            BlendKind::Multiply,
            BlendKind::Opaque,
        ] {
            for cull in [None, Some(wgpu::Face::Back), Some(wgpu::Face::Front)] {
                let pipe = gpu
                    .device
                    .create_render_pipeline(&wgpu::RenderPipelineDescriptor {
                        label: Some("vitrail-scene-mesh3d-pipe"),
                        layout: Some(&mesh3d_layout),
                        vertex: wgpu::VertexState {
                            module: &mesh3d_shader,
                            entry_point: Some("vs_mesh3d"),
                            buffers: &[Some(Mesh3DVertex::desc())],
                            compilation_options: Default::default(),
                        },
                        fragment: Some(wgpu::FragmentState {
                            module: &mesh3d_shader,
                            entry_point: Some("fs_mesh3d"),
                            targets: &[Some(wgpu::ColorTargetState {
                                format: fbo_format,
                                blend: kind.to_wgpu(),
                                write_mask: wgpu::ColorWrites::ALL,
                            })],
                            compilation_options: Default::default(),
                        }),
                        primitive: wgpu::PrimitiveState {
                            topology: wgpu::PrimitiveTopology::TriangleList,
                            cull_mode: cull,
                            ..Default::default()
                        },
                        depth_stencil: Some(crate::scene3d::parse_depth_stencil_state(None, None)),
                        multisample: wgpu::MultisampleState::default(),
                        multiview_mask: None,
                        cache: None,
                    });
                mesh3d_pipelines.insert((kind, cull), pipe);
            }
        }
        let mesh3d_uniform_buf = gpu.device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("vitrail-scene-mesh3d-ubo"),
            size: std::mem::size_of::<Mesh3DUniforms>() as u64,
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let lighting_uniform_buf = gpu.device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("vitrail-scene-lighting-ubo"),
            size: std::mem::size_of::<crate::scene3d::LightingV1Uniforms>() as u64,
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });

        self.gpu = Some(SceneGpuState {
            quad_vb,
            ndc_vb,
            quad_ib,
            quad_bgl,
            quad_pipelines,
            quad_uniform_buf,
            particle_u_bgl,
            particle_t_bgl,
            particle_pipelines,
            particle_uniform_buf,
            particle_vb,
            particle_vb_cap: INITIAL_PARTICLE_VB_VERTS,
            puppet_buffers,
            mesh3d_bgl,
            mesh3d_pipelines,
            mesh3d_uniform_buf,
            lighting_uniform_buf,
            present_bgl,
            present_pipeline,
            present_format: target_format,
            present_uniform_buf,
            bloom_bgl,
            bloom_extract_pipeline,
            bloom_blur_pipeline,
            bloom_uniform_buf,
            bloom_a,
            bloom_b,
            sampler_linear_repeat,
            sampler_linear_clamp,
            sampler_nearest_clamp,
            fallback_white_view,
            _fallback_white_tex: fallback_white_tex,
            fallback_black_view,
            _fallback_black_tex: fallback_black_tex,
            textures,
            scene_fbo,
            depth_tex,
            ping_a,
            ping_b,
            named_effect_fbos,
            effect_pipelines,
        });
    }

    #[allow(clippy::too_many_arguments)]
    fn pack_effect_uniforms(
        &self,
        reflection: &ShaderReflection,
        constants: &BTreeMap<String, Value>,
        obj_idx: usize,
        effect_idx: usize,
        pass_idx: usize,
        tex_resolutions: &[[f32; 4]; 8],
        layer_pointer_uv: [f32; 2],
        layer_color: [f32; 3],
        layer_alpha: f32,
    ) -> Vec<u8> {
        let mut buf = vec![0u8; reflection.uniform_block_size.max(16)];
        let day = daytime_fraction();
        let ortho_w = self.ortho_width as f32;
        let ortho_h = self.ortho_height as f32;
        let script_consts = self
            .script_engine
            .as_ref()
            .map(|e| &e.last_output().effect_constants);

        for field in &reflection.uniforms {
            // 1. Built-in Wallpaper Engine engine uniforms.
            let handled_builtin = match field.name.as_str() {
                "g_ModelViewProjectionMatrix"
                | "g_ViewProjectionMatrix"
                | "g_ModelMatrix"
                | "g_EffectTextureProjectionMatrix"
                | "g_EffectTextureProjectionMatrixInverse" => {
                    write_uniform_value(&mut buf, field, &[]);
                    true
                }
                "g_NormalModelMatrix" => {
                    write_uniform_value(&mut buf, field, &[]);
                    true
                }
                "g_Time" => {
                    write_uniform_value(&mut buf, field, &[self.elapsed_secs]);
                    true
                }
                "g_Frametime" => {
                    write_uniform_value(&mut buf, field, &[self.last_dt_secs]);
                    true
                }
                "g_Daytime" => {
                    write_uniform_value(&mut buf, field, &[day]);
                    true
                }
                "g_Screen" => {
                    write_uniform_value(
                        &mut buf,
                        field,
                        &[ortho_w, ortho_h, ortho_w / ortho_h.max(1.0)],
                    );
                    true
                }
                "g_PointerPosition" | "g_PointerPositionLast" => {
                    write_uniform_value(&mut buf, field, &layer_pointer_uv);
                    true
                }
                "g_Color4" | "g_Color" => {
                    write_uniform_value(
                        &mut buf,
                        field,
                        &[layer_color[0], layer_color[1], layer_color[2], layer_alpha],
                    );
                    true
                }
                "g_Alpha" => {
                    write_uniform_value(&mut buf, field, &[layer_alpha]);
                    true
                }
                "g_Brightness" => {
                    write_uniform_value(&mut buf, field, &[1.0]);
                    true
                }
                "g_Texture0Rotation" => {
                    write_uniform_value(&mut buf, field, &[1.0, 0.0, 0.0, 1.0]);
                    true
                }
                "g_Texture0Translation" => {
                    write_uniform_value(&mut buf, field, &[0.0, 0.0]);
                    true
                }
                "g_TexelSize" => {
                    write_uniform_value(
                        &mut buf,
                        field,
                        &[
                            1.0 / tex_resolutions[0][0].max(1.0),
                            1.0 / tex_resolutions[0][1].max(1.0),
                        ],
                    );
                    true
                }
                "g_AudioSpectrum16Left" => {
                    write_uniform_value(&mut buf, field, &self.latest_audio.left16);
                    true
                }
                "g_AudioSpectrum16Right" => {
                    write_uniform_value(&mut buf, field, &self.latest_audio.right16);
                    true
                }
                "g_AudioSpectrum32Left" => {
                    write_uniform_value(&mut buf, field, &self.latest_audio.left32);
                    true
                }
                "g_AudioSpectrum32Right" => {
                    write_uniform_value(&mut buf, field, &self.latest_audio.right32);
                    true
                }
                "g_AudioSpectrum64Left" => {
                    write_uniform_value(&mut buf, field, &self.latest_audio.left64);
                    true
                }
                "g_AudioSpectrum64Right" => {
                    write_uniform_value(&mut buf, field, &self.latest_audio.right64);
                    true
                }
                other if other.starts_with("g_Texture") && other.ends_with("Resolution") => {
                    let mid = &other["g_Texture".len()..other.len() - "Resolution".len()];
                    let slot = mid.parse::<usize>().unwrap_or(0).min(7);
                    write_uniform_value(&mut buf, field, &tex_resolutions[slot]);
                    true
                }
                _ => false,
            };
            if handled_builtin {
                continue;
            }

            // 1b. SceneScript dynamic effect constant override
            if let Some(smap) = script_consts {
                let script_hit = field
                    .material_key
                    .as_deref()
                    .and_then(|k| smap.get(&(obj_idx, effect_idx, pass_idx, k.to_string())))
                    .or_else(|| smap.get(&(obj_idx, effect_idx, pass_idx, field.name.clone())));
                if let Some(vals) = script_hit {
                    write_uniform_value(&mut buf, field, vals);
                    continue;
                }
            }

            // 2. Pass constantshadervalues (with live project.json user property overrides).
            let raw_const = field
                .material_key
                .as_deref()
                .and_then(|k| constants.get(k))
                .or_else(|| constants.get(&field.name));
            if let Some(raw) = raw_const
                && let Some(vals) =
                    resolve_shader_constant_animated(raw, &self.properties, self.elapsed_secs)
            {
                write_uniform_value(&mut buf, field, &vals);
                continue;
            }

            // 3. Default value parsed from shader JSON comment metadata.
            if let Some(defaults) = &field.default_value {
                write_uniform_value(&mut buf, field, defaults);
            }
        }

        buf
    }

    #[allow(clippy::too_many_arguments)]
    fn resolve_object_world_state(
        &self,
        obj_idx: usize,
        default_origin: [f32; 3],
        default_scale: [f32; 3],
        default_angles_z: f32,
        default_visible: bool,
        default_alpha: f32,
        default_color: [f32; 3],
        attachment_transforms: &HashMap<(usize, String), ([f32; 3], f32)>,
    ) -> (bool, f32, [f32; 3], [f32; 3], f32, [f32; 3]) {
        let script_layer = self
            .script_engine
            .as_ref()
            .and_then(|e| e.last_output().layers.get(obj_idx));
        let node = self.hierarchy.get(obj_idx);
        let has_anim_f32 = |sv: &SceneValue<f32>| {
            sv.script.is_none()
                && sv
                    .animation
                    .as_ref()
                    .is_some_and(SceneTimelineAnimation::is_active)
        };
        let has_anim_str = |sv: &SceneValue<String>| {
            sv.script.is_none()
                && sv
                    .animation
                    .as_ref()
                    .is_some_and(SceneTimelineAnimation::is_active)
        };

        let mut visible = script_layer.map(|s| s.visible).unwrap_or(default_visible);
        let alpha = if node.is_some_and(|n| has_anim_f32(&n.alpha_prop)) {
            default_alpha
        } else {
            script_layer.map(|s| s.alpha).unwrap_or(default_alpha)
        };
        let mut origin = if let Some(n) = node
            && has_anim_str(&n.origin_prop)
        {
            n.origin_prop
                .resolve_vec3_animated(default_origin, self.elapsed_secs)
        } else {
            script_layer.map(|s| s.origin).unwrap_or(default_origin)
        };
        let mut scale = if let Some(n) = node
            && has_anim_str(&n.scale_prop)
        {
            n.scale_prop
                .resolve_vec3_animated(default_scale, self.elapsed_secs)
        } else {
            script_layer.map(|s| s.scale).unwrap_or(default_scale)
        };
        let mut angles_z = if let Some(n) = node
            && has_anim_str(&n.angles_prop)
        {
            n.angles_prop
                .resolve_vec3_animated([0.0, 0.0, default_angles_z], self.elapsed_secs)[2]
        } else {
            script_layer
                .map(|s| s.angles[2])
                .unwrap_or(default_angles_z)
        };
        let color = script_layer.map(|s| s.color).unwrap_or(default_color);

        // Walk parent chain (up to 16 levels, cycle-safe).
        // Note: In Wallpaper Engine, `visible` and spatial transforms inherit from parent
        // to child, whereas `alpha` is strictly per-layer and NEVER multiplies into children.
        let mut child_idx = obj_idx;
        let mut cur_parent = node.and_then(|n| n.parent_idx);
        let mut depth = 0;
        while let Some(pidx) = cur_parent {
            if depth >= 16 || pidx == obj_idx {
                break;
            }
            depth += 1;
            let Some(pnode) = self.hierarchy.get(pidx) else {
                break;
            };
            // If this child is bound to a named puppet attachment on `pidx`, compose the
            // animated attachment transform in `pidx`'s local space before applying `pidx`'s transform.
            if let Some(att_name) = self
                .hierarchy
                .get(child_idx)
                .and_then(|c| c.attachment.as_deref())
                && let Some(&(att_pos, att_ang_z)) = attachment_transforms
                    .iter()
                    .find(|((owner, name), _)| *owner == pidx && name == att_name)
                    .map(|(_, v)| v)
            {
                let (as_, ac) = att_ang_z.sin_cos();
                origin = [
                    att_pos[0] + origin[0] * ac - origin[1] * as_,
                    att_pos[1] + origin[0] * as_ + origin[1] * ac,
                    att_pos[2] + origin[2],
                ];
                angles_z += att_ang_z;
            }
            let p_script = self
                .script_engine
                .as_ref()
                .and_then(|e| e.last_output().layers.get(pidx));
            let p_vis = p_script
                .map(|s| s.visible)
                .unwrap_or_else(|| pnode.visible_prop.resolve(true, &self.properties));
            let p_origin = if has_anim_str(&pnode.origin_prop) {
                pnode
                    .origin_prop
                    .resolve_vec3_animated(pnode.origin, self.elapsed_secs)
            } else {
                p_script.map(|s| s.origin).unwrap_or(pnode.origin)
            };
            let p_scale = if has_anim_str(&pnode.scale_prop) {
                pnode
                    .scale_prop
                    .resolve_vec3_animated(pnode.scale, self.elapsed_secs)
            } else {
                p_script.map(|s| s.scale).unwrap_or(pnode.scale)
            };
            let p_ang_z = if has_anim_str(&pnode.angles_prop) {
                pnode
                    .angles_prop
                    .resolve_vec3_animated(pnode.angles, self.elapsed_secs)[2]
            } else {
                p_script.map(|s| s.angles[2]).unwrap_or(pnode.angles[2])
            };

            visible = visible && p_vis;
            let (s, c) = p_ang_z.sin_cos();
            let lx = origin[0] * p_scale[0];
            let ly = origin[1] * p_scale[1];
            origin = [
                p_origin[0] + lx * c - ly * s,
                p_origin[1] + lx * s + ly * c,
                p_origin[2] + origin[2] * p_scale[2],
            ];
            scale = [
                scale[0] * p_scale[0],
                scale[1] * p_scale[1],
                scale[2] * p_scale[2],
            ];
            angles_z += p_ang_z;
            child_idx = pidx;
            cur_parent = pnode.parent_idx;
        }

        (
            visible,
            alpha.clamp(0.0, 1.0),
            origin,
            scale,
            angles_z,
            color,
        )
    }

    /// Resolves effective camera parallax depth for `obj_idx`.
    ///
    /// In Wallpaper Engine, parented children (including puppet bone attachments) move
    /// rigidly with their root ancestor's parallax depth rather than applying an
    /// independent `[1, 1]` shift that would detach them from their parent.
    fn effective_parallax_depth(&self, obj_idx: usize, fallback: [f32; 2]) -> [f32; 2] {
        resolve_root_parallax_depth(&self.hierarchy, obj_idx, fallback)
    }
}

fn resolve_root_parallax_depth(
    hierarchy: &[ObjectHierarchyNode],
    obj_idx: usize,
    fallback: [f32; 2],
) -> [f32; 2] {
    let Some(mut cur) = hierarchy.get(obj_idx) else {
        return fallback;
    };
    let mut cur_idx = obj_idx;
    let mut depth = 0;
    while let Some(pidx) = cur.parent_idx {
        if depth >= 16 || pidx == cur_idx || pidx == obj_idx {
            break;
        }
        let Some(pnode) = hierarchy.get(pidx) else {
            break;
        };
        cur = pnode;
        cur_idx = pidx;
        depth += 1;
    }
    cur.parallax_depth
}

fn compute_parallax_travel(ortho_dim: f32, cover_hidden: f32, parallax_amount: f32) -> f32 {
    ortho_dim * cover_hidden.max(0.12) * parallax_amount.max(0.0)
}

fn resolve_particle_overrides(
    io: Option<&ParticleInstanceOverride>,
    props: &BTreeMap<String, ScenePropertyValue>,
    script_map: Option<&BTreeMap<(usize, u8), f32>>,
    obj_idx: usize,
) -> ParticleRuntimeOverrides {
    let mut ov = ParticleRuntimeOverrides::default();
    if let Some(io) = io {
        ov.rate = io.rate.resolve(1.0, props);
        ov.lifetime = io.lifetime.resolve(1.0, props);
        ov.alpha = io.alpha.resolve(1.0, props);
        ov.count = io.count.resolve(1.0, props);
        ov.size = io.size.resolve(1.0, props);
        ov.speed = io.speed.resolve(1.0, props);
        ov.color = io.colorn.resolve_color([1.0, 1.0, 1.0], props);
    }
    if let Some(smap) = script_map {
        if let Some(&v) = smap.get(&(obj_idx, ParticleOverrideField::Rate as u8)) {
            ov.rate = v;
        }
        if let Some(&v) = smap.get(&(obj_idx, ParticleOverrideField::Lifetime as u8)) {
            ov.lifetime = v;
        }
        if let Some(&v) = smap.get(&(obj_idx, ParticleOverrideField::Alpha as u8)) {
            ov.alpha = v;
        }
        if let Some(&v) = smap.get(&(obj_idx, ParticleOverrideField::Count as u8)) {
            ov.count = v;
        }
        if let Some(&v) = smap.get(&(obj_idx, ParticleOverrideField::Size as u8)) {
            ov.size = v;
        }
        if let Some(&v) = smap.get(&(obj_idx, ParticleOverrideField::Speed as u8)) {
            ov.speed = v;
        }
    }
    ov
}

impl WallpaperInstance for SceneWallpaper {
    fn needs_audio_spectrum(&self) -> bool {
        self.any_shader_uses_audio
            || self.any_particle_uses_audio
            || self.script_engine.as_ref().is_some_and(|e| e.uses_audio())
    }

    fn needs_pointer(&self) -> bool {
        self.scene
            .general
            .cameraparallax
            .resolve(false, &self.properties)
            || self.any_shader_uses_pointer
            || self.any_particle_uses_pointer
            || self
                .script_engine
                .as_ref()
                .is_some_and(|e| e.uses_pointer())
    }

    fn set_span_region(&mut self, region: Option<[f32; 4]>) {
        self.span_region = region;
    }

    fn apply_spec(&mut self, spec: &WallpaperSpec) {
        if let WallpaperSpec::Scene {
            path,
            fit,
            align_x,
            align_y,
            properties,
            muted,
            volume,
        } = spec
            && *path == self.path
        {
            let mut next_props = self.project_default_properties.clone();
            next_props.extend(properties.iter().map(|(k, v)| (k.clone(), v.clone())));
            let props_changed = self.properties != next_props;
            let audio_changed = self.muted != *muted || (self.volume - *volume).abs() > 1e-4;
            self.fit = *fit;
            self.align_x = align_x.clamp(0.0, 1.0);
            self.align_y = align_y.clamp(0.0, 1.0);
            self.muted = *muted;
            self.volume = volume.clamp(0.0, 1.0);
            self.properties = next_props;
            if props_changed {
                if let Some(eng) = &mut self.script_engine {
                    eng.update_user_properties(&self.properties);
                    if let Some(scheme) = resolve_scheme_color(&self.properties) {
                        eng.set_color_scheme(scheme);
                    }
                }
                self.refresh_text_layers();
            }
            if (props_changed || audio_changed)
                && let Some(lease) = &self.sound_lease
            {
                let gains: Vec<f32> = self
                    .sound_layers
                    .iter()
                    .map(|s| resolve_sound_layer_gain(&s.visible, &s.volume, &self.properties))
                    .collect();
                lease.update_controls(self.muted, self.volume, &gains);
            }
        }
    }

    fn set_paused(&mut self, paused: bool) {
        self.paused = paused;
        self.audio_monitor
            .set_active(self.needs_audio_spectrum() && !paused);
        if let Some(lease) = &mut self.sound_lease {
            lease.set_paused(paused);
        }
        if let Some(state) = &mut self.gpu {
            for entry in state.textures.values_mut() {
                if let Some(vid) = &mut entry.video_driver {
                    vid.set_paused(paused);
                }
            }
        }
    }

    fn on_pointer_click(&mut self, normalized: [f32; 2]) {
        let Some(eng) = &mut self.script_engine else {
            return;
        };
        let surf_w = self.last_surface_size[0].max(1) as f32;
        let surf_h = self.last_surface_size[1].max(1) as f32;
        let ortho_w = self.ortho_width.max(1) as f32;
        let ortho_h = self.ortho_height.max(1) as f32;
        let scene_uv = screen_uv_to_scene_uv(
            normalized,
            surf_w / surf_h,
            ortho_w / ortho_h,
            self.fit,
            self.align_x,
            self.align_y,
        );
        let world = [scene_uv[0] * ortho_w, (1.0 - scene_uv[1]) * ortho_h];
        eng.notify_cursor_click(world);
    }

    fn presentation_path_name(&self) -> &'static str {
        "wgpu-scene-2d"
    }

    fn update(&mut self, dt: Duration, target_pointer: [f32; 2]) {
        let dt_secs = dt.as_secs_f32().clamp(0.0, 0.1);
        self.last_dt_secs = dt_secs.max(1e-4);

        let want_audio = self.needs_audio_spectrum() && !self.paused;
        self.audio_monitor.set_active(want_audio);
        if want_audio {
            self.latest_audio = self.audio_monitor.snapshot();
        } else {
            self.latest_audio = AudioSpectrumFrame::default();
        }

        self.pointer_target = [
            target_pointer[0].clamp(0.0, 1.0),
            target_pointer[1].clamp(0.0, 1.0),
        ];
        let delay = self
            .scene
            .general
            .cameraparallaxdelay
            .resolve(0.1, &self.properties)
            .clamp(0.01, 2.0);
        let smooth = 1.0 - (-dt_secs / delay).exp();
        self.pointer_smoothed[0] += (self.pointer_target[0] - self.pointer_smoothed[0]) * smooth;
        self.pointer_smoothed[1] += (self.pointer_target[1] - self.pointer_smoothed[1]) * smooth;

        if !self.paused {
            self.elapsed_secs += dt_secs;
            for layer in &mut self.layers {
                if !layer.sprite_frames.is_empty() {
                    layer.sprite_time += dt_secs;
                    let frame_dur = layer.sprite_frames[layer.sprite_idx].frame_time.max(0.016);
                    if layer.sprite_time >= frame_dur {
                        layer.sprite_time -= frame_dur;
                        layer.sprite_idx = (layer.sprite_idx + 1) % layer.sprite_frames.len();
                    }
                }
            }

            let ortho_w = self.ortho_width as f32;
            let ortho_h = self.ortho_height as f32;
            let cursor_world = [
                self.pointer_target[0] * ortho_w,
                (1.0 - self.pointer_target[1]) * ortho_h,
            ];

            if let Some(eng) = &mut self.script_engine {
                let out = eng.step(
                    self.elapsed_secs,
                    dt_secs,
                    cursor_world,
                    self.pointer_target,
                    &self.latest_audio,
                );
                for (di, dyn_layer) in out.created_layers.iter().enumerate() {
                    let key = if dyn_layer.name.is_empty() {
                        format!("__dyn_{di}")
                    } else {
                        dyn_layer.name.clone()
                    };
                    if let Some(&li) = self.dynamic_script_layers.get(&key) {
                        if let Some(dst) = self.layers.get_mut(li) {
                            dst.origin = dyn_layer.origin;
                            dst.size = [dyn_layer.size[0].max(1.0), dyn_layer.size[1].max(1.0)];
                            dst.scale = dyn_layer.scale;
                            dst.angles_z_rad = dyn_layer.angles[2].to_radians();
                            dst.alpha_prop = static_scene_value(dyn_layer.alpha);
                            dst.visible_prop = static_scene_value(dyn_layer.visible);
                            dst.color_prop = static_scene_value(format!(
                                "{} {} {}",
                                dyn_layer.color[0], dyn_layer.color[1], dyn_layer.color[2]
                            ));
                        }
                    } else {
                        let li = self.layers.len();
                        self.layers.push(PreparedLayer {
                            obj_idx: usize::MAX - di,
                            name: key.clone(),
                            base_tex_path: SOLID_WHITE_TEX_KEY.to_string(),
                            is_fullscreen_post: false,
                            is_compose_copy_bg: false,
                            compose_source_rt: None,
                            target_compose_rt: None,
                            capture_composite_rts: Vec::new(),
                            origin: dyn_layer.origin,
                            size: [dyn_layer.size[0].max(1.0), dyn_layer.size[1].max(1.0)],
                            scale: dyn_layer.scale,
                            angles_z_rad: dyn_layer.angles[2].to_radians(),
                            parallax_depth: [1.0, 1.0],
                            alpha_prop: static_scene_value(dyn_layer.alpha),
                            color_prop: static_scene_value(format!(
                                "{} {} {}",
                                dyn_layer.color[0], dyn_layer.color[1], dyn_layer.color[2]
                            )),
                            visible_prop: static_scene_value(dyn_layer.visible),
                            blend: BlendKind::Translucent,
                            cull_mode: None,
                            effects: Vec::new(),
                            sprite_frames: Vec::new(),
                            sprite_time: 0.0,
                            sprite_idx: 0,
                            puppet: None,
                        });
                        self.draw_order.push(DrawItem::ImageLayer(li));
                        self.dynamic_script_layers.insert(key, li);
                    }
                }
            }
            self.refresh_text_layers();

            // Step particle systems using live transforms, script overrides, cursor & FFT audio
            let script_part_ov = self
                .script_engine
                .as_ref()
                .map(|e| e.last_output().particle_overrides.clone());
            let script_origins: Vec<Option<[f32; 3]>> = self
                .particles
                .iter()
                .map(|p| {
                    self.script_engine
                        .as_ref()
                        .and_then(|e| e.last_output().layers.get(p.obj_idx))
                        .map(|l| l.origin)
                })
                .collect();

            for (pi, part) in self.particles.iter_mut().enumerate() {
                let base_origin = script_origins[pi].unwrap_or(part.origin);
                let eff_origin = [
                    base_origin[0] + part.child_offset[0],
                    base_origin[1] + part.child_offset[1],
                    base_origin[2] + part.child_offset[2],
                ];
                let ov = resolve_particle_overrides(
                    part.instance_override.as_ref(),
                    &self.properties,
                    script_part_ov.as_ref(),
                    part.obj_idx,
                );
                part.system
                    .step(dt_secs, eff_origin, cursor_world, &self.latest_audio, ov);
            }
        }

        if let Some(state) = &mut self.gpu {
            for entry in state.textures.values_mut() {
                if let Some(vid) = &mut entry.video_driver {
                    vid.update(dt, target_pointer);
                }
            }
        }
    }

    fn render(
        &mut self,
        gpu: &GpuContext,
        view: &wgpu::TextureView,
        format: wgpu::TextureFormat,
        physical_size: [u32; 2],
    ) -> Result<()> {
        self.ensure_gpu(gpu, format);
        self.last_surface_size = [physical_size[0].max(1), physical_size[1].max(1)];
        self.flush_dirty_text_layers(gpu);

        let dt = Duration::from_secs_f32(self.last_dt_secs);
        // Step 1: Advance any embedded MP4-in-TEX video textures.
        if let Some(state) = &mut self.gpu {
            for entry in state.textures.values_mut() {
                if let Some(vid) = &mut entry.video_driver
                    && vid.poll_frame_ready(dt)
                {
                    let _ = vid.render(
                        gpu,
                        &entry.view,
                        wgpu::TextureFormat::Rgba8Unorm,
                        [entry.tex_width, entry.tex_height],
                    );
                }
            }
        }

        let fallback_clear = resolve_scheme_color(&self.properties).unwrap_or([0.0, 0.0, 0.0]);
        let clear_rgb = if self.scene.general.clearcolor.value.is_some()
            || self.scene.general.clearcolor.user_property.is_some()
        {
            self.scene
                .general
                .clearcolor
                .resolve_color(fallback_clear, &self.properties)
        } else {
            fallback_clear
        };
        let parallax_on = self
            .scene
            .general
            .cameraparallax
            .resolve(false, &self.properties);
        let parallax_amount = self
            .scene
            .general
            .cameraparallaxamount
            .resolve(0.5, &self.properties);
        let parallax_mouse = self
            .scene
            .general
            .cameraparallaxmouseinfluence
            .resolve(1.0, &self.properties);
        let shake_on = self
            .script_engine
            .as_ref()
            .and_then(|e| e.last_output().camerashake)
            .unwrap_or_else(|| {
                self.scene
                    .general
                    .camerashake
                    .resolve(false, &self.properties)
            });
        let shake_amp = self
            .scene
            .general
            .camerashakeamplitude
            .resolve(0.5, &self.properties);
        let shake_speed = self
            .scene
            .general
            .camerashakespeed
            .resolve(1.0, &self.properties);

        let ortho_w = self.ortho_width as f32;
        let ortho_h = self.ortho_height as f32;
        let shake_x = if shake_on {
            (self.elapsed_secs * shake_speed * 1.7).sin() * shake_amp * ortho_w * 0.008
        } else {
            0.0
        };
        let shake_y = if shake_on {
            (self.elapsed_secs * shake_speed * 1.3 + 1.1).cos() * shake_amp * ortho_h * 0.008
        } else {
            0.0
        };

        // Pre-upload dynamic puppet vertex buffers & batched particle vertices before encoding passes
        let mut particle_ranges: Vec<(u32, u32)> = vec![(0, 0); self.particles.len()];
        let mut attachment_transforms: HashMap<(usize, String), ([f32; 3], f32)> = HashMap::new();
        let mut all_particle_verts: Vec<ParticleVertex> = Vec::new();
        {
            let mut scratch_part: Vec<ParticleVertex> = Vec::new();
            for (pi, part) in self.particles.iter().enumerate() {
                if part.system.alive_count() == 0 {
                    continue;
                }
                let start = all_particle_verts.len() as u32;
                part.system
                    .build_vertices(&part.sprite_frames, part.atlas_size, &mut scratch_part);
                all_particle_verts.extend_from_slice(&scratch_part);
                let end = all_particle_verts.len() as u32;
                particle_ranges[pi] = (start, end);
            }
        }

        if let Some(state) = &mut self.gpu {
            if !all_particle_verts.is_empty() {
                if all_particle_verts.len() > state.particle_vb_cap {
                    let new_cap = all_particle_verts.len().next_power_of_two();
                    state.particle_vb = gpu.device.create_buffer(&wgpu::BufferDescriptor {
                        label: Some("vitrail-scene-particle-vb"),
                        size: (new_cap * std::mem::size_of::<ParticleVertex>()) as u64,
                        usage: wgpu::BufferUsages::VERTEX | wgpu::BufferUsages::COPY_DST,
                        mapped_at_creation: false,
                    });
                    state.particle_vb_cap = new_cap;
                }
                gpu.queue.write_buffer(
                    &state.particle_vb,
                    0,
                    bytemuck::cast_slice(&all_particle_verts),
                );
            }

            // Skin & upload puppet warp vertices for every puppet layer
            let mut skinned_verts: Vec<SceneVertex> = Vec::new();
            let mut mesh3d_verts: Vec<Mesh3DVertex> = Vec::new();
            let is_3d_scene = (self.scene.general.perspective || self.scene.camera.is_some())
                && state.depth_tex.is_some();
            for (li, layer) in self.layers.iter().enumerate() {
                let Some(puppet) = &layer.puppet else {
                    continue;
                };
                let Some(pbuf) = state.puppet_buffers.get(&li) else {
                    continue;
                };
                let playbacks: Vec<MdlAnimPlayback> = puppet
                    .anim_layers
                    .iter()
                    .filter(|al| al.visible.resolve(true, &self.properties))
                    .map(|al| MdlAnimPlayback {
                        anim_id: al.animation,
                        rate: al.rate.resolve(1.0, &self.properties),
                        blend: al.blend.resolve(1.0, &self.properties),
                        additive: al.additive,
                    })
                    .collect();
                let bone_overrides = self
                    .script_engine
                    .as_ref()
                    .and_then(|e| e.last_output().layers.get(layer.obj_idx))
                    .map(|l| &l.bone_overrides);
                let (positions, resolved_atts) = match bone_overrides {
                    Some(ov) if !ov.is_empty() => puppet
                        .mesh
                        .evaluate_skinned_positions_and_attachments_with_overrides(
                            &playbacks,
                            self.elapsed_secs,
                            ov,
                        ),
                    _ => puppet
                        .mesh
                        .evaluate_skinned_positions_and_attachments(&playbacks, self.elapsed_secs),
                };
                for att in resolved_atts {
                    attachment_transforms.insert((layer.obj_idx, att.name), (att.pos, att.angle_z));
                }
                let inv_w = 1.0 / layer.size[0].max(1.0);
                let inv_h = 1.0 / layer.size[1].max(1.0);
                skinned_verts.clear();
                skinned_verts.reserve(puppet.mesh.vertices.len());
                for (mv, pos) in puppet.mesh.vertices.iter().zip(positions.iter()) {
                    skinned_verts.push(SceneVertex {
                        position: [pos[0] * inv_w, pos[1] * inv_h, 0.0],
                        tex_coord: mv.uv,
                    });
                }
                gpu.queue
                    .write_buffer(&pbuf.vb, 0, bytemuck::cast_slice(&skinned_verts));
                if is_3d_scene {
                    mesh3d_verts.clear();
                    mesh3d_verts.reserve(puppet.mesh.vertices.len());
                    for (mv, pos) in puppet.mesh.vertices.iter().zip(positions.iter()) {
                        mesh3d_verts.push(Mesh3DVertex {
                            position: *pos,
                            normal: mv.normal,
                            tex_coord: mv.uv,
                        });
                    }
                    gpu.queue
                        .write_buffer(&pbuf.mesh3d_vb, 0, bytemuck::cast_slice(&mesh3d_verts));
                }
            }
        }

        let mut encoder = gpu
            .device
            .create_command_encoder(&wgpu::CommandEncoderDescriptor {
                label: Some("vitrail-scene-encoder"),
            });

        let state = self.gpu.as_ref().expect("scene GPU state initialized");

        // Step 2: Clear scene_fbo and any isolated composelayer render targets.
        {
            let _clear_pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("vitrail-scene-clear"),
                color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                    view: &state.scene_fbo.view,
                    depth_slice: None,
                    resolve_target: None,
                    ops: wgpu::Operations {
                        load: wgpu::LoadOp::Clear(wgpu::Color {
                            r: clear_rgb[0] as f64,
                            g: clear_rgb[1] as f64,
                            b: clear_rgb[2] as f64,
                            a: 1.0,
                        }),
                        store: wgpu::StoreOp::Store,
                    },
                })],
                depth_stencil_attachment: None,
                occlusion_query_set: None,
                timestamp_writes: None,
                multiview_mask: None,
            });
        }
        for rt_name in &self.isolated_compose_rts {
            if let Some(rt) = state.named_effect_fbos.get(rt_name) {
                let _clear_compose = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                    label: Some("vitrail-compose-rt-clear"),
                    color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                        view: &rt.view,
                        depth_slice: None,
                        resolve_target: None,
                        ops: wgpu::Operations {
                            load: wgpu::LoadOp::Clear(wgpu::Color::TRANSPARENT),
                            store: wgpu::StoreOp::Store,
                        },
                    })],
                    depth_stencil_attachment: None,
                    occlusion_query_set: None,
                    timestamp_writes: None,
                    multiview_mask: None,
                });
            }
        }

        // Step 3: Draw visible image, solid, puppet, and particle layers back-to-front in unified draw_order.
        let surf_w = physical_size[0].max(1) as f32;
        let surf_h = physical_size[1].max(1) as f32;
        let surf_aspect = surf_w / surf_h;
        let scene_aspect = ortho_w / ortho_h.max(1.0);
        let (cover_hidden_x, cover_hidden_y) = if self.fit == VideoFitMode::Cover {
            if surf_aspect > scene_aspect {
                (0.0, (1.0 - scene_aspect / surf_aspect).clamp(0.0, 0.95))
            } else {
                ((1.0 - surf_aspect / scene_aspect).clamp(0.0, 0.95), 0.0)
            }
        } else {
            (0.0, 0.0)
        };
        let scene_pointer_uv = screen_uv_to_scene_uv(
            self.pointer_target,
            surf_aspect,
            scene_aspect,
            self.fit,
            self.align_x,
            self.align_y,
        );
        let pointer_world_x = scene_pointer_uv[0] * ortho_w;
        let pointer_world_y = (1.0 - scene_pointer_uv[1]) * ortho_h;
        let travel_x = compute_parallax_travel(ortho_w, cover_hidden_x, parallax_amount);
        let travel_y = compute_parallax_travel(ortho_h, cover_hidden_y, parallax_amount);

        let mut quad_draw_slot = 0usize;
        let mut particle_draw_slot = 0usize;

        for &item in &self.draw_order {
            match item {
                DrawItem::ParticleLayer(pi) => {
                    let (v_start, v_end) = particle_ranges[pi];
                    if v_end <= v_start || particle_draw_slot >= MAX_PARTICLE_DRAWS {
                        continue;
                    }
                    let part = &self.particles[pi];
                    let default_vis = part.visible_prop.resolve(true, &self.properties);
                    let default_alpha = part.alpha_prop.resolve(1.0, &self.properties);
                    let default_color = part
                        .color_prop
                        .resolve_color([1.0, 1.0, 1.0], &self.properties);
                    let (visible, alpha, _origin, _scale, _ang, color) = self
                        .resolve_object_world_state(
                            part.obj_idx,
                            part.origin,
                            part.scale,
                            0.0,
                            default_vis,
                            default_alpha,
                            default_color,
                            &attachment_transforms,
                        );
                    if !visible || alpha <= 0.001 {
                        continue;
                    }
                    let Some(tex_entry) = state
                        .textures
                        .get(&part.tex_path)
                        .or_else(|| state.textures.get(PARTICLE_GLOW_TEX_KEY))
                    else {
                        continue;
                    };

                    let part_pdepth =
                        self.effective_parallax_depth(part.obj_idx, part.parallax_depth);
                    let px_off = if parallax_on {
                        -(self.pointer_smoothed[0] - 0.5)
                            * travel_x
                            * parallax_mouse
                            * part_pdepth[0]
                    } else {
                        0.0
                    };
                    let py_off = if parallax_on {
                        (self.pointer_smoothed[1] - 0.5)
                            * travel_y
                            * parallax_mouse
                            * part_pdepth[1]
                    } else {
                        0.0
                    };

                    let part_offset = (particle_draw_slot as u64) * QUAD_UBO_STRIDE;
                    particle_draw_slot += 1;
                    let pu = ParticleUniforms {
                        mvp: ortho_particle_mvp(
                            ortho_w,
                            ortho_h,
                            px_off + shake_x,
                            py_off + shake_y,
                        ),
                        color_tint: [color[0], color[1], color[2], alpha],
                        tex_format: tex_entry.tex0_format,
                        _pad: [0; 3],
                    };
                    gpu.queue.write_buffer(
                        &state.particle_uniform_buf,
                        part_offset,
                        bytemuck::bytes_of(&pu),
                    );

                    let u_bg = gpu.device.create_bind_group(&wgpu::BindGroupDescriptor {
                        label: Some("vitrail-scene-particle-u-bg"),
                        layout: &state.particle_u_bgl,
                        entries: &[wgpu::BindGroupEntry {
                            binding: 0,
                            resource: wgpu::BindingResource::Buffer(wgpu::BufferBinding {
                                buffer: &state.particle_uniform_buf,
                                offset: 0,
                                size: std::num::NonZeroU64::new(
                                    std::mem::size_of::<ParticleUniforms>() as u64,
                                ),
                            }),
                        }],
                    });
                    let t_bg = gpu.device.create_bind_group(&wgpu::BindGroupDescriptor {
                        label: Some("vitrail-scene-particle-t-bg"),
                        layout: &state.particle_t_bgl,
                        entries: &[
                            wgpu::BindGroupEntry {
                                binding: 0,
                                resource: wgpu::BindingResource::TextureView(&tex_entry.view),
                            },
                            wgpu::BindGroupEntry {
                                binding: 1,
                                resource: wgpu::BindingResource::Sampler(
                                    &state.sampler_linear_clamp,
                                ),
                            },
                        ],
                    });

                    let particle_target_view = part
                        .target_compose_rt
                        .as_deref()
                        .and_then(|rt| state.named_effect_fbos.get(rt))
                        .map(|t| &t.view)
                        .unwrap_or(&state.scene_fbo.view);
                    let mut rp = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                        label: Some(&format!("vitrail-scene-particle-{}", part.name)),
                        color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                            view: particle_target_view,
                            depth_slice: None,
                            resolve_target: None,
                            ops: wgpu::Operations {
                                load: wgpu::LoadOp::Load,
                                store: wgpu::StoreOp::Store,
                            },
                        })],
                        depth_stencil_attachment: None,
                        occlusion_query_set: None,
                        timestamp_writes: None,
                        multiview_mask: None,
                    });
                    let pipe = state
                        .particle_pipelines
                        .get(&part.blend)
                        .unwrap_or(&state.particle_pipelines[&BlendKind::Additive]);
                    rp.set_pipeline(pipe);
                    rp.set_bind_group(0, &u_bg, &[part_offset as u32]);
                    rp.set_bind_group(1, &t_bg, &[]);
                    rp.set_vertex_buffer(0, state.particle_vb.slice(..));
                    rp.draw(v_start..v_end, 0..1);
                }

                DrawItem::ImageLayer(li) => {
                    let layer = &self.layers[li];
                    let default_vis = layer.visible_prop.resolve(true, &self.properties);
                    let default_alpha =
                        layer
                            .alpha_prop
                            .resolve_animated(1.0, &self.properties, self.elapsed_secs);
                    let default_color = layer
                        .color_prop
                        .resolve_color([1.0, 1.0, 1.0], &self.properties);
                    let (visible, alpha, origin, scale, angles_z_rad, color) = self
                        .resolve_object_world_state(
                            layer.obj_idx,
                            layer.origin,
                            layer.scale,
                            layer.angles_z_rad,
                            default_vis,
                            default_alpha,
                            default_color,
                            &attachment_transforms,
                        );
                    if !visible || alpha <= 0.001 {
                        continue;
                    }
                    let Some(base_tex) = state.textures.get(&layer.base_tex_path) else {
                        continue;
                    };

                    let layer_pdepth = if layer.is_fullscreen_post {
                        [0.0, 0.0]
                    } else {
                        self.effective_parallax_depth(layer.obj_idx, layer.parallax_depth)
                    };
                    let px_off = if parallax_on {
                        -(self.pointer_smoothed[0] - 0.5)
                            * travel_x
                            * parallax_mouse
                            * layer_pdepth[0]
                    } else {
                        0.0
                    };
                    let py_off = if parallax_on {
                        (self.pointer_smoothed[1] - 0.5)
                            * travel_y
                            * parallax_mouse
                            * layer_pdepth[1]
                    } else {
                        0.0
                    };
                    let (layer_cx, layer_cy) = if layer.is_fullscreen_post {
                        (ortho_w * 0.5, ortho_h * 0.5)
                    } else {
                        (origin[0] + px_off + shake_x, origin[1] + py_off + shake_y)
                    };
                    let raw_w = layer.size[0] * scale[0];
                    let raw_h = layer.size[1] * scale[1];
                    let layer_w = if raw_w.abs() < 1.0 {
                        raw_w.signum()
                    } else {
                        raw_w
                    };
                    let layer_h = if raw_h.abs() < 1.0 {
                        raw_h.signum()
                    } else {
                        raw_h
                    };
                    let compose_src_rt = layer
                        .compose_source_rt
                        .as_deref()
                        .and_then(|rt| state.named_effect_fbos.get(rt));
                    let (layer_cx, layer_cy, layer_w, layer_h, angles_z_rad) =
                        if compose_src_rt.is_some() {
                            (ortho_w * 0.5, ortho_h * 0.5, ortho_w, ortho_h, 0.0)
                        } else {
                            (layer_cx, layer_cy, layer_w, layer_h, angles_z_rad)
                        };
                    let layer_pointer_uv = [
                        (pointer_world_x - layer_cx) / layer_w.abs().max(1.0) + 0.5,
                        0.5 - (pointer_world_y - layer_cy) / layer_h.abs().max(1.0),
                    ];

                    let base_uv_rect = if compose_src_rt.is_some() {
                        [0.0, 0.0, 1.0, 1.0]
                    } else if let Some(frame) = layer.sprite_frames.get(layer.sprite_idx) {
                        let tw = base_tex.tex_width.max(1) as f32;
                        let th = base_tex.tex_height.max(1) as f32;
                        [
                            frame.x / tw,
                            frame.y / th,
                            (frame.width.abs().max(1.0)) / tw,
                            (frame.height.abs().max(1.0)) / th,
                        ]
                    } else {
                        [
                            0.0,
                            0.0,
                            base_tex.img_width as f32 / base_tex.tex_width.max(1) as f32,
                            base_tex.img_height as f32 / base_tex.tex_height.max(1) as f32,
                        ]
                    };

                    let script_eff_vis = self
                        .script_engine
                        .as_ref()
                        .and_then(|e| e.last_output().layers.get(layer.obj_idx))
                        .map(|s| s.effect_visible.as_slice());

                    let active_effect_indices: Vec<usize> = (0..layer.effects.len())
                        .filter(|&pi| {
                            let pass = &layer.effects[pi];
                            let vis = script_eff_vis
                                .and_then(|v| v.get(pass.effect_idx).copied())
                                .unwrap_or_else(|| {
                                    pass.visible_prop.resolve(true, &self.properties)
                                });
                            vis && state
                                .effect_pipelines
                                .get(&(li, pi))
                                .and_then(Option::as_ref)
                                .is_some()
                        })
                        .collect();

                    if (layer.is_fullscreen_post || layer.is_compose_copy_bg)
                        && active_effect_indices.is_empty()
                    {
                        // Still capture background snapshot into any `_rt_imageLayerComposite_<id>_*`
                        // referenced by downstream layers (e.g. clipping masks).
                        if !layer.capture_composite_rts.is_empty()
                            && quad_draw_slot < MAX_QUAD_DRAWS
                        {
                            let cap_uv = if layer.is_fullscreen_post {
                                [0.0, 0.0, 1.0, 1.0]
                            } else {
                                let w = layer_w.abs().max(1.0);
                                let h = layer_h.abs().max(1.0);
                                [
                                    (layer_cx - w * 0.5) / ortho_w.max(1.0),
                                    1.0 - (layer_cy + h * 0.5) / ortho_h.max(1.0),
                                    w / ortho_w.max(1.0),
                                    h / ortho_h.max(1.0),
                                ]
                            };
                            let cap_offset = (quad_draw_slot as u64) * QUAD_UBO_STRIDE;
                            quad_draw_slot += 1;
                            let cap_u = QuadUniforms {
                                mvp: [
                                    [2.0, 0.0, 0.0, 0.0],
                                    [0.0, 2.0, 0.0, 0.0],
                                    [0.0, 0.0, 1.0, 0.0],
                                    [0.0, 0.0, 0.0, 1.0],
                                ],
                                uv_rect: cap_uv,
                                color_alpha: [1.0, 1.0, 1.0, 1.0],
                                tex_format: 0,
                                _pad: [0; 3],
                            };
                            gpu.queue.write_buffer(
                                &state.quad_uniform_buf,
                                cap_offset,
                                bytemuck::bytes_of(&cap_u),
                            );
                            let cap_bg = gpu.device.create_bind_group(&wgpu::BindGroupDescriptor {
                                label: Some("vitrail-scene-composite-rt-cap-bg"),
                                layout: &state.quad_bgl,
                                entries: &[
                                    wgpu::BindGroupEntry {
                                        binding: 0,
                                        resource: wgpu::BindingResource::Buffer(
                                            wgpu::BufferBinding {
                                                buffer: &state.quad_uniform_buf,
                                                offset: 0,
                                                size: std::num::NonZeroU64::new(
                                                    std::mem::size_of::<QuadUniforms>() as u64,
                                                ),
                                            },
                                        ),
                                    },
                                    wgpu::BindGroupEntry {
                                        binding: 1,
                                        resource: wgpu::BindingResource::TextureView(
                                            &state.scene_fbo.view,
                                        ),
                                    },
                                    wgpu::BindGroupEntry {
                                        binding: 2,
                                        resource: wgpu::BindingResource::Sampler(
                                            &state.sampler_linear_clamp,
                                        ),
                                    },
                                ],
                            });
                            for rt_name in &layer.capture_composite_rts {
                                if let Some(dst) = state.named_effect_fbos.get(rt_name) {
                                    let mut rp =
                                        encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                                            label: Some("vitrail-scene-capture-compose-rt"),
                                            color_attachments: &[Some(
                                                wgpu::RenderPassColorAttachment {
                                                    view: &dst.view,
                                                    depth_slice: None,
                                                    resolve_target: None,
                                                    ops: wgpu::Operations {
                                                        load: wgpu::LoadOp::Clear(
                                                            wgpu::Color::TRANSPARENT,
                                                        ),
                                                        store: wgpu::StoreOp::Store,
                                                    },
                                                },
                                            )],
                                            depth_stencil_attachment: None,
                                            occlusion_query_set: None,
                                            timestamp_writes: None,
                                            multiview_mask: None,
                                        });
                                    rp.set_pipeline(&state.quad_pipelines[&BlendKind::Opaque]);
                                    rp.set_bind_group(0, &cap_bg, &[cap_offset as u32]);
                                    rp.set_vertex_buffer(0, state.quad_vb.slice(..));
                                    rp.set_index_buffer(
                                        state.quad_ib.slice(..),
                                        wgpu::IndexFormat::Uint16,
                                    );
                                    rp.draw_indexed(0..6, 0, 0..1);
                                }
                            }
                        }
                        continue;
                    }

                    let puppet_buf = state.puppet_buffers.get(&li);

                    let (final_view, final_uv_rect, final_sampler, final_tex_format): (
                        &wgpu::TextureView,
                        [f32; 4],
                        &wgpu::Sampler,
                        u32,
                    ) = if !active_effect_indices.is_empty() && quad_draw_slot + 1 < MAX_QUAD_DRAWS
                    {
                        let seed_offset = (quad_draw_slot as u64) * QUAD_UBO_STRIDE;
                        quad_draw_slot += 1;
                        let seed_uv = if layer.is_fullscreen_post {
                            [0.0, 0.0, 1.0, 1.0]
                        } else if layer.is_compose_copy_bg {
                            let w = layer_w.abs().max(1.0);
                            let h = layer_h.abs().max(1.0);
                            [
                                (layer_cx - w * 0.5) / ortho_w.max(1.0),
                                1.0 - (layer_cy + h * 0.5) / ortho_h.max(1.0),
                                w / ortho_w.max(1.0),
                                h / ortho_h.max(1.0),
                            ]
                        } else {
                            base_uv_rect
                        };
                        let active_base_view = layer
                            .sprite_frames
                            .get(layer.sprite_idx)
                            .map(|f| base_tex.view_for_image(f.image_id))
                            .unwrap_or(&base_tex.view);
                        let (seed_view, seed_tex_format) = if let Some(rt) = compose_src_rt {
                            (&rt.view, 0u32)
                        } else if layer.is_fullscreen_post || layer.is_compose_copy_bg {
                            (&state.scene_fbo.view, 0u32)
                        } else {
                            (active_base_view, base_tex.tex0_format)
                        };
                        let seed_u = QuadUniforms {
                            mvp: [
                                [2.0, 0.0, 0.0, 0.0],
                                [0.0, 2.0, 0.0, 0.0],
                                [0.0, 0.0, 1.0, 0.0],
                                [0.0, 0.0, 0.0, 1.0],
                            ],
                            uv_rect: seed_uv,
                            color_alpha: [1.0, 1.0, 1.0, 1.0],
                            tex_format: seed_tex_format,
                            _pad: [0; 3],
                        };
                        gpu.queue.write_buffer(
                            &state.quad_uniform_buf,
                            seed_offset,
                            bytemuck::bytes_of(&seed_u),
                        );
                        let seed_samp = if !layer.is_fullscreen_post
                            && !layer.is_compose_copy_bg
                            && base_tex.nearest
                        {
                            &state.sampler_nearest_clamp
                        } else {
                            &state.sampler_linear_clamp
                        };
                        let seed_bg = gpu.device.create_bind_group(&wgpu::BindGroupDescriptor {
                            label: Some("vitrail-scene-seed-bg"),
                            layout: &state.quad_bgl,
                            entries: &[
                                wgpu::BindGroupEntry {
                                    binding: 0,
                                    resource: wgpu::BindingResource::Buffer(wgpu::BufferBinding {
                                        buffer: &state.quad_uniform_buf,
                                        offset: 0,
                                        size: std::num::NonZeroU64::new(std::mem::size_of::<
                                            QuadUniforms,
                                        >(
                                        )
                                            as u64),
                                    }),
                                },
                                wgpu::BindGroupEntry {
                                    binding: 1,
                                    resource: wgpu::BindingResource::TextureView(seed_view),
                                },
                                wgpu::BindGroupEntry {
                                    binding: 2,
                                    resource: wgpu::BindingResource::Sampler(seed_samp),
                                },
                            ],
                        });
                        {
                            let mut rp = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                                label: Some("vitrail-scene-seed-ping-a"),
                                color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                                    view: &state.ping_a.view,
                                    depth_slice: None,
                                    resolve_target: None,
                                    ops: wgpu::Operations {
                                        load: wgpu::LoadOp::Clear(wgpu::Color::TRANSPARENT),
                                        store: wgpu::StoreOp::Store,
                                    },
                                })],
                                depth_stencil_attachment: None,
                                occlusion_query_set: None,
                                timestamp_writes: None,
                                multiview_mask: None,
                            });
                            // Always seed `ping_a` in base texture UV space so every effect mask
                            // (iris, shake, waterwaves, pulse, etc.) aligns pixel-for-pixel with
                            // `base_tex`; skinned puppet geometry is applied during final composite.
                            rp.set_pipeline(&state.quad_pipelines[&BlendKind::Opaque]);
                            rp.set_bind_group(0, &seed_bg, &[seed_offset as u32]);
                            rp.set_vertex_buffer(0, state.quad_vb.slice(..));
                            rp.set_index_buffer(state.quad_ib.slice(..), wgpu::IndexFormat::Uint16);
                            rp.draw_indexed(0..6, 0, 0..1);
                        }

                        let mut src_is_a = true;
                        for pi in active_effect_indices {
                            let pass = &layer.effects[pi];
                            let Some(gpu_pass) = state
                                .effect_pipelines
                                .get(&(li, pi))
                                .and_then(Option::as_ref)
                            else {
                                continue;
                            };

                            let (prev_rt, pong_rt) = if src_is_a {
                                (&state.ping_a, &state.ping_b)
                            } else {
                                (&state.ping_b, &state.ping_a)
                            };
                            let (dst_rt, writes_to_named_fbo) = if let Some(tname) = &pass.target
                                && let Some(named_rt) = state.named_effect_fbos.get(tname)
                            {
                                (named_rt, true)
                            } else {
                                (pong_rt, false)
                            };

                            let resolve_bound_rt =
                                |slot: usize| -> Option<(&RenderTargetTex, bool)> {
                                    if let Some((_, bname)) =
                                        pass.bind.iter().find(|(idx, _)| *idx == slot)
                                    {
                                        if bname.eq_ignore_ascii_case("previous") {
                                            return Some((prev_rt, true));
                                        }
                                        if bname.eq_ignore_ascii_case("_rt_FullFrameBuffer") {
                                            return Some((&state.scene_fbo, false));
                                        }
                                        // Guard against read+write hazard on the same named FBO
                                        if pass.target.as_deref() == Some(bname.as_str()) {
                                            return Some((prev_rt, true));
                                        }
                                        if let Some(named) = state.named_effect_fbos.get(bname) {
                                            return Some((named, false));
                                        }
                                        return Some((prev_rt, true));
                                    }
                                    if slot == 0 {
                                        Some((prev_rt, true))
                                    } else {
                                        None
                                    }
                                };

                            let (layer_eff_w, layer_eff_h) = if layer.is_fullscreen_post {
                                (ortho_w.max(1.0), ortho_h.max(1.0))
                            } else {
                                (layer_w.abs().max(1.0), layer_h.abs().max(1.0))
                            };
                            let mut tex_res = [[1.0f32; 4]; 8];
                            for (slot, res) in tex_res.iter_mut().enumerate() {
                                if let Some((bound_rt, is_layer_ping)) = resolve_bound_rt(slot) {
                                    if is_layer_ping {
                                        *res = [layer_eff_w, layer_eff_h, layer_eff_w, layer_eff_h];
                                    } else {
                                        *res = [
                                            bound_rt.width as f32,
                                            bound_rt.height as f32,
                                            bound_rt.width as f32,
                                            bound_rt.height as f32,
                                        ];
                                    }
                                } else if let Some(Some(p)) = pass.aux_textures.get(slot)
                                    && let Some(t) = state.textures.get(p)
                                {
                                    *res = [
                                        t.tex_width as f32,
                                        t.tex_height as f32,
                                        t.img_width as f32,
                                        t.img_height as f32,
                                    ];
                                }
                            }

                            if let Some(ubo) = &gpu_pass.uniform_buffer {
                                let packed = self.pack_effect_uniforms(
                                    &pass.program.reflection,
                                    &pass.constants,
                                    layer.obj_idx,
                                    pass.effect_idx,
                                    pass.pass_idx,
                                    &tex_res,
                                    layer_pointer_uv,
                                    color,
                                    alpha,
                                );
                                gpu.queue.write_buffer(ubo, 0, &packed);
                            }

                            let mut bg_entries = Vec::new();
                            if let Some(ubo) = &gpu_pass.uniform_buffer {
                                bg_entries.push(wgpu::BindGroupEntry {
                                    binding: 0,
                                    resource: ubo.as_entire_binding(),
                                });
                            }
                            for tb in &pass.program.reflection.textures {
                                let (tview, tsamp): (&wgpu::TextureView, &wgpu::Sampler) =
                                    if let Some((bound_rt, _)) = resolve_bound_rt(tb.slot as usize)
                                    {
                                        (&bound_rt.view, &state.sampler_linear_clamp)
                                    } else if let Some(aux_path) = pass
                                        .aux_textures
                                        .get(tb.slot as usize)
                                        .and_then(Option::as_deref)
                                        && let Some(aux_tex) = state.textures.get(aux_path)
                                    {
                                        let force_clamp = aux_tex.clamp_uvs
                                            || aux_path.to_ascii_lowercase().contains("particle/");
                                        let samp = if aux_tex.nearest {
                                            &state.sampler_nearest_clamp
                                        } else if force_clamp {
                                            &state.sampler_linear_clamp
                                        } else {
                                            &state.sampler_linear_repeat
                                        };
                                        (&aux_tex.view, samp)
                                    } else {
                                        (&state.fallback_white_view, &state.sampler_linear_repeat)
                                    };

                                bg_entries.push(wgpu::BindGroupEntry {
                                    binding: tb.tex_binding,
                                    resource: wgpu::BindingResource::TextureView(tview),
                                });
                                bg_entries.push(wgpu::BindGroupEntry {
                                    binding: tb.sampler_binding,
                                    resource: wgpu::BindingResource::Sampler(tsamp),
                                });
                            }

                            let eff_bg = gpu.device.create_bind_group(&wgpu::BindGroupDescriptor {
                                label: Some("vitrail-scene-effect-bg"),
                                layout: &gpu_pass.bind_group_layout,
                                entries: &bg_entries,
                            });

                            {
                                let mut rp =
                                    encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                                        label: Some(&format!(
                                            "vitrail-scene-effect-{}-{}",
                                            layer.name, pass.shader_name
                                        )),
                                        color_attachments: &[Some(
                                            wgpu::RenderPassColorAttachment {
                                                view: &dst_rt.view,
                                                depth_slice: None,
                                                resolve_target: None,
                                                ops: wgpu::Operations {
                                                    load: wgpu::LoadOp::Clear(
                                                        wgpu::Color::TRANSPARENT,
                                                    ),
                                                    store: wgpu::StoreOp::Store,
                                                },
                                            },
                                        )],
                                        depth_stencil_attachment: None,
                                        occlusion_query_set: None,
                                        timestamp_writes: None,
                                        multiview_mask: None,
                                    });
                                rp.set_pipeline(&gpu_pass.pipeline);
                                rp.set_bind_group(0, &eff_bg, &[]);
                                rp.set_vertex_buffer(0, state.ndc_vb.slice(..));
                                rp.set_index_buffer(
                                    state.quad_ib.slice(..),
                                    wgpu::IndexFormat::Uint16,
                                );
                                rp.draw_indexed(0..6, 0, 0..1);
                            }

                            if !writes_to_named_fbo {
                                src_is_a = !src_is_a;
                            }
                        }

                        let out_rt = if src_is_a {
                            &state.ping_a
                        } else {
                            &state.ping_b
                        };
                        (
                            &out_rt.view,
                            [0.0, 0.0, 1.0, 1.0],
                            &state.sampler_linear_clamp,
                            0u32,
                        )
                    } else {
                        let samp = if base_tex.nearest {
                            &state.sampler_nearest_clamp
                        } else if base_tex.clamp_uvs {
                            &state.sampler_linear_clamp
                        } else {
                            &state.sampler_linear_repeat
                        };
                        let active_base_view = layer
                            .sprite_frames
                            .get(layer.sprite_idx)
                            .map(|f| base_tex.view_for_image(f.image_id))
                            .unwrap_or(&base_tex.view);
                        if let Some(rt) = compose_src_rt {
                            (&rt.view, base_uv_rect, &state.sampler_linear_clamp, 0)
                        } else {
                            (active_base_view, base_uv_rect, samp, base_tex.tex0_format)
                        }
                    };

                    if !layer.capture_composite_rts.is_empty() && quad_draw_slot < MAX_QUAD_DRAWS {
                        let cap_offset = (quad_draw_slot as u64) * QUAD_UBO_STRIDE;
                        quad_draw_slot += 1;
                        let cap_u = QuadUniforms {
                            mvp: [
                                [2.0, 0.0, 0.0, 0.0],
                                [0.0, 2.0, 0.0, 0.0],
                                [0.0, 0.0, 1.0, 0.0],
                                [0.0, 0.0, 0.0, 1.0],
                            ],
                            uv_rect: final_uv_rect,
                            color_alpha: [color[0], color[1], color[2], alpha],
                            tex_format: final_tex_format,
                            _pad: [0; 3],
                        };
                        gpu.queue.write_buffer(
                            &state.quad_uniform_buf,
                            cap_offset,
                            bytemuck::bytes_of(&cap_u),
                        );
                        let cap_bg = gpu.device.create_bind_group(&wgpu::BindGroupDescriptor {
                            label: Some("vitrail-scene-layer-rt-cap-bg"),
                            layout: &state.quad_bgl,
                            entries: &[
                                wgpu::BindGroupEntry {
                                    binding: 0,
                                    resource: wgpu::BindingResource::Buffer(wgpu::BufferBinding {
                                        buffer: &state.quad_uniform_buf,
                                        offset: 0,
                                        size: std::num::NonZeroU64::new(std::mem::size_of::<
                                            QuadUniforms,
                                        >(
                                        )
                                            as u64),
                                    }),
                                },
                                wgpu::BindGroupEntry {
                                    binding: 1,
                                    resource: wgpu::BindingResource::TextureView(final_view),
                                },
                                wgpu::BindGroupEntry {
                                    binding: 2,
                                    resource: wgpu::BindingResource::Sampler(final_sampler),
                                },
                            ],
                        });
                        for rt_name in &layer.capture_composite_rts {
                            if let Some(dst) = state.named_effect_fbos.get(rt_name) {
                                let mut rp =
                                    encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                                        label: Some("vitrail-scene-capture-layer-rt"),
                                        color_attachments: &[Some(
                                            wgpu::RenderPassColorAttachment {
                                                view: &dst.view,
                                                depth_slice: None,
                                                resolve_target: None,
                                                ops: wgpu::Operations {
                                                    load: wgpu::LoadOp::Clear(
                                                        wgpu::Color::TRANSPARENT,
                                                    ),
                                                    store: wgpu::StoreOp::Store,
                                                },
                                            },
                                        )],
                                        depth_stencil_attachment: None,
                                        occlusion_query_set: None,
                                        timestamp_writes: None,
                                        multiview_mask: None,
                                    });
                                rp.set_pipeline(&state.quad_pipelines[&BlendKind::Opaque]);
                                rp.set_bind_group(0, &cap_bg, &[cap_offset as u32]);
                                rp.set_vertex_buffer(0, state.quad_vb.slice(..));
                                rp.set_index_buffer(
                                    state.quad_ib.slice(..),
                                    wgpu::IndexFormat::Uint16,
                                );
                                rp.draw_indexed(0..6, 0, 0..1);
                            }
                        }
                    }

                    let mvp = ortho_quad_mvp(
                        ortho_w,
                        ortho_h,
                        layer_cx,
                        layer_cy,
                        layer_w,
                        layer_h,
                        angles_z_rad,
                    );
                    if quad_draw_slot >= MAX_QUAD_DRAWS {
                        continue;
                    }
                    let quad_offset = (quad_draw_slot as u64) * QUAD_UBO_STRIDE;
                    quad_draw_slot += 1;

                    let quad_u = QuadUniforms {
                        mvp,
                        uv_rect: final_uv_rect,
                        color_alpha: [color[0], color[1], color[2], alpha],
                        tex_format: final_tex_format,
                        _pad: [0; 3],
                    };
                    gpu.queue.write_buffer(
                        &state.quad_uniform_buf,
                        quad_offset,
                        bytemuck::bytes_of(&quad_u),
                    );

                    let bg = gpu.device.create_bind_group(&wgpu::BindGroupDescriptor {
                        label: Some("vitrail-scene-composite-bg"),
                        layout: &state.quad_bgl,
                        entries: &[
                            wgpu::BindGroupEntry {
                                binding: 0,
                                resource: wgpu::BindingResource::Buffer(wgpu::BufferBinding {
                                    buffer: &state.quad_uniform_buf,
                                    offset: 0,
                                    size: std::num::NonZeroU64::new(
                                        std::mem::size_of::<QuadUniforms>() as u64,
                                    ),
                                }),
                            },
                            wgpu::BindGroupEntry {
                                binding: 1,
                                resource: wgpu::BindingResource::TextureView(final_view),
                            },
                            wgpu::BindGroupEntry {
                                binding: 2,
                                resource: wgpu::BindingResource::Sampler(final_sampler),
                            },
                        ],
                    });

                    {
                        let layer_target_view = layer
                            .target_compose_rt
                            .as_deref()
                            .and_then(|rt| state.named_effect_fbos.get(rt))
                            .map(|t| &t.view)
                            .unwrap_or(&state.scene_fbo.view);
                        let mut rp = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                            label: Some(&format!("vitrail-scene-layer-{}", layer.name)),
                            color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                                view: layer_target_view,
                                depth_slice: None,
                                resolve_target: None,
                                ops: wgpu::Operations {
                                    load: wgpu::LoadOp::Load,
                                    store: wgpu::StoreOp::Store,
                                },
                            })],
                            depth_stencil_attachment: None,
                            occlusion_query_set: None,
                            timestamp_writes: None,
                            multiview_mask: None,
                        });
                        let pipe = state
                            .quad_pipelines
                            .get(&layer.blend)
                            .unwrap_or(&state.quad_pipelines[&BlendKind::Translucent]);
                        rp.set_pipeline(pipe);
                        rp.set_bind_group(0, &bg, &[quad_offset as u32]);
                        if let Some(pb) = puppet_buf {
                            if (self.scene.general.perspective || self.scene.camera.is_some())
                                && let Some(depth_tex) = &state.depth_tex
                            {
                                drop(rp);
                                let cam = if let Some(sc) = &self.scene.camera {
                                    crate::scene3d::PerspectiveCamera::from_scene_camera(
                                        sc,
                                        self.elapsed_secs,
                                        self.pointer_smoothed,
                                        self.scene
                                            .general
                                            .cameraparallaxamount
                                            .resolve(0.0, &self.properties),
                                    )
                                } else {
                                    crate::scene3d::PerspectiveCamera {
                                        fov_deg: self.scene.general.fov,
                                        near_z: self.scene.general.nearz,
                                        far_z: self.scene.general.farz,
                                        ..Default::default()
                                    }
                                };
                                let light_u = crate::scene3d::LightingV1Uniforms::from_scene(
                                    &self.scene.general,
                                    &self.scene.lights,
                                    cam.eye,
                                );
                                gpu.queue.write_buffer(
                                    &state.lighting_uniform_buf,
                                    0,
                                    bytemuck::bytes_of(&light_u),
                                );
                                let aspect = (ortho_w.max(1.0)) / (ortho_h.max(1.0));
                                let vp = cam.view_proj_matrix(aspect);
                                let model_m = [
                                    [scale[0], 0.0, 0.0, 0.0],
                                    [0.0, scale[1], 0.0, 0.0],
                                    [0.0, 0.0, scale[2], 0.0],
                                    [origin[0], origin[1], origin[2], 1.0],
                                ];
                                let mesh_u = Mesh3DUniforms {
                                    mvp: crate::scene3d::mul_mat4(vp, model_m),
                                    model: model_m,
                                    color_alpha: [color[0], color[1], color[2], alpha],
                                };
                                gpu.queue.write_buffer(
                                    &state.mesh3d_uniform_buf,
                                    0,
                                    bytemuck::bytes_of(&mesh_u),
                                );
                                let bg3d =
                                    gpu.device.create_bind_group(&wgpu::BindGroupDescriptor {
                                        label: Some("vitrail-mesh3d-bg"),
                                        layout: &state.mesh3d_bgl,
                                        entries: &[
                                            wgpu::BindGroupEntry {
                                                binding: 0,
                                                resource: state
                                                    .mesh3d_uniform_buf
                                                    .as_entire_binding(),
                                            },
                                            wgpu::BindGroupEntry {
                                                binding: 1,
                                                resource: state
                                                    .lighting_uniform_buf
                                                    .as_entire_binding(),
                                            },
                                            wgpu::BindGroupEntry {
                                                binding: 2,
                                                resource: wgpu::BindingResource::TextureView(
                                                    final_view,
                                                ),
                                            },
                                            wgpu::BindGroupEntry {
                                                binding: 3,
                                                resource: wgpu::BindingResource::Sampler(
                                                    final_sampler,
                                                ),
                                            },
                                        ],
                                    });
                                let mut rp3d =
                                    encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                                        label: Some("vitrail-scene-mesh3d-pass"),
                                        color_attachments: &[Some(
                                            wgpu::RenderPassColorAttachment {
                                                view: &state.scene_fbo.view,
                                                depth_slice: None,
                                                resolve_target: None,
                                                ops: wgpu::Operations {
                                                    load: wgpu::LoadOp::Load,
                                                    store: wgpu::StoreOp::Store,
                                                },
                                            },
                                        )],
                                        depth_stencil_attachment: Some(
                                            wgpu::RenderPassDepthStencilAttachment {
                                                view: &depth_tex.view,
                                                depth_ops: Some(wgpu::Operations {
                                                    load: wgpu::LoadOp::Clear(1.0),
                                                    store: wgpu::StoreOp::Store,
                                                }),
                                                stencil_ops: None,
                                            },
                                        ),
                                        occlusion_query_set: None,
                                        timestamp_writes: None,
                                        multiview_mask: None,
                                    });
                                let pipe3d = state
                                    .mesh3d_pipelines
                                    .get(&(layer.blend, layer.cull_mode))
                                    .unwrap_or(
                                        &state.mesh3d_pipelines[&(BlendKind::Translucent, None)],
                                    );
                                rp3d.set_pipeline(pipe3d);
                                rp3d.set_bind_group(0, &bg3d, &[]);
                                rp3d.set_vertex_buffer(0, pb.mesh3d_vb.slice(..));
                                rp3d.set_index_buffer(pb.ib.slice(..), wgpu::IndexFormat::Uint16);
                                rp3d.draw_indexed(0..pb.index_count, 0, 0..1);
                            } else {
                                rp.set_vertex_buffer(0, pb.vb.slice(..));
                                rp.set_index_buffer(pb.ib.slice(..), wgpu::IndexFormat::Uint16);
                                rp.draw_indexed(0..pb.index_count, 0, 0..1);
                            }
                        } else {
                            rp.set_vertex_buffer(0, state.quad_vb.slice(..));
                            rp.set_index_buffer(state.quad_ib.slice(..), wgpu::IndexFormat::Uint16);
                            rp.draw_indexed(0..6, 0, 0..1);
                        }
                    }
                }
            }
        }

        let bloom_enabled = self.scene.general.bloom.resolve(false, &self.properties);
        let bloom_strength = if bloom_enabled {
            self.scene
                .general
                .bloomstrength
                .resolve(0.5, &self.properties)
                .clamp(0.0, 8.0)
        } else {
            0.0
        };
        let bloom_threshold = self
            .scene
            .general
            .bloomthreshold
            .resolve(0.65, &self.properties)
            .clamp(0.0, 4.0);

        if bloom_strength > 0.0 {
            let bw = state.bloom_a.width.max(1) as f32;
            let bh = state.bloom_a.height.max(1) as f32;
            let texel = [1.0 / bw, 1.0 / bh];
            let extract_u = BloomUniforms {
                texel_size: texel,
                direction: [0.0, 0.0],
                threshold: bloom_threshold,
                _pad0: 0.0,
                _pad1: 0.0,
                _pad2: 0.0,
            };
            let blur_h_u = BloomUniforms {
                texel_size: texel,
                direction: [1.0, 0.0],
                threshold: bloom_threshold,
                _pad0: 0.0,
                _pad1: 0.0,
                _pad2: 0.0,
            };
            let blur_v_u = BloomUniforms {
                texel_size: texel,
                direction: [0.0, 1.0],
                threshold: bloom_threshold,
                _pad0: 0.0,
                _pad1: 0.0,
                _pad2: 0.0,
            };
            gpu.queue
                .write_buffer(&state.bloom_uniform_buf, 0, bytemuck::bytes_of(&extract_u));
            gpu.queue.write_buffer(
                &state.bloom_uniform_buf,
                QUAD_UBO_STRIDE,
                bytemuck::bytes_of(&blur_h_u),
            );
            gpu.queue.write_buffer(
                &state.bloom_uniform_buf,
                QUAD_UBO_STRIDE * 2,
                bytemuck::bytes_of(&blur_v_u),
            );

            let run_bloom_pass = |enc: &mut wgpu::CommandEncoder,
                                  label: &str,
                                  pipe: &wgpu::RenderPipeline,
                                  src_view: &wgpu::TextureView,
                                  dst_view: &wgpu::TextureView,
                                  dyn_offset: u32| {
                let bg = gpu.device.create_bind_group(&wgpu::BindGroupDescriptor {
                    label: Some(label),
                    layout: &state.bloom_bgl,
                    entries: &[
                        wgpu::BindGroupEntry {
                            binding: 0,
                            resource: wgpu::BindingResource::Buffer(wgpu::BufferBinding {
                                buffer: &state.bloom_uniform_buf,
                                offset: 0,
                                size: std::num::NonZeroU64::new(
                                    std::mem::size_of::<BloomUniforms>() as u64,
                                ),
                            }),
                        },
                        wgpu::BindGroupEntry {
                            binding: 1,
                            resource: wgpu::BindingResource::TextureView(src_view),
                        },
                        wgpu::BindGroupEntry {
                            binding: 2,
                            resource: wgpu::BindingResource::Sampler(&state.sampler_linear_clamp),
                        },
                    ],
                });
                let mut rp = enc.begin_render_pass(&wgpu::RenderPassDescriptor {
                    label: Some(label),
                    color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                        view: dst_view,
                        depth_slice: None,
                        resolve_target: None,
                        ops: wgpu::Operations {
                            load: wgpu::LoadOp::Clear(wgpu::Color::BLACK),
                            store: wgpu::StoreOp::Store,
                        },
                    })],
                    depth_stencil_attachment: None,
                    occlusion_query_set: None,
                    timestamp_writes: None,
                    multiview_mask: None,
                });
                rp.set_pipeline(pipe);
                rp.set_bind_group(0, &bg, &[dyn_offset]);
                rp.draw(0..3, 0..1);
            };

            run_bloom_pass(
                &mut encoder,
                "vitrail-bloom-extract",
                &state.bloom_extract_pipeline,
                &state.scene_fbo.view,
                &state.bloom_a.view,
                0,
            );
            run_bloom_pass(
                &mut encoder,
                "vitrail-bloom-blur-h",
                &state.bloom_blur_pipeline,
                &state.bloom_a.view,
                &state.bloom_b.view,
                QUAD_UBO_STRIDE as u32,
            );
            run_bloom_pass(
                &mut encoder,
                "vitrail-bloom-blur-v",
                &state.bloom_blur_pipeline,
                &state.bloom_b.view,
                &state.bloom_a.view,
                (QUAD_UBO_STRIDE * 2) as u32,
            );
        }

        // Step 4: Present scene_fbo onto swapchain view with configured fit framing, bloom & sRGB transfer.
        let present_u = PresentUniforms {
            surface_size: [surf_w, surf_h],
            scene_size: [ortho_w, ortho_h],
            fit_mode: self.fit.shader_id(),
            target_is_srgb: u32::from(format.is_srgb()),
            align_x: self.align_x,
            align_y: self.align_y,
            bloom_strength,
            _pad0: 0,
            _pad1: 0,
            _pad2: 0,
            span_rect: self.span_region.unwrap_or([0.0, 0.0, 1.0, 1.0]),
        };
        gpu.queue.write_buffer(
            &state.present_uniform_buf,
            0,
            bytemuck::bytes_of(&present_u),
        );

        let bloom_view = if bloom_strength > 0.0 {
            &state.bloom_a.view
        } else {
            &state.fallback_black_view
        };

        let present_bg = gpu.device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("vitrail-scene-present-bg"),
            layout: &state.present_bgl,
            entries: &[
                wgpu::BindGroupEntry {
                    binding: 0,
                    resource: state.present_uniform_buf.as_entire_binding(),
                },
                wgpu::BindGroupEntry {
                    binding: 1,
                    resource: wgpu::BindingResource::TextureView(&state.scene_fbo.view),
                },
                wgpu::BindGroupEntry {
                    binding: 2,
                    resource: wgpu::BindingResource::Sampler(&state.sampler_linear_clamp),
                },
                wgpu::BindGroupEntry {
                    binding: 3,
                    resource: wgpu::BindingResource::TextureView(bloom_view),
                },
            ],
        });

        {
            let mut rp = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("vitrail-scene-present"),
                color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                    view,
                    depth_slice: None,
                    resolve_target: None,
                    ops: wgpu::Operations {
                        load: wgpu::LoadOp::Clear(wgpu::Color::BLACK),
                        store: wgpu::StoreOp::Store,
                    },
                })],
                depth_stencil_attachment: None,
                occlusion_query_set: None,
                timestamp_writes: None,
                multiview_mask: None,
            });
            rp.set_pipeline(&state.present_pipeline);
            rp.set_bind_group(0, &present_bg, &[]);
            rp.draw(0..3, 0..1);
        }

        gpu.queue.submit(Some(encoder.finish()));
        Ok(())
    }

    fn release_gpu_resources(&mut self) {
        self.audio_monitor.set_active(false);
        if let Some(lease) = &mut self.sound_lease {
            lease.set_paused(true);
        }
        if let Some(mut state) = self.gpu.take() {
            for entry in state.textures.values_mut() {
                if let Some(vid) = &mut entry.video_driver {
                    vid.release_gpu_resources();
                }
            }
        }
    }
}

#[allow(dead_code)]
fn _keep_tex_flags_imported(_: TexFlags) {}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn downscale_rgba8_bilinear_preserves_bounds_and_channels() {
        // 4x2 checkerboard of solid red and solid blue with varying alpha.
        let mut src = Vec::with_capacity(4 * 2 * 4);
        for y in 0..2 {
            for x in 0..4 {
                if x < 2 {
                    src.extend_from_slice(&[200, 40, 20, if y == 0 { 255 } else { 128 }]);
                } else {
                    src.extend_from_slice(&[20, 40, 200, 255]);
                }
            }
        }
        let dst = downscale_rgba8_bilinear(&src, 4, 2, 2, 1);
        assert_eq!(dst.len(), 2 * 4);
        // Left output pixel averages the left 2x2 red block
        assert_eq!(dst[0], 200);
        assert_eq!(dst[1], 40);
        assert_eq!(dst[2], 20);
        assert!(dst[3] >= 190 && dst[3] <= 193);
        // Right output pixel averages the right 2x2 blue block
        assert_eq!(dst[4], 20);
        assert_eq!(dst[5], 40);
        assert_eq!(dst[6], 200);
        assert_eq!(dst[7], 255);
    }

    #[test]
    fn parented_layers_inherit_root_parallax_and_travel_scales_by_amount() {
        let mk_node = |parent_idx, parallax_depth| ObjectHierarchyNode {
            parent_idx,
            attachment: None,
            origin: [0.0; 3],
            scale: [1.0; 3],
            angles: [0.0; 3],
            parallax_depth,
            origin_prop: vitrail_format::SceneValue::default(),
            scale_prop: vitrail_format::SceneValue::default(),
            angles_prop: vitrail_format::SceneValue::default(),
            visible_prop: vitrail_format::SceneValue::default(),
            alpha_prop: vitrail_format::SceneValue::default(),
        };
        let hierarchy = vec![
            mk_node(None, [0.0, 0.0]),
            mk_node(Some(0), [1.0, 1.0]),
            mk_node(Some(1), [0.5, 0.5]),
            mk_node(None, [0.75, 0.25]),
        ];
        assert_eq!(
            resolve_root_parallax_depth(&hierarchy, 1, [1.0, 1.0]),
            [0.0, 0.0]
        );
        assert_eq!(
            resolve_root_parallax_depth(&hierarchy, 2, [0.5, 0.5]),
            [0.0, 0.0]
        );
        assert_eq!(
            resolve_root_parallax_depth(&hierarchy, 3, [1.0, 1.0]),
            [0.75, 0.25]
        );
        // Wide scene (cover_hidden=0.25) with 1% parallax_amount must scale down proportionally.
        let travel_small = compute_parallax_travel(5160.0, 0.25, 0.01);
        assert!((travel_small - 12.9).abs() < 0.1);
        assert_eq!(compute_parallax_travel(5160.0, 0.25, 0.0), 0.0);
    }

    #[test]
    fn screen_uv_to_scene_uv_respects_ultrawide_cover_alignment() {
        let surf_aspect = 3440.0 / 1440.0;
        let scene_aspect = 16.0 / 9.0;
        let top = screen_uv_to_scene_uv(
            [0.5, 0.0],
            surf_aspect,
            scene_aspect,
            VideoFitMode::Cover,
            0.5,
            0.0,
        );
        let mid = screen_uv_to_scene_uv(
            [0.5, 0.5],
            surf_aspect,
            scene_aspect,
            VideoFitMode::Cover,
            0.5,
            0.5,
        );
        let bot = screen_uv_to_scene_uv(
            [0.5, 1.0],
            surf_aspect,
            scene_aspect,
            VideoFitMode::Cover,
            0.5,
            1.0,
        );
        assert!(
            top[1].abs() < 1e-5,
            "align_y=0.0 at top should map to 0.0, got {}",
            top[1]
        );
        assert!((mid[1] - 0.5).abs() < 1e-5);
        assert!(
            (bot[1] - 1.0).abs() < 1e-5,
            "align_y=1.0 at bottom should map to 1.0, got {}",
            bot[1]
        );
    }
}
