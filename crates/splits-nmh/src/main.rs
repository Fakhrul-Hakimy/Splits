//! Splits Native Messaging Host (`splits-nmh.exe`)
//! Author: fakhrulhakimy | License: MIT
//!
//! Speaks Chromium's 32-bit little-endian length-prefixed JSON stdio protocol
//! for Brave, Microsoft Edge, Google Chrome, and Opera / Opera GX. Forwards browser download
//! captures to the running Splits instance via localhost IPC, automatically
//! launching Splits if it is not running yet.

use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::io::{self, Read, Write};
use std::path::PathBuf;
use std::process::Command;
use std::time::Duration;

#[derive(Debug, Deserialize)]
struct IpcInfo {
    port: u16,
    token: String,
}

#[derive(Debug, Deserialize)]
struct IncomingMessage {
    action: String,
    #[serde(default)]
    payload: Value,
}

#[derive(Debug, Serialize)]
struct OutgoingResponse {
    ok: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    data: Option<Value>,
    #[serde(skip_serializing_if = "Option::is_none")]
    error: Option<String>,
}

fn ipc_info_path() -> PathBuf {
    dirs::data_local_dir()
        .unwrap_or_else(|| PathBuf::from("."))
        .join("Splits")
        .join("ipc.json")
}

fn read_ipc_info() -> Option<IpcInfo> {
    let raw = std::fs::read_to_string(ipc_info_path()).ok()?;
    serde_json::from_str(&raw).ok()
}

fn check_health(port: u16) -> bool {
    let url = format!("http://127.0.0.1:{port}/health");
    ureq::get(&url)
        .timeout(Duration::from_millis(750))
        .call()
        .map(|r| r.status() == 200)
        .unwrap_or(false)
}

fn find_splits_exe() -> Option<PathBuf> {
    let exe = std::env::current_exe().ok()?;
    let dir = exe.parent()?;
    for candidate in ["Splits.exe", "splits.exe"] {
        let p = dir.join(candidate);
        if p.exists() {
            return Some(p);
        }
    }
    None
}

fn ensure_splits_running() -> Result<IpcInfo, String> {
    if let Some(info) = read_ipc_info() {
        if check_health(info.port) {
            return Ok(info);
        }
    }

    // Attempt to auto-launch Splits in background/minimized mode
    if let Some(exe) = find_splits_exe() {
        let _ = Command::new(exe).arg("--minimized").spawn();
        for _ in 0..30 {
            std::thread::sleep(Duration::from_millis(200));
            if let Some(info) = read_ipc_info() {
                if check_health(info.port) {
                    return Ok(info);
                }
            }
        }
    }

    Err("Splits desktop app is not running and could not be auto-launched".to_string())
}

fn handle_message(msg: IncomingMessage) -> OutgoingResponse {
    match msg.action.as_str() {
        "ping" => match read_ipc_info() {
            Some(info) if check_health(info.port) => OutgoingResponse {
                ok: true,
                data: Some(json!({ "connected": true, "app": "Splits", "author": "fakhrulhakimy" })),
                error: None,
            },
            _ => OutgoingResponse {
                ok: false,
                data: Some(json!({ "connected": false })),
                error: Some("Splits is not running".to_string()),
            },
        },
        "rules" => match read_ipc_info() {
            Some(info) => {
                let url = format!("http://127.0.0.1:{}/rules", info.port);
                match ureq::get(&url)
                    .set("Authorization", &format!("Bearer {}", info.token))
                    .timeout(Duration::from_secs(2))
                    .call()
                {
                    Ok(resp) => match resp.into_json::<Value>() {
                        Ok(val) => OutgoingResponse {
                            ok: true,
                            data: Some(val),
                            error: None,
                        },
                        Err(e) => OutgoingResponse {
                            ok: false,
                            data: None,
                            error: Some(e.to_string()),
                        },
                    },
                    Err(e) => OutgoingResponse {
                        ok: false,
                        data: None,
                        error: Some(e.to_string()),
                    },
                }
            }
            None => OutgoingResponse {
                ok: false,
                data: None,
                error: Some("Splits IPC info not found".to_string()),
            },
        },
        "capture" => {
            let info = match ensure_splits_running() {
                Ok(i) => i,
                Err(e) => {
                    return OutgoingResponse {
                        ok: false,
                        data: None,
                        error: Some(e),
                    };
                }
            };
            let url = format!("http://127.0.0.1:{}/capture", info.port);
            match ureq::post(&url)
                .set("Authorization", &format!("Bearer {}", info.token))
                .timeout(Duration::from_secs(5))
                .send_json(msg.payload)
            {
                Ok(resp) => match resp.into_json::<Value>() {
                    Ok(val) => OutgoingResponse {
                        ok: true,
                        data: Some(val),
                        error: None,
                    },
                    Err(e) => OutgoingResponse {
                        ok: false,
                        data: None,
                        error: Some(e.to_string()),
                    },
                },
                Err(e) => OutgoingResponse {
                    ok: false,
                    data: None,
                    error: Some(e.to_string()),
                },
            }
        }
        "captureBulk" => {
            let info = match ensure_splits_running() {
                Ok(i) => i,
                Err(e) => {
                    return OutgoingResponse {
                        ok: false,
                        data: None,
                        error: Some(e),
                    };
                }
            };
            let url = format!("http://127.0.0.1:{}/capture-bulk", info.port);
            match ureq::post(&url)
                .set("Authorization", &format!("Bearer {}", info.token))
                .timeout(Duration::from_secs(10))
                .send_json(msg.payload)
            {
                Ok(resp) => match resp.into_json::<Value>() {
                    Ok(val) => OutgoingResponse {
                        ok: true,
                        data: Some(val),
                        error: None,
                    },
                    Err(e) => OutgoingResponse {
                        ok: false,
                        data: None,
                        error: Some(e.to_string()),
                    },
                },
                Err(e) => OutgoingResponse {
                    ok: false,
                    data: None,
                    error: Some(e.to_string()),
                },
            }
        }
        other => OutgoingResponse {
            ok: false,
            data: None,
            error: Some(format!("Unknown action: {other}")),
        },
    }
}

pub fn read_native_message<R: Read>(reader: &mut R) -> io::Result<Option<Vec<u8>>> {
    let mut len_buf = [0u8; 4];
    match reader.read_exact(&mut len_buf) {
        Ok(()) => {}
        Err(e) if e.kind() == io::ErrorKind::UnexpectedEof => return Ok(None),
        Err(e) => return Err(e),
    }
    let len = u32::from_le_bytes(len_buf) as usize;
    if len == 0 || len > 10 * 1024 * 1024 {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            format!("Invalid native message length: {len}"),
        ));
    }
    let mut buf = vec![0u8; len];
    reader.read_exact(&mut buf)?;
    Ok(Some(buf))
}

pub fn write_native_message<W: Write>(writer: &mut W, payload: &[u8]) -> io::Result<()> {
    let len = payload.len() as u32;
    writer.write_all(&len.to_le_bytes())?;
    writer.write_all(payload)?;
    writer.flush()
}

fn main() {
    let stdin = io::stdin();
    let stdout = io::stdout();
    let mut reader = stdin.lock();
    let mut writer = stdout.lock();

    while let Ok(Some(raw)) = read_native_message(&mut reader) {
        let response = match serde_json::from_slice::<IncomingMessage>(&raw) {
            Ok(msg) => handle_message(msg),
            Err(e) => OutgoingResponse {
                ok: false,
                data: None,
                error: Some(format!("Malformed JSON: {e}")),
            },
        };
        if let Ok(bytes) = serde_json::to_vec(&response) {
            if write_native_message(&mut writer, &bytes).is_err() {
                break;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Cursor;

    #[test]
    fn native_message_framing_roundtrip() {
        let payload = br#"{"action":"ping"}"#;
        let mut wire = Vec::new();
        write_native_message(&mut wire, payload).unwrap();
        assert_eq!(&wire[..4], &(payload.len() as u32).to_le_bytes());

        let mut cursor = Cursor::new(wire);
        let decoded = read_native_message(&mut cursor).unwrap().unwrap();
        assert_eq!(decoded, payload);
        assert!(read_native_message(&mut cursor).unwrap().is_none());
    }
}
