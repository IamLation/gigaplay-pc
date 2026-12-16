//! The car's line to the page of an app it opened: `crate::page`, run by `open-app` beside the app's
//! Chrome, connects to `\\.\pipe\GigaplayPage`, which this service makes first so nothing else
//! answers under its name, and takes it only from the session at the PC's screen, where Sunshine
//! starts apps. One JSON object a line each way: the car's `page` messages to the page, the page's
//! to the car on the stream it is on. One page at a time: a newer one takes over. What passes is
//! never logged: the page's messages hold the title.

use std::{
    os::windows::io::AsRawHandle,
    sync::{
        Mutex,
        atomic::{AtomicU64, Ordering},
    },
    time::Duration,
};

use serde_json::{Value, json};
use tokio::{
    io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader},
    net::windows::named_pipe::NamedPipeServer,
    sync::{
        mpsc::{self, UnboundedSender},
        watch,
    },
};
use tokio_tungstenite::tungstenite::Message;
use tracing::{info, warn};

pub const PIPE: &str = r"\\.\pipe\GigaplayPage";
/// The longest message either way: a state with its title, a command.
pub const LINE: usize = 8 * 1024;

struct Car {
    id: u64,
    out: UnboundedSender<Message>,
    /// Its `hello` and `layout`, for a page that connects after they came.
    hello: Option<String>,
    layout: Option<String>,
}

static CAR: Mutex<Option<Car>> = Mutex::new(None);
static PAGE: Mutex<Option<(u64, UnboundedSender<String>)>> = Mutex::new(None);
static IDS: AtomicU64 = AtomicU64::new(1);

/// The car on a stream, its page messages heard until this is dropped.
pub struct CarOn(u64);

impl Drop for CarOn {
    fn drop(&mut self) {
        let Ok(mut car) = CAR.lock() else { return };
        if car.as_ref().is_some_and(|car| car.id == self.0) {
            *car = None;
            drop(car);
            to_page(json!({ "car": "off" }).to_string());
        }
    }
}

pub fn car_on(out: &UnboundedSender<Message>) -> CarOn {
    let id = IDS.fetch_add(1, Ordering::SeqCst);
    if let Ok(mut car) = CAR.lock() {
        *car = Some(Car { id, out: out.clone(), hello: None, layout: None });
    }
    CarOn(id)
}

/// A car's message of type `page`, on to the page as one line.
pub fn from_car(text: &str) {
    let Some((message, line)) = page_line(text) else { return };
    if let Ok(mut car) = CAR.lock()
        && let Some(car) = car.as_mut()
    {
        match message["do"].as_str() {
            Some("hello") => car.hello = Some(line.clone()),
            Some("layout") => car.layout = Some(line.clone()),
            _ => {}
        }
    }
    to_page(line);
}

/// A page message as one line: a JSON object of type `page`, written again so it holds no line
/// break, within `LINE`.
fn page_line(text: &str) -> Option<(Value, String)> {
    let message: Value = serde_json::from_str(text).ok()?;
    let line = message.to_string();
    (message["t"] == "page" && line.len() <= LINE).then_some((message, line))
}

fn to_page(line: String) -> bool {
    PAGE.lock().ok().and_then(|page| page.as_ref().map(|(_, page)| page.send(line).is_ok())).unwrap_or(false)
}

/// A line from the page, to the car as a `page` message.
fn to_car(line: &str) {
    let Ok(Value::Object(mut message)) = serde_json::from_str::<Value>(line) else { return };
    message.insert("t".into(), json!("page"));
    send_car(&Value::Object(message));
}

fn send_car(message: &Value) {
    if let Ok(car) = CAR.lock()
        && let Some(car) = car.as_ref()
    {
        let _ = car.out.send(Message::text(message.to_string()));
    }
}

/// The session at the PC's screen: Sunshine starts apps there.
fn at_the_screen(pipe: &NamedPipeServer) -> bool {
    use windows_sys::Win32::System::{Pipes::GetNamedPipeClientSessionId, RemoteDesktop::WTSGetActiveConsoleSessionId};
    let mut session = u32::MAX;
    let read = unsafe { GetNamedPipeClientSessionId(pipe.as_raw_handle(), &mut session) } != 0;
    read && session == unsafe { WTSGetActiveConsoleSessionId() }
}

pub async fn serve(mut stop: watch::Receiver<bool>) {
    let mut waiting = loop {
        match crate::local::create(PIPE, true) {
            Ok(pipe) => break pipe,
            Err(err) => {
                warn!("the app's page can't reach this service: {err:#}");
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
                let next = match crate::local::create(PIPE, false) {
                    Ok(next) => next,
                    Err(err) => {
                        warn!("{err:#}");
                        tokio::time::sleep(Duration::from_secs(1)).await;
                        continue;
                    }
                };
                let pipe = std::mem::replace(&mut waiting, next);
                if connected.is_err() {
                    continue;
                }
                if at_the_screen(&pipe) {
                    tokio::spawn(page(pipe));
                } else {
                    warn!("refused a page line from another session");
                }
            }
            _ = stop.changed() => return,
        }
    }
}

async fn page(pipe: NamedPipeServer) {
    let id = IDS.fetch_add(1, Ordering::SeqCst);
    let (tx, mut rx) = mpsc::unbounded_channel::<String>();
    if let Ok(car) = CAR.lock()
        && let Some(car) = car.as_ref()
    {
        for line in [&car.hello, &car.layout].into_iter().flatten() {
            let _ = tx.send(line.clone());
        }
    }
    if let Ok(mut page) = PAGE.lock() {
        *page = Some((id, tx));
    }
    info!("the app's page is connected");
    let (read, mut write) = tokio::io::split(pipe);
    let mut read = BufReader::new(read);
    let reading = async {
        let mut line = String::new();
        loop {
            line.clear();
            match (&mut read).take(LINE as u64 + 1).read_line(&mut line).await {
                Ok(0) | Err(_) => return,
                Ok(_) if !line.ends_with('\n') => return,
                Ok(_) => to_car(line.trim_end()),
            }
        }
    };
    let writing = async {
        while let Some(line) = rx.recv().await {
            if write.write_all(format!("{line}\n").as_bytes()).await.is_err() {
                return;
            }
        }
    };
    tokio::select! {
        _ = reading => {}
        _ = writing => {}
    }
    let ours = PAGE.lock().is_ok_and(|mut page| page.take_if(|(had, _)| *had == id).is_some());
    if ours {
        info!("the app's page is gone");
        send_car(&json!({ "t": "page", "v": 1, "on": false }));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn read(line: &str) -> Value {
        serde_json::from_str(line).unwrap()
    }

    #[test]
    fn only_page_messages_pass_on_one_line() {
        let (message, line) = page_line(" {\"t\":\"page\",\n\"v\":1,\"do\":\"seek\",\"to\":61.5}").unwrap();
        assert_eq!((read(&line), message["to"].as_f64()), (json!({ "t": "page", "v": 1, "do": "seek", "to": 61.5 }), Some(61.5)));
        let (_, typed) = page_line("{\"t\":\"page\",\"do\":\"text\",\"s\":\"a\\nb\"}").unwrap();
        assert!(!typed.contains('\n'), "{typed}");
        for not in [r#"{"t":"stop","quit":true}"#, r#"["page"]"#, "page", r#"{"do":"play"}"#] {
            assert!(page_line(not).is_none(), "{not}");
        }
        assert!(page_line(&format!(r#"{{"t":"page","s":"{}"}}"#, "a".repeat(LINE))).is_none(), "too long");
    }

    #[test]
    fn the_page_reaches_the_car_on_the_stream_and_the_car_its_page() {
        let (out, mut car) = mpsc::unbounded_channel();
        let on = car_on(&out);
        from_car(r#"{"t":"page","v":1,"do":"hello"}"#);
        from_car(r#"{"t":"page","v":1,"do":"layout","w":773,"h":521,"fw":773,"fh":580}"#);
        let (hello, layout) = CAR.lock().unwrap().as_ref().map(|car| (car.hello.clone().unwrap(), car.layout.clone().unwrap())).unwrap();
        assert_eq!((read(&hello)["do"].as_str(), read(&layout)["w"].as_u64()), (Some("hello"), Some(773)), "kept for a page that comes later");

        let (tx, mut page) = mpsc::unbounded_channel();
        *PAGE.lock().unwrap() = Some((0, tx));
        from_car(r#"{"t":"page","v":1,"do":"pause"}"#);
        assert_eq!(read(&page.try_recv().unwrap()), json!({ "t": "page", "v": 1, "do": "pause" }));

        to_car(r#"{"v":1,"paused":true,"title":"A Film"}"#);
        to_car("not json");
        let Message::Text(text) = car.try_recv().unwrap() else { panic!("text") };
        let heard: Value = serde_json::from_str(text.as_str()).unwrap();
        assert_eq!((heard["t"].as_str(), heard["paused"].as_bool(), heard["title"].as_str()), (Some("page"), Some(true), Some("A Film")));
        assert!(car.try_recv().is_err());

        drop(on);
        assert_eq!(page.try_recv().unwrap(), r#"{"car":"off"}"#, "the page hears the car left");
        to_car(r#"{"v":1,"paused":false}"#);
        assert!(car.try_recv().is_err(), "nobody to tell");
        *PAGE.lock().unwrap() = None;
    }
}
