use std::{
    path::PathBuf,
    sync::{
        Mutex,
        atomic::{AtomicBool, Ordering},
        mpsc,
    },
};

use tracing::{info, warn};

use crate::{session, state};

static WANTED: AtomicBool = AtomicBool::new(false);
static HOLDER: Mutex<Option<mpsc::Sender<()>>> = Mutex::new(None);

pub const FILE: &str = "keep-awake";

fn file() -> PathBuf {
    state::data_dir().join(FILE)
}

pub fn wanted() -> bool {
    WANTED.load(Ordering::SeqCst)
}

fn holds(wanted: bool, off: bool) -> bool {
    wanted && !off
}

pub fn restore() {
    WANTED.store(file().exists(), Ordering::SeqCst);
    apply();
}

pub fn on_from_the_start() -> std::io::Result<()> {
    std::fs::write(file(), b"")
}

pub fn set(on: bool) {
    WANTED.store(on, Ordering::SeqCst);
    let kept = if on { std::fs::write(file(), b"") } else { std::fs::remove_file(file()) };
    if let Err(err) = kept
        && err.kind() != std::io::ErrorKind::NotFound
    {
        warn!("keep awake won't hold across a restart: {err}");
    }
    info!(on, "keep this PC awake");
    apply();
    crate::agent::tell_server(&crate::agent::awake_message(on));
}

pub fn apply() {
    let Ok(mut holder) = HOLDER.lock() else { return };
    let hold = holds(wanted(), session::off());
    if hold == holder.is_some() {
        return;
    }
    if !hold {
        *holder = None;
        return;
    }
    let (tx, rx) = mpsc::channel::<()>();
    std::thread::spawn(move || {
        use windows_sys::Win32::System::Power::{ES_CONTINUOUS, ES_SYSTEM_REQUIRED, SetThreadExecutionState};
        // The flag is this thread's and ends with it.
        unsafe { SetThreadExecutionState(ES_CONTINUOUS | ES_SYSTEM_REQUIRED) };
        let _ = rx.recv();
        unsafe { SetThreadExecutionState(ES_CONTINUOUS) };
    });
    *holder = Some(tx);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_new_pc_stays_awake_until_somebody_says_otherwise() {
        let _alone = state::alone();
        std::fs::create_dir_all(state::data_dir()).unwrap();
        let _ = std::fs::remove_file(file());
        restore();
        assert!(!wanted(), "set up before, never asked for");
        on_from_the_start().unwrap();
        restore();
        assert!(wanted());
        set(false);
        restore();
        assert!(!wanted(), "turned off: a restart leaves it so");
    }

    #[test]
    fn awake_only_when_asked_and_gigaplay_is_on() {
        assert!(holds(true, false));
        assert!(!holds(true, true), "turned off: the PC may sleep");
        assert!(!holds(false, false));
    }
}
