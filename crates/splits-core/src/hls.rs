use crate::model::{EngineError, Result, SegmentState};
use crate::segmenter::LiveProgress;
use crate::storage::{unique_path, PositionalFile};
use crate::throttle::RateLimiter;
use reqwest::header::HeaderMap;
use reqwest::Client;
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
use std::sync::Arc;
use tokio::io::{AsyncBufReadExt, BufReader};
use tokio::process::Command;
use tokio::sync::Semaphore;
use tokio_util::sync::CancellationToken;
use url::Url;

#[cfg(windows)]
const CREATE_NO_WINDOW: u32 = 0x0800_0000;

pub struct HlsDownloadResult {
    pub final_path: PathBuf,
    pub total_bytes: u64,
}

/// Pure-Rust + FFmpeg HLS (.m3u8) downloader.
/// Handles master/media playlists, separate audio tracks, fMP4 (`#EXT-X-MAP`),
/// disguised anime `.ts` segments with fake image headers, AES-128 encryption,
/// and lossless remuxing into a single playable `.mp4` file.
pub fn is_hls_url_or_mime(url: &str, mime: Option<&str>) -> bool {
    let lower_url = url.to_ascii_lowercase();
    if lower_url.contains(".m3u8") || lower_url.contains("/m3u8") {
        return true;
    }
    if let Some(m) = mime {
        let lm = m.to_ascii_lowercase();
        if lm.contains("mpegurl") || lm.contains("m3u8") {
            return true;
        }
    }
    false
}

pub fn is_hls_task(
    url: &str,
    final_url: Option<&str>,
    mime: Option<&str>,
    task_headers: &HashMap<String, String>,
) -> bool {
    if task_headers
        .iter()
        .any(|(k, v)| k.eq_ignore_ascii_case("x-splits-is-hls") && v == "1")
    {
        return true;
    }
    if is_hls_url_or_mime(url, mime) {
        return true;
    }
    if let Some(fu) = final_url {
        if is_hls_url_or_mime(fu, mime) {
            return true;
        }
    }
    false
}

pub fn ensure_mp4_filename(filename: &str) -> String {
    let lower = filename.to_ascii_lowercase();
    if lower.ends_with(".mp4") {
        return filename.to_string();
    }
    for ext in [".m3u8", ".m3u", ".ts", ".txt", ".bin"] {
        if lower.ends_with(ext) && filename.len() > ext.len() {
            let stem = &filename[..filename.len() - ext.len()];
            return format!("{stem}.mp4");
        }
    }
    format!("{filename}.mp4")
}

struct ParsedMediaPlaylist {
    media_url: String,
    init_map_url: Option<String>,
    seg_urls: Vec<String>,
    is_encrypted: bool,
    has_byterange: bool,
}

struct ResolvedHlsPlan {
    video: ParsedMediaPlaylist,
    audio_playlist_url: Option<String>,
}

fn extract_attr(line: &str, attr_name: &str) -> Option<String> {
    // Match `ATTR="value"` or `ATTR=value` case-insensitively
    let upper = line.to_ascii_uppercase();
    let needle = format!("{}=", attr_name.to_ascii_uppercase());
    let mut search_from = 0usize;
    while let Some(pos) = upper[search_from..].find(&needle) {
        let abs = search_from + pos;
        let boundary_ok = abs == 0
            || matches!(
                line.as_bytes()[abs - 1],
                b',' | b':' | b' ' | b'\t'
            );
        if boundary_ok {
            let rest = &line[abs + needle.len()..];
            if let Some(after_quote) = rest.strip_prefix('"') {
                if let Some(end_q) = after_quote.find('"') {
                    return Some(after_quote[..end_q].to_string());
                }
            } else {
                let end = rest.find(',').unwrap_or(rest.len());
                let val = rest[..end].trim();
                if !val.is_empty() {
                    return Some(val.to_string());
                }
            }
        }
        search_from = abs + needle.len();
    }
    None
}

async fn fetch_text(
    client: &Client,
    url: &str,
    headers: &HeaderMap,
    cancel: &CancellationToken,
) -> Result<(String, String)> {
    let resp = tokio::select! {
        _ = cancel.cancelled() => return Err(EngineError::Cancelled),
        r = client.get(url).headers(headers.clone()).send() => r?,
    };
    if !resp.status().is_success() {
        return Err(EngineError::HttpStatus {
            status: resp.status().as_u16(),
            message: format!("Failed to fetch HLS playlist ({url})"),
        });
    }
    let final_url = resp.url().to_string();
    let body = tokio::select! {
        _ = cancel.cancelled() => return Err(EngineError::Cancelled),
        t = resp.text() => t?,
    };
    Ok((final_url, body))
}

fn parse_media_playlist(media_url: String, body: &str) -> Result<ParsedMediaPlaylist> {
    let base = Url::parse(&media_url).map_err(|e| EngineError::InvalidUrl(e.to_string()))?;
    let mut init_map_url: Option<String> = None;
    let mut seg_urls: Vec<String> = Vec::new();
    let mut is_encrypted = false;
    let mut has_byterange = false;

    for line in body.lines() {
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        if trimmed.starts_with('#') {
            let upper = trimmed.to_ascii_uppercase();
            if upper.starts_with("#EXT-X-KEY:") {
                let method = extract_attr(trimmed, "METHOD")
                    .unwrap_or_default()
                    .to_ascii_uppercase();
                if !method.is_empty() && method != "NONE" {
                    is_encrypted = true;
                }
            } else if upper.starts_with("#EXT-X-MAP:") {
                if let Some(uri) = extract_attr(trimmed, "URI") {
                    if let Ok(resolved) = base.join(&uri) {
                        init_map_url = Some(resolved.to_string());
                    }
                }
            } else if upper.starts_with("#EXT-X-BYTERANGE:") {
                has_byterange = true;
            }
            continue;
        }
        if let Ok(resolved) = base.join(trimmed) {
            seg_urls.push(resolved.to_string());
        }
    }

    Ok(ParsedMediaPlaylist {
        media_url,
        init_map_url,
        seg_urls,
        is_encrypted,
        has_byterange,
    })
}

async fn resolve_hls_plan(
    client: &Client,
    playlist_url: &str,
    headers: &HeaderMap,
    cancel: &CancellationToken,
) -> Result<ResolvedHlsPlan> {
    let mut current_url = playlist_url.to_string();
    let mut chosen_audio_url: Option<String> = None;

    for _hop in 0..4 {
        let (final_url, body) = fetch_text(client, &current_url, headers, cancel).await?;
        if !body.to_ascii_uppercase().contains("#EXT-X-STREAM-INF") {
            let video = parse_media_playlist(final_url, &body)?;
            return Ok(ResolvedHlsPlan {
                video,
                audio_playlist_url: chosen_audio_url,
            });
        }

        let base = Url::parse(&final_url).map_err(|e| EngineError::InvalidUrl(e.to_string()))?;

        // Collect separate audio tracks declared via `#EXT-X-MEDIA:TYPE=AUDIO,...`
        let mut audio_groups: HashMap<String, String> = HashMap::new();
        let mut default_audio: Option<String> = None;
        for line in body.lines() {
            let trimmed = line.trim();
            if trimmed.to_ascii_uppercase().starts_with("#EXT-X-MEDIA:") {
                let media_type = extract_attr(trimmed, "TYPE")
                    .unwrap_or_default()
                    .to_ascii_uppercase();
                if media_type == "AUDIO" {
                    if let Some(uri) = extract_attr(trimmed, "URI") {
                        if let Ok(resolved) = base.join(&uri) {
                            let resolved_str = resolved.to_string();
                            let is_default = extract_attr(trimmed, "DEFAULT")
                                .map(|v| v.eq_ignore_ascii_case("YES"))
                                .unwrap_or(false);
                            if let Some(group_id) = extract_attr(trimmed, "GROUP-ID") {
                                if is_default || !audio_groups.contains_key(&group_id) {
                                    audio_groups.insert(group_id, resolved_str.clone());
                                }
                            }
                            if is_default || default_audio.is_none() {
                                default_audio = Some(resolved_str);
                            }
                        }
                    }
                }
            }
        }

        // Pick the highest BANDWIDTH video variant
        let mut best_bw: u64 = 0;
        let mut best_url: Option<String> = None;
        let mut best_audio_group: Option<String> = None;
        let mut pending_bw: Option<u64> = None;
        let mut pending_audio: Option<String> = None;

        for line in body.lines() {
            let trimmed = line.trim();
            if trimmed.to_ascii_uppercase().starts_with("#EXT-X-STREAM-INF:") {
                let bw = extract_attr(trimmed, "BANDWIDTH")
                    .and_then(|v| v.parse::<u64>().ok())
                    .or_else(|| {
                        extract_attr(trimmed, "AVERAGE-BANDWIDTH").and_then(|v| v.parse::<u64>().ok())
                    })
                    .unwrap_or(1);
                pending_bw = Some(bw);
                pending_audio = extract_attr(trimmed, "AUDIO");
            } else if !trimmed.is_empty() && !trimmed.starts_with('#') {
                if let Some(bw) = pending_bw.take() {
                    let audio_grp = pending_audio.take();
                    if bw >= best_bw {
                        if let Ok(resolved) = base.join(trimmed) {
                            best_bw = bw;
                            best_url = Some(resolved.to_string());
                            best_audio_group = audio_grp;
                        }
                    }
                }
            }
        }

        if let Some(grp) = best_audio_group {
            if let Some(audio_u) = audio_groups.get(&grp) {
                chosen_audio_url = Some(audio_u.clone());
            }
        } else if chosen_audio_url.is_none() && default_audio.is_some() {
            chosen_audio_url = default_audio;
        }

        match best_url {
            Some(next_url) if next_url != final_url => current_url = next_url,
            _ => {
                let video = parse_media_playlist(final_url, &body)?;
                return Ok(ResolvedHlsPlan {
                    video,
                    audio_playlist_url: chosen_audio_url,
                });
            }
        }
    }

    Err(EngineError::Other(
        "HLS master playlist nested too deeply".to_string(),
    ))
}

/// Strips disguised image headers (PNG/GIF/JPEG/BMP camouflage used by some streaming CDNs)
/// so MPEG-TS segments begin cleanly on a `0x47` sync byte.
fn strip_fake_image_header(data: &[u8]) -> &[u8] {
    if data.is_empty() || data[0] == 0x47 {
        return data;
    }
    let scan_limit = data.len().min(2048);
    if data.len() >= 188 * 2 + 1 {
        for i in 1..scan_limit {
            if i + 376 < data.len()
                && data[i] == 0x47
                && data[i + 188] == 0x47
                && data[i + 376] == 0x47
            {
                return &data[i..];
            }
        }
    }
    data
}

fn update_hls_visual_segments(progress: &LiveProgress, completed: usize, total: usize) {
    let slots = 16usize.min(total.max(1));
    let mut segs = Vec::with_capacity(slots);
    for s in 0..slots {
        let start_idx = (s * total) / slots;
        let end_idx = (((s + 1) * total) / slots).max(start_idx + 1);
        let span = (end_idx - start_idx) as u64;
        let done_in_slot = if completed >= end_idx {
            span
        } else if completed > start_idx {
            (completed - start_idx) as u64
        } else {
            0
        };
        segs.push(SegmentState {
            id: s as u32,
            start_byte: start_idx as u64,
            end_byte: (end_idx - 1) as u64,
            downloaded_bytes: done_in_slot,
            active: done_in_slot > 0 && done_in_slot < span,
            finished: done_in_slot >= span,
        });
    }
    *progress.segments.lock().unwrap() = segs;
}

#[allow(clippy::too_many_arguments)]
async fn download_segments_to_file<F>(
    client: &Client,
    headers: &HeaderMap,
    playlist: &ParsedMediaPlaylist,
    target_path: &Path,
    max_workers: u32,
    progress: Arc<LiveProgress>,
    rate_limiter: Arc<RateLimiter>,
    cancel: CancellationToken,
    mut on_estimate: F,
) -> Result<(PathBuf, u64)>
where
    F: FnMut(u64),
{
    let file = PositionalFile::open_or_create(target_path, None)?;
    let mut write_offset: u64 = 0;

    // 1. Download optional fMP4 initialization segment (#EXT-X-MAP) first
    if let Some(ref map_url) = playlist.init_map_url {
        let init_data = fetch_hls_segment(client, map_url, headers, &cancel).await?;
        file.write_all_at(write_offset, &init_data)?;
        let len = init_data.len() as u64;
        write_offset += len;
        progress.downloaded_bytes.fetch_add(len, Ordering::Relaxed);
    }

    let total_segs = playlist.seg_urls.len();
    let is_fmp4 = playlist.init_map_url.is_some();
    let workers = (max_workers as usize).clamp(1, 16);
    let sem = Arc::new(Semaphore::new(workers));
    let completed_segs = Arc::new(AtomicUsize::new(0));
    let track_bytes = Arc::new(AtomicU64::new(write_offset));

    update_hls_visual_segments(&progress, 0, total_segs);

    for chunk_start in (0..total_segs).step_by(workers) {
        if cancel.is_cancelled() {
            let _ = std::fs::remove_file(PositionalFile::part_path_for(target_path));
            return Err(EngineError::Cancelled);
        }
        let chunk_end = (chunk_start + workers).min(total_segs);
        let mut handles = Vec::with_capacity(chunk_end - chunk_start);

        for idx in chunk_start..chunk_end {
            let permit = tokio::select! {
                _ = cancel.cancelled() => {
                    let _ = std::fs::remove_file(PositionalFile::part_path_for(target_path));
                    return Err(EngineError::Cancelled);
                }
                p = Arc::clone(&sem).acquire_owned() => p.map_err(|e| EngineError::Other(e.to_string()))?,
            };
            let client = client.clone();
            let headers = headers.clone();
            let seg_url = playlist.seg_urls[idx].clone();
            let progress = Arc::clone(&progress);
            let rate_limiter = Arc::clone(&rate_limiter);
            let cancel = cancel.clone();

            handles.push(tokio::spawn(async move {
                let _permit = permit;
                progress.active_connections.fetch_add(1, Ordering::Relaxed);
                let res = fetch_hls_segment(&client, &seg_url, &headers, &cancel).await;
                progress.active_connections.fetch_sub(1, Ordering::Relaxed);
                let data = res?;
                let len = data.len() as u64;
                progress.downloaded_bytes.fetch_add(len, Ordering::Relaxed);
                if rate_limiter.get_limit() > 0 {
                    tokio::select! {
                        _ = cancel.cancelled() => return Err(EngineError::Cancelled),
                        _ = rate_limiter.acquire(len) => {}
                    }
                }
                Ok::<Vec<u8>, EngineError>(data)
            }));
        }

        for h in handles {
            let raw_data = h
                .await
                .map_err(|e| EngineError::Other(e.to_string()))??;
            let payload = if is_fmp4 {
                raw_data.as_slice()
            } else {
                strip_fake_image_header(&raw_data)
            };
            file.write_all_at(write_offset, payload)?;
            write_offset += payload.len() as u64;
            let done = completed_segs.fetch_add(1, Ordering::Relaxed) + 1;
            let cur_bytes = track_bytes.fetch_add(payload.len() as u64, Ordering::Relaxed)
                + payload.len() as u64;
            update_hls_visual_segments(&progress, done, total_segs);
            if done > 0 && total_segs > 0 {
                let est = ((cur_bytes as u128 * total_segs as u128) / done as u128) as u64;
                on_estimate(est.max(cur_bytes));
            }
        }
    }

    let finalized = file.finalize(target_path)?;
    Ok((finalized, write_offset))
}

fn format_ffmpeg_headers(headers: &HeaderMap) -> (Option<String>, Option<String>) {
    let mut user_agent: Option<String> = None;
    let mut lines = String::new();
    for (name, value) in headers.iter() {
        let Ok(val_str) = value.to_str() else {
            continue;
        };
        let key = name.as_str();
        if key.eq_ignore_ascii_case("accept-encoding") || key.eq_ignore_ascii_case("range") {
            continue;
        }
        if key.eq_ignore_ascii_case("user-agent") {
            user_agent = Some(val_str.to_string());
            continue;
        }
        lines.push_str(key);
        lines.push_str(": ");
        lines.push_str(val_str);
        lines.push_str("\r\n");
    }
    let header_block = if lines.is_empty() { None } else { Some(lines) };
    (user_agent, header_block)
}

async fn run_ffmpeg_remux(
    ffmpeg_bin: &Path,
    inputs: &[&Path],
    output_path: &Path,
    use_aac_bsf: bool,
    cancel: &CancellationToken,
) -> Result<()> {
    let mut cmd = Command::new(ffmpeg_bin);
    cmd.arg("-y");
    for inp in inputs {
        cmd.args(["-i", &inp.to_string_lossy()]);
    }
    cmd.args(["-c", "copy"]);
    if use_aac_bsf {
        cmd.args(["-bsf:a", "aac_adtstoasc"]);
    }
    cmd.args(["-movflags", "+faststart", &output_path.to_string_lossy()]);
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
            "FFmpeg remux failed: {}",
            err.lines().last().unwrap_or("unknown error")
        )));
    }
    Ok(())
}

async fn download_hls_via_ffmpeg(
    ffmpeg_bin: &Path,
    playlist_url: &str,
    headers: &HeaderMap,
    output_path: &Path,
    use_aac_bsf: bool,
    progress: Arc<LiveProgress>,
    cancel: CancellationToken,
) -> Result<u64> {
    let (ua, hdr_block) = format_ffmpeg_headers(headers);
    let mut cmd = Command::new(ffmpeg_bin);
    cmd.args([
        "-y",
        "-loglevel",
        "error",
        "-allowed_extensions",
        "ALL",
        "-protocol_whitelist",
        "file,http,https,tcp,tls,crypto,data",
    ]);
    if let Some(ref ua_val) = ua {
        cmd.args(["-user_agent", ua_val]);
    }
    if let Some(ref h) = hdr_block {
        cmd.args(["-headers", h]);
    }
    cmd.args(["-i", playlist_url, "-c", "copy"]);
    if use_aac_bsf {
        cmd.args(["-bsf:a", "aac_adtstoasc"]);
    }
    cmd.args([
        "-movflags",
        "+faststart",
        "-progress",
        "pipe:1",
        &output_path.to_string_lossy(),
    ]);
    cmd.stdout(Stdio::piped()).stderr(Stdio::piped());
    cmd.kill_on_drop(true);
    #[cfg(windows)]
    cmd.creation_flags(CREATE_NO_WINDOW);

    progress.active_connections.store(1, Ordering::Relaxed);
    let mut child = cmd.spawn().map_err(|e| EngineError::Other(e.to_string()))?;
    let stdout = child.stdout.take().unwrap();
    let stderr = child.stderr.take().unwrap();
    let mut out_lines = BufReader::new(stdout).lines();
    let mut err_lines = BufReader::new(stderr).lines();
    let mut last_err: Option<String> = None;
    let mut out_done = false;
    let mut err_done = false;

    while !out_done || !err_done {
        tokio::select! {
            _ = cancel.cancelled() => {
                let _ = child.kill().await;
                progress.active_connections.store(0, Ordering::Relaxed);
                let _ = std::fs::remove_file(output_path);
                return Err(EngineError::Cancelled);
            }
            res = out_lines.next_line(), if !out_done => {
                match res {
                    Ok(Some(line)) => {
                        if let Some(val) = line.strip_prefix("total_size=") {
                            if let Ok(bytes) = val.trim().parse::<u64>() {
                                progress.downloaded_bytes.store(bytes, Ordering::Relaxed);
                            }
                        }
                    }
                    _ => out_done = true,
                }
            }
            res = err_lines.next_line(), if !err_done => {
                match res {
                    Ok(Some(line)) => {
                        if !line.trim().is_empty() {
                            last_err = Some(line);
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
        let _ = std::fs::remove_file(output_path);
        return Err(EngineError::Other(
            last_err.unwrap_or_else(|| "FFmpeg HLS download failed".to_string()),
        ));
    }

    let final_size = output_path
        .metadata()
        .map(|m| m.len())
        .unwrap_or_else(|_| progress.downloaded_bytes.load(Ordering::Relaxed));
    progress.downloaded_bytes.store(final_size, Ordering::Relaxed);
    Ok(final_size)
}

#[allow(clippy::too_many_arguments)]
pub async fn download_hls_to_mp4<F>(
    client: Client,
    playlist_url: &str,
    headers: HeaderMap,
    desired_output_path: &Path,
    max_workers: u32,
    progress: Arc<LiveProgress>,
    rate_limiter: Arc<RateLimiter>,
    cancel: CancellationToken,
    mut on_total_estimate: F,
) -> Result<HlsDownloadResult>
where
    F: FnMut(u64),
{
    if let Some(parent) = desired_output_path.parent() {
        std::fs::create_dir_all(parent)?;
    }

    let plan = resolve_hls_plan(&client, playlist_url, &headers, &cancel).await?;
    if plan.video.seg_urls.is_empty() {
        return Err(EngineError::Other(
            "HLS playlist contained no downloadable media segments".to_string(),
        ));
    }

    let ffmpeg_bin = tokio::select! {
        _ = cancel.cancelled() => return Err(EngineError::Cancelled),
        res = crate::ytdlp::ensure_ffmpeg() => res.unwrap_or(None),
    };

    // Case 1: Encrypted (AES-128 / SAMPLE-AES) or Byte-Range HLS -> decrypt & mux via auto-managed FFmpeg
    if plan.video.is_encrypted || plan.video.has_byterange {
        let Some(ref ff) = ffmpeg_bin else {
            return Err(EngineError::Other(
                "This HLS stream is encrypted and requires FFmpeg to decrypt".to_string(),
            ));
        };
        let target_mp4 = unique_path(desired_output_path);
        // Pass the original master playlist URL if separate audio exists, otherwise media URL
        let ff_input = if plan.audio_playlist_url.is_some() {
            playlist_url
        } else {
            plan.video.media_url.as_str()
        };
        let res = download_hls_via_ffmpeg(
            ff,
            ff_input,
            &headers,
            &target_mp4,
            plan.video.init_map_url.is_none(),
            Arc::clone(&progress),
            cancel.clone(),
        )
        .await;
        let final_size = match res {
            Ok(sz) => sz,
            Err(EngineError::Cancelled) => return Err(EngineError::Cancelled),
            Err(_) => {
                // Retry once without aac_adtstoasc bitstream filter (for fMP4 / non-ADTS audio)
                download_hls_via_ffmpeg(
                    ff,
                    ff_input,
                    &headers,
                    &target_mp4,
                    false,
                    Arc::clone(&progress),
                    cancel.clone(),
                )
                .await?
            }
        };
        on_total_estimate(final_size);
        return Ok(HlsDownloadResult {
            final_path: target_mp4,
            total_bytes: final_size,
        });
    }

    // Case 2: Unencrypted HLS (TS, disguised anime segments, or fMP4) — 16x concurrent pure-Rust download + lossless FFmpeg MP4 remux
    let tmp_dir = std::env::temp_dir().join("Splits-HLS");
    std::fs::create_dir_all(&tmp_dir)?;
    let uid = uuid::Uuid::new_v4().to_string();
    let is_fmp4 = plan.video.init_map_url.is_some();
    let raw_ext = if is_fmp4 { "m4s" } else { "ts" };
    let video_tmp = tmp_dir.join(format!("{uid}_video.{raw_ext}"));

    let (video_path, video_bytes) = download_segments_to_file(
        &client,
        &headers,
        &plan.video,
        &video_tmp,
        max_workers,
        Arc::clone(&progress),
        Arc::clone(&rate_limiter),
        cancel.clone(),
        &mut on_total_estimate,
    )
    .await?;

    // Optional separate audio playlist
    let mut audio_path_opt: Option<PathBuf> = None;
    if let Some(ref audio_url) = plan.audio_playlist_url {
        if let Ok((audio_final_url, audio_body)) =
            fetch_text(&client, audio_url, &headers, &cancel).await
        {
            if let Ok(audio_pl) = parse_media_playlist(audio_final_url, &audio_body) {
                if !audio_pl.seg_urls.is_empty() && !audio_pl.is_encrypted {
                    let audio_ext = if audio_pl.init_map_url.is_some() {
                        "m4a"
                    } else {
                        "aac"
                    };
                    let audio_tmp = tmp_dir.join(format!("{uid}_audio.{audio_ext}"));
                    if let Ok((a_path, a_bytes)) = download_segments_to_file(
                        &client,
                        &headers,
                        &audio_pl,
                        &audio_tmp,
                        max_workers.min(8),
                        Arc::clone(&progress),
                        Arc::clone(&rate_limiter),
                        cancel.clone(),
                        |_| {},
                    )
                    .await
                    {
                        on_total_estimate(video_bytes + a_bytes);
                        audio_path_opt = Some(a_path);
                    }
                }
            }
        }
    }

    let final_mp4 = unique_path(desired_output_path);
    if let Some(ref ff) = ffmpeg_bin {
        let mux_res = if let Some(ref audio_path) = audio_path_opt {
            let inputs = [video_path.as_path(), audio_path.as_path()];
            run_ffmpeg_remux(ff, &inputs, &final_mp4, false, &cancel).await
        } else {
            let inputs = [video_path.as_path()];
            match run_ffmpeg_remux(ff, &inputs, &final_mp4, !is_fmp4, &cancel).await {
                Ok(()) => Ok(()),
                Err(EngineError::Cancelled) => Err(EngineError::Cancelled),
                Err(_) => run_ffmpeg_remux(ff, &inputs, &final_mp4, false, &cancel).await,
            }
        };

        if let Ok(()) = mux_res {
            let _ = std::fs::remove_file(&video_path);
            if let Some(ref ap) = audio_path_opt {
                let _ = std::fs::remove_file(ap);
            }
            let final_size = final_mp4
                .metadata()
                .map(|m| m.len())
                .unwrap_or(video_bytes);
            progress.downloaded_bytes.store(final_size, Ordering::Relaxed);
            on_total_estimate(final_size);
            return Ok(HlsDownloadResult {
                final_path: final_mp4,
                total_bytes: final_size,
            });
        } else if let Err(EngineError::Cancelled) = mux_res {
            let _ = std::fs::remove_file(&video_path);
            if let Some(ref ap) = audio_path_opt {
                let _ = std::fs::remove_file(ap);
            }
            let _ = std::fs::remove_file(&final_mp4);
            return Err(EngineError::Cancelled);
        }
    }

    // Fallback if FFmpeg is unavailable: move concatenated raw video stream to output folder
    if let Some(ref ap) = audio_path_opt {
        let _ = std::fs::remove_file(ap);
    }
    let fallback_path = if is_fmp4 {
        final_mp4
    } else {
        unique_path(&desired_output_path.with_extension("ts"))
    };
    if std::fs::rename(&video_path, &fallback_path).is_err() {
        std::fs::copy(&video_path, &fallback_path)?;
        let _ = std::fs::remove_file(&video_path);
    }
    let final_size = fallback_path
        .metadata()
        .map(|m| m.len())
        .unwrap_or(video_bytes);
    progress.downloaded_bytes.store(final_size, Ordering::Relaxed);
    on_total_estimate(final_size);
    Ok(HlsDownloadResult {
        final_path: fallback_path,
        total_bytes: final_size,
    })
}

async fn fetch_hls_segment(
    client: &Client,
    url: &str,
    headers: &HeaderMap,
    cancel: &CancellationToken,
) -> Result<Vec<u8>> {
    for attempt in 0..4u32 {
        if cancel.is_cancelled() {
            return Err(EngineError::Cancelled);
        }
        let fut = client.get(url).headers(headers.clone()).send();
        let resp_res = tokio::select! {
            _ = cancel.cancelled() => return Err(EngineError::Cancelled),
            r = fut => r,
        };
        if let Ok(resp) = resp_res {
            if resp.status().is_success() {
                let bytes_res = tokio::select! {
                    _ = cancel.cancelled() => return Err(EngineError::Cancelled),
                    b = resp.bytes() => b,
                };
                if let Ok(b) = bytes_res {
                    return Ok(b.to_vec());
                }
            }
        }
        tokio::select! {
            _ = cancel.cancelled() => return Err(EngineError::Cancelled),
            _ = tokio::time::sleep(std::time::Duration::from_millis(250 * (attempt as u64 + 1))) => {}
        }
    }
    Err(EngineError::Other(format!(
        "Failed to download HLS segment: {url}"
    )))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_attributes_and_strips_fake_png_header() {
        let line = r#"#EXT-X-STREAM-INF:BANDWIDTH=3200000,RESOLUTION=1920x1080,AUDIO="aud1""#;
        assert_eq!(extract_attr(line, "BANDWIDTH").as_deref(), Some("3200000"));
        assert_eq!(extract_attr(line, "AUDIO").as_deref(), Some("aud1"));

        let mut fake = vec![0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A];
        let mut ts = vec![0u8; 188 * 3];
        ts[0] = 0x47;
        ts[188] = 0x47;
        ts[376] = 0x47;
        fake.extend_from_slice(&ts);
        let stripped = strip_fake_image_header(&fake);
        assert_eq!(stripped.len(), ts.len());
        assert_eq!(stripped[0], 0x47);
    }

    #[test]
    fn converts_hls_filename_to_mp4() {
        assert_eq!(ensure_mp4_filename("ep06.m3u8"), "ep06.mp4");
        assert_eq!(ensure_mp4_filename("ep06.ts"), "ep06.mp4");
        assert_eq!(ensure_mp4_filename("ep06.mp4"), "ep06.mp4");
    }
}
