use std::{
    sync::{
        Mutex,
        atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering},
    },
    time::{Duration, Instant},
};

use anyhow::{Context, Result};
use tracing::{info, warn};

use crate::{session, state::State, sunshine, usage, winsvc};

pub const AFTER_PLAY: Duration = Duration::from_secs(30 * 60);
pub const AFTER_LOOK: Duration = Duration::from_secs(5 * 60);
pub const AFTER_ERRAND: Duration = Duration::from_secs(30);
/// Seconds.
const START_WAIT: u64 = 35;
const PUTTING_BACK_EVERY: Duration = Duration::from_secs(60);

static HOLDERS: AtomicUsize = AtomicUsize::new(0);
static RELEASES: AtomicU64 = AtomicU64::new(0);
static UNTIL: Mutex<Option<Instant>> = Mutex::new(None);
static CONTROLLED: AtomicBool = AtomicBool::new(false);
static SETTLED: tokio::sync::OnceCell<()> = tokio::sync::OnceCell::const_new();
/// Windows refuses to start a service that is still stopping.
static SWITCHING: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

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

impl Hold {
    pub fn played(&mut self) {
        self.after = AFTER_PLAY;
    }

    pub fn failed(&mut self) {
        self.after = AFTER_LOOK;
        unready();
    }
}

impl Drop for Hold {
    fn drop(&mut self) {
        HOLDERS.fetch_sub(1, Ordering::SeqCst);
        let release = RELEASES.fetch_add(1, Ordering::SeqCst) + 1;
        let after = if session::off() { self.after.min(AFTER_ERRAND) } else { self.after };
        let wait = UNTIL.lock().map_or(after, |mut until| extend(&mut until, Instant::now(), after));
        if let Ok(runtime) = tokio::runtime::Handle::try_current() {
            runtime.spawn(async move {
                let before = if wait > AFTER_ERRAND && controlled() { usage::sunshine().await } else { None };
                tokio::time::sleep(wait).await;
                stop_if_idle(release, before).await;
            });
        }
    }
}

fn extend(until: &mut Option<Instant>, now: Instant, after: Duration) -> Duration {
    let latest = until.map_or(now + after, |until| until.max(now + after));
    *until = Some(latest);
    latest - now
}

pub fn unready() {
    if let Ok(mut until) = UNTIL.lock() {
        *until = None;
    }
}

pub fn rest() {
    unready();
    drop(keep(AFTER_ERRAND));
}

pub fn keep(after: Duration) -> Hold {
    HOLDERS.fetch_add(1, Ordering::SeqCst);
    Hold { after }
}

pub async fn hold(state: &State, after: Duration) -> Result<Hold> {
    let held = keep(after);
    if controlled() {
        let _switching = SWITCHING.lock().await;
        if !running() {
            info!("starting Sunshine for the car");
            tokio::task::spawn_blocking(sunshine::start_service).await.context("start Sunshine")??;
        }
    }
    if let Err(err) = sunshine::wait_ready(state, START_WAIT).await {
        unready();
        return Err(err);
    }
    SETTLED
        .get_or_init(|| async {
            match sunshine::update_settings(state).await {
                Ok(true) => {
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

#[derive(PartialEq, Debug)]
enum Idle {
    No,
    PuttingBack,
    Yes,
}

fn idle(release: u64, holders: usize, releases: u64, busy: bool, noted: bool) -> Idle {
    if holders > 0 || releases != release || busy {
        Idle::No
    } else if noted {
        Idle::PuttingBack
    } else {
        Idle::Yes
    }
}

async fn stop_if_idle(release: u64, before: Option<usage::Look>) {
    let used = match before {
        Some(before) if RELEASES.load(Ordering::SeqCst) == release => usage::sunshine().await.map(|now| now.since(&before)),
        _ => None,
    };
    let _switching = loop {
        let switching = SWITCHING.lock().await;
        let busy = session::active() || session::lingering() || !matches!(session::phase().0, crate::local::Stream::None);
        match idle(release, HOLDERS.load(Ordering::SeqCst), RELEASES.load(Ordering::SeqCst), busy, sunshine::putting_back()) {
            Idle::No => return,
            Idle::PuttingBack => drop(switching),
            Idle::Yes => break switching,
        }
        tokio::time::sleep(PUTTING_BACK_EVERY).await;
    };
    if controlled() && running() {
        if let Some(used) = used {
            info!("Sunshine while it was kept ready: {used}");
        }
        info!("nothing needs Sunshine: stopping it until the car does");
        match tokio::task::spawn_blocking(sunshine::stop_service).await {
            Ok(Ok(())) => {}
            Ok(Err(err)) => warn!("couldn't stop Sunshine: {err:#}"),
            Err(err) => warn!("couldn't stop Sunshine: {err}"),
        }
    }
    if crate::setup::restart_for_own_sid() {
        info!("restarting with the service's own SID");
        crate::keeper::leave_for(crate::keeper::NEW_SERVICE);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sunshine_stops_only_when_nothing_needs_it() {
        assert_eq!(idle(3, 0, 3, false, false), Idle::Yes);
        assert_eq!(idle(3, 1, 3, false, false), Idle::No, "someone still holds it");
        assert_eq!(idle(3, 0, 4, false, false), Idle::No, "let go again since: that one's wait decides");
        assert_eq!(idle(3, 0, 3, true, false), Idle::No, "a stream, or a game the car left");
        assert_eq!(idle(3, 0, 3, false, true), Idle::PuttingBack, "a screen isn't back at its own size");
        assert_eq!(idle(3, 0, 4, false, true), Idle::No);
    }

    #[test]
    fn a_stream_keeps_sunshine_half_an_hour_whatever_comes_after_it() {
        let (now, mut until) = (Instant::now(), None);
        let minutes = |n: u64| Duration::from_secs(n * 60);
        assert_eq!(extend(&mut until, now, AFTER_LOOK), minutes(5), "a look at the games");
        assert_eq!(extend(&mut until, now + minutes(1), AFTER_PLAY), minutes(30), "the stream after it");
        assert_eq!(extend(&mut until, now + minutes(11), AFTER_ERRAND), minutes(20), "closing the game the car left");
        assert_eq!(extend(&mut until, now + minutes(29), AFTER_LOOK), minutes(5), "a look just before the end");
        assert_eq!(extend(&mut until, now + minutes(90), AFTER_ERRAND), AFTER_ERRAND, "long after");
    }

    #[test]
    fn turned_off_this_pc_keeps_nothing_ready() {
        let _alone = crate::state::alone();
        let left = || UNTIL.lock().unwrap().map(|until| until.saturating_duration_since(Instant::now()));
        drop(keep(AFTER_PLAY));
        assert!(left().is_some_and(|left| left > AFTER_LOOK));
        rest();
        assert!(left().is_some_and(|left| left <= AFTER_ERRAND));
        unready();
    }

    #[test]
    fn a_stream_that_didnt_start_leaves_nothing_to_come_back_to() {
        let _alone = crate::state::alone();
        let left = |held: Hold| {
            drop(held);
            UNTIL.lock().unwrap().unwrap().saturating_duration_since(Instant::now())
        };
        unready();
        let mut well = keep(AFTER_LOOK);
        well.played();
        assert!(left(well) > AFTER_LOOK);
        assert!(left(keep(AFTER_LOOK)) > AFTER_LOOK, "one that never started is a look");
        let mut wrong = keep(AFTER_LOOK);
        wrong.played();
        wrong.failed();
        assert!(left(wrong) <= AFTER_LOOK, "the half hour of the stream before it goes too");
        unready();
    }
}
