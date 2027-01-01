use std::{
    collections::BTreeSet,
    sync::atomic::{AtomicBool, AtomicU64, Ordering},
    time::Duration,
};

use anyhow::{Context, Result, bail};
use futures_util::{SinkExt, StreamExt};
use serde::Deserialize;
use serde_json::{Value, json};
use tokio::{
    sync::{mpsc::UnboundedSender, oneshot, watch},
    time::{Instant, interval, sleep},
};
use tokio_tungstenite::{connect_async_with_config, tungstenite::Message};
use tracing::{info, warn};

use crate::{
    VERSION,
    api::within,
    games,
    local::Car,
    session::{self, StartParams},
    state::{self, State},
    sunshine,
    update::{self, UpdateInfo},
};

static ONLINE: AtomicBool = AtomicBool::new(false);
static SET_UP: AtomicBool = AtomicBool::new(false);

static OUT: std::sync::Mutex<Option<UnboundedSender<Message>>> = std::sync::Mutex::new(None);

static ASKED: std::sync::Mutex<Vec<(String, oneshot::Sender<Value>)>> = std::sync::Mutex::new(Vec::new());
static ASKS: AtomicU64 = AtomicU64::new(0);

fn forget(r: &str) -> Option<oneshot::Sender<Value>> {
    let mut asked = ASKED.lock().ok()?;
    let at = asked.iter().position(|(each, _)| each == r)?;
    Some(asked.swap_remove(at).1)
}

async fn ask_server(mut question: Value, within: Duration) -> Result<Option<Value>> {
    let r = format!("pc{}", ASKS.fetch_add(1, Ordering::SeqCst));
    question["r"] = json!(r);
    let (answer, answered) = oneshot::channel();
    if let Ok(mut asked) = ASKED.lock() {
        asked.push((r.clone(), answer));
    }
    if !(online() && tell_server(&question)) {
        forget(&r);
        bail!("this PC isn't connected to Gigaplay right now");
    }
    let answer = tokio::time::timeout(within, answered).await.ok().and_then(Result::ok);
    forget(&r);
    Ok(answer)
}

pub async fn unlink_all() -> Result<u64> {
    let answer = ask_server(json!({ "t": "unlink_all" }), Duration::from_secs(10)).await?.context("Gigaplay didn't answer")?;
    let cars = answer.get("cars").and_then(Value::as_u64).unwrap_or(0);
    info!(cars, "unlinked every car");
    Ok(cars)
}

pub async fn cars() -> Result<Option<Vec<Car>>> {
    let answer = ask_server(json!({ "t": "cars" }), Duration::from_secs(5)).await?;
    Ok(answer.and_then(|answer| serde_json::from_value(answer.get("cars")?.clone()).ok()))
}

pub async fn unlink(car: &str) -> Result<Option<u64>> {
    let answer = ask_server(json!({ "t": "unlink", "car": car }), Duration::from_secs(10)).await?;
    let cars = answer.and_then(|answer| answer.get("cars").and_then(Value::as_u64));
    info!(?cars, "unlinked a car");
    Ok(cars)
}

static KNOWN: std::sync::Mutex<BTreeSet<String>> = std::sync::Mutex::new(BTreeSet::new());

fn greet(car: String) {
    if !crate::pin::may_offer() || KNOWN.lock().is_ok_and(|known| known.contains(&car)) {
        return;
    }
    tokio::spawn(async move {
        let Ok(Some(cars)) = cars().await else { return };
        if !just_linked(&cars, &car) {
            let _ = KNOWN.lock().map(|mut known| known.insert(car));
        } else if crate::pin::may_offer() {
            info!("a car linked: the window offers a PIN");
            crate::pin::offer(true);
        }
    });
}

/// The media server notes a car's use at most once a day: on a link's first day `used` is `linked`.
fn just_linked(cars: &[Car], car: &str) -> bool {
    cars.iter().any(|each| each.id == car && each.linked.is_some() && each.linked == each.used)
}

pub fn tell_server(message: &Value) -> bool {
    let Ok(out) = OUT.lock() else { return false };
    out.as_ref().is_some_and(|out| out.send(Message::text(message.to_string())).is_ok())
}

pub fn sleep_message() -> Value {
    json!({ "t": "sleep" })
}

pub fn awake_message(on: bool) -> Value {
    json!({ "t": "awake", "awake": on })
}

fn hello(state: &State, device_id: &str, device_key: &str, awake: bool) -> Value {
    json!({
        "t": "hello",
        "id": device_id,
        "key": device_key,
        "v": VERSION,
        "name": state::host_name(),
        "sunshine": sunshine::installed(),
        "paired": state.pairing.is_some(),
        "pad_driver": crate::driver::service(),
        "awake": awake,
        "pin": crate::pin::length(),
    })
}

pub fn pin_message() -> Value {
    json!({ "t": "pin", "pin": crate::pin::length() })
}

fn locked(t: &str, r: &Option<String>) -> Value {
    json!({ "t": t, "r": r, "error": crate::session::LOCKED, "locked": true })
}

pub fn online() -> bool {
    ONLINE.load(Ordering::SeqCst)
}

pub fn set_up() -> bool {
    SET_UP.load(Ordering::SeqCst)
}

pub fn ws_url(server: &str, path: &str) -> String {
    let base = server.trim_end_matches('/');
    let base = if let Some(rest) = base.strip_prefix("https://") {
        format!("wss://{rest}")
    } else if let Some(rest) = base.strip_prefix("http://") {
        format!("ws://{rest}")
    } else {
        base.to_string()
    };
    format!("{base}{path}")
}

pub type Line = tokio_tungstenite::WebSocketStream<tokio_tungstenite::MaybeTlsStream<tokio::net::TcpStream>>;

pub async fn open_line(server: &str, path: &str, hello: &Value, limit: Duration) -> Result<Line> {
    within(limit, async {
        // `true` turns Nagle off.
        let (mut ws, _) = connect_async_with_config(ws_url(server, path).as_str(), None, true).await?;
        ws.send(Message::text(hello.to_string())).await?;
        anyhow::Ok(ws)
    })
    .await
    .context("connect to the media server")
}

#[derive(Deserialize)]
#[serde(tag = "t")]
enum FromServer {
    #[serde(rename = "ok")]
    Ok {
        #[serde(default)]
        update: Option<UpdateInfo>,
    },
    #[serde(rename = "start")]
    Start(StartParams),
    #[serde(rename = "stop")]
    Stop {
        s: String,
        #[serde(default)]
        quit: bool,
    },
    #[serde(rename = "update")]
    Update(UpdateInfo),
    #[serde(rename = "probe")]
    Probe {
        #[serde(default)]
        r: Option<String>,
    },
    #[serde(rename = "logs")]
    Logs {
        #[serde(default)]
        r: Option<String>,
    },
    #[serde(rename = "games")]
    Games {
        #[serde(default)]
        r: Option<String>,
        #[serde(default)]
        car: Option<String>,
    },
    #[serde(rename = "app")]
    App {
        #[serde(default)]
        r: Option<String>,
        #[serde(default)]
        name: String,
        #[serde(default)]
        url: String,
        #[serde(default)]
        car: Option<String>,
    },
    #[serde(rename = "unlock")]
    Unlock {
        #[serde(default)]
        r: Option<String>,
        #[serde(default)]
        car: String,
        #[serde(default)]
        pin: String,
    },
    #[serde(other)]
    Other,
}

const CONNECT_WITHIN: Duration = Duration::from_secs(15);
const RETRY_WITHIN: Duration = Duration::from_secs(60);

pub async fn run(mut stop: watch::Receiver<bool>) {
    if let Err(err) = state::take_over() {
        warn!("{err:#}");
    }
    if let Err(err) = crate::install::write_notices() {
        warn!("{err:#}");
    }
    session::restore_off();
    crate::awake::restore();
    info!(version = VERSION, controller_driver = %crate::driver::service(), off = session::off(), "Gigaplay for PC started");
    tokio::spawn(crate::local::serve(stop.clone()));
    tokio::spawn(crate::pagepipe::serve(stop.clone()));
    tokio::spawn(crate::screenpipe::serve(stop.clone()));
    if let Ok(state) = State::load() {
        tokio::spawn(async move {
            if session::active() {
                return;
            }
            if crate::demand::controlled() && !crate::demand::running() {
                if sunshine::putting_back()
                    && let Err(err) = crate::demand::hold(&state, crate::demand::AFTER_ERRAND).await
                {
                    warn!("Sunshine, for a screen that isn't back at its own size: {err:#}");
                }
                session::adopt_left_running(&state).await;
                return;
            }
            let _held = crate::demand::keep(crate::demand::AFTER_ERRAND);
            if let Err(err) = sunshine::update_settings(&state).await {
                warn!("Sunshine's settings: {err:#}");
            }
            for _ in 0..10 {
                match games::sync(&state).await {
                    Ok(()) => break,
                    Err(err) => {
                        tracing::debug!("Games in Sunshine, retrying: {err:#}");
                        sleep(Duration::from_secs(6)).await;
                    }
                }
            }
            session::adopt_left_running(&state).await;
        });
    }

    let mut backoff = Duration::from_secs(2);
    loop {
        let state = match State::load() {
            Ok(state) if state.device().is_ok() => Some(state),
            Ok(_) => {
                warn!("not set up yet (run the installer)");
                None
            }
            Err(err) => {
                warn!("state: {err:#}");
                None
            }
        };

        SET_UP.store(state.as_ref().is_some_and(|state| state.pairing.is_some()), Ordering::SeqCst);
        if let Some(state) = state {
            let started = Instant::now();
            let result = tokio::select! {
                result = connect(&state) => result,
                _ = stop.changed() => return,
            };
            ONLINE.store(false, Ordering::SeqCst);
            match result {
                Ok(()) => info!("server connection closed"),
                Err(err) => warn!("server connection: {err:#}"),
            }
            backoff = if started.elapsed() > Duration::from_secs(60) { Duration::from_secs(2) } else { (backoff * 2).min(RETRY_WITHIN) };
        } else {
            backoff = Duration::from_secs(60);
        }

        tokio::select! {
            _ = sleep(backoff.mul_f64(rand::random_range(0.4..1.0))) => {}
            _ = stop.changed() => return,
        }
    }
}

async fn connect(state: &State) -> Result<()> {
    let (device_id, device_key) = state.device()?;
    let hello = hello(state, device_id, device_key, crate::awake::wanted());
    let (mut ws_tx, mut ws_rx) = open_line(&state.server(), "/pc/agent", &hello, CONNECT_WITHIN).await?.split();
    info!("connected to the media server");
    crate::keeper::say(crate::keeper::CONNECTED);

    let (out, mut out_rx) = tokio::sync::mpsc::unbounded_channel::<Message>();
    let writer = tokio::spawn(async move {
        while let Some(message) = out_rx.recv().await {
            if ws_tx.send(message).await.is_err() {
                break;
            }
        }
    });
    if let Ok(mut line) = OUT.lock() {
        *line = Some(out.clone());
    }

    let mut ping = interval(Duration::from_secs(20));
    let result = loop {
        tokio::select! {
            message = ws_rx.next() => {
                let message = match message {
                    Some(Ok(message)) => message,
                    Some(Err(err)) => break Err(err.into()),
                    None => break Ok(()),
                };
                match message {
                    Message::Text(text) => handle(text.as_str(), state, &out).await,
                    Message::Close(_) => break Ok(()),
                    _ => {}
                }
            }
            _ = ping.tick() => {
                let _ = out.send(Message::Ping(Default::default()));
            }
        }
    };
    if let Ok(mut line) = OUT.lock() {
        *line = None;
    }
    writer.abort();
    result
}

async fn handle(text: &str, state: &State, out: &UnboundedSender<Message>) {
    let message = match serde_json::from_str::<Value>(text) {
        Ok(message) => message,
        Err(err) => {
            warn!("unreadable message from the server: {err}");
            return;
        }
    };
    if let Some(answer) = message.get("r").and_then(Value::as_str).and_then(forget) {
        let _ = answer.send(message);
        return;
    }
    let message = match serde_json::from_value::<FromServer>(message) {
        Ok(message) => message,
        Err(err) => {
            warn!("unreadable message from the server: {err}");
            return;
        }
    };
    if matches!(message, FromServer::Ok { .. }) {
        ONLINE.store(true, Ordering::SeqCst);
    }
    match message {
        FromServer::Ok { update: Some(info) } | FromServer::Update(info) => offer_update(info),
        FromServer::Ok { update: None } => {}
        FromServer::Start(params) => {
            info!(session = %params.s, w = params.w, h = params.h, fps = params.fps, kbps = params.kbps, "the car pressed Play");
            session::start(params, state.clone());
        }
        FromServer::Stop { s, quit } => session::stop(&s, quit),
        FromServer::Probe { r } => {
            let (state, out) = (state.clone(), out.clone());
            tokio::spawn(async move {
                let held = crate::demand::hold(&state, crate::demand::AFTER_ERRAND).await;
                let mut report = probe(&state).await;
                report["sunshine_on_demand"] = json!(crate::demand::controlled());
                if let Err(err) = &held {
                    report["sunshine_start"] = json!(format!("{err:#}"));
                }
                report["t"] = json!("probe");
                report["r"] = json!(r);
                let _ = out.send(Message::text(report.to_string()));
            });
        }
        FromServer::Logs { r } => {
            let out = out.clone();
            tokio::task::spawn_blocking(move || {
                let sunshine = sunshine::log_tail(64 * 1024).unwrap_or_else(|err| format!("couldn't read Sunshine's log: {err:#}"));
                let report = json!({ "t": "logs", "r": r, "text": without_paths(&recent_logs(96 * 1024)), "sunshine": without_paths(&sunshine) });
                let _ = out.send(Message::text(report.to_string()));
            });
        }
        FromServer::Games { r, car } if !crate::pin::open(car.as_deref()) => {
            let _ = out.send(Message::text(locked("games", &r).to_string()));
        }
        FromServer::App { r, car, .. } if !crate::pin::open(car.as_deref()) => {
            let _ = out.send(Message::text(locked("app", &r).to_string()));
        }
        FromServer::Unlock { r, car, pin } => {
            let reply = match crate::pin::try_pin(&car, &pin) {
                crate::pin::Tried::Open => json!({ "t": "unlock", "r": r, "ok": true }),
                crate::pin::Tried::Wrong(left) => json!({ "t": "unlock", "r": r, "ok": false, "left": left }),
                crate::pin::Tried::Wait(wait) => json!({ "t": "unlock", "r": r, "ok": false, "wait": wait }),
            };
            info!(ok = reply["ok"].as_bool(), "a car entered the PIN");
            let _ = out.send(Message::text(reply.to_string()));
        }
        FromServer::Games { r, car } => {
            greet(car.unwrap_or_default());
            let (state, out) = (state.clone(), out.clone());
            tokio::spawn(async move {
                let kept = (crate::demand::controlled() && !crate::demand::running()).then(games::kept).flatten();
                if let Some(list) = &kept {
                    let _ = out.send(Message::text(json!({ "t": "games", "r": r, "games": list }).to_string()));
                }
                let held = crate::demand::hold(&state, crate::demand::AFTER_LOOK).await;
                if let Err(err) = &held {
                    warn!("Sunshine for the car's games: {err:#}");
                }
                let reply = match games::list(&state).await {
                    Ok(list) => {
                        games::keep(&list);
                        json!({ "t": "games", "r": r, "games": list })
                    }
                    Err(err) => json!({ "t": "games", "r": r, "error": format!("{err:#}") }),
                };
                if kept.is_none() {
                    let _ = out.send(Message::text(reply.to_string()));
                }
            });
        }
        FromServer::App { r, name, url, .. } => {
            let (state, out) = (state.clone(), out.clone());
            tokio::spawn(async move {
                let held = crate::demand::hold(&state, crate::demand::AFTER_LOOK).await;
                if let Err(err) = &held {
                    warn!("Sunshine for the car's app: {err:#}");
                }
                let named = name.trim();
                let reply = if named.is_empty() || named.len() > 40 || named.contains(['"', '\\']) || !url.starts_with("https://") || url.contains(['"', ' ']) {
                    json!({ "t": "app", "r": r, "error": "That app can't be opened here." })
                } else {
                    match games::add_site(&state, named, &url).await {
                        Ok(app) => {
                            games::note_site(&app);
                            json!({ "t": "app", "r": r, "app": app })
                        }
                        Err(err) => json!({ "t": "app", "r": r, "error": format!("{err:#}") }),
                    }
                };
                let _ = out.send(Message::text(reply.to_string()));
            });
        }
        FromServer::Other => {}
    }
}

fn offer_update(info: UpdateInfo) {
    if info.v == VERSION {
        return;
    }
    let offered = info.v.clone();
    update::note_offered(info);
    if !update::automatic() {
        info!(version = %offered, "update available; automatic updates are off");
    } else if update::recently_tried(&offered) {
        warn!(%offered, running = VERSION, "already switched to this version and it didn't take; not trying again for a while");
    } else {
        update::install();
    }
}

async fn probe(state: &State) -> Value {
    let mut report = json!({
        "v": VERSION,
        "sunshine_installed": sunshine::installed(),
        "paired_saved": state.pairing.is_some(),
        "session": session::active(),
        "games": games::counts(),
        "controller_driver": crate::driver::report(),
    });
    match sunshine::host(state).await {
        Ok(host) => {
            match host.server_info().await {
                Ok(info) => report["paired"] = json!(info.paired),
                Err(err) => report["server_info_error"] = json!(err.to_string()),
            }
            if state.pairing.is_some() {
                match host.app_list().await {
                    Ok(apps) => report["apps"] = json!(apps.iter().map(|a| a.title.clone()).collect::<Vec<_>>()),
                    Err(err) => report["apps_error"] = json!(err.to_string()),
                }
            }
        }
        Err(err) => report["error"] = json!(format!("{err:#}")),
    }
    if let Ok(config) = sunshine::api_get(state, "/api/config").await {
        report["close_step"] = json!(sunshine::has_our_step(&config));
        report["sunshine_network"] = json!({
            "bind_address": config.get("bind_address"),
            "origin_web_ui_allowed": config.get("origin_web_ui_allowed"),
            "upnp": config.get("upnp"),
            "address_family": config.get("address_family"),
        });
    }
    report
}

fn without_paths(text: &str) -> String {
    text.lines().map(blank_paths).collect::<Vec<_>>().join("\n")
}

fn blank_paths(line: &str) -> String {
    let b = line.as_bytes();
    let (mut out, mut copied, mut i) = (String::with_capacity(line.len()), 0, 0);
    while i < b.len() {
        let starts_word = i == 0 || !(b[i - 1].is_ascii_alphanumeric() || b[i - 1] == b'\\');
        let drive = b[i].is_ascii_alphabetic() && b.get(i + 1) == Some(&b':') && matches!(b.get(i + 2), Some(b'\\' | b'/'));
        let network = b[i..].starts_with(br"\\");
        if !(starts_word && (drive || network)) {
            i += 1;
            continue;
        }
        let end = (i + 2..b.len()).find(|&j| matches!(b[j], b'"' | b'\'' | b'`') || (b[j] == b':' && b.get(j + 1) == Some(&b' '))).unwrap_or(b.len());
        out.push_str(&line[copied..i]);
        out.push_str("<path>");
        (copied, i) = (end, end);
    }
    out.push_str(&line[copied..]);
    out
}

pub fn recent_logs(max: u64) -> String {
    let dir = crate::install::logs_dir();
    let newest = std::fs::read_dir(&dir)
        .ok()
        .into_iter()
        .flatten()
        .flatten()
        .filter(|e| e.file_name().to_string_lossy().starts_with("gigaplay-pc"))
        .max_by_key(|e| e.metadata().and_then(|m| m.modified()).ok());
    let Some(entry) = newest else {
        return String::new();
    };
    crate::win::file_tail(&entry.path(), max).unwrap_or_else(|err| format!("couldn't read the log: {err}"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn paths_are_blanked_and_the_rest_kept() {
        let text = [
            r"ERROR write C:\Users\Jane\state.json: Access is denied.",
            r#"opened "\\nas\games\x.exe" twice"#,
            r#"path: "C:\\Users\\Jane""#,
            "see https://gigaplay.app/pc and D:/Games",
        ]
        .join("\n");
        let expected =
            [r"ERROR write <path>: Access is denied.", r#"opened "<path>" twice"#, r#"path: "<path>""#, "see https://gigaplay.app/pc and <path>"].join("\n");
        assert_eq!(without_paths(&text), expected);
    }

    #[test]
    fn a_media_server_that_doesnt_answer_is_given_up_and_one_that_does_hears_hello() {
        let runtime = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
        runtime.block_on(async {
            let hello = json!({ "t": "hello" });
            let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
            let server = format!("http://{}", listener.local_addr().unwrap());
            let err = open_line(&server, "/pc/agent", &hello, Duration::from_secs(1)).await.unwrap_err();
            assert_eq!(format!("{err:#}"), "connect to the media server: no answer in 1 s");

            drop(listener.accept().await.unwrap());
            let answers = async {
                let mut ws = tokio_tungstenite::accept_async(listener.accept().await.unwrap().0).await.unwrap();
                ws.next().await.unwrap().unwrap().to_text().unwrap().to_string()
            };
            let (line, heard) = tokio::join!(open_line(&server, "/pc/agent", &hello, Duration::from_secs(10)), answers);
            assert!(line.is_ok());
            assert_eq!(heard, r#"{"t":"hello"}"#);
        });
    }

    #[test]
    fn answers_go_to_whoever_asked() {
        let _alone = state::alone();
        let runtime = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
        assert!(runtime.block_on(cars()).is_err(), "not connected: an error at once, not a wait");
        let (answer, answered) = oneshot::channel();
        ASKED.lock().unwrap().push(("pc-test".into(), answer));
        let (out, _) = tokio::sync::mpsc::unbounded_channel();
        let said = r#"{"t":"cars","r":"pc-test","cars":[{"id":"a1","label":"Tesla","linked":"2026-12-15T00:00:00.000Z","used":"2026-12-15T00:00:00.000Z"}]}"#;
        runtime.block_on(handle(said, &State::default(), &out));
        assert_eq!(runtime.block_on(answered).unwrap()["cars"][0]["label"], "Tesla");
        assert!(forget("pc-test").is_none(), "answered once");
    }

    #[test]
    fn a_car_that_just_linked_brings_the_offer_of_a_pin_once() {
        let _alone = state::alone();
        crate::pin::never_offered();
        let runtime = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
        let window = |line: &str| runtime.block_on(crate::local::answer(line)).offer_pin;
        let status = r#"{"ask":"status"}"#;
        let (out, mut asked) = tokio::sync::mpsc::unbounded_channel();
        *OUT.lock().unwrap() = Some(out.clone());
        ONLINE.store(true, Ordering::SeqCst);
        let mut comes = |car: &str| {
            runtime.block_on(async {
                greet(car.to_string());
                sleep(Duration::from_millis(50)).await;
                let Ok(question) = asked.try_recv() else { return false };
                let mut answer: Value = serde_json::from_str(question.to_text().unwrap()).unwrap();
                assert_eq!(answer["t"], "cars");
                answer["cars"] = json!([
                    { "id": "old", "label": "Tesla", "linked": "2026-12-15T00:00:00.000Z", "used": "2026-12-24T00:00:00.000Z" },
                    { "id": "new", "label": "Tesla", "linked": "2026-12-24T09:00:00.000Z", "used": "2026-12-24T09:00:00.000Z" },
                    { "id": "older", "label": null, "linked": null, "used": "2026-12-24T00:00:00.000Z" },
                ]);
                handle(&answer.to_string(), &State::default(), &out).await;
                sleep(Duration::from_millis(50)).await;
                true
            })
        };
        for car in ["old", "older", "gone", ""] {
            assert!(comes(car) && !window(status), "{car:?} didn't just link");
            assert!(!comes(car), "{car:?} is asked about once");
        }
        assert!(comes("new") && window(status));
        assert!(!window(r#"{"ask":"pin_offered"}"#), "Not now");
        assert!(!comes("new") && !window(status), "once");

        crate::pin::offer(true);
        assert!(!window(r#"{"ask":"pin","pin":"2468"}"#), "one is set");
        assert!(!window(r#"{"ask":"no_pin","old":"2468"}"#), "nor when it is taken off again");
        for off in ["no_pin", "pin_forgotten"] {
            window(r#"{"ask":"pin","pin":"2468"}"#);
            crate::pin::never_offered();
            if off == "pin_forgotten" {
                std::fs::remove_file(state::data_dir().join("pin.json")).unwrap();
            }
            window(&json!({ "ask": off, "old": "2468" }).to_string());
            assert!(crate::pin::length() == 0 && !crate::pin::may_offer(), "{off}: nor for one an earlier version set");
        }

        ONLINE.store(false, Ordering::SeqCst);
        *OUT.lock().unwrap() = None;
        let _ = std::fs::remove_dir_all(state::data_dir());
    }

    #[test]
    fn the_media_server_hears_awake_and_sleep() {
        let _alone = state::alone();
        let hello = hello(&State::default(), "pc1", "k", true);
        assert_eq!((hello["t"].as_str(), hello["awake"].as_bool()), (Some("hello"), Some(true)));
        assert_eq!(sleep_message().to_string(), r#"{"t":"sleep"}"#);
        assert_eq!(awake_message(false).to_string(), r#"{"awake":false,"t":"awake"}"#);
        assert!(!tell_server(&sleep_message()), "not connected: nothing sent, nothing breaks");
    }
}
