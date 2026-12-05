use crate::model::{EngineError, ProbeInfo, Result};
use percent_encoding::percent_decode_str;
use reqwest::header::{
    HeaderMap, HeaderName, HeaderValue, ACCEPT_ENCODING, ACCEPT_RANGES, CONTENT_DISPOSITION,
    CONTENT_LENGTH, CONTENT_RANGE, CONTENT_TYPE, COOKIE, ETAG, LAST_MODIFIED, RANGE, REFERER,
    USER_AGENT,
};
use reqwest::Client;
use std::collections::HashMap;
use url::Url;

pub const DEFAULT_USER_AGENT: &str =
    "Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/131.0.0.0 Safari/537.36 Splits/0.1.0";

pub fn build_request_headers(
    referer: Option<&str>,
    user_agent: Option<&str>,
    cookies: Option<&str>,
    extra: &HashMap<String, String>,
) -> HeaderMap {
    let mut map = HeaderMap::new();
    let ua = user_agent.unwrap_or(DEFAULT_USER_AGENT);
    if let Ok(v) = HeaderValue::from_str(ua) {
        map.insert(USER_AGENT, v);
    }
    if let Some(ref_val) = referer {
        if !ref_val.is_empty() {
            if let Ok(v) = HeaderValue::from_str(ref_val) {
                map.insert(REFERER, v);
            }
        }
    }
    if let Some(cookie_val) = cookies {
        if !cookie_val.is_empty() {
            if let Ok(v) = HeaderValue::from_str(cookie_val) {
                map.insert(COOKIE, v);
            }
        }
    }
    // Ensure raw byte ranges without server-side re-compression (which disables Accept-Ranges on many CDNs)
    map.insert(ACCEPT_ENCODING, HeaderValue::from_static("identity"));
    for (k, v) in extra {
        let lower = k.to_ascii_lowercase();
        // Avoid duplicating or conflicting with Range / Host / Content-Length / Accept-Encoding
        // and strip internal Splits metadata headers before sending to remote CDNs
        if matches!(
            lower.as_str(),
            "host" | "range" | "content-length" | "connection" | "accept-encoding"
        ) || lower.starts_with("x-splits-")
        {
            continue;
        }
        if let (Ok(name), Ok(val)) = (
            HeaderName::from_bytes(k.as_bytes()),
            HeaderValue::from_str(v),
        ) {
            map.insert(name, val);
        }
    }
    map
}

pub async fn probe_url(
    client: &Client,
    url: &str,
    headers: &HeaderMap,
    suggested_filename: Option<&str>,
) -> Result<ProbeInfo> {
    Url::parse(url).map_err(|e| EngineError::InvalidUrl(e.to_string()))?;

    // Fast 1-RTT probe: GET with Range: bytes=0-15 reveals total size, Range support,
    // ETag, Last-Modified, Content-Disposition, final redirect URL, AND lets us sniff
    // the first bytes for `#EXTM3U` HLS playlists even when disguised as `.txt` / `octet-stream`.
    let mut range_headers = headers.clone();
    range_headers.insert(RANGE, HeaderValue::from_static("bytes=0-15"));
    let mut resp = client.get(url).headers(range_headers).send().await?;
    let status = resp.status();

    // Some strict servers return 416 for range probe on 0-byte files or reject Range -> fallback to HEAD
    if status.as_u16() == 416 || (!status.is_success() && status.as_u16() != 206) {
        if let Ok(head_resp) = client.head(url).headers(headers.clone()).send().await {
            if head_resp.status().is_success() {
                let final_url = head_resp.url().to_string();
                let resp_headers = head_resp.headers();
                let total_bytes = resp_headers
                    .get(CONTENT_LENGTH)
                    .and_then(|v| v.to_str().ok())
                    .and_then(|s| s.parse::<u64>().ok());
                let accept_ranges = resp_headers
                    .get(ACCEPT_RANGES)
                    .and_then(|v| v.to_str().ok())
                    .map(|s| s.eq_ignore_ascii_case("bytes"))
                    .unwrap_or(false);
                return Ok(extract_probe_info(
                    final_url,
                    resp_headers,
                    total_bytes,
                    accept_ranges && total_bytes.is_some(),
                    suggested_filename,
                    false,
                ));
            }
        }
        return Err(EngineError::HttpStatus {
            status: status.as_u16(),
            message: status.canonical_reason().unwrap_or("Error").to_string(),
        });
    }

    let final_url = resp.url().to_string();
    let (total_bytes, supports_range) = {
        let resp_headers = resp.headers();
        if status.as_u16() == 206 {
            let total = resp_headers
                .get(CONTENT_RANGE)
                .and_then(|v| v.to_str().ok())
                .and_then(parse_content_range_total);
            (total, total.is_some())
        } else {
            let total = resp_headers
                .get(CONTENT_LENGTH)
                .and_then(|v| v.to_str().ok())
                .and_then(|s| s.parse::<u64>().ok());
            let accept_ranges = resp_headers
                .get(ACCEPT_RANGES)
                .and_then(|v| v.to_str().ok())
                .map(|s| s.eq_ignore_ascii_case("bytes"))
                .unwrap_or(false);
            (total, accept_ranges && total.is_some())
        }
    };

    let mut info = extract_probe_info(
        final_url,
        resp.headers(),
        total_bytes,
        supports_range,
        suggested_filename,
        false,
    );

    // Peek ONLY the first chunk (<= 16 bytes for 206, or first small packet for 200) to detect #EXTM3U
    if total_bytes.map(|n| n <= 512 * 1024).unwrap_or(true) {
        if let Ok(Some(first_chunk)) = resp.chunk().await {
            if looks_like_extm3u(&first_chunk) {
                info.is_hls_manifest = true;
            }
        }
    }

    Ok(info)
}

fn looks_like_extm3u(bytes: &[u8]) -> bool {
    let mut slice = bytes;
    if slice.starts_with(&[0xEF, 0xBB, 0xBF]) {
        slice = &slice[3..];
    }
    while let Some((&first, rest)) = slice.split_first() {
        if first.is_ascii_whitespace() {
            slice = rest;
        } else {
            break;
        }
    }
    slice.starts_with(b"#EXTM3U")
}

fn extract_probe_info(
    final_url: String,
    headers: &HeaderMap,
    total_bytes: Option<u64>,
    supports_range: bool,
    suggested_filename: Option<&str>,
    is_hls_manifest: bool,
) -> ProbeInfo {
    let cd_filename = headers
        .get(CONTENT_DISPOSITION)
        .and_then(|v| v.to_str().ok())
        .and_then(parse_content_disposition_filename);

    let raw_name = cd_filename
        .or_else(|| {
            suggested_filename
                .filter(|s| !s.trim().is_empty())
                .map(String::from)
        })
        .or_else(|| filename_from_url(&final_url))
        .unwrap_or_else(|| "download.bin".to_string());

    let filename = sanitize_filename(&raw_name);

    let etag = headers
        .get(ETAG)
        .and_then(|v| v.to_str().ok())
        .map(String::from);
    let last_modified = headers
        .get(LAST_MODIFIED)
        .and_then(|v| v.to_str().ok())
        .map(String::from);
    let mime_type = headers
        .get(CONTENT_TYPE)
        .and_then(|v| v.to_str().ok())
        .map(|s| s.split(';').next().unwrap_or(s).trim().to_string());

    ProbeInfo {
        final_url,
        filename,
        total_bytes,
        supports_range,
        etag,
        last_modified,
        mime_type,
        is_hls_manifest,
    }
}

fn parse_content_range_total(header: &str) -> Option<u64> {
    let slash = header.rfind('/')?;
    let total_str = header[slash + 1..].trim();
    if total_str == "*" {
        return None;
    }
    total_str.parse::<u64>().ok()
}

pub fn parse_content_disposition_filename(cd: &str) -> Option<String> {
    // Prefer RFC 5987 filename*=UTF-8''...
    for part in cd.split(';') {
        let trimmed = part.trim();
        if let Some(rest) = trimmed
            .strip_prefix("filename*=")
            .or_else(|| trimmed.strip_prefix("FILENAME*="))
        {
            let value = rest.trim().trim_matches('"');
            if let Some(idx) = value.find("''") {
                let encoded = &value[idx + 2..];
                if let Ok(decoded) = percent_decode_str(encoded).decode_utf8() {
                    if !decoded.trim().is_empty() {
                        return Some(decoded.into_owned());
                    }
                }
            }
        }
    }

    // Fallback to filename="..."
    for part in cd.split(';') {
        let trimmed = part.trim();
        if let Some(rest) = trimmed
            .strip_prefix("filename=")
            .or_else(|| trimmed.strip_prefix("FILENAME="))
        {
            let value = rest.trim().trim_matches('"').trim_matches('\'');
            if !value.is_empty() {
                if let Ok(decoded) = percent_decode_str(value).decode_utf8() {
                    return Some(decoded.into_owned());
                }
                return Some(value.to_string());
            }
        }
    }
    None
}

pub fn filename_from_url(url_str: &str) -> Option<String> {
    let parsed = Url::parse(url_str).ok()?;
    let segments = parsed.path_segments()?;
    let last = segments.filter(|s| !s.is_empty()).last()?;
    let decoded = percent_decode_str(last).decode_utf8().ok()?;
    let name = decoded.trim();
    if name.is_empty() {
        None
    } else {
        Some(name.to_string())
    }
}

pub fn sanitize_filename(name: &str) -> String {
    let invalid = ['<', '>', ':', '"', '/', '\\', '|', '?', '*'];
    let cleaned: String = name
        .chars()
        .map(|c| if invalid.contains(&c) || c.is_control() { '_' } else { c })
        .collect();
    let trimmed = cleaned.trim().trim_matches('.');
    if trimmed.is_empty() {
        "download.bin".to_string()
    } else if trimmed.len() > 200 {
        trimmed.chars().take(200).collect()
    } else {
        trimmed.to_string()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_rfc5987_and_basic_content_disposition() {
        assert_eq!(
            parse_content_disposition_filename("attachment; filename=\"hello world.zip\""),
            Some("hello world.zip".to_string())
        );
        assert_eq!(
            parse_content_disposition_filename(
                "attachment; filename=\"fallback.bin\"; filename*=UTF-8''Splits%20Installer.exe"
            ),
            Some("Splits Installer.exe".to_string())
        );
    }

    #[test]
    fn sanitizes_windows_unsafe_characters() {
        assert_eq!(sanitize_filename("my:file*name?.zip"), "my_file_name_.zip");
        assert_eq!(sanitize_filename("..."), "download.bin");
    }
}
