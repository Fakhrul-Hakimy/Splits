use crate::config::AppConfig;
use crate::model::{EngineError, Result};
use crate::probe::sanitize_filename;
use crate::segmenter::{run_download, LiveProgress, RunOutcome, SegmentRunConfig};
use crate::storage::{unique_path, PositionalFile};
use crate::throttle::RateLimiter;
use crate::updater::download_update_installer;
use reqwest::header::{HeaderMap, HeaderName, HeaderValue, ACCEPT_ENCODING};
use reqwest::Client;
use serde::Deserialize;
use std::collections::HashMap;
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
    cmd.args(args).stdout(Stdio::null()).stderr(Stdio::null());
    #[cfg(windows)]
    cmd.creation_flags(CREATE_NO_WINDOW);
    cmd.status()
}

/// Returns true if `url` belongs to YouTube or another major video platform best resolved by yt-dlp.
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

pub async fn ensure_ffmpeg() -> Result<Option<PathBuf>> {
    let managed = ffmpeg_bin_path();
    if managed.exists() && managed.metadata().map(|m| m.len() > 5_000_000).unwrap_or(false) {
        return Ok(Some(managed));
    }

    if let Ok(status) = run_hidden_std_cmd("ffmpeg", &["-version"]) {
        if status.success() {
            return Ok(Some(PathBuf::from("ffmpeg")));
        }
    }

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
        Ok(Some(managed))
    } else {
        Ok(None)
    }
}

pub async fn ensure_ytdlp() -> Result<PathBuf> {
    let managed = ytdlp_bin_path();
    if managed.exists() && managed.metadata().map(|m| m.len() > 1_000_000).unwrap_or(false) {
        return Ok(managed);
    }

    if let Ok(status) = run_hidden_std_cmd("yt-dlp", &["--version"]) {
        if status.success() {
            return Ok(PathBuf::from("yt-dlp"));
        }
    }

    if let Some(parent) = managed.parent() {
        std::fs::create_dir_all(parent)?;
    }
    let tmp = download_update_installer(YTDLP_RELEASE_URL, "yt-dlp.exe", |_| {}).await?;
    std::fs::copy(&tmp, &managed)?;
    let _ = std::fs::remove_file(&tmp);
    Ok(managed)
}

fn format_selector_for_quality(quality: Option<&str>) -> (&'static str, &'static str) {
    match quality.unwrap_or("best").to_ascii_lowercase().as_str() {
        "1080p" => (
            "bestvideo[height<=1080][ext=mp4]+bestaudio[ext=m4a]/bestvideo[height<=1080]+bestaudio/best[height<=1080]/best",
            "mp4",
        ),
        "720p" => (
            "bestvideo[height<=720][ext=mp4]+bestaudio[ext=m4a]/bestvideo[height<=720]+bestaudio/best[height<=720]/best",
            "mp4",
        ),
        "480p" => (
            "bestvideo[height<=480][ext=mp4]+bestaudio[ext=m4a]/bestvideo[height<=480]+bestaudio/best[height<=480]/best",
            "mp4",
        ),
        "audio" | "m4a" | "mp3" => ("bestaudio[ext=m4a]/bestaudio/best", "m4a"),
        _ => (
            "bestvideo[ext=mp4]+bestaudio[ext=m4a]/bestvideo+bestaudio/best",
            "mp4",
        ),
    }
}

#[derive(Debug, Deserialize)]
struct YtResolvedFormat {
    url: Option<String>,
    protocol: Option<String>,
    ext: Option<String>,
    filesize: Option<u64>,
    filesize_approx: Option<u64>,
    height: Option<u64>,
    #[serde(default)]
    http_headers: HashMap<String, String>,
}

#[derive(Debug, Deserialize)]
struct YtResolvedInfo {
    title: Option<String>,
    ext: Option<String>,
    url: Option<String>,
    protocol: Option<String>,
    filesize: Option<u64>,
    filesize_approx: Option<u64>,
    height: Option<u64>,
    #[serde(default)]
    http_headers: HashMap<String, String>,
    #[serde(default)]
    requested_formats: Vec<YtResolvedFormat>,
}

struct DirectTrack {
    url: String,
    ext: String,
    size: Option<u64>,
    headers: HeaderMap,
}

fn build_yt_headers(raw: &HashMap<String, String>) -> HeaderMap {
    let mut map = HeaderMap::new();
    for (k, v) in raw {
        if k.eq_ignore_ascii_case("accept-encoding") {
            continue;
        }
        if let (Ok(name), Ok(val)) = (
            HeaderName::from_bytes(k.as_bytes()),
            HeaderValue::from_str(v),
        ) {
            map.insert(name, val);
        }
    }
    map.insert(ACCEPT_ENCODING, HeaderValue::from_static("identity"));
    map
}

fn is_direct_http(protocol: Option<&str>, url: &str) -> bool {
    let proto_ok = matches!(protocol.unwrap_or("https"), "https" | "http");
    proto_ok && (url.starts_with("https://") || url.starts_with("http://")) && !url.contains(".m3u8")
}

async fn resolve_with_ytdlp(
    bin: &Path,
    url: &str,
    fmt: &str,
    cancel: &CancellationToken,
) -> Result<YtResolvedInfo> {
    let mut cmd = Command::new(bin);
    cmd.args(["--no-playlist", "--no-warnings", "-f", fmt, "-j", url]);
    cmd.stdout(Stdio::piped()).stderr(Stdio::piped());
    cmd.kill_on_drop(true);
    #[cfg(windows)]
    cmd.creation_flags(CREATE_NO_WINDOW);

    let child = cmd.spawn()?;
    let output = tokio::select! {
        _ = cancel.cancelled() => return Err(EngineError::Cancelled),
        res = child.wait_with_output() => res?,
    };

    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr);
        return Err(EngineError::Other(
            stderr.lines().last().unwrap_or("yt-dlp resolve failed").to_string(),
        ));
    }

    let stdout = String::from_utf8_lossy(&output.stdout);
    let info: YtResolvedInfo = serde_json::from_str(stdout.trim())?;
    Ok(info)
}

async fn mux_video_audio(
    ffmpeg_bin: &Path,
    video_path: &Path,
    audio_path: &Path,
    output_path: &Path,
    cancel: &CancellationToken,
) -> Result<()> {
    let mut cmd = Command::new(ffmpeg_bin);
    cmd.args([
        "-y",
        "-i",
        &video_path.to_string_lossy(),
        "-i",
        &audio_path.to_string_lossy(),
        "-c",
        "copy",
        "-movflags",
        "+faststart",
        &output_path.to_string_lossy(),
    ]);
    cmd.stdout(Stdio::null()).stderr(Stdio::piped());
    cmd.kill_on_drop(true);
    #[cfg(windows)]
    cmd.creation_flags(CREATE_NO_WINDOW);

    let child = cmd.spawn()?;
    let out = tokio::select! {
        _ = cancel.cancelled() => return Err(EngineError::Cancelled),
        res = child.wait_with_output() => res?,
    };
    if !out.status.success() {
        let err = String::from_utf8_lossy(&out.stderr);
        return Err(EngineError::Other(format!(
            "FFmpeg merge failed: {}",
            err.lines().last().unwrap_or("unknown error")
        )));
    }
    Ok(())
}

pub struct YtDlpResult {
    pub final_path: PathBuf,
    pub total_bytes: u64,
}

/// Resolves YouTube/video streams via `yt-dlp -j`, then downloads them using
/// Splits' own 16-segment pure-Rust engine (real multi-TCP speed + live segment bars + live %/MB/s/ETA),
/// and losslessly merges video + audio with hidden `ffmpeg -c copy`!
#[allow(clippy::too_many_arguments)]
pub async fn download_with_ytdlp<F>(
    client: Client,
    url: &str,
    save_dir: &Path,
    quality: Option<&str>,
    max_segments: u32,
    progress: Arc<LiveProgress>,
    rate_limiter: Arc<RateLimiter>,
    cancel: CancellationToken,
    mut on_meta: F,
) -> Result<YtDlpResult>
where
    F: FnMut(u64, Option<String>),
{
    let bin = tokio::select! {
        _ = cancel.cancelled() => return Err(EngineError::Cancelled),
        res = ensure_ytdlp() => res?,
    };
    let ffmpeg_bin = tokio::select! {
        _ = cancel.cancelled() => return Err(EngineError::Cancelled),
        res = ensure_ffmpeg() => res.unwrap_or(None),
    };
    std::fs::create_dir_all(save_dir)?;

    let (fmt, target_ext) = format_selector_for_quality(quality);

    // Step 1: Resolve deciphered direct stream URLs + exact headers via `yt-dlp -j`
    let resolved_info = match resolve_with_ytdlp(&bin, url, fmt, &cancel).await {
        Ok(info) => Some(info),
        Err(EngineError::Cancelled) => return Err(EngineError::Cancelled),
        Err(_) => None,
    };
    if cancel.is_cancelled() {
        return Err(EngineError::Cancelled);
    }

    if let Some(info) = resolved_info {
        let title = sanitize_filename(info.title.as_deref().unwrap_or("video"));
        let height_tag = info
            .requested_formats
            .iter()
            .filter_map(|f| f.height)
            .max()
            .or(info.height)
            .map(|h| format!(" [{h}p]"))
            .unwrap_or_default();

        let mut tracks: Vec<DirectTrack> = Vec::new();
        if !info.requested_formats.is_empty() {
            for f in &info.requested_formats {
                if let Some(ref u) = f.url {
                    if is_direct_http(f.protocol.as_deref(), u) {
                        tracks.push(DirectTrack {
                            url: u.clone(),
                            ext: f.ext.clone().unwrap_or_else(|| target_ext.to_string()),
                            size: f.filesize.or(f.filesize_approx),
                            headers: build_yt_headers(&f.http_headers),
                        });
                    }
                }
            }
        } else if let Some(ref u) = info.url {
            if is_direct_http(info.protocol.as_deref(), u) {
                tracks.push(DirectTrack {
                    url: u.clone(),
                    ext: info.ext.clone().unwrap_or_else(|| target_ext.to_string()),
                    size: info.filesize.or(info.filesize_approx),
                    headers: build_yt_headers(&info.http_headers),
                });
            }
        }

        // Only use pure-Rust multi-segment fast path when all tracks are direct HTTP (and ffmpeg exists if 2 tracks)
        let can_fast_path = !tracks.is_empty() && (tracks.len() == 1 || ffmpeg_bin.is_some());

        if can_fast_path {
            let final_ext = if tracks.len() == 1 {
                tracks[0].ext.as_str()
            } else {
                target_ext
            };
            let display_name = format!("{title}{height_tag}.{final_ext}");

            // Probe exact byte sizes if yt-dlp didn't include filesize
            let mut total_size: u64 = 0;
            for tr in &mut tracks {
                if cancel.is_cancelled() {
                    return Err(EngineError::Cancelled);
                }
                if tr.size.is_none() {
                    let probe_res = tokio::select! {
                        _ = cancel.cancelled() => return Err(EngineError::Cancelled),
                        p = crate::probe::probe_url(&client, &tr.url, &tr.headers, None) => p,
                    };
                    if let Ok(p) = probe_res {
                        tr.size = p.total_bytes;
                    }
                }
                total_size += tr.size.unwrap_or(0);
            }
            on_meta(total_size, Some(display_name.clone()));

            if tracks.len() == 1 {
                let tr = &tracks[0];
                let desired = unique_path(&save_dir.join(&display_name));
                let file = PositionalFile::open_or_create(&desired, tr.size)?;
                let run_cfg = SegmentRunConfig {
                    url: tr.url.clone(),
                    headers: tr.headers.clone(),
                    total_bytes: tr.size,
                    supports_range: tr.size.is_some(),
                    max_segments,
                    etag: None,
                    last_modified: None,
                    initial_segments: vec![],
                };
                match run_download(
                    client,
                    file.clone(),
                    run_cfg,
                    Arc::clone(&progress),
                    rate_limiter,
                    cancel,
                )
                .await?
                {
                    RunOutcome::Paused => return Err(EngineError::Cancelled),
                    RunOutcome::Completed => {
                        let final_path = file.finalize(&desired)?;
                        let len = final_path.metadata().map(|m| m.len()).unwrap_or(total_size);
                        return Ok(YtDlpResult {
                            final_path,
                            total_bytes: len,
                        });
                    }
                }
            } else {
                // 2 tracks (Video + Audio): download Video with 16 Rust segments, then Audio with 8 Rust segments,
                // updating combined progress continuously, then mux losslessly with hidden `ffmpeg -c copy`!
                let tmp_dir = std::env::temp_dir().join("Splits-Mux");
                std::fs::create_dir_all(&tmp_dir)?;
                let run_uid = uuid::Uuid::new_v4().to_string();
                let mut downloaded_paths: Vec<PathBuf> = Vec::with_capacity(2);
                let mut base_offset: u64 = 0;

                for (idx, tr) in tracks.iter().enumerate() {
                    let temp_target = tmp_dir.join(format!("{run_uid}_track{idx}.{}", tr.ext));
                    let file = PositionalFile::open_or_create(&temp_target, tr.size)?;
                    let track_progress = Arc::new(LiveProgress::new(0, vec![]));

                    // Forward track_progress into outer `progress` in real time
                    let outer_progress = Arc::clone(&progress);
                    let inner_progress = Arc::clone(&track_progress);
                    let bridge_cancel = CancellationToken::new();
                    let bridge_stop = bridge_cancel.clone();
                    let offset_so_far = base_offset;
                    let bridge = tokio::spawn(async move {
                        let mut tick = tokio::time::interval(std::time::Duration::from_millis(120));
                        loop {
                            tokio::select! {
                                _ = bridge_stop.cancelled() => break,
                                _ = tick.tick() => {
                                    let (dl, active, segs) = inner_progress.snapshot();
                                    outer_progress.downloaded_bytes.store(offset_so_far + dl, Ordering::Relaxed);
                                    outer_progress.active_connections.store(active, Ordering::Relaxed);
                                    *outer_progress.segments.lock().unwrap() = segs;
                                }
                            }
                        }
                    });

                    let run_cfg = SegmentRunConfig {
                        url: tr.url.clone(),
                        headers: tr.headers.clone(),
                        total_bytes: tr.size,
                        supports_range: tr.size.is_some(),
                        max_segments: if idx == 0 { max_segments } else { max_segments.min(8) },
                        etag: None,
                        last_modified: None,
                        initial_segments: vec![],
                    };

                    let res = run_download(
                        client.clone(),
                        file.clone(),
                        run_cfg,
                        Arc::clone(&track_progress),
                        Arc::clone(&rate_limiter),
                        cancel.clone(),
                    )
                    .await;
                    bridge_cancel.cancel();
                    let _ = bridge.await;

                    match res? {
                        RunOutcome::Paused => {
                            let _ = std::fs::remove_file(PositionalFile::part_path_for(&temp_target));
                            for p in downloaded_paths {
                                let _ = std::fs::remove_file(p);
                            }
                            return Err(EngineError::Cancelled);
                        }
                        RunOutcome::Completed => {
                            let finished_track = file.finalize(&temp_target)?;
                            let track_len = finished_track
                                .metadata()
                                .map(|m| m.len())
                                .unwrap_or_else(|_| track_progress.downloaded_bytes.load(Ordering::Relaxed));
                            base_offset += track_len;
                            progress.downloaded_bytes.store(base_offset, Ordering::Relaxed);
                            downloaded_paths.push(finished_track);
                        }
                    }
                }

                // Lossless merge via hidden `ffmpeg -c copy` (< 0.5s!)
                let desired_final = unique_path(&save_dir.join(&display_name));
                let ff = ffmpeg_bin.unwrap();
                let mux_res = mux_video_audio(&ff, &downloaded_paths[0], &downloaded_paths[1], &desired_final, &cancel).await;
                for p in downloaded_paths {
                    let _ = std::fs::remove_file(p);
                }
                mux_res?;

                let final_size = desired_final.metadata().map(|m| m.len()).unwrap_or(base_offset);
                progress.downloaded_bytes.store(final_size, Ordering::Relaxed);
                progress.active_connections.store(0, Ordering::Relaxed);
                return Ok(YtDlpResult {
                    final_path: desired_final,
                    total_bytes: final_size,
                });
            }
        }
    }

    // Fallback: yt-dlp direct download (with `--no-quiet` + `PYTHONUNBUFFERED=1` so live progress always streams)
    fallback_ytdlp_process(&bin, ffmpeg_bin.as_deref(), url, save_dir, fmt, target_ext, max_segments, progress, cancel, on_meta).await
}

#[allow(clippy::too_many_arguments)]
async fn fallback_ytdlp_process<F>(
    bin: &Path,
    ffmpeg_bin: Option<&Path>,
    url: &str,
    save_dir: &Path,
    fmt: &str,
    target_ext: &str,
    max_fragments: u32,
    progress: Arc<LiveProgress>,
    cancel: CancellationToken,
    mut on_meta: F,
) -> Result<YtDlpResult>
where
    F: FnMut(u64, Option<String>),
{
    let output_template = save_dir
        .join("%(title).120B [%(height)sp].%(ext)s")
        .to_string_lossy()
        .to_string();

    let mut cmd = Command::new(bin);
    cmd.env("PYTHONUNBUFFERED", "1");
    cmd.args([
        "--no-playlist",
        "--no-quiet",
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

    if let Some(ff) = ffmpeg_bin {
        if let Some(parent) = ff.parent().filter(|p| !p.as_os_str().is_empty()) {
            cmd.args(["--ffmpeg-location", &parent.to_string_lossy()]);
        }
    }
    if target_ext == "mp4" {
        cmd.args(["--merge-output-format", "mp4"]);
    }
    cmd.arg(url);
    cmd.stdout(Stdio::piped()).stderr(Stdio::piped());
    cmd.kill_on_drop(true);

    #[cfg(windows)]
    cmd.creation_flags(CREATE_NO_WINDOW);

    progress.active_connections.store(max_fragments.clamp(1, 16), Ordering::Relaxed);
    let mut child = cmd.spawn().map_err(|e| EngineError::Other(e.to_string()))?;
    let stdout = child.stdout.take().unwrap();
    let stderr = child.stderr.take().unwrap();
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
                      on_meta: &mut F| {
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
                    on_meta(total, None);
                }
            }
        } else if let Some(path_str) = line.strip_prefix("SPLITS_FILE|") {
            let p = PathBuf::from(path_str.trim());
            if let Some(fname) = p.file_name().and_then(|s| s.to_str()) {
                on_meta(*last_total, Some(fname.to_string()));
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
                    Ok(Some(line)) => parse_line(&line, &progress, &mut last_total, &mut final_file, &mut on_meta),
                    _ => out_done = true,
                }
            }
            res = err_lines_reader.next_line(), if !err_done => {
                match res {
                    Ok(Some(line)) => {
                        if line.starts_with("SPLITS_PROG|") || line.starts_with("SPLITS_FILE|") {
                            parse_line(&line, &progress, &mut last_total, &mut final_file, &mut on_meta);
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
        return Err(EngineError::Other(
            err_lines.last().cloned().unwrap_or_else(|| "yt-dlp failed".to_string()),
        ));
    }

    let path = final_file.unwrap_or_else(|| save_dir.join("video.mp4"));
    let final_size = path.metadata().map(|m| m.len()).unwrap_or(last_total);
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
