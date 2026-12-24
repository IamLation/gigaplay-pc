use std::{sync::OnceLock, time::Duration};

use anyhow::{Context, Result, anyhow, bail};
use serde::Deserialize;
use serde_json::{Value, json};

use crate::{
    VERSION,
    state::{self, Link, State},
};

#[derive(Deserialize)]
pub struct Registered {
    pub id: String,
    pub key: String,
    #[serde(rename = "codeKey")]
    pub code_key: String,
}

#[derive(Deserialize)]
struct Code {
    code: String,
}

pub fn client() -> &'static reqwest::Client {
    static CLIENT: OnceLock<reqwest::Client> = OnceLock::new();
    CLIENT.get_or_init(|| {
        reqwest::Client::builder().connect_timeout(Duration::from_secs(20)).read_timeout(Duration::from_secs(30)).build().expect("an HTTPS client")
    })
}

pub async fn within<T, E: Into<anyhow::Error>>(limit: Duration, asked: impl Future<Output = Result<T, E>>) -> Result<T> {
    match tokio::time::timeout(limit, asked).await {
        Ok(answer) => answer.map_err(Into::into),
        Err(_) => bail!("no answer in {} s", limit.as_secs()),
    }
}

async fn post<T: for<'de> Deserialize<'de>>(server: &str, path: &str, body: Value) -> Result<T> {
    let response = client()
        .post(format!("{}{path}", server.trim_end_matches('/')))
        .timeout(Duration::from_secs(20))
        .json(&body)
        .send()
        .await
        .context("couldn't reach Gigaplay; check this PC's internet connection")?;
    let status = response.status();
    let value: Value = response.json().await.unwrap_or(Value::Null);
    if !status.is_success() {
        let message = value.get("error").and_then(|e| e.as_str()).unwrap_or("unknown error");
        return Err(anyhow!("Gigaplay said: {message} ({status})"));
    }
    Ok(serde_json::from_value(value)?)
}

pub async fn register(state: &State) -> Result<Registered> {
    post(&state.server(), "/pc/register", json!({ "name": state::host_name(), "v": VERSION })).await
}

pub async fn code(link: &Link) -> Result<String> {
    let code: Code = post(&link.server, "/pc/code", json!({ "id": link.device_id, "codeKey": link.code_key })).await?;
    Ok(code.code)
}
