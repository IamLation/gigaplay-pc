use std::{
    collections::HashMap,
    path::PathBuf,
    sync::{LazyLock, Mutex, MutexGuard, PoisonError},
    time::{Duration, Instant, SystemTime},
};

use anyhow::{Context, Result, bail, ensure};
use serde::{Deserialize, Serialize, de::DeserializeOwned};
use sha2::{Digest, Sha256};

use crate::{
    local::{self, Ask, Stream},
    state,
};

const FILE: &str = "pin.json";
const OFFER: &str = "pin-offer.json";
const OPEN_FOR: Duration = Duration::from_secs(12 * 60 * 60);
const TRIES: u32 = 5;
const FIRST_WAIT: Duration = Duration::from_secs(5 * 60);
const LONGEST_WAIT: Duration = Duration::from_secs(60 * 60);

#[derive(Serialize, Deserialize, Clone, PartialEq)]
struct Kept {
    salt: String,
    hash: String,
    len: usize,
    #[serde(default)]
    cars: Tries,
    #[serde(default)]
    here: Tries,
}

impl Kept {
    fn new(salt: String, pin: &str) -> Kept {
        Kept { hash: hash(&salt, pin), salt, len: pin.len(), cars: Tries::default(), here: Tries::default() }
    }

    fn is(&self, pin: &str) -> bool {
        hash(&self.salt, pin) == self.hash
    }
}

#[derive(Serialize, Deserialize, Clone, PartialEq, Default)]
struct Tries {
    missed: u32,
    waits: u32,
    until: Option<SystemTime>,
}

#[derive(Default)]
struct Locks {
    kept: Option<Kept>,
    open: HashMap<String, Instant>,
}

#[derive(Debug, PartialEq, Eq)]
pub enum Tried {
    Open,
    Wrong(u32),
    Wait(u64),
}

static LOCKS: LazyLock<Mutex<Locks>> = LazyLock::new(|| Mutex::new(Locks { kept: load(FILE), ..Locks::default() }));
static OFFERED: LazyLock<Mutex<Option<bool>>> = LazyLock::new(|| Mutex::new(load(OFFER)));

fn locks() -> MutexGuard<'static, Locks> {
    LOCKS.lock().unwrap_or_else(PoisonError::into_inner)
}

fn path() -> PathBuf {
    state::data_dir().join(FILE)
}

fn load<T: DeserializeOwned>(name: &str) -> Option<T> {
    serde_json::from_slice(&std::fs::read(state::data_dir().join(name)).ok()?).ok()
}

fn offered() -> MutexGuard<'static, Option<bool>> {
    OFFERED.lock().unwrap_or_else(PoisonError::into_inner)
}

pub fn may_offer() -> bool {
    offered().is_none() && length() == 0
}

pub fn offering() -> bool {
    *offered() == Some(true) && length() == 0
}

pub fn offer(on: bool) {
    *offered() = Some(on);
    if let Err(err) = state::write_json(OFFER, &on) {
        tracing::warn!("the offer of a PIN may come again: {err:#}");
    }
}

#[cfg(test)]
pub fn never_offered() {
    *offered() = None;
}

#[cfg(test)]
pub fn restarted() {
    *locks() = Locks { kept: load(FILE), ..Locks::default() };
}

fn trying<T>(locks: &mut Locks, attempt: impl FnOnce(&mut Locks) -> T) -> T {
    let before = locks.kept.clone();
    let said = attempt(locks);
    // A PIN that `forget` just took off isn't written back.
    if let Some(kept) = &locks.kept
        && locks.kept != before
        && path().exists()
        && let Err(err) = state::write_json(FILE, kept)
    {
        tracing::warn!("a restart will give new tries at the PIN: {err:#}");
    }
    said
}

fn hash(salt: &str, pin: &str) -> String {
    Sha256::digest(format!("{salt}:{pin}")).iter().map(|b| format!("{b:02x}")).collect()
}

pub fn valid(pin: &str) -> bool {
    (4..=8).contains(&pin.len()) && pin.bytes().all(|b| b.is_ascii_digit())
}

pub fn length() -> usize {
    locks().kept.as_ref().map_or(0, |kept| kept.len)
}

pub fn set(pin: &str, old: Option<&str>) -> Result<()> {
    ensure!(valid(pin), "A PIN is 4 to 8 digits.");
    let mut locks = locks();
    trying(&mut locks, |locks| may_change(locks, old, SystemTime::now()))?;
    let kept = Kept::new(state::random_hex(16), pin);
    state::write_json(FILE, &kept)?;
    *locks = Locks { kept: Some(kept), ..Locks::default() };
    drop(locks);
    offer(false);
    Ok(())
}

pub fn clear(old: Option<&str>) -> Result<()> {
    let mut locks = locks();
    trying(&mut locks, |locks| may_change(locks, old, SystemTime::now()))?;
    remove()?;
    *locks = Locks::default();
    drop(locks);
    offer(false);
    Ok(())
}

fn remove() -> Result<()> {
    match std::fs::remove_file(path()) {
        Err(err) if err.kind() != std::io::ErrorKind::NotFound => Err(err).context("couldn't take the PIN off"),
        _ => Ok(()),
    }
}

pub fn forget() -> Result<()> {
    ensure!(crate::install::elevated(), "Taking off a forgotten PIN needs an administrator.");
    let playing = local::ask(Ask::Status).is_ok_and(|status| status.stream == Stream::Playing);
    ensure!(!playing, "Stop what’s playing first.");
    remove()?;
    let _ = local::ask(Ask::PinForgotten);
    Ok(())
}

/// Only administrators and the service can delete the file, so its absence is trusted.
pub fn forgotten() -> bool {
    let mut locks = locks();
    let gone = locks.kept.is_some() && path().try_exists().is_ok_and(|there| !there);
    if gone {
        *locks = Locks::default();
        drop(locks);
        offer(false);
    }
    gone
}

pub fn open(car: Option<&str>) -> bool {
    is_open(&mut locks(), car, Instant::now())
}

pub fn try_pin(car: &str, pin: &str) -> Tried {
    trying(&mut locks(), |locks| attempt(locks, car, pin, SystemTime::now()))
}

fn is_open(locks: &mut Locks, car: Option<&str>, now: Instant) -> bool {
    if locks.kept.is_none() {
        return true;
    }
    locks.open.retain(|_, until| *until > now);
    car.is_some_and(|car| locks.open.contains_key(car))
}

fn attempt(locks: &mut Locks, car: &str, pin: &str, now: SystemTime) -> Tried {
    let Some(kept) = &mut locks.kept else { return Tried::Open };
    let right = !car.is_empty() && kept.is(pin);
    let tried = kept.cars.one(right, now);
    if tried == Tried::Open {
        locks.open.insert(car.to_string(), Instant::now() + OPEN_FOR);
    }
    tried
}

fn may_change(locks: &mut Locks, old: Option<&str>, now: SystemTime) -> Result<()> {
    let Some(kept) = &mut locks.kept else { return Ok(()) };
    let Some(old) = old else { bail!("Close Gigaplay and open it again, then try once more.") };
    let right = kept.is(old);
    match kept.here.one(right, now) {
        Tried::Open => Ok(()),
        Tried::Wrong(1) => bail!("That PIN isn’t right. 1 try left."),
        Tried::Wrong(left) => bail!("That PIN isn’t right. {left} tries left."),
        Tried::Wait(secs) => bail!("Too many tries. Try again in {} min.", secs.div_ceil(60)),
    }
}

impl Tries {
    fn one(&mut self, right: bool, now: SystemTime) -> Tried {
        // More than the longest wait left: the clock was set back.
        let left = self.until.and_then(|until| until.duration_since(now).ok()).filter(|left| !left.is_zero() && *left <= LONGEST_WAIT);
        if let Some(left) = left {
            return Tried::Wait(left.as_secs().max(1));
        }
        if right {
            *self = Tries::default();
            return Tried::Open;
        }
        self.missed += 1;
        if self.missed < TRIES {
            return Tried::Wrong(TRIES - self.missed);
        }
        let wait = (FIRST_WAIT * 2u32.pow(self.waits.min(4))).min(LONGEST_WAIT);
        *self = Tries { missed: 0, waits: self.waits + 1, until: Some(now + wait) };
        Tried::Wait(wait.as_secs())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn locked(pin: &str) -> Locks {
        Locks { kept: Some(Kept::new("00FF".to_string(), pin)), ..Locks::default() }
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
        assert_eq!(attempt(&mut locks, "car", "0000", SystemTime::now()), Tried::Open);
    }

    #[test]
    fn the_right_pin_opens_that_car_for_twelve_hours() {
        let mut locks = locked("2468");
        let now = Instant::now();
        assert!(!is_open(&mut locks, Some("a"), now));
        assert_eq!(attempt(&mut locks, "a", "2468", SystemTime::now()), Tried::Open);
        assert!(is_open(&mut locks, Some("a"), now));
        assert!(!is_open(&mut locks, Some("b"), now));
        assert!(!is_open(&mut locks, None, now));
        assert!(is_open(&mut locks, Some("a"), now + OPEN_FOR - FIRST_WAIT));
        assert!(!is_open(&mut locks, Some("a"), Instant::now() + OPEN_FOR));
    }

    #[test]
    fn wrong_tries_wait_longer_each_time() {
        let mut locks = locked("2468");
        let now = SystemTime::now();
        for left in (1..TRIES).rev() {
            assert_eq!(attempt(&mut locks, "a", "1111", now), Tried::Wrong(left));
        }
        assert_eq!(attempt(&mut locks, "a", "1111", now), Tried::Wait(300));
        assert_eq!(attempt(&mut locks, "a", "2468", now + Duration::from_secs(10)), Tried::Wait(290));
        let later = now + FIRST_WAIT;
        for _ in 0..TRIES {
            attempt(&mut locks, "a", "1111", later);
        }
        let tries = |locks: &Locks| locks.kept.clone().unwrap().cars;
        assert_eq!(tries(&locks).until, Some(later + FIRST_WAIT * 2));
        assert_eq!(attempt(&mut locks, "a", "2468", later + FIRST_WAIT * 2), Tried::Open);
        assert!(tries(&locks) == Tries::default());

        let mut back = Tries { until: Some(now + LONGEST_WAIT * 24), ..Tries::default() };
        assert_eq!(back.one(true, now), Tried::Open, "a clock set back a day makes no day's wait");
    }

    #[test]
    fn a_car_without_a_name_never_opens() {
        let mut locks = locked("2468");
        assert_eq!(attempt(&mut locks, "", "2468", SystemTime::now()), Tried::Wrong(TRIES - 1));
    }

    #[test]
    fn only_who_knows_the_pin_changes_it() {
        let now = SystemTime::now();
        let said = |locks: &mut Locks, old, now| may_change(locks, old, now).err().map(|err| err.to_string());
        assert_eq!(said(&mut Locks::default(), None, now), None, "none yet: anyone here may set one");

        let mut locks = locked("2468");
        assert!(said(&mut locks, None, now).is_some(), "an earlier version's window doesn't ask for it");
        assert_eq!(said(&mut locks, Some("1111"), now).as_deref(), Some("That PIN isn’t right. 4 tries left."));
        assert_eq!(said(&mut locks, Some("2468"), now), None);
        for left in ["4 tries", "3 tries", "2 tries", "1 try"] {
            assert_eq!(said(&mut locks, Some(""), now), Some(format!("That PIN isn’t right. {left} left.")));
        }
        assert_eq!(said(&mut locks, Some("1111"), now).as_deref(), Some("Too many tries. Try again in 5 min."));
        let minute = now + Duration::from_secs(61);
        assert_eq!(said(&mut locks, Some("2468"), minute).as_deref(), Some("Too many tries. Try again in 4 min."), "nor the right one");
        assert_eq!(attempt(&mut locks, "a", "2468", minute), Tried::Open, "a car's tries are its own");
        assert_eq!(said(&mut locks, Some("2468"), now + FIRST_WAIT), None);
    }
}
