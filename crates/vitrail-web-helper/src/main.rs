mod bridge;
mod ffi;
mod http_server;

use anyhow::{Context, Result};
use bridge::{
    HelperCommand, HelperEvent, WE_PRELOAD_JS, build_apply_general_js, build_apply_properties_js,
    build_push_audio_fft_js, build_set_audio_js, build_set_cursor_js, build_set_fit_js,
    build_set_paused_js,
};
use clap::Parser;
use ffi::*;
use http_server::LoopbackHttpServer;
use parking_lot::Mutex;
use std::collections::VecDeque;
use std::ffi::{CStr, CString, c_int, c_void};
use std::io::{self, BufRead, Write};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use tracing::{debug, info, warn};
use vitrail_proto::VideoFitMode;
use x11rb::connection::Connection as _;
use x11rb::protocol::xproto::{
    AtomEnum, ConfigureWindowAux, ConnectionExt as _, PropMode, StackMode,
};
use x11rb::wrapper::ConnectionExt as _;
use x11rb::xcb_ffi::XCBConnection;

#[derive(Debug, Parser)]
#[command(
    name = "vitrail-web-helper",
    about = "On-demand WebKitGTK 6.0 Web wallpaper renderer spawned by vitraild"
)]
struct Args {
    /// Root directory of the Web wallpaper.
    #[arg(long)]
    root: PathBuf,
    /// Relative or absolute entry HTML file inside `--root`.
    #[arg(long, default_value = "index.html")]
    entry: PathBuf,
    /// Target monitor connector name (e.g. DP-1, DP-3).
    #[arg(long, default_value = "")]
    output: String,
    #[arg(long, default_value_t = 0, allow_hyphen_values = true)]
    x: i32,
    #[arg(long, default_value_t = 0, allow_hyphen_values = true)]
    y: i32,
    #[arg(long, default_value_t = 1920)]
    width: u32,
    #[arg(long, default_value_t = 1080)]
    height: u32,
    #[arg(long, default_value = "cover")]
    fit: VideoFitMode,
    #[arg(long, default_value_t = false)]
    muted: bool,
    #[arg(long, default_value_t = 1.0)]
    volume: f32,
}

struct RuntimeContext {
    web_view: *mut c_void,
    window: *mut c_void,
    website_policies: *mut c_void,
    allowed_origin: String,
    commands: Arc<Mutex<VecDeque<HelperCommand>>>,
    should_quit: Arc<AtomicBool>,
    eval_in_flight: Arc<AtomicBool>,
    x11_configured: bool,
    is_layer_shell: bool,
    x: i32,
    y: i32,
    width: u32,
    height: u32,
    paused: bool,
    muted: bool,
    volume: f32,
    fit: VideoFitMode,
    last_props_js: Option<String>,
    last_general_js: Option<String>,
}

fn emit_event(event: &HelperEvent) {
    if let Ok(line) = serde_json::to_string(event) {
        let stdout = io::stdout();
        let mut lock = stdout.lock();
        let _ = writeln!(lock, "{line}");
        let _ = lock.flush();
    }
}

unsafe extern "C" fn on_eval_finished(
    object: *mut c_void,
    result: *mut c_void,
    user_data: *mut c_void,
) {
    unsafe {
        if !object.is_null() && !result.is_null() {
            let mut err: *mut c_void = std::ptr::null_mut();
            let val = webkit_web_view_evaluate_javascript_finish(object, result, &mut err);
            if !val.is_null() {
                g_object_unref(val);
            }
            if !err.is_null() {
                g_error_free(err);
            }
        }
        if !user_data.is_null() {
            let flag = Arc::from_raw(user_data as *const AtomicBool);
            flag.store(false, Ordering::Release);
        }
    }
}

fn eval_js(web_view: *mut c_void, script: &str) {
    let Ok(c_script) = CString::new(script) else {
        return;
    };
    unsafe {
        webkit_web_view_evaluate_javascript(
            web_view,
            c_script.as_ptr(),
            -1,
            std::ptr::null(),
            std::ptr::null(),
            std::ptr::null_mut(),
            on_eval_finished as *const () as *mut c_void,
            std::ptr::null_mut(),
        );
    }
}

fn eval_js_backpressured(web_view: *mut c_void, script: &str, in_flight: &Arc<AtomicBool>) {
    if in_flight
        .compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire)
        .is_err()
    {
        return;
    }
    let Ok(c_script) = CString::new(script) else {
        in_flight.store(false, Ordering::Release);
        return;
    };
    let flag_ptr = Arc::into_raw(Arc::clone(in_flight)) as *mut c_void;
    unsafe {
        webkit_web_view_evaluate_javascript(
            web_view,
            c_script.as_ptr(),
            -1,
            std::ptr::null(),
            std::ptr::null(),
            std::ptr::null_mut(),
            on_eval_finished as *const () as *mut c_void,
            flag_ptr,
        );
    }
}

unsafe extern "C" fn on_script_message(
    _manager: *mut c_void,
    value: *mut c_void,
    _user_data: *mut c_void,
) {
    if value.is_null() {
        return;
    }
    unsafe {
        let raw_ptr = jsc_value_to_string(value);
        if raw_ptr.is_null() {
            return;
        }
        let text = CStr::from_ptr(raw_ptr).to_string_lossy().into_owned();
        g_free(raw_ptr.cast());
        if let Ok(evt) = serde_json::from_str::<HelperEvent>(&text) {
            emit_event(&evt);
        }
    }
}

unsafe extern "C" fn on_permission_request(
    _web_view: *mut c_void,
    request: *mut c_void,
    _user_data: *mut c_void,
) -> GBoolean {
    if !request.is_null() {
        unsafe { webkit_permission_request_deny(request) };
    }
    G_TRUE
}

unsafe extern "C" fn on_decide_policy(
    _web_view: *mut c_void,
    decision: *mut c_void,
    decision_type: c_int,
    user_data: *mut c_void,
) -> GBoolean {
    if decision.is_null() || user_data.is_null() {
        return G_FALSE;
    }
    unsafe {
        let ctx = &*(user_data as *const RuntimeContext);
        match decision_type {
            WEBKIT_POLICY_DECISION_TYPE_NEW_WINDOW_ACTION => {
                webkit_policy_decision_ignore(decision);
                G_TRUE
            }
            WEBKIT_POLICY_DECISION_TYPE_NAVIGATION_ACTION => {
                let action = webkit_navigation_policy_decision_get_navigation_action(decision);
                let req = if !action.is_null() {
                    webkit_navigation_action_get_request(action)
                } else {
                    std::ptr::null_mut()
                };
                let uri_ptr = if !req.is_null() {
                    webkit_uri_request_get_uri(req)
                } else {
                    std::ptr::null()
                };
                let allowed = if !uri_ptr.is_null() {
                    let uri = CStr::from_ptr(uri_ptr).to_string_lossy();
                    uri.starts_with(&ctx.allowed_origin)
                        || uri.starts_with("blob:")
                        || uri.starts_with("data:")
                        || uri.starts_with("about:")
                } else {
                    false
                };
                if allowed {
                    if !ctx.website_policies.is_null() {
                        webkit_policy_decision_use_with_policies(decision, ctx.website_policies);
                    } else {
                        webkit_policy_decision_use(decision);
                    }
                } else {
                    debug!("blocked external navigation from Web wallpaper");
                    webkit_policy_decision_ignore(decision);
                }
                G_TRUE
            }
            _ => G_FALSE,
        }
    }
}

unsafe extern "C" fn on_load_changed(
    web_view: *mut c_void,
    load_event: c_int,
    user_data: *mut c_void,
) {
    if load_event != WEBKIT_LOAD_FINISHED || user_data.is_null() {
        return;
    }
    unsafe {
        let ctx = &*(user_data as *const RuntimeContext);
        eval_js(web_view, &build_set_fit_js(ctx.fit));
        eval_js(web_view, &build_set_audio_js(ctx.muted, ctx.volume));
        if let Some(ref general_js) = ctx.last_general_js {
            eval_js(web_view, general_js);
        }
        if let Some(ref props_js) = ctx.last_props_js {
            eval_js(web_view, props_js);
        }
        eval_js(web_view, &build_set_paused_js(ctx.paused));
        webkit_web_view_set_is_muted(
            web_view,
            if ctx.muted || ctx.paused {
                G_TRUE
            } else {
                G_FALSE
            },
        );
        emit_event(&HelperEvent::Ready);
    }
}

unsafe extern "C" fn on_tick(user_data: *mut c_void) -> GBoolean {
    if user_data.is_null() {
        return G_FALSE;
    }
    unsafe {
        let ctx = &mut *(user_data as *mut RuntimeContext);

        // Configure X11 desktop hints once the GdkX11Surface is realized.
        if !ctx.is_layer_shell && !ctx.x11_configured {
            let surface = gtk_native_get_surface(ctx.window);
            if !surface.is_null()
                && g_type_check_instance_is_a(surface, gdk_x11_surface_get_type()) != 0
            {
                let xid = gdk_x11_surface_get_xid(surface) as u32;
                if xid != 0 {
                    if let Err(err) =
                        apply_x11_desktop_hints(xid, ctx.x, ctx.y, ctx.width, ctx.height)
                    {
                        warn!(%err, xid, "failed applying X11 desktop hints to web helper");
                    }
                    ctx.x11_configured = true;
                }
            }
        }

        let batch: Vec<HelperCommand> = {
            let mut q = ctx.commands.lock();
            q.drain(..).collect()
        };

        let mut latest_fft: Option<Vec<f32>> = None;
        let mut latest_cursor: Option<(f32, f32)> = None;

        for cmd in batch {
            match cmd {
                HelperCommand::Props { properties } => {
                    let js = build_apply_properties_js(&properties);
                    eval_js(ctx.web_view, &js);
                    ctx.last_props_js = Some(js);
                }
                HelperCommand::General { fps } => {
                    let js = build_apply_general_js(fps);
                    eval_js(ctx.web_view, &js);
                    ctx.last_general_js = Some(js);
                }
                HelperCommand::Pause { paused } => {
                    ctx.paused = paused;
                    webkit_web_view_set_is_muted(
                        ctx.web_view,
                        if ctx.muted || ctx.paused {
                            G_TRUE
                        } else {
                            G_FALSE
                        },
                    );
                    eval_js(ctx.web_view, &build_set_paused_js(paused));
                }
                HelperCommand::AudioCfg { muted, volume } => {
                    ctx.muted = muted;
                    ctx.volume = volume.clamp(0.0, 1.0);
                    webkit_web_view_set_is_muted(
                        ctx.web_view,
                        if ctx.muted || ctx.paused {
                            G_TRUE
                        } else {
                            G_FALSE
                        },
                    );
                    eval_js(ctx.web_view, &build_set_audio_js(ctx.muted, ctx.volume));
                }
                HelperCommand::Fit { fit } => {
                    ctx.fit = fit;
                    eval_js(ctx.web_view, &build_set_fit_js(fit));
                }
                HelperCommand::AudioFft { bins } => {
                    latest_fft = Some(bins);
                }
                HelperCommand::Cursor { u, v } => {
                    latest_cursor = Some((u, v));
                }
                HelperCommand::Quit => {
                    ctx.should_quit.store(true, Ordering::Release);
                    return G_FALSE;
                }
            }
        }

        if !ctx.paused {
            if let Some(bins) = latest_fft {
                eval_js_backpressured(
                    ctx.web_view,
                    &build_push_audio_fft_js(&bins),
                    &ctx.eval_in_flight,
                );
            }
            if let Some((u, v)) = latest_cursor {
                eval_js_backpressured(
                    ctx.web_view,
                    &build_set_cursor_js(u, v),
                    &ctx.eval_in_flight,
                );
            }
        }

        if ctx.should_quit.load(Ordering::Acquire) {
            return G_FALSE;
        }
    }
    G_TRUE
}

fn find_gdk_monitor_by_connector(target_connector: &str) -> *mut c_void {
    if target_connector.is_empty() {
        return std::ptr::null_mut();
    }
    unsafe {
        let display = gdk_display_get_default();
        if display.is_null() {
            return std::ptr::null_mut();
        }
        let monitors = gdk_display_get_monitors(display);
        if monitors.is_null() {
            return std::ptr::null_mut();
        }
        let count = g_list_model_get_n_items(monitors);
        for i in 0..count {
            let mon = g_list_model_get_item(monitors, i);
            if mon.is_null() {
                continue;
            }
            let conn_ptr = gdk_monitor_get_connector(mon);
            let matched = if !conn_ptr.is_null() {
                CStr::from_ptr(conn_ptr).to_string_lossy() == target_connector
            } else {
                false
            };
            if matched {
                return mon;
            }
            g_object_unref(mon);
        }
    }
    std::ptr::null_mut()
}

fn apply_x11_desktop_hints(window: u32, x: i32, y: i32, width: u32, height: u32) -> Result<()> {
    let (conn, _) = XCBConnection::connect(None)?;
    let intern = |name: &[u8]| -> Result<u32> { Ok(conn.intern_atom(false, name)?.reply()?.atom) };
    let wm_type = intern(b"_NET_WM_WINDOW_TYPE")?;
    let wm_type_desktop = intern(b"_NET_WM_WINDOW_TYPE_DESKTOP")?;
    let wm_state = intern(b"_NET_WM_STATE")?;
    let below = intern(b"_NET_WM_STATE_BELOW")?;
    let sticky = intern(b"_NET_WM_STATE_STICKY")?;
    let skip_taskbar = intern(b"_NET_WM_STATE_SKIP_TASKBAR")?;
    let skip_pager = intern(b"_NET_WM_STATE_SKIP_PAGER")?;
    let wm_desktop = intern(b"_NET_WM_DESKTOP")?;

    conn.change_property32(
        PropMode::REPLACE,
        window,
        wm_type,
        AtomEnum::ATOM,
        &[wm_type_desktop],
    )?;
    conn.change_property32(
        PropMode::REPLACE,
        window,
        wm_state,
        AtomEnum::ATOM,
        &[below, sticky, skip_taskbar, skip_pager],
    )?;
    conn.change_property32(
        PropMode::REPLACE,
        window,
        wm_desktop,
        AtomEnum::CARDINAL,
        &[0xFFFF_FFFF],
    )?;
    conn.configure_window(
        window,
        &ConfigureWindowAux::new()
            .x(x)
            .y(y)
            .width(width.max(1))
            .height(height.max(1))
            .stack_mode(StackMode::BELOW),
    )?;
    conn.flush()?;
    Ok(())
}

fn resolve_relative_entry(root: &Path, entry: &Path) -> PathBuf {
    let canon_root = std::fs::canonicalize(root).unwrap_or_else(|_| root.to_path_buf());
    if entry.is_absolute()
        && let Ok(canon_entry) = std::fs::canonicalize(entry)
        && let Ok(rel) = canon_entry.strip_prefix(&canon_root)
    {
        return rel.to_path_buf();
    }
    entry.to_path_buf()
}

fn install_parent_death_signal() {
    #[cfg(target_os = "linux")]
    unsafe {
        let _ = libc::prctl(libc::PR_SET_PDEATHSIG, libc::SIGTERM);
        if libc::getppid() == 1 {
            std::process::exit(0);
        }
    }
}

fn main() -> Result<()> {
    tracing_subscriber::fmt()
        .with_writer(io::stderr)
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_default_env()
                .unwrap_or_else(|_| tracing_subscriber::EnvFilter::new("warn")),
        )
        .init();

    let args = Args::parse();
    install_parent_death_signal();

    let server = LoopbackHttpServer::start(&args.root)?;
    let rel_entry = resolve_relative_entry(&args.root, &args.entry);
    let target_url = server.entry_url(&rel_entry);
    let allowed_origin = format!("{}/", server.origin());

    let commands: Arc<Mutex<VecDeque<HelperCommand>>> = Arc::new(Mutex::new(VecDeque::new()));
    let should_quit = Arc::new(AtomicBool::new(false));

    // Background stdin JSON-lines reader thread so GTK main loop never blocks on pipes.
    {
        let q = Arc::clone(&commands);
        let quit = Arc::clone(&should_quit);
        std::thread::Builder::new()
            .name("vitrail-web-stdin".to_string())
            .spawn(move || {
                let stdin = io::stdin();
                let mut reader = io::BufReader::new(stdin.lock());
                let mut line = String::new();
                loop {
                    line.clear();
                    match reader.read_line(&mut line) {
                        Ok(0) => {
                            quit.store(true, Ordering::Release);
                            break;
                        }
                        Ok(_) => {
                            let trimmed = line.trim();
                            if trimmed.is_empty() {
                                continue;
                            }
                            if let Ok(cmd) = serde_json::from_str::<HelperCommand>(trimmed) {
                                let is_quit = matches!(cmd, HelperCommand::Quit);
                                q.lock().push_back(cmd);
                                if is_quit {
                                    quit.store(true, Ordering::Release);
                                    break;
                                }
                            }
                        }
                        Err(_) => {
                            quit.store(true, Ordering::Release);
                            break;
                        }
                    }
                }
            })
            .context("spawning stdin reader thread")?;
    }

    unsafe {
        if gtk_init_check() == G_FALSE {
            emit_event(&HelperEvent::Error {
                message: "GTK4 display initialization failed".to_string(),
            });
            anyhow::bail!("gtk_init_check failed");
        }

        let is_layer_shell = gtk_layer_is_supported() != G_FALSE;
        let window = gtk_window_new();
        let title = CString::new(format!("vitrail-web-{}", args.output))?;
        gtk_window_set_title(window, title.as_ptr());
        gtk_window_set_decorated(window, G_FALSE);

        let mut matched_monitor: *mut c_void = std::ptr::null_mut();
        if is_layer_shell {
            gtk_layer_init_for_window(window);
            let ns = CString::new("vitrail-web")?;
            gtk_layer_set_namespace(window, ns.as_ptr());
            // Use LAYER_BOTTOM (still strictly below all normal tiled/floating windows and bars)
            // so interactive Web wallpapers sit cleanly above static background layers and reliably
            // receive native Wayland mouse clicks on Hyprland, Sway, Niri, KDE, and COSMIC.
            gtk_layer_set_layer(window, GTK_LAYER_SHELL_LAYER_BOTTOM);
            gtk_layer_set_exclusive_zone(window, -1);
            gtk_layer_set_keyboard_mode(window, GTK_LAYER_SHELL_KEYBOARD_MODE_NONE);
            gtk_layer_set_respect_close(window, G_FALSE);
            gtk_layer_set_anchor(window, GTK_LAYER_SHELL_EDGE_LEFT, G_TRUE);
            gtk_layer_set_anchor(window, GTK_LAYER_SHELL_EDGE_RIGHT, G_TRUE);
            gtk_layer_set_anchor(window, GTK_LAYER_SHELL_EDGE_TOP, G_TRUE);
            gtk_layer_set_anchor(window, GTK_LAYER_SHELL_EDGE_BOTTOM, G_TRUE);

            matched_monitor = find_gdk_monitor_by_connector(&args.output);
            if !matched_monitor.is_null() {
                gtk_layer_set_monitor(window, matched_monitor);
            }
        } else {
            gtk_window_set_default_size(
                window,
                args.width.max(1) as c_int,
                args.height.max(1) as c_int,
            );
            gtk_widget_set_size_request(
                window,
                args.width.max(1) as c_int,
                args.height.max(1) as c_int,
            );
        }

        let settings = webkit_settings_new();
        webkit_settings_set_enable_webgl(settings, G_TRUE);
        webkit_settings_set_enable_webaudio(settings, G_TRUE);
        webkit_settings_set_media_playback_requires_user_gesture(settings, G_FALSE);
        webkit_settings_set_media_playback_allows_inline(settings, G_TRUE);
        webkit_settings_set_enable_developer_extras(settings, G_FALSE);
        webkit_settings_set_allow_modal_dialogs(settings, G_FALSE);
        webkit_settings_set_javascript_can_open_windows_automatically(settings, G_FALSE);
        webkit_settings_set_hardware_acceleration_policy(
            settings,
            WEBKIT_HARDWARE_ACCELERATION_POLICY_ALWAYS,
        );

        let web_view = webkit_web_view_new();
        webkit_web_view_set_settings(web_view, settings);
        g_object_unref(settings);

        let bg = GdkRgba {
            red: 0.039,
            green: 0.043,
            blue: 0.055,
            alpha: 1.0,
        };
        webkit_web_view_set_background_color(web_view, &bg);
        webkit_web_view_set_is_muted(web_view, if args.muted { G_TRUE } else { G_FALSE });
        webkit_web_view_set_camera_capture_state(web_view, WEBKIT_MEDIA_CAPTURE_STATE_NONE);
        webkit_web_view_set_microphone_capture_state(web_view, WEBKIT_MEDIA_CAPTURE_STATE_NONE);
        webkit_web_view_set_display_capture_state(web_view, WEBKIT_MEDIA_CAPTURE_STATE_NONE);

        let ucm = webkit_web_view_get_user_content_manager(web_view);
        let msg_sig = CString::new("script-message-received::vitrailHost")?;
        let msg_name = CString::new("vitrailHost")?;
        g_signal_connect_data(
            ucm,
            msg_sig.as_ptr(),
            std::mem::transmute::<
                unsafe extern "C" fn(*mut c_void, *mut c_void, *mut c_void),
                GCallback,
            >(on_script_message),
            std::ptr::null_mut(),
            std::ptr::null_mut(),
            0,
        );
        webkit_user_content_manager_register_script_message_handler(
            ucm,
            msg_name.as_ptr(),
            std::ptr::null(),
        );

        let preload_c = CString::new(WE_PRELOAD_JS)?;
        let user_script = webkit_user_script_new(
            preload_c.as_ptr(),
            WEBKIT_USER_CONTENT_INJECT_ALL_FRAMES,
            WEBKIT_USER_SCRIPT_INJECT_AT_DOCUMENT_START,
            std::ptr::null(),
            std::ptr::null(),
        );
        webkit_user_content_manager_add_script(ucm, user_script);
        webkit_user_script_unref(user_script);

        let autoplay_prop = CString::new("autoplay")?;
        let website_policies = webkit_website_policies_new_with_policies(
            autoplay_prop.as_ptr(),
            WEBKIT_AUTOPLAY_ALLOW,
            std::ptr::null::<c_void>(),
        );

        let ctx = Box::new(RuntimeContext {
            web_view,
            window,
            website_policies,
            allowed_origin,
            commands: Arc::clone(&commands),
            should_quit: Arc::clone(&should_quit),
            eval_in_flight: Arc::new(AtomicBool::new(false)),
            x11_configured: false,
            is_layer_shell,
            x: args.x,
            y: args.y,
            width: args.width,
            height: args.height,
            paused: false,
            muted: args.muted,
            volume: args.volume.clamp(0.0, 1.0),
            fit: args.fit,
            last_props_js: None,
            last_general_js: None,
        });
        let ctx_ptr = Box::into_raw(ctx);

        let perm_sig = CString::new("permission-request")?;
        g_signal_connect_data(
            web_view,
            perm_sig.as_ptr(),
            std::mem::transmute::<
                unsafe extern "C" fn(*mut c_void, *mut c_void, *mut c_void) -> GBoolean,
                GCallback,
            >(on_permission_request),
            std::ptr::null_mut(),
            std::ptr::null_mut(),
            0,
        );

        let policy_sig = CString::new("decide-policy")?;
        g_signal_connect_data(
            web_view,
            policy_sig.as_ptr(),
            std::mem::transmute::<
                unsafe extern "C" fn(*mut c_void, *mut c_void, c_int, *mut c_void) -> GBoolean,
                GCallback,
            >(on_decide_policy),
            ctx_ptr.cast(),
            std::ptr::null_mut(),
            0,
        );

        let load_sig = CString::new("load-changed")?;
        g_signal_connect_data(
            web_view,
            load_sig.as_ptr(),
            std::mem::transmute::<unsafe extern "C" fn(*mut c_void, c_int, *mut c_void), GCallback>(
                on_load_changed,
            ),
            ctx_ptr.cast(),
            std::ptr::null_mut(),
            0,
        );

        gtk_window_set_child(window, web_view);
        gtk_window_present(window);

        let uri_c = CString::new(target_url.as_str())?;
        webkit_web_view_load_uri(web_view, uri_c.as_ptr());

        info!(
            output = %args.output,
            url = %target_url,
            layer_shell = is_layer_shell,
            "vitrail-web-helper initialized"
        );

        g_timeout_add(16, on_tick, ctx_ptr.cast());

        while !should_quit.load(Ordering::Acquire) {
            g_main_context_iteration(std::ptr::null_mut(), G_TRUE);
        }

        gtk_window_destroy(window);
        if !website_policies.is_null() {
            g_object_unref(website_policies);
        }
        if !matched_monitor.is_null() {
            g_object_unref(matched_monitor);
        }
        drop(Box::from_raw(ctx_ptr));
    }

    drop(server);
    Ok(())
}
