use anyhow::{Context, Result};
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, Weak};
use tracing::info;

pub struct SharedGpuTexture {
    pub texture: wgpu::Texture,
    pub view: wgpu::TextureView,
    pub extra_views: Vec<wgpu::TextureView>,
    pub tex_width: u32,
    pub tex_height: u32,
    pub img_width: u32,
    pub img_height: u32,
    pub tex0_format: u32,
    pub clamp_uvs: bool,
    pub nearest: bool,
}

pub struct GpuContext {
    pub instance: wgpu::Instance,
    pub adapter: wgpu::Adapter,
    pub device: wgpu::Device,
    pub queue: wgpu::Queue,
    pub supports_bc_compression: bool,
    scene_textures: Mutex<HashMap<(PathBuf, String), Weak<SharedGpuTexture>>>,
}

impl GpuContext {
    pub fn get_cached_scene_texture(
        &self,
        scene_path: &Path,
        vpath: &str,
    ) -> Option<Arc<SharedGpuTexture>> {
        let guard = self.scene_textures.lock().ok()?;
        guard
            .get(&(scene_path.to_path_buf(), vpath.to_string()))
            .and_then(Weak::upgrade)
    }

    pub fn cache_scene_texture(
        &self,
        scene_path: PathBuf,
        vpath: String,
        tex: &Arc<SharedGpuTexture>,
    ) {
        if let Ok(mut guard) = self.scene_textures.lock() {
            if guard.len() > 256 {
                guard.retain(|_, weak| weak.strong_count() > 0);
            }
            guard.insert((scene_path, vpath), Arc::downgrade(tex));
        }
    }

    pub fn new(compatible_surface: Option<&wgpu::Surface<'_>>) -> Result<Self> {
        let instance = wgpu::Instance::new(wgpu::InstanceDescriptor {
            backends: wgpu::Backends::VULKAN | wgpu::Backends::GL,
            ..wgpu::InstanceDescriptor::new_without_display_handle()
        });

        Self::from_instance(instance, compatible_surface)
    }

    pub fn from_instance(
        instance: wgpu::Instance,
        compatible_surface: Option<&wgpu::Surface<'_>>,
    ) -> Result<Self> {
        let power_preference =
            wgpu::PowerPreference::from_env().unwrap_or(wgpu::PowerPreference::HighPerformance);
        let adapter = pollster::block_on(instance.request_adapter(&wgpu::RequestAdapterOptions {
            power_preference,
            compatible_surface,
            force_fallback_adapter: false,
            apply_limit_buckets: false,
        }))
        .context("requesting Vulkan/GLES wgpu adapter")?;

        let adapter_info = adapter.get_info();
        let supports_bc_compression = adapter
            .features()
            .contains(wgpu::Features::TEXTURE_COMPRESSION_BC);

        let mut required_features = wgpu::Features::empty();
        if supports_bc_compression {
            required_features |= wgpu::Features::TEXTURE_COMPRESSION_BC;
        }

        let (device, queue) = pollster::block_on(adapter.request_device(&wgpu::DeviceDescriptor {
            label: Some("vitrail-gpu-device"),
            required_features,
            required_limits: wgpu::Limits::default(),
            experimental_features: wgpu::ExperimentalFeatures::disabled(),
            memory_hints: wgpu::MemoryHints::MemoryUsage,
            trace: wgpu::Trace::Off,
        }))
        .context("creating wgpu device")?;

        info!(
            adapter = %adapter_info.name,
            backend = ?adapter_info.backend,
            driver = %adapter_info.driver,
            bc_compression = supports_bc_compression,
            "initialized Vitrail GPU context"
        );

        Ok(Self {
            instance,
            adapter,
            device,
            queue,
            supports_bc_compression,
            scene_textures: Mutex::new(HashMap::new()),
        })
    }
}
