use crate::AppState;
use serde::Serialize;
use splits_core::{
    check_for_updates as core_check_updates, compute_checksums, download_update_installer,
    installed_extension_version, is_newer_version, launch_installer, update_browser_extension,
    AppConfig, BulkDownloadResult, CaptureRequest, ChecksumResult, DownloadTask, UpdateCheckResult,
    UpdateProgress,
};
use std::path::PathBuf;
use tauri::{AppHandle, Emitter, Manager, State};
use tauri_plugin_dialog::DialogExt;
use tauri_plugin_opener::OpenerExt;

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct QuickFolders {
    pub downloads: String,
    pub desktop: String,
    pub videos: String,
    pub documents: String,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct AppInfo {
    pub name: &'static str,
    pub version: &'static str,
    pub author: &'static str,
    pub license: &'static str,
    pub ipc_port: u16,
    pub extension_dir: String,
    pub extension_version: Option<String>,
}

#[tauri::command]
pub fn list_downloads(state: State<'_, AppState>) -> Vec<DownloadTask> {
    state.engine.list_downloads()
}

#[tauri::command]
pub async fn add_download(
    state: State<'_, AppState>,
    request: CaptureRequest,
) -> Result<DownloadTask, String> {
    state
        .engine
        .add_download(request)
        .await
        .map_err(|e| e.to_string())
}

#[tauri::command]
pub async fn add_bulk_downloads(
    state: State<'_, AppState>,
    requests: Vec<CaptureRequest>,
) -> Result<BulkDownloadResult, String> {
    Ok(state.engine.add_downloads_bulk(requests).await)
}

#[tauri::command]
pub fn pause_download(state: State<'_, AppState>, id: String) -> Result<(), String> {
    state.engine.pause_download(&id).map_err(|e| e.to_string())
}

#[tauri::command]
pub async fn resume_download(state: State<'_, AppState>, id: String) -> Result<(), String> {
    state.engine.resume_download(&id).map_err(|e| e.to_string())
}

#[tauri::command]
pub fn pause_all(state: State<'_, AppState>) {
    state.engine.pause_all();
}

#[tauri::command]
pub async fn resume_all(state: State<'_, AppState>) -> Result<(), String> {
    state.engine.resume_all();
    Ok(())
}

#[tauri::command]
pub fn delete_download(
    state: State<'_, AppState>,
    id: String,
    delete_files: bool,
) -> Result<(), String> {
    state
        .engine
        .delete_download(&id, delete_files)
        .map_err(|e| e.to_string())
}

#[tauri::command]
pub async fn refresh_url(
    state: State<'_, AppState>,
    id: String,
    new_url: String,
    new_cookies: Option<String>,
) -> Result<DownloadTask, String> {
    state
        .engine
        .refresh_url(&id, new_url, new_cookies, true)
        .map_err(|e| e.to_string())
}

#[tauri::command]
pub fn get_settings(state: State<'_, AppState>) -> AppConfig {
    state.engine.get_config()
}

#[tauri::command]
pub fn update_settings(
    state: State<'_, AppState>,
    mut config: AppConfig,
) -> Result<AppConfig, String> {
    config.autostart_initialized = true;
    let saved = state
        .engine
        .update_config(config)
        .map_err(|e| e.to_string())?;
    sync_windows_autostart(saved.start_with_windows);
    Ok(saved)
}

#[tauri::command]
pub async fn verify_checksum(
    path: String,
    expected: Option<String>,
) -> Result<ChecksumResult, String> {
    compute_checksums(PathBuf::from(path), expected)
        .await
        .map_err(|e| e.to_string())
}

#[tauri::command]
pub fn open_file_location(path: String) -> Result<(), String> {
    #[cfg(windows)]
    {
        std::process::Command::new("explorer")
            .args(["/select,", &path])
            .spawn()
            .map_err(|e| e.to_string())?;
    }
    Ok(())
}

#[tauri::command]
pub fn open_downloaded_file(app: AppHandle, path: String) -> Result<(), String> {
    app.opener()
        .open_path(path, None::<&str>)
        .map_err(|e| e.to_string())
}

fn copy_dir_recursive(src: &std::path::Path, dst: &std::path::Path) -> std::io::Result<()> {
    std::fs::create_dir_all(dst)?;
    for entry in std::fs::read_dir(src)? {
        let entry = entry?;
        let ty = entry.file_type()?;
        let dest_path = dst.join(entry.file_name());
        if ty.is_dir() {
            copy_dir_recursive(&entry.path(), &dest_path)?;
        } else {
            std::fs::copy(entry.path(), dest_path)?;
        }
    }
    Ok(())
}

pub fn resolve_extension_dir(app: &AppHandle) -> PathBuf {
    // Persistent, user-writable extension directory so in-app extension updates work without admin rights
    let managed = AppConfig::data_dir().join("extension");
    let bundled = app
        .path()
        .resource_dir()
        .ok()
        .map(|d| d.join("extension"))
        .filter(|d| d.exists())
        .or_else(|| {
            std::env::current_dir().ok().and_then(|cwd| {
                let d1 = cwd.join("extension");
                if d1.exists() {
                    return Some(d1);
                }
                cwd.parent().map(|p| p.join("extension")).filter(|d| d.exists())
            })
        });

    if let Some(src) = bundled {
        let current_ver = installed_extension_version(&managed);
        let bundled_ver = installed_extension_version(&src);
        let needs_sync = match (current_ver, bundled_ver) {
            (None, _) => true,
            (Some(cur), Some(bun)) => is_newer_version(&cur, &bun),
            _ => false,
        };
        if needs_sync {
            let _ = copy_dir_recursive(&src, &managed);
        }
    }

    if managed.exists() {
        managed
    } else {
        PathBuf::from("extension")
    }
}

#[tauri::command]
pub fn get_app_info(app: AppHandle, state: State<'_, AppState>) -> AppInfo {
    let ext_dir = resolve_extension_dir(&app);
    let extension_version = installed_extension_version(&ext_dir);
    AppInfo {
        name: "Splits",
        version: env!("CARGO_PKG_VERSION"),
        author: "fakhrulhakimy",
        license: "MIT",
        ipc_port: state.ipc_port,
        extension_dir: ext_dir.to_string_lossy().to_string(),
        extension_version,
    }
}

#[tauri::command]
pub fn open_extension_folder(app: AppHandle) -> Result<String, String> {
    let dir = resolve_extension_dir(&app);
    let dir_str = dir.to_string_lossy().to_string();
    #[cfg(windows)]
    {
        std::process::Command::new("explorer")
            .arg(&dir)
            .spawn()
            .map_err(|e| e.to_string())?;
    }
    Ok(dir_str)
}

#[tauri::command]
pub async fn check_for_updates() -> Result<UpdateCheckResult, String> {
    core_check_updates(env!("CARGO_PKG_VERSION"))
        .await
        .map_err(|e| e.to_string())
}

#[tauri::command]
pub async fn install_update(
    app: AppHandle,
    state: State<'_, AppState>,
    installer_url: String,
    installer_name: String,
    silent: bool,
) -> Result<(), String> {
    let handle = app.clone();
    let installer_path =
        download_update_installer(&installer_url, &installer_name, move |progress| {
            let _ = handle.emit("splits://update-progress", &progress);
        })
        .await
        .map_err(|e| e.to_string())?;

    let _ = app.emit(
        "splits://update-progress",
        &UpdateProgress {
            downloaded_bytes: 0,
            total_bytes: None,
            percent: 100.0,
            stage: "launching".to_string(),
        },
    );

    // Pause active downloads cleanly so SQLite state is flushed before upgrade
    state.engine.pause_all();

    launch_installer(&installer_path, silent).map_err(|e| e.to_string())?;
    app.exit(0);
    Ok(())
}

#[tauri::command]
pub async fn update_extension(app: AppHandle, extension_url: String) -> Result<String, String> {
    let ext_dir = resolve_extension_dir(&app);
    update_browser_extension(&extension_url, &ext_dir)
        .await
        .map_err(|e| e.to_string())
}

#[tauri::command]
pub async fn pick_folder(app: AppHandle, default_dir: Option<String>) -> Result<Option<String>, String> {
    let mut builder = app.dialog().file();
    if let Some(dir) = default_dir.filter(|s| !s.trim().is_empty()) {
        builder = builder.set_directory(PathBuf::from(dir));
    }
    let picked = builder.blocking_pick_folder();
    Ok(picked.map(|p| p.to_string()))
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct DetectedBrowser {
    pub id: &'static str,
    pub name: &'static str,
    pub extensions_url: &'static str,
    pub installed: bool,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct OpenExtensionResult {
    pub ext_dir: String,
    pub extensions_url: &'static str,
    pub browser_name: &'static str,
    pub launched: bool,
}

#[cfg(windows)]
fn find_exe_from_registry(exe_name: &str) -> Option<PathBuf> {
    use std::os::windows::process::CommandExt;
    const CREATE_NO_WINDOW: u32 = 0x0800_0000;

    for hive in ["HKCU", "HKLM"] {
        let key = format!(r"{hive}\SOFTWARE\Microsoft\Windows\CurrentVersion\App Paths\{exe_name}");
        let Ok(out) = std::process::Command::new("reg")
            .args(["query", &key, "/ve"])
            .creation_flags(CREATE_NO_WINDOW)
            .output()
        else {
            continue;
        };
        if !out.status.success() {
            continue;
        }
        let stdout = String::from_utf8_lossy(&out.stdout);
        for line in stdout.lines() {
            if let Some((_, rhs)) = line.split_once("REG_SZ") {
                let candidate = rhs.trim().trim_matches('"');
                if !candidate.is_empty() {
                    let p = PathBuf::from(candidate);
                    if p.exists() {
                        return Some(p);
                    }
                }
            }
        }
    }
    None
}

#[cfg(not(windows))]
fn find_exe_from_registry(_exe_name: &str) -> Option<PathBuf> {
    None
}

fn find_browser_exe(id: &str) -> Option<PathBuf> {
    let local = std::env::var("LOCALAPPDATA").unwrap_or_default();
    let pf = std::env::var("ProgramFiles").unwrap_or_default();
    let pf86 = std::env::var("ProgramFiles(x86)").unwrap_or_default();
    let candidates: Vec<PathBuf> = match id {
        "brave" => vec![
            PathBuf::from(&pf).join(r"BraveSoftware\Brave-Browser\Application\brave.exe"),
            PathBuf::from(&pf86).join(r"BraveSoftware\Brave-Browser\Application\brave.exe"),
            PathBuf::from(&local).join(r"BraveSoftware\Brave-Browser\Application\brave.exe"),
        ],
        "edge" => vec![
            PathBuf::from(&pf86).join(r"Microsoft\Edge\Application\msedge.exe"),
            PathBuf::from(&pf).join(r"Microsoft\Edge\Application\msedge.exe"),
        ],
        "chrome" => vec![
            PathBuf::from(&pf).join(r"Google\Chrome\Application\chrome.exe"),
            PathBuf::from(&pf86).join(r"Google\Chrome\Application\chrome.exe"),
            PathBuf::from(&local).join(r"Google\Chrome\Application\chrome.exe"),
        ],
        "opera" => vec![
            PathBuf::from(&local).join(r"Programs\Opera\opera.exe"),
            PathBuf::from(&local).join(r"Programs\Opera\launcher.exe"),
            PathBuf::from(&local).join(r"Programs\Opera Air\opera.exe"),
            PathBuf::from(&pf).join(r"Opera\opera.exe"),
            PathBuf::from(&pf).join(r"Opera\launcher.exe"),
            PathBuf::from(&pf86).join(r"Opera\opera.exe"),
            PathBuf::from(&pf86).join(r"Opera\launcher.exe"),
        ],
        "opera_gx" => vec![
            PathBuf::from(&local).join(r"Programs\Opera GX\opera.exe"),
            PathBuf::from(&local).join(r"Programs\Opera GX\launcher.exe"),
            PathBuf::from(&pf).join(r"Opera GX\opera.exe"),
            PathBuf::from(&pf).join(r"Opera GX\launcher.exe"),
            PathBuf::from(&pf86).join(r"Opera GX\opera.exe"),
            PathBuf::from(&pf86).join(r"Opera GX\launcher.exe"),
        ],
        _ => vec![],
    };
    if let Some(found) = candidates.into_iter().find(|p| p.exists()) {
        return Some(found);
    }
    match id {
        "brave" => find_exe_from_registry("brave.exe"),
        "edge" => find_exe_from_registry("msedge.exe"),
        "chrome" => find_exe_from_registry("chrome.exe"),
        "opera" => find_exe_from_registry("opera.exe"),
        "opera_gx" => find_exe_from_registry("opera_gx.exe"),
        _ => None,
    }
}

#[cfg(windows)]
pub fn ensure_native_messaging_hosts() {
    use std::os::windows::process::CommandExt;
    const CREATE_NO_WINDOW: u32 = 0x0800_0000;

    let Ok(exe) = std::env::current_exe() else {
        return;
    };
    let Some(exe_dir) = exe.parent() else {
        return;
    };

    let manifest_path = {
        let installed = exe_dir.join("com.fakhrulhakimy.splits.json");
        if installed.exists() {
            installed
        } else {
            let nmh = exe_dir.join("splits-nmh.exe");
            if !nmh.exists() {
                return;
            }
            let fallback = AppConfig::data_dir().join("com.fakhrulhakimy.splits.json");
            let manifest = serde_json::json!({
                "name": "com.fakhrulhakimy.splits",
                "description": "Splits Download Manager Native Messaging Host by fakhrulhakimy",
                "path": nmh.to_string_lossy(),
                "type": "stdio",
                "allowed_origins": [
                    "chrome-extension://jbmkofgcmeghpccipeiondbmipnjdlmf/"
                ]
            });
            if let Some(parent) = fallback.parent() {
                let _ = std::fs::create_dir_all(parent);
            }
            if let Ok(json) = serde_json::to_string_pretty(&manifest) {
                let _ = std::fs::write(&fallback, json);
            }
            fallback
        }
    };

    let manifest_str = manifest_path.to_string_lossy().to_string();
    let reg_keys = [
        r"HKCU\Software\Google\Chrome\NativeMessagingHosts\com.fakhrulhakimy.splits",
        r"HKCU\Software\Microsoft\Edge\NativeMessagingHosts\com.fakhrulhakimy.splits",
        r"HKCU\Software\BraveSoftware\Brave-Browser\NativeMessagingHosts\com.fakhrulhakimy.splits",
        r"HKCU\Software\Opera Software\NativeMessagingHosts\com.fakhrulhakimy.splits",
    ];
    for key in reg_keys {
        let _ = std::process::Command::new("reg")
            .args(["add", key, "/ve", "/t", "REG_SZ", "/d", &manifest_str, "/f"])
            .creation_flags(CREATE_NO_WINDOW)
            .status();
    }
}

#[cfg(not(windows))]
pub fn ensure_native_messaging_hosts() {}

#[cfg(windows)]
pub fn sync_windows_autostart(enabled: bool) {
    use std::os::windows::process::CommandExt;
    const CREATE_NO_WINDOW: u32 = 0x0800_0000;
    const RUN_KEY: &str = r"HKCU\Software\Microsoft\Windows\CurrentVersion\Run";

    if enabled {
        let Ok(exe) = std::env::current_exe() else {
            return;
        };
        let cmd_val = format!("\"{}\" --minimized", exe.to_string_lossy());
        let _ = std::process::Command::new("reg")
            .args(["add", RUN_KEY, "/v", "Splits", "/t", "REG_SZ", "/d", &cmd_val, "/f"])
            .creation_flags(CREATE_NO_WINDOW)
            .status();
    } else {
        let _ = std::process::Command::new("reg")
            .args(["delete", RUN_KEY, "/v", "Splits", "/f"])
            .creation_flags(CREATE_NO_WINDOW)
            .status();
    }
}

#[cfg(not(windows))]
pub fn sync_windows_autostart(_enabled: bool) {}

#[tauri::command]
pub fn detect_browsers() -> Vec<DetectedBrowser> {
    vec![
        DetectedBrowser {
            id: "brave",
            name: "Brave",
            extensions_url: "brave://extensions",
            installed: find_browser_exe("brave").is_some(),
        },
        DetectedBrowser {
            id: "edge",
            name: "Microsoft Edge",
            extensions_url: "edge://extensions",
            installed: find_browser_exe("edge").is_some(),
        },
        DetectedBrowser {
            id: "chrome",
            name: "Google Chrome",
            extensions_url: "chrome://extensions",
            installed: find_browser_exe("chrome").is_some(),
        },
        DetectedBrowser {
            id: "opera",
            name: "Opera",
            extensions_url: "opera://extensions",
            installed: find_browser_exe("opera").is_some(),
        },
        DetectedBrowser {
            id: "opera_gx",
            name: "Opera GX",
            extensions_url: "opera://extensions",
            installed: find_browser_exe("opera_gx").is_some(),
        },
    ]
}

#[tauri::command]
pub fn open_browser_extensions_page(
    app: AppHandle,
    state: State<'_, AppState>,
    browser_id: String,
) -> Result<OpenExtensionResult, String> {
    ensure_native_messaging_hosts();
    let ext_dir = resolve_extension_dir(&app);
    let ext_str = ext_dir.to_string_lossy().to_string();
    let (browser_name, extensions_url) = match browser_id.as_str() {
        "brave" => ("Brave", "brave://extensions"),
        "edge" => ("Microsoft Edge", "edge://extensions"),
        "opera" => ("Opera", "opera://extensions"),
        "opera_gx" => ("Opera GX", "opera://extensions"),
        _ => ("Google Chrome", "chrome://extensions"),
    };
    // Chromium browsers block external apps from opening internal chrome:// / edge:// / opera://
    // URLs via command-line arguments (opening a blank New Tab instead). Open Splits' local
    // interactive setup page inside the chosen browser so the user gets 1-click Copy buttons!
    let setup_url = format!("http://127.0.0.1:{}/setup?browser={}", state.ipc_port, browser_id);
    let launched = if let Some(exe) = find_browser_exe(&browser_id) {
        std::process::Command::new(exe)
            .arg(&setup_url)
            .spawn()
            .map_err(|e| e.to_string())?;
        true
    } else {
        false
    };
    Ok(OpenExtensionResult {
        ext_dir: ext_str,
        extensions_url,
        browser_name,
        launched,
    })
}

#[tauri::command]
pub fn get_quick_folders() -> QuickFolders {
    let dl = dirs::download_dir().unwrap_or_else(|| PathBuf::from("."));
    let desk = dirs::desktop_dir().unwrap_or_else(|| dl.clone());
    let vid = dirs::video_dir().unwrap_or_else(|| dl.clone());
    let doc = dirs::document_dir().unwrap_or_else(|| dl.clone());
    QuickFolders {
        downloads: dl.to_string_lossy().to_string(),
        desktop: desk.to_string_lossy().to_string(),
        videos: vid.to_string_lossy().to_string(),
        documents: doc.to_string_lossy().to_string(),
    }
}
