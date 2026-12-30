use std::{
    ffi::OsStr,
    fs,
    io::ErrorKind,
    path::{Path, PathBuf},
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
    api::within,
    state::{Pairing, State},
    ui,
    win::{self, hidden},
};

pub const ADDRESS: &str = "127.0.0.1";
pub const HTTP_PORT: u16 = 47989;
pub const WEB_PORT: u16 = 47990;
pub const SERVICE: &str = "SunshineService";
pub const CLIENT_NAME: &str = "Gigaplay";
const ANSWER_WITHIN: Duration = Duration::from_secs(10);
const CLOSE_WITHIN: Duration = Duration::from_secs(60);
const PUTTING_BACK_FOR: Duration = Duration::from_secs(7 * 24 * 60 * 60);

pub type Host = MoonlightHost<TokioHyperClient>;

const SETUP_SETTINGS: &[(&str, &str)] = &[
    ("gamepad_driver", "vigembus"),
    ("dd_configuration_option", "verify_only"),
    // The display follows the stream's size.
    ("dd_resolution_option", "auto"),
];
const KEPT_SETTINGS: &[(&str, &str)] = &[
    ("gamepad", "auto"),
    ("dd_refresh_rate_option", "disabled"),
    ("dd_config_revert_on_disconnect", "disabled"),
    ("nvenc_preset", "4"),
    ("nvenc_spatial_aq", "enabled"),
    ("system_tray", "disabled"),
];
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

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct Mode {
    pub w: u32,
    pub h: u32,
    pub hz: (u32, u32),
}

/// Sunshine keeps it exactly as long as a screen isn't back at its own size.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct Note {
    pub main: Mode,
    pub screens: usize,
    /// As the log's stamps count.
    pub written: i64,
}

pub fn note() -> Option<Note> {
    let path = note_path();
    noted(&fs::read_to_string(&path).ok()?, written(&path).unwrap_or_default())
}

fn written(note: &Path) -> Option<i64> {
    use windows_sys::Win32::{Foundation::FILETIME, Storage::FileSystem::FileTimeToLocalFileTime};
    let at = std::os::windows::fs::MetadataExt::last_write_time(&fs::metadata(note).ok()?);
    let at = FILETIME { dwLowDateTime: at as u32, dwHighDateTime: (at >> 32) as u32 };
    let mut local = at;
    let read = unsafe { FileTimeToLocalFileTime(&at, &mut local) } != 0;
    read.then(|| crate::closer::filetime_ms(local) as i64)
}

fn note_path() -> PathBuf {
    config_dir().join("display_device.state")
}

pub fn putting_back() -> bool {
    note().is_some() && recent(&note_path())
}

fn recent(note: &Path) -> bool {
    let written = fs::metadata(note).and_then(|note| note.modified());
    written.is_ok_and(|at| at.elapsed().unwrap_or_default() < PUTTING_BACK_FOR)
}

fn noted(text: &str, written: i64) -> Option<Note> {
    let state: Value = serde_json::from_str(text).ok()?;
    let main = &state["modified"]["original_modes"][state["initial"]["primary_devices"][0].as_str()?];
    let number = |part: &str, name: &str| u32::try_from(main[part][name].as_u64()?).ok();
    Some(Note {
        main: Mode {
            w: number("resolution", "width")?,
            h: number("resolution", "height")?,
            hz: (number("refresh_rate", "numerator")?, number("refresh_rate", "denominator")?),
        },
        screens: state["modified"]["topology"].as_array()?.len(),
        written,
    })
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct Area {
    pub x: i32,
    pub y: i32,
    pub w: u32,
    pub h: u32,
}

/// Sunshine lists the screens, changes them, and notes how they were.
pub fn listed(log: &str, noted: i64) -> Option<Vec<(String, Area)>> {
    const AROUND: std::ops::RangeInclusive<i64> = -60_000..=2_000;
    const LIST: &str = "Currently available devices:";
    let screen = |each: &Value| {
        let (at, size) = (&each["info"]["origin_point"], &each["info"]["resolution"]);
        let place = |value: &Value| i32::try_from(value.as_i64()?).ok();
        let length = |value: &Value| u32::try_from(value.as_u64()?).ok();
        let area = Area { x: place(&at["x"])?, y: place(&at["y"])?, w: length(&size["width"])?, h: length(&size["height"])? };
        Some((each["display_name"].as_str()?.to_string(), area))
    };
    let line = |at: usize| &log[log[..at].rfind('\n').map_or(0, |end| end + 1)..];
    let (at, _) = log.rmatch_indices(LIST).find(|&(at, _)| crate::driver::stamp(line(at)).is_some_and(|at| AROUND.contains(&(at - noted))))?;
    let list: Vec<Value> = serde_json::Deserializer::from_str(&log[at + LIST.len()..]).into_iter().next()?.ok()?;
    Some(list.iter().filter_map(screen).collect())
}

/// `at` tells two captures of the same screen apart.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct Shown {
    pub at: i64,
    pub area: Area,
}

pub fn shown() -> Option<Shown> {
    captured(&log_tail(64 * 1024).ok()?)
}

fn captured(log: &str) -> Option<Shown> {
    fn pair<T: std::str::FromStr>(line: &str, name: &str) -> Option<(T, T)> {
        let (a, b) = line.strip_prefix(name)?.trim_start_matches([' ', ':']).trim_end().split_once('x')?;
        Some((a.parse().ok()?, b.parse().ok()?))
    }
    let (mut at, mut size, mut newest) = (None, None, None);
    for line in log.split_inclusive('\n').filter(|line| line.ends_with('\n')) {
        at = crate::driver::stamp(line).or(at);
        size = pair(line, "Capture size").or(size);
        if let Some((x, y)) = pair(line, "Offset") {
            newest = at.zip(size.take()).map(|(at, (w, h))| Shown { at, area: Area { x, y, w, h } }).or(newest);
        }
    }
    newest
}

pub fn installed() -> bool {
    install_dir().join("sunshine.exe").exists()
}

pub fn write_config(fresh: bool) -> Result<()> {
    let path = config_dir().join("sunshine.conf");
    let current = match fs::read(&path) {
        Err(err) if err.kind() == ErrorKind::NotFound => Vec::new(),
        current => current.with_context(|| format!("read {}", path.display()))?,
    };
    let extra: &[(&str, &str)] = if fresh { FRESH_SETTINGS } else { &[] };
    let wanted: Vec<(&str, &str)> = SETUP_SETTINGS.iter().chain(KEPT_SETTINGS).chain(extra).copied().collect();

    fs::create_dir_all(config_dir())?;
    fs::write(&path, with_settings(&current, &wanted)).with_context(|| format!("write {}", path.display()))?;
    info!(fresh, "wrote Sunshine settings");
    Ok(())
}

/// Bytes, not text: an editor can have saved the person's own lines in another encoding.
fn with_settings(conf: &[u8], wanted: &[(&str, &str)]) -> Vec<u8> {
    let mut left = wanted.to_vec();
    let mut lines = Vec::with_capacity(conf.len());
    for line in conf.split_inclusive(|&b| b == b'\n') {
        let key = line.split(|&b| b == b'=').next().unwrap_or_default().trim_ascii();
        if !wanted.iter().any(|(k, _)| k.as_bytes() == key) {
            lines.extend_from_slice(line);
        } else if let Some(at) = left.iter().position(|(k, _)| k.as_bytes() == key) {
            let (k, v) = left.remove(at);
            lines.extend_from_slice(format!("{k} = {v}\n").as_bytes());
        }
    }
    if lines.last().is_some_and(|&b| b != b'\n') {
        lines.push(b'\n');
    }
    for (k, v) in left {
        lines.extend_from_slice(format!("{k} = {v}\n").as_bytes());
    }
    lines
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

pub fn hand_over(sid: &str, keep_local_service: bool) -> Result<()> {
    let service = service(ServiceAccess::READ_CONTROL | ServiceAccess::WRITE_DAC)?;
    let current = acl::service_dacl(&service)?;
    if !current.contains(&control("LS")) {
        return Ok(());
    }
    let kept = if keep_local_service { current.clone() } else { without_control(&current, &["LS"]) };
    acl::set_service_dacl(&service, &with_control(&kept, sid))
}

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
        let ours = host.set_identity(
            ClientIdentifier::from_pem(pem::parse(&pairing.client_cert)?),
            ClientSecret::from_pem(pem::parse(&pairing.client_key)?),
            ServerIdentifier::from_pem(pem::parse(&pairing.server_cert)?),
        );
        within(ANSWER_WITHIN, ours).await.context("connect to Sunshine")?;
    }
    Ok(host)
}

pub async fn cancel(state: &State) -> Result<()> {
    within(CLOSE_WITHIN, host(state).await?.cancel()).await.map(drop)
}

pub async fn wait_ready(state: &State, secs: u64) -> Result<()> {
    let host = new_host(state)?;
    let deadline = Instant::now() + Duration::from_secs(secs);
    loop {
        match within(ANSWER_WITHIN, host.server_info()).await {
            Ok(_) => return Ok(()),
            Err(err) if Instant::now() < deadline => {
                tracing::debug!("Sunshine not ready yet: {err:#}");
                tokio::time::sleep(Duration::from_millis(200)).await;
            }
            Err(err) => return Err(err),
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

/// Sunshine replaces the whole file on a save, so every setting goes back.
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

pub async fn close_app(state: &State) -> Result<()> {
    let reply: Value = request(state, Method::POST, "/api/apps/close")?.timeout(CLOSE_WITHIN).json(&json!({})).send().await?.error_for_status()?.json().await?;
    ensure!(reply.get("status").and_then(Value::as_bool) == Some(true), "Sunshine didn't close the app: {reply}");
    Ok(())
}

pub fn log_tail(max: u64) -> Result<String> {
    win::file_tail(&log_path(), max).context("read Sunshine's log")
}

pub fn says_no_sound(log: &str) -> bool {
    log.rsplit("Executing Do Cmd").next().is_some_and(|stream| stream.contains("There will be no audio"))
}

fn api_login(state: &State) -> Result<(&str, &str)> {
    match (&state.sunshine_user, &state.sunshine_pass) {
        (Some(user), Some(pass)) => Ok((user, pass)),
        _ => bail!("no login for Sunshine's settings"),
    }
}

fn certificate(state: &State) -> Result<String> {
    if let Some(pairing) = &state.pairing {
        return Ok(pairing.server_cert.clone());
    }
    let conf = fs::read(config_dir().join("sunshine.conf")).unwrap_or_default();
    let conf = String::from_utf8_lossy(&conf);
    let set = conf.lines().filter_map(|line| line.split_once('=')).find(|(key, _)| key.trim() == "cert").map(|(_, value)| value.trim().trim_matches('"'));
    let path = config_dir().join(set.filter(|path| !path.is_empty()).unwrap_or(r"credentials\cacert.pem"));
    fs::read_to_string(&path).with_context(|| format!("read Sunshine's certificate {}", path.display()))
}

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
            // An older Sunshine has no list of waiting requests.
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
    fn the_last_stream_says_whether_it_has_sound() {
        let silent = "Info: Executing Do Cmd: [stream-sound]
Error: Couldn't create audio policy config: [0x800401F0]
Fatal: There will be no audio
";
        assert!(says_no_sound(silent));
        assert!(!says_no_sound(&format!(
            "{silent}Info: Executing Do Cmd: [stream-sound]
Info: New streaming session started
"
        )));
        assert!(!says_no_sound(""));
    }

    #[test]
    fn a_sunshine_that_takes_a_question_and_never_answers_is_given_up() {
        let _ = rustls::crypto::ring::default_provider().install_default();
        let mute = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let host = Host::new("127.0.0.1".into(), mute.local_addr().unwrap().port(), None).unwrap();
        let runtime = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
        let asked = Instant::now();
        let err = runtime.block_on(within(Duration::from_secs(1), host.server_info())).unwrap_err().to_string();
        assert_eq!(err, "no answer in 1 s");
        assert!(asked.elapsed() < Duration::from_secs(5));
    }

    #[test]
    fn the_note_names_the_main_screens_own_size() {
        let two = r#"{
  "initial": { "primary_devices": ["{b}"], "topology": [["{a}"], ["{b}"]] },
  "modified": {
    "original_hdr_states": {},
    "original_modes": {
      "{a}": { "refresh_rate": { "denominator": 1, "numerator": 60 }, "resolution": { "height": 1080, "width": 1920 } },
      "{b}": { "refresh_rate": { "denominator": 1000, "numerator": 143998 }, "resolution": { "height": 1440, "width": 2560 } }
    },
    "original_primary_device": "",
    "topology": [["{a}"], ["{b}"]]
  }
}"#;
        assert_eq!(noted(two, 7), Some(Note { main: Mode { w: 2560, h: 1440, hz: (143998, 1000) }, screens: 2, written: 7 }));
        let mirrored = two.replace(r#""topology": [["{a}"], ["{b}"]]"#, r#""topology": [["{a}", "{b}"]]"#);
        assert_eq!(noted(&mirrored, 7).map(|note| note.screens), Some(1), "two that show the same are one");
        let nothing = r#"{"initial":{"primary_devices":[],"topology":[]},"modified":{"original_hdr_states":{},"original_modes":{},"original_primary_device":"","topology":[]}}"#;
        for not in ["", "null", "{", nothing, &two.replace(r#"["{b}"],"#, r#"["{c}"],"#)] {
            assert_eq!(noted(not, 7), None, "{not}");
        }
    }

    #[test]
    fn the_places_from_before_a_stream_are_in_the_log() {
        let screen = |name: &str, x: i32, y: i32, primary: bool| {
            json!({ "device_id": "{a}", "display_name": name, "edid": null, "friendly_name": "", "info": {
                "hdr_state": null, "origin_point": { "x": x, "y": y }, "primary": primary, "resolution": { "height": 1080, "width": 1920 },
            } })
        };
        let off = json!({ "device_id": "{b}", "display_name": "", "edid": null, "friendly_name": "", "info": null });
        let list = |at: &str, screens: Value| format!("[2026-12-25 {at}]: Info: Currently available devices:\r\n{screens:#}\r\n[2026-12-25 {at}]: Info: x\r\n");
        let older = list("01:10:00.000", json!([screen(r"\\.\DISPLAY1", 0, 0, true)]));
        let start = list("03:22:27.640", json!([screen(r"\\.\DISPLAY2", -1920, 40, false), off, screen(r"\\.\DISPLAY1", 0, 0, true)]));
        let back = list("03:40:00.000", json!([screen(r"\\.\DISPLAY1", 7, 7, true)]));
        let area = |x, y| Area { x, y, w: 1920, h: 1080 };
        let places = Some(vec![(r"\\.\DISPLAY2".to_string(), area(-1920, 40)), (r"\\.\DISPLAY1".to_string(), area(0, 0))]);
        let at = |time: &str| crate::driver::stamp(&format!("[2026-12-25 {time}]")).unwrap();
        let log = older.clone() + &start + &back;
        for note in ["03:22:26.900", "03:22:28.100", "03:22:40.000"] {
            assert_eq!(listed(&log, at(note)), places, "{note}: a line is stamped a little late, and the sizes take a moment");
        }
        for note in ["02:22:27.700", "04:22:27.700", "03:30:00.000"] {
            assert_eq!(listed(&log, at(note)), None, "{note}: a start that isn't in the log, or a clock that changed");
        }
        assert_eq!(listed(&(older + &back), at("03:22:28.100")), None, "never another stream's");
        assert_eq!(listed(&start[..start.rfind("origin_point").unwrap()], at("03:22:28.100")), None, "one still being written");
        assert_eq!(listed("", 0), None);
    }

    #[test]
    fn a_notes_time_is_the_logs() {
        let note = std::env::temp_dir().join(format!("gigaplay-note-time-{}", std::process::id()));
        assert_eq!(written(&note), None);
        fs::write(&note, "{}").unwrap();
        let utc = fs::metadata(&note).unwrap().modified().unwrap().duration_since(std::time::UNIX_EPOCH).unwrap().as_millis() as i64;
        let zone = written(&note).unwrap() - utc;
        assert!(zone % (15 * 60_000) == 0 && zone.abs() <= 14 * 3_600_000, "{zone}");
        fs::remove_file(&note).unwrap();
    }

    #[test]
    fn a_noted_screen_is_waited_for_a_week() {
        let note = std::env::temp_dir().join(format!("gigaplay-note-{}", std::process::id()));
        assert!(!recent(&note));
        let file = fs::File::create(&note).unwrap();
        let written = |days: u64| {
            file.set_modified(std::time::SystemTime::now() - Duration::from_secs(days * 24 * 60 * 60)).unwrap();
            recent(&note)
        };
        assert!(written(0) && written(6));
        assert!(!written(8));
        file.set_modified(std::time::SystemTime::now() + Duration::from_secs(3600)).unwrap();
        assert!(recent(&note), "a clock that was set back");
        drop(file);
        fs::remove_file(&note).unwrap();
    }

    fn capture(secs: u32, size: &str, offset: &str) -> String {
        format!(
            "[2026-12-24 20:11:{secs:02}.314]: Info: \r\nDevice Description : NVIDIA GeForce RTX 5080\r\nFeature Level      : 0x0000B100\r\nCapture size       : {size}\r\nOffset             : {offset}\r\nVirtual Desktop    : 4480x1440\r\n"
        )
    }

    #[test]
    fn the_newest_capture_in_the_log_is_the_screen_that_is_shown() {
        let area = |log: &str| captured(log).map(|shown| shown.area);
        let first = capture(2, "1024x768", "1920x312");
        assert_eq!(area(&first), Some(Area { x: 1920, y: 312, w: 1024, h: 768 }));
        assert_eq!(captured(&capture(3, "1024x768", "1920x312")).unwrap().at - captured(&first).unwrap().at, 1000, "the same screen, captured again");
        let log = format!("{first}[2026-12-24 20:11:09.100]: Info: Colors: SDR\r\n{}", capture(9, "1080x1920", "0x0"));
        let second = captured(&log);
        assert_eq!(second.unwrap().area, Area { x: 0, y: 0, w: 1080, h: 1920 });
        let tail = &log[log.find("Offset").unwrap()..];
        assert_eq!(captured(tail), second, "a block that lost its start doesn't count");
        assert_eq!(captured(&tail[..tail.rfind("Capture").unwrap()]), None);
        let unfinished = format!("{first}Capture size       : 1080x1920\r\nOffset             : 19");
        assert_eq!(area(&unfinished).map(|area| area.x), Some(1920), "nor one still being written");
        assert_eq!(captured("Capture size       : x\r\nOffset             : 1x1\r\n"), None);
        assert_eq!(captured(""), None);
    }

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
    fn the_persons_own_settings_stay_byte_for_byte() {
        let wanted = [("gamepad", "auto"), ("nvenc_preset", "4")];
        assert_eq!(with_settings(b"", &wanted), b"gamepad = auto\nnvenc_preset = 4\n");
        let conf = b"file_apps = D:\\Jeux d\xe9mo\\apps.json\r\n\n# mine\ngamepad=x360\nfps = [60]\ngamepad = ds4\nsunshine_name = Caf\xe9";
        let set = with_settings(conf, &wanted);
        let expected = b"file_apps = D:\\Jeux d\xe9mo\\apps.json\r\n\n# mine\ngamepad = auto\nfps = [60]\nsunshine_name = Caf\xe9\nnvenc_preset = 4\n";
        assert_eq!(set, expected, "ours once, in their places");
        assert_eq!(with_settings(&set, &wanted), set, "the same again");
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
