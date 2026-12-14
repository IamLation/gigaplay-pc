use std::{
    sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering},
    time::Duration,
};

use anyhow::{Context, Result};
use tracing::{info, warn};

use crate::{session, state::State, sunshine, winsvc};

pub const AFTER_PLAY: Duration = Duration::from_secs(5 * 60);
pub const AFTER_ERRAND: Duration = Duration::from_secs(30);
/// Seconds Sunshine may take to start: 20-22 s on a gaming PC (14 Dec 2026), after a reboot too.
const START_WAIT: u64 = 35;

static HOLDERS: AtomicUsize = AtomicUsize::new(0);
/// Counts every let-go: a stop waits for the last one, and nothing after it.
static RELEASES: AtomicU64 = AtomicU64::new(0);
/// Only a yes is kept: Repair can grant it while this service runs.
static CONTROLLED: AtomicBool = AtomicBool::new(false);
static SETTLED: tokio::sync::OnceCell<()> = tokio::sync::OnceCell::const_new();

pub fn controlled() -> bool {
    if CONTROLLED.load(Ordering::SeqCst) {
        return true;
    }
    let may = sunshine::may_control();
    CONTROLLED.store(may, Ordering::SeqCst);
    may
}

pub fn running() -> bool {
    winsvc::state_of(sunshine::SERVICE) == "running"
}

pub struct Hold {
    after: Duration,
}

impl Drop for Hold {
    fn drop(&mut self) {
        HOLDERS.fetch_sub(1, Ordering::SeqCst);
        let release = RELEASES.fetch_add(1, Ordering::SeqCst) + 1;
        if let Ok(runtime) = tokio::runtime::Handle::try_current() {
            let after = self.after;
            runtime.spawn(async move {
                tokio::time::sleep(after).await;
                stop_if_idle(release).await;
            });
        }
    }
}

pub fn keep(after: Duration) -> Hold {
    HOLDERS.fetch_add(1, Ordering::SeqCst);
    Hold { after }
}

pub async fn hold(state: &State, after: Duration) -> Result<Hold> {
    let held = keep(after);
    if controlled() && !running() {
        info!("starting Sunshine for the car");
        tokio::task::spawn_blocking(sunshine::start_service).await.context("start Sunshine")??;
    }
    sunshine::wait_ready(state, START_WAIT).await?;
    SETTLED
        .get_or_init(|| async {
            match sunshine::update_settings(state).await {
                Ok(true) => {
                    // Sunshine restarts after a change.
                    tokio::time::sleep(Duration::from_secs(3)).await;
                    if let Err(err) = sunshine::wait_ready(state, START_WAIT).await {
                        warn!("Sunshine after its settings: {err:#}");
                    }
                }
                Ok(false) => {}
                Err(err) => warn!("Sunshine's settings: {err:#}"),
            }
        })
        .await;
    Ok(held)
}

fn idle(release: u64, holders: usize, releases: u64, busy: bool) -> bool {
    holders == 0 && releases == release && !busy
}

async fn stop_if_idle(release: u64) {
    let busy = session::active() || session::lingering() || !matches!(session::phase().0, crate::local::Stream::None);
    if !idle(release, HOLDERS.load(Ordering::SeqCst), RELEASES.load(Ordering::SeqCst), busy) {
        return;
    }
    if controlled() && running() {
        info!("nothing needs Sunshine: stopping it until the car does");
        match tokio::task::spawn_blocking(sunshine::stop_service).await {
            Ok(Ok(())) => {}
            Ok(Err(err)) => warn!("couldn't stop Sunshine: {err:#}"),
            Err(err) => warn!("couldn't stop Sunshine: {err}"),
        }
    }
    if crate::setup::restart_for_own_sid() {
        info!("restarting with the service's own SID");
        std::process::exit(3);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sunshine_stops_only_when_nothing_needs_it() {
        assert!(idle(3, 0, 3, false));
        assert!(!idle(3, 1, 3, false), "someone still holds it");
        assert!(!idle(3, 0, 4, false), "let go again since: that one's wait decides");
        assert!(!idle(3, 0, 3, true), "a stream, or a game the car left");
    }
}
