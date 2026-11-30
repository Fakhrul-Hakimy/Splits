use crate::model::{EngineError, Result};
use chrono::Utc;
use futures_util::StreamExt;
use reqwest::header::{ACCEPT, USER_AGENT};
use reqwest::Client;
use serde::{Deserialize, Serialize};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::time::Duration;

pub const GITHUB_RELEASES_API: &str =
    "https://api.github.com/repos/Fakhrul-Hakimy/Splits/releases";

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ReleaseEntry {
    pub version: String,
    pub tag_name: String,
    pub name: String,
    pub notes: String,
    pub published_at: String,
    pub html_url: String,
    pub is_prerelease: bool,
    pub installer_url: Option<String>,
    pub installer_name: Option<String>,
    pub installer_size: Option<u64>,
    pub extension_url: Option<String>,
    pub extension_name: Option<String>,
    pub extension_size: Option<u64>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct UpdateCheckResult {
    pub current_version: String,
    pub latest_version: String,
    pub update_available: bool,
    pub latest_release: Option<ReleaseEntry>,
    pub releases: Vec<ReleaseEntry>,
    pub checked_at: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct UpdateProgress {
    pub downloaded_bytes: u64,
    pub total_bytes: Option<u64>,
    pub percent: f64,
    pub stage: String,
}

#[derive(Debug, Deserialize)]
struct GhAsset {
    name: String,
    size: u64,
    browser_download_url: String,
}

#[derive(Debug, Deserialize)]
struct GhRelease {
    tag_name: String,
    name: Option<String>,
    body: Option<String>,
    draft: bool,
    prerelease: bool,
    published_at: Option<String>,
    html_url: String,
    #[serde(default)]
    assets: Vec<GhAsset>,
}

pub fn parse_semver(raw: &str) -> Option<(u64, u64, u64)> {
    let trimmed = raw.trim().trim_start_matches('v').trim_start_matches('V');
    let core = trimmed.split('-').next()?.split('+').next()?;
    let mut parts = core.split('.');
    let major = parts.next()?.parse::<u64>().ok()?;
    let minor = parts.next().unwrap_or("0").parse::<u64>().ok()?;
    let patch = parts.next().unwrap_or("0").parse::<u64>().ok()?;
    Some((major, minor, patch))
}

pub fn is_newer_version(current: &str, candidate: &str) -> bool {
    match (parse_semver(current), parse_semver(candidate)) {
        (Some(cur), Some(cand)) => cand > cur,
        _ => false,
    }
}

pub async fn check_for_updates(current_version: &str) -> Result<UpdateCheckResult> {
    let client = Client::builder()
        .timeout(Duration::from_secs(15))
        .build()?;

    let resp = client
        .get(GITHUB_RELEASES_API)
        .header(
            USER_AGENT,
            format!("Splits/{current_version} (fakhrulhakimy)"),
        )
        .header(ACCEPT, "application/vnd.github+json")
        .send()
        .await?;

    if !resp.status().is_success() {
        return Err(EngineError::HttpStatus {
            status: resp.status().as_u16(),
            message: resp
                .status()
                .canonical_reason()
                .unwrap_or("GitHub API error")
                .to_string(),
        });
    }

    let body = resp.text().await?;
    let gh_releases: Vec<GhRelease> = serde_json::from_str(&body)?;
    let releases: Vec<ReleaseEntry> = gh_releases
        .into_iter()
        .filter(|r| !r.draft)
        .map(|r| {
            let version = r
                .tag_name
                .trim()
                .trim_start_matches('v')
                .trim_start_matches('V')
                .to_string();
            let installer = r
                .assets
                .iter()
                .find(|a| a.name.ends_with("-setup.exe") || a.name.ends_with(".exe"));
            let extension = r
                .assets
                .iter()
                .find(|a| a.name.contains("Extension") && a.name.ends_with(".zip"));
            ReleaseEntry {
                version,
                tag_name: r.tag_name.clone(),
                name: r
                    .name
                    .filter(|n| !n.trim().is_empty())
                    .unwrap_or(r.tag_name),
                notes: r.body.unwrap_or_default(),
                published_at: r.published_at.unwrap_or_default(),
                html_url: r.html_url,
                is_prerelease: r.prerelease,
                installer_url: installer.map(|a| a.browser_download_url.clone()),
                installer_name: installer.map(|a| a.name.clone()),
                installer_size: installer.map(|a| a.size),
                extension_url: extension.map(|a| a.browser_download_url.clone()),
                extension_name: extension.map(|a| a.name.clone()),
                extension_size: extension.map(|a| a.size),
            }
        })
        .collect();

    let latest_release = releases
        .iter()
        .find(|r| !r.is_prerelease)
        .cloned()
        .or_else(|| releases.first().cloned());

    let latest_version = latest_release
        .as_ref()
        .map(|r| r.version.clone())
        .unwrap_or_else(|| current_version.to_string());

    let update_available = is_newer_version(current_version, &latest_version);

    Ok(UpdateCheckResult {
        current_version: current_version.to_string(),
        latest_version,
        update_available,
        latest_release,
        releases,
        checked_at: Utc::now().to_rfc3339(),
    })
}

pub async fn download_update_installer<F>(
    installer_url: &str,
    installer_name: &str,
    on_progress: F,
) -> Result<PathBuf>
where
    F: Fn(UpdateProgress),
{
    let client = Client::builder()
        .connect_timeout(Duration::from_secs(20))
        .build()?;

    let resp = client
        .get(installer_url)
        .header(USER_AGENT, "Splits-Updater (fakhrulhakimy)")
        .send()
        .await?;

    if !resp.status().is_success() {
        return Err(EngineError::HttpStatus {
            status: resp.status().as_u16(),
            message: resp
                .status()
                .canonical_reason()
                .unwrap_or("Failed to download update")
                .to_string(),
        });
    }

    let total_bytes = resp.content_length();
    let temp_dir = std::env::temp_dir().join("Splits-Update");
    std::fs::create_dir_all(&temp_dir)?;
    let safe_name = crate::probe::sanitize_filename(installer_name);
    let dest_path = temp_dir.join(safe_name);
    let mut file = std::fs::File::create(&dest_path)?;

    let mut downloaded: u64 = 0;
    let mut stream = resp.bytes_stream();
    let mut last_emit_pct: i32 = -1;

    while let Some(chunk_res) = stream.next().await {
        let chunk = chunk_res?;
        file.write_all(&chunk)?;
        downloaded += chunk.len() as u64;

        let pct = total_bytes
            .filter(|t| *t > 0)
            .map(|t| (downloaded as f64 / t as f64) * 100.0)
            .unwrap_or(0.0);
        let pct_bucket = pct as i32;
        if pct_bucket != last_emit_pct || total_bytes == Some(downloaded) {
            last_emit_pct = pct_bucket;
            on_progress(UpdateProgress {
                downloaded_bytes: downloaded,
                total_bytes,
                percent: pct,
                stage: "downloading".to_string(),
            });
        }
    }

    file.flush()?;
    Ok(dest_path)
}

pub fn launch_installer(installer_path: &Path, silent: bool) -> Result<()> {
    let mut cmd = std::process::Command::new(installer_path);
    if silent {
        cmd.arg("/S");
    }
    cmd.spawn()?;
    Ok(())
}

pub fn installed_extension_version(ext_dir: &Path) -> Option<String> {
    let raw = std::fs::read_to_string(ext_dir.join("manifest.json")).ok()?;
    let val: serde_json::Value = serde_json::from_str(&raw).ok()?;
    val.get("version")?.as_str().map(String::from)
}

/// Downloads the latest Splits Browser Extension `.zip` from GitHub Releases and
/// extracts it in-place into `dest_dir` (`%LOCALAPPDATA%\Splits\extension`).
pub async fn update_browser_extension(zip_url: &str, dest_dir: &Path) -> Result<String> {
    let zip_path = download_update_installer(zip_url, "Splits-Browser-Extension.zip", |_| {}).await?;
    std::fs::create_dir_all(dest_dir)?;

    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        let zip_str = zip_path.to_string_lossy().replace('\'', "''");
        let dst_str = dest_dir.to_string_lossy().replace('\'', "''");
        let ps_cmd = format!(
            "$ProgressPreference = 'SilentlyContinue'; Expand-Archive -Path '{zip_str}' -DestinationPath '{dst_str}' -Force"
        );
        let status = std::process::Command::new("powershell")
            .args(["-NoProfile", "-NonInteractive", "-Command", &ps_cmd])
            .creation_flags(CREATE_NO_WINDOW)
            .status()?;
        if !status.success() {
            return Err(EngineError::Other(
                "Failed to extract updated browser extension archive".to_string(),
            ));
        }
    }

    let _ = std::fs::remove_file(&zip_path);
    Ok(installed_extension_version(dest_dir).unwrap_or_else(|| "updated".to_string()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn compares_semver_versions_correctly() {
        assert!(is_newer_version("0.1.0", "v0.1.1"));
        assert!(is_newer_version("0.1.0", "0.2.0"));
        assert!(is_newer_version("0.9.9", "1.0.0"));
        assert!(!is_newer_version("0.1.0", "v0.1.0"));
        assert!(!is_newer_version("0.2.0", "v0.1.9"));
    }
}
