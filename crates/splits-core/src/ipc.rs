use crate::model::{BulkCaptureRequest, CaptureRequest, Result};
use crate::scheduler::DownloadEngine;
use axum::extract::State;
use axum::http::{HeaderMap, StatusCode};
use axum::routing::{get, post};
use axum::{Json, Router};
use rand::RngCore;
use serde::{Deserialize, Serialize};
use std::net::SocketAddr;
use std::path::Path;
use std::sync::Arc;
use tokio::net::TcpListener;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct IpcConnectionInfo {
    pub port: u16,
    pub token: String,
    pub pid: u32,
}

#[derive(Clone)]
struct IpcState {
    engine: Arc<DownloadEngine>,
    token: String,
}

#[derive(Serialize)]
struct HealthResponse {
    ok: bool,
    app: &'static str,
    version: &'static str,
    author: &'static str,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct CaptureResponse {
    ok: bool,
    task_id: String,
    filename: String,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct BulkCaptureResponse {
    ok: bool,
    count: usize,
    failed: usize,
    prompt: bool,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct RulesResponse {
    capture_enabled: bool,
    min_capture_size_bytes: u64,
    capture_extensions: Vec<String>,
    excluded_domains: Vec<String>,
}

fn generate_token() -> String {
    let mut bytes = [0u8; 32];
    rand::thread_rng().fill_bytes(&mut bytes);
    hex::encode(bytes)
}

pub fn ipc_info_path(data_dir: &Path) -> std::path::PathBuf {
    data_dir.join("ipc.json")
}

pub async fn start_ipc_server(
    engine: Arc<DownloadEngine>,
    data_dir: &Path,
    preferred_port: u16,
) -> Result<IpcConnectionInfo> {
    let token = generate_token();

    let listener = match TcpListener::bind(("127.0.0.1", preferred_port)).await {
        Ok(l) => l,
        Err(_) => TcpListener::bind(("127.0.0.1", 0)).await?,
    };
    let actual_port = listener.local_addr()?.port();

    let info = IpcConnectionInfo {
        port: actual_port,
        token: token.clone(),
        pid: std::process::id(),
    };

    std::fs::create_dir_all(data_dir)?;
    std::fs::write(ipc_info_path(data_dir), serde_json::to_string_pretty(&info)?)?;

    let state = IpcState { engine, token };
    let app = Router::new()
        .route("/health", get(health_handler))
        .route("/rules", get(rules_handler))
        .route("/capture", post(capture_handler))
        .route("/capture-bulk", post(capture_bulk_handler))
        .with_state(state);

    tokio::spawn(async move {
        let _ = axum::serve(
            listener,
            app.into_make_service_with_connect_info::<SocketAddr>(),
        )
        .await;
    });

    Ok(info)
}

fn is_authorized(headers: &HeaderMap, expected_token: &str) -> bool {
    headers
        .get("authorization")
        .and_then(|v| v.to_str().ok())
        .and_then(|s| s.strip_prefix("Bearer "))
        .map(|t| t == expected_token)
        .unwrap_or(false)
}

async fn health_handler() -> Json<HealthResponse> {
    Json(HealthResponse {
        ok: true,
        app: "Splits",
        version: env!("CARGO_PKG_VERSION"),
        author: "fakhrulhakimy",
    })
}

async fn rules_handler(
    State(state): State<IpcState>,
    headers: HeaderMap,
) -> std::result::Result<Json<RulesResponse>, StatusCode> {
    if !is_authorized(&headers, &state.token) {
        return Err(StatusCode::UNAUTHORIZED);
    }
    let cfg = state.engine.get_config();
    Ok(Json(RulesResponse {
        capture_enabled: cfg.capture_enabled,
        min_capture_size_bytes: cfg.min_capture_size_bytes,
        capture_extensions: cfg.capture_extensions,
        excluded_domains: cfg.excluded_domains,
    }))
}

async fn capture_handler(
    State(state): State<IpcState>,
    headers: HeaderMap,
    Json(req): Json<CaptureRequest>,
) -> std::result::Result<Json<CaptureResponse>, (StatusCode, String)> {
    if !is_authorized(&headers, &state.token) {
        return Err((StatusCode::UNAUTHORIZED, "Unauthorized".to_string()));
    }
    if req.prompt_user == Some(true) {
        let fname = req
            .filename
            .clone()
            .filter(|s| !s.trim().is_empty())
            .or_else(|| crate::probe::filename_from_url(&req.url))
            .unwrap_or_else(|| "download".to_string());
        state.engine.request_capture_prompt(req);
        return Ok(Json(CaptureResponse {
            ok: true,
            task_id: "prompt".to_string(),
            filename: fname,
        }));
    }
    let task = state
        .engine
        .add_download(req)
        .await
        .map_err(|e| (StatusCode::BAD_REQUEST, e.to_string()))?;

    Ok(Json(CaptureResponse {
        ok: true,
        task_id: task.id,
        filename: task.filename,
    }))
}

async fn capture_bulk_handler(
    State(state): State<IpcState>,
    headers: HeaderMap,
    Json(req): Json<BulkCaptureRequest>,
) -> std::result::Result<Json<BulkCaptureResponse>, (StatusCode, String)> {
    if !is_authorized(&headers, &state.token) {
        return Err((StatusCode::UNAUTHORIZED, "Unauthorized".to_string()));
    }
    if req.urls.is_empty() {
        return Err((StatusCode::BAD_REQUEST, "No URLs provided".to_string()));
    }
    if req.prompt_user == Some(true) {
        let count = req.urls.len();
        state.engine.request_bulk_capture_prompt(req);
        return Ok(Json(BulkCaptureResponse {
            ok: true,
            count,
            failed: 0,
            prompt: true,
        }));
    }

    let BulkCaptureRequest {
        urls,
        save_dir,
        referer,
        user_agent,
        cookies,
        headers,
        max_segments,
        start_immediately,
        ..
    } = req;

    let requests: Vec<CaptureRequest> = urls
        .into_iter()
        .map(|url| CaptureRequest {
            url,
            filename: None,
            save_dir: save_dir.clone(),
            referer: referer.clone(),
            user_agent: user_agent.clone(),
            cookies: cookies.clone(),
            headers: headers.clone(),
            max_segments,
            start_immediately,
            video_quality: None,
            prompt_user: Some(false),
        })
        .collect();

    let result = state.engine.add_downloads_bulk(requests).await;
    Ok(Json(BulkCaptureResponse {
        ok: true,
        count: result.added.len(),
        failed: result.failed.len(),
        prompt: false,
    }))
}
