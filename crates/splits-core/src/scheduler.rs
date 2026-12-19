use crate::config::AppConfig;
use crate::db::Database;
use crate::model::{
    BulkCaptureRequest, BulkDownloadError, BulkDownloadResult, CaptureRequest, DownloadStatus,
    DownloadTask, EngineError, EngineEvent, FileCategory, Result,
};
use crate::probe::{build_request_headers, filename_from_url, probe_url, sanitize_filename};
use crate::segmenter::{run_download, LiveProgress, RunOutcome, SegmentRunConfig};
use crate::storage::{unique_path, PositionalFile};
use crate::throttle::RateLimiter;
use chrono::Utc;
use reqwest::Client;
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, RwLock};
use std::time::{Duration, Instant};
use tokio::sync::{broadcast, Semaphore};
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

struct ActiveRun {
    run_id: u64,
    cancel: CancellationToken,
}

static NEXT_RUN_ID: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);

pub struct DownloadEngine {
    data_dir: PathBuf,
    config: RwLock<AppConfig>,
    db: Arc<Database>,
    client: Client,
    tasks: RwLock<HashMap<String, DownloadTask>>,
    active_runs: RwLock<HashMap<String, ActiveRun>>,
    rate_limiter: Arc<RateLimiter>,
    concurrency: RwLock<Arc<Semaphore>>,
    events_tx: broadcast::Sender<EngineEvent>,
}

impl DownloadEngine {
    pub fn new(data_dir: PathBuf) -> Result<Arc<Self>> {
        std::fs::create_dir_all(&data_dir)?;
        let config = AppConfig::load(&data_dir)?;
        let db = Arc::new(Database::open(&data_dir.join("splits.db"))?);
        let loaded_tasks = db.load_all_tasks()?;

        let mut tasks_map = HashMap::new();
        for t in loaded_tasks {
            tasks_map.insert(t.id.clone(), t);
        }

        let client = Client::builder()
            // Force HTTP/1.1 so each segment opens its own dedicated TCP socket & congestion window
            // (avoids HTTP/2 multiplexing all segments onto a single slow TCP connection).
            .http1_only()
            .tcp_nodelay(true)
            .pool_max_idle_per_host(64)
            .tcp_keepalive(Duration::from_secs(30))
            .connect_timeout(Duration::from_secs(15))
            .read_timeout(Duration::from_secs(25))
            .redirect(reqwest::redirect::Policy::limited(10))
            .build()?;

        let (events_tx, _) = broadcast::channel(512);
        let rate_limiter = Arc::new(RateLimiter::new(config.global_speed_limit_bps));
        let concurrency = RwLock::new(Arc::new(Semaphore::new(config.max_concurrent_downloads)));

        Ok(Arc::new(Self {
            data_dir,
            config: RwLock::new(config),
            db,
            client,
            tasks: RwLock::new(tasks_map),
            active_runs: RwLock::new(HashMap::new()),
            rate_limiter,
            concurrency,
            events_tx,
        }))
    }

    pub fn subscribe(&self) -> broadcast::Receiver<EngineEvent> {
        self.events_tx.subscribe()
    }

    pub fn get_config(&self) -> AppConfig {
        self.config.read().unwrap().clone()
    }

    pub fn update_config(&self, mut new_cfg: AppConfig) -> Result<AppConfig> {
        new_cfg.default_segments = new_cfg.default_segments.clamp(1, 32);
        new_cfg.max_concurrent_downloads = new_cfg.max_concurrent_downloads.clamp(1, 16);
        let prev_max = self.config.read().unwrap().max_concurrent_downloads;
        new_cfg.save(&self.data_dir)?;
        self.rate_limiter.set_limit(new_cfg.global_speed_limit_bps);
        if new_cfg.max_concurrent_downloads != prev_max {
            *self.concurrency.write().unwrap() =
                Arc::new(Semaphore::new(new_cfg.max_concurrent_downloads));
        }
        *self.config.write().unwrap() = new_cfg.clone();
        Ok(new_cfg)
    }

    pub fn list_downloads(&self) -> Vec<DownloadTask> {
        let mut list: Vec<DownloadTask> = self.tasks.read().unwrap().values().cloned().collect();
        list.sort_by(|a, b| b.created_at.cmp(&a.created_at));
        list
    }

    pub fn get_download(&self, id: &str) -> Option<DownloadTask> {
        self.tasks.read().unwrap().get(id).cloned()
    }

    pub fn request_capture_prompt(&self, request: CaptureRequest) {
        let _ = self.events_tx.send(EngineEvent::CapturePrompt { request });
    }

    pub fn request_bulk_capture_prompt(&self, request: BulkCaptureRequest) {
        let _ = self
            .events_tx
            .send(EngineEvent::CaptureBulkPrompt { request });
    }

    pub fn remember_save_dir(&self, dir: &Path) {
        if dir.as_os_str().is_empty() {
            return;
        }
        let mut cfg = self.config.write().unwrap();
        if cfg.remember_last_save_dir {
            let pb = dir.to_path_buf();
            if cfg.last_save_dir.as_ref() != Some(&pb) {
                cfg.last_save_dir = Some(pb);
                let _ = cfg.save(&self.data_dir);
            }
        }
    }

    pub async fn add_download(self: &Arc<Self>, req: CaptureRequest) -> Result<DownloadTask> {
        url::Url::parse(&req.url).map_err(|e| EngineError::InvalidUrl(e.to_string()))?;

        if let Some(ref custom_dir) = req.save_dir {
            if !custom_dir.as_os_str().is_empty() {
                self.remember_save_dir(custom_dir);
            }
        }

        let cfg = self.get_config();
        let initial_name = req
            .filename
            .clone()
            .filter(|s| !s.trim().is_empty())
            .or_else(|| filename_from_url(&req.url))
            .unwrap_or_else(|| "download.bin".to_string());
        let filename = sanitize_filename(&initial_name);
        let category = FileCategory::from_filename(&filename);
        let save_dir = cfg.resolve_save_dir(req.save_dir.as_ref(), category);
        let file_path = save_dir.join(&filename);
        let max_segments = req
            .max_segments
            .unwrap_or(cfg.default_segments)
            .clamp(1, 32);
        let start_now = req.start_immediately.unwrap_or(true);

        let mut task_headers = req.headers;
        if let Some(q) = req.video_quality {
            task_headers.insert("X-Splits-Video-Quality".to_string(), q);
        }

        let task = DownloadTask {
            id: Uuid::new_v4().to_string(),
            url: req.url,
            final_url: None,
            filename,
            save_dir,
            file_path,
            category,
            status: if start_now {
                DownloadStatus::Queued
            } else {
                DownloadStatus::Paused
            },
            total_bytes: None,
            downloaded_bytes: 0,
            speed_bps: 0,
            eta_seconds: None,
            supports_range: false,
            max_segments,
            active_connections: 0,
            segments: vec![],
            etag: None,
            last_modified: None,
            mime_type: None,
            headers: task_headers,
            cookies: req.cookies,
            referer: req.referer,
            user_agent: req.user_agent,
            error_message: None,
            created_at: Utc::now(),
            completed_at: None,
        };

        self.db.upsert_task(&task)?;
        self.tasks
            .write()
            .unwrap()
            .insert(task.id.clone(), task.clone());
        let _ = self.events_tx.send(EngineEvent::TaskAdded {
            task: task.clone(),
        });

        if start_now {
            self.spawn_task_runner(task.id.clone());
        }

        Ok(task)
    }

    pub async fn add_downloads_bulk(
        self: &Arc<Self>,
        requests: Vec<CaptureRequest>,
    ) -> BulkDownloadResult {
        let mut result = BulkDownloadResult::default();
        for req in requests {
            let url = req.url.clone();
            match self.add_download(req).await {
                Ok(task) => result.added.push(task),
                Err(err) => result.failed.push(BulkDownloadError {
                    url,
                    error: err.to_string(),
                }),
            }
        }
        result
    }

    pub fn pause_download(&self, id: &str) -> Result<()> {
        if let Some(run) = self.active_runs.write().unwrap().remove(id) {
            run.cancel.cancel();
        }
        let mut tasks = self.tasks.write().unwrap();
        let task = tasks
            .get_mut(id)
            .ok_or_else(|| EngineError::NotFound(id.to_string()))?;
        if matches!(
            task.status,
            DownloadStatus::Queued | DownloadStatus::Probing | DownloadStatus::Downloading
        ) {
            task.status = DownloadStatus::Paused;
            task.speed_bps = 0;
            task.eta_seconds = None;
            task.active_connections = 0;
            for seg in &mut task.segments {
                seg.active = false;
            }
            let _ = self.db.upsert_task(task);
            let _ = self.events_tx.send(EngineEvent::TaskUpdated {
                task: task.clone(),
            });
        }
        Ok(())
    }

    pub fn resume_download(self: &Arc<Self>, id: &str) -> Result<()> {
        {
            let mut tasks = self.tasks.write().unwrap();
            let task = tasks
                .get_mut(id)
                .ok_or_else(|| EngineError::NotFound(id.to_string()))?;
            if matches!(task.status, DownloadStatus::Completed | DownloadStatus::Downloading) {
                return Ok(());
            }
            task.status = DownloadStatus::Queued;
            task.error_message = None;
            self.db.upsert_task(task)?;
            let _ = self.events_tx.send(EngineEvent::TaskUpdated {
                task: task.clone(),
            });
        }
        self.spawn_task_runner(id.to_string());
        Ok(())
    }

    pub fn pause_all(&self) {
        let ids: Vec<String> = self
            .tasks
            .read()
            .unwrap()
            .values()
            .filter(|t| {
                matches!(
                    t.status,
                    DownloadStatus::Queued | DownloadStatus::Probing | DownloadStatus::Downloading
                )
            })
            .map(|t| t.id.clone())
            .collect();
        for id in ids {
            let _ = self.pause_download(&id);
        }
    }

    pub fn resume_all(self: &Arc<Self>) {
        let ids: Vec<String> = self
            .tasks
            .read()
            .unwrap()
            .values()
            .filter(|t| matches!(t.status, DownloadStatus::Paused | DownloadStatus::Failed))
            .map(|t| t.id.clone())
            .collect();
        for id in ids {
            let _ = self.resume_download(&id);
        }
    }

    pub fn refresh_url(
        self: &Arc<Self>,
        id: &str,
        new_url: String,
        new_cookies: Option<String>,
        auto_resume: bool,
    ) -> Result<DownloadTask> {
        url::Url::parse(&new_url).map_err(|e| EngineError::InvalidUrl(e.to_string()))?;
        let _ = self.pause_download(id);
        let updated = {
            let mut tasks = self.tasks.write().unwrap();
            let task = tasks
                .get_mut(id)
                .ok_or_else(|| EngineError::NotFound(id.to_string()))?;
            task.url = new_url;
            task.final_url = None;
            if let Some(c) = new_cookies {
                task.cookies = Some(c);
            }
            task.error_message = None;
            self.db.upsert_task(task)?;
            task.clone()
        };
        let _ = self.events_tx.send(EngineEvent::TaskUpdated {
            task: updated.clone(),
        });
        if auto_resume {
            self.resume_download(id)?;
        }
        Ok(updated)
    }

    pub fn delete_download(&self, id: &str, delete_files: bool) -> Result<()> {
        if let Some(run) = self.active_runs.write().unwrap().remove(id) {
            run.cancel.cancel();
        }
        let removed = self.tasks.write().unwrap().remove(id);
        self.db.delete_task(id)?;

        if let Some(task) = removed {
            let part_path = PositionalFile::part_path_for(&task.file_path);
            if part_path.exists() {
                let _ = std::fs::remove_file(&part_path);
            }
            if delete_files && task.file_path.exists() {
                let _ = std::fs::remove_file(&task.file_path);
            }
        }
        let _ = self.events_tx.send(EngineEvent::TaskRemoved {
            id: id.to_string(),
        });
        Ok(())
    }

    fn has_newer_run(&self, id: &str, run_id: u64) -> bool {
        self.active_runs
            .read()
            .unwrap()
            .get(id)
            .map(|r| r.run_id != run_id)
            .unwrap_or(false)
    }

    fn spawn_task_runner(self: &Arc<Self>, id: String) {
        let cancel = CancellationToken::new();
        let run_id = NEXT_RUN_ID.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        {
            let mut runs = self.active_runs.write().unwrap();
            if runs.contains_key(&id) {
                return;
            }
            runs.insert(
                id.clone(),
                ActiveRun {
                    run_id,
                    cancel: cancel.clone(),
                },
            );
        }

        let engine = Arc::clone(self);
        tokio::spawn(async move {
            let result = engine.execute_task(&id, run_id, cancel.clone()).await;
            {
                let mut runs = engine.active_runs.write().unwrap();
                if runs.get(&id).map(|r| r.run_id) == Some(run_id) {
                    runs.remove(&id);
                }
            }

            if let Err(err) = result {
                if cancel.is_cancelled()
                    || matches!(err, EngineError::Cancelled)
                    || engine.has_newer_run(&id, run_id)
                {
                    return;
                }
                let mut tasks = engine.tasks.write().unwrap();
                if let Some(task) = tasks.get_mut(&id) {
                    task.status = DownloadStatus::Failed;
                    task.speed_bps = 0;
                    task.eta_seconds = None;
                    task.active_connections = 0;
                    task.error_message = Some(err.to_string());
                    let _ = engine.db.upsert_task(task);
                    let _ = engine.events_tx.send(EngineEvent::TaskFailed {
                        id: id.clone(),
                        error: err.to_string(),
                    });
                    let _ = engine.events_tx.send(EngineEvent::TaskUpdated {
                        task: task.clone(),
                    });
                }
            }
        });
    }

    async fn execute_task(&self, id: &str, run_id: u64, cancel: CancellationToken) -> Result<()> {
        let sem = Arc::clone(&self.concurrency.read().unwrap());
        let _permit = tokio::select! {
            _ = cancel.cancelled() => return Err(EngineError::Cancelled),
            p = sem.acquire_owned() => p.map_err(|e| EngineError::Other(e.to_string()))?,
        };

        if cancel.is_cancelled() || self.has_newer_run(id, run_id) {
            return Err(EngineError::Cancelled);
        }

        // 1. Mark Probing
        let mut task = {
            let mut tasks = self.tasks.write().unwrap();
            let t = tasks
                .get_mut(id)
                .ok_or_else(|| EngineError::NotFound(id.to_string()))?;
            t.status = DownloadStatus::Probing;
            t.error_message = None;
            let _ = self.db.upsert_task(t);
            let _ = self.events_tx.send(EngineEvent::TaskUpdated { task: t.clone() });
            t.clone()
        };

        // Fast path: YouTube & supported video platforms use auto-managed yt-dlp (up to 4K, zero HTTP 403)
        if crate::ytdlp::is_video_platform_url(&task.url) {
            return self.execute_ytdlp_task(id, run_id, task, cancel).await;
        }

        let headers = build_request_headers(
            task.referer.as_deref(),
            task.user_agent.as_deref(),
            task.cookies.as_deref(),
            &task.headers,
        );

        // Fast path: known HLS (.m3u8) stream -> download all segments concurrently & remux to full MP4
        if crate::hls::is_hls_task(
            &task.url,
            task.final_url.as_deref(),
            task.mime_type.as_deref(),
            &task.headers,
        ) {
            return self
                .execute_hls_task(id, run_id, task, headers, cancel)
                .await;
        }

        // 2. Probe if we don't have metadata yet (or if URL was refreshed)
        if task.total_bytes.is_none() || task.final_url.is_none() {
            let probe = tokio::select! {
                _ = cancel.cancelled() => return Err(EngineError::Cancelled),
                p = probe_url(&self.client, &task.url, &headers, Some(task.filename.as_str()).filter(|f| *f != "download.bin")) => p?,
            };

            // Detect disguised HLS playlists (#EXTM3U content or redirected .m3u8/mpegurl) so we never
            // accidentally save an 814-byte playlist text file instead of the full source video!
            if probe.is_hls_manifest
                || crate::hls::is_hls_task(
                    &task.url,
                    Some(&probe.final_url),
                    probe.mime_type.as_deref(),
                    &task.headers,
                )
            {
                task.final_url = Some(probe.final_url);
                task.mime_type = probe.mime_type;
                task.total_bytes = None;
                if task.downloaded_bytes == 0 && !probe.filename.is_empty() {
                    task.filename = probe.filename;
                }
                return self
                    .execute_hls_task(id, run_id, task, headers, cancel)
                    .await;
            }

            let cfg = self.get_config();
            let category = FileCategory::from_filename(&probe.filename);
            // Preserve custom save_dir if user chose one; otherwise re-categorize with probed filename
            let save_dir = if task.save_dir == cfg.download_dir && cfg.categorize_by_type {
                cfg.download_dir.join(category.subfolder_name())
            } else {
                task.save_dir.clone()
            };

            // If we already had segments from a previous partial download and size/etag changed, reset segments
            let metadata_changed = task.total_bytes.is_some() && task.total_bytes != probe.total_bytes;
            if metadata_changed {
                task.segments.clear();
                task.downloaded_bytes = 0;
            }

            task.final_url = Some(probe.final_url);
            if task.downloaded_bytes == 0 {
                task.filename = probe.filename;
                task.category = category;
                task.save_dir = save_dir.clone();
                task.file_path = unique_path(&save_dir.join(&task.filename));
            }
            task.total_bytes = probe.total_bytes;
            task.supports_range = probe.supports_range;
            task.etag = probe.etag;
            task.last_modified = probe.last_modified;
            task.mime_type = probe.mime_type;
        }

        if cancel.is_cancelled() || self.has_newer_run(id, run_id) {
            return Err(EngineError::Cancelled);
        }

        task.status = DownloadStatus::Downloading;
        {
            self.tasks.write().unwrap().insert(id.to_string(), task.clone());
            self.db.upsert_task(&task)?;
            let _ = self.events_tx.send(EngineEvent::TaskUpdated { task: task.clone() });
        }

        // 3. Open direct positional .splits.part file
        let file = PositionalFile::open_or_create(&task.file_path, task.total_bytes)?;
        let progress = Arc::new(LiveProgress::new(task.downloaded_bytes, task.segments.clone()));

        // 4. Run download while emitting ~5 Hz telemetry updates and periodic SQLite flushes
        let run_url = task.final_url.clone().unwrap_or_else(|| task.url.clone());
        let dl_file = file.clone();
        let dl_client = self.client.clone();
        let dl_progress = Arc::clone(&progress);
        let dl_limiter = Arc::clone(&self.rate_limiter);
        let dl_cancel = cancel.clone();
        let dl_max_segments = task.max_segments;
        let dl_total_bytes = task.total_bytes;
        let dl_supports_range = task.supports_range;
        let dl_etag = task.etag.clone();
        let dl_last_modified = task.last_modified.clone();
        let dl_segments = task.segments.clone();

        let outcome = {
            let download_fut = async move {
                let run_cfg = SegmentRunConfig {
                    url: run_url,
                    headers,
                    total_bytes: dl_total_bytes,
                    supports_range: dl_supports_range,
                    max_segments: dl_max_segments,
                    etag: dl_etag,
                    last_modified: dl_last_modified,
                    initial_segments: dl_segments,
                };
                run_download(
                    dl_client,
                    dl_file,
                    run_cfg,
                    dl_progress,
                    dl_limiter,
                    dl_cancel,
                )
                .await
            };
            tokio::pin!(download_fut);

            let mut interval = tokio::time::interval(Duration::from_millis(200));
            let mut last_tick = Instant::now();
            let mut last_bytes = task.downloaded_bytes;
            let mut smoothed_speed: f64 = 0.0;
            let mut db_flush_counter: u32 = 0;

            loop {
                tokio::select! {
                    res = &mut download_fut => break res?,
                    _ = interval.tick() => {
                        if cancel.is_cancelled() || self.has_newer_run(id, run_id) {
                            continue;
                        }
                        let now = Instant::now();
                        let dt = now.duration_since(last_tick).as_secs_f64().max(0.05);
                        let (dl, active, segs) = progress.snapshot();
                        let delta = dl.saturating_sub(last_bytes);
                        let inst_speed = delta as f64 / dt;
                        smoothed_speed = if smoothed_speed == 0.0 {
                            inst_speed
                        } else {
                            smoothed_speed * 0.65 + inst_speed * 0.35
                        };
                        let speed_bps = smoothed_speed as u64;
                        let eta_seconds = task.total_bytes.and_then(|total| {
                            if speed_bps > 0 && total > dl {
                                Some((total - dl) / speed_bps)
                            } else {
                                None
                            }
                        });

                        last_tick = now;
                        last_bytes = dl;
                        db_flush_counter += 1;

                        let updated = {
                            let mut tasks = self.tasks.write().unwrap();
                            if let Some(t) = tasks.get_mut(id) {
                                t.downloaded_bytes = match t.total_bytes {
                                    Some(total) => dl.min(total),
                                    None => dl,
                                };
                                t.speed_bps = speed_bps;
                                t.eta_seconds = eta_seconds;
                                t.active_connections = active;
                                t.segments = segs;
                                if db_flush_counter % 10 == 0 {
                                    let _ = self.db.upsert_task(t);
                                }
                                Some(t.clone())
                            } else {
                                None
                            }
                        };
                        if let Some(t) = updated {
                            let _ = self.events_tx.send(EngineEvent::TaskUpdated { task: t });
                        }
                    }
                }
            }
        };

        let (dl, _, mut segs) = progress.snapshot();

        match outcome {
            RunOutcome::Paused => {
                let _ = file.sync_data();
                if self.has_newer_run(id, run_id) {
                    return Ok(());
                }
                for seg in &mut segs {
                    seg.active = false;
                }
                let mut tasks = self.tasks.write().unwrap();
                if let Some(t) = tasks.get_mut(id) {
                    t.downloaded_bytes = dl;
                    t.speed_bps = 0;
                    t.eta_seconds = None;
                    t.active_connections = 0;
                    t.segments = segs;
                    t.status = DownloadStatus::Paused;
                    let _ = self.db.upsert_task(t);
                    let _ = self.events_tx.send(EngineEvent::TaskUpdated { task: t.clone() });
                }
                Ok(())
            }
            RunOutcome::Completed => {
                // Run sync + Defender/OneDrive-safe rename off the Tokio async worker pool
                let desired_final = task.file_path.clone();
                let final_path = tokio::task::spawn_blocking(move || file.finalize(&desired_final))
                    .await
                    .map_err(|e| EngineError::Other(e.to_string()))??;
                let final_filename = final_path
                    .file_name()
                    .and_then(|s| s.to_str())
                    .unwrap_or(&task.filename)
                    .to_string();
                let actual_size = final_path
                    .metadata()
                    .map(|m| m.len())
                    .ok()
                    .or(task.total_bytes)
                    .unwrap_or(dl);

                let mut tasks = self.tasks.write().unwrap();
                if let Some(t) = tasks.get_mut(id) {
                    t.total_bytes = Some(actual_size);
                    t.downloaded_bytes = actual_size;
                    t.file_path = final_path;
                    t.filename = final_filename;
                    t.speed_bps = 0;
                    t.eta_seconds = Some(0);
                    t.active_connections = 0;
                    for seg in &mut segs {
                        seg.active = false;
                        seg.finished = true;
                    }
                    t.segments = segs;
                    t.status = DownloadStatus::Completed;
                    t.completed_at = Some(Utc::now());
                    self.db.upsert_task(t)?;
                    let _ = self.events_tx.send(EngineEvent::TaskCompleted { task: t.clone() });
                    let _ = self.events_tx.send(EngineEvent::TaskUpdated { task: t.clone() });
                }
                Ok(())
            }
        }
    }

    async fn execute_hls_task(
        &self,
        id: &str,
        run_id: u64,
        mut task: DownloadTask,
        headers: reqwest::header::HeaderMap,
        cancel: CancellationToken,
    ) -> Result<()> {
        if cancel.is_cancelled() || self.has_newer_run(id, run_id) {
            return Err(EngineError::Cancelled);
        }

        let cfg = self.get_config();
        let mp4_name = crate::hls::ensure_mp4_filename(&task.filename);
        let save_dir = if task.save_dir == cfg.download_dir && cfg.categorize_by_type {
            cfg.download_dir.join(FileCategory::Videos.subfolder_name())
        } else {
            task.save_dir.clone()
        };

        task.filename = mp4_name;
        task.category = FileCategory::Videos;
        task.save_dir = save_dir.clone();
        task.file_path = unique_path(&save_dir.join(&task.filename));
        task.total_bytes = None;
        task.downloaded_bytes = 0;
        task.status = DownloadStatus::Downloading;
        {
            self.tasks
                .write()
                .unwrap()
                .insert(id.to_string(), task.clone());
            self.db.upsert_task(&task)?;
            let _ = self
                .events_tx
                .send(EngineEvent::TaskUpdated { task: task.clone() });
        }

        let run_url = task.final_url.clone().unwrap_or_else(|| task.url.clone());
        let desired_path = task.file_path.clone();
        let progress = Arc::new(LiveProgress::new(0, vec![]));

        let hls_fut = crate::hls::download_hls_to_mp4(
            self.client.clone(),
            &run_url,
            headers,
            &desired_path,
            task.max_segments,
            Arc::clone(&progress),
            Arc::clone(&self.rate_limiter),
            cancel.clone(),
            |estimated_total| {
                let mut tasks = self.tasks.write().unwrap();
                if let Some(t) = tasks.get_mut(id) {
                    if estimated_total > 0 {
                        t.total_bytes = Some(estimated_total);
                    }
                }
            },
        );
        tokio::pin!(hls_fut);

        let mut interval = tokio::time::interval(Duration::from_millis(200));
        let mut last_tick = Instant::now();
        let mut last_bytes: u64 = 0;
        let mut smoothed_speed: f64 = 0.0;

        let hls_result = loop {
            tokio::select! {
                res = &mut hls_fut => break res,
                _ = interval.tick() => {
                    if cancel.is_cancelled() || self.has_newer_run(id, run_id) {
                        continue;
                    }
                    let now = Instant::now();
                    let dt = now.duration_since(last_tick).as_secs_f64().max(0.05);
                    let (dl, active, segs) = progress.snapshot();
                    let delta = dl.saturating_sub(last_bytes);
                    let inst = delta as f64 / dt;
                    smoothed_speed = if smoothed_speed == 0.0 {
                        inst
                    } else {
                        smoothed_speed * 0.65 + inst * 0.35
                    };
                    let speed_bps = smoothed_speed as u64;
                    last_tick = now;
                    last_bytes = dl;

                    let updated = {
                        let mut tasks = self.tasks.write().unwrap();
                        if let Some(t) = tasks.get_mut(id) {
                            t.downloaded_bytes = dl;
                            t.speed_bps = speed_bps;
                            t.active_connections = active;
                            t.segments = segs;
                            t.eta_seconds = t.total_bytes.and_then(|tot| {
                                if speed_bps > 0 && tot > dl {
                                    Some((tot - dl) / speed_bps)
                                } else {
                                    None
                                }
                            });
                            Some(t.clone())
                        } else {
                            None
                        }
                    };
                    if let Some(t) = updated {
                        let _ = self.events_tx.send(EngineEvent::TaskUpdated { task: t });
                    }
                }
            }
        };

        match hls_result {
            Err(EngineError::Cancelled) => {
                if self.has_newer_run(id, run_id) {
                    return Ok(());
                }
                let mut tasks = self.tasks.write().unwrap();
                if let Some(t) = tasks.get_mut(id) {
                    t.status = DownloadStatus::Paused;
                    t.speed_bps = 0;
                    t.eta_seconds = None;
                    t.active_connections = 0;
                    for seg in &mut t.segments {
                        seg.active = false;
                    }
                    let _ = self.db.upsert_task(t);
                    let _ = self
                        .events_tx
                        .send(EngineEvent::TaskUpdated { task: t.clone() });
                }
                Ok(())
            }
            Err(e) => Err(e),
            Ok(done) => {
                let final_filename = done
                    .final_path
                    .file_name()
                    .and_then(|s| s.to_str())
                    .unwrap_or(&task.filename)
                    .to_string();
                let mut tasks = self.tasks.write().unwrap();
                if let Some(t) = tasks.get_mut(id) {
                    t.file_path = done.final_path;
                    t.filename = final_filename;
                    t.total_bytes = Some(done.total_bytes);
                    t.downloaded_bytes = done.total_bytes;
                    t.speed_bps = 0;
                    t.eta_seconds = Some(0);
                    t.active_connections = 0;
                    for seg in &mut t.segments {
                        seg.active = false;
                        seg.finished = true;
                    }
                    t.status = DownloadStatus::Completed;
                    t.completed_at = Some(Utc::now());
                    self.db.upsert_task(t)?;
                    let _ = self
                        .events_tx
                        .send(EngineEvent::TaskCompleted { task: t.clone() });
                    let _ = self
                        .events_tx
                        .send(EngineEvent::TaskUpdated { task: t.clone() });
                }
                Ok(())
            }
        }
    }

    async fn execute_ytdlp_task(
        &self,
        id: &str,
        run_id: u64,
        mut task: DownloadTask,
        cancel: CancellationToken,
    ) -> Result<()> {
        if cancel.is_cancelled() || self.has_newer_run(id, run_id) {
            return Err(EngineError::Cancelled);
        }
        task.status = DownloadStatus::Downloading;
        task.category = FileCategory::Videos;
        {
            self.tasks.write().unwrap().insert(id.to_string(), task.clone());
            self.db.upsert_task(&task)?;
            let _ = self.events_tx.send(EngineEvent::TaskUpdated { task: task.clone() });
        }

        let quality = task
            .headers
            .get("X-Splits-Video-Quality")
            .cloned();
        let progress = Arc::new(LiveProgress::new(0, vec![]));

        let dl_fut = crate::ytdlp::download_with_ytdlp(
            self.client.clone(),
            &task.url,
            &task.save_dir,
            quality.as_deref(),
            task.max_segments,
            Arc::clone(&progress),
            Arc::clone(&self.rate_limiter),
            cancel.clone(),
            |total, fname| {
                let mut tasks = self.tasks.write().unwrap();
                if let Some(t) = tasks.get_mut(id) {
                    if total > 0 {
                        t.total_bytes = Some(total);
                    }
                    if let Some(name) = fname {
                        t.filename = name;
                    }
                }
            },
        );
        tokio::pin!(dl_fut);

        let mut interval = tokio::time::interval(Duration::from_millis(250));
        let mut last_tick = Instant::now();
        let mut last_bytes: u64 = 0;
        let mut smoothed_speed: f64 = 0.0;

        let yt_result = loop {
            tokio::select! {
                res = &mut dl_fut => break res,
                _ = interval.tick() => {
                    if cancel.is_cancelled() || self.has_newer_run(id, run_id) {
                        continue;
                    }
                    let now = Instant::now();
                    let dt = now.duration_since(last_tick).as_secs_f64().max(0.05);
                    let (dl, active, segs) = progress.snapshot();
                    let delta = dl.saturating_sub(last_bytes);
                    let inst = delta as f64 / dt;
                    smoothed_speed = if smoothed_speed == 0.0 { inst } else { smoothed_speed * 0.65 + inst * 0.35 };
                    let speed_bps = smoothed_speed as u64;
                    last_tick = now;
                    last_bytes = dl;

                    let updated = {
                        let mut tasks = self.tasks.write().unwrap();
                        if let Some(t) = tasks.get_mut(id) {
                            t.downloaded_bytes = dl;
                            t.speed_bps = speed_bps;
                            t.active_connections = active;
                            t.segments = segs;
                            t.eta_seconds = t.total_bytes.and_then(|tot| {
                                if speed_bps > 0 && tot > dl { Some((tot - dl) / speed_bps) } else { None }
                            });
                            Some(t.clone())
                        } else {
                            None
                        }
                    };
                    if let Some(t) = updated {
                        let _ = self.events_tx.send(EngineEvent::TaskUpdated { task: t });
                    }
                }
            }
        };

        match yt_result {
            Err(EngineError::Cancelled) => {
                if self.has_newer_run(id, run_id) {
                    return Ok(());
                }
                let mut tasks = self.tasks.write().unwrap();
                if let Some(t) = tasks.get_mut(id) {
                    t.status = DownloadStatus::Paused;
                    t.speed_bps = 0;
                    t.eta_seconds = None;
                    t.active_connections = 0;
                    for seg in &mut t.segments {
                        seg.active = false;
                    }
                    let _ = self.db.upsert_task(t);
                    let _ = self.events_tx.send(EngineEvent::TaskUpdated { task: t.clone() });
                }
                Ok(())
            }
            Err(e) => Err(e),
            Ok(done) => {
                let final_filename = done
                    .final_path
                    .file_name()
                    .and_then(|s| s.to_str())
                    .unwrap_or(&task.filename)
                    .to_string();
                let mut tasks = self.tasks.write().unwrap();
                if let Some(t) = tasks.get_mut(id) {
                    t.file_path = done.final_path;
                    t.filename = final_filename;
                    t.total_bytes = Some(done.total_bytes);
                    t.downloaded_bytes = done.total_bytes;
                    t.speed_bps = 0;
                    t.eta_seconds = Some(0);
                    t.active_connections = 0;
                    t.status = DownloadStatus::Completed;
                    t.completed_at = Some(Utc::now());
                    self.db.upsert_task(t)?;
                    let _ = self.events_tx.send(EngineEvent::TaskCompleted { task: t.clone() });
                    let _ = self.events_tx.send(EngineEvent::TaskUpdated { task: t.clone() });
                }
                Ok(())
            }
        }
    }
}
