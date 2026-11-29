use crate::model::{DownloadStatus, DownloadTask, FileCategory, Result, SegmentState};
use chrono::{DateTime, Utc};
use rusqlite::{params, Connection};
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::Mutex;

pub struct Database {
    conn: Mutex<Connection>,
}

impl Database {
    pub fn open(path: &Path) -> Result<Self> {
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent)?;
        }
        let conn = Connection::open(path)?;
        conn.execute_batch(
            "PRAGMA journal_mode = WAL;
             PRAGMA synchronous = NORMAL;
             CREATE TABLE IF NOT EXISTS downloads (
                 id TEXT PRIMARY KEY,
                 url TEXT NOT NULL,
                 final_url TEXT,
                 filename TEXT NOT NULL,
                 save_dir TEXT NOT NULL,
                 file_path TEXT NOT NULL,
                 category TEXT NOT NULL,
                 status TEXT NOT NULL,
                 total_bytes INTEGER,
                 downloaded_bytes INTEGER NOT NULL,
                 supports_range INTEGER NOT NULL,
                 max_segments INTEGER NOT NULL,
                 segments_json TEXT NOT NULL,
                 etag TEXT,
                 last_modified TEXT,
                 mime_type TEXT,
                 headers_json TEXT NOT NULL,
                 cookies TEXT,
                 referer TEXT,
                 user_agent TEXT,
                 error_message TEXT,
                 created_at TEXT NOT NULL,
                 completed_at TEXT
             );",
        )?;
        Ok(Self {
            conn: Mutex::new(conn),
        })
    }

    pub fn upsert_task(&self, task: &DownloadTask) -> Result<()> {
        let conn = self.conn.lock().unwrap();
        let segments_json = serde_json::to_string(&task.segments)?;
        let headers_json = serde_json::to_string(&task.headers)?;
        conn.execute(
            "INSERT INTO downloads (
                id, url, final_url, filename, save_dir, file_path, category, status,
                total_bytes, downloaded_bytes, supports_range, max_segments, segments_json,
                etag, last_modified, mime_type, headers_json, cookies, referer, user_agent,
                error_message, created_at, completed_at
            ) VALUES (
                ?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8,
                ?9, ?10, ?11, ?12, ?13,
                ?14, ?15, ?16, ?17, ?18, ?19, ?20,
                ?21, ?22, ?23
            )
            ON CONFLICT(id) DO UPDATE SET
                url = excluded.url,
                final_url = excluded.final_url,
                filename = excluded.filename,
                save_dir = excluded.save_dir,
                file_path = excluded.file_path,
                category = excluded.category,
                status = excluded.status,
                total_bytes = excluded.total_bytes,
                downloaded_bytes = excluded.downloaded_bytes,
                supports_range = excluded.supports_range,
                max_segments = excluded.max_segments,
                segments_json = excluded.segments_json,
                etag = excluded.etag,
                last_modified = excluded.last_modified,
                mime_type = excluded.mime_type,
                headers_json = excluded.headers_json,
                cookies = excluded.cookies,
                referer = excluded.referer,
                user_agent = excluded.user_agent,
                error_message = excluded.error_message,
                completed_at = excluded.completed_at",
            params![
                task.id,
                task.url,
                task.final_url,
                task.filename,
                task.save_dir.to_string_lossy().as_ref(),
                task.file_path.to_string_lossy().as_ref(),
                task.category.as_str(),
                task.status.as_str(),
                task.total_bytes.map(|v| v as i64),
                task.downloaded_bytes as i64,
                if task.supports_range { 1i64 } else { 0i64 },
                task.max_segments as i64,
                segments_json,
                task.etag,
                task.last_modified,
                task.mime_type,
                headers_json,
                task.cookies,
                task.referer,
                task.user_agent,
                task.error_message,
                task.created_at.to_rfc3339(),
                task.completed_at.map(|d| d.to_rfc3339()),
            ],
        )?;
        Ok(())
    }

    pub fn load_all_tasks(&self) -> Result<Vec<DownloadTask>> {
        let conn = self.conn.lock().unwrap();
        let mut stmt = conn.prepare(
            "SELECT id, url, final_url, filename, save_dir, file_path, category, status,
                    total_bytes, downloaded_bytes, supports_range, max_segments, segments_json,
                    etag, last_modified, mime_type, headers_json, cookies, referer, user_agent,
                    error_message, created_at, completed_at
             FROM downloads
             ORDER BY created_at DESC",
        )?;

        let rows = stmt.query_map([], |row| {
            let status_str: String = row.get(7)?;
            let mut status = DownloadStatus::from_str(&status_str);
            // Tasks that were active before an unexpected exit should load as Paused so user/engine can resume cleanly
            if matches!(status, DownloadStatus::Downloading | DownloadStatus::Probing) {
                status = DownloadStatus::Paused;
            }
            let segments_json: String = row.get(12)?;
            let mut segments: Vec<SegmentState> =
                serde_json::from_str(&segments_json).unwrap_or_default();
            for s in &mut segments {
                s.active = false;
            }
            let headers_json: String = row.get(16)?;
            let headers: HashMap<String, String> =
                serde_json::from_str(&headers_json).unwrap_or_default();
            let created_str: String = row.get(21)?;
            let completed_str: Option<String> = row.get(22)?;

            Ok(DownloadTask {
                id: row.get(0)?,
                url: row.get(1)?,
                final_url: row.get(2)?,
                filename: row.get(3)?,
                save_dir: PathBuf::from(row.get::<_, String>(4)?),
                file_path: PathBuf::from(row.get::<_, String>(5)?),
                category: FileCategory::from_str(&row.get::<_, String>(6)?),
                status,
                total_bytes: row.get::<_, Option<i64>>(8)?.map(|v| v as u64),
                downloaded_bytes: row.get::<_, i64>(9)? as u64,
                speed_bps: 0,
                eta_seconds: None,
                supports_range: row.get::<_, i64>(10)? != 0,
                max_segments: row.get::<_, i64>(11)? as u32,
                active_connections: 0,
                segments,
                etag: row.get(13)?,
                last_modified: row.get(14)?,
                mime_type: row.get(15)?,
                headers,
                cookies: row.get(17)?,
                referer: row.get(18)?,
                user_agent: row.get(19)?,
                error_message: row.get(20)?,
                created_at: DateTime::parse_from_rfc3339(&created_str)
                    .map(|d| d.with_timezone(&Utc))
                    .unwrap_or_else(|_| Utc::now()),
                completed_at: completed_str.and_then(|s| {
                    DateTime::parse_from_rfc3339(&s)
                        .ok()
                        .map(|d| d.with_timezone(&Utc))
                }),
            })
        })?;

        let mut tasks = Vec::new();
        for row in rows {
            tasks.push(row?);
        }
        Ok(tasks)
    }

    pub fn delete_task(&self, id: &str) -> Result<()> {
        let conn = self.conn.lock().unwrap();
        conn.execute("DELETE FROM downloads WHERE id = ?1", params![id])?;
        Ok(())
    }
}
