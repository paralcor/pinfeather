pub mod clipboard;
pub mod config;
pub mod contracts;
pub mod platform;
pub mod store;
mod render;
mod clean_text;
mod sharing;
mod lan;
mod export;
pub mod runtime;
pub mod host;
mod host_activation;
pub mod commands;
pub mod manual_panel;
pub mod residency;
mod main_memory;
pub mod measurement;
pub mod auto_paste;
pub mod auto_paste_host;
#[cfg(feature = "test-fixtures")]
#[doc(hidden)]
pub use auto_paste::editor::native::{connect_native_editor_fixture, paste_native_editor_fixture};
#[allow(dead_code)] // Native IME integration is not enabled by registering its contracts.
mod native_ime_contract;
mod native_ime_gate;
mod native_ime_wire;
mod native_ime_service;
pub mod session_check;
pub mod focus_evidence;
mod png_clip;
mod startup_capture;

use config::HostArgs;
mod webview_startup;
pub use webview_startup::entry as run_webview_startup_guard;

#[doc(hidden)]
pub fn run_editor_native_host(args: [String; 2]) -> bool {
    #[cfg(windows)]
    {
        auto_paste::editor::broker::windows::handoff::run(args).is_ok()
    }
    #[cfg(not(windows))]
    {
        let _ = args;
        false
    }
}

/// 导航允许范围：本地应用协议与（仅调试构建）明确的 Vite 开发源，不开放任意远程源。
/// 应用源仅接受默认端口，防止同主机其它端口的本地服务被当作应用导航目标。
fn navigation_allowed(url: &tauri::Url, allow_dev_origin: bool) -> bool {
    let scheme = url.scheme();
    let host = url.host_str();
    match (scheme, host) {
        ("tauri", Some("localhost")) => url.port().is_none(),
        ("http" | "https", Some("tauri.localhost")) => url.port().is_none(),
        ("http", Some("127.0.0.1") | Some("localhost")) => {
            allow_dev_origin && url.port() == Some(1420)
        }
        _ => false,
    }
}

#[cfg(test)]
mod tests {
    use super::navigation_allowed;

    fn allowed(url: &str, dev: bool) -> bool {
        navigation_allowed(&tauri::Url::parse(url).unwrap(), dev)
    }

    #[test]
    fn allows_local_app_origins() {
        assert!(allowed("http://tauri.localhost/index.html", false));
        assert!(allowed("https://tauri.localhost/index.html", false));
        assert!(allowed("tauri://localhost/index.html", false));
    }

    #[test]
    fn allows_dev_origin_only_in_dev() {
        assert!(allowed("http://127.0.0.1:1420/index.html", true));
        assert!(allowed("http://localhost:1420/", true));
        assert!(!allowed("http://127.0.0.1:1420/index.html", false));
    }

    #[test]
    fn rejects_remote_and_unknown_targets() {
        assert!(!allowed("https://example.com/", false));
        assert!(!allowed("https://example.com/", true));
        assert!(!allowed("http://tauri.localhost.evil.com/", false));
        assert!(!allowed("https://tauri.localhost:8443/", false));
        assert!(!allowed("http://127.0.0.1:9999/", true));
        assert!(!allowed("http://127.0.0.1.evil.com:1420/", true));
        assert!(!allowed("file:///C:/Windows/System32/calc.exe", false));
        assert!(!allowed("javascript:alert(1)", false));
    }

    #[cfg(not(debug_assertions))]
    #[test]
    fn release_context_uses_bundled_protocol() {
        assert!(!tauri::is_dev(),"release candidate requires --features tauri/custom-protocol");
        assert!(allowed("http://tauri.localhost/index.html",false));
        assert!(!allowed("http://127.0.0.1:1420/",false));
    }

    #[cfg(not(debug_assertions))]
    #[test]
    fn release_context_embeds_matching_frontend_assets() {
        let context:tauri::Context<tauri::Wry>=tauri::generate_context!();
        let assets=context.assets();
        let entry=assets.get(&tauri::utils::assets::AssetKey::from("index.html"))
            .expect("release candidate must embed index.html; a sibling dist directory is insufficient");
        let html=std::str::from_utf8(&entry).unwrap();assert!(html.contains("id=\"root\""));
        let dist=std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../dist");
        let mut scripts=0;let mut styles=0;
        for (name,_) in assets.iter(){
            if name.ends_with(".js")||name.ends_with(".css"){
                // iter exposes compressed storage; get is the serving/decompression path.
                let bytes=assets.get(&tauri::utils::assets::AssetKey::from(name.as_ref())).unwrap();
                assert!(bytes.as_ref()==std::fs::read(dist.join(name.trim_start_matches('/'))).unwrap(),"embedded resource differs: {name}");
                if name.ends_with(".js"){scripts+=1;}else{styles+=1;}
            }
        }
        assert!(scripts>0&&styles>0,"release entry requires embedded JavaScript and CSS");
        let mut entry_scripts=0;let mut entry_styles=0;
        for attribute in ["src=\"","href=\""]{
            for reference in html.split(attribute).skip(1){
                let path=reference.split('"').next().unwrap();
                assert!(path.starts_with("/assets/"),"unexpected release entry reference: {path}");
                assert!(assets.get(&tauri::utils::assets::AssetKey::from(path)).is_some(),"entry resource missing: {path}");
                if path.ends_with(".js"){entry_scripts+=1;}if path.ends_with(".css"){entry_styles+=1;}
            }
        }
        assert!(entry_scripts>0&&entry_styles>0,"release entry must reference its JavaScript and CSS");
    }
}

pub(crate) fn build_quick_panel(app:&tauri::App,profile:std::path::PathBuf,script:&str)->tauri::Result<tauri::WebviewWindow> {
    tauri::WebviewWindowBuilder::new(app,"quick-panel",tauri::WebviewUrl::App("index.html?panel=1".into()))
        .title("片羽 · 快捷面板").inner_size(620.0,560.0).visible(false).focused(false).data_directory(profile)
        .initialization_script(script).on_navigation(|url|navigation_allowed(url,cfg!(debug_assertions))).build()
}

pub fn run(args: HostArgs) -> Result<(), String> {
    match host_activation::launch(&args)? {
        host_activation::Launch::Primary(primary) => run_primary(args, primary),
        host_activation::Launch::Activated => Ok(()),
    }
}

fn run_primary(args: HostArgs, primary: host_activation::Primary) -> Result<(), String> {
    use tauri::{Manager,Emitter};
    let native_pairing = auto_paste::editor::pairing::discover(&args);
    let measurement = args.measurement.as_ref()
        .map(|args_measurement| args_measurement.open(&args.data_dir, &measurement::Qpc))
        .transpose()
        .map(|host| measurement::Measurement(host.map(std::sync::Arc::new)))
        .map_err(|error| format!("measurement: {error:?}"))?;
    let prepared = config::prepare_data_dir(primary.data_dir())?;
    let data_dir=prepared.data_dir;
    let webview_dir = prepared.webview_dir;
    let activation = primary.ready_slot();
    // Tauri owns the exit callback. Keep the election token on the entry
    // point's stack, outside the event loop's callback/cleanup lifetime.
    let (_instance, mut stop_activation) = primary.into_exit_owner();
    let webview_startup = webview_startup::Guard::arm(&webview_dir)
        .map_err(|error| format!("WebView startup guard: {error}"))?;

    let invoke: fn(tauri::ipc::Invoke<tauri::Wry>) -> bool = tauri::generate_handler![
        commands::history::history_tools_v1,commands::history::search_history_v1,
        commands::lan::lan_status_v1,commands::lan::lan_control_v1,commands::lan::lan_send_collection_v1,
        commands::lan::lan_inspect_queue_v1,commands::lan::lan_discard_blocked_v1,
        commands::materials::choose_collection_v1,commands::materials::current_collection_v1,
        commands::materials::append_panel_collection_v1,
        commands::materials::dynamic_template_v1,commands::materials::clean_text_v1,
        commands::get_automatic_cleaning_v1,commands::save_automatic_cleaning_v1,commands::preview_automatic_cleaning_v1,
        commands::copy_clip_original_text,commands::copy_manual_panel_original_text,commands::copy_manual_panel_merged_original_text,
        commands::materials::library_v1,commands::materials::material_thumbnail_v1,commands::materials::deliver_v1,commands::materials::export_png_v1,
        commands::materials::revoke_share_v1,commands::materials::share_status_v1,
        commands::get_native_editor_state,commands::open_native_editor,commands::request_auto_paste_v1,commands::request_list_enter_v1,commands::get_auto_paste_state_v1,commands::manage_history,commands::get_status,commands::list_clips,commands::get_clip_text,commands::get_clip_png_preview,commands::set_clip_favorite,commands::copy_clip_text,commands::copy_clip_png,commands::get_manual_panel_state,commands::open_manual_panel,commands::ready_manual_panel,commands::hide_manual_panel,commands::copy_manual_panel_text,commands::copy_manual_panel_png,commands::copy_manual_panel_merged_text,commands::get_residency_state,commands::request_exit,commands::retry_exit_saving,commands::get_settings_state,commands::apply_excluded_apps,commands::get_quick_panel_hotkey_state,commands::apply_quick_panel_hotkey,commands::get_startup_capture,commands::set_startup_capture,commands::measure_start_model,commands::measure_invalidate,commands::measure_stop_model,commands::measure_list_clips,commands::measure_ready];
    tauri::Builder::default()
        .invoke_handler(move |request| {
            if request.message.command() == "set_capture_enabled" { commands::set_capture_enabled(request) }
            else { invoke(request) }
        })
        .setup(move |app| {
            app.manage(measurement.clone());
            let handle=app.handle().clone();
            let runtime=std::sync::Arc::new(host::HostRuntime::start(data_dir.clone(),std::sync::Arc::new(move|name,revision|{
                if name=="double_copy_favorite" {
                    let _=handle.emit_to("main",name,serde_json::json!({"clip_id":revision.to_string()}));
                    return;
                }
                let _=handle.emit(name,serde_json::json!({"revision":revision.to_string()}));
                if name == contracts::HOTKEY_CHANGED_EVENT { return; }
                let startup_changed = name == startup_capture::CHANGED_EVENT;
                let target = handle.clone();
                let _ = handle.run_on_main_thread(move || {
                    if let Some(owner) = target.try_state::<std::sync::Arc<residency::DesktopResidency>>() {
                        owner.refresh_tray();
                        if startup_changed { owner.show_startup_capture_warning_if_hidden(); }
                    }
                });
            }),args.start_paused).map_err(|e|std::io::Error::other(e.message))?);
            let transfer_handle = app.handle().clone();
            runtime.set_transfer_listener(std::sync::Arc::new(move |receipt| {
                let _ = transfer_handle.emit_to("main", "library_transfer_v1", receipt);
            }));
            let pruned_handle = app.handle().clone();
            runtime.set_pruned_listener(std::sync::Arc::new(move |change| {
                for label in ["main", "quick-panel"] {
                    let _ = pruned_handle.emit_to(label, "history_pruned", change);
                }
            }));
            let favorite_handle = app.handle().clone();
            runtime.set_favorite_listener(std::sync::Arc::new(move |change| {
                let _ = favorite_handle.emit("favorite_changed", change);
            }));
            app.manage(runtime.clone());
            webview_startup.check_live()?;
            let window=tauri::WebviewWindowBuilder::new(
                app,
                "main",
                tauri::WebviewUrl::App("index.html".into()),
            )
            .title("片羽")
            .inner_size(720.0, 520.0)
            .data_directory(webview_dir.clone())
            .initialization_script(measurement.script())
            .on_navigation(|url| navigation_allowed(url, cfg!(debug_assertions)))
            .build()?;
            if let Err(error) = webview_startup.check_live() {
                let _ = window.destroy();
                return Err(error.into());
            }
            let quick=build_quick_panel(app,webview_dir,measurement.script());
            // No independent editor can be launched until the startup guard has exited.
            if let Err(error) = webview_startup.disarm() {
                if let Ok(panel) = &quick { let _ = panel.destroy(); }
                let _ = window.destroy();
                return Err(error.into());
            }
            if measurement.0.is_none() && args.editor_observation.is_none() {
                runtime.start_devices();
            }
            let panel_hwnd = quick.as_ref().ok().and_then(|window| window.hwnd().ok()).map(|handle| handle.0 as usize);
            let (auto_paste, editor) = native_pairing.panel_settings();
            let panel = manual_panel::PanelHost::new(app.handle().clone(), panel_hwnd.is_some(), auto_paste)
                .with_panel_hwnd(panel_hwnd)
                .with_editor_observation(args.editor_observation)
                .with_native_editor(editor);
            let panel = std::sync::Arc::new(panel);
            app.manage(panel.clone());
            if let Ok(quick)=quick {
                let p=panel.clone();
                let m=measurement.clone();
                quick.on_window_event(move|event|match event{
                    tauri::WindowEvent::CloseRequested{api,..}=>{api.prevent_close();p.dismiss_from(manual_panel::HideCause::WindowClose);},
                    tauri::WindowEvent::Focused(false)=>{
                        if let Some(session) = p.sessions.focus_loss_session() {
                            if p.window.0.get_webview_window("quick-panel").and_then(|w|w.is_focused().ok()) == Some(false) {
                                p.dismiss_after_focus_loss(&session);
                            }
                        }
                    },
                    tauri::WindowEvent::Destroyed=>{p.invalidate_panel_hwnd();m.invalidate_window("quick-panel","destroyed");let _=p.stop();},
                    _=>{},
                });
                panel.start_hotkey(&runtime);
            }
            let launcher = auto_paste::editor::launcher::NativeEditorLauncher::new(native_pairing);
            let residency=residency::DesktopResidency::new(app.handle().clone(),runtime,panel,launcher);
            app.manage(residency.clone());residency.install_tray();
            if let Some(host)=&measurement.0{let ready=residency.coordinator.snapshot().tray_available&&residency.effects.panel.sessions.snapshot().hotkey=="ready";let _=host.native_ready(ready,||measurement::native_state(&window));}
            let m=measurement.clone();
            let window_residency = residency.clone();
            window.on_window_event(move|event|{
                if let tauri::WindowEvent::Destroyed=event{m.invalidate_window("main","destroyed");}
                if let tauri::WindowEvent::CloseRequested{api,..}=event {
                    if window_residency.coordinator.exited(){return;}
                    api.prevent_close();
                    window_residency.coordinator.close_main(window_residency.effects.as_ref());
                    if let Some(main) = window_residency.effects.handle.get_webview_window("main") {
                        main_memory::sync(&main);
                    }
                }
            });
            let app = app.handle().clone();
            let _ = activation.set(Box::new(move |ticket, reply| {
                let ui = app.clone();
                let owner = residency.clone();
                app.run_on_main_thread(move || {
                    let window = ui.get_webview_window("main");
                    let main = window.as_ref().map(|window| window as &dyn host_activation::window::MainWindow);
                    let _ = reply.send(owner.coordinator.activate_main(&ticket, main));
                    if let Some(window) = window {
                        main_memory::sync(&window);
                    }
                }).is_ok()
            }));
            Ok(())
        })
        .build(tauri::generate_context!())
        .map_err(|error| format!("Tauri 运行失败：{error}"))?
        .run(move |handle,event|{if let tauri::RunEvent::Exit=event{stop_activation();if let Some(m)=handle.try_state::<measurement::Measurement>(){m.end();}}if let tauri::RunEvent::ExitRequested{api,..}=event{
            if let Some(owner)=handle.try_state::<std::sync::Arc<residency::DesktopResidency>>(){
                if !owner.coordinator.exited(){api.prevent_exit();let _=owner.coordinator.request_exit(owner.effects.clone());}
            }
        }});
    Ok(())
}
