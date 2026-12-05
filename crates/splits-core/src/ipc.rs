use crate::config::AppConfig;
use crate::model::{BulkCaptureRequest, CaptureRequest, Result};
use crate::scheduler::DownloadEngine;
use axum::extract::{Query, State};
use axum::http::{HeaderMap, StatusCode};
use axum::response::Html;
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
        .route("/setup", get(extension_setup_handler))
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

#[derive(Deserialize)]
struct SetupQuery {
    browser: Option<String>,
}

fn escape_html(input: &str) -> String {
    input
        .replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
}

async fn extension_setup_handler(Query(q): Query<SetupQuery>) -> Html<String> {
    let browser_id = q.browser.as_deref().unwrap_or("chrome");
    let (browser_name, ext_url) = match browser_id {
        "brave" => ("Brave", "brave://extensions"),
        "edge" => ("Microsoft Edge", "edge://extensions"),
        "opera" => ("Opera", "opera://extensions"),
        "opera_gx" => ("Opera GX", "opera://extensions"),
        _ => ("Google Chrome", "chrome://extensions"),
    };
    let ext_dir = AppConfig::data_dir().join("extension");
    let ext_dir_str = ext_dir.to_string_lossy().to_string();
    let safe_dir = escape_html(&ext_dir_str);
    let safe_url = escape_html(ext_url);
    let safe_name = escape_html(browser_name);
    let js_url = serde_json::to_string(ext_url).unwrap_or_else(|_| "\"chrome://extensions\"".into());
    let js_dir = serde_json::to_string(&ext_dir_str).unwrap_or_else(|_| "\"\"".into());

    let html = format!(
        r#"<!doctype html>
<html lang="en">
<head>
<meta charset="utf-8" />
<title>Install Splits Extension — {safe_name}</title>
<style>
  body {{ margin:0; min-height:100vh; display:flex; align-items:center; justify-content:center;
         background:#0f1117; color:#e6ebf5; font-family:"Segoe UI",system-ui,sans-serif; padding:24px; }}
  .card {{ max-width:580px; width:100%; background:#161923; border:1px solid #262c3d;
           border-radius:14px; padding:26px 28px; box-shadow:0 20px 60px rgba(0,0,0,0.45); }}
  .brand {{ display:flex; align-items:center; gap:10px; margin-bottom:14px; }}
  .badge {{ width:32px; height:32px; border-radius:8px; background:linear-gradient(135deg,#3b82f6,#06b6d4);
            display:inline-flex; align-items:center; justify-content:center; font-weight:800; font-size:16px; color:#fff; }}
  h1 {{ font-size:20px; margin:0; color:#fff; }}
  .sub {{ color:#8b95ad; font-size:13px; line-height:1.5; margin:6px 0 18px; }}
  .step {{ background:#0f1117; border:1px solid #262c3d; border-radius:10px; padding:14px 16px; margin-bottom:12px; }}
  .step-title {{ font-weight:700; font-size:13.5px; color:#fff; margin-bottom:6px; }}
  .step-desc {{ color:#9ca6be; font-size:12.5px; line-height:1.5; margin-bottom:10px; }}
  .row {{ display:flex; gap:8px; align-items:center; }}
  .code {{ flex:1; background:#161923; border:1px solid #2d354a; border-radius:7px; padding:8px 10px;
           font-family:Consolas,monospace; font-size:12.5px; color:#93c5fd; word-break:break-all; }}
  button {{ padding:8px 14px; border-radius:7px; border:1px solid #3b82f6; background:#3b82f6; color:#fff;
            font-weight:600; font-size:12.5px; cursor:pointer; white-space:nowrap; }}
  button:hover {{ background:#2563eb; }}
  .ok {{ color:#4ade80; font-size:12px; margin-top:6px; min-height:16px; }}
  kbd {{ background:#222839; border:1px solid #343d56; border-radius:4px; padding:1px 5px; font-size:11.5px; color:#e6ebf5; }}
</style>
</head>
<body>
  <div class="card">
    <div class="brand">
      <span class="badge">S</span>
      <h1>Install Splits Extension in {safe_name}</h1>
    </div>
    <p class="sub">
      Browsers block desktop apps from opening internal <code>{safe_url}</code> URLs directly for security.
      Follow these 2 quick steps — it takes 10 seconds and updates automatically after!
    </p>

    <div class="step">
      <div class="step-title">Step 1 — Open {safe_name} Extensions</div>
      <div class="step-desc">
        Click <strong>Copy URL</strong> below, then click the address bar (or press <kbd>Ctrl</kbd>+<kbd>L</kbd>),
        press <kbd>Ctrl</kbd>+<kbd>V</kbd>, and hit <kbd>Enter</kbd>.
      </div>
      <div class="row">
        <div class="code">{safe_url}</div>
        <button id="copy-url">Copy URL</button>
      </div>
      <div class="ok" id="msg-url"></div>
    </div>

    <div class="step">
      <div class="step-title">Step 2 — Load the Splits Extension Folder</div>
      <div class="step-desc">
        On the Extensions page, turn on <strong>Developer mode</strong>, click <strong>Load unpacked</strong>,
        paste the folder path below (<kbd>Ctrl</kbd>+<kbd>V</kbd>), and click <strong>Select Folder</strong>.
      </div>
      <div class="row">
        <div class="code">{safe_dir}</div>
        <button id="copy-dir">Copy Folder Path</button>
      </div>
      <div class="ok" id="msg-dir"></div>
    </div>
  </div>
  <script>
    const extUrl = {js_url};
    const extDir = {js_dir};
    async function copyText(text, msgEl, label) {{
      try {{
        await navigator.clipboard.writeText(text);
        msgEl.textContent = "✓ Copied " + label + " to clipboard!";
      }} catch {{
        const ta = document.createElement("textarea");
        ta.value = text;
        document.body.appendChild(ta);
        ta.select();
        document.execCommand("copy");
        ta.remove();
        msgEl.textContent = "✓ Copied " + label + " to clipboard!";
      }}
    }}
    document.getElementById("copy-url").addEventListener("click", () =>
      copyText(extUrl, document.getElementById("msg-url"), extUrl)
    );
    document.getElementById("copy-dir").addEventListener("click", () =>
      copyText(extDir, document.getElementById("msg-dir"), "extension folder path")
    );
  </script>
</body>
</html>"#
    );

    Html(html)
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
