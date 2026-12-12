//! Demand-driven multi-track audio mixer for Wallpaper Engine 2D Scene `sound` layers.
//!
//! Features:
//! - Deduplicates playback across multiple monitors displaying the same scene via
//!   [`SharedSceneAudioPool`], preventing double-audio echo on dual-monitor setups.
//! - Decodes any FFmpeg-supported audio format (`.mp3`, `.wav`, `.ogg`, `.flac`, `.aac`, `.opus`)
//!   extracted from `SceneVfs` into stereo 48 kHz `f32` PCM via `swr_convert`.
//! - Supports simultaneous sound layers, `loop` / `random` / `single` playback modes,
//!   `mintime` / `maxtime` random silence intervals, `startsilent`, and real-time
//!   per-track gain + master volume/mute updates.
//! - Opens the PipeWire/PulseAudio playback stream **only** while unpaused, unmuted,
//!   and at least one track has audible gain; closes the stream immediately on pause,
//!   mute, fullscreen occlusion, session lock, suspend, or drop.

use ffmpeg_the_third as ffmpeg;
use ffmpeg_the_third::ffi;
use libpulse_binding::sample::{Format as PulseFormat, Spec as PulseSpec};
use libpulse_binding::stream::Direction as PulseDirection;
use libpulse_simple_binding::Simple as PulseSimple;
use parking_lot::{Condvar, Mutex};
use std::collections::{HashMap, VecDeque};
use std::path::{Path, PathBuf};
use std::ptr;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Weak};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};
use tracing::{debug, warn};

pub const MIX_SAMPLE_RATE: u32 = 48_000;
pub const MIX_CHANNELS: usize = 2;
const MIX_CHUNK_FRAMES: usize = 1024; // ~21.3 ms at 48 kHz

/// Safe RAII wrapper around FFmpeg `SwrContext` that resamples any decoded audio frame
/// (any sample rate, sample format, or channel layout) into packed stereo 48 kHz `f32`.
pub struct StereoF32Resampler {
    swr: *mut ffi::SwrContext,
    src_format: ffi::AVSampleFormat,
    src_rate: i32,
    src_channels: i32,
}

// SAFETY: `SwrContext` is exclusively owned by one decoder thread at a time.
unsafe impl Send for StereoF32Resampler {}

impl StereoF32Resampler {
    pub fn for_frame(frame: &ffmpeg::frame::Audio) -> Option<Self> {
        let av = unsafe { &*frame.as_ptr() };
        let src_format: ffi::AVSampleFormat = unsafe { std::mem::transmute(av.format) };
        let src_rate = av.sample_rate;
        let src_channels = av.ch_layout.nb_channels;
        if src_rate <= 0 || src_channels <= 0 {
            return None;
        }

        let mut owned_fallback_layout = None;
        let src_layout_ptr: *const ffi::AVChannelLayout =
            if av.ch_layout.order == ffi::AVChannelOrder::UNSPEC {
                let mut def = unsafe { std::mem::zeroed::<ffi::AVChannelLayout>() };
                unsafe { ffi::av_channel_layout_default(&mut def, src_channels) };
                owned_fallback_layout = Some(def);
                owned_fallback_layout.as_ref().unwrap() as *const _
            } else {
                &av.ch_layout as *const _
            };

        let mut dst_layout = unsafe { std::mem::zeroed::<ffi::AVChannelLayout>() };
        unsafe { ffi::av_channel_layout_default(&mut dst_layout, MIX_CHANNELS as i32) };

        let dst_format: ffi::AVSampleFormat =
            ffmpeg::format::Sample::F32(ffmpeg::format::sample::Type::Packed).into();

        let mut swr: *mut ffi::SwrContext = ptr::null_mut();
        let ret = unsafe {
            ffi::swr_alloc_set_opts2(
                &mut swr,
                &dst_layout,
                dst_format,
                MIX_SAMPLE_RATE as i32,
                src_layout_ptr,
                src_format,
                src_rate,
                0,
                ptr::null_mut(),
            )
        };
        unsafe {
            ffi::av_channel_layout_uninit(&mut dst_layout);
            if let Some(mut fb) = owned_fallback_layout {
                ffi::av_channel_layout_uninit(&mut fb);
            }
        }

        if ret < 0 || swr.is_null() {
            if !swr.is_null() {
                unsafe { ffi::swr_free(&mut swr) };
            }
            return None;
        }

        let init_ret = unsafe { ffi::swr_init(swr) };
        if init_ret < 0 {
            unsafe { ffi::swr_free(&mut swr) };
            return None;
        }

        Some(Self {
            swr,
            src_format,
            src_rate,
            src_channels,
        })
    }

    pub fn matches_frame(&self, frame: &ffmpeg::frame::Audio) -> bool {
        let av = unsafe { &*frame.as_ptr() };
        let fmt: ffi::AVSampleFormat = unsafe { std::mem::transmute(av.format) };
        fmt == self.src_format
            && av.sample_rate == self.src_rate
            && av.ch_layout.nb_channels == self.src_channels
    }

    /// Resamples `frame` into packed interleaved stereo `f32` samples appended to `out`.
    pub fn convert_frame(&mut self, frame: &ffmpeg::frame::Audio, out: &mut Vec<f32>) -> bool {
        let av = unsafe { &*frame.as_ptr() };
        let in_samples = av.nb_samples;
        if in_samples <= 0 {
            return false;
        }

        let max_out = unsafe { ffi::swr_get_out_samples(self.swr, in_samples) };
        if max_out <= 0 {
            return false;
        }

        let prev_len = out.len();
        out.resize(prev_len + (max_out as usize) * MIX_CHANNELS, 0.0);
        let mut out_ptr = unsafe { out.as_mut_ptr().add(prev_len) as *mut u8 };
        let out_ptrs = (&mut out_ptr) as *mut *mut u8;
        let in_ptrs = av.extended_data.cast::<*const u8>();

        // FFmpeg <= 7.1 takes (*mut *mut u8, *mut *const u8), while FFmpeg 8+ takes
        // (*const *mut u8, *const *const u8); `as _` bridges both ABIs cleanly.
        #[allow(clippy::unnecessary_cast)]
        let converted =
            unsafe { ffi::swr_convert(self.swr, out_ptrs as _, max_out, in_ptrs as _, in_samples) };
        if converted <= 0 {
            out.truncate(prev_len);
            return false;
        }
        out.truncate(prev_len + (converted as usize) * MIX_CHANNELS);
        true
    }
}

impl Drop for StereoF32Resampler {
    fn drop(&mut self) {
        if !self.swr.is_null() {
            unsafe { ffi::swr_free(&mut self.swr) };
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SoundPlaybackMode {
    Loop,
    Random,
    Single,
}

impl SoundPlaybackMode {
    pub fn parse(raw: Option<&str>) -> Self {
        match raw
            .map(str::trim)
            .unwrap_or("loop")
            .to_ascii_lowercase()
            .as_str()
        {
            "random" => Self::Random,
            "single" => Self::Single,
            _ => Self::Loop,
        }
    }
}

#[derive(Debug, Clone)]
pub struct SceneSoundTrackSpec {
    pub name: String,
    pub files: Vec<PathBuf>,
    pub mode: SoundPlaybackMode,
    pub min_time: f32,
    pub max_time: f32,
    pub start_silent: bool,
    pub initial_gain: f32,
}

struct AudioControlState {
    active_viewers: usize,
    muted: bool,
    master_volume: f32,
    track_gains: Vec<f32>,
}

struct SharedSceneAudioInner {
    stop: AtomicBool,
    control: Mutex<AudioControlState>,
    cvar: Condvar,
}

impl SharedSceneAudioInner {
    fn should_play(ctrl: &AudioControlState) -> bool {
        ctrl.active_viewers > 0
            && !ctrl.muted
            && ctrl.master_volume > 0.001
            && ctrl.track_gains.iter().any(|&g| g > 0.001)
    }
}

struct SharedSceneAudio {
    inner: Arc<SharedSceneAudioInner>,
    worker: Mutex<Option<JoinHandle<()>>>,
}

impl SharedSceneAudio {
    fn spawn(
        scene_path: PathBuf,
        tracks: Vec<SceneSoundTrackSpec>,
        muted: bool,
        master_volume: f32,
    ) -> Self {
        let initial_gains: Vec<f32> = tracks
            .iter()
            .map(|t| t.initial_gain.clamp(0.0, 2.0))
            .collect();
        let inner = Arc::new(SharedSceneAudioInner {
            stop: AtomicBool::new(false),
            control: Mutex::new(AudioControlState {
                active_viewers: 1,
                muted,
                master_volume: master_volume.clamp(0.0, 1.0),
                track_gains: initial_gains,
            }),
            cvar: Condvar::new(),
        });

        let inner_thread = inner.clone();
        let handle = thread::Builder::new()
            .name("vitrail-scene-audio".to_string())
            .spawn(move || {
                mixer_thread_main(scene_path, tracks, inner_thread);
            })
            .expect("spawn vitrail-scene-audio thread");

        Self {
            inner,
            worker: Mutex::new(Some(handle)),
        }
    }

    fn add_viewer(&self) {
        let mut ctrl = self.inner.control.lock();
        ctrl.active_viewers = ctrl.active_viewers.saturating_add(1);
        self.inner.cvar.notify_all();
    }

    fn remove_viewer(&self) {
        let mut ctrl = self.inner.control.lock();
        ctrl.active_viewers = ctrl.active_viewers.saturating_sub(1);
        self.inner.cvar.notify_all();
    }

    fn update_controls(&self, muted: bool, master_volume: f32, track_gains: &[f32]) {
        let mut ctrl = self.inner.control.lock();
        ctrl.muted = muted;
        ctrl.master_volume = master_volume.clamp(0.0, 1.0);
        if ctrl.track_gains.len() == track_gains.len() {
            for (dst, &src) in ctrl.track_gains.iter_mut().zip(track_gains) {
                *dst = src.clamp(0.0, 2.0);
            }
        }
        self.inner.cvar.notify_all();
    }
}

impl Drop for SharedSceneAudio {
    fn drop(&mut self) {
        self.inner.stop.store(true, Ordering::Release);
        {
            let _guard = self.inner.control.lock();
            self.inner.cvar.notify_all();
        }
        if let Some(handle) = self.worker.lock().take() {
            let _ = handle.join();
        }
    }
}

/// Per-output lease onto a deduplicated [`SharedSceneAudio`] mixer.
/// Tracks this output's paused state so audio stops automatically once every
/// output showing the scene is paused, locked, or dropped.
pub struct SceneAudioLease {
    shared: Arc<SharedSceneAudio>,
    paused: bool,
}

impl SceneAudioLease {
    pub fn set_paused(&mut self, paused: bool) {
        if self.paused == paused {
            return;
        }
        self.paused = paused;
        if paused {
            self.shared.remove_viewer();
        } else {
            self.shared.add_viewer();
        }
    }

    pub fn update_controls(&self, muted: bool, master_volume: f32, track_gains: &[f32]) {
        self.shared
            .update_controls(muted, master_volume, track_gains);
    }
}

impl Drop for SceneAudioLease {
    fn drop(&mut self) {
        if !self.paused {
            self.shared.remove_viewer();
        }
    }
}

#[derive(Default, Clone)]
pub struct SharedSceneAudioPool {
    mixers: Arc<Mutex<HashMap<PathBuf, Weak<SharedSceneAudio>>>>,
}

impl SharedSceneAudioPool {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn acquire(
        &self,
        scene_path: &Path,
        tracks: Vec<SceneSoundTrackSpec>,
        muted: bool,
        master_volume: f32,
    ) -> Option<SceneAudioLease> {
        if tracks.is_empty() {
            return None;
        }
        let key = std::fs::canonicalize(scene_path).unwrap_or_else(|_| scene_path.to_path_buf());
        let mut map = self.mixers.lock();
        map.retain(|_, weak| weak.strong_count() > 0);

        if let Some(existing) = map.get(&key).and_then(Weak::upgrade) {
            existing.add_viewer();
            let gains: Vec<f32> = tracks.iter().map(|t| t.initial_gain).collect();
            existing.update_controls(muted, master_volume, &gains);
            return Some(SceneAudioLease {
                shared: existing,
                paused: false,
            });
        }

        let created = Arc::new(SharedSceneAudio::spawn(
            key.clone(),
            tracks,
            muted,
            master_volume,
        ));
        map.insert(key, Arc::downgrade(&created));
        Some(SceneAudioLease {
            shared: created,
            paused: false,
        })
    }
}

/// Decodes one audio file at a time into stereo 48 kHz `f32` samples.
struct AudioFileDecoder {
    ictx: ffmpeg::format::context::Input,
    stream_idx: usize,
    decoder: ffmpeg::decoder::Audio,
    resampler: Option<StereoF32Resampler>,
    frame: ffmpeg::frame::Audio,
    scratch: Vec<f32>,
    eof: bool,
}

impl AudioFileDecoder {
    fn open(path: &Path) -> Option<Self> {
        let ictx = ffmpeg::format::input(path).ok()?;
        let stream = ictx.streams().best(ffmpeg::media::Type::Audio)?;
        let stream_idx = stream.index();
        let ctx = ffmpeg::codec::context::Context::from_parameters(stream.parameters()).ok()?;
        let decoder = ctx.decoder().audio().ok()?;
        Some(Self {
            ictx,
            stream_idx,
            decoder,
            resampler: None,
            frame: ffmpeg::frame::Audio::empty(),
            scratch: Vec::with_capacity(4096),
            eof: false,
        })
    }

    /// Reads and appends more interleaved stereo `f32` samples into `queue`.
    /// Returns `false` when EOF is reached and no more samples can be decoded.
    fn fill_until(&mut self, queue: &mut VecDeque<f32>, min_floats: usize) -> bool {
        while queue.len() < min_floats {
            let mut drained = false;
            while self.decoder.receive_frame(&mut self.frame).is_ok() {
                drained = true;
                let need_new = self
                    .resampler
                    .as_ref()
                    .map(|r| !r.matches_frame(&self.frame))
                    .unwrap_or(true);
                if need_new {
                    self.resampler = StereoF32Resampler::for_frame(&self.frame);
                }
                if let Some(resampler) = &mut self.resampler {
                    self.scratch.clear();
                    if resampler.convert_frame(&self.frame, &mut self.scratch) {
                        queue.extend(self.scratch.iter().copied());
                    }
                }
            }
            if queue.len() >= min_floats {
                return true;
            }
            if self.eof {
                return drained || !queue.is_empty();
            }

            let mut packet = ffmpeg::Packet::empty();
            match packet.read(&mut self.ictx) {
                Ok(()) => {
                    if packet.stream() == self.stream_idx {
                        let _ = self.decoder.send_packet(&packet);
                    }
                }
                Err(ffmpeg::Error::Eof) => {
                    self.eof = true;
                    let _ = self.decoder.send_eof();
                }
                Err(_) => {
                    self.eof = true;
                    return !queue.is_empty();
                }
            }
        }
        true
    }
}

struct ActiveTrackState {
    spec: SceneSoundTrackSpec,
    next_index: usize,
    decoder: Option<AudioFileDecoder>,
    pcm_queue: VecDeque<f32>,
    wait_frames: usize,
    finished: bool,
    rng_state: u64,
}

impl ActiveTrackState {
    fn new(spec: SceneSoundTrackSpec, seed: u64) -> Self {
        let mut rng_state = seed ^ 0x9E37_79B9_7F4A_7C15;
        let wait_frames = if spec.start_silent && spec.mode == SoundPlaybackMode::Random {
            random_wait_frames(&mut rng_state, spec.min_time, spec.max_time)
        } else {
            0
        };
        Self {
            spec,
            next_index: 0,
            decoder: None,
            pcm_queue: VecDeque::with_capacity(MIX_CHUNK_FRAMES * MIX_CHANNELS * 4),
            wait_frames,
            finished: false,
            rng_state,
        }
    }

    fn pick_next_file(&mut self) -> Option<PathBuf> {
        let len = self.spec.files.len();
        if len == 0 {
            return None;
        }
        match self.spec.mode {
            SoundPlaybackMode::Loop => {
                let idx = self.next_index % len;
                self.next_index = (idx + 1) % len;
                Some(self.spec.files[idx].clone())
            }
            SoundPlaybackMode::Random => {
                let idx = (xorshift64(&mut self.rng_state) as usize) % len;
                Some(self.spec.files[idx].clone())
            }
            SoundPlaybackMode::Single => {
                if self.next_index >= len {
                    self.finished = true;
                    None
                } else {
                    let idx = self.next_index;
                    self.next_index += 1;
                    Some(self.spec.files[idx].clone())
                }
            }
        }
    }

    /// Mixes `frames` stereo frames from this track into `mix_buf` scaled by `gain`.
    fn mix_into(&mut self, mix_buf: &mut [f32], frames: usize, gain: f32) {
        if self.finished || self.spec.files.is_empty() || gain <= 0.0001 {
            return;
        }

        let mut frame_cursor = 0usize;
        while frame_cursor < frames {
            if self.wait_frames > 0 {
                let step = self.wait_frames.min(frames - frame_cursor);
                self.wait_frames -= step;
                frame_cursor += step;
                continue;
            }

            if self.decoder.is_none() {
                let Some(next_path) = self.pick_next_file() else {
                    return;
                };
                match AudioFileDecoder::open(&next_path) {
                    Some(dec) => self.decoder = Some(dec),
                    None => {
                        warn!(
                            track = %self.spec.name,
                            file = %next_path.display(),
                            "failed to open scene sound track with FFmpeg"
                        );
                        self.finished = true;
                        return;
                    }
                }
            }

            let need_frames = frames - frame_cursor;
            let need_floats = need_frames * MIX_CHANNELS;
            let has_more = self
                .decoder
                .as_mut()
                .map(|d| d.fill_until(&mut self.pcm_queue, need_floats))
                .unwrap_or(false);

            let avail_frames = (self.pcm_queue.len() / MIX_CHANNELS).min(need_frames);
            for _ in 0..avail_frames {
                let l = self.pcm_queue.pop_front().unwrap_or(0.0);
                let r = self.pcm_queue.pop_front().unwrap_or(0.0);
                let idx = frame_cursor * MIX_CHANNELS;
                mix_buf[idx] += l * gain;
                mix_buf[idx + 1] += r * gain;
                frame_cursor += 1;
            }

            if avail_frames < need_frames && !has_more {
                self.decoder = None;
                self.pcm_queue.clear();
                match self.spec.mode {
                    SoundPlaybackMode::Loop => {}
                    SoundPlaybackMode::Random => {
                        self.wait_frames = random_wait_frames(
                            &mut self.rng_state,
                            self.spec.min_time,
                            self.spec.max_time,
                        );
                    }
                    SoundPlaybackMode::Single => {
                        if self.next_index >= self.spec.files.len() {
                            self.finished = true;
                            return;
                        }
                    }
                }
            }
        }
    }
}

fn xorshift64(state: &mut u64) -> u64 {
    let mut x = *state;
    if x == 0 {
        x = 0x5EED_CAFE_BABE_1337;
    }
    x ^= x << 13;
    x ^= x >> 7;
    x ^= x << 17;
    *state = x;
    x
}

fn random_wait_frames(rng: &mut u64, min_secs: f32, max_secs: f32) -> usize {
    let lo = min_secs.max(0.0);
    let hi = max_secs.max(lo);
    let u = (xorshift64(rng) as f64 / u64::MAX as f64) as f32;
    let secs = lo + (hi - lo) * u;
    (secs * MIX_SAMPLE_RATE as f32).round() as usize
}

fn mixer_thread_main(
    scene_path: PathBuf,
    track_specs: Vec<SceneSoundTrackSpec>,
    inner: Arc<SharedSceneAudioInner>,
) {
    let _ = ffmpeg::init();
    debug!(
        scene = %scene_path.display(),
        tracks = track_specs.len(),
        "starting scene audio mixer"
    );

    let mut tracks: Vec<ActiveTrackState> = track_specs
        .into_iter()
        .enumerate()
        .map(|(i, spec)| {
            ActiveTrackState::new(spec, (i as u64 + 1).wrapping_mul(0xD1B5_4A32_D192_ED03))
        })
        .collect();

    let mut mix_buf = vec![0.0_f32; MIX_CHUNK_FRAMES * MIX_CHANNELS];
    let mut pcm_bytes = Vec::<u8>::with_capacity(MIX_CHUNK_FRAMES * MIX_CHANNELS * 4);
    let mut sink: Option<PulseSimple> = None;
    let mut last_sink_retry = Instant::now() - Duration::from_secs(10);

    loop {
        if inner.stop.load(Ordering::Acquire) {
            break;
        }

        let (should_play, master_vol, gains) = {
            let mut ctrl = inner.control.lock();
            while !inner.stop.load(Ordering::Acquire) && !SharedSceneAudioInner::should_play(&ctrl)
            {
                if sink.take().is_some() {
                    debug!(scene = %scene_path.display(), "closed scene audio PulseSimple sink");
                }
                inner.cvar.wait(&mut ctrl);
            }
            if inner.stop.load(Ordering::Acquire) {
                break;
            }
            (
                SharedSceneAudioInner::should_play(&ctrl),
                ctrl.master_volume,
                ctrl.track_gains.clone(),
            )
        };

        if !should_play {
            continue;
        }

        if sink.is_none() {
            if last_sink_retry.elapsed() < Duration::from_secs(2) {
                thread::sleep(Duration::from_millis(50));
                continue;
            }
            last_sink_retry = Instant::now();
            let spec = PulseSpec {
                format: PulseFormat::F32le,
                channels: MIX_CHANNELS as u8,
                rate: MIX_SAMPLE_RATE,
            };
            match PulseSimple::new(
                None,
                "Vitrail",
                PulseDirection::Playback,
                None,
                "Scene Wallpaper Audio",
                &spec,
                None,
                None,
            ) {
                Ok(s) => {
                    debug!(scene = %scene_path.display(), "opened scene audio PulseSimple sink");
                    sink = Some(s);
                }
                Err(err) => {
                    debug!(%err, "PipeWire/PulseAudio playback unavailable for scene audio");
                    thread::sleep(Duration::from_millis(200));
                    continue;
                }
            }
        }

        mix_buf.fill(0.0);
        for (idx, track) in tracks.iter_mut().enumerate() {
            let g = gains.get(idx).copied().unwrap_or(track.spec.initial_gain) * master_vol;
            track.mix_into(&mut mix_buf, MIX_CHUNK_FRAMES, g);
        }

        pcm_bytes.clear();
        for &sample in &mix_buf {
            pcm_bytes.extend_from_slice(&sample.clamp(-1.0, 1.0).to_le_bytes());
        }

        if let Some(s) = &sink
            && s.write(&pcm_bytes).is_err()
        {
            debug!(scene = %scene_path.display(), "PulseSimple write error; resetting sink");
            sink = None;
        }
    }

    drop(sink);
    debug!(scene = %scene_path.display(), "stopped scene audio mixer");
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs::File;
    use std::io::Write;

    /// Writes a valid 44.1 kHz mono 16-bit PCM WAV sine tone to test non-48kHz resampling + mixing.
    fn write_test_wav_44100_mono(path: &Path, samples: usize) {
        let mut f = File::create(path).expect("create wav");
        let data_bytes = (samples * 2) as u32;
        let riff_size = 36 + data_bytes;
        f.write_all(b"RIFF").unwrap();
        f.write_all(&riff_size.to_le_bytes()).unwrap();
        f.write_all(b"WAVE").unwrap();
        f.write_all(b"fmt ").unwrap();
        f.write_all(&16u32.to_le_bytes()).unwrap();
        f.write_all(&1u16.to_le_bytes()).unwrap();
        f.write_all(&1u16.to_le_bytes()).unwrap();
        f.write_all(&44_100u32.to_le_bytes()).unwrap();
        f.write_all(&(44_100u32 * 2).to_le_bytes()).unwrap();
        f.write_all(&2u16.to_le_bytes()).unwrap();
        f.write_all(&16u16.to_le_bytes()).unwrap();
        f.write_all(b"data").unwrap();
        f.write_all(&data_bytes.to_le_bytes()).unwrap();
        for i in 0..samples {
            let t = i as f32 / 44_100.0;
            let v = ((t * 440.0 * std::f32::consts::TAU).sin() * 16_000.0) as i16;
            f.write_all(&v.to_le_bytes()).unwrap();
        }
    }

    #[test]
    fn decodes_and_resamples_44100_mono_wav_to_48000_stereo_f32_and_loops() {
        let _ = ffmpeg::init();
        let tmp = std::env::temp_dir().join(format!(
            "vitrail-scene-audio-test-{}.wav",
            std::process::id()
        ));
        write_test_wav_44100_mono(&tmp, 2205); // 50 ms

        let mut track = ActiveTrackState::new(
            SceneSoundTrackSpec {
                name: "tone".to_string(),
                files: vec![tmp.clone()],
                mode: SoundPlaybackMode::Loop,
                min_time: 0.0,
                max_time: 0.0,
                start_silent: false,
                initial_gain: 0.5,
            },
            42,
        );

        let mut mix = vec![0.0_f32; 4096 * MIX_CHANNELS];
        track.mix_into(&mut mix, 4096, 0.5);

        let peak = mix.iter().map(|s| s.abs()).fold(0.0_f32, f32::max);
        assert!(
            peak > 0.1,
            "expected non-silent resampled PCM, got peak={peak}"
        );
        assert!(peak <= 0.6, "expected scaled peak <= 0.6, got peak={peak}");
        let tail_peak = mix[3200 * MIX_CHANNELS..]
            .iter()
            .map(|s| s.abs())
            .fold(0.0_f32, f32::max);
        assert!(
            tail_peak > 0.1,
            "expected looped tail to remain audible, got tail_peak={tail_peak}"
        );

        let _ = std::fs::remove_file(&tmp);
    }

    #[test]
    fn parses_playback_modes() {
        assert_eq!(
            SoundPlaybackMode::parse(Some("loop")),
            SoundPlaybackMode::Loop
        );
        assert_eq!(
            SoundPlaybackMode::parse(Some("random")),
            SoundPlaybackMode::Random
        );
        assert_eq!(
            SoundPlaybackMode::parse(Some("single")),
            SoundPlaybackMode::Single
        );
        assert_eq!(SoundPlaybackMode::parse(None), SoundPlaybackMode::Loop);
    }
}
