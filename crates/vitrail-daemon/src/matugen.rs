use anyhow::{Context, Result};
use image::codecs::gif::GifDecoder;
use image::imageops::FilterType;
use image::{AnimationDecoder, DynamicImage, ImageFormat, ImageReader, RgbImage};
use std::collections::HashMap;
use std::fs::{self, File};
use std::io::BufReader;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::mpsc;
use std::thread::JoinHandle;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};
use tracing::{debug, info, warn};
use vitrail_proto::{
    MatugenConfig, MatugenMode, MatugenRuntimeStatus, MatugenScheme, MatugenSource, WallpaperSpec,
};

const DEFAULT_DEBOUNCE: Duration = Duration::from_millis(200);
const VIDEO_FRAME_MAX_DIM: u32 = 512;
const STDERR_MAX_CHARS: usize = 400;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum MatugenInput {
    Image(PathBuf),
    ColorHex(String),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ResolvedSource {
    pub wallpaper_id: String,
    pub wallpaper_type: &'static str,
    pub fingerprint: String,
    pub input: Option<MatugenInput>,
    pub image_path: Option<PathBuf>,
    pub color_hex: Option<String>,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct MatugenBinaryCaps {
    pub supports_source_color_index: bool,
    pub supports_contrast: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct MatugenDedupeKey {
    wallpaper_id: String,
    fingerprint: String,
    enabled: bool,
    mode: MatugenMode,
    scheme: MatugenScheme,
    contrast_centis: i16,
    source: MatugenSource,
    source_color_index: u8,
    binary: Option<PathBuf>,
    config_path: Option<PathBuf>,
    extra_args: Vec<String>,
    on_change_command: Option<String>,
}

impl MatugenDedupeKey {
    fn from_parts(cfg: &MatugenConfig, resolved: &ResolvedSource) -> Self {
        Self {
            wallpaper_id: resolved.wallpaper_id.clone(),
            fingerprint: resolved.fingerprint.clone(),
            enabled: cfg.enabled,
            mode: cfg.mode,
            scheme: cfg.scheme,
            contrast_centis: (cfg.contrast * 100.0).round() as i16,
            source: cfg.source,
            source_color_index: cfg.source_color_index,
            binary: cfg.binary.clone(),
            config_path: cfg.config_path.clone(),
            extra_args: cfg.extra_args.clone(),
            on_change_command: cfg.on_change_command.clone(),
        }
    }
}

#[derive(Debug, Clone)]
pub struct MatugenJob {
    pub output: String,
    pub spec: WallpaperSpec,
    pub config: MatugenConfig,
    pub force: bool,
}

enum WorkerMsg {
    Evaluate(MatugenJob),
    RefreshBinary(MatugenConfig),
    Shutdown,
}

pub struct MatugenWorker {
    tx: mpsc::Sender<WorkerMsg>,
    handle: Option<JoinHandle<()>>,
}

impl MatugenWorker {
    pub fn spawn(
        initial_config: MatugenConfig,
        status_tx: calloop::channel::Sender<MatugenRuntimeStatus>,
    ) -> Self {
        Self::spawn_with_debounce(initial_config, status_tx, DEFAULT_DEBOUNCE)
    }

    pub fn spawn_with_debounce(
        initial_config: MatugenConfig,
        status_tx: calloop::channel::Sender<MatugenRuntimeStatus>,
        debounce: Duration,
    ) -> Self {
        let (tx, rx) = mpsc::channel();
        let handle = std::thread::Builder::new()
            .name("vitrail-matugen".to_string())
            .spawn(move || {
                worker_loop(initial_config, rx, status_tx, debounce);
            })
            .expect("spawn vitrail-matugen worker thread");
        Self {
            tx,
            handle: Some(handle),
        }
    }

    pub fn submit(&self, job: MatugenJob) {
        let _ = self.tx.send(WorkerMsg::Evaluate(job));
    }

    pub fn refresh_binary(&self, config: MatugenConfig) {
        let _ = self.tx.send(WorkerMsg::RefreshBinary(config));
    }

    pub fn shutdown(&mut self) {
        let _ = self.tx.send(WorkerMsg::Shutdown);
        if let Some(handle) = self.handle.take() {
            let _ = handle.join();
        }
    }
}

impl Drop for MatugenWorker {
    fn drop(&mut self) {
        self.shutdown();
    }
}

fn worker_loop(
    initial_config: MatugenConfig,
    rx: mpsc::Receiver<WorkerMsg>,
    status_tx: calloop::channel::Sender<MatugenRuntimeStatus>,
    debounce: Duration,
) {
    let mut caps_cache: HashMap<PathBuf, MatugenBinaryCaps> = HashMap::new();
    let mut last_applied: Option<MatugenDedupeKey> = None;
    let mut status = initial_runtime_status(&initial_config);
    let _ = status_tx.send(status.clone());

    let mut queued: Option<MatugenJob> = None;

    loop {
        let msg = if let Some(job) = queued.take() {
            WorkerMsg::Evaluate(job)
        } else {
            match rx.recv() {
                Ok(m) => m,
                Err(_) => break,
            }
        };

        match msg {
            WorkerMsg::Shutdown => break,
            WorkerMsg::RefreshBinary(cfg) => {
                let resolved = resolve_matugen_binary(cfg.binary.as_deref());
                status.binary_found = resolved.is_some();
                status.resolved_binary = resolved.map(|p| p.display().to_string());
                let _ = status_tx.send(status.clone());
            }
            WorkerMsg::Evaluate(mut job) => {
                // Coalesce rapid wallpaper changes over `debounce` unless explicitly forced.
                if !job.force && !debounce.is_zero() {
                    let deadline = Instant::now() + debounce;
                    while let Some(rem) = deadline.checked_duration_since(Instant::now()) {
                        match rx.recv_timeout(rem) {
                            Ok(WorkerMsg::Evaluate(newer)) => {
                                let force = job.force || newer.force;
                                job = newer;
                                job.force = force;
                                if job.force {
                                    break;
                                }
                            }
                            Ok(WorkerMsg::RefreshBinary(cfg)) => {
                                let resolved = resolve_matugen_binary(cfg.binary.as_deref());
                                status.binary_found = resolved.is_some();
                                status.resolved_binary = resolved.map(|p| p.display().to_string());
                                let _ = status_tx.send(status.clone());
                            }
                            Ok(WorkerMsg::Shutdown) => return,
                            Err(mpsc::RecvTimeoutError::Timeout) => break,
                            Err(mpsc::RecvTimeoutError::Disconnected) => return,
                        }
                    }
                }

                // Drain any already-buffered messages so we always run only the latest state.
                while let Ok(next_msg) = rx.try_recv() {
                    match next_msg {
                        WorkerMsg::Evaluate(newer) => {
                            let force = job.force || newer.force;
                            job = newer;
                            job.force = force;
                        }
                        WorkerMsg::RefreshBinary(cfg) => {
                            let resolved = resolve_matugen_binary(cfg.binary.as_deref());
                            status.binary_found = resolved.is_some();
                            status.resolved_binary = resolved.map(|p| p.display().to_string());
                            let _ = status_tx.send(status.clone());
                        }
                        WorkerMsg::Shutdown => return,
                    }
                }

                execute_job(
                    &job,
                    &mut caps_cache,
                    &mut last_applied,
                    &mut status,
                    &status_tx,
                );

                // If more jobs arrived while the external command was running, coalesce to the latest.
                while let Ok(next_msg) = rx.try_recv() {
                    match next_msg {
                        WorkerMsg::Evaluate(newer) => {
                            let force = queued.as_ref().is_some_and(|q| q.force) || newer.force;
                            let mut merged = newer;
                            merged.force = force;
                            queued = Some(merged);
                        }
                        WorkerMsg::RefreshBinary(cfg) => {
                            let resolved = resolve_matugen_binary(cfg.binary.as_deref());
                            status.binary_found = resolved.is_some();
                            status.resolved_binary = resolved.map(|p| p.display().to_string());
                            let _ = status_tx.send(status.clone());
                        }
                        WorkerMsg::Shutdown => return,
                    }
                }
            }
        }
    }
}

pub fn initial_runtime_status(config: &MatugenConfig) -> MatugenRuntimeStatus {
    let resolved = resolve_matugen_binary(config.binary.as_deref());
    MatugenRuntimeStatus {
        binary_found: resolved.is_some(),
        resolved_binary: resolved.map(|p| p.display().to_string()),
        ..MatugenRuntimeStatus::default()
    }
}

fn execute_job(
    job: &MatugenJob,
    caps_cache: &mut HashMap<PathBuf, MatugenBinaryCaps>,
    last_applied: &mut Option<MatugenDedupeKey>,
    status: &mut MatugenRuntimeStatus,
    status_tx: &calloop::channel::Sender<MatugenRuntimeStatus>,
) {
    let cfg = job.config.clone().sanitized();
    let has_hook = cfg.on_change_command.is_some();
    let run_matugen = cfg.enabled || job.force;

    let resolved_bin = resolve_matugen_binary(cfg.binary.as_deref());
    status.binary_found = resolved_bin.is_some();
    status.resolved_binary = resolved_bin.as_ref().map(|p| p.display().to_string());

    if !run_matugen && !has_hook {
        let _ = status_tx.send(status.clone());
        return;
    }

    let runtime_png = runtime_source_png_path();
    let resolved = resolve_wallpaper_source(&job.spec, cfg.source, &runtime_png);
    let dedupe_key = MatugenDedupeKey::from_parts(&cfg, &resolved);

    if !job.force && last_applied.as_ref() == Some(&dedupe_key) {
        debug!(
            output = %job.output,
            wallpaper_id = %resolved.wallpaper_id,
            "skipping matugen/hook execution (unchanged wallpaper & settings)"
        );
        return;
    }

    status.running = true;
    let _ = status_tx.send(status.clone());

    let mut errors: Vec<String> = Vec::new();
    let mut executed_anything = false;

    if run_matugen {
        if let Some(bin) = resolved_bin.as_deref() {
            if let Some(input) = &resolved.input {
                let caps = *caps_cache
                    .entry(bin.to_path_buf())
                    .or_insert_with(|| probe_binary_caps(bin));
                let args = build_matugen_args(&cfg, input, &caps);
                info!(
                    binary = %bin.display(),
                    output = %job.output,
                    wallpaper_id = %resolved.wallpaper_id,
                    args = ?args,
                    "running matugen"
                );
                executed_anything = true;
                match Command::new(bin)
                    .args(&args)
                    .stdin(Stdio::null())
                    .stdout(Stdio::piped())
                    .stderr(Stdio::piped())
                    .output()
                {
                    Ok(out) if out.status.success() => {
                        debug!(output = %job.output, "matugen completed successfully");
                    }
                    Ok(out) => {
                        let detail = format_command_failure(
                            "matugen",
                            out.status.code(),
                            &out.stderr,
                            &out.stdout,
                        );
                        warn!(%detail, "matugen exited with non-zero status");
                        errors.push(detail);
                    }
                    Err(err) => {
                        let detail = format!("failed to spawn {}: {err}", bin.display());
                        warn!(%detail, "failed to execute matugen");
                        errors.push(detail);
                    }
                }
            } else {
                let detail = format!(
                    "no image or color source available for wallpaper '{}' (source={})",
                    resolved.wallpaper_id, cfg.source
                );
                warn!(%detail, "matugen skipped due to missing source");
                errors.push(detail);
            }
        } else {
            let detail = match &cfg.binary {
                Some(custom) => format!(
                    "matugen binary not found or not executable: {}",
                    custom.display()
                ),
                None => "matugen binary not found in PATH or Nix profiles".to_string(),
            };
            warn!(%detail, "matugen binary unavailable");
            errors.push(detail);
        }
    }

    if let Some(hook_cmd) = &cfg.on_change_command {
        executed_anything = true;
        let image_env = resolved
            .image_path
            .as_ref()
            .map(|p| p.display().to_string())
            .unwrap_or_default();
        let color_env = resolved.color_hex.clone().unwrap_or_default();
        info!(
            output = %job.output,
            wallpaper_id = %resolved.wallpaper_id,
            cmd = %hook_cmd,
            "running on_change_command hook"
        );
        match Command::new("sh")
            .arg("-c")
            .arg(hook_cmd)
            .env("VITRAIL_OUTPUT", &job.output)
            .env("VITRAIL_WALLPAPER_ID", &resolved.wallpaper_id)
            .env("VITRAIL_WALLPAPER_TYPE", resolved.wallpaper_type)
            .env("VITRAIL_IMAGE_PATH", &image_env)
            .env("VITRAIL_COLOR_HEX", &color_env)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .output()
        {
            Ok(out) if out.status.success() => {
                debug!(output = %job.output, "on_change_command completed successfully");
            }
            Ok(out) => {
                let detail = format_command_failure(
                    "on_change_command",
                    out.status.code(),
                    &out.stderr,
                    &out.stdout,
                );
                warn!(%detail, "on_change_command exited with non-zero status");
                errors.push(detail);
            }
            Err(err) => {
                let detail = format!("failed to spawn on_change_command: {err}");
                warn!(%detail, "failed to execute on_change_command");
                errors.push(detail);
            }
        }
    }

    status.running = false;
    status.last_run_unix_ms = Some(now_unix_ms());
    status.last_output = Some(job.output.clone());
    status.last_wallpaper_id = Some(resolved.wallpaper_id.clone());
    status.last_source = resolved.input.as_ref().map(|i| match i {
        MatugenInput::Image(p) => p.display().to_string(),
        MatugenInput::ColorHex(h) => h.clone(),
    });
    if executed_anything || !errors.is_empty() {
        status.run_count = status.run_count.saturating_add(1);
    }

    if errors.is_empty() {
        status.last_ok = Some(true);
        status.last_error = None;
        *last_applied = Some(dedupe_key);
    } else {
        status.last_ok = Some(false);
        status.last_error = Some(errors.join(" | "));
    }

    let _ = status_tx.send(status.clone());
}

fn now_unix_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

fn format_command_failure(label: &str, code: Option<i32>, stderr: &[u8], stdout: &[u8]) -> String {
    let raw = if !stderr.is_empty() {
        String::from_utf8_lossy(stderr)
    } else {
        String::from_utf8_lossy(stdout)
    };
    let compact: String = raw
        .lines()
        .map(str::trim)
        .filter(|l| !l.is_empty())
        .collect::<Vec<_>>()
        .join(" ");
    let mut clipped = compact;
    if clipped.chars().count() > STDERR_MAX_CHARS {
        clipped = clipped.chars().take(STDERR_MAX_CHARS).collect::<String>() + "...";
    }
    let code_str = code
        .map(|c| c.to_string())
        .unwrap_or_else(|| "signal".to_string());
    if clipped.is_empty() {
        format!("{label} failed (exit {code_str})")
    } else {
        format!("{label} failed (exit {code_str}): {clipped}")
    }
}

fn expand_tilde(path: &Path) -> PathBuf {
    let s = path.to_string_lossy();
    if let Some(rest) = s.strip_prefix("~/")
        && let Ok(home) = std::env::var("HOME")
        && !home.is_empty()
    {
        return PathBuf::from(home).join(rest);
    }
    path.to_path_buf()
}

fn is_executable_file(path: &Path) -> bool {
    fs::metadata(path)
        .map(|m| m.is_file() && (m.permissions().mode() & 0o111) != 0)
        .unwrap_or(false)
}

/// Resolves the `matugen` executable path cleanly even under `systemd --user` on NixOS,
/// checking explicit `custom_binary`, `$PATH`, `~/.nix-profile/bin`,
/// `/etc/profiles/per-user/$USER/bin`, `/run/current-system/sw/bin`, `/usr/local/bin`, and `/usr/bin`.
pub fn resolve_matugen_binary(custom_binary: Option<&Path>) -> Option<PathBuf> {
    if let Some(custom) = custom_binary {
        let expanded = expand_tilde(custom);
        if expanded.components().count() > 1 {
            return is_executable_file(&expanded).then_some(expanded);
        }
        return find_in_search_dirs(&expanded.to_string_lossy());
    }
    find_in_search_dirs("matugen")
}

fn find_in_search_dirs(bin_name: &str) -> Option<PathBuf> {
    if let Some(path_var) = std::env::var_os("PATH") {
        for dir in std::env::split_paths(&path_var) {
            let candidate = dir.join(bin_name);
            if is_executable_file(&candidate) {
                return Some(candidate);
            }
        }
    }

    let mut fallbacks: Vec<PathBuf> = Vec::new();
    if let Ok(home) = std::env::var("HOME")
        && !home.is_empty()
    {
        fallbacks.push(PathBuf::from(&home).join(".nix-profile/bin"));
        fallbacks.push(PathBuf::from(&home).join(".local/bin"));
        fallbacks.push(PathBuf::from(&home).join(".cargo/bin"));
    }
    if let Ok(user) = std::env::var("USER")
        && !user.is_empty()
    {
        fallbacks.push(PathBuf::from(format!("/etc/profiles/per-user/{user}/bin")));
    }
    fallbacks.push(PathBuf::from("/run/current-system/sw/bin"));
    fallbacks.push(PathBuf::from("/usr/local/bin"));
    fallbacks.push(PathBuf::from("/usr/bin"));

    for dir in fallbacks {
        let candidate = dir.join(bin_name);
        if is_executable_file(&candidate) {
            return Some(candidate);
        }
    }
    None
}

pub fn probe_binary_caps(binary: &Path) -> MatugenBinaryCaps {
    let out = Command::new(binary)
        .args(["image", "--help"])
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .output();
    let Ok(out) = out else {
        return MatugenBinaryCaps {
            supports_source_color_index: false,
            supports_contrast: true,
        };
    };
    let text = format!(
        "{}\n{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
    MatugenBinaryCaps {
        supports_source_color_index: text.contains("--source-color-index"),
        supports_contrast: text.contains("--contrast"),
    }
}

/// Builds the exact `matugen` argument list for either `image <path>` or `color hex <hex>`.
pub fn build_matugen_args(
    cfg: &MatugenConfig,
    input: &MatugenInput,
    caps: &MatugenBinaryCaps,
) -> Vec<String> {
    let mut args = Vec::with_capacity(14);
    match input {
        MatugenInput::Image(path) => {
            args.push("image".to_string());
            args.push(path.display().to_string());
        }
        MatugenInput::ColorHex(hex) => {
            args.push("color".to_string());
            args.push("hex".to_string());
            args.push(hex.clone());
        }
    }

    args.push("-m".to_string());
    args.push(cfg.mode.as_cli_arg().to_string());
    args.push("-t".to_string());
    args.push(cfg.scheme.as_cli_arg().to_string());

    if caps.supports_contrast && cfg.contrast.abs() > 1e-4 {
        args.push("--contrast".to_string());
        args.push(format!("{:.2}", cfg.contrast.clamp(-1.0, 1.0)));
    }

    let user_sets_source_pick = cfg.extra_args.iter().any(|a| {
        a == "--source-color-index"
            || a.starts_with("--source-color-index=")
            || a == "--prefer"
            || a.starts_with("--prefer=")
    });
    if matches!(input, MatugenInput::Image(_))
        && caps.supports_source_color_index
        && !user_sets_source_pick
    {
        args.push("--source-color-index".to_string());
        args.push(cfg.source_color_index.min(4).to_string());
    }

    if let Some(config_path) = &cfg.config_path {
        args.push("-c".to_string());
        args.push(expand_tilde(config_path).display().to_string());
    }

    for extra in &cfg.extra_args {
        if !extra.trim().is_empty() {
            args.push(extra.clone());
        }
    }

    args
}

pub fn runtime_source_png_path() -> PathBuf {
    if let Ok(dir) = std::env::var("XDG_RUNTIME_DIR")
        && !dir.is_empty()
    {
        return PathBuf::from(dir)
            .join("vitrail")
            .join("matugen-source.png");
    }
    std::env::temp_dir().join("vitrail-matugen-source.png")
}

pub fn rgb_f32_to_hex(rgb: [f32; 3]) -> String {
    let r = (rgb[0].clamp(0.0, 1.0) * 255.0).round() as u8;
    let g = (rgb[1].clamp(0.0, 1.0) * 255.0).round() as u8;
    let b = (rgb[2].clamp(0.0, 1.0) * 255.0).round() as u8;
    format!("#{r:02x}{g:02x}{b:02x}")
}

fn file_fingerprint(path: &Path) -> String {
    match fs::metadata(path) {
        Ok(meta) => {
            let mtime = meta
                .modified()
                .ok()
                .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
                .map(|d| d.as_secs())
                .unwrap_or(0);
            format!("{}:{}:{}", path.display(), meta.len(), mtime)
        }
        Err(_) => path.display().to_string(),
    }
}

fn read_project_json_hints(dir: &Path) -> (Option<PathBuf>, Option<String>) {
    let proj_path = dir.join("project.json");
    let Ok(text) = fs::read_to_string(&proj_path) else {
        return (None, None);
    };
    let Ok(val) = serde_json::from_str::<serde_json::Value>(&text) else {
        return (None, None);
    };

    let preview = val
        .get("preview")
        .and_then(|v| v.as_str())
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(|rel| dir.join(rel))
        .filter(|p| p.is_file());

    let scheme_hex = val
        .get("general")
        .and_then(|g| g.get("properties"))
        .and_then(|p| p.get("schemecolor"))
        .and_then(|s| s.get("value"))
        .and_then(|v| v.as_str())
        .and_then(parse_we_rgb_string);

    (preview, scheme_hex)
}

fn parse_we_rgb_string(s: &str) -> Option<String> {
    let parts: Vec<f32> = s
        .split_whitespace()
        .filter_map(|t| t.parse::<f32>().ok())
        .collect();
    if parts.len() < 3 {
        return None;
    }
    // Skip pure black placeholder scheme colors (many Workshop projects leave schemecolor = "0 0 0").
    if parts[0] <= 0.01 && parts[1] <= 0.01 && parts[2] <= 0.01 {
        return None;
    }
    Some(rgb_f32_to_hex([parts[0], parts[1], parts[2]]))
}

fn find_preview_in_dir(dir: &Path) -> (Option<PathBuf>, Option<String>) {
    let (proj_preview, scheme_hex) = read_project_json_hints(dir);
    if proj_preview.is_some() {
        return (proj_preview, scheme_hex);
    }
    for candidate in [
        "preview.jpg",
        "preview.jpeg",
        "preview.png",
        "preview.webp",
        "preview.gif",
    ] {
        let p = dir.join(candidate);
        if p.is_file() {
            return (Some(p), scheme_hex);
        }
    }
    (None, scheme_hex)
}

fn is_gif_path(path: &Path) -> bool {
    path.extension()
        .and_then(|e| e.to_str())
        .is_some_and(|e| e.eq_ignore_ascii_case("gif"))
}

fn is_static_image_path(path: &Path) -> bool {
    path.extension().and_then(|e| e.to_str()).is_some_and(|e| {
        e.eq_ignore_ascii_case("jpg")
            || e.eq_ignore_ascii_case("jpeg")
            || e.eq_ignore_ascii_case("png")
            || e.eq_ignore_ascii_case("webp")
    })
}

fn atomic_write_png(img: &DynamicImage, dest: &Path) -> Result<PathBuf> {
    if let Some(parent) = dest.parent() {
        fs::create_dir_all(parent)
            .with_context(|| format!("creating runtime dir {}", parent.display()))?;
    }
    let tmp = dest.with_extension(format!("png.tmp.{}", std::process::id()));
    let write_res = img.save_with_format(&tmp, ImageFormat::Png);
    if let Err(err) = write_res {
        let _ = fs::remove_file(&tmp);
        return Err(err).with_context(|| format!("writing PNG {}", tmp.display()));
    }
    fs::rename(&tmp, dest)
        .with_context(|| format!("renaming {} -> {}", tmp.display(), dest.display()))?;
    Ok(dest.to_path_buf())
}

fn extract_gif_frame0_to_png(gif_path: &Path, dest_png: &Path) -> Result<PathBuf> {
    let file =
        File::open(gif_path).with_context(|| format!("opening GIF {}", gif_path.display()))?;
    let decoder = GifDecoder::new(BufReader::new(file))
        .with_context(|| format!("decoding GIF header {}", gif_path.display()))?;
    let frame = decoder
        .into_frames()
        .next()
        .transpose()
        .with_context(|| format!("decoding GIF frame 0 of {}", gif_path.display()))?
        .context("GIF contained 0 frames")?;
    let dyn_img = DynamicImage::ImageRgba8(frame.into_buffer());
    let bounded = if dyn_img.width() > VIDEO_FRAME_MAX_DIM || dyn_img.height() > VIDEO_FRAME_MAX_DIM
    {
        dyn_img.resize(
            VIDEO_FRAME_MAX_DIM,
            VIDEO_FRAME_MAX_DIM,
            FilterType::Triangle,
        )
    } else {
        dyn_img
    };
    atomic_write_png(&bounded, dest_png)
}

fn extract_video_frame0_to_png(video_path: &Path, dest_png: &Path) -> Result<PathBuf> {
    let (w, h, rgb) =
        vitrail_render::extract_video_first_frame_rgb(video_path, VIDEO_FRAME_MAX_DIM)?;
    let img = RgbImage::from_raw(w, h, rgb).context("constructing RgbImage from video frame")?;
    atomic_write_png(&DynamicImage::ImageRgb8(img), dest_png)
}

fn extract_dominant_hex_from_image(path: &Path) -> Option<String> {
    let img = ImageReader::open(path)
        .ok()?
        .with_guessed_format()
        .ok()?
        .decode()
        .ok()?
        .to_rgb8();

    let mut sat_r = 0.0f64;
    let mut sat_g = 0.0f64;
    let mut sat_b = 0.0f64;
    let mut sat_w = 0.0f64;
    let mut all_r = 0.0f64;
    let mut all_g = 0.0f64;
    let mut all_b = 0.0f64;
    let mut all_n = 0.0f64;

    let step_x = (img.width() / 32).max(1) as usize;
    let step_y = (img.height() / 18).max(1) as usize;
    for y in (0..img.height() as usize).step_by(step_y) {
        for x in (0..img.width() as usize).step_by(step_x) {
            let p = img.get_pixel(x as u32, y as u32);
            let r = p[0] as f64 / 255.0;
            let g = p[1] as f64 / 255.0;
            let b = p[2] as f64 / 255.0;
            all_r += r;
            all_g += g;
            all_b += b;
            all_n += 1.0;

            let max_c = r.max(g).max(b);
            let min_c = r.min(g).min(b);
            let lum = 0.5 * (max_c + min_c);
            let sat = if max_c > min_c {
                (max_c - min_c) / (1.0 - (2.0 * lum - 1.0).abs()).max(0.001)
            } else {
                0.0
            };
            if sat > 0.18 && (0.14..=0.86).contains(&lum) {
                let w = sat * sat * (1.0 - (lum - 0.5).abs());
                sat_r += r * w;
                sat_g += g * w;
                sat_b += b * w;
                sat_w += w;
            }
        }
    }

    let rgb = if sat_w > 0.01 {
        [
            (sat_r / sat_w) as f32,
            (sat_g / sat_w) as f32,
            (sat_b / sat_w) as f32,
        ]
    } else if all_n > 0.0 {
        [
            (all_r / all_n) as f32,
            (all_g / all_n) as f32,
            (all_b / all_n) as f32,
        ]
    } else {
        return None;
    };
    Some(rgb_f32_to_hex(rgb))
}

fn dir_or_file_id(path: &Path) -> String {
    path.file_name()
        .and_then(|n| n.to_str())
        .filter(|s| !s.is_empty())
        .map(str::to_string)
        .unwrap_or_else(|| path.display().to_string())
}

/// Resolves the Matugen input (`image <path>` or `color hex <#rrggbb>`) and stable dedupe
/// fingerprint for a given `WallpaperSpec`.
pub fn resolve_wallpaper_source(
    spec: &WallpaperSpec,
    source_mode: MatugenSource,
    runtime_png: &Path,
) -> ResolvedSource {
    match spec {
        WallpaperSpec::Procedural {
            preset,
            primary_color,
            ..
        } => {
            let hex = rgb_f32_to_hex(*primary_color);
            let wallpaper_id = format!("procedural:{preset}");
            let input = match source_mode {
                MatugenSource::Preview => None,
                MatugenSource::Auto | MatugenSource::Color => {
                    Some(MatugenInput::ColorHex(hex.clone()))
                }
            };
            ResolvedSource {
                wallpaper_id,
                wallpaper_type: "procedural",
                fingerprint: format!("procedural:{preset}:{hex}"),
                input,
                image_path: None,
                color_hex: Some(hex),
            }
        }
        WallpaperSpec::Scene { path, .. } | WallpaperSpec::Web { path, .. } => {
            let wtype = if matches!(spec, WallpaperSpec::Scene { .. }) {
                "scene"
            } else {
                "web"
            };
            let wallpaper_id = dir_or_file_id(path);
            let (preview, scheme_hex) = find_preview_in_dir(path);
            resolve_image_or_color(
                wallpaper_id,
                wtype,
                path,
                preview,
                scheme_hex,
                source_mode,
                runtime_png,
                false,
            )
        }
        WallpaperSpec::Video { path, .. } => {
            let parent = path.parent();
            let (wallpaper_id, preview, scheme_hex) = if is_static_image_path(path) {
                (dir_or_file_id(path), Some(path.clone()), None)
            } else if let Some(dir) = parent
                && dir.join("project.json").is_file()
            {
                let (p, hex) = find_preview_in_dir(dir);
                (dir_or_file_id(dir), p, hex)
            } else if let Some(dir) = parent {
                let (p, hex) = find_preview_in_dir(dir);
                (dir_or_file_id(path), p, hex)
            } else {
                (dir_or_file_id(path), None, None)
            };
            resolve_image_or_color(
                wallpaper_id,
                "video",
                path,
                preview,
                scheme_hex,
                source_mode,
                runtime_png,
                !is_static_image_path(path),
            )
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn resolve_image_or_color(
    wallpaper_id: String,
    wallpaper_type: &'static str,
    origin_path: &Path,
    preview: Option<PathBuf>,
    scheme_hex: Option<String>,
    source_mode: MatugenSource,
    runtime_png: &Path,
    allow_video_frame_extract: bool,
) -> ResolvedSource {
    let fingerprint = match &preview {
        Some(p) => file_fingerprint(p),
        None => file_fingerprint(origin_path),
    };

    let prepare_image = || -> Option<PathBuf> {
        if let Some(p) = &preview {
            if is_gif_path(p) {
                match extract_gif_frame0_to_png(p, runtime_png) {
                    Ok(png) => return Some(png),
                    Err(err) => {
                        warn!(%err, path = %p.display(), "failed to extract GIF frame 0 for matugen; using GIF directly");
                        return Some(p.clone());
                    }
                }
            }
            return Some(p.clone());
        }
        if allow_video_frame_extract && origin_path.is_file() {
            match extract_video_frame0_to_png(origin_path, runtime_png) {
                Ok(png) => return Some(png),
                Err(err) => {
                    warn!(%err, path = %origin_path.display(), "failed to extract video frame 0 for matugen");
                }
            }
        }
        None
    };

    match source_mode {
        MatugenSource::Preview => {
            let img = prepare_image();
            ResolvedSource {
                wallpaper_id,
                wallpaper_type,
                fingerprint,
                input: img.clone().map(MatugenInput::Image),
                image_path: img,
                color_hex: scheme_hex,
            }
        }
        MatugenSource::Color => {
            let img = if scheme_hex.is_none() {
                prepare_image()
            } else {
                None
            };
            let color =
                scheme_hex.or_else(|| img.as_deref().and_then(extract_dominant_hex_from_image));
            ResolvedSource {
                wallpaper_id,
                wallpaper_type,
                fingerprint,
                input: color.clone().map(MatugenInput::ColorHex),
                image_path: img,
                color_hex: color,
            }
        }
        MatugenSource::Auto => {
            if let Some(img) = prepare_image() {
                ResolvedSource {
                    wallpaper_id,
                    wallpaper_type,
                    fingerprint,
                    input: Some(MatugenInput::Image(img.clone())),
                    image_path: Some(img),
                    color_hex: scheme_hex,
                }
            } else {
                ResolvedSource {
                    wallpaper_id,
                    wallpaper_type,
                    fingerprint,
                    input: scheme_hex.clone().map(MatugenInput::ColorHex),
                    image_path: None,
                    color_hex: scheme_hex,
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use image::codecs::gif::GifEncoder;
    use image::{Frame, Rgba, RgbaImage};
    use std::collections::BTreeMap;
    use vitrail_proto::{ProceduralPreset, VideoFitMode};

    #[test]
    fn builds_matugen_args_for_v4_and_legacy_v2() {
        let cfg = MatugenConfig {
            enabled: true,
            mode: MatugenMode::Light,
            scheme: MatugenScheme::Vibrant,
            contrast: 0.25,
            source: MatugenSource::Auto,
            source_output: Some("DP-3".into()),
            binary: None,
            config_path: Some(PathBuf::from("/tmp/matugen.toml")),
            source_color_index: 1,
            extra_args: vec!["--quiet".into()],
            on_change_command: None,
        };

        let img_input = MatugenInput::Image(PathBuf::from("/tmp/wall.png"));
        let v4_caps = MatugenBinaryCaps {
            supports_source_color_index: true,
            supports_contrast: true,
        };
        let args_v4 = build_matugen_args(&cfg, &img_input, &v4_caps);
        assert_eq!(
            args_v4,
            vec![
                "image",
                "/tmp/wall.png",
                "-m",
                "light",
                "-t",
                "scheme-vibrant",
                "--contrast",
                "0.25",
                "--source-color-index",
                "1",
                "-c",
                "/tmp/matugen.toml",
                "--quiet",
            ]
        );

        let v2_caps = MatugenBinaryCaps {
            supports_source_color_index: false,
            supports_contrast: false,
        };
        let args_v2 = build_matugen_args(&cfg, &img_input, &v2_caps);
        assert_eq!(
            args_v2,
            vec![
                "image",
                "/tmp/wall.png",
                "-m",
                "light",
                "-t",
                "scheme-vibrant",
                "-c",
                "/tmp/matugen.toml",
                "--quiet",
            ]
        );

        let hex_args =
            build_matugen_args(&cfg, &MatugenInput::ColorHex("#6e9bff".into()), &v4_caps);
        assert_eq!(
            hex_args,
            vec![
                "color",
                "hex",
                "#6e9bff",
                "-m",
                "light",
                "-t",
                "scheme-vibrant",
                "--contrast",
                "0.25",
                "-c",
                "/tmp/matugen.toml",
                "--quiet",
            ]
        );
    }

    #[test]
    fn resolves_gif_frame0_static_preview_and_procedural_hex() {
        let dir = std::env::temp_dir().join(format!("vitrail-matugen-src-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();

        let gif_path = dir.join("preview.gif");
        {
            let file = File::create(&gif_path).unwrap();
            let mut enc = GifEncoder::new(file);
            let f0 = Frame::new(RgbaImage::from_pixel(16, 16, Rgba([40, 120, 240, 255])));
            let f1 = Frame::new(RgbaImage::from_pixel(16, 16, Rgba([240, 40, 40, 255])));
            enc.encode_frames([f0, f1]).unwrap();
        }
        fs::write(
            dir.join("project.json"),
            r#"{"preview":"preview.gif","general":{"properties":{"schemecolor":{"value":"0.2 0.4 0.8"}}}}"#,
        )
        .unwrap();

        let runtime_png = dir.join("matugen-source.png");
        let scene_spec = WallpaperSpec::Scene {
            path: dir.clone(),
            fit: VideoFitMode::Cover,
            align_x: 0.5,
            align_y: 0.5,
            properties: BTreeMap::new(),
            muted: false,
            volume: 1.0,
        };
        let resolved = resolve_wallpaper_source(&scene_spec, MatugenSource::Auto, &runtime_png);
        assert_eq!(resolved.wallpaper_type, "scene");
        assert_eq!(
            resolved.input,
            Some(MatugenInput::Image(runtime_png.clone()))
        );
        assert!(runtime_png.is_file(), "GIF frame 0 PNG should be written");
        assert_eq!(resolved.color_hex.as_deref(), Some("#3366cc"));

        let resolved_color =
            resolve_wallpaper_source(&scene_spec, MatugenSource::Color, &runtime_png);
        assert_eq!(
            resolved_color.input,
            Some(MatugenInput::ColorHex("#3366cc".into()))
        );

        let proc_spec = WallpaperSpec::Procedural {
            preset: ProceduralPreset::FluidAurora,
            speed: 1.0,
            parallax: true,
            intensity: 1.0,
            primary_color: [0.0, 0.5, 1.0],
            accent_color: [1.0, 0.0, 0.0],
        };
        let resolved_proc = resolve_wallpaper_source(&proc_spec, MatugenSource::Auto, &runtime_png);
        assert_eq!(
            resolved_proc.input,
            Some(MatugenInput::ColorHex("#0080ff".into()))
        );
        let resolved_proc_preview =
            resolve_wallpaper_source(&proc_spec, MatugenSource::Preview, &runtime_png);
        assert_eq!(resolved_proc_preview.input, None);

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn worker_debounces_burst_and_deduplicates_identical_wallpaper() {
        let dir = std::env::temp_dir().join(format!("vitrail-matugen-wrk-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();

        let log_file = dir.join("invocations.log");
        let mock_bin = dir.join("mock-matugen.sh");
        fs::write(
            &mock_bin,
            format!(
                "#!/bin/sh\nif [ \"$2\" = \"--help\" ]; then echo \"--source-color-index --contrast\"; exit 0; fi\necho \"$*\" >> \"{}\"\n",
                log_file.display()
            ),
        )
        .unwrap();
        let mut perms = fs::metadata(&mock_bin).unwrap().permissions();
        perms.set_mode(0o755);
        fs::set_permissions(&mock_bin, perms).unwrap();

        let cfg = MatugenConfig {
            enabled: true,
            binary: Some(mock_bin.clone()),
            ..MatugenConfig::default()
        };
        let (status_tx, _status_rx) = calloop::channel::channel();
        let mut worker =
            MatugenWorker::spawn_with_debounce(cfg.clone(), status_tx, Duration::from_millis(80));

        let make_spec = |color: [f32; 3]| WallpaperSpec::Procedural {
            preset: ProceduralPreset::StainedGlass,
            speed: 1.0,
            parallax: false,
            intensity: 1.0,
            primary_color: color,
            accent_color: [1.0, 1.0, 1.0],
        };

        // Rapid burst of 3 distinct wallpapers -> debounced to 1 execution (the last color #0000ff).
        worker.submit(MatugenJob {
            output: "DP-3".into(),
            spec: make_spec([1.0, 0.0, 0.0]),
            config: cfg.clone(),
            force: false,
        });
        worker.submit(MatugenJob {
            output: "DP-3".into(),
            spec: make_spec([0.0, 1.0, 0.0]),
            config: cfg.clone(),
            force: false,
        });
        worker.submit(MatugenJob {
            output: "DP-3".into(),
            spec: make_spec([0.0, 0.0, 1.0]),
            config: cfg.clone(),
            force: false,
        });

        std::thread::sleep(Duration::from_millis(260));

        // Re-submit identical wallpaper (simulating resume/VRAM reload) -> deduplicated (0 extra runs).
        worker.submit(MatugenJob {
            output: "DP-3".into(),
            spec: make_spec([0.0, 0.0, 1.0]),
            config: cfg.clone(),
            force: false,
        });
        std::thread::sleep(Duration::from_millis(200));

        // Force trigger -> runs even though wallpaper is unchanged.
        worker.submit(MatugenJob {
            output: "DP-3".into(),
            spec: make_spec([0.0, 0.0, 1.0]),
            config: cfg,
            force: true,
        });
        std::thread::sleep(Duration::from_millis(160));

        worker.shutdown();

        let lines: Vec<String> = fs::read_to_string(&log_file)
            .expect("mock matugen should have run")
            .lines()
            .map(str::to_string)
            .collect();
        assert_eq!(
            lines.len(),
            2,
            "expected 1 debounced run + 1 forced run, got {lines:?}"
        );
        assert!(
            lines[0].contains("#0000ff"),
            "expected last burst color, got {}",
            lines[0]
        );
        assert!(
            lines[1].contains("#0000ff"),
            "expected forced rerun color, got {}",
            lines[1]
        );

        let _ = fs::remove_dir_all(&dir);
    }
}
