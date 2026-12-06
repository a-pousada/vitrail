#![allow(dead_code)]

use std::ffi::{c_char, c_int, c_uint, c_ulong, c_void};

pub type GBoolean = c_int;
pub type GType = usize;
pub type GSize = usize;
pub type GSourceFunc = unsafe extern "C" fn(user_data: *mut c_void) -> GBoolean;
pub type GCallback = unsafe extern "C" fn();

pub const G_FALSE: GBoolean = 0;
pub const G_TRUE: GBoolean = 1;

pub const GTK_LAYER_SHELL_LAYER_BACKGROUND: c_int = 0;
pub const GTK_LAYER_SHELL_LAYER_BOTTOM: c_int = 1;
pub const GTK_LAYER_SHELL_EDGE_LEFT: c_int = 0;
pub const GTK_LAYER_SHELL_EDGE_RIGHT: c_int = 1;
pub const GTK_LAYER_SHELL_EDGE_TOP: c_int = 2;
pub const GTK_LAYER_SHELL_EDGE_BOTTOM: c_int = 3;
pub const GTK_LAYER_SHELL_KEYBOARD_MODE_NONE: c_int = 0;

pub const WEBKIT_HARDWARE_ACCELERATION_POLICY_ALWAYS: c_int = 0;
pub const WEBKIT_USER_CONTENT_INJECT_ALL_FRAMES: c_int = 0;
pub const WEBKIT_USER_SCRIPT_INJECT_AT_DOCUMENT_START: c_int = 0;
pub const WEBKIT_MEDIA_CAPTURE_STATE_NONE: c_int = 0;
pub const WEBKIT_POLICY_DECISION_TYPE_NAVIGATION_ACTION: c_int = 0;
pub const WEBKIT_POLICY_DECISION_TYPE_NEW_WINDOW_ACTION: c_int = 1;
pub const WEBKIT_LOAD_FINISHED: c_int = 3;
pub const WEBKIT_AUTOPLAY_ALLOW: c_int = 0;

#[repr(C)]
#[derive(Debug, Clone, Copy)]
pub struct GdkRgba {
    pub red: f32,
    pub green: f32,
    pub blue: f32,
    pub alpha: f32,
}

unsafe extern "C" {
    // GLib / GObject / GIO
    pub fn g_main_context_iteration(context: *mut c_void, may_block: GBoolean) -> GBoolean;
    pub fn g_timeout_add(interval_ms: c_uint, function: GSourceFunc, data: *mut c_void) -> c_uint;
    pub fn g_signal_connect_data(
        instance: *mut c_void,
        detailed_signal: *const c_char,
        c_handler: GCallback,
        data: *mut c_void,
        destroy_data: *mut c_void,
        connect_flags: c_int,
    ) -> c_ulong;
    pub fn g_object_unref(object: *mut c_void);
    pub fn g_free(mem: *mut c_void);
    pub fn g_error_free(error: *mut c_void);
    pub fn g_type_check_instance_is_a(instance: *mut c_void, iface_type: GType) -> GBoolean;
    pub fn g_list_model_get_n_items(list: *mut c_void) -> c_uint;
    pub fn g_list_model_get_item(list: *mut c_void, position: c_uint) -> *mut c_void;

    // GTK4 / GDK4
    pub fn gtk_init_check() -> GBoolean;
    pub fn gdk_display_get_default() -> *mut c_void;
    pub fn gdk_display_get_monitors(display: *mut c_void) -> *mut c_void;
    pub fn gdk_monitor_get_connector(monitor: *mut c_void) -> *const c_char;
    pub fn gtk_window_new() -> *mut c_void;
    pub fn gtk_window_set_title(window: *mut c_void, title: *const c_char);
    pub fn gtk_window_set_decorated(window: *mut c_void, setting: GBoolean);
    pub fn gtk_window_set_default_size(window: *mut c_void, width: c_int, height: c_int);
    pub fn gtk_window_set_child(window: *mut c_void, child: *mut c_void);
    pub fn gtk_widget_set_size_request(widget: *mut c_void, width: c_int, height: c_int);
    pub fn gtk_window_present(window: *mut c_void);
    pub fn gtk_window_destroy(window: *mut c_void);
    pub fn gtk_native_get_surface(native: *mut c_void) -> *mut c_void;

    // GDK4 X11 interop (linked inside libgtk-4)
    pub fn gdk_x11_surface_get_type() -> GType;
    pub fn gdk_x11_surface_get_xid(surface: *mut c_void) -> c_ulong;

    // gtk4-layer-shell
    pub fn gtk_layer_is_supported() -> GBoolean;
    pub fn gtk_layer_init_for_window(window: *mut c_void);
    pub fn gtk_layer_set_layer(window: *mut c_void, layer: c_int);
    pub fn gtk_layer_set_monitor(window: *mut c_void, monitor: *mut c_void);
    pub fn gtk_layer_set_namespace(window: *mut c_void, name_space: *const c_char);
    pub fn gtk_layer_set_anchor(window: *mut c_void, edge: c_int, anchor_to_edge: GBoolean);
    pub fn gtk_layer_set_exclusive_zone(window: *mut c_void, exclusive_zone: c_int);
    pub fn gtk_layer_set_keyboard_mode(window: *mut c_void, mode: c_int);
    pub fn gtk_layer_set_respect_close(window: *mut c_void, respect_close: GBoolean);

    // WebKitGTK 6.0 & JavaScriptCore 6.0
    pub fn webkit_settings_new() -> *mut c_void;
    pub fn webkit_settings_set_enable_webgl(settings: *mut c_void, enabled: GBoolean);
    pub fn webkit_settings_set_enable_webaudio(settings: *mut c_void, enabled: GBoolean);
    pub fn webkit_settings_set_media_playback_requires_user_gesture(
        settings: *mut c_void,
        enabled: GBoolean,
    );
    pub fn webkit_settings_set_media_playback_allows_inline(
        settings: *mut c_void,
        enabled: GBoolean,
    );
    pub fn webkit_settings_set_enable_developer_extras(settings: *mut c_void, enabled: GBoolean);
    pub fn webkit_settings_set_allow_modal_dialogs(settings: *mut c_void, allowed: GBoolean);
    pub fn webkit_settings_set_javascript_can_open_windows_automatically(
        settings: *mut c_void,
        enabled: GBoolean,
    );
    pub fn webkit_settings_set_hardware_acceleration_policy(settings: *mut c_void, policy: c_int);

    pub fn webkit_web_view_new() -> *mut c_void;
    pub fn webkit_web_view_set_settings(web_view: *mut c_void, settings: *mut c_void);
    pub fn webkit_web_view_get_user_content_manager(web_view: *mut c_void) -> *mut c_void;
    pub fn webkit_web_view_set_background_color(web_view: *mut c_void, rgba: *const GdkRgba);
    pub fn webkit_web_view_set_is_muted(web_view: *mut c_void, muted: GBoolean);
    pub fn webkit_web_view_set_camera_capture_state(web_view: *mut c_void, state: c_int);
    pub fn webkit_web_view_set_microphone_capture_state(web_view: *mut c_void, state: c_int);
    pub fn webkit_web_view_set_display_capture_state(web_view: *mut c_void, state: c_int);
    pub fn webkit_web_view_load_uri(web_view: *mut c_void, uri: *const c_char);
    pub fn webkit_web_view_evaluate_javascript(
        web_view: *mut c_void,
        script: *const c_char,
        length: isize,
        world_name: *const c_char,
        source_uri: *const c_char,
        cancellable: *mut c_void,
        callback: *mut c_void,
        user_data: *mut c_void,
    );
    pub fn webkit_web_view_evaluate_javascript_finish(
        web_view: *mut c_void,
        result: *mut c_void,
        error: *mut *mut c_void,
    ) -> *mut c_void;

    pub fn webkit_user_script_new(
        source: *const c_char,
        injected_frames: c_int,
        injection_time: c_int,
        allow_list: *const *const c_char,
        block_list: *const *const c_char,
    ) -> *mut c_void;
    pub fn webkit_user_script_unref(script: *mut c_void);
    pub fn webkit_user_content_manager_add_script(manager: *mut c_void, script: *mut c_void);
    pub fn webkit_user_content_manager_register_script_message_handler(
        manager: *mut c_void,
        name: *const c_char,
        world_name: *const c_char,
    ) -> GBoolean;

    pub fn webkit_permission_request_deny(request: *mut c_void);
    pub fn webkit_policy_decision_use(decision: *mut c_void);
    pub fn webkit_policy_decision_use_with_policies(decision: *mut c_void, policies: *mut c_void);
    pub fn webkit_policy_decision_ignore(decision: *mut c_void);
    pub fn webkit_website_policies_new_with_policies(
        first_policy_name: *const c_char,
        ...
    ) -> *mut c_void;
    pub fn webkit_navigation_policy_decision_get_navigation_action(
        decision: *mut c_void,
    ) -> *mut c_void;
    pub fn webkit_navigation_action_get_request(action: *mut c_void) -> *mut c_void;
    pub fn webkit_uri_request_get_uri(request: *mut c_void) -> *const c_char;

    pub fn jsc_value_to_string(value: *mut c_void) -> *mut c_char;
}
