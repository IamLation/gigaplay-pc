use std::{
    collections::HashMap,
    path::PathBuf,
    sync::{LazyLock, Mutex},
    time::{Duration, Instant},
};

use anyhow::{Result, bail};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use crate::state;

const FILE: &str = "pin.json";
const OPEN_FOR: Duration = Duration::from_secs(12 * 60 * 60);
const TRIES: u32 = 5;
const FIRST_WAIT: Duration = Duration::from_secs(5 * 60);
const LONGEST_WAIT: Duration = Duration::from_secs(60 * 60);

#[derive(Serialize, Deserialize, Clone)]
struct Kept {
    salt: String,
    hash: String,
    len: usize,
}

#[derive(Default)]
struct Locks {
    kept: Option<Kept>,
    open: HashMap<String, Instant>,
    missed: u32,
    waits: u32,
    until: Option<Instant>,
}

#[derive(Debug, PartialEq, Eq)]
pub enum Tried {
    Open,
    Wrong(u32),
    Wait(u64),
}

static LOCKS: LazyLock<Mutex<Locks>> = LazyLock::new(|| Mutex::new(Locks { kept: load(), ..Locks::default() }));

fn path() -> PathBuf {
    state::data_dir().join(FILE)
}

fn load() -> Option<Kept> {
    serde_json::from_slice(&std::fs::read(path()).ok()?).ok()
}

fn hash(salt: &str, pin: &str) -> String {
    Sha256::digest(format!("{salt}:{pin}")).iter().map(|b| format!("{b:02x}")).collect()
}

pub fn valid(pin: &str) -> bool {
    (4..=8).contains(&pin.len()) && pin.bytes().all(|b| b.is_ascii_digit())
}

/// How many digits the PIN has, 0 without one.
pub fn length() -> usize {
    LOCKS.lock().map(|locks| locks.kept.as_ref().map_or(0, |kept| kept.len)).unwrap_or(0)
}

pub fn set(pin: &str) -> Result<()> {
    if !valid(pin) {
        bail!("A PIN is 4 to 8 digits.");
    }
    let salt = state::random_hex(16);
    let kept = Kept { hash: hash(&salt, pin), salt, len: pin.len() };
    state::write_json(FILE, &kept)?;
    if let Ok(mut locks) = LOCKS.lock() {
        *locks = Locks { kept: Some(kept), ..Locks::default() };
    }
    Ok(())
}

pub fn clear() -> Result<()> {
    match std::fs::remove_file(path()) {
        Err(err) if err.kind() != std::io::ErrorKind::NotFound => return Err(err.into()),
        _ => {}
    }
    if let Ok(mut locks) = LOCKS.lock() {
        *locks = Locks::default();
    }
    Ok(())
}

/// Whether this car may start anything here: any car while there's no PIN.
pub fn open(car: Option<&str>) -> bool {
    LOCKS.lock().is_ok_and(|mut locks| is_open(&mut locks, car, Instant::now()))
}

pub fn try_pin(car: &str, pin: &str) -> Tried {
    match LOCKS.lock() {
        Ok(mut locks) => attempt(&mut locks, car, pin, Instant::now()),
        Err(_) => Tried::Wait(FIRST_WAIT.as_secs()),
    }
}

fn is_open(locks: &mut Locks, car: Option<&str>, now: Instant) -> bool {
    if locks.kept.is_none() {
        return true;
    }
    locks.open.retain(|_, until| *until > now);
    car.is_some_and(|car| locks.open.contains_key(car))
}

fn attempt(locks: &mut Locks, car: &str, pin: &str, now: Instant) -> Tried {
    let Some(kept) = locks.kept.clone() else { return Tried::Open };
    if let Some(until) = locks.until.filter(|until| *until > now) {
        return Tried::Wait(until.duration_since(now).as_secs().max(1));
    }
    if !car.is_empty() && hash(&kept.salt, pin) == kept.hash {
        locks.missed = 0;
        locks.waits = 0;
        locks.until = None;
        locks.open.insert(car.to_string(), now + OPEN_FOR);
        return Tried::Open;
    }
    locks.missed += 1;
    if locks.missed < TRIES {
        return Tried::Wrong(TRIES - locks.missed);
    }
    let wait = (FIRST_WAIT * 2u32.pow(locks.waits.min(4))).min(LONGEST_WAIT);
    locks.missed = 0;
    locks.waits += 1;
    locks.until = Some(now + wait);
    Tried::Wait(wait.as_secs())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn locked(pin: &str) -> Locks {
        let salt = "00FF".to_string();
        Locks { kept: Some(Kept { hash: hash(&salt, pin), salt, len: pin.len() }), ..Locks::default() }
    }

    #[test]
    fn a_pin_is_four_to_eight_digits() {
        assert!(valid("1234") && valid("12345678"));
        assert!(!valid("123") && !valid("123456789") && !valid("12a4") && !valid("") && !valid("１２３４"));
    }

    #[test]
    fn without_a_pin_every_car_is_open() {
        let mut locks = Locks::default();
        assert!(is_open(&mut locks, None, Instant::now()));
        assert_eq!(attempt(&mut locks, "car", "0000", Instant::now()), Tried::Open);
    }

    #[test]
    fn the_right_pin_opens_that_car_for_twelve_hours() {
        let mut locks = locked("2468");
        let now = Instant::now();
        assert!(!is_open(&mut locks, Some("a"), now));
        assert_eq!(attempt(&mut locks, "a", "2468", now), Tried::Open);
        assert!(is_open(&mut locks, Some("a"), now));
        assert!(!is_open(&mut locks, Some("b"), now));
        assert!(!is_open(&mut locks, None, now));
        assert!(!is_open(&mut locks, Some("a"), now + OPEN_FOR));
    }

    #[test]
    fn wrong_tries_wait_longer_each_time() {
        let mut locks = locked("2468");
        let now = Instant::now();
        for left in (1..TRIES).rev() {
            assert_eq!(attempt(&mut locks, "a", "1111", now), Tried::Wrong(left));
        }
        assert_eq!(attempt(&mut locks, "a", "1111", now), Tried::Wait(300));
        assert_eq!(attempt(&mut locks, "a", "2468", now + Duration::from_secs(10)), Tried::Wait(290));
        let later = now + FIRST_WAIT;
        for _ in 0..TRIES {
            attempt(&mut locks, "a", "1111", later);
        }
        assert_eq!(locks.until, Some(later + FIRST_WAIT * 2));
        assert_eq!(attempt(&mut locks, "a", "2468", later + FIRST_WAIT * 2), Tried::Open);
        assert_eq!((locks.missed, locks.waits), (0, 0));
    }

    #[test]
    fn a_car_without_a_name_never_opens() {
        let mut locks = locked("2468");
        assert_eq!(attempt(&mut locks, "", "2468", Instant::now()), Tried::Wrong(TRIES - 1));
    }
}
