//! Chrome DevTools over the two pipes Chrome reads and writes with `--remote-debugging-pipe`: one
//! JSON message per call, each ending in a NUL byte. No port is opened.

use std::io::{BufRead, BufReader, Read, Write};

use anyhow::{Context, Result, bail};
use serde::{Deserialize, de::DeserializeOwned};
use serde_json::{Value, json};

pub struct Devtools<R, W> {
    from: BufReader<R>,
    to: W,
    next: u64,
}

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
        let mut message = json!({ "id": id, "method": method, "params": params });
        if let Some(session) = session {
            message["sessionId"] = json!(session);
        }
        let mut bytes = serde_json::to_vec(&message)?;
        bytes.push(0);
        self.to.write_all(&bytes).with_context(|| format!("{method}: Chrome stopped listening"))?;
        self.to.flush()?;
        loop {
            let mut message = Vec::new();
            self.from.read_until(0, &mut message).with_context(|| format!("{method}: Chrome stopped answering"))?;
            if message.pop() != Some(0) {
                bail!("{method}: Chrome closed DevTools");
            }
            if serde_json::from_slice::<Id>(&message).ok().and_then(|m| m.id) != Some(id) {
                continue;
            }
            let reply: Reply<T> = serde_json::from_slice(&message).with_context(|| format!("{method}: unreadable answer"))?;
            return match (reply.result, reply.error) {
                (_, Some(error)) => bail!("{method}: {}", error.message),
                (Some(result), None) => Ok(result),
                (None, None) => bail!("{method}: no answer"),
            };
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
    fn a_page_session_goes_with_its_call() {
        let from: &[u8] = b"{\"id\":1,\"sessionId\":\"S1\",\"result\":{}}\0";
        let mut sent = Vec::new();
        Devtools::new(from, &mut sent).call::<Value>(Some("S1"), "Network.deleteCookies", json!({ "name": "a" })).unwrap();
        let sent: Value = serde_json::from_slice(&sent[..sent.len() - 1]).unwrap();
        assert_eq!(sent["sessionId"], "S1");
    }
}
