use std::fs;

use anyhow::{Context, Result, ensure};
use serde::Deserialize;
use sha2::{Digest, Sha256};
use tracing::info;

#[derive(Deserialize, Clone, Debug)]
pub struct UpdateInfo {
    pub v: String,
    pub url: String,
    pub sha256: String,
}

fn attempt_file() -> std::path::PathBuf {
    crate::state::data_dir().join("update-attempt.txt")
}

/// Switched to `version` within six hours and still not running it: don't loop.
pub fn recently_tried(version: &str) -> bool {
    fs::read_to_string(attempt_file())
        .ok()
        .and_then(|text| {
            let (tried, at) = text.trim().split_once(' ')?;
            Some(tried == version && crate::win::now_secs().saturating_sub(at.parse().ok()?) < 6 * 3600)
        })
        .unwrap_or(false)
}

pub fn sha256(bytes: &[u8]) -> String {
    Sha256::digest(bytes).iter().map(|b| format!("{b:02x}")).collect()
}

pub fn cleanup() {
    let Ok(exe) = std::env::current_exe() else { return };
    let Some(dir) = exe.parent() else { return };
    for entry in fs::read_dir(dir).into_iter().flatten().flatten() {
        let name = entry.file_name().to_string_lossy().to_lowercase();
        if name == "gigaplay-pc.new.exe" || (name.starts_with("gigaplay-pc.old") && name.ends_with(".exe")) {
            let _ = fs::remove_file(entry.path());
        }
    }
}

pub async fn apply(server: &str, info: &UpdateInfo) -> Result<()> {
    let url = if info.url.starts_with("https://") { info.url.clone() } else { format!("{}{}", server.trim_end_matches('/'), info.url) };
    info!(version = %info.v, %url, "downloading update");
    let bytes = crate::api::client().get(&url).send().await?.error_for_status()?.bytes().await?;
    let hash = sha256(&bytes);
    ensure!(hash.eq_ignore_ascii_case(&info.sha256), "the download doesn't match ({hash})");

    let mut waited = false;
    while crate::session::active() || crate::session::lingering() {
        if !waited {
            info!(version = %info.v, "update downloaded; waiting until the stream ends");
            waited = true;
        }
        tokio::time::sleep(std::time::Duration::from_secs(5)).await;
    }

    let exe = std::env::current_exe()?;
    let new = exe.with_file_name("gigaplay-pc.new.exe");
    let mut old = exe.with_file_name("gigaplay-pc.old.exe");
    fs::write(&new, &bytes).with_context(|| format!("write {}", new.display()))?;
    let _ = fs::remove_file(&old);
    if old.exists() {
        // A window of the version before may still run the last one.
        old = exe.with_file_name(format!("gigaplay-pc.old.{}.exe", crate::win::now_secs()));
    }
    fs::rename(&exe, &old).context("move the running program aside")?;
    if let Err(err) = fs::rename(&new, &exe) {
        let _ = fs::rename(&old, &exe);
        return Err(err).context("put the new program in place");
    }

    let _ = fs::write(attempt_file(), format!("{} {}", info.v, crate::win::now_secs()));
    info!(version = %info.v, "updated; restarting");
    // Windows restarts the service (its recovery actions).
    std::process::exit(3);
}
