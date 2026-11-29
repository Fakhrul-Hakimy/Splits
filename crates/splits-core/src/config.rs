use crate::model::{FileCategory, Result};
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};

fn default_true() -> bool {
    true
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AppConfig {
    pub download_dir: PathBuf,
    pub categorize_by_type: bool,
    pub max_concurrent_downloads: usize,
    pub default_segments: u32,
    /// Global speed limit in bytes per second (0 = unlimited)
    pub global_speed_limit_bps: u64,
    pub ipc_port: u16,
    pub minimize_to_tray: bool,
    pub start_with_windows: bool,
    pub capture_enabled: bool,
    pub min_capture_size_bytes: u64,
    pub capture_extensions: Vec<String>,
    pub excluded_domains: Vec<String>,
    #[serde(default = "default_true")]
    pub auto_check_updates: bool,
    #[serde(default)]
    pub auto_install_updates: bool,
}

impl Default for AppConfig {
    fn default() -> Self {
        let download_dir = dirs::download_dir().unwrap_or_else(|| PathBuf::from("."));
        Self {
            download_dir,
            categorize_by_type: false,
            max_concurrent_downloads: 4,
            default_segments: 16,
            global_speed_limit_bps: 0,
            ipc_port: 45981,
            minimize_to_tray: true,
            start_with_windows: false,
            capture_enabled: true,
            min_capture_size_bytes: 1024 * 1024, // 1 MB
            capture_extensions: vec![
                "zip", "rar", "7z", "tar", "gz", "xz", "exe", "msi", "msix", "iso", "img",
                "mp4", "mkv", "webm", "avi", "mov", "mp3", "flac", "wav", "pdf", "apk", "bin",
                "dmg", "deb", "rpm",
            ]
            .into_iter()
            .map(String::from)
            .collect(),
            excluded_domains: vec![],
            auto_check_updates: true,
            auto_install_updates: false,
        }
    }
}

impl AppConfig {
    pub fn data_dir() -> PathBuf {
        let base = dirs::data_local_dir().unwrap_or_else(|| PathBuf::from("."));
        base.join("Splits")
    }

    pub fn config_path(data_dir: &Path) -> PathBuf {
        data_dir.join("config.json")
    }

    pub fn load(data_dir: &Path) -> Result<Self> {
        let path = Self::config_path(data_dir);
        if !path.exists() {
            let cfg = Self::default();
            cfg.save(data_dir)?;
            return Ok(cfg);
        }
        let raw = std::fs::read_to_string(&path)?;
        let mut cfg: Self = serde_json::from_str(&raw).unwrap_or_default();
        cfg.default_segments = cfg.default_segments.clamp(1, 32);
        cfg.max_concurrent_downloads = cfg.max_concurrent_downloads.clamp(1, 16);
        Ok(cfg)
    }

    pub fn save(&self, data_dir: &Path) -> Result<()> {
        std::fs::create_dir_all(data_dir)?;
        let path = Self::config_path(data_dir);
        let json = serde_json::to_string_pretty(self)?;
        std::fs::write(path, json)?;
        Ok(())
    }

    pub fn resolve_save_dir(&self, custom_dir: Option<&PathBuf>, category: FileCategory) -> PathBuf {
        if let Some(dir) = custom_dir {
            return dir.clone();
        }
        if self.categorize_by_type {
            self.download_dir.join(category.subfolder_name())
        } else {
            self.download_dir.clone()
        }
    }
}
