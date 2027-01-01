use std::{
    io::{BufRead, BufReader, Write},
    time::{Duration, Instant},
};

use anyhow::{Context, Result, bail};
use serde::{Deserialize, Serialize};
use tokio::{
    io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt},
    net::windows::named_pipe::{NamedPipeServer, ServerOptions},
    sync::watch,
};
use tracing::{info, warn};

use crate::{
    agent, session,
    state::{Link, State},
    sunshine, winsvc,
};

const PIPE: &str = r"\\.\pipe\GigaplayPC";

#[derive(Serialize, Deserialize, Clone, Copy, PartialEq, Eq, Debug)]
#[serde(rename_all = "snake_case")]
pub enum Ask {
    Status,
    End,
    Off,
    On,
    AwakeOn,
    AwakeOff,
    Code,
    UpdatesOn,
    UpdatesOff,
    UnlinkAll,
    Cars,
    Unlink,
    Games,
    Logs,
    InstallUpdate,
    Measured,
    NoChrome,
    Pin,
    NoPin,
    PinForgotten,
    PinOffered,
}

#[derive(Serialize, Deserialize)]
struct Request {
    ask: Ask,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    car: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    found: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pin: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    old: Option<String>,
}

impl Request {
    fn new(ask: Ask) -> Request {
        Request { ask, car: None, found: None, pin: None, old: None }
    }
}

#[derive(Serialize, Deserialize, Clone, PartialEq, Eq, Debug)]
pub struct Car {
    pub id: String,
    #[serde(default)]
    pub label: Option<String>,
    #[serde(default)]
    pub linked: Option<String>,
    #[serde(default)]
    pub used: Option<String>,
}

#[derive(Serialize, Deserialize, Clone, Copy, PartialEq, Eq, Debug, Default)]
#[serde(rename_all = "snake_case")]
pub enum Stream {
    #[default]
    None,
    Playing,
    Left,
    Closing,
    #[serde(other)]
    Unknown,
}

#[derive(Serialize, Deserialize, Clone, Copy, PartialEq, Eq, Debug, Default)]
#[serde(rename_all = "snake_case")]
pub enum Part {
    Running,
    Stopped,
    Missing,
    #[default]
    #[serde(other)]
    Unknown,
}

/// The service may be newer than the window still open: a new field needs a default.
#[derive(Serialize, Deserialize, Clone, PartialEq, Eq, Debug, Default)]
pub struct Status {
    #[serde(default)]
    pub v: String,
    #[serde(default)]
    pub set_up: bool,
    #[serde(default)]
    pub online: bool,
    #[serde(default)]
    pub off: bool,
    #[serde(default)]
    pub stream: Stream,
    #[serde(default)]
    pub closes_in: Option<u64>,
    #[serde(default)]
    pub sunshine: Part,
    #[serde(default)]
    pub controller_driver: Part,
    #[serde(default)]
    pub awake: bool,
    #[serde(default)]
    pub on_demand: bool,
    #[serde(default)]
    pub own_sid: bool,
    #[serde(default = "yes")]
    pub auto_update: bool,
    #[serde(default)]
    pub pin: usize,
    #[serde(default)]
    pub offer_pin: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub unlinked: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub playing: Option<String>,
    #[serde(default)]
    pub site: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub update: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub logs: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub games: Option<Vec<serde_json::Value>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cars: Option<Vec<Car>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub code: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

fn yes() -> bool {
    true
}

fn status() -> Status {
    let (stream, closes_in) = session::phase();
    let playing = session::playing();
    Status {
        v: crate::VERSION.to_string(),
        set_up: agent::set_up(),
        online: agent::online(),
        off: session::off(),
        stream,
        closes_in,
        sunshine: part(&winsvc::state_of(sunshine::SERVICE)),
        controller_driver: part(&crate::driver::service()),
        awake: crate::awake::wanted(),
        on_demand: crate::demand::controlled(),
        own_sid: winsvc::runs_with_own_sid(),
        auto_update: crate::update::automatic(),
        pin: crate::pin::length(),
        offer_pin: crate::pin::offering(),
        unlinked: None,
        site: playing.as_deref().is_some_and(crate::games::in_chrome),
        playing,
        update: crate::update::pending(),
        games: None,
        logs: None,
        cars: None,
        code: None,
        error: None,
    }
}

fn part(state: &str) -> Part {
    match state {
        "running" => Part::Running,
        "missing" => Part::Missing,
        "unknown" => Part::Unknown,
        _ => Part::Stopped,
    }
}

const LOGS_TO_WINDOW: u64 = 512 * 1024;

const CODE_EVERY: Duration = Duration::from_secs(5);
const ANSWER_WITHIN: Duration = Duration::from_secs(15);

static LAST_CODE: tokio::sync::Mutex<Option<(Instant, Result<String, String>)>> = tokio::sync::Mutex::const_new(None);

/// A held lock means a code still on its way, which has let nobody in.
fn forget_code() {
    if let Ok(mut last) = LAST_CODE.try_lock() {
        *last = None;
    }
}

async fn code<F: Future<Output = Result<String>>>(fetch: impl FnOnce() -> F) -> Result<String, String> {
    let mut last = LAST_CODE.lock().await;
    if let Some((at, code)) = last.as_ref()
        && at.elapsed() < CODE_EVERY
    {
        return code.clone();
    }
    let code = fetch().await.map_err(|err| {
        warn!("link code: {err:#}");
        format!("{err:#}")
    });
    *last = Some((Instant::now(), code.clone()));
    code
}

pub fn plain(found: &str) -> bool {
    found.starts_with("app=") && found.len() <= 960 && found.chars().all(|c| c.is_ascii_alphanumeric() || " =,.-".contains(c))
}

pub async fn answer(line: &str) -> Status {
    let Request { ask, car, found, pin, old } = match serde_json::from_str::<Request>(line) {
        Ok(request) => request,
        Err(err) => return Status { error: Some(format!("unreadable question: {err}")), ..status() },
    };
    match ask {
        Ask::Measured => {
            let Some(found) = found.filter(|found| plain(found)) else { return Status { error: Some("not a measure".into()), ..status() } };
            if found.split(' ').any(|word| word == "pipe=off") {
                warn!("measured {found}");
            } else {
                info!("measured {found}");
            }
        }
        Ask::NoChrome => {
            warn!("Chrome isn't installed");
            session::explain(session::NO_CHROME);
        }
        Ask::Code => {
            return match code(|| async { crate::api::code(&Link::load()?).await }).await {
                Ok(code) => Status { code: Some(code), ..status() },
                Err(err) => Status { error: Some(err), ..status() },
            };
        }
        Ask::Status => {}
        Ask::Games => return Status { games: Some(crate::games::kept().unwrap_or_default()), ..status() },
        Ask::InstallUpdate => crate::update::install(),
        Ask::Logs => return Status { logs: Some(agent::recent_logs(LOGS_TO_WINDOW)), ..status() },
        Ask::UpdatesOn | Ask::UpdatesOff => crate::update::set_automatic(ask == Ask::UpdatesOn),
        Ask::UnlinkAll => {
            info!("asked from this PC's Gigaplay window: unlink all cars");
            return match agent::unlink_all().await {
                Ok(cars) => {
                    forget_code();
                    Status { unlinked: Some(cars), ..status() }
                }
                Err(err) => Status { error: Some(format!("{err:#}")), ..status() },
            };
        }
        Ask::Cars => {
            return match agent::cars().await {
                Ok(cars) => Status { cars, ..status() },
                Err(err) => Status { error: Some(format!("{err:#}")), ..status() },
            };
        }
        Ask::Unlink => {
            info!("asked from this PC's Gigaplay window: unlink a car");
            return match agent::unlink(car.as_deref().unwrap_or_default()).await {
                Ok(cars) => {
                    forget_code();
                    Status { unlinked: cars, ..status() }
                }
                Err(err) => Status { error: Some(format!("{err:#}")), ..status() },
            };
        }
        Ask::AwakeOn | Ask::AwakeOff => crate::awake::set(ask == Ask::AwakeOn),
        Ask::Pin | Ask::NoPin => {
            let on = ask == Ask::Pin;
            let kept = if on { crate::pin::set(pin.as_deref().unwrap_or_default(), old.as_deref()) } else { crate::pin::clear(old.as_deref()) };
            if let Err(err) = kept {
                info!(on, "the PIN stays as it was: {err:#}");
                return Status { error: Some(format!("{err:#}")), ..status() };
            }
            info!(on, "the PIN changed on this PC");
            agent::tell_server(&agent::pin_message());
            if on {
                session::lock_out();
            }
        }
        Ask::PinOffered => crate::pin::offer(false),
        Ask::PinForgotten => {
            if crate::pin::forgotten() {
                info!("an administrator took the forgotten PIN off");
                agent::tell_server(&agent::pin_message());
            }
        }
        Ask::End | Ask::Off | Ask::On => {
            info!(?ask, "asked from this PC's Gigaplay window");
            if ask != Ask::End {
                session::set_off(ask == Ask::Off);
                crate::awake::apply();
            }
            if ask == Ask::Off {
                crate::demand::rest();
            }
            if ask == Ask::End || (ask == Ask::Off && session::phase().0 != Stream::None) {
                match State::load() {
                    Ok(state) => session::end_from_pc(state, if ask == Ask::Off { session::TURNED_OFF } else { session::ENDED_ON_PC }),
                    Err(err) => return Status { error: Some(format!("{err:#}")), ..status() },
                }
            }
        }
    }
    status()
}

/// SYSTEM, Administrators and this service: everything.
pub fn ours_only() -> &'static str {
    static OURS: std::sync::OnceLock<String> = std::sync::OnceLock::new();
    OURS.get_or_init(|| {
        let service = crate::winsvc::sid().ok().filter(|_| crate::winsvc::runs_with_own_sid()).unwrap_or_else(|| "LS".into());
        format!("D:(A;;GA;;;SY)(A;;GA;;;BA)(A;;GA;;;{service})")
    })
}

/// Whoever is signed in here too: read and write.
pub fn create(name: &str, first: bool) -> Result<NamedPipeServer> {
    create_for(&format!("{}(A;;GRGW;;;IU)", ours_only()), name, first)
}

pub fn create_for(who: &str, name: &str, first: bool) -> Result<NamedPipeServer> {
    use windows_sys::Win32::Security::SECURITY_ATTRIBUTES;
    let descriptor = crate::acl::Descriptor::new(who)?;
    let mut attributes = SECURITY_ATTRIBUTES { nLength: size_of::<SECURITY_ATTRIBUTES>() as u32, lpSecurityDescriptor: descriptor.0, bInheritHandle: 0 };
    let made = unsafe {
        ServerOptions::new()
            .first_pipe_instance(first)
            .reject_remote_clients(true)
            .create_with_security_attributes_raw(name, &mut attributes as *mut SECURITY_ATTRIBUTES as *mut _)
    };
    made.with_context(|| format!("open {name}"))
}

pub async fn serve(mut stop: watch::Receiver<bool>) {
    let mut warned = false;
    let mut waiting = loop {
        match create(PIPE, true) {
            Ok(pipe) => break pipe,
            Err(err) => {
                if !warned {
                    warn!("the window can't reach this service yet: {err:#}");
                    warned = true;
                }
                tokio::select! {
                    _ = tokio::time::sleep(Duration::from_secs(10)) => {}
                    _ = stop.changed() => return,
                }
            }
        }
    };
    loop {
        tokio::select! {
            connected = waiting.connect() => {
                // Made before this one is answered, or the pipe's name would be free for a moment.
                let next = match create(PIPE, false) {
                    Ok(next) => next,
                    Err(err) => {
                        warn!("{err:#}");
                        tokio::time::sleep(Duration::from_secs(1)).await;
                        continue;
                    }
                };
                let pipe = std::mem::replace(&mut waiting, next);
                if connected.is_ok() {
                    tokio::spawn(async move {
                        let _ = tokio::time::timeout(ANSWER_WITHIN, reply(pipe)).await;
                    });
                }
            }
            _ = stop.changed() => return,
        }
    }
}

async fn reply(pipe: NamedPipeServer) -> Result<()> {
    let mut pipe = tokio::io::BufReader::new(pipe);
    let mut line = String::new();
    (&mut pipe).take(1024).read_line(&mut line).await?;
    let mut out = serde_json::to_vec(&answer(line.trim()).await)?;
    out.push(b'\n');
    let pipe = pipe.get_mut();
    pipe.write_all(&out).await?;
    pipe.flush().await?;
    Ok(())
}

pub fn ask(ask: Ask) -> Result<Status> {
    send(Request::new(ask))
}

pub fn unlink(car: &str) -> Result<Status> {
    send(Request { car: Some(car.to_string()), ..Request::new(Ask::Unlink) })
}

pub fn set_pin(pin: String, old: Option<String>) -> Result<Status> {
    send(Request { pin: Some(pin), old, ..Request::new(Ask::Pin) })
}

pub fn clear_pin(old: String) -> Result<Status> {
    send(Request { old: Some(old), ..Request::new(Ask::NoPin) })
}

pub fn measured(found: &str) -> Result<()> {
    match send(Request { found: Some(found.to_string()), ..Request::new(Ask::Measured) })?.error {
        Some(err) => bail!(err),
        None => Ok(()),
    }
}

fn send(request: Request) -> Result<Status> {
    let deadline = Instant::now() + Duration::from_millis(1500);
    let mut pipe = loop {
        match std::fs::OpenOptions::new().read(true).write(true).open(PIPE) {
            Ok(pipe) => break pipe,
            // ERROR_PIPE_BUSY
            Err(err) if err.raw_os_error() == Some(231) && Instant::now() < deadline => std::thread::sleep(Duration::from_millis(30)),
            Err(err) => return Err(err).context("Gigaplay's service isn't answering"),
        }
    };
    let mut question = serde_json::to_vec(&request)?;
    question.push(b'\n');
    pipe.write_all(&question)?;
    let mut line = String::new();
    BufReader::new(pipe).read_line(&mut line).context("Gigaplay's service didn't answer")?;
    serde_json::from_str(line.trim()).context("unreadable answer from Gigaplay's service")
}

const NO_CODE: &str = "Couldn’t get a code. Check this PC’s internet, then try again.";

pub fn link_code() -> Result<String> {
    let no_pipe = |err: &anyhow::Error| err.root_cause().downcast_ref::<std::io::Error>().is_some_and(|err| err.kind() == std::io::ErrorKind::NotFound);
    let mut tries = 0;
    let status = loop {
        match ask(Ask::Code) {
            Ok(status) => break status,
            Err(err) if no_pipe(&err) && tries < 10 => {
                tries += 1;
                std::thread::sleep(Duration::from_millis(500));
            }
            Err(err) if no_pipe(&err) => bail!("Gigaplay isn’t running. {}", crate::app::STOPPED),
            Err(_) => bail!(NO_CODE),
        }
    };
    match (status.code, status.error) {
        (Some(code), _) => Ok(code),
        (None, Some(err)) if err.starts_with("unreadable question") => {
            bail!("Gigaplay’s service is still the earlier version. Try again in a minute, or restart the PC.")
        }
        _ => bail!(NO_CODE),
    }
}

/// For Setup, so that the program opens on its code and not on a service still starting.
#[cfg(any(feature = "bundle", test))]
pub fn wait_connected(within: Duration) {
    let until = Instant::now() + within;
    while !ask(Ask::Status).is_ok_and(|status| status.online) && Instant::now() < until {
        std::thread::sleep(Duration::from_millis(250));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn setup_goes_on_without_the_service() {
        let started = Instant::now();
        wait_connected(Duration::from_millis(600));
        assert!((Duration::from_millis(600)..Duration::from_secs(5)).contains(&started.elapsed()));
    }

    #[test]
    fn without_the_service_the_window_says_it_isnt_running() {
        let started = Instant::now();
        let err = link_code().unwrap_err().to_string();
        assert!(err.starts_with("Gigaplay isn’t running"), "{err}");
        assert!(started.elapsed() < Duration::from_secs(8));
    }

    #[test]
    fn the_code_is_asked_for_once_per_few_seconds() {
        let runtime = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
        assert_eq!(runtime.block_on(code(|| async { Ok("482913".to_string()) })), Ok("482913".to_string()));
        let again = runtime.block_on(code(|| async { anyhow::bail!("asked twice") }));
        assert_eq!(again, Ok("482913".to_string()), "the last answer, not a second request");
        forget_code();
        assert_eq!(runtime.block_on(code(|| async { Ok("771204".to_string()) })), Ok("771204".to_string()), "a new one after an unlink");
    }

    #[test]
    fn an_older_window_reads_a_newer_service() {
        let s: Status = serde_json::from_str(r#"{"v":"9.9.9","online":true,"stream":"rewinding","sunshine":"updating","later":{"x":1}}"#).unwrap();
        assert_eq!((s.v.as_str(), s.online, s.stream, s.sunshine), ("9.9.9", true, Stream::Unknown, Part::Unknown));
        assert_eq!((s.off, s.set_up, s.closes_in, s.error, s.awake, s.on_demand), (false, false, None, None, false, false));
    }

    #[test]
    fn questions_and_answers_are_one_line_each() {
        assert_eq!(serde_json::to_string(&Request::new(Ask::End)).unwrap(), r#"{"ask":"end"}"#);
        assert_eq!(serde_json::to_string(&Request::new(Ask::AwakeOn)).unwrap(), r#"{"ask":"awake_on"}"#);
        assert_eq!(serde_json::to_string(&Request::new(Ask::AwakeOff)).unwrap(), r#"{"ask":"awake_off"}"#);
        assert_eq!(serde_json::to_string(&Request { car: Some("0d52".into()), ..Request::new(Ask::Unlink) }).unwrap(), r#"{"ask":"unlink","car":"0d52"}"#);
        let cars = Status {
            cars: Some(vec![Car { id: "a1".into(), label: None, linked: None, used: Some("2026-12-14T00:00:00.000Z".into()) }]),
            ..Default::default()
        };
        assert_eq!(serde_json::from_str::<Status>(&serde_json::to_string(&cars).unwrap()).unwrap(), cars);
        let s = Status { v: "0.2.40".into(), stream: Stream::Left, closes_in: Some(540), sunshine: Part::Running, ..Default::default() };
        let line = serde_json::to_string(&s).unwrap();
        assert!(!line.contains('\n') && !line.contains("error"), "{line}");
        assert_eq!(serde_json::from_str::<Status>(&line).unwrap(), s);
    }

    #[test]
    fn a_question_from_a_newer_window_gets_the_status_and_why() {
        let _alone = crate::state::alone();
        let runtime = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
        let s = runtime.block_on(answer(r#"{"ask":"dance"}"#));
        assert!(s.error.is_some_and(|e| e.contains("unreadable question")) && s.code.is_none());
        assert_eq!(s.v, crate::VERSION);
        let offline = runtime.block_on(answer(r#"{"ask":"cars"}"#));
        assert!(offline.cars.is_none() && offline.error.is_some_and(|e| e.contains("isn't connected")), "not connected: says so");
        let unlink = runtime.block_on(answer(r#"{"ask":"unlink","car":"0d52"}"#));
        assert!(unlink.unlinked.is_none() && unlink.error.is_some());
    }

    #[test]
    fn only_a_pages_plain_words_reach_the_log() {
        let found = "app=peacock page=on watched=1 filled=1 rungs=back.history.1,pause.video.2,seek.none.1";
        assert!(plain(found));
        assert!(plain("app=netflix pipe=off why=start"));
        for not in ["peacock pipe=on", "app=x url=https://www.peacocktv.com/watch", "app=x\nERROR forged", "app=x title=Mr. Robot: S1", "app=x path=C:\\Users"]
        {
            assert!(!plain(not), "{not}");
        }
        let longest = format!("app={}", "a".repeat(956));
        assert!(plain(&longest) && !plain(&format!("{longest}a")));
        let request = serde_json::to_string(&Request { found: Some(longest), ..Request::new(Ask::Measured) }).unwrap();
        assert!(request.len() < 1024, "within the 1024 bytes the service reads of a question");
        let request = serde_json::to_string(&Request { found: Some(found.into()), ..Request::new(Ask::Measured) }).unwrap();
        assert_eq!(request, format!(r#"{{"ask":"measured","found":"{found}"}}"#));
        let runtime = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
        assert!(runtime.block_on(answer(&request)).error.is_none());
        let refused = runtime.block_on(answer(r#"{"ask":"measured","found":"app=x url=https://a.com/"}"#));
        assert_eq!(refused.error.as_deref(), Some("not a measure"));
        assert!(runtime.block_on(answer(r#"{"ask":"measured"}"#)).error.is_some());
    }
}
