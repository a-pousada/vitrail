use crate::bc3_compress::Bc3GpuEncoder;
use crate::transition::{SharedTransitionPipeline, TransitionShaderKey};
use crate::vk_video::{VulkanVideoBridge, try_open_shared_vulkan_video_device};
use anyhow::{Context, Result};
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, OnceLock, Weak};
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

/// Computes the updated `VK_LOADER_DRIVERS_DISABLE` value while preserving any
/// user-configured patterns (appending missing entries instead of overwriting).
pub(crate) fn compute_vulkan_drivers_disable(
    existing: Option<&str>,
    has_hw_icd: bool,
    disable_nouveau: bool,
    disable_radeon: bool,
) -> Option<String> {
    if !has_hw_icd && !disable_nouveau && !disable_radeon {
        return None;
    }
    let mut entries: Vec<String> = existing
        .unwrap_or("")
        .split(',')
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToOwned::to_owned)
        .collect();
    let mut changed = false;
    let mut push_unique = |pat: &str| {
        if !entries.iter().any(|e| e.eq_ignore_ascii_case(pat)) {
            entries.push(pat.to_string());
            changed = true;
        }
    };
    if has_hw_icd {
        push_unique("*lvp*");
        push_unique("*dzn*");
        push_unique("*gfxstream*");
    }
    if disable_nouveau {
        push_unique("*nouveau*");
    }
    if disable_radeon {
        push_unique("*radeon*");
    }
    if changed {
        Some(entries.join(","))
    } else {
        None
    }
}

/// Scans `/sys/class/drm/renderD*/device/vendor` to detect present PCI GPU vendors.
/// Returns `(has_any_render_node, has_amd_gpu)`.
fn detect_drm_render_vendors() -> (bool, bool) {
    let Ok(entries) = std::fs::read_dir("/sys/class/drm") else {
        return (false, false);
    };
    let mut has_any = false;
    let mut has_amd = false;
    for entry in entries.flatten() {
        let name = entry.file_name();
        let name_str = name.to_string_lossy();
        if !name_str.starts_with("renderD") {
            continue;
        }
        let vendor_path = entry.path().join("device/vendor");
        if let Ok(raw) = std::fs::read_to_string(vendor_path) {
            let v = raw.trim().to_ascii_lowercase();
            if !v.is_empty() {
                has_any = true;
                if v == "0x1002" {
                    has_amd = true;
                }
            }
        }
    }
    (has_any, has_amd)
}

/// Disables software/virtual Vulkan ICDs (`lvp`/lavapipe, `dzn`, `gfxstream`)
/// when a hardware Vulkan ICD is present, disables `*nouveau*` strictly when
/// the proprietary NVIDIA kernel module (`/sys/module/nvidia`) and `nvidia_icd.json`
/// are active while `/sys/module/nouveau` is absent, and disables `*radeon*`
/// (which links `libLLVM.so`, ~26 MiB RSS) strictly when hardware DRM render nodes
/// exist and none belong to PCI vendor `0x1002` (AMD).
///
/// Preserves any existing `VK_LOADER_DRIVERS_DISABLE` entries by appending rather
/// than overwriting, and never interferes with AMD RADV, Intel ANV, Mesa NVK, or
/// Optimus/hybrid setups.
///
/// Must be called early in `main()` before spawning worker threads or creating
/// `wgpu::Instance`.
pub fn configure_vulkan_loader_env() {
    let icd_dirs = [
        "/run/opengl-driver/share/vulkan/icd.d",
        "/usr/share/vulkan/icd.d",
        "/etc/vulkan/icd.d",
    ];
    let mut has_hw_icd = false;
    let mut has_nvidia_icd = false;
    for dir in icd_dirs {
        let Ok(entries) = std::fs::read_dir(dir) else {
            continue;
        };
        for entry in entries.flatten() {
            let name = entry.file_name().to_string_lossy().to_ascii_lowercase();
            if !name.ends_with(".json") {
                continue;
            }
            if name.contains("nvidia") {
                has_nvidia_icd = true;
            }
            let is_sw = name.contains("lvp")
                || name.contains("dzn")
                || name.contains("gfxstream")
                || name.contains("virtio")
                || name.contains("swiftshader");
            if !is_sw {
                has_hw_icd = true;
            }
        }
    }
    let nvidia_kmod_loaded = Path::new("/sys/module/nvidia").exists();
    let nouveau_kmod_loaded = Path::new("/sys/module/nouveau").exists();
    let disable_nouveau = nvidia_kmod_loaded && !nouveau_kmod_loaded && has_nvidia_icd;
    let (has_any_drm, has_amd_gpu) = detect_drm_render_vendors();
    let disable_radeon = has_any_drm && !has_amd_gpu;

    let existing = std::env::var("VK_LOADER_DRIVERS_DISABLE").ok();
    if let Some(updated) = compute_vulkan_drivers_disable(
        existing.as_deref(),
        has_hw_icd,
        disable_nouveau,
        disable_radeon,
    ) {
        // SAFETY: Called single-threaded at process startup before spawning threads.
        unsafe {
            std::env::set_var("VK_LOADER_DRIVERS_DISABLE", updated);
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

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct EffectPipelineCacheKey {
    pub shader_hash: [u8; 32],
    pub fbo_format: wgpu::TextureFormat,
    pub blend_kind: u8,
    pub has_uniforms: bool,
    pub texture_bindings: Vec<(u32, u32)>,
    pub primitive_topology: wgpu::PrimitiveTopology,
    pub cull_mode: Option<wgpu::Face>,
    pub sample_count: u32,
}

pub struct SharedEffectPipeline {
    pub pipeline: wgpu::RenderPipeline,
    pub bind_group_layout: wgpu::BindGroupLayout,
}

pub struct GpuContext {
    // CRITICAL DROP ORDER: `vulkan_video_bridge` MUST be declared before `device`/`queue`/`instance`
    // so its internal VkCommandPool/VkFence are destroyed while the VkDevice is still alive.
    vulkan_video_bridge: Option<Arc<VulkanVideoBridge>>,
    pub instance: wgpu::Instance,
    pub adapter: wgpu::Adapter,
    pub device: wgpu::Device,
    pub queue: wgpu::Queue,
    pub supports_bc_compression: bool,
    bc3_encoder: OnceLock<Bc3GpuEncoder>,
    scene_textures: Mutex<HashMap<SceneTextureCacheKey, Weak<SharedGpuTexture>>>,
    effect_pipelines: Mutex<HashMap<EffectPipelineCacheKey, Weak<SharedEffectPipeline>>>,
    transition_pipelines:
        Mutex<HashMap<(TransitionShaderKey, wgpu::TextureFormat), Weak<SharedTransitionPipeline>>>,
}

impl Drop for GpuContext {
    fn drop(&mut self) {
        if let Some(bridge) = self.vulkan_video_bridge.take() {
            bridge.mark_dead_and_drain();
        }
    }
}

impl GpuContext {
    pub fn vulkan_video_bridge(&self) -> Option<Arc<VulkanVideoBridge>> {
        self.vulkan_video_bridge.clone()
    }

    pub fn upload_rgba8_as_bc3(
        &self,
        label: &str,
        width: u32,
        height: u32,
        rgba: &[u8],
    ) -> Result<(wgpu::Texture, u32, u32, usize)> {
        let enc = self
            .bc3_encoder
            .get_or_init(|| Bc3GpuEncoder::new(&self.device));
        enc.upload_rgba8_as_bc3(&self.device, &self.queue, label, width, height, rgba)
    }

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

    pub fn get_cached_effect_pipeline(
        &self,
        key: &EffectPipelineCacheKey,
    ) -> Option<Arc<SharedEffectPipeline>> {
        let guard = self.effect_pipelines.lock().ok()?;
        guard.get(key).and_then(Weak::upgrade)
    }

    pub fn cache_effect_pipeline(
        &self,
        key: EffectPipelineCacheKey,
        pipe: &Arc<SharedEffectPipeline>,
    ) {
        if let Ok(mut guard) = self.effect_pipelines.lock() {
            if guard.len() > 256 {
                guard.retain(|_, weak| weak.strong_count() > 0);
            }
            guard.insert(key, Arc::downgrade(pipe));
        }
    }

    pub fn get_cached_transition_pipeline(
        &self,
        key: TransitionShaderKey,
        format: wgpu::TextureFormat,
    ) -> Option<Arc<SharedTransitionPipeline>> {
        let guard = self.transition_pipelines.lock().ok()?;
        guard.get(&(key, format)).and_then(Weak::upgrade)
    }

    pub fn cache_transition_pipeline(
        &self,
        key: TransitionShaderKey,
        format: wgpu::TextureFormat,
        pipe: &Arc<SharedTransitionPipeline>,
    ) {
        if let Ok(mut guard) = self.transition_pipelines.lock() {
            guard.retain(|_, weak| weak.strong_count() > 0);
            guard.insert((key, format), Arc::downgrade(pipe));
        }
    }

    /// Drops expired `Weak` entries from the GPU scene texture, effect pipeline, and transition caches.
    pub fn prune_dead_caches(&self) {
        if let Ok(mut guard) = self.scene_textures.lock() {
            guard.retain(|_, weak| weak.strong_count() > 0);
        }
        if let Ok(mut guard) = self.effect_pipelines.lock() {
            guard.retain(|_, weak| weak.strong_count() > 0);
        }
        if let Ok(mut guard) = self.transition_pipelines.lock() {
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

        let required_limits = wgpu::Limits::default();
        let memory_hints = wgpu::MemoryHints::MemoryUsage;

        let shared_res = if adapter_info.backend == wgpu::Backend::Vulkan {
            try_open_shared_vulkan_video_device(
                &adapter,
                required_features,
                &required_limits,
                &memory_hints,
            )
            .unwrap_or_else(|err| {
                warn!(%err, "shared Vulkan Video device init failed; using standard wgpu device");
                None
            })
        } else {
            None
        };

        let (device, queue, vulkan_video_bridge) = if let Some((d, q, b)) = shared_res {
            (d, q, Some(b))
        } else {
            let (d, q) = pollster::block_on(adapter.request_device(&wgpu::DeviceDescriptor {
                label: Some("vitrail-gpu-device"),
                required_features,
                required_limits,
                experimental_features: wgpu::ExperimentalFeatures::disabled(),
                memory_hints,
                trace: wgpu::Trace::Off,
            }))
            .context("creating wgpu device")?;
            (d, q, None)
        };

        info!(
            adapter = %adapter_info.name,
            backend = ?adapter_info.backend,
            driver = %adapter_info.driver,
            bc_compression = supports_bc_compression,
            vk_video_zerocopy = vulkan_video_bridge.is_some(),
            "initialized Vitrail GPU context"
        );

        Ok(Self {
            vulkan_video_bridge,
            instance,
            adapter,
            device,
            queue,
            supports_bc_compression,
            bc3_encoder: OnceLock::new(),
            scene_textures: Mutex::new(HashMap::new()),
            effect_pipelines: Mutex::new(HashMap::new()),
            transition_pipelines: Mutex::new(HashMap::new()),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn vulkan_drivers_disable_appends_without_overwriting() {
        assert_eq!(
            compute_vulkan_drivers_disable(None, true, false, false).as_deref(),
            Some("*lvp*,*dzn*,*gfxstream*")
        );
        assert_eq!(
            compute_vulkan_drivers_disable(None, true, true, true).as_deref(),
            Some("*lvp*,*dzn*,*gfxstream*,*nouveau*,*radeon*")
        );
        assert_eq!(
            compute_vulkan_drivers_disable(Some("*custom*,*lvp*"), true, true, false).as_deref(),
            Some("*custom*,*lvp*,*dzn*,*gfxstream*,*nouveau*")
        );
        assert_eq!(
            compute_vulkan_drivers_disable(
                Some("*lvp*,*dzn*,*gfxstream*,*nouveau*,*radeon*"),
                true,
                true,
                true
            ),
            None
        );
        assert_eq!(
            compute_vulkan_drivers_disable(None, false, false, false),
            None
        );
    }
}
