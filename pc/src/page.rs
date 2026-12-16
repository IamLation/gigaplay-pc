//! The car's player for an app it opened (`open-app`): the app's page read and driven through the
//! DevTools pipe `crate::chrome` holds, for the car, through the service (`crate::pagepipe`).
//!
//! The car says `hello` once its stream plays; from then on the page's state (`page.js`) goes to it
//! while it listens: what changed, and the film's position about once a second while it plays. Its
//! commands are a fixed few (`Do`); nothing the car sends is run: no script, selector or address.
//! Each verb on the film is a ladder of rungs, each checked on the page before the next is tried:
//! the service's own player (`site.js`), the video itself, then the keys a player answers to; the
//! rung that took goes first next time. `watch` lays the film over the page; `back` leaves it by the
//! ways a page offers (`Leave`). While the car shows the page, the page is laid out at the car's
//! size as a touch screen's (`layout`) and the windows it opens are followed; the car types into its
//! fields, goes back through its history and home to the address the app opened. The probe's
//! measures (`crate::probe`) go on beside it. If any of it fails, Chrome and the stream go on as
//! before and the car keeps its touch.

use std::{
    collections::{BTreeMap, HashMap},
    io::{PipeReader, PipeWriter, Write},
    panic::{AssertUnwindSafe, catch_unwind},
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
/// While a rung is checked.
const TRYING: Duration = Duration::from_millis(250);
/// After a finger leaves the page, looked at twice: a field it focused opens the car's keyboard.
const TOUCHED: [Duration; 2] = [Duration::from_millis(250), Duration::from_millis(800)];
const TICK: Duration = Duration::from_millis(50);
/// A way out of the film is given this long to take before the next is tried.
const LEAVE_WAIT: Duration = Duration::from_millis(2500);
/// Commands past this many in a second are dropped: a storm of taps can't hold the page.
const COMMANDS_A_SECOND: u32 = 60;
/// What the car is told of the page, each checked (`field`).
const FIELDS: [&str; 22] = [
    "mode", "video", "film", "title", "sub", "art", "pos", "dur", "live", "buf", "paused", "wait", "ended", "rate", "h", "can", "cc", "focus", "focusn",
    "back", "laid", "hung",
];
/// What the car may ask beyond the film.
const HAS: [&str; 4] = ["layout", "nav", "text", "cc"];
/// The text fields the car types into.
const KINDS: [&str; 7] = ["text", "search", "email", "url", "tel", "number", "password"];
/// The most the car types, or takes back, at once.
const TEXT: usize = 500;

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

/// The app `open-app` opened.
pub(crate) struct Opened {
    pub app: &'static str,
    /// Its address: Home goes there, and nowhere else.
    pub home: String,
    /// Chrome's window, the screen the car's picture is: its size in pixels, and its dots per inch.
    pub screen: Box<dyn Fn() -> Option<(u32, u32, u32)> + Send>,
}

pub fn start(url: &str, pid: u32, from_chrome: PipeReader, to_chrome: PipeWriter) -> Bridge {
    let app = probe::app_of(url);
    let opened = Opened { app, home: url.to_string(), screen: Box::new(move || crate::win::largest_window(pid).map(|(_, w, h, dpi)| (w, h, dpi))) };
    let (running, done) = mpsc::channel::<()>();
    match to_chrome.try_clone() {
        Ok(to) => {
            std::thread::spawn(move || {
                let mut chrome = Live::new(from_chrome, to);
                let car = link();
                if catch_unwind(AssertUnwindSafe(|| run(&opened, &mut chrome, &car, probe::EVERY, &mut probe::tell))).is_err() {
                    drop(car);
                    probe::tell(&format!("app={app} page=failed"));
                    release(&mut chrome);
                }
                drop(running);
            });
        }
        Err(err) => probe::off(app, "pipe", &err.into()),
    }
    Bridge { _to_chrome: to_chrome, done }
}

/// After the bridge failed: each page as Chrome would show it without us (its overrides go with
/// our session).
fn release<W: Write>(chrome: &mut Live<W>) {
    let Ok(targets) = chrome.call::<Value>(None, "Target.getTargets", json!({})) else { return };
    for target in targets["targetInfos"].as_array().into_iter().flatten().filter(|t| t["type"] == "page" && t["attached"] == true) {
        let _ = chrome.call::<Value>(None, "Target.detachFromTarget", json!({ "targetId": target["targetId"] }));
    }
}

/// The car, through the service: what it says, and a way to tell it.
pub struct Car {
    from: mpsc::Receiver<Value>,
    to: Box<dyn Fn(Value) + Send>,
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

/// The page's room in the car, in the page's own pixels: `w`×`h` while the car shows the page (the
/// screen's top left), `fw`×`fh` the whole screen.
#[derive(Debug, Clone, Copy, PartialEq)]
struct Layout {
    w: u32,
    h: u32,
    fw: u32,
    fh: u32,
}

/// What the car may ask, and nothing else.
#[derive(Debug, Clone, PartialEq)]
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
    Layout(Layout),
    Previous,
    Home,
    /// Backspaces, then the text typed.
    Text(u32, String),
    Key(Key),
    /// A finger left the page.
    Look,
    /// A caption track of the film's, or none.
    Cc(Option<String>),
}

fn command(message: &Value) -> Option<Do> {
    if message["t"] != "page" {
        return None;
    }
    let number = |name: &str, fits: &dyn Fn(f64) -> bool| message[name].as_f64().filter(|x| x.is_finite() && fits(*x));
    let size = |name: &str| message[name].as_u64().filter(|n| (100..=4000).contains(n)).map(|n| n as u32);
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
        "layout" => {
            let layout = Layout { w: size("w")?, h: size("h")?, fw: size("fw")?, fh: size("fh")? };
            (layout.w <= layout.fw && layout.h <= layout.fh).then_some(Do::Layout(layout))?
        }
        "previous" => Do::Previous,
        "home" => Do::Home,
        "text" => {
            let s = message["s"].as_str().unwrap_or_default();
            let back = message["back"].as_u64().unwrap_or(0);
            if s.chars().count() > TEXT || back > TEXT as u64 || (s.is_empty() && back == 0) {
                return None;
            }
            Do::Text(back as u32, s.to_string())
        }
        "key" => Do::Key(Key::named(message["key"].as_str()?)?),
        "look" => Do::Look,
        "cc" => match &message["id"] {
            Value::Null => Do::Cc(None),
            Value::String(id) if id.len() <= 200 => Do::Cc(Some(id.clone())),
            _ => return None,
        },
        _ => return None,
    })
}

/// A field of the page's state as the car gets it: only its kind of value, titles cut short.
fn field(name: &str, value: &Value) -> Value {
    let number = |per: f64| value.as_f64().filter(|x| x.is_finite() && *x >= 0.0).map_or(Value::Null, |x| json!((x * per).round() / per));
    match name {
        "mode" => json!(if value == "watch" { "watch" } else { "browse" }),
        "video" => json!(["preview", "ready"].into_iter().find(|kind| value == kind).unwrap_or("none")),
        "film" | "h" | "focusn" => json!(value.as_u64().unwrap_or(0).min(1 << 40)),
        "title" | "sub" => json!(words(value, 120)),
        "art" => json!(
            value
                .as_str()
                .filter(|art| art.starts_with("https://") && art.len() <= 500 && !art.contains(|c: char| c.is_whitespace() || c.is_control() || c == '"'))
                .unwrap_or_default()
        ),
        "pos" | "dur" => number(10.0),
        "buf" => number(1.0),
        "rate" => number(100.0),
        "can" => json!({ "seek": value["seek"] == true }),
        "focus" => json!(KINDS.into_iter().find(|kind| value == kind)),
        "cc" => {
            let id = |id: &Value| id.as_str().filter(|id| !id.is_empty() && id.len() <= 200).map(str::to_string);
            let list: Vec<Value> = value["list"]
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(|track| Some(json!({ "id": id(&track["id"])?, "label": words(&track["label"], 40) })))
                .take(16)
                .collect();
            if list.is_empty() {
                return Value::Null;
            }
            let on = id(&value["on"]).filter(|on| list.iter().any(|track| track["id"] == on.as_str()));
            json!({ "on": on, "list": list })
        }
        _ => json!(value == true),
    }
}

fn words(value: &Value, most: usize) -> String {
    value.as_str().unwrap_or_default().chars().take(most).collect()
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
    since: Instant,
}

/// One way a verb is done on the film.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Rung {
    Site,
    Video,
    Keys,
}

impl Rung {
    fn name(self) -> &'static str {
        match self {
            Rung::Site => "site",
            Rung::Video => "video",
            Rung::Keys => "keys",
        }
    }
}

/// What a verb asked of the film, checked on the page.
#[derive(Clone, Debug, PartialEq)]
enum Want {
    Paused(bool),
    At(f64),
    Cc(Option<String>),
}

impl Want {
    /// Its family: the rung that took for one goes first for all.
    fn family(&self) -> &'static str {
        match self {
            Want::Paused(_) => "play",
            Want::At(_) => "seek",
            Want::Cc(_) => "cc",
        }
    }

    /// How long a rung is given to show on the page.
    fn wait(&self) -> Duration {
        match self {
            Want::Paused(_) => Duration::from_millis(800),
            Want::At(_) => Duration::from_secs(2),
            Want::Cc(_) => Duration::from_millis(1500),
        }
    }

    fn reached(&self, state: &Value) -> bool {
        match self {
            Want::Paused(paused) => state["paused"] == *paused,
            Want::At(to) => state["pos"].as_f64().is_some_and(|pos| (pos - to).abs() <= 8.0),
            Want::Cc(id) => state["cc"]["on"] == json!(id),
        }
    }
}

struct Trying {
    verb: &'static str,
    want: Want,
    rungs: Vec<Rung>,
    next: usize,
    since: Instant,
}

/// A page Chrome shows: the app's, or one of the windows it opened.
struct Tab {
    target: String,
    session: String,
    frame: Option<String>,
}

impl Tab {
    fn new(target: String, session: String) -> Self {
        Self { target, session, frame: None }
    }
}

struct Page<'a> {
    opened: &'a Opened,
    /// The app's page, then the windows it opened, the newest last: the car's.
    tabs: Vec<Tab>,
    to_car: &'a (dyn Fn(Value) + Send),
    listening: bool,
    watching: bool,
    due: Instant,
    /// A second look asked for, after a finger left the page.
    looks: Option<Instant>,
    sent: Map<String, Value>,
    t_at: Instant,
    foot: f64,
    leaving: Option<Leaving>,
    trying: Option<Trying>,
    /// Per family of verbs, the rung that took last.
    kept: HashMap<&'static str, Rung>,
    staged_at: Option<Instant>,
    second: (Instant, u32),
    layout: Option<Layout>,
    /// The page is laid out at the car's size.
    laid: bool,
    /// For the log: a car said hello, the film was laid over the page (and filled the window),
    /// how many times each rung and each of the page's own steps took.
    heard: bool,
    stages: (u32, u32),
    counts: BTreeMap<String, u32>,
}

pub(crate) fn run<W: Write>(opened: &Opened, chrome: &mut Live<W>, car: &Car, every: Duration, tell: &mut dyn FnMut(&str)) {
    let app = opened.app;
    let (target, session) = match probe::attach(chrome, probe::PAGE_WITHIN) {
        Ok(attached) => attached,
        Err(_) => return tell(&format!("app={app} pipe=off why=page")),
    };
    let _ = chrome.call::<Value>(None, "Target.setDiscoverTargets", json!({ "discover": true }));
    let mut measure = probe::Measure::new(app, &session);
    tell(&measure.line(false));
    let mut page = Page::new(opened, Tab::new(target, session), car.to.as_ref());
    let mut measure_due = Instant::now();
    loop {
        while let Ok(message) = car.from.try_recv() {
            page.heard(chrome, &message);
        }
        if Instant::now() >= measure_due {
            if page.tabs.is_empty()
                && let Ok((target, session)) = probe::attach(chrome, Duration::ZERO)
            {
                measure.page(&session);
                page.tabs.push(Tab::new(target, session));
                page.fit(chrome);
            }
            measure.look(chrome, tell);
            measure_due = Instant::now() + every;
        }
        if page.listening && Instant::now() >= page.due {
            page.look(chrome);
        }
        match chrome.event(TICK) {
            Ok(Some(event)) => {
                page.event(chrome, &event);
                measure.heard(chrome, &event);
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
    fn new(opened: &'a Opened, tab: Tab, to_car: &'a (dyn Fn(Value) + Send)) -> Self {
        let now = Instant::now();
        Self {
            opened,
            tabs: vec![tab],
            to_car,
            listening: false,
            watching: false,
            due: now,
            looks: None,
            sent: Map::new(),
            t_at: now,
            foot: 0.0,
            leaving: None,
            trying: None,
            kept: HashMap::new(),
            staged_at: None,
            second: (now, 0),
            layout: None,
            laid: false,
            heard: false,
            stages: (0, 0),
            counts: BTreeMap::new(),
        }
    }

    /// Its own player, where the service has one we know.
    fn site(&self) -> bool {
        matches!(self.opened.app, "netflix" | "peacock" | "disneyplus" | "hulu")
    }

    fn line(&self) -> String {
        let did =
            if self.counts.is_empty() { "-".to_string() } else { self.counts.iter().map(|(what, n)| format!("{what}.{n}")).collect::<Vec<_>>().join(",") };
        format!("app={} page=on watched={} filled={} rungs={did}", self.opened.app, self.stages.0, self.stages.1)
    }

    fn count(&mut self, what: &str) {
        *self.counts.entry(what.to_string()).or_default() += 1;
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
                (self.to_car)(json!({ "v": 1, "on": true, "has": HAS }));
                self.due = now;
            }
            Do::Watch => {
                self.watching = true;
                self.leaving = None;
                self.fit(chrome);
                self.stage(chrome, true);
            }
            Do::Browse => {
                self.watching = false;
                self.stage(chrome, false);
                self.fit(chrome);
            }
            Do::Play => self.ask(chrome, "play", Want::Paused(false)),
            Do::Pause => self.ask(chrome, "pause", Want::Paused(true)),
            Do::Seek(to) => self.ask(chrome, "seek", Want::At(to)),
            Do::Skip(by) => {
                if let Some(pos) = self.read(chrome).ok().and_then(|state| state["pos"].as_f64()) {
                    self.ask(chrome, "skip", Want::At((pos + by).max(0.0)));
                }
            }
            Do::Back => {
                self.watching = false;
                self.stage(chrome, false);
                self.fit(chrome);
                let way: &'static [Leave] = if self.opened.app == "netflix" { &NETFLIX_WAY } else { &ANY_WAY };
                self.leaving = Some(Leaving { way, next: 0, film: None, since: now });
                self.due = now;
            }
            Do::Controls(foot) => {
                self.foot = foot;
                if self.watching {
                    let _ = self.page(chrome, "lift", json!(foot));
                }
            }
            Do::Layout(layout) => {
                self.layout = Some(layout);
                self.fit(chrome);
                self.count(if self.laid || self.watching { "layout.on" } else { "layout.off" });
                self.due = now;
            }
            Do::Previous => self.previous(chrome),
            Do::Home => self.home(chrome),
            Do::Text(back, s) => {
                self.text(chrome, back, &s);
                self.count("text");
            }
            Do::Key(key) => {
                self.press(chrome, key);
                self.count("key");
                self.touched(now);
            }
            Do::Look => self.touched(now),
            Do::Cc(id) => {
                let listed = self.sent.get("cc").and_then(|cc| cc["list"].as_array()).is_some_and(|list| list.iter().any(|track| track["id"] == json!(id)));
                if id.is_none() || listed {
                    self.ask(chrome, "cc", Want::Cc(id));
                }
            }
        }
    }

    fn touched(&mut self, now: Instant) {
        self.due = now + TOUCHED[0];
        self.looks = Some(now + TOUCHED[1]);
    }

    /// `page.js`, in a world of ours in the page Chrome shows at `at`.
    fn script<W: Write>(&mut self, chrome: &mut Live<W>, at: usize, verb: &str, arg: Value) -> Result<Value> {
        let Some(tab) = self.tabs.get_mut(at) else { bail!("no page") };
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

    /// `page.js` in the page the car is shown.
    fn page<W: Write>(&mut self, chrome: &mut Live<W>, verb: &str, arg: Value) -> Result<Value> {
        let Some(at) = self.tabs.len().checked_sub(1) else { bail!("no page") };
        self.script(chrome, at, verb, arg)
    }

    /// `site.js`, in the page's own world: only on the services it knows.
    fn own<W: Write>(&mut self, chrome: &mut Live<W>, verb: &str, arg: Value) -> Result<Value> {
        let Some(tab) = self.tabs.last().filter(|_| self.site()) else { bail!("no player of its own") };
        let expression = format!("({SITE})({}, {}, {arg})", json!(self.opened.app), json!(verb));
        evaluated(chrome.call(Some(&tab.session), "Runtime.evaluate", json!({ "expression": expression, "returnByValue": true, "silent": true }))?)
    }

    fn session(&self) -> Option<String> {
        self.tabs.last().map(|tab| tab.session.clone())
    }

    fn press<W: Write>(&self, chrome: &mut Live<W>, key: Key) {
        let Some(session) = self.session() else { return };
        let (name, code, vk, text) = key.names();
        for kind in [if text.is_empty() { "rawKeyDown" } else { "keyDown" }, "keyUp"] {
            let mut params = json!({ "type": kind, "key": name, "code": code, "windowsVirtualKeyCode": vk, "nativeVirtualKeyCode": vk });
            if kind == "keyDown" {
                params["text"] = json!(text);
            }
            let _ = chrome.call::<Value>(Some(&session), "Input.dispatchKeyEvent", params);
        }
    }

    fn click<W: Write>(&self, chrome: &mut Live<W>, x: f64, y: f64) {
        let Some(session) = self.session() else { return };
        for kind in ["mouseMoved", "mousePressed", "mouseReleased"] {
            let params = json!({ "type": kind, "x": x, "y": y, "button": "left", "clickCount": 1 });
            let _ = chrome.call::<Value>(Some(&session), "Input.dispatchMouseEvent", params);
        }
    }

    /// Into the field with the focus: Backspaces, then the text as a keyboard's input method gives
    /// it, whatever its characters.
    fn text<W: Write>(&self, chrome: &mut Live<W>, back: u32, s: &str) {
        let Some(session) = self.session() else { return };
        for _ in 0..back {
            self.press(chrome, Key::Backspace);
        }
        if !s.is_empty() {
            let _ = chrome.call::<Value>(Some(&session), "Input.insertText", json!({ "text": s }));
        }
    }

    /// The page laid out for the car: while it shows the page, at its size in the screen's top
    /// left, as a touch screen's; while the film is ours, the whole screen at the same scale. Drawn
    /// that much larger, in the window as it is (without `scale` the page shows at its own size in
    /// the window's corner, and the screen's touches land as if it filled it).
    fn fit<W: Write>(&mut self, chrome: &mut Live<W>) {
        let Some(layout) = self.layout else { return };
        let Some((pixels, points)) = (self.opened.screen)().and_then(|screen| scale(layout, screen)) else {
            self.laid = false;
            return;
        };
        let (width, height) = if self.watching { (layout.fw, layout.fh) } else { (layout.w, layout.h) };
        let metrics = json!({ "width": width, "height": height, "deviceScaleFactor": pixels, "scale": points, "dontSetVisibleSize": true, "mobile": false });
        let mut laid = !self.tabs.is_empty();
        for tab in &self.tabs {
            let session = Some(tab.session.as_str());
            laid &= chrome.call::<Value>(session, "Emulation.setDeviceMetricsOverride", metrics.clone()).is_ok();
            let _ = chrome.call::<Value>(session, "Emulation.setTouchEmulationEnabled", json!({ "enabled": true, "maxTouchPoints": 2 }));
            let _ = chrome.call::<Value>(session, "Emulation.setScrollbarsHidden", json!({ "hidden": true }));
        }
        self.laid = laid && !self.watching;
    }

    fn stage<W: Write>(&mut self, chrome: &mut Live<W>, on: bool) {
        self.staged_at = Some(Instant::now());
        if !on {
            for at in 0..self.tabs.len() {
                let _ = self.script(chrome, at, "stage", json!(false));
            }
            return;
        }
        let filled = self.page(chrome, "stage", json!(true)).is_ok_and(|filled| filled == true);
        self.stages.0 += 1;
        self.stages.1 += u32::from(filled);
        if self.foot > 0.0 {
            let _ = self.page(chrome, "lift", json!(self.foot));
        }
    }

    /// A verb on the film, by its rungs: the one that took last first.
    fn ask<W: Write>(&mut self, chrome: &mut Live<W>, verb: &'static str, want: Want) {
        let mut rungs = match want {
            Want::Cc(_) => vec![Rung::Site, Rung::Video],
            _ if self.opened.app == "netflix" => vec![Rung::Site, Rung::Keys],
            _ => vec![Rung::Site, Rung::Video, Rung::Keys],
        };
        if !self.site() {
            rungs.retain(|rung| *rung != Rung::Site);
        }
        if let Some(kept) = self.kept.get(want.family())
            && let Some(at) = rungs.iter().position(|rung| rung == kept)
        {
            let kept = rungs.remove(at);
            rungs.insert(0, kept);
        }
        self.trying = Some(Trying { verb, want, rungs, next: 0, since: Instant::now() });
        self.climb(chrome);
    }

    /// The next rung that can be tried; none left, the verb didn't take.
    fn climb<W: Write>(&mut self, chrome: &mut Live<W>) {
        loop {
            let Some(trying) = self.trying.as_mut() else { return };
            let Some(&rung) = trying.rungs.get(trying.next) else {
                let (verb, family) = (trying.verb, trying.want.family());
                self.trying = None;
                self.kept.remove(family);
                return self.count(&format!("{verb}.none"));
            };
            trying.next += 1;
            trying.since = Instant::now();
            let want = trying.want.clone();
            if self.rung(chrome, &want, rung) {
                self.due = self.due.min(Instant::now() + TRYING);
                return;
            }
        }
    }

    /// One rung: whether it could be tried here.
    fn rung<W: Write>(&mut self, chrome: &mut Live<W>, want: &Want, rung: Rung) -> bool {
        let (verb, arg) = match want {
            Want::Paused(true) => ("pause", Value::Null),
            Want::Paused(false) => ("play", Value::Null),
            Want::At(to) => ("seek", json!(to)),
            Want::Cc(id) => ("cc", json!(id)),
        };
        match rung {
            Rung::Site => self.own(chrome, verb, arg).is_ok_and(|done| done == true),
            Rung::Video => self.page(chrome, verb, arg).is_ok_and(|done| !done.is_null()),
            Rung::Keys => {
                let Ok(state) = self.read(chrome) else { return false };
                match want {
                    Want::Paused(paused) => {
                        if state["paused"] != *paused {
                            self.press(chrome, Key::Space);
                        }
                        true
                    }
                    Want::At(to) => {
                        let Some(pos) = state["pos"].as_f64() else { return false };
                        let presses = ((to - pos) / 10.0).round().clamp(-30.0, 30.0) as i32;
                        for _ in 0..presses.abs() {
                            self.press(chrome, if presses > 0 { Key::Right } else { Key::Left });
                        }
                        true
                    }
                    Want::Cc(_) => false,
                }
            }
        }
    }

    /// The verb being tried, against the page: taken, or the next rung once this one had its time.
    fn check<W: Write>(&mut self, chrome: &mut Live<W>, state: &Value) {
        let Some(trying) = self.trying.as_ref() else { return };
        if trying.want.reached(state) {
            let (verb, family, rung) = (trying.verb, trying.want.family(), trying.rungs[trying.next - 1]);
            self.trying = None;
            self.kept.insert(family, rung);
            return self.count(&format!("{verb}.{}", rung.name()));
        }
        if trying.since.elapsed() >= trying.want.wait() {
            self.climb(chrome);
        }
    }

    /// The page's state, with its own player's clock and captions where it has them.
    fn read<W: Write>(&mut self, chrome: &mut Live<W>) -> Result<Value> {
        let mut state = self.page(chrome, "state", Value::Null)?;
        if !state.is_object() {
            bail!("no state");
        }
        if let Ok(own) = self.own(chrome, "state", Value::Null)
            && own["t"].as_f64().is_some()
        {
            state["pos"] = own["t"].clone();
            state["dur"] = own["dur"].clone();
            state["can"] = json!({ "seek": true });
            if let Some(cc) = own.get("cc") {
                state["cc"] = cc.clone();
            }
        }
        Ok(state)
    }

    fn look<W: Write>(&mut self, chrome: &mut Live<W>) {
        let mut state = match self.read(chrome) {
            Ok(state) => state,
            Err(err) => {
                if err.to_string().ends_with("no answer") && self.sent.get("hung") != Some(&json!(true)) {
                    self.count("hung");
                    self.tell(json!({ "hung": true }));
                }
                self.due = Instant::now() + BROWSING;
                return;
            }
        };
        let none = state["video"] == "none";
        if self.watching && !none && state["_staged"] == 0 && self.staged_at.is_none_or(|at| at.elapsed() >= Duration::from_secs(1)) {
            self.stage(chrome, true);
        }
        if self.leaving.is_some() {
            self.leave(chrome, &state);
        }
        if self.trying.is_some() {
            self.check(chrome, &state);
        }
        state["back"] = json!(!self.watching && self.can_go_back(chrome));
        state["laid"] = json!(self.laid);
        state["mode"] = json!(if self.watching { "watch" } else { "browse" });
        state["hung"] = json!(false);
        let now = Instant::now();
        if let Some(changes) = self.changes(&state, now) {
            (self.to_car)(changes);
        }
        self.due = now + self.again(&state);
        if let Some(at) = self.looks {
            if at > now {
                self.due = self.due.min(at);
            } else {
                self.looks = None;
            }
        }
    }

    fn again(&self, state: &Value) -> Duration {
        if self.trying.is_some() {
            TRYING
        } else if self.watching || self.leaving.is_some() {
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

    /// The page the car is shown: where it is in its history, and its entries.
    fn history<W: Write>(&self, chrome: &mut Live<W>) -> Option<(usize, Vec<Value>)> {
        let history: Value = chrome.call(Some(&self.session()?), "Page.getNavigationHistory", json!({})).ok()?;
        Some((history["currentIndex"].as_u64()? as usize, history["entries"].as_array()?.clone()))
    }

    fn can_go_back<W: Write>(&self, chrome: &mut Live<W>) -> bool {
        self.tabs.len() > 1 || self.history(chrome).is_some_and(|(at, _)| at > 0)
    }

    /// The page before this one; from a window's first page, the window closed.
    fn previous<W: Write>(&mut self, chrome: &mut Live<W>) {
        match self.history(chrome) {
            Some((at, entries)) if at > 0 => {
                let entry = json!({ "entryId": entries[at - 1]["id"] });
                if chrome.call::<Value>(self.session().as_deref(), "Page.navigateToHistoryEntry", entry).is_ok() {
                    self.count("previous.history");
                }
            }
            _ if self.tabs.len() > 1 => {
                if let Some(tab) = self.tabs.pop() {
                    let _ = chrome.call::<Value>(None, "Target.closeTarget", json!({ "targetId": tab.target }));
                    self.shown(chrome);
                    self.count("previous.close");
                }
            }
            _ => {}
        }
        self.touched(Instant::now());
    }

    /// The address the app opened, in its own page, the windows it opened closed.
    fn home<W: Write>(&mut self, chrome: &mut Live<W>) {
        while self.tabs.len() > 1 {
            if let Some(tab) = self.tabs.pop() {
                let _ = chrome.call::<Value>(None, "Target.closeTarget", json!({ "targetId": tab.target }));
            }
        }
        self.shown(chrome);
        if chrome.call::<Value>(self.session().as_deref(), "Page.navigate", json!({ "url": self.opened.home })).is_ok() {
            self.count("home");
        }
        self.touched(Instant::now());
    }

    /// The page the car is shown, brought to the front.
    fn shown<W: Write>(&mut self, chrome: &mut Live<W>) {
        if let Some(tab) = self.tabs.last() {
            let _ = chrome.call::<Value>(None, "Target.activateTarget", json!({ "targetId": tab.target }));
        }
        self.due = Instant::now();
    }

    /// Chrome's own news of its pages: a window the page opened is followed (full screen, laid out
    /// as the page is), one closed or gone is let go, one that crashed counted.
    fn event<W: Write>(&mut self, chrome: &mut Live<W>, event: &Value) {
        let params = &event["params"];
        let ours = |tab: &Tab, target: &Value| *target == tab.target.as_str();
        match event["method"].as_str().unwrap_or_default() {
            "Target.targetCreated" => {
                let info = &params["targetInfo"];
                let Some(target) = info["targetId"].as_str().filter(|_| info["type"] == "page" && !self.tabs.is_empty()) else { return };
                if self.tabs.iter().any(|tab| tab.target == target) {
                    return;
                }
                let attached = chrome.call::<Value>(None, "Target.attachToTarget", json!({ "targetId": target, "flatten": true }));
                let Some(session) = attached.ok().and_then(|attached| attached["sessionId"].as_str().map(str::to_string)) else { return };
                self.tabs.push(Tab::new(target.to_string(), session));
                if let Ok(window) = chrome.call::<Value>(None, "Browser.getWindowForTarget", json!({ "targetId": target })) {
                    let _ = chrome.call::<Value>(
                        None,
                        "Browser.setWindowBounds",
                        json!({ "windowId": window["windowId"], "bounds": { "windowState": "fullscreen" } }),
                    );
                }
                self.fit(chrome);
                self.shown(chrome);
                self.count("popup");
            }
            "Target.targetDestroyed" | "Target.detachedFromTarget" => {
                let Some(at) = self.tabs.iter().position(|tab| ours(tab, &params["targetId"]) || params["sessionId"] == tab.session.as_str()) else { return };
                self.tabs.remove(at);
                if at == self.tabs.len() {
                    self.shown(chrome);
                }
            }
            "Target.targetCrashed" => {
                if let Some(tab) = self.tabs.iter_mut().find(|tab| ours(tab, &params["targetId"])) {
                    tab.frame = None;
                    self.count("crash");
                }
            }
            _ => {}
        }
    }

    /// Back, while the film is ours: each way out until the film is gone, or stops when it was
    /// playing.
    fn leave<W: Write>(&mut self, chrome: &mut Live<W>, state: &Value) {
        let Some(leaving) = self.leaving.as_mut() else { return };
        let (film, playing) = leaving.film.get_or_insert_with(|| (state["film"].clone(), state["paused"] == false)).clone();
        let gone = state["video"] == "none" || state["film"] != film || (playing && state["paused"] == true);
        if gone || (leaving.next > 0 && leaving.since.elapsed() < LEAVE_WAIT) {
            if gone {
                if let Some(rung) = leaving.next.checked_sub(1).and_then(|last| leaving.way.get(last)) {
                    let rung = format!("back.{rung:?}").to_lowercase();
                    self.count(&rung);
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
            leaving.since = Instant::now();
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
                        self.rung(chrome, &Want::Paused(true), if self.opened.app == "netflix" { Rung::Site } else { Rung::Video });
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

/// The screen's pixels per one of the page's, and the window's points (its pixels at 100%) per one:
/// the same across and down, or the car's picture isn't the screen as the car lays it out.
fn scale(layout: Layout, (width, height, dpi): (u32, u32, u32)) -> Option<(f64, f64)> {
    let (across, down) = (f64::from(width) / f64::from(layout.fw), f64::from(height) / f64::from(layout.fh));
    (across > 0.0 && (across - down).abs() <= across * 0.05).then(|| (across, across * 96.0 / f64::from(dpi)))
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum Key {
    Space,
    Left,
    Right,
    Up,
    Down,
    Escape,
    Enter,
    Backspace,
    Tab,
}

impl Key {
    const ALL: [Key; 9] = [Key::Space, Key::Left, Key::Right, Key::Up, Key::Down, Key::Escape, Key::Enter, Key::Backspace, Key::Tab];

    /// By its code, as a browser names it.
    fn named(code: &str) -> Option<Key> {
        Key::ALL.into_iter().find(|key| key.names().1 == code)
    }

    /// Its name, code, Windows key number and what it types, as Chrome's DevTools take a key.
    fn names(self) -> (&'static str, &'static str, u32, &'static str) {
        match self {
            Key::Space => (" ", "Space", 32, " "),
            Key::Left => ("ArrowLeft", "ArrowLeft", 37, ""),
            Key::Right => ("ArrowRight", "ArrowRight", 39, ""),
            Key::Up => ("ArrowUp", "ArrowUp", 38, ""),
            Key::Down => ("ArrowDown", "ArrowDown", 40, ""),
            Key::Escape => ("Escape", "Escape", 27, ""),
            Key::Enter => ("Enter", "Enter", 13, "\r"),
            Key::Backspace => ("Backspace", "Backspace", 8, ""),
            Key::Tab => ("Tab", "Tab", 9, ""),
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
impl Car {
    pub fn none() -> Self {
        Self { from: mpsc::channel().1, to: Box::new(|_| {}) }
    }
}

#[cfg(test)]
impl Opened {
    /// An app opened at its home, on a screen of 1024×768 at 100%.
    pub fn named(app: &'static str) -> Self {
        Self { app, home: "https://www.example.com/home".into(), screen: Box::new(|| Some((1024, 768, 96))) }
    }
}

#[cfg(test)]
mod tests {
    use std::{
        io::{BufRead, BufReader},
        sync::{Arc, Mutex},
    };

    use super::*;

    fn page_message(more: Value) -> Value {
        let mut message = json!({ "t": "page", "v": 1 });
        message.as_object_mut().unwrap().extend(more.as_object().unwrap().clone());
        message
    }

    #[test]
    fn the_car_asks_only_what_the_page_knows() {
        let page = |more: Value| command(&page_message(more));
        assert_eq!(page(json!({ "do": "hello", "zoom": 1.6 })), Some(Do::Hello));
        assert_eq!(page(json!({ "do": "mode", "to": "watch" })), Some(Do::Watch));
        assert_eq!(page(json!({ "do": "mode", "to": "browse" })), Some(Do::Browse));
        assert_eq!(page(json!({ "do": "seek", "to": 600 })), Some(Do::Seek(600.0)));
        assert_eq!(page(json!({ "do": "skip", "by": -30 })), Some(Do::Skip(-30.0)));
        assert_eq!(page(json!({ "do": "controls", "shown": true, "foot": 128.5 })), Some(Do::Controls(128.5)));
        assert_eq!(page(json!({ "do": "controls", "shown": false, "foot": 128.5 })), Some(Do::Controls(0.0)));
        assert_eq!(page(json!({ "do": "back" })), Some(Do::Back));
        assert_eq!(page(json!({ "do": "layout", "w": 773, "h": 521, "fw": 773, "fh": 580 })), Some(Do::Layout(Layout { w: 773, h: 521, fw: 773, fh: 580 })));
        assert_eq!(page(json!({ "do": "previous" })), Some(Do::Previous));
        assert_eq!(page(json!({ "do": "home" })), Some(Do::Home));
        assert_eq!(page(json!({ "do": "text", "back": 2, "s": "hé" })), Some(Do::Text(2, "hé".into())));
        assert_eq!(page(json!({ "do": "key", "key": "Enter" })), Some(Do::Key(Key::Enter)));
        assert_eq!(page(json!({ "do": "look" })), Some(Do::Look));
        assert_eq!(page(json!({ "do": "cc", "id": "t1" })), Some(Do::Cc(Some("t1".into()))));
        assert_eq!(page(json!({ "do": "cc", "id": null })), Some(Do::Cc(None)));
        for not in [
            json!({ "do": "seek", "to": -1 }),
            json!({ "do": "seek", "to": "60" }),
            json!({ "do": "seek" }),
            json!({ "do": "skip", "by": 0 }),
            json!({ "do": "skip", "by": 1e9 }),
            json!({ "do": "mode", "to": "kiosk" }),
            json!({ "do": "eval", "js": "alert(1)" }),
            json!({ "do": "navigate", "url": "https://example.com/" }),
            json!({ "do": "go", "url": "https://example.com/" }),
            json!({ "do": "press", "selector": "#x" }),
            json!({ "do": "layout", "w": 900, "h": 521, "fw": 773, "fh": 580 }),
            json!({ "do": "layout", "w": 20, "h": 521, "fw": 773, "fh": 580 }),
            json!({ "do": "layout", "w": 773, "h": 521, "fw": 773 }),
            json!({ "do": "text", "back": 0, "s": "" }),
            json!({ "do": "text", "s": "x".repeat(501) }),
            json!({ "do": "key", "key": "F12" }),
            json!({ "do": "key", "key": "Control" }),
            json!({ "do": "cc", "id": 3 }),
        ] {
            assert_eq!(page(not.clone()), None, "{not}");
        }
        assert_eq!(command(&json!({ "t": "stop", "do": "play" })), None, "not a page message");
        assert_eq!(page(json!({ "do": "home", "url": "https://elsewhere.com/" })), Some(Do::Home), "home is the app's own, whatever else is said");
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
        assert_eq!(field("focus", &json!("search")), json!("search"));
        assert_eq!(field("focus", &json!("hidden")), Value::Null, "a field of a kind not typed into");
        assert_eq!(field("focusn", &json!(7)), json!(7));
        let tracks = json!({ "on": "t1", "list": [{ "id": "t0", "label": "English" }, { "id": "t1", "label": "x".repeat(90), "lang": "es" }, { "id": 5 }, { "label": "no id" }] });
        assert_eq!(field("cc", &tracks), json!({ "on": "t1", "list": [{ "id": "t0", "label": "English" }, { "id": "t1", "label": "x".repeat(40) }] }));
        assert_eq!(field("cc", &json!({ "on": "t9", "list": [{ "id": "t0", "label": "English" }] }))["on"], Value::Null, "only a track it lists");
        assert_eq!(field("cc", &json!({ "on": null, "list": [] })), Value::Null);
        let own = json!({ "on": "own", "list": [{ "id": "own", "label": "" }, { "id": "t0", "label": "English" }] });
        assert_eq!(field("cc", &own), own, "the captions the page draws itself");
        assert_eq!(field("art", &json!("https://img.example.com/a.jpg")), json!("https://img.example.com/a.jpg"));
        for not in [
            json!("http://img.example.com/a.jpg"),
            json!("data:image/png;base64,AA"),
            json!("https://a.com/\" onerror"),
            json!(format!("https://a.com/{}", "a".repeat(500))),
        ] {
            assert_eq!(field("art", &not), json!(""), "{not}");
        }
        assert_eq!(field("cc", &json!("<captions>")), Value::Null);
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
        let opened = Opened::named("other");
        let mut page = Page::new(&opened, Tab::new("T1".into(), "S1".into()), &to_car);
        assert_eq!(page.again(&no_film(0)), BROWSING);
        assert_eq!(page.again(&json!(null)), BROWSING, "no answer");
        assert_eq!(page.again(&no_film(2)), BROWSING_VIDEO, "a film may start");
        assert_eq!(page.again(&film(61.0)), BROWSING_VIDEO, "a film the car may take");
        page.watching = true;
        assert_eq!(page.again(&no_film(2)), WATCHING, "the film is ours");
        page.watching = false;
        page.leaving = Some(Leaving { way: &ANY_WAY, next: 0, film: None, since: Instant::now() });
        assert_eq!(page.again(&no_film(0)), WATCHING, "leaving it");
        page.trying = Some(Trying { verb: "seek", want: Want::At(60.0), rungs: vec![Rung::Video], next: 1, since: Instant::now() });
        assert_eq!(page.again(&no_film(0)), TRYING, "a rung being checked");
    }

    #[test]
    fn the_car_hears_what_changed_and_the_position_once_a_second() {
        let to_car = |_: Value| {};
        let opened = Opened::named("other");
        let mut page = Page::new(&opened, Tab::new("T1".into(), "S1".into()), &to_car);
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

    #[test]
    fn the_page_is_laid_out_on_the_screen_as_the_car_draws_it() {
        let layout = Layout { w: 773, h: 521, fw: 773, fh: 580 };
        let (pixels, points) = scale(layout, (1024, 768, 96)).unwrap();
        assert!((pixels - 1024.0 / 773.0).abs() < 1e-9 && pixels == points && f64::from(layout.w) * pixels <= 1024.0 && f64::from(layout.h) * pixels <= 768.0);
        let (pixels, points) = scale(layout, (1536, 1152, 144)).unwrap();
        assert!((pixels - 1536.0 / 773.0).abs() < 1e-9 && (points - pixels / 1.5).abs() < 1e-9, "a screen at 150%: its points are fewer than its pixels");
        assert!(
            scale(Layout { w: 390, h: 772, fw: 1034, fh: 776 }, (1024, 768, 96)).is_some_and(|(s, _)| s < 1.0),
            "a phone's: fewer of the page's pixels than the screen's"
        );
        assert_eq!(scale(layout, (1280, 720, 96)), None, "a 16:9 screen in a 4:3 picture: the car's taps would land elsewhere");
    }

    /// Chrome on the other end of real pipes: each call answered by `answer` and kept; `say` sends
    /// an event of Chrome's own; `close` closes Chrome's side.
    struct Chrome {
        calls: Arc<Mutex<Vec<Value>>>,
        writes: Arc<Mutex<Option<PipeWriter>>>,
    }

    impl Chrome {
        fn close(&self) {
            self.writes.lock().unwrap().take();
        }

        fn say(&self, method: &str, params: Value) {
            if let Some(out) = self.writes.lock().unwrap().as_mut() {
                let _ = out.write_all(&[serde_json::to_vec(&json!({ "method": method, "params": params })).unwrap(), vec![0]].concat());
            }
        }

        fn calls(&self) -> Vec<Value> {
            self.calls.lock().unwrap().clone()
        }

        fn called(&self, method: &str) -> Vec<Value> {
            self.calls().into_iter().filter(|call| call["method"] == method).collect()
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
                kept.lock().unwrap().push(call.clone());
                let result = answer(&call);
                // (a page that hangs: no answer at all)
                if result == "hangs" {
                    continue;
                }
                let mut reply = json!({ "id": call["id"], "result": result });
                if let Some(session) = call.get("sessionId") {
                    reply["sessionId"] = session.clone();
                }
                if let Some(out) = out.lock().unwrap().as_mut() {
                    let _ = out.write_all(&[serde_json::to_vec(&reply).unwrap(), vec![0]].concat());
                }
            }
        });
        (Live::new(from_chrome, to_chrome), Chrome { calls, writes })
    }

    /// A service's page with a film, as `page.js` and `site.js` would find it: `state` its video's,
    /// `own` its own player's clock (null: none). The verbs change them, but for those in `deaf`
    /// on the video, which the page doesn't take; its player's keys move its video too. Its history
    /// is at `history`; a window it opened is `S2`'s, a page of its own.
    struct Service {
        state: Arc<Mutex<Value>>,
        own: Arc<Mutex<Value>>,
        history: Arc<Mutex<u64>>,
        leave: &'static str,
        deaf: &'static [&'static str],
    }

    impl Service {
        fn new(state: Value) -> Self {
            Self { state: Arc::new(Mutex::new(state)), own: Arc::new(Mutex::new(Value::Null)), history: Arc::new(Mutex::new(0)), leave: "", deaf: &[] }
        }

        fn answers(&self) -> impl Fn(&Value) -> Value + Send + 'static {
            let (state, own, history, leave, deaf) = (self.state.clone(), self.own.clone(), self.history.clone(), self.leave, self.deaf);
            move |call| match call["method"].as_str().unwrap() {
                "Target.getTargets" => {
                    json!({ "targetInfos": [{ "targetId": "T1", "type": "page", "attached": true }, { "targetId": "F9", "type": "iframe", "attached": true }] })
                }
                "Target.attachToTarget" => json!({ "sessionId": if call["params"]["targetId"] == "T1" { "S1" } else { "S2" } }),
                "Page.getFrameTree" => json!({ "frameTree": { "frame": { "id": "F1" } } }),
                "Page.createIsolatedWorld" => json!({ "executionContextId": 7 }),
                "Page.getNavigationHistory" => {
                    json!({ "currentIndex": *history.lock().unwrap(), "entries": [{ "id": 10, "url": "https://x/1" }, { "id": 11, "url": "https://x/2" }] })
                }
                "Browser.getWindowForTarget" => json!({ "windowId": 5, "bounds": {} }),
                "Input.dispatchKeyEvent" if call["params"]["type"] != "keyUp" => {
                    let mut state = state.lock().unwrap();
                    match call["params"]["key"].as_str().unwrap() {
                        "ArrowRight" => state["pos"] = json!(state["pos"].as_f64().unwrap() + 10.0),
                        "ArrowLeft" => state["pos"] = json!(state["pos"].as_f64().unwrap() - 10.0),
                        " " => state["paused"] = json!(state["paused"] != true),
                        _ => {}
                    }
                    json!({})
                }
                "Runtime.evaluate" => {
                    let value = match (ran(call, false), ran(call, true)) {
                        (Some((verb, _)), _) if call["sessionId"] == "S2" && verb == "state" => no_film(0),
                        (Some((verb, _)), _) if verb == "state" => state.lock().unwrap().clone(),
                        (Some((verb, arg)), _) if verb == "leave" => json!(arg == leave),
                        (Some((verb, _)), _) if deaf.contains(&verb.as_str()) => json!(true),
                        (Some((verb, arg)), _) => {
                            let mut state = state.lock().unwrap();
                            match verb.as_str() {
                                "seek" => state["pos"] = arg,
                                "play" | "pause" => state["paused"] = json!(verb == "pause"),
                                "cc" => state["cc"]["on"] = arg,
                                _ => {}
                            }
                            json!(true)
                        }
                        (_, Some(_)) if own.lock().unwrap().is_null() => Value::Null,
                        (_, Some((verb, _))) if verb == "state" => own.lock().unwrap().clone(),
                        (_, Some((verb, arg))) => {
                            match verb.as_str() {
                                "seek" => own.lock().unwrap()["t"] = arg,
                                "play" | "pause" => state.lock().unwrap()["paused"] = json!(verb == "pause"),
                                _ => {}
                            }
                            json!(true)
                        }
                        _ => json!({ "vw": 1280, "vh": 960, "videos": [] }),
                    };
                    json!({ "result": { "type": "object", "value": value } })
                }
                _ => json!({}),
            }
        }
    }

    struct Running {
        say: mpsc::Sender<Value>,
        heard: Arc<Mutex<Vec<Value>>>,
        told: std::thread::JoinHandle<Vec<String>>,
    }

    impl Running {
        fn say(&self, more: Value) {
            self.say.send(page_message(more)).unwrap();
        }

        fn heard(&self) -> Vec<Value> {
            self.heard.lock().unwrap().clone()
        }

        /// The last the car heard of `name`.
        fn now(&self, name: &str) -> Value {
            self.heard().iter().rev().find_map(|m| m.get(name).cloned()).unwrap_or(Value::Null)
        }
    }

    fn bridge(opened: Opened, mut live: Live<PipeWriter>) -> Running {
        let (say, from) = mpsc::channel();
        let heard = Arc::new(Mutex::new(Vec::new()));
        let kept = heard.clone();
        let car = Car { from, to: Box::new(move |message| kept.lock().unwrap().push(message)) };
        let told = std::thread::spawn(move || {
            let mut told = Vec::new();
            run(&opened, &mut live, &car, Duration::from_secs(60), &mut |line| told.push(line.to_string()));
            told
        });
        Running { say, heard, told }
    }

    fn settle() {
        std::thread::sleep(Duration::from_millis(400));
    }

    #[test]
    fn the_car_drives_the_film_by_its_verbs_alone() {
        let service = Service { leave: "history", ..Service::new(film(61.0)) };
        let (live, chrome) = chrome(service.answers());
        let car = bridge(Opened::named("primevideo"), live);
        settle();
        assert!(car.heard().is_empty(), "nothing before the car says hello");
        car.say(json!({ "do": "hello" }));
        settle();
        {
            let heard = car.heard();
            assert_eq!(heard[0], json!({ "v": 1, "on": true, "has": ["layout", "nav", "text", "cc"] }));
            assert_eq!((heard[1]["title"].as_str(), heard[1]["pos"].as_f64(), heard[1]["mode"].as_str()), (Some("A Film"), Some(61.0), Some("browse")));
        }
        car.say(json!({ "do": "mode", "to": "watch" }));
        car.say(json!({ "do": "seek", "to": 600 }));
        settle();
        car.say(json!({ "do": "skip", "by": -10 }));
        settle();
        car.say(json!({ "do": "pause" }));
        car.say(json!({ "do": "controls", "shown": true, "foot": 120 }));
        car.say(json!({ "do": "eval", "js": "alert(1)" }));
        car.say(json!({ "do": "seek", "to": "document.cookie" }));
        settle();
        assert_eq!(
            (car.now("mode"), car.now("pos"), car.now("paused")),
            (json!("watch"), json!(590.0), json!(true)),
            "the car hears the film is ours, and where it is"
        );

        car.say(json!({ "do": "back" }));
        settle();
        service.state.lock().unwrap()["video"] = json!("none");
        std::thread::sleep(Duration::from_millis(700));
        chrome.close();
        let told = car.told.join().unwrap();

        let verbs: Vec<(String, Value)> = chrome.ran(false).into_iter().filter(|(verb, _)| verb != "state").collect();
        assert_eq!(
            verbs,
            [
                ("stage".to_string(), json!(true)),
                ("seek".into(), json!(600.0)),
                ("seek".into(), json!(590.0)),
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
        assert_eq!(told.last().unwrap(), "app=primevideo page=on watched=1 filled=1 rungs=back.history.1,pause.video.1,seek.video.1,skip.video.1");
        assert!(told.iter().all(|line| crate::local::plain(line)));
    }

    #[test]
    fn netflix_is_driven_by_its_own_player_and_never_its_video() {
        let service = Service { leave: "netflix", ..Service::new(film(61.0)) };
        *service.own.lock().unwrap() = json!({ "t": 1234.5, "dur": 3000 });
        let (live, chrome) = chrome(service.answers());
        let car = bridge(Opened::named("netflix"), live);
        car.say(json!({ "do": "hello" }));
        settle();
        let first = car.heard()[1].clone();
        assert_eq!((first["pos"].as_f64(), first["dur"].as_f64()), (Some(1234.5), Some(3000.0)), "its own clock");
        for message in [json!({ "do": "seek", "to": 600 }), json!({ "do": "skip", "by": 30 }), json!({ "do": "pause" })] {
            car.say(message);
            settle();
        }
        car.say(json!({ "do": "back" }));
        settle();
        service.state.lock().unwrap()["film"] = json!(4);
        std::thread::sleep(Duration::from_millis(700));
        chrome.close();
        let told = car.told.join().unwrap();

        let own: Vec<(String, Value)> = chrome.ran(true).into_iter().filter(|(verb, _)| verb != "state").collect();
        assert_eq!(own, [("seek".to_string(), json!(600.0)), ("seek".into(), json!(630.0)), ("pause".into(), Value::Null)]);
        let page: Vec<String> = chrome.ran(false).into_iter().map(|(verb, _)| verb).filter(|verb| verb != "state").collect();
        assert_eq!(page, ["stage", "leave"], "never its video");
        assert_eq!(told.last().unwrap(), "app=netflix page=on watched=0 filled=0 rungs=back.netflix.1,pause.site.1,seek.site.1,skip.site.1");
    }

    #[test]
    fn a_rung_that_doesnt_take_gives_way_and_the_one_that_did_goes_first() {
        let service = Service { deaf: &["seek"], ..Service::new(film(61.0)) };
        let (live, chrome) = chrome(service.answers());
        let car = bridge(Opened::named("other"), live);
        car.say(json!({ "do": "hello" }));
        settle();
        car.say(json!({ "do": "seek", "to": 101 }));
        std::thread::sleep(Duration::from_millis(2800));
        assert_eq!(service.state.lock().unwrap()["pos"], json!(101.0), "its video didn't move, its keys did, ten seconds a press");
        car.say(json!({ "do": "skip", "by": -20 }));
        settle();
        chrome.close();
        let told = car.told.join().unwrap();
        let seeks: Vec<Value> = chrome.ran(false).into_iter().filter(|(verb, _)| verb == "seek").map(|(_, to)| to).collect();
        assert_eq!(seeks, [json!(101.0)], "the second went straight to the keys");
        assert_eq!(service.state.lock().unwrap()["pos"], json!(81.0));
        assert_eq!(told.last().unwrap(), "app=other page=on watched=0 filled=0 rungs=seek.keys.1,skip.keys.1");
    }

    #[test]
    fn a_verb_no_rung_takes_is_counted_and_forgotten() {
        let service = Service { deaf: &["play"], ..Service::new(film(61.0)) };
        service.state.lock().unwrap()["paused"] = json!(true);
        let (live, chrome) = chrome(move |call| match call["method"].as_str().unwrap() {
            "Input.dispatchKeyEvent" => json!({}),
            _ => service.answers()(call),
        });
        let car = bridge(Opened::named("other"), live);
        car.say(json!({ "do": "hello" }));
        settle();
        car.say(json!({ "do": "play" }));
        std::thread::sleep(Duration::from_millis(2400));
        chrome.close();
        let told = car.told.join().unwrap();
        assert_eq!(chrome.called("Input.dispatchKeyEvent").first().map(|key| key["params"]["key"].clone()), Some(json!(" ")), "its video, then Space");
        assert_eq!(told.last().unwrap(), "app=other page=on watched=0 filled=0 rungs=play.none.1");
    }

    #[test]
    fn a_way_out_that_doesnt_take_gives_way_to_the_next() {
        let service = Service::new(film(61.0));
        let (live, chrome) = chrome(service.answers());
        let car = bridge(Opened::named("other"), live);
        car.say(json!({ "do": "hello" }));
        car.say(json!({ "do": "back" }));
        std::thread::sleep(Duration::from_millis(1000));
        let escaped = chrome.called("Input.dispatchKeyEvent").iter().any(|call| call["params"]["key"] == "Escape");
        service.state.lock().unwrap()["paused"] = json!(true);
        std::thread::sleep(Duration::from_millis(700));
        chrome.close();
        let told = car.told.join().unwrap();
        assert!(escaped, "history had nothing to go back to, so Escape");
        assert_eq!(told.last().unwrap(), "app=other page=on watched=0 filled=0 rungs=back.escape.1");
    }

    #[test]
    fn the_page_is_laid_out_at_the_cars_size_as_a_touch_screen() {
        let service = Service::new(no_film(0));
        let (live, chrome) = chrome(service.answers());
        let car = bridge(Opened::named("peacock"), live);
        car.say(json!({ "do": "hello" }));
        car.say(json!({ "do": "layout", "w": 773, "h": 521, "fw": 773, "fh": 580 }));
        settle();
        assert_eq!(car.now("laid"), true);
        car.say(json!({ "do": "mode", "to": "watch" }));
        settle();
        assert_eq!(car.now("laid"), false, "the film has the whole screen");
        car.say(json!({ "do": "mode", "to": "browse" }));
        settle();
        chrome.close();
        let told = car.told.join().unwrap();

        let sizes: Vec<(Value, Value)> = chrome
            .called("Emulation.setDeviceMetricsOverride")
            .iter()
            .map(|call| (call["params"]["width"].clone(), call["params"]["height"].clone()))
            .collect();
        assert_eq!(sizes, [(json!(773), json!(521)), (json!(773), json!(580)), (json!(773), json!(521))]);
        let metrics = &chrome.called("Emulation.setDeviceMetricsOverride")[0]["params"];
        assert_eq!(
            (metrics["deviceScaleFactor"].as_f64(), metrics["scale"].as_f64(), &metrics["mobile"]),
            (Some(1024.0 / 773.0), Some(1024.0 / 773.0), &json!(false))
        );
        assert_eq!(metrics["dontSetVisibleSize"], true, "drawn larger across the window as it is, not shrunk to its corner");
        let touch = &chrome.called("Emulation.setTouchEmulationEnabled")[0];
        assert_eq!((&touch["sessionId"], &touch["params"]["enabled"]), (&json!("S1"), &json!(true)));
        assert!(told.last().unwrap().contains("layout.on.1"), "{told:?}");
    }

    #[test]
    fn a_screen_the_picture_doesnt_match_is_left_as_it_is() {
        let service = Service::new(no_film(0));
        let (live, chrome) = chrome(service.answers());
        let opened = Opened { screen: Box::new(|| Some((1280, 720, 96))), ..Opened::named("other") };
        let car = bridge(opened, live);
        car.say(json!({ "do": "hello" }));
        car.say(json!({ "do": "layout", "w": 773, "h": 521, "fw": 773, "fh": 580 }));
        settle();
        assert_eq!(car.now("laid"), false);
        chrome.close();
        let told = car.told.join().unwrap();
        assert!(chrome.called("Emulation.setDeviceMetricsOverride").is_empty());
        assert!(told.last().unwrap().contains("layout.off.1"), "{told:?}");
    }

    #[test]
    fn the_car_goes_back_and_home_and_types_into_the_page() {
        let service = Service::new(no_film(0));
        *service.history.lock().unwrap() = 1;
        let (live, chrome) = chrome(service.answers());
        let car = bridge(Opened::named("other"), live);
        car.say(json!({ "do": "hello" }));
        settle();
        assert_eq!(car.now("back"), true, "a page before this one");
        car.say(json!({ "do": "previous" }));
        car.say(json!({ "do": "home", "url": "https://elsewhere.com/" }));
        car.say(json!({ "do": "text", "back": 2, "s": "Secret Show" }));
        car.say(json!({ "do": "key", "key": "Enter" }));
        settle();
        *service.history.lock().unwrap() = 0;
        car.say(json!({ "do": "look" }));
        settle();
        assert_eq!(car.now("back"), false, "its first page");
        chrome.close();
        let told = car.told.join().unwrap();

        assert_eq!(chrome.called("Page.navigateToHistoryEntry")[0]["params"], json!({ "entryId": 10 }));
        assert_eq!(chrome.called("Page.navigate")[0]["params"], json!({ "url": "https://www.example.com/home" }), "the app's own address, never the car's");
        let keys: Vec<(Value, Value)> =
            chrome.called("Input.dispatchKeyEvent").iter().map(|call| (call["params"]["type"].clone(), call["params"]["key"].clone())).collect();
        assert_eq!(
            keys[..4],
            [
                (json!("rawKeyDown"), json!("Backspace")),
                (json!("keyUp"), json!("Backspace")),
                (json!("rawKeyDown"), json!("Backspace")),
                (json!("keyUp"), json!("Backspace"))
            ]
        );
        assert_eq!(chrome.called("Input.insertText")[0]["params"], json!({ "text": "Secret Show" }));
        let enter = &chrome.called("Input.dispatchKeyEvent")[4]["params"];
        assert_eq!((&enter["type"], &enter["key"], &enter["text"]), (&json!("keyDown"), &json!("Enter"), &json!("\r")));
        let last = told.last().unwrap();
        assert_eq!(last, "app=other page=on watched=0 filled=0 rungs=home.1,key.1,previous.history.1,text.1");
        assert!(told.iter().all(|line| !line.contains("ecret") && !line.contains("example") && crate::local::plain(line)));
    }

    #[test]
    fn a_window_the_page_opens_is_followed_and_let_go() {
        let service = Service::new(film(61.0));
        let (live, chrome) = chrome(service.answers());
        let car = bridge(Opened::named("other"), live);
        car.say(json!({ "do": "hello" }));
        car.say(json!({ "do": "layout", "w": 773, "h": 521, "fw": 773, "fh": 580 }));
        settle();
        chrome.say("Target.targetCreated", json!({ "targetInfo": { "targetId": "T1", "type": "page" } }));
        chrome.say("Target.targetCreated", json!({ "targetInfo": { "targetId": "W1", "type": "service_worker" } }));
        chrome.say("Target.targetCreated", json!({ "targetInfo": { "targetId": "T2", "type": "page", "openerId": "T1" } }));
        settle();
        assert_eq!((car.now("video"), car.now("back")), (json!("none"), json!(true)), "the car is shown the window, whose page came from the app's");
        car.say(json!({ "do": "previous" }));
        settle();
        chrome.say("Target.targetDestroyed", json!({ "targetId": "T2" }));
        settle();
        assert_eq!(car.now("video"), json!("ready"), "the app's page again");
        chrome.close();
        let told = car.told.join().unwrap();

        let attached: Vec<Value> = chrome.called("Target.attachToTarget").iter().map(|call| call["params"]["targetId"].clone()).collect();
        assert_eq!(attached, [json!("T1"), json!("T2")], "the app's page once, the window once, never a worker");
        assert_eq!(chrome.called("Browser.setWindowBounds")[0]["params"], json!({ "windowId": 5, "bounds": { "windowState": "fullscreen" } }));
        assert!(chrome.called("Emulation.setDeviceMetricsOverride").iter().any(|call| call["sessionId"] == "S2"), "laid out as the page is");
        assert_eq!(chrome.called("Target.closeTarget")[0]["params"], json!({ "targetId": "T2" }));
        let fronts: Vec<Value> = chrome.called("Target.activateTarget").iter().map(|call| call["params"]["targetId"].clone()).collect();
        assert_eq!(fronts, [json!("T2"), json!("T1")]);
        assert!(told.last().unwrap().contains("popup.1") && told.last().unwrap().contains("previous.close.1"), "{told:?}");
    }

    #[test]
    fn captions_are_shown_by_the_tracks_the_page_lists() {
        let mut state = film(61.0);
        state["cc"] = json!({ "on": "own", "list": [{ "id": "own", "label": "" }, { "id": "t0", "label": "English" }, { "id": "t1", "label": "Spanish" }] });
        let service = Service::new(state);
        let (live, chrome) = chrome(service.answers());
        let car = bridge(Opened::named("other"), live);
        car.say(json!({ "do": "hello" }));
        settle();
        car.say(json!({ "do": "cc", "id": "t1" }));
        settle();
        assert_eq!(car.now("cc")["on"], json!("t1"));
        car.say(json!({ "do": "cc", "id": "own" }));
        settle();
        assert_eq!(car.now("cc")["on"], json!("own"), "the page's own again");
        car.say(json!({ "do": "cc", "id": "<script>" }));
        car.say(json!({ "do": "cc", "id": null }));
        settle();
        assert_eq!(car.now("cc")["on"], Value::Null);
        chrome.close();
        let told = car.told.join().unwrap();
        let shown: Vec<Value> = chrome.ran(false).into_iter().filter(|(verb, _)| verb == "cc").map(|(_, id)| id).collect();
        assert_eq!(shown, [json!("t1"), json!("own"), Value::Null], "never a track it didn't list");
        assert_eq!(told.last().unwrap(), "app=other page=on watched=0 filled=0 rungs=cc.video.3");
    }

    #[test]
    fn a_bridge_that_failed_lets_each_page_go() {
        let service = Service::new(film(61.0));
        let (mut live, chrome) = chrome(service.answers());
        release(&mut live);
        assert_eq!(chrome.called("Target.detachFromTarget").iter().map(|call| call["params"].clone()).collect::<Vec<_>>(), [json!({ "targetId": "T1" })]);
    }

    #[test]
    fn a_page_that_hangs_is_told_once_and_its_answer_again_clears_it() {
        let hung = Arc::new(Mutex::new(true));
        let answers = Service::new(film(61.0)).answers();
        let hangs = hung.clone();
        let (live, chrome) = chrome(move |call| match ran(call, false) {
            Some((verb, _)) if verb == "state" && *hangs.lock().unwrap() => json!("hangs"),
            _ => answers(call),
        });
        let car = bridge(Opened::named("other"), live);
        car.say(json!({ "do": "hello" }));
        std::thread::sleep(Duration::from_millis(8500));
        *hung.lock().unwrap() = false;
        std::thread::sleep(Duration::from_millis(2500));
        let heard = car.heard();
        chrome.close();
        let told = car.told.join().unwrap();
        let hangs: Vec<&Value> = heard.iter().filter(|m| m.get("hung").is_some()).collect();
        assert_eq!(hangs.len(), 2, "{heard:?}");
        assert_eq!((&hangs[0]["hung"], &hangs[1]["hung"], hangs[1]["title"].as_str()), (&json!(true), &json!(false), Some("A Film")));
        assert!(told.last().unwrap().ends_with("rungs=hung.1"), "{told:?}");
    }

    #[test]
    fn a_film_that_starts_is_told_on_the_first_look() {
        let service = Service::new(no_film(1));
        let (live, chrome) = chrome(service.answers());
        let car = bridge(Opened::named("other"), live);
        car.say(json!({ "do": "hello" }));
        settle();
        *service.state.lock().unwrap() = film(61.0);
        let started = Instant::now();
        let told = (0..60).find_map(|_| {
            std::thread::sleep(Duration::from_millis(25));
            car.heard().iter().any(|m| m["video"] == "ready").then(|| started.elapsed())
        });
        chrome.close();
        car.told.join().unwrap();
        assert!(told.is_some_and(|after| after < Duration::from_millis(700)), "{told:?}");
    }

    #[test]
    fn a_storm_of_commands_is_cut_at_sixty_a_second() {
        let to_car = |_: Value| {};
        let opened = Opened::named("other");
        let mut page = Page::new(&opened, Tab::new("T1".into(), "S1".into()), &to_car);
        page.tabs.clear();
        let (mut live, _chrome) = chrome(|_| json!({}));
        for _ in 0..100 {
            page.heard(&mut live, &json!({ "t": "page", "do": "controls", "shown": false }));
        }
        assert_eq!(page.second.1, 100);
        page.heard(&mut live, &json!({ "t": "page", "do": "controls", "shown": true, "foot": 50 }));
        assert_eq!(page.foot, 0.0, "dropped");
    }

    /// A service's page: its front page with a search field, then at 3 s a film's address and, a few
    /// seconds of it recorded here, its film of 15 minutes, its title in Media Session (its line
    /// the page's own size, as the page sees it, and where it was last pressed), a caption track,
    /// its captions box and close key;
    /// back from the film's address, the film is gone. Searching "abc" is a page of its own,
    /// "win" opens a window. On it, a player of Netflix's kind.
    const SERVICE: &str = r#"<body style="margin:0;background:#222">
<input id="q" type="search" style="position:fixed;left:20px;top:20px;width:300px;height:40px">
<div id="player" style="position:relative;top:80px;width:1100px;height:619px;transform:translateZ(0)"></div>
<script>
const canvas = Object.assign(document.createElement("canvas"), { width: 320, height: 180 });
const paint = canvas.getContext("2d");
setInterval(() => { paint.fillStyle = "rgb(" + ((Date.now() / 10) & 255) + ",90,160)"; paint.fillRect(0, 0, 320, 180); }, 40);
const film = document.createElement("video");
film.style.cssText = "width:100%;height:100%";
let at = "";
const words = () => navigator.mediaSession.metadata = new MediaMetadata({ title: "Test Film", artist: innerWidth + "x" + innerHeight + at, artwork: [{ src: "https://www.example.com/small.jpg", sizes: "96x54" }, { src: "https://www.example.com/large.jpg", sizes: "640x360" }] });
addEventListener("resize", () => navigator.mediaSession.metadata && words());
addEventListener("pointerdown", (e) => { at = " at " + Math.round(e.clientX) + "," + Math.round(e.clientY); words(); });
q.addEventListener("keydown", (e) => {
  if (e.key !== "Enter") return;
  if (q.value === "abc") history.pushState({}, "", "/search");
  if (q.value === "win") open("/other", "_blank");
});
if (location.pathname === "/") setTimeout(() => {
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
    film.addTextTrack("subtitles", "English", "en").addCue(new VTTCue(0, 900, "Words"));
    words();
    film.play();
  };
  recorder.start(250);
  setTimeout(() => recorder.state === "recording" && recorder.stop(), 15000);
}, 3000);
addEventListener("popstate", () => film.remove());
const own = { getCurrentTime: () => film.currentTime * 1000, getDuration: () => 900000, play: () => film.play(), pause: () => film.pause(), seek: (ms) => (film.currentTime = ms / 1000), getTimedTextTrackList: () => [], getTimedTextTrack: () => null };
const videoPlayer = { getAllPlayerSessionIds: () => ["watch-1"], getVideoPlayerBySessionId: () => own };
window.netflix = { appContext: { state: { playerApp: { getAPI: () => ({ videoPlayer }) } } } };
</script>"#;

    /// `page.js` and `site.js` in a real Chrome full screen, driving `SERVICE` as the car would,
    /// once as any app and once as Netflix: the page laid out at the car's size and pressed where the
    /// screen says, the film driven, its captions shown, then the page searched, gone back through
    /// and home, and a window it opens followed and closed. By hand:
    /// `cargo test drives_a_service_in_chrome -- --ignored --nocapture` (`--do-not-de-elevate`:
    /// see `crate::probe`'s Chrome test; a window under others is drawn and timed as one in view,
    /// so its film loads and records).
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
            let home = format!("http://127.0.0.1:{port}/");
            let (mut child, from_chrome, to_chrome) = crate::chrome::spawn_piped(&chrome, |reads, writes| {
                let flags = [
                    "--no-first-run",
                    "--no-default-browser-check",
                    "--disable-gpu",
                    "--disable-background-networking",
                    "--do-not-de-elevate",
                    "--start-fullscreen",
                    "--disable-backgrounding-occluded-windows",
                    "--disable-renderer-backgrounding",
                ];
                let mut args: Vec<String> = flags.map(String::from).to_vec();
                args.extend([
                    format!("--user-data-dir={}", profile.display()),
                    "--autoplay-policy=no-user-gesture-required".into(),
                    "--remote-debugging-pipe".into(),
                    format!("--remote-debugging-io-pipes={reads},{writes}"),
                    format!("--app={home}"),
                ]);
                args
            })
            .unwrap();
            let pid = child.id();
            let opened = Opened { app, home: home.clone(), screen: Box::new(move || crate::win::largest_window(pid).map(|(_, w, h, dpi)| (w, h, dpi))) };
            let car = bridge(opened, Live::new(from_chrome, to_chrome.try_clone().unwrap()));
            let say = |what: Value| {
                car.say(what);
                std::thread::sleep(Duration::from_millis(1200));
            };
            std::thread::sleep(Duration::from_secs(1));
            say(json!({ "do": "hello" }));
            let (window, width, height, _) = (0..40)
                .find_map(|_| {
                    let found = crate::win::largest_window(pid);
                    if found.is_none() {
                        std::thread::sleep(Duration::from_millis(250));
                    }
                    found
                })
                .expect("Chrome's window");
            let (fw, fh) = (800, (800.0 * f64::from(height) / f64::from(width)).round() as u32);
            say(json!({ "do": "layout", "w": 800, "h": fh - 100, "fw": fw, "fh": fh }));
            assert_eq!(car.now("laid"), true, "{app}: {width}x{height}");
            let ready = (0..90).any(|_| {
                std::thread::sleep(Duration::from_millis(500));
                car.now("video") == "ready" && car.now("paused") == false
            });
            assert!(ready, "{app}: the film plays: {:?}", car.heard());
            assert_eq!(
                (car.now("title"), car.now("sub"), car.now("dur"), car.now("live")),
                (json!("Test Film"), json!(format!("800x{}", fh - 100)), json!(900.0), json!(false)),
                "{app}"
            );
            // A press on the screen's pixel under one of the page's, as the car's touch reaches the
            // PC: it lands on that one of the page's.
            let press = |x: f64, y: f64| {
                let scale = f64::from(width) / f64::from(fw);
                let (x, y) = ((x * scale).round() as u32, (y * scale).round() as u32);
                use windows_sys::Win32::UI::WindowsAndMessaging::{PostMessageW, WM_LBUTTONDOWN, WM_LBUTTONUP};
                for (message, keys) in [(WM_LBUTTONDOWN, 1), (WM_LBUTTONUP, 0)] {
                    unsafe { PostMessageW(window, message, keys, ((y << 16) | x) as isize) };
                }
                std::thread::sleep(Duration::from_millis(1200));
            };
            press(200.0, 125.0);
            assert_eq!(car.now("sub"), json!(format!("800x{} at 200,125", fh - 100)), "{app}: {width}x{height}");
            say(json!({ "do": "mode", "to": "watch" }));
            assert_eq!((car.now("mode"), car.now("laid")), (json!("watch"), json!(false)), "{app}: the film has the screen");
            assert!(car.now("sub").as_str().is_some_and(|sub| sub.starts_with(&format!("800x{fh} "))), "{app}: {}", car.now("sub"));
            say(json!({ "do": "seek", "to": 600 }));
            assert!(car.now("pos").as_f64().is_some_and(|t| (599.0..603.0).contains(&t)), "{app}: {}", car.now("pos"));
            say(json!({ "do": "skip", "by": -10 }));
            assert!(car.now("pos").as_f64().is_some_and(|t| (589.0..593.0).contains(&t)), "{app}: {}", car.now("pos"));
            say(json!({ "do": "controls", "shown": true, "foot": 200 }));
            say(json!({ "do": "pause" }));
            assert_eq!(car.now("paused"), true, "{app}");
            say(json!({ "do": "play" }));
            assert_eq!(car.now("paused"), false, "{app}");
            if app == "other" {
                assert_eq!(car.now("art"), "https://www.example.com/large.jpg", "Media Session's largest picture");
                let own = json!([{ "id": "own", "label": "" }, { "id": "t0", "label": "English" }]);
                assert_eq!(car.now("cc"), json!({ "on": "own", "list": own }), "the captions the page draws itself, shown");
                for (id, on) in [(json!("t0"), json!("t0")), (json!("own"), json!("own")), (Value::Null, Value::Null)] {
                    say(json!({ "do": "cc", "id": id }));
                    assert_eq!(car.now("cc")["on"], on, "{app}: one at a time");
                }
            }
            say(json!({ "do": "back" }));
            std::thread::sleep(Duration::from_secs(1));
            assert_eq!((car.now("video"), car.now("mode"), car.now("laid")), (json!("none"), json!("browse"), json!(true)), "{app}");

            press(170.0, 40.0);
            say(json!({ "do": "look" }));
            assert_eq!(car.now("focus"), "search", "{app}: the field pressed has the focus");
            say(json!({ "do": "text", "s": "abd" }));
            say(json!({ "do": "text", "back": 1, "s": "c" }));
            say(json!({ "do": "key", "key": "Enter" }));
            assert_eq!(car.now("back"), true, "{app}: searched");
            say(json!({ "do": "previous" }));
            assert_eq!(car.now("back"), false, "{app}");
            say(json!({ "do": "text", "back": 3, "s": "win" }));
            say(json!({ "do": "key", "key": "Enter" }));
            std::thread::sleep(Duration::from_secs(1));
            assert_eq!((car.now("back"), car.now("laid")), (json!(true), json!(true)), "{app}: the window it opened, laid out too");
            say(json!({ "do": "previous" }));
            assert_eq!(car.now("back"), false, "{app}: the window closed");
            say(json!({ "do": "home" }));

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
            let cc = if app == "other" { "cc.video.3," } else { "" };
            assert_eq!(
                told.last().unwrap(),
                &format!(
                    "app={app} page=on watched=1 filled=1 rungs=back.{back}.1,{cc}home.1,key.2,layout.on.1,pause.{own}.1,play.{own}.1,popup.1,previous.close.1,previous.history.1,seek.{own}.1,skip.{own}.1,text.3"
                )
            );
        }
    }
}
