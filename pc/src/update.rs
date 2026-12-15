use std::fs;

use anyhow::{Context, Result, ensure};
use serde::Deserialize;
use sha2::{Digest, Sha256};
use tracing::info;

#[derive(Deserialize, Clone, Debug)]
pub struct UpdateInfo {
    pub v: String,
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

/// Where GitHub publishes each release that it built from the public code (`v0.2.N`).
const RELEASES: &str = "https://github.com/IamLation/gigaplay-pc/releases/download";

/// In the data folder while updates wait for the person ("Install updates automatically", off).
pub const MANUAL: &str = "manual-updates";

/// An update offered while updates wait for the person: installed when they turn them back on.
static WAITING: std::sync::Mutex<Option<UpdateInfo>> = std::sync::Mutex::new(None);

pub fn automatic() -> bool {
    !crate::state::data_dir().join(MANUAL).exists()
}

/// "Install updates automatically": on installs an update that was waiting.
pub fn set_automatic(on: bool) {
    let file = crate::state::data_dir().join(MANUAL);
    let kept = if on { fs::remove_file(&file) } else { fs::write(&file, b"") };
    if let Err(err) = kept
        && err.kind() != std::io::ErrorKind::NotFound
    {
        tracing::warn!("the update setting won't hold across a restart: {err}");
    }
    info!(on, "install updates automatically");
    let waiting = if on { WAITING.lock().ok().and_then(|mut w| w.take()) } else { None };
    if let Some(info) = waiting {
        tokio::spawn(async move {
            if let Err(err) = apply(&info).await {
                tracing::warn!("update to {} failed: {err:#}", info.v);
            }
        });
    }
}

/// Keeps an offered update until updates are turned back on.
pub fn wait_for_yes(info: UpdateInfo) {
    info!(version = %info.v, "update available; automatic updates are off");
    if let Ok(mut waiting) = WAITING.lock() {
        *waiting = Some(info);
    }
}

pub fn install_waiting() {
    let Some(info) = WAITING.lock().ok().and_then(|mut w| w.take()) else { return };
    info!(version = %info.v, "installing the waiting update, as asked in the window");
    tokio::spawn(async move {
        if let Err(err) = apply(&info).await {
            tracing::warn!("update to {} failed: {err:#}", info.v);
        }
    });
}

static OFFERED: std::sync::Mutex<Option<String>> = std::sync::Mutex::new(None);

pub fn note_offered(version: &str) {
    if let Ok(mut offered) = OFFERED.lock() {
        *offered = Some(version.to_string());
    }
}

pub fn pending() -> Option<String> {
    OFFERED.lock().ok()?.clone().filter(|offered| newer(offered, crate::VERSION))
}

/// A release version ("0.2.47", nothing after it) newer than this program's.
fn newer(offered: &str, running: &str) -> bool {
    let release = |v: &str| -> Option<Vec<u64>> {
        let parts: Vec<u64> =
            v.split('.').map(|n| if n.is_empty() || !n.bytes().all(|b| b.is_ascii_digit()) { None } else { n.parse().ok() }).collect::<Option<_>>()?;
        (parts.len() == 3).then_some(parts)
    };
    let running: Vec<u64> = running.split(['-', '+']).next().unwrap_or("").split('.').map(|n| n.parse().unwrap_or(0)).collect();
    release(offered).is_some_and(|offered| offered > running)
}

/// The checksum a release's SHA256SUMS gives a file ("<sha256>  <name>", as sha256sum writes it).
fn checksum_of(sums: &str, name: &str) -> Option<String> {
    sums.lines().find_map(|line| {
        let (hash, file) = line.trim().split_once(char::is_whitespace)?;
        (file.trim().trim_start_matches('*') == name && hash.len() == 64 && hash.bytes().all(|b| b.is_ascii_hexdigit())).then(|| hash.to_lowercase())
    })
}

/// Installs a newer release, exactly as GitHub built it: the program and its checksum both come from
/// the release on GitHub, so the media server can say that a version is out but can't change what
/// gets installed, or send an older one.
pub async fn apply(info: &UpdateInfo) -> Result<()> {
    ensure!(newer(&info.v, crate::VERSION), "{} isn't a release newer than {}", info.v, crate::VERSION);
    let release = format!("{RELEASES}/v{}", info.v);
    info!(version = %info.v, "downloading update from GitHub");
    let client = crate::api::client();
    let sums = client.get(format!("{release}/SHA256SUMS")).send().await?.error_for_status()?.text().await?;
    let want = checksum_of(&sums, "gigaplay-pc.exe").context("the release lists no gigaplay-pc.exe")?;
    ensure!(want.eq_ignore_ascii_case(&info.sha256), "the release's checksum isn't the one offered");
    let bytes = client.get(format!("{release}/gigaplay-pc.exe")).send().await?.error_for_status()?.bytes().await?;
    let hash = sha256(&bytes);
    ensure!(hash == want, "the download doesn't match the release ({hash})");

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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_newer_releases() {
        assert!(newer("0.2.47", "0.2.46"));
        assert!(newer("0.3.0", "0.2.99"));
        assert!(newer("0.2.47", "0.0.0-dev"));
        assert!(!newer("0.2.46", "0.2.46"), "the same one");
        assert!(!newer("0.2.45", "0.2.46"), "never back to an older one");
        for not_a_release in ["0.2.48-test.1", "0.2", "0.2.48.1", "v0.2.48", "0.2.x", "", "0.2.48 "] {
            assert!(!newer(not_a_release, "0.2.46"), "{not_a_release:?}");
        }
    }

    #[test]
    fn an_offered_release_is_pending_until_it_runs() {
        note_offered("999.0.0");
        assert_eq!(pending().as_deref(), Some("999.0.0"));
        note_offered("999.0.0-test.1");
        assert_eq!(pending(), None, "not a release");
    }

    #[test]
    fn the_release_checksum() {
        let a = "3e90eaa6d9645f6a02b1599075ba69a798ad6a2b70c391b372f6a5ad2679ade7";
        let b = "1b985e5fc21ada15306016e4ab13ed35930b723e45b4a08a8cedbdb36a403475";
        let sums = format!("{a}  gigaplay-pc.exe\n{b}  GigaplaySetup.exe\n");
        assert_eq!(checksum_of(&sums, "gigaplay-pc.exe").as_deref(), Some(a));
        assert_eq!(checksum_of(&sums, "GigaplaySetup.exe").as_deref(), Some(b));
        assert_eq!(checksum_of(&format!("{}  gigaplay-pc.exe", a.to_uppercase()), "gigaplay-pc.exe").as_deref(), Some(a));
        assert_eq!(checksum_of(&format!("{a} *gigaplay-pc.exe"), "gigaplay-pc.exe").as_deref(), Some(a), "binary mode");
        assert_eq!(checksum_of(&sums, "other.exe"), None);
        assert_eq!(checksum_of("abc  gigaplay-pc.exe", "gigaplay-pc.exe"), None, "not a checksum");
    }

    /// The real thing, by hand: `cargo test ... -- --ignored the_published_release`. Fetches v0.2.46's
    /// SHA256SUMS and program from GitHub, as an update does, and checks one against the other.
    #[tokio::test]
    #[ignore]
    async fn the_published_release() {
        let _ = rustls::crypto::ring::default_provider().install_default();
        let release = format!("{RELEASES}/v0.2.46");
        let client = crate::api::client();
        let sums = client.get(format!("{release}/SHA256SUMS")).send().await.unwrap().error_for_status().unwrap().text().await.unwrap();
        let want = checksum_of(&sums, "gigaplay-pc.exe").expect("listed");
        let bytes = client.get(format!("{release}/gigaplay-pc.exe")).send().await.unwrap().error_for_status().unwrap().bytes().await.unwrap();
        assert_eq!(sha256(&bytes), want);
    }
}
