use crate::model::{EngineError, Result};
use crate::segmenter::LiveProgress;
use crate::storage::PositionalFile;
use crate::throttle::RateLimiter;
use reqwest::header::HeaderMap;
use reqwest::Client;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;
use tokio::sync::Semaphore;
use tokio_util::sync::CancellationToken;
use url::Url;

/// Pure-Rust concurrent HLS (.m3u8) downloader.
/// Parses master or media playlists, downloads all segments concurrently across up to `max_workers`
/// HTTP/1.1 connections, and writes them sequentially into a single playable output file.
pub fn is_hls_url_or_mime(url: &str, mime: Option<&str>) -> bool {
    let lower_url = url.to_ascii_lowercase();
    if lower_url.contains(".m3u8") {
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

pub async fn download_hls_playlist(
    client: Client,
    playlist_url: &str,
    headers: HeaderMap,
    file: PositionalFile,
    max_workers: u32,
    progress: Arc<LiveProgress>,
    rate_limiter: Arc<RateLimiter>,
    cancel: CancellationToken,
) -> Result<u64> {
    let media_playlist_url =
        resolve_media_playlist(&client, playlist_url, &headers, &cancel).await?;
    let resp = tokio::select! {
        _ = cancel.cancelled() => return Err(EngineError::Cancelled),
        r = client.get(&media_playlist_url).headers(headers.clone()).send() => r?,
    };
    if !resp.status().is_success() {
        return Err(EngineError::HttpStatus {
            status: resp.status().as_u16(),
            message: "Failed to fetch HLS playlist".to_string(),
        });
    }
    let body = tokio::select! {
        _ = cancel.cancelled() => return Err(EngineError::Cancelled),
        t = resp.text() => t?,
    };
    let base = Url::parse(&media_playlist_url)
        .map_err(|e| EngineError::InvalidUrl(e.to_string()))?;

    let mut seg_urls: Vec<String> = Vec::new();
    for line in body.lines() {
        let trimmed = line.trim();
        if trimmed.is_empty() || trimmed.starts_with('#') {
            continue;
        }
        if let Ok(resolved) = base.join(trimmed) {
            seg_urls.push(resolved.to_string());
        }
    }

    if seg_urls.is_empty() {
        return Err(EngineError::Other(
            "HLS playlist contained no downloadable media segments".to_string(),
        ));
    }

    let total_segs = seg_urls.len();
    let workers = (max_workers as usize).clamp(1, 16);
    let sem = Arc::new(Semaphore::new(workers));
    let downloaded_total = Arc::new(AtomicU64::new(0));

    // Download segments in parallel batches of `workers` so memory stays bounded while keeping speed maxed
    let mut write_offset: u64 = 0;
    for chunk_start in (0..total_segs).step_by(workers) {
        if cancel.is_cancelled() {
            return Err(EngineError::Cancelled);
        }
        let chunk_end = (chunk_start + workers).min(total_segs);
        let mut handles = Vec::with_capacity(chunk_end - chunk_start);

        for idx in chunk_start..chunk_end {
            let permit = Arc::clone(&sem)
                .acquire_owned()
                .await
                .map_err(|e| EngineError::Other(e.to_string()))?;
            let client = client.clone();
            let headers = headers.clone();
            let seg_url = seg_urls[idx].clone();
            let progress = Arc::clone(&progress);
            let downloaded_total = Arc::clone(&downloaded_total);
            let rate_limiter = Arc::clone(&rate_limiter);
            let cancel = cancel.clone();

            handles.push(tokio::spawn(async move {
                let _permit = permit;
                progress.active_connections.fetch_add(1, Ordering::Relaxed);
                let res = fetch_hls_segment(&client, &seg_url, &headers, &cancel).await;
                progress.active_connections.fetch_sub(1, Ordering::Relaxed);
                let data = res?;
                let len = data.len() as u64;
                downloaded_total.fetch_add(len, Ordering::Relaxed);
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
            let data = h
                .await
                .map_err(|e| EngineError::Other(e.to_string()))??;
            file.write_all_at(write_offset, &data)?;
            write_offset += data.len() as u64;
        }
    }

    Ok(write_offset)
}

async fn resolve_media_playlist(
    client: &Client,
    url: &str,
    headers: &HeaderMap,
    cancel: &CancellationToken,
) -> Result<String> {
    let resp = tokio::select! {
        _ = cancel.cancelled() => return Err(EngineError::Cancelled),
        r = client.get(url).headers(headers.clone()).send() => r?,
    };
    if !resp.status().is_success() {
        return Err(EngineError::HttpStatus {
            status: resp.status().as_u16(),
            message: "Failed to fetch HLS master playlist".to_string(),
        });
    }
    let final_url = resp.url().to_string();
    let body = tokio::select! {
        _ = cancel.cancelled() => return Err(EngineError::Cancelled),
        t = resp.text() => t?,
    };
    if !body.contains("#EXT-X-STREAM-INF") {
        return Ok(final_url);
    }

    // Master playlist: pick the highest BANDWIDTH variant
    let base = Url::parse(&final_url).map_err(|e| EngineError::InvalidUrl(e.to_string()))?;
    let mut best_bw: u64 = 0;
    let mut best_url: Option<String> = None;
    let mut next_bw: Option<u64> = None;

    for line in body.lines() {
        let trimmed = line.trim();
        if trimmed.starts_with("#EXT-X-STREAM-INF:") {
            next_bw = trimmed
                .split(',')
                .find_map(|part| {
                    let p = part.trim();
                    p.strip_prefix("BANDWIDTH=").and_then(|v| v.parse::<u64>().ok())
                })
                .or(Some(1));
        } else if !trimmed.is_empty() && !trimmed.starts_with('#') {
            if let Some(bw) = next_bw.take() {
                if bw >= best_bw {
                    if let Ok(resolved) = base.join(trimmed) {
                        best_bw = bw;
                        best_url = Some(resolved.to_string());
                    }
                }
            }
        }
    }

    Ok(best_url.unwrap_or(final_url))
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
