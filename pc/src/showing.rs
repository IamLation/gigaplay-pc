use std::time::Duration;

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use tokio::time::Instant;
use tracing::{info, warn};

use crate::sunshine::{Area, Shown};

const SIZED_WITHIN: Duration = Duration::from_secs(2);
const PRESS_AGAIN: Duration = Duration::from_secs(2);
const SHOWN_WITHIN: Duration = Duration::from_secs(5);
const BACK_WITHIN: Duration = Duration::from_secs(3);
const DRAWN_WITHIN: Duration = Duration::from_secs(3);
const EMPTY_WITHIN: Duration = Duration::from_secs(1);
const LISTED_WITHIN: Duration = Duration::from_millis(500);
const KEYFRAME_AGAIN: Duration = Duration::from_millis(100);
const NONE_FOR: Duration = Duration::from_secs(6);
const GAME_AGAIN: Duration = Duration::from_secs(5);
/// The car gives a tap up after 10 s.
const TAP_WITHIN: Duration = Duration::from_secs(9);
/// After a controller's arrival (LizardByte/Sunshine#5759).
const DARK_FOR: Duration = Duration::from_secs(20);
const RESTS_FOR: Duration = Duration::from_secs(5 * 60);
const MOVES_FOR: Duration = Duration::from_secs(1);
const DEAF_FOR: Duration = Duration::from_millis(5500);

#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug, Serialize, Deserialize)]
#[serde(try_from = "String", into = "String")]
pub struct Id(pub u32);

impl Id {
    pub fn of(device_path: &str) -> Self {
        Self(Sha256::digest(device_path).iter().take(4).fold(0, |id, &byte| id << 8 | u32::from(byte)))
    }
}

impl From<Id> for String {
    fn from(id: Id) -> Self {
        format!("{:08x}", id.0)
    }
}

impl TryFrom<String> for Id {
    type Error = &'static str;

    fn try_from(text: String) -> Result<Self, Self::Error> {
        let plain = text.len() == 8 && text.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'));
        u32::from_str_radix(&text, 16).ok().filter(|_| plain).map(Self).ok_or("not a screen's id")
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug, Serialize, Deserialize)]
pub struct Screen {
    pub id: Id,
    pub x: i32,
    pub y: i32,
    pub w: u32,
    pub h: u32,
    /// On the main screen's graphics chip, the only one the stream can switch on.
    pub card: bool,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub enum Pick {
    #[default]
    None,
    Tapped(Id),
    Game(Id),
    Stay,
}

#[derive(Debug, PartialEq)]
pub enum Do {
    Lift,
    Show(Id),
    Look,
    Press(u16),
    Keyframe,
    Tell(Value),
    Pick(Pick),
    Remember(Id),
    NewStream,
    NoScreen,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Why {
    Tap,
    Wish,
    Game,
    Gone,
    Size,
}

impl Why {
    fn by_itself(self) -> bool {
        matches!(self, Why::Gone | Why::Size)
    }
}

#[derive(Clone, Copy, PartialEq, Debug)]
enum Step {
    Sizing,
    Landing { press: Option<Instant> },
    Drawing { since: Instant, asked: Instant },
}

#[derive(Clone, Copy)]
struct Move {
    to: Id,
    from: Id,
    why: Why,
    was: Pick,
    back: bool,
    since: Instant,
    began: Instant,
    seen: Option<Shown>,
    step: Step,
}

#[derive(Default)]
pub struct Showing {
    desktop: bool,
    pick: Pick,
    remembered: Option<Id>,
    pub quality: bool,
    pub still: bool,
    pictured: bool,
    follows: bool,
    screens: Option<Vec<Screen>>,
    order: Vec<Id>,
    before: Option<Shown>,
    shown: Option<Shown>,
    looked: Option<Shown>,
    now: Option<Id>,
    told: Option<Value>,
    waiting: Option<(Id, Why, Instant)>,
    dark: Option<(Instant, Instant)>,
    black: Option<bool>,
    moving: Option<Move>,
    moved: Option<Instant>,
    unsettled: bool,
    none_since: Option<Instant>,
    confirming: bool,
    arrival_due: Option<Instant>,
    hears_from: Option<Instant>,
}

impl Showing {
    /// `before`: what the log said before this stream was asked for.
    pub fn new(desktop: bool, pick: Pick, remembered: Option<Id>, before: Option<Shown>) -> Self {
        Self { desktop, pick, remembered: remembered.filter(|_| desktop), before, ..Self::default() }
    }

    pub fn pictured(&self) -> bool {
        self.pictured
    }

    pub fn moving(&self) -> bool {
        self.moving.is_some()
    }

    pub fn black(&self) -> bool {
        self.black == Some(true)
    }

    pub fn doubt(&mut self) -> Vec<Do> {
        self.black = Some(false);
        vec![Do::Keyframe]
    }

    pub fn unsure(&self) -> bool {
        self.pictured && self.now.is_none() && self.screens().len() > 1
    }

    pub fn screens(&self) -> &[Screen] {
        self.screens.as_deref().unwrap_or_default()
    }

    pub fn others(&self) -> Vec<Id> {
        self.screens().iter().filter(|screen| screen.card && self.now != Some(screen.id)).map(|screen| screen.id).collect()
    }

    fn wishes(&self) -> bool {
        matches!(self.pick, Pick::Tapped(_) | Pick::Game(_)) || (self.pick == Pick::None && self.remembered.is_some())
    }

    pub fn controller_may_arrive(&mut self, now: Instant) -> bool {
        let due = *self.arrival_due.get_or_insert(now);
        let unread = !self.pictured || self.screens.is_none();
        let ahead = self.wishes() && unread && now.duration_since(due) < SHOWN_WITHIN;
        let pressing = self.waiting.is_some() || self.moving.is_some_and(|moving| !moving.why.by_itself());
        let may = !ahead && !pressing;
        if may {
            self.hears_from = Some(now + DEAF_FOR);
        }
        may
    }

    fn held(&self, why: Why, now: Instant) -> bool {
        self.quality || (!why.by_itself() && self.hears_from.is_some_and(|at| now < at))
    }

    fn late(&self, why: Why, since: Instant, now: Instant) -> bool {
        let heard = self.hears_from.filter(|_| !why.by_itself()).map_or(since, |at| at.max(since));
        now.duration_since(heard) >= SHOWN_WITHIN || given_up(why, since, now)
    }

    pub fn follow(&mut self) -> bool {
        self.follows = !self.desktop;
        self.follows
    }

    fn main(&self) -> Option<Id> {
        self.screens().first().map(|screen| screen.id)
    }

    fn has(&self, id: Id) -> bool {
        self.screens().iter().any(|screen| screen.id == id && screen.card)
    }

    fn wish(&self) -> Option<Id> {
        let wish = match self.pick {
            Pick::None => self.remembered,
            Pick::Tapped(id) | Pick::Game(id) => Some(id),
            Pick::Stay => None,
        };
        wish.filter(|&id| self.has(id))
    }

    fn at(&self) -> Option<Id> {
        let (shown, screens) = (self.shown?.area, self.screens());
        let (left, top) = (screens.iter().map(|s| s.x).min()?, screens.iter().map(|s| s.y).min()?);
        screens.iter().find(|s| Area { x: s.x - left, y: s.y - top, w: s.w, h: s.h } == shown).map(|s| s.id)
    }

    fn number(&self, id: Id) -> u16 {
        self.order.iter().position(|&each| each == id).unwrap_or(0) as u16
    }

    fn message(&self) -> Option<Value> {
        let screens = self.screens.as_ref()?;
        let now = self.now.or(self.main())?;
        let list: Vec<Value> = screens.iter().filter(|s| s.card).map(|s| json!({ "id": s.id, "x": s.x, "y": s.y, "w": s.w, "h": s.h })).collect();
        let other = screens.len() - list.len();
        (list.is_empty() || self.has(now)).then(|| json!({ "t": "screens", "now": now, "list": list, "other": other }))
    }

    fn tell(&mut self, more: Option<(&str, Value)>) -> Vec<Do> {
        let Some(mut message) = self.message() else { return Vec::new() };
        self.told = Some(message.clone());
        if let Some((key, value)) = more {
            message[key] = value;
        }
        vec![Do::Tell(message)]
    }

    fn tell_news(&mut self) -> Vec<Do> {
        let known = self.told.is_some() && self.told == self.message();
        if known || (self.told.is_none() && self.screens().len() < 2) { Vec::new() } else { self.tell(None) }
    }

    fn answer(&mut self, failed: Option<Id>) -> Vec<Do> {
        self.tell(failed.map(|id| ("failed", json!(id))))
    }

    pub fn heard_screens(&mut self, screens: Vec<Screen>, now: Instant) -> Vec<Do> {
        let order: Vec<Id> = screens.iter().filter(|s| s.card).map(|s| s.id).collect();
        let same = order.len() == self.order.len() && order.first() == self.order.first() && order.iter().all(|id| self.order.contains(id));
        if !same {
            self.order = order;
        }
        self.none_since = if screens.is_empty() { self.none_since.or(Some(now)) } else { None };
        self.screens = Some(screens);
        if std::mem::take(&mut self.confirming) && self.still && self.none_since.is_some() {
            return vec![Do::NoScreen];
        }
        self.settle(now)
    }

    pub fn captured(&mut self, shown: Shown, now: Instant) -> Vec<Do> {
        self.shown = Some(shown);
        self.settle(now)
    }

    /// `missing`: Sunshine's note names a screen that isn't there, so Sunshine sized nothing.
    pub fn begin(&mut self, shown: Option<Shown>, missing: bool, now: Instant) -> Vec<Do> {
        self.pictured = true;
        self.shown = shown;
        let mut todo = self.settle(now);
        if let Some(main) = self.main().filter(|_| missing && shown.is_some() && !self.moving()) {
            todo.extend(self.go(main, Why::Size, now, now));
        }
        todo
    }

    fn settle(&mut self, now: Instant) -> Vec<Do> {
        self.unsettled = self.moving() || self.waiting.is_some();
        if let Some(moving) = self.moving {
            return if moving.back || self.has(moving.to) || self.main().is_none() { self.landing(now) } else { self.missed(now) };
        }
        if !self.pictured || self.waiting.is_some() {
            return Vec::new();
        }
        if self.now.is_none() && self.shown != self.before {
            self.now = self.at();
        }
        if let Some(main) = self.main().filter(|_| self.now.is_some_and(|id| !self.screens().iter().any(|screen| screen.id == id))) {
            return self.go(main, Why::Gone, now, now);
        }
        // The log is late; a stream starts on Sunshine's first screen.
        if let Some(id) = self.wish().filter(|&id| self.now.or(self.main()) != Some(id)) {
            return self.go(id, Why::Wish, now, now);
        }
        if self.now.is_some() { self.tell_news() } else { self.look() }
    }

    fn look(&mut self) -> Vec<Do> {
        if self.screens().len() < 2 || self.shown == self.looked || self.shown == self.before {
            return Vec::new();
        }
        self.looked = self.shown;
        vec![Do::Look]
    }

    pub fn tap(&mut self, id: Id, now: Instant) -> Vec<Do> {
        if !self.pictured || self.moving() || self.waiting.is_some() || !self.has(id) {
            return self.answer(Some(id));
        }
        if self.now != Some(id) {
            return self.go(id, Why::Tap, now, now);
        }
        self.pick = Pick::Tapped(id);
        let mut todo = vec![Do::Pick(self.pick)];
        todo.extend(self.answer(None));
        todo
    }

    pub fn game_on(&mut self, id: Id, now: Instant) -> Vec<Do> {
        let may = self.follows && matches!(self.pick, Pick::None | Pick::Game(_));
        let idle = !self.moving() && self.waiting.is_none() && self.moved.is_none_or(|at| now.duration_since(at) >= GAME_AGAIN);
        if may && idle && self.has(id) && self.now.is_some_and(|shown| shown != id) { self.go(id, Why::Game, now, now) } else { Vec::new() }
    }

    fn go(&mut self, to: Id, why: Why, since: Instant, now: Instant) -> Vec<Do> {
        if self.held(why, now) {
            self.waiting = Some((to, why, now));
            return Vec::new();
        }
        if let Some(screen) = self.screens().iter().find(|screen| screen.id == to) {
            info!(?why, w = screen.w, h = screen.h, x = screen.x, y = screen.y, "showing another screen");
        }
        let (from, was) = (self.now.or(self.main()).unwrap_or(to), self.pick);
        self.dark = None;
        self.moving = Some(Move { to, from, why, was, back: false, since, began: now, seen: self.shown.or(self.before), step: Step::Sizing });
        // A stream that ends in the middle must not come back to the same screen.
        self.pick = if why == Why::Gone { Pick::None } else { Pick::Stay };
        let mut todo = vec![Do::Lift, Do::Pick(self.pick)];
        if why == Why::Game {
            todo.extend(self.sized(now));
        } else {
            todo.push(Do::Show(to));
        }
        todo
    }

    pub fn sized(&mut self, now: Instant) -> Vec<Do> {
        let Some(moving) = self.moving.as_mut().filter(|moving| moving.step == Step::Sizing) else { return Vec::new() };
        moving.step = Step::Landing { press: Some(now + PRESS_AGAIN) };
        let moving = *moving;
        let mut todo = Vec::new();
        if moving.back || !moving.why.by_itself() {
            todo.push(Do::Press(self.number(moving.to)));
        }
        todo.extend(self.landing(now));
        todo
    }

    fn landing(&mut self, now: Instant) -> Vec<Do> {
        let Some(moving) = self.moving.filter(|moving| matches!(moving.step, Step::Landing { .. })) else { return Vec::new() };
        let new = self.shown != moving.seen;
        let (step, todo) = match self.at() {
            None => return if new { self.look() } else { Vec::new() },
            Some(at) if at == moving.to && (new || moving.back || moving.why.by_itself()) => (Step::Drawing { since: now, asked: now }, vec![Do::Keyframe]),
            Some(at) if at != moving.from && new && self.has(at) => {
                let [pressed, wanted] = [moving.to, at].map(|id| usize::from(self.number(id)));
                self.order.swap(pressed, wanted);
                (Step::Landing { press: Some(now + PRESS_AGAIN) }, vec![Do::Press(self.number(moving.to))])
            }
            Some(_) => return Vec::new(),
        };
        self.moving = Some(Move { step, seen: self.shown, ..moving });
        todo
    }

    pub fn tick(&mut self, now: Instant) -> Vec<Do> {
        let mut todo = self.step(now);
        if let Some((_, asked)) = self.dark.as_mut().filter(|(_, asked)| now.duration_since(*asked) >= KEYFRAME_AGAIN) {
            *asked = now;
            todo.push(Do::Keyframe);
        }
        todo
    }

    fn step(&mut self, now: Instant) -> Vec<Do> {
        if self.still && !self.confirming && self.none_since.is_some_and(|since| now.duration_since(since) >= NONE_FOR) {
            self.confirming = true;
            return vec![Do::Look];
        }
        let Some(moving) = self.moving else {
            let waiting = self.waiting;
            if let Some((to, Why::Tap, _)) = waiting.filter(|&(_, why, since)| self.late(why, since, now)) {
                self.waiting = None;
                return self.answer(Some(to));
            }
            if waiting.map_or(self.quality, |(_, why, _)| self.held(why, now)) {
                return Vec::new();
            }
            return match self.waiting.take() {
                Some((to, why, since)) if self.has(to) => self.go(to, why, if why == Why::Tap { since } else { now }, now),
                Some((to, Why::Tap, _)) => self.answer(Some(to)),
                _ if self.unsettled => self.settle(now),
                _ => Vec::new(),
            };
        };
        let late = match moving.step {
            Step::Drawing { .. } if moving.why.by_itself() => false,
            _ if moving.back => now.duration_since(moving.since) >= BACK_WITHIN,
            Step::Drawing { since, .. } => now.duration_since(since) >= DRAWN_WITHIN || given_up(moving.why, moving.since, now),
            _ => self.late(moving.why, moving.since, now),
        };
        if late {
            return self.missed(now);
        }
        let (step, todo) = match moving.step {
            Step::Sizing if now.duration_since(moving.began) >= SIZED_WITHIN => return self.sized(now),
            Step::Landing { press: Some(at) } if now >= at => (Step::Landing { press: None }, vec![Do::Press(self.number(moving.to))]),
            Step::Drawing { since, asked } if now.duration_since(asked) >= KEYFRAME_AGAIN => (Step::Drawing { since, asked: now }, vec![Do::Keyframe]),
            _ => return Vec::new(),
        };
        self.moving = Some(Move { step, ..moving });
        todo
    }

    fn lit(&mut self, keyframe: bool, empty: bool, now: Instant) -> bool {
        if !keyframe {
            self.black = self.black.map(|black| black && empty);
            return self.dark.is_none();
        }
        let since = self.dark.map_or(now, |(since, _)| since);
        let first = self.black.is_none() && self.screens.is_none() && self.wishes();
        if not_yet(empty && !self.black(), since, now) || (first && now.duration_since(since) < LISTED_WITHIN) {
            self.dark.get_or_insert((now, now));
            return false;
        }
        (self.dark, self.black) = (None, Some(empty));
        true
    }

    fn missed(&mut self, now: Instant) -> Vec<Do> {
        let Some(moving) = self.moving else { return Vec::new() };
        warn!(why = ?moving.why, back = moving.back, step = ?moving.step, "the screen didn't come");
        if moving.why.by_itself() {
            self.moving = Some(Move { step: Step::Drawing { since: now, asked: now }, ..moving });
            return vec![Do::Keyframe];
        }
        if moving.back {
            self.moving = None;
            let mut todo = if moving.why == Why::Tap { self.answer(Some(moving.from)) } else { Vec::new() };
            todo.push(Do::NewStream);
            return todo;
        }
        let to = Some(moving.from).filter(|&id| self.has(id)).or(self.main()).unwrap_or(moving.from);
        self.moving = Some(Move { to, from: moving.to, back: true, since: now, began: now, seen: self.shown, step: Step::Sizing, ..moving });
        vec![Do::Show(to)]
    }

    pub fn frame(&mut self, keyframe: bool, empty: bool, now: Instant) -> (bool, Vec<Do>) {
        let Some(moving) = self.moving else { return (self.lit(keyframe, empty, now), Vec::new()) };
        let Step::Drawing { since, .. } = moving.step else { return (false, Vec::new()) };
        if !keyframe {
            return (false, Vec::new());
        }
        if not_yet(empty, since, now) {
            return (false, Vec::new());
        }
        info!(why = ?moving.why, back = moving.back, took = ?now.duration_since(moving.began), "the screen is shown");
        self.moving = None;
        self.black = Some(empty);
        self.moved = Some(now);
        self.now = Some(moving.to);
        self.pick = match moving.why {
            Why::Tap => Pick::Tapped(moving.to),
            Why::Game if !moving.back => Pick::Game(moving.to),
            Why::Wish | Why::Game if moving.back => Pick::Stay,
            Why::Gone => Pick::None,
            _ => moving.was,
        };
        let mut todo = vec![Do::Pick(self.pick)];
        if moving.why == Why::Tap && !moving.back && self.desktop {
            self.remembered = Some(moving.to);
            todo.push(Do::Remember(moving.to));
        }
        todo.extend(match moving.why {
            Why::Tap => self.answer(moving.back.then_some(moving.from)),
            Why::Gone => self.tell(Some(("why", json!("gone")))),
            Why::Game if !moving.back => self.tell(Some(("why", json!("game")))),
            _ => self.tell_news(),
        });
        (true, todo)
    }
}

/// Sunshine's keyframes are black until it has the screen's first picture.
fn not_yet(empty: bool, since: Instant, now: Instant) -> bool {
    empty && now.duration_since(since) < EMPTY_WITHIN
}

/// A stream that joins a running one is black until something moves on the screen.
#[derive(Default)]
pub struct Coming {
    dark: Option<Instant>,
    compared: bool,
    rests: Option<Instant>,
    second: Option<(Instant, u64)>,
}

impl Coming {
    pub fn dark(&self) -> bool {
        self.dark.is_some()
    }

    pub fn real(&mut self, empty: bool, black: bool, now: Instant) -> bool {
        let real = !empty || (black && self.compared);
        if !real {
            self.dark.get_or_insert(now);
        }
        real
    }

    /// Whether it is time to ask the stream that is shown: is the screen itself black?
    pub fn compare(&mut self, now: Instant) -> bool {
        let compare = !self.compared && self.dark.is_some_and(|since| !not_yet(true, since, now));
        self.compared |= compare;
        compare
    }

    pub fn over(&mut self, now: Instant) -> bool {
        let over = self.dark.is_some_and(|since| now.duration_since(since) >= DARK_FOR);
        if over {
            *self = Self { rests: Some(now + RESTS_FOR), ..Self::default() };
        }
        over
    }

    /// A picture moves that takes a quarter of its quality for a second: a blinking cursor is no reason.
    pub fn drawn(&mut self, bytes: usize, kbps: u32, now: Instant) {
        let (since, sum) = self.second.filter(|(since, _)| now.duration_since(*since) < MOVES_FOR).unwrap_or((now, 0));
        let sum = sum + bytes as u64;
        self.second = Some((since, sum));
        if sum * 8 * 4 >= u64::from(kbps) * 1000 {
            self.rests = None;
        }
    }

    pub fn rests(&self, now: Instant) -> bool {
        self.rests.is_some_and(|until| now < until)
    }
}

fn given_up(why: Why, since: Instant, now: Instant) -> bool {
    why == Why::Tap && now.duration_since(since) >= TAP_WITHIN
}

#[cfg(test)]
mod tests {
    use super::*;

    const MAIN: Id = Id(0x9f3a21c4);
    const SIDE: Id = Id(0x07be11d2);
    const THIRD: Id = Id(0x51aa0c3e);
    const CAR: (u32, u32) = (1024, 768);

    #[derive(PartialEq)]
    enum Helper {
        Works,
        Gone,
        Silent,
    }

    enum Later {
        Sized(Id),
        List,
        Press(u16),
        Line(Shown),
    }

    /// Sunshine, our helper and the car, 100 ms a step.
    struct Pc {
        showing: Showing,
        start: Instant,
        ms: u64,
        own: Vec<(Id, u32, u32)>,
        sunshine: Vec<Id>,
        at_car_size: Option<Id>,
        capture: Option<Id>,
        helper: Helper,
        keys_lost: usize,
        later: Vec<(u64, Later)>,
        newest: Option<Shown>,
        log_late: u64,
        lines: i64,
        up_at: u64,
        image_late: u64,
        image_at: u64,
        keyframe: bool,
        asked: Option<u64>,
        controller: bool,
        arrived: Option<u64>,
        deaf_for: u64,
        frames: usize,
        blacks: usize,
        told: Vec<Value>,
        did: Vec<&'static str>,
    }

    impl Pc {
        /// Left to right; the first one named to `sunshine` is the main one.
        fn new(showing: Showing, own: &[(Id, u32, u32)], sunshine: &[Id]) -> Self {
            Self {
                showing,
                start: Instant::now(),
                ms: 0,
                own: own.to_vec(),
                sunshine: sunshine.to_vec(),
                at_car_size: sunshine.first().copied(),
                capture: sunshine.first().copied(),
                helper: Helper::Works,
                keys_lost: 0,
                later: Vec::new(),
                newest: None,
                log_late: 0,
                lines: 1,
                up_at: 0,
                image_late: 0,
                image_at: 0,
                keyframe: false,
                asked: None,
                controller: false,
                arrived: None,
                deaf_for: 5200,
                frames: 0,
                blacks: 0,
                told: Vec::new(),
                did: Vec::new(),
            }
        }

        fn two(showing: Showing) -> Self {
            Self::new(showing, &[(MAIN, 2560, 1440), (SIDE, 1920, 1080)], &[MAIN, SIDE])
        }

        fn now(&self) -> Instant {
            self.start + Duration::from_millis(self.ms)
        }

        fn screens(&self) -> Vec<Screen> {
            let Some(&main) = self.sunshine.first() else { return Vec::new() };
            let mut x = 0;
            let mut all: Vec<Screen> = Vec::new();
            for &(id, w, h) in &self.own {
                let (w, h) = if self.at_car_size == Some(id) { CAR } else { (w, h) };
                all.push(Screen { id, x, y: 0, w, h, card: true });
                x += w as i32;
            }
            let zero = all.iter().find(|s| s.id == main).map_or(0, |s| s.x);
            all.iter_mut().for_each(|s| s.x -= zero);
            all.sort_by_key(|s| s.id != main);
            all
        }

        fn area(&self, id: Option<Id>) -> Option<Area> {
            let screens = self.screens();
            let left = screens.iter().map(|s| s.x).min()?;
            screens.iter().find(|s| Some(s.id) == id).map(|s| Area { x: s.x - left, y: s.y, w: s.w, h: s.h })
        }

        fn line(&mut self) -> Option<Shown> {
            self.lines += 1;
            self.area(self.capture).map(|area| Shown { at: self.lines, area })
        }

        fn restart(&mut self) {
            self.up_at = self.ms + 300;
            self.image_at = self.up_at + self.image_late;
            self.keyframe = true;
            if let Some(line) = self.line() {
                self.later.push((self.up_at + self.log_late, Later::Line(line)));
            }
        }

        fn arrive(&mut self) {
            if self.controller && self.arrived.is_none() && self.showing.controller_may_arrive(self.now()) {
                self.arrived = Some(self.ms);
                self.did.push("arrival");
            }
        }

        fn hears_at(&self) -> u64 {
            self.arrived.map_or(0, |at| at + self.deaf_for)
        }

        fn list(&mut self) {
            let todo = self.showing.heard_screens(self.screens(), self.now());
            self.carry_out(todo);
        }

        fn begin(&mut self, missing: bool) {
            let todo = self.showing.begin(self.newest, missing, self.now());
            self.carry_out(todo);
        }

        fn first_picture(&mut self, missing: bool) {
            let line = self.line();
            if self.log_late == 0 {
                self.newest = line;
            } else if let Some(line) = line {
                self.later.push((self.ms + self.log_late, Later::Line(line)));
            }
            self.begin(missing);
            self.keyframe = true;
            self.draw();
        }

        fn carry_out(&mut self, todo: Vec<Do>) {
            for each in todo {
                match each {
                    Do::Lift => self.did.push("lift"),
                    Do::Show(id) => {
                        self.did.push("show");
                        match self.helper {
                            Helper::Works => self.later.push((self.ms + 300, Later::Sized(id))),
                            Helper::Silent => {}
                            Helper::Gone => {
                                let todo = self.showing.sized(self.now());
                                self.carry_out(todo);
                            }
                        }
                    }
                    Do::Look if self.helper == Helper::Works => self.later.push((self.ms + 100, Later::List)),
                    Do::Look => {}
                    Do::Press(number) => {
                        self.did.push("press");
                        self.later.push((self.ms + 100, Later::Press(number)));
                    }
                    Do::Keyframe => {
                        assert!(self.asked.is_none_or(|asked| self.ms >= asked + 100), "asked twice within 100 ms");
                        (self.keyframe, self.asked) = (true, Some(self.ms));
                    }
                    Do::Tell(message) => self.told.push(message),
                    Do::Pick(_) => {}
                    Do::Remember(_) => self.did.push("remember"),
                    Do::NewStream => self.did.push("new stream"),
                    Do::NoScreen => self.did.push("no screen"),
                }
            }
        }

        fn draw(&mut self) {
            if self.capture.is_none() || self.ms < self.up_at {
                return;
            }
            let (keyframe, black, waited) = (std::mem::take(&mut self.keyframe), self.ms < self.image_at, self.showing.moving());
            let (sent, todo) = self.showing.frame(keyframe, black, self.now());
            self.carry_out(todo);
            if !sent {
                return;
            }
            self.frames += 1;
            self.blacks += usize::from(black);
            if waited {
                self.did.push(if black { "black" } else { "picture" });
            }
            if self.showing.now.is_some() {
                assert_eq!(self.showing.now, self.capture, "a picture of the wrong screen at {} ms", self.ms);
            }
        }

        fn step(&mut self) {
            self.ms += 100;
            self.arrive();
            let (due, later) = std::mem::take(&mut self.later).into_iter().partition::<Vec<_>, _>(|(at, _)| *at <= self.ms);
            self.later = later;
            for (_, each) in due {
                match each {
                    Later::Sized(id) => {
                        if self.at_car_size.replace(id) != Some(id) {
                            self.restart();
                        }
                        self.list();
                        let todo = self.showing.sized(self.now());
                        self.carry_out(todo);
                    }
                    Later::List => self.list(),
                    Later::Press(_) if self.ms < self.hears_at() => self.later.push((self.hears_at(), each)),
                    Later::Press(_) if self.keys_lost > 0 => self.keys_lost -= 1,
                    Later::Press(number) => {
                        self.capture = self.sunshine.get(usize::from(number)).or(self.sunshine.last()).copied();
                        self.restart();
                    }
                    Later::Line(line) => self.newest = Some(line),
                }
            }
            if (self.showing.moving() || (self.showing.unsure() && self.ms.is_multiple_of(1000)))
                && let Some(newest) = self.newest
            {
                let todo = self.showing.captured(newest, self.now());
                self.carry_out(todo);
            }
            let todo = self.showing.tick(self.now());
            self.carry_out(todo);
            self.draw();
        }

        fn run(&mut self, ms: u64) {
            for _ in 0..ms / 100 {
                self.step();
            }
        }

        fn tap(&mut self, id: Id) {
            let todo = self.showing.tap(id, self.now());
            self.carry_out(todo);
        }

        fn settled(&mut self) -> u64 {
            let since = self.ms;
            while self.showing.moving() || self.showing.waiting.is_some() {
                self.step();
                assert!(self.ms - since < 20_000, "never settled");
            }
            self.ms - since
        }

        fn started(mut self) -> Self {
            self.list();
            self.first_picture(false);
            self.did.clear();
            self
        }

        fn last(&self) -> &Value {
            self.told.last().expect("told")
        }

        fn drop_screen(&mut self, id: Id) {
            self.own.retain(|&(each, ..)| each != id);
            self.sunshine.retain(|&each| each != id);
            if self.at_car_size == Some(id) {
                self.at_car_size = None;
            }
        }
    }

    fn desktop() -> Showing {
        Showing::new(true, Pick::None, None, None)
    }

    fn read(text: &str) -> Value {
        serde_json::from_str(text).unwrap()
    }

    #[test]
    fn a_screens_id_is_eight_hex_digits_of_its_device_path() {
        let path = r"\\?\DISPLAY#GSM5B7F#5&2a7ab7ee&0&UID4352#{e6f07b5f-ee97-4a90-b076-33f57bf4eaa7}";
        let whole = crate::update::sha256(path.as_bytes());
        assert_eq!(String::from(Id::of(path)), whole[..8]);
        assert_eq!(serde_json::from_str::<Id>(r#""07be11d2""#).unwrap(), SIDE, "the 0 in front counts");
        assert_eq!(serde_json::to_string(&SIDE).unwrap(), r#""07be11d2""#);
        for not in ["7be11d2", "07BE11D2", "+7be11d2", "07be11d2a", "", "07be11dg"] {
            assert!(serde_json::from_value::<Id>(json!(not)).is_err(), "{not}");
        }
    }

    #[test]
    fn what_the_car_hears_to_the_letter() {
        let mut showing = desktop();
        showing.screens =
            Some(vec![Screen { id: MAIN, x: 0, y: 0, w: 1024, h: 768, card: true }, Screen { id: SIDE, x: 1024, y: 0, w: 2560, h: 1440, card: true }]);
        showing.now = Some(MAIN);
        let list = r#""t":"screens","now":"9f3a21c4","list":[{"id":"9f3a21c4","x":0,"y":0,"w":1024,"h":768},{"id":"07be11d2","x":1024,"y":0,"w":2560,"h":1440}],"other":0"#;
        assert_eq!(showing.tell(None), [Do::Tell(read(&format!("{{{list}}}")))]);
        assert_eq!(showing.answer(Some(SIDE)), [Do::Tell(read(&format!(r#"{{{list},"failed":"07be11d2"}}"#)))]);
        for why in ["gone", "game"] {
            assert_eq!(showing.tell(Some(("why", json!(why)))), [Do::Tell(read(&format!(r#"{{{list},"why":"{why}"}}"#)))]);
        }
        let eight = (0..8).map(|n| Screen { id: Id(u32::MAX - n), x: -30720, y: -17280, w: 15360, h: 8640, card: true }).collect();
        (showing.screens, showing.now) = (Some(eight), Some(Id(u32::MAX)));
        let Some(Do::Tell(long)) = showing.answer(Some(SIDE)).pop() else { panic!("told") };
        assert!(long.to_string().len() < 1024, "{}", long.to_string().len());
    }

    #[test]
    fn with_one_screen_nothing_is_said_asked_or_held() {
        let mut pc = Pc::new(desktop(), &[(MAIN, 2560, 1440)], &[MAIN]).started();
        pc.run(3000);
        assert_eq!((pc.frames, pc.told.len(), pc.did.len()), (31, 0, 0));
        let mut without = Pc::two(desktop());
        without.first_picture(false);
        without.run(1000);
        assert_eq!((without.frames, without.told.len(), without.did.len()), (11, 0, 0), "no helper");
        let mut silent = Pc::two(desktop());
        silent.list();
        silent.begin(false);
        silent.run(3000);
        assert_eq!((silent.frames, silent.told.len(), silent.did.len()), (30, 0, 0), "a log that says nothing");
    }

    #[test]
    fn with_two_screens_and_no_tap_the_car_only_hears_of_them() {
        let mut pc = Pc::two(desktop()).started();
        pc.run(3000);
        assert_eq!((pc.frames, pc.did.len()), (31, 0));
        assert_eq!(pc.told.len(), 1, "once");
        assert_eq!((&pc.last()["now"], pc.last()["list"].as_array().unwrap().len()), (&json!(MAIN), 2));
        assert!(pc.last().get("failed").is_none() && pc.last().get("why").is_none());
    }

    #[test]
    fn a_tap_shows_the_other_screen_and_a_second_one_the_first_again() {
        let mut pc = Pc::two(desktop()).started();
        pc.tap(SIDE);
        assert_eq!(pc.did, ["lift", "show"], "sized first, then the key");
        let took = pc.settled();
        assert!((600..=1500).contains(&took), "{took} ms");
        assert_eq!(pc.did, ["lift", "show", "press", "remember", "picture"], "one press is enough");
        assert_eq!((pc.capture, pc.at_car_size), (Some(SIDE), Some(SIDE)));
        let answer = pc.last().clone();
        assert_eq!((&answer["now"], answer.get("failed"), answer.get("why")), (&json!(SIDE), None, None));
        assert_eq!(answer["list"][1], json!({ "id": SIDE, "x": 2560, "y": 0, "w": 1024, "h": 768 }), "as Windows has it now");
        assert_eq!(pc.told.len(), 2, "nothing between a tap and its answer");
        pc.tap(MAIN);
        pc.settled();
        assert_eq!((pc.capture, pc.at_car_size, &pc.last()["now"]), (Some(MAIN), Some(MAIN), &json!(MAIN)));
        pc.tap(MAIN);
        assert!(!pc.showing.moving() && pc.last().get("failed").is_none() && pc.told.len() == 4, "it is shown already: answered at once");
        pc.run(2000);
        assert_eq!(pc.told.len(), 4);
    }

    #[test]
    fn a_tap_in_the_middle_of_a_switch_or_on_no_screen_is_refused() {
        let mut pc = Pc::two(desktop()).started();
        pc.tap(SIDE);
        pc.step();
        pc.tap(MAIN);
        assert_eq!((&pc.last()["failed"], &pc.last()["now"]), (&json!(MAIN), &json!(MAIN)));
        pc.settled();
        assert_eq!((pc.capture, pc.last().get("failed")), (Some(SIDE), None), "the first one goes on");
        pc.tap(THIRD);
        assert_eq!((&pc.last()["failed"], &pc.last()["now"], pc.showing.moving()), (&json!(THIRD), &json!(SIDE), false));
    }

    #[test]
    fn a_lost_press_is_pressed_again_and_a_dead_shortcut_goes_back() {
        let mut pc = Pc::two(desktop()).started();
        pc.keys_lost = 1;
        pc.tap(SIDE);
        let took = pc.settled();
        assert!((2500..=3500).contains(&took), "{took} ms");
        assert_eq!((pc.capture, pc.last().get("failed")), (Some(SIDE), None));

        let mut pc = Pc::two(desktop()).started();
        pc.keys_lost = usize::MAX;
        pc.tap(SIDE);
        let took = pc.settled();
        assert!((5000..=8000).contains(&took), "{took} ms: within the car's 10 s");
        assert_eq!((&pc.last()["failed"], &pc.last()["now"]), (&json!(SIDE), &json!(MAIN)));
        assert_eq!((pc.capture, pc.at_car_size), (Some(MAIN), Some(MAIN)), "at the car's size again");
        assert!(!pc.did.contains(&"remember") && !pc.did.contains(&"new stream"));
        assert_eq!(pc.showing.pick, Pick::Tapped(MAIN), "not tried again at the next stream");
    }

    #[test]
    fn when_nothing_comes_back_either_a_new_stream_starts_and_stays_where_it_is() {
        let mut pc = Pc::two(Showing::new(true, Pick::None, Some(SIDE), None));
        pc.keys_lost = usize::MAX;
        pc.list();
        pc.first_picture(false);
        assert_eq!(pc.frames, 0, "the remembered one is wanted: the main one isn't shown first");
        pc.capture = None;
        let took = pc.settled();
        assert!((7900..=8200).contains(&took), "{took} ms");
        assert_eq!(pc.did.last(), Some(&"new stream"));
        assert_eq!(pc.showing.pick, Pick::Stay);
        let mut again = Pc::two(Showing::new(true, pc.showing.pick, Some(SIDE), None)).started();
        again.run(2000);
        assert_eq!((again.did.len(), again.frames), (0, 21), "not in a circle");

        let mut pc = Pc::two(desktop()).started();
        pc.tap(SIDE);
        pc.capture = None;
        pc.keys_lost = usize::MAX;
        pc.settled();
        assert_eq!((&pc.last()["failed"], pc.did.last()), (&json!(SIDE), Some(&"new stream")), "the tap has its answer");
    }

    #[test]
    fn a_helper_that_is_gone_or_silent_doesnt_stop_the_switch() {
        for (helper, at_most) in [(Helper::Gone, 1000), (Helper::Silent, 3200)] {
            let mut pc = Pc::two(desktop()).started();
            pc.helper = helper;
            pc.tap(SIDE);
            let took = pc.settled();
            assert!(took <= at_most, "{took} ms");
            assert_eq!((pc.capture, pc.at_car_size, pc.last().get("failed")), (Some(SIDE), Some(MAIN), None), "in its own size, with bars");
        }
    }

    #[test]
    fn sunshines_own_numbers_are_learned_from_its_log() {
        let own = [(SIDE, 1920, 1080), (MAIN, 2560, 1440), (THIRD, 3440, 1440)];
        let mut pc = Pc::new(desktop(), &own, &[MAIN, THIRD, SIDE]).started();
        assert_eq!(pc.last()["list"][1]["x"], json!(-1920), "left of the main one");
        pc.tap(SIDE);
        pc.settled();
        assert_eq!((pc.capture, pc.last().get("failed")), (Some(SIDE), None));
        assert_eq!(pc.did.iter().filter(|did| **did == "press").count(), 2);
        pc.did.clear();
        for id in [THIRD, SIDE, MAIN, THIRD] {
            pc.tap(id);
            pc.settled();
            assert_eq!(pc.capture, Some(id));
        }
        assert_eq!(pc.did.iter().filter(|did| **did == "press").count(), 4, "known from then on");
    }

    #[test]
    fn places_count_from_the_upper_left_of_all_screens() {
        let mut showing = desktop();
        let screen = |id, x, y, w, h, card| Screen { id, x, y, w, h, card };
        showing.heard_screens(
            vec![screen(MAIN, 0, 0, 1024, 768, true), screen(SIDE, 100, -1080, 1920, 1080, true), screen(THIRD, -1280, 200, 1280, 800, false)],
            Instant::now(),
        );
        let mut at = |x, y, w, h| {
            showing.shown = Some(Shown { at: 1, area: Area { x, y, w, h } });
            showing.at()
        };
        assert_eq!(at(1280, 1080, 1024, 768), Some(MAIN));
        assert_eq!(at(1380, 0, 1920, 1080), Some(SIDE), "above");
        assert_eq!(at(0, 1280, 1280, 800), Some(THIRD), "on another chip, left");
        assert_eq!(at(1280, 1080, 2560, 1440), None, "as it was before");
        assert_eq!((showing.number(MAIN), showing.number(SIDE)), (0, 1));
        showing.now = Some(MAIN);
        assert_eq!(showing.others(), [SIDE], "a small picture of each one the car can have");
        let Some(Do::Tell(told)) = showing.tell(None).pop() else { panic!("told") };
        assert_eq!((told["list"].as_array().unwrap().len(), &told["other"]), (2, &json!(1)), "one the stream can't switch to is only counted");
        showing.pictured = true;
        assert!(matches!(&showing.tap(THIRD, Instant::now())[..], [Do::Tell(told)] if told["failed"] == json!(THIRD)));
        showing.now = Some(THIRD);
        assert!(showing.message().is_none(), "nor is there a list when the stream is on that chip");
    }

    #[test]
    fn a_screen_that_goes_while_it_is_shown_gives_the_main_one_back() {
        let mut pc = Pc::two(desktop()).started();
        pc.tap(SIDE);
        pc.settled();
        pc.did.clear();
        pc.drop_screen(SIDE);
        pc.capture = Some(MAIN);
        pc.restart();
        pc.list();
        assert!(pc.showing.moving());
        pc.settled();
        assert_eq!(pc.did, ["lift", "show", "picture"], "Sunshine goes there by itself: no key");
        assert_eq!((&pc.last()["why"], &pc.last()["now"], pc.last()["list"].as_array().unwrap().len()), (&json!("gone"), &json!(MAIN), 1));
        assert_eq!((pc.at_car_size, pc.showing.pick), (Some(MAIN), Pick::None));

        pc.own.push((SIDE, 1920, 1080));
        pc.sunshine.push(SIDE);
        pc.list();
        assert!(pc.showing.moving(), "the desktop's own one woke up again");
        pc.settled();
        assert_eq!((pc.capture, &pc.last()["now"], pc.last().get("why")), (Some(SIDE), &json!(SIDE), None));
    }

    #[test]
    fn one_that_goes_unseen_is_only_told() {
        let mut pc = Pc::two(desktop()).started();
        pc.drop_screen(SIDE);
        pc.list();
        assert_eq!((pc.did.len(), pc.last()["list"].as_array().unwrap().len()), (0, 1), "one left: the car hears it");
    }

    #[test]
    fn no_screen_is_on_only_when_a_helper_still_says_so_after_six_seconds() {
        let all_off = || {
            let mut pc = Pc::two(desktop()).started();
            (pc.own, pc.sunshine) = (Vec::new(), Vec::new());
            pc.capture = None;
            pc.list();
            assert_eq!(pc.last()["list"], json!([]));
            pc
        };
        let mut pc = all_off();
        pc.run(7000);
        assert_eq!(pc.did.len(), 0, "the picture still comes");
        pc.showing.still = true;
        pc.run(200);
        assert_eq!(pc.did, ["no screen"]);

        let mut pc = Pc::two(desktop()).started();
        pc.showing.still = true;
        pc.run(9000);
        (pc.own, pc.sunshine) = (Vec::new(), Vec::new());
        pc.list();
        pc.run(5900);
        assert_eq!(pc.did.len(), 0, "off since less than 6 s, however long the picture stands");
        pc.run(200);
        assert_eq!(pc.did, ["no screen"]);

        let mut gone = all_off();
        (gone.showing.still, gone.helper) = (true, Helper::Gone);
        gone.run(20_000);
        assert_eq!(gone.did.len(), 0, "its last word isn't enough");

        let mut back = all_off();
        back.run(5000);
        (back.own, back.sunshine) = (vec![(MAIN, 2560, 1440)], vec![MAIN]);
        back.showing.still = true;
        back.run(3000);
        assert!(!back.did.contains(&"no screen"), "one is on when it is asked");
    }

    #[test]
    fn a_screen_that_goes_during_the_switch_to_it_ends_the_switch() {
        let mut pc = Pc::two(desktop()).started();
        pc.tap(SIDE);
        pc.step();
        pc.drop_screen(SIDE);
        pc.at_car_size = Some(MAIN);
        pc.list();
        let took = pc.settled();
        assert!(took < 2000, "{took} ms");
        assert_eq!((&pc.last()["failed"], &pc.last()["now"]), (&json!(SIDE), &json!(MAIN)));
    }

    #[test]
    fn the_desktop_opens_on_the_screen_last_tapped_and_nothing_else_does() {
        let mut pc = Pc::two(Showing::new(true, Pick::None, Some(SIDE), None));
        pc.list();
        pc.first_picture(false);
        assert_eq!((pc.frames, pc.showing.moving()), (0, true), "not a flash of the main one");
        pc.settled();
        assert_eq!((pc.capture, pc.told.len(), &pc.last()["now"]), (Some(SIDE), 1, &json!(SIDE)));
        assert_eq!(pc.showing.pick, Pick::None);

        for (list_at, seen) in [(100, 0), (300, 0), (400, 0), (1000, 6)] {
            let mut late = Pc::two(Showing::new(true, Pick::None, Some(SIDE), None));
            late.first_picture(false);
            late.run(list_at);
            assert_eq!(late.frames, seen, "the main one is shown only when the list is half a second late: {list_at} ms");
            late.list();
            late.settled();
            assert_eq!((late.capture, late.frames), (Some(SIDE), seen + 1));
        }
        for (remembered, listed, from) in [(Some(MAIN), true, 300..=400), (Some(SIDE), false, 500..=600), (None, false, 0..=0)] {
            let mut pc = Pc::two(Showing::new(true, Pick::None, remembered, None));
            pc.first_picture(false);
            while pc.frames == 0 && pc.ms < 2000 {
                pc.step();
                if listed && pc.ms == 300 {
                    pc.list();
                }
            }
            assert!(from.contains(&pc.ms) && pc.did.is_empty(), "{remembered:?}: {} ms", pc.ms);
            let shown = pc.frames;
            pc.keyframe = true;
            pc.run(1000);
            assert_eq!(pc.frames - shown, 10, "only before the first picture");
        }

        let mut game = Pc::two(Showing::new(false, Pick::None, Some(SIDE), None)).started();
        game.run(1000);
        assert_eq!((game.capture, game.did.len()), (Some(MAIN), 0));
        game.tap(SIDE);
        game.settled();
        assert!(!game.did.contains(&"remember"));
        let mut resumed = Pc::two(Showing::new(false, game.showing.pick, None, None));
        resumed.list();
        resumed.first_picture(false);
        resumed.settled();
        assert_eq!((resumed.capture, resumed.showing.pick), (Some(SIDE), Pick::Tapped(SIDE)), "the car is back: the screen it had");
    }

    #[test]
    fn the_main_screen_wished_for_is_there_already() {
        let one = |showing| Pc::new(showing, &[(MAIN, 2560, 1440)], &[MAIN]);
        for showing in [|| Showing::new(true, Pick::None, Some(MAIN), None), || Showing::new(false, Pick::Tapped(MAIN), None, None)] {
            for (mut pc, told) in [(Pc::two(showing()), 1), (one(showing()), 0)] {
                pc.log_late = 800;
                pc.list();
                pc.first_picture(false);
                pc.run(3000);
                assert_eq!((pc.frames, pc.did.len(), pc.told.len()), (31, 0, told), "no key, no size, no wait");
            }
        }
        let area = Area { x: 1024, y: 0, w: 1920, h: 1080 };
        let mut pc = Pc::two(Showing::new(true, Pick::None, Some(MAIN), None));
        (pc.capture, pc.newest) = (Some(SIDE), Some(Shown { at: 9, area }));
        pc.list();
        pc.begin(false);
        pc.settled();
        assert_eq!(pc.capture, Some(MAIN), "Sunshine is set to start on another one");
    }

    #[test]
    fn a_stream_that_dies_in_the_middle_doesnt_come_back_to_the_same_screen() {
        let mut pc = Pc::two(Showing::new(false, Pick::Tapped(SIDE), None, None));
        pc.list();
        pc.first_picture(false);
        assert!(pc.showing.moving());
        let mut next = Pc::two(Showing::new(false, pc.showing.pick, None, None)).started();
        next.run(1000);
        assert_eq!((next.capture, next.did.len()), (Some(MAIN), 0));
    }

    #[test]
    fn a_quality_change_comes_first() {
        let waits = |ms| {
            let mut pc = Pc::two(desktop()).started();
            pc.showing.quality = true;
            pc.tap(SIDE);
            pc.run(ms);
            pc
        };
        let mut pc = waits(3000);
        assert_eq!((pc.did.len(), pc.frames, pc.told.len()), (0, 31, 1), "the picture goes on meanwhile");
        pc.showing.quality = false;
        pc.settled();
        assert_eq!((pc.capture, pc.last().get("failed")), (Some(SIDE), None));

        let mut pc = waits(5000);
        assert_eq!(pc.last()["failed"], json!(SIDE));
        pc.showing.quality = false;
        pc.run(9000);
        assert_eq!((pc.did.len(), pc.told.len()), (0, 2), "no switch after the time the car gives it");

        let mut pc = waits(4500);
        (pc.showing.quality, pc.keys_lost) = (false, usize::MAX);
        pc.capture = None;
        let took = pc.settled();
        assert!(took <= 4000 && pc.last()["failed"] == json!(SIDE), "its wait counts: {took} ms");
    }

    #[test]
    fn the_wishs_key_is_pressed_before_a_controller_arrives() {
        for (desktop, pick, remembered) in [(true, Pick::None, Some(SIDE)), (false, Pick::Tapped(SIDE), None), (false, Pick::Game(SIDE), None)] {
            for log_late in [0, 800] {
                let mut pc = Pc::two(Showing::new(desktop, pick, remembered, None));
                (pc.controller, pc.log_late) = (true, log_late);
                pc.arrive();
                pc.run(1000);
                pc.list();
                pc.run(500);
                pc.first_picture(false);
                let took = pc.settled();
                assert!(took <= 1000 + log_late && pc.capture == Some(SIDE) && pc.arrived.is_none(), "{pick:?}: {took} ms");
                pc.step();
                assert_eq!(pc.did, ["lift", "show", "press", "picture", "arrival"], "{pick:?}");
            }
        }
        for desktop in [true, false] {
            let mut pc = Pc::two(Showing::new(desktop, Pick::None, (!desktop).then_some(SIDE), None));
            pc.controller = true;
            pc.arrive();
            assert_eq!(pc.arrived, Some(0), "nothing to wait for");
        }
        let mut alone = Pc::two(Showing::new(true, Pick::None, Some(SIDE), None));
        alone.controller = true;
        alone.arrive();
        alone.first_picture(false);
        alone.run(5000);
        assert_eq!(alone.arrived, Some(5000), "no helper, no list: not for ever");
        alone.list();
        alone.settled();
        assert_eq!((alone.capture, alone.did.iter().filter(|did| **did == "press").count()), (Some(SIDE), 1), "a list that comes later still");
    }

    #[test]
    fn a_controller_that_comes_during_a_switch_waits_for_its_end() {
        let mut pc = Pc::two(desktop()).started();
        pc.tap(SIDE);
        pc.controller = true;
        assert!(pc.settled() <= 1500);
        pc.step();
        assert_eq!(pc.did, ["lift", "show", "press", "remember", "picture", "arrival"]);
    }

    #[test]
    fn a_tap_that_sunshine_cant_hear_waits_and_ends_within_the_cars_ten_seconds() {
        let game = |deaf_for| {
            let mut pc = Pc::two(Showing::new(false, Pick::None, None, None));
            (pc.controller, pc.deaf_for, pc.log_late) = (true, deaf_for, 800);
            pc.arrive();
            pc.started()
        };
        for (deaf_for, after) in [(5200, 0), (5200, 2000), (5200, 5300), (7000, 0)] {
            let mut pc = game(deaf_for);
            pc.run(after);
            (pc.frames, pc.showing.follows) = (0, true);
            pc.tap(SIDE);
            let waits = 5500_u64.saturating_sub(after);
            pc.run(waits.saturating_sub(100));
            assert_eq!((pc.frames as u64, pc.did.len()), (waits.saturating_sub(100) / 100, 0), "the picture goes on");
            pc.settled();
            assert!(pc.ms - after < 9000, "{deaf_for}, {after}: {} ms", pc.ms - after);
            assert_eq!((pc.capture, pc.last().get("failed")), (Some(SIDE), None));
        }
        assert_eq!(game(5200).showing.tap(THIRD, Instant::now()).len(), 1, "no such screen: at once");

        for (deaf_for, keys_lost, no_picture) in [(5200, usize::MAX, false), (9500, 0, false), (60_000, 0, false), (5200, 0, true)] {
            let mut pc = game(deaf_for);
            pc.keys_lost = keys_lost;
            pc.tap(SIDE);
            pc.run(6500);
            if no_picture {
                pc.up_at = u64::MAX;
            }
            pc.run(2600);
            pc.up_at = pc.up_at.min(pc.ms);
            assert!(!pc.showing.moving() || pc.showing.moving.is_some_and(|moving| moving.back), "{deaf_for}: given up by itself");
            pc.settled();
            pc.run(9000);
            assert!(pc.showing.now == Some(MAIN) && pc.last()["failed"] == json!(SIDE), "{deaf_for}");
        }
    }

    #[test]
    fn the_first_picture_after_a_switch_isnt_sunshines_black_one() {
        for (log_late, image_late) in [(0, 0), (0, 300), (500, 0), (500, 700), (800, 300), (200, 500)] {
            let mut pc = Pc::two(desktop()).started();
            (pc.log_late, pc.image_late) = (log_late, image_late);
            for id in [SIDE, MAIN, SIDE] {
                pc.did.clear();
                pc.tap(id);
                let took = pc.settled();
                assert_eq!((pc.capture, pc.did.last()), (Some(id), Some(&"picture")), "{log_late}, {image_late}");
                assert!(took <= 1000 + log_late.max(image_late), "{log_late}, {image_late}: {took} ms");
                pc.run(1500);
            }
        }
        let mut pc = Pc::two(desktop()).started();
        pc.image_late = 60_000;
        pc.tap(SIDE);
        let took = pc.settled();
        assert_eq!((pc.did.last(), pc.last().get("failed")), (Some(&"black"), None), "a screen that is black comes too");
        assert!((1600..=2000).contains(&took), "{took} ms");
    }

    #[test]
    fn a_black_keyframe_is_held_back_while_the_real_one_can_still_come() {
        let one = || Pc::new(desktop(), &[(MAIN, 2560, 1440)], &[MAIN]);
        for late in [0, 100, 300, 800] {
            let mut pc = one();
            pc.image_at = late;
            pc.first_picture(false);
            pc.run(2000);
            let held = 21 - pc.frames as u64;
            assert!(pc.blacks == 0 && held <= late / 100 + 1, "at the start, {late} ms: {held} held");

            (pc.frames, pc.image_late) = (0, late);
            pc.restart();
            pc.run(2000);
            assert!(pc.blacks == 0 && pc.frames as u64 >= 16 - late / 100, "a game that changes the size, {late} ms: {}", pc.frames);
        }
        let mut pc = one();
        pc.image_at = u64::MAX;
        pc.first_picture(false);
        pc.run(900);
        assert_eq!(pc.frames, 0);
        pc.run(200);
        assert!(pc.blacks > 0, "a screen that is black is shown after a second");
        pc.frames = 0;
        pc.keyframe = true;
        pc.run(1000);
        assert_eq!(pc.frames, 10, "and at once when the car asks for another keyframe");
        pc.image_at = pc.ms;
        pc.run(200);
        (pc.blacks, pc.image_late) = (0, 300);
        pc.restart();
        pc.run(1000);
        assert_eq!(pc.blacks, 0, "it has lit up since");
    }

    /// Until when a second stream waits that gets a picture at `image_at`.
    fn joins(pc: &mut Pc, image_at: u64) -> Option<u64> {
        let mut coming = Coming::default();
        while !coming.over(pc.now()) {
            let empty = pc.ms < image_at;
            if !pc.showing.moving() && coming.real(empty, pc.showing.black(), pc.now()) {
                return Some(pc.ms);
            }
            pc.showing.quality = !coming.dark();
            if coming.compare(pc.now()) {
                let todo = pc.showing.doubt();
                pc.carry_out(todo);
            }
            pc.step();
        }
        None
    }

    #[test]
    fn a_second_stream_takes_over_with_a_real_picture_only() {
        for image_at in [0, 100, 9500, 19_900] {
            let mut pc = Pc::two(desktop()).started();
            assert_eq!(joins(&mut pc, image_at), Some(image_at));
            assert_eq!((pc.frames as u64, pc.blacks), (image_at / 100 + 1, 0), "the old one goes on meanwhile");
        }
        let mut pc = Pc::two(desktop()).started();
        pc.showing.black = Some(true);
        assert_eq!(joins(&mut pc, 9500), Some(9500), "it was black once and isn't any more");
        let mut pc = Pc::two(desktop()).started();
        pc.image_at = u64::MAX;
        let at = joins(&mut pc, u64::MAX).expect("a screen that is black changes over too");
        assert!((1000..=2300).contains(&at), "{at} ms");

        let mut pc = Pc::two(desktop()).started();
        pc.tap(SIDE);
        assert!(joins(&mut pc, 100).is_some_and(|at| at >= 600), "not in the middle of a switch");
        assert_eq!((pc.capture, pc.showing.moving()), (Some(SIDE), false));
    }

    #[test]
    fn a_second_stream_that_stays_black_goes_and_the_next_one_waits_for_a_reason() {
        let mut pc = Pc::two(desktop()).started();
        assert_eq!(joins(&mut pc, 90_000), None);
        assert_eq!((pc.ms, pc.frames, pc.blacks), (20_000, 201, 0), "the old one is shown all along");
        let start = pc.now();
        let at = |secs| start + Duration::from_secs(secs);
        let over = || {
            let mut coming = Coming::default();
            assert!(!coming.over(start) && !coming.rests(start), "nothing came yet");
            coming.real(true, false, start);
            assert!(!coming.over(at(19)) && coming.over(at(20)) && !coming.over(at(20)));
            coming
        };
        let coming = over();
        assert!(coming.rests(at(20)) && coming.rests(at(319)) && !coming.rests(at(320)) && !coming.dark());
        let after = |bytes: usize, each: u64| {
            let mut coming = over();
            for ms in (0..60_000).step_by(each as usize) {
                coming.drawn(bytes, 8_000, at(20) + Duration::from_millis(ms));
            }
            coming.rests(at(81))
        };
        assert!(after(200, 66) && after(12_000, 1000) && after(100_000, 1100), "a still screen, a clock, a notification");
        assert!(!after(20_000, 33), "the picture moves again");
    }

    #[test]
    fn a_tap_doesnt_wait_for_a_second_stream_that_is_still_black() {
        let mut pc = Pc::two(desktop()).started();
        let mut coming = Coming::default();
        assert!(!coming.dark(), "until its first keyframe it may come any moment");
        assert!(!coming.real(true, pc.showing.black(), pc.now()));
        pc.showing.quality = !coming.dark();
        pc.tap(SIDE);
        assert!(pc.settled() <= 1500);
        assert_eq!((pc.capture, pc.last().get("failed")), (Some(SIDE), None));
    }

    #[test]
    fn a_log_from_before_the_stream_says_nothing_about_it() {
        let mut was = Pc::two(desktop()).started();
        was.tap(SIDE);
        was.settled();
        let stale = was.newest;
        for keys_lost in [0, 1] {
            let mut pc = Pc::two(Showing::new(true, Pick::None, Some(SIDE), stale));
            (pc.newest, pc.log_late, pc.lines, pc.keys_lost) = (stale, 800, 50, keys_lost);
            pc.list();
            pc.first_picture(false);
            assert_eq!(pc.frames, 0);
            pc.settled();
            assert_eq!((pc.capture, pc.did.last()), (Some(SIDE), Some(&"picture")), "the same screen as last time, but not captured yet");
        }

        let side = Some(Shown { at: 1, area: Area { x: 1024, y: 0, w: 1920, h: 1080 } });
        let mut pc = Pc::two(Showing::new(true, Pick::Stay, None, side));
        (pc.newest, pc.log_late, pc.lines) = (side, 800, 50);
        pc.list();
        pc.first_picture(false);
        assert_eq!((pc.frames, pc.told.len()), (1, 0), "no wait, and nothing told that isn't known");
        pc.run(2000);
        assert_eq!((&pc.last()["now"], pc.told.len(), pc.frames), (&json!(MAIN), 1, 21));
    }

    #[test]
    fn a_note_of_a_missing_screen_has_the_one_that_is_there_sized() {
        let mut pc = Pc::new(desktop(), &[(MAIN, 2560, 1440)], &[MAIN]);
        pc.at_car_size = None;
        pc.list();
        pc.first_picture(true);
        assert_eq!((pc.did.as_slice(), pc.frames), (&["lift", "show"][..], 0));
        pc.settled();
        assert_eq!((pc.at_car_size, pc.told.len(), pc.did.len()), (Some(MAIN), 0, 3), "no key, and nothing for the car to hear");

        let mut late = Pc::new(desktop(), &[(MAIN, 2560, 1440)], &[MAIN]);
        late.at_car_size = None;
        late.first_picture(true);
        late.run(500);
        assert_eq!((late.frames, late.did.len()), (6, 0));
        late.list();
        late.begin(true);
        late.settled();
        assert_eq!((late.at_car_size, late.did.last()), (Some(MAIN), Some(&"picture")), "a helper that comes late");

        let mut stuck = Pc::new(desktop(), &[(MAIN, 2560, 1440)], &[MAIN]);
        (stuck.at_car_size, stuck.helper) = (None, Helper::Gone);
        stuck.list();
        stuck.first_picture(true);
        assert!(stuck.settled() <= 200, "nothing changed: on with it");
        let mut odd = Pc::two(desktop());
        odd.controller = true;
        odd.arrive();
        odd.list();
        odd.newest = Some(Shown { at: 1, area: Area { x: 7, y: 7, w: 7, h: 7 } });
        odd.capture = None;
        odd.begin(true);
        odd.run(5100);
        odd.capture = Some(MAIN);
        assert!(odd.settled() <= 1100 && !odd.did.contains(&"new stream"), "a log nobody understands costs a wait, not the stream");
    }

    #[test]
    fn a_game_is_followed_only_when_the_car_asks_and_until_a_tap() {
        let game = || Pc::two(Showing::new(false, Pick::None, None, None)).started();
        let on = |pc: &mut Pc, id| {
            let todo = pc.showing.game_on(id, pc.now());
            pc.carry_out(todo);
            pc.showing.moving()
        };
        assert!(!on(&mut game(), SIDE), "the car didn't ask");
        let mut pc = Pc::two(desktop()).started();
        assert!(!pc.showing.follow() && !on(&mut pc, SIDE), "not the desktop");

        let mut pc = game();
        pc.showing.follow();
        assert!(!on(&mut pc, MAIN), "shown already");
        assert!(on(&mut pc, SIDE));
        pc.settled();
        assert_eq!((pc.capture, &pc.last()["why"], pc.at_car_size), (Some(SIDE), &json!("game"), Some(MAIN)), "a game fills its screen: not sized");
        assert!(!pc.did.contains(&"show"));
        assert!(!on(&mut pc, MAIN), "at most one move in 5 s");
        pc.run(5000);
        assert!(on(&mut pc, MAIN));
        pc.settled();
        pc.tap(SIDE);
        pc.settled();
        pc.run(6000);
        assert!(!on(&mut pc, MAIN), "the person chose");
    }

    #[test]
    fn a_change_the_car_can_see_is_told_once() {
        let mut pc = Pc::two(desktop()).started();
        pc.list();
        assert_eq!(pc.told.len(), 1);
        pc.own[1] = (SIDE, 1280, 720);
        pc.list();
        assert_eq!((pc.told.len(), &pc.last()["list"][1]["w"]), (2, &json!(1280)));
    }

    #[test]
    fn a_screen_that_goes_while_its_tap_waits_is_refused() {
        let mut pc = Pc::two(desktop()).started();
        pc.showing.quality = true;
        pc.tap(SIDE);
        pc.drop_screen(SIDE);
        pc.list();
        pc.showing.quality = false;
        pc.run(200);
        assert_eq!((&pc.last()["now"], pc.last()["list"].as_array().unwrap().len(), pc.did.len()), (&json!(MAIN), 1, 0));
        assert!(pc.told.iter().any(|told| told["failed"] == json!(SIDE)), "the tap that waited has its answer");
    }

    #[test]
    fn a_neighbour_that_goes_isnt_taken_for_a_switch() {
        let own = [(THIRD, 1920, 1080), (MAIN, 1920, 1080), (SIDE, 1920, 1080)];
        let mut pc = Pc::new(desktop(), &own, &[MAIN, SIDE, THIRD]);
        pc.at_car_size = None;
        let mut pc = pc.started();
        pc.drop_screen(THIRD);
        pc.list();
        assert_eq!(&pc.last()["now"], &json!(MAIN), "its old place is now the other one's");
        pc.restart();
        pc.run(500);
        assert_eq!((&pc.last()["now"], pc.did.len()), (&json!(MAIN), 0));
    }
}
