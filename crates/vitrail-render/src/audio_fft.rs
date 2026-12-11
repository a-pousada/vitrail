use libpulse_binding::def::BufferAttr;
use libpulse_binding::sample::{Format as PulseFormat, Spec as PulseSpec};
use libpulse_binding::stream::Direction as PulseDirection;
use libpulse_simple_binding::Simple as PulseSimple;
use parking_lot::Mutex;
use rustfft::{Fft, FftPlanner, num_complex::Complex};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread::JoinHandle;
use std::time::Duration;
use tracing::{debug, info, warn};

pub const FFT_SIZE: usize = 2048;
pub const SAMPLE_RATE: f32 = 48_000.0;
const CHUNK_FRAMES: usize = 512;

/// Desktop monitor device string for PulseAudio / PipeWire-Pulse.
/// CRITICAL PRIVACY INVARIANT: Never pass `None` to `PulseDirection::Record`,
/// which would capture the user's default microphone instead of desktop audio output.
pub const MONITOR_DEVICE_NAME: &str = "@DEFAULT_MONITOR@";

#[derive(Debug, Clone, Copy)]
pub struct AudioSpectrumFrame {
    pub left16: [f32; 16],
    pub right16: [f32; 16],
    pub left32: [f32; 32],
    pub right32: [f32; 32],
    pub left64: [f32; 64],
    pub right64: [f32; 64],
}

impl Default for AudioSpectrumFrame {
    fn default() -> Self {
        Self {
            left16: [0.0; 16],
            right16: [0.0; 16],
            left32: [0.0; 32],
            right32: [0.0; 32],
            left64: [0.0; 64],
            right64: [0.0; 64],
        }
    }
}

impl AudioSpectrumFrame {
    /// Computes normalized average spectrum energy within `bounds` (`[low, high]` in `0.0..=1.0`).
    pub fn band_energy(&self, bounds: [f32; 2]) -> f32 {
        let lo = bounds[0].clamp(0.0, 1.0);
        let hi = bounds[1].clamp(lo, 1.0);
        let start = ((lo * 63.0).floor() as usize).min(63);
        let end = ((hi * 63.0).ceil() as usize).clamp(start, 63);
        let mut sum = 0.0f32;
        let mut count = 0usize;
        for i in start..=end {
            sum += 0.5 * (self.left64[i] + self.right64[i]);
            count += 1;
        }
        if count == 0 {
            0.0
        } else {
            (sum / count as f32).clamp(0.0, 2.0)
        }
    }
}

pub struct SpectrumAnalyzer {
    fft: Arc<dyn Fft<f32>>,
    window: Vec<f32>,
    ring_left: Vec<f32>,
    ring_right: Vec<f32>,
    write_pos: usize,
    scratch: Vec<Complex<f32>>,
    buf: Vec<Complex<f32>>,
    bins64: Vec<(usize, usize, f32)>,
    current: AudioSpectrumFrame,
}

impl SpectrumAnalyzer {
    pub fn new(sample_rate: f32) -> Self {
        let mut planner = FftPlanner::<f32>::new();
        let fft = planner.plan_fft_forward(FFT_SIZE);

        let mut window = Vec::with_capacity(FFT_SIZE);
        let denom = (FFT_SIZE - 1) as f32;
        for i in 0..FFT_SIZE {
            let w = 0.5 * (1.0 - (std::f32::consts::TAU * i as f32 / denom).cos());
            window.push(w);
        }

        let bins64 = build_log_bins(64, sample_rate, 35.0, 16_000.0);
        let scratch_len = fft.get_inplace_scratch_len();

        Self {
            fft,
            window,
            ring_left: vec![0.0; FFT_SIZE],
            ring_right: vec![0.0; FFT_SIZE],
            write_pos: 0,
            scratch: vec![Complex::new(0.0, 0.0); scratch_len],
            buf: vec![Complex::new(0.0, 0.0); FFT_SIZE],
            bins64,
            current: AudioSpectrumFrame::default(),
        }
    }

    /// Feeds interleaved stereo f32 samples `[L0, R0, L1, R1, ...]` and updates the smoothed spectrum.
    pub fn process_interleaved_stereo(&mut self, samples: &[f32]) -> &AudioSpectrumFrame {
        for pair in samples.as_chunks::<2>().0 {
            self.ring_left[self.write_pos] = pair[0];
            self.ring_right[self.write_pos] = pair[1];
            self.write_pos = (self.write_pos + 1) % FFT_SIZE;
        }

        let mut raw_left64 = [0.0f32; 64];
        let mut raw_right64 = [0.0f32; 64];
        self.compute_channel_64(true, &mut raw_left64);
        self.compute_channel_64(false, &mut raw_right64);

        smooth_array(&mut self.current.left64, &raw_left64);
        smooth_array(&mut self.current.right64, &raw_right64);
        downsample_64_to_32(&self.current.left64, &mut self.current.left32);
        downsample_64_to_32(&self.current.right64, &mut self.current.right32);
        downsample_32_to_16(&self.current.left32, &mut self.current.left16);
        downsample_32_to_16(&self.current.right32, &mut self.current.right16);

        &self.current
    }

    pub fn current(&self) -> &AudioSpectrumFrame {
        &self.current
    }

    fn compute_channel_64(&mut self, is_left: bool, out: &mut [f32; 64]) {
        let ring = if is_left {
            &self.ring_left
        } else {
            &self.ring_right
        };
        let start = self.write_pos;
        for i in 0..FFT_SIZE {
            let sample = ring[(start + i) % FFT_SIZE];
            self.buf[i] = Complex::new(sample * self.window[i], 0.0);
        }
        self.fft
            .process_with_scratch(&mut self.buf, &mut self.scratch);

        // Normalize for Hann window coherent gain (0.5 * FFT_SIZE)
        let norm = 2.0 / (FFT_SIZE as f32 * 0.5);
        for (band_idx, &(b0, b1, tilt)) in self.bins64.iter().enumerate() {
            let mut sum_sq = 0.0f32;
            let count = (b1 - b0).max(1);
            for &c in &self.buf[b0..b1] {
                let mag = (c.re * c.re + c.im * c.im).sqrt() * norm;
                sum_sq += mag * mag;
            }
            let rms = (sum_sq / count as f32).sqrt();
            // Gentle perceptual curve matching Wallpaper Engine audio visualizers
            let val = (rms * 4.5 * tilt).powf(0.75).clamp(0.0, 2.0);
            out[band_idx] = val;
        }
    }
}

fn build_log_bins(
    num_bands: usize,
    sample_rate: f32,
    min_hz: f32,
    max_hz: f32,
) -> Vec<(usize, usize, f32)> {
    let nyquist = sample_rate * 0.5;
    let hi_hz = max_hz.min(nyquist * 0.98).max(min_hz * 2.0);
    let ratio = hi_hz / min_hz;
    let max_bin = FFT_SIZE / 2;
    let hz_per_bin = sample_rate / FFT_SIZE as f32;

    let mut bins = Vec::with_capacity(num_bands);
    for i in 0..num_bands {
        let t0 = i as f32 / num_bands as f32;
        let t1 = (i + 1) as f32 / num_bands as f32;
        let f0 = min_hz * ratio.powf(t0);
        let f1 = min_hz * ratio.powf(t1);
        let b0 = ((f0 / hz_per_bin).floor() as usize).clamp(1, max_bin - 1);
        let b1 = ((f1 / hz_per_bin).ceil() as usize).clamp(b0 + 1, max_bin);
        // Subtle high-frequency perceptual boost (+0..+1.2x across spectrum)
        let tilt = 0.85 + 1.15 * t0;
        bins.push((b0, b1, tilt));
    }
    bins
}

fn smooth_array<const N: usize>(dst: &mut [f32; N], src: &[f32; N]) {
    const ATTACK: f32 = 0.65;
    const RELEASE: f32 = 0.18;
    for i in 0..N {
        let target = src[i];
        let coeff = if target > dst[i] { ATTACK } else { RELEASE };
        dst[i] += (target - dst[i]) * coeff;
    }
}

fn downsample_64_to_32(src: &[f32; 64], dst: &mut [f32; 32]) {
    for i in 0..32 {
        dst[i] = 0.5 * (src[i * 2] + src[i * 2 + 1]);
    }
}

fn downsample_32_to_16(src: &[f32; 32], dst: &mut [f32; 16]) {
    for i in 0..16 {
        dst[i] = 0.5 * (src[i * 2] + src[i * 2 + 1]);
    }
}

/// Demand-driven desktop output monitor capture via PulseAudio / PipeWire-Pulse.
/// Opens `@DEFAULT_MONITOR@` ONLY when activated and closes it immediately on pause/drop.
pub struct DemandAudioMonitor {
    latest: Arc<Mutex<AudioSpectrumFrame>>,
    stop: Arc<AtomicBool>,
    worker: Option<JoinHandle<()>>,
}

impl Default for DemandAudioMonitor {
    fn default() -> Self {
        Self::new()
    }
}

impl DemandAudioMonitor {
    pub fn new() -> Self {
        Self {
            latest: Arc::new(Mutex::new(AudioSpectrumFrame::default())),
            stop: Arc::new(AtomicBool::new(false)),
            worker: None,
        }
    }

    pub fn is_running(&self) -> bool {
        self.worker.is_some()
    }

    pub fn set_active(&mut self, active: bool) {
        if active {
            if self.worker.is_none() {
                self.start();
            }
        } else {
            self.stop_now();
        }
    }

    pub fn snapshot(&self) -> AudioSpectrumFrame {
        if self.worker.is_none() {
            return AudioSpectrumFrame::default();
        }
        *self.latest.lock()
    }

    fn start(&mut self) {
        self.stop.store(false, Ordering::Release);
        let latest = Arc::clone(&self.latest);
        let stop = Arc::clone(&self.stop);

        match std::thread::Builder::new()
            .name("vitrail-audio-fft".to_string())
            .spawn(move || capture_loop(latest, stop))
        {
            Ok(handle) => {
                self.worker = Some(handle);
            }
            Err(err) => {
                warn!(%err, "failed to spawn audio FFT monitor thread");
            }
        }
    }

    fn stop_now(&mut self) {
        self.stop.store(true, Ordering::Release);
        if let Some(handle) = self.worker.take() {
            let _ = handle.join();
        }
        *self.latest.lock() = AudioSpectrumFrame::default();
    }
}

impl Drop for DemandAudioMonitor {
    fn drop(&mut self) {
        self.stop_now();
    }
}

struct SharedAudioInner {
    active_leases: usize,
    monitor: DemandAudioMonitor,
}

/// Process-wide deduplicated PipeWire/PulseAudio desktop monitor shared across all
/// active monitors and scenes so multi-monitor setups only run ONE FFT capture thread.
#[derive(Clone)]
pub struct SharedAudioMonitor {
    inner: Arc<Mutex<SharedAudioInner>>,
}

impl Default for SharedAudioMonitor {
    fn default() -> Self {
        Self::new()
    }
}

impl SharedAudioMonitor {
    pub fn new() -> Self {
        Self {
            inner: Arc::new(Mutex::new(SharedAudioInner {
                active_leases: 0,
                monitor: DemandAudioMonitor::new(),
            })),
        }
    }

    pub fn lease(&self) -> AudioMonitorLease {
        AudioMonitorLease {
            shared: self.clone(),
            active: false,
        }
    }

    pub fn snapshot(&self) -> AudioSpectrumFrame {
        self.inner.lock().monitor.snapshot()
    }
}

/// RAII lease into `SharedAudioMonitor`. Releases its active reference on drop.
pub struct AudioMonitorLease {
    shared: SharedAudioMonitor,
    active: bool,
}

impl AudioMonitorLease {
    pub fn set_active(&mut self, active: bool) {
        if self.active == active {
            return;
        }
        self.active = active;
        let mut guard = self.shared.inner.lock();
        if active {
            guard.active_leases += 1;
            if guard.active_leases == 1 {
                guard.monitor.set_active(true);
            }
        } else {
            guard.active_leases = guard.active_leases.saturating_sub(1);
            if guard.active_leases == 0 {
                guard.monitor.set_active(false);
            }
        }
    }

    pub fn snapshot(&self) -> AudioSpectrumFrame {
        if !self.active {
            return AudioSpectrumFrame::default();
        }
        self.shared.snapshot()
    }
}

impl Drop for AudioMonitorLease {
    fn drop(&mut self) {
        self.set_active(false);
    }
}

fn capture_loop(latest: Arc<Mutex<AudioSpectrumFrame>>, stop: Arc<AtomicBool>) {
    let spec = PulseSpec {
        format: PulseFormat::FLOAT32NE,
        channels: 2,
        rate: SAMPLE_RATE as u32,
    };
    if !spec.is_valid() {
        return;
    }

    let chunk_bytes = (CHUNK_FRAMES * 2 * std::mem::size_of::<f32>()) as u32;
    let buf_attr = BufferAttr {
        maxlength: chunk_bytes * 4,
        tlength: u32::MAX,
        prebuf: u32::MAX,
        minreq: u32::MAX,
        fragsize: chunk_bytes,
    };

    // Always bind explicitly to `@DEFAULT_MONITOR@` so we NEVER open a microphone.
    let stream = match PulseSimple::new(
        None,
        "vitrail-audio-monitor",
        PulseDirection::Record,
        Some(MONITOR_DEVICE_NAME),
        "desktop-fft",
        &spec,
        None,
        Some(&buf_attr),
    ) {
        Ok(s) => {
            info!(
                device = MONITOR_DEVICE_NAME,
                "opened demand-driven desktop audio monitor for FFT"
            );
            s
        }
        Err(err) => {
            debug!(%err, device = MONITOR_DEVICE_NAME, "audio monitor unavailable; FFT stays silent");
            return;
        }
    };

    let mut analyzer = SpectrumAnalyzer::new(SAMPLE_RATE);
    let mut raw_bytes = vec![0u8; chunk_bytes as usize];
    let mut samples = vec![0.0f32; CHUNK_FRAMES * 2];

    while !stop.load(Ordering::Acquire) {
        if let Err(err) = stream.read(&mut raw_bytes) {
            debug!(%err, "audio monitor read stopped");
            std::thread::sleep(Duration::from_millis(50));
            break;
        }
        for (dst, &chunk) in samples.iter_mut().zip(raw_bytes.as_chunks::<4>().0) {
            *dst = f32::from_ne_bytes(chunk);
        }
        let frame = analyzer.process_interleaved_stereo(&samples);
        *latest.lock() = *frame;
    }

    debug!("closed demand-driven desktop audio monitor");
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn separates_left_and_right_sine_frequencies() {
        let mut analyzer = SpectrumAnalyzer::new(SAMPLE_RATE);
        let mut samples = vec![0.0f32; FFT_SIZE * 2];
        for i in 0..FFT_SIZE {
            let t = i as f32 / SAMPLE_RATE;
            // 200 Hz on left (low bands), 4000 Hz on right (high bands)
            samples[i * 2] = (std::f32::consts::TAU * 200.0 * t).sin() * 0.8;
            samples[i * 2 + 1] = (std::f32::consts::TAU * 4000.0 * t).sin() * 0.8;
        }
        // Feed multiple blocks so smoothing rises cleanly
        let mut frame = AudioSpectrumFrame::default();
        for _ in 0..8 {
            frame = *analyzer.process_interleaved_stereo(&samples);
        }

        let left_peak = frame
            .left64
            .iter()
            .enumerate()
            .max_by(|a, b| a.1.total_cmp(b.1))
            .map(|(idx, &val)| (idx, val))
            .unwrap();
        let right_peak = frame
            .right64
            .iter()
            .enumerate()
            .max_by(|a, b| a.1.total_cmp(b.1))
            .map(|(idx, &val)| (idx, val))
            .unwrap();

        assert!(
            left_peak.1 > 0.25,
            "expected strong left peak, got {left_peak:?}"
        );
        assert!(
            right_peak.1 > 0.25,
            "expected strong right peak, got {right_peak:?}"
        );
        assert!(
            left_peak.0 + 15 < right_peak.0,
            "expected left low-freq band ({}) well below right high-freq band ({})",
            left_peak.0,
            right_peak.0
        );
        assert!(frame.band_energy([0.0, 1.0]) > 0.05);
    }

    #[test]
    fn silence_decays_to_near_zero() {
        let mut analyzer = SpectrumAnalyzer::new(SAMPLE_RATE);
        let silence = vec![0.0f32; FFT_SIZE * 2];
        let frame = analyzer.process_interleaved_stereo(&silence);
        assert!(frame.band_energy([0.0, 1.0]) < 1e-5);
    }
}
