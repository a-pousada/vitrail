use crate::MediaPlaybackSnapshot;
use crate::audio_fft::{AudioMonitorLease, AudioSpectrumFrame};
use crate::bc3_compress::is_data_texture_path;
use crate::gpu::{
    EffectPipelineCacheKey, SharedEffectPipeline, SharedGpuTexture, trim_allocator_memory,
};
use crate::particles::{
    PARTICLE_WGSL, ParticleRuntimeOverrides, ParticleSystemInstance, ParticleUniforms,
    ParticleVertex, generate_soft_radial_glow_rgba,
};
use crate::scene_audio::{SceneAudioLease, SceneSoundTrackSpec, SoundPlaybackMode};
use crate::scenescript::{
    ParticleOverrideField, SceneScriptEngine, SceneScriptUserUpdate, ScriptBindingSpec,
    ScriptLayerInit, ScriptTarget, ScriptVal,
};
use crate::text::{
    RasterizedText, TextDropShadow, TextHAlign, TextLayerStyle, TextRasterizer, TextVAlign,
};
use crate::{GpuContext, SharedVideoPool, VideoWallpaper, WallpaperInstance};
use anyhow::{Context, Result};
use bytemuck::{Pod, Zeroable};
use parking_lot::Mutex;
use serde_json::Value;
use std::collections::{BTreeMap, HashMap};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, SystemTime, UNIX_EPOCH};
use tracing::{debug, info, warn};
use vitrail_format::mdl::{MdlAnimPlayback, MdlEvalScratch, MdlMesh};
use vitrail_format::particle::ParticleDocument;
use vitrail_format::properties::{default_property_map, parse_project_properties_str};
use vitrail_format::scene::{
    AnimationLayerDef, EffectDocument, MaterialDocument, ModelDocument, ParticleInstanceOverride,
    SceneDocument, SceneTimelineAnimation, SceneValue, extract_shader_constant_script,
    parse_json_lenient, parse_vec2, parse_vec3, resolve_shader_constant,
    resolve_shader_constant_animated,
};
use vitrail_format::tex::{
    TexFlags, TexFormat, TexHeaderMeta, TexImage, TexPayload, decode_bc_to_rgba8,
};
use vitrail_format::vfs::SceneVfs;
use vitrail_proto::{QualityConfig, ScenePropertyValue, VideoFitMode, WallpaperSpec};
use vitrail_shader::{
    CompiledShaderProgram, ShaderReflection, UniformField, UniformGlslType, compile_we_shader_pair,
};

pub const SCENE_BLIT_WGSL: &str = include_str!("shaders/scene_blit.wgsl");

const MAX_SCENE_FBO_DIM: u32 = 3840;
const MAX_EFFECT_FBO_DIM: u32 = 3840;
/// Minimum width or height (in pixels) for large color/albedo RGBA8 textures to be
/// GPU-compressed into BC3 (4:1 VRAM savings) when hardware BC compression is supported.
const BC3_COMPRESS_MIN_DIM: u32 = 1024;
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
    fn cache_discriminant(self) -> u8 {
        match self {
            Self::Translucent => 0,
            Self::Additive => 1,
            Self::Screen => 2,
            Self::Lighten => 3,
            Self::Multiply => 4,
            Self::Opaque => 5,
        }
    }

    fn from_we(blending: Option<&str>, color_blend_mode: i32) -> Self {
        // Wallpaper Engine `colorBlendMode` overrides the base material `"translucent"` mode
        // (from `common_blending.h`: 6/10 = Lighten/Max, 7/8 = Screen/Dodge, 9/31/32 = Add, 2 = Multiply).
        match color_blend_mode {
            9 | 22 | 31 | 32 => return Self::Additive,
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

#[derive(Clone)]
struct PreparedEffectPass {
    effect_idx: usize,
    pass_idx: usize,
    shader_name: String,
    program: Arc<CompiledShaderProgram>,
    constants: BTreeMap<String, Value>,
    aux_textures: Vec<Option<String>>,
    target: Option<String>,
    bind: Vec<(usize, String)>,
    visible_prop: vitrail_format::SceneValue<bool>,
    blend: BlendKind,
}

#[derive(Clone)]
struct PreparedPuppet {
    mesh: Arc<MdlMesh>,
    anim_layers: Vec<AnimationLayerDef>,
}

struct PreparedTextLayer {
    template_idx: usize,
    obj_idx: usize,
    layer_idx: usize,
    tex_key: String,
    text_prop: SceneValue<String>,
    style: TextLayerStyle,
    last_text: String,
    current_rgba: RasterizedText,
    dirty: bool,
}

#[derive(Clone)]
struct PreparedTextTemplate {
    obj_idx: usize,
    layer_idx: usize,
    tex_key: String,
    text_prop: SceneValue<String>,
    font: Option<String>,
    pointsize: SceneValue<f32>,
    horizontal_align: TextHAlign,
    vertical_align: TextVAlign,
    padding: SceneValue<f32>,
    limit_width: SceneValue<bool>,
    max_width: SceneValue<f32>,
    limit_rows: SceneValue<bool>,
    max_rows: SceneValue<f32>,
    opaque_background: SceneValue<bool>,
    background_color: SceneValue<String>,
    drop_shadow: Option<vitrail_format::scene::TextDropShadowDef>,
}

#[derive(Clone)]
struct PreparedParticleTemplate {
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
    refract_tex_path: Option<String>,
    refract_amount: f32,
    overbright: f32,
    target_compose_rt: Option<String>,
    sprite_frames: Vec<vitrail_format::TexSpriteFrame>,
    atlas_size: [u32; 2],
    blend: BlendKind,
    is_refract: bool,
    doc: ParticleDocument,
    seed: u64,
}

#[derive(Clone)]
struct PreparedSoundTemplate {
    name: String,
    files: Vec<PathBuf>,
    mode: SoundPlaybackMode,
    min_time: f32,
    max_time: f32,
    start_silent: bool,
    visible: SceneValue<bool>,
    volume: SceneValue<f32>,
}

/// Immutable parsed scene assets deduplicated across monitors via `SharedVideoPool`'s
/// `Weak` cache. Keeps zero uncompressed `.tex` pixel payloads in CPU RAM.
pub(crate) struct PreparedSceneAssets {
    canonical_path: PathBuf,
    scene: SceneDocument,
    project_default_properties: BTreeMap<String, ScenePropertyValue>,
    ortho_width: u32,
    ortho_height: u32,
    hierarchy: Vec<ObjectHierarchyNode>,
    layer_templates: Vec<PreparedLayer>,
    text_templates: Vec<PreparedTextTemplate>,
    vfs_fonts: Vec<(String, Vec<u8>)>,
    particle_templates: Vec<PreparedParticleTemplate>,
    draw_order: Vec<DrawItem>,
    sound_templates: Vec<PreparedSoundTemplate>,
    tex_headers: HashMap<String, TexHeaderMeta>,
    texture_vpaths: Vec<String>,
    effect_fbo_specs: BTreeMap<String, f32>,
    composite_rt_dims: BTreeMap<String, (u32, u32)>,
    isolated_compose_rts: Vec<String>,
    any_shader_uses_pointer: bool,
    any_shader_uses_audio: bool,
    any_layer_has_effects: bool,
    solid_count: usize,
    puppet_count: usize,
    compiled_effects_count: usize,
    skipped_effects_count: usize,
}

#[derive(Clone)]
struct PreparedLayer {
    obj_idx: usize,
    #[allow(dead_code)]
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
    /// Normalized local-space offset from `origin` to the quad center in multiples of
    /// `(width, height)`: e.g. `left => +0.5`, `right => -0.5`, `bottom => +0.5`, `top => -0.5`.
    pivot_norm: [f32; 2],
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
    puppet: Option<PreparedPuppet>,
}

struct PreparedParticleLayer {
    obj_idx: usize,
    #[allow(dead_code)]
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
    refract_tex_path: Option<String>,
    refract_amount: f32,
    overbright: f32,
    target_compose_rt: Option<String>,
    sprite_frames: Vec<vitrail_format::TexSpriteFrame>,
    atlas_size: [u32; 2],
    blend: BlendKind,
    is_refract: bool,
    system: ParticleSystemInstance,
}

#[derive(Debug, Clone, Copy)]
enum DrawItem {
    ImageLayer(usize),
    ParticleLayer(usize),
}

#[derive(Clone)]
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
    ib: wgpu::Buffer,
    index_count: u32,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
enum PingTier {
    Full,
    Half,
    Quarter,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum QuadDrawSource {
    BaseTex { image_id: u32 },
    ComposeSrcRt,
    PingOut { tier: PingTier, is_a: bool },
}

#[derive(Debug, Clone, Copy)]
enum PendingDraw {
    Particle {
        particle_idx: usize,
        blend: BlendKind,
        ubo_offset: u32,
        v_start: u32,
        v_end: u32,
    },
    Quad {
        layer_idx: usize,
        blend: BlendKind,
        ubo_offset: u32,
        source: QuadDrawSource,
    },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum BatchTarget<'a> {
    None,
    SceneFbo,
    Named(&'a str),
}

#[allow(clippy::too_many_arguments)]
fn flush_pending_draws(
    encoder: &mut wgpu::CommandEncoder,
    pending: &mut Vec<PendingDraw>,
    target: BatchTarget<'_>,
    scene_fbo_cleared: &mut bool,
    clear_color: wgpu::Color,
    state: &SceneGpuState,
    layers: &[PreparedLayer],
    particles: &[PreparedParticleLayer],
) {
    if pending.is_empty() {
        return;
    }
    let (tview, load_op) = match target {
        BatchTarget::Named(rt) => match state.named_effect_fbos.get(rt) {
            Some(fbo) => (&fbo.view, wgpu::LoadOp::Load),
            None => {
                pending.clear();
                return;
            }
        },
        BatchTarget::SceneFbo => {
            let op = if *scene_fbo_cleared {
                wgpu::LoadOp::Load
            } else {
                *scene_fbo_cleared = true;
                wgpu::LoadOp::Clear(clear_color)
            };
            (&state.scene_fbo.view, op)
        }
        BatchTarget::None => {
            pending.clear();
            return;
        }
    };

    let mut rp = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
        label: Some("vitrail-scene-batch"),
        color_attachments: &[Some(wgpu::RenderPassColorAttachment {
            view: tview,
            depth_slice: None,
            resolve_target: None,
            ops: wgpu::Operations {
                load: load_op,
                store: wgpu::StoreOp::Store,
            },
        })],
        depth_stencil_attachment: None,
        occlusion_query_set: None,
        timestamp_writes: None,
        multiview_mask: None,
    });

    for draw in pending.drain(..) {
        match draw {
            PendingDraw::Particle {
                particle_idx,
                blend,
                ubo_offset,
                v_start,
                v_end,
            } => {
                let part = &particles[particle_idx];
                let Some(tex_entry) = state
                    .textures
                    .get(&part.tex_path)
                    .or_else(|| state.textures.get(PARTICLE_GLOW_TEX_KEY))
                else {
                    continue;
                };
                let pipe = state
                    .particle_pipelines
                    .get(&blend)
                    .unwrap_or(&state.particle_pipelines[&BlendKind::Additive]);
                rp.set_pipeline(pipe);
                rp.set_bind_group(0, &state.particle_u_bg, &[ubo_offset]);
                rp.set_bind_group(1, &tex_entry.particle_t_bg, &[]);
                rp.set_vertex_buffer(0, state.particle_vb.slice(..));
                rp.draw(v_start..v_end, 0..1);
            }
            PendingDraw::Quad {
                layer_idx,
                blend,
                ubo_offset,
                source,
            } => {
                let layer = &layers[layer_idx];
                let bg = match source {
                    QuadDrawSource::BaseTex { image_id } => {
                        match state.textures.get(&layer.base_tex_path) {
                            Some(t) => t.quad_bg_default_for_image(image_id),
                            None => continue,
                        }
                    }
                    QuadDrawSource::ComposeSrcRt => match layer
                        .compose_source_rt
                        .as_deref()
                        .and_then(|rt| state.named_effect_fbos.get(rt))
                    {
                        Some(rt) => &rt.quad_bg_clamp,
                        None => continue,
                    },
                    QuadDrawSource::PingOut { tier, is_a } => {
                        let pair_opt = match tier {
                            PingTier::Full => state.ping_full.as_ref(),
                            PingTier::Half => state.ping_half.as_ref(),
                            PingTier::Quarter => state.ping_quarter.as_ref(),
                        };
                        let Some(pair) = pair_opt else {
                            continue;
                        };
                        if is_a {
                            &pair.a.quad_bg_clamp
                        } else {
                            &pair.b.quad_bg_clamp
                        }
                    }
                };
                let pipe = state
                    .quad_pipelines
                    .get(&blend)
                    .unwrap_or(&state.quad_pipelines[&BlendKind::Translucent]);
                rp.set_pipeline(pipe);
                rp.set_bind_group(0, bg, &[ubo_offset]);
                if let Some(pb) = state.puppet_buffers.get(&layer_idx) {
                    rp.set_vertex_buffer(0, pb.vb.slice(..));
                    rp.set_index_buffer(pb.ib.slice(..), wgpu::IndexFormat::Uint16);
                    rp.draw_indexed(0..pb.index_count, 0, 0..1);
                } else {
                    rp.set_vertex_buffer(0, state.quad_vb.slice(..));
                    rp.set_index_buffer(state.quad_ib.slice(..), wgpu::IndexFormat::Uint16);
                    rp.draw_indexed(0..6, 0, 0..1);
                }
            }
        }
    }
}

struct PingPair {
    a: RenderTargetTex,
    b: RenderTargetTex,
}

struct BloomGpuState {
    extract_pipeline: wgpu::RenderPipeline,
    blur_pipeline: wgpu::RenderPipeline,
    uniform_buf: wgpu::Buffer,
    bloom_a: RenderTargetTex,
    bloom_b: RenderTargetTex,
    bg_extract: wgpu::BindGroup,
    bg_blur_h: wgpu::BindGroup,
    bg_blur_v: wgpu::BindGroup,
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
    quad_bg_default: wgpu::BindGroup,
    quad_bg_clamp: wgpu::BindGroup,
    extra_quad_bgs_default: Vec<wgpu::BindGroup>,
    extra_quad_bgs_clamp: Vec<wgpu::BindGroup>,
    particle_t_bg: wgpu::BindGroup,
    video_driver: Option<VideoWallpaper>,
    video_visible_last: bool,
    video_needs_blit: bool,
}

struct GpuTexBindResources<'a> {
    quad_bgl: &'a wgpu::BindGroupLayout,
    quad_uniform_buf: &'a wgpu::Buffer,
    particle_t_bgl: &'a wgpu::BindGroupLayout,
    sampler_linear_repeat: &'a wgpu::Sampler,
    sampler_linear_clamp: &'a wgpu::Sampler,
    sampler_nearest_clamp: &'a wgpu::Sampler,
}

impl GpuTexEntry {
    fn from_shared(
        gpu: &GpuContext,
        res: &GpuTexBindResources<'_>,
        shared: Arc<SharedGpuTexture>,
        video_driver: Option<VideoWallpaper>,
    ) -> Self {
        let view = shared.view.clone();
        let default_samp = if shared.nearest {
            res.sampler_nearest_clamp
        } else if shared.clamp_uvs {
            res.sampler_linear_clamp
        } else {
            res.sampler_linear_repeat
        };
        let clamp_samp = if shared.nearest {
            res.sampler_nearest_clamp
        } else {
            res.sampler_linear_clamp
        };
        let quad_bg_default = create_quad_bind_group(
            gpu,
            res.quad_bgl,
            res.quad_uniform_buf,
            &view,
            default_samp,
            "vitrail-scene-tex-quad-bg",
        );
        let quad_bg_clamp = create_quad_bind_group(
            gpu,
            res.quad_bgl,
            res.quad_uniform_buf,
            &view,
            clamp_samp,
            "vitrail-scene-tex-clamp-bg",
        );
        let mut extra_quad_bgs_default = Vec::with_capacity(shared.extra_views.len());
        let mut extra_quad_bgs_clamp = Vec::with_capacity(shared.extra_views.len());
        for extra_view in &shared.extra_views {
            extra_quad_bgs_default.push(create_quad_bind_group(
                gpu,
                res.quad_bgl,
                res.quad_uniform_buf,
                extra_view,
                default_samp,
                "vitrail-scene-tex-extra-quad-bg",
            ));
            extra_quad_bgs_clamp.push(create_quad_bind_group(
                gpu,
                res.quad_bgl,
                res.quad_uniform_buf,
                extra_view,
                clamp_samp,
                "vitrail-scene-tex-extra-clamp-bg",
            ));
        }
        let particle_t_bg = gpu.device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("vitrail-scene-particle-t-bg"),
            layout: res.particle_t_bgl,
            entries: &[
                wgpu::BindGroupEntry {
                    binding: 0,
                    resource: wgpu::BindingResource::TextureView(&view),
                },
                wgpu::BindGroupEntry {
                    binding: 1,
                    resource: wgpu::BindingResource::Sampler(res.sampler_linear_clamp),
                },
            ],
        });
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
            quad_bg_default,
            quad_bg_clamp,
            extra_quad_bgs_default,
            extra_quad_bgs_clamp,
            particle_t_bg,
            video_needs_blit: video_driver.is_some(),
            video_visible_last: true,
            video_driver,
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn from_parts(
        gpu: &GpuContext,
        res: &GpuTexBindResources<'_>,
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
        Self::from_shared(gpu, res, shared, video_driver)
    }

    fn with_extra_views(
        mut self,
        gpu: &GpuContext,
        res: &GpuTexBindResources<'_>,
        extra_views: Vec<wgpu::TextureView>,
    ) -> Self {
        if !extra_views.is_empty() {
            let default_samp = if self.nearest {
                res.sampler_nearest_clamp
            } else if self.clamp_uvs {
                res.sampler_linear_clamp
            } else {
                res.sampler_linear_repeat
            };
            let clamp_samp = if self.nearest {
                res.sampler_nearest_clamp
            } else {
                res.sampler_linear_clamp
            };
            self.extra_quad_bgs_default = extra_views
                .iter()
                .map(|v| {
                    create_quad_bind_group(
                        gpu,
                        res.quad_bgl,
                        res.quad_uniform_buf,
                        v,
                        default_samp,
                        "vitrail-scene-tex-extra-quad-bg",
                    )
                })
                .collect();
            self.extra_quad_bgs_clamp = extra_views
                .iter()
                .map(|v| {
                    create_quad_bind_group(
                        gpu,
                        res.quad_bgl,
                        res.quad_uniform_buf,
                        v,
                        clamp_samp,
                        "vitrail-scene-tex-extra-clamp-bg",
                    )
                })
                .collect();
            if let Some(shared) = Arc::get_mut(&mut self.shared) {
                shared.extra_views = extra_views;
            }
        }
        self
    }

    fn quad_bg_default_for_image(&self, image_id: u32) -> &wgpu::BindGroup {
        if image_id == 0 {
            &self.quad_bg_default
        } else {
            self.extra_quad_bgs_default
                .get((image_id - 1) as usize)
                .unwrap_or(&self.quad_bg_default)
        }
    }

    fn quad_bg_clamp_for_image(&self, image_id: u32) -> &wgpu::BindGroup {
        if image_id == 0 {
            &self.quad_bg_clamp
        } else {
            self.extra_quad_bgs_clamp
                .get((image_id - 1) as usize)
                .unwrap_or(&self.quad_bg_clamp)
        }
    }
}

struct GpuEffectPass {
    shared: Arc<SharedEffectPipeline>,
    uniform_buffer: Option<wgpu::Buffer>,
    /// Cached bind groups keyed by `(PingTier, src_is_a)`, stamped with `bind_group_generation`.
    cached_bgs: Mutex<HashMap<(PingTier, bool), (u64, wgpu::BindGroup)>>,
}

struct RenderTargetTex {
    texture: wgpu::Texture,
    view: wgpu::TextureView,
    quad_bg_clamp: wgpu::BindGroup,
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
    particle_u_bg: wgpu::BindGroup,
    particle_t_bgl: wgpu::BindGroupLayout,
    particle_pipelines: HashMap<BlendKind, wgpu::RenderPipeline>,
    refract_particle_bgl: wgpu::BindGroupLayout,
    refract_particle_pipelines: HashMap<BlendKind, wgpu::RenderPipeline>,
    refract_snapshot_fbo: Option<RenderTargetTex>,
    refract_particle_bgs: HashMap<usize, wgpu::BindGroup>,
    particle_uniform_buf: wgpu::Buffer,
    particle_vb: wgpu::Buffer,
    particle_vb_cap: usize,
    puppet_buffers: HashMap<usize, GpuPuppetBuffers>,
    present_bgl: wgpu::BindGroupLayout,
    present_pipeline: wgpu::RenderPipeline,
    present_format: wgpu::TextureFormat,
    present_uniform_buf: wgpu::Buffer,
    present_bg_bloom: Option<wgpu::BindGroup>,
    present_bg_no_bloom: wgpu::BindGroup,
    bloom: Option<BloomGpuState>,
    fbo_format: wgpu::TextureFormat,
    fbo_surface_size: [u32; 2],
    bind_group_generation: u64,
    sampler_linear_repeat: wgpu::Sampler,
    sampler_linear_clamp: wgpu::Sampler,
    sampler_nearest_clamp: wgpu::Sampler,
    fallback_white_view: wgpu::TextureView,
    _fallback_white_tex: wgpu::Texture,
    fallback_black_view: wgpu::TextureView,
    _fallback_black_tex: wgpu::Texture,
    textures: HashMap<String, GpuTexEntry>,
    has_embedded_video_textures: bool,
    scene_fbo: RenderTargetTex,
    ping_full: Option<PingPair>,
    ping_half: Option<PingPair>,
    ping_quarter: Option<PingPair>,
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
    assets: Arc<PreparedSceneAssets>,
    quality: QualityConfig,
    fbos_dirty: bool,
    fit: VideoFitMode,
    align_x: f32,
    align_y: f32,
    muted: bool,
    volume: f32,
    properties: BTreeMap<String, ScenePropertyValue>,
    video_pool: SharedVideoPool,
    layers: Vec<PreparedLayer>,
    text_layers: Vec<PreparedTextLayer>,
    text_rasterizer: Option<TextRasterizer>,
    particles: Vec<PreparedParticleLayer>,
    sound_layers: Vec<PreparedSoundLayer>,
    sound_lease: Option<SceneAudioLease>,
    any_particle_uses_pointer: bool,
    any_particle_uses_audio: bool,
    script_engine: Option<SceneScriptEngine>,
    audio_lease: AudioMonitorLease,
    latest_audio: AudioSpectrumFrame,
    elapsed_secs: f32,
    last_dt_secs: f32,
    last_surface_size: [u32; 2],
    pointer_target: [f32; 2],
    pointer_smoothed: [f32; 2],
    paused: bool,
    last_media_thumbnail_url: String,
    pending_media_thumbnail_url: Option<String>,
    gpu: Option<SceneGpuState>,
    // Reusable per-frame scratch buffers (zero steady-state heap allocations)
    mdl_scratch: MdlEvalScratch,
    skinned_pos_scratch: Vec<[f32; 3]>,
    skinned_att_scratch: Vec<(usize, [f32; 3], f32)>,
    skinned_verts_scratch: Vec<SceneVertex>,
    playbacks_scratch: Vec<MdlAnimPlayback>,
    particle_verts_scratch: Vec<ParticleVertex>,
    all_particle_verts_scratch: Vec<ParticleVertex>,
    particle_ranges_scratch: Vec<(u32, u32)>,
    attachment_transforms_scratch: HashMap<(usize, String), ([f32; 3], f32)>,
    active_effects_scratch: Vec<usize>,
    uniform_pack_scratch: Vec<u8>,
    quad_ubo_staging: Vec<u8>,
    particle_ubo_staging: Vec<u8>,
    pending_draws_scratch: Vec<PendingDraw>,
}

fn resolve_scheme_color(properties: &BTreeMap<String, ScenePropertyValue>) -> Option<[f32; 3]> {
    match properties.get("schemecolor") {
        Some(ScenePropertyValue::Color(rgb)) => Some(*rgb),
        _ => None,
    }
}

fn alignment_to_pivot_norm(alignment: Option<&str>) -> [f32; 2] {
    let a = alignment
        .map(str::trim)
        .map(str::to_ascii_lowercase)
        .unwrap_or_default();
    let px = if a.contains("left") {
        0.5
    } else if a.contains("right") {
        -0.5
    } else {
        0.0
    };
    let py = if a.contains("top") {
        -0.5
    } else if a.contains("bottom") {
        0.5
    } else {
        0.0
    };
    [px, py]
}

fn text_align_to_pivot_norm(
    horizontal_align: TextHAlign,
    vertical_align: TextVAlign,
    alignment: Option<&str>,
) -> [f32; 2] {
    if alignment.is_some_and(|s| !s.trim().is_empty()) {
        return alignment_to_pivot_norm(alignment);
    }
    let px = match horizontal_align {
        TextHAlign::Left => 0.5,
        TextHAlign::Center => 0.0,
        TextHAlign::Right => -0.5,
    };
    let py = match vertical_align {
        TextVAlign::Top => -0.5,
        TextVAlign::Center => 0.0,
        TextVAlign::Bottom => 0.5,
    };
    [px, py]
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

fn create_quad_bind_group(
    gpu: &GpuContext,
    quad_bgl: &wgpu::BindGroupLayout,
    quad_uniform_buf: &wgpu::Buffer,
    view: &wgpu::TextureView,
    sampler: &wgpu::Sampler,
    label: &str,
) -> wgpu::BindGroup {
    gpu.device.create_bind_group(&wgpu::BindGroupDescriptor {
        label: Some(label),
        layout: quad_bgl,
        entries: &[
            wgpu::BindGroupEntry {
                binding: 0,
                resource: wgpu::BindingResource::Buffer(wgpu::BufferBinding {
                    buffer: quad_uniform_buf,
                    offset: 0,
                    size: std::num::NonZeroU64::new(std::mem::size_of::<QuadUniforms>() as u64),
                }),
            },
            wgpu::BindGroupEntry {
                binding: 1,
                resource: wgpu::BindingResource::TextureView(view),
            },
            wgpu::BindGroupEntry {
                binding: 2,
                resource: wgpu::BindingResource::Sampler(sampler),
            },
        ],
    })
}

fn compute_scene_fbo_dims(
    ortho_w: u32,
    ortho_h: u32,
    physical_size: [u32; 2],
    fit: VideoFitMode,
    quality: &QualityConfig,
    gpu_max_dim: u32,
) -> (u32, u32) {
    let max_dim = gpu_max_dim.min(MAX_SCENE_FBO_DIM);
    let ow = ortho_w.max(1) as f32;
    let oh = ortho_h.max(1) as f32;

    let (base_w, base_h) = if quality.match_monitor_resolution {
        let sw = physical_size[0].max(1) as f32;
        let sh = physical_size[1].max(1) as f32;
        let cover_scale = match fit {
            VideoFitMode::Cover => (sw / ow).max(sh / oh),
            VideoFitMode::Contain => (sw / ow).min(sh / oh),
            VideoFitMode::Stretch => (sw / ow).max(sh / oh),
        };
        let scale = cover_scale.min(1.0);
        (
            (ow * scale).round().max(64.0) as u32,
            (oh * scale).round().max(64.0) as u32,
        )
    } else {
        (ortho_w.max(1), ortho_h.max(1))
    };

    let fbo_scale = quality.fbo_scale.clamp(0.5, 1.0);
    let target_w = ((base_w as f32 * fbo_scale).round() as u32).max(64);
    let target_h = ((base_h as f32 * fbo_scale).round() as u32).max(64);
    scaled_fbo_dims(target_w, target_h, max_dim)
}

#[allow(clippy::too_many_arguments)]
fn create_render_target(
    gpu: &GpuContext,
    quad_bgl: &wgpu::BindGroupLayout,
    quad_uniform_buf: &wgpu::Buffer,
    sampler_linear_clamp: &wgpu::Sampler,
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
        usage: wgpu::TextureUsages::RENDER_ATTACHMENT
            | wgpu::TextureUsages::TEXTURE_BINDING
            | wgpu::TextureUsages::COPY_SRC
            | wgpu::TextureUsages::COPY_DST,
        view_formats: &[],
    });
    let view = texture.create_view(&wgpu::TextureViewDescriptor::default());
    let quad_bg_clamp = create_quad_bind_group(
        gpu,
        quad_bgl,
        quad_uniform_buf,
        &view,
        sampler_linear_clamp,
        label,
    );
    RenderTargetTex {
        texture,
        view,
        quad_bg_clamp,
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

#[allow(clippy::too_many_arguments)]
fn upload_tex_image(
    gpu: &GpuContext,
    bind_res: &GpuTexBindResources<'_>,
    label: &str,
    tex: &TexImage,
    video_pool: &SharedVideoPool,
    max_texture_dim: u32,
    allow_mipmaps: bool,
    start_video_paused: bool,
    allow_bc3_compress: bool,
) -> Result<(GpuTexEntry, usize)> {
    let clamp_uvs = tex.flags.clamp_uvs();
    let nearest = tex.flags.no_interpolation();
    let (entry, mut total_bytes) = upload_tex_payload(
        gpu,
        bind_res,
        label,
        &tex.payload,
        tex.texture_width,
        tex.texture_height,
        tex.image_width,
        tex.image_height,
        tex.mip0_width,
        tex.mip0_height,
        clamp_uvs,
        nearest,
        Some(video_pool),
        max_texture_dim,
        allow_mipmaps,
        start_video_paused,
        allow_bc3_compress,
    )?;
    if tex.extra_images.is_empty() {
        return Ok((entry, total_bytes));
    }
    let mut extra_views = Vec::with_capacity(tex.extra_images.len());
    for (idx, extra_payload) in tex.extra_images.iter().enumerate() {
        let extra_label = format!("{label}#page{}", idx + 1);
        if let Ok((extra_entry, extra_bytes)) = upload_tex_payload(
            gpu,
            bind_res,
            &extra_label,
            extra_payload,
            tex.texture_width,
            tex.texture_height,
            tex.image_width,
            tex.image_height,
            tex.mip0_width,
            tex.mip0_height,
            clamp_uvs,
            nearest,
            None,
            max_texture_dim,
            allow_mipmaps,
            start_video_paused,
            allow_bc3_compress,
        ) {
            total_bytes += extra_bytes;
            extra_views.push(extra_entry.view);
        }
    }
    Ok((
        entry.with_extra_views(gpu, bind_res, extra_views),
        total_bytes,
    ))
}

#[allow(clippy::too_many_arguments)]
fn upload_tex_payload(
    gpu: &GpuContext,
    bind_res: &GpuTexBindResources<'_>,
    label: &str,
    payload: &TexPayload,
    tex_width: u32,
    tex_height: u32,
    img_width: u32,
    img_height: u32,
    mip0_width: u32,
    mip0_height: u32,
    clamp_uvs: bool,
    nearest: bool,
    video_pool: Option<&SharedVideoPool>,
    max_texture_dim: u32,
    allow_mipmaps: bool,
    start_video_paused: bool,
    allow_bc3_compress: bool,
) -> Result<(GpuTexEntry, usize)> {
    let gpu_max_dim = gpu.device.limits().max_texture_dimension_2d;
    let max_rgba_dim = gpu_max_dim.min(max_texture_dim.clamp(256, 8192));

    match payload {
        TexPayload::EmbeddedMp4(mp4_bytes) => {
            let max_vid_dim = MAX_SCENE_FBO_DIM.min(max_rgba_dim);
            let w = img_width.max(tex_width).clamp(16, max_vid_dim);
            let h = img_height.max(tex_height).clamp(16, max_vid_dim);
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
            let video_driver = video_pool.and_then(|pool| {
                VideoWallpaper::from_spec_with_pause(&video_spec, pool, start_video_paused).ok()
            });
            let rt = create_render_target(
                gpu,
                bind_res.quad_bgl,
                bind_res.quad_uniform_buf,
                bind_res.sampler_linear_clamp,
                label,
                w,
                h,
                wgpu::TextureFormat::Rgba8Unorm,
            );
            Ok((
                GpuTexEntry::from_parts(
                    gpu,
                    bind_res,
                    rt.texture,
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
            if allow_bc3_compress
                && gpu.supports_bc_compression
                && (up_w >= BC3_COMPRESS_MIN_DIM || up_h >= BC3_COMPRESS_MIN_DIM)
                && let Ok((texture, aligned_w, aligned_h, uploaded_bytes)) =
                    gpu.upload_rgba8_as_bc3(label, up_w, up_h, &up_rgba)
            {
                let logical_w = ((orig_w as u64) * (aligned_w as u64))
                    .div_ceil(up_w.max(1) as u64)
                    .max(orig_w as u64) as u32;
                let logical_h = ((orig_h as u64) * (aligned_h as u64))
                    .div_ceil(up_h.max(1) as u64)
                    .max(orig_h as u64) as u32;
                return Ok((
                    GpuTexEntry::from_parts(
                        gpu,
                        bind_res,
                        texture,
                        logical_w,
                        logical_h,
                        img_width.min(orig_w).max(1),
                        img_height.min(orig_h).max(1),
                        0,
                        clamp_uvs,
                        nearest,
                        None,
                    ),
                    uploaded_bytes,
                ));
            }
            let texture = try_upload_rgba8_texture(gpu, label, up_w, up_h, &up_rgba)?;
            let uploaded_bytes = up_rgba.len();
            Ok((
                GpuTexEntry::from_parts(
                    gpu,
                    bind_res,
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
                    let valid_mips = if allow_mipmaps {
                        count_valid_mip_levels(mipmaps, w, h)
                    } else {
                        1
                    };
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
                    let mip0_aligned_w = mip0_width.max(1).div_ceil(4).max(1) * 4;
                    let mip0_aligned_h = mip0_height.max(1).div_ceil(4).max(1) * 4;
                    let logical_w = mip0_aligned_w.max(aligned_w);
                    let logical_h = mip0_aligned_h.max(aligned_h);
                    return Ok((
                        GpuTexEntry::from_parts(
                            gpu,
                            bind_res,
                            texture,
                            logical_w,
                            logical_h,
                            img_width.min(logical_w).max(1),
                            img_height.min(logical_h).max(1),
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
                    let logical_w = mip0_width.max(w);
                    let logical_h = mip0_height.max(h);
                    return Ok((
                        GpuTexEntry::from_parts(
                            gpu,
                            bind_res,
                            texture,
                            logical_w,
                            logical_h,
                            img_width.min(logical_w).max(1),
                            img_height.min(logical_h).max(1),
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
                let logical_w = mip0_width.max(w);
                let logical_h = mip0_height.max(h);
                return Ok((
                    GpuTexEntry::from_parts(
                        gpu,
                        bind_res,
                        texture,
                        logical_w,
                        logical_h,
                        img_width.min(logical_w).max(1),
                        img_height.min(logical_h).max(1),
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

            if wgpu_fmt == wgpu::TextureFormat::Rgba8Unorm {
                let (up_w, up_h, up_rgba): (u32, u32, std::borrow::Cow<'_, [u8]>) = if w
                    > max_rgba_dim
                    || h > max_rgba_dim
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
                    (
                        dw,
                        dh,
                        std::borrow::Cow::Owned(downscale_rgba8_bilinear(&data_cow, w, h, dw, dh)),
                    )
                } else {
                    (w, h, std::borrow::Cow::Borrowed(data_cow.as_ref()))
                };

                if allow_bc3_compress
                    && gpu.supports_bc_compression
                    && (up_w >= BC3_COMPRESS_MIN_DIM || up_h >= BC3_COMPRESS_MIN_DIM)
                    && let Ok((texture, aligned_w, aligned_h, uploaded_bytes)) =
                        gpu.upload_rgba8_as_bc3(label, up_w, up_h, &up_rgba)
                {
                    let base_w = mip0_width.max(w);
                    let base_h = mip0_height.max(h);
                    let logical_w = ((base_w as u64) * (aligned_w as u64))
                        .div_ceil(up_w.max(1) as u64)
                        .max(base_w as u64) as u32;
                    let logical_h = ((base_h as u64) * (aligned_h as u64))
                        .div_ceil(up_h.max(1) as u64)
                        .max(base_h as u64) as u32;
                    return Ok((
                        GpuTexEntry::from_parts(
                            gpu,
                            bind_res,
                            texture,
                            logical_w,
                            logical_h,
                            img_width.min(base_w).max(1),
                            img_height.min(base_h).max(1),
                            0,
                            clamp_uvs,
                            nearest,
                            None,
                        ),
                        uploaded_bytes,
                    ));
                }

                if up_w != w || up_h != h {
                    let texture = try_upload_rgba8_texture(gpu, label, up_w, up_h, &up_rgba)?;
                    let uploaded_bytes = up_rgba.len();
                    let logical_w = mip0_width.max(w);
                    let logical_h = mip0_height.max(h);
                    return Ok((
                        GpuTexEntry::from_parts(
                            gpu,
                            bind_res,
                            texture,
                            logical_w,
                            logical_h,
                            img_width.min(logical_w).max(1),
                            img_height.min(logical_h).max(1),
                            0,
                            clamp_uvs,
                            nearest,
                            None,
                        ),
                        uploaded_bytes,
                    ));
                }
            }

            let valid_mips = if allow_mipmaps {
                count_valid_mip_levels(mipmaps, w, h)
            } else {
                1
            };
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
            let logical_w = mip0_width.max(w);
            let logical_h = mip0_height.max(h);
            Ok((
                GpuTexEntry::from_parts(
                    gpu,
                    bind_res,
                    texture,
                    logical_w,
                    logical_h,
                    img_width.min(logical_w).max(1),
                    img_height.min(logical_h).max(1),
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

/// Exact inverse of `ortho_quad_mvp` applied to a fullscreen `scene_fbo` unit quad `[-0.5, 0.5]^2`
/// so that seeding `ping_a` for a rotated or negatively-scaled `composelayer` (`copybackground`)
/// places every background pixel at the exact `(u, v)` coordinate where the layer will composite
/// it back onto `scene_fbo`.
fn compose_bg_seed_mvp(
    ortho_w: f32,
    ortho_h: f32,
    cx: f32,
    cy: f32,
    quad_w: f32,
    quad_h: f32,
    angle_z: f32,
) -> [[f32; 4]; 4] {
    let safe_w = if quad_w.abs() < 1e-3 {
        if quad_w < 0.0 { -1.0 } else { 1.0 }
    } else {
        quad_w
    };
    let safe_h = if quad_h.abs() < 1e-3 {
        if quad_h < 0.0 { -1.0 } else { 1.0 }
    } else {
        quad_h
    };
    let inv_w = 2.0 / safe_w;
    let inv_h = 2.0 / safe_h;
    let cos_a = angle_z.cos();
    let sin_a = angle_z.sin();
    let ox = 0.5 * ortho_w - cx;
    let oy = 0.5 * ortho_h - cy;
    let c0x = ortho_w * cos_a * inv_w;
    let c0y = -ortho_w * sin_a * inv_h;
    let c1x = ortho_h * sin_a * inv_w;
    let c1y = ortho_h * cos_a * inv_h;
    let tx = (ox * cos_a + oy * sin_a) * inv_w;
    let ty = (-ox * sin_a + oy * cos_a) * inv_h;
    [
        [c0x, c0y, 0.0, 0.0],
        [c1x, c1y, 0.0, 0.0],
        [0.0, 0.0, 1.0, 0.0],
        [tx, ty, 0.0, 1.0],
    ]
}

fn is_builtin_image_shader(shader: &str) -> bool {
    matches!(
        shader.trim().to_ascii_lowercase().as_str(),
        "" | "genericimage"
            | "genericimage2"
            | "genericimage4"
            | "generic"
            | "generic2"
            | "generic4"
            | "solid"
            | "flat"
            | "composelayer"
            | "text"
            | "genericparticle"
    )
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
            let v = match vals {
                [x] => [*x, *x],
                _ => [
                    vals.first().copied().unwrap_or(0.0),
                    vals.get(1).copied().unwrap_or(0.0),
                ],
            };
            write_f32_slice(buf, field.offset, &v);
        }
        UniformGlslType::Vec3 => {
            let v = match vals {
                [x] => [*x, *x, *x],
                _ => [
                    vals.first().copied().unwrap_or(0.0),
                    vals.get(1).copied().unwrap_or(0.0),
                    vals.get(2).copied().unwrap_or(0.0),
                ],
            };
            write_f32_slice(buf, field.offset, &v);
        }
        UniformGlslType::Vec4 => {
            let v = match vals {
                [x] => [*x, *x, *x, *x],
                _ => [
                    vals.first().copied().unwrap_or(0.0),
                    vals.get(1).copied().unwrap_or(0.0),
                    vals.get(2).copied().unwrap_or(0.0),
                    vals.get(3).copied().unwrap_or(1.0),
                ],
            };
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
    let has_uniforms = !pass.program.reflection.uniforms.is_empty();
    let uniform_buffer = if has_uniforms {
        Some(gpu.device.create_buffer(&wgpu::BufferDescriptor {
            label: Some(&format!("vitrail-we-ubo-{}", pass.shader_name)),
            size: pass.program.reflection.uniform_block_size.max(16) as u64,
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        }))
    } else {
        None
    };

    let mut hasher = blake3::Hasher::new();
    hasher.update(pass.program.vert_wgsl.as_bytes());
    hasher.update(&[0u8]);
    hasher.update(pass.program.frag_wgsl.as_bytes());
    let shader_hash: [u8; 32] = *hasher.finalize().as_bytes();
    let texture_bindings: Vec<(u32, u32)> = pass
        .program
        .reflection
        .textures
        .iter()
        .map(|t| (t.tex_binding, t.sampler_binding))
        .collect();
    let primitive = wgpu::PrimitiveState::default();
    let multisample = wgpu::MultisampleState::default();

    let cache_key = EffectPipelineCacheKey {
        shader_hash,
        fbo_format,
        blend_kind: pass.blend.cache_discriminant(),
        has_uniforms,
        texture_bindings,
        primitive_topology: primitive.topology,
        cull_mode: primitive.cull_mode,
        sample_count: multisample.count,
    };

    if let Some(shared) = gpu.get_cached_effect_pipeline(&cache_key) {
        return Some(GpuEffectPass {
            shared,
            uniform_buffer,
            cached_bgs: Mutex::new(HashMap::new()),
        });
    }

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
    if has_uniforms {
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
    }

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
            primitive,
            depth_stencil: None,
            multisample,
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

    let shared = Arc::new(SharedEffectPipeline {
        pipeline,
        bind_group_layout,
    });
    gpu.cache_effect_pipeline(cache_key, &shared);

    Some(GpuEffectPass {
        shared,
        uniform_buffer,
        cached_bgs: Mutex::new(HashMap::new()),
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

fn create_refract_particle_pipeline(
    gpu: &GpuContext,
    shader: &wgpu::ShaderModule,
    layout: &wgpu::PipelineLayout,
    blend: BlendKind,
    fbo_format: wgpu::TextureFormat,
) -> wgpu::RenderPipeline {
    let entry_point = match blend {
        BlendKind::Additive | BlendKind::Screen | BlendKind::Lighten => "fs_refract_additive",
        BlendKind::Translucent | BlendKind::Opaque | BlendKind::Multiply => "fs_refract",
    };
    gpu.device
        .create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: Some(&format!("vitrail-scene-particle-refract-{blend:?}")),
            layout: Some(layout),
            vertex: wgpu::VertexState {
                module: shader,
                entry_point: Some("vs_main"),
                buffers: &[Some(ParticleVertex::desc())],
                compilation_options: wgpu::PipelineCompilationOptions::default(),
            },
            fragment: Some(wgpu::FragmentState {
                module: shader,
                entry_point: Some(entry_point),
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

#[allow(clippy::too_many_arguments)]
fn build_bloom_state(
    gpu: &GpuContext,
    shader: &wgpu::ShaderModule,
    quad_bgl: &wgpu::BindGroupLayout,
    quad_uniform_buf: &wgpu::Buffer,
    sampler_linear_clamp: &wgpu::Sampler,
    scene_fbo_view: &wgpu::TextureView,
    fbo_w: u32,
    fbo_h: u32,
    fbo_format: wgpu::TextureFormat,
    bloom_tier: u8,
) -> BloomGpuState {
    let bgl = gpu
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
                        min_binding_size: std::num::NonZeroU64::new(
                            std::mem::size_of::<BloomUniforms>() as u64,
                        ),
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
    let layout = gpu
        .device
        .create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("vitrail-scene-bloom-layout"),
            bind_group_layouts: &[Some(&bgl)],
            immediate_size: 0,
        });
    let create_pipe = |label: &str, entry: &str| {
        gpu.device
            .create_render_pipeline(&wgpu::RenderPipelineDescriptor {
                label: Some(label),
                layout: Some(&layout),
                vertex: wgpu::VertexState {
                    module: shader,
                    entry_point: Some("vs_present"),
                    buffers: &[],
                    compilation_options: wgpu::PipelineCompilationOptions::default(),
                },
                fragment: Some(wgpu::FragmentState {
                    module: shader,
                    entry_point: Some(entry),
                    targets: &[Some(wgpu::ColorTargetState {
                        format: fbo_format,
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
    let extract_pipeline = create_pipe("vitrail-scene-bloom-extract", "fs_bloom_extract");
    let blur_pipeline = create_pipe("vitrail-scene-bloom-blur", "fs_bloom_blur");
    let uniform_buf = gpu.device.create_buffer(&wgpu::BufferDescriptor {
        label: Some("vitrail-scene-bloom-ubo"),
        size: QUAD_UBO_STRIDE * 3,
        usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
        mapped_at_creation: false,
    });

    let div = if bloom_tier >= 2 { 2 } else { 4 };
    let (bloom_w, bloom_h) = ((fbo_w / div).max(1), (fbo_h / div).max(1));
    let bloom_a = create_render_target(
        gpu,
        quad_bgl,
        quad_uniform_buf,
        sampler_linear_clamp,
        "vitrail-scene-bloom-a",
        bloom_w,
        bloom_h,
        fbo_format,
    );
    let bloom_b = create_render_target(
        gpu,
        quad_bgl,
        quad_uniform_buf,
        sampler_linear_clamp,
        "vitrail-scene-bloom-b",
        bloom_w,
        bloom_h,
        fbo_format,
    );
    let make_bg = |label: &str, src_view: &wgpu::TextureView| {
        gpu.device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some(label),
            layout: &bgl,
            entries: &[
                wgpu::BindGroupEntry {
                    binding: 0,
                    resource: wgpu::BindingResource::Buffer(wgpu::BufferBinding {
                        buffer: &uniform_buf,
                        offset: 0,
                        size: std::num::NonZeroU64::new(
                            std::mem::size_of::<BloomUniforms>() as u64
                        ),
                    }),
                },
                wgpu::BindGroupEntry {
                    binding: 1,
                    resource: wgpu::BindingResource::TextureView(src_view),
                },
                wgpu::BindGroupEntry {
                    binding: 2,
                    resource: wgpu::BindingResource::Sampler(sampler_linear_clamp),
                },
            ],
        })
    };
    let bg_extract = make_bg("vitrail-bloom-extract-bg", scene_fbo_view);
    let bg_blur_h = make_bg("vitrail-bloom-blur-h-bg", &bloom_a.view);
    let bg_blur_v = make_bg("vitrail-bloom-blur-v-bg", &bloom_b.view);
    BloomGpuState {
        extract_pipeline,
        blur_pipeline,
        uniform_buf,
        bloom_a,
        bloom_b,
        bg_extract,
        bg_blur_h,
        bg_blur_v,
    }
}

fn create_present_bind_group(
    gpu: &GpuContext,
    present_bgl: &wgpu::BindGroupLayout,
    present_uniform_buf: &wgpu::Buffer,
    scene_view: &wgpu::TextureView,
    sampler_linear_clamp: &wgpu::Sampler,
    bloom_view: &wgpu::TextureView,
    label: &str,
) -> wgpu::BindGroup {
    gpu.device.create_bind_group(&wgpu::BindGroupDescriptor {
        label: Some(label),
        layout: present_bgl,
        entries: &[
            wgpu::BindGroupEntry {
                binding: 0,
                resource: present_uniform_buf.as_entire_binding(),
            },
            wgpu::BindGroupEntry {
                binding: 1,
                resource: wgpu::BindingResource::TextureView(scene_view),
            },
            wgpu::BindGroupEntry {
                binding: 2,
                resource: wgpu::BindingResource::Sampler(sampler_linear_clamp),
            },
            wgpu::BindGroupEntry {
                binding: 3,
                resource: wgpu::BindingResource::TextureView(bloom_view),
            },
        ],
    })
}

fn load_or_build_scene_assets(
    path: &Path,
    video_pool: &SharedVideoPool,
) -> Result<Arc<PreparedSceneAssets>> {
    let canonical_path = std::fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf());
    if let Some(cached) = video_pool.get_cached_scene_assets(&canonical_path) {
        return Ok(cached);
    }

    let vfs = SceneVfs::open(path, None)
        .with_context(|| format!("opening scene VFS for {}", path.display()))?;
    let project_default_properties = vfs
        .read_string("project.json")
        .and_then(|raw| parse_project_properties_str(&raw).ok())
        .map(|defs| default_property_map(&defs))
        .unwrap_or_default();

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

    let mut tex_headers: HashMap<String, TexHeaderMeta> = HashMap::new();
    let mut texture_vpaths: Vec<String> = Vec::new();
    fn register_tex_header(
        vfs: &SceneVfs,
        tex_headers: &mut HashMap<String, TexHeaderMeta>,
        texture_vpaths: &mut Vec<String>,
        tex_ref: &str,
    ) -> Option<String> {
        let vpath = vfs.resolve_texture_path(tex_ref)?;
        if !tex_headers.contains_key(&vpath) {
            match vfs
                .read_bytes(&vpath)
                .and_then(|b| TexImage::parse_header_meta(&b).ok())
            {
                Some(meta) => {
                    tex_headers.insert(vpath.clone(), meta);
                    texture_vpaths.push(vpath.clone());
                }
                None => {
                    warn!(texture = %vpath, "failed to parse .tex header");
                    return None;
                }
            }
        }
        Some(vpath)
    }

    let mut puppet_cache: HashMap<String, Arc<MdlMesh>> = HashMap::new();
    let mut shader_cache: HashMap<(String, BTreeMap<String, i32>), Arc<CompiledShaderProgram>> =
        HashMap::new();
    let mut vfs_fonts: Vec<(String, Vec<u8>)> = Vec::new();
    let mut loaded_fonts: HashMap<String, ()> = HashMap::new();

    let mut layer_templates = Vec::new();
    let mut text_templates = Vec::new();
    let mut particle_templates = Vec::new();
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
    let mut any_layer_has_effects = false;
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
    for obj in &scene.objects {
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
    }

    for (idx, obj) in scene.objects.iter().enumerate() {
        let origin = hierarchy[idx].origin;
        let scale = hierarchy[idx].scale;
        let angles = hierarchy[idx].angles;
        let parallax_depth = hierarchy[idx].parallax_depth;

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
                let Some(tex_path) =
                    register_tex_header(&vfs, &mut tex_headers, &mut texture_vpaths, tex_ref)
                else {
                    continue;
                };
                let tex_meta = &tex_headers[&tex_path];
                (
                    tex_path,
                    tex_meta.image_width.max(1),
                    tex_meta.image_height.max(1),
                    tex_meta.spritesheet_frames.clone(),
                )
            };

            let puppet = model.puppet.as_deref().and_then(|mdl_path| {
                let mesh = if let Some(cached) = puppet_cache.get(mdl_path) {
                    Arc::clone(cached)
                } else {
                    let bytes = vfs.read_bytes(mdl_path)?;
                    match MdlMesh::from_bytes(&bytes) {
                        Ok(parsed) => {
                            let arc = Arc::new(parsed);
                            puppet_cache.insert(mdl_path.to_string(), Arc::clone(&arc));
                            arc
                        }
                        Err(err) => {
                            warn!(puppet = %mdl_path, %err, "failed to parse puppet MDL mesh");
                            return None;
                        }
                    }
                };
                puppet_count += 1;
                Some(PreparedPuppet {
                    mesh,
                    anim_layers: obj.animationlayers.clone(),
                })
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

            let mut prepared_effects = Vec::new();
            // Compile custom base material shaders (e.g. spritesheet cel shaders like
            // `angelblink_18` or vertex/fragment wind shaders like `angelwind_*`) as the
            // layer's initial offscreen pass so the raw texture atlas is never drawn unsliced.
            if !is_fullscreen_post
                && !is_compose_layer
                && !is_solid
                && !is_builtin_image_shader(&base_pass.shader)
                && let Some((vert_src, frag_src)) = vfs.read_shader_sources(&base_pass.shader)
            {
                let mut combos = base_pass.combos.clone();
                let mut constants = base_pass.constantshadervalues.clone();
                for (mat_key, user_key) in &base_pass.usershadervalues {
                    constants
                        .entry(mat_key.clone())
                        .or_insert_with(|| serde_json::json!({ "user": user_key }));
                }
                let textures = base_pass.textures.clone();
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
                let shader_key = (base_pass.shader.clone(), combos.clone());
                let compiled_prog = if let Some(cached) = shader_cache.get(&shader_key) {
                    Ok(Arc::clone(cached))
                } else {
                    compile_we_shader_pair(
                        &vert_src,
                        &frag_src,
                        &combos,
                        &include_loader,
                        cache_dir.as_deref(),
                    )
                    .map(|p| {
                        let arc = Arc::new(p);
                        shader_cache.insert(shader_key, Arc::clone(&arc));
                        arc
                    })
                };
                match compiled_prog {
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
                        let mut pass_binds: Vec<(usize, String)> = Vec::new();
                        for slot in 0..max_slot {
                            if slot == 0 {
                                aux_textures.push(None);
                            } else {
                                let explicit_ref = textures.get(slot).and_then(Option::as_deref);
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
                                    pass_binds.push((slot, rt_ref.to_string()));
                                    aux_textures.push(None);
                                } else {
                                    aux_textures.push(chosen_ref.and_then(|r| {
                                        register_tex_header(
                                            &vfs,
                                            &mut tex_headers,
                                            &mut texture_vpaths,
                                            r,
                                        )
                                    }));
                                }
                            }
                        }
                        compiled_effects_count += 1;
                        prepared_effects.push(PreparedEffectPass {
                            effect_idx: usize::MAX,
                            pass_idx: 0,
                            shader_name: base_pass.shader.clone(),
                            program,
                            constants,
                            aux_textures,
                            target: None,
                            bind: pass_binds,
                            visible_prop: vitrail_format::SceneValue::default(),
                            blend: BlendKind::Opaque,
                        });
                    }
                    Err(err) => {
                        skipped_effects_count += 1;
                        warn!(
                            shader = %base_pass.shader,
                            error = %err,
                            "skipping custom base material shader that failed WGSL compilation"
                        );
                    }
                }
            }
            for (ei, eff_ov) in obj.effects.iter().enumerate() {
                if eff_ov.visible.user_property.is_none()
                    && eff_ov.visible.script.is_none()
                    && !eff_ov.visible.resolve(true, &project_default_properties)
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
                    let Ok(eff_mat) = parse_json_lenient::<MaterialDocument>(&eff_mat_str) else {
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

                    let shader_key = (mat_pass.shader.clone(), combos.clone());
                    let compiled_prog = if let Some(cached) = shader_cache.get(&shader_key) {
                        Ok(Arc::clone(cached))
                    } else {
                        compile_we_shader_pair(
                            &vert_src,
                            &frag_src,
                            &combos,
                            &include_loader,
                            cache_dir.as_deref(),
                        )
                        .map(|p| {
                            let arc = Arc::new(p);
                            shader_cache.insert(shader_key, Arc::clone(&arc));
                            arc
                        })
                    };

                    match compiled_prog {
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
                                            register_tex_header(
                                                &vfs,
                                                &mut tex_headers,
                                                &mut texture_vpaths,
                                                r,
                                            )
                                        }));
                                    }
                                }
                            }
                            compiled_effects_count += 1;
                            let pass_blend = match mat_pass.blending.as_deref().map(str::trim) {
                                Some(b) if !b.is_empty() && !b.eq_ignore_ascii_case("normal") => {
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
            if !prepared_effects.is_empty() {
                any_layer_has_effects = true;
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
            let layer_idx = layer_templates.len();
            layer_templates.push(PreparedLayer {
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
                pivot_norm: if is_fullscreen_post {
                    [0.0, 0.0]
                } else {
                    alignment_to_pivot_norm(obj.alignment.as_deref())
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

        // 1b. Text layers (rasterized per-instance from cached font bytes & templates)
        if obj.image.is_none()
            && let Some(text_prop) = &obj.text
        {
            if let Some(font_path) = obj.font.as_deref()
                && !loaded_fonts.contains_key(font_path)
                && let Some(font_bytes) = vfs.read_bytes(font_path)
            {
                loaded_fonts.insert(font_path.to_string(), ());
                vfs_fonts.push((font_path.to_string(), font_bytes.into_owned()));
            }

            let mut text_effects = Vec::new();
            for (ei, eff_ov) in obj.effects.iter().enumerate() {
                if eff_ov.visible.user_property.is_none()
                    && eff_ov.visible.script.is_none()
                    && !eff_ov.visible.resolve(true, &project_default_properties)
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
                    let shader_key = (mat_pass.shader.clone(), combos.clone());
                    let compiled_prog = if let Some(cached) = shader_cache.get(&shader_key) {
                        Ok(Arc::clone(cached))
                    } else {
                        compile_we_shader_pair(
                            &vert_src,
                            &frag_src,
                            &combos,
                            &include_loader,
                            cache_dir.as_deref(),
                        )
                        .map(|p| {
                            let arc = Arc::new(p);
                            shader_cache.insert(shader_key, Arc::clone(&arc));
                            arc
                        })
                    };
                    match compiled_prog {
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
            if !text_effects.is_empty() {
                any_layer_has_effects = true;
            }

            let tex_key = format!("__vitrail_text_{idx}__");
            let layer_idx = layer_templates.len();
            let horizontal_align = TextHAlign::from_str_opt(obj.horizontalalign.as_deref());
            let vertical_align = TextVAlign::from_str_opt(obj.verticalalign.as_deref());
            layer_templates.push(PreparedLayer {
                obj_idx: idx,
                name: obj.name.clone().unwrap_or_else(|| format!("text-{idx}")),
                base_tex_path: tex_key.clone(),
                is_fullscreen_post: false,
                is_compose_copy_bg: false,
                compose_source_rt: None,
                target_compose_rt: find_ancestor_compose_rt(idx, &hierarchy, &compose_obj_rt),
                capture_composite_rts: Vec::new(),
                origin,
                size: [1.0, 1.0],
                pivot_norm: text_align_to_pivot_norm(
                    horizontal_align,
                    vertical_align,
                    obj.alignment.as_deref(),
                ),
                scale,
                angles_z_rad: angles[2],
                parallax_depth,
                alpha_prop: obj.alpha.clone(),
                color_prop: obj.color.clone(),
                visible_prop: obj.visible.clone(),
                blend: BlendKind::from_we(None, obj.color_blend_mode),
                effects: text_effects,
                sprite_frames: Vec::new(),
                sprite_time: 0.0,
                sprite_idx: 0,
                puppet: None,
            });
            draw_items_with_obj.push((idx, DrawItem::ImageLayer(layer_idx)));
            text_templates.push(PreparedTextTemplate {
                obj_idx: idx,
                layer_idx,
                tex_key,
                text_prop: text_prop.clone(),
                font: obj.font.clone(),
                pointsize: obj.pointsize.clone(),
                horizontal_align,
                vertical_align,
                padding: obj.padding.clone(),
                limit_width: obj.limitwidth.clone(),
                max_width: obj.maxwidth.clone(),
                limit_rows: obj.limitrows.clone(),
                max_rows: obj.maxrows.clone(),
                opaque_background: obj.opaquebackground.clone(),
                background_color: obj.backgroundcolor.clone(),
                drop_shadow: obj.parsed_dropshadow(),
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

                let (
                    tex_path,
                    refract_tex_path,
                    refract_amount,
                    overbright,
                    sprite_frames,
                    atlas_size,
                    blend,
                    is_refract,
                ) = if let Some(mat_str) = vfs.read_string(&p_doc.material)
                    && let Ok(mat) = parse_json_lenient::<MaterialDocument>(&mat_str)
                    && let Some(pass) = mat.passes.first()
                {
                    let is_refract = pass.combos.get("REFRACT").copied().unwrap_or(0) != 0;
                    let refract_amount = pass
                        .constantshadervalues
                        .get("ui_editor_properties_refract_amount")
                        .and_then(|v| {
                            resolve_shader_constant(v, &project_default_properties)
                                .and_then(|vals| vals.first().copied())
                        })
                        .unwrap_or(0.5);
                    let overbright = pass
                        .constantshadervalues
                        .get("ui_editor_properties_overbright")
                        .and_then(|v| {
                            resolve_shader_constant(v, &project_default_properties)
                                .and_then(|vals| vals.first().copied())
                        })
                        .unwrap_or(1.0)
                        .clamp(0.0, 10.0);
                    let refract_tex_path = if is_refract {
                        pass.textures
                            .get(1)
                            .and_then(|t| t.as_deref())
                            .and_then(|tex_ref| {
                                register_tex_header(
                                    &vfs,
                                    &mut tex_headers,
                                    &mut texture_vpaths,
                                    tex_ref,
                                )
                            })
                    } else {
                        None
                    };
                    let blend = if is_refract && refract_tex_path.is_none() {
                        BlendKind::Screen
                    } else {
                        BlendKind::from_we_str(pass.blending.as_deref())
                    };
                    if let Some(tex_ref) = pass.textures.first().and_then(|t| t.as_deref())
                        && let Some(tp) = register_tex_header(
                            &vfs,
                            &mut tex_headers,
                            &mut texture_vpaths,
                            tex_ref,
                        )
                    {
                        let meta = &tex_headers[&tp];
                        (
                            tp,
                            refract_tex_path,
                            refract_amount,
                            overbright,
                            meta.spritesheet_frames.clone(),
                            [meta.texture_width.max(1), meta.texture_height.max(1)],
                            blend,
                            is_refract,
                        )
                    } else {
                        (
                            PARTICLE_GLOW_TEX_KEY.to_string(),
                            refract_tex_path,
                            refract_amount,
                            overbright,
                            Vec::new(),
                            [64, 64],
                            blend,
                            is_refract,
                        )
                    }
                } else {
                    (
                        PARTICLE_GLOW_TEX_KEY.to_string(),
                        None,
                        0.5,
                        1.0,
                        Vec::new(),
                        [64, 64],
                        BlendKind::Additive,
                        false,
                    )
                };

                sub_seed = sub_seed.wrapping_add(1337);
                let p_idx = particle_templates.len();
                particle_templates.push(PreparedParticleTemplate {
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
                    refract_tex_path,
                    refract_amount,
                    overbright,
                    target_compose_rt: find_ancestor_compose_rt(idx, &hierarchy, &compose_obj_rt),
                    sprite_frames,
                    atlas_size,
                    blend,
                    is_refract,
                    doc: p_doc,
                    seed: sub_seed,
                });
                draw_items_with_obj.push((idx, DrawItem::ParticleLayer(p_idx)));
            }
        }
    }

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

    let mut sound_templates = Vec::new();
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
        sound_templates.push(PreparedSoundTemplate {
            name: obj
                .name
                .clone()
                .unwrap_or_else(|| format!("sound-{}", sound_templates.len() + 1)),
            files: cached_files,
            mode: SoundPlaybackMode::parse(obj.playbackmode.as_deref()),
            min_time: obj.mintime.max(0.0),
            max_time: obj.maxtime.max(obj.mintime.max(0.0)),
            start_silent: obj.startsilent,
            visible: obj.visible.clone(),
            volume: obj.volume.clone(),
        });
    }

    // Explicitly drop `SceneVfs` (`scene.pkg` bytes) and return freed heap pages to the OS.
    drop(vfs);
    trim_allocator_memory();

    let assets = Arc::new(PreparedSceneAssets {
        canonical_path: canonical_path.clone(),
        scene,
        project_default_properties,
        ortho_width,
        ortho_height,
        hierarchy,
        layer_templates,
        text_templates,
        vfs_fonts,
        particle_templates,
        draw_order,
        sound_templates,
        tex_headers,
        texture_vpaths,
        effect_fbo_specs,
        composite_rt_dims,
        isolated_compose_rts,
        any_shader_uses_pointer,
        any_shader_uses_audio,
        any_layer_has_effects,
        solid_count,
        puppet_count,
        compiled_effects_count,
        skipped_effects_count,
    });
    video_pool.cache_scene_assets(canonical_path, &assets);
    Ok(assets)
}

impl SceneWallpaper {
    pub fn from_spec(
        spec: &WallpaperSpec,
        video_pool: &SharedVideoPool,
        quality: &QualityConfig,
    ) -> Result<Self> {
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

        let quality = quality.clone().sanitized();
        let assets = load_or_build_scene_assets(path, video_pool)?;
        let mut effective_properties = assets.project_default_properties.clone();
        effective_properties.extend(properties.iter().map(|(k, v)| (k.clone(), v.clone())));
        let props = &effective_properties;

        let ortho_width = assets.ortho_width;
        let ortho_height = assets.ortho_height;
        let mut layers = assets.layer_templates.clone();

        // Instantiate per-monitor text rasterizer only if the scene actually has text layers.
        let mut text_rasterizer: Option<TextRasterizer> = None;
        let mut text_layers = Vec::with_capacity(assets.text_templates.len());
        if !assets.text_templates.is_empty() {
            let mut rast = TextRasterizer::new();
            for (font_path, font_bytes) in &assets.vfs_fonts {
                rast.register_vfs_font(font_path, font_bytes.clone());
            }
            for (ti, tpl) in assets.text_templates.iter().enumerate() {
                let initial_text = tpl.text_prop.resolve_string("", props);
                let style = resolve_text_layer_style(tpl, props);
                // Wallpaper Engine always auto-sizes text layer quads to the rasterized glyph
                // bounds + padding (the `size` saved in `scene.json` is only the stale author-time
                // placeholder box, e.g. 2x2 for empty placeholders or 1-line height before wrap).
                let current_rgba = rast.rasterize(&initial_text, &style, [0.0, 0.0]);
                let layer_size = [current_rgba.width as f32, current_rgba.height as f32];
                if let Some(layer) = layers.get_mut(tpl.layer_idx) {
                    layer.size = layer_size;
                }
                text_layers.push(PreparedTextLayer {
                    template_idx: ti,
                    obj_idx: tpl.obj_idx,
                    layer_idx: tpl.layer_idx,
                    tex_key: tpl.tex_key.clone(),
                    text_prop: tpl.text_prop.clone(),
                    style,
                    last_text: initial_text,
                    current_rgba,
                    dirty: false,
                });
            }
            text_rasterizer = Some(rast);
        }

        // Instantiate lightweight per-monitor particle simulation state.
        let mut any_particle_uses_pointer = false;
        let mut any_particle_uses_audio = false;
        let mut particles = Vec::with_capacity(assets.particle_templates.len());
        for tpl in &assets.particle_templates {
            let mut init_ov = resolve_particle_overrides(
                tpl.instance_override.as_ref(),
                props,
                None,
                tpl.obj_idx,
            );
            init_ov.count *= quality.particle_density.clamp(0.1, 1.0);
            let init_origin = [
                tpl.origin[0] + tpl.child_offset[0],
                tpl.origin[1] + tpl.child_offset[1],
                tpl.origin[2] + tpl.child_offset[2],
            ];
            let sys = ParticleSystemInstance::new_at(
                tpl.doc.clone(),
                tpl.seed,
                init_ov,
                init_origin,
                tpl.scale,
            );
            if sys.uses_pointer() {
                any_particle_uses_pointer = true;
            }
            if sys.uses_audio() {
                any_particle_uses_audio = true;
            }
            particles.push(PreparedParticleLayer {
                obj_idx: tpl.obj_idx,
                name: tpl.name.clone(),
                origin: tpl.origin,
                child_offset: tpl.child_offset,
                scale: tpl.scale,
                parallax_depth: tpl.parallax_depth,
                alpha_prop: tpl.alpha_prop.clone(),
                color_prop: tpl.color_prop.clone(),
                visible_prop: tpl.visible_prop.clone(),
                instance_override: tpl.instance_override.clone(),
                tex_path: tpl.tex_path.clone(),
                refract_tex_path: tpl.refract_tex_path.clone(),
                refract_amount: tpl.refract_amount,
                overbright: tpl.overbright,
                target_compose_rt: tpl.target_compose_rt.clone(),
                sprite_frames: tpl.sprite_frames.clone(),
                atlas_size: tpl.atlas_size,
                blend: tpl.blend,
                is_refract: tpl.is_refract,
                system: sys,
            });
        }

        // Collect SceneScript layer descriptors and bindings.
        let mut layer_size_by_obj: HashMap<usize, [f32; 2]> = HashMap::with_capacity(layers.len());
        for l in &layers {
            layer_size_by_obj.insert(l.obj_idx, l.size);
        }
        let mut script_layer_inits = Vec::with_capacity(assets.scene.objects.len());
        let mut script_specs: Vec<ScriptBindingSpec> = Vec::new();
        for (idx, obj) in assets.scene.objects.iter().enumerate() {
            let node = &assets.hierarchy[idx];
            let size_hint = layer_size_by_obj.get(&idx).copied().unwrap_or_else(|| {
                obj.size
                    .value
                    .as_deref()
                    .map(|s| parse_vec2(s, [ortho_width as f32, ortho_height as f32]))
                    .unwrap_or([ortho_width as f32, ortho_height as f32])
            });
            let visible_init = obj.visible.resolve(true, props);
            let alpha_init = obj.alpha.resolve(1.0, props);
            let color_init = obj.color.resolve_color([1.0, 1.0, 1.0], props);
            let origin_init = obj.origin.resolve_vec3(node.origin, props);
            let scale_init = obj.scale.resolve_vec3(node.scale, props);
            let angles_rad_init = obj.angles.resolve_vec3(node.angles, props);

            // Wallpaper Engine `scene.json` stores `angles` in radians, whereas SceneScript
            // `ILayer.angles` operates in degrees (e.g. `lookAt` clamping `±25` deg).
            let angles_deg = [
                angles_rad_init[0].to_degrees(),
                angles_rad_init[1].to_degrees(),
                angles_rad_init[2].to_degrees(),
            ];
            script_layer_inits.push(ScriptLayerInit {
                index: idx,
                id: obj.id.unwrap_or(idx as i64),
                name: obj.name.clone().unwrap_or_else(|| format!("layer-{idx}")),
                visible: visible_init,
                alpha: alpha_init,
                origin: origin_init,
                scale: scale_init,
                angles: angles_deg,
                size: size_hint,
                color: color_init,
                parallax_depth: node.parallax_depth,
                effect_names: obj
                    .effects
                    .iter()
                    .map(|e| {
                        (
                            e.name.clone().unwrap_or_else(|| e.file.clone()),
                            e.visible.resolve(true, props),
                        )
                    })
                    .collect(),
                anim_layer_names: obj
                    .animationlayers
                    .iter()
                    .map(|al| {
                        (
                            al.name.clone().unwrap_or_default(),
                            al.rate.resolve(1.0, props),
                            al.blend.resolve(1.0, props),
                            al.visible.resolve(true, props),
                        )
                    })
                    .collect(),
            });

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
                    initial_value: ScriptVal::Vec3(origin_init),
                });
            }
            if let Some(src) = &obj.scale.script {
                script_specs.push(ScriptBindingSpec {
                    layer_index: idx,
                    target: ScriptTarget::LayerScale,
                    source: src.clone(),
                    script_properties: obj.scale.script_properties.clone(),
                    initial_value: ScriptVal::Vec3(scale_init),
                });
            }
            if let Some(src) = &obj.angles.script {
                script_specs.push(ScriptBindingSpec {
                    layer_index: idx,
                    target: ScriptTarget::LayerAngles,
                    source: src.clone(),
                    script_properties: obj.angles.script_properties.clone(),
                    initial_value: ScriptVal::Vec3(angles_deg),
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
                        initial_value: ScriptVal::Bool(eff_ov.visible.resolve(true, props)),
                    });
                }
                for (pi, p_ov) in eff_ov.passes.iter().enumerate() {
                    for (uname, raw_val) in &p_ov.constantshadervalues {
                        if let Some((src, sprops)) = extract_shader_constant_script(raw_val) {
                            let init_vals = resolve_shader_constant(raw_val, props)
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
                                initial_value: ScriptVal::Float(sv.resolve(1.0, props)),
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
        }

        let script_engine = if !script_specs.is_empty() {
            match SceneScriptEngine::new(
                [ortho_width as f32, ortho_height as f32],
                &script_layer_inits,
                &script_specs,
                props,
            ) {
                Ok(mut eng) if eng.has_bindings() => {
                    eng.set_camera_shake(assets.scene.general.camerashake.resolve(false, props));
                    if let Some(scheme) = resolve_scheme_color(props) {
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

        let mut sound_layers = Vec::with_capacity(assets.sound_templates.len());
        let mut sound_track_specs = Vec::with_capacity(assets.sound_templates.len());
        for st in &assets.sound_templates {
            let initial_gain = resolve_sound_layer_gain(&st.visible, &st.volume, props);
            sound_layers.push(PreparedSoundLayer {
                visible: st.visible.clone(),
                volume: st.volume.clone(),
            });
            sound_track_specs.push(SceneSoundTrackSpec {
                name: st.name.clone(),
                files: st.files.clone(),
                mode: st.mode,
                min_time: st.min_time,
                max_time: st.max_time,
                start_silent: st.start_silent,
                initial_gain,
            });
        }
        let sound_lease =
            video_pool
                .scene_audio()
                .acquire(path, sound_track_specs, *muted, *volume);
        let audio_lease = video_pool.audio_monitor().lease();

        info!(
            path = %path.display(),
            preset = %quality.preset,
            ortho = ?(ortho_width, ortho_height),
            layers = layers.len(),
            solid_layers = assets.solid_count,
            puppets = assets.puppet_count,
            particles = particles.len(),
            sounds = sound_layers.len(),
            scripts = script_specs.len(),
            textures = assets.texture_vpaths.len(),
            effects_ok = assets.compiled_effects_count,
            effects_skipped = assets.skipped_effects_count,
            audio_reactive = assets.any_shader_uses_audio || any_particle_uses_audio || script_engine.as_ref().is_some_and(|e| e.uses_audio()),
            parallax = assets.scene.general.cameraparallax.resolve(false, props),
            "loaded Wallpaper Engine scene"
        );

        let particle_count = particles.len();
        Ok(Self {
            path: path.clone(),
            assets,
            quality,
            fbos_dirty: false,
            fit: *fit,
            align_x: align_x.clamp(0.0, 1.0),
            align_y: align_y.clamp(0.0, 1.0),
            muted: *muted,
            volume: volume.clamp(0.0, 1.0),
            properties: effective_properties,
            video_pool: video_pool.clone(),
            layers,
            text_layers,
            text_rasterizer,
            particles,
            sound_layers,
            sound_lease,
            any_particle_uses_pointer,
            any_particle_uses_audio,
            script_engine,
            audio_lease,
            latest_audio: AudioSpectrumFrame::default(),
            elapsed_secs: 0.0,
            last_dt_secs: 1.0 / 60.0,
            last_surface_size: [ortho_width, ortho_height],
            pointer_target: [0.5, 0.5],
            pointer_smoothed: [0.5, 0.5],
            paused: false,
            last_media_thumbnail_url: String::new(),
            pending_media_thumbnail_url: None,
            gpu: None,
            mdl_scratch: MdlEvalScratch::default(),
            skinned_pos_scratch: Vec::new(),
            skinned_att_scratch: Vec::new(),
            skinned_verts_scratch: Vec::new(),
            playbacks_scratch: Vec::new(),
            particle_verts_scratch: Vec::new(),
            all_particle_verts_scratch: Vec::new(),
            particle_ranges_scratch: vec![(0, 0); particle_count],
            attachment_transforms_scratch: HashMap::new(),
            active_effects_scratch: Vec::new(),
            uniform_pack_scratch: Vec::with_capacity(512),
            quad_ubo_staging: Vec::new(),
            particle_ubo_staging: Vec::new(),
            pending_draws_scratch: Vec::with_capacity(64),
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
            let next_style = self
                .assets
                .text_templates
                .get(tl.template_idx)
                .map(|tpl| resolve_text_layer_style(tpl, &self.properties));
            let style_changed = next_style.as_ref().is_some_and(|s| *s != tl.style);
            if next_text == tl.last_text && !style_changed {
                continue;
            }
            if let Some(s) = next_style {
                tl.style = s;
            }
            let next_rgba = rast.rasterize(&next_text, &tl.style, [0.0, 0.0]);
            self.layers[tl.layer_idx].size = [next_rgba.width as f32, next_rgba.height as f32];
            tl.last_text = next_text;
            tl.current_rgba = next_rgba;
            tl.dirty = true;
        }
    }

    /// Returns `true` if `tex_key` is referenced by at least one currently visible
    /// image layer, active effect aux texture, or particle layer.
    fn is_texture_used_by_visible_layer(&self, tex_key: &str) -> bool {
        let script_engine = self.script_engine.as_ref();
        for layer in &self.layers {
            let uses_tex = layer.base_tex_path == tex_key
                || layer.effects.iter().any(|pass| {
                    pass.aux_textures
                        .iter()
                        .any(|opt| opt.as_deref() == Some(tex_key))
                });
            if !uses_tex {
                continue;
            }
            let default_vis = layer.visible_prop.resolve(true, &self.properties);
            let default_alpha =
                layer
                    .alpha_prop
                    .resolve_animated(1.0, &self.properties, self.elapsed_secs);
            let default_color = layer
                .color_prop
                .resolve_color([1.0, 1.0, 1.0], &self.properties);
            let (visible, alpha, ..) = Self::resolve_object_world_state_ctx(
                &self.assets.hierarchy,
                script_engine,
                &self.properties,
                self.elapsed_secs,
                layer.obj_idx,
                layer.origin,
                layer.scale,
                layer.angles_z_rad,
                default_vis,
                default_alpha,
                default_color,
                &self.attachment_transforms_scratch,
            );
            if visible && alpha > 0.001 {
                return true;
            }
        }
        for part in &self.particles {
            if part.tex_path != tex_key {
                continue;
            }
            let default_vis = part.visible_prop.resolve(true, &self.properties);
            let default_alpha = part.alpha_prop.resolve(1.0, &self.properties);
            let default_color = part
                .color_prop
                .resolve_color([1.0, 1.0, 1.0], &self.properties);
            let (visible, alpha, ..) = Self::resolve_object_world_state_ctx(
                &self.assets.hierarchy,
                script_engine,
                &self.properties,
                self.elapsed_secs,
                part.obj_idx,
                part.origin,
                part.scale,
                0.0,
                default_vis,
                default_alpha,
                default_color,
                &self.attachment_transforms_scratch,
            );
            if visible && alpha > 0.001 {
                return true;
            }
        }
        false
    }

    /// Synchronizes pause/resume state of embedded MP4-in-TEX video textures with
    /// both global scene pause and per-layer visibility so hidden video layers burn
    /// 0% CPU while visible transitions (`false -> true`) resume and blit immediately.
    fn sync_embedded_video_visibility(&mut self) {
        let has_videos = self
            .gpu
            .as_ref()
            .is_some_and(|s| s.has_embedded_video_textures);
        if !has_videos {
            return;
        }
        let video_keys: Vec<(String, bool)> = self
            .gpu
            .as_ref()
            .expect("gpu present")
            .textures
            .iter()
            .filter(|(_, e)| e.video_driver.is_some())
            .map(|(k, _)| {
                let vis = !self.paused && self.is_texture_used_by_visible_layer(k);
                (k.clone(), vis)
            })
            .collect();
        if let Some(state) = &mut self.gpu {
            for (k, vis) in video_keys {
                if let Some(entry) = state.textures.get_mut(&k)
                    && let Some(vid) = &mut entry.video_driver
                {
                    if vis && !entry.video_visible_last {
                        entry.video_needs_blit = true;
                    }
                    entry.video_visible_last = vis;
                    vid.set_paused(!vis);
                }
            }
        }
    }

    fn flush_pending_media_thumbnail(&mut self, gpu: &GpuContext) {
        let Some(url) = self.pending_media_thumbnail_url.take() else {
            return;
        };
        let Some(state) = &mut self.gpu else {
            return;
        };
        let Some(raw_path) = url.strip_prefix("file://") else {
            return;
        };
        let decoded_path = raw_path.replace("%20", " ");
        let Ok(bytes) = std::fs::read(&decoded_path) else {
            return;
        };
        let Ok((w, h, rgba)) = TexImage::decode_embedded_rgba8(&bytes) else {
            return;
        };
        if w == 0 || h == 0 {
            return;
        }
        let max_dim = gpu
            .device
            .limits()
            .max_texture_dimension_2d
            .min(self.quality.max_texture_dim.clamp(256, 8192));
        let (up_w, up_h, up_rgba) = if w > max_dim || h > max_dim {
            let (dw, dh) = scaled_fbo_dims(w, h, max_dim);
            (dw, dh, downscale_rgba8_bilinear(&rgba, w, h, dw, dh))
        } else {
            (w, h, rgba)
        };
        if let Ok(tex) = try_upload_rgba8_texture(gpu, "$mediaThumbnail", up_w, up_h, &up_rgba) {
            let bind_res = GpuTexBindResources {
                quad_bgl: &state.quad_bgl,
                quad_uniform_buf: &state.quad_uniform_buf,
                particle_t_bgl: &state.particle_t_bgl,
                sampler_linear_repeat: &state.sampler_linear_repeat,
                sampler_linear_clamp: &state.sampler_linear_clamp,
                sampler_nearest_clamp: &state.sampler_nearest_clamp,
            };
            let entry = GpuTexEntry::from_parts(
                gpu, &bind_res, tex, up_w, up_h, up_w, up_h, 0, true, false, None,
            );
            state.textures.insert("$mediaThumbnail".to_string(), entry);
            state.bind_group_generation = state.bind_group_generation.wrapping_add(1);
        }
    }

    fn flush_dirty_text_layers(&mut self, gpu: &GpuContext) {
        let Some(state) = &mut self.gpu else {
            return;
        };
        let mut replaced_any = false;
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
                let bind_res = GpuTexBindResources {
                    quad_bgl: &state.quad_bgl,
                    quad_uniform_buf: &state.quad_uniform_buf,
                    particle_t_bgl: &state.particle_t_bgl,
                    sampler_linear_repeat: &state.sampler_linear_repeat,
                    sampler_linear_clamp: &state.sampler_linear_clamp,
                    sampler_nearest_clamp: &state.sampler_nearest_clamp,
                };
                state.textures.insert(
                    tl.tex_key.clone(),
                    GpuTexEntry::from_parts(gpu, &bind_res, tex, w, h, w, h, 0, true, false, None),
                );
                replaced_any = true;
            }
            tl.current_rgba.rgba.clear();
            tl.current_rgba.rgba.shrink_to_fit();
            tl.dirty = false;
        }
        if replaced_any {
            state.bind_group_generation = state.bind_group_generation.wrapping_add(1);
        }
    }

    fn rebuild_scene_fbos(
        &mut self,
        gpu: &GpuContext,
        physical_size: [u32; 2],
        shader_opt: Option<&wgpu::ShaderModule>,
    ) {
        let Some(state) = &mut self.gpu else {
            return;
        };
        let gpu_max_dim = gpu.device.limits().max_texture_dimension_2d;
        let max_eff = gpu_max_dim.min(MAX_EFFECT_FBO_DIM);
        let (fbo_w, fbo_h) = compute_scene_fbo_dims(
            self.assets.ortho_width,
            self.assets.ortho_height,
            physical_size,
            self.fit,
            &self.quality,
            gpu_max_dim,
        );
        let fbo_format = state.fbo_format;

        state.scene_fbo = create_render_target(
            gpu,
            &state.quad_bgl,
            &state.quad_uniform_buf,
            &state.sampler_linear_clamp,
            "vitrail-scene-fbo",
            fbo_w,
            fbo_h,
            fbo_format,
        );

        let eff_scale = self.quality.effect_scale.clamp(0.5, 1.0);
        let eff_w = ((fbo_w as f32 * eff_scale).round() as u32).clamp(64, max_eff);
        let eff_h = ((fbo_h as f32 * eff_scale).round() as u32).clamp(64, max_eff);
        if self.assets.any_layer_has_effects {
            let make_pair = |tag: &str, w: u32, h: u32| PingPair {
                a: create_render_target(
                    gpu,
                    &state.quad_bgl,
                    &state.quad_uniform_buf,
                    &state.sampler_linear_clamp,
                    &format!("vitrail-scene-ping-{tag}-a"),
                    w,
                    h,
                    fbo_format,
                ),
                b: create_render_target(
                    gpu,
                    &state.quad_bgl,
                    &state.quad_uniform_buf,
                    &state.sampler_linear_clamp,
                    &format!("vitrail-scene-ping-{tag}-b"),
                    w,
                    h,
                    fbo_format,
                ),
            };
            state.ping_full = Some(make_pair("full", eff_w, eff_h));
            state.ping_half = Some(make_pair("half", (eff_w / 2).max(64), (eff_h / 2).max(64)));
            state.ping_quarter = Some(make_pair(
                "quarter",
                (eff_w / 4).max(64),
                (eff_h / 4).max(64),
            ));
        } else {
            state.ping_full = None;
            state.ping_half = None;
            state.ping_quarter = None;
        }

        state.named_effect_fbos.clear();
        for (name, &scale) in &self.assets.effect_fbo_specs {
            let fw = ((eff_w as f32 / scale.max(1.0)).round() as u32).clamp(1, max_eff);
            let fh = ((eff_h as f32 / scale.max(1.0)).round() as u32).clamp(1, max_eff);
            state.named_effect_fbos.insert(
                name.clone(),
                create_render_target(
                    gpu,
                    &state.quad_bgl,
                    &state.quad_uniform_buf,
                    &state.sampler_linear_clamp,
                    &format!("vitrail-effect-fbo-{name}"),
                    fw,
                    fh,
                    fbo_format,
                ),
            );
        }
        let scale_x = fbo_w as f32 / self.assets.ortho_width.max(1) as f32;
        let scale_y = fbo_h as f32 / self.assets.ortho_height.max(1) as f32;
        for (name, &(rw, rh)) in &self.assets.composite_rt_dims {
            let sw = ((rw as f32 * scale_x).round() as u32).clamp(1, max_eff);
            let sh = ((rh as f32 * scale_y).round() as u32).clamp(1, max_eff);
            state.named_effect_fbos.insert(
                name.clone(),
                create_render_target(
                    gpu,
                    &state.quad_bgl,
                    &state.quad_uniform_buf,
                    &state.sampler_linear_clamp,
                    &format!("vitrail-composite-rt-{name}"),
                    sw,
                    sh,
                    fbo_format,
                ),
            );
        }

        let bloom_enabled = self
            .assets
            .scene
            .general
            .bloom
            .resolve(false, &self.properties);
        if bloom_enabled && self.quality.bloom_tier > 0 {
            let owned_shader;
            let shader = match shader_opt {
                Some(s) => s,
                None => {
                    owned_shader = gpu
                        .device
                        .create_shader_module(wgpu::ShaderModuleDescriptor {
                            label: Some("vitrail-scene-blit-shader"),
                            source: wgpu::ShaderSource::Wgsl(SCENE_BLIT_WGSL.into()),
                        });
                    &owned_shader
                }
            };
            let bloom = build_bloom_state(
                gpu,
                shader,
                &state.quad_bgl,
                &state.quad_uniform_buf,
                &state.sampler_linear_clamp,
                &state.scene_fbo.view,
                fbo_w,
                fbo_h,
                fbo_format,
                self.quality.bloom_tier,
            );
            state.present_bg_bloom = Some(create_present_bind_group(
                gpu,
                &state.present_bgl,
                &state.present_uniform_buf,
                &state.scene_fbo.view,
                &state.sampler_linear_clamp,
                &bloom.bloom_a.view,
                "vitrail-scene-present-bloom-bg",
            ));
            state.bloom = Some(bloom);
        } else {
            state.bloom = None;
            state.present_bg_bloom = None;
        }

        state.refract_particle_bgs.clear();
        let has_refract_particles = self.particles.iter().any(|p| p.refract_tex_path.is_some());
        if has_refract_particles {
            let snap = create_render_target(
                gpu,
                &state.quad_bgl,
                &state.quad_uniform_buf,
                &state.sampler_linear_clamp,
                "vitrail-scene-refract-snapshot",
                fbo_w,
                fbo_h,
                fbo_format,
            );
            for (pi, part) in self.particles.iter().enumerate() {
                if let Some(norm_path) = part.refract_tex_path.as_deref()
                    && let Some(norm_entry) = state.textures.get(norm_path)
                {
                    let bg = gpu.device.create_bind_group(&wgpu::BindGroupDescriptor {
                        label: Some("vitrail-scene-particle-refract-bg"),
                        layout: &state.refract_particle_bgl,
                        entries: &[
                            wgpu::BindGroupEntry {
                                binding: 0,
                                resource: wgpu::BindingResource::TextureView(
                                    &norm_entry.shared.view,
                                ),
                            },
                            wgpu::BindGroupEntry {
                                binding: 1,
                                resource: wgpu::BindingResource::TextureView(&snap.view),
                            },
                            wgpu::BindGroupEntry {
                                binding: 2,
                                resource: wgpu::BindingResource::Sampler(
                                    &state.sampler_linear_clamp,
                                ),
                            },
                        ],
                    });
                    state.refract_particle_bgs.insert(pi, bg);
                }
            }
            state.refract_snapshot_fbo = Some(snap);
        } else {
            state.refract_snapshot_fbo = None;
        }

        state.present_bg_no_bloom = create_present_bind_group(
            gpu,
            &state.present_bgl,
            &state.present_uniform_buf,
            &state.scene_fbo.view,
            &state.sampler_linear_clamp,
            &state.fallback_black_view,
            "vitrail-scene-present-nobloom-bg",
        );

        state.fbo_surface_size = physical_size;
        state.bind_group_generation = state.bind_group_generation.wrapping_add(1);
        self.fbos_dirty = false;
    }

    fn ensure_gpu(
        &mut self,
        gpu: &GpuContext,
        target_format: wgpu::TextureFormat,
        physical_size: [u32; 2],
    ) {
        let surf = [physical_size[0].max(1), physical_size[1].max(1)];
        if self.gpu.is_some() {
            let mut need_rebuild_fbos = self.fbos_dirty;
            if let Some(state) = &mut self.gpu {
                if state.present_format != target_format {
                    let shader = gpu
                        .device
                        .create_shader_module(wgpu::ShaderModuleDescriptor {
                            label: Some("vitrail-scene-blit-shader"),
                            source: wgpu::ShaderSource::Wgsl(SCENE_BLIT_WGSL.into()),
                        });
                    let layout =
                        gpu.device
                            .create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
                                label: Some("vitrail-scene-present-layout"),
                                bind_group_layouts: &[Some(&state.present_bgl)],
                                immediate_size: 0,
                            });
                    state.present_pipeline =
                        create_present_pipeline(gpu, &shader, &layout, target_format);
                    state.present_format = target_format;
                }
                if self.quality.match_monitor_resolution && state.fbo_surface_size != surf {
                    need_rebuild_fbos = true;
                }
            }
            if need_rebuild_fbos {
                self.rebuild_scene_fbos(gpu, surf, None);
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
        let bloom_enabled = self
            .assets
            .scene
            .general
            .bloom
            .resolve(false, &self.properties);
        let bloom_active = bloom_enabled && self.quality.bloom_tier > 0;
        let fbo_format = if (bloom_active || hdr_env) && self.quality.hdr_fp16 {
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

        // Particle shader & pipelines (created before textures so `particle_t_bgl` can pre-bind every texture)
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
        let refract_particle_bgl =
            gpu.device
                .create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
                    label: Some("vitrail-scene-particle-refract-bgl"),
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
        let refract_particle_layout =
            gpu.device
                .create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
                    label: Some("vitrail-scene-particle-refract-layout"),
                    bind_group_layouts: &[
                        Some(&particle_u_bgl),
                        Some(&particle_t_bgl),
                        Some(&refract_particle_bgl),
                    ],
                    immediate_size: 0,
                });
        let mut refract_particle_pipelines = HashMap::new();
        for blend in [
            BlendKind::Translucent,
            BlendKind::Additive,
            BlendKind::Screen,
            BlendKind::Lighten,
            BlendKind::Multiply,
            BlendKind::Opaque,
        ] {
            refract_particle_pipelines.insert(
                blend,
                create_refract_particle_pipeline(
                    gpu,
                    &particle_shader,
                    &refract_particle_layout,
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
        let particle_u_bg = gpu.device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("vitrail-scene-particle-u-bg"),
            layout: &particle_u_bgl,
            entries: &[wgpu::BindGroupEntry {
                binding: 0,
                resource: wgpu::BindingResource::Buffer(wgpu::BufferBinding {
                    buffer: &particle_uniform_buf,
                    offset: 0,
                    size: std::num::NonZeroU64::new(std::mem::size_of::<ParticleUniforms>() as u64),
                }),
            }],
        });
        let particle_vb = gpu.device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("vitrail-scene-particle-vb"),
            size: (INITIAL_PARTICLE_VB_VERTS * std::mem::size_of::<ParticleVertex>()) as u64,
            usage: wgpu::BufferUsages::VERTEX | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });

        let bind_res = GpuTexBindResources {
            quad_bgl: &quad_bgl,
            quad_uniform_buf: &quad_uniform_buf,
            particle_t_bgl: &particle_t_bgl,
            sampler_linear_repeat: &sampler_linear_repeat,
            sampler_linear_clamp: &sampler_linear_clamp,
            sampler_nearest_clamp: &sampler_nearest_clamp,
        };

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
                GpuTexEntry::from_parts(
                    gpu, &bind_res, solid_tex, 1, 1, 1, 1, 0, true, false, None,
                ),
            );

            let glow_rgba = generate_soft_radial_glow_rgba(64);
            let glow_tex =
                upload_rgba8_texture(gpu, "vitrail-scene-particle-glow", 64, 64, &glow_rgba);
            textures.insert(
                PARTICLE_GLOW_TEX_KEY.to_string(),
                GpuTexEntry::from_parts(
                    gpu, &bind_res, glow_tex, 64, 64, 64, 64, 0, true, false, None,
                ),
            );
        }

        // Collect all textures bound to auxiliary effect slots (`g_Texture1+`) so BC3
        // compression NEVER touches flowmasks, normal maps, noise maps, or effect masks.
        let mut aux_effect_textures = std::collections::HashSet::new();
        for layer in &self.layers {
            for pass in &layer.effects {
                for t in pass.aux_textures.iter().flatten() {
                    aux_effect_textures.insert(t.as_str());
                }
            }
        }
        for part in &self.particles {
            if let Some(t) = part.refract_tex_path.as_deref() {
                aux_effect_textures.insert(t);
            }
        }

        // Stream missing scene textures one-by-one from VFS (opened lazily ONLY on cache miss),
        // immediately dropping each decompressed `TexImage` after GPU upload so CPU RAM stays minimal.
        let max_tex_dim = self.quality.max_texture_dim;
        let allow_mipmaps = self.quality.mipmaps;
        let mut pending_upload_bytes: usize = 0;
        let mut vfs_opt: Option<SceneVfs> = None;
        for vpath in &self.assets.texture_vpaths {
            let is_video_mp4 = self
                .assets
                .tex_headers
                .get(vpath)
                .is_some_and(|m| m.is_video_mp4);
            let is_cacheable = !is_video_mp4;
            if is_cacheable
                && let Some(shared) = gpu.get_cached_scene_texture(
                    &self.assets.canonical_path,
                    vpath,
                    max_tex_dim,
                    allow_mipmaps,
                )
            {
                textures.insert(
                    vpath.clone(),
                    GpuTexEntry::from_shared(gpu, &bind_res, shared, None),
                );
                continue;
            }
            if vfs_opt.is_none() {
                match SceneVfs::open(&self.path, None) {
                    Ok(v) => vfs_opt = Some(v),
                    Err(err) => {
                        warn!(path = %self.path.display(), %err, "failed to reopen scene VFS for texture upload");
                        break;
                    }
                }
            }
            let Some(vfs) = vfs_opt.as_ref() else {
                break;
            };
            let Some(raw_bytes) = vfs.read_bytes(vpath) else {
                warn!(texture = %vpath, "missing .tex asset during streaming upload");
                continue;
            };
            let tex_img =
                match TexImage::from_bytes_with_limits(&raw_bytes, max_tex_dim, allow_mipmaps) {
                    Ok(parsed) => parsed,
                    Err(err) => {
                        warn!(texture = %vpath, %err, "failed to decode .tex asset during upload");
                        continue;
                    }
                };
            drop(raw_bytes);
            let actual_cacheable = !matches!(tex_img.payload, TexPayload::EmbeddedMp4(_));
            let start_video_paused = if !actual_cacheable {
                self.paused || !self.is_texture_used_by_visible_layer(vpath)
            } else {
                false
            };
            let allow_bc3_compress = gpu.supports_bc_compression
                && !aux_effect_textures.contains(vpath.as_str())
                && !is_data_texture_path(vpath);
            match upload_tex_image(
                gpu,
                &bind_res,
                vpath,
                &tex_img,
                &self.video_pool,
                max_tex_dim,
                allow_mipmaps,
                start_video_paused,
                allow_bc3_compress,
            ) {
                Ok((mut entry, uploaded_bytes)) => {
                    if !actual_cacheable {
                        entry.video_visible_last = !start_video_paused;
                    }
                    if actual_cacheable {
                        gpu.cache_scene_texture(
                            self.assets.canonical_path.clone(),
                            vpath.clone(),
                            max_tex_dim,
                            allow_mipmaps,
                            &entry.shared,
                        );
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
            drop(tex_img);
        }
        let opened_vfs = vfs_opt.is_some();
        drop(vfs_opt);
        if pending_upload_bytes > 0 {
            gpu.queue.submit([]);
            let _ = gpu.device.poll(wgpu::PollType::wait_indefinitely());
        }
        if opened_vfs {
            trim_allocator_memory();
        }

        for tl in &mut self.text_layers {
            if tl.current_rgba.rgba.is_empty()
                && let Some(rast) = &mut self.text_rasterizer
            {
                tl.current_rgba = rast.rasterize(&tl.last_text, &tl.style, [0.0, 0.0]);
                self.layers[tl.layer_idx].size =
                    [tl.current_rgba.width as f32, tl.current_rgba.height as f32];
            }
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
                    gpu,
                    &bind_res,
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
            tl.current_rgba.rgba.clear();
            tl.current_rgba.rgba.shrink_to_fit();
            tl.dirty = false;
        }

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
                        ib,
                        index_count: puppet.mesh.indices.len() as u32,
                    },
                );
            }
        }

        let mut effect_pipelines = HashMap::new();
        for (li, layer) in self.layers.iter().enumerate() {
            for (pi, pass) in layer.effects.iter().enumerate() {
                let built = build_effect_pipeline(gpu, pass, fbo_format);
                effect_pipelines.insert((li, pi), built);
            }
        }

        // Seed placeholder 1x1 scene_fbo, then populate real sized FBOs via `rebuild_scene_fbos`.
        let scene_fbo = create_render_target(
            gpu,
            &quad_bgl,
            &quad_uniform_buf,
            &sampler_linear_clamp,
            "vitrail-scene-fbo-init",
            1,
            1,
            fbo_format,
        );
        let present_bg_no_bloom = create_present_bind_group(
            gpu,
            &present_bgl,
            &present_uniform_buf,
            &scene_fbo.view,
            &sampler_linear_clamp,
            &fallback_black_view,
            "vitrail-scene-present-nobloom-init",
        );

        let has_embedded_video_textures = textures.values().any(|e| e.video_driver.is_some());
        self.gpu = Some(SceneGpuState {
            quad_vb,
            ndc_vb,
            quad_ib,
            quad_bgl,
            quad_pipelines,
            quad_uniform_buf,
            particle_u_bg,
            particle_t_bgl,
            particle_pipelines,
            refract_particle_bgl,
            refract_particle_pipelines,
            refract_snapshot_fbo: None,
            refract_particle_bgs: HashMap::new(),
            particle_uniform_buf,
            particle_vb,
            particle_vb_cap: INITIAL_PARTICLE_VB_VERTS,
            puppet_buffers,
            present_bgl,
            present_pipeline,
            present_format: target_format,
            present_uniform_buf,
            present_bg_bloom: None,
            present_bg_no_bloom,
            bloom: None,
            fbo_format,
            fbo_surface_size: [0, 0],
            bind_group_generation: 0,
            sampler_linear_repeat,
            sampler_linear_clamp,
            sampler_nearest_clamp,
            fallback_white_view,
            _fallback_white_tex: fallback_white_tex,
            fallback_black_view,
            _fallback_black_tex: fallback_black_tex,
            textures,
            has_embedded_video_textures,
            scene_fbo,
            ping_full: None,
            ping_half: None,
            ping_quarter: None,
            named_effect_fbos: HashMap::new(),
            effect_pipelines,
        });
        self.rebuild_scene_fbos(gpu, surf, Some(&shader));
    }

    #[allow(clippy::too_many_arguments)]
    fn pack_effect_uniforms_into(
        ortho_width: u32,
        ortho_height: u32,
        elapsed_secs: f32,
        last_dt_secs: f32,
        latest_audio: &AudioSpectrumFrame,
        properties: &BTreeMap<String, ScenePropertyValue>,
        script_engine: Option<&SceneScriptEngine>,
        reflection: &ShaderReflection,
        constants: &BTreeMap<String, Value>,
        obj_idx: usize,
        effect_idx: usize,
        pass_idx: usize,
        tex_resolutions: &[[f32; 4]; 8],
        layer_pointer_uv: [f32; 2],
        layer_color: [f32; 3],
        layer_alpha: f32,
        buf: &mut Vec<u8>,
    ) {
        let needed = reflection.uniform_block_size.max(16);
        buf.clear();
        buf.resize(needed, 0);
        let day = daytime_fraction();
        let ortho_w = ortho_width as f32;
        let ortho_h = ortho_height as f32;
        let script_consts = script_engine.map(|e| &e.last_output().effect_constants);

        for field in &reflection.uniforms {
            // 1. Built-in Wallpaper Engine engine uniforms.
            let handled_builtin = match field.name.as_str() {
                "g_ModelViewProjectionMatrix"
                | "g_ViewProjectionMatrix"
                | "g_ModelMatrix"
                | "g_EffectTextureProjectionMatrix"
                | "g_EffectTextureProjectionMatrixInverse" => {
                    write_uniform_value(buf, field, &[]);
                    true
                }
                "g_NormalModelMatrix" => {
                    write_uniform_value(buf, field, &[]);
                    true
                }
                "g_Time" => {
                    write_uniform_value(buf, field, &[elapsed_secs]);
                    true
                }
                "g_Frametime" => {
                    write_uniform_value(buf, field, &[last_dt_secs]);
                    true
                }
                "g_Daytime" => {
                    write_uniform_value(buf, field, &[day]);
                    true
                }
                "g_Screen" => {
                    write_uniform_value(
                        buf,
                        field,
                        &[ortho_w, ortho_h, ortho_w / ortho_h.max(1.0)],
                    );
                    true
                }
                "g_PointerPosition" | "g_PointerPositionLast" => {
                    write_uniform_value(buf, field, &layer_pointer_uv);
                    true
                }
                "g_Color4" | "g_Color" => {
                    write_uniform_value(
                        buf,
                        field,
                        &[layer_color[0], layer_color[1], layer_color[2], layer_alpha],
                    );
                    true
                }
                "g_Alpha" => {
                    write_uniform_value(buf, field, &[layer_alpha]);
                    true
                }
                "g_Brightness" => {
                    write_uniform_value(buf, field, &[1.0]);
                    true
                }
                "g_Texture0Rotation" => {
                    write_uniform_value(buf, field, &[1.0, 0.0, 0.0, 1.0]);
                    true
                }
                "g_Texture0Translation" => {
                    write_uniform_value(buf, field, &[0.0, 0.0]);
                    true
                }
                "g_TexelSize" => {
                    write_uniform_value(
                        buf,
                        field,
                        &[
                            1.0 / tex_resolutions[0][0].max(1.0),
                            1.0 / tex_resolutions[0][1].max(1.0),
                        ],
                    );
                    true
                }
                "g_AudioSpectrum16Left" => {
                    write_uniform_value(buf, field, &latest_audio.left16);
                    true
                }
                "g_AudioSpectrum16Right" => {
                    write_uniform_value(buf, field, &latest_audio.right16);
                    true
                }
                "g_AudioSpectrum32Left" => {
                    write_uniform_value(buf, field, &latest_audio.left32);
                    true
                }
                "g_AudioSpectrum32Right" => {
                    write_uniform_value(buf, field, &latest_audio.right32);
                    true
                }
                "g_AudioSpectrum64Left" => {
                    write_uniform_value(buf, field, &latest_audio.left64);
                    true
                }
                "g_AudioSpectrum64Right" => {
                    write_uniform_value(buf, field, &latest_audio.right64);
                    true
                }
                other if other.starts_with("g_Texture") && other.ends_with("Resolution") => {
                    let mid = &other["g_Texture".len()..other.len() - "Resolution".len()];
                    let slot = mid.parse::<usize>().unwrap_or(0).min(7);
                    write_uniform_value(buf, field, &tex_resolutions[slot]);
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
                    write_uniform_value(buf, field, vals);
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
                && let Some(vals) = resolve_shader_constant_animated(raw, properties, elapsed_secs)
            {
                write_uniform_value(buf, field, &vals);
                continue;
            }

            // 3. Default value parsed from shader JSON comment metadata.
            if let Some(defaults) = &field.default_value {
                write_uniform_value(buf, field, defaults);
            }
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn resolve_object_world_state_ctx(
        hierarchy: &[ObjectHierarchyNode],
        script_engine: Option<&SceneScriptEngine>,
        properties: &BTreeMap<String, ScenePropertyValue>,
        elapsed_secs: f32,
        obj_idx: usize,
        default_origin: [f32; 3],
        default_scale: [f32; 3],
        default_angles_z: f32,
        default_visible: bool,
        default_alpha: f32,
        default_color: [f32; 3],
        attachment_transforms: &HashMap<(usize, String), ([f32; 3], f32)>,
    ) -> (bool, f32, [f32; 3], [f32; 3], f32, [f32; 3]) {
        let script_layer = script_engine.and_then(|e| e.last_output().layers.get(obj_idx));
        let node = hierarchy.get(obj_idx);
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
                .resolve_vec3_animated(default_origin, properties, elapsed_secs)
        } else {
            script_layer.map(|s| s.origin).unwrap_or_else(|| {
                node.map(|n| n.origin_prop.resolve_vec3(default_origin, properties))
                    .unwrap_or(default_origin)
            })
        };
        let mut scale = if let Some(n) = node
            && has_anim_str(&n.scale_prop)
        {
            n.scale_prop
                .resolve_vec3_animated(default_scale, properties, elapsed_secs)
        } else {
            script_layer.map(|s| s.scale).unwrap_or_else(|| {
                node.map(|n| n.scale_prop.resolve_vec3(default_scale, properties))
                    .unwrap_or(default_scale)
            })
        };
        let mut angles_z = if let Some(n) = node
            && has_anim_str(&n.angles_prop)
        {
            n.angles_prop.resolve_vec3_animated(
                [0.0, 0.0, default_angles_z],
                properties,
                elapsed_secs,
            )[2]
        } else {
            script_layer
                .map(|s| s.angles[2].to_radians())
                .unwrap_or_else(|| {
                    node.map(|n| {
                        n.angles_prop
                            .resolve_vec3([0.0, 0.0, default_angles_z], properties)[2]
                    })
                    .unwrap_or(default_angles_z)
                })
        };
        let color = script_layer.map(|s| s.color).unwrap_or(default_color);

        // Walk parent chain (up to 16 levels, cycle-safe).
        let mut child_idx = obj_idx;
        let mut cur_parent = node.and_then(|n| n.parent_idx);
        let mut depth = 0;
        while let Some(pidx) = cur_parent {
            if depth >= 16 || pidx == obj_idx {
                break;
            }
            depth += 1;
            let Some(pnode) = hierarchy.get(pidx) else {
                break;
            };
            if let Some(att_name) = hierarchy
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
            let p_script = script_engine.and_then(|e| e.last_output().layers.get(pidx));
            let p_vis = p_script
                .map(|s| s.visible)
                .unwrap_or_else(|| pnode.visible_prop.resolve(true, properties));
            let p_origin = if has_anim_str(&pnode.origin_prop) {
                pnode
                    .origin_prop
                    .resolve_vec3_animated(pnode.origin, properties, elapsed_secs)
            } else {
                p_script
                    .map(|s| s.origin)
                    .unwrap_or_else(|| pnode.origin_prop.resolve_vec3(pnode.origin, properties))
            };
            let p_scale = if has_anim_str(&pnode.scale_prop) {
                pnode
                    .scale_prop
                    .resolve_vec3_animated(pnode.scale, properties, elapsed_secs)
            } else {
                p_script
                    .map(|s| s.scale)
                    .unwrap_or_else(|| pnode.scale_prop.resolve_vec3(pnode.scale, properties))
            };
            let p_ang_z = if has_anim_str(&pnode.angles_prop) {
                pnode
                    .angles_prop
                    .resolve_vec3_animated(pnode.angles, properties, elapsed_secs)[2]
            } else {
                p_script
                    .map(|s| s.angles[2].to_radians())
                    .unwrap_or_else(|| pnode.angles_prop.resolve_vec3(pnode.angles, properties)[2])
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
}

fn resolve_text_layer_style(
    tpl: &PreparedTextTemplate,
    props: &BTreeMap<String, ScenePropertyValue>,
) -> TextLayerStyle {
    let pointsize = tpl.pointsize.resolve(32.0, props);
    let bg_color = tpl.background_color.resolve_color([0.0, 0.0, 0.0], props);
    let drop_shadow = tpl
        .drop_shadow
        .as_ref()
        .filter(|ds| ds.enabled)
        .map(|ds| TextDropShadow {
            alpha: ds.alpha.resolve(0.75, props),
            color: ds.color.resolve_color([0.0, 0.0, 0.0], props),
            distance: ds.distance.resolve(2.0, props),
            direction_deg: ds.direction.resolve(45.0, props),
        });
    let padding = tpl.padding.resolve(0.0, props);
    let limit_width = tpl.limit_width.resolve(false, props);
    let max_width_val = tpl.max_width.resolve(0.0, props);
    let limit_rows = tpl.limit_rows.resolve(false, props);
    let max_rows_val = tpl.max_rows.resolve(0.0, props).max(0.0).round() as u32;
    let opaque_background = tpl.opaque_background.resolve(false, props);
    TextLayerStyle {
        font: tpl.font.clone(),
        pointsize,
        horizontal_align: tpl.horizontal_align,
        vertical_align: tpl.vertical_align,
        padding,
        max_width: (limit_width && max_width_val > 1.0).then_some(max_width_val),
        max_rows: (limit_rows && max_rows_val > 0).then_some(max_rows_val),
        opaque_background,
        background_color: bg_color,
        drop_shadow,
    }
}

fn collect_script_user_updates(
    scene: &SceneDocument,
    hierarchy: &[ObjectHierarchyNode],
    prev_props: &BTreeMap<String, ScenePropertyValue>,
    next_props: &BTreeMap<String, ScenePropertyValue>,
) -> Vec<SceneScriptUserUpdate> {
    let mut updates = Vec::new();
    for (idx, obj) in scene.objects.iter().enumerate() {
        let node = &hierarchy[idx];
        if obj.visible.user_property.is_some() {
            let prev = obj.visible.resolve(true, prev_props);
            let next = obj.visible.resolve(true, next_props);
            if prev != next {
                updates.push(SceneScriptUserUpdate::LayerVisible {
                    layer_index: idx,
                    visible: next,
                });
            }
        }
        if obj.alpha.user_property.is_some() {
            let prev = obj.alpha.resolve(1.0, prev_props);
            let next = obj.alpha.resolve(1.0, next_props);
            if (prev - next).abs() > 1e-6 {
                updates.push(SceneScriptUserUpdate::LayerAlpha {
                    layer_index: idx,
                    alpha: next,
                });
            }
        }
        if obj.color.user_property.is_some() {
            let prev = obj.color.resolve_color([1.0, 1.0, 1.0], prev_props);
            let next = obj.color.resolve_color([1.0, 1.0, 1.0], next_props);
            if prev != next {
                updates.push(SceneScriptUserUpdate::LayerColor {
                    layer_index: idx,
                    color: next,
                });
            }
        }
        if obj.origin.user_property.is_some() {
            let prev = obj.origin.resolve_vec3(node.origin, prev_props);
            let next = obj.origin.resolve_vec3(node.origin, next_props);
            if prev != next {
                updates.push(SceneScriptUserUpdate::LayerOrigin {
                    layer_index: idx,
                    origin: next,
                });
            }
        }
        if obj.scale.user_property.is_some() {
            let prev = obj.scale.resolve_vec3(node.scale, prev_props);
            let next = obj.scale.resolve_vec3(node.scale, next_props);
            if prev != next {
                updates.push(SceneScriptUserUpdate::LayerScale {
                    layer_index: idx,
                    scale: next,
                });
            }
        }
        if obj.angles.user_property.is_some() {
            let prev = obj.angles.resolve_vec3(node.angles, prev_props);
            let next = obj.angles.resolve_vec3(node.angles, next_props);
            if prev != next {
                updates.push(SceneScriptUserUpdate::LayerAngles {
                    layer_index: idx,
                    angles_deg: [
                        next[0].to_degrees(),
                        next[1].to_degrees(),
                        next[2].to_degrees(),
                    ],
                });
            }
        }
        for (ei, eff) in obj.effects.iter().enumerate() {
            if eff.visible.user_property.is_some() {
                let prev = eff.visible.resolve(true, prev_props);
                let next = eff.visible.resolve(true, next_props);
                if prev != next {
                    updates.push(SceneScriptUserUpdate::EffectVisible {
                        layer_index: idx,
                        effect_index: ei,
                        visible: next,
                    });
                }
            }
        }
    }
    if scene.general.camerashake.user_property.is_some() {
        let prev = scene.general.camerashake.resolve(false, prev_props);
        let next = scene.general.camerashake.resolve(false, next_props);
        if prev != next {
            updates.push(SceneScriptUserUpdate::CameraShake { enabled: next });
        }
    }
    updates
}

/// Walks the parent chain to the root ancestor and returns `(root_origin_xy, root_parallax_depth)`.
/// Child layers inherit their root ancestor's parallax displacement so parent-child groups
/// (e.g. a rotating pendulum container with attached text and sprite layers) move rigidly together.
fn resolve_root_parallax(
    hierarchy: &[ObjectHierarchyNode],
    script_engine: Option<&SceneScriptEngine>,
    properties: &BTreeMap<String, ScenePropertyValue>,
    elapsed_secs: f32,
    obj_idx: usize,
    fallback_origin: [f32; 2],
    fallback_depth: [f32; 2],
) -> ([f32; 2], [f32; 2]) {
    let Some(mut cur) = hierarchy.get(obj_idx) else {
        return (fallback_origin, fallback_depth);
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
    let root_origin = if cur.origin_prop.script.is_none()
        && cur
            .origin_prop
            .animation
            .as_ref()
            .is_some_and(SceneTimelineAnimation::is_active)
    {
        cur.origin_prop
            .resolve_vec3_animated(cur.origin, properties, elapsed_secs)
    } else {
        script_engine
            .and_then(|e| e.last_output().layers.get(cur_idx))
            .map(|s| s.origin)
            .unwrap_or_else(|| cur.origin_prop.resolve_vec3(cur.origin, properties))
    };
    ([root_origin[0], root_origin[1]], cur.parallax_depth)
}

/// Wallpaper Engine 2D camera parallax offset for a root object at `root_origin`:
/// camera position shifts from the orthographic center toward the smoothed cursor by
/// `parallax_mouse`, and the layer displaces by `(root_origin - cam_pos) * amount * depth`.
fn compute_camera_parallax_offset(
    root_origin: [f32; 2],
    ortho_size: [f32; 2],
    pointer_smoothed: [f32; 2],
    parallax_amount: f32,
    parallax_mouse: f32,
    parallax_depth: [f32; 2],
) -> [f32; 2] {
    let amount = parallax_amount.max(0.0);
    if amount <= 1e-6 {
        return [0.0, 0.0];
    }
    let cx = ortho_size[0] * 0.5;
    let cy = ortho_size[1] * 0.5;
    let cursor_x = pointer_smoothed[0] * ortho_size[0];
    let cursor_y = (1.0 - pointer_smoothed[1]) * ortho_size[1];
    let cam_x = cx + (cursor_x - cx) * parallax_mouse;
    let cam_y = cy + (cursor_y - cy) * parallax_mouse;
    [
        (root_origin[0] - cam_x) * amount * parallax_depth[0],
        (root_origin[1] - cam_y) * amount * parallax_depth[1],
    ]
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
        self.assets.any_shader_uses_audio
            || self.any_particle_uses_audio
            || self.script_engine.as_ref().is_some_and(|e| e.uses_audio())
    }

    fn needs_pointer(&self) -> bool {
        self.assets
            .scene
            .general
            .cameraparallax
            .resolve(false, &self.properties)
            || self.assets.any_shader_uses_pointer
            || self.any_particle_uses_pointer
            || self
                .script_engine
                .as_ref()
                .is_some_and(|e| e.uses_pointer())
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
            let mut next_props = self.assets.project_default_properties.clone();
            next_props.extend(properties.iter().map(|(k, v)| (k.clone(), v.clone())));
            let props_changed = self.properties != next_props;
            let audio_changed = self.muted != *muted || (self.volume - *volume).abs() > 1e-4;
            let fit_changed = self.fit != *fit;
            self.fit = *fit;
            self.align_x = align_x.clamp(0.0, 1.0);
            self.align_y = align_y.clamp(0.0, 1.0);
            self.muted = *muted;
            self.volume = volume.clamp(0.0, 1.0);
            let prev_props = std::mem::replace(&mut self.properties, next_props);
            if fit_changed && self.quality.match_monitor_resolution {
                self.fbos_dirty = true;
            }
            if props_changed {
                if self.assets.scene.general.bloom.resolve(false, &prev_props)
                    != self
                        .assets
                        .scene
                        .general
                        .bloom
                        .resolve(false, &self.properties)
                {
                    self.fbos_dirty = true;
                }
                if let Some(eng) = &mut self.script_engine {
                    let updates = collect_script_user_updates(
                        &self.assets.scene,
                        &self.assets.hierarchy,
                        &prev_props,
                        &self.properties,
                    );
                    eng.sync_user_bound_state(&updates);
                    eng.update_user_properties(&self.properties);
                    if let Some(scheme) = resolve_scheme_color(&self.properties) {
                        eng.set_color_scheme(scheme);
                    }
                }
                self.refresh_text_layers();
                self.sync_embedded_video_visibility();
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

    fn update_media_state(&mut self, media: &MediaPlaybackSnapshot) {
        if let Some(eng) = &mut self.script_engine {
            eng.update_media(media);
        }
        if media.art_url != self.last_media_thumbnail_url {
            self.last_media_thumbnail_url = media.art_url.clone();
            self.pending_media_thumbnail_url = Some(media.art_url.clone());
        }
    }

    fn apply_quality(&mut self, quality: &QualityConfig) {
        let next = quality.clone().sanitized();
        if self.quality == next {
            return;
        }
        let prev = self.quality.clone();
        self.quality = next;
        let tex_changed = prev.max_texture_dim != self.quality.max_texture_dim
            || prev.mipmaps != self.quality.mipmaps;
        let format_changed = prev.hdr_fp16 != self.quality.hdr_fp16
            || (prev.bloom_tier == 0) != (self.quality.bloom_tier == 0);
        if tex_changed || format_changed {
            self.release_gpu_resources();
        } else if prev.match_monitor_resolution != self.quality.match_monitor_resolution
            || (prev.fbo_scale - self.quality.fbo_scale).abs() > 1e-4
            || (prev.effect_scale - self.quality.effect_scale).abs() > 1e-4
            || prev.bloom_tier != self.quality.bloom_tier
        {
            self.fbos_dirty = true;
        }
    }

    fn set_paused(&mut self, paused: bool) {
        self.paused = paused;
        self.audio_lease
            .set_active(self.needs_audio_spectrum() && !paused);
        if let Some(lease) = &mut self.sound_lease {
            lease.set_paused(paused);
        }
        self.sync_embedded_video_visibility();
    }

    fn on_pointer_click(&mut self, normalized: [f32; 2]) {
        let Some(eng) = &mut self.script_engine else {
            return;
        };
        let surf_w = self.last_surface_size[0].max(1) as f32;
        let surf_h = self.last_surface_size[1].max(1) as f32;
        let ortho_w = self.assets.ortho_width.max(1) as f32;
        let ortho_h = self.assets.ortho_height.max(1) as f32;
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
        self.audio_lease.set_active(want_audio);
        if want_audio {
            self.latest_audio = self.audio_lease.snapshot();
        } else {
            self.latest_audio = AudioSpectrumFrame::default();
        }

        self.pointer_target = [
            target_pointer[0].clamp(0.0, 1.0),
            target_pointer[1].clamp(0.0, 1.0),
        ];
        let delay = self
            .assets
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

            let ortho_w = self.assets.ortho_width as f32;
            let ortho_h = self.assets.ortho_height as f32;
            let cursor_world = [
                self.pointer_target[0] * ortho_w,
                (1.0 - self.pointer_target[1]) * ortho_h,
            ];

            if let Some(eng) = &mut self.script_engine {
                let _ = eng.step(
                    self.elapsed_secs,
                    dt_secs,
                    cursor_world,
                    self.pointer_target,
                    &self.latest_audio,
                );
            }
            self.refresh_text_layers();

            // Step particle systems with zero per-frame HashMap/Vec clones.
            let particle_density = self.quality.particle_density.clamp(0.1, 1.0);
            let script_out = self.script_engine.as_ref().map(|e| e.last_output());
            let script_part_ov = script_out.map(|o| &o.particle_overrides);
            let script_layers = script_out.map(|o| o.layers.as_slice());

            for part in &mut self.particles {
                let base_origin = script_layers
                    .and_then(|ls| ls.get(part.obj_idx))
                    .map(|l| l.origin)
                    .unwrap_or_else(|| {
                        self.assets
                            .hierarchy
                            .get(part.obj_idx)
                            .map(|n| n.origin_prop.resolve_vec3(part.origin, &self.properties))
                            .unwrap_or(part.origin)
                    });
                let eff_origin = [
                    base_origin[0] + part.child_offset[0],
                    base_origin[1] + part.child_offset[1],
                    base_origin[2] + part.child_offset[2],
                ];
                let eff_scale = script_layers
                    .and_then(|ls| ls.get(part.obj_idx))
                    .map(|l| l.scale)
                    .unwrap_or_else(|| {
                        self.assets
                            .hierarchy
                            .get(part.obj_idx)
                            .map(|n| n.scale_prop.resolve_vec3(part.scale, &self.properties))
                            .unwrap_or(part.scale)
                    });
                let mut ov = resolve_particle_overrides(
                    part.instance_override.as_ref(),
                    &self.properties,
                    script_part_ov,
                    part.obj_idx,
                );
                ov.count *= particle_density;
                part.system.step_scaled(
                    dt_secs,
                    eff_origin,
                    eff_scale,
                    cursor_world,
                    &self.latest_audio,
                    ov,
                );
            }
        }

        self.sync_embedded_video_visibility();
        if let Some(state) = &mut self.gpu
            && state.has_embedded_video_textures
        {
            for entry in state.textures.values_mut() {
                if entry.video_visible_last
                    && let Some(vid) = &mut entry.video_driver
                {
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
        let surf_size = [physical_size[0].max(1), physical_size[1].max(1)];
        self.ensure_gpu(gpu, format, surf_size);
        self.last_surface_size = surf_size;
        self.flush_dirty_text_layers(gpu);
        self.flush_pending_media_thumbnail(gpu);

        let dt = Duration::from_secs_f32(self.last_dt_secs);
        self.sync_embedded_video_visibility();
        // Step 1: Advance only visible embedded MP4-in-TEX video textures.
        if let Some(state) = &mut self.gpu
            && state.has_embedded_video_textures
        {
            for entry in state.textures.values_mut() {
                if !entry.video_visible_last {
                    continue;
                }
                if let Some(vid) = &mut entry.video_driver {
                    let ready = vid.poll_frame_ready(dt);
                    if (ready || entry.video_needs_blit)
                        && vid
                            .render(
                                gpu,
                                &entry.view,
                                wgpu::TextureFormat::Rgba8Unorm,
                                [entry.tex_width, entry.tex_height],
                            )
                            .is_ok()
                        && ready
                    {
                        entry.video_needs_blit = false;
                    }
                }
            }
        }

        let fallback_clear = resolve_scheme_color(&self.properties).unwrap_or([0.0, 0.0, 0.0]);
        let clear_rgb = if self.assets.scene.general.clearcolor.value.is_some()
            || self.assets.scene.general.clearcolor.user_property.is_some()
        {
            self.assets
                .scene
                .general
                .clearcolor
                .resolve_color(fallback_clear, &self.properties)
        } else {
            fallback_clear
        };
        let parallax_on = self
            .assets
            .scene
            .general
            .cameraparallax
            .resolve(false, &self.properties);
        let parallax_amount = self
            .assets
            .scene
            .general
            .cameraparallaxamount
            .resolve(0.5, &self.properties);
        let parallax_mouse = self
            .assets
            .scene
            .general
            .cameraparallaxmouseinfluence
            .resolve(1.0, &self.properties);
        let shake_on = self
            .script_engine
            .as_ref()
            .and_then(|e| e.last_output().camerashake)
            .unwrap_or_else(|| {
                self.assets
                    .scene
                    .general
                    .camerashake
                    .resolve(false, &self.properties)
            });
        let shake_amp = self
            .assets
            .scene
            .general
            .camerashakeamplitude
            .resolve(0.5, &self.properties);
        let shake_speed = self
            .assets
            .scene
            .general
            .camerashakespeed
            .resolve(1.0, &self.properties);

        let ortho_w = self.assets.ortho_width as f32;
        let ortho_h = self.assets.ortho_height as f32;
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

        // Pre-upload dynamic puppet vertex buffers & batched particle vertices with zero heap churn.
        self.particle_ranges_scratch.clear();
        self.particle_ranges_scratch
            .resize(self.particles.len(), (0, 0));
        self.attachment_transforms_scratch.clear();
        self.all_particle_verts_scratch.clear();

        for (pi, part) in self.particles.iter().enumerate() {
            if part.system.alive_count() == 0 {
                continue;
            }
            let eff_scale = self
                .script_engine
                .as_ref()
                .and_then(|e| e.last_output().layers.get(part.obj_idx))
                .map(|l| l.scale)
                .unwrap_or_else(|| {
                    self.assets
                        .hierarchy
                        .get(part.obj_idx)
                        .map(|n| n.scale_prop.resolve_vec3(part.scale, &self.properties))
                        .unwrap_or(part.scale)
                });
            let atlas_size = self
                .gpu
                .as_ref()
                .and_then(|s| s.textures.get(&part.tex_path))
                .map(|e| [e.tex_width.max(1), e.tex_height.max(1)])
                .unwrap_or(part.atlas_size);
            let start = self.all_particle_verts_scratch.len() as u32;
            part.system.build_vertices_scaled(
                &part.sprite_frames,
                atlas_size,
                eff_scale,
                [ortho_w, ortho_h],
                &mut self.particle_verts_scratch,
            );
            self.all_particle_verts_scratch
                .extend_from_slice(&self.particle_verts_scratch);
            let end = self.all_particle_verts_scratch.len() as u32;
            self.particle_ranges_scratch[pi] = (start, end);
        }

        if let Some(state) = &mut self.gpu {
            if !self.all_particle_verts_scratch.is_empty() {
                if self.all_particle_verts_scratch.len() > state.particle_vb_cap {
                    let new_cap = self.all_particle_verts_scratch.len().next_power_of_two();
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
                    bytemuck::cast_slice(&self.all_particle_verts_scratch),
                );
            }

            // Zero-allocation puppet skinning using precomputed bind TRS & reusable scratch buffers.
            for (li, layer) in self.layers.iter().enumerate() {
                let Some(puppet) = &layer.puppet else {
                    continue;
                };
                let Some(pbuf) = state.puppet_buffers.get(&li) else {
                    continue;
                };
                self.playbacks_scratch.clear();
                for al in &puppet.anim_layers {
                    if al.visible.resolve(true, &self.properties) {
                        self.playbacks_scratch.push(MdlAnimPlayback {
                            anim_id: al.animation,
                            rate: al.rate.resolve(1.0, &self.properties),
                            blend: al.blend.resolve(1.0, &self.properties),
                            additive: al.additive,
                        });
                    }
                }
                puppet.mesh.evaluate_into_scratch(
                    &self.playbacks_scratch,
                    self.elapsed_secs,
                    &mut self.mdl_scratch,
                    &mut self.skinned_pos_scratch,
                    &mut self.skinned_att_scratch,
                );
                for &(att_idx, pos, angle_z) in &self.skinned_att_scratch {
                    if let Some(att) = puppet.mesh.attachments.get(att_idx) {
                        self.attachment_transforms_scratch
                            .insert((layer.obj_idx, att.name.clone()), (pos, angle_z));
                    }
                }
                let inv_w = 1.0 / layer.size[0].max(1.0);
                let inv_h = 1.0 / layer.size[1].max(1.0);
                self.skinned_verts_scratch.clear();
                self.skinned_verts_scratch
                    .reserve(puppet.mesh.vertices.len());
                for (mv, pos) in puppet
                    .mesh
                    .vertices
                    .iter()
                    .zip(self.skinned_pos_scratch.iter())
                {
                    self.skinned_verts_scratch.push(SceneVertex {
                        position: [pos[0] * inv_w, pos[1] * inv_h, 0.0],
                        tex_coord: mv.uv,
                    });
                }
                gpu.queue.write_buffer(
                    &pbuf.vb,
                    0,
                    bytemuck::cast_slice(&self.skinned_verts_scratch),
                );
            }
        }

        let mut encoder = gpu
            .device
            .create_command_encoder(&wgpu::CommandEncoderDescriptor {
                label: Some("vitrail-scene-encoder"),
            });

        let state = self.gpu.as_ref().expect("scene GPU state initialized");
        let assets = &self.assets;
        let properties = &self.properties;
        let script_engine = self.script_engine.as_ref();
        let elapsed_secs = self.elapsed_secs;
        let last_dt_secs = self.last_dt_secs;
        let latest_audio = &self.latest_audio;
        let attachment_transforms = &self.attachment_transforms_scratch;
        let particle_ranges = &self.particle_ranges_scratch;
        let active_effects = &mut self.active_effects_scratch;
        let uniform_pack_buf = &mut self.uniform_pack_scratch;
        let quad_ubo_staging = &mut self.quad_ubo_staging;
        let particle_ubo_staging = &mut self.particle_ubo_staging;
        let pending_draws = &mut self.pending_draws_scratch;
        quad_ubo_staging.clear();
        particle_ubo_staging.clear();
        pending_draws.clear();

        let push_quad_ubo = |staging: &mut Vec<u8>, u: &QuadUniforms| -> u32 {
            let off = staging.len();
            let stride = QUAD_UBO_STRIDE as usize;
            staging.resize(off + stride, 0);
            let bytes = bytemuck::bytes_of(u);
            staging[off..off + bytes.len()].copy_from_slice(bytes);
            off as u32
        };
        let push_particle_ubo = |staging: &mut Vec<u8>, u: &ParticleUniforms| -> u32 {
            let off = staging.len();
            let stride = QUAD_UBO_STRIDE as usize;
            staging.resize(off + stride, 0);
            let bytes = bytemuck::bytes_of(u);
            staging[off..off + bytes.len()].copy_from_slice(bytes);
            off as u32
        };

        // Step 2: Clear isolated composelayer render targets (scene_fbo is cleared lazily by the
        // first merged draw pass, or explicitly at the end if zero layers drew into scene_fbo).
        for rt_name in &assets.isolated_compose_rts {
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

        // Step 3: Draw visible image, solid, puppet, and particle layers back-to-front, merging
        // consecutive draws targeting the same render target into a single wgpu::RenderPass.
        let surf_w = surf_size[0] as f32;
        let surf_h = surf_size[1] as f32;
        let surf_aspect = surf_w / surf_h;
        let scene_aspect = ortho_w / ortho_h.max(1.0);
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

        let clear_color = wgpu::Color {
            r: clear_rgb[0] as f64,
            g: clear_rgb[1] as f64,
            b: clear_rgb[2] as f64,
            a: 1.0,
        };
        let mut scene_fbo_cleared = false;
        let mut quad_draw_slot = 0usize;
        let mut particle_draw_slot = 0usize;
        let mut open_target = BatchTarget::None;

        let fbo_w_f = state.scene_fbo.width.max(1) as f32;
        let fbo_h_f = state.scene_fbo.height.max(1) as f32;

        for &item in &assets.draw_order {
            match item {
                DrawItem::ParticleLayer(pi) => {
                    let (v_start, v_end) = particle_ranges[pi];
                    if v_end <= v_start || particle_draw_slot >= MAX_PARTICLE_DRAWS {
                        continue;
                    }
                    let part = &self.particles[pi];
                    let default_vis = part.visible_prop.resolve(true, properties);
                    let default_alpha = part.alpha_prop.resolve(1.0, properties);
                    let default_color = part.color_prop.resolve_color([1.0, 1.0, 1.0], properties);
                    let (visible, alpha, _origin, _scale, _ang, color) =
                        Self::resolve_object_world_state_ctx(
                            &assets.hierarchy,
                            script_engine,
                            properties,
                            elapsed_secs,
                            part.obj_idx,
                            part.origin,
                            part.scale,
                            0.0,
                            default_vis,
                            default_alpha,
                            default_color,
                            attachment_transforms,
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

                    let (part_root_origin, part_pdepth) = resolve_root_parallax(
                        &assets.hierarchy,
                        script_engine,
                        properties,
                        elapsed_secs,
                        part.obj_idx,
                        [part.origin[0], part.origin[1]],
                        part.parallax_depth,
                    );
                    let [px_off, py_off] = if parallax_on {
                        compute_camera_parallax_offset(
                            part_root_origin,
                            [ortho_w, ortho_h],
                            self.pointer_smoothed,
                            parallax_amount,
                            parallax_mouse,
                            part_pdepth,
                        )
                    } else {
                        [0.0, 0.0]
                    };

                    let desired_target = match part.target_compose_rt.as_deref() {
                        Some(rt) if state.named_effect_fbos.contains_key(rt) => {
                            BatchTarget::Named(rt)
                        }
                        _ => BatchTarget::SceneFbo,
                    };

                    // Real screen-space refraction for `REFRACT: 1` particles carrying a normal map
                    // (`g_Texture1`, e.g. window raindrops with a blank white `g_Texture0` + DXT5nm normal map).
                    if desired_target == BatchTarget::SceneFbo
                        && let Some(norm_path) = part.refract_tex_path.as_deref()
                        && let Some(norm_entry) = state.textures.get(norm_path)
                        && let Some(refract_bg) = state.refract_particle_bgs.get(&pi)
                        && let Some(snap) = &state.refract_snapshot_fbo
                    {
                        flush_pending_draws(
                            &mut encoder,
                            pending_draws,
                            open_target,
                            &mut scene_fbo_cleared,
                            clear_color,
                            state,
                            &self.layers,
                            &self.particles,
                        );
                        open_target = BatchTarget::None;

                        if !scene_fbo_cleared {
                            scene_fbo_cleared = true;
                            let _clear_rp =
                                encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                                    label: Some("vitrail-scene-refract-clear"),
                                    color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                                        view: &state.scene_fbo.view,
                                        depth_slice: None,
                                        resolve_target: None,
                                        ops: wgpu::Operations {
                                            load: wgpu::LoadOp::Clear(clear_color),
                                            store: wgpu::StoreOp::Store,
                                        },
                                    })],
                                    depth_stencil_attachment: None,
                                    occlusion_query_set: None,
                                    timestamp_writes: None,
                                    multiview_mask: None,
                                });
                        }

                        encoder.copy_texture_to_texture(
                            wgpu::TexelCopyTextureInfo {
                                texture: &state.scene_fbo.texture,
                                mip_level: 0,
                                origin: wgpu::Origin3d::ZERO,
                                aspect: wgpu::TextureAspect::All,
                            },
                            wgpu::TexelCopyTextureInfo {
                                texture: &snap.texture,
                                mip_level: 0,
                                origin: wgpu::Origin3d::ZERO,
                                aspect: wgpu::TextureAspect::All,
                            },
                            wgpu::Extent3d {
                                width: snap.width,
                                height: snap.height,
                                depth_or_array_layers: 1,
                            },
                        );

                        let albedo_u_ratio =
                            tex_entry.img_width as f32 / tex_entry.tex_width.max(1) as f32;
                        let albedo_v_ratio =
                            tex_entry.img_height as f32 / tex_entry.tex_height.max(1) as f32;
                        let norm_u_ratio =
                            norm_entry.img_width as f32 / norm_entry.tex_width.max(1) as f32;
                        let norm_v_ratio =
                            norm_entry.img_height as f32 / norm_entry.tex_height.max(1) as f32;
                        let normal_uv_scale = [
                            if albedo_u_ratio > 1e-4 {
                                norm_u_ratio / albedo_u_ratio
                            } else {
                                1.0
                            },
                            if albedo_v_ratio > 1e-4 {
                                norm_v_ratio / albedo_v_ratio
                            } else {
                                1.0
                            },
                        ];

                        particle_draw_slot += 1;
                        let pu = ParticleUniforms {
                            mvp: ortho_particle_mvp(
                                ortho_w,
                                ortho_h,
                                px_off + shake_x,
                                py_off + shake_y,
                            ),
                            color_tint: [color[0], color[1], color[2], alpha],
                            normal_uv_scale,
                            viewport_size: [fbo_w_f, fbo_h_f],
                            tex_format: tex_entry.tex0_format,
                            refract_amount: part.refract_amount,
                            overbright: part.overbright,
                            _pad: 0,
                        };
                        let part_offset = push_particle_ubo(particle_ubo_staging, &pu);

                        let refract_pipe = state
                            .refract_particle_pipelines
                            .get(&part.blend)
                            .or_else(|| {
                                state
                                    .refract_particle_pipelines
                                    .get(&BlendKind::Translucent)
                            })
                            .expect("refract particle pipeline initialized");
                        let mut rp = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                            label: Some("vitrail-scene-particle-refract-pass"),
                            color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                                view: &state.scene_fbo.view,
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
                        rp.set_pipeline(refract_pipe);
                        rp.set_bind_group(0, &state.particle_u_bg, &[part_offset]);
                        rp.set_bind_group(1, &tex_entry.particle_t_bg, &[]);
                        rp.set_bind_group(2, refract_bg, &[]);
                        rp.set_vertex_buffer(0, state.particle_vb.slice(..));
                        rp.draw(v_start..v_end, 0..1);
                        continue;
                    }

                    // Fallback for `REFRACT: 1` particles without a normal map (e.g. builtin
                    // soft glow droplets): render subtle translucent glass highlights.
                    let color_tint = if part.is_refract {
                        [
                            color[0] * 0.72,
                            color[1] * 0.78,
                            color[2] * 0.85,
                            alpha * 0.14,
                        ]
                    } else {
                        [color[0], color[1], color[2], alpha]
                    };
                    particle_draw_slot += 1;
                    let pu = ParticleUniforms {
                        mvp: ortho_particle_mvp(
                            ortho_w,
                            ortho_h,
                            px_off + shake_x,
                            py_off + shake_y,
                        ),
                        color_tint,
                        normal_uv_scale: [1.0, 1.0],
                        viewport_size: [fbo_w_f, fbo_h_f],
                        tex_format: tex_entry.tex0_format,
                        refract_amount: 0.0,
                        overbright: part.overbright,
                        _pad: 0,
                    };
                    let part_offset = push_particle_ubo(particle_ubo_staging, &pu);

                    if open_target != desired_target {
                        flush_pending_draws(
                            &mut encoder,
                            pending_draws,
                            open_target,
                            &mut scene_fbo_cleared,
                            clear_color,
                            state,
                            &self.layers,
                            &self.particles,
                        );
                        open_target = desired_target;
                    }
                    pending_draws.push(PendingDraw::Particle {
                        particle_idx: pi,
                        blend: part.blend,
                        ubo_offset: part_offset,
                        v_start,
                        v_end,
                    });
                }

                DrawItem::ImageLayer(li) => {
                    let layer = &self.layers[li];
                    let default_vis = layer.visible_prop.resolve(true, properties);
                    let default_alpha =
                        layer
                            .alpha_prop
                            .resolve_animated(1.0, properties, elapsed_secs);
                    let default_color = layer.color_prop.resolve_color([1.0, 1.0, 1.0], properties);
                    let (visible, alpha, origin, scale, angles_z_rad, color) =
                        Self::resolve_object_world_state_ctx(
                            &assets.hierarchy,
                            script_engine,
                            properties,
                            elapsed_secs,
                            layer.obj_idx,
                            layer.origin,
                            layer.scale,
                            layer.angles_z_rad,
                            default_vis,
                            default_alpha,
                            default_color,
                            attachment_transforms,
                        );
                    if !visible || alpha <= 0.001 {
                        continue;
                    }
                    let Some(base_tex) = state.textures.get(&layer.base_tex_path) else {
                        continue;
                    };

                    let [px_off, py_off] = if parallax_on && !layer.is_fullscreen_post {
                        let (root_origin, layer_pdepth) = resolve_root_parallax(
                            &assets.hierarchy,
                            script_engine,
                            properties,
                            elapsed_secs,
                            layer.obj_idx,
                            [origin[0], origin[1]],
                            layer.parallax_depth,
                        );
                        compute_camera_parallax_offset(
                            root_origin,
                            [ortho_w, ortho_h],
                            self.pointer_smoothed,
                            parallax_amount,
                            parallax_mouse,
                            layer_pdepth,
                        )
                    } else {
                        [0.0, 0.0]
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
                    let (pivot_dx, pivot_dy) = if !layer.is_fullscreen_post
                        && (layer.pivot_norm[0] != 0.0 || layer.pivot_norm[1] != 0.0)
                    {
                        let ldx = layer.pivot_norm[0] * layer_w;
                        let ldy = layer.pivot_norm[1] * layer_h;
                        let (s, c) = angles_z_rad.sin_cos();
                        (ldx * c - ldy * s, ldx * s + ldy * c)
                    } else {
                        (0.0, 0.0)
                    };
                    let (layer_cx, layer_cy) = if layer.is_fullscreen_post {
                        (ortho_w * 0.5, ortho_h * 0.5)
                    } else {
                        (
                            origin[0] + pivot_dx + px_off + shake_x,
                            origin[1] + pivot_dy + py_off + shake_y,
                        )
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

                    let script_eff_vis = script_engine
                        .and_then(|e| e.last_output().layers.get(layer.obj_idx))
                        .map(|s| s.effect_visible.as_slice());

                    active_effects.clear();
                    for (pi, pass) in layer.effects.iter().enumerate() {
                        let vis = script_eff_vis
                            .and_then(|v| v.get(pass.effect_idx).copied())
                            .unwrap_or_else(|| pass.visible_prop.resolve(true, properties));
                        if vis
                            && state
                                .effect_pipelines
                                .get(&(li, pi))
                                .and_then(Option::as_ref)
                                .is_some()
                        {
                            active_effects.push(pi);
                        }
                    }

                    if (layer.is_fullscreen_post || layer.is_compose_copy_bg)
                        && active_effects.is_empty()
                    {
                        if !layer.capture_composite_rts.is_empty()
                            && quad_draw_slot < MAX_QUAD_DRAWS
                        {
                            flush_pending_draws(
                                &mut encoder,
                                pending_draws,
                                open_target,
                                &mut scene_fbo_cleared,
                                clear_color,
                                state,
                                &self.layers,
                                &self.particles,
                            );
                            if !scene_fbo_cleared {
                                let _clr = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                                    label: Some("vitrail-scene-clear"),
                                    color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                                        view: &state.scene_fbo.view,
                                        depth_slice: None,
                                        resolve_target: None,
                                        ops: wgpu::Operations {
                                            load: wgpu::LoadOp::Clear(clear_color),
                                            store: wgpu::StoreOp::Store,
                                        },
                                    })],
                                    depth_stencil_attachment: None,
                                    occlusion_query_set: None,
                                    timestamp_writes: None,
                                    multiview_mask: None,
                                });
                                scene_fbo_cleared = true;
                            }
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
                            let cap_offset = push_quad_ubo(quad_ubo_staging, &cap_u);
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
                                    rp.set_bind_group(
                                        0,
                                        &state.scene_fbo.quad_bg_clamp,
                                        &[cap_offset],
                                    );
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

                    let (final_quad_bg, final_draw_source, final_uv_rect, final_tex_format): (
                        &wgpu::BindGroup,
                        QuadDrawSource,
                        [f32; 4],
                        u32,
                    ) = if !active_effects.is_empty()
                        && quad_draw_slot + 1 < MAX_QUAD_DRAWS
                        && let Some(ping_full) = &state.ping_full
                    {
                        flush_pending_draws(
                            &mut encoder,
                            pending_draws,
                            open_target,
                            &mut scene_fbo_cleared,
                            clear_color,
                            state,
                            &self.layers,
                            &self.particles,
                        );
                        if !scene_fbo_cleared
                            && (layer.is_fullscreen_post || layer.is_compose_copy_bg)
                        {
                            let _clr = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                                label: Some("vitrail-scene-clear"),
                                color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                                    view: &state.scene_fbo.view,
                                    depth_slice: None,
                                    resolve_target: None,
                                    ops: wgpu::Operations {
                                        load: wgpu::LoadOp::Clear(clear_color),
                                        store: wgpu::StoreOp::Store,
                                    },
                                })],
                                depth_stencil_attachment: None,
                                occlusion_query_set: None,
                                timestamp_writes: None,
                                multiview_mask: None,
                            });
                            scene_fbo_cleared = true;
                        }

                        // Select the tightest full-UV ping-pong FBO tier matching this layer's
                        // actual footprint in `scene_fbo` pixels (4x-16x fewer fragment pixels
                        // on small/medium layers while keeping exact [0..1] UVs!).
                        let eff_px_w = layer_w.abs() * (fbo_w_f / ortho_w.max(1.0));
                        let eff_px_h = layer_h.abs() * (fbo_h_f / ortho_h.max(1.0));
                        let (ping_tier, ping_pair) = if layer.is_fullscreen_post
                            || layer.is_compose_copy_bg
                            || compose_src_rt.is_some()
                        {
                            (PingTier::Full, ping_full)
                        } else if let Some(pq) = &state.ping_quarter
                            && eff_px_w <= pq.a.width as f32 * 1.15
                            && eff_px_h <= pq.a.height as f32 * 1.15
                        {
                            (PingTier::Quarter, pq)
                        } else if let Some(ph) = &state.ping_half
                            && eff_px_w <= ph.a.width as f32 * 1.15
                            && eff_px_h <= ph.a.height as f32 * 1.15
                        {
                            (PingTier::Half, ph)
                        } else {
                            (PingTier::Full, ping_full)
                        };

                        quad_draw_slot += 1;
                        let (seed_mvp, seed_uv) = if layer.is_fullscreen_post {
                            (
                                [
                                    [2.0, 0.0, 0.0, 0.0],
                                    [0.0, 2.0, 0.0, 0.0],
                                    [0.0, 0.0, 1.0, 0.0],
                                    [0.0, 0.0, 0.0, 1.0],
                                ],
                                [0.0, 0.0, 1.0, 1.0],
                            )
                        } else if layer.is_compose_copy_bg {
                            (
                                compose_bg_seed_mvp(
                                    ortho_w,
                                    ortho_h,
                                    layer_cx,
                                    layer_cy,
                                    layer_w,
                                    layer_h,
                                    angles_z_rad,
                                ),
                                [0.0, 0.0, 1.0, 1.0],
                            )
                        } else {
                            (
                                [
                                    [2.0, 0.0, 0.0, 0.0],
                                    [0.0, 2.0, 0.0, 0.0],
                                    [0.0, 0.0, 1.0, 0.0],
                                    [0.0, 0.0, 0.0, 1.0],
                                ],
                                base_uv_rect,
                            )
                        };
                        let active_image_id = layer
                            .sprite_frames
                            .get(layer.sprite_idx)
                            .map(|f| f.image_id)
                            .unwrap_or(0);
                        let (seed_bg, seed_tex_format) = if let Some(rt) = compose_src_rt {
                            (&rt.quad_bg_clamp, 0u32)
                        } else if layer.is_fullscreen_post || layer.is_compose_copy_bg {
                            (&state.scene_fbo.quad_bg_clamp, 0u32)
                        } else {
                            (
                                base_tex.quad_bg_clamp_for_image(active_image_id),
                                base_tex.tex0_format,
                            )
                        };
                        let seed_u = QuadUniforms {
                            mvp: seed_mvp,
                            uv_rect: seed_uv,
                            color_alpha: [1.0, 1.0, 1.0, 1.0],
                            tex_format: seed_tex_format,
                            _pad: [0; 3],
                        };
                        let seed_offset = push_quad_ubo(quad_ubo_staging, &seed_u);
                        {
                            let mut rp = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                                label: Some("vitrail-scene-seed-ping-a"),
                                color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                                    view: &ping_pair.a.view,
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
                            rp.set_pipeline(&state.quad_pipelines[&BlendKind::Opaque]);
                            rp.set_bind_group(0, seed_bg, &[seed_offset]);
                            rp.set_vertex_buffer(0, state.quad_vb.slice(..));
                            rp.set_index_buffer(state.quad_ib.slice(..), wgpu::IndexFormat::Uint16);
                            rp.draw_indexed(0..6, 0, 0..1);
                        }

                        let mut src_is_a = true;
                        for &pi in active_effects.iter() {
                            let pass = &layer.effects[pi];
                            let Some(gpu_pass) = state
                                .effect_pipelines
                                .get(&(li, pi))
                                .and_then(Option::as_ref)
                            else {
                                continue;
                            };

                            let (prev_rt, pong_rt) = if src_is_a {
                                (&ping_pair.a, &ping_pair.b)
                            } else {
                                (&ping_pair.b, &ping_pair.a)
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
                            } else if layer.is_compose_copy_bg {
                                // Compose layers (`composelayer.json`) run effects in unscaled
                                // model space (e.g. 2000x2000 `audio_ring`) before the layer's
                                // scale/rotation transform squashes them onto `scene_fbo`.
                                (layer.size[0].abs().max(1.0), layer.size[1].abs().max(1.0))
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
                                Self::pack_effect_uniforms_into(
                                    assets.ortho_width,
                                    assets.ortho_height,
                                    elapsed_secs,
                                    last_dt_secs,
                                    latest_audio,
                                    properties,
                                    script_engine,
                                    &pass.program.reflection,
                                    &pass.constants,
                                    layer.obj_idx,
                                    pass.effect_idx,
                                    pass.pass_idx,
                                    &tex_res,
                                    layer_pointer_uv,
                                    color,
                                    alpha,
                                    uniform_pack_buf,
                                );
                                gpu.queue.write_buffer(ubo, 0, uniform_pack_buf);
                            }

                            // Reuse cached BindGroup for `(ping_tier, src_is_a)` at current `bind_group_generation`.
                            let eff_bg = {
                                let mut cache = gpu_pass.cached_bgs.lock();
                                let key = (ping_tier, src_is_a);
                                if let Some((bg_gen, bg)) = cache.get(&key)
                                    && *bg_gen == state.bind_group_generation
                                {
                                    bg.clone()
                                } else {
                                    let mut bg_entries = Vec::with_capacity(
                                        1 + pass.program.reflection.textures.len() * 2,
                                    );
                                    if let Some(ubo) = &gpu_pass.uniform_buffer {
                                        bg_entries.push(wgpu::BindGroupEntry {
                                            binding: 0,
                                            resource: ubo.as_entire_binding(),
                                        });
                                    }
                                    for tb in &pass.program.reflection.textures {
                                        let (tview, tsamp): (&wgpu::TextureView, &wgpu::Sampler) =
                                            if let Some((bound_rt, _)) =
                                                resolve_bound_rt(tb.slot as usize)
                                            {
                                                (&bound_rt.view, &state.sampler_linear_clamp)
                                            } else if let Some(aux_path) = pass
                                                .aux_textures
                                                .get(tb.slot as usize)
                                                .and_then(Option::as_deref)
                                                && let Some(aux_tex) = state.textures.get(aux_path)
                                            {
                                                let force_clamp = aux_tex.clamp_uvs
                                                    || aux_path
                                                        .to_ascii_lowercase()
                                                        .contains("particle/");
                                                let samp = if aux_tex.nearest {
                                                    &state.sampler_nearest_clamp
                                                } else if force_clamp {
                                                    &state.sampler_linear_clamp
                                                } else {
                                                    &state.sampler_linear_repeat
                                                };
                                                (&aux_tex.view, samp)
                                            } else {
                                                (
                                                    &state.fallback_white_view,
                                                    &state.sampler_linear_repeat,
                                                )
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
                                    let created =
                                        gpu.device.create_bind_group(&wgpu::BindGroupDescriptor {
                                            label: Some("vitrail-scene-effect-bg"),
                                            layout: &gpu_pass.shared.bind_group_layout,
                                            entries: &bg_entries,
                                        });
                                    cache.insert(
                                        key,
                                        (state.bind_group_generation, created.clone()),
                                    );
                                    created
                                }
                            };

                            {
                                let mut rp =
                                    encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                                        label: Some("vitrail-scene-effect"),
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
                                rp.set_pipeline(&gpu_pass.shared.pipeline);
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

                        let out_rt = if src_is_a { &ping_pair.a } else { &ping_pair.b };
                        (
                            &out_rt.quad_bg_clamp,
                            QuadDrawSource::PingOut {
                                tier: ping_tier,
                                is_a: src_is_a,
                            },
                            [0.0, 0.0, 1.0, 1.0],
                            0u32,
                        )
                    } else if let Some(rt) = compose_src_rt {
                        (
                            &rt.quad_bg_clamp,
                            QuadDrawSource::ComposeSrcRt,
                            base_uv_rect,
                            0u32,
                        )
                    } else {
                        let active_image_id = layer
                            .sprite_frames
                            .get(layer.sprite_idx)
                            .map(|f| f.image_id)
                            .unwrap_or(0);
                        (
                            base_tex.quad_bg_default_for_image(active_image_id),
                            QuadDrawSource::BaseTex {
                                image_id: active_image_id,
                            },
                            base_uv_rect,
                            base_tex.tex0_format,
                        )
                    };

                    if !layer.capture_composite_rts.is_empty() && quad_draw_slot < MAX_QUAD_DRAWS {
                        flush_pending_draws(
                            &mut encoder,
                            pending_draws,
                            open_target,
                            &mut scene_fbo_cleared,
                            clear_color,
                            state,
                            &self.layers,
                            &self.particles,
                        );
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
                        let cap_offset = push_quad_ubo(quad_ubo_staging, &cap_u);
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
                                rp.set_bind_group(0, final_quad_bg, &[cap_offset]);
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
                    quad_draw_slot += 1;

                    let quad_u = QuadUniforms {
                        mvp,
                        uv_rect: final_uv_rect,
                        color_alpha: [color[0], color[1], color[2], alpha],
                        tex_format: final_tex_format,
                        _pad: [0; 3],
                    };
                    let quad_offset = push_quad_ubo(quad_ubo_staging, &quad_u);

                    let desired_target = match layer.target_compose_rt.as_deref() {
                        Some(rt) if state.named_effect_fbos.contains_key(rt) => {
                            BatchTarget::Named(rt)
                        }
                        _ => BatchTarget::SceneFbo,
                    };
                    if open_target != desired_target {
                        flush_pending_draws(
                            &mut encoder,
                            pending_draws,
                            open_target,
                            &mut scene_fbo_cleared,
                            clear_color,
                            state,
                            &self.layers,
                            &self.particles,
                        );
                        open_target = desired_target;
                    }
                    pending_draws.push(PendingDraw::Quad {
                        layer_idx: li,
                        blend: layer.blend,
                        ubo_offset: quad_offset,
                        source: final_draw_source,
                    });
                }
            }
        }

        flush_pending_draws(
            &mut encoder,
            pending_draws,
            open_target,
            &mut scene_fbo_cleared,
            clear_color,
            state,
            &self.layers,
            &self.particles,
        );
        if !scene_fbo_cleared {
            let _clr = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("vitrail-scene-clear"),
                color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                    view: &state.scene_fbo.view,
                    depth_slice: None,
                    resolve_target: None,
                    ops: wgpu::Operations {
                        load: wgpu::LoadOp::Clear(clear_color),
                        store: wgpu::StoreOp::Store,
                    },
                })],
                depth_stencil_attachment: None,
                occlusion_query_set: None,
                timestamp_writes: None,
                multiview_mask: None,
            });
        }

        // Batch-upload all quad & particle uniforms in 1 write_buffer call each!
        if !quad_ubo_staging.is_empty() {
            gpu.queue
                .write_buffer(&state.quad_uniform_buf, 0, quad_ubo_staging);
        }
        if !particle_ubo_staging.is_empty() {
            gpu.queue
                .write_buffer(&state.particle_uniform_buf, 0, particle_ubo_staging);
        }

        let bloom_enabled = self.assets.scene.general.bloom.resolve(false, properties);
        let bloom_strength =
            if bloom_enabled && self.quality.bloom_tier > 0 && state.bloom.is_some() {
                self.assets
                    .scene
                    .general
                    .bloomstrength
                    .resolve(0.5, properties)
                    .clamp(0.0, 8.0)
            } else {
                0.0
            };
        let bloom_threshold = self
            .assets
            .scene
            .general
            .bloomthreshold
            .resolve(0.65, properties)
            .clamp(0.0, 4.0);

        if bloom_strength > 0.0
            && let Some(bloom) = &state.bloom
        {
            let bw = bloom.bloom_a.width.max(1) as f32;
            let bh = bloom.bloom_a.height.max(1) as f32;
            let texel = [1.0 / bw, 1.0 / bh];
            let mut bloom_staging = [0u8; QUAD_UBO_STRIDE as usize * 3];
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
            let sz = std::mem::size_of::<BloomUniforms>();
            bloom_staging[0..sz].copy_from_slice(bytemuck::bytes_of(&extract_u));
            bloom_staging[QUAD_UBO_STRIDE as usize..QUAD_UBO_STRIDE as usize + sz]
                .copy_from_slice(bytemuck::bytes_of(&blur_h_u));
            bloom_staging[QUAD_UBO_STRIDE as usize * 2..QUAD_UBO_STRIDE as usize * 2 + sz]
                .copy_from_slice(bytemuck::bytes_of(&blur_v_u));
            gpu.queue
                .write_buffer(&bloom.uniform_buf, 0, &bloom_staging);

            let run_bloom_pass = |enc: &mut wgpu::CommandEncoder,
                                  label: &str,
                                  pipe: &wgpu::RenderPipeline,
                                  bg: &wgpu::BindGroup,
                                  dst_view: &wgpu::TextureView,
                                  dyn_offset: u32| {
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
                rp.set_bind_group(0, bg, &[dyn_offset]);
                rp.draw(0..3, 0..1);
            };

            run_bloom_pass(
                &mut encoder,
                "vitrail-bloom-extract",
                &bloom.extract_pipeline,
                &bloom.bg_extract,
                &bloom.bloom_a.view,
                0,
            );
            run_bloom_pass(
                &mut encoder,
                "vitrail-bloom-blur-h",
                &bloom.blur_pipeline,
                &bloom.bg_blur_h,
                &bloom.bloom_b.view,
                QUAD_UBO_STRIDE as u32,
            );
            run_bloom_pass(
                &mut encoder,
                "vitrail-bloom-blur-v",
                &bloom.blur_pipeline,
                &bloom.bg_blur_v,
                &bloom.bloom_a.view,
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
        };
        gpu.queue.write_buffer(
            &state.present_uniform_buf,
            0,
            bytemuck::bytes_of(&present_u),
        );

        let present_bg = if bloom_strength > 0.0 {
            state
                .present_bg_bloom
                .as_ref()
                .unwrap_or(&state.present_bg_no_bloom)
        } else {
            &state.present_bg_no_bloom
        };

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
            rp.set_bind_group(0, present_bg, &[]);
            rp.draw(0..3, 0..1);
        }

        gpu.queue.submit(Some(encoder.finish()));
        Ok(())
    }

    fn release_gpu_resources(&mut self) {
        self.audio_lease.set_active(false);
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
    fn parented_layers_inherit_root_parallax_and_camera_offset_matches_we() {
        let mk_node = |parent_idx, origin, parallax_depth| ObjectHierarchyNode {
            parent_idx,
            attachment: None,
            origin,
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
            mk_node(None, [1920.0, -1080.0, 0.0], [0.3, -0.7]),
            mk_node(Some(0), [-55.0, 2013.28, 0.0], [1.0, 1.0]),
            mk_node(Some(1), [54.12, 2000.0, 0.0], [0.0, 0.0]),
            mk_node(None, [1920.0, 1080.0, 0.0], [0.75, 0.25]),
        ];
        let empty_props = BTreeMap::new();
        assert_eq!(
            resolve_root_parallax(
                &hierarchy,
                None,
                &empty_props,
                0.0,
                1,
                [0.0, 0.0],
                [1.0, 1.0]
            ),
            ([1920.0, -1080.0], [0.3, -0.7])
        );
        assert_eq!(
            resolve_root_parallax(
                &hierarchy,
                None,
                &empty_props,
                0.0,
                2,
                [0.0, 0.0],
                [0.5, 0.5]
            ),
            ([1920.0, -1080.0], [0.3, -0.7])
        );
        assert_eq!(
            resolve_root_parallax(
                &hierarchy,
                None,
                &empty_props,
                0.0,
                3,
                [0.0, 0.0],
                [1.0, 1.0]
            ),
            ([1920.0, 1080.0], [0.75, 0.25])
        );

        // Confused Frieren `Calendar` (`origin = (1920, -1080)`, `pdepth = (0.3, -0.7)`,
        // `amount = 0.2`, `mouse_influence = 0.5`) lifts by +302.4px at center cursor.
        let off_center = compute_camera_parallax_offset(
            [1920.0, -1080.0],
            [3840.0, 2160.0],
            [0.5, 0.5],
            0.2,
            0.5,
            [0.3, -0.7],
        );
        assert!(off_center[0].abs() < 1e-3);
        assert!((off_center[1] - 302.4).abs() < 0.1);

        // Zero parallax amount produces zero shift.
        assert_eq!(
            compute_camera_parallax_offset(
                [1920.0, -1080.0],
                [3840.0, 2160.0],
                [0.2, 0.3],
                0.0,
                0.5,
                [0.3, -0.7],
            ),
            [0.0, 0.0]
        );
    }

    #[test]
    fn text_alignment_defines_quad_pivot_norm() {
        assert_eq!(
            text_align_to_pivot_norm(TextHAlign::Right, TextVAlign::Center, None),
            [-0.5, 0.0]
        );
        assert_eq!(
            text_align_to_pivot_norm(TextHAlign::Left, TextVAlign::Center, None),
            [0.5, 0.0]
        );
        assert_eq!(
            text_align_to_pivot_norm(TextHAlign::Center, TextVAlign::Top, None),
            [0.0, -0.5]
        );
        assert_eq!(
            text_align_to_pivot_norm(TextHAlign::Center, TextVAlign::Bottom, None),
            [0.0, 0.5]
        );
        assert_eq!(alignment_to_pivot_norm(Some("bottom")), [0.0, 0.5]);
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

    #[test]
    fn compose_bg_seed_mvp_inverts_rotated_negative_scale_ortho_quad() {
        let ortho_w = 3860.0;
        let ortho_h = 2160.0;
        let cx = 2449.56;
        let cy = 1477.47;
        let quad_w = 1400.0;
        let quad_h = -200.0;
        let angle_z = 0.10723;

        let fwd = ortho_quad_mvp(ortho_w, ortho_h, cx, cy, quad_w, quad_h, angle_z);
        let inv = compose_bg_seed_mvp(ortho_w, ortho_h, cx, cy, quad_w, quad_h, angle_z);

        let mul_pt = |m: [[f32; 4]; 4], x: f32, y: f32| -> (f32, f32) {
            (
                m[0][0] * x + m[1][0] * y + m[3][0],
                m[0][1] * x + m[1][1] * y + m[3][1],
            )
        };

        for (px, py) in [
            (-0.5, -0.5),
            (0.5, -0.5),
            (0.5, 0.5),
            (-0.5, 0.5),
            (0.1, -0.25),
        ] {
            let (nx, ny) = mul_pt(fwd, px, py);
            let (back_x, back_y) = mul_pt(inv, nx * 0.5, ny * 0.5);
            assert!(
                (back_x - px * 2.0).abs() < 1e-4 && (back_y - py * 2.0).abs() < 1e-4,
                "round-trip failed for ({px}, {py}): got ({back_x}, {back_y})"
            );
        }
    }

    #[test]
    fn write_uniform_value_splats_scalar_slider_into_vec_uniforms() {
        let field = |ty| UniformField {
            name: "g_Scale".into(),
            ty,
            array_len: None,
            offset: 0,
            size: 16,
            material_key: Some("repeat".into()),
            default_value: None,
        };

        let mut buf = [0u8; 16];
        write_uniform_value(&mut buf, &field(UniformGlslType::Vec2), &[2.5]);
        assert_eq!(f32::from_ne_bytes(buf[0..4].try_into().unwrap()), 2.5);
        assert_eq!(f32::from_ne_bytes(buf[4..8].try_into().unwrap()), 2.5);

        let mut buf3 = [0u8; 16];
        write_uniform_value(&mut buf3, &field(UniformGlslType::Vec3), &[1.5]);
        assert_eq!(f32::from_ne_bytes(buf3[0..4].try_into().unwrap()), 1.5);
        assert_eq!(f32::from_ne_bytes(buf3[4..8].try_into().unwrap()), 1.5);
        assert_eq!(f32::from_ne_bytes(buf3[8..12].try_into().unwrap()), 1.5);

        let mut buf4 = [0u8; 16];
        write_uniform_value(&mut buf4, &field(UniformGlslType::Vec4), &[0.2, 0.4, 0.6]);
        assert_eq!(f32::from_ne_bytes(buf4[12..16].try_into().unwrap()), 1.0);
    }
}
