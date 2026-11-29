use crate::AppState;
use serde::Serialize;
use splits_core::{compute_checksums, AppConfig, CaptureRequest, ChecksumResult, DownloadTask};
use std::path::PathBuf;
use tauri::{AppHandle, Manager, State};

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct AppInfo {
    pub name: &'static str,
    pub version: &'static str,
    pub author: &'static str,
    pub license: &'static str,
    pub ipc_port: u16,
    pub extension_dir: String,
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
pub fn pause_download(state: State<'_, AppState>, id: String) -> Result<(), String> {
    state.engine.pause_download(&id).map_err(|e| e.to_string())
}

#[tauri::command]
pub fn resume_download(state: State<'_, AppState>, id: String) -> Result<(), String> {
    state.engine.resume_download(&id).map_err(|e| e.to_string())
}

#[tauri::command]
pub fn pause_all(state: State<'_, AppState>) {
    state.engine.pause_all();
}

#[tauri::command]
pub fn resume_all(state: State<'_, AppState>) {
    state.engine.resume_all();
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
pub fn refresh_url(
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
    config: AppConfig,
) -> Result<AppConfig, String> {
    state
        .engine
        .update_config(config)
        .map_err(|e| e.to_string())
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
pub fn open_downloaded_file(path: String) -> Result<(), String> {
    #[cfg(windows)]
    {
        std::process::Command::new("cmd")
            .args(["/C", "start", "", &path])
            .spawn()
            .map_err(|e| e.to_string())?;
    }
    Ok(())
}

fn resolve_extension_dir(app: &AppHandle) -> PathBuf {
    if let Ok(res_dir) = app.path().resource_dir() {
        let bundled = res_dir.join("extension");
        if bundled.exists() {
            return bundled;
        }
    }
    if let Ok(cwd) = std::env::current_dir() {
        let dev = cwd.join("extension");
        if dev.exists() {
            return dev;
        }
        if let Some(parent) = cwd.parent() {
            let parent_ext = parent.join("extension");
            if parent_ext.exists() {
                return parent_ext;
            }
        }
    }
    PathBuf::from("extension")
}

#[tauri::command]
pub fn get_app_info(app: AppHandle, state: State<'_, AppState>) -> AppInfo {
    let ext_dir = resolve_extension_dir(&app);
    AppInfo {
        name: "Splits",
        version: env!("CARGO_PKG_VERSION"),
        author: "fakhrulhakimy",
        license: "MIT",
        ipc_port: state.ipc_port,
        extension_dir: ext_dir.to_string_lossy().to_string(),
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
