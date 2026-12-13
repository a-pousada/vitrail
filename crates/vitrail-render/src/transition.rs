use crate::GpuContext;
use bytemuck::{Pod, Zeroable};
use std::sync::Arc;
use std::time::{Duration, Instant};
use vitrail_proto::{TransitionConfig, TransitionEasing, TransitionKind};

const SHADER_CROSSFADE: &str = include_str!("shaders/transitions/crossfade.wgsl");
const SHADER_WIPE: &str = include_str!("shaders/transitions/wipe.wgsl");
const SHADER_RIPPLE: &str = include_str!("shaders/transitions/ripple.wgsl");
const SHADER_VITRAIL_PRISM: &str = include_str!("shaders/transitions/vitrail_prism.wgsl");
const SHADER_INK_DRAW: &str = include_str!("shaders/transitions/ink_draw.wgsl");
const SHADER_SPINNING_SLATS: &str = include_str!("shaders/transitions/spinning_slats.wgsl");
const SHADER_TILE_RELAY: &str = include_str!("shaders/transitions/tile_relay.wgsl");
const SHADER_GLITCH: &str = include_str!("shaders/transitions/glitch.wgsl");
const SHADER_SAND_FLOW: &str = include_str!("shaders/transitions/sand_flow.wgsl");

/// Maximum time to wait for a destination `VideoWallpaper` to emit its initial keyframe
/// before starting the transition clock anyway (prevents stalling on broken streams).
const MAX_FIRST_FRAME_WAIT: Duration = Duration::from_millis(250);

#[repr(C)]
#[derive(Debug, Clone, Copy, Pod, Zeroable)]
pub struct TransitionUniforms {
    pub resolution: [f32; 2],
    pub origin: [f32; 2],
    pub progress: f32,
    pub raw_progress: f32,
    pub angle: f32,
    pub seed: f32,
    pub aspect: f32,
    pub preview_tint: f32,
    pub grid_cols: u32,
    pub grid_rows: u32,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum TransitionShaderKey {
    Crossfade,
    Wipe,
    Ripple,
    VitrailPrism,
    InkDraw,
    SpinningSlats,
    TileRelay,
    Glitch,
    SandFlow,
}

impl TransitionShaderKey {
    pub fn from_kind(kind: TransitionKind) -> Option<Self> {
        match kind {
            TransitionKind::Crossfade => Some(Self::Crossfade),
            TransitionKind::Wipe => Some(Self::Wipe),
            TransitionKind::Ripple => Some(Self::Ripple),
            TransitionKind::VitrailPrism => Some(Self::VitrailPrism),
            TransitionKind::InkDraw => Some(Self::InkDraw),
            TransitionKind::SpinningSlats => Some(Self::SpinningSlats),
            TransitionKind::TileRelay => Some(Self::TileRelay),
            TransitionKind::Glitch => Some(Self::Glitch),
            TransitionKind::SandFlow => Some(Self::SandFlow),
            TransitionKind::None | TransitionKind::Random => None,
        }
    }

    pub fn wgsl_source(self) -> &'static str {
        match self {
            Self::Crossfade => SHADER_CROSSFADE,
            Self::Wipe => SHADER_WIPE,
            Self::Ripple => SHADER_RIPPLE,
            Self::VitrailPrism => SHADER_VITRAIL_PRISM,
            Self::InkDraw => SHADER_INK_DRAW,
            Self::SpinningSlats => SHADER_SPINNING_SLATS,
            Self::TileRelay => SHADER_TILE_RELAY,
            Self::Glitch => SHADER_GLITCH,
            Self::SandFlow => SHADER_SAND_FLOW,
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Crossfade => "crossfade",
            Self::Wipe => "wipe",
            Self::Ripple => "ripple",
            Self::VitrailPrism => "vitrail-prism",
            Self::InkDraw => "ink-draw",
            Self::SpinningSlats => "spinning-slats",
            Self::TileRelay => "tile-relay",
            Self::Glitch => "glitch",
            Self::SandFlow => "sand-flow",
        }
    }
}

pub struct SharedTransitionPipeline {
    pub primary_pipeline: wgpu::RenderPipeline,
    pub grain_pipeline: Option<wgpu::RenderPipeline>,
    pub bind_group_layout: wgpu::BindGroupLayout,
    pub sampler: wgpu::Sampler,
}

fn build_transition_pipeline(
    gpu: &GpuContext,
    key: TransitionShaderKey,
    format: wgpu::TextureFormat,
) -> SharedTransitionPipeline {
    let label = key.label();
    let shader = gpu
        .device
        .create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some(&format!("vitrail-transition-{label}")),
            source: wgpu::ShaderSource::Wgsl(key.wgsl_source().into()),
        });

    let bind_group_layout = gpu
        .device
        .create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some(&format!("vitrail-transition-bgl-{label}")),
            entries: &[
                wgpu::BindGroupLayoutEntry {
                    binding: 0,
                    visibility: wgpu::ShaderStages::VERTEX | wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Buffer {
                        ty: wgpu::BufferBindingType::Uniform,
                        has_dynamic_offset: false,
                        min_binding_size: None,
                    },
                    count: None,
                },
                wgpu::BindGroupLayoutEntry {
                    binding: 1,
                    // VERTEX | FRAGMENT so SandFlow's instanced vertex shader can sample from_tex.
                    visibility: wgpu::ShaderStages::VERTEX | wgpu::ShaderStages::FRAGMENT,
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
                    ty: wgpu::BindingType::Texture {
                        sample_type: wgpu::TextureSampleType::Float { filterable: true },
                        view_dimension: wgpu::TextureViewDimension::D2,
                        multisampled: false,
                    },
                    count: None,
                },
                wgpu::BindGroupLayoutEntry {
                    binding: 3,
                    visibility: wgpu::ShaderStages::VERTEX | wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Filtering),
                    count: None,
                },
            ],
        });

    let pipeline_layout = gpu
        .device
        .create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some(&format!("vitrail-transition-layout-{label}")),
            bind_group_layouts: &[Some(&bind_group_layout)],
            immediate_size: 0,
        });

    let sampler = gpu.device.create_sampler(&wgpu::SamplerDescriptor {
        label: Some("vitrail-transition-sampler"),
        address_mode_u: wgpu::AddressMode::ClampToEdge,
        address_mode_v: wgpu::AddressMode::ClampToEdge,
        address_mode_w: wgpu::AddressMode::ClampToEdge,
        mag_filter: wgpu::FilterMode::Linear,
        min_filter: wgpu::FilterMode::Linear,
        mipmap_filter: wgpu::MipmapFilterMode::Nearest,
        ..Default::default()
    });

    let (vs_entry, fs_entry) = if key == TransitionShaderKey::SandFlow {
        ("vs_base", "fs_base")
    } else {
        ("vs_main", "fs_main")
    };

    let primary_pipeline = gpu
        .device
        .create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: Some(&format!("vitrail-transition-pipe-{label}")),
            layout: Some(&pipeline_layout),
            vertex: wgpu::VertexState {
                module: &shader,
                entry_point: Some(vs_entry),
                buffers: &[],
                compilation_options: wgpu::PipelineCompilationOptions::default(),
            },
            fragment: Some(wgpu::FragmentState {
                module: &shader,
                entry_point: Some(fs_entry),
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
        });

    let grain_pipeline = if key == TransitionShaderKey::SandFlow {
        Some(
            gpu.device
                .create_render_pipeline(&wgpu::RenderPipelineDescriptor {
                    label: Some("vitrail-transition-pipe-sand-grains"),
                    layout: Some(&pipeline_layout),
                    vertex: wgpu::VertexState {
                        module: &shader,
                        entry_point: Some("vs_grain"),
                        buffers: &[],
                        compilation_options: wgpu::PipelineCompilationOptions::default(),
                    },
                    fragment: Some(wgpu::FragmentState {
                        module: &shader,
                        entry_point: Some("fs_grain"),
                        targets: &[Some(wgpu::ColorTargetState {
                            format,
                            blend: Some(wgpu::BlendState::ALPHA_BLENDING),
                            write_mask: wgpu::ColorWrites::ALL,
                        })],
                        compilation_options: wgpu::PipelineCompilationOptions::default(),
                    }),
                    primitive: wgpu::PrimitiveState::default(),
                    depth_stencil: None,
                    multisample: wgpu::MultisampleState::default(),
                    multiview_mask: None,
                    cache: None,
                }),
        )
    } else {
        None
    };

    SharedTransitionPipeline {
        primary_pipeline,
        grain_pipeline,
        bind_group_layout,
        sampler,
    }
}

/// Allocates a temporary offscreen texture matching the output swapchain's exact format
/// so every `WallpaperInstance` renders into it with zero pipeline recompilation and zero gamma shift.
pub fn create_transition_texture(
    gpu: &GpuContext,
    label: &str,
    size: [u32; 2],
    format: wgpu::TextureFormat,
) -> (wgpu::Texture, wgpu::TextureView) {
    let texture = gpu.device.create_texture(&wgpu::TextureDescriptor {
        label: Some(label),
        size: wgpu::Extent3d {
            width: size[0].max(1),
            height: size[1].max(1),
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
    (texture, view)
}

fn compute_sand_grid(size: [u32; 2]) -> (u32, u32) {
    let w = size[0].max(1);
    let h = size[1].max(1);
    let cols = (w / 8).clamp(100, 240);
    let rows = (h / 8).clamp(56, 135);
    (cols, rows)
}

/// Per-output transient GPU state for an in-flight wallpaper transition.
/// Dropped completely once `progress >= 1.0`, leaving 0 extra VRAM retained at idle.
pub struct ActiveTransition {
    kind: TransitionKind,
    easing: TransitionEasing,
    duration: Duration,
    created_at: Instant,
    started_at: Option<Instant>,
    origin: [f32; 2],
    angle_rad: f32,
    seed: f32,
    preview_mode: bool,
    size: [u32; 2],
    format: wgpu::TextureFormat,
    _from_tex: wgpu::Texture,
    _from_view: wgpu::TextureView,
    _to_tex: wgpu::Texture,
    to_view: wgpu::TextureView,
    uniform_buffer: wgpu::Buffer,
    bind_group: wgpu::BindGroup,
    pipeline: Arc<SharedTransitionPipeline>,
    grid_cols: u32,
    grid_rows: u32,
}

impl ActiveTransition {
    #[allow(clippy::too_many_arguments)]
    pub fn new(
        gpu: &GpuContext,
        from_tex: wgpu::Texture,
        from_view: wgpu::TextureView,
        format: wgpu::TextureFormat,
        size: [u32; 2],
        resolved_kind: TransitionKind,
        config: &TransitionConfig,
        origin: [f32; 2],
        seed: f32,
        preview_mode: bool,
    ) -> Option<Self> {
        let shader_key = TransitionShaderKey::from_kind(resolved_kind)?;
        let pipeline = if let Some(cached) = gpu.get_cached_transition_pipeline(shader_key, format)
        {
            cached
        } else {
            let built = Arc::new(build_transition_pipeline(gpu, shader_key, format));
            gpu.cache_transition_pipeline(shader_key, format, &built);
            built
        };

        let (to_tex, to_view) =
            create_transition_texture(gpu, "vitrail-transition-to", size, format);

        let (grid_cols, grid_rows) = compute_sand_grid(size);
        let initial_uniforms = TransitionUniforms {
            resolution: [size[0].max(1) as f32, size[1].max(1) as f32],
            origin: [origin[0].clamp(0.0, 1.0), origin[1].clamp(0.0, 1.0)],
            progress: 0.0,
            raw_progress: 0.0,
            angle: config.angle_deg.to_radians(),
            seed,
            aspect: size[0].max(1) as f32 / size[1].max(1) as f32,
            preview_tint: if preview_mode { 1.0 } else { 0.0 },
            grid_cols,
            grid_rows,
        };

        let uniform_buffer = gpu.device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("vitrail-transition-ubo"),
            size: std::mem::size_of::<TransitionUniforms>() as u64,
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        gpu.queue
            .write_buffer(&uniform_buffer, 0, bytemuck::bytes_of(&initial_uniforms));

        let bind_group = gpu.device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("vitrail-transition-bg"),
            layout: &pipeline.bind_group_layout,
            entries: &[
                wgpu::BindGroupEntry {
                    binding: 0,
                    resource: uniform_buffer.as_entire_binding(),
                },
                wgpu::BindGroupEntry {
                    binding: 1,
                    resource: wgpu::BindingResource::TextureView(&from_view),
                },
                wgpu::BindGroupEntry {
                    binding: 2,
                    resource: wgpu::BindingResource::TextureView(&to_view),
                },
                wgpu::BindGroupEntry {
                    binding: 3,
                    resource: wgpu::BindingResource::Sampler(&pipeline.sampler),
                },
            ],
        });

        Some(Self {
            kind: resolved_kind,
            easing: config.easing,
            duration: Duration::from_millis(config.duration_ms.max(1) as u64),
            created_at: Instant::now(),
            started_at: None,
            origin: [origin[0].clamp(0.0, 1.0), origin[1].clamp(0.0, 1.0)],
            angle_rad: config.angle_deg.to_radians(),
            seed,
            preview_mode,
            size,
            format,
            _from_tex: from_tex,
            _from_view: from_view,
            _to_tex: to_tex,
            to_view,
            uniform_buffer,
            bind_group,
            pipeline,
            grid_cols,
            grid_rows,
        })
    }

    pub fn kind(&self) -> TransitionKind {
        self.kind
    }

    pub fn to_view(&self) -> &wgpu::TextureView {
        &self.to_view
    }

    pub fn matches_surface(&self, size: [u32; 2], format: wgpu::TextureFormat) -> bool {
        self.size == size && self.format == format
    }

    /// Starts the transition clock once the destination wallpaper has successfully
    /// completed its first GPU render (including cold 4K scene `ensure_gpu()` and
    /// initial keyframe decode on video streams, bounded by `MAX_FIRST_FRAME_WAIT`).
    pub fn mark_destination_rendered(&mut self, dest_has_initial_frame: bool, now: Instant) {
        if self.started_at.is_none()
            && (dest_has_initial_frame
                || now.saturating_duration_since(self.created_at) >= MAX_FIRST_FRAME_WAIT)
        {
            self.started_at = Some(now);
        }
    }

    pub fn raw_progress(&self, now: Instant) -> f32 {
        let Some(started) = self.started_at else {
            return 0.0;
        };
        let elapsed = now.saturating_duration_since(started).as_secs_f32();
        let dur = self.duration.as_secs_f32().max(0.001);
        (elapsed / dur).clamp(0.0, 1.0)
    }

    pub fn is_finished(&self, now: Instant) -> bool {
        self.started_at.is_some() && self.raw_progress(now) >= 1.0
    }

    /// Composites `(from_tex, to_tex)` into `target_view` and submits immediately on `gpu.queue`.
    pub fn render_composite(
        &self,
        gpu: &GpuContext,
        target_view: &wgpu::TextureView,
        now: Instant,
    ) {
        let raw = self.raw_progress(now);
        let eased = self.easing.apply(raw);
        let uniforms = TransitionUniforms {
            resolution: [self.size[0].max(1) as f32, self.size[1].max(1) as f32],
            origin: self.origin,
            progress: eased,
            raw_progress: raw,
            angle: self.angle_rad,
            seed: self.seed,
            aspect: self.size[0].max(1) as f32 / self.size[1].max(1) as f32,
            preview_tint: if self.preview_mode { 1.0 } else { 0.0 },
            grid_cols: self.grid_cols,
            grid_rows: self.grid_rows,
        };
        gpu.queue
            .write_buffer(&self.uniform_buffer, 0, bytemuck::bytes_of(&uniforms));

        let mut encoder = gpu
            .device
            .create_command_encoder(&wgpu::CommandEncoderDescriptor {
                label: Some("vitrail-transition-encoder"),
            });

        {
            let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("vitrail-transition-pass"),
                color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                    view: target_view,
                    depth_slice: None,
                    resolve_target: None,
                    ops: wgpu::Operations {
                        load: wgpu::LoadOp::Clear(wgpu::Color::BLACK),
                        store: wgpu::StoreOp::Store,
                    },
                })],
                depth_stencil_attachment: None,
                timestamp_writes: None,
                occlusion_query_set: None,
                multiview_mask: None,
            });
            pass.set_pipeline(&self.pipeline.primary_pipeline);
            pass.set_bind_group(0, &self.bind_group, &[]);
            pass.draw(0..3, 0..1);
        }

        if let Some(grain_pipe) = &self.pipeline.grain_pipeline {
            let instance_count = self.grid_cols.saturating_mul(self.grid_rows);
            if instance_count > 0 {
                let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                    label: Some("vitrail-transition-sand-grains-pass"),
                    color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                        view: target_view,
                        depth_slice: None,
                        resolve_target: None,
                        ops: wgpu::Operations {
                            load: wgpu::LoadOp::Load,
                            store: wgpu::StoreOp::Store,
                        },
                    })],
                    depth_stencil_attachment: None,
                    timestamp_writes: None,
                    occlusion_query_set: None,
                    multiview_mask: None,
                });
                pass.set_pipeline(grain_pipe);
                pass.set_bind_group(0, &self.bind_group, &[]);
                pass.draw(0..6, 0..instance_count);
            }
        }

        gpu.queue.submit(std::iter::once(encoder.finish()));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn transition_uniforms_layout_is_16_byte_aligned() {
        assert_eq!(std::mem::size_of::<TransitionUniforms>(), 48);
        assert_eq!(std::mem::size_of::<TransitionUniforms>() % 16, 0);
    }

    #[test]
    fn all_transition_wgsl_shaders_parse_and_validate_with_naga() {
        let mut validator = naga::valid::Validator::new(
            naga::valid::ValidationFlags::all(),
            naga::valid::Capabilities::all(),
        );
        for kind in TransitionKind::ANIMATED_EFFECTS {
            let key = TransitionShaderKey::from_kind(kind).expect("shader key for animated effect");
            let module = naga::front::wgsl::parse_str(key.wgsl_source())
                .unwrap_or_else(|err| panic!("WGSL parse failed for {}: {err}", key.label()));
            validator
                .validate(&module)
                .unwrap_or_else(|err| panic!("Naga validation failed for {}: {err}", key.label()));
        }
    }
}
