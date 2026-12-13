mod compat;
mod playlist_cmd;
mod steam_cmd;

use anyhow::{Result, bail};
use clap::{Parser, Subcommand, ValueEnum};
use std::collections::BTreeMap;
use std::path::PathBuf;
use std::time::{Duration, Instant};
use vitrail_catalog::{Catalog, CatalogFilter, CatalogSort, default_catalog_paths};
use vitrail_proto::{
    MatugenMode, MatugenScheme, MatugenSource, OutputAssignment, OutputTarget, PatchField,
    ProceduralPreset, QualityConfig, QualityPreset, Request, Response, SetOutputPrefsOptions,
    TransitionConfig, TransitionEasing, TransitionKind, TransitionOriginMode, TransitionOverride,
    VideoFitMode, WallpaperPrefs, WallpaperPrefsPatch, WallpaperPrefsResetScope, WallpaperSpec,
    default_socket_path, parse_hex_rgb, send_request,
};
use vitrail_steam::WorkshopWallpaperType;

#[derive(Debug, Parser)]
#[command(
    name = "vitrailctl",
    about = "CLI controller for the Vitrail wallpaper daemon"
)]
struct Cli {
    /// Override the daemon Unix socket path.
    #[arg(long, global = true)]
    socket: Option<PathBuf>,

    #[command(subcommand)]
    command: Command,
}

#[derive(Debug, Subcommand)]
enum Command {
    /// Check daemon liveness.
    Ping,
    /// Print active monitors, power policies, video backend, and shader settings.
    Status {
        #[arg(long)]
        json: bool,
    },
    /// Configure procedural or video wallpaper parameters for one or all outputs.
    Set {
        #[arg(long, default_value = "all")]
        output: String,
        /// Switch to a video wallpaper file (.mp4/.webm/.mkv).
        #[arg(long)]
        video: Option<PathBuf>,
        /// Switch to a 2D Scene wallpaper directory or `scene.pkg`.
        #[arg(long)]
        scene: Option<PathBuf>,
        /// Switch to a Web wallpaper directory (with `project.json` / `index.html`) or `.html` file.
        #[arg(long)]
        web: Option<PathBuf>,
        #[arg(long)]
        fit: Option<VideoFitMode>,
        #[arg(long)]
        align_x: Option<f32>,
        #[arg(long)]
        align_y: Option<f32>,
        #[arg(long)]
        muted: Option<bool>,
        #[arg(long)]
        volume: Option<f32>,
        #[arg(long)]
        preset: Option<ProceduralPreset>,
        #[arg(long)]
        speed: Option<f32>,
        #[arg(long)]
        parallax: Option<bool>,
        #[arg(long)]
        intensity: Option<f32>,
        #[arg(long)]
        render_scale: Option<f32>,
        #[arg(long)]
        fps_limit: Option<u16>,
        /// Optional per-output quality preset override (eco, balanced, high, ultra).
        #[arg(long)]
        quality: Option<QualityPreset>,
        /// Clear any per-output quality override and inherit the global quality profile.
        #[arg(long)]
        clear_quality_override: bool,
        #[arg(long)]
        primary_hex: Option<String>,
        #[arg(long)]
        accent_hex: Option<String>,
        /// One-shot transition style override (none, crossfade, wipe, ripple, vitrail-prism, ink-draw, spinning-slats, tile-relay, glitch, sand-flow, random).
        #[arg(long)]
        transition: Option<TransitionKind>,
        /// One-shot transition duration override in milliseconds (100..=3000).
        #[arg(long, alias = "transition-duration")]
        duration: Option<u32>,
        /// One-shot transition easing override (linear, ease-out-cubic, ease-in-out-cubic, ease-out-expo).
        #[arg(long, alias = "transition-easing")]
        easing: Option<TransitionEasing>,
        /// One-shot transition direction angle override in degrees (0..360).
        #[arg(long, alias = "transition-angle", allow_hyphen_values = true)]
        angle: Option<f32>,
        /// One-shot transition origin override (cursor, center).
        #[arg(long, alias = "transition-origin")]
        origin: Option<TransitionOriginMode>,
        /// Ignore saved per-wallpaper preferences and start from clean defaults.
        #[arg(long, default_value_t = false)]
        ignore_prefs: bool,
    },
    /// Manage the local Steam Workshop (431960) SQLite catalog and thumbnail cache.
    Library {
        /// Override catalog SQLite database path.
        #[arg(long)]
        db: Option<PathBuf>,
        /// Override cached thumbnail directory path.
        #[arg(long)]
        thumbs_dir: Option<PathBuf>,
        #[command(subcommand)]
        action: LibraryCommand,
    },
    /// Apply a Steam Workshop ID (e.g. `1089054497`) or local video file directly to a monitor.
    Apply {
        /// Workshop ID (e.g. `1089054497`), catalog ID (`steam:1089054497`), or direct video path.
        item: String,
        #[arg(long, default_value = "all")]
        output: String,
        #[arg(long)]
        fit: Option<VideoFitMode>,
        #[arg(long, default_value_t = 0.5)]
        align_x: f32,
        #[arg(long, default_value_t = 0.5)]
        align_y: f32,
        #[arg(long)]
        speed: Option<f32>,
        #[arg(long)]
        muted: Option<bool>,
        #[arg(long)]
        volume: Option<f32>,
        #[arg(long)]
        render_scale: Option<f32>,
        #[arg(long, default_value_t = 0)]
        fps_limit: u16,
        /// Optional per-output quality preset override (eco, balanced, high, ultra).
        #[arg(long)]
        quality: Option<QualityPreset>,
        #[arg(long)]
        db: Option<PathBuf>,
        #[arg(long)]
        thumbs_dir: Option<PathBuf>,
        /// One-shot transition style override for this apply call.
        #[arg(long)]
        transition: Option<TransitionKind>,
        /// One-shot transition duration override in milliseconds (100..=3000).
        #[arg(long, alias = "transition-duration")]
        duration: Option<u32>,
        /// One-shot transition easing override.
        #[arg(long, alias = "transition-easing")]
        easing: Option<TransitionEasing>,
        /// One-shot transition angle override in degrees.
        #[arg(long, alias = "transition-angle", allow_hyphen_values = true)]
        angle: Option<f32>,
        /// One-shot transition origin override (cursor, center).
        #[arg(long, alias = "transition-origin")]
        origin: Option<TransitionOriginMode>,
        /// Ignore saved per-wallpaper preferences and start from clean defaults.
        #[arg(long, default_value_t = false)]
        ignore_prefs: bool,
    },
    /// Clear (remove) Vitrail's layer-shell surface from one or all outputs.
    Clear {
        #[arg(long, default_value = "all")]
        output: String,
    },
    /// Span a single video or scene wallpaper across all connected monitors.
    Span {
        path: PathBuf,
        #[arg(long, default_value = "cover")]
        fit: VideoFitMode,
    },
    /// Native Steam authentication (QR/Steam Guard/Keyring) and Workshop 431960 browse/download.
    Steam {
        #[command(subcommand)]
        action: steam_cmd::SteamCommand,
    },
    /// Manage per-monitor tag-filtered playlists and synchronized switching.
    Playlist {
        #[command(subcommand)]
        action: playlist_cmd::PlaylistCommand,
    },
    /// Run offline clean-room compatibility scorecard across local Workshop 431960 scenes.
    CompatScan {
        /// Optional specific scene directory or parent directory of scenes.
        #[arg(long)]
        dir: Option<PathBuf>,
        #[arg(long)]
        json: bool,
    },
    /// Update Hyprland / power-saving pause rules.
    Rules {
        #[arg(long)]
        pause_fullscreen: Option<bool>,
        #[arg(long)]
        pause_maximize: Option<bool>,
        #[arg(long)]
        throttle_occupied_fps: Option<u16>,
        #[arg(long)]
        hyprland_parallax: Option<bool>,
        #[arg(long)]
        pause_on_audio: Option<bool>,
        #[arg(long)]
        pause_on_battery: Option<bool>,
        #[arg(long)]
        idle_timeout_secs: Option<u32>,
    },
    /// Inspect or update the global wallpaper quality profile in real time.
    Quality {
        /// Quality preset: eco, balanced, high, ultra, custom.
        preset: Option<QualityPreset>,
        /// Match/cap scene FBO dimensions to monitor physical resolution.
        #[arg(long)]
        match_monitor: Option<bool>,
        /// Scale factor applied to offscreen scene FBOs (0.5..=1.0).
        #[arg(long)]
        fbo_scale: Option<f32>,
        /// Scale factor applied to per-layer effect ping-pong FBOs (0.5..=1.0).
        #[arg(long)]
        effect_scale: Option<f32>,
        /// Maximum texture dimension uploaded to GPU (512..=8192).
        #[arg(long)]
        max_texture_dim: Option<u32>,
        /// Upload full `.tex` mipmap chains (false saves ~33% texture VRAM).
        #[arg(long)]
        mipmaps: Option<bool>,
        /// Global FPS cap when output fps_limit is 0 (0 = native VSync).
        #[arg(long)]
        fps_cap: Option<u16>,
        /// Use Rgba16Float HDR offscreen FBOs when a scene enables bloom.
        #[arg(long)]
        hdr_fp16: Option<bool>,
        /// Bloom quality tier: 0 = Off, 1 = Quarter-res (1/4), 2 = Half-res (1/2).
        #[arg(long)]
        bloom_tier: Option<u8>,
        /// Particle max count and emission multiplier (0.1..=1.0).
        #[arg(long)]
        particle_density: Option<f32>,
        /// Unload GPU VRAM when paused/covered by fullscreen windows.
        #[arg(long)]
        free_vram_fullscreen: Option<bool>,
        /// Delay in seconds while paused before unloading GPU VRAM (1..=300).
        #[arg(long)]
        free_vram_delay: Option<u16>,
        #[arg(long)]
        json: bool,
    },
    /// Inspect, configure, or trigger Matugen palette sync and wallpaper-change hooks.
    Matugen {
        /// Optional action: status, run, enable, disable, set.
        action: Option<MatugenAction>,
        /// Palette mode: dark, light, smart.
        #[arg(long)]
        mode: Option<MatugenMode>,
        /// Material You scheme: scheme-tonal-spot, scheme-vibrant, scheme-expressive, etc.
        #[arg(long)]
        scheme: Option<MatugenScheme>,
        /// Contrast value in -1.0..=1.0 (0.0 = standard).
        #[arg(long, allow_hyphen_values = true)]
        contrast: Option<f32>,
        /// Input source strategy: auto, preview, color.
        #[arg(long)]
        source: Option<MatugenSource>,
        /// Output monitor to track (e.g. DP-3), or "auto" to follow any changed output.
        #[arg(long)]
        output: Option<String>,
        /// Explicit path to the matugen executable, or "auto" to restore PATH lookup.
        #[arg(long)]
        binary: Option<String>,
        /// Optional custom matugen config file (-c), or "none" to clear.
        #[arg(long)]
        config: Option<String>,
        /// Automatic source color index (0..=4) for headless Matugen v4 execution.
        #[arg(long)]
        source_color_index: Option<u8>,
        /// Optional shell hook command run via `sh -c` on wallpaper change, or "none" to clear.
        #[arg(long)]
        on_change: Option<String>,
        #[arg(long)]
        json: bool,
    },
    /// Inspect, configure, or preview GPU-accelerated wallpaper transitions.
    Transition {
        #[arg(long)]
        json: bool,
        #[command(subcommand)]
        action: Option<TransitionCommand>,
    },
    /// Inspect, update, or reset persisted per-wallpaper preferences (wallpapers.toml).
    Prefs {
        #[command(subcommand)]
        action: PrefsCommand,
    },
    /// Force-pause all outputs.
    Pause,
    /// Resume automatic compositor-driven scheduling.
    Resume,
    /// Reload active.toml from disk.
    Reload,
    /// Ask vitraild to shut down cleanly.
    Shutdown,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, ValueEnum)]
enum MatugenAction {
    Status,
    Run,
    Enable,
    Disable,
    Set,
}

#[derive(Debug, Subcommand)]
enum TransitionCommand {
    /// Update the persistent wallpaper transition configuration.
    Set {
        /// Transition style (none, crossfade, wipe, ripple, vitrail-prism, ink-draw, spinning-slats, tile-relay, glitch, sand-flow, random).
        kind: TransitionKind,
        /// Duration in milliseconds (100..=3000).
        #[arg(long)]
        duration: Option<u32>,
        /// Easing curve (linear, ease-out-cubic, ease-in-out-cubic, ease-out-expo).
        #[arg(long)]
        easing: Option<TransitionEasing>,
        /// Direction angle in degrees (0..360).
        #[arg(long, allow_hyphen_values = true)]
        angle: Option<f32>,
        /// Origin mode (cursor, center).
        #[arg(long)]
        origin: Option<TransitionOriginMode>,
        /// Explicitly enable or disable transitions.
        #[arg(long)]
        enabled: Option<bool>,
        #[arg(long)]
        json: bool,
    },
    /// Trigger an instant GPU transition preview on active outputs without changing active.toml or Matugen.
    Preview {
        #[arg(long, default_value = "all")]
        output: String,
        /// Optional transition style to preview instead of the saved style.
        #[arg(long)]
        kind: Option<TransitionKind>,
        /// Optional duration in milliseconds (100..=3000).
        #[arg(long)]
        duration: Option<u32>,
        /// Optional easing curve.
        #[arg(long)]
        easing: Option<TransitionEasing>,
        /// Optional direction angle in degrees.
        #[arg(long, allow_hyphen_values = true)]
        angle: Option<f32>,
        /// Optional origin mode (cursor, center).
        #[arg(long)]
        origin: Option<TransitionOriginMode>,
    },
    /// Enable GPU wallpaper transitions using the saved style.
    Enable,
    /// Disable GPU wallpaper transitions (instant cut).
    Disable,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, ValueEnum)]
enum PrefsQualityArg {
    Inherit,
    Auto,
    Eco,
    Balanced,
    High,
    Ultra,
}

#[derive(Debug, Subcommand)]
enum PrefsCommand {
    /// List all wallpapers that currently have saved preferences or presets.
    List {
        #[arg(long)]
        json: bool,
    },
    /// Show persisted preferences for a wallpaper (Workshop ID, `workshop:<id>`, or local path).
    Show {
        /// Workshop ID (`3539244485`), `steam:<id>`, `workshop:<id>`, or local path.
        target: String,
        #[arg(long)]
        json: bool,
    },
    /// Set or clear persisted preferences for a wallpaper (syncs immediately if active).
    Set {
        /// Workshop ID (`3539244485`), `steam:<id>`, `workshop:<id>`, or local path.
        target: String,
        #[arg(long)]
        muted: Option<bool>,
        #[arg(long)]
        volume: Option<f32>,
        #[arg(long)]
        fit: Option<VideoFitMode>,
        #[arg(long)]
        speed: Option<f32>,
        /// Quality override: inherit/auto (clear), eco, balanced, high, ultra.
        #[arg(long)]
        quality: Option<PrefsQualityArg>,
        #[arg(long)]
        json: bool,
    },
    /// Reset persisted live preferences for a wallpaper (preserves saved named presets).
    Reset {
        /// Workshop ID (`3539244485`), `steam:<id>`, `workshop:<id>`, or local path.
        target: String,
        /// Reset only customized scene/web properties while keeping fit, audio, and quality.
        #[arg(long, conflicts_with = "all")]
        properties_only: bool,
        /// Reset all live preferences (fit, audio, speed, quality, properties); keeps named presets.
        #[arg(long)]
        all: bool,
        #[arg(long)]
        json: bool,
    },
}

#[derive(Debug, Subcommand)]
enum LibraryCommand {
    /// Scan local Steam libraryfolders.vdf (AppID 431960) and update SQLite + static thumbnails.
    Scan {
        /// Optional additional Steam root or Workshop 431960 paths.
        #[arg(long)]
        extra_root: Vec<PathBuf>,
        #[arg(long)]
        json: bool,
    },
    /// List indexed wallpapers from the local SQLite catalog.
    List {
        /// Filter by type: all, video, scene, web, application.
        #[arg(long, default_value = "all")]
        r#type: String,
        #[arg(long, default_value = "")]
        search: String,
        /// Required tag (AND; repeatable).
        #[arg(long)]
        tag: Vec<String>,
        /// Any matching tag (OR; repeatable).
        #[arg(long)]
        any_tag: Vec<String>,
        /// Excluded tag (NOT; repeatable).
        #[arg(long)]
        exclude_tag: Vec<String>,
        /// Orientation filter: ultrawide, landscape, portrait, square.
        #[arg(long)]
        orientation: Option<String>,
        #[arg(long)]
        json: bool,
    },
    /// List all distinct tags indexed in the local catalog with item counts.
    Tags {
        #[arg(long)]
        json: bool,
    },
}

fn open_catalog(db: Option<PathBuf>, thumbs_dir: Option<PathBuf>) -> Result<Catalog> {
    let (def_db, def_thumbs) = default_catalog_paths();
    Catalog::open(db.unwrap_or(def_db), thumbs_dir.unwrap_or(def_thumbs))
}

fn parse_type_filter(raw: &str) -> Result<Option<WorkshopWallpaperType>> {
    match raw.trim().to_ascii_lowercase().as_str() {
        "" | "all" => Ok(None),
        "video" => Ok(Some(WorkshopWallpaperType::Video)),
        "scene" => Ok(Some(WorkshopWallpaperType::Scene)),
        "web" => Ok(Some(WorkshopWallpaperType::Web)),
        "application" | "app" => Ok(Some(WorkshopWallpaperType::Application)),
        other => bail!("unknown library type filter '{other}' (expected: all, video, scene, web)"),
    }
}

fn main() -> Result<()> {
    let cli = Cli::parse();
    let socket = cli.socket.unwrap_or_else(default_socket_path);

    match cli.command {
        Command::Ping => match send_request(&socket, &Request::Ping)? {
            Response::Pong => println!("Pong"),
            other => bail!("unexpected response: {other:?}"),
        },
        Command::Status { json } => match send_request(&socket, &Request::GetStatus)? {
            Response::Status(status) => {
                if json {
                    println!("{}", serde_json::to_string_pretty(&status)?);
                } else {
                    println!(
                        "vitraild (pid={}) | compositor={} | locked={} | suspending={}",
                        status.pid,
                        status.compositor,
                        status.session_locked,
                        status.system_suspending
                    );
                    println!(
                        "rules: fullscreen_pause={} maximize_pause={} throttle_occupied={}fps hypr_parallax={}",
                        status.rules.pause_on_fullscreen,
                        status.rules.pause_on_maximize,
                        status.rules.throttle_occupied_fps,
                        status.rules.hyprland_background_parallax
                    );
                    let q = &status.quality;
                    let fps_cap_label = if q.fps_cap == 0 {
                        "native".to_string()
                    } else {
                        format!("{}fps", q.fps_cap)
                    };
                    println!(
                        "quality: preset={} match_monitor={} fbo_scale={:.2} effect_scale={:.2} max_tex={} mipmaps={} fps_cap={} hdr_fp16={} bloom_tier={} particles={:.0}% free_vram_fullscreen={}({}s)",
                        q.preset,
                        q.match_monitor_resolution,
                        q.fbo_scale,
                        q.effect_scale,
                        q.max_texture_dim,
                        q.mipmaps,
                        fps_cap_label,
                        q.hdr_fp16,
                        q.bloom_tier,
                        q.particle_density * 100.0,
                        q.free_vram_on_fullscreen,
                        q.free_vram_delay_secs
                    );
                    let tr = &status.transition;
                    println!(
                        "transition: enabled={} kind={} duration={}ms easing={} angle={:.0}deg origin={}",
                        tr.enabled,
                        tr.kind,
                        tr.duration_ms,
                        tr.easing,
                        tr.angle_deg,
                        tr.origin_mode
                    );
                    for out in &status.outputs {
                        let extra = match &out.video_backend {
                            Some(dec) => format!(" | video={dec}/{}", out.presentation_path),
                            None => format!(" | path={}", out.presentation_path),
                        };
                        let q_override = match out.assignment.quality_override {
                            Some(p) => format!(" | quality_override={p}"),
                            None => String::new(),
                        };
                        println!(
                            "  - {} ({}) | logical={}x{} physical={}x{} scale={:.2}x @{:.1}Hz | {} | {:.1} FPS | cursor={}{}{}",
                            out.name,
                            out.description,
                            out.logical_size[0],
                            out.logical_size[1],
                            out.physical_size[0],
                            out.physical_size[1],
                            out.scale_factor,
                            out.refresh_hz,
                            out.policy.label(),
                            out.estimated_fps,
                            out.cursor_tracking_mode.label(),
                            extra,
                            q_override
                        );
                    }
                }
            }
            Response::Error { message } => bail!("{message}"),
            other => bail!("unexpected response: {other:?}"),
        },
        Command::Set {
            output,
            video,
            scene,
            web,
            fit,
            align_x,
            align_y,
            muted,
            volume,
            preset,
            speed,
            parallax,
            intensity,
            render_scale,
            fps_limit,
            quality,
            clear_quality_override,
            primary_hex,
            accent_hex,
            transition,
            duration,
            easing,
            angle,
            origin,
            ignore_prefs,
        } => {
            let status = match send_request(&socket, &Request::GetStatus)? {
                Response::Status(s) => s,
                Response::Error { message } => bail!("{message}"),
                other => bail!("unexpected response: {other:?}"),
            };

            let target = if output.eq_ignore_ascii_case("all") {
                OutputTarget::All
            } else {
                OutputTarget::Output(output.clone())
            };

            let mut assignment = match &target {
                OutputTarget::Output(name) => status
                    .outputs
                    .iter()
                    .find(|o| o.name == *name)
                    .map(|o| o.assignment.clone())
                    .unwrap_or_default(),
                OutputTarget::All => status
                    .outputs
                    .first()
                    .map(|o| o.assignment.clone())
                    .unwrap_or_default(),
            };

            if let Some(scale) = render_scale {
                assignment.render_scale = scale;
            }
            if let Some(cap) = fps_limit {
                assignment.fps_limit = cap;
            }
            if clear_quality_override {
                assignment.quality_override = None;
            } else if let Some(q) = quality {
                assignment.quality_override = Some(q);
            }

            if let Some(web_path) = web {
                let (root_dir, entry_html) = resolve_web_wallpaper_target(&web_path)?;
                assignment.wallpaper = WallpaperSpec::Web {
                    path: root_dir,
                    entry_html,
                    fit: fit.unwrap_or_default(),
                    properties: BTreeMap::new(),
                    muted: muted.unwrap_or(false),
                    volume: volume.unwrap_or(1.0),
                };
            } else if let Some(scene_path) = scene {
                let abs = std::fs::canonicalize(&scene_path).unwrap_or(scene_path);
                if !abs.exists() {
                    bail!("scene path does not exist: {}", abs.display());
                }
                assignment.wallpaper = WallpaperSpec::Scene {
                    path: abs,
                    fit: fit.unwrap_or_default(),
                    align_x: align_x.unwrap_or(0.5),
                    align_y: align_y.unwrap_or(0.5),
                    properties: BTreeMap::new(),
                    muted: muted.unwrap_or(false),
                    volume: volume.unwrap_or(1.0),
                };
            } else if let Some(video_path) = video {
                let abs = std::fs::canonicalize(&video_path).unwrap_or(video_path);
                if !abs.is_file() {
                    bail!("video file does not exist: {}", abs.display());
                }
                assignment.wallpaper = WallpaperSpec::Video {
                    path: abs,
                    fit: fit.unwrap_or_default(),
                    align_x: align_x.unwrap_or(0.5),
                    align_y: align_y.unwrap_or(0.5),
                    speed: speed.unwrap_or(1.0),
                    muted: muted.unwrap_or(true),
                    volume: volume.unwrap_or(0.7),
                };
            } else if preset.is_some()
                && !matches!(assignment.wallpaper, WallpaperSpec::Procedural { .. })
            {
                assignment.wallpaper = WallpaperSpec::default();
            }

            match &mut assignment.wallpaper {
                WallpaperSpec::Procedural {
                    preset: cur_preset,
                    speed: cur_speed,
                    parallax: cur_parallax,
                    intensity: cur_intensity,
                    primary_color,
                    accent_color,
                } => {
                    if let Some(p) = preset {
                        *cur_preset = p;
                    }
                    if let Some(s) = speed {
                        *cur_speed = s;
                    }
                    if let Some(px) = parallax {
                        *cur_parallax = px;
                    }
                    if let Some(i) = intensity {
                        *cur_intensity = i;
                    }
                    if let Some(hex) = primary_hex {
                        *primary_color = parse_hex_rgb(&hex).map_err(anyhow::Error::msg)?;
                    }
                    if let Some(hex) = accent_hex {
                        *accent_color = parse_hex_rgb(&hex).map_err(anyhow::Error::msg)?;
                    }
                }
                WallpaperSpec::Video {
                    fit: cur_fit,
                    align_x: cur_align_x,
                    align_y: cur_align_y,
                    speed: cur_speed,
                    muted: cur_muted,
                    volume: cur_volume,
                    ..
                } => {
                    if let Some(f) = fit {
                        *cur_fit = f;
                    }
                    if let Some(ax) = align_x {
                        *cur_align_x = ax;
                    }
                    if let Some(ay) = align_y {
                        *cur_align_y = ay;
                    }
                    if let Some(s) = speed {
                        *cur_speed = s;
                    }
                    if let Some(m) = muted {
                        *cur_muted = m;
                    }
                    if let Some(v) = volume {
                        *cur_volume = v;
                    }
                }
                WallpaperSpec::Scene {
                    fit: cur_fit,
                    align_x: cur_align_x,
                    align_y: cur_align_y,
                    muted: cur_muted,
                    volume: cur_volume,
                    ..
                } => {
                    if let Some(f) = fit {
                        *cur_fit = f;
                    }
                    if let Some(ax) = align_x {
                        *cur_align_x = ax;
                    }
                    if let Some(ay) = align_y {
                        *cur_align_y = ay;
                    }
                    if let Some(m) = muted {
                        *cur_muted = m;
                    }
                    if let Some(v) = volume {
                        *cur_volume = v;
                    }
                }
                WallpaperSpec::Web {
                    fit: cur_fit,
                    muted: cur_muted,
                    volume: cur_volume,
                    ..
                } => {
                    if let Some(f) = fit {
                        *cur_fit = f;
                    }
                    if let Some(m) = muted {
                        *cur_muted = m;
                    }
                    if let Some(v) = volume {
                        *cur_volume = v;
                    }
                }
            }

            let transition_override =
                build_transition_override(transition, duration, easing, angle, origin);
            let prefs = SetOutputPrefsOptions {
                ignore_prefs,
                persist: !ignore_prefs,
                explicit_fit: fit.is_some(),
                explicit_volume: volume.is_some(),
                explicit_muted: muted.is_some(),
                explicit_speed: speed.is_some(),
                explicit_properties: false,
                explicit_quality: quality.is_some(),
            };
            match send_request(
                &socket,
                &Request::SetOutput {
                    target,
                    assignment,
                    transition: transition_override,
                    prefs,
                },
            )? {
                Response::Ack => println!("Updated wallpaper configuration"),
                Response::Error { message } => bail!("{message}"),
                other => bail!("unexpected response: {other:?}"),
            }
        }
        Command::Library {
            db,
            thumbs_dir,
            action,
        } => {
            let mut catalog = open_catalog(db, thumbs_dir)?;
            match action {
                LibraryCommand::Scan { extra_root, json } => {
                    let summary = catalog.sync_from_steam(&extra_root)?;
                    if json {
                        println!("{}", serde_json::to_string_pretty(&summary)?);
                    } else {
                        println!(
                            "Steam Workshop 431960 scan complete: {} items ({} video, {} scene, {} web, {} other) | {} upserted, {} removed, {} thumbnails generated",
                            summary.total_discovered,
                            summary.videos,
                            summary.scenes,
                            summary.webs,
                            summary.other,
                            summary.upserted,
                            summary.removed,
                            summary.thumbs_generated
                        );
                    }
                }
                LibraryCommand::List {
                    r#type,
                    search,
                    tag,
                    any_tag,
                    exclude_tag,
                    orientation,
                    json,
                } => {
                    let orientations = match orientation {
                        Some(o) => {
                            let parsed = vitrail_catalog::WallpaperOrientation::from_str_opt(&o)
                                .ok_or_else(|| anyhow::anyhow!("invalid orientation `{o}` (expected ultrawide|landscape|portrait|square)"))?;
                            vec![parsed]
                        }
                        None => Vec::new(),
                    };
                    let filter = CatalogFilter {
                        search,
                        wallpaper_type: parse_type_filter(&r#type)?,
                        favorites_only: false,
                        sort: CatalogSort::TitleAsc,
                        required_tags: tag,
                        any_tags: any_tag,
                        excluded_tags: exclude_tag,
                        orientations,
                        ..Default::default()
                    };
                    let entries = catalog.query(&filter)?;
                    if json {
                        println!("{}", serde_json::to_string_pretty(&entries)?);
                    } else {
                        println!("Found {} indexed wallpapers:", entries.len());
                        for e in &entries {
                            let mb = e.file_size_bytes as f64 / (1024.0 * 1024.0);
                            let dims = match (e.width, e.height) {
                                (Some(w), Some(h)) => format!("{w}x{h}"),
                                _ => "-".to_string(),
                            };
                            println!(
                                "  [{}] {:<6} {:<9} {:<11} {:>6.1} MB | {} ({})",
                                e.workshop_id.as_deref().unwrap_or(&e.id),
                                e.wallpaper_type.as_str(),
                                e.orientation.as_str(),
                                dims,
                                mb,
                                e.title,
                                e.entry_path.display()
                            );
                        }
                    }
                }
                LibraryCommand::Tags { json } => {
                    let tags = catalog.list_all_tags()?;
                    if json {
                        println!("{}", serde_json::to_string_pretty(&tags)?);
                    } else {
                        println!("Indexed tags ({} distinct):", tags.len());
                        for (name, count) in tags {
                            println!("  {count:>4}  {name}");
                        }
                    }
                }
            }
        }
        Command::Apply {
            item,
            output,
            fit,
            align_x,
            align_y,
            speed,
            muted,
            volume,
            render_scale,
            fps_limit,
            quality,
            db,
            thumbs_dir,
            transition,
            duration,
            easing,
            angle,
            origin,
            ignore_prefs,
        } => {
            let eff_fit = fit.unwrap_or_default();
            let eff_speed = speed.unwrap_or(1.0);
            let eff_video_muted = muted.unwrap_or(true);
            let eff_video_volume = volume.unwrap_or(0.7);
            let eff_scene_muted = muted.unwrap_or(false);
            let eff_scene_volume = volume.unwrap_or(1.0);

            let direct_path = PathBuf::from(&item);
            let is_html_file = direct_path.is_file()
                && direct_path
                    .extension()
                    .and_then(|e| e.to_str())
                    .map(|e| e.eq_ignore_ascii_case("html") || e.eq_ignore_ascii_case("htm"))
                    .unwrap_or(false);
            let wallpaper = if is_html_file
                || (direct_path.is_dir() && is_web_project_dir(&direct_path))
            {
                let (root_dir, entry_html) = resolve_web_wallpaper_target(&direct_path)?;
                WallpaperSpec::Web {
                    path: root_dir,
                    entry_html,
                    fit: eff_fit,
                    properties: BTreeMap::new(),
                    muted: eff_scene_muted,
                    volume: eff_scene_volume,
                }
            } else if direct_path.is_dir()
                || direct_path
                    .extension()
                    .and_then(|e| e.to_str())
                    .map(|e| e.eq_ignore_ascii_case("pkg"))
                    .unwrap_or(false)
            {
                let abs = std::fs::canonicalize(&direct_path).unwrap_or(direct_path);
                WallpaperSpec::Scene {
                    path: abs,
                    fit: eff_fit,
                    align_x,
                    align_y,
                    properties: BTreeMap::new(),
                    muted: eff_scene_muted,
                    volume: eff_scene_volume,
                }
            } else if direct_path.is_file() {
                let abs = std::fs::canonicalize(&direct_path).unwrap_or(direct_path);
                WallpaperSpec::Video {
                    path: abs,
                    fit: eff_fit,
                    align_x,
                    align_y,
                    speed: eff_speed,
                    muted: eff_video_muted,
                    volume: eff_video_volume,
                }
            } else {
                let mut catalog = open_catalog(db, thumbs_dir)?;
                let entry = match catalog.get_by_id_or_workshop(&item)? {
                    Some(e) => e,
                    None => {
                        let _ = catalog.sync_from_steam(&[])?;
                        catalog.get_by_id_or_workshop(&item)?.ok_or_else(|| {
                            anyhow::anyhow!("wallpaper '{item}' not found in local Steam catalog")
                        })?
                    }
                };
                match entry.wallpaper_type {
                    WorkshopWallpaperType::Video => {
                        if !entry.entry_path.is_file() {
                            bail!("video entry file missing: {}", entry.entry_path.display());
                        }
                        WallpaperSpec::Video {
                            path: entry.entry_path,
                            fit: eff_fit,
                            align_x,
                            align_y,
                            speed: eff_speed,
                            muted: eff_video_muted,
                            volume: eff_video_volume,
                        }
                    }
                    WorkshopWallpaperType::Scene => WallpaperSpec::Scene {
                        path: entry.root_dir,
                        fit: eff_fit,
                        align_x,
                        align_y,
                        properties: BTreeMap::new(),
                        muted: eff_scene_muted,
                        volume: eff_scene_volume,
                    },
                    WorkshopWallpaperType::Web => {
                        let entry_html = entry
                            .entry_path
                            .strip_prefix(&entry.root_dir)
                            .map(PathBuf::from)
                            .unwrap_or_else(|_| entry.entry_path.clone());
                        WallpaperSpec::Web {
                            path: entry.root_dir,
                            entry_html,
                            fit: eff_fit,
                            properties: BTreeMap::new(),
                            muted: eff_scene_muted,
                            volume: eff_scene_volume,
                        }
                    }
                    other => bail!(
                        "wallpaper '{}' ({}) is type '{}' (only Video, Scene, and Web are supported)",
                        entry.title,
                        entry.id,
                        other
                    ),
                }
            };

            let target = if output.eq_ignore_ascii_case("all") {
                OutputTarget::All
            } else {
                OutputTarget::Output(output)
            };

            let label = match &wallpaper {
                WallpaperSpec::Video { path, .. } => format!("video wallpaper: {}", path.display()),
                WallpaperSpec::Scene { path, .. } => {
                    format!("2D scene wallpaper: {}", path.display())
                }
                WallpaperSpec::Web {
                    path, entry_html, ..
                } => format!(
                    "web wallpaper: {} ({})",
                    path.display(),
                    entry_html.display()
                ),
                WallpaperSpec::Procedural { preset, .. } => format!("procedural preset: {preset}"),
            };

            let assignment = OutputAssignment {
                wallpaper,
                render_scale: render_scale.unwrap_or(1.0),
                fps_limit,
                span_region: None,
                quality_override: quality,
            };

            let transition_override =
                build_transition_override(transition, duration, easing, angle, origin);
            let prefs = SetOutputPrefsOptions {
                ignore_prefs,
                persist: !ignore_prefs,
                explicit_fit: fit.is_some(),
                explicit_volume: volume.is_some(),
                explicit_muted: muted.is_some(),
                explicit_speed: speed.is_some(),
                explicit_properties: false,
                explicit_quality: quality.is_some(),
            };
            match send_request(
                &socket,
                &Request::SetOutput {
                    target,
                    assignment,
                    transition: transition_override,
                    prefs,
                },
            )? {
                Response::Ack => println!("Applied {label}"),
                Response::Error { message } => bail!("{message}"),
                other => bail!("unexpected response: {other:?}"),
            }
        }
        Command::Clear { output } => {
            let target = if output.eq_ignore_ascii_case("all") {
                OutputTarget::All
            } else {
                OutputTarget::Output(output)
            };
            match send_request(&socket, &Request::ClearOutput { target })? {
                Response::Ack => println!("Cleared output"),
                Response::Error { message } => bail!("{message}"),
                other => bail!("unexpected response: {other:?}"),
            }
        }
        Command::Span { path, fit } => {
            let status = match send_request(&socket, &Request::GetStatus)? {
                Response::Status(s) => s,
                Response::Error { message } => bail!("{message}"),
                other => bail!("unexpected response: {other:?}"),
            };
            if status.outputs.is_empty() {
                bail!("no connected outputs reported by vitraild");
            }
            let total_w: f32 = status
                .outputs
                .iter()
                .map(|o| o.logical_size[0].max(1) as f32)
                .sum::<f32>()
                .max(1.0);
            let max_h: f32 = status
                .outputs
                .iter()
                .map(|o| o.logical_size[1].max(1) as f32)
                .fold(1.0f32, f32::max);

            let is_video = path.extension().and_then(|e| e.to_str()).is_some_and(|e| {
                matches!(
                    e.to_ascii_lowercase().as_str(),
                    "mp4" | "webm" | "mkv" | "mov" | "avi"
                )
            });
            let wallpaper = if is_video {
                WallpaperSpec::Video {
                    path: path.clone(),
                    fit,
                    align_x: 0.5,
                    align_y: 0.5,
                    speed: 1.0,
                    muted: true,
                    volume: 0.7,
                }
            } else {
                WallpaperSpec::Scene {
                    path: path.clone(),
                    fit,
                    align_x: 0.5,
                    align_y: 0.5,
                    properties: BTreeMap::new(),
                    muted: false,
                    volume: 1.0,
                }
            };

            let mut x_cursor = 0.0f32;
            for out in &status.outputs {
                let ow = out.logical_size[0].max(1) as f32;
                let oh = out.logical_size[1].max(1) as f32;
                let x0 = (x_cursor / total_w).clamp(0.0, 1.0);
                let y0 = 0.0;
                let x1 = ((x_cursor + ow) / total_w).clamp(0.0, 1.0);
                let y1 = (oh / max_h).clamp(0.0, 1.0);
                x_cursor += ow;
                let assignment = OutputAssignment {
                    wallpaper: wallpaper.clone(),
                    render_scale: 1.0,
                    fps_limit: 0,
                    span_region: Some([x0, y0, x1, y1]),
                    quality_override: None,
                };
                match send_request(
                    &socket,
                    &Request::SetOutput {
                        target: OutputTarget::Output(out.name.clone()),
                        assignment,
                        transition: None,
                        prefs: SetOutputPrefsOptions::default(),
                    },
                )? {
                    Response::Ack => println!(
                        "Spanned onto {} ([{:.2}, {:.2}, {:.2}, {:.2}])",
                        out.name, x0, y0, x1, y1
                    ),
                    Response::Error { message } => bail!("{message}"),
                    other => bail!("unexpected response: {other:?}"),
                }
            }
        }
        Command::Steam { action } => {
            steam_cmd::handle_steam_command(action, &socket)?;
        }
        Command::Playlist { action } => {
            playlist_cmd::handle_playlist_command(&socket, action)?;
        }
        Command::CompatScan { dir, json } => {
            let report = compat::run_compat_scan(dir)?;
            if json {
                println!("{}", serde_json::to_string_pretty(&report)?);
            } else {
                compat::print_compat_report(&report);
            }
        }
        Command::Rules {
            pause_fullscreen,
            pause_maximize,
            throttle_occupied_fps,
            hyprland_parallax,
            pause_on_audio,
            pause_on_battery,
            idle_timeout_secs,
        } => {
            let mut rules = match send_request(&socket, &Request::GetStatus)? {
                Response::Status(s) => s.rules,
                Response::Error { message } => bail!("{message}"),
                other => bail!("unexpected response: {other:?}"),
            };
            if let Some(v) = pause_fullscreen {
                rules.pause_on_fullscreen = v;
            }
            if let Some(v) = pause_maximize {
                rules.pause_on_maximize = v;
            }
            if let Some(v) = throttle_occupied_fps {
                rules.throttle_occupied_fps = v;
            }
            if let Some(v) = hyprland_parallax {
                rules.hyprland_background_parallax = v;
            }
            if let Some(v) = pause_on_audio {
                rules.pause_on_audio = v;
            }
            if let Some(v) = pause_on_battery {
                rules.pause_on_battery = v;
            }
            if let Some(v) = idle_timeout_secs {
                rules.idle_timeout_secs = v;
            }
            match send_request(&socket, &Request::SetRules { rules })? {
                Response::Ack => println!("Updated power and compositor rules"),
                Response::Error { message } => bail!("{message}"),
                other => bail!("unexpected response: {other:?}"),
            }
        }
        Command::Quality {
            preset,
            match_monitor,
            fbo_scale,
            effect_scale,
            max_texture_dim,
            mipmaps,
            fps_cap,
            hdr_fp16,
            bloom_tier,
            particle_density,
            free_vram_fullscreen,
            free_vram_delay,
            json,
        } => {
            let current = match send_request(&socket, &Request::GetStatus)? {
                Response::Status(s) => s.quality,
                Response::Error { message } => bail!("{message}"),
                other => bail!("unexpected response: {other:?}"),
            };

            let any_render_knob = match_monitor.is_some()
                || fbo_scale.is_some()
                || effect_scale.is_some()
                || max_texture_dim.is_some()
                || mipmaps.is_some()
                || fps_cap.is_some()
                || hdr_fp16.is_some()
                || bloom_tier.is_some()
                || particle_density.is_some();
            let any_change = preset.is_some()
                || any_render_knob
                || free_vram_fullscreen.is_some()
                || free_vram_delay.is_some();

            if !any_change {
                if json {
                    println!("{}", serde_json::to_string_pretty(&current)?);
                } else {
                    let fps_cap_label = if current.fps_cap == 0 {
                        "native".to_string()
                    } else {
                        format!("{}fps", current.fps_cap)
                    };
                    println!(
                        "quality: preset={} ({}) | match_monitor={} fbo_scale={:.2} effect_scale={:.2} max_tex={} mipmaps={} fps_cap={} hdr_fp16={} bloom_tier={} particles={:.0}% free_vram_fullscreen={}({}s)",
                        current.preset,
                        current.preset.short_summary(),
                        current.match_monitor_resolution,
                        current.fbo_scale,
                        current.effect_scale,
                        current.max_texture_dim,
                        current.mipmaps,
                        fps_cap_label,
                        current.hdr_fp16,
                        current.bloom_tier,
                        current.particle_density * 100.0,
                        current.free_vram_on_fullscreen,
                        current.free_vram_delay_secs
                    );
                }
            } else {
                let mut next = match preset {
                    Some(QualityPreset::Custom) => {
                        let mut q = current;
                        q.preset = QualityPreset::Custom;
                        q
                    }
                    Some(p) => QualityConfig::from_preset(p),
                    None => current,
                };
                if let Some(v) = match_monitor {
                    next.match_monitor_resolution = v;
                }
                if let Some(v) = fbo_scale {
                    next.fbo_scale = v;
                }
                if let Some(v) = effect_scale {
                    next.effect_scale = v;
                }
                if let Some(v) = max_texture_dim {
                    next.max_texture_dim = v;
                }
                if let Some(v) = mipmaps {
                    next.mipmaps = v;
                }
                if let Some(v) = fps_cap {
                    next.fps_cap = v;
                }
                if let Some(v) = hdr_fp16 {
                    next.hdr_fp16 = v;
                }
                if let Some(v) = bloom_tier {
                    next.bloom_tier = v;
                }
                if let Some(v) = particle_density {
                    next.particle_density = v;
                }
                if let Some(v) = free_vram_fullscreen {
                    next.free_vram_on_fullscreen = v;
                }
                if let Some(v) = free_vram_delay {
                    next.free_vram_delay_secs = v;
                }
                if any_render_knob {
                    next.preset = QualityPreset::Custom;
                }
                let next = next.sanitized();

                match send_request(
                    &socket,
                    &Request::SetQuality {
                        quality: next.clone(),
                    },
                )? {
                    Response::Ack => {
                        if json {
                            println!("{}", serde_json::to_string_pretty(&next)?);
                        } else {
                            let fps_cap_label = if next.fps_cap == 0 {
                                "native".to_string()
                            } else {
                                format!("{}fps", next.fps_cap)
                            };
                            println!(
                                "Updated quality profile: preset={} | match_monitor={} fbo_scale={:.2} effect_scale={:.2} max_tex={} mipmaps={} fps_cap={} hdr_fp16={} bloom_tier={} particles={:.0}% free_vram_fullscreen={}({}s)",
                                next.preset,
                                next.match_monitor_resolution,
                                next.fbo_scale,
                                next.effect_scale,
                                next.max_texture_dim,
                                next.mipmaps,
                                fps_cap_label,
                                next.hdr_fp16,
                                next.bloom_tier,
                                next.particle_density * 100.0,
                                next.free_vram_on_fullscreen,
                                next.free_vram_delay_secs
                            );
                        }
                    }
                    Response::Error { message } => bail!("{message}"),
                    other => bail!("unexpected response: {other:?}"),
                }
            }
        }
        Command::Matugen {
            action,
            mode,
            scheme,
            contrast,
            source,
            output,
            binary,
            config,
            source_color_index,
            on_change,
            json,
        } => {
            let status = match send_request(&socket, &Request::GetStatus)? {
                Response::Status(s) => s,
                Response::Error { message } => bail!("{message}"),
                other => bail!("unexpected response: {other:?}"),
            };

            let any_flag = mode.is_some()
                || scheme.is_some()
                || contrast.is_some()
                || source.is_some()
                || output.is_some()
                || binary.is_some()
                || config.is_some()
                || source_color_index.is_some()
                || on_change.is_some();

            let eff_action = match action {
                Some(a) => a,
                None if any_flag => MatugenAction::Set,
                None => MatugenAction::Status,
            };

            match eff_action {
                MatugenAction::Status => {
                    if json {
                        println!(
                            "{}",
                            serde_json::to_string_pretty(&serde_json::json!({
                                "config": status.matugen,
                                "runtime": status.matugen_status,
                            }))?
                        );
                    } else {
                        print_matugen_summary(&status.matugen, &status.matugen_status);
                    }
                }
                MatugenAction::Run => {
                    let before_runs = status.matugen_status.run_count;
                    let req_output = output
                        .as_deref()
                        .map(str::trim)
                        .filter(|s| !s.is_empty() && !s.eq_ignore_ascii_case("auto"))
                        .map(str::to_string);
                    match send_request(
                        &socket,
                        &Request::TriggerMatugen {
                            output: req_output,
                            force: true,
                        },
                    )? {
                        Response::Ack => {}
                        Response::Error { message } => bail!("{message}"),
                        other => bail!("unexpected response: {other:?}"),
                    }

                    // Wait briefly for the async worker to complete so CLI prints real exit status / stderr.
                    let deadline = Instant::now() + Duration::from_secs(8);
                    let mut final_status = status;
                    while Instant::now() < deadline {
                        std::thread::sleep(Duration::from_millis(60));
                        if let Ok(Response::Status(s)) = send_request(&socket, &Request::GetStatus)
                        {
                            let finished = s.matugen_status.run_count > before_runs
                                && !s.matugen_status.running;
                            final_status = s;
                            if finished {
                                break;
                            }
                        }
                    }

                    if json {
                        println!(
                            "{}",
                            serde_json::to_string_pretty(&serde_json::json!({
                                "config": final_status.matugen,
                                "runtime": final_status.matugen_status,
                            }))?
                        );
                    } else {
                        print_matugen_summary(&final_status.matugen, &final_status.matugen_status);
                    }
                    if final_status.matugen_status.last_ok == Some(false) {
                        let msg = final_status
                            .matugen_status
                            .last_error
                            .unwrap_or_else(|| "matugen execution failed".to_string());
                        bail!("{msg}");
                    }
                }
                MatugenAction::Enable | MatugenAction::Disable | MatugenAction::Set => {
                    let mut next = status.matugen;
                    if eff_action == MatugenAction::Enable {
                        next.enabled = true;
                    } else if eff_action == MatugenAction::Disable {
                        next.enabled = false;
                    }
                    if let Some(v) = mode {
                        next.mode = v;
                    }
                    if let Some(v) = scheme {
                        next.scheme = v;
                    }
                    if let Some(v) = contrast {
                        next.contrast = v;
                    }
                    if let Some(v) = source {
                        next.source = v;
                    }
                    if let Some(v) = output {
                        let trimmed = v.trim();
                        if trimmed.is_empty()
                            || trimmed.eq_ignore_ascii_case("auto")
                            || trimmed.eq_ignore_ascii_case("none")
                        {
                            next.source_output = None;
                        } else {
                            next.source_output = Some(trimmed.to_string());
                        }
                    }
                    if let Some(v) = binary {
                        let trimmed = v.trim();
                        if trimmed.is_empty()
                            || trimmed.eq_ignore_ascii_case("auto")
                            || trimmed.eq_ignore_ascii_case("none")
                        {
                            next.binary = None;
                        } else {
                            next.binary = Some(PathBuf::from(trimmed));
                        }
                    }
                    if let Some(v) = config {
                        let trimmed = v.trim();
                        if trimmed.is_empty() || trimmed.eq_ignore_ascii_case("none") {
                            next.config_path = None;
                        } else {
                            next.config_path = Some(PathBuf::from(trimmed));
                        }
                    }
                    if let Some(v) = source_color_index {
                        next.source_color_index = v;
                    }
                    if let Some(v) = on_change {
                        let trimmed = v.trim();
                        if trimmed.is_empty() || trimmed.eq_ignore_ascii_case("none") {
                            next.on_change_command = None;
                        } else {
                            next.on_change_command = Some(trimmed.to_string());
                        }
                    }
                    let next = next.sanitized();

                    match send_request(
                        &socket,
                        &Request::SetMatugen {
                            matugen: next.clone(),
                        },
                    )? {
                        Response::Ack => {
                            if json {
                                println!("{}", serde_json::to_string_pretty(&next)?);
                            } else {
                                let fresh = match send_request(&socket, &Request::GetStatus) {
                                    Ok(Response::Status(s)) => s.matugen_status,
                                    _ => status.matugen_status,
                                };
                                print_matugen_summary(&next, &fresh);
                            }
                        }
                        Response::Error { message } => bail!("{message}"),
                        other => bail!("unexpected response: {other:?}"),
                    }
                }
            }
        }
        Command::Transition { json, action } => {
            let current = match send_request(&socket, &Request::GetTransitionConfig)? {
                Response::TransitionConfig(cfg) => cfg,
                Response::Error { message } => bail!("{message}"),
                other => bail!("unexpected response: {other:?}"),
            };

            match action {
                None => {
                    if json {
                        let available: Vec<serde_json::Value> = TransitionKind::ALL
                            .iter()
                            .map(|k| {
                                serde_json::json!({
                                    "id": k.to_string(),
                                    "label": k.display_name(),
                                    "description": k.short_description(),
                                })
                            })
                            .collect();
                        println!(
                            "{}",
                            serde_json::to_string_pretty(&serde_json::json!({
                                "config": current,
                                "available": available,
                            }))?
                        );
                    } else {
                        print_transition_config(&current);
                        println!("\nAvailable transitions:");
                        for kind in TransitionKind::ALL {
                            let marker = if kind == current.kind { "*" } else { " " };
                            println!(
                                "  {marker} {:<15} {:<16} - {}",
                                kind.to_string(),
                                kind.display_name(),
                                kind.short_description()
                            );
                        }
                    }
                }
                Some(TransitionCommand::Set {
                    kind,
                    duration,
                    easing,
                    angle,
                    origin,
                    enabled,
                    json: sub_json,
                }) => {
                    let mut next = current;
                    next.kind = kind;
                    next.enabled = enabled.unwrap_or(kind != TransitionKind::None);
                    if let Some(ms) = duration {
                        next.duration_ms = ms;
                    }
                    if let Some(e) = easing {
                        next.easing = e;
                    }
                    if let Some(a) = angle {
                        next.angle_deg = a;
                    }
                    if let Some(o) = origin {
                        next.origin_mode = o;
                    }
                    let next = next.sanitized();
                    match send_request(
                        &socket,
                        &Request::SetTransitionConfig {
                            transition: next.clone(),
                        },
                    )? {
                        Response::Ack => {
                            if json || sub_json {
                                println!("{}", serde_json::to_string_pretty(&next)?);
                            } else {
                                println!("Updated transition configuration:");
                                print_transition_config(&next);
                            }
                        }
                        Response::Error { message } => bail!("{message}"),
                        other => bail!("unexpected response: {other:?}"),
                    }
                }
                Some(TransitionCommand::Preview {
                    output,
                    kind,
                    duration,
                    easing,
                    angle,
                    origin,
                }) => {
                    let target = if output.eq_ignore_ascii_case("all") {
                        OutputTarget::All
                    } else {
                        OutputTarget::Output(output)
                    };
                    let mut cfg = current;
                    if let Some(k) = kind {
                        cfg.kind = k;
                    }
                    if let Some(ms) = duration {
                        cfg.duration_ms = ms;
                    }
                    if let Some(e) = easing {
                        cfg.easing = e;
                    }
                    if let Some(a) = angle {
                        cfg.angle_deg = a;
                    }
                    if let Some(o) = origin {
                        cfg.origin_mode = o;
                    }
                    cfg.enabled = cfg.kind != TransitionKind::None;
                    let cfg = cfg.sanitized();
                    match send_request(
                        &socket,
                        &Request::PreviewTransition {
                            target,
                            transition: Some(cfg.clone()),
                        },
                    )? {
                        Response::Ack => println!(
                            "Previewed transition: {} ({}ms, {}, origin={})",
                            cfg.kind, cfg.duration_ms, cfg.easing, cfg.origin_mode
                        ),
                        Response::Error { message } => bail!("{message}"),
                        other => bail!("unexpected response: {other:?}"),
                    }
                }
                Some(TransitionCommand::Enable) => {
                    let mut next = current;
                    next.enabled = true;
                    if next.kind == TransitionKind::None {
                        next.kind = TransitionKind::VitrailPrism;
                    }
                    let next = next.sanitized();
                    match send_request(
                        &socket,
                        &Request::SetTransitionConfig {
                            transition: next.clone(),
                        },
                    )? {
                        Response::Ack => {
                            println!("Enabled transitions:");
                            print_transition_config(&next);
                        }
                        Response::Error { message } => bail!("{message}"),
                        other => bail!("unexpected response: {other:?}"),
                    }
                }
                Some(TransitionCommand::Disable) => {
                    let mut next = current;
                    next.enabled = false;
                    let next = next.sanitized();
                    match send_request(
                        &socket,
                        &Request::SetTransitionConfig {
                            transition: next.clone(),
                        },
                    )? {
                        Response::Ack => println!("Disabled wallpaper transitions (instant cut)."),
                        Response::Error { message } => bail!("{message}"),
                        other => bail!("unexpected response: {other:?}"),
                    }
                }
            }
        }
        Command::Prefs { action } => match action {
            PrefsCommand::List { json } => {
                match send_request(&socket, &Request::GetAllWallpaperPrefs)? {
                    Response::AllWallpaperPrefs(map) => {
                        if json {
                            println!("{}", serde_json::to_string_pretty(&map)?);
                        } else if map.is_empty() {
                            println!("No per-wallpaper preferences saved yet.");
                        } else {
                            println!("Saved per-wallpaper preferences ({}):", map.len());
                            for (key, prefs) in &map {
                                println!("  {key}: {}", summarize_wallpaper_prefs(prefs));
                            }
                        }
                    }
                    Response::Error { message } => bail!("{message}"),
                    other => bail!("unexpected response: {other:?}"),
                }
            }
            PrefsCommand::Show { target, json } => {
                match send_request(&socket, &Request::GetWallpaperPrefs { key: target })? {
                    Response::WallpaperPrefs { key, prefs } => {
                        if json {
                            println!(
                                "{}",
                                serde_json::to_string_pretty(&serde_json::json!({
                                    "key": key,
                                    "prefs": prefs,
                                }))?
                            );
                        } else {
                            print_wallpaper_prefs(&key, prefs.as_ref());
                        }
                    }
                    Response::Error { message } => bail!("{message}"),
                    other => bail!("unexpected response: {other:?}"),
                }
            }
            PrefsCommand::Set {
                target,
                muted,
                volume,
                fit,
                speed,
                quality,
                json,
            } => {
                if muted.is_none()
                    && volume.is_none()
                    && fit.is_none()
                    && speed.is_none()
                    && quality.is_none()
                {
                    bail!(
                        "no preference fields specified (use --muted, --volume, --fit, --speed, or --quality)"
                    );
                }
                let patch = WallpaperPrefsPatch {
                    fit: fit.map_or(PatchField::Unchanged, PatchField::Set),
                    volume: volume.map_or(PatchField::Unchanged, PatchField::Set),
                    muted: muted.map_or(PatchField::Unchanged, PatchField::Set),
                    speed: speed.map_or(PatchField::Unchanged, PatchField::Set),
                    quality: match quality {
                        None => PatchField::Unchanged,
                        Some(PrefsQualityArg::Inherit | PrefsQualityArg::Auto) => PatchField::Clear,
                        Some(PrefsQualityArg::Eco) => PatchField::Set(QualityPreset::Eco),
                        Some(PrefsQualityArg::Balanced) => PatchField::Set(QualityPreset::Balanced),
                        Some(PrefsQualityArg::High) => PatchField::Set(QualityPreset::High),
                        Some(PrefsQualityArg::Ultra) => PatchField::Set(QualityPreset::Ultra),
                    },
                    ..Default::default()
                };
                match send_request(&socket, &Request::SetWallpaperPrefs { key: target, patch })? {
                    Response::WallpaperPrefs { key, prefs } => {
                        if json {
                            println!(
                                "{}",
                                serde_json::to_string_pretty(&serde_json::json!({
                                    "key": key,
                                    "prefs": prefs,
                                }))?
                            );
                        } else {
                            println!("Updated wallpaper preferences:");
                            print_wallpaper_prefs(&key, prefs.as_ref());
                        }
                    }
                    Response::Error { message } => bail!("{message}"),
                    other => bail!("unexpected response: {other:?}"),
                }
            }
            PrefsCommand::Reset {
                target,
                properties_only,
                all: _,
                json,
            } => {
                let scope = if properties_only {
                    WallpaperPrefsResetScope::PropertiesOnly
                } else {
                    WallpaperPrefsResetScope::All
                };
                match send_request(
                    &socket,
                    &Request::ResetWallpaperPrefs { key: target, scope },
                )? {
                    Response::WallpaperPrefs { key, prefs } => {
                        if json {
                            println!(
                                "{}",
                                serde_json::to_string_pretty(&serde_json::json!({
                                    "key": key,
                                    "prefs": prefs,
                                }))?
                            );
                        } else {
                            let label = match scope {
                                WallpaperPrefsResetScope::PropertiesOnly => "properties",
                                WallpaperPrefsResetScope::All => "all live preferences",
                            };
                            println!("Reset {label} for {key}:");
                            print_wallpaper_prefs(&key, prefs.as_ref());
                        }
                    }
                    Response::Error { message } => bail!("{message}"),
                    other => bail!("unexpected response: {other:?}"),
                }
            }
        },
        Command::Pause => {
            match send_request(&socket, &Request::SetGlobalOverride { paused: Some(true) })? {
                Response::Ack => println!("Paused all outputs"),
                Response::Error { message } => bail!("{message}"),
                other => bail!("unexpected response: {other:?}"),
            }
        }
        Command::Resume => {
            match send_request(&socket, &Request::SetGlobalOverride { paused: None })? {
                Response::Ack => println!("Resumed automatic scheduling"),
                Response::Error { message } => bail!("{message}"),
                other => bail!("unexpected response: {other:?}"),
            }
        }
        Command::Reload => match send_request(&socket, &Request::ReloadConfig)? {
            Response::Ack => println!("Reloaded config"),
            Response::Error { message } => bail!("{message}"),
            other => bail!("unexpected response: {other:?}"),
        },
        Command::Shutdown => match send_request(&socket, &Request::Shutdown)? {
            Response::Ack => println!("Daemon shutting down"),
            Response::Error { message } => bail!("{message}"),
            other => bail!("unexpected response: {other:?}"),
        },
    }

    Ok(())
}

fn build_transition_override(
    kind: Option<TransitionKind>,
    duration_ms: Option<u32>,
    easing: Option<TransitionEasing>,
    angle_deg: Option<f32>,
    origin_mode: Option<TransitionOriginMode>,
) -> Option<TransitionOverride> {
    if kind.is_none()
        && duration_ms.is_none()
        && easing.is_none()
        && angle_deg.is_none()
        && origin_mode.is_none()
    {
        return None;
    }
    Some(TransitionOverride {
        kind,
        duration_ms,
        easing,
        angle_deg,
        origin_mode,
    })
}

fn summarize_wallpaper_prefs(p: &WallpaperPrefs) -> String {
    let mut parts = Vec::new();
    if let Some(fit) = p.fit {
        parts.push(format!("fit={fit}"));
    }
    if let Some(muted) = p.muted {
        parts.push(format!("muted={muted}"));
    }
    if let Some(vol) = p.volume {
        parts.push(format!("volume={:.0}%", vol * 100.0));
    }
    if let Some(spd) = p.speed {
        parts.push(format!("speed={spd:.2}x"));
    }
    if let Some(q) = p.quality {
        parts.push(format!("quality={q}"));
    }
    if !p.properties.is_empty() {
        parts.push(format!("properties={}", p.properties.len()));
    }
    if !p.presets.is_empty() {
        parts.push(format!("presets={}", p.presets.len()));
    }
    if parts.is_empty() {
        "(defaults)".to_string()
    } else {
        parts.join(", ")
    }
}

fn print_wallpaper_prefs(key: &str, prefs: Option<&WallpaperPrefs>) {
    let Some(p) = prefs else {
        println!("{key}: no saved preferences (using defaults)");
        return;
    };
    println!("{key}: {}", summarize_wallpaper_prefs(p));
    if !p.properties.is_empty() {
        println!("  properties:");
        for (k, v) in &p.properties {
            println!("    {k} = {v:?}");
        }
    }
    if !p.presets.is_empty() {
        let names: Vec<&str> = p.presets.iter().map(|pr| pr.name.as_str()).collect();
        println!("  presets: {}", names.join(", "));
    }
}

fn print_transition_config(cfg: &TransitionConfig) {
    println!(
        "transition: enabled={} kind={} ({}) duration={}ms easing={} ({}) angle={:.0}deg origin={}",
        cfg.enabled,
        cfg.kind,
        cfg.kind.display_name(),
        cfg.duration_ms,
        cfg.easing,
        cfg.easing.display_name(),
        cfg.angle_deg,
        cfg.origin_mode,
    );
}

fn print_matugen_summary(
    cfg: &vitrail_proto::MatugenConfig,
    rt: &vitrail_proto::MatugenRuntimeStatus,
) {
    let output = cfg.source_output.as_deref().unwrap_or("auto");
    let bin_label = rt.resolved_binary.as_deref().unwrap_or(if rt.binary_found {
        "found"
    } else {
        "not-found"
    });
    let last_state = if rt.running {
        "running"
    } else {
        match rt.last_ok {
            Some(true) => "ok",
            Some(false) => "error",
            None => "idle",
        }
    };
    println!(
        "matugen: enabled={} mode={} scheme={} contrast={:.2} source={} output={} color_index={} binary={} runs={} state={}",
        cfg.enabled,
        cfg.mode,
        cfg.scheme,
        cfg.contrast,
        cfg.source,
        output,
        cfg.source_color_index,
        bin_label,
        rt.run_count,
        last_state,
    );
    if let Some(cmd) = &cfg.on_change_command {
        println!("  on_change_command: {cmd}");
    }
    if let Some(src) = &rt.last_source {
        println!(
            "  last: output={} wallpaper={} source={}",
            rt.last_output.as_deref().unwrap_or("-"),
            rt.last_wallpaper_id.as_deref().unwrap_or("-"),
            src
        );
    }
    if let Some(err) = &rt.last_error {
        println!("  last_error: {err}");
    }
}

fn is_web_project_dir(dir: &std::path::Path) -> bool {
    let project_json = dir.join("project.json");
    if let Ok(raw) = std::fs::read_to_string(&project_json)
        && let Ok(val) = serde_json::from_str::<serde_json::Value>(&raw)
        && let Some(ty) = val.get("type").and_then(|v| v.as_str())
    {
        return ty.eq_ignore_ascii_case("web");
    }
    dir.join("index.html").is_file() && !dir.join("scene.pkg").is_file()
}

fn resolve_web_wallpaper_target(input: &std::path::Path) -> Result<(PathBuf, PathBuf)> {
    let abs = std::fs::canonicalize(input).unwrap_or_else(|_| input.to_path_buf());
    if !abs.exists() {
        bail!("web wallpaper path does not exist: {}", abs.display());
    }
    if abs.is_file() {
        let root = abs
            .parent()
            .ok_or_else(|| anyhow::anyhow!("web entry file has no parent directory"))?
            .to_path_buf();
        let entry = PathBuf::from(
            abs.file_name()
                .ok_or_else(|| anyhow::anyhow!("invalid web entry filename"))?,
        );
        return Ok((root, entry));
    }

    let project_json = abs.join("project.json");
    if let Ok(raw) = std::fs::read_to_string(&project_json)
        && let Ok(val) = serde_json::from_str::<serde_json::Value>(&raw)
        && let Some(file) = val.get("file").and_then(|v| v.as_str())
        && !file.trim().is_empty()
    {
        return Ok((abs, PathBuf::from(file.trim())));
    }
    if abs.join("index.html").is_file() {
        return Ok((abs, PathBuf::from("index.html")));
    }
    bail!(
        "web wallpaper directory {} contains neither project.json nor index.html",
        abs.display()
    )
}
