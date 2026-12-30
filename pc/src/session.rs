use std::{
    collections::{BTreeMap, VecDeque},
    path::PathBuf,
    pin::{Pin, pin},
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, AtomicU64, Ordering},
    },
    time::Duration,
};

use anyhow::{Context, Result, anyhow, bail};
use futures_util::{
    SinkExt, StreamExt,
    stream::{SplitSink, SplitStream},
};
use moonlight_common::{
    AppId,
    crypto::rustcrypto::RustCryptoBackend,
    stream::{
        AesIv, AesKey, EncryptionFlags, MoonlightStreamSettings, StreamingConfig,
        audio::AudioConfig,
        control::{ActiveGamepads, ControllerButtons, ControllerCapabilities, ControllerType, MouseButton, MouseButtonAction, TouchEventType},
        proto::{
            MoonlightStreamSetup,
            audio::AudioStreamEvent,
            control::{input_batcher::ClientInputEvent, packet::ControlPacket},
            video::VideoStreamEvent,
        },
        tokio::{MoonlightStream, MoonlightStreamEvent},
        video::{ColorRange, ColorSpace, ServerFrameType, VideoCapabilities, VideoFormats},
    },
};
use serde::Deserialize;
use serde_json::{Value, json};
use tokio::{
    select,
    sync::{mpsc::UnboundedSender, watch},
    time::{Instant, interval},
};
use tokio_tungstenite::tungstenite::Message;
use tracing::{debug, info, warn};

use crate::{
    agent::{Line, open_line},
    api::within,
    closer, keys,
    latency::{Backlog, Latency},
    local::Stream,
    screenpipe::{self, Heard, What},
    showing::{Coming, Do, Id, Pick, Showing},
    silence::Silence,
    sound,
    state::{self, State},
    sunshine,
};

const VIDEO: u8 = 1;
const AUDIO: u8 = 2;
const PAD: u8 = 3;
const PING: u8 = 4;
const PONG: u8 = 5;
const MOUSE_TO: u8 = 6;
const MOUSE_BUTTON: u8 = 7;
const MOUSE_SCROLL: u8 = 8;
const MOUSE_HSCROLL: u8 = 9;
const TOUCH: u8 = 10;
const MOUSE_BY: u8 = 11;
const TOUCH_QUIET: Duration = Duration::from_secs(1);

const CAUGHT_UP: Duration = Duration::from_millis(80);
const KEYFRAME_EVERY: Duration = Duration::from_millis(250);
const REBASE_AFTER: Duration = Duration::from_millis(500);
const KEYFRAME_GRACE: Duration = Duration::from_millis(300);

const BUTTONS: [(u32, ControllerButtons); 16] = [
    (0, ControllerButtons::A),
    (1, ControllerButtons::B),
    (2, ControllerButtons::X),
    (3, ControllerButtons::Y),
    (4, ControllerButtons::LB),
    (5, ControllerButtons::RB),
    (8, ControllerButtons::BACK),
    (9, ControllerButtons::PLAY),
    (10, ControllerButtons::LS_CLK),
    (11, ControllerButtons::RS_CLK),
    (12, ControllerButtons::UP),
    (13, ControllerButtons::DOWN),
    (14, ControllerButtons::LEFT),
    (15, ControllerButtons::RIGHT),
    (16, ControllerButtons::SPECIAL),
    (17, ControllerButtons::TOUCHPAD),
];

#[derive(Deserialize, Clone)]
pub struct StartParams {
    pub s: String,
    pub w: u32,
    pub h: u32,
    #[serde(default = "default_fps")]
    pub fps: u32,
    #[serde(default = "default_kbps")]
    pub kbps: u32,
    #[serde(default)]
    pub max: Option<u32>,
    #[serde(default)]
    pub app: Option<String>,
    #[serde(default)]
    pub hevc: bool,
    #[serde(default)]
    pub car: Option<String>,
}

const LADDER: [u32; 8] = [30_000, 20_000, 15_000, 10_000, 7_000, 5_000, 3_500, 2_500];
const HOLD_WINDOW: Duration = Duration::from_secs(30);
const HOLDS_TO_STEP: usize = 3;
const LONG_HOLD: Duration = Duration::from_secs(2);
const SETTLE: Duration = Duration::from_secs(4);
const UP_AFTER: Duration = Duration::from_secs(20);
const UP_AFTER_MAX: Duration = Duration::from_secs(5 * 60);
const UP_TRIAL: Duration = Duration::from_secs(30);
const CONGESTED_FOR: Duration = Duration::from_secs(1);

struct Adapt {
    kbps: u32,
    max: u32,
    holds: VecDeque<Instant>,
    changed_at: Instant,
    calm_since: Instant,
    up_after: Duration,
    trial: Option<(Instant, u32)>,
}

impl Adapt {
    fn new(start: u32, max: u32) -> Self {
        let lowest = LADDER[LADDER.len() - 1];
        let max = max.max(lowest);
        let now = Instant::now();
        Self { kbps: start.clamp(lowest, max), max, holds: Default::default(), changed_at: now, calm_since: now, up_after: UP_AFTER, trial: None }
    }

    fn trial_failed(&mut self, now: Instant) -> Option<u32> {
        let (since, from) = self.trial.take()?;
        if now.duration_since(since) >= UP_TRIAL {
            return None;
        }
        self.up_after = (self.up_after * 2).min(UP_AFTER_MAX);
        self.set(from, now);
        Some(from)
    }

    fn on_hold(&mut self, now: Instant) -> Option<u32> {
        if let Some(kbps) = self.trial_failed(now) {
            return Some(kbps);
        }
        self.calm_since = now;
        self.holds.push_back(now);
        while self.holds.front().is_some_and(|t| now.duration_since(*t) > HOLD_WINDOW) {
            self.holds.pop_front();
        }
        if self.holds.len() >= HOLDS_TO_STEP && now.duration_since(self.changed_at) > SETTLE { self.down(now) } else { None }
    }

    fn on_long_hold(&mut self, now: Instant) -> Option<u32> {
        if let Some(kbps) = self.trial_failed(now) {
            return Some(kbps);
        }
        if now.duration_since(self.changed_at) > SETTLE { self.down(now) } else { None }
    }

    fn tick(&mut self, now: Instant) -> Option<u32> {
        if self.trial.is_some_and(|(since, _)| now.duration_since(since) >= UP_TRIAL) {
            self.trial = None;
            self.up_after = UP_AFTER;
        }
        if self.kbps >= self.max || now.duration_since(self.calm_since) < self.up_after || now.duration_since(self.changed_at) < self.up_after {
            return None;
        }
        let from = self.kbps;
        self.set(self.max, now);
        self.trial = Some((now, from));
        Some(self.max)
    }

    /// A change can wait for minutes before it shows.
    fn shows(&mut self, now: Instant) {
        (self.changed_at, self.calm_since) = (now, now);
        self.trial = self.trial.map(|(_, from)| (now, from));
    }

    fn stays(&mut self, kbps: u32, now: Instant) {
        self.set(kbps, now);
        self.trial = None;
    }

    fn down(&mut self, now: Instant) -> Option<u32> {
        let next = LADDER.iter().copied().find(|&k| k < self.kbps)?;
        self.set(next, now);
        Some(next)
    }

    fn set(&mut self, kbps: u32, now: Instant) {
        self.kbps = kbps;
        self.changed_at = now;
        self.calm_since = now;
        self.holds.clear();
    }
}

enum Outcome {
    Ended,
    Quality(u32),
    CloseGame,
    NoPicture,
    NoScreen,
}

/// Sunshine can send sound and no picture at all; a new stream of the same app brings it.
const NO_PICTURE: Duration = Duration::from_secs(6);
const PICTURE_TRIES: u32 = 2;
const STILL_AFTER: u64 = 6;
/// Points to a byte: Sunshine's black keyframe has more of them, one of a real picture fewer.
const BLACK: usize = 256;
const NO_SCREEN: &str = "No screen is on";
const SIGNED_OUT: &str = "Nobody is signed in to Windows";
pub const NO_CHROME: &str = "Chrome isn't installed on your PC";

fn restartable(app: &str) -> bool {
    matches!(app, "Steam Big Picture" | "Desktop")
}

fn default_fps() -> u32 {
    60
}
fn default_kbps() -> u32 {
    20_000
}

const IDLE_QUIT: Duration = Duration::from_secs(10 * 60);

pub const ENDED_ON_PC: &str = "The stream was ended on your PC.";
pub const TURNED_OFF: &str = "Gigaplay is turned off on your PC. Open Gigaplay on the PC and turn it on.";
pub const LOCKED: &str = "Enter your PC's PIN to play.";

struct Current {
    id: String,
    stop: watch::Sender<bool>,
    quit: Arc<AtomicBool>,
    why: Arc<Mutex<Option<&'static str>>>,
}

static CURRENT: Mutex<Option<Current>> = Mutex::new(None);
/// Sunshine puts the display back a moment after a close, also under an app started meanwhile.
static CLOSING: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());
static CLOSING_NOW: AtomicBool = AtomicBool::new(false);
static GENERATION: AtomicU64 = AtomicU64::new(0);
static LINGERING: AtomicBool = AtomicBool::new(false);
static LEFT_UNTIL: AtomicU64 = AtomicU64::new(0);
static OFF: AtomicBool = AtomicBool::new(false);
static PLAYING: Mutex<Option<String>> = Mutex::new(None);

pub fn playing() -> Option<String> {
    if phase().0 == Stream::None {
        return None;
    }
    PLAYING.lock().ok()?.clone()
}

pub fn lingering() -> bool {
    LINGERING.load(Ordering::SeqCst)
}

pub fn active() -> bool {
    CURRENT.lock().map(|c| c.is_some()).unwrap_or(false)
}

pub fn off() -> bool {
    OFF.load(Ordering::SeqCst)
}

pub const OFF_FILE: &str = "off";

fn off_file() -> PathBuf {
    state::data_dir().join(OFF_FILE)
}

pub fn restore_off() {
    OFF.store(off_file().exists(), Ordering::SeqCst);
}

pub fn set_off(off: bool) {
    OFF.store(off, Ordering::SeqCst);
    let kept = if off { std::fs::write(off_file(), b"") } else { std::fs::remove_file(off_file()) };
    if let Err(err) = kept
        && err.kind() != std::io::ErrorKind::NotFound
    {
        warn!("the off switch won't hold across a restart: {err}");
    }
}

fn left_file() -> PathBuf {
    state::data_dir().join("left-running")
}

fn set_left(until: Option<u64>) {
    LEFT_UNTIL.store(until.unwrap_or(0), Ordering::SeqCst);
    let _ = match until {
        Some(until) => std::fs::write(left_file(), until.to_string()),
        None => std::fs::remove_file(left_file()),
    };
}

fn wait_left(until: u64, now: u64) -> Duration {
    Duration::from_secs(until.saturating_sub(now)).min(IDLE_QUIT)
}

pub fn phase() -> (Stream, Option<u64>) {
    if CLOSING_NOW.load(Ordering::SeqCst) {
        (Stream::Closing, None)
    } else if active() {
        (Stream::Playing, None)
    } else if lingering() {
        (Stream::Left, Some(LEFT_UNTIL.load(Ordering::SeqCst).saturating_sub(crate::win::now_secs())))
    } else {
        (Stream::None, None)
    }
}

/// Together under the 20 s the media server waits.
const LINK_WITHIN: [Duration; 2] = [Duration::from_secs(6), Duration::from_secs(13)];

async fn data_socket(state: &State, session: &str) -> Result<(SplitSink<Line, Message>, SplitStream<Line>)> {
    let (device_id, device_key) = state.device()?;
    let hello = json!({ "t": "hello", "id": device_id, "key": device_key, "s": session });
    let server = state.server();
    let line = match open_line(&server, "/pc/data", &hello, LINK_WITHIN[0]).await {
        Ok(line) => line,
        Err(err) => {
            warn!(session, "{err:#}; trying once more");
            tokio::time::sleep(Duration::from_secs(1)).await;
            open_line(&server, "/pc/data", &hello, LINK_WITHIN[1]).await?
        }
    };
    Ok(line.split())
}

async fn refuse(session: &str, state: &State, why: &str) -> Result<()> {
    let (mut tx, _rx) = data_socket(state, session).await?;
    tx.send(Message::text(end_message(why).to_string())).await?;
    tx.close().await?;
    Ok(())
}

fn end_message(why: &str) -> Value {
    let mut end = json!({ "t": "end", "reason": why });
    if why == LOCKED {
        end["pin"] = json!(true);
    }
    end
}

pub fn start(params: StartParams, state: State) {
    let refused = if off() {
        Some(TURNED_OFF)
    } else if !crate::pin::open(params.car.as_deref()) {
        Some(LOCKED)
    } else {
        None
    };
    if let Some(why) = refused {
        info!(session = %params.s, why, "telling the car it can't play");
        tokio::spawn(async move {
            if let Err(err) = refuse(&params.s, &state, why).await {
                warn!(session = %params.s, "couldn't tell the car: {err:#}");
            }
        });
        return;
    }
    if let Ok(mut playing) = PLAYING.lock() {
        *playing = Some(params.app.clone().unwrap_or_else(|| "Steam Big Picture".to_string()));
    }
    let (stop_tx, stop_rx) = watch::channel(false);
    let quit = Arc::new(AtomicBool::new(false));
    let why = Arc::new(Mutex::new(None));
    // Taken now: a session that was taken over ends after the newer one has started.
    let generation = GENERATION.fetch_add(1, Ordering::SeqCst) + 1;
    LINGERING.store(false, Ordering::SeqCst);
    set_left(None);
    if let Ok(mut current) = CURRENT.lock() {
        let next = Current { id: params.s.clone(), stop: stop_tx, quit: quit.clone(), why: why.clone() };
        if let Some(old) = current.replace(next) {
            let _ = old.stop.send(true);
        }
    }
    // A PIN can have been set since the check above.
    if !crate::pin::open(params.car.as_deref()) {
        lock_out();
    }
    tokio::spawn(async move {
        let id = params.s.clone();
        match run(params, state.clone(), stop_rx, quit.clone(), why).await {
            Ok(()) => info!(session = %id, "session ended"),
            Err(err) => warn!(session = %id, "session failed: {err:#}"),
        }
        if let Ok(mut current) = CURRENT.lock()
            && current.as_ref().is_some_and(|c| c.id == id)
        {
            *current = None;
        }
        if GENERATION.load(Ordering::SeqCst) != generation {
            // What runs belongs to a newer session.
        } else if quit.load(Ordering::SeqCst) {
            quit_app(&state, Quit::KeepTrying).await;
        } else {
            quit_when_idle(state, generation, IDLE_QUIT);
        }
    });
}

pub fn end_from_pc(state: State, why: &'static str) {
    if end_current(why, true) {
        return;
    }
    GENERATION.fetch_add(1, Ordering::SeqCst);
    tokio::spawn(async move { quit_app(&state, Quit::KeepTrying).await });
}

/// Why the stream that is about to end by itself does.
pub fn explain(why: &'static str) {
    if let Ok(current) = CURRENT.lock()
        && let Some(mut reason) = current.as_ref().and_then(|c| c.why.lock().ok())
    {
        reason.get_or_insert(why);
    }
}

pub fn lock_out() {
    end_current(LOCKED, false);
}

fn end_current(why: &'static str, quit: bool) -> bool {
    let Ok(current) = CURRENT.lock() else { return false };
    let Some(c) = current.as_ref() else { return false };
    if let Ok(mut reason) = c.why.lock() {
        *reason = Some(why);
    }
    if quit {
        c.quit.store(true, Ordering::SeqCst);
    }
    let _ = c.stop.send(true);
    true
}

pub fn stop(id: &str, quit: bool) {
    if let Ok(current) = CURRENT.lock()
        && let Some(c) = current.as_ref()
        && c.id == id
    {
        if quit {
            c.quit.store(true, Ordering::SeqCst);
        }
        let _ = c.stop.send(true);
    }
}

pub async fn adopt_left_running(state: &State) {
    if active() || state.pairing.is_none() {
        return;
    }
    if crate::demand::controlled() && !crate::demand::running() {
        set_left(None);
        return;
    }
    let _held = crate::demand::keep(crate::demand::AFTER_ERRAND);
    let Ok(host) = sunshine::host(state).await else { return };
    let Ok(running) = host.current_game().await else { return };
    if running == 0 {
        set_left(None);
    } else if !active() {
        let noted = std::fs::read_to_string(left_file()).ok().and_then(|text| text.trim().parse::<u64>().ok());
        let wait = noted.map_or(IDLE_QUIT, |until| wait_left(until, crate::win::now_secs()));
        info!(running, secs = wait.as_secs(), "an app is still running with no car (left before this start): closing it then unless the car comes back");
        quit_when_idle(state.clone(), GENERATION.load(Ordering::SeqCst), wait);
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Quit {
    Once,
    KeepTrying,
}

const QUIT_AGAIN_AFTER: [Duration; 5] =
    [Duration::from_secs(2), Duration::from_secs(5), Duration::from_secs(10), Duration::from_secs(20), Duration::from_secs(40)];

struct Closing;

impl Drop for Closing {
    fn drop(&mut self) {
        CLOSING_NOW.store(false, Ordering::SeqCst);
    }
}

async fn quit_app(state: &State, quit: Quit) {
    let _closing = CLOSING.lock().await;
    CLOSING_NOW.store(true, Ordering::SeqCst);
    let _now = Closing;
    LINGERING.store(false, Ordering::SeqCst);
    if crate::demand::controlled() && !crate::demand::running() {
        set_left(None);
        return;
    }
    let _held = crate::demand::keep(crate::demand::AFTER_ERRAND);
    let generation = GENERATION.load(Ordering::SeqCst);
    let mut again = QUIT_AGAIN_AFTER.iter();
    loop {
        let err = match quit_once(state).await {
            Ok(()) => {
                info!("quit the app on this PC");
                set_left(None);
                return;
            }
            Err(err) => err,
        };
        let Some(wait) = again.next().filter(|_| quit == Quit::KeepTrying) else {
            warn!("couldn't quit the app: {err:#}");
            if quit == Quit::KeepTrying {
                crate::demand::unready();
                set_left(Some(crate::win::now_secs()));
            }
            return;
        };
        debug!("couldn't quit the app yet, trying again in {wait:?}: {err:#}");
        let until = Instant::now() + *wait;
        while Instant::now() < until {
            tokio::time::sleep(Duration::from_millis(500)).await;
            if GENERATION.load(Ordering::SeqCst) != generation {
                info!("the car is back; the app is its stream's now");
                return;
            }
        }
    }
}

async fn quit_once(state: &State) -> Result<()> {
    let Err(err) = sunshine::close_app(state).await else { return Ok(()) };
    debug!("quit through Sunshine's settings API: {err:#}");
    sunshine::cancel(state).await
}

fn quit_when_idle(state: State, generation: u64, wait: Duration) {
    LINGERING.store(true, Ordering::SeqCst);
    set_left(Some(crate::win::now_secs() + wait.as_secs()));
    tokio::spawn(async move {
        tokio::time::sleep(wait).await;
        if GENERATION.load(Ordering::SeqCst) == generation && !active() {
            info!("nobody came back to the game; quitting it");
            quit_app(&state, Quit::KeepTrying).await;
        }
    });
}

/// The media server drops a connection whose pings go unanswered, and only reading answers them.
async fn hearing<S, T>(session: &str, ws_rx: &mut S, early: &mut Vec<Message>, start: impl Future<Output = T>) -> T
where
    S: futures_util::Stream<Item = Result<Message, tokio_tungstenite::tungstenite::Error>> + Unpin,
{
    let mut start = pin!(start);
    let mut open = true;
    loop {
        select! {
            done = &mut start => return done,
            message = ws_rx.next(), if open => match message {
                Some(Ok(message @ (Message::Text(_) | Message::Binary(_)))) => early.push(message),
                Some(Ok(Message::Close(_)) | Err(_)) | None => {
                    info!("the car's connection closed while the stream was starting");
                    open = false;
                    stop(session, false);
                }
                Some(Ok(_)) => {}
            },
        }
    }
}

async fn run(params: StartParams, state: State, mut stop: watch::Receiver<bool>, quit: Arc<AtomicBool>, why: Arc<Mutex<Option<&'static str>>>) -> Result<()> {
    let (mut ws_tx, mut ws_rx) = data_socket(&state, &params.s).await?;
    let ended = || end_message(why.lock().ok().and_then(|mut why| why.take()).unwrap_or("ended"));

    let (out, mut out_rx) = tokio::sync::mpsc::unbounded_channel::<Message>();
    let writer = tokio::spawn(async move {
        while let Some(message) = out_rx.recv().await {
            if ws_tx.send(message).await.is_err() {
                break;
            }
        }
        let _ = ws_tx.close().await;
    });

    let mut early = Vec::new();
    let held = hearing(&params.s, &mut ws_rx, &mut early, crate::demand::hold(&state, crate::demand::AFTER_LOOK)).await;
    let mut held = match held {
        Ok(held) => held,
        Err(err) => {
            send_json(&out, &json!({ "t": "end", "reason": format!("Sunshine didn't start: {err:#}") }));
            drop(out);
            let _ = tokio::time::timeout(Duration::from_secs(5), writer).await;
            return Err(err);
        }
    };
    let mut page = None;
    let mut adapt = Adapt::new(params.kbps, params.max.unwrap_or(params.kbps));
    let mut tries = 1;
    let mut picture_tries = 0;
    let result = loop {
        let attempt = StartParams { kbps: adapt.kbps, ..params.clone() };
        let connecting = async {
            let (mut tried, since) = (0, Instant::now());
            loop {
                tried += 1;
                match connect_stream(&attempt, &state, Some(&stop)).await {
                    Err(err) if tried < tries && since.elapsed() < RESUME_WITHIN && !*stop.borrow() => {
                        debug!("resume at {} kbps, try {tried}: {err:#}", attempt.kbps);
                        tokio::time::sleep(Duration::from_millis(700)).await;
                    }
                    other => break other,
                }
            }
        };
        let connected = hearing(&params.s, &mut ws_rx, &mut early, connecting).await;
        tries = 4;
        match connected {
            Ok(Started { stream, mut ready, app, shown }) => {
                ready["kbps"] = json!(adapt.kbps);
                info!(%ready, "stream started");
                held.played();
                send_json(&out, &ready);
                // Not earlier: a session stopped as it started would take the page from the newer one.
                page.get_or_insert_with(|| crate::pagepipe::car_on(&out));
                let before = futures_util::stream::iter(std::mem::take(&mut early).into_iter().map(Ok));
                let mut car = before.chain(&mut ws_rx);
                let outcome = relay(stream, shown, &out, &mut car, &mut stop, &quit, &mut adapt, restartable(&app), &attempt, &state).await;
                drop(car);
                match outcome {
                    Ok(Outcome::Quality(kbps)) if !*stop.borrow() => {
                        info!(kbps, "changing quality");
                        continue;
                    }
                    Ok(Outcome::NoPicture) if !*stop.borrow() => {
                        if picture_tries < PICTURE_TRIES {
                            picture_tries += 1;
                            info!(picture_tries, "starting the stream again for its picture");
                            continue;
                        }
                        held.failed();
                        send_json(&out, &json!({ "t": "end", "reason": "Your PC isn't sending a picture. Try again." }));
                        break Ok(());
                    }
                    Ok(Outcome::NoScreen) if !*stop.borrow() => {
                        send_json(&out, &end_message(if crate::win::signed_out() { SIGNED_OUT } else { NO_SCREEN }));
                        break Ok(());
                    }
                    Ok(Outcome::CloseGame) if !*stop.borrow() => {
                        let closing = async {
                            quit_app(&state, Quit::Once).await;
                            tokio::time::sleep(Duration::from_millis(1500)).await;
                        };
                        hearing(&params.s, &mut ws_rx, &mut early, closing).await;
                        if *stop.borrow() {
                            send_json(&out, &ended());
                            break Ok(());
                        }
                        info!("starting the app again after Close game");
                        continue;
                    }
                    Ok(_) => {
                        send_json(&out, &ended());
                        break Ok(());
                    }
                    Err(err) => {
                        send_json(&out, &ended());
                        break Err(err);
                    }
                }
            }
            Err(_) if *stop.borrow() => {
                send_json(&out, &ended());
                break Ok(());
            }
            Err(err) => {
                held.failed();
                send_json(&out, &if crate::win::signed_out() { end_message(SIGNED_OUT) } else { json!({ "t": "end", "reason": format!("{err:#}") }) });
                break Err(err);
            }
        }
    };

    drop(page);
    drop(out);
    let _ = tokio::time::timeout(Duration::from_secs(5), writer).await;
    result
}

struct Started {
    stream: MoonlightStream,
    ready: Value,
    app: String,
    shown: Option<sunshine::Shown>,
}

const START_WITHIN: Duration = Duration::from_secs(90);
const CONNECT_WITHIN: Duration = Duration::from_secs(20);
const RESUME_WITHIN: Duration = Duration::from_secs(10);

async fn connect_stream(params: &StartParams, state: &State, stop: Option<&watch::Receiver<bool>>) -> Result<Started> {
    let picture_only = stop.is_none();
    if state.pairing.is_none() {
        bail!("Gigaplay isn't paired with Sunshine on this PC; run the installer again");
    }
    if !picture_only {
        let since = Instant::now();
        drop(CLOSING.lock().await);
        if since.elapsed() > Duration::from_millis(50) {
            info!(waited = ?since.elapsed(), "waited for the last app to close");
        }
    }
    // Reads what runs, so not before the close.
    let host = sunshine::host(state).await.context("Sunshine isn't answering")?;

    let apps = host.app_list().await.context("list Sunshine's apps")?;
    let wanted = params.app.as_deref().unwrap_or("Steam Big Picture");
    let app = apps
        .iter()
        .find(|app| app.title == wanted)
        .or_else(|| apps.iter().find(|app| app.title.eq_ignore_ascii_case("Steam Big Picture")))
        .or_else(|| apps.first())
        .ok_or_else(|| anyhow!("Sunshine has no apps to start"))?;
    if stop.is_some_and(|stop| *stop.borrow()) {
        bail!("stopped before the app started");
    }
    let running = host.current_game().await.unwrap_or(0);
    if picture_only && running != app.id.0 {
        bail!("{} isn't running any more", app.title);
    }
    if running != 0 && running != app.id.0 {
        info!(running, wanted = %app.title, "closing the other app first");
        quit_app(state, Quit::Once).await;
        tokio::time::sleep(Duration::from_millis(1500)).await;
    }
    if running != app.id.0 {
        closer::mark_start();
        crate::games::note_started(&app.title);
        screenpipe::pick(Pick::None);
    }

    let mut settings = stream_settings(params, picture_only);
    settings.adjust_for_server(host.version().await?, &host.gfe_version().await?, host.server_codec_mode_support().await?)?;
    info!(?settings, app = %app.title, "starting stream");
    let shown = sunshine::shown();
    let keys = (AesKey::new_random(&RustCryptoBackend)?, AesIv::new_random(&RustCryptoBackend)?);
    let starting = host.start_stream(AppId(app.id.0), &settings, keys.0, keys.1, MoonlightStreamSetup::launch_query_parameters());
    let asked = Instant::now();
    let started = within(START_WITHIN, starting).await;
    if started.is_err() && asked.elapsed() >= START_WITHIN && running != app.id.0 && !stop.is_some_and(|stop| *stop.borrow()) {
        warn!("Sunshine is still starting the app: closing it, or it would come up with no car");
        quit_app(state, Quit::Once).await;
    }
    let config = started.context("Sunshine couldn't start the app")?;
    let connecting = MoonlightStream::connect(config, settings, Arc::new(RustCryptoBackend), VideoCapabilities::default());
    let stream = within(CONNECT_WITHIN, connecting).await.context("connect to Sunshine's stream")?;

    let audio = stream.audio_setup();
    let video = stream.video_setup();
    info!(format = ?video.format, "stream video format");
    let ready = json!({
        "t": "ready",
        "format": video.format as u32,
        "w": params.w,
        "h": params.h,
        "fps": params.fps,
        "app": app.title,
        "audio": {
            "rate": audio.sample_rate,
            "channels": audio.channel_count,
            "streams": audio.streams,
            "coupled": audio.coupled_streams,
            "samples": audio.samples_per_frame,
            "mapping": audio.mapping.to_vec(),
        },
    });
    Ok(Started { stream, ready, app: app.title.clone(), shown })
}

fn stream_settings(params: &StartParams, picture_only: bool) -> MoonlightStreamSettings {
    let formats = if params.hevc { VideoFormats::H264 | VideoFormats::H265 } else { VideoFormats::H264 };
    let pads = if picture_only { ActiveGamepads::empty() } else { ActiveGamepads::GAMEPAD_1 };
    MoonlightStreamSettings {
        width: params.w,
        height: params.h,
        fps: params.fps,
        fps_x100: params.fps * 100,
        bitrate: params.kbps,
        packet_size: 1024,
        streaming_remotely: StreamingConfig::Auto,
        supported_video_formats: formats,
        hdr: false,
        color_space: ColorSpace::Rec709,
        color_range: ColorRange::Limited,
        audio_config: AudioConfig::STEREO,
        local_audio_play_mode: false,
        encryption_flags: EncryptionFlags::AUDIO | EncryptionFlags::FOUNDATION_MICROPHONE,
        sops: true,
        gamepads_attached: pads,
        gamepads_persist_after_disconnect: false,
        enable_mic: false,
    }
}

#[derive(Deserialize)]
#[serde(tag = "t")]
enum FromCar {
    #[serde(rename = "idr")]
    Idr,
    #[serde(rename = "stop")]
    Stop {
        #[serde(default)]
        quit: bool,
    },
    #[serde(rename = "close_game")]
    CloseGame,
    #[serde(rename = "pads")]
    Pads {
        #[serde(default)]
        pads: Value,
    },
    #[serde(rename = "osk")]
    Osk,
    #[serde(rename = "type")]
    Type {
        #[serde(default)]
        back: u32,
        #[serde(default)]
        s: String,
    },
    #[serde(rename = "keys")]
    Keys { vk: Vec<u16> },
    #[serde(rename = "page")]
    Page,
    #[serde(rename = "screen")]
    Screen { id: Id },
    #[serde(rename = "screen_pics")]
    ScreenPics,
    #[serde(rename = "screens_follow")]
    ScreensFollow,
    #[serde(other)]
    Other,
}

struct Feed {
    stream: MoonlightStream,
    kbps: u32,
}

type OpenFuture = Pin<Box<dyn Future<Output = Result<Started>> + Send>>;

enum Switch {
    Opening(u32, OpenFuture),
    Waiting(Box<Feed>),
    ToMain,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Src {
    Main,
    Alt,
    Next,
}

const SWITCH_TIMEOUT: Duration = Duration::from_secs(6);
/// Sunshine hears a replaced stream close only while it is still driven.
const RETIRE_FOR: Duration = Duration::from_secs(2);
const STOP_GRACE: Duration = Duration::from_secs(1);

async fn next_of(feed: &mut Option<Feed>) -> Result<MoonlightStreamEvent> {
    match feed {
        Some(feed) => Ok(feed.stream.drive().await?),
        None => std::future::pending().await,
    }
}

async fn next_of_retiring(retiring: &mut Option<(Feed, Instant)>) -> bool {
    match retiring {
        Some((feed, _)) => feed.stream.drive().await.is_err(),
        None => std::future::pending().await,
    }
}

enum SwitchStep {
    Opened(Result<Box<Started>>),
    Event(Result<MoonlightStreamEvent>),
}

async fn next_of_switch(switch: &mut Option<Switch>) -> SwitchStep {
    match switch {
        Some(Switch::Opening(_, opening)) => SwitchStep::Opened(opening.as_mut().await.map(Box::new)),
        Some(Switch::Waiting(feed)) => SwitchStep::Event(feed.stream.drive().await.map_err(anyhow::Error::from)),
        _ => std::future::pending().await,
    }
}

struct Gate {
    closed: Option<Instant>,
    asked: Instant,
    opened: Instant,
    congested: Option<Instant>,
}

enum Pass {
    Send,
    Skip,
    Keyframe,
    Closed,
}

impl Gate {
    fn new(now: Instant) -> Self {
        Self { closed: None, asked: now, opened: now, congested: None }
    }

    fn frame(&mut self, latency: &mut Latency, keyframe: bool, now: Instant, kbps: u32) -> Pass {
        if let Some(since) = self.closed {
            if now.duration_since(since) >= REBASE_AFTER && latency.queued(now) > CAUGHT_UP && !latency.stalled(now) {
                debug!("still behind without video: the link is slower now");
                latency.rebase();
            }
            if latency.queued(now) > CAUGHT_UP {
                return Pass::Skip;
            }
            if keyframe {
                info!(closed_for = ?now.duration_since(since), "car caught up, video again");
                self.closed = None;
                self.opened = now;
                return Pass::Send;
            }
            if now.duration_since(self.asked) < KEYFRAME_EVERY {
                return Pass::Skip;
            }
            self.asked = now;
            return Pass::Keyframe;
        }
        let close = match latency.backlog(now) {
            Backlog::Clear => {
                self.congested = None;
                false
            }
            Backlog::Congested => {
                let since = *self.congested.get_or_insert(now);
                now.duration_since(since) >= CONGESTED_FOR && now.duration_since(self.opened) >= KEYFRAME_GRACE
            }
            Backlog::Severe => true,
        };
        if !close {
            return Pass::Send;
        }
        warn!(queued = ?latency.queued(now), kbps, "car is behind, holding video until it catches up");
        self.congested = None;
        self.closed = Some(now);
        Pass::Closed
    }
}

struct Feeds {
    main: Feed,
    alt: Option<Feed>,
    switch: Option<Switch>,
    switch_since: Instant,
    coming: Coming,
    retiring: Option<(Feed, Instant)>,
}

impl Feeds {
    fn picture(&mut self) -> &mut MoonlightStream {
        match self.alt.as_mut() {
            Some(alt) => &mut alt.stream,
            None => &mut self.main.stream,
        }
    }

    fn picture_kbps(&self) -> u32 {
        self.alt.as_ref().map_or(self.main.kbps, |a| a.kbps)
    }

    fn of(&mut self, src: Src) -> Option<&mut MoonlightStream> {
        match src {
            Src::Main => Some(&mut self.main.stream),
            Src::Alt => self.alt.as_mut().map(|a| &mut a.stream),
            Src::Next => match self.switch.as_mut() {
                Some(Switch::Waiting(f)) => Some(&mut f.stream),
                _ => None,
            },
        }
    }

    fn dark(&self) -> bool {
        self.switch.is_some() && self.coming.dark()
    }

    fn light(&mut self, now: Instant) -> bool {
        if !self.dark() {
            return false;
        }
        let coming = if matches!(self.switch, Some(Switch::ToMain)) { Src::Main } else { Src::Next };
        if let Some(stream) = self.of(coming) {
            let _ = stream.send_raw(ControlPacket::RequestIdr);
        }
        self.coming.compare(now)
    }

    fn free(&self, now: Instant) -> bool {
        self.switch.is_none() && !self.coming.rests(now)
    }

    fn give_up(&mut self, now: Instant) -> Option<u32> {
        if !self.dark() || !self.coming.over(now) {
            return None;
        }
        if let Some(Switch::Waiting(feed)) = self.switch.take() {
            self.retire(*feed, now);
        }
        Some(self.picture_kbps())
    }

    fn retire(&mut self, mut feed: Feed, now: Instant) {
        let _ = feed.stream.disconnect();
        self.retiring = Some((feed, now));
    }

    fn plan(&mut self, kbps: u32, params: &StartParams, state: &State, out: &UnboundedSender<Message>) {
        info!(kbps, "the car's connection: switching quality");
        send_json(out, &json!({ "t": "quality", "kbps": kbps, "seamless": true }));
        self.switch_since = Instant::now();
        self.coming = Coming::default();
        if kbps == self.main.kbps {
            if self.alt.is_some() {
                self.switch = Some(Switch::ToMain);
                let _ = self.main.stream.send_raw(ControlPacket::RequestIdr);
            }
        } else {
            let attempt = StartParams { kbps, ..params.clone() };
            let state = state.clone();
            self.switch = Some(Switch::Opening(kbps, Box::pin(async move { connect_stream(&attempt, &state, None).await })));
        }
    }

    fn disconnect_all(&mut self) {
        let _ = self.main.stream.disconnect();
        if let Some(alt) = self.alt.as_mut() {
            let _ = alt.stream.disconnect();
        }
        if matches!(self.switch, Some(Switch::Opening(..))) {
            self.switch = None;
        }
        if let Some(Switch::Waiting(f)) = self.switch.as_mut() {
            let _ = f.stream.disconnect();
        }
    }

    fn waiting_alive(&mut self) -> bool {
        match self.switch.as_mut() {
            Some(Switch::Waiting(f)) => f.stream.is_alive(),
            _ => false,
        }
    }

    fn others_closed(&mut self) -> bool {
        self.alt.as_mut().is_none_or(|a| !a.stream.is_alive()) && !self.waiting_alive() && self.retiring.as_mut().is_none_or(|(r, _)| !r.stream.is_alive())
    }
}

#[allow(clippy::too_many_arguments)]
async fn relay<S>(
    stream: MoonlightStream,
    before: Option<sunshine::Shown>,
    out: &UnboundedSender<Message>,
    ws_rx: &mut S,
    stop: &mut watch::Receiver<bool>,
    quit: &AtomicBool,
    adapt: &mut Adapt,
    can_restart: bool,
    params: &StartParams,
    state: &State,
) -> Result<Outcome>
where
    S: futures_util::Stream<Item = Result<Message, tokio_tungstenite::tungstenite::Error>> + Unpin,
{
    let mut stats_ticker = pin!(interval(Duration::from_secs(1)));
    let mut ticks: u64 = 0;
    let mut frames_at_log: u64 = 0;
    let mut holds_at_log: u64 = 0;
    let mut holds: u64 = 0;
    let mut was_holding = false;
    let mut audio: u64 = 0;
    let mut audio_at_log: u64 = 0;
    let mut ping_ticker = pin!(interval(Duration::from_millis(100)));
    let mut latency = Latency::default();

    let start = Instant::now();
    let mut feeds = Feeds { main: Feed { stream, kbps: adapt.kbps }, alt: None, switch: None, switch_since: start, coming: Coming::default(), retiring: None };
    let mut gate = Gate::new(start);
    let mut stopped = false;
    let mut stopped_at: Option<Instant> = None;
    let mut connected = [false; 4];
    let app = params.app.as_deref().unwrap_or("Steam Big Picture");
    let pad_type = controller_for(app);
    let desktop = app == "Desktop";
    // A game started without a controller may never notice one.
    let pad_at_start = !desktop && !crate::games::is_site(app);
    let mut frames: u64 = 0;
    let mut pictured = false;
    let mut change: Option<u32> = None;
    let mut close_game = false;
    let mut no_picture = false;
    let mut no_screen = false;
    let mut still = Still::default();
    let mut osk_check: Option<Instant> = None;
    let mut silence = Silence::default();
    let (listen, mut listened) = tokio::sync::mpsc::unbounded_channel();
    let mut fingers = Fingers::default();
    let mut showing = Showing::new(desktop, screenpipe::picked(), screenpipe::remembered(), before);
    let mut helper = screenpipe::listen();
    let mut sizing: Option<u32> = None;
    let mut pictures: VecDeque<Vec<u8>> = VecDeque::new();

    macro_rules! stop_all {
        () => {{
            stopped = true;
            stopped_at.get_or_insert_with(Instant::now);
            for up in fingers.lift() {
                pointer(&mut feeds.main.stream, Some(up));
            }
            feeds.disconnect_all();
        }};
    }
    macro_rules! reconnect {
        ($kbps:expr) => {{
            let kbps = $kbps;
            info!(kbps, "the car's connection: switching quality (reconnecting)");
            send_json(out, &json!({ "t": "quality", "kbps": kbps }));
            change = Some(kbps);
            stop_all!();
        }};
    }
    macro_rules! carry_out {
        ($todo:expr) => {{
            let mut todo = VecDeque::from($todo);
            while let Some(each) = todo.pop_front() {
                match each {
                    Do::Lift => {
                        for up in fingers.lift() {
                            pointer(&mut feeds.main.stream, Some(up));
                        }
                    }
                    Do::Show(id) => {
                        sizing = screenpipe::ask(What::Show { id, w: params.w, h: params.h });
                        if sizing.is_none() {
                            todo.extend(showing.sized(Instant::now()));
                        }
                    }
                    Do::Look => {
                        screenpipe::ask(What::Look(true));
                    }
                    Do::Press(number) => keys::press(&mut feeds.main.stream, &keys::screen(number)),
                    Do::Keyframe => {
                        let _ = feeds.picture().send_raw(ControlPacket::RequestIdr);
                    }
                    Do::Tell(message) => send_json(out, &message),
                    Do::Pick(pick) => screenpipe::pick(pick),
                    Do::Remember(id) => {
                        tokio::task::spawn_blocking(move || screenpipe::remember(id));
                    }
                    Do::NewStream => reconnect!(adapt.kbps),
                    Do::NoScreen => {
                        info!("the picture stands still and no screen is on");
                        no_screen = true;
                        stop_all!();
                    }
                }
            }
        }};
    }
    macro_rules! begin {
        () => {{
            let on = showing.screens().len();
            let missing = on > 0 && sunshine::note().is_some_and(|note| note.screens > on);
            let shown = if missing || on > 1 { sunshine::shown() } else { None };
            carry_out!(showing.begin(shown, missing, Instant::now()));
        }};
    }

    loop {
        let now = Instant::now();
        (showing.quality, showing.still) = (feeds.switch.is_some() && !feeds.dark(), still.told);
        latency.expire(now);
        for up in fingers.quiet(now) {
            pointer(&mut feeds.main.stream, Some(up));
        }

        if feeds.retiring.as_mut().is_some_and(|(r, since)| !r.stream.is_alive() || now.duration_since(*since) >= RETIRE_FOR) {
            feeds.retiring = None;
        }
        if stopped {
            if (!feeds.main.stream.is_alive() && feeds.others_closed()) || stopped_at.is_some_and(|t| now.duration_since(t) >= STOP_GRACE) {
                break;
            }
        } else {
            if !feeds.main.stream.is_alive() {
                break;
            }
            if pad_at_start && !connected[0] && showing.controller_may_arrive(now) {
                pad_arrival(&mut feeds.main.stream, 0, &mut connected, pad_type);
            }
            if !pictured && now.duration_since(start) >= NO_PICTURE {
                warn!("no picture from Sunshine in {} s", NO_PICTURE.as_secs());
                no_picture = true;
                stop_all!();
                continue;
            }
            if feeds.alt.as_mut().is_some_and(|a| !a.stream.is_alive()) {
                warn!("the second stream ended; the first one's picture again");
                feeds.alt = None;
                if matches!(feeds.switch, Some(Switch::ToMain)) {
                    feeds.switch = None;
                }
                adapt.set(feeds.main.kbps, now);
                let _ = feeds.main.stream.send_raw(ControlPacket::RequestIdr);
            }
            let waiting_died = matches!(feeds.switch, Some(Switch::Waiting(_))) && !feeds.waiting_alive();
            if waiting_died || (feeds.switch.is_some() && !feeds.dark() && now.duration_since(feeds.switch_since) >= SWITCH_TIMEOUT) {
                warn!(kbps = adapt.kbps, "the new stream didn't take over; reconnecting instead");
                reconnect!(adapt.kbps);
                continue;
            }
            if feeds.free(now)
                && !showing.moving()
                && gate.closed.is_some_and(|since| now.duration_since(since) >= LONG_HOLD)
                && let Some(kbps) = adapt.on_long_hold(now)
            {
                feeds.plan(kbps, params, state, out);
            }
        }
        let main_alive = feeds.main.stream.is_alive();

        let media: Option<(Src, MoonlightStreamEvent)> = select! {
            result = feeds.main.stream.drive(), if main_alive => Some((Src::Main, result?)),
            result = next_of(&mut feeds.alt) => match result {
                Ok(event) => Some((Src::Alt, event)),
                Err(err) => {
                    debug!("second stream: {err:#}");
                    if let Some(mut alt) = feeds.alt.take() {
                        let _ = alt.stream.disconnect();
                    }
                    if !stopped {
                        adapt.set(feeds.main.kbps, now);
                        let _ = feeds.main.stream.send_raw(ControlPacket::RequestIdr);
                    }
                    None
                }
            },
            step = next_of_switch(&mut feeds.switch) => match step {
                SwitchStep::Opened(Ok(started)) => {
                    let kbps = match feeds.switch {
                        Some(Switch::Opening(kbps, _)) => kbps,
                        _ => adapt.kbps,
                    };
                    debug!(kbps, took = ?feeds.switch_since.elapsed(), "second stream open, waiting for its keyframe");
                    feeds.switch = Some(Switch::Waiting(Box::new(Feed { stream: started.stream, kbps })));
                    None
                }
                SwitchStep::Opened(Err(err)) => {
                    feeds.switch = None;
                    warn!("couldn't open a second stream: {err:#}");
                    if !stopped {
                        reconnect!(adapt.kbps);
                    }
                    None
                }
                SwitchStep::Event(Ok(event)) => Some((Src::Next, event)),
                SwitchStep::Event(Err(err)) => {
                    debug!("new stream: {err:#}");
                    if let Some(Switch::Waiting(mut f)) = feeds.switch.take() {
                        let _ = f.stream.disconnect();
                    }
                    if !stopped {
                        reconnect!(adapt.kbps);
                    }
                    None
                }
            },
            failed = next_of_retiring(&mut feeds.retiring) => {
                if failed {
                    feeds.retiring = None;
                }
                None
            }
            _ = ping_ticker.tick() => {
                let _ = out.send(Message::binary(packet(PING, &latency.ping(Instant::now()))));
                if !stopped {
                    if showing.moving() && let Some(shown) = sunshine::shown() {
                        carry_out!(showing.captured(shown, Instant::now()));
                    }
                    carry_out!(showing.tick(Instant::now()));
                    if feeds.light(Instant::now()) {
                        carry_out!(showing.doubt());
                    }
                    if !showing.moving()
                        && let Some(kbps) = feeds.give_up(Instant::now())
                    {
                        info!(kbps, "nothing moves on the screen: the quality stays");
                        adapt.stays(kbps, Instant::now());
                        send_json(out, &json!({ "t": "quality", "kbps": kbps, "seamless": true }));
                    }
                    // One at a time, or the video would wait behind them.
                    if latency.queued(Instant::now()) <= CAUGHT_UP && let Some(picture) = pictures.pop_front() {
                        let _ = out.send(Message::binary(picture));
                    }
                    if let Some(message) = still.tick(Instant::now()) {
                        send_json(out, &message);
                    }
                }
                None
            }
            _ = stats_ticker.tick() => {
                let now = Instant::now();
                if !stopped && feeds.free(now) && gate.closed.is_none() && !showing.moving()
                    && let Some(kbps) = adapt.tick(now) {
                        feeds.plan(kbps, params, state, out);
                    }
                if !stopped && showing.unsure()
                    && let Some(shown) = sunshine::shown() {
                        carry_out!(showing.captured(shown, now));
                    }
                if !stopped && silence.second(audio) {
                    let listen = listen.clone();
                    tokio::task::spawn_blocking(move || listen.send(sound::playing()));
                } else if let Some(back) = silence.back() {
                    info!("the sound is back");
                    send_json(out, &back);
                }
                let spread = latency.spread();
                if osk_check.is_some_and(|at| now >= at) {
                    osk_check = None;
                    if keys::on_screen_keyboard_open() {
                        info!("keyboard button: the On-Screen Keyboard is open");
                    } else {
                        warn!("keyboard button: the On-Screen Keyboard didn't open (Ctrl + Windows + O)");
                    }
                }
                if gate.closed.is_some() && !was_holding {
                    holds += 1;
                }
                was_holding = gate.closed.is_some();
                ticks += 1;
                if ticks.is_multiple_of(10) {
                    let ms = |d: Duration| d.as_millis() as u64;
                    info!(
                        car_rtt_low = spread.map(|s| ms(s.0)),
                        car_rtt_mid = spread.map(|s| ms(s.1)),
                        car_rtt_high = spread.map(|s| ms(s.2)),
                        fps = (frames - frames_at_log) / 10,
                        kbps = feeds.picture_kbps(),
                        holds = holds - holds_at_log,
                        audio = audio - audio_at_log,
                        "latency"
                    );
                    frames_at_log = frames;
                    holds_at_log = holds;
                    audio_at_log = audio;
                }
                send_json(out, &json!({
                    "t": "rtt",
                    "car_ms": spread.map(|s| s.1.as_millis() as u64),
                    "queue_ms": latency.queued(now).as_millis() as u64,
                    "frames": frames,
                    "holding": gate.closed.is_some(),
                    "kbps": feeds.picture_kbps(),
                }));
                None
            }
            Some(heard) = helper.recv(), if !stopped => {
                let late = showing.pictured() && showing.screens().is_empty();
                carry_out!(match heard {
                    Heard::Screens(screens) => showing.heard_screens(screens, Instant::now()),
                    Heard::Done(n) if sizing == Some(n) => showing.sized(Instant::now()),
                    Heard::Done(_) => Vec::new(),
                    Heard::Game(id) => showing.game_on(id, Instant::now()),
                    Heard::Picture(picture) => {
                        pictures.push_back(picture);
                        Vec::new()
                    }
                });
                if late && !stopped && !showing.screens().is_empty() {
                    begin!();
                }
                None
            }
            Some(playing) = listened.recv(), if !stopped => {
                if let Some(missing) = silence.hear(playing) {
                    warn!(broken = %missing["broken"], "sound plays on the PC and doesn't reach the car");
                    send_json(out, &missing);
                }
                None
            }
            changed = stop.changed(), if !stopped => {
                if changed.is_err() || *stop.borrow() {
                    info!("asked to stop");
                    stop_all!();
                }
                None
            }
            message = ws_rx.next(), if !stopped => {
                let message = match message {
                    Some(Ok(message)) => message,
                    _ => {
                        info!("the car's connection closed");
                        stop_all!();
                        continue;
                    }
                };
                match message {
                    Message::Binary(data) => match data.first() {
                        Some(&PAD) if data.len() >= 16 => {
                            if connected[usize::from(data[1].min(3))] || showing.controller_may_arrive(Instant::now()) {
                                pad(&mut feeds.main.stream, &data, &mut connected, pad_type);
                            }
                        }
                        Some(&PONG) => latency.pong(&data[1..], Instant::now()),
                        Some(&(MOUSE_TO..=MOUSE_BY)) if showing.moving() && !lets_go(&data) => {}
                        Some(&(MOUSE_TO | MOUSE_BY | MOUSE_BUTTON | MOUSE_SCROLL | MOUSE_HSCROLL)) => pointer(&mut feeds.main.stream, mouse_event(&data)),
                        Some(&TOUCH) => pointer(&mut feeds.main.stream, fingers.touch(touch_event(&data), Instant::now())),
                        _ => {}
                    },
                    Message::Text(text) => match serde_json::from_str::<FromCar>(text.as_str()) {
                        Ok(FromCar::Idr) => {
                            let _ = feeds.picture().send_raw(ControlPacket::RequestIdr);
                        }
                        Ok(FromCar::Stop { quit: end }) => {
                            info!(end, "the car stopped the stream");
                            if end {
                                quit.store(true, Ordering::SeqCst);
                            }
                            stop_all!();
                        }
                        Ok(FromCar::CloseGame) if can_restart => {
                            info!("Close game: closing the games, then starting the app again");
                            send_json(out, &json!({ "t": "closing" }));
                            close_game = true;
                            stop_all!();
                        }
                        Ok(FromCar::CloseGame) => {
                            info!("Close game in a game's own app: same as End");
                            quit.store(true, Ordering::SeqCst);
                            stop_all!();
                        }
                        Ok(FromCar::Pads { pads }) => info!(%pads, "the car's controllers"),
                        Ok(FromCar::Osk) => {
                            let open = keys::on_screen_keyboard_open();
                            info!(open, "keyboard button: pressing Ctrl + Windows + O");
                            keys::press(&mut feeds.main.stream, &keys::ON_SCREEN_KEYBOARD);
                            osk_check = (!open).then(|| Instant::now() + Duration::from_millis(1500));
                        }
                        Ok(FromCar::Type { back, s }) => keys::type_text(&mut feeds.main.stream, back, &s),
                        Ok(FromCar::Keys { vk }) if !vk.is_empty() && vk.len() <= 4 && vk.iter().all(|&k| keys::phone_key(k)) => {
                            keys::press(&mut feeds.main.stream, &vk);
                        }
                        Ok(FromCar::Page) => crate::pagepipe::from_car(text.as_str()),
                        Ok(FromCar::Screen { id }) => carry_out!(showing.tap(id, Instant::now())),
                        Ok(FromCar::ScreensFollow) => {
                            if showing.follow() {
                                screenpipe::ask(What::Follow(true));
                            }
                        }
                        Ok(FromCar::ScreenPics) => {
                            pictures.clear();
                            screenpipe::ask(What::Pics(showing.others()));
                        }
                        _ => {}
                    },
                    Message::Close(_) => {
                        info!("the car closed the stream");
                        stop_all!();
                    }
                    _ => {}
                }
                None
            }
        };

        let Some((src, event)) = media else { continue };
        match event {
            MoonlightStreamEvent::Audio(AudioStreamEvent::OnFrame(frame)) => {
                if src != Src::Main || stopped {
                    continue;
                }
                audio += 1;
                let _ = out.send(Message::binary(packet(AUDIO, &frame.buffer)));
            }
            MoonlightStreamEvent::Video(VideoStreamEvent::SignalIdr) => {
                if let Some(Err(err)) = feeds.of(src).map(|stream| stream.send_raw(ControlPacket::RequestIdr)) {
                    warn!("keyframe request failed: {err}");
                }
            }
            MoonlightStreamEvent::Video(VideoStreamEvent::OnFrame(frame)) => {
                pictured = true;
                if stopped {
                    continue;
                }
                let keyframe = frame.metadata().frame_type == ServerFrameType::Idr;
                let now = Instant::now();
                let picture = if feeds.alt.is_some() { Src::Alt } else { Src::Main };
                let empty = frame.raw().len() < (params.w * params.h) as usize / BLACK;
                let comes = matches!((&feeds.switch, src), (Some(Switch::Waiting(_)), Src::Next) | (Some(Switch::ToMain), Src::Main));
                let takes_over = comes && keyframe && !showing.moving() && feeds.coming.real(empty, showing.black(), now);
                if takes_over {
                    let old = match feeds.switch.take() {
                        Some(Switch::Waiting(feed)) => feeds.alt.replace(*feed),
                        _ => feeds.alt.take(),
                    };
                    if let Some(old) = old {
                        feeds.retire(old, now);
                    }
                    info!(kbps = feeds.picture_kbps(), took = ?now.duration_since(feeds.switch_since), "quality switched without a gap");
                    send_json(out, &json!({ "t": "switch", "kbps": feeds.picture_kbps() }));
                    adapt.shows(now);
                    gate.opened = now;
                    gate.congested = None;
                } else if src != picture {
                    continue;
                }
                if !keyframe {
                    let kbps = feeds.picture_kbps();
                    feeds.coming.drawn(frame.raw().len(), kbps, now);
                }
                if let Some(message) = still.picture(now) {
                    send_json(out, &message);
                }
                if !showing.pictured() {
                    begin!();
                }
                let held = showing.moving();
                let (send, todo) = showing.frame(keyframe, empty, now);
                carry_out!(todo);
                if !send {
                    continue;
                }
                if held {
                    gate.opened = now;
                    gate.congested = None;
                }
                match gate.frame(&mut latency, keyframe, now, feeds.picture_kbps()) {
                    Pass::Send => {
                        let _ = out.send(Message::binary(video_packet(keyframe, frame.metadata().timestamp, frame.raw())));
                        frames += 1;
                    }
                    Pass::Skip => {}
                    Pass::Keyframe => {
                        let _ = feeds.picture().send_raw(ControlPacket::RequestIdr);
                    }
                    Pass::Closed => {
                        if feeds.free(now)
                            && let Some(kbps) = adapt.on_hold(now)
                        {
                            feeds.plan(kbps, params, state, out);
                        }
                    }
                }
            }
            _ => {}
        }
    }
    Ok(match change {
        _ if close_game => Outcome::CloseGame,
        _ if no_picture => Outcome::NoPicture,
        _ if no_screen => Outcome::NoScreen,
        Some(kbps) => Outcome::Quality(kbps),
        None => Outcome::Ended,
    })
}

#[derive(Default)]
struct Still {
    last: Option<Instant>,
    told: bool,
}

impl Still {
    fn secs(&self, now: Instant) -> u64 {
        self.last.map_or(0, |last| now.duration_since(last).as_secs())
    }

    fn tick(&mut self, now: Instant) -> Option<Value> {
        let secs = self.secs(now);
        if self.told || secs < STILL_AFTER {
            return None;
        }
        self.told = true;
        Some(json!({ "t": "still", "s": secs }))
    }

    fn picture(&mut self, now: Instant) -> Option<Value> {
        let secs = self.secs(now);
        self.last = Some(now);
        std::mem::take(&mut self.told).then(|| json!({ "t": "still", "s": secs, "back": true }))
    }
}

fn controller_for(app: &str) -> ControllerType {
    if crate::games::reads_playstation(app) { ControllerType::PlayStation } else { ControllerType::Xbox }
}

fn pad_arrival(stream: &mut MoonlightStream, index: u8, connected: &mut [bool; 4], ty: ControllerType) {
    if connected[index as usize] {
        return;
    }
    connected[index as usize] = true;
    let supported = BUTTONS.iter().fold(ControllerButtons::empty(), |all, (_, b)| all | *b);
    if let Err(err) = stream.send_input(ClientInputEvent::ControllerConnect {
        controller_number: index,
        ty,
        capabilities: ControllerCapabilities::ANALOG_TRIGGERS | ControllerCapabilities::RUMBLE,
        supported_buttons: supported,
    }) {
        warn!("controller arrival: {err}");
    }
    if let Err(err) = stream.send_input(ClientInputEvent::ControllerState {
        controller_number: index,
        pressed_buttons: ControllerButtons::empty(),
        left_trigger: 0.0,
        right_trigger: 0.0,
        left_stick_x: 0.0,
        left_stick_y: 0.0,
        right_stick_x: 0.0,
        right_stick_y: 0.0,
    }) {
        debug!("controller resting state: {err}");
    }
    info!(index, kind = ?ty, "controller connected");
}

fn pad(stream: &mut MoonlightStream, data: &[u8], connected: &mut [bool; 4], ty: ControllerType) {
    let index = data[1].min(3);
    let bits = u32::from_le_bytes([data[2], data[3], data[4], data[5]]);
    let axis = |i: usize| f32::from(i16::from_le_bytes([data[i], data[i + 1]])) / 32767.0;

    pad_arrival(stream, index, connected, ty);

    let pressed = BUTTONS.iter().filter(|(bit, _)| bits & (1 << bit) != 0).fold(ControllerButtons::empty(), |all, (_, b)| all | *b);
    if let Err(err) = stream.send_input(ClientInputEvent::ControllerState {
        controller_number: index,
        pressed_buttons: pressed,
        left_trigger: f32::from(data[6]) / 255.0,
        right_trigger: f32::from(data[7]) / 255.0,
        left_stick_x: axis(8),
        // The Gamepad API's sticks point down for positive Y; GameStream's point up.
        left_stick_y: -axis(10),
        right_stick_x: axis(12),
        right_stick_y: -axis(14),
    }) {
        debug!("controller state: {err}");
    }
}

fn pointer(stream: &mut MoonlightStream, event: Option<ClientInputEvent>) {
    let Some(event) = event else { return };
    if let Err(err) = stream.send_input(event) {
        debug!("pointer: {err}");
    }
}

fn lets_go(data: &[u8]) -> bool {
    matches!(data, [MOUSE_BUTTON, _, pressed, ..] if *pressed != 1)
}

fn mouse_event(data: &[u8]) -> Option<ClientInputEvent> {
    let u16_at = |i: usize| u16::from_le_bytes([data[i], data[i + 1]]);
    Some(match data[0] {
        MOUSE_TO if data.len() >= 9 => ClientInputEvent::MouseMoveAbsolute {
            x: u16_at(1).min(i16::MAX as u16) as i16,
            y: u16_at(3).min(i16::MAX as u16) as i16,
            reference_width: u16_at(5).clamp(1, i16::MAX as u16) as i16,
            reference_height: u16_at(7).clamp(1, i16::MAX as u16) as i16,
        },
        MOUSE_BY if data.len() >= 5 => {
            ClientInputEvent::MouseMoveRelative { delta_x: i16::from_le_bytes([data[1], data[2]]), delta_y: i16::from_le_bytes([data[3], data[4]]) }
        }
        MOUSE_BUTTON if data.len() >= 3 => ClientInputEvent::MouseButton {
            action: if data[2] == 1 { MouseButtonAction::Press } else { MouseButtonAction::Release },
            button: match data[1] {
                2 => MouseButton::Middle,
                3 => MouseButton::Right,
                _ => MouseButton::Left,
            },
        },
        MOUSE_SCROLL if data.len() >= 3 => ClientInputEvent::MouseScrollVertical { scroll_y: i16::from_le_bytes([data[1], data[2]]) },
        MOUSE_HSCROLL if data.len() >= 3 => ClientInputEvent::MouseScrollHorizontal { scroll_x: i16::from_le_bytes([data[1], data[2]]) },
        _ => return None,
    })
}

fn touch_event(data: &[u8]) -> Option<ClientInputEvent> {
    let &[TOUCH, kind, finger, x0, x1, y0, y1, ..] = data else { return None };
    let event_type = match kind {
        0 => TouchEventType::Down,
        1 => TouchEventType::Move,
        2 => TouchEventType::Up,
        3 => TouchEventType::Cancel,
        _ => return None,
    };
    let at = |low, high| f32::from(u16::from_le_bytes([low, high])) / f32::from(u16::MAX);
    Some(touch(event_type, u32::from(finger), at(x0, x1), at(y0, y1)))
}

fn touch(event_type: TouchEventType, pointer_id: u32, x: f32, y: f32) -> ClientInputEvent {
    ClientInputEvent::Touch {
        event_type,
        rotation: None,
        pointer_id,
        x,
        y,
        pressure_or_distance: if matches!(event_type, TouchEventType::Down | TouchEventType::Move) { 1.0 } else { 0.0 },
        contact_area_minor: 0.0,
        contact_area_major: 0.0,
    }
}

/// Sunshine takes a move for a finger it doesn't have as a new finger and keeps it down.
#[derive(Default)]
struct Fingers {
    down: BTreeMap<u32, (f32, f32)>,
    heard: Option<Instant>,
}

impl Fingers {
    fn touch(&mut self, event: Option<ClientInputEvent>, now: Instant) -> Option<ClientInputEvent> {
        let Some(ClientInputEvent::Touch { event_type, pointer_id, x, y, .. }) = event else { return None };
        self.heard = Some(now);
        let down = self.down.contains_key(&pointer_id);
        match event_type {
            TouchEventType::Move if !down => None,
            TouchEventType::Down | TouchEventType::Move => {
                self.down.insert(pointer_id, (x, y));
                if down { Some(touch(TouchEventType::Move, pointer_id, x, y)) } else { event }
            }
            _ => self.down.remove(&pointer_id).and(event),
        }
    }

    fn lift(&mut self) -> Vec<ClientInputEvent> {
        std::mem::take(&mut self.down).into_iter().map(|(finger, (x, y))| touch(TouchEventType::Up, finger, x, y)).collect()
    }

    fn quiet(&mut self, now: Instant) -> Vec<ClientInputEvent> {
        if self.heard.is_some_and(|at| now.duration_since(at) >= TOUCH_QUIET) { self.lift() } else { Vec::new() }
    }
}

fn packet(kind: u8, data: &[u8]) -> Vec<u8> {
    let mut packet = Vec::with_capacity(1 + data.len());
    packet.push(kind);
    packet.extend_from_slice(data);
    packet
}

fn video_packet(keyframe: bool, timestamp: Duration, frame: &[u8]) -> Vec<u8> {
    let mut packet = Vec::with_capacity(6 + frame.len());
    packet.push(VIDEO);
    packet.push(u8::from(keyframe));
    packet.extend_from_slice(&(timestamp.as_micros() as u32).to_be_bytes());
    packet.extend_from_slice(frame);
    packet
}

fn send_json(out: &UnboundedSender<Message>, value: &Value) {
    let _ = out.send(Message::text(value.to_string()));
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_game_left_running_keeps_its_deadline_across_a_restart() {
        assert_eq!(wait_left(1000 + 600, 1240), Duration::from_secs(360));
        assert_eq!(wait_left(1600, 1600), Duration::ZERO);
        assert_eq!(wait_left(1600, 99_999), Duration::ZERO);
        assert_eq!(wait_left(1_000_000, 1000), IDLE_QUIT);
    }

    #[test]
    fn the_wait_and_the_off_switch_live_in_files() {
        let _alone = state::alone();
        state::make_dir(&state::data_dir()).unwrap();

        set_left(Some(4242));
        assert_eq!(std::fs::read_to_string(left_file()).unwrap(), "4242");
        assert_eq!(LEFT_UNTIL.load(Ordering::SeqCst), 4242);
        set_left(None);
        assert!(!left_file().exists());
        set_left(None);

        set_off(true);
        OFF.store(false, Ordering::SeqCst);
        restore_off();
        assert!(off(), "off holds across a restart");
        set_off(false);
        restore_off();
        assert!(!off());
        set_off(false);
        let _ = std::fs::remove_dir_all(state::data_dir());
    }

    #[test]
    fn an_apps_page_messages_are_read_as_page_whatever_they_hold() {
        let page = serde_json::from_str::<FromCar>(r#"{"t":"page","v":1,"do":"seek","to":61.5,"quit":true}"#);
        assert!(matches!(page, Ok(FromCar::Page)));
        assert!(matches!(serde_json::from_str::<FromCar>(r#"{"t":"later","x":1}"#), Ok(FromCar::Other)));
    }

    #[test]
    fn a_tap_on_a_screen_is_read_to_the_letter() {
        let read = |text: &str| serde_json::from_str::<FromCar>(text);
        assert!(matches!(read(r#"{"t":"screen","id":"07be11d2"}"#), Ok(FromCar::Screen { id: Id(0x07be11d2) })));
        assert!(matches!(read(r#"{"id":"07be11d2","later":1,"t":"screen"}"#), Ok(FromCar::Screen { .. })), "in any order, and more");
        assert!(read(r#"{"t":"screen","id":"2"}"#).is_err());
        assert!(matches!(read(r#"{"t":"screen_pics"}"#), Ok(FromCar::ScreenPics)));
        assert!(matches!(read(r#"{"t":"screens_follow"}"#), Ok(FromCar::ScreensFollow)));
    }

    #[test]
    fn during_a_switch_only_a_button_that_is_let_go_passes() {
        assert!(lets_go(&[MOUSE_BUTTON, 1, 0]));
        for not in [&[MOUSE_BUTTON, 1, 1][..], &[MOUSE_BUTTON, 1], &[MOUSE_TO, 0, 0, 0, 0, 0, 0, 0, 0], &[MOUSE_SCROLL, 0, 0], &[TOUCH, 2, 0, 0, 0, 0, 0]] {
            assert!(!lets_go(not), "{not:?}");
        }
    }

    #[test]
    fn the_cars_mouse_is_read_by_its_kind() {
        assert!(matches!(
            mouse_event(&[MOUSE_TO, 100, 0, 50, 0, 0x80, 0x07, 0x38, 0x04]),
            Some(ClientInputEvent::MouseMoveAbsolute { x: 100, y: 50, reference_width: 1920, reference_height: 1080 })
        ));
        assert!(matches!(
            mouse_event(&[MOUSE_BUTTON, 3, 1]),
            Some(ClientInputEvent::MouseButton { action: MouseButtonAction::Press, button: MouseButton::Right })
        ));
        assert!(matches!(mouse_event(&[MOUSE_SCROLL, 0x88, 0xff]), Some(ClientInputEvent::MouseScrollVertical { scroll_y: -120 })));
        assert!(matches!(mouse_event(&[MOUSE_HSCROLL, 120, 0]), Some(ClientInputEvent::MouseScrollHorizontal { scroll_x: 120 })), "right");
        assert!(matches!(mouse_event(&[MOUSE_HSCROLL, 0x88, 0xff]), Some(ClientInputEvent::MouseScrollHorizontal { scroll_x: -120 })), "left");
        assert!(matches!(mouse_event(&[MOUSE_BY, 0xf6, 0xff, 5, 0]), Some(ClientInputEvent::MouseMoveRelative { delta_x: -10, delta_y: 5 })));
        assert!(mouse_event(&[MOUSE_BY, 1, 0, 1]).is_none(), "cut short");
        assert!(mouse_event(&[MOUSE_HSCROLL, 120]).is_none(), "cut short");
        assert!(mouse_event(&[MOUSE_TO, 100, 0]).is_none(), "cut short");
        assert!(mouse_event(&[PAD, 0, 0]).is_none());
    }

    #[test]
    fn the_cars_touch_is_read_by_its_kind() {
        let finger = |data: &[u8]| match touch_event(data) {
            Some(ClientInputEvent::Touch { event_type, rotation, pointer_id, x, y, pressure_or_distance, contact_area_minor, contact_area_major }) => {
                assert_eq!((rotation, contact_area_minor, contact_area_major), (None, 0.0, 0.0), "unknown");
                Some((event_type, pointer_id, x, y, pressure_or_distance))
            }
            _ => None,
        };
        assert_eq!(finger(&[TOUCH, 0, 3, 0, 0, 0xff, 0xff]), Some((TouchEventType::Down, 3, 0.0, 1.0, 1.0)), "at the left foot");
        assert_eq!(finger(&[TOUCH, 1, 3, 0xff, 0xff, 0, 0]), Some((TouchEventType::Move, 3, 1.0, 0.0, 1.0)), "to the right top");
        let up = finger(&[TOUCH, 2, 3, 0xff, 0x7f, 0, 0]).unwrap();
        assert_eq!((up.0, (up.2 * 1000.0).round(), up.4), (TouchEventType::Up, 500.0, 0.0), "lifted at the middle");
        assert_eq!(finger(&[TOUCH, 3, 9, 0, 0, 0, 0]).map(|f| (f.0, f.1, f.4)), Some((TouchEventType::Cancel, 9, 0.0)));
        assert_eq!(finger(&[TOUCH, 4, 0, 0, 0, 0, 0]), None, "no such event");
        assert_eq!(finger(&[TOUCH, 0, 0, 0, 0, 0]), None, "cut short");
        assert_eq!(finger(&[MOUSE_TO, 0, 0, 0, 0, 0, 0, 0, 0]), None);
    }

    fn touched(event: Option<ClientInputEvent>) -> Option<(TouchEventType, u32, f32, f32)> {
        match event? {
            ClientInputEvent::Touch { event_type, pointer_id, x, y, .. } => Some((event_type, pointer_id, x, y)),
            _ => None,
        }
    }

    #[test]
    fn a_finger_moves_and_lifts_only_while_it_is_down() {
        let mut fingers = Fingers::default();
        let now = Instant::now();
        let mut car = |kind: u8, finger: u8| touched(fingers.touch(touch_event(&[TOUCH, kind, finger, 0, 0, 0, 0]), now)).map(|t| (t.0, t.1));
        assert_eq!(car(1, 0), None, "a stream starts with no finger down, and a move isn't a new finger");
        assert_eq!(car(2, 0), None);
        assert_eq!(car(0, 0), Some((TouchEventType::Down, 0)));
        assert_eq!(car(0, 0), Some((TouchEventType::Move, 0)), "down again");
        assert_eq!(car(1, 0), Some((TouchEventType::Move, 0)));
        assert_eq!(car(2, 0), Some((TouchEventType::Up, 0)));
        assert_eq!(car(2, 0), None, "already up");
        assert_eq!(car(1, 0), None, "a move after its lift");
        assert_eq!(car(0, 5), Some((TouchEventType::Down, 5)));
        assert_eq!(car(3, 5), Some((TouchEventType::Cancel, 5)));
        assert_eq!(car(1, 5), None);
    }

    #[test]
    fn fingers_left_down_are_lifted_when_the_car_goes_quiet_and_when_the_stream_ends() {
        let mut fingers = Fingers::default();
        let at = Instant::now();
        let ms = |ms: u64| at + Duration::from_millis(ms);
        assert!(fingers.quiet(ms(60_000)).is_empty(), "none down");
        fingers.touch(touch_event(&[TOUCH, 0, 1, 0xff, 0xff, 0, 0]), at);
        fingers.touch(touch_event(&[TOUCH, 0, 2, 0, 0, 0xff, 0xff]), ms(500));
        assert!(fingers.quiet(ms(1400)).is_empty(), "heard 0.9 s ago");
        let lifted: Vec<_> = fingers.quiet(ms(1500)).into_iter().map(|up| touched(Some(up)).unwrap()).collect();
        assert_eq!(lifted, [(TouchEventType::Up, 1, 1.0, 0.0), (TouchEventType::Up, 2, 0.0, 1.0)], "a lift was lost: each where it was");
        assert!(fingers.quiet(ms(3000)).is_empty());
        assert_eq!(touched(fingers.touch(touch_event(&[TOUCH, 1, 1, 0, 0, 0, 0]), ms(3000))), None, "its late move isn't a new finger");

        fingers.touch(touch_event(&[TOUCH, 0, 3, 0, 0, 0, 0]), ms(3000));
        let ended: Vec<_> = fingers.lift().into_iter().map(|up| touched(Some(up)).unwrap()).collect();
        assert_eq!(ended, [(TouchEventType::Up, 3, 0.0, 0.0)], "the stream ends");
        assert!(fingers.lift().is_empty());
    }

    #[test]
    fn the_media_servers_ping_is_answered_while_the_stream_starts() {
        let runtime = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
        let early = runtime.block_on(async {
            let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
            let url = format!("ws://{}/pc/data", listener.local_addr().unwrap());
            let (started, starting) = tokio::sync::oneshot::channel();
            let server = async {
                let mut ws = tokio_tungstenite::accept_async(listener.accept().await.unwrap().0).await.unwrap();
                ws.send(Message::text(r#"{"t":"pads"}"#)).await.unwrap();
                ws.send(Message::Ping("1".into())).await.unwrap();
                let answer = tokio::time::timeout(Duration::from_secs(10), ws.next()).await.expect("answered while the stream starts");
                assert!(matches!(answer, Some(Ok(Message::Pong(_)))), "{answer:?}");
                ws.send(Message::text(r#"{"t":"idr"}"#)).await.unwrap();
                ws.close(None).await.unwrap();
                tokio::time::sleep(Duration::from_millis(200)).await;
                started.send(7).unwrap();
            };
            let car = async {
                let (_tx, mut rx) = tokio_tungstenite::connect_async(url.as_str()).await.unwrap().0.split();
                let mut early = Vec::new();
                let done = hearing("a test's", &mut rx, &mut early, starting).await;
                assert_eq!(done, Ok(7), "the start goes on though the connection closed");
                early
            };
            tokio::join!(server, car).1
        });
        let said: Vec<&str> = early.iter().map(|message| message.to_text().unwrap()).collect();
        assert_eq!(said, [r#"{"t":"pads"}"#, r#"{"t":"idr"}"#], "what the car said waits, in order");
    }

    #[test]
    fn a_change_that_waited_is_on_trial_from_when_it_shows() {
        let start = Instant::now();
        let at = |secs| start + Duration::from_secs(secs);
        let trial = |shows| {
            let mut adapt = Adapt::new(7_000, 10_000);
            assert_eq!(adapt.tick(at(25)), Some(10_000));
            adapt.shows(at(shows));
            adapt.on_hold(at(shows + 5))
        };
        assert_eq!((trial(26), trial(300)), (Some(7_000), Some(7_000)));
        let mut adapt = Adapt::new(7_000, 10_000);
        adapt.tick(at(25));
        adapt.stays(7_000, at(45));
        assert_eq!((adapt.on_hold(at(46)), adapt.tick(at(60)), adapt.tick(at(67))), (None, None, Some(10_000)), "one that never showed wasn't on trial");
    }

    #[test]
    fn a_picture_that_stands_still_is_told_once_and_again_when_it_moves() {
        let start = Instant::now();
        let at = |ms: u64| start + Duration::from_millis(ms);
        let read = |text: &str| serde_json::from_str::<Value>(text).unwrap();
        let mut still = Still::default();
        assert_eq!(still.tick(at(60_000)), None, "no picture yet is another matter");
        assert_eq!(still.picture(at(60_000)), None);
        assert_eq!((still.tick(at(65_000)), still.told), (None, false));
        assert_eq!(still.tick(at(65_990)), None);
        assert_eq!(still.tick(at(66_050)), Some(read(r#"{"t":"still","s":6}"#)));
        assert_eq!((still.tick(at(66_150)), still.tick(at(70_000)), still.told), (None, None, true), "once");
        assert_eq!(still.picture(at(74_400)), Some(read(r#"{"t":"still","s":14,"back":true}"#)));
        assert_eq!((still.picture(at(74_420)), still.tick(at(80_000)), still.told), (None, None, false));
        assert!(still.tick(at(80_420)).is_some(), "the next time too");
        assert_eq!(end_message(NO_SCREEN), read(r#"{"t":"end","reason":"No screen is on"}"#));
    }

    #[test]
    fn nothing_running_is_what_the_window_hears() {
        let _alone = state::alone();
        assert_eq!(phase(), (Stream::None, None));
    }

    fn playing_now() -> watch::Receiver<bool> {
        let (stop, stopped) = watch::channel(false);
        *CURRENT.lock().unwrap() = Some(Current { id: "the PIN's".into(), stop, quit: Arc::default(), why: Arc::default() });
        stopped
    }

    #[test]
    fn a_stream_that_is_about_to_end_can_say_why() {
        let _alone = state::alone();
        let runtime = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
        explain(NO_CHROME); // no stream: nothing to say it to
        let stopped = playing_now();
        assert!(runtime.block_on(crate::local::answer(r#"{"ask":"no_chrome"}"#)).error.is_none());
        assert!(!*stopped.borrow(), "Sunshine ends it");
        let why = || CURRENT.lock().unwrap().as_ref().and_then(|c| *c.why.lock().unwrap());
        assert_eq!(why(), Some(NO_CHROME));
        end_current(TURNED_OFF, false);
        explain(NO_CHROME);
        assert_eq!(why(), Some(TURNED_OFF), "what someone did comes first");
        CURRENT.lock().unwrap().take();
    }

    #[test]
    fn a_pin_counts_from_the_moment_it_is_set_and_only_who_knows_it_takes_it_off() {
        let _alone = state::alone();
        let runtime = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
        let ask = |line: &str| {
            let said = runtime.block_on(crate::local::answer(line));
            (said.pin, said.error)
        };
        let open = || crate::pin::open(Some("car"));

        let stopped = playing_now();
        assert!(open());
        assert_eq!(ask(r#"{"ask":"pin","pin":"2468"}"#), (4, None));
        assert!(*stopped.borrow(), "the car in control has to enter it too");
        let ended = CURRENT.lock().unwrap().take().unwrap();
        assert!(!ended.quit.load(Ordering::SeqCst), "its game stays");
        let end = end_message(ended.why.lock().unwrap().unwrap());
        assert_eq!(end, json!({ "t": "end", "reason": LOCKED, "pin": true }));

        let play = json!({ "s": "b", "w": 1280, "h": 720, "car": "car" });
        runtime.block_on(async { start(serde_json::from_value(play).unwrap(), State::default()) });
        assert!(!open() && !active(), "nor does it start again without");

        assert_eq!(crate::pin::try_pin("car", "2468"), crate::pin::Tried::Open);
        let stopped = playing_now();
        for not in [r#"{"ask":"pin","pin":"1357","old":"1111"}"#, r#"{"ask":"pin","pin":"1357"}"#, r#"{"ask":"no_pin","old":"1111"}"#, r#"{"ask":"no_pin"}"#] {
            let (pin, error) = ask(not);
            assert!(pin == 4 && error.is_some() && open() && !*stopped.borrow(), "{not}");
        }
        crate::pin::restarted();
        let wrong = r#"{"ask":"no_pin","old":"1111"}"#;
        assert_eq!(ask(wrong).1.as_deref(), Some("That PIN isn’t right. 2 tries left."), "a restart gives no new ones");
        assert_eq!(crate::pin::try_pin("car", "1111"), crate::pin::Tried::Wrong(4));
        crate::pin::restarted();
        assert_eq!(crate::pin::try_pin("car", "1111"), crate::pin::Tried::Wrong(3), "nor for the cars");
        assert_eq!(crate::pin::try_pin("car", "2468"), crate::pin::Tried::Open);
        assert_eq!(ask(r#"{"ask":"pin","pin":"13579","old":"2468"}"#), (5, None));
        assert!(*stopped.borrow() && !open(), "a new one is entered by every car");

        let stopped = playing_now();
        assert_eq!(ask(r#"{"ask":"no_pin","old":"13579"}"#), (0, None));
        assert!(open() && !*stopped.borrow(), "taking it off ends nothing");

        assert_eq!(ask(r#"{"ask":"pin","pin":"2468"}"#), (4, None));
        assert_eq!(ask(r#"{"ask":"pin_forgotten"}"#), (4, None), "asking alone takes nothing off");
        std::fs::remove_file(state::data_dir().join("pin.json")).unwrap();
        assert_eq!(ask(r#"{"ask":"pin_forgotten"}"#), (0, None), "as an administrator did");
        assert!(open());

        *CURRENT.lock().unwrap() = None;
        let _ = std::fs::remove_dir_all(state::data_dir());
    }
}
