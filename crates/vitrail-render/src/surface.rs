use crate::GpuContext;
use anyhow::{Context, Result};
use raw_window_handle::{RawDisplayHandle, RawWindowHandle};
use tracing::debug;

/// Owns a `wgpu::Surface<'static>` bound to a Wayland `wl_surface`.
///
/// # Safety Contract
/// Callers MUST drop `OutputGpuSurface` BEFORE destroying the underlying Wayland
/// `LayerSurface` / `wl_surface` or `Connection`, otherwise `vkDestroySurfaceKHR`
/// dereferences a freed `wl_surface*`.
pub struct OutputGpuSurface {
    surface: wgpu::Surface<'static>,
    config: wgpu::SurfaceConfiguration,
}

impl OutputGpuSurface {
    /// # Safety
    /// `raw_display_handle` and `raw_window_handle` must remain valid until this
    /// `OutputGpuSurface` is dropped.
    pub unsafe fn new(
        gpu: &GpuContext,
        raw_display_handle: RawDisplayHandle,
        raw_window_handle: RawWindowHandle,
        physical_size: [u32; 2],
    ) -> Result<Self> {
        let surface = unsafe {
            gpu.instance
                .create_surface_unsafe(wgpu::SurfaceTargetUnsafe::RawHandle {
                    raw_display_handle: Some(raw_display_handle),
                    raw_window_handle,
                })
        }
        .context("creating wgpu Wayland surface")?;

        let caps = surface.get_capabilities(&gpu.adapter);
        let format = caps
            .formats
            .iter()
            .copied()
            .find(|f| f.is_srgb())
            .or_else(|| caps.formats.first().copied())
            .context("surface reported no supported texture formats")?;

        let alpha_mode = if caps.alpha_modes.contains(&wgpu::CompositeAlphaMode::Opaque) {
            wgpu::CompositeAlphaMode::Opaque
        } else {
            caps.alpha_modes
                .first()
                .copied()
                .unwrap_or(wgpu::CompositeAlphaMode::Auto)
        };

        let width = physical_size[0].max(1);
        let height = physical_size[1].max(1);
        let config = wgpu::SurfaceConfiguration {
            usage: wgpu::TextureUsages::RENDER_ATTACHMENT,
            format,
            color_space: wgpu::SurfaceColorSpace::Auto,
            width,
            height,
            present_mode: wgpu::PresentMode::Fifo,
            desired_maximum_frame_latency: 2,
            alpha_mode,
            view_formats: vec![],
        };
        surface.configure(&gpu.device, &config);
        debug!(
            width,
            height,
            ?format,
            ?alpha_mode,
            "configured output GPU surface"
        );

        Ok(Self { surface, config })
    }

    pub fn format(&self) -> wgpu::TextureFormat {
        self.config.format
    }

    pub fn size(&self) -> [u32; 2] {
        [self.config.width, self.config.height]
    }

    pub fn resize(&mut self, gpu: &GpuContext, physical_size: [u32; 2]) {
        let width = physical_size[0].max(1);
        let height = physical_size[1].max(1);
        if self.config.width == width && self.config.height == height {
            return;
        }
        self.config.width = width;
        self.config.height = height;
        self.surface.configure(&gpu.device, &self.config);
        debug!(width, height, "resized output GPU surface");
    }

    pub fn reconfigure(&self, gpu: &GpuContext) {
        self.surface.configure(&gpu.device, &self.config);
    }

    pub fn acquire_frame(&self) -> wgpu::CurrentSurfaceTexture {
        self.surface.get_current_texture()
    }
}
