//! Keep the prewarmed panel responsive. Only the main WebView opts into
//! WebView2's lower memory target while hidden. Never suspend JavaScript.
use webview2_com::Microsoft::Web::WebView2::Win32::{
    COREWEBVIEW2_MEMORY_USAGE_TARGET_LEVEL as Level,
    COREWEBVIEW2_MEMORY_USAGE_TARGET_LEVEL_LOW as LOW,
    COREWEBVIEW2_MEMORY_USAGE_TARGET_LEVEL_NORMAL as NORMAL, ICoreWebView2_19,
};
use windows_core::Interface;
use windows_sys::Win32::UI::WindowsAndMessaging::{IsWindow, IsWindowVisible};

fn target(label: &str, visible: Option<bool>) -> Option<Level> {
    if label != "main" {
        return None;
    }
    visible.map(|shown| if shown { NORMAL } else { LOW })
}

fn diagnostic(stage: &'static str) {
    use std::io::Write;
    // At most one line per process. No HWND, URL or clipboard data.
    static FIRST_FAILURE: std::sync::Once = std::sync::Once::new();
    FIRST_FAILURE.call_once(|| {
        let _ = writeln!(std::io::stderr(), "pinfeather: WebView2 memory hint unavailable ({stage})");
    });
}

pub(crate) fn sync(window: &tauri::WebviewWindow) {
    let label = window.label().to_owned();
    // Dispatch and interface discovery can fail during shutdown or on older
    // runtimes. This hint must never change the outcome of a close or wake.
    let dispatched = window.with_webview(move |view| {
        // SAFETY: the controller and its HWND are used only on their UI
        // thread. Recheck visibility here, not when the callback was queued.
        unsafe {
            let controller = view.controller();
            let mut hwnd = Default::default();
            if controller.ParentWindow(&mut hwnd).is_err() {
                return diagnostic("window");
            }
            let visible = (IsWindow(hwnd.0) != 0).then(|| IsWindowVisible(hwnd.0) != 0);
            let Some(level) = target(&label, visible) else { return };
            let Ok(core) = controller.CoreWebView2().and_then(|v| v.cast::<ICoreWebView2_19>()) else {
                return diagnostic("interface");
            };
            if core.SetMemoryUsageTargetLevel(level).is_err() {
                diagnostic("set");
            }
        }
    });
    if dispatched.is_err() {
        diagnostic("dispatch");
    }
}

#[test]
fn memory_target_tracks_main_visibility_only() {
    assert_eq!(target("main", Some(false)), Some(LOW));
    assert_eq!(target("main", Some(true)), Some(NORMAL));
    assert_eq!(target("main", None), None);
    for shown in [true, false] {
        assert_eq!(target("quick-panel", Some(shown)), None);
    }
}
