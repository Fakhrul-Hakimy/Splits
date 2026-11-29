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

            // Forward engine events to WebView UI
            let handle = app.handle().clone();
            let mut rx = engine.subscribe();
            tauri::async_runtime::spawn(async move {
                while let Ok(event) = rx.recv().await {
                    let _ = handle.emit("splits://engine-event", &event);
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
                    "resume_all" => tray_engine.resume_all(),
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
        ])
        .run(tauri::generate_context!())
        .expect("Error while running Splits");
}
