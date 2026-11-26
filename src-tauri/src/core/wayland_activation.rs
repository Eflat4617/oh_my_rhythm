//! Hands an xdg-activation token to GTK (GDK 3) on Wayland. The desktop gives
//! one with the click that asks for the window, and the window's next
//! activation carries it, so the compositor brings the window forward (and
//! restores it when minimized) instead of only flagging it: GNOME shows
//! "앱이 준비되었습니다" without one. The tokens come from a notification's
//! `ActivationToken` (`proactive::notifier_linux`) and from the panel's
//! `ProvideXdgActivationToken` before a tray menu click (`core::tray_linux`).
//! X11 needs none, and nothing happens there.
use std::ffi::{c_char, c_void, CStr, CString};
use tauri::AppHandle;

// GTK's display (GDK 3), already linked through Tauri's GTK.
extern "C" {
    fn gdk_display_get_default() -> *mut c_void;
    fn g_type_name_from_instance(instance: *mut c_void) -> *const c_char;
    fn gdk_wayland_display_set_startup_notification_id(
        display: *mut c_void,
        startup_id: *const c_char,
    );
}

/// Queues the token for GTK on its own thread: what the app queues there after
/// it (showing and focusing the window) carries it.
pub(crate) fn use_activation_token(app: &AppHandle, token: String) {
    let Ok(token) = CString::new(token) else {
        return;
    };
    let _ = app.run_on_main_thread(move || {
        // SAFETY: GTK's own thread. The default display lives as long as GTK,
        // and its type is checked before the Wayland-only call, which copies
        // the string.
        unsafe {
            let display = gdk_display_get_default();
            if display.is_null() {
                return;
            }
            let name = g_type_name_from_instance(display);
            if name.is_null() || CStr::from_ptr(name).to_bytes() != b"GdkWaylandDisplay" {
                return;
            }
            gdk_wayland_display_set_startup_notification_id(display, token.as_ptr());
        }
    });
}
