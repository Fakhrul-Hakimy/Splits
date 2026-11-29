use crate::model::Result;
use md5::{Digest as Md5Digest, Md5};
use serde::{Deserialize, Serialize};
use sha2::Sha256;
use std::fs::File;
use std::io::Read;
use std::path::PathBuf;

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ChecksumResult {
    pub sha256: String,
    pub md5: String,
    pub matches_expected: Option<bool>,
}

pub async fn compute_checksums(
    path: PathBuf,
    expected: Option<String>,
) -> Result<ChecksumResult> {
    tokio::task::spawn_blocking(move || {
        let mut file = File::open(&path)?;
        let mut sha = Sha256::new();
        let mut md5 = Md5::new();
        let mut buf = vec![0u8; 256 * 1024];
        loop {
            let n = file.read(&mut buf)?;
            if n == 0 {
                break;
            }
            sha.update(&buf[..n]);
            md5.update(&buf[..n]);
        }
        let sha256_hex = hex::encode(sha.finalize());
        let md5_hex = hex::encode(md5.finalize());
        let matches_expected = expected.map(|exp| {
            let norm = exp.trim().to_ascii_lowercase();
            norm == sha256_hex || norm == md5_hex
        });
        Ok(ChecksumResult {
            sha256: sha256_hex,
            md5: md5_hex,
            matches_expected,
        })
    })
    .await
    .map_err(|e| crate::model::EngineError::Other(e.to_string()))?
}
