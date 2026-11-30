use super::{WakeStatus, WakeTicket};
use crate::measurement::{self, NativeState};

pub(crate) trait MainWindow {
    fn unminimize(&self) -> bool;
    fn show(&self) -> bool;
    fn set_focus(&self) -> bool;
    fn state(&self) -> Option<NativeState>;
}

impl MainWindow for tauri::WebviewWindow {
    fn unminimize(&self) -> bool {
        self.unminimize().is_ok()
    }

    fn show(&self) -> bool {
        self.show().is_ok()
    }

    fn set_focus(&self) -> bool {
        self.set_focus().is_ok()
    }

    fn state(&self) -> Option<NativeState> {
        measurement::native_state(self).ok()
    }
}

pub(crate) fn activate(ticket: &WakeTicket, window: &dyn MainWindow) -> WakeStatus {
    use WakeStatus::*;
    for step in [MainWindow::unminimize, MainWindow::show] {
        if !ticket.live() {
            return Expired;
        }
        if !step(window) {
            return WindowUnavailable;
        }
    }
    if !ticket.live() {
        return Expired;
    }
    let focus_requested = window.set_focus();
    if !ticket.live() {
        return Expired;
    }
    match window.state() {
        Some(state) if state.exists && state.visible && !state.minimized => {
            if !state.focused {
                VisibleUnfocused
            } else if focus_requested {
                Activated
            } else {
                WindowUnavailable
            }
        }
        _ => WindowUnavailable,
    }
}
