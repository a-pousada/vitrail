use crate::{GpuContext, WallpaperInstance};
use anyhow::Result;
use bytemuck::{Pod, Zeroable};
use std::time::Duration;
use vitrail_proto::{ProceduralPreset, WallpaperSpec};

pub const PROCEDURAL_WGSL: &str = include_str!("shaders/procedural.wgsl");

#[repr(C)]
#[derive(Debug, Clone, Copy, Pod, Zeroable)]
pub struct ProceduralUniforms {
    pub resolution: [f32; 2],
    pub time: f32,
    pub preset_id: u32,
    pub pointer: [f32; 2],
    pub parallax_strength: f32,
    pub intensity: f32,
    pub primary_color: [f32; 4],
    pub accent_color: [f32; 4],
}

struct PipelineCache {
    format: wgpu::TextureFormat,
    pipeline: wgpu::RenderPipeline,
    uniform_buffer: wgpu::Buffer,
    bind_group: wgpu::BindGroup,
}

pub struct ProceduralWallpaper {
    preset: ProceduralPreset,
    speed: f32,
    parallax: bool,
    intensity: f32,
    primary_color: [f32; 3],
    accent_color: [f32; 3],
    elapsed_secs: f32,
    current_pointer: [f32; 2],
    pipeline: Option<PipelineCache>,
}

impl ProceduralWallpaper {
    pub fn from_spec(spec: &WallpaperSpec) -> Self {
        let mut instance = Self {
            preset: ProceduralPreset::StainedGlass,
            speed: 1.0,
            parallax: true,
            intensity: 1.0,
            primary_color: [0.14, 0.36, 0.78],
            accent_color: [0.95, 0.62, 0.18],
            elapsed_secs: 0.0,
            current_pointer: [0.5, 0.5],
            pipeline: None,
        };
        instance.apply_spec(spec);
        instance
    }

    fn ensure_pipeline(&mut self, gpu: &GpuContext, format: wgpu::TextureFormat) -> &PipelineCache {
        let needs_build = match &self.pipeline {
            Some(cache) => cache.format != format,
            None => true,
        };

        if needs_build {
            let shader = gpu
                .device
                .create_shader_module(wgpu::ShaderModuleDescriptor {
                    label: Some("vitrail-procedural-shader"),
                    source: wgpu::ShaderSource::Wgsl(PROCEDURAL_WGSL.into()),
                });

            let uniform_buffer = gpu.device.create_buffer(&wgpu::BufferDescriptor {
                label: Some("vitrail-procedural-uniforms"),
                size: std::mem::size_of::<ProceduralUniforms>() as u64,
                usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
                mapped_at_creation: false,
            });

            let bind_group_layout =
                gpu.device
                    .create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
                        label: Some("vitrail-procedural-bgl"),
                        entries: &[wgpu::BindGroupLayoutEntry {
                            binding: 0,
                            visibility: wgpu::ShaderStages::FRAGMENT,
                            ty: wgpu::BindingType::Buffer {
                                ty: wgpu::BufferBindingType::Uniform,
                                has_dynamic_offset: false,
                                min_binding_size: None,
                            },
                            count: None,
                        }],
                    });

            let bind_group = gpu.device.create_bind_group(&wgpu::BindGroupDescriptor {
                label: Some("vitrail-procedural-bg"),
                layout: &bind_group_layout,
                entries: &[wgpu::BindGroupEntry {
                    binding: 0,
                    resource: uniform_buffer.as_entire_binding(),
                }],
            });

            let pipeline_layout =
                gpu.device
                    .create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
                        label: Some("vitrail-procedural-layout"),
                        bind_group_layouts: &[Some(&bind_group_layout)],
                        immediate_size: 0,
                    });

            let pipeline = gpu
                .device
                .create_render_pipeline(&wgpu::RenderPipelineDescriptor {
                    label: Some("vitrail-procedural-pipeline"),
                    layout: Some(&pipeline_layout),
                    vertex: wgpu::VertexState {
                        module: &shader,
                        entry_point: Some("vs_main"),
                        buffers: &[],
                        compilation_options: wgpu::PipelineCompilationOptions::default(),
                    },
                    fragment: Some(wgpu::FragmentState {
                        module: &shader,
                        entry_point: Some("fs_main"),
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

            self.pipeline = Some(PipelineCache {
                format,
                pipeline,
                uniform_buffer,
                bind_group,
            });
        }

        self.pipeline.as_ref().expect("pipeline initialized")
    }
}

impl WallpaperInstance for ProceduralWallpaper {
    fn needs_pointer(&self) -> bool {
        self.parallax
    }

    fn apply_spec(&mut self, spec: &WallpaperSpec) {
        if let WallpaperSpec::Procedural {
            preset,
            speed,
            parallax,
            intensity,
            primary_color,
            accent_color,
        } = spec
        {
            self.preset = *preset;
            self.speed = *speed;
            self.parallax = *parallax;
            self.intensity = *intensity;
            self.primary_color = *primary_color;
            self.accent_color = *accent_color;
        }
    }

    fn update(&mut self, dt: Duration, target_pointer: [f32; 2]) {
        let dt_secs = dt.as_secs_f32().min(0.1);
        self.elapsed_secs = (self.elapsed_secs + dt_secs * self.speed) % 100_000.0;

        let alpha = 1.0 - (-dt_secs * 10.0).exp();
        let target = if self.parallax {
            target_pointer
        } else {
            [0.5, 0.5]
        };
        self.current_pointer[0] += (target[0] - self.current_pointer[0]) * alpha;
        self.current_pointer[1] += (target[1] - self.current_pointer[1]) * alpha;
    }

    fn render(
        &mut self,
        gpu: &GpuContext,
        view: &wgpu::TextureView,
        format: wgpu::TextureFormat,
        physical_size: [u32; 2],
    ) -> Result<()> {
        let uniforms = ProceduralUniforms {
            resolution: [
                physical_size[0].max(1) as f32,
                physical_size[1].max(1) as f32,
            ],
            time: self.elapsed_secs,
            preset_id: self.preset.shader_id(),
            pointer: self.current_pointer,
            parallax_strength: if self.parallax { 1.0 } else { 0.0 },
            intensity: self.intensity,
            primary_color: [
                self.primary_color[0],
                self.primary_color[1],
                self.primary_color[2],
                1.0,
            ],
            accent_color: [
                self.accent_color[0],
                self.accent_color[1],
                self.accent_color[2],
                1.0,
            ],
        };

        let cache = self.ensure_pipeline(gpu, format);
        gpu.queue
            .write_buffer(&cache.uniform_buffer, 0, bytemuck::bytes_of(&uniforms));

        let mut encoder = gpu
            .device
            .create_command_encoder(&wgpu::CommandEncoderDescriptor {
                label: Some("vitrail-frame-encoder"),
            });

        {
            let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("vitrail-procedural-pass"),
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
                timestamp_writes: None,
                occlusion_query_set: None,
                multiview_mask: None,
            });
            pass.set_pipeline(&cache.pipeline);
            pass.set_bind_group(0, &cache.bind_group, &[]);
            pass.draw(0..3, 0..1);
        }

        gpu.queue.submit(std::iter::once(encoder.finish()));
        Ok(())
    }

    fn release_gpu_resources(&mut self) {
        self.pipeline = None;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn uniforms_match_wgsl_std140_size() {
        assert_eq!(std::mem::size_of::<ProceduralUniforms>(), 64);
        assert_eq!(std::mem::align_of::<ProceduralUniforms>(), 4);
    }

    #[test]
    fn pointer_tracking_reflects_parallax_flag() {
        let mut wp = ProceduralWallpaper::from_spec(&WallpaperSpec::default());
        assert!(wp.needs_pointer());

        wp.apply_spec(&WallpaperSpec::Procedural {
            preset: ProceduralPreset::MinimalGradient,
            speed: 0.5,
            parallax: false,
            intensity: 1.0,
            primary_color: [0.1, 0.2, 0.3],
            accent_color: [0.4, 0.5, 0.6],
        });
        assert!(!wp.needs_pointer());
    }

    #[test]
    fn pointer_interpolation_converges_smoothly() {
        let mut wp = ProceduralWallpaper::from_spec(&WallpaperSpec::default());
        for _ in 0..60 {
            wp.update(Duration::from_millis(16), [0.9, 0.2]);
        }
        assert!((wp.current_pointer[0] - 0.9).abs() < 0.02);
        assert!((wp.current_pointer[1] - 0.2).abs() < 0.02);
    }
}
