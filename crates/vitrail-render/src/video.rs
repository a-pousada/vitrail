use crate::audio_fft::SharedAudioMonitor;
use crate::scene_audio::{SharedSceneAudioPool, StereoF32Resampler};
use crate::vk_video::{DecodedVkVideoFrame, SharedHwDeviceCtx, VulkanVideoBridge};
use crate::{GpuContext, VideoPresentationPath, WallpaperInstance};
use anyhow::{Context, Result};
use bytemuck::{Pod, Zeroable};
use ffmpeg_the_third as ffmpeg;
use ffmpeg_the_third::ffi;
use ffmpeg_the_third::format::Pixel;
use ffmpeg_the_third::media::Type;
use ffmpeg_the_third::software::scaling;
use ffmpeg_the_third::util::color::{Range as ColorRange, Space as ColorSpace};
use libpulse_binding::sample::{Format as PulseFormat, Spec as PulseSpec};
use libpulse_binding::stream::Direction as PulseDirection;
use libpulse_simple_binding::Simple as PulseSimple;
use parking_lot::{Condvar, Mutex};
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};
use std::sync::{Arc, OnceLock, Weak, mpsc};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};
use tracing::{debug, info, warn};
use vitrail_proto::{VideoFitMode, WallpaperSpec};

pub const VIDEO_YUV_WGSL: &str = include_str!("shaders/video_yuv.wgsl");

static FFMPEG_INIT: OnceLock<()> = OnceLock::new();

fn ensure_ffmpeg_initialized() {
    FFMPEG_INIT.get_or_init(|| {
        if let Err(err) = ffmpeg::init() {
            warn!(%err, "ffmpeg::init reported an error");
        }
        unsafe {
            ffi::av_log_set_level(ffi::AV_LOG_ERROR);
        }
    });
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum YuvColorMatrix {
    Bt709,
    Bt601,
}

impl YuvColorMatrix {
    fn shader_id(self) -> u32 {
        match self {
            Self::Bt709 => 0,
            Self::Bt601 => 1,
        }
    }
}

#[derive(Debug, Clone)]
pub enum YuvPlanes {
    Nv12 { y: Vec<u8>, uv: Vec<u8> },
    I420 { y: Vec<u8>, u: Vec<u8>, v: Vec<u8> },
}

#[derive(Debug, Clone)]
pub struct DecodedYuvFrame {
    pub seq: u64,
    pub width: u32,
    pub height: u32,
    pub planes: YuvPlanes,
    pub color_matrix: YuvColorMatrix,
    pub full_range: bool,
}

impl DecodedYuvFrame {
    pub fn chroma_dimensions(&self) -> (u32, u32) {
        chroma_dims(self.width, self.height)
    }
}

pub fn chroma_dims(width: u32, height: u32) -> (u32, u32) {
    (width.div_ceil(2).max(1), height.div_ceil(2).max(1))
}

#[repr(C)]
#[derive(Debug, Clone, Copy, Pod, Zeroable)]
pub struct VideoUniforms {
    pub surface_size: [f32; 2],
    pub video_size: [f32; 2],
    pub fit_mode: u32,
    pub yuv_mode: u32,
    pub color_matrix: u32,
    pub full_range: u32,
    pub target_is_srgb: u32,
    pub align_x: f32,
    pub align_y: f32,
    pub _pad2: u32,
}

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
struct VideoStreamKey {
    canonical_path: PathBuf,
}

static NEXT_VIDEO_PLANE_GEN: AtomicU64 = AtomicU64::new(1);

#[derive(Clone)]
pub enum DecodedFrameData {
    Cpu(Arc<DecodedYuvFrame>),
    GpuVulkan(Arc<DecodedVkVideoFrame>),
}

impl DecodedFrameData {
    pub fn seq(&self) -> u64 {
        match self {
            Self::Cpu(f) => f.seq,
            Self::GpuVulkan(f) => f.seq,
        }
    }

    pub fn width(&self) -> u32 {
        match self {
            Self::Cpu(f) => f.width,
            Self::GpuVulkan(f) => f.width,
        }
    }

    pub fn height(&self) -> u32 {
        match self {
            Self::Cpu(f) => f.height,
            Self::GpuVulkan(f) => f.height,
        }
    }

    pub fn is_nv12(&self) -> bool {
        match self {
            Self::Cpu(f) => matches!(f.planes, YuvPlanes::Nv12 { .. }),
            Self::GpuVulkan(_) => true,
        }
    }

    pub fn color_matrix(&self) -> YuvColorMatrix {
        match self {
            Self::Cpu(f) => f.color_matrix,
            Self::GpuVulkan(f) => {
                if f.color_matrix_bt601 {
                    YuvColorMatrix::Bt601
                } else {
                    YuvColorMatrix::Bt709
                }
            }
        }
    }

    pub fn full_range(&self) -> bool {
        match self {
            Self::Cpu(f) => f.full_range,
            Self::GpuVulkan(f) => f.full_range,
        }
    }
}

struct SharedGpuVideoPlanes {
    generation: u64,
    width: u32,
    height: u32,
    is_nv12: bool,
    is_concurrent_vk: bool,
    wgpu_tracked_sampled: bool,
    uploaded_seq: u64,
    tex_y: wgpu::Texture,
    tex_uv: wgpu::Texture,
    tex_u: wgpu::Texture,
    tex_v: wgpu::Texture,
    view_y: wgpu::TextureView,
    view_uv: wgpu::TextureView,
    view_u: wgpu::TextureView,
    view_v: wgpu::TextureView,
}

struct WorkerSharedState {
    latest_frame: Mutex<Option<DecodedFrameData>>,
    frame_seq: AtomicU64,
    backend_name: Mutex<String>,
    frame_interval_us: AtomicU64,
    control: Mutex<WorkerControl>,
    control_cvar: Condvar,
    stop: AtomicBool,
    force_cpu_transfer: AtomicBool,
    active_consumers: AtomicU32,
    paused_consumers: AtomicU32,
    gpu_planes: Mutex<Option<SharedGpuVideoPlanes>>,
    vk_bridge: Arc<Mutex<Option<Arc<VulkanVideoBridge>>>>,
}

#[derive(Debug, Clone)]
struct WorkerControl {
    speed: f32,
    muted: bool,
    volume: f32,
}

impl WorkerSharedState {
    fn is_effectively_paused(&self) -> bool {
        let active = self.active_consumers.load(Ordering::Acquire);
        let paused = self.paused_consumers.load(Ordering::Acquire);
        active == 0 || paused >= active
    }
}

/// Shared hardware/software FFmpeg stream deduplicated across monitors playing the same file.
pub struct SharedVideoStream {
    shared: Arc<WorkerSharedState>,
    worker: Mutex<Option<JoinHandle<()>>>,
}

impl SharedVideoStream {
    fn spawn(
        path: PathBuf,
        speed: f32,
        muted: bool,
        volume: f32,
        initial_active: u32,
        initial_paused: u32,
        vk_bridge: Arc<Mutex<Option<Arc<VulkanVideoBridge>>>>,
    ) -> Self {
        ensure_ffmpeg_initialized();
        let shared = Arc::new(WorkerSharedState {
            latest_frame: Mutex::new(None),
            frame_seq: AtomicU64::new(0),
            backend_name: Mutex::new("initializing".to_string()),
            frame_interval_us: AtomicU64::new(33_333),
            control: Mutex::new(WorkerControl {
                speed: speed.clamp(0.1, 4.0),
                muted,
                volume: volume.clamp(0.0, 1.0),
            }),
            control_cvar: Condvar::new(),
            stop: AtomicBool::new(false),
            force_cpu_transfer: AtomicBool::new(false),
            active_consumers: AtomicU32::new(initial_active),
            paused_consumers: AtomicU32::new(initial_paused),
            gpu_planes: Mutex::new(None),
            vk_bridge,
        });

        let thread_shared = Arc::clone(&shared);
        let handle = std::thread::Builder::new()
            .name("vitrail-video-dec".to_string())
            .spawn(move || {
                run_video_worker(&path, &thread_shared);
            })
            .expect("spawn vitrail-video-dec thread");

        Self {
            shared,
            worker: Mutex::new(Some(handle)),
        }
    }

    pub fn update_controls(&self, speed: f32, muted: bool, volume: f32) {
        let mut ctrl = self.shared.control.lock();
        ctrl.speed = speed.clamp(0.1, 4.0);
        ctrl.muted = muted;
        ctrl.volume = volume.clamp(0.0, 1.0);
        self.shared.control_cvar.notify_all();
    }

    pub fn latest_frame(&self) -> Option<DecodedFrameData> {
        self.shared.latest_frame.lock().clone()
    }

    pub fn frame_seq(&self) -> u64 {
        self.shared.frame_seq.load(Ordering::Acquire)
    }

    pub fn backend_name(&self) -> String {
        self.shared.backend_name.lock().clone()
    }

    pub fn frame_interval(&self) -> Duration {
        let us = self
            .shared
            .frame_interval_us
            .load(Ordering::Relaxed)
            .clamp(4_000, 100_000);
        Duration::from_micros(us)
    }
}

impl Drop for SharedVideoStream {
    fn drop(&mut self) {
        self.shared.stop.store(true, Ordering::Release);
        {
            let _lock = self.shared.control.lock();
            self.shared.control_cvar.notify_all();
        }
        if let Some(handle) = self.worker.lock().take() {
            let _ = handle.join();
        }
    }
}

#[derive(Default, Clone)]
pub struct SharedVideoPool {
    streams: Arc<Mutex<HashMap<VideoStreamKey, Weak<SharedVideoStream>>>>,
    scene_audio: SharedSceneAudioPool,
    audio_monitor: SharedAudioMonitor,
    scene_assets: Arc<Mutex<HashMap<PathBuf, Weak<crate::scene::PreparedSceneAssets>>>>,
    vk_bridge: Arc<Mutex<Option<Arc<VulkanVideoBridge>>>>,
}

impl SharedVideoPool {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn set_vulkan_bridge(&self, bridge: Option<Arc<VulkanVideoBridge>>) {
        *self.vk_bridge.lock() = bridge;
    }

    /// Detaches any active shared Vulkan Video bridge and drops cached GPU frames/planes
    /// BEFORE `GpuContext` destroys its `VkDevice` (e.g. `PrepareForSleep` / daemon shutdown).
    pub fn clear_vulkan_bridge(&self) {
        let old = self.vk_bridge.lock().take();
        let streams: Vec<Arc<SharedVideoStream>> = self
            .streams
            .lock()
            .values()
            .filter_map(Weak::upgrade)
            .collect();
        for s in streams {
            *s.shared.latest_frame.lock() = None;
            *s.shared.gpu_planes.lock() = None;
            s.shared.control_cvar.notify_all();
        }
        if let Some(bridge) = old {
            bridge.mark_dead_and_drain();
        }
    }

    pub fn scene_audio(&self) -> &SharedSceneAudioPool {
        &self.scene_audio
    }

    pub fn audio_monitor(&self) -> &SharedAudioMonitor {
        &self.audio_monitor
    }

    pub(crate) fn get_cached_scene_assets(
        &self,
        canonical_path: &Path,
    ) -> Option<Arc<crate::scene::PreparedSceneAssets>> {
        self.scene_assets
            .lock()
            .get(canonical_path)
            .and_then(Weak::upgrade)
    }

    pub(crate) fn cache_scene_assets(
        &self,
        canonical_path: PathBuf,
        assets: &Arc<crate::scene::PreparedSceneAssets>,
    ) {
        let mut map = self.scene_assets.lock();
        map.retain(|_, w| w.strong_count() > 0);
        map.insert(canonical_path, Arc::downgrade(assets));
    }

    pub fn prune_dead_caches(&self) {
        self.streams.lock().retain(|_, w| w.strong_count() > 0);
        self.scene_assets.lock().retain(|_, w| w.strong_count() > 0);
    }

    pub fn acquire(
        &self,
        path: &Path,
        speed: f32,
        muted: bool,
        volume: f32,
    ) -> Arc<SharedVideoStream> {
        self.acquire_with_pause(path, speed, muted, volume, false)
    }

    pub fn acquire_with_pause(
        &self,
        path: &Path,
        speed: f32,
        muted: bool,
        volume: f32,
        start_paused: bool,
    ) -> Arc<SharedVideoStream> {
        let canonical_path = std::fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf());
        let key = VideoStreamKey {
            canonical_path: canonical_path.clone(),
        };
        let mut map = self.streams.lock();
        map.retain(|_, weak| weak.strong_count() > 0);
        if let Some(existing) = map.get(&key).and_then(Weak::upgrade) {
            existing.update_controls(speed, muted, volume);
            existing
                .shared
                .active_consumers
                .fetch_add(1, Ordering::AcqRel);
            if start_paused {
                existing
                    .shared
                    .paused_consumers
                    .fetch_add(1, Ordering::AcqRel);
            }
            return existing;
        }
        let created = Arc::new(SharedVideoStream::spawn(
            canonical_path,
            speed,
            muted,
            volume,
            1,
            u32::from(start_paused),
            Arc::clone(&self.vk_bridge),
        ));
        map.insert(key, Arc::downgrade(&created));
        created
    }
}

/// Non-blocking demand-driven PulseAudio/PipeWire-Pulse sink thread.
/// Created only while unmuted and active; dropped immediately on mute/pause so PipeWire
/// releases the audio node and allows power saving.
struct DemandAudioSink {
    tx: Option<mpsc::SyncSender<Vec<u8>>>,
    thread: Option<JoinHandle<()>>,
}

impl DemandAudioSink {
    fn new() -> Self {
        Self {
            tx: None,
            thread: None,
        }
    }

    fn ensure_started(&mut self) {
        if self.tx.is_some() {
            return;
        }
        let (tx, rx) = mpsc::sync_channel::<Vec<u8>>(10);
        let handle = std::thread::Builder::new()
            .name("vitrail-video-audio".to_string())
            .spawn(move || {
                let spec = PulseSpec {
                    format: PulseFormat::F32le,
                    channels: 2,
                    rate: 48_000,
                };
                let Ok(simple) = PulseSimple::new(
                    None,
                    "Vitrail",
                    PulseDirection::Playback,
                    None,
                    "Wallpaper Audio",
                    &spec,
                    None,
                    None,
                ) else {
                    debug!("PipeWire/PulseAudio unavailable; video audio disabled");
                    return;
                };
                for chunk in rx {
                    if simple.write(&chunk).is_err() {
                        break;
                    }
                }
            })
            .ok();

        if handle.is_some() {
            self.tx = Some(tx);
            self.thread = handle;
        }
    }

    fn push_pcm(&mut self, bytes: Vec<u8>) {
        self.ensure_started();
        if let Some(tx) = &self.tx {
            // Never block the video decoder if audio lags or daemon audio is suspended.
            let _ = tx.try_send(bytes);
        }
    }

    fn stop(&mut self) {
        self.tx = None;
        if let Some(handle) = self.thread.take() {
            let _ = handle.join();
        }
    }
}

impl Drop for DemandAudioSink {
    fn drop(&mut self) {
        self.stop();
    }
}

unsafe extern "C" fn select_hw_pix_fmt(
    ctx: *mut ffi::AVCodecContext,
    mut pix_fmts: *const ffi::AVPixelFormat,
) -> ffi::AVPixelFormat {
    unsafe {
        let target_ptr = (*ctx).opaque as *const ffi::AVPixelFormat;
        if target_ptr.is_null() || pix_fmts.is_null() {
            return ffi::AVPixelFormat::NONE;
        }
        let target = *target_ptr;
        let first = *pix_fmts;
        while *pix_fmts != ffi::AVPixelFormat::NONE {
            if *pix_fmts == target {
                return target;
            }
            pix_fmts = pix_fmts.add(1);
        }
        first
    }
}

struct OpenedVideoDecoder {
    decoder: ffmpeg::decoder::Video,
    hw_pix_fmt: Option<ffi::AVPixelFormat>,
    backend_name: &'static str,
    // Kept alive as long as `decoder` exists because `AVCodecContext.opaque` points here.
    _opaque_pix_fmt: Option<Box<ffi::AVPixelFormat>>,
    // Keeps our shared `AVVulkanDeviceContext` alive & counted until `decoder` drops.
    shared_vk_hw_ctx: Option<SharedHwDeviceCtx>,
}

#[allow(clippy::type_complexity)]
fn try_attach_hw_device(
    codec: ffmpeg::Codec,
    raw_ctx: *mut ffi::AVCodecContext,
    vk_bridge: Option<&Arc<VulkanVideoBridge>>,
) -> Option<(
    ffi::AVPixelFormat,
    &'static str,
    Box<ffi::AVPixelFormat>,
    Option<SharedHwDeviceCtx>,
)> {
    let candidates = [
        (ffi::AVHWDeviceType::VULKAN, "vulkan"),
        (ffi::AVHWDeviceType::CUDA, "cuda"),
        (ffi::AVHWDeviceType::VAAPI, "vaapi"),
    ];

    for (dev_type, name) in candidates {
        let mut matched_pix_fmt = None;
        let mut idx = 0i32;
        loop {
            let cfg = unsafe { ffi::avcodec_get_hw_config(codec.as_ptr(), idx) };
            if cfg.is_null() {
                break;
            }
            let cfg_ref = unsafe { &*cfg };
            let uses_device_ctx =
                (cfg_ref.methods & (ffi::AV_CODEC_HW_CONFIG_METHOD_HW_DEVICE_CTX.0 as i32)) != 0;
            if uses_device_ctx && cfg_ref.device_type == dev_type {
                matched_pix_fmt = Some(cfg_ref.pix_fmt);
                break;
            }
            idx += 1;
        }

        let Some(pix_fmt) = matched_pix_fmt else {
            continue;
        };

        // Fast path: share wgpu's Vulkan VkDevice directly (zero-copy VRAM-to-VRAM + 0 duplicate VkDevice).
        #[cfg(vitrail_vk_video_zerocopy)]
        if dev_type == ffi::AVHWDeviceType::VULKAN
            && let Some(bridge) = vk_bridge
            && let Some(shared_ctx) = bridge.create_ffmpeg_hw_device_ctx()
        {
            let mut boxed_fmt = Box::new(pix_fmt);
            unsafe {
                (*raw_ctx).hw_device_ctx = ffi::av_buffer_ref(shared_ctx.as_ptr());
                (*raw_ctx).opaque = (&mut *boxed_fmt as *mut ffi::AVPixelFormat).cast();
                (*raw_ctx).get_format = Some(select_hw_pix_fmt);
            }
            return Some((pix_fmt, "vulkan-zerocopy", boxed_fmt, Some(shared_ctx)));
        }
        #[cfg(not(vitrail_vk_video_zerocopy))]
        let _ = vk_bridge;

        let mut hw_device_ctx: *mut ffi::AVBufferRef = std::ptr::null_mut();
        let ret = unsafe {
            ffi::av_hwdevice_ctx_create(
                &mut hw_device_ctx,
                dev_type,
                std::ptr::null(),
                std::ptr::null_mut(),
                0,
            )
        };
        if ret < 0 || hw_device_ctx.is_null() {
            debug!(
                backend = name,
                ret, "HW device init unavailable; trying next"
            );
            continue;
        }

        let mut boxed_fmt = Box::new(pix_fmt);
        unsafe {
            (*raw_ctx).hw_device_ctx = ffi::av_buffer_ref(hw_device_ctx);
            ffi::av_buffer_unref(&mut hw_device_ctx);
            (*raw_ctx).opaque = (&mut *boxed_fmt as *mut ffi::AVPixelFormat).cast();
            (*raw_ctx).get_format = Some(select_hw_pix_fmt);
        }

        return Some((pix_fmt, name, boxed_fmt, None));
    }

    None
}

fn open_video_decoder(
    stream: &ffmpeg::Stream<'_>,
    allow_hw: bool,
    vk_bridge: Option<&Arc<VulkanVideoBridge>>,
) -> Result<OpenedVideoDecoder> {
    let params = stream.parameters();
    let codec = ffmpeg::decoder::find(params.id())
        .with_context(|| format!("finding FFmpeg video decoder for {:?}", params.id()))?;
    let mut ctx = ffmpeg::codec::context::Context::new_with_codec(codec);
    ctx.set_parameters(params)?;

    let (hw_pix_fmt, backend_name, opaque_pix_fmt, shared_vk_hw_ctx) = if allow_hw {
        if let Some((fmt, name, boxed, shared_vk)) =
            try_attach_hw_device(codec, unsafe { ctx.as_mut_ptr() }, vk_bridge)
        {
            (Some(fmt), name, Some(boxed), shared_vk)
        } else {
            ctx.set_threading(ffmpeg::threading::Config {
                kind: ffmpeg::threading::Type::Frame,
                count: 2,
            });
            (None, "software", None, None)
        }
    } else {
        ctx.set_threading(ffmpeg::threading::Config {
            kind: ffmpeg::threading::Type::Frame,
            count: 2,
        });
        (None, "software", None, None)
    };

    let decoder = ctx
        .decoder()
        .video()
        .context("opening FFmpeg video decoder")?;
    Ok(OpenedVideoDecoder {
        decoder,
        hw_pix_fmt,
        backend_name,
        _opaque_pix_fmt: opaque_pix_fmt,
        shared_vk_hw_ctx,
    })
}

fn detect_color_matrix(frame: &ffmpeg::frame::Video, height: u32) -> YuvColorMatrix {
    match frame.color_space() {
        ColorSpace::BT470BG | ColorSpace::SMPTE170M | ColorSpace::SMPTE240M => {
            YuvColorMatrix::Bt601
        }
        ColorSpace::BT709 | ColorSpace::BT2020NCL | ColorSpace::BT2020CL => YuvColorMatrix::Bt709,
        _ => {
            if height >= 720 {
                YuvColorMatrix::Bt709
            } else {
                YuvColorMatrix::Bt601
            }
        }
    }
}

fn copy_plane_tight_into(
    src: &[u8],
    stride: usize,
    row_bytes: usize,
    rows: usize,
    out: &mut Vec<u8>,
) {
    let needed = row_bytes * rows;
    out.resize(needed, 0);
    for r in 0..rows {
        let src_start = r * stride;
        let dst_start = r * row_bytes;
        if src_start + row_bytes <= src.len() {
            out[dst_start..dst_start + row_bytes]
                .copy_from_slice(&src[src_start..src_start + row_bytes]);
        }
    }
}

/// Fast 10-bit P010LE -> 8-bit NV12 packing (takes high 8 bits of each 16-bit LE sample)
/// so 10-bit hardware-decoded HEVC/AV1 streams run without `swscale` overhead.
pub fn pack_p010le_plane_to_8bit(
    src: &[u8],
    stride: usize,
    samples_per_row: usize,
    rows: usize,
) -> Vec<u8> {
    let mut out = Vec::new();
    pack_p010le_plane_to_8bit_into(src, stride, samples_per_row, rows, &mut out);
    out
}

fn pack_p010le_plane_to_8bit_into(
    src: &[u8],
    stride: usize,
    samples_per_row: usize,
    rows: usize,
    out: &mut Vec<u8>,
) {
    let needed = samples_per_row * rows;
    out.resize(needed, 0);
    for r in 0..rows {
        let src_row = r * stride;
        let dst_row = r * samples_per_row;
        for c in 0..samples_per_row {
            let hi_idx = src_row + c * 2 + 1;
            if hi_idx < src.len() {
                out[dst_row + c] = src[hi_idx];
            }
        }
    }
}

fn extract_yuv_frame_into(
    sw_frame: &ffmpeg::frame::Video,
    seq: u64,
    scaler_cache: &mut Option<(Pixel, u32, u32, scaling::Context)>,
    dst: &mut DecodedYuvFrame,
) -> Result<()> {
    let width = sw_frame.width().max(1);
    let height = sw_frame.height().max(1);
    let (cw, ch) = chroma_dims(width, height);
    let fmt = sw_frame.format();
    let color_matrix = detect_color_matrix(sw_frame, height);
    let full_range = sw_frame.color_range() == ColorRange::JPEG
        || matches!(fmt, Pixel::YUVJ420P | Pixel::YUVJ422P | Pixel::YUVJ444P);

    let want_i420 = matches!(fmt, Pixel::YUV420P | Pixel::YUVJ420P);
    if want_i420 && !matches!(dst.planes, YuvPlanes::I420 { .. }) {
        dst.planes = YuvPlanes::I420 {
            y: Vec::new(),
            u: Vec::new(),
            v: Vec::new(),
        };
    } else if !want_i420 && !matches!(dst.planes, YuvPlanes::Nv12 { .. }) {
        dst.planes = YuvPlanes::Nv12 {
            y: Vec::new(),
            uv: Vec::new(),
        };
    }

    match (fmt, &mut dst.planes) {
        (Pixel::NV12, YuvPlanes::Nv12 { y, uv }) => {
            copy_plane_tight_into(
                sw_frame.data(0),
                sw_frame.stride(0),
                width as usize,
                height as usize,
                y,
            );
            copy_plane_tight_into(
                sw_frame.data(1),
                sw_frame.stride(1),
                (cw as usize) * 2,
                ch as usize,
                uv,
            );
        }
        (Pixel::YUV420P | Pixel::YUVJ420P, YuvPlanes::I420 { y, u, v }) => {
            copy_plane_tight_into(
                sw_frame.data(0),
                sw_frame.stride(0),
                width as usize,
                height as usize,
                y,
            );
            copy_plane_tight_into(
                sw_frame.data(1),
                sw_frame.stride(1),
                cw as usize,
                ch as usize,
                u,
            );
            copy_plane_tight_into(
                sw_frame.data(2),
                sw_frame.stride(2),
                cw as usize,
                ch as usize,
                v,
            );
        }
        (Pixel::P010LE, YuvPlanes::Nv12 { y, uv }) => {
            pack_p010le_plane_to_8bit_into(
                sw_frame.data(0),
                sw_frame.stride(0),
                width as usize,
                height as usize,
                y,
            );
            pack_p010le_plane_to_8bit_into(
                sw_frame.data(1),
                sw_frame.stride(1),
                (cw as usize) * 2,
                ch as usize,
                uv,
            );
        }
        (other, YuvPlanes::Nv12 { y, uv }) => {
            let need_new = match scaler_cache {
                Some((f, w, h, _)) => *f != other || *w != width || *h != height,
                None => true,
            };
            if need_new {
                let sc = scaling::Context::get(
                    other,
                    width,
                    height,
                    Pixel::NV12,
                    width,
                    height,
                    scaling::Flags::BILINEAR,
                )
                .with_context(|| format!("creating swscale converter from {other:?} to NV12"))?;
                *scaler_cache = Some((other, width, height, sc));
            }
            let (_, _, _, scaler) = scaler_cache.as_mut().expect("scaler initialized");
            let mut conv = ffmpeg::frame::Video::empty();
            scaler.run(sw_frame, &mut conv)?;
            copy_plane_tight_into(
                conv.data(0),
                conv.stride(0),
                width as usize,
                height as usize,
                y,
            );
            copy_plane_tight_into(
                conv.data(1),
                conv.stride(1),
                (cw as usize) * 2,
                ch as usize,
                uv,
            );
        }
        _ => unreachable!("plane variant matched above"),
    }

    dst.seq = seq;
    dst.width = width;
    dst.height = height;
    dst.color_matrix = color_matrix;
    dst.full_range = full_range;
    Ok(())
}

fn run_video_worker(path: &Path, shared: &Arc<WorkerSharedState>) {
    let mut allow_hw = true;

    loop {
        if shared.stop.load(Ordering::Acquire) {
            return;
        }
        // If spawned paused (e.g. hidden EmbeddedMp4 layer in a scene), park BEFORE opening
        // the demuxer/HW decoder so invisible layers consume 0% CPU, 0 VRAM, and 0 FDs.
        if shared.is_effectively_paused() {
            let mut ctrl = shared.control.lock();
            while !shared.stop.load(Ordering::Acquire) && shared.is_effectively_paused() {
                shared.control_cvar.wait(&mut ctrl);
            }
            if shared.stop.load(Ordering::Acquire) {
                return;
            }
        }
        match run_video_session(path, shared, allow_hw) {
            Ok(()) => return,
            Err(VideoSessionOutcome::Restart) => {
                debug!(path = %path.display(), "reopening video stream for seamless loop");
            }
            Err(VideoSessionOutcome::FallbackToSoftware(reason)) if allow_hw => {
                warn!(path = %path.display(), %reason, "HW video decode failed on stream; falling back to software");
                allow_hw = false;
            }
            Err(VideoSessionOutcome::FallbackToSoftware(reason))
            | Err(VideoSessionOutcome::Fatal(reason)) => {
                warn!(path = %path.display(), %reason, "video decoder stopped");
                *shared.backend_name.lock() = "error".to_string();
                return;
            }
        }
    }
}

enum VideoSessionOutcome {
    Restart,
    FallbackToSoftware(String),
    Fatal(String),
}

fn run_video_session(
    path: &Path,
    shared: &Arc<WorkerSharedState>,
    allow_hw: bool,
) -> std::result::Result<(), VideoSessionOutcome> {
    let mut ictx = ffmpeg::format::input(path)
        .map_err(|e| VideoSessionOutcome::Fatal(format!("open input: {e}")))?;

    let video_stream_idx = ictx
        .streams()
        .best(Type::Video)
        .ok_or_else(|| VideoSessionOutcome::Fatal("no video stream found".to_string()))?
        .index();

    let audio_stream_idx = ictx.streams().best(Type::Audio).map(|s| s.index());

    let (video_tb, avg_fps) = {
        let stream = ictx.stream(video_stream_idx).unwrap();
        let tb = stream.time_base();
        let tb_f = (tb.numerator() as f64) / (tb.denominator().max(1) as f64);
        let rate = stream.avg_frame_rate();
        let fps = if rate.denominator() > 0 && rate.numerator() > 0 {
            (rate.numerator() as f64 / rate.denominator() as f64).clamp(1.0, 240.0)
        } else {
            30.0
        };
        (tb_f, fps)
    };

    shared
        .frame_interval_us
        .store((1_000_000.0 / avg_fps).round() as u64, Ordering::Relaxed);

    let active_vk_bridge = shared.vk_bridge.lock().clone().filter(|b| b.is_alive());
    let mut video_dec = {
        let stream = ictx.stream(video_stream_idx).unwrap();
        open_video_decoder(&stream, allow_hw, active_vk_bridge.as_ref())
            .map_err(|e| VideoSessionOutcome::Fatal(format!("open video decoder: {e}")))?
    };

    *shared.backend_name.lock() = video_dec.backend_name.to_string();
    info!(
        path = %path.display(),
        backend = video_dec.backend_name,
        fps = avg_fps,
        has_audio = audio_stream_idx.is_some(),
        "started Vitrail video stream"
    );

    let mut audio_dec: Option<ffmpeg::decoder::Audio> = audio_stream_idx.and_then(|idx| {
        let stream = ictx.stream(idx)?;
        let ctx = ffmpeg::codec::context::Context::from_parameters(stream.parameters()).ok()?;
        ctx.decoder().audio().ok()
    });
    let mut audio_resampler: Option<StereoF32Resampler> = None;
    let mut audio_pcm_scratch: Vec<f32> = Vec::with_capacity(4096);
    let mut audio_sink = DemandAudioSink::new();

    let mut raw_frame = ffmpeg::frame::Video::empty();
    let mut sw_transfer_frame = ffmpeg::frame::Video::empty();
    let mut audio_frame = ffmpeg::frame::Audio::empty();
    let mut scaler_cache: Option<(Pixel, u32, u32, scaling::Context)> = None;
    let mut frame_pool: Vec<Arc<DecodedYuvFrame>> = Vec::with_capacity(3);

    let mut decoded_any_frame = false;
    let mut packets_since_seek = 0usize;
    let mut seq = shared.frame_seq.load(Ordering::Relaxed);
    let mut first_pts_secs: Option<f64> = None;
    let mut loop_anchor = Instant::now();
    let mut last_pts_secs = 0.0_f64;

    loop {
        if shared.stop.load(Ordering::Acquire) {
            return Ok(());
        }

        // If the shared Vulkan VkDevice was torn down (e.g. PrepareForSleep), release the
        // FFmpeg AVVulkanDeviceContext immediately and restart cleanly.
        if let Some(hw_ctx) = &video_dec.shared_vk_hw_ctx
            && !hw_ctx.bridge().is_alive()
        {
            return Err(VideoSessionOutcome::Restart);
        }

        // Park cleanly at 0% CPU and close audio sink when paused.
        if shared.is_effectively_paused() {
            audio_sink.stop();
            let mut ctrl = shared.control.lock();
            while !shared.stop.load(Ordering::Acquire) && shared.is_effectively_paused() {
                shared.control_cvar.wait(&mut ctrl);
            }
            if shared.stop.load(Ordering::Acquire) {
                return Ok(());
            }
            let speed = ctrl.speed.max(0.1) as f64;
            loop_anchor =
                Instant::now() - Duration::from_secs_f64((last_pts_secs / speed).max(0.0));
        }

        let mut packet = ffmpeg::Packet::empty();
        let read_res = packet.read(&mut ictx);

        let eof = match read_res {
            Ok(()) => false,
            Err(ffmpeg::Error::Eof) => true,
            Err(err) => {
                debug!(%err, "packet read error; restarting loop");
                true
            }
        };

        if eof {
            let _ = video_dec.decoder.send_eof();
            drain_video_frames(
                &mut video_dec,
                &mut raw_frame,
                &mut sw_transfer_frame,
                &mut scaler_cache,
                &mut frame_pool,
                shared,
                video_tb,
                avg_fps,
                &mut first_pts_secs,
                &mut loop_anchor,
                &mut last_pts_secs,
                &mut seq,
                &mut decoded_any_frame,
            )?;

            // Seamless loop back to start without clearing last displayed frame.
            // Use `av_seek_frame(..., 0, AVSEEK_FLAG_BACKWARD)` (not `..0` whose exclusive
            // max_ts=-1 fails whenever stream start_pts >= 0). If seek fails or yielded zero
            // packets since the last seek, cleanly reopen the stream via `Restart`.
            let seek_ret =
                unsafe { ffi::av_seek_frame(ictx.as_mut_ptr(), -1, 0, ffi::AVSEEK_FLAG_BACKWARD) };
            if seek_ret < 0 || packets_since_seek == 0 {
                debug!(
                    path = %path.display(),
                    seek_ret,
                    packets_since_seek,
                    "seek to start failed or stalled at EOF; restarting video session"
                );
                return Err(VideoSessionOutcome::Restart);
            }
            debug!(
                path = %path.display(),
                packets_since_seek,
                "looping video stream back to start"
            );
            video_dec.decoder.flush();
            if let Some(ad) = &mut audio_dec {
                ad.flush();
            }
            packets_since_seek = 0;
            first_pts_secs = None;
            last_pts_secs = 0.0;
            loop_anchor = Instant::now();
            continue;
        }

        packets_since_seek += 1;
        let stream_index = packet.stream();
        if stream_index == video_stream_idx {
            if let Err(err) = video_dec.decoder.send_packet(&packet) {
                if !decoded_any_frame && video_dec.hw_pix_fmt.is_some() {
                    return Err(VideoSessionOutcome::FallbackToSoftware(format!(
                        "HW send_packet failed: {err}"
                    )));
                }
                debug!(%err, "skipping corrupt video packet");
                continue;
            }
            drain_video_frames(
                &mut video_dec,
                &mut raw_frame,
                &mut sw_transfer_frame,
                &mut scaler_cache,
                &mut frame_pool,
                shared,
                video_tb,
                avg_fps,
                &mut first_pts_secs,
                &mut loop_anchor,
                &mut last_pts_secs,
                &mut seq,
                &mut decoded_any_frame,
            )?;
        } else if Some(stream_index) == audio_stream_idx {
            let (muted, volume) = {
                let c = shared.control.lock();
                (c.muted, c.volume)
            };
            if muted || volume <= 0.001 {
                audio_sink.stop();
                continue;
            }
            if let Some(ad) = &mut audio_dec
                && ad.send_packet(&packet).is_ok()
            {
                while ad.receive_frame(&mut audio_frame).is_ok() {
                    let need_new = audio_resampler
                        .as_ref()
                        .map(|r| !r.matches_frame(&audio_frame))
                        .unwrap_or(true);
                    if need_new {
                        audio_resampler = StereoF32Resampler::for_frame(&audio_frame);
                    }
                    if let Some(resampler) = &mut audio_resampler {
                        audio_pcm_scratch.clear();
                        if resampler.convert_frame(&audio_frame, &mut audio_pcm_scratch)
                            && !audio_pcm_scratch.is_empty()
                        {
                            let mut scaled = Vec::with_capacity(audio_pcm_scratch.len() * 4);
                            for &s in &audio_pcm_scratch {
                                scaled.extend_from_slice(
                                    &(s * volume).clamp(-1.0, 1.0).to_le_bytes(),
                                );
                            }
                            audio_sink.push_pcm(scaled);
                        }
                    }
                }
            }
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn drain_video_frames(
    video_dec: &mut OpenedVideoDecoder,
    raw_frame: &mut ffmpeg::frame::Video,
    sw_transfer_frame: &mut ffmpeg::frame::Video,
    scaler_cache: &mut Option<(Pixel, u32, u32, scaling::Context)>,
    frame_pool: &mut Vec<Arc<DecodedYuvFrame>>,
    shared: &Arc<WorkerSharedState>,
    video_tb: f64,
    avg_fps: f64,
    first_pts_secs: &mut Option<f64>,
    loop_anchor: &mut Instant,
    last_pts_secs: &mut f64,
    seq: &mut u64,
    decoded_any_frame: &mut bool,
) -> std::result::Result<(), VideoSessionOutcome> {
    loop {
        match video_dec.decoder.receive_frame(raw_frame) {
            Ok(()) => {
                let pts_secs = raw_frame
                    .timestamp()
                    .map(|ts| ts as f64 * video_tb)
                    .unwrap_or(*last_pts_secs + (1.0 / avg_fps));

                let base = *first_pts_secs.get_or_insert(pts_secs);
                let rel_pts = (pts_secs - base).max(0.0);
                *last_pts_secs = rel_pts;

                let speed = shared.control.lock().speed.max(0.1) as f64;
                let frame_interval_us = (1_000_000.0 / (avg_fps * speed)).round() as u64;
                shared
                    .frame_interval_us
                    .store(frame_interval_us, Ordering::Relaxed);

                let target_instant = *loop_anchor + Duration::from_secs_f64(rel_pts / speed);
                let now = Instant::now();
                if target_instant > now {
                    let wait_dur = (target_instant - now).min(Duration::from_millis(250));
                    let mut ctrl = shared.control.lock();
                    if !shared.stop.load(Ordering::Acquire) && !shared.is_effectively_paused() {
                        let _ = shared.control_cvar.wait_for(&mut ctrl, wait_dur);
                    }
                }
                if shared.stop.load(Ordering::Acquire) {
                    return Ok(());
                }

                // If the shared Vulkan VkDevice is shutting down, exit immediately to release AVBufferRefs.
                if let Some(hw_ctx) = &video_dec.shared_vk_hw_ctx
                    && !hw_ctx.bridge().is_alive()
                {
                    return Err(VideoSessionOutcome::Restart);
                }

                *seq = seq.wrapping_add(1);

                // Zero-copy GPU path: when decoding onto our shared Vulkan VkDevice in NV12 with
                // even dimensions, publish a refcounted AVFrame directly — 0 bytes copied to CPU!
                #[cfg(vitrail_vk_video_zerocopy)]
                if !shared.force_cpu_transfer.load(Ordering::Acquire)
                    && let Some(hw_ctx) = &video_dec.shared_vk_hw_ctx
                    && let Some(hw_fmt) = video_dec.hw_pix_fmt
                    && unsafe { (*raw_frame.as_ptr()).format } == hw_fmt.0
                {
                    let w = raw_frame.width();
                    let h = raw_frame.height();
                    let is_nv12_sw = unsafe {
                        let fc_ref = (*raw_frame.as_ptr()).hw_frames_ctx;
                        if fc_ref.is_null() {
                            false
                        } else {
                            let fc = (*fc_ref).data as *const ffi::AVHWFramesContext;
                            !fc.is_null() && (*fc).sw_format == ffi::AVPixelFormat::NV12
                        }
                    };
                    if is_nv12_sw
                        && w >= 16
                        && h >= 16
                        && w.is_multiple_of(2)
                        && h.is_multiple_of(2)
                    {
                        let color_matrix = detect_color_matrix(raw_frame, h);
                        let full_range = raw_frame.color_range() == ColorRange::JPEG;
                        if let Ok(vk_frame) = unsafe {
                            DecodedVkVideoFrame::clone_from_avframe(
                                raw_frame.as_ptr(),
                                *seq,
                                w,
                                h,
                                color_matrix == YuvColorMatrix::Bt601,
                                full_range,
                                Arc::clone(hw_ctx.bridge()),
                            )
                        } {
                            *decoded_any_frame = true;
                            *shared.latest_frame.lock() =
                                Some(DecodedFrameData::GpuVulkan(Arc::new(vk_frame)));
                            shared.frame_seq.store(*seq, Ordering::Release);
                            continue;
                        }
                    }
                }

                let frame_for_extract: &ffmpeg::frame::Video = if let Some(hw_fmt) =
                    video_dec.hw_pix_fmt
                    && unsafe { (*raw_frame.as_ptr()).format } == hw_fmt.0
                {
                    let ret = unsafe {
                        ffi::av_frame_unref(sw_transfer_frame.as_mut_ptr());
                        ffi::av_hwframe_transfer_data(
                            sw_transfer_frame.as_mut_ptr(),
                            raw_frame.as_ptr(),
                            0,
                        )
                    };
                    if ret < 0 {
                        if !*decoded_any_frame {
                            return Err(VideoSessionOutcome::FallbackToSoftware(format!(
                                "av_hwframe_transfer_data failed ({ret})"
                            )));
                        }
                        continue;
                    }
                    unsafe {
                        let _ = ffi::av_frame_copy_props(
                            sw_transfer_frame.as_mut_ptr(),
                            raw_frame.as_ptr(),
                        );
                    }
                    sw_transfer_frame
                } else {
                    raw_frame
                };

                // Reuse a free pooled YUV frame buffer in-place (`strong_count == 1`) so
                // 4K video playback performs 0 heap allocations per frame instead of ~620 MB/s.
                let reusable_idx = frame_pool.iter().position(|f| Arc::strong_count(f) == 1);
                let publish_res = if let Some(slot_idx) = reusable_idx {
                    let slot = &mut frame_pool[slot_idx];
                    let frame_mut = Arc::get_mut(slot).expect("unique pooled frame");
                    extract_yuv_frame_into(frame_for_extract, *seq, scaler_cache, frame_mut)
                        .map(|()| Arc::clone(slot))
                } else {
                    let mut fresh = DecodedYuvFrame {
                        seq: *seq,
                        width: 1,
                        height: 1,
                        planes: YuvPlanes::Nv12 {
                            y: Vec::new(),
                            uv: Vec::new(),
                        },
                        color_matrix: YuvColorMatrix::Bt709,
                        full_range: false,
                    };
                    extract_yuv_frame_into(frame_for_extract, *seq, scaler_cache, &mut fresh).map(
                        |()| {
                            let arc = Arc::new(fresh);
                            if frame_pool.len() < 3 {
                                frame_pool.push(Arc::clone(&arc));
                            }
                            arc
                        },
                    )
                };

                match publish_res {
                    Ok(published) => {
                        *decoded_any_frame = true;
                        *shared.latest_frame.lock() = Some(DecodedFrameData::Cpu(published));
                        shared.frame_seq.store(*seq, Ordering::Release);
                    }
                    Err(err) => {
                        if !*decoded_any_frame && video_dec.hw_pix_fmt.is_some() {
                            return Err(VideoSessionOutcome::FallbackToSoftware(err.to_string()));
                        }
                        debug!(%err, "failed to extract YUV frame");
                    }
                }
            }
            Err(ffmpeg::Error::Other { errno })
                if std::io::Error::from_raw_os_error(errno).kind()
                    == std::io::ErrorKind::WouldBlock =>
            {
                break;
            }
            Err(ffmpeg::Error::Eof) => break,
            Err(err) => {
                if !*decoded_any_frame && video_dec.hw_pix_fmt.is_some() {
                    return Err(VideoSessionOutcome::FallbackToSoftware(format!(
                        "HW receive_frame failed: {err}"
                    )));
                }
                break;
            }
        }
    }
    Ok(())
}

struct VideoPipelineCache {
    format: wgpu::TextureFormat,
    pipeline: wgpu::RenderPipeline,
    bind_group_layout: wgpu::BindGroupLayout,
    uniform_buffer: wgpu::Buffer,
    sampler: wgpu::Sampler,
}

#[derive(Debug)]
pub struct DmaBufPlane {
    pub fd: std::os::fd::OwnedFd,
    pub offset: u32,
    pub stride: u32,
}

#[derive(Debug)]
pub struct DmaBufFrameExport {
    pub drm_format: u32,
    pub modifier: u64,
    pub width: u32,
    pub height: u32,
    pub planes: Vec<DmaBufPlane>,
}

/// Returns `true` when zero-copy DMA-BUF presentation can be negotiated for the active decoder
/// (`vaapi`) and Wayland compositor (`DRM_FORMAT_NV12`). Falls back cleanly to `WgpuBaseline`
/// on software decode or drivers without compatible DRM-PRIME export.
pub fn can_use_direct_dmabuf(hw_backend: Option<&str>, compositor_nv12: bool) -> bool {
    compositor_nv12 && hw_backend.is_some_and(|b| b.eq_ignore_ascii_case("vaapi"))
}
pub struct VideoWallpaper {
    pool: SharedVideoPool,
    path: PathBuf,
    fit: VideoFitMode,
    align_x: f32,
    align_y: f32,
    speed: f32,
    muted: bool,
    volume: f32,
    paused: bool,
    compositor_dmabuf_nv12: bool,
    stream: Arc<SharedVideoStream>,
    rendered_seq: u64,
    bound_planes_gen: u64,
    dirty_params: bool,
    last_surface_size: [u32; 2],
    pipeline: Option<VideoPipelineCache>,
    bind_group: Option<wgpu::BindGroup>,
}

impl VideoWallpaper {
    pub fn from_spec(spec: &WallpaperSpec, pool: &SharedVideoPool) -> Result<Self> {
        Self::from_spec_with_pause(spec, pool, false)
    }

    pub fn from_spec_with_pause(
        spec: &WallpaperSpec,
        pool: &SharedVideoPool,
        start_paused: bool,
    ) -> Result<Self> {
        let WallpaperSpec::Video {
            path,
            fit,
            align_x,
            align_y,
            speed,
            muted,
            volume,
        } = spec
        else {
            anyhow::bail!("VideoWallpaper requires WallpaperSpec::Video");
        };

        let stream = pool.acquire_with_pause(path, *speed, *muted, *volume, start_paused);
        if !start_paused {
            stream.shared.control_cvar.notify_all();
        }

        Ok(Self {
            pool: pool.clone(),
            path: path.clone(),
            fit: *fit,
            align_x: align_x.clamp(0.0, 1.0),
            align_y: align_y.clamp(0.0, 1.0),
            speed: *speed,
            muted: *muted,
            volume: *volume,
            paused: start_paused,
            compositor_dmabuf_nv12: false,
            stream,
            rendered_seq: 0,
            bound_planes_gen: 0,
            dirty_params: true,
            last_surface_size: [0, 0],
            pipeline: None,
            bind_group: None,
        })
    }

    pub fn set_compositor_dmabuf_nv12(&mut self, supported: bool) {
        self.compositor_dmabuf_nv12 = supported;
    }

    pub fn presentation_path(&self) -> VideoPresentationPath {
        let backend = self.stream.backend_name();
        if can_use_direct_dmabuf(Some(backend.as_str()), self.compositor_dmabuf_nv12) {
            VideoPresentationPath::DirectDmaBuf
        } else {
            VideoPresentationPath::WgpuBaseline
        }
    }

    fn ensure_pipeline(&mut self, gpu: &GpuContext, format: wgpu::TextureFormat) {
        let needs_build = match &self.pipeline {
            Some(p) => p.format != format,
            None => true,
        };
        if !needs_build {
            return;
        }
        self.bind_group = None;
        self.bound_planes_gen = 0;

        let shader = gpu
            .device
            .create_shader_module(wgpu::ShaderModuleDescriptor {
                label: Some("vitrail-video-yuv-shader"),
                source: wgpu::ShaderSource::Wgsl(VIDEO_YUV_WGSL.into()),
            });

        let uniform_buffer = gpu.device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("vitrail-video-uniforms"),
            size: std::mem::size_of::<VideoUniforms>() as u64,
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });

        let sampler = gpu.device.create_sampler(&wgpu::SamplerDescriptor {
            label: Some("vitrail-video-linear-sampler"),
            address_mode_u: wgpu::AddressMode::ClampToEdge,
            address_mode_v: wgpu::AddressMode::ClampToEdge,
            mag_filter: wgpu::FilterMode::Linear,
            min_filter: wgpu::FilterMode::Linear,
            ..Default::default()
        });

        let tex_entry = |binding| wgpu::BindGroupLayoutEntry {
            binding,
            visibility: wgpu::ShaderStages::FRAGMENT,
            ty: wgpu::BindingType::Texture {
                sample_type: wgpu::TextureSampleType::Float { filterable: true },
                view_dimension: wgpu::TextureViewDimension::D2,
                multisampled: false,
            },
            count: None,
        };

        let bind_group_layout =
            gpu.device
                .create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
                    label: Some("vitrail-video-bgl"),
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
                        tex_entry(1),
                        tex_entry(2),
                        tex_entry(3),
                        tex_entry(4),
                        wgpu::BindGroupLayoutEntry {
                            binding: 5,
                            visibility: wgpu::ShaderStages::FRAGMENT,
                            ty: wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Filtering),
                            count: None,
                        },
                    ],
                });

        let pipeline_layout = gpu
            .device
            .create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
                label: Some("vitrail-video-layout"),
                bind_group_layouts: &[Some(&bind_group_layout)],
                immediate_size: 0,
            });

        let pipeline = gpu
            .device
            .create_render_pipeline(&wgpu::RenderPipelineDescriptor {
                label: Some("vitrail-video-pipeline"),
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

        self.pipeline = Some(VideoPipelineCache {
            format,
            pipeline,
            bind_group_layout,
            uniform_buffer,
            sampler,
        });
    }

    /// Ensures the shared GPU YUV plane textures exist on `self.stream`, uploads or
    /// GPU-to-GPU copies the decoded frame AT MOST ONCE per `frame.seq` across all monitors,
    /// and keeps this output's `BindGroup` synchronized with the shared plane views.
    fn ensure_and_upload_shared_planes(&mut self, gpu: &GpuContext, frame: &DecodedFrameData) {
        let width = frame.width();
        let height = frame.height();
        let is_nv12 = frame.is_nv12();
        let want_concurrent_vk = matches!(frame, DecodedFrameData::GpuVulkan(_));
        let (cw, ch) = chroma_dims(width, height);
        let pipe = self.pipeline.as_ref().expect("pipeline ready");

        let mut planes_guard = self.stream.shared.gpu_planes.lock();
        let needs_new = match planes_guard.as_ref() {
            Some(p) => {
                p.width != width
                    || p.height != height
                    || p.is_nv12 != is_nv12
                    || p.is_concurrent_vk != want_concurrent_vk
            }
            None => true,
        };
        if needs_new {
            let make_tex = |label, w, h, format| {
                gpu.device.create_texture(&wgpu::TextureDescriptor {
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
                    usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
                    view_formats: &[],
                })
            };

            let mut actual_concurrent = false;
            let (tex_y, tex_uv, tex_u, tex_v) = if let DecodedFrameData::GpuVulkan(vk_f) = frame {
                match (
                    vk_f.bridge().create_concurrent_plane_texture(
                        &gpu.device,
                        &gpu.queue,
                        "vitrail-y-zc",
                        width,
                        height,
                        wgpu::TextureFormat::R8Unorm,
                    ),
                    vk_f.bridge().create_concurrent_plane_texture(
                        &gpu.device,
                        &gpu.queue,
                        "vitrail-uv-zc",
                        cw,
                        ch,
                        wgpu::TextureFormat::Rg8Unorm,
                    ),
                ) {
                    (Ok(ty), Ok(tuv)) => {
                        actual_concurrent = true;
                        (
                            ty,
                            tuv,
                            make_tex("vitrail-u-dummy", 1, 1, wgpu::TextureFormat::R8Unorm),
                            make_tex("vitrail-v-dummy", 1, 1, wgpu::TextureFormat::R8Unorm),
                        )
                    }
                    (res_y, res_uv) => {
                        warn!(
                            err_y = ?res_y.err(),
                            err_uv = ?res_uv.err(),
                            "failed creating concurrent Vulkan video planes; falling back to CPU transfer"
                        );
                        self.stream
                            .shared
                            .force_cpu_transfer
                            .store(true, Ordering::Release);
                        (
                            make_tex("vitrail-y", width, height, wgpu::TextureFormat::R8Unorm),
                            make_tex("vitrail-uv", cw, ch, wgpu::TextureFormat::Rg8Unorm),
                            make_tex("vitrail-u-dummy", 1, 1, wgpu::TextureFormat::R8Unorm),
                            make_tex("vitrail-v-dummy", 1, 1, wgpu::TextureFormat::R8Unorm),
                        )
                    }
                }
            } else {
                let ty = make_tex("vitrail-y", width, height, wgpu::TextureFormat::R8Unorm);
                let (tuv, tu, tv) = if is_nv12 {
                    (
                        make_tex("vitrail-uv", cw, ch, wgpu::TextureFormat::Rg8Unorm),
                        make_tex("vitrail-u-dummy", 1, 1, wgpu::TextureFormat::R8Unorm),
                        make_tex("vitrail-v-dummy", 1, 1, wgpu::TextureFormat::R8Unorm),
                    )
                } else {
                    (
                        make_tex("vitrail-uv-dummy", 1, 1, wgpu::TextureFormat::Rg8Unorm),
                        make_tex("vitrail-u", cw, ch, wgpu::TextureFormat::R8Unorm),
                        make_tex("vitrail-v", cw, ch, wgpu::TextureFormat::R8Unorm),
                    )
                };
                (ty, tuv, tu, tv)
            };

            let view_y = tex_y.create_view(&wgpu::TextureViewDescriptor::default());
            let view_uv = tex_uv.create_view(&wgpu::TextureViewDescriptor::default());
            let view_u = tex_u.create_view(&wgpu::TextureViewDescriptor::default());
            let view_v = tex_v.create_view(&wgpu::TextureViewDescriptor::default());
            let generation = NEXT_VIDEO_PLANE_GEN.fetch_add(1, Ordering::Relaxed);

            *planes_guard = Some(SharedGpuVideoPlanes {
                generation,
                width,
                height,
                is_nv12,
                is_concurrent_vk: actual_concurrent,
                wgpu_tracked_sampled: false,
                uploaded_seq: 0,
                tex_y,
                tex_uv,
                tex_u,
                tex_v,
                view_y,
                view_uv,
                view_u,
                view_v,
            });
        }

        let planes = planes_guard.as_mut().expect("shared video planes ready");
        let seq = frame.seq();
        if planes.uploaded_seq != seq {
            match frame {
                DecodedFrameData::GpuVulkan(vk_frame) => {
                    if planes.is_concurrent_vk
                        && let Err(err) = vk_frame.bridge().copy_nv12_frame_to_planes(
                            &gpu.device,
                            vk_frame,
                            &planes.tex_y,
                            &planes.tex_uv,
                            width,
                            height,
                            planes.wgpu_tracked_sampled,
                        )
                    {
                        warn!(%err, "Vulkan zero-copy video plane copy failed; falling back to CPU transfer");
                        self.stream
                            .shared
                            .force_cpu_transfer
                            .store(true, Ordering::Release);
                    }
                }
                DecodedFrameData::Cpu(cpu_frame) => match &cpu_frame.planes {
                    YuvPlanes::Nv12 { y, uv } => {
                        gpu.queue.write_texture(
                            wgpu::TexelCopyTextureInfo {
                                texture: &planes.tex_y,
                                mip_level: 0,
                                origin: wgpu::Origin3d::ZERO,
                                aspect: wgpu::TextureAspect::All,
                            },
                            y,
                            wgpu::TexelCopyBufferLayout {
                                offset: 0,
                                bytes_per_row: Some(width),
                                rows_per_image: Some(height),
                            },
                            wgpu::Extent3d {
                                width,
                                height,
                                depth_or_array_layers: 1,
                            },
                        );
                        gpu.queue.write_texture(
                            wgpu::TexelCopyTextureInfo {
                                texture: &planes.tex_uv,
                                mip_level: 0,
                                origin: wgpu::Origin3d::ZERO,
                                aspect: wgpu::TextureAspect::All,
                            },
                            uv,
                            wgpu::TexelCopyBufferLayout {
                                offset: 0,
                                bytes_per_row: Some(cw * 2),
                                rows_per_image: Some(ch),
                            },
                            wgpu::Extent3d {
                                width: cw,
                                height: ch,
                                depth_or_array_layers: 1,
                            },
                        );
                    }
                    YuvPlanes::I420 { y, u, v } => {
                        gpu.queue.write_texture(
                            wgpu::TexelCopyTextureInfo {
                                texture: &planes.tex_y,
                                mip_level: 0,
                                origin: wgpu::Origin3d::ZERO,
                                aspect: wgpu::TextureAspect::All,
                            },
                            y,
                            wgpu::TexelCopyBufferLayout {
                                offset: 0,
                                bytes_per_row: Some(width),
                                rows_per_image: Some(height),
                            },
                            wgpu::Extent3d {
                                width,
                                height,
                                depth_or_array_layers: 1,
                            },
                        );
                        for (tex, data) in [(&planes.tex_u, u), (&planes.tex_v, v)] {
                            gpu.queue.write_texture(
                                wgpu::TexelCopyTextureInfo {
                                    texture: tex,
                                    mip_level: 0,
                                    origin: wgpu::Origin3d::ZERO,
                                    aspect: wgpu::TextureAspect::All,
                                },
                                data,
                                wgpu::TexelCopyBufferLayout {
                                    offset: 0,
                                    bytes_per_row: Some(cw),
                                    rows_per_image: Some(ch),
                                },
                                wgpu::Extent3d {
                                    width: cw,
                                    height: ch,
                                    depth_or_array_layers: 1,
                                },
                            );
                        }
                    }
                },
            }
            planes.uploaded_seq = seq;
        }

        if self.bind_group.is_none() || self.bound_planes_gen != planes.generation {
            self.bind_group = Some(gpu.device.create_bind_group(&wgpu::BindGroupDescriptor {
                label: Some("vitrail-video-bg"),
                layout: &pipe.bind_group_layout,
                entries: &[
                    wgpu::BindGroupEntry {
                        binding: 0,
                        resource: pipe.uniform_buffer.as_entire_binding(),
                    },
                    wgpu::BindGroupEntry {
                        binding: 1,
                        resource: wgpu::BindingResource::TextureView(&planes.view_y),
                    },
                    wgpu::BindGroupEntry {
                        binding: 2,
                        resource: wgpu::BindingResource::TextureView(&planes.view_uv),
                    },
                    wgpu::BindGroupEntry {
                        binding: 3,
                        resource: wgpu::BindingResource::TextureView(&planes.view_u),
                    },
                    wgpu::BindGroupEntry {
                        binding: 4,
                        resource: wgpu::BindingResource::TextureView(&planes.view_v),
                    },
                    wgpu::BindGroupEntry {
                        binding: 5,
                        resource: wgpu::BindingResource::Sampler(&pipe.sampler),
                    },
                ],
            }));
            self.bound_planes_gen = planes.generation;
        }
    }
}

impl Drop for VideoWallpaper {
    fn drop(&mut self) {
        if self.paused {
            self.stream
                .shared
                .paused_consumers
                .fetch_sub(1, Ordering::AcqRel);
        }
        self.stream
            .shared
            .active_consumers
            .fetch_sub(1, Ordering::AcqRel);
        self.stream.shared.control_cvar.notify_all();
    }
}

impl WallpaperInstance for VideoWallpaper {
    fn needs_pointer(&self) -> bool {
        false
    }

    fn apply_spec(&mut self, spec: &WallpaperSpec) {
        let WallpaperSpec::Video {
            path,
            fit,
            align_x,
            align_y,
            speed,
            muted,
            volume,
        } = spec
        else {
            return;
        };

        if self.path != *path {
            if self.paused {
                self.stream
                    .shared
                    .paused_consumers
                    .fetch_sub(1, Ordering::AcqRel);
            }
            self.stream
                .shared
                .active_consumers
                .fetch_sub(1, Ordering::AcqRel);
            self.stream.shared.control_cvar.notify_all();

            self.path = path.clone();
            self.stream = self
                .pool
                .acquire_with_pause(path, *speed, *muted, *volume, self.paused);
            self.stream.shared.control_cvar.notify_all();
            self.rendered_seq = 0;
            self.bound_planes_gen = 0;
            self.bind_group = None;
        } else {
            self.stream.update_controls(*speed, *muted, *volume);
        }

        let ax = align_x.clamp(0.0, 1.0);
        let ay = align_y.clamp(0.0, 1.0);
        if self.fit != *fit || (self.align_x - ax).abs() > 1e-4 || (self.align_y - ay).abs() > 1e-4
        {
            self.fit = *fit;
            self.align_x = ax;
            self.align_y = ay;
            self.dirty_params = true;
        }
        self.speed = *speed;
        self.muted = *muted;
        self.volume = *volume;
    }

    fn set_paused(&mut self, paused: bool) {
        if self.paused == paused {
            return;
        }
        self.paused = paused;
        if paused {
            self.stream
                .shared
                .paused_consumers
                .fetch_add(1, Ordering::AcqRel);
        } else {
            self.stream
                .shared
                .paused_consumers
                .fetch_sub(1, Ordering::AcqRel);
        }
        self.stream.shared.control_cvar.notify_all();
    }

    fn has_initial_frame(&self) -> bool {
        self.stream.latest_frame().is_some()
    }

    fn poll_frame_ready(&mut self, _dt: Duration) -> bool {
        self.dirty_params || self.stream.frame_seq() != self.rendered_seq
    }

    fn next_wakeup_delay(&self) -> Option<Duration> {
        // Wake roughly twice per video frame interval (clamped 4..25 ms) for tight PTS latency
        // without running redundant 180 Hz GPU passes.
        let half = self.stream.frame_interval() / 2;
        Some(half.clamp(Duration::from_millis(4), Duration::from_millis(25)))
    }

    fn video_backend_name(&self) -> Option<String> {
        Some(self.stream.backend_name())
    }

    fn presentation_path_name(&self) -> &'static str {
        if self.stream.backend_name() == "vulkan-zerocopy"
            && !self
                .stream
                .shared
                .force_cpu_transfer
                .load(Ordering::Relaxed)
        {
            return "wgpu-yuv-zerocopy";
        }
        match self.presentation_path() {
            VideoPresentationPath::DirectDmaBuf => "direct-dmabuf",
            VideoPresentationPath::WgpuBaseline => "wgpu-yuv",
        }
    }

    fn set_compositor_dmabuf_nv12(&mut self, supported: bool) {
        self.compositor_dmabuf_nv12 = supported;
    }

    fn update(&mut self, _dt: Duration, _target_pointer: [f32; 2]) {}

    fn render(
        &mut self,
        gpu: &GpuContext,
        view: &wgpu::TextureView,
        format: wgpu::TextureFormat,
        physical_size: [u32; 2],
    ) -> Result<()> {
        if self.last_surface_size != physical_size {
            self.last_surface_size = physical_size;
            self.dirty_params = true;
        }

        let Some(frame) = self.stream.latest_frame() else {
            // Render clean black frame while decoder decodes initial keyframe.
            let mut encoder = gpu
                .device
                .create_command_encoder(&wgpu::CommandEncoderDescriptor {
                    label: Some("vitrail-video-clear-encoder"),
                });
            {
                let _pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                    label: Some("vitrail-video-clear"),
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
            }
            gpu.queue.submit(std::iter::once(encoder.finish()));
            return Ok(());
        };

        self.ensure_pipeline(gpu, format);
        self.ensure_and_upload_shared_planes(gpu, &frame);
        self.rendered_seq = frame.seq();
        self.dirty_params = false;

        let pipe = self.pipeline.as_ref().expect("pipeline ready");
        let bind_group = self.bind_group.as_ref().expect("video bind group ready");

        let uniforms = VideoUniforms {
            surface_size: [
                physical_size[0].max(1) as f32,
                physical_size[1].max(1) as f32,
            ],
            video_size: [frame.width() as f32, frame.height() as f32],
            fit_mode: self.fit.shader_id(),
            yuv_mode: if frame.is_nv12() { 0 } else { 1 },
            color_matrix: frame.color_matrix().shader_id(),
            full_range: u32::from(frame.full_range()),
            target_is_srgb: u32::from(format.is_srgb()),
            align_x: self.align_x,
            align_y: self.align_y,
            _pad2: 0,
        };
        gpu.queue
            .write_buffer(&pipe.uniform_buffer, 0, bytemuck::bytes_of(&uniforms));

        let mut encoder = gpu
            .device
            .create_command_encoder(&wgpu::CommandEncoderDescriptor {
                label: Some("vitrail-video-encoder"),
            });
        {
            let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("vitrail-video-yuv-pass"),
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
            pass.set_pipeline(&pipe.pipeline);
            pass.set_bind_group(0, bind_group, &[]);
            pass.draw(0..3, 0..1);
        }
        gpu.queue.submit(std::iter::once(encoder.finish()));
        if let Some(p) = self.stream.shared.gpu_planes.lock().as_mut() {
            p.wgpu_tracked_sampled = true;
        }
        Ok(())
    }

    fn release_gpu_resources(&mut self) {
        self.bind_group = None;
        self.pipeline = None;
        self.bound_planes_gen = 0;
        self.rendered_seq = 0;
        self.dirty_params = true;
        let _ = self.stream.shared.gpu_planes.lock().take();
    }
}

/// Decodes the first video frame of `path` on the calling thread and scales it down to fit
/// within `max_dim x max_dim` as tightly-packed RGB24 bytes. Intended for off-render-thread
/// color extraction (e.g. Matugen) when a standalone video wallpaper has no `preview.*` image.
pub fn extract_video_first_frame_rgb(path: &Path, max_dim: u32) -> Result<(u32, u32, Vec<u8>)> {
    ensure_ffmpeg_initialized();
    let mut ictx = ffmpeg::format::input(path)
        .with_context(|| format!("opening video for frame extraction: {}", path.display()))?;
    let stream = ictx
        .streams()
        .best(Type::Video)
        .context("no video stream found in file")?;
    let stream_idx = stream.index();
    let dec_ctx = ffmpeg::codec::context::Context::from_parameters(stream.parameters())
        .context("building decoder context for video frame extraction")?;
    let mut decoder = dec_ctx
        .decoder()
        .video()
        .context("opening video decoder for frame extraction")?;

    let mut decoded = ffmpeg::util::frame::Video::empty();
    let mut got_frame = false;

    for (pkt_idx, pkt_res) in ictx.packets().enumerate() {
        if pkt_idx > 128 {
            break;
        }
        let Ok((pkt_stream, packet)) = pkt_res else {
            continue;
        };
        if pkt_stream.index() != stream_idx {
            continue;
        }
        if decoder.send_packet(&packet).is_err() {
            continue;
        }
        if decoder.receive_frame(&mut decoded).is_ok() {
            got_frame = true;
            break;
        }
    }
    if !got_frame {
        let _ = decoder.send_eof();
        if decoder.receive_frame(&mut decoded).is_ok() {
            got_frame = true;
        }
    }
    if !got_frame {
        anyhow::bail!("failed to decode any video frame from {}", path.display());
    }

    let src_w = decoded.width().max(1);
    let src_h = decoded.height().max(1);
    let max_d = max_dim.max(16);
    let (dst_w, dst_h) = if src_w <= max_d && src_h <= max_d {
        (src_w, src_h)
    } else if src_w >= src_h {
        let h = ((src_h as u64 * max_d as u64) / src_w as u64).max(1) as u32;
        (max_d, h)
    } else {
        let w = ((src_w as u64 * max_d as u64) / src_h as u64).max(1) as u32;
        (w, max_d)
    };

    let mut scaler = scaling::Context::get(
        decoded.format(),
        src_w,
        src_h,
        Pixel::RGB24,
        dst_w,
        dst_h,
        scaling::Flags::BILINEAR,
    )
    .context("creating RGB24 scaler for video frame extraction")?;

    let mut rgb_frame = ffmpeg::util::frame::Video::empty();
    scaler
        .run(&decoded, &mut rgb_frame)
        .context("scaling extracted video frame to RGB24")?;

    let stride = rgb_frame.stride(0);
    let row_bytes = (dst_w as usize) * 3;
    let src_data = rgb_frame.data(0);
    let mut out = Vec::with_capacity(row_bytes * dst_h as usize);
    for y in 0..dst_h as usize {
        let start = y * stride;
        out.extend_from_slice(&src_data[start..start + row_bytes]);
    }
    Ok((dst_w, dst_h, out))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn video_uniforms_alignment_and_size() {
        assert_eq!(std::mem::size_of::<VideoUniforms>(), 48);
        assert_eq!(std::mem::align_of::<VideoUniforms>(), 4);
    }

    #[test]
    fn chroma_dimensions_handle_odd_resolutions() {
        assert_eq!(chroma_dims(1920, 1080), (960, 540));
        assert_eq!(chroma_dims(1366, 768), (683, 384));
        assert_eq!(chroma_dims(853, 479), (427, 240));
    }

    #[test]
    fn packs_p010le_high_bytes_cleanly() {
        // Two 16-bit LE samples: 0xAB00 and 0x34C0 -> high bytes 0xAB and 0x34.
        let src = [0x00, 0xAB, 0xC0, 0x34, 0xFF, 0xFF]; // stride = 6 bytes, 2 samples
        let packed = pack_p010le_plane_to_8bit(&src, 6, 2, 1);
        assert_eq!(packed, vec![0xAB, 0x34]);
    }

    #[test]
    fn direct_dmabuf_requires_vaapi_and_compositor_nv12() {
        assert!(can_use_direct_dmabuf(Some("vaapi"), true));
        assert!(!can_use_direct_dmabuf(Some("vaapi"), false));
        assert!(!can_use_direct_dmabuf(Some("software"), true));
        assert!(!can_use_direct_dmabuf(None, true));
    }
}
