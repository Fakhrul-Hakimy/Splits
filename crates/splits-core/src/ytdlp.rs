use crate::config::AppConfig;
use crate::model::{EngineError, Result};
use crate::segmenter::LiveProgress;
use crate::updater::download_update_installer;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::atomic::Ordering;
use std::sync::Arc;
use tokio::io::{AsyncBufReadExt, BufReader};
use tokio::process::Command;
use tokio_util::sync::CancellationToken;

#[cfg(windows)]
use std::os::windows::process::CommandExt as StdCommandExt;

const YTDLP_RELEASE_URL: &str =
    "https://github.com/yt-dlp/yt-dlp/releases/latest/download/yt-dlp.exe";
const FFMPEG_RELEASE_URL: &str =
    "https://github.com/yt-dlp/FFmpeg-Builds/releases/download/latest/ffmpeg-master-latest-win64-gpl.zip";

#[cfg(windows)]
const CREATE_NO_WINDOW: u32 = 0x0800_0000;

fn run_hidden_std_cmd(program: &str, args: &[&str]) -> std::io::Result<std::process::ExitStatus> {
    let mut cmd = std::process::Command::new(program);
    cmd.args(args)
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    #[cfg(windows)]
    cmd.creation_flags(CREATE_NO_WINDOW);
    cmd.status()
}

/// Returns true if `url` belongs to YouTube or another major video platform best handled by yt-dlp.
pub fn is_video_platform_url(url: &str) -> bool {
    let Ok(parsed) = url::Url::parse(url) else {
        return false;
    };
    let host = parsed.host_str().unwrap_or("").to_ascii_lowercase();
    let is_yt = host == "youtu.be"
        || host == "youtube.com"
        || host.ends_with(".youtube.com")
        || host == "music.youtube.com";
    let is_other_video = host == "tiktok.com"
        || host.ends_with(".tiktok.com")
        || host == "vimeo.com"
        || host.ends_with(".vimeo.com")
        || host == "twitch.tv"
        || host.ends_with(".twitch.tv")
        || host == "dailymotion.com"
        || host.ends_with(".dailymotion.com");

    if is_yt {
        // Only treat watch/shorts/live/youtu.be links as video downloads, not static assets
        let path = parsed.path();
        return host == "youtu.be"
            || path.starts_with("/watch")
            || path.starts_with("/shorts")
            || path.starts_with("/live")
            || path.starts_with("/embed");
    }
    is_other_video
}

pub fn ytdlp_bin_path() -> PathBuf {
    AppConfig::data_dir().join("bin").join("yt-dlp.exe")
}

pub fn ffmpeg_bin_path() -> PathBuf {
    AppConfig::data_dir().join("bin").join("ffmpeg.exe")
}

/// Ensures `ffmpeg.exe` is available so yt-dlp merges 1080p/4K video + audio into ONE playable `.mp4`.
pub async fn ensure_ffmpeg() -> Result<Option<PathBuf>> {
    let managed = ffmpeg_bin_path();
    if managed.exists() && managed.metadata().map(|m| m.len() > 5_000_000).unwrap_or(false) {
        return Ok(managed.parent().map(PathBuf::from));
    }

    // Check if ffmpeg is already on PATH
    if let Ok(status) = run_hidden_std_cmd("ffmpeg", &["-version"]) {
        if status.success() {
            return Ok(None); // yt-dlp will find it on PATH automatically
        }
    }

    // Auto-download official yt-dlp FFmpeg Windows build and extract ffmpeg.exe + ffprobe.exe
    let bin_dir = managed
        .parent()
        .map(PathBuf::from)
        .unwrap_or_else(|| AppConfig::data_dir().join("bin"));
    std::fs::create_dir_all(&bin_dir)?;

    let zip_path = download_update_installer(FFMPEG_RELEASE_URL, "ffmpeg-win64.zip", |_| {}).await?;
    let extract_dir = std::env::temp_dir().join("Splits-Update").join("ffmpeg-extract");
    let _ = std::fs::remove_dir_all(&extract_dir);
    std::fs::create_dir_all(&extract_dir)?;

    #[cfg(windows)]
    {
        let zip_str = zip_path.to_string_lossy().replace('\'', "''");
        let ext_str = extract_dir.to_string_lossy().replace('\'', "''");
        let bin_str = bin_dir.to_string_lossy().replace('\'', "''");
        let ps = format!(
            "$ProgressPreference='SilentlyContinue'; \
             Expand-Archive -Path '{zip_str}' -DestinationPath '{ext_str}' -Force; \
             Get-ChildItem -Path '{ext_str}' -Recurse -Include 'ffmpeg.exe','ffprobe.exe' | Copy-Item -Destination '{bin_str}' -Force"
        );
        let _ = run_hidden_std_cmd("powershell", &["-NoProfile", "-NonInteractive", "-Command", &ps]);
    }

    let _ = std::fs::remove_file(&zip_path);
    let _ = std::fs::remove_dir_all(&extract_dir);

    if managed.exists() {
        Ok(Some(bin_dir))
    } else {
        Ok(None)
    }
}

/// Ensures `yt-dlp.exe` is available (checks PATH first, then `%LOCALAPPDATA%\Splits\bin\yt-dlp.exe`,
/// automatically downloading the official binary from GitHub Releases if missing).
pub async fn ensure_ytdlp() -> Result<PathBuf> {
    // 1. Prefer managed Splits binary
    let managed = ytdlp_bin_path();
    if managed.exists() && managed.metadata().map(|m| m.len() > 1_000_000).unwrap_or(false) {
        return Ok(managed);
    }

    // 2. Check if user already has yt-dlp on PATH
    if let Ok(status) = run_hidden_std_cmd("yt-dlp", &["--version"]) {
        if status.success() {
            return Ok(PathBuf::from("yt-dlp"));
        }
    }

    // 3. Auto-download official yt-dlp.exe into %LOCALAPPDATA%\Splits\bin\
    if let Some(parent) = managed.parent() {
        std::fs::create_dir_all(parent)?;
    }
    let tmp = download_update_installer(YTDLP_RELEASE_URL, "yt-dlp.exe", |_| {}).await?;
    std::fs::copy(&tmp, &managed)?;
    let _ = std::fs::remove_file(&tmp);
    Ok(managed)
}

fn format_selector_for_quality(quality: Option<&str>) -> (&'static str, Option<&'static str>) {
    match quality.unwrap_or("best").to_ascii_lowercase().as_str() {
        "1080p" => (
            "bestvideo[height<=1080][ext=mp4]+bestaudio[ext=m4a]/bestvideo[height<=1080]+bestaudio/best[height<=1080]/best",
            Some("mp4"),
        ),
        "720p" => (
            "bestvideo[height<=720][ext=mp4]+bestaudio[ext=m4a]/bestvideo[height<=720]+bestaudio/best[height<=720]/best",
            Some("mp4"),
        ),
        "480p" => (
            "bestvideo[height<=480][ext=mp4]+bestaudio[ext=m4a]/bestvideo[height<=480]+bestaudio/best[height<=480]/best",
            Some("mp4"),
        ),
        "audio" | "m4a" | "mp3" => ("bestaudio[ext=m4a]/bestaudio/best", None),
        _ => (
            "bestvideo[ext=mp4]+bestaudio[ext=m4a]/bestvideo+bestaudio/best",
            Some("mp4"),
        ),
    }
}

pub struct YtDlpResult {
    pub final_path: PathBuf,
    pub total_bytes: u64,
}

/// Downloads a video/audio stream using `yt-dlp` with 16 concurrent fragments,
/// streaming live downloaded bytes & total size into `progress` and supporting cancellation.
pub async fn download_with_ytdlp<F>(
    url: &str,
    save_dir: &Path,
    quality: Option<&str>,
    max_fragments: u32,
    progress: Arc<LiveProgress>,
    cancel: CancellationToken,
    mut on_total_known: F,
) -> Result<YtDlpResult>
where
    F: FnMut(u64, Option<String>),
{
    let bin = ensure_ytdlp().await?;
    let ffmpeg_dir = ensure_ffmpeg().await.unwrap_or(None);
    std::fs::create_dir_all(save_dir)?;

    let (fmt, merge_ext) = format_selector_for_quality(quality);
    let output_template = save_dir
        .join("%(title).120B [%(height)sp].%(ext)s")
        .to_string_lossy()
        .to_string();

    let mut cmd = Command::new(&bin);
    cmd.args([
        "--no-playlist",
        "--progress",
        "--newline",
        "--no-warnings",
        "--concurrent-fragments",
        &max_fragments.clamp(1, 16).to_string(),
        "-f",
        fmt,
        "-o",
        &output_template,
        "--progress-template",
        "download:SPLITS_PROG|%(progress.downloaded_bytes)s|%(progress.total_bytes)s|%(progress.total_bytes_estimate)s",
        "--print",
        "after_move:SPLITS_FILE|%(filepath)s",
    ]);

    if let Some(ref ff_dir) = ffmpeg_dir {
        cmd.args(["--ffmpeg-location", &ff_dir.to_string_lossy()]);
    }
    if let Some(ext) = merge_ext {
        cmd.args(["--merge-output-format", ext]);
    }
    cmd.arg(url);
    cmd.stdout(Stdio::piped()).stderr(Stdio::piped());

    #[cfg(windows)]
    cmd.creation_flags(CREATE_NO_WINDOW);

    progress.active_connections.store(max_fragments.clamp(1, 16), Ordering::Relaxed);
    let mut child = cmd.spawn().map_err(|e| {
        EngineError::Other(format!("Failed to start yt-dlp engine: {e}"))
    })?;

    let stdout = child
        .stdout
        .take()
        .ok_or_else(|| EngineError::Other("Failed to capture yt-dlp stdout".to_string()))?;
    let stderr = child
        .stderr
        .take()
        .ok_or_else(|| EngineError::Other("Failed to capture yt-dlp stderr".to_string()))?;

    let mut out_lines = BufReader::new(stdout).lines();
    let mut err_lines_reader = BufReader::new(stderr).lines();
    let mut err_lines: Vec<String> = Vec::new();
    let mut final_file: Option<PathBuf> = None;
    let mut last_total: u64 = 0;
    let mut out_done = false;
    let mut err_done = false;

    let parse_line = |line: &str,
                      progress: &LiveProgress,
                      last_total: &mut u64,
                      final_file: &mut Option<PathBuf>,
                      on_total_known: &mut F| {
        if let Some(rest) = line.strip_prefix("SPLITS_PROG|") {
            let parts: Vec<&str> = rest.split('|').collect();
            if parts.len() >= 3 {
                let dl = parts[0].trim().parse::<u64>().unwrap_or(0);
                let total = parts[1]
                    .trim()
                    .parse::<u64>()
                    .ok()
                    .or_else(|| parts[2].trim().parse::<u64>().ok())
                    .unwrap_or(0);
                if dl > 0 {
                    progress.downloaded_bytes.store(dl, Ordering::Relaxed);
                }
                if total > 0 && total != *last_total {
                    *last_total = total;
                    on_total_known(total, None);
                }
            }
        } else if let Some(path_str) = line.strip_prefix("SPLITS_FILE|") {
            let p = PathBuf::from(path_str.trim());
            if let Some(fname) = p.file_name().and_then(|s| s.to_str()) {
                on_total_known(*last_total, Some(fname.to_string()));
            }
            *final_file = Some(p);
        }
    };

    while !out_done || !err_done {
        tokio::select! {
            _ = cancel.cancelled() => {
                let _ = child.kill().await;
                progress.active_connections.store(0, Ordering::Relaxed);
                return Err(EngineError::Cancelled);
            }
            res = out_lines.next_line(), if !out_done => {
                match res {
                    Ok(Some(line)) => parse_line(&line, &progress, &mut last_total, &mut final_file, &mut on_total_known),
                    _ => out_done = true,
                }
            }
            res = err_lines_reader.next_line(), if !err_done => {
                match res {
                    Ok(Some(line)) => {
                        if line.starts_with("SPLITS_PROG|") || line.starts_with("SPLITS_FILE|") {
                            parse_line(&line, &progress, &mut last_total, &mut final_file, &mut on_total_known);
                        } else if !line.trim().is_empty() {
                            err_lines.push(line);
                        }
                    }
                    _ => err_done = true,
                }
            }
        }
    }

    let status = child.wait().await?;
    progress.active_connections.store(0, Ordering::Relaxed);

    if !status.success() {
        let msg = err_lines
            .last()
            .cloned()
            .unwrap_or_else(|| format!("yt-dlp exited with code {:?}", status.code()));
        return Err(EngineError::Other(msg));
    }

    let path = final_file.unwrap_or_else(|| save_dir.join("video.mp4"));
    let final_size = path
        .metadata()
        .map(|m| m.len())
        .unwrap_or_else(|_| progress.downloaded_bytes.load(Ordering::Relaxed));
    progress.downloaded_bytes.store(final_size, Ordering::Relaxed);

    Ok(YtDlpResult {
        final_path: path,
        total_bytes: final_size,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn detects_youtube_and_video_urls() {
        assert!(is_video_platform_url("https://www.youtube.com/watch?v=ZDeaOBOvg5k"));
        assert!(is_video_platform_url("https://youtu.be/ZDeaOBOvg5k"));
        assert!(is_video_platform_url("https://www.youtube.com/shorts/abc123"));
        assert!(!is_video_platform_url("https://example.com/file.zip"));
        assert!(!is_video_platform_url("https://www.youtube.com/"));
    }
}
