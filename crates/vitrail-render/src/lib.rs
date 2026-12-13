pub mod audio_fft;
pub mod bc3_compress;
pub mod gpu;
pub mod particles;
pub mod procedural;
pub mod scene;
pub mod scene3d;
pub mod scene_audio;
pub mod scenescript;
pub mod surface;
pub mod text;
pub mod transition;
pub mod video;
pub mod vk_video;

pub use audio_fft::{
    AudioMonitorLease, AudioSpectrumFrame, DemandAudioMonitor, SharedAudioMonitor,
};
pub use gpu::{GpuContext, configure_vulkan_loader_env, trim_allocator_memory};
pub use procedural::ProceduralWallpaper;
pub use scene::SceneWallpaper;
pub use scene_audio::SharedSceneAudioPool;
pub use surface::OutputGpuSurface;
pub use transition::{ActiveTransition, create_transition_texture};
pub use video::{SharedVideoPool, VideoWallpaper, extract_video_first_frame_rgb};

use anyhow::Result;
use std::time::Duration;
use vitrail_proto::{QualityConfig, WallpaperSpec};

/// Video presentation path:
/// - `WgpuBaseline`: guaranteed cross-GPU path rendering planar NV12/I420 via minimal `wgpu` YUV shader.
/// - `DirectDmaBuf`: progressive zero-3D Wayland fast-path that falls back automatically to `WgpuBaseline`
///   whenever DRM format modifiers or driver capabilities do not match.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum VideoPresentationPath {
    WgpuBaseline,
    DirectDmaBuf,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct MediaPlaybackSnapshot {
    pub enabled: bool,
    pub playback_state: u32,
    pub title: String,
    pub artist: String,
    pub album_title: String,
    pub album_artist: String,
    pub genres: String,
    pub content_type: String,
    pub art_url: String,
}

/// Unified renderer interface implemented by procedural shaders (M1),
/// video wallpapers (M2), 2D/3D scenes (M3), and external Web helpers (M6).
pub trait WallpaperInstance: Send {
    fn needs_audio_spectrum(&self) -> bool {
        false
    }

    fn needs_pointer(&self) -> bool;

    fn apply_spec(&mut self, spec: &WallpaperSpec);

    fn update_media_state(&mut self, _media: &MediaPlaybackSnapshot) {}

    fn set_compositor_dmabuf_nv12(&mut self, _supported: bool) {}

    fn apply_quality(&mut self, _quality: &QualityConfig) {}

    fn set_paused(&mut self, _paused: bool) {}

    fn on_pointer_click(&mut self, _normalized: [f32; 2]) {}

    /// Returns `true` when this instance has new visual content to submit to the GPU.
    /// Procedural wallpapers always return `true` (animating at monitor VSync);
    /// video wallpapers return `true` only when a new decoded PTS frame arrives or
    /// parameters/surface size changed, avoiding redundant 180 Hz passes for 30/60 FPS videos.
    /// Returns `true` once this wallpaper has decoded/prepared at least one real frame
    /// (used to avoid starting GPU transitions over a black video frame 0).
    fn has_initial_frame(&self) -> bool {
        true
    }

    fn poll_frame_ready(&mut self, _dt: Duration) -> bool {
        true
    }

    /// Suggested wakeup delay for `calloop` when `poll_frame_ready` returned `false`.
    fn next_wakeup_delay(&self) -> Option<Duration> {
        None
    }

    fn video_backend_name(&self) -> Option<String> {
        None
    }

    fn presentation_path_name(&self) -> &'static str {
        "wgpu-procedural"
    }

    fn update(&mut self, dt: Duration, target_pointer: [f32; 2]);

    fn render(
        &mut self,
        gpu: &GpuContext,
        view: &wgpu::TextureView,
        format: wgpu::TextureFormat,
        physical_size: [u32; 2],
    ) -> Result<()>;

    fn release_gpu_resources(&mut self);
}
