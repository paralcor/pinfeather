#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

fn main() {
    match pinfeather_lib::config::parse_args(std::env::args().skip(1)) {
        Ok(pinfeather_lib::config::LaunchMode::WebViewStartupGuard(handles)) => {
            if let Err(message) = pinfeather_lib::run_webview_startup_guard(handles) {
                eprintln!("pinfeather: WebView startup guard: {message}");
                std::process::exit(2);
            }
        }
        Ok(pinfeather_lib::config::LaunchMode::Worker) => {
            if let Err(message) = pinfeather_lib::clipboard::worker_entry::run() {
                eprintln!("pinfeather: {message}");
                std::process::exit(2);
            }
        }
        Ok(pinfeather_lib::config::LaunchMode::DesktopPasteObserver) => {
            if pinfeather_lib::platform::auto_paste::desktop_observer_entry().is_err(){std::process::exit(2);}
        }
        Ok(pinfeather_lib::config::LaunchMode::AutoPasteObserver) => {
            if pinfeather_lib::platform::auto_paste::observer_entry().is_err(){std::process::exit(2);}
        }
        Ok(pinfeather_lib::config::LaunchMode::AutoPasteEventDiagnostic) => {
            if pinfeather_lib::platform::auto_paste::event_diagnostic_entry().is_err(){std::process::exit(2);}
        }
        Ok(pinfeather_lib::config::LaunchMode::EditorNativeHost(args)) => {
            if !pinfeather_lib::run_editor_native_host(args) {
                std::process::exit(2);
            }
        }
        Ok(pinfeather_lib::config::LaunchMode::Host(args)) => {
            if let Err(message) = pinfeather_lib::run(args) {
                eprintln!("pinfeather: {message}");
                std::process::exit(1);
            }
        }
        Ok(pinfeather_lib::config::LaunchMode::SessionCheck(args)) => {
            if let Err(reason)=pinfeather_lib::session_check::run(args){eprintln!("pinfeather session check: {reason}");std::process::exit(2);}
        }
        Ok(pinfeather_lib::config::LaunchMode::FocusEvidence(args)) => {
            if pinfeather_lib::session_check::run_focus(args).is_err(){std::process::exit(2);}
        }
        Ok(pinfeather_lib::config::LaunchMode::FocusEvidenceChild) => {
            if let Err(failure)=pinfeather_lib::focus_evidence::child_entry(){std::process::exit(failure.exit_code());}
        }
        Err(message) => {
            eprintln!("pinfeather: {message}");
            std::process::exit(1);
        }
    }
}
