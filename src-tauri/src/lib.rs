mod commands;

use splits_core::{start_ipc_server, AppConfig, DownloadEngine};
use std::sync::Arc;
use tauri::menu::{Menu, MenuItem};
use tauri::tray::{MouseButton, MouseButtonState, TrayIconBuilder, TrayIconEvent};
use tauri::{Emitter, Manager, WindowEvent};

pub struct AppState {
    pub engine: Arc<DownloadEngine>,
    pub ipc_port: u16,
}

#[cfg_attr(mobile, tauri::mobile_entry_point)]
pub fn run() {
    tracing_subscriber::fmt()
        .with_max_level(tracing::Level::INFO)
        .init();

    let data_dir = AppConfig::data_dir();
    let engine = DownloadEngine::new(data_dir.clone()).expect("Failed to initialize Splits engine");
    let preferred_port = engine.get_config().ipc_port;

    let start_minimized = std::env::args().any(|a| a == "--minimized");

    tauri::Builder::default()
        .plugin(tauri_plugin_opener::init())
        .plugin(tauri_plugin_dialog::init())
        .plugin(tauri_plugin_single_instance::init(|app, _args, _cwd| {
            if let Some(window) = app.get_webview_window("main") {
                let _ = window.show();
                let _ = window.unminimize();
                let _ = window.set_focus();
            }
        }))
        .setup(move |app| {
            // Start authenticated localhost IPC server for browser extension & Native Messaging Host
            let ipc_engine = Arc::clone(&engine);
            let ipc_data_dir = data_dir.clone();
            let ipc_info = tauri::async_runtime::block_on(async move {
                start_ipc_server(ipc_engine, &ipc_data_dir, preferred_port).await
            })
            .expect("Failed to start Splits IPC server");

            app.manage(AppState {
                engine: Arc::clone(&engine),
                ipc_port: ipc_info.port,
            });

            // Ensure Native Messaging Host & Windows Startup registry entries
            let autostart_enabled = engine.get_config().start_with_windows;
            std::thread::spawn(move || {
                commands::ensure_native_messaging_hosts();
                commands::sync_windows_autostart(autostart_enabled);
            });

            // Forward engine events to WebView UI
            let handle = app.handle().clone();
            let mut rx = engine.subscribe();
            tauri::async_runtime::spawn(async move {
                while let Ok(event) = rx.recv().await {
                    if matches!(
                        event,
                        splits_core::EngineEvent::CapturePrompt { .. }
                            | splits_core::EngineEvent::CaptureBulkPrompt { .. }
                    ) {
                        if let Some(w) = handle.get_webview_window("main") {
                            let _ = w.show();
                            let _ = w.unminimize();
                            let _ = w.set_focus();
                        }
                    }
                    let _ = handle.emit("splits://engine-event", &event);
                }
            });

            // Automatic background update check (and optional silent auto-update)
            let upd_handle = app.handle().clone();
            let upd_engine = Arc::clone(&engine);
            tauri::async_runtime::spawn(async move {
                tokio::time::sleep(std::time::Duration::from_secs(3)).await;
                let cfg = upd_engine.get_config();
                if !cfg.auto_check_updates {
                    return;
                }
                if let Ok(result) = splits_core::check_for_updates(env!("CARGO_PKG_VERSION")).await {
                    let _ = upd_handle.emit("splits://update-checked", &result);
                    if cfg.auto_install_updates && result.update_available {
                        if let Some(rel) = result.latest_release {
                            if let (Some(url), Some(name)) = (rel.installer_url, rel.installer_name) {
                                let prog_handle = upd_handle.clone();
                                if let Ok(path) = splits_core::download_update_installer(
                                    &url,
                                    &name,
                                    move |p| {
                                        let _ = prog_handle.emit("splits://update-progress", &p);
                                    },
                                )
                                .await
                                {
                                    upd_engine.pause_all();
                                    if splits_core::launch_installer(&path, true).is_ok() {
                                        upd_handle.exit(0);
                                    }
                                }
                            }
                        }
                    }
                }
            });

            // Build System Tray
            let show_item = MenuItem::with_id(app, "show", "Show Splits", true, None::<&str>)?;
            let pause_all_item =
                MenuItem::with_id(app, "pause_all", "Pause All Downloads", true, None::<&str>)?;
            let resume_all_item =
                MenuItem::with_id(app, "resume_all", "Resume All Downloads", true, None::<&str>)?;
            let quit_item = MenuItem::with_id(app, "quit", "Quit Splits", true, None::<&str>)?;
            let menu = Menu::with_items(
                app,
                &[&show_item, &pause_all_item, &resume_all_item, &quit_item],
            )?;

            let tray_engine = Arc::clone(&engine);
            let _tray = TrayIconBuilder::new()
                .icon(app.default_window_icon().cloned().unwrap())
                .tooltip("Splits — High-Speed Download Manager")
                .menu(&menu)
                .on_menu_event(move |app, event| match event.id.as_ref() {
                    "show" => {
                        if let Some(w) = app.get_webview_window("main") {
                            let _ = w.show();
                            let _ = w.unminimize();
                            let _ = w.set_focus();
                        }
                    }
                    "pause_all" => tray_engine.pause_all(),
                    "resume_all" => {
                        let eng = Arc::clone(&tray_engine);
                        tauri::async_runtime::spawn(async move {
                            eng.resume_all();
                        });
                    }
                    "quit" => {
                        tray_engine.pause_all();
                        app.exit(0);
                    }
                    _ => {}
                })
                .on_tray_icon_event(|tray, event| {
                    if let TrayIconEvent::Click {
                        button: MouseButton::Left,
                        button_state: MouseButtonState::Up,
                        ..
                    } = event
                    {
                        let app = tray.app_handle();
                        if let Some(w) = app.get_webview_window("main") {
                            let _ = w.show();
                            let _ = w.unminimize();
                            let _ = w.set_focus();
                        }
                    }
                })
                .build(app)?;

            if start_minimized {
                if let Some(w) = app.get_webview_window("main") {
                    let _ = w.hide();
                }
            }

            Ok(())
        })
        .on_window_event(|window, event| {
            if let WindowEvent::CloseRequested { api, .. } = event {
                let state = window.state::<AppState>();
                if state.engine.get_config().minimize_to_tray {
                    api.prevent_close();
                    let _ = window.hide();
                } else {
                    state.engine.pause_all();
                }
            }
        })
        .invoke_handler(tauri::generate_handler![
            commands::list_downloads,
            commands::add_download,
            commands::add_bulk_downloads,
            commands::pause_download,
            commands::resume_download,
            commands::pause_all,
            commands::resume_all,
            commands::delete_download,
            commands::refresh_url,
            commands::get_settings,
            commands::update_settings,
            commands::verify_checksum,
            commands::open_file_location,
            commands::open_downloaded_file,
            commands::get_app_info,
            commands::open_extension_folder,
            commands::check_for_updates,
            commands::install_update,
            commands::update_extension,
            commands::pick_folder,
            commands::get_quick_folders,
            commands::detect_browsers,
            commands::open_browser_extensions_page,
        ])
        .run(tauri::generate_context!())
        .expect("Error while running Splits");
}
