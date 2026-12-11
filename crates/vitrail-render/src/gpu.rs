use anyhow::{Context, Result};
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, Weak};
use tracing::{info, warn};

/// Returns freed heap arenas back to the OS under glibc on Linux so RSS drops
/// promptly after large wallpaper loads/switches instead of staying pinned.
pub fn trim_allocator_memory() {
    #[cfg(all(target_os = "linux", target_env = "gnu"))]
    {
        unsafe extern "C" {
            fn malloc_trim(pad: usize) -> std::ffi::c_int;
        }
        unsafe {
            let _ = malloc_trim(0);
        }
    }
}

/// Disables software/virtual Vulkan ICDs (`lvp`/lavapipe, `dzn`, `gfxstream`)
/// when a hardware Vulkan ICD is present and the user has not explicitly set
/// `VK_LOADER_DRIVERS_DISABLE`. Prevents the Vulkan loader from mapping
/// `libLLVM.so`, `libgallium`, and software drivers (~38 MiB `RssFile`) into
/// `vitraild` on every startup.
///
/// Must be called early in `main()` before spawning worker threads or creating
/// `wgpu::Instance`.
pub fn configure_vulkan_loader_env() {
    if std::env::var_os("VK_LOADER_DRIVERS_DISABLE").is_some() {
        return;
    }
    let icd_dirs = [
        "/run/opengl-driver/share/vulkan/icd.d",
        "/usr/share/vulkan/icd.d",
    ];
    let mut has_hw_icd = false;
    for dir in icd_dirs {
        let Ok(entries) = std::fs::read_dir(dir) else {
            continue;
        };
        for entry in entries.flatten() {
            let name = entry.file_name().to_string_lossy().to_ascii_lowercase();
            if !name.ends_with(".json") {
                continue;
            }
            let is_sw = name.contains("lvp")
                || name.contains("dzn")
                || name.contains("gfxstream")
                || name.contains("virtio")
                || name.contains("swiftshader");
            if !is_sw {
                has_hw_icd = true;
                break;
            }
        }
        if has_hw_icd {
            break;
        }
    }
    if has_hw_icd {
        // SAFETY: Called single-threaded at process startup before spawning threads.
        unsafe {
            std::env::set_var("VK_LOADER_DRIVERS_DISABLE", "*lvp*,*dzn*,*gfxstream*");
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
struct SceneTextureCacheKey {
    scene_path: PathBuf,
    vpath: String,
    max_dim: u32,
    mipmaps: bool,
}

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
    scene_textures: Mutex<HashMap<SceneTextureCacheKey, Weak<SharedGpuTexture>>>,
}

impl GpuContext {
    pub fn get_cached_scene_texture(
        &self,
        scene_path: &Path,
        vpath: &str,
        max_dim: u32,
        mipmaps: bool,
    ) -> Option<Arc<SharedGpuTexture>> {
        let guard = self.scene_textures.lock().ok()?;
        guard
            .get(&SceneTextureCacheKey {
                scene_path: scene_path.to_path_buf(),
                vpath: vpath.to_string(),
                max_dim,
                mipmaps,
            })
            .and_then(Weak::upgrade)
    }

    pub fn cache_scene_texture(
        &self,
        scene_path: PathBuf,
        vpath: String,
        max_dim: u32,
        mipmaps: bool,
        tex: &Arc<SharedGpuTexture>,
    ) {
        if let Ok(mut guard) = self.scene_textures.lock() {
            if guard.len() > 256 {
                guard.retain(|_, weak| weak.strong_count() > 0);
            }
            guard.insert(
                SceneTextureCacheKey {
                    scene_path,
                    vpath,
                    max_dim,
                    mipmaps,
                },
                Arc::downgrade(tex),
            );
        }
    }

    /// Drops expired `Weak` entries from the GPU scene texture cache.
    pub fn prune_dead_caches(&self) {
        if let Ok(mut guard) = self.scene_textures.lock() {
            guard.retain(|_, weak| weak.strong_count() > 0);
        }
    }

    pub fn new(compatible_surface: Option<&wgpu::Surface<'_>>) -> Result<Self> {
        // Prefer Vulkan-only first so `wgpu` does not initialize EGL/GLX and map
        // ~24 MiB of unused GL/EGL driver libraries into `RssFile`. Fall back to GL
        // only when no Vulkan adapter is available.
        let vk_instance = wgpu::Instance::new(wgpu::InstanceDescriptor {
            backends: wgpu::Backends::VULKAN,
            ..wgpu::InstanceDescriptor::new_without_display_handle()
        });
        match Self::from_instance(vk_instance, compatible_surface) {
            Ok(ctx) => Ok(ctx),
            Err(vk_err) => {
                warn!(%vk_err, "Vulkan adapter unavailable; falling back to OpenGL/GLES");
                let gl_instance = wgpu::Instance::new(wgpu::InstanceDescriptor {
                    backends: wgpu::Backends::GL,
                    ..wgpu::InstanceDescriptor::new_without_display_handle()
                });
                Self::from_instance(gl_instance, compatible_surface)
            }
        }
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
