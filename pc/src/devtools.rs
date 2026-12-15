//! Chrome DevTools over the two pipes Chrome reads and writes with `--remote-debugging-pipe`: one
//! JSON message per call, each ending in a NUL byte. No port is opened.

use std::{
    collections::VecDeque,
    io::{BufRead, BufReader, Read, Write},
    sync::mpsc::{self, Receiver, RecvTimeoutError},
    time::{Duration, Instant},
};

use anyhow::{Context, Result, bail};
use serde::{Deserialize, de::DeserializeOwned};
use serde_json::{Value, json};

pub struct Devtools<R, W> {
    from: BufReader<R>,
    to: W,
    next: u64,
}

/// A call to a `Live` Chrome gives up on its answer after this.
const ANSWER_WITHIN: Duration = Duration::from_secs(3);

#[derive(Deserialize)]
struct Id {
    id: Option<u64>,
}

#[derive(Deserialize)]
struct Reply<T> {
    result: Option<T>,
    error: Option<Error>,
}

#[derive(Deserialize)]
struct Error {
    #[serde(default)]
    message: String,
}

impl<R: Read, W: Write> Devtools<R, W> {
    pub fn new(from: R, to: W) -> Self {
        Self { from: BufReader::new(from), to, next: 1 }
    }

    /// Sends `method` (to a page's `session`, or to the browser) and reads its answer, skipping
    /// events. Only what `T` names is read out of it.
    pub fn call<T: DeserializeOwned>(&mut self, session: Option<&str>, method: &str, params: Value) -> Result<T> {
        let id = self.next;
        self.next += 1;
        send(&mut self.to, id, session, method, params)?;
        loop {
            let mut message = Vec::new();
            self.from.read_until(0, &mut message).with_context(|| format!("{method}: Chrome stopped answering"))?;
            if message.pop() != Some(0) {
                bail!("{method}: Chrome closed DevTools");
            }
            if serde_json::from_slice::<Id>(&message).ok().and_then(|m| m.id) != Some(id) {
                continue;
            }
            return answer(serde_json::from_slice(&message).with_context(|| format!("{method}: unreadable answer"))?, method);
        }
    }
}

fn send(to: &mut impl Write, id: u64, session: Option<&str>, method: &str, params: Value) -> Result<()> {
    let mut message = json!({ "id": id, "method": method, "params": params });
    if let Some(session) = session {
        message["sessionId"] = json!(session);
    }
    let mut bytes = serde_json::to_vec(&message)?;
    bytes.push(0);
    to.write_all(&bytes).with_context(|| format!("{method}: Chrome stopped listening"))?;
    to.flush()?;
    Ok(())
}

fn answer<T>(reply: Reply<T>, method: &str) -> Result<T> {
    match (reply.result, reply.error) {
        (_, Some(error)) => bail!("{method}: {}", error.message),
        (Some(result), None) => Ok(result),
        (None, None) => bail!("{method}: no answer"),
    }
}

/// DevTools for as long as Chrome runs. What Chrome says is read on a thread of its own, to the
/// end even once nobody listens, so Chrome never waits on us; events wait in order until asked
/// for. A call gives up after `ANSWER_WITHIN` (a page that hangs), and its late answer is dropped.
pub struct Live<W> {
    to: W,
    from: Receiver<Value>,
    events: VecDeque<Value>,
    next: u64,
}

impl<W: Write> Live<W> {
    pub fn new(chrome: impl Read + Send + 'static, to: W) -> Self {
        let (heard, from) = mpsc::channel();
        std::thread::spawn(move || {
            let mut chrome = BufReader::new(chrome);
            loop {
                let mut message = Vec::new();
                if chrome.read_until(0, &mut message).is_err() || message.pop() != Some(0) {
                    return;
                }
                if let Ok(message) = serde_json::from_slice::<Value>(&message) {
                    let _ = heard.send(message);
                }
            }
        });
        Self { to, from, events: VecDeque::new(), next: 1 }
    }

    pub fn call<T: DeserializeOwned>(&mut self, session: Option<&str>, method: &str, params: Value) -> Result<T> {
        let id = self.next;
        self.next += 1;
        send(&mut self.to, id, session, method, params)?;
        let until = Instant::now() + ANSWER_WITHIN;
        loop {
            let message = match self.from.recv_timeout(until.saturating_duration_since(Instant::now())) {
                Ok(message) => message,
                Err(RecvTimeoutError::Timeout) => bail!("{method}: no answer"),
                Err(RecvTimeoutError::Disconnected) => bail!("{method}: Chrome closed DevTools"),
            };
            match message.get("id").and_then(Value::as_u64) {
                Some(answered) if answered == id => {
                    return answer(serde_json::from_value(message).with_context(|| format!("{method}: unreadable answer"))?, method);
                }
                Some(_) => {}
                None => self.events.push_back(message),
            }
        }
    }

    /// The next event, waiting at most `within`: None when none came, an error once Chrome has
    /// closed DevTools and every event is read.
    pub fn event(&mut self, within: Duration) -> Result<Option<Value>> {
        if let Some(event) = self.events.pop_front() {
            return Ok(Some(event));
        }
        let until = Instant::now() + within;
        loop {
            match self.from.recv_timeout(until.saturating_duration_since(Instant::now())) {
                Ok(message) if message.get("id").is_none() => return Ok(Some(message)),
                Ok(_) => {}
                Err(RecvTimeoutError::Timeout) => return Ok(None),
                Err(RecvTimeoutError::Disconnected) => bail!("Chrome closed DevTools"),
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_call_reads_its_own_answer_past_events() {
        let from: &[u8] = b"{\"method\":\"Target.targetCreated\",\"params\":{}}\0{\"id\":9,\"result\":{}}\0{\"id\":1,\"result\":{\"cookies\":[{\"name\":\"a\",\"value\":\"secret\"}]}}\0";
        let mut sent = Vec::new();
        let mut devtools = Devtools::new(from, &mut sent);
        #[derive(Deserialize)]
        struct Cookie {
            name: String,
        }
        #[derive(Deserialize)]
        struct Cookies {
            cookies: Vec<Cookie>,
        }
        let got: Cookies = devtools.call(None, "Storage.getCookies", json!({})).unwrap();
        assert_eq!(got.cookies[0].name, "a");
        assert_eq!(sent, b"{\"id\":1,\"method\":\"Storage.getCookies\",\"params\":{}}\0");
    }

    #[test]
    fn errors_and_a_closed_pipe_say_so() {
        let from: &[u8] = b"{\"id\":1,\"error\":{\"code\":-32601,\"message\":\"'Nope.nope' wasn't found\"}}\0{\"id\":2,\"result\":{}";
        let mut devtools = Devtools::new(from, Vec::new());
        let err = devtools.call::<Value>(Some("S1"), "Nope.nope", json!({})).unwrap_err().to_string();
        assert!(err.contains("wasn't found"), "{err}");
        let err = devtools.call::<Value>(None, "Browser.close", json!({})).unwrap_err().to_string();
        assert!(err.contains("closed DevTools"), "{err}");
    }

    #[test]
    fn live_keeps_events_in_order_and_ends_when_chrome_does() {
        let from: &'static [u8] =
            b"{\"method\":\"Media.playerCreated\",\"params\":{\"n\":1}}\0{\"id\":1,\"result\":{\"ok\":true}}\0{\"method\":\"Media.playerCreated\",\"params\":{\"n\":2}}\0";
        let mut sent = Vec::new();
        let mut live = Live::new(from, &mut sent);
        let got: Value = live.call(Some("S1"), "Media.enable", json!({})).unwrap();
        assert_eq!(got["ok"], true);
        assert_eq!(live.event(Duration::from_secs(1)).unwrap().unwrap()["params"]["n"], 1, "the one heard before the answer");
        assert_eq!(live.event(Duration::from_secs(1)).unwrap().unwrap()["params"]["n"], 2);
        assert!(live.event(Duration::from_secs(1)).is_err(), "Chrome closed the pipe");
        assert!(live.call::<Value>(None, "Browser.getVersion", json!({})).unwrap_err().to_string().contains("closed DevTools"));
        drop(live);
        assert!(sent.starts_with(b"{\"id\":1,\"method\":\"Media.enable\",\"params\":{},\"sessionId\":\"S1\"}\0"));
    }

    #[test]
    fn live_gives_up_on_a_page_that_doesnt_answer_and_drops_its_late_answer() {
        let (from, mut chrome) = std::io::pipe().unwrap();
        let mut live = Live::new(from, Vec::new());
        let started = Instant::now();
        assert!(live.call::<Value>(None, "Runtime.evaluate", json!({})).unwrap_err().to_string().contains("no answer"));
        assert!(started.elapsed() >= ANSWER_WITHIN && started.elapsed() < ANSWER_WITHIN * 2);
        assert!(live.event(Duration::from_millis(20)).unwrap().is_none());
        chrome.write_all(b"{\"id\":1,\"result\":{\"late\":true}}\0{\"id\":2,\"result\":{\"late\":false}}\0").unwrap();
        let got: Value = live.call(None, "Browser.getVersion", json!({})).unwrap();
        assert_eq!(got["late"], false);
    }

    #[test]
    fn a_page_session_goes_with_its_call() {
        let from: &[u8] = b"{\"id\":1,\"sessionId\":\"S1\",\"result\":{}}\0";
        let mut sent = Vec::new();
        Devtools::new(from, &mut sent).call::<Value>(Some("S1"), "Network.deleteCookies", json!({ "name": "a" })).unwrap();
        let sent: Value = serde_json::from_slice(&sent[..sent.len() - 1]).unwrap();
        assert_eq!(sent["sessionId"], "S1");
    }
}
