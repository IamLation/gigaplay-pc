use std::{
    fs,
    path::Path,
    sync::atomic::{AtomicBool, Ordering},
    time::{Duration, Instant},
};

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

const RELEASES: &str = "https://github.com/IamLation/gigaplay-pc/releases/download";

pub const MANUAL: &str = "manual-updates";

static OFFERED: std::sync::Mutex<Option<UpdateInfo>> = std::sync::Mutex::new(None);

const AGAIN_AFTER: Duration = Duration::from_secs(3 * 3600);
const STREAM_AT_MOST: Duration = Duration::from_secs(12 * 3600);

pub fn note_offered(info: UpdateInfo) {
    if let Ok(mut offered) = OFFERED.lock() {
        *offered = Some(info);
    }
}

fn waiting() -> Option<UpdateInfo> {
    OFFERED.lock().ok()?.clone().filter(|offered| newer(&offered.v, crate::VERSION))
}

pub fn pending() -> Option<String> {
    waiting().map(|info| info.v)
}

pub fn automatic() -> bool {
    !crate::state::data_dir().join(MANUAL).exists()
}

pub fn set_automatic(on: bool) {
    let file = crate::state::data_dir().join(MANUAL);
    let kept = if on { fs::remove_file(&file) } else { fs::write(&file, b"") };
    if let Err(err) = kept
        && err.kind() != std::io::ErrorKind::NotFound
    {
        tracing::warn!("the update setting won't hold across a restart: {err}");
    }
    info!(on, "install updates automatically");
    if on {
        install();
    }
}

pub fn install() {
    static AGAIN: AtomicBool = AtomicBool::new(false);
    tokio::spawn(async {
        let Err(err) = apply().await else { return };
        tracing::warn!("the update failed: {err:#}");
        if AGAIN.swap(true, Ordering::SeqCst) {
            return;
        }
        tokio::time::sleep(AGAIN_AFTER).await;
        AGAIN.store(false, Ordering::SeqCst);
        if automatic() {
            install();
        }
    });
}

async fn stream_over() {
    let (busy, since) = (|| crate::session::active() || crate::session::lingering(), Instant::now());
    if busy() {
        info!("the update waits until the stream ends, or the game the car left is closed");
    }
    while busy() && since.elapsed() < STREAM_AT_MOST {
        tokio::time::sleep(Duration::from_secs(5)).await;
    }
}

fn newer(offered: &str, running: &str) -> bool {
    let release = |v: &str| -> Option<Vec<u64>> {
        let parts: Vec<u64> =
            v.split('.').map(|n| if n.is_empty() || !n.bytes().all(|b| b.is_ascii_digit()) { None } else { n.parse().ok() }).collect::<Option<_>>()?;
        (parts.len() == 3).then_some(parts)
    };
    let running: Vec<u64> = running.split(['-', '+']).next().unwrap_or("").split('.').map(|n| n.parse().unwrap_or(0)).collect();
    release(offered).is_some_and(|offered| offered > running)
}

fn checksum_of(sums: &str, name: &str) -> Option<String> {
    sums.lines().find_map(|line| {
        let (hash, file) = line.trim().split_once(char::is_whitespace)?;
        (file.trim().trim_start_matches('*') == name && hash.len() == 64 && hash.bytes().all(|b| b.is_ascii_hexdigit())).then(|| hash.to_lowercase())
    })
}

async fn apply() -> Result<()> {
    static ONE: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());
    let Ok(_one) = ONE.try_lock() else { return Ok(()) };
    stream_over().await;
    let Some(info) = waiting() else { return Ok(()) };
    let release = format!("{RELEASES}/v{}", info.v);
    info!(version = %info.v, "downloading update from GitHub");
    let client = crate::api::client();
    let sums = client.get(format!("{release}/SHA256SUMS")).send().await?.error_for_status()?.text().await?;
    let want = checksum_of(&sums, "gigaplay-pc.exe").context("the release lists no gigaplay-pc.exe")?;
    ensure!(want.eq_ignore_ascii_case(&info.sha256), "the release's checksum isn't the one offered");
    let bytes = client.get(format!("{release}/gigaplay-pc.exe")).send().await?.error_for_status()?.bytes().await?;
    let hash = sha256(&bytes);
    ensure!(hash == want, "the download doesn't match the release ({hash})");

    // A stream can have started meanwhile.
    stream_over().await;

    let exe = std::env::current_exe()?;
    let new = exe.with_file_name("gigaplay-pc.new.exe");
    let mut old = exe.with_file_name("gigaplay-pc.old.exe");
    crate::state::write_new(&new, &bytes)?;
    let _ = fs::remove_file(&old);
    if old.exists() {
        old = exe.with_file_name(format!("gigaplay-pc.old.{}.exe", crate::win::now_secs()));
    }
    swap(&new, &exe, &old).context("put the new program in place")?;

    let _ = fs::write(attempt_file(), format!("{} {}", info.v, crate::win::now_secs()));
    info!(version = %info.v, "updated; restarting");
    std::process::exit(3);
}

/// Windows replaces a running program in one move only if it has a second name.
fn swap(new: &Path, exe: &Path, old: &Path) -> std::io::Result<()> {
    if fs::hard_link(exe, old).is_err() {
        fs::rename(exe, old)?;
    }
    crate::win::replace(new, exe).inspect_err(|_| {
        if !exe.exists() {
            let _ = fs::rename(old, exe);
        }
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_running_program_is_replaced_and_goes_on() {
        let dir = std::env::temp_dir().join(format!("gigaplay-swap-{}", std::process::id()));
        fs::create_dir_all(&dir).unwrap();
        let [new, exe, old] = ["new.exe", "program.exe", "old.exe"].map(|name| dir.join(name));
        let ping = std::path::PathBuf::from(std::env::var("SystemRoot").unwrap()).join(r"System32\PING.EXE");
        fs::copy(ping, &exe).unwrap();
        fs::write(&new, "the new one").unwrap();
        let mut running = std::process::Command::new(&exe).args(["-n", "30", "127.0.0.1"]).stdout(std::process::Stdio::null()).spawn().unwrap();
        swap(&new, &exe, &old).unwrap();
        assert_eq!(fs::read(&exe).unwrap(), b"the new one");
        assert!(!new.exists() && fs::metadata(&old).unwrap().len() > 1000);
        assert!(running.try_wait().unwrap().is_none(), "still running");

        assert!(swap(&new, &exe, &dir.join("older.exe")).is_err(), "no new one");
        assert_eq!(fs::read(&exe).unwrap(), b"the new one", "what is there stays");
        running.kill().unwrap();
        running.wait().unwrap();
        fs::remove_dir_all(&dir).unwrap();
    }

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
    fn the_newest_offer_waits_until_it_runs() {
        let offered = |v: &str| {
            note_offered(UpdateInfo { v: v.into(), sha256: String::new() });
            pending()
        };
        assert_eq!(offered("999.0.0").as_deref(), Some("999.0.0"));
        assert_eq!(offered("999.0.1").as_deref(), Some("999.0.1"), "in place of the one that waited, or failed");
        assert_eq!(offered("0.0.0"), None, "not a newer one");
        assert_eq!(offered("999.0.0-test.1"), None, "not a release");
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
