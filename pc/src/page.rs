//! The car's player for an app it opened (`open-app`): the app's page read and driven through the
//! DevTools pipe `crate::chrome` holds, for the car, through the service (`crate::pagepipe`).
//!
//! The car says `hello` once its stream plays; from then on the page's state (`page.js`) goes to it
//! while it listens: what changed, and the film's position about once a second while it plays. Its
//! commands are a fixed few (`Do`), each tried by rungs until one takes: the service's own player
//! (`site.js`: Netflix's, Peacock's), the video itself, then the keys a player answers to. Nothing
//! the car sends is run: no script, selector or address. `watch` lays the film over the page;
//! `back` leaves it by the ways a page offers (`Leave`), each given a moment to take. The probe's
//! measures (`crate::probe`) go on beside it. If any of it fails, Chrome and the stream go on as
//! before and the car keeps its mouse.

use std::{
    collections::BTreeSet,
    io::{PipeReader, PipeWriter, Write},
    sync::mpsc,
    time::{Duration, Instant},
};

use anyhow::{Result, bail};
use serde_json::{Map, Value, json};

use crate::{devtools::Live, probe};

const PAGE: &str = include_str!("page.js");
const SITE: &str = include_str!("site.js");
/// The page is looked at this often while the film is ours, and while the car shows the page: most
/// often while it has a video, so a film that starts there is the car's at once.
const WATCHING: Duration = Duration::from_millis(500);
const BROWSING: Duration = Duration::from_millis(1500);
const BROWSING_VIDEO: Duration = Duration::from_millis(250);
const TICK: Duration = Duration::from_millis(50);
/// A way out of the film is given this long to take before the next is tried.
const LEAVE_WAIT: Duration = Duration::from_millis(2500);
/// Commands past this many in a second are dropped: a storm of taps can't hold the page.
const COMMANDS_A_SECOND: u32 = 60;
/// What the car is told of the page, each checked (`field`).
const FIELDS: [&str; 16] = ["mode", "video", "film", "title", "sub", "pos", "dur", "live", "buf", "paused", "wait", "ended", "rate", "h", "can", "hung"];

/// One stream's page. Chrome quits when its pipe closes, so the end Chrome reads from stays open
/// here until Chrome has exited, whatever becomes of the rest.
pub struct Bridge {
    _to_chrome: PipeWriter,
    done: mpsc::Receiver<()>,
}

impl Bridge {
    /// Once Chrome has exited: waits at most `within` for the last lines.
    pub fn finish(self, within: Duration) {
        let _ = self.done.recv_timeout(within);
    }
}

pub fn start(url: &str, from_chrome: PipeReader, to_chrome: PipeWriter) -> Bridge {
    let app = probe::app_of(url);
    let (running, done) = mpsc::channel::<()>();
    match to_chrome.try_clone() {
        Ok(to) => {
            std::thread::spawn(move || {
                run(app, Live::new(from_chrome, to), &link(), probe::EVERY, &mut probe::tell);
                drop(running);
            });
        }
        Err(err) => probe::off(app, "pipe", &err.into()),
    }
    Bridge { _to_chrome: to_chrome, done }
}

/// The car, through the service: what it says, and a way to tell it.
pub struct Car {
    from: mpsc::Receiver<Value>,
    to: Box<dyn Fn(Value) + Send>,
}

impl Car {
    #[cfg(test)]
    pub fn none() -> Self {
        Self { from: mpsc::channel().1, to: Box::new(|_| {}) }
    }
}

/// The line to the service, made again whenever it goes (the service restarted), for as long as
/// the bridge runs. Lost, the bridge hears `{"car":"off"}`.
fn link() -> Car {
    use tokio::{
        io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader},
        net::windows::named_pipe::ClientOptions,
    };
    let (heard, from) = mpsc::channel();
    let (to, mut out) = tokio::sync::mpsc::unbounded_channel::<String>();
    std::thread::spawn(move || {
        let Ok(runtime) = tokio::runtime::Builder::new_current_thread().enable_all().build() else { return };
        runtime.block_on(async move {
            let mut warned = false;
            loop {
                let pipe = match ClientOptions::new().open(crate::pagepipe::PIPE) {
                    Ok(pipe) => pipe,
                    Err(err) => {
                        if !warned {
                            tracing::warn!("the car can't reach this page through Gigaplay's service: {err}");
                            warned = true;
                        }
                        tokio::select! {
                            _ = tokio::time::sleep(Duration::from_secs(2)) => continue,
                            line = out.recv() => if line.is_none() { return } else { continue },
                        }
                    }
                };
                let (read, mut write) = tokio::io::split(pipe);
                let mut read = BufReader::new(read);
                let reading = async {
                    let mut line = String::new();
                    loop {
                        line.clear();
                        match (&mut read).take(crate::pagepipe::LINE as u64 + 1).read_line(&mut line).await {
                            Ok(0) | Err(_) => return,
                            Ok(_) => {
                                if let Ok(message) = serde_json::from_str::<Value>(&line) {
                                    let _ = heard.send(message);
                                }
                            }
                        }
                    }
                };
                let writing = async {
                    while let Some(line) = out.recv().await {
                        if write.write_all(format!("{line}\n").as_bytes()).await.is_err() {
                            return false;
                        }
                    }
                    true
                };
                let ended = tokio::select! {
                    _ = reading => false,
                    ended = writing => ended,
                };
                if ended {
                    return;
                }
                let _ = heard.send(json!({ "car": "off" }));
            }
        });
    });
    Car { from, to: Box::new(move |state| drop(to.send(state.to_string()))) }
}

/// What the car may ask, and nothing else.
#[derive(Debug, Clone, Copy, PartialEq)]
enum Do {
    Hello,
    Watch,
    Browse,
    Play,
    Pause,
    Seek(f64),
    Skip(f64),
    Back,
    /// Our controls showing, their height at the stream's foot in its pixels (0: hidden).
    Controls(f64),
}

fn command(message: &Value) -> Option<Do> {
    if message["t"] != "page" {
        return None;
    }
    let number = |name: &str, fits: &dyn Fn(f64) -> bool| message[name].as_f64().filter(|x| x.is_finite() && fits(*x));
    Some(match message["do"].as_str()? {
        "hello" => Do::Hello,
        "mode" if message["to"] == "watch" => Do::Watch,
        "mode" if message["to"] == "browse" => Do::Browse,
        "play" => Do::Play,
        "pause" => Do::Pause,
        "seek" => Do::Seek(number("to", &|to| (0.0..=86_400.0).contains(&to))?),
        "skip" => Do::Skip(number("by", &|by| by != 0.0 && by.abs() <= 3600.0)?),
        "back" => Do::Back,
        "controls" => Do::Controls(if message["shown"] == true { number("foot", &|foot| (0.0..=4320.0).contains(&foot)).unwrap_or(0.0) } else { 0.0 }),
        _ => return None,
    })
}

/// A field of the page's state as the car gets it: only its kind of value, titles cut short.
fn field(name: &str, value: &Value) -> Value {
    let number = |per: f64| value.as_f64().filter(|x| x.is_finite() && *x >= 0.0).map_or(Value::Null, |x| json!((x * per).round() / per));
    match name {
        "mode" => json!(if value == "watch" { "watch" } else { "browse" }),
        "video" => json!(["preview", "ready"].into_iter().find(|kind| value == kind).unwrap_or("none")),
        "film" | "h" => json!(value.as_u64().unwrap_or(0).min(1 << 40)),
        "title" | "sub" => json!(value.as_str().unwrap_or_default().chars().take(120).collect::<String>()),
        "pos" | "dur" => number(10.0),
        "buf" => number(1.0),
        "rate" => number(100.0),
        "can" => json!({ "seek": value["seek"] == true }),
        _ => json!(value == true),
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum Leave {
    /// Netflix's own way back from a film, then its front page.
    Netflix,
    Browse,
    /// Back, if the address changed as the film started.
    History,
    Escape,
    /// Its player's own back or close key, pressed.
    Close,
    Pause,
}

const NETFLIX_WAY: [Leave; 4] = [Leave::Netflix, Leave::Browse, Leave::Escape, Leave::Pause];
const ANY_WAY: [Leave; 4] = [Leave::History, Leave::Escape, Leave::Close, Leave::Pause];

struct Leaving {
    way: &'static [Leave],
    next: usize,
    /// The film, and whether it was playing, when Back was pressed.
    film: Option<(Value, bool)>,
    since: Option<Instant>,
}

struct Tab {
    session: String,
    frame: Option<String>,
}

struct Page<'a> {
    app: &'static str,
    tab: Option<Tab>,
    to_car: &'a (dyn Fn(Value) + Send),
    listening: bool,
    watching: bool,
    due: Instant,
    sent: Map<String, Value>,
    t_at: Instant,
    foot: f64,
    leaving: Option<Leaving>,
    staged_at: Option<Instant>,
    second: (Instant, u32),
    /// For the log: a car said hello, the film was laid over the page (and filled the window), the
    /// rungs that took.
    heard: bool,
    stages: (u32, u32),
    rungs: BTreeSet<String>,
}

pub(crate) fn run<W: Write>(app: &'static str, mut chrome: Live<W>, car: &Car, every: Duration, tell: &mut dyn FnMut(&str)) {
    let session = match probe::attach(&mut chrome, probe::PAGE_WITHIN) {
        Ok(session) => session,
        Err(_) => return tell(&format!("app={app} pipe=off why=page")),
    };
    let mut measure = probe::Measure::new(app, &session);
    tell(&measure.line(false));
    let mut page = Page::new(app, session, car.to.as_ref());
    let mut measure_due = Instant::now();
    loop {
        while let Ok(message) = car.from.try_recv() {
            page.heard(&mut chrome, &message);
        }
        if Instant::now() >= measure_due {
            if page.tab.is_none()
                && let Ok(session) = probe::attach(&mut chrome, Duration::ZERO)
            {
                measure.page(&session);
                page.tab = Some(Tab { session, frame: None });
            }
            measure.look(&mut chrome, tell);
            measure_due = Instant::now() + every;
        }
        if page.listening && Instant::now() >= page.due {
            page.look(&mut chrome);
        }
        match chrome.event(TICK) {
            Ok(Some(event)) => {
                if event["method"] == "Target.detachedFromTarget" && page.tab.as_ref().is_some_and(|tab| event["params"]["sessionId"] == tab.session.as_str()) {
                    page.tab = None;
                }
                measure.heard(&mut chrome, &event);
            }
            Ok(None) => {}
            Err(_) => break,
        }
    }
    tell(&measure.line(true));
    if page.heard {
        tell(&page.line());
    }
}

impl<'a> Page<'a> {
    fn new(app: &'static str, session: String, to_car: &'a (dyn Fn(Value) + Send)) -> Self {
        let now = Instant::now();
        Self {
            app,
            tab: Some(Tab { session, frame: None }),
            to_car,
            listening: false,
            watching: false,
            due: now,
            sent: Map::new(),
            t_at: now,
            foot: 0.0,
            leaving: None,
            staged_at: None,
            second: (now, 0),
            heard: false,
            stages: (0, 0),
            rungs: BTreeSet::new(),
        }
    }

    /// Its own player, where the service has one we know.
    fn site(&self) -> bool {
        matches!(self.app, "netflix" | "peacock")
    }

    fn line(&self) -> String {
        let rungs = if self.rungs.is_empty() { "-".to_string() } else { self.rungs.iter().cloned().collect::<Vec<_>>().join(",") };
        format!("app={} page=on watched={} filled={} rungs={rungs}", self.app, self.stages.0, self.stages.1)
    }

    fn heard<W: Write>(&mut self, chrome: &mut Live<W>, message: &Value) {
        if message["car"] == "off" {
            self.listening = false;
            return;
        }
        let Some(what) = command(message) else { return };
        let now = Instant::now();
        if now.duration_since(self.second.0) >= Duration::from_secs(1) {
            self.second = (now, 0);
        }
        self.second.1 += 1;
        if self.second.1 > COMMANDS_A_SECOND {
            return;
        }
        self.due = now + Duration::from_millis(200);
        match what {
            Do::Hello => {
                (self.listening, self.heard) = (true, true);
                self.sent.clear();
                (self.to_car)(json!({ "v": 1, "on": true }));
                self.due = now;
            }
            Do::Watch => {
                self.watching = true;
                self.leaving = None;
                self.stage(chrome, true);
            }
            Do::Browse => {
                self.watching = false;
                self.stage(chrome, false);
            }
            Do::Play | Do::Pause => self.play(chrome, what == Do::Play),
            Do::Seek(to) => self.seek(chrome, "seek", to),
            Do::Skip(by) => self.seek(chrome, "skip", by),
            Do::Back => {
                self.watching = false;
                self.stage(chrome, false);
                let way: &'static [Leave] = if self.app == "netflix" { &NETFLIX_WAY } else { &ANY_WAY };
                self.leaving = Some(Leaving { way, next: 0, film: None, since: None });
                self.due = now;
            }
            Do::Controls(foot) => {
                self.foot = foot;
                if self.watching {
                    let _ = self.page(chrome, "lift", json!(foot));
                }
            }
        }
    }

    /// `page.js`, in the page's own world of ours.
    fn page<W: Write>(&mut self, chrome: &mut Live<W>, verb: &str, arg: Value) -> Result<Value> {
        let Some(tab) = self.tab.as_mut() else { bail!("no page") };
        if tab.frame.is_none() {
            let tree: Value = chrome.call(Some(&tab.session), "Page.getFrameTree", json!({}))?;
            tab.frame = tree["frameTree"]["frame"]["id"].as_str().map(str::to_string);
        }
        let world: Value = chrome
            .call(Some(&tab.session), "Page.createIsolatedWorld", json!({ "frameId": tab.frame, "worldName": "gigaplay" }))
            .inspect_err(|_| tab.frame = None)?;
        let expression = format!("({PAGE})({}, {arg})", json!(verb));
        let params = json!({ "expression": expression, "contextId": world["executionContextId"], "returnByValue": true, "silent": true, "awaitPromise": true });
        evaluated(chrome.call(Some(&tab.session), "Runtime.evaluate", params)?)
    }

    /// `site.js`, in the page's own world: only on the services it knows.
    fn own<W: Write>(&mut self, chrome: &mut Live<W>, verb: &str, arg: Value) -> Result<Value> {
        let Some(tab) = self.tab.as_ref().filter(|_| self.site()) else { bail!("no player of its own") };
        let expression = format!("({SITE})({}, {}, {arg})", json!(self.app), json!(verb));
        evaluated(chrome.call(Some(&tab.session), "Runtime.evaluate", json!({ "expression": expression, "returnByValue": true, "silent": true }))?)
    }

    fn press<W: Write>(&mut self, chrome: &mut Live<W>, key: Key) {
        let Some(tab) = self.tab.as_ref() else { return };
        let (name, code, vk) = key.names();
        for kind in ["keyDown", "keyUp"] {
            let mut params = json!({ "type": kind, "key": name, "code": code, "windowsVirtualKeyCode": vk, "nativeVirtualKeyCode": vk });
            if kind == "keyDown" && key == Key::Space {
                params["text"] = json!(" ");
            }
            let _ = chrome.call::<Value>(Some(&tab.session), "Input.dispatchKeyEvent", params);
        }
    }

    fn click<W: Write>(&mut self, chrome: &mut Live<W>, x: f64, y: f64) {
        let Some(tab) = self.tab.as_ref() else { return };
        for kind in ["mouseMoved", "mousePressed", "mouseReleased"] {
            let params = json!({ "type": kind, "x": x, "y": y, "button": "left", "clickCount": 1 });
            let _ = chrome.call::<Value>(Some(&tab.session), "Input.dispatchMouseEvent", params);
        }
    }

    fn took(&mut self, what: &str, rung: &str) {
        self.rungs.insert(format!("{what}.{rung}"));
    }

    fn stage<W: Write>(&mut self, chrome: &mut Live<W>, on: bool) {
        self.staged_at = Some(Instant::now());
        let filled = self.page(chrome, "stage", json!(on)).is_ok_and(|filled| filled == true);
        if on {
            self.stages.0 += 1;
            self.stages.1 += u32::from(filled);
            if self.foot > 0.0 {
                let _ = self.page(chrome, "lift", json!(self.foot));
            }
        }
    }

    /// Play or pause: its own player, the video (never Netflix's: its page errors), then Space when
    /// that would change it.
    fn play<W: Write>(&mut self, chrome: &mut Live<W>, on: bool) {
        let verb = if on { "play" } else { "pause" };
        if self.own(chrome, verb, Value::Null).is_ok_and(|done| done == true) {
            return self.took(verb, "site");
        }
        if self.app != "netflix" && self.page(chrome, verb, Value::Null).is_ok_and(|done| done == true) {
            return self.took(verb, "video");
        }
        if self.page(chrome, "state", Value::Null).is_ok_and(|state| state["paused"] == on) {
            self.press(chrome, Key::Space);
            self.took(verb, "keys");
        }
    }

    /// `seek` to a second, or `skip` by some: its own player, the video, then its arrow keys, ten
    /// seconds a press.
    fn seek<W: Write>(&mut self, chrome: &mut Live<W>, verb: &str, x: f64) {
        if self.own(chrome, verb, json!(x)).is_ok_and(|done| done == true) {
            return self.took(verb, "site");
        }
        if self.app != "netflix" && self.page(chrome, verb, json!(x)).is_ok_and(|done| done == true) {
            return self.took(verb, "video");
        }
        let by = match verb {
            "skip" => x,
            _ => match self.page(chrome, "state", Value::Null).ok().and_then(|state| state["pos"].as_f64()) {
                Some(t) => x - t,
                None => return,
            },
        };
        let presses = (by / 10.0).round().clamp(-30.0, 30.0) as i32;
        for _ in 0..presses.abs() {
            self.press(chrome, if presses > 0 { Key::Right } else { Key::Left });
        }
        if presses != 0 {
            self.took(verb, "keys");
        }
    }

    fn look<W: Write>(&mut self, chrome: &mut Live<W>) {
        let mut state = match self.page(chrome, "state", Value::Null) {
            Ok(state) if state.is_object() => state,
            other => {
                if other.is_err_and(|err| err.to_string().ends_with("no answer")) && self.sent.get("hung") != Some(&json!(true)) {
                    self.tell(json!({ "hung": true }));
                }
                self.due = Instant::now() + BROWSING;
                return;
            }
        };
        if let Ok(own) = self.own(chrome, "state", Value::Null)
            && own["t"].as_f64().is_some()
        {
            state["pos"] = own["t"].clone();
            state["dur"] = own["dur"].clone();
            state["can"] = json!({ "seek": true });
        }
        let none = state["video"] == "none";
        if self.watching && !none && state["_staged"] == 0 && self.staged_at.is_none_or(|at| at.elapsed() >= Duration::from_secs(1)) {
            self.stage(chrome, true);
        }
        if self.leaving.is_some() {
            self.leave(chrome, &state);
        }
        state["mode"] = json!(if self.watching { "watch" } else { "browse" });
        state["hung"] = json!(false);
        if let Some(changes) = self.changes(&state, Instant::now()) {
            (self.to_car)(changes);
        }
        self.due = Instant::now() + self.again(&state);
    }

    fn again(&self, state: &Value) -> Duration {
        if self.watching || self.leaving.is_some() {
            WATCHING
        } else if state["_videos"].as_u64().is_some_and(|n| n > 0) {
            BROWSING_VIDEO
        } else {
            BROWSING
        }
    }

    fn tell(&mut self, changes: Value) {
        let mut message = json!({ "v": 1 });
        for (name, value) in changes.as_object().into_iter().flatten() {
            let value = field(name, value);
            self.sent.insert(name.clone(), value.clone());
            message[name] = value;
        }
        (self.to_car)(message);
    }

    /// What the car hasn't heard: every field that changed; the position when anything else did,
    /// once a second while the film plays, and when it jumped.
    fn changes(&mut self, state: &Value, now: Instant) -> Option<Value> {
        let mut out = Map::new();
        for name in FIELDS.into_iter().filter(|name| *name != "pos") {
            let value = field(name, &state[name]);
            if self.sent.get(name) != Some(&value) {
                self.sent.insert(name.into(), value.clone());
                out.insert(name.into(), value);
            }
        }
        let t = field("pos", &state["pos"]);
        let was = self.sent.get("pos").and_then(Value::as_f64);
        let playing = state["paused"] == false && state["wait"] == false;
        let rate = if playing { state["rate"].as_f64().unwrap_or(1.0) } else { 0.0 };
        let expected = was.map(|was| was + now.duration_since(self.t_at).as_secs_f64() * rate);
        let jumped = match (t.as_f64(), expected) {
            (Some(t), Some(expected)) => (t - expected).abs() > 2.0,
            _ => true,
        };
        if self.sent.get("pos") != Some(&t) && (!out.is_empty() || !playing || jumped || now.duration_since(self.t_at) >= Duration::from_millis(900)) {
            self.sent.insert("pos".into(), t.clone());
            self.t_at = now;
            out.insert("pos".into(), t);
        }
        (!out.is_empty()).then(|| {
            out.insert("v".into(), json!(1));
            Value::Object(out)
        })
    }

    /// Back, while the film is ours: each way out until the film is gone, or stops when it was
    /// playing.
    fn leave<W: Write>(&mut self, chrome: &mut Live<W>, state: &Value) {
        let Some(leaving) = self.leaving.as_mut() else { return };
        let (film, playing) = leaving.film.get_or_insert_with(|| (state["film"].clone(), state["paused"] == false)).clone();
        let gone = state["video"] == "none" || state["film"] != film || (playing && state["paused"] == true);
        if gone || leaving.since.is_some_and(|at| at.elapsed() < LEAVE_WAIT) {
            if gone {
                if let Some(rung) = leaving.next.checked_sub(1).and_then(|last| leaving.way.get(last)) {
                    let rung = format!("{rung:?}").to_lowercase();
                    self.took("back", &rung);
                }
                self.leaving = None;
            }
            return;
        }
        loop {
            let Some(leaving) = self.leaving.as_mut() else { return };
            let Some(&rung) = leaving.way.get(leaving.next) else {
                self.leaving = None;
                return;
            };
            leaving.next += 1;
            leaving.since = Some(Instant::now());
            let did = match rung {
                Leave::Netflix => self.page(chrome, "leave", json!("netflix")).is_ok_and(|did| did == true),
                Leave::Browse => self.page(chrome, "leave", json!("browse")).is_ok_and(|did| did == true),
                Leave::History => self.page(chrome, "leave", json!("history")).is_ok_and(|did| did == true),
                Leave::Escape => {
                    self.press(chrome, Key::Escape);
                    true
                }
                Leave::Close => match self.page(chrome, "leave", json!("close")).ok().and_then(|at| Some((at[0].as_f64()?, at[1].as_f64()?))) {
                    Some((x, y)) => {
                        self.click(chrome, x, y);
                        true
                    }
                    None => false,
                },
                Leave::Pause => {
                    if playing {
                        self.play(chrome, false);
                    }
                    playing
                }
            };
            if did {
                return;
            }
        }
    }
}

#[derive(Clone, Copy, PartialEq)]
enum Key {
    Space,
    Left,
    Right,
    Escape,
}

impl Key {
    /// Its name, code and Windows key number, as Chrome's DevTools take a key.
    fn names(self) -> (&'static str, &'static str, u32) {
        match self {
            Key::Space => (" ", "Space", 32),
            Key::Left => ("ArrowLeft", "ArrowLeft", 37),
            Key::Right => ("ArrowRight", "ArrowRight", 39),
            Key::Escape => ("Escape", "Escape", 27),
        }
    }
}

fn evaluated(evaluated: Value) -> Result<Value> {
    if evaluated.get("exceptionDetails").is_some() {
        bail!("the page's script failed");
    }
    Ok(evaluated["result"]["value"].clone())
}

#[cfg(test)]
mod tests {
    use std::{
        io::{BufRead, BufReader},
        sync::{Arc, Mutex},
    };

    use super::*;

    #[test]
    fn the_car_asks_only_what_the_page_knows() {
        let page = |more: Value| {
            let mut message = json!({ "t": "page", "v": 1 });
            message.as_object_mut().unwrap().extend(more.as_object().unwrap().clone());
            command(&message)
        };
        assert_eq!(page(json!({ "do": "hello", "zoom": 1.6 })), Some(Do::Hello));
        assert_eq!(page(json!({ "do": "mode", "to": "watch" })), Some(Do::Watch));
        assert_eq!(page(json!({ "do": "mode", "to": "browse" })), Some(Do::Browse));
        assert_eq!(page(json!({ "do": "seek", "to": 600 })), Some(Do::Seek(600.0)));
        assert_eq!(page(json!({ "do": "skip", "by": -30 })), Some(Do::Skip(-30.0)));
        assert_eq!(page(json!({ "do": "controls", "shown": true, "foot": 128.5 })), Some(Do::Controls(128.5)));
        assert_eq!(page(json!({ "do": "controls", "shown": false, "foot": 128.5 })), Some(Do::Controls(0.0)));
        assert_eq!(page(json!({ "do": "back" })), Some(Do::Back));
        for not in [
            json!({ "do": "seek", "to": -1 }),
            json!({ "do": "seek", "to": "60" }),
            json!({ "do": "seek" }),
            json!({ "do": "skip", "by": 0 }),
            json!({ "do": "skip", "by": 1e9 }),
            json!({ "do": "mode", "to": "kiosk" }),
            json!({ "do": "eval", "js": "alert(1)" }),
            json!({ "do": "navigate", "url": "https://example.com/" }),
            json!({ "do": "press", "selector": "#x" }),
        ] {
            assert_eq!(page(not.clone()), None, "{not}");
        }
        assert_eq!(command(&json!({ "t": "stop", "do": "play" })), None, "not a page message");
    }

    #[test]
    fn the_car_gets_each_field_only_as_its_kind() {
        assert_eq!(field("title", &json!("x".repeat(400))), json!("x".repeat(120)));
        assert_eq!(field("title", &json!({ "a": 1 })), json!(""));
        assert_eq!(field("video", &json!("<b>ready</b>")), json!("none"));
        assert_eq!(field("video", &json!("ready")), json!("ready"));
        assert_eq!(field("mode", &json!("watch")), json!("watch"));
        assert_eq!(field("mode", &json!("anything")), json!("browse"));
        assert_eq!(field("pos", &json!(61.4499)), json!(61.4));
        assert_eq!(field("pos", &json!(-3)), Value::Null);
        assert_eq!(field("buf", &json!(95.7)), json!(96.0));
        assert_eq!(field("dur", &Value::Null), Value::Null);
        assert_eq!(field("paused", &json!("yes")), json!(false));
        assert_eq!(field("can", &json!({ "seek": true, "eval": "x" })), json!({ "seek": true }));
        assert_eq!(field("film", &json!(-1)), json!(0));
    }

    fn film(t: f64) -> Value {
        json!({ "video": "ready", "film": 3, "title": "A Film", "sub": "S1 · E2", "pos": t, "dur": 2700.0, "live": false, "buf": 400.0,
            "paused": false, "wait": false, "ended": false, "rate": 1, "h": 720, "can": { "seek": true }, "mode": "browse", "hung": false, "_videos": 1 })
    }

    /// A page with a video element, but no film yet (its film still loading, or none at all).
    fn no_film(videos: u64) -> Value {
        json!({ "video": "none", "film": 0, "_staged": 0, "_videos": videos })
    }

    #[test]
    fn a_page_with_a_video_is_looked_at_most_often() {
        let to_car = |_: Value| {};
        let mut page = Page::new("other", "S1".into(), &to_car);
        assert_eq!(page.again(&no_film(0)), BROWSING);
        assert_eq!(page.again(&json!(null)), BROWSING, "no answer");
        assert_eq!(page.again(&no_film(2)), BROWSING_VIDEO, "a film may start");
        assert_eq!(page.again(&film(61.0)), BROWSING_VIDEO, "a film the car may take");
        page.watching = true;
        assert_eq!(page.again(&no_film(2)), WATCHING, "the film is ours");
        page.watching = false;
        page.leaving = Some(Leaving { way: &ANY_WAY, next: 0, film: None, since: None });
        assert_eq!(page.again(&no_film(0)), WATCHING, "leaving it");
    }

    #[test]
    fn the_car_hears_what_changed_and_the_position_once_a_second() {
        let to_car = |_: Value| {};
        let mut page = Page::new("other", "S1".into(), &to_car);
        let start = Instant::now();
        let all = page.changes(&film(61.0), start).unwrap();
        assert_eq!(all.as_object().unwrap().len(), FIELDS.len() + 1, "everything, the first time: {all}");
        assert_eq!(page.changes(&film(61.5), start + Duration::from_millis(500)), None, "the car moves its clock itself");
        assert_eq!(page.changes(&film(62.0), start + Duration::from_millis(1000)).unwrap(), json!({ "v": 1, "pos": 62.0 }));
        assert_eq!(page.changes(&film(300.0), start + Duration::from_millis(1200)).unwrap(), json!({ "v": 1, "pos": 300.0 }), "it jumped");
        let mut paused = film(300.4);
        paused["paused"] = json!(true);
        assert_eq!(page.changes(&paused, start + Duration::from_millis(1300)).unwrap(), json!({ "v": 1, "paused": true, "pos": 300.4 }));
        assert_eq!(page.changes(&paused, start + Duration::from_millis(5000)), None);
    }

    /// Chrome on the other end of real pipes: each call answered by `answer` and kept; `close`
    /// closes Chrome's side.
    struct Chrome {
        calls: Arc<Mutex<Vec<Value>>>,
        writes: Arc<Mutex<Option<PipeWriter>>>,
    }

    impl Chrome {
        fn close(&self) {
            self.writes.lock().unwrap().take();
        }

        fn calls(&self) -> Vec<Value> {
            self.calls.lock().unwrap().clone()
        }

        /// The verbs `page.js` (or with `site`, `site.js`) was run with, and their arguments.
        fn ran(&self, site: bool) -> Vec<(String, Value)> {
            self.calls().iter().filter_map(|call| ran(call, site)).collect()
        }
    }

    fn ran(call: &Value, site: bool) -> Option<(String, Value)> {
        let expression = call["params"]["expression"].as_str()?;
        let script = if site { SITE } else { PAGE };
        let args = expression.strip_prefix(&format!("({script})("))?.strip_suffix(')')?;
        let args: Vec<Value> = serde_json::from_str(&format!("[{args}]")).ok()?;
        let mut args = args.into_iter().skip(usize::from(site));
        Some((args.next()?.as_str()?.to_string(), args.next()?))
    }

    fn chrome(answer: impl Fn(&Value) -> Value + Send + 'static) -> (Live<PipeWriter>, Chrome) {
        let (from_chrome, chrome_writes) = std::io::pipe().unwrap();
        let (chrome_reads, to_chrome) = std::io::pipe().unwrap();
        let calls = Arc::new(Mutex::new(Vec::new()));
        let writes = Arc::new(Mutex::new(Some(chrome_writes)));
        let (kept, out) = (calls.clone(), writes.clone());
        std::thread::spawn(move || {
            let mut from = BufReader::new(chrome_reads);
            loop {
                let mut message = Vec::new();
                if from.read_until(0, &mut message).unwrap_or(0) == 0 {
                    return;
                }
                message.pop();
                let call: Value = serde_json::from_slice(&message).unwrap();
                let result = answer(&call);
                let mut reply = json!({ "id": call["id"], "result": result });
                if let Some(session) = call.get("sessionId") {
                    reply["sessionId"] = session.clone();
                }
                kept.lock().unwrap().push(call);
                // (a page that hangs: no answer at all)
                if result == "hangs" {
                    continue;
                }
                if let Some(out) = out.lock().unwrap().as_mut() {
                    let _ = out.write_all(&[serde_json::to_vec(&reply).unwrap(), vec![0]].concat());
                }
            }
        });
        (Live::new(from_chrome, to_chrome), Chrome { calls, writes })
    }

    /// A page with a film: `state` what `page.js` says of it, `own` what Netflix's player says.
    fn page_with(state: Arc<Mutex<Value>>, own: Value, leave: &'static str) -> impl Fn(&Value) -> Value + Send + 'static {
        move |call| match call["method"].as_str().unwrap() {
            "Target.getTargets" => json!({ "targetInfos": [{ "targetId": "T1", "type": "page" }] }),
            "Target.attachToTarget" => json!({ "sessionId": "S1" }),
            "Page.getFrameTree" => json!({ "frameTree": { "frame": { "id": "F1" } } }),
            "Page.createIsolatedWorld" => json!({ "executionContextId": 7 }),
            "Runtime.evaluate" => {
                let value = match (ran(call, false), ran(call, true)) {
                    (Some((verb, _)), _) if verb == "state" => state.lock().unwrap().clone(),
                    (Some((verb, arg)), _) if verb == "leave" => json!(arg == leave),
                    (Some(_), _) => json!(true),
                    (_, Some((verb, _))) if verb == "state" => own.clone(),
                    (_, Some(_)) => json!(!own.is_null()),
                    _ => json!({ "vw": 1280, "vh": 960, "videos": [] }),
                };
                json!({ "result": { "type": "object", "value": value } })
            }
            _ => json!({}),
        }
    }

    struct Running {
        say: mpsc::Sender<Value>,
        heard: Arc<Mutex<Vec<Value>>>,
        told: std::thread::JoinHandle<Vec<String>>,
    }

    fn bridge(app: &'static str, live: Live<PipeWriter>) -> Running {
        let (say, from) = mpsc::channel();
        let heard = Arc::new(Mutex::new(Vec::new()));
        let kept = heard.clone();
        let car = Car { from, to: Box::new(move |message| kept.lock().unwrap().push(message)) };
        let told = std::thread::spawn(move || {
            let mut told = Vec::new();
            run(app, live, &car, Duration::from_secs(60), &mut |line| told.push(line.to_string()));
            told
        });
        Running { say, heard, told }
    }

    fn settle() {
        std::thread::sleep(Duration::from_millis(400));
    }

    #[test]
    fn the_car_drives_the_film_by_its_verbs_alone() {
        let state = Arc::new(Mutex::new(film(61.0)));
        let (live, chrome) = chrome(page_with(state.clone(), Value::Null, "history"));
        let car = bridge("primevideo", live);
        let say = |more: Value| {
            let mut message = json!({ "t": "page", "v": 1 });
            message.as_object_mut().unwrap().extend(more.as_object().unwrap().clone());
            car.say.send(message).unwrap();
        };
        settle();
        assert!(car.heard.lock().unwrap().is_empty(), "nothing before the car says hello");
        say(json!({ "do": "hello" }));
        settle();
        {
            let heard = car.heard.lock().unwrap();
            assert_eq!(heard[0], json!({ "v": 1, "on": true }));
            assert_eq!((heard[1]["title"].as_str(), heard[1]["pos"].as_f64(), heard[1]["mode"].as_str()), (Some("A Film"), Some(61.0), Some("browse")));
        }
        say(json!({ "do": "mode", "to": "watch" }));
        say(json!({ "do": "seek", "to": 600 }));
        say(json!({ "do": "skip", "by": -10 }));
        say(json!({ "do": "pause" }));
        say(json!({ "do": "controls", "shown": true, "foot": 120 }));
        say(json!({ "do": "eval", "js": "alert(1)" }));
        say(json!({ "do": "seek", "to": "document.cookie" }));
        settle();
        assert!(car.heard.lock().unwrap().iter().any(|m| m["mode"] == "watch"), "the car hears the film is ours");

        say(json!({ "do": "back" }));
        settle();
        state.lock().unwrap()["video"] = json!("none");
        std::thread::sleep(Duration::from_millis(700));
        chrome.close();
        let told = car.told.join().unwrap();

        let verbs: Vec<(String, Value)> = chrome.ran(false).into_iter().filter(|(verb, _)| verb != "state").collect();
        assert_eq!(
            verbs,
            [
                ("stage".to_string(), json!(true)),
                ("seek".into(), json!(600.0)),
                ("skip".into(), json!(-10.0)),
                ("pause".into(), Value::Null),
                ("lift".into(), json!(120.0)),
                ("stage".into(), json!(false)),
                ("leave".into(), json!("history")),
            ]
        );
        assert!(chrome.ran(true).is_empty(), "Prime Video has no player of its own here");
        let calls = chrome.calls();
        assert!(!calls.iter().any(|call| call.to_string().contains("alert(1)") || call.to_string().contains("document.cookie")));
        assert!(calls.iter().all(|call| call["params"].get("userGesture").is_none()));
        let last = told.last().unwrap();
        assert_eq!(last, "app=primevideo page=on watched=1 filled=1 rungs=back.history,pause.video,seek.video,skip.video");
        assert!(told.iter().all(|line| crate::local::plain(line)));
    }

    #[test]
    fn netflix_is_driven_by_its_own_player_and_never_its_video() {
        let state = Arc::new(Mutex::new(film(61.0)));
        let (live, chrome) = chrome(page_with(state.clone(), json!({ "t": 1234.5, "dur": 3000 }), "netflix"));
        let car = bridge("netflix", live);
        for message in [json!({ "do": "hello" }), json!({ "do": "seek", "to": 600 }), json!({ "do": "skip", "by": 30 }), json!({ "do": "play" })] {
            car.say
                .send(json!({ "t": "page", "v": 1 }).as_object().unwrap().clone().into_iter().chain(message.as_object().unwrap().clone()).collect())
                .unwrap();
        }
        settle();
        state.lock().unwrap()["paused"] = json!(true);
        car.say.send(json!({ "t": "page", "do": "back" })).unwrap();
        settle();
        state.lock().unwrap()["film"] = json!(4);
        std::thread::sleep(Duration::from_millis(700));
        chrome.close();
        let told = car.told.join().unwrap();

        let own: Vec<(String, Value)> = chrome.ran(true).into_iter().filter(|(verb, _)| verb != "state").collect();
        assert_eq!(own, [("seek".to_string(), json!(600.0)), ("skip".into(), json!(30.0)), ("play".into(), Value::Null)]);
        let page: Vec<String> = chrome.ran(false).into_iter().map(|(verb, _)| verb).filter(|verb| verb != "state").collect();
        assert_eq!(page, ["stage", "leave"], "never its video");
        let first = car.heard.lock().unwrap()[1].clone();
        assert_eq!((first["pos"].as_f64(), first["dur"].as_f64()), (Some(1234.5), Some(3000.0)), "its own clock");
        assert_eq!(told.last().unwrap(), "app=netflix page=on watched=0 filled=0 rungs=back.netflix,play.site,seek.site,skip.site");
    }

    #[test]
    fn a_way_out_that_doesnt_take_gives_way_to_the_next() {
        let state = Arc::new(Mutex::new(film(61.0)));
        let (live, chrome) = chrome(page_with(state.clone(), Value::Null, ""));
        let car = bridge("other", live);
        car.say.send(json!({ "t": "page", "do": "hello" })).unwrap();
        car.say.send(json!({ "t": "page", "do": "back" })).unwrap();
        std::thread::sleep(Duration::from_millis(1000));
        let escaped = chrome.calls().iter().any(|call| call["method"] == "Input.dispatchKeyEvent" && call["params"]["key"] == "Escape");
        state.lock().unwrap()["paused"] = json!(true);
        std::thread::sleep(Duration::from_millis(700));
        chrome.close();
        let told = car.told.join().unwrap();
        assert!(escaped, "history had nothing to go back to, so Escape");
        assert_eq!(told.last().unwrap(), "app=other page=on watched=0 filled=0 rungs=back.escape");
    }

    #[test]
    fn a_page_that_hangs_is_told_once_and_its_answer_again_clears_it() {
        let hung = Arc::new(Mutex::new(true));
        let answers = page_with(Arc::new(Mutex::new(film(61.0))), Value::Null, "");
        let hangs = hung.clone();
        let (live, chrome) = chrome(move |call| match ran(call, false) {
            Some((verb, _)) if verb == "state" && *hangs.lock().unwrap() => json!("hangs"),
            _ => answers(call),
        });
        let car = bridge("other", live);
        car.say.send(json!({ "t": "page", "do": "hello" })).unwrap();
        std::thread::sleep(Duration::from_millis(8500));
        *hung.lock().unwrap() = false;
        std::thread::sleep(Duration::from_millis(2500));
        chrome.close();
        car.told.join().unwrap();
        let heard = car.heard.lock().unwrap().clone();
        let told: Vec<&Value> = heard.iter().filter(|m| m.get("hung").is_some()).collect();
        assert_eq!(told.len(), 2, "{heard:?}");
        assert_eq!((&told[0]["hung"], &told[1]["hung"], told[1]["title"].as_str()), (&json!(true), &json!(false), Some("A Film")));
    }

    #[test]
    fn a_film_that_starts_is_told_on_the_first_look() {
        let state = Arc::new(Mutex::new(no_film(1)));
        let (live, chrome) = chrome(page_with(state.clone(), Value::Null, ""));
        let car = bridge("other", live);
        car.say.send(json!({ "t": "page", "do": "hello" })).unwrap();
        settle();
        *state.lock().unwrap() = film(61.0);
        let started = Instant::now();
        let told = (0..60).find_map(|_| {
            std::thread::sleep(Duration::from_millis(25));
            car.heard.lock().unwrap().iter().any(|m| m["video"] == "ready").then(|| started.elapsed())
        });
        chrome.close();
        car.told.join().unwrap();
        assert!(told.is_some_and(|after| after < Duration::from_millis(700)), "{told:?}");
    }

    #[test]
    fn a_storm_of_commands_is_cut_at_sixty_a_second() {
        let to_car = |_: Value| {};
        let mut page = Page::new("other", "S1".into(), &to_car);
        page.tab = None;
        let (mut live, _chrome) = chrome(|_| json!({}));
        for _ in 0..100 {
            page.heard(&mut live, &json!({ "t": "page", "do": "controls", "shown": false }));
        }
        assert_eq!(page.second.1, 100);
        page.heard(&mut live, &json!({ "t": "page", "do": "controls", "shown": true, "foot": 50 }));
        assert_eq!(page.foot, 0.0, "dropped");
    }

    /// A service's page: its front page, then at 3 s a film's address and, a few seconds of it
    /// recorded here, its film of 15 minutes, its title in Media Session, its captions box and close
    /// key; back from the film's address, the film is gone. On it, a player of Netflix's kind.
    const SERVICE: &str = r#"<body style="margin:0;background:#222">
<div id="player" style="position:relative;width:1100px;height:619px;transform:translateZ(0)"></div>
<script>
const canvas = Object.assign(document.createElement("canvas"), { width: 320, height: 180 });
const paint = canvas.getContext("2d");
setInterval(() => { paint.fillStyle = "rgb(" + ((Date.now() / 10) & 255) + ",90,160)"; paint.fillRect(0, 0, 320, 180); }, 40);
const film = document.createElement("video");
film.style.cssText = "width:100%;height:100%";
setTimeout(() => {
  history.pushState({}, "", "/watch/1");
  player.innerHTML = '<div class="player-timedtext" style="position:absolute;left:0;right:0;bottom:12px;text-align:center"><span>Words</span></div><button aria-label="Close">X</button>';
  player.prepend(film);
  const recorder = new MediaRecorder(canvas.captureStream(25), { mimeType: "video/webm;codecs=vp8" });
  const parts = [];
  recorder.ondataavailable = (e) => parts.push(e.data) && parts.reduce((n, p) => n + p.size, 0) > 8000 && recorder.state === "recording" && recorder.stop();
  recorder.onstop = async () => {
    const media = new MediaSource();
    film.src = URL.createObjectURL(media);
    await new Promise((done) => media.addEventListener("sourceopen", done, { once: true }));
    const buffer = media.addSourceBuffer("video/webm;codecs=vp8");
    buffer.appendBuffer(await new Blob(parts).arrayBuffer());
    await new Promise((done) => buffer.addEventListener("updateend", done, { once: true }));
    media.duration = 900;
    navigator.mediaSession.metadata = new MediaMetadata({ title: "Test Film", artist: "S1 · E2" });
    film.play();
  };
  recorder.start(250);
  setTimeout(() => recorder.state === "recording" && recorder.stop(), 15000);
}, 3000);
addEventListener("popstate", () => film.remove());
const own = { getCurrentTime: () => film.currentTime * 1000, getDuration: () => 900000, play: () => film.play(), pause: () => film.pause(), seek: (ms) => (film.currentTime = ms / 1000) };
const videoPlayer = { getAllPlayerSessionIds: () => ["watch-1"], getVideoPlayerBySessionId: () => own };
window.netflix = { appContext: { state: { playerApp: { getAPI: () => ({ videoPlayer }) } } } };
</script>"#;

    /// `page.js` and `site.js` in a real Chrome with a window, driving `SERVICE` as the car would,
    /// once as any app and once as Netflix. By hand:
    /// `cargo test drives_a_service_in_chrome -- --ignored --nocapture` (`--do-not-de-elevate`: see
    /// `crate::probe`'s Chrome test; a window under others is drawn and timed as one in view, so
    /// its film loads and records).
    #[test]
    #[ignore]
    fn drives_a_service_in_chrome() {
        use std::io::Read;

        let server = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let port = server.local_addr().unwrap().port();
        std::thread::spawn(move || {
            for mut stream in server.incoming().flatten() {
                std::thread::spawn(move || {
                    let _ = stream.read(&mut [0; 4096]);
                    let _ = write!(
                        stream,
                        "HTTP/1.1 200 OK\r\nContent-Type: text/html; charset=utf-8\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{SERVICE}",
                        SERVICE.len()
                    );
                });
            }
        });
        for (app, own) in [("other", "video"), ("netflix", "site")] {
            let profile = std::env::temp_dir().join(format!("gigaplay-page-{}-{app}", std::process::id()));
            let chrome = crate::chrome::find().expect("Chrome");
            let (mut child, from_chrome, to_chrome) = crate::chrome::spawn_piped(&chrome, |reads, writes| {
                let flags = [
                    "--no-first-run",
                    "--no-default-browser-check",
                    "--disable-gpu",
                    "--disable-background-networking",
                    "--do-not-de-elevate",
                    "--window-size=1280,960",
                    "--disable-backgrounding-occluded-windows",
                    "--disable-renderer-backgrounding",
                ];
                let mut args: Vec<String> = flags.map(String::from).to_vec();
                args.extend([
                    format!("--user-data-dir={}", profile.display()),
                    "--autoplay-policy=no-user-gesture-required".into(),
                    "--remote-debugging-pipe".into(),
                    format!("--remote-debugging-io-pipes={reads},{writes}"),
                    format!("--app=http://127.0.0.1:{port}/"),
                ]);
                args
            })
            .unwrap();
            let car = bridge(app, Live::new(from_chrome, to_chrome.try_clone().unwrap()));
            let say = |what: Value| {
                let mut message = what;
                message["t"] = json!("page");
                car.say.send(message).unwrap();
                std::thread::sleep(Duration::from_millis(1200));
            };
            let now = |name: &str| car.heard.lock().unwrap().iter().rev().find_map(|m| m.get(name).cloned()).unwrap_or(Value::Null);
            std::thread::sleep(Duration::from_secs(1));
            say(json!({ "do": "hello" }));
            let ready = (0..90).any(|_| {
                std::thread::sleep(Duration::from_millis(500));
                now("video") == "ready" && now("paused") == false
            });
            assert!(ready, "{app}: the film plays: {:?}", car.heard.lock().unwrap());
            assert_eq!((now("title"), now("sub"), now("dur"), now("live")), (json!("Test Film"), json!("S1 · E2"), json!(900.0), json!(false)), "{app}");
            say(json!({ "do": "mode", "to": "watch" }));
            assert_eq!(now("mode"), "watch", "{app}");
            say(json!({ "do": "seek", "to": 600 }));
            assert!(now("pos").as_f64().is_some_and(|t| (599.0..603.0).contains(&t)), "{app}: {}", now("pos"));
            say(json!({ "do": "skip", "by": -10 }));
            assert!(now("pos").as_f64().is_some_and(|t| (589.0..593.0).contains(&t)), "{app}: {}", now("pos"));
            say(json!({ "do": "controls", "shown": true, "foot": 200 }));
            say(json!({ "do": "pause" }));
            assert_eq!(now("paused"), true, "{app}");
            say(json!({ "do": "play" }));
            assert_eq!(now("paused"), false, "{app}");
            say(json!({ "do": "back" }));
            std::thread::sleep(Duration::from_secs(1));
            assert_eq!((now("video"), now("mode")), (json!("none"), json!("browse")), "{app}");

            crate::win::each_window(|window| {
                if crate::win::window_process(window) == child.id() {
                    unsafe { windows_sys::Win32::UI::WindowsAndMessaging::PostMessageW(window, windows_sys::Win32::UI::WindowsAndMessaging::WM_CLOSE, 0, 0) };
                }
                true
            });
            let closed = (0..200).any(|_| {
                std::thread::sleep(Duration::from_millis(100));
                child.try_wait().unwrap().is_some()
            });
            let _ = child.kill();
            drop(to_chrome);
            let told = car.told.join().unwrap();
            for _ in 0..20 {
                if std::fs::remove_dir_all(&profile).is_ok() {
                    break;
                }
                std::thread::sleep(Duration::from_millis(250));
            }
            println!("{}", told.join("\n"));
            assert!(closed);
            let back = if app == "netflix" { "netflix" } else { "history" };
            assert_eq!(told.last().unwrap(), &format!("app={app} page=on watched=1 filled=1 rungs=back.{back},pause.{own},play.{own},seek.{own},skip.{own}"));
        }
    }
}
