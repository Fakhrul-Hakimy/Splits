pub mod config;
pub mod db;
pub mod hls;
pub mod integrity;
pub mod ipc;
pub mod model;
pub mod probe;
pub mod scheduler;
pub mod segmenter;
pub mod storage;
pub mod throttle;
pub mod updater;
pub mod ytdlp;

pub use config::AppConfig;
pub use integrity::{compute_checksums, ChecksumResult};
pub use ipc::{start_ipc_server, IpcConnectionInfo};
pub use model::{
    BulkCaptureRequest, BulkDownloadError, BulkDownloadResult, CaptureRequest, DownloadStatus,
    DownloadTask, EngineError, EngineEvent, FileCategory, Result, SegmentState,
};
pub use scheduler::DownloadEngine;
pub use updater::{
    check_for_updates, download_update_installer, installed_extension_version, is_newer_version,
    launch_installer, update_browser_extension, ReleaseEntry, UpdateCheckResult, UpdateProgress,
};

#[cfg(test)]
mod integration_tests {
    use super::*;
    use axum::body::Body;
    use axum::extract::State;
    use axum::http::{header, HeaderMap, Response, StatusCode};
    use axum::routing::get;
    use axum::Router;
    use sha2::{Digest, Sha256};
    use std::sync::Arc;
    use tokio::net::TcpListener;

    #[derive(Clone)]
    struct TestServerState {
        payload: Arc<Vec<u8>>,
        required_cookie: Option<String>,
        supports_range: bool,
    }

    async fn serve_file(
        State(state): State<TestServerState>,
        headers: HeaderMap,
    ) -> Response<Body> {
        if let Some(ref expected_cookie) = state.required_cookie {
            let got = headers
                .get(header::COOKIE)
                .and_then(|v| v.to_str().ok())
                .unwrap_or("");
            if got != expected_cookie {
                return Response::builder()
                    .status(StatusCode::FORBIDDEN)
                    .body(Body::from("Missing auth cookie"))
                    .unwrap();
            }
        }

        let total = state.payload.len();
        if state.supports_range {
            if let Some(range_hdr) = headers.get(header::RANGE).and_then(|v| v.to_str().ok()) {
                if let Some(spec) = range_hdr.strip_prefix("bytes=") {
                    let parts: Vec<&str> = spec.split('-').collect();
                    if parts.len() == 2 {
                        let start: usize = parts[0].parse().unwrap_or(0);
                        let end: usize = parts[1]
                            .parse()
                            .unwrap_or(total - 1)
                            .min(total - 1);
                        let slice = state.payload[start..=end].to_vec();
                        return Response::builder()
                            .status(StatusCode::PARTIAL_CONTENT)
                            .header(header::ACCEPT_RANGES, "bytes")
                            .header(header::CONTENT_LENGTH, slice.len())
                            .header(
                                header::CONTENT_RANGE,
                                format!("bytes {start}-{end}/{total}"),
                            )
                            .header(header::ETAG, "\"splits-test-etag-v1\"")
                            .header(
                                header::CONTENT_DISPOSITION,
                                "attachment; filename=\"test-bundle.bin\"",
                            )
                            .body(Body::from(slice))
                            .unwrap();
                    }
                }
            }
        }

        let mut builder = Response::builder()
            .status(StatusCode::OK)
            .header(header::CONTENT_LENGTH, total)
            .header(
                header::CONTENT_DISPOSITION,
                "attachment; filename=\"test-bundle.bin\"",
            );
        if state.supports_range {
            builder = builder.header(header::ACCEPT_RANGES, "bytes");
        }
        builder.body(Body::from((*state.payload).clone())).unwrap()
    }

    async fn spawn_test_server(
        size: usize,
        required_cookie: Option<&str>,
        supports_range: bool,
    ) -> (String, String) {
        let mut data = vec![0u8; size];
        for (i, b) in data.iter_mut().enumerate() {
            *b = ((i * 31 + 17) % 251) as u8;
        }
        let expected_sha = hex::encode(Sha256::digest(&data));

        let state = TestServerState {
            payload: Arc::new(data),
            required_cookie: required_cookie.map(String::from),
            supports_range,
        };

        let app = Router::new()
            .route("/file", get(serve_file).head(serve_file))
            .with_state(state);
        let listener = TcpListener::bind(("127.0.0.1", 0)).await.unwrap();
        let addr = listener.local_addr().unwrap();
        tokio::spawn(async move {
            let _ = axum::serve(listener, app).await;
        });

        (format!("http://{addr}/file"), expected_sha)
    }

    #[tokio::test]
    async fn multi_segment_authenticated_download_matches_sha256() {
        let tmp = tempfile::tempdir().unwrap();
        let data_dir = tmp.path().join("data");
        let dl_dir = tmp.path().join("downloads");
        std::fs::create_dir_all(&dl_dir).unwrap();

        let (url, expected_sha) =
            spawn_test_server(3 * 1024 * 1024 + 137, Some("session=splits_ok"), true).await;

        let engine = DownloadEngine::new(data_dir).unwrap();
        let mut rx = engine.subscribe();

        let task = engine
            .add_download(CaptureRequest {
                url,
                save_dir: Some(dl_dir),
                cookies: Some("session=splits_ok".to_string()),
                max_segments: Some(8),
                ..Default::default()
            })
            .await
            .unwrap();

        let completed = tokio::time::timeout(std::time::Duration::from_secs(15), async {
            loop {
                match rx.recv().await {
                    Ok(EngineEvent::TaskCompleted { task: t }) if t.id == task.id => return t,
                    Ok(EngineEvent::TaskFailed { id, error }) if id == task.id => {
                        panic!("Download failed unexpectedly: {error}");
                    }
                    _ => {}
                }
            }
        })
        .await
        .expect("timed out waiting for download completion");

        assert_eq!(completed.filename, "test-bundle.bin");
        assert!(completed.supports_range);
        assert!(completed.segments.len() >= 4);

        let checksum = compute_checksums(completed.file_path, Some(expected_sha.clone()))
            .await
            .unwrap();
        assert_eq!(checksum.sha256, expected_sha);
        assert_eq!(checksum.matches_expected, Some(true));
    }

    #[tokio::test]
    async fn single_stream_fallback_without_range_support() {
        let tmp = tempfile::tempdir().unwrap();
        let data_dir = tmp.path().join("data");
        let dl_dir = tmp.path().join("downloads");
        std::fs::create_dir_all(&dl_dir).unwrap();

        let (url, expected_sha) = spawn_test_server(600 * 1024, None, false).await;
        let engine = DownloadEngine::new(data_dir).unwrap();
        let mut rx = engine.subscribe();

        let task = engine
            .add_download(CaptureRequest {
                url,
                save_dir: Some(dl_dir),
                max_segments: Some(8),
                ..Default::default()
            })
            .await
            .unwrap();

        let completed = tokio::time::timeout(std::time::Duration::from_secs(15), async {
            loop {
                match rx.recv().await {
                    Ok(EngineEvent::TaskCompleted { task: t }) if t.id == task.id => return t,
                    Ok(EngineEvent::TaskFailed { id, error }) if id == task.id => {
                        panic!("Fallback download failed: {error}");
                    }
                    _ => {}
                }
            }
        })
        .await
        .expect("timed out waiting for fallback completion");

        let checksum = compute_checksums(completed.file_path, Some(expected_sha.clone()))
            .await
            .unwrap();
        assert_eq!(checksum.matches_expected, Some(true));
    }

    #[tokio::test]
    async fn pause_and_resume_completes_cleanly() {
        let tmp = tempfile::tempdir().unwrap();
        let data_dir = tmp.path().join("data");
        let dl_dir = tmp.path().join("downloads");
        std::fs::create_dir_all(&dl_dir).unwrap();

        let (url, expected_sha) = spawn_test_server(2 * 1024 * 1024 + 99, None, true).await;
        let engine = DownloadEngine::new(data_dir).unwrap();
        let mut rx = engine.subscribe();

        // Start paused, then resume, then pause, then resume
        let task = engine
            .add_download(CaptureRequest {
                url,
                save_dir: Some(dl_dir),
                max_segments: Some(8),
                start_immediately: Some(false),
                ..Default::default()
            })
            .await
            .unwrap();

        engine.resume_download(&task.id).unwrap();
        engine.pause_download(&task.id).unwrap();
        engine.resume_download(&task.id).unwrap();

        let completed = tokio::time::timeout(std::time::Duration::from_secs(15), async {
            loop {
                match rx.recv().await {
                    Ok(EngineEvent::TaskCompleted { task: t }) if t.id == task.id => return t,
                    Ok(EngineEvent::TaskFailed { id, error }) if id == task.id => {
                        panic!("Resume download failed: {error}");
                    }
                    _ => {}
                }
            }
        })
        .await
        .expect("timed out waiting for resumed download completion");

        let checksum = compute_checksums(completed.file_path, Some(expected_sha.clone()))
            .await
            .unwrap();
        assert_eq!(checksum.matches_expected, Some(true));
    }

    #[tokio::test]
    async fn bulk_download_adds_valid_and_remembers_last_save_dir() {
        let tmp = tempfile::tempdir().unwrap();
        let data_dir = tmp.path().join("data");
        let custom_dir = tmp.path().join("parts-folder");
        std::fs::create_dir_all(&custom_dir).unwrap();

        let (url, _) = spawn_test_server(256 * 1024, None, true).await;
        let engine = DownloadEngine::new(data_dir.clone()).unwrap();

        let result = engine
            .add_downloads_bulk(vec![
                CaptureRequest {
                    url: url.clone(),
                    filename: Some("archive.part1.rar".to_string()),
                    save_dir: Some(custom_dir.clone()),
                    start_immediately: Some(false),
                    ..Default::default()
                },
                CaptureRequest {
                    url: "not-a-valid-url".to_string(),
                    save_dir: Some(custom_dir.clone()),
                    start_immediately: Some(false),
                    ..Default::default()
                },
                CaptureRequest {
                    url: url.clone(),
                    filename: Some("archive.part2.rar".to_string()),
                    save_dir: None,
                    start_immediately: Some(false),
                    ..Default::default()
                },
            ])
            .await;

        assert_eq!(result.added.len(), 2);
        assert_eq!(result.failed.len(), 1);
        // Second valid task had save_dir = None and should automatically inherit remembered custom_dir
        assert_eq!(result.added[0].save_dir, custom_dir);
        assert_eq!(result.added[1].save_dir, custom_dir);

        // Reload config from disk and confirm last_save_dir persisted
        let reloaded = AppConfig::load(&data_dir).unwrap();
        assert_eq!(reloaded.last_save_dir, Some(custom_dir));
    }
}
