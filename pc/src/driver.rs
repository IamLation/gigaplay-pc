use std::{
    fs,
    path::{Path, PathBuf},
    process::Command,
    time::{Duration, Instant},
};

use anyhow::{Context, Result, ensure};
use serde_json::{Value, json};
use tracing::{info, warn};

use crate::{
    VERSION, state, sunshine,
    win::{self, now_secs},
};

/// Its name where updates are published; pinned like the one the installer carries.
pub const SETUP: &str = "ViGEmBus_Setup-1.22.0.exe";
const SETUP_SHA256: &str = "89220a7865076b342892f98865f3499fb7c4cfd673159e89d352c360fd014c6a";
const SERVICE: &str = "ViGEmBus";
const MISSING: &str = "ViGEmBus is not installed or running";
const MAX_TRIES: u32 = 3;
const TRY_GAP_SECS: u64 = 3600;

pub fn service() -> String {
    crate::winsvc::state_of(SERVICE)
}

fn file_exists() -> bool {
    win::system_dir().join(r"drivers\ViGEmBus.sys").exists()
}

/// Sunshine's warning within 20 s of its log's newest line: warnings from before a repair
/// end up older than that.
pub fn sunshine_says_missing(log: &str) -> bool {
    let (mut newest, mut warned): (Option<i64>, Option<i64>) = (None, None);
    for line in log.lines() {
        let Some(at) = stamp(line) else { continue };
        newest = Some(newest.map_or(at, |n| n.max(at)));
        if line.contains(MISSING) {
            warned = Some(warned.map_or(at, |w| w.max(at)));
        }
    }
    matches!((newest, warned), (Some(n), Some(w)) if n - w <= 20_000)
}

/// "[2026-11-17 11:41:52.468]: ..." to milliseconds, in the PC's local time.
fn stamp(line: &str) -> Option<i64> {
    let s = line.strip_prefix('[')?.get(..23)?;
    let num = |from: usize, to: usize| s.get(from..to)?.parse::<i64>().ok();
    let (y, mo, d) = (num(0, 4)?, num(5, 7)?, num(8, 10)?);
    let (h, mi, sec, ms) = (num(11, 13)?, num(14, 16)?, num(17, 19)?, num(20, 23)?);
    // Days since 1970-01-01: Howard Hinnant's days_from_civil.
    let y = if mo <= 2 { y - 1 } else { y };
    let era = y.div_euclid(400);
    let yoe = y - era * 400;
    let doy = (153 * (if mo > 2 { mo - 3 } else { mo + 9 }) + 2) / 5 + d - 1;
    let days = era * 146_097 + yoe * 365 + yoe / 4 - yoe / 100 + doy - 719_468;
    Some((((days * 24 + h) * 60 + mi) * 60 + sec) * 1000 + ms)
}

pub fn report() -> Value {
    let sunshine = match sunshine::log_tail(64 * 1024) {
        Ok(log) if sunshine_says_missing(&log) => "can't use it",
        Ok(_) => "ok",
        Err(_) => "unknown",
    };
    json!({
        "service": service(),
        "file": file_exists(),
        "sunshine": sunshine,
        "tries": fs::read_to_string(tries_file()).ok().map(|t| t.trim().to_string()),
    })
}

pub fn check_in_background() {
    // Through the shell, so the check doesn't inherit Sunshine's handles to this step.
    let started = std::env::current_exe()
        .map_err(anyhow::Error::from)
        .and_then(|exe| win::shell_execute("open", exe, "upkeep", windows_sys::Win32::UI::WindowsAndMessaging::SW_HIDE));
    if let Err(err) = started {
        warn!("couldn't start the controller driver check: {err:#}");
    }
}

pub fn check_and_repair() {
    // It runs beside Sunshine's step before an app: it never fails.
    match std::panic::catch_unwind(check) {
        Ok(Ok(())) => {}
        Ok(Err(err)) => warn!("controller driver: {err:#}"),
        Err(_) => warn!("controller driver: the check failed"),
    }
}

fn check() -> Result<()> {
    let log = sunshine::log_tail(64 * 1024)?;
    if !sunshine_says_missing(&log) {
        return Ok(());
    }
    let before = service();
    if !crate::install::elevated() {
        warn!(service = %before, "Sunshine can't use the controller driver, and installing it needs administrator rights");
        return Ok(());
    }
    if !may_try() {
        info!(service = %before, "Sunshine can't use the controller driver; not trying again yet");
        return Ok(());
    }
    warn!(service = %before, file = file_exists(), "Sunshine can't use the controller driver; installing it again");
    let setup = crate::install::setup_dir().join(SETUP);
    if !pinned(&setup) {
        let server = state::State::load()?.server();
        tokio::runtime::Builder::new_current_thread().enable_all().build()?.block_on(download(&server, &setup))?;
    }
    let code = run_quietly(&setup)?;
    let after = service();
    if after == "running" {
        info!(code, "controller driver installed and running; Sunshine picks it up within seconds");
    } else {
        warn!(code, service = %after, "controller driver installed but not running (it may need a restart)");
    }
    Ok(())
}

fn pinned(setup: &Path) -> bool {
    fs::read(setup).is_ok_and(|bytes| crate::update::sha256(&bytes).eq_ignore_ascii_case(SETUP_SHA256))
}

async fn download(server: &str, to: &Path) -> Result<()> {
    let url = format!("{}/pc/files/{SETUP}", server.trim_end_matches('/'));
    let bytes = crate::api::client().get(&url).send().await?.error_for_status()?.bytes().await?;
    let hash = crate::update::sha256(&bytes);
    ensure!(hash.eq_ignore_ascii_case(SETUP_SHA256), "the driver's setup from {url} doesn't match ({hash})");
    fs::create_dir_all(crate::install::setup_dir())?;
    fs::write(to, &bytes).with_context(|| format!("write {}", to.display()))
}

pub fn run_quietly(setup: &Path) -> Result<i32> {
    let mut child = win::hidden(Command::new(setup).args(["/exenoui", "/qn", "/norestart"])).spawn().context("start the driver's setup")?;
    let started = Instant::now();
    loop {
        if let Some(status) = child.try_wait()? {
            return Ok(status.code().unwrap_or(-1));
        }
        ensure!(started.elapsed() < Duration::from_secs(300), "the driver's setup is still running after 5 minutes");
        std::thread::sleep(Duration::from_millis(500));
    }
}

fn tries_file() -> PathBuf {
    state::data_dir().join("controller-driver-tries.txt")
}

fn may_try() -> bool {
    let text = fs::read_to_string(tries_file()).unwrap_or_default();
    let (allowed, count) = allowed(&text, VERSION, now_secs());
    if allowed {
        let _ = fs::write(tries_file(), format!("{VERSION} {count} {}\n", now_secs()));
    }
    allowed
}

/// From the tries file ("<version> <count> <unix secs>"): whether to try now, and the count
/// with this try.
fn allowed(text: &str, version: &str, now: u64) -> (bool, u32) {
    let mut parts = text.split_whitespace();
    let (v, count, at) = (parts.next(), parts.next().and_then(|c| c.parse::<u32>().ok()), parts.next().and_then(|a| a.parse::<u64>().ok()));
    match (v, count, at) {
        (Some(v), Some(count), Some(at)) if v == version => {
            if count >= MAX_TRIES || now.saturating_sub(at) < TRY_GAP_SECS {
                (false, count)
            } else {
                (true, count + 1)
            }
        }
        _ => (true, 1),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const BROKEN: &str =
        "[2026-11-17 11:43:16.159]: Warning: ViGEmBus is not installed or running, so its limited Xbox 360 and DualShock 4 gamepad support is unavailable
[2026-11-17 11:43:17.731]: Info: Executing Do Cmd: [\"C:\\Program Files\\Gigaplay\\gigaplay-pc.exe\" stream-sound]
{
  \"device_id\": \"\"
}
[2026-11-17 11:43:18.003]: Info: New streaming session started [active sessions: 1]";

    #[test]
    fn sunshine_cant_use_the_driver() {
        assert!(sunshine_says_missing(BROKEN));
    }

    #[test]
    fn a_working_driver_is_left_alone() {
        let working = "[2026-11-17 11:43:16.159]: Info: Gamepad 0 will be DualShock 4 controller (auto-selected by client-reported type)
[2026-11-17 11:43:18.003]: Info: New streaming session started [active sessions: 1]";
        assert!(!sunshine_says_missing(working));
        assert!(!sunshine_says_missing(""));
    }

    #[test]
    fn warnings_from_before_a_repair_are_old() {
        let repaired =
            "[2026-11-17 11:43:16.159]: Warning: ViGEmBus is not installed or running, so its limited Xbox 360 and DualShock 4 gamepad support is unavailable
[2026-11-17 11:51:02.500]: Info: Executing Do Cmd: [stream-sound]";
        assert!(!sunshine_says_missing(repaired));
        let late = "[2026-11-30 23:59:55.000]: Warning: ViGEmBus is not installed or running
[2026-12-01 00:00:05.000]: Info: CLIENT CONNECTED";
        assert!(sunshine_says_missing(late));
    }

    #[test]
    fn stamps() {
        assert_eq!(stamp("[1970-01-01 00:00:01.250]: x"), Some(1250));
        assert_eq!(stamp("[2026-11-17 11:43:16.159]: x").unwrap() - stamp("[2026-11-17 11:43:15.159]: y").unwrap(), 1000);
        assert_eq!(stamp("{"), None);
        assert_eq!(stamp("[oops]"), None);
    }

    #[test]
    fn the_setup_is_the_one_the_installer_carries() {
        let payload: Value = serde_json::from_str(include_str!("../../installer/payload.json")).unwrap();
        assert_eq!(payload["vigem"]["sha256"], SETUP_SHA256);
        assert_eq!(SETUP, format!("ViGEmBus_Setup-{}.exe", payload["vigem"]["version"].as_str().unwrap().trim_start_matches('v')));
    }

    #[test]
    fn tries_are_limited() {
        assert_eq!(allowed("", "0.2.39", 10_000), (true, 1));
        assert_eq!(allowed("0.2.39 1 10000\n", "0.2.39", 10_100), (false, 1));
        assert_eq!(allowed("0.2.39 1 10000\n", "0.2.39", 14_000), (true, 2));
        assert_eq!(allowed("0.2.39 3 10000\n", "0.2.39", 99_000), (false, 3));
        assert_eq!(allowed("0.2.38 3 10000\n", "0.2.39", 10_100), (true, 1));
    }
}
