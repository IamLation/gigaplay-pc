use std::{
    collections::HashSet,
    ffi::OsStr,
    fs,
    path::PathBuf,
    process::Command,
    sync::Mutex,
    time::{Duration, Instant},
};

use anyhow::{Context, Result, anyhow, bail, ensure};
use moonlight_common::{
    crypto::rustcrypto::RustCryptoBackend,
    high::tokio::MoonlightHost,
    http::{
        ClientIdentifier, ClientSecret, ServerIdentifier,
        client::tokio_hyper::TokioHyperClient,
        pair::{PairPin, PairingCryptoBackend},
    },
};
use reqwest::{Method, StatusCode};
use serde::Deserialize;
use serde_json::{Value, json};
use tracing::{info, warn};
use windows_service::{
    service::{Service, ServiceAccess},
    service_manager::{ServiceManager, ServiceManagerAccess},
};
use windows_sys::Win32::System::Services::{SERVICE_AUTO_START, SERVICE_DEMAND_START};

use crate::{
    acl,
    state::{Pairing, State},
    ui,
    win::{self, hidden},
};

pub const ADDRESS: &str = "127.0.0.1";
pub const HTTP_PORT: u16 = 47989;
pub const WEB_PORT: u16 = 47990;
pub const SERVICE: &str = "SunshineService";
pub const CLIENT_NAME: &str = "Gigaplay";

pub type Host = MoonlightHost<TokioHyperClient>;

/// Set by setup and Repair only: the person may change them afterwards.
const SETUP_SETTINGS: &[(&str, &str)] = &[
    ("gamepad_driver", "vigembus"),
    ("dd_configuration_option", "verify_only"),
    // The display follows the stream's size.
    ("dd_resolution_option", "auto"),
];
/// Set by setup, and kept through Sunshine's API at each start of the service.
const KEPT_SETTINGS: &[(&str, &str)] = &[
    // The controller the PC announces for each game (`controller_for` in session.rs).
    ("gamepad", "auto"),
    // The display keeps its own refresh rate: a 240 Hz screen sends frames at most ~4 ms old.
    ("dd_refresh_rate_option", "disabled"),
    // The display goes back when the app quits, not on every disconnect: a quality change reconnects.
    ("dd_config_revert_on_disconnect", "disabled"),
    ("nvenc_preset", "4"),
    ("nvenc_spatial_aq", "enabled"),
    // Its tray's pop-ups would be on the streamed screen, with Windows' chime.
    ("system_tray", "disabled"),
];
/// Only for a Sunshine we installed: nothing but this PC can reach it.
const FRESH_SETTINGS: &[(&str, &str)] = &[("bind_address", "127.0.0.1"), ("origin_web_ui_allowed", "pc")];

pub fn install_dir() -> PathBuf {
    win::program_files().join("Sunshine")
}

fn config_dir() -> PathBuf {
    install_dir().join("config")
}

pub fn log_path() -> PathBuf {
    config_dir().join("sunshine.log")
}

pub fn installed() -> bool {
    install_dir().join("sunshine.exe").exists()
}

pub fn write_config(fresh: bool) -> Result<()> {
    let path = config_dir().join("sunshine.conf");
    let current = fs::read_to_string(&path).unwrap_or_default();
    let extra: &[(&str, &str)] = if fresh { FRESH_SETTINGS } else { &[] };
    let wanted: Vec<(&str, &str)> = SETUP_SETTINGS.iter().chain(KEPT_SETTINGS).chain(extra).copied().collect();

    let mut done = HashSet::new();
    let mut lines = Vec::new();
    for line in current.lines() {
        let key = line.split('=').next().unwrap_or("").trim();
        match wanted.iter().find(|(k, _)| *k == key) {
            Some((k, v)) => {
                if done.insert(*k) {
                    lines.push(format!("{k} = {v}"));
                }
            }
            None => lines.push(line.to_string()),
        }
    }
    for (k, v) in &wanted {
        if !done.contains(k) {
            lines.push(format!("{k} = {v}"));
        }
    }

    fs::create_dir_all(config_dir())?;
    fs::write(&path, lines.join("\n") + "\n").with_context(|| format!("write {}", path.display()))?;
    info!(fresh, "wrote Sunshine settings");
    Ok(())
}

fn web_user() -> Option<String> {
    let text = fs::read_to_string(config_dir().join("sunshine_state.json")).ok()?;
    let value = serde_json::from_str::<Value>(&text).ok()?;
    value.get("username")?.as_str().filter(|user| !user.is_empty()).map(str::to_string)
}

pub fn has_credentials() -> bool {
    web_user().is_some()
}

pub fn login_is_ours() -> bool {
    web_user().is_some_and(|user| our_login(&user))
}

/// "gigawatch": the login an earlier version set.
fn our_login(user: &str) -> bool {
    matches!(user, "gigaplay" | "gigawatch")
}

pub fn set_credentials(user: &str, pass: &str) -> Result<()> {
    let status = hidden(&mut Command::new(install_dir().join("sunshine.exe")))
        .arg("--creds")
        .arg(user)
        .arg(pass)
        .current_dir(install_dir())
        .status()
        .context("run sunshine.exe --creds")?;
    ensure!(status.success(), "sunshine.exe --creds failed ({status})");
    info!("set Sunshine's login");
    Ok(())
}

/// Sunshine starts only when the car needs it (`demand.rs`), by Gigaplay's service (`sid`).
pub fn set_on_demand(sid: &str) -> Result<()> {
    let service = service(ServiceAccess::CHANGE_CONFIG | ServiceAccess::READ_CONTROL | ServiceAccess::WRITE_DAC)?;
    set_start(&service, SERVICE_DEMAND_START)?;
    let current = acl::service_dacl(&service)?;
    let next = with_control(&current, sid);
    if next != current {
        acl::set_service_dacl(&service, &next)?;
        info!("Sunshine starts when the car needs it");
    }
    Ok(())
}

/// Where LocalService may start and stop Sunshine, `sid` may too, and LocalService no longer
/// unless `keep_local_service`.
pub fn hand_over(sid: &str, keep_local_service: bool) -> Result<()> {
    let service = service(ServiceAccess::READ_CONTROL | ServiceAccess::WRITE_DAC)?;
    let current = acl::service_dacl(&service)?;
    if !current.contains(&control("LS")) {
        return Ok(());
    }
    let kept = if keep_local_service { current.clone() } else { without_control(&current, &["LS"]) };
    acl::set_service_dacl(&service, &with_control(&kept, sid))
}

/// Uninstalling: Sunshine stays (it may be someone's for other things) without our step, games
/// and rights, and starts with Windows again. Its files change while it's stopped.
pub fn give_back(sid: Option<&str>) -> Result<()> {
    if let Err(err) = stop_service() {
        warn!("Sunshine didn't stop: {err:#}");
    }
    let service = service(ServiceAccess::CHANGE_CONFIG | ServiceAccess::READ_CONTROL | ServiceAccess::WRITE_DAC)?;
    set_start(&service, SERVICE_AUTO_START)?;
    let current = acl::service_dacl(&service)?;
    let next = without_control(&current, &["LS", sid.unwrap_or("LS")]);
    if next != current {
        acl::set_service_dacl(&service, &next)?;
    }
    let conf = config_dir().join("sunshine.conf");
    if let Some(text) = fs::read_to_string(&conf).ok().and_then(|text| without_our_step(&text)) {
        fs::write(&conf, text).with_context(|| format!("write {}", conf.display()))?;
    }
    let apps = config_dir().join("apps.json");
    if let Some(text) = fs::read_to_string(&apps).ok().and_then(|text| without_our_games(&text)) {
        fs::write(&apps, text).with_context(|| format!("write {}", apps.display()))?;
    }
    start_service()
}

fn set_start(service: &Service, start: u32) -> Result<()> {
    use windows_sys::Win32::System::Services::{ChangeServiceConfigW, SERVICE_NO_CHANGE};
    let none = std::ptr::null();
    let changed = unsafe {
        ChangeServiceConfigW(service.raw_handle() as _, SERVICE_NO_CHANGE, start, SERVICE_NO_CHANGE, none, none, std::ptr::null_mut(), none, none, none, none)
    };
    ensure!(changed != 0, "couldn't change how Sunshine starts: {}", std::io::Error::last_os_error());
    Ok(())
}

/// Query its settings and state, start, stop, interrogate, read who may.
fn control(sid: &str) -> String {
    format!("(A;;CCLCSWRPWPLORC;;;{sid})")
}

fn with_control(dacl: &str, sid: &str) -> String {
    if dacl.contains(&control(sid)) { dacl.to_string() } else { format!("{dacl}{}", control(sid)) }
}

fn without_control(dacl: &str, sids: &[&str]) -> String {
    sids.iter().fold(dacl.to_string(), |dacl, sid| dacl.replace(&control(sid), ""))
}

fn without_our_step(conf: &str) -> Option<String> {
    let mut changed = false;
    let mut lines = Vec::new();
    for line in conf.lines() {
        let step = line.split_once('=').filter(|(key, _)| key.trim() == "global_prep_cmd");
        match step.and_then(|(_, value)| serde_json::from_str::<Vec<Value>>(value.trim()).ok()) {
            Some(steps) if steps.iter().any(is_ours) => {
                changed = true;
                let rest: Vec<Value> = steps.into_iter().filter(|s| !is_ours(s)).collect();
                if !rest.is_empty() {
                    lines.push(format!("global_prep_cmd = {}", Value::Array(rest)));
                }
            }
            _ => lines.push(line.to_string()),
        }
    }
    changed.then(|| lines.join("\n") + "\n")
}

fn without_our_games(apps: &str) -> Option<String> {
    let mut apps: Value = serde_json::from_str(apps).ok()?;
    let list = apps.get_mut("apps")?.as_array_mut()?;
    let before = list.len();
    list.retain(|app| !crate::games::ours(app));
    (list.len() != before).then(|| serde_json::to_string_pretty(&apps).ok()).flatten()
}

pub fn may_control() -> bool {
    open_service().is_ok()
}

/// Sunshine's service restarts its program; this restarts the service.
pub fn restart_on_failure() -> Result<()> {
    use windows_service::service::{ServiceAction, ServiceActionType, ServiceFailureActions, ServiceFailureResetPeriod};
    let service = service(ServiceAccess::CHANGE_CONFIG | ServiceAccess::START)?;
    let restart = |secs| ServiceAction { action_type: ServiceActionType::Restart, delay: Duration::from_secs(secs) };
    service
        .update_failure_actions(ServiceFailureActions {
            reset_period: ServiceFailureResetPeriod::After(Duration::from_secs(24 * 60 * 60)),
            reboot_msg: None,
            command: None,
            actions: Some(vec![restart(5), restart(15), restart(60)]),
        })
        .context("couldn't set Sunshine's service to start again after a failure")
}

pub fn stop_service() -> Result<()> {
    use windows_service::service::ServiceState;
    let service = open_service()?;
    if service.query_status()?.current_state != ServiceState::Stopped {
        let _ = service.stop();
        wait_service(&service, ServiceState::Stopped)?;
    }
    Ok(())
}

pub fn start_service() -> Result<()> {
    use windows_service::service::ServiceState;
    let service = open_service()?;
    if service.query_status()?.current_state != ServiceState::Running {
        service.start::<&OsStr>(&[]).context("start Sunshine")?;
        wait_service(&service, ServiceState::Running)?;
    }
    Ok(())
}

fn service(access: ServiceAccess) -> Result<Service> {
    let manager = ServiceManager::local_computer(None::<&str>, ServiceManagerAccess::CONNECT)?;
    manager.open_service(SERVICE, access).context("Sunshine's service isn't installed")
}

fn open_service() -> Result<Service> {
    service(ServiceAccess::QUERY_STATUS | ServiceAccess::START | ServiceAccess::STOP)
}

fn wait_service(service: &Service, want: windows_service::service::ServiceState) -> Result<()> {
    let deadline = Instant::now() + Duration::from_secs(45);
    while Instant::now() < deadline {
        if service.query_status()?.current_state == want {
            return Ok(());
        }
        std::thread::sleep(Duration::from_millis(250));
    }
    bail!("Sunshine's service didn't reach {want:?}")
}

fn new_host(state: &State) -> Result<Host> {
    Ok(Host::new(ADDRESS.to_string(), HTTP_PORT, state.unique_id.clone())?)
}

pub async fn host(state: &State) -> Result<Host> {
    let host = new_host(state)?;
    if let Some(pairing) = &state.pairing {
        host.set_identity(
            ClientIdentifier::from_pem(pem::parse(&pairing.client_cert)?),
            ClientSecret::from_pem(pem::parse(&pairing.client_key)?),
            ServerIdentifier::from_pem(pem::parse(&pairing.server_cert)?),
        )
        .await
        .context("connect to Sunshine")?;
    }
    Ok(host)
}

pub async fn wait_ready(state: &State, secs: u64) -> Result<()> {
    let host = new_host(state)?;
    let deadline = Instant::now() + Duration::from_secs(secs);
    loop {
        match host.server_info().await {
            Ok(_) => return Ok(()),
            Err(err) if Instant::now() < deadline => {
                tracing::debug!("Sunshine not ready yet: {err}");
                tokio::time::sleep(Duration::from_secs(1)).await;
            }
            Err(err) => bail!("Sunshine didn't start: {err}"),
        }
    }
}

pub async fn is_paired(state: &State) -> bool {
    if state.pairing.is_none() {
        return false;
    }
    match host(state).await {
        Ok(host) => host.server_info().await.map(|info| info.paired).unwrap_or(false),
        Err(err) => {
            warn!("pairing check: {err:#}");
            false
        }
    }
}

pub async fn pair(state: &State) -> Result<Pairing> {
    let host = new_host(state)?;
    let (client_id, client_secret) = RustCryptoBackend.generate_client_identity()?;
    let pin = PairPin::new_random(&RustCryptoBackend)?;
    let pin_text: String = pin.array().iter().map(|n| char::from(b'0' + n)).collect();

    info!("pairing with Sunshine");
    let pairing = host.pair(&client_id, &client_secret, CLIENT_NAME.to_string(), pin, RustCryptoBackend);
    let approval = async {
        if api_login(state).is_ok() {
            return approve_with_api(state, &pin_text).await;
        }
        let text = format!(
            "Sunshine is already set up on this PC with its own password.\n\nOpen https://localhost:{WEB_PORT}, go to PIN, type {pin_text}, then click OK here."
        );
        tokio::task::spawn_blocking(move || ui::message("Gigaplay for PC", &text)).await?;
        Ok(())
    };
    let (paired, approved) = tokio::join!(pairing, approval);
    if let Err(err) = &approved {
        warn!("PIN approval: {err:#}");
    }
    paired.map_err(|err| match approved {
        Err(approval) => anyhow!("couldn't pair with Sunshine: {err} ({approval:#})"),
        Ok(()) => anyhow!("couldn't pair with Sunshine: {err}"),
    })?;

    let (_, _, server_id) = host.identity().await.ok_or_else(|| anyhow!("paired, but Sunshine's certificate is missing"))?;
    info!("paired with Sunshine");
    Ok(Pairing {
        client_cert: pem::encode(&client_id.to_pem()),
        client_key: pem::encode(&client_secret.to_pem()),
        server_cert: pem::encode(&server_id.to_pem()),
    })
}

pub async fn update_settings(state: &State) -> Result<bool> {
    if api_login(state).is_err() {
        return Ok(false);
    }
    let config = api_get(state, "/api/config").await?;
    let mut changes: Vec<(&str, String)> =
        KEPT_SETTINGS.iter().filter(|(k, v)| config.get(*k).and_then(Value::as_str) != Some(*v)).map(|(k, v)| (*k, v.to_string())).collect();
    if let Some(prep) = with_close_games(config.get("global_prep_cmd").and_then(Value::as_str).unwrap_or("")) {
        changes.push(("global_prep_cmd", prep));
    }
    if changes.is_empty() {
        return Ok(false);
    }
    let changed: Vec<&str> = changes.iter().map(|(k, _)| *k).collect();
    save_config(state, config, &changes).await?;
    info!(?changed, "updated Sunshine's settings; Sunshine restarts");
    Ok(true)
}

/// Saving replaces the whole file: everything goes back, less what Sunshine adds to its answer.
async fn save_config(state: &State, config: Value, changes: &[(&str, String)]) -> Result<()> {
    let Value::Object(mut config) = config else { bail!("Sunshine's settings are unreadable") };
    for key in ["status", "platform", "version"] {
        config.remove(key);
    }
    for (key, value) in changes {
        config.insert(key.to_string(), json!(value));
    }
    let saved = api_post(state, "/api/config", &Value::Object(config)).await?;
    ensure!(saved.get("status").and_then(Value::as_bool) == Some(true), "Sunshine didn't save its settings: {saved}");
    let _ = api_post(state, "/api/restart", &json!({})).await;
    Ok(())
}

/// `global_prep_cmd` with our step: before each app the stream's sound, after it closing the
/// games; elevated, in the person's session. Others' steps stay. None: already there, or
/// unreadable and left alone.
fn with_close_games(current: &str) -> Option<String> {
    let program = crate::games::this_program();
    let ours = json!({ "do": format!("{program} stream-sound"), "undo": format!("{program} close-games"), "elevated": true });
    let before: Vec<Value> = if current.trim().is_empty() { Vec::new() } else { serde_json::from_str(current).ok()? };
    let mut list: Vec<Value> = before.iter().filter(|c| !is_ours(c)).cloned().collect();
    list.push(ours);
    (list != before).then(|| Value::Array(list).to_string())
}

fn is_ours(step: &Value) -> bool {
    ["do", "undo"]
        .iter()
        .any(|k| step.get(*k).and_then(|v| v.as_str()).map(str::to_lowercase).is_some_and(|s| s.contains("gigaplay") && s.contains("close-games")))
}

pub fn has_our_step(config: &Value) -> bool {
    let prep = config.get("global_prep_cmd").and_then(|x| x.as_str()).unwrap_or("");
    serde_json::from_str::<Vec<Value>>(prep).is_ok_and(|list| list.iter().any(is_ours))
}

/// Quits the running app, waiting for its undo steps (closing the games) and the display.
pub async fn close_app(state: &State) -> Result<()> {
    let reply: Value =
        request(state, Method::POST, "/api/apps/close")?.timeout(Duration::from_secs(60)).json(&json!({})).send().await?.error_for_status()?.json().await?;
    ensure!(reply.get("status").and_then(Value::as_bool) == Some(true), "Sunshine didn't close the app: {reply}");
    Ok(())
}

/// From the file: everyone on the PC may read Sunshine's config folder but its credentials.
pub fn log_tail(max: u64) -> Result<String> {
    win::file_tail(&log_path(), max).context("read Sunshine's log")
}

fn api_login(state: &State) -> Result<(&str, &str)> {
    match (&state.sunshine_user, &state.sunshine_pass) {
        (Some(user), Some(pass)) => Ok((user, pass)),
        _ => bail!("no login for Sunshine's settings"),
    }
}

/// Sunshine's certificate: the one recorded at pairing, or before that its file (which
/// administrators can read, as setup does).
/// The one Sunshine's web interface shows, as pairing gave it, else from Sunshine's `cert`
/// setting: relative to its config folder, as Sunshine reads it.
fn certificate(state: &State) -> Result<String> {
    if let Some(pairing) = &state.pairing {
        return Ok(pairing.server_cert.clone());
    }
    let conf = fs::read_to_string(config_dir().join("sunshine.conf")).unwrap_or_default();
    let set = conf.lines().filter_map(|line| line.split_once('=')).find(|(key, _)| key.trim() == "cert").map(|(_, value)| value.trim().trim_matches('"'));
    let path = config_dir().join(set.filter(|path| !path.is_empty()).unwrap_or(r"credentials\cacert.pem"));
    fs::read_to_string(&path).with_context(|| format!("read Sunshine's certificate {}", path.display()))
}

/// Sunshine's web API: our login goes to nothing but Sunshine's certificate.
fn request(state: &State, method: Method, path: &str) -> Result<reqwest::RequestBuilder> {
    static CLIENT: Mutex<Option<(String, reqwest::Client)>> = Mutex::new(None);
    let (user, pass) = api_login(state)?;
    let certificate = certificate(state)?;
    let mut cached = CLIENT.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
    let client = match cached.as_ref() {
        Some((pinned, client)) if *pinned == certificate => client.clone(),
        _ => {
            let client = crate::pinned::client(pem::parse(&certificate)?.into_contents())?;
            *cached = Some((certificate, client.clone()));
            client
        }
    };
    Ok(client.request(method, format!("https://{ADDRESS}:{WEB_PORT}{path}")).basic_auth(user, Some(pass)))
}

pub async fn api_get(state: &State, path: &str) -> Result<Value> {
    Ok(request(state, Method::GET, path)?.send().await?.error_for_status()?.json().await?)
}

pub async fn api_post(state: &State, path: &str, body: &Value) -> Result<Value> {
    Ok(request(state, Method::POST, path)?.json(body).send().await?.error_for_status()?.json().await?)
}

pub async fn api_delete(state: &State, path: &str) -> Result<()> {
    request(state, Method::DELETE, path)?.send().await?.error_for_status()?;
    Ok(())
}

#[derive(Deserialize)]
struct PendingList {
    #[serde(default)]
    pairings: Vec<Pending>,
}

#[derive(Deserialize)]
struct Pending {
    id: String,
    #[serde(default)]
    name: String,
}

async fn approve_with_api(state: &State, pin: &str) -> Result<()> {
    for _ in 0..90 {
        let response = request(state, Method::GET, "/api/pin")?.timeout(Duration::from_secs(60)).send().await?;
        let body = if matches!(response.status(), StatusCode::NOT_FOUND | StatusCode::METHOD_NOT_ALLOWED) {
            // An older Sunshine: no list of waiting requests, just the PIN.
            json!({ "pin": pin, "name": CLIENT_NAME })
        } else {
            let list: PendingList = response.error_for_status()?.json().await?;
            let found = list.pairings.iter().find(|p| p.name == CLIENT_NAME).or_else(|| if list.pairings.len() == 1 { list.pairings.first() } else { None });
            match found {
                Some(pending) => json!({ "pairing_id": pending.id, "pin": pin, "name": CLIENT_NAME }),
                None => {
                    tokio::time::sleep(Duration::from_millis(500)).await;
                    continue;
                }
            }
        };
        let result: Value =
            request(state, Method::POST, "/api/pin")?.timeout(Duration::from_secs(60)).json(&body).send().await?.error_for_status()?.json().await?;
        ensure!(result.get("status").and_then(Value::as_bool) == Some(true), "Sunshine refused the PIN: {result}");
        return Ok(());
    }
    bail!("the pairing request never showed up in Sunshine")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn gigaplay_may_start_and_stop_sunshine_once() {
        let installed = "D:(A;;CCLCSWRPWPDTLOCRRC;;;SY)(A;;CCDCLCSWRPWPDTLOCRSDRCWDWO;;;BA)(A;;CCLCSWLOCRRC;;;IU)";
        let sid = "S-1-5-80-1-2-3-4-5";
        let ours = with_control(installed, sid);
        assert_eq!(ours, format!("{installed}(A;;CCLCSWRPWPLORC;;;{sid})"));
        assert_eq!(with_control(&ours, sid), ours, "once");
        let older = format!("{installed}{}", control("LS"));
        assert_eq!(with_control(&without_control(&older, &["LS"]), sid), ours, "LocalService's right handed over");
        assert_eq!(without_control(&ours, &["LS", sid]), installed, "given back");
    }

    #[test]
    fn only_a_login_gigaplay_set_is_ever_replaced() {
        assert!(our_login("gigaplay") && our_login("gigawatch"));
        assert!(!our_login("admin") && !our_login("sunshine") && !our_login("Gigaplay2") && !our_login(""));
    }

    #[test]
    fn uninstalling_takes_out_only_ours() {
        let conf = with_close_games(r#"[{"do":"nircmd.exe a","undo":"nircmd.exe b"}]"#).unwrap();
        let text = format!("gamepad = auto\nglobal_prep_cmd = {conf}\n");
        assert_eq!(without_our_step(&text).unwrap(), "gamepad = auto\nglobal_prep_cmd = [{\"do\":\"nircmd.exe a\",\"undo\":\"nircmd.exe b\"}]\n");
        let only_ours = format!("global_prep_cmd = {}\nx = 1\n", with_close_games("").unwrap());
        assert_eq!(without_our_step(&only_ours).unwrap(), "x = 1\n");
        assert_eq!(without_our_step("gamepad = auto\n"), None);

        let ours = r#"{"name":"Game","cmd":"","detached":["\"C:\\Program Files\\Gigaplay\\gigaplay-pc.exe\" steam-game 7"],"prep-cmd":[{"do":"","undo":"\"C:\\Program Files\\Gigaplay\\gigaplay-pc.exe\" close-games \"D:\\G\""}]}"#;
        let apps = format!(r#"{{"env":{{}},"apps":[{{"name":"Desktop"}},{ours}]}}"#);
        let left: Value = serde_json::from_str(&without_our_games(&apps).unwrap()).unwrap();
        assert_eq!(left["apps"].as_array().unwrap().len(), 1);
        assert_eq!(left["apps"][0]["name"], "Desktop");
        assert_eq!(without_our_games(r#"{"apps":[{"name":"Desktop"}]}"#), None);
    }

    #[test]
    fn close_step_added_once_and_others_kept() {
        let first = with_close_games("").expect("added when missing");
        let list: Vec<Value> = serde_json::from_str(&first).unwrap();
        assert_eq!(list.len(), 1);
        assert!(list[0]["undo"].as_str().unwrap().ends_with("\" close-games"));
        assert_eq!(list[0]["elevated"], json!(true));
        assert_eq!(with_close_games(&first), None, "already there: nothing to change");

        let theirs = r#"[{"do":"nircmd.exe setdisplay 1280 720 32","undo":"nircmd.exe setdisplay 2560 1440 32","elevated":true}]"#;
        let merged: Vec<Value> = serde_json::from_str(&with_close_games(theirs).unwrap()).unwrap();
        assert_eq!(merged.len(), 2);
        assert!(merged[0]["do"].as_str().unwrap().starts_with("nircmd"));

        let old = r#"[{"do":"","undo":"\"C:\\Old\\gigaplay-pc.exe\" close-games","elevated":true}]"#;
        let replaced: Vec<Value> = serde_json::from_str(&with_close_games(old).unwrap()).unwrap();
        assert_eq!(replaced.len(), 1, "an old path of ours is replaced, not doubled");
        assert_eq!(with_close_games("not json"), None, "unreadable: left alone");
    }
}
