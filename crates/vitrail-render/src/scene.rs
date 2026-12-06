use crate::{GpuContext, SharedVideoPool, VideoWallpaper, WallpaperInstance};
use anyhow::{Context, Result};
use bytemuck::{Pod, Zeroable};
use serde_json::Value;
use std::collections::{BTreeMap, HashMap};
use std::path::PathBuf;
use std::time::{Duration, SystemTime, UNIX_EPOCH};
use tracing::{debug, info, warn};
use vitrail_format::scene::{
    EffectDocument, MaterialDocument, ModelDocument, SceneDocument, parse_json_lenient, parse_vec2,
    parse_vec3, resolve_shader_constant,
};
use vitrail_format::tex::{TexFlags, TexFormat, TexImage, TexPayload, decode_bc_to_rgba8};
use vitrail_format::vfs::SceneVfs;
use vitrail_proto::{ScenePropertyValue, VideoFitMode, WallpaperSpec};
use vitrail_shader::{
    CompiledShaderProgram, ShaderReflection, UniformField, UniformGlslType, compile_we_shader_pair,
};

pub const SCENE_BLIT_WGSL: &str = include_str!("shaders/scene_blit.wgsl");

const MAX_SCENE_FBO_DIM: u32 = 3840;
const MAX_EFFECT_FBO_DIM: u32 = 2048;
const QUAD_UBO_STRIDE: u64 = 256;
const MAX_QUAD_DRAWS: usize = 512;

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
}

#[repr(C)]
#[derive(Debug, Clone, Copy, Pod, Zeroable)]
struct PresentUniforms {
    surface_size: [f32; 2],
    scene_size: [f32; 2],
    fit_mode: u32,
    target_is_srgb: u32,
    _pad0: u32,
    _pad1: u32,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
enum BlendKind {
    Translucent,
    Additive,
    Screen,
    Multiply,
    Opaque,
}

impl BlendKind {
    fn from_we_str(raw: Option<&str>) -> Self {
        match raw.map(str::trim).map(str::to_ascii_lowercase).as_deref() {
            Some("additive") | Some("add") => Self::Additive,
            Some("screen") => Self::Screen,
            Some("multiply") => Self::Multiply,
            Some("opaque") | Some("none") => Self::Opaque,
            _ => Self::Translucent,
        }
    }

    fn to_wgpu(self) -> Option<wgpu::BlendState> {
        match self {
            Self::Opaque => None,
            Self::Translucent => Some(wgpu::BlendState::ALPHA_BLENDING),
            Self::Additive => Some(wgpu::BlendState {
                color: wgpu::BlendComponent {
                    src_factor: wgpu::BlendFactor::SrcAlpha,
                    dst_factor: wgpu::BlendFactor::One,
                    operation: wgpu::BlendOperation::Add,
                },
                alpha: wgpu::BlendComponent {
                    src_factor: wgpu::BlendFactor::One,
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
                alpha: wgpu::BlendComponent::OVER,
            }),
            Self::Multiply => Some(wgpu::BlendState {
                color: wgpu::BlendComponent {
                    src_factor: wgpu::BlendFactor::Dst,
                    dst_factor: wgpu::BlendFactor::Zero,
                    operation: wgpu::BlendOperation::Add,
                },
                alpha: wgpu::BlendComponent::OVER,
            }),
        }
    }
}

struct PreparedEffectPass {
    shader_name: String,
    program: CompiledShaderProgram,
    constants: BTreeMap<String, Value>,
    aux_textures: Vec<Option<String>>,
    visible_prop: vitrail_format::SceneValue<bool>,
    blend: BlendKind,
}

struct PreparedLayer {
    name: String,
    base_tex_path: String,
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
}

struct GpuTexEntry {
    _texture: wgpu::Texture,
    view: wgpu::TextureView,
    tex_width: u32,
    tex_height: u32,
    img_width: u32,
    img_height: u32,
    clamp_uvs: bool,
    nearest: bool,
    video_driver: Option<VideoWallpaper>,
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
    present_bgl: wgpu::BindGroupLayout,
    present_pipeline: wgpu::RenderPipeline,
    present_format: wgpu::TextureFormat,
    present_uniform_buf: wgpu::Buffer,
    sampler_linear_repeat: wgpu::Sampler,
    sampler_linear_clamp: wgpu::Sampler,
    sampler_nearest_clamp: wgpu::Sampler,
    fallback_white_view: wgpu::TextureView,
    _fallback_white_tex: wgpu::Texture,
    textures: HashMap<String, GpuTexEntry>,
    scene_fbo: RenderTargetTex,
    ping_a: RenderTargetTex,
    ping_b: RenderTargetTex,
    /// Indexed by `(layer_idx, effect_pass_idx)` -> `Option<GpuEffectPass>` (None if pipeline failed validation).
    effect_pipelines: HashMap<(usize, usize), Option<GpuEffectPass>>,
}

pub struct SceneWallpaper {
    path: PathBuf,
    fit: VideoFitMode,
    properties: BTreeMap<String, ScenePropertyValue>,
    video_pool: SharedVideoPool,
    scene: SceneDocument,
    ortho_width: u32,
    ortho_height: u32,
    layers: Vec<PreparedLayer>,
    raw_textures: HashMap<String, TexImage>,
    any_shader_uses_pointer: bool,
    elapsed_secs: f32,
    last_dt_secs: f32,
    pointer_target: [f32; 2],
    pointer_smoothed: [f32; 2],
    paused: bool,
    gpu: Option<SceneGpuState>,
}

fn shader_cache_dir() -> Option<PathBuf> {
    directories::ProjectDirs::from("org", "vitrail", "vitrail")
        .map(|d| d.cache_dir().join("shaders"))
}

fn tex_video_cache_dir() -> Option<PathBuf> {
    directories::ProjectDirs::from("org", "vitrail", "vitrail")
        .map(|d| d.cache_dir().join("tex_video"))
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

fn screen_uv_to_scene_uv(
    screen_uv: [f32; 2],
    surf_aspect: f32,
    scene_aspect: f32,
    fit: VideoFitMode,
) -> [f32; 2] {
    match fit {
        VideoFitMode::Cover => {
            if surf_aspect > scene_aspect {
                let scale = scene_aspect / surf_aspect.max(1e-4);
                [screen_uv[0], (screen_uv[1] - 0.5) * scale + 0.5]
            } else {
                let scale = surf_aspect / scene_aspect.max(1e-4);
                [(screen_uv[0] - 0.5) * scale + 0.5, screen_uv[1]]
            }
        }
        VideoFitMode::Contain => {
            if surf_aspect > scene_aspect {
                let scale = surf_aspect / scene_aspect.max(1e-4);
                [(screen_uv[0] - 0.5) * scale + 0.5, screen_uv[1]]
            } else {
                let scale = scene_aspect / surf_aspect.max(1e-4);
                [screen_uv[0], (screen_uv[1] - 0.5) * scale + 0.5]
            }
        }
        VideoFitMode::Stretch => screen_uv,
    }
}

fn create_render_target(gpu: &GpuContext, label: &str, width: u32, height: u32) -> RenderTargetTex {
    let w = width.clamp(1, MAX_SCENE_FBO_DIM);
    let h = height.clamp(1, MAX_SCENE_FBO_DIM);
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

fn upload_tex_image(
    gpu: &GpuContext,
    label: &str,
    tex: &TexImage,
    video_pool: &SharedVideoPool,
) -> Result<GpuTexEntry> {
    let clamp_uvs = tex.flags.clamp_uvs();
    let nearest = tex.flags.no_interpolation();

    match &tex.payload {
        TexPayload::EmbeddedMp4(mp4_bytes) => {
            let w = tex
                .image_width
                .max(tex.texture_width)
                .clamp(16, MAX_SCENE_FBO_DIM);
            let h = tex
                .image_height
                .max(tex.texture_height)
                .clamp(16, MAX_SCENE_FBO_DIM);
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
                speed: 1.0,
                muted: true,
                volume: 0.0,
            };
            let video_driver = VideoWallpaper::from_spec(&video_spec, video_pool).ok();
            let rt = create_render_target(gpu, label, w, h);
            Ok(GpuTexEntry {
                _texture: rt._texture,
                view: rt.view,
                tex_width: w,
                tex_height: h,
                img_width: w,
                img_height: h,
                clamp_uvs,
                nearest,
                video_driver,
            })
        }
        TexPayload::EmbeddedImage(bytes) => {
            let (w, h, rgba) = TexImage::decode_embedded_rgba8(bytes)
                .with_context(|| format!("decoding embedded raster texture {label}"))?;
            let texture = upload_rgba8_texture(gpu, label, w, h, &rgba);
            let view = texture.create_view(&wgpu::TextureViewDescriptor::default());
            Ok(GpuTexEntry {
                _texture: texture,
                view,
                tex_width: w,
                tex_height: h,
                img_width: tex.image_width.min(w).max(1),
                img_height: tex.image_height.min(h).max(1),
                clamp_uvs,
                nearest,
                video_driver: None,
            })
        }
        TexPayload::GpuMipmaps { format, mipmaps } => {
            let mip = mipmaps.first().context("TEX GpuMipmaps missing level 0")?;
            let w = mip.width.max(1);
            let h = mip.height.max(1);

            if format.is_block_compressed() {
                if gpu.supports_bc_compression {
                    let wgpu_fmt = match format {
                        TexFormat::Dxt1 => wgpu::TextureFormat::Bc1RgbaUnorm,
                        TexFormat::Dxt3 => wgpu::TextureFormat::Bc2RgbaUnorm,
                        TexFormat::Dxt5 => wgpu::TextureFormat::Bc3RgbaUnorm,
                        _ => unreachable!(),
                    };
                    let block_bytes = format.block_size_bytes().unwrap_or(16);
                    let blocks_x = w.div_ceil(4).max(1);
                    let blocks_y = h.div_ceil(4).max(1);
                    let aligned_w = blocks_x * 4;
                    let aligned_h = blocks_y * 4;
                    let needed = (blocks_x as usize) * (blocks_y as usize) * block_bytes;
                    let data_cow: std::borrow::Cow<'_, [u8]> = if mip.data.len() >= needed {
                        std::borrow::Cow::Borrowed(&mip.data[..needed])
                    } else {
                        let mut padded = vec![0u8; needed];
                        let copy_len = mip.data.len().min(needed);
                        padded[..copy_len].copy_from_slice(&mip.data[..copy_len]);
                        std::borrow::Cow::Owned(padded)
                    };

                    let texture = gpu.device.create_texture(&wgpu::TextureDescriptor {
                        label: Some(label),
                        size: wgpu::Extent3d {
                            width: aligned_w,
                            height: aligned_h,
                            depth_or_array_layers: 1,
                        },
                        mip_level_count: 1,
                        sample_count: 1,
                        dimension: wgpu::TextureDimension::D2,
                        format: wgpu_fmt,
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
                        &data_cow,
                        wgpu::TexelCopyBufferLayout {
                            offset: 0,
                            bytes_per_row: Some(blocks_x * block_bytes as u32),
                            rows_per_image: Some(blocks_y),
                        },
                        wgpu::Extent3d {
                            width: aligned_w,
                            height: aligned_h,
                            depth_or_array_layers: 1,
                        },
                    );
                    let view = texture.create_view(&wgpu::TextureViewDescriptor::default());
                    return Ok(GpuTexEntry {
                        _texture: texture,
                        view,
                        tex_width: aligned_w,
                        tex_height: aligned_h,
                        img_width: tex.image_width.min(aligned_w).max(1),
                        img_height: tex.image_height.min(aligned_h).max(1),
                        clamp_uvs,
                        nearest,
                        video_driver: None,
                    });
                } else {
                    let rgba = decode_bc_to_rgba8(*format, w, h, &mip.data);
                    let texture = upload_rgba8_texture(gpu, label, w, h, &rgba);
                    let view = texture.create_view(&wgpu::TextureViewDescriptor::default());
                    return Ok(GpuTexEntry {
                        _texture: texture,
                        view,
                        tex_width: w,
                        tex_height: h,
                        img_width: tex.image_width.min(w).max(1),
                        img_height: tex.image_height.min(h).max(1),
                        clamp_uvs,
                        nearest,
                        video_driver: None,
                    });
                }
            }

            let (wgpu_fmt, bpp): (wgpu::TextureFormat, usize) = match format {
                TexFormat::Rgba8888 => (wgpu::TextureFormat::Rgba8Unorm, 4),
                TexFormat::Rg88 => (wgpu::TextureFormat::Rg8Unorm, 2),
                TexFormat::R8 => (wgpu::TextureFormat::R8Unorm, 1),
                TexFormat::Rgba16F => (wgpu::TextureFormat::Rgba16Float, 8),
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
                format: wgpu_fmt,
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
                &data_cow,
                wgpu::TexelCopyBufferLayout {
                    offset: 0,
                    bytes_per_row: Some(w * bpp as u32),
                    rows_per_image: Some(h),
                },
                wgpu::Extent3d {
                    width: w,
                    height: h,
                    depth_or_array_layers: 1,
                },
            );
            let view = texture.create_view(&wgpu::TextureViewDescriptor::default());
            Ok(GpuTexEntry {
                _texture: texture,
                view,
                tex_width: w,
                tex_height: h,
                img_width: tex.image_width.min(w).max(1),
                img_height: tex.image_height.min(h).max(1),
                clamp_uvs,
                nearest,
                video_driver: None,
            })
        }
    }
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
            if let Some(&v) = vals.first() {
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

fn build_effect_pipeline(gpu: &GpuContext, pass: &PreparedEffectPass) -> Option<GpuEffectPass> {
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
                    format: wgpu::TextureFormat::Rgba8Unorm,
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
                entry_point: Some("fs_quad"),
                targets: &[Some(wgpu::ColorTargetState {
                    format: wgpu::TextureFormat::Rgba8Unorm,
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
            properties,
        } = spec
        else {
            anyhow::bail!("SceneWallpaper requires WallpaperSpec::Scene");
        };

        let vfs = SceneVfs::open(path, None)
            .with_context(|| format!("opening scene VFS for {}", path.display()))?;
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
        let mut any_shader_uses_pointer = false;
        let mut compiled_effects_count = 0usize;
        let mut skipped_effects_count = 0usize;

        for (idx, obj) in scene.objects.iter().enumerate() {
            let Some(model_path) = obj.image.as_deref() else {
                continue;
            };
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
            let Some(base_tex_ref) = base_pass.textures.first().and_then(|t| t.as_deref()) else {
                continue;
            };
            let Some(base_tex_path) = load_tex(&vfs, &mut raw_textures, base_tex_ref) else {
                continue;
            };
            let tex_meta = &raw_textures[&base_tex_path];
            let img_width = tex_meta.image_width.max(1);
            let img_height = tex_meta.image_height.max(1);
            let sprite_frames = tex_meta.spritesheet_frames.clone();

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
            let origin = obj
                .origin
                .value
                .as_deref()
                .map(|s| {
                    parse_vec3(
                        s,
                        [ortho_width as f32 * 0.5, ortho_height as f32 * 0.5, 0.0],
                    )
                })
                .unwrap_or([ortho_width as f32 * 0.5, ortho_height as f32 * 0.5, 0.0]);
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

            // Prepare effect passes for this image layer (keep property-bound effects live-toggleable).
            let mut prepared_effects = Vec::new();
            for eff_ov in &obj.effects {
                if eff_ov.visible.user_property.is_none()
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
                                    aux_textures.push(
                                        explicit_ref
                                            .or(default_ref)
                                            .and_then(|r| load_tex(&vfs, &mut raw_textures, r)),
                                    );
                                }
                            }
                            compiled_effects_count += 1;
                            prepared_effects.push(PreparedEffectPass {
                                shader_name: mat_pass.shader.clone(),
                                program,
                                constants,
                                aux_textures,
                                visible_prop: eff_ov.visible.clone(),
                                blend: BlendKind::Opaque,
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

            layers.push(PreparedLayer {
                name: obj.name.clone().unwrap_or_else(|| format!("layer-{idx}")),
                base_tex_path,
                origin,
                size,
                scale,
                angles_z_rad: angles[2],
                parallax_depth,
                alpha_prop: obj.alpha.clone(),
                color_prop: obj.color.clone(),
                visible_prop: obj.visible.clone(),
                blend: BlendKind::from_we_str(base_pass.blending.as_deref()),
                effects: prepared_effects,
                sprite_frames,
                sprite_time: 0.0,
                sprite_idx: 0,
            });
        }

        info!(
            path = %path.display(),
            ortho = ?(ortho_width, ortho_height),
            layers = layers.len(),
            textures = raw_textures.len(),
            effects_ok = compiled_effects_count,
            effects_skipped = skipped_effects_count,
            parallax = scene.general.cameraparallax.resolve(false, properties),
            "loaded 2D Wallpaper Engine scene"
        );

        Ok(Self {
            path: path.clone(),
            fit: *fit,
            properties: properties.clone(),
            video_pool: video_pool.clone(),
            scene,
            ortho_width,
            ortho_height,
            layers,
            raw_textures,
            any_shader_uses_pointer,
            elapsed_secs: 0.0,
            last_dt_secs: 1.0 / 60.0,
            pointer_target: [0.5, 0.5],
            pointer_smoothed: [0.5, 0.5],
            paused: false,
            gpu: None,
        })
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

        let mut quad_pipelines = HashMap::new();
        for blend in [
            BlendKind::Translucent,
            BlendKind::Additive,
            BlendKind::Screen,
            BlendKind::Multiply,
            BlendKind::Opaque,
        ] {
            quad_pipelines.insert(
                blend,
                create_quad_pipeline(gpu, &shader, &quad_layout, blend),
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
            ..Default::default()
        });
        let sampler_linear_clamp = gpu.device.create_sampler(&wgpu::SamplerDescriptor {
            label: Some("vitrail-scene-linear-clamp"),
            address_mode_u: wgpu::AddressMode::ClampToEdge,
            address_mode_v: wgpu::AddressMode::ClampToEdge,
            mag_filter: wgpu::FilterMode::Linear,
            min_filter: wgpu::FilterMode::Linear,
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

        let mut textures = HashMap::new();
        for (vpath, tex_img) in &self.raw_textures {
            match upload_tex_image(gpu, vpath, tex_img, &self.video_pool) {
                Ok(entry) => {
                    textures.insert(vpath.clone(), entry);
                }
                Err(err) => {
                    warn!(texture = %vpath, %err, "failed to upload scene texture to GPU");
                }
            }
        }

        let (fbo_w, fbo_h) =
            scaled_fbo_dims(self.ortho_width, self.ortho_height, MAX_SCENE_FBO_DIM);
        let scene_fbo = create_render_target(gpu, "vitrail-scene-fbo", fbo_w, fbo_h);
        let (ping_w, ping_h) =
            scaled_fbo_dims(self.ortho_width, self.ortho_height, MAX_EFFECT_FBO_DIM);
        let ping_a = create_render_target(gpu, "vitrail-scene-ping-a", ping_w, ping_h);
        let ping_b = create_render_target(gpu, "vitrail-scene-ping-b", ping_w, ping_h);

        let mut effect_pipelines = HashMap::new();
        for (li, layer) in self.layers.iter().enumerate() {
            for (pi, pass) in layer.effects.iter().enumerate() {
                let built = build_effect_pipeline(gpu, pass);
                effect_pipelines.insert((li, pi), built);
            }
        }

        self.gpu = Some(SceneGpuState {
            quad_vb,
            ndc_vb,
            quad_ib,
            quad_bgl,
            quad_pipelines,
            quad_uniform_buf,
            present_bgl,
            present_pipeline,
            present_format: target_format,
            present_uniform_buf,
            sampler_linear_repeat,
            sampler_linear_clamp,
            sampler_nearest_clamp,
            fallback_white_view,
            _fallback_white_tex: fallback_white_tex,
            textures,
            scene_fbo,
            ping_a,
            ping_b,
            effect_pipelines,
        });
    }

    fn pack_effect_uniforms(
        &self,
        reflection: &ShaderReflection,
        constants: &BTreeMap<String, Value>,
        tex_resolutions: &[[f32; 4]; 8],
        layer_pointer_uv: [f32; 2],
        layer_color: [f32; 3],
        layer_alpha: f32,
    ) -> Vec<u8> {
        let mut buf = vec![0u8; reflection.uniform_block_size.max(16)];
        let day = daytime_fraction();
        let ortho_w = self.ortho_width as f32;
        let ortho_h = self.ortho_height as f32;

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

            // 2. Pass constantshadervalues (with live project.json user property overrides).
            let raw_const = field
                .material_key
                .as_deref()
                .and_then(|k| constants.get(k))
                .or_else(|| constants.get(&field.name));
            if let Some(raw) = raw_const
                && let Some(vals) = resolve_shader_constant(raw, &self.properties)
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
}

impl WallpaperInstance for SceneWallpaper {
    fn needs_pointer(&self) -> bool {
        self.scene
            .general
            .cameraparallax
            .resolve(false, &self.properties)
            || self.any_shader_uses_pointer
    }

    fn apply_spec(&mut self, spec: &WallpaperSpec) {
        if let WallpaperSpec::Scene {
            path,
            fit,
            properties,
        } = spec
            && *path == self.path
        {
            self.fit = *fit;
            self.properties = properties.clone();
        }
    }

    fn set_paused(&mut self, paused: bool) {
        self.paused = paused;
        if let Some(state) = &mut self.gpu {
            for entry in state.textures.values_mut() {
                if let Some(vid) = &mut entry.video_driver {
                    vid.set_paused(paused);
                }
            }
        }
    }

    fn presentation_path_name(&self) -> &'static str {
        "wgpu-scene-2d"
    }

    fn update(&mut self, dt: Duration, target_pointer: [f32; 2]) {
        let dt_secs = dt.as_secs_f32().clamp(0.0, 0.1);
        self.last_dt_secs = dt_secs.max(1e-4);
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

        let clear_rgb = self
            .scene
            .general
            .clearcolor
            .resolve_color([0.0, 0.0, 0.0], &self.properties);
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
            .scene
            .general
            .camerashake
            .resolve(false, &self.properties);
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

        let mut encoder = gpu
            .device
            .create_command_encoder(&wgpu::CommandEncoderDescriptor {
                label: Some("vitrail-scene-encoder"),
            });

        let state = self.gpu.as_ref().expect("scene GPU state initialized");

        // Step 2: Clear scene_fbo.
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

        // Step 3: Draw visible image layers back-to-front.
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
        let scene_pointer_uv =
            screen_uv_to_scene_uv(self.pointer_target, surf_aspect, scene_aspect, self.fit);
        let pointer_world_x = scene_pointer_uv[0] * ortho_w;
        let pointer_world_y = (1.0 - scene_pointer_uv[1]) * ortho_h;

        let mut quad_draw_slot = 0usize;
        for (li, layer) in self.layers.iter().enumerate() {
            if !layer.visible_prop.resolve(true, &self.properties) {
                continue;
            }
            let Some(base_tex) = state.textures.get(&layer.base_tex_path) else {
                continue;
            };

            let alpha = layer
                .alpha_prop
                .resolve(1.0, &self.properties)
                .clamp(0.0, 1.0);
            if alpha <= 0.001 {
                continue;
            }
            let color = layer
                .color_prop
                .resolve_color([1.0, 1.0, 1.0], &self.properties);

            // Compute layer parallax & world placement first so both effects (e.g. X-Ray)
            // and final quad compositing share the exact same world coordinates.
            let travel_x = (ortho_w * cover_hidden_x).max(ortho_w * 0.12 * parallax_amount);
            let travel_y = (ortho_h * cover_hidden_y).max(ortho_h * 0.12 * parallax_amount);
            let px_off = if parallax_on {
                -(self.pointer_smoothed[0] - 0.5)
                    * travel_x
                    * parallax_mouse
                    * layer.parallax_depth[0]
            } else {
                0.0
            };
            let py_off = if parallax_on {
                (self.pointer_smoothed[1] - 0.5)
                    * travel_y
                    * parallax_mouse
                    * layer.parallax_depth[1]
            } else {
                0.0
            };
            let layer_cx = layer.origin[0] + px_off + shake_x;
            let layer_cy = layer.origin[1] + py_off + shake_y;
            let layer_w = (layer.size[0] * layer.scale[0]).max(1.0);
            let layer_h = (layer.size[1] * layer.scale[1]).max(1.0);
            let layer_pointer_uv = [
                (pointer_world_x - layer_cx) / layer_w + 0.5,
                0.5 - (pointer_world_y - layer_cy) / layer_h,
            ];

            // Compute UV sub-rect (either spritesheet frame or image/texture ratio).
            let base_uv_rect = if let Some(frame) = layer.sprite_frames.get(layer.sprite_idx) {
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

            let active_effect_indices: Vec<usize> = (0..layer.effects.len())
                .filter(|&pi| {
                    layer.effects[pi]
                        .visible_prop
                        .resolve(true, &self.properties)
                        && state
                            .effect_pipelines
                            .get(&(li, pi))
                            .and_then(Option::as_ref)
                            .is_some()
                })
                .collect();

            // If this layer has compiled effect passes, run them through ping-pong FBOs.
            let (final_view, final_uv_rect, final_sampler): (
                &wgpu::TextureView,
                [f32; 4],
                &wgpu::Sampler,
            ) = if !active_effect_indices.is_empty() && quad_draw_slot + 1 < MAX_QUAD_DRAWS {
                // Seed ping_a with base texture.
                let seed_offset = (quad_draw_slot as u64) * QUAD_UBO_STRIDE;
                quad_draw_slot += 1;
                let seed_u = QuadUniforms {
                    mvp: [
                        [2.0, 0.0, 0.0, 0.0],
                        [0.0, 2.0, 0.0, 0.0],
                        [0.0, 0.0, 1.0, 0.0],
                        [0.0, 0.0, 0.0, 1.0],
                    ],
                    uv_rect: base_uv_rect,
                    color_alpha: [1.0, 1.0, 1.0, 1.0],
                };
                gpu.queue.write_buffer(
                    &state.quad_uniform_buf,
                    seed_offset,
                    bytemuck::bytes_of(&seed_u),
                );
                let seed_samp = if base_tex.nearest {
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
                                size: std::num::NonZeroU64::new(
                                    std::mem::size_of::<QuadUniforms>() as u64,
                                ),
                            }),
                        },
                        wgpu::BindGroupEntry {
                            binding: 1,
                            resource: wgpu::BindingResource::TextureView(&base_tex.view),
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
                    rp.set_pipeline(&state.quad_pipelines[&BlendKind::Opaque]);
                    rp.set_bind_group(0, &seed_bg, &[seed_offset as u32]);
                    rp.set_vertex_buffer(0, state.quad_vb.slice(..));
                    rp.set_index_buffer(state.quad_ib.slice(..), wgpu::IndexFormat::Uint16);
                    rp.draw_indexed(0..6, 0, 0..1);
                }

                // Ping-pong through each active compiled effect pass.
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

                    let (src_rt, dst_rt) = if src_is_a {
                        (&state.ping_a, &state.ping_b)
                    } else {
                        (&state.ping_b, &state.ping_a)
                    };

                    let mut tex_res = [[1.0f32; 4]; 8];
                    tex_res[0] = [
                        src_rt.width as f32,
                        src_rt.height as f32,
                        src_rt.width as f32,
                        src_rt.height as f32,
                    ];
                    for (slot, maybe_path) in pass.aux_textures.iter().enumerate().skip(1).take(7) {
                        if let Some(p) = maybe_path
                            && let Some(t) = state.textures.get(p)
                        {
                            tex_res[slot] = [
                                t.tex_width as f32,
                                t.tex_height as f32,
                                t.img_width as f32,
                                t.img_height as f32,
                            ];
                        }
                    }

                    if let Some(ubo) = &gpu_pass.uniform_buffer {
                        // `layer_pointer_uv` already maps screen cursor through Cover/Contain
                        // framing and live parallax directly into this layer's [0..1] UV space.
                        let packed = self.pack_effect_uniforms(
                            &pass.program.reflection,
                            &pass.constants,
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
                        let (tview, tsamp): (&wgpu::TextureView, &wgpu::Sampler) = if tb.slot == 0 {
                            (&src_rt.view, &state.sampler_linear_clamp)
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
                        let mut rp = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                            label: Some(&format!(
                                "vitrail-scene-effect-{}-{}",
                                layer.name, pass.shader_name
                            )),
                            color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                                view: &dst_rt.view,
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
                        rp.set_pipeline(&gpu_pass.pipeline);
                        rp.set_bind_group(0, &eff_bg, &[]);
                        rp.set_vertex_buffer(0, state.ndc_vb.slice(..));
                        rp.set_index_buffer(state.quad_ib.slice(..), wgpu::IndexFormat::Uint16);
                        rp.draw_indexed(0..6, 0, 0..1);
                    }

                    src_is_a = !src_is_a;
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
                )
            } else {
                let samp = if base_tex.nearest {
                    &state.sampler_nearest_clamp
                } else if base_tex.clamp_uvs {
                    &state.sampler_linear_clamp
                } else {
                    &state.sampler_linear_repeat
                };
                (&base_tex.view, base_uv_rect, samp)
            };

            // Composite layer onto scene_fbo at its orthographic transform.
            let mvp = ortho_quad_mvp(
                ortho_w,
                ortho_h,
                layer_cx,
                layer_cy,
                layer_w,
                layer_h,
                layer.angles_z_rad,
            );
            if quad_draw_slot >= MAX_QUAD_DRAWS {
                break;
            }
            let quad_offset = (quad_draw_slot as u64) * QUAD_UBO_STRIDE;
            quad_draw_slot += 1;

            let quad_u = QuadUniforms {
                mvp,
                uv_rect: final_uv_rect,
                color_alpha: [color[0], color[1], color[2], alpha],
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
                                std::mem::size_of::<QuadUniforms>() as u64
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
                let mut rp = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                    label: Some(&format!("vitrail-scene-layer-{}", layer.name)),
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
                let pipe = state
                    .quad_pipelines
                    .get(&layer.blend)
                    .unwrap_or(&state.quad_pipelines[&BlendKind::Translucent]);
                rp.set_pipeline(pipe);
                rp.set_bind_group(0, &bg, &[quad_offset as u32]);
                rp.set_vertex_buffer(0, state.quad_vb.slice(..));
                rp.set_index_buffer(state.quad_ib.slice(..), wgpu::IndexFormat::Uint16);
                rp.draw_indexed(0..6, 0, 0..1);
            }
        }

        // Step 4: Present scene_fbo onto swapchain view with configured fit framing & sRGB transfer.
        let present_u = PresentUniforms {
            surface_size: [surf_w, surf_h],
            scene_size: [ortho_w, ortho_h],
            fit_mode: self.fit.shader_id(),
            target_is_srgb: u32::from(format.is_srgb()),
            _pad0: 0,
            _pad1: 0,
        };
        gpu.queue.write_buffer(
            &state.present_uniform_buf,
            0,
            bytemuck::bytes_of(&present_u),
        );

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
