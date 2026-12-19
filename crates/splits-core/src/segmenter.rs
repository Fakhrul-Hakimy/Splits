use crate::model::{EngineError, Result, SegmentState};
use crate::storage::PositionalFile;
use crate::throttle::RateLimiter;
use futures_util::StreamExt;
use reqwest::header::{HeaderMap, HeaderValue, IF_RANGE, RANGE};
use reqwest::Client;
use std::sync::atomic::{AtomicU32, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tokio_util::sync::CancellationToken;

const MIN_SEGMENT_SIZE: u64 = 256 * 1024; // 256 KB
const STEAL_THRESHOLD: u64 = 2 * 1024 * 1024; // 2 MB work-stealing threshold (prevents buffer overlap & excess connections)
const WRITE_BUFFER_SIZE: usize = 256 * 1024; // 256 KB per-worker async write buffer
const MAX_RETRIES: u32 = 5;
const REQUEST_TIMEOUT: Duration = Duration::from_secs(25);
const CHUNK_READ_TIMEOUT: Duration = Duration::from_secs(20);

struct DiskWriteCmd {
    offset: u64,
    data: Vec<u8>,
}

/// Spawns a dedicated OS thread for positional disk writes so Tokio async network
/// workers never stall waiting on Windows NTFS `WriteFile` syscalls.
fn spawn_disk_writer(
    file: PositionalFile,
) -> (
    tokio::sync::mpsc::Sender<DiskWriteCmd>,
    tokio::task::JoinHandle<Result<()>>,
) {
    let (tx, mut rx) = tokio::sync::mpsc::channel::<DiskWriteCmd>(32);
    let handle = tokio::task::spawn_blocking(move || {
        while let Some(cmd) = rx.blocking_recv() {
            file.write_all_at(cmd.offset, &cmd.data)?;
        }
        Ok(())
    });
    (tx, handle)
}

pub struct SegmentRunConfig {
    pub url: String,
    pub headers: HeaderMap,
    pub total_bytes: Option<u64>,
    pub supports_range: bool,
    pub max_segments: u32,
    pub etag: Option<String>,
    pub last_modified: Option<String>,
    pub initial_segments: Vec<SegmentState>,
}

pub struct LiveProgress {
    pub downloaded_bytes: AtomicU64,
    pub active_connections: AtomicU32,
    pub segments: Mutex<Vec<SegmentState>>,
}

impl LiveProgress {
    pub fn new(initial_downloaded: u64, segments: Vec<SegmentState>) -> Self {
        Self {
            downloaded_bytes: AtomicU64::new(initial_downloaded),
            active_connections: AtomicU32::new(0),
            segments: Mutex::new(segments),
        }
    }

    pub fn snapshot(&self) -> (u64, u32, Vec<SegmentState>) {
        let dl = self.downloaded_bytes.load(Ordering::Relaxed);
        let active = self.active_connections.load(Ordering::Relaxed);
        let segs = self.segments.lock().unwrap().clone();
        (dl, active, segs)
    }
}

pub enum RunOutcome {
    Completed,
    Paused,
}

pub fn build_initial_segments(total_bytes: u64, max_segments: u32) -> Vec<SegmentState> {
    if total_bytes == 0 {
        return vec![];
    }
    let count = ((total_bytes / MIN_SEGMENT_SIZE).max(1)).min(max_segments.max(1) as u64) as u32;
    let base_len = total_bytes / count as u64;
    let mut segments = Vec::with_capacity(count as usize);
    let mut start = 0u64;
    for id in 0..count {
        let end = if id == count - 1 {
            total_bytes - 1
        } else {
            start + base_len - 1
        };
        segments.push(SegmentState {
            id,
            start_byte: start,
            end_byte: end,
            downloaded_bytes: 0,
            active: false,
            finished: false,
        });
        start = end + 1;
    }
    segments
}

pub async fn run_download(
    client: Client,
    file: PositionalFile,
    cfg: SegmentRunConfig,
    progress: Arc<LiveProgress>,
    rate_limiter: Arc<RateLimiter>,
    cancel: CancellationToken,
) -> Result<RunOutcome> {
    // Handle 0-byte files immediately
    if cfg.total_bytes == Some(0) {
        return Ok(RunOutcome::Completed);
    }

    let use_segmented = cfg.supports_range
        && cfg.total_bytes.map(|t| t >= MIN_SEGMENT_SIZE).unwrap_or(false)
        && cfg.max_segments > 1;

    if !use_segmented {
        return run_single_stream(client, file, cfg, progress, rate_limiter, cancel).await;
    }

    let total_bytes = cfg.total_bytes.unwrap();
    let segments = if cfg.initial_segments.is_empty() {
        build_initial_segments(total_bytes, cfg.max_segments)
    } else {
        let mut existing = cfg.initial_segments.clone();
        for s in &mut existing {
            s.active = false;
            if s.remaining_bytes() == 0 {
                s.finished = true;
            }
        }
        existing
    };

    let already_downloaded: u64 = segments.iter().map(|s| s.downloaded_bytes).sum();
    progress
        .downloaded_bytes
        .store(already_downloaded, Ordering::Relaxed);
    *progress.segments.lock().unwrap() = segments;

    let worker_count = cfg.max_segments.clamp(1, 32);
    let mut handles = Vec::with_capacity(worker_count as usize);
    let if_range_val = cfg.etag.clone().or_else(|| cfg.last_modified.clone());
    let (disk_tx, disk_handle) = spawn_disk_writer(file);

    for _ in 0..worker_count {
        let client = client.clone();
        let disk_tx = disk_tx.clone();
        let url = cfg.url.clone();
        let headers = cfg.headers.clone();
        let if_range = if_range_val.clone();
        let progress = Arc::clone(&progress);
        let rate_limiter = Arc::clone(&rate_limiter);
        let cancel = cancel.clone();

        handles.push(tokio::spawn(async move {
            worker_loop(
                client,
                disk_tx,
                url,
                headers,
                if_range,
                progress,
                rate_limiter,
                cancel,
            )
            .await
        }));
    }
    // Drop our sender so disk_handle exits cleanly once all workers finish
    drop(disk_tx);

    let mut first_error: Option<EngineError> = None;
    for handle in handles {
        match handle.await {
            Ok(Ok(())) => {}
            Ok(Err(EngineError::Cancelled)) => {}
            Ok(Err(e)) => {
                if first_error.is_none() {
                    first_error = Some(e);
                    cancel.cancel();
                }
            }
            Err(join_err) => {
                if first_error.is_none() {
                    first_error = Some(EngineError::Other(join_err.to_string()));
                    cancel.cancel();
                }
            }
        }
    }

    // Wait for all buffered disk writes to finish flushing
    match disk_handle.await {
        Ok(Ok(())) => {}
        Ok(Err(e)) if first_error.is_none() => first_error = Some(e),
        Err(e) if first_error.is_none() => first_error = Some(EngineError::Other(e.to_string())),
        _ => {}
    }

    if let Some(err) = first_error {
        return Err(err);
    }

    if cancel.is_cancelled() {
        return Ok(RunOutcome::Paused);
    }

    let all_done = progress.segments.lock().unwrap().iter().all(|s| s.finished);
    if all_done {
        Ok(RunOutcome::Completed)
    } else {
        Err(EngineError::Other(
            "Download ended with incomplete segments".to_string(),
        ))
    }
}

fn acquire_or_steal_segment(progress: &LiveProgress) -> Option<usize> {
    let mut segs = progress.segments.lock().unwrap();

    // 1. Grab any idle unfinished segment
    if let Some((idx, seg)) = segs
        .iter_mut()
        .enumerate()
        .find(|(_, s)| !s.finished && !s.active && s.remaining_bytes() > 0)
    {
        seg.active = true;
        return Some(idx);
    }

    // 2. Dynamic work-stealing: bisect the active segment with the largest remaining byte range
    let best = segs
        .iter()
        .enumerate()
        .filter(|(_, s)| !s.finished && s.active && s.remaining_bytes() >= STEAL_THRESHOLD)
        .max_by_key(|(_, s)| s.remaining_bytes())
        .map(|(idx, s)| (idx, s.current_offset(), s.end_byte, s.remaining_bytes()));

    if let Some((idx, current_offset, old_end, remaining)) = best {
        let split_point = current_offset + (remaining / 2);
        if split_point > current_offset && split_point <= old_end {
            segs[idx].end_byte = split_point - 1;
            let new_id = segs.len() as u32;
            segs.push(SegmentState {
                id: new_id,
                start_byte: split_point,
                end_byte: old_end,
                downloaded_bytes: 0,
                active: true,
                finished: false,
            });
            return Some(segs.len() - 1);
        }
    }

    None
}

async fn worker_loop(
    client: Client,
    disk_tx: tokio::sync::mpsc::Sender<DiskWriteCmd>,
    url: String,
    base_headers: HeaderMap,
    if_range: Option<String>,
    progress: Arc<LiveProgress>,
    rate_limiter: Arc<RateLimiter>,
    cancel: CancellationToken,
) -> Result<()> {
    while !cancel.is_cancelled() {
        let Some(seg_idx) = acquire_or_steal_segment(&progress) else {
            break;
        };

        progress.active_connections.fetch_add(1, Ordering::Relaxed);
        let res = download_segment_with_retry(
            &client,
            &disk_tx,
            &url,
            &base_headers,
            if_range.as_deref(),
            &progress,
            seg_idx,
            &rate_limiter,
            &cancel,
        )
        .await;
        progress.active_connections.fetch_sub(1, Ordering::Relaxed);

        {
            let mut segs = progress.segments.lock().unwrap();
            if let Some(seg) = segs.get_mut(seg_idx) {
                seg.active = false;
                if seg.remaining_bytes() == 0 {
                    seg.finished = true;
                }
            }
        }

        res?;
    }
    Ok(())
}

#[allow(clippy::too_many_arguments)]
async fn download_segment_with_retry(
    client: &Client,
    disk_tx: &tokio::sync::mpsc::Sender<DiskWriteCmd>,
    url: &str,
    base_headers: &HeaderMap,
    if_range: Option<&str>,
    progress: &LiveProgress,
    seg_idx: usize,
    rate_limiter: &RateLimiter,
    cancel: &CancellationToken,
) -> Result<()> {
    let mut attempt = 0u32;

    loop {
        if cancel.is_cancelled() {
            return Err(EngineError::Cancelled);
        }

        let (start_offset, end_byte) = {
            let segs = progress.segments.lock().unwrap();
            let seg = &segs[seg_idx];
            if seg.remaining_bytes() == 0 {
                return Ok(());
            }
            (seg.current_offset(), seg.end_byte)
        };

        let mut headers = base_headers.clone();
        let range_header = format!("bytes={start_offset}-{end_byte}");
        headers.insert(
            RANGE,
            HeaderValue::from_str(&range_header)
                .map_err(|e| EngineError::Other(e.to_string()))?,
        );
        if let Some(ir) = if_range {
            if let Ok(v) = HeaderValue::from_str(ir) {
                headers.insert(IF_RANGE, v);
            }
        }

        let req_fut = tokio::time::timeout(REQUEST_TIMEOUT, client.get(url).headers(headers).send());
        let resp_res = tokio::select! {
            _ = cancel.cancelled() => return Err(EngineError::Cancelled),
            r = req_fut => r,
        };

        let resp = match resp_res {
            Ok(Ok(r)) => r,
            Ok(Err(e)) => {
                attempt += 1;
                if attempt > MAX_RETRIES {
                    return Err(EngineError::Network(e));
                }
                let backoff = Duration::from_millis(400 * (1u64 << attempt.min(5)));
                tokio::select! {
                    _ = cancel.cancelled() => return Err(EngineError::Cancelled),
                    _ = tokio::time::sleep(backoff) => continue,
                }
            }
            Err(_) => {
                attempt += 1;
                if attempt > MAX_RETRIES {
                    return Err(EngineError::Other(format!(
                        "Timed out connecting for segment {seg_idx}"
                    )));
                }
                let backoff = Duration::from_millis(400 * (1u64 << attempt.min(5)));
                tokio::select! {
                    _ = cancel.cancelled() => return Err(EngineError::Cancelled),
                    _ = tokio::time::sleep(backoff) => continue,
                }
            }
        };

        let status = resp.status().as_u16();
        if status == 200 {
            return Err(EngineError::Other(
                "Remote file changed or server ignored Range request (HTTP 200)".to_string(),
            ));
        }
        if status != 206 {
            attempt += 1;
            if attempt > MAX_RETRIES || (400..500).contains(&status) && status != 429 && status != 408 {
                return Err(EngineError::HttpStatus {
                    status,
                    message: resp
                        .status()
                        .canonical_reason()
                        .unwrap_or("HTTP Error")
                        .to_string(),
                });
            }
            let backoff = Duration::from_millis(500 * (1u64 << attempt.min(5)));
            tokio::select! {
                _ = cancel.cancelled() => return Err(EngineError::Cancelled),
                _ = tokio::time::sleep(backoff) => continue,
            }
        }

        // Stream chunks into a 1 MB per-worker write buffer and hand off to the
        // dedicated disk-writer thread channel so Tokio network workers never block on disk I/O.
        let mut stream = resp.bytes_stream();
        let mut stream_failed = false;
        let mut write_buf: Vec<u8> = Vec::with_capacity(WRITE_BUFFER_SIZE);
        let mut buf_start_offset: u64 = start_offset;
        let mut cursor_offset: u64 = start_offset;
        let mut cached_end_byte: u64 = end_byte;
        let mut chunks_since_sync: u32 = 0;

        async fn flush_buffer(
            buf: &mut Vec<u8>,
            start_off: &mut u64,
            disk_tx: &tokio::sync::mpsc::Sender<DiskWriteCmd>,
            progress: &LiveProgress,
            seg_idx: usize,
        ) -> Result<()> {
            if buf.is_empty() {
                return Ok(());
            }
            let len = buf.len() as u64;
            let payload = std::mem::replace(buf, Vec::with_capacity(WRITE_BUFFER_SIZE));
            let offset = *start_off;
            *start_off += len;
            disk_tx
                .send(DiskWriteCmd {
                    offset,
                    data: payload,
                })
                .await
                .map_err(|_| EngineError::Other("Disk writer channel closed".to_string()))?;
            let mut segs = progress.segments.lock().unwrap();
            segs[seg_idx].downloaded_bytes += len;
            Ok(())
        }

        loop {
            let next_chunk = tokio::select! {
                _ = cancel.cancelled() => {
                    let _ = flush_buffer(&mut write_buf, &mut buf_start_offset, disk_tx, progress, seg_idx).await;
                    return Err(EngineError::Cancelled);
                }
                item = tokio::time::timeout(CHUNK_READ_TIMEOUT, stream.next()) => item,
            };

            let Some(chunk_res) = (match next_chunk {
                Ok(v) => v,
                Err(_) => {
                    // Tail socket stalled silently — break and retry remaining bytes on a fresh connection
                    stream_failed = true;
                    break;
                }
            }) else {
                break;
            };

            let chunk = match chunk_res {
                Ok(c) => c,
                Err(_) => {
                    if cancel.is_cancelled() {
                        let _ = flush_buffer(&mut write_buf, &mut buf_start_offset, disk_tx, progress, seg_idx).await;
                        return Err(EngineError::Cancelled);
                    }
                    stream_failed = true;
                    break;
                }
            };

            if chunk.is_empty() {
                continue;
            }

            // Periodically refresh end_byte in case work-stealing shrank our segment
            chunks_since_sync += 1;
            if chunks_since_sync >= 8 || cursor_offset + chunk.len() as u64 > cached_end_byte {
                chunks_since_sync = 0;
                let segs = progress.segments.lock().unwrap();
                cached_end_byte = segs[seg_idx].end_byte;
            }

            if cursor_offset > cached_end_byte {
                flush_buffer(&mut write_buf, &mut buf_start_offset, disk_tx, progress, seg_idx).await?;
                return Ok(());
            }

            let allowed = cached_end_byte - cursor_offset + 1;
            let to_write = (chunk.len() as u64).min(allowed) as usize;
            write_buf.extend_from_slice(&chunk[..to_write]);
            cursor_offset += to_write as u64;

            progress
                .downloaded_bytes
                .fetch_add(to_write as u64, Ordering::Relaxed);

            if write_buf.len() >= WRITE_BUFFER_SIZE {
                flush_buffer(&mut write_buf, &mut buf_start_offset, disk_tx, progress, seg_idx).await?;
            }

            if rate_limiter.get_limit() > 0 {
                tokio::select! {
                    _ = cancel.cancelled() => {
                        let _ = flush_buffer(&mut write_buf, &mut buf_start_offset, disk_tx, progress, seg_idx).await;
                        return Err(EngineError::Cancelled);
                    }
                    _ = rate_limiter.acquire(to_write as u64) => {}
                }
            }

            if cursor_offset > cached_end_byte {
                flush_buffer(&mut write_buf, &mut buf_start_offset, disk_tx, progress, seg_idx).await?;
                return Ok(());
            }
        }

        flush_buffer(&mut write_buf, &mut buf_start_offset, disk_tx, progress, seg_idx).await?;

        let remaining = {
            let segs = progress.segments.lock().unwrap();
            segs[seg_idx].remaining_bytes()
        };

        if remaining == 0 {
            return Ok(());
        }

        if stream_failed || remaining > 0 {
            attempt += 1;
            if attempt > MAX_RETRIES {
                return Err(EngineError::Other(format!(
                    "Segment {seg_idx} incomplete after {MAX_RETRIES} retries ({remaining} bytes remaining)"
                )));
            }
            let backoff = Duration::from_millis(400 * (1u64 << attempt.min(5)));
            tokio::select! {
                _ = cancel.cancelled() => return Err(EngineError::Cancelled),
                _ = tokio::time::sleep(backoff) => continue,
            }
        }
    }
}

async fn run_single_stream(
    client: Client,
    file: PositionalFile,
    cfg: SegmentRunConfig,
    progress: Arc<LiveProgress>,
    rate_limiter: Arc<RateLimiter>,
    cancel: CancellationToken,
) -> Result<RunOutcome> {
    progress.active_connections.store(1, Ordering::Relaxed);
    progress.downloaded_bytes.store(0, Ordering::Relaxed);

    let total = cfg.total_bytes.unwrap_or(0);
    *progress.segments.lock().unwrap() = vec![SegmentState {
        id: 0,
        start_byte: 0,
        end_byte: total.saturating_sub(1),
        downloaded_bytes: 0,
        active: true,
        finished: false,
    }];

    let req_fut = client.get(&cfg.url).headers(cfg.headers).send();
    let resp = tokio::select! {
        _ = cancel.cancelled() => {
            progress.active_connections.store(0, Ordering::Relaxed);
            return Ok(RunOutcome::Paused);
        }
        r = req_fut => r?,
    };

    if !resp.status().is_success() {
        progress.active_connections.store(0, Ordering::Relaxed);
        return Err(EngineError::HttpStatus {
            status: resp.status().as_u16(),
            message: resp
                .status()
                .canonical_reason()
                .unwrap_or("HTTP Error")
                .to_string(),
        });
    }

    let mut offset = 0u64;
    let mut stream = resp.bytes_stream();

    loop {
        let next_chunk = tokio::select! {
            _ = cancel.cancelled() => {
                progress.active_connections.store(0, Ordering::Relaxed);
                if let Some(seg) = progress.segments.lock().unwrap().first_mut() {
                    seg.active = false;
                }
                return Ok(RunOutcome::Paused);
            }
            item = tokio::time::timeout(CHUNK_READ_TIMEOUT, stream.next()) => item,
        };

        let Some(chunk_res) = (match next_chunk {
            Ok(v) => v,
            Err(_) => {
                progress.active_connections.store(0, Ordering::Relaxed);
                return Err(EngineError::Other(
                    "Connection timed out while downloading file".to_string(),
                ));
            }
        }) else {
            break;
        };

        let chunk = match chunk_res {
            Ok(c) => c,
            Err(e) => {
                if cancel.is_cancelled() {
                    progress.active_connections.store(0, Ordering::Relaxed);
                    if let Some(seg) = progress.segments.lock().unwrap().first_mut() {
                        seg.active = false;
                    }
                    return Ok(RunOutcome::Paused);
                }
                progress.active_connections.store(0, Ordering::Relaxed);
                return Err(EngineError::Network(e));
            }
        };
        if chunk.is_empty() {
            continue;
        }
        file.write_all_at(offset, &chunk)?;
        offset += chunk.len() as u64;
        progress.downloaded_bytes.store(offset, Ordering::Relaxed);
        if let Some(seg) = progress.segments.lock().unwrap().first_mut() {
            seg.downloaded_bytes = offset;
            if total == 0 {
                seg.end_byte = offset.saturating_sub(1);
            }
        }
        if rate_limiter.get_limit() > 0 {
            tokio::select! {
                _ = cancel.cancelled() => {
                    progress.active_connections.store(0, Ordering::Relaxed);
                    if let Some(seg) = progress.segments.lock().unwrap().first_mut() {
                        seg.active = false;
                    }
                    return Ok(RunOutcome::Paused);
                }
                _ = rate_limiter.acquire(chunk.len() as u64) => {}
            }
        }
    }

    progress.active_connections.store(0, Ordering::Relaxed);
    if let Some(seg) = progress.segments.lock().unwrap().first_mut() {
        seg.active = false;
        seg.finished = true;
    }
    Ok(RunOutcome::Completed)
}
