use std::{
    collections::HashMap,
    fs,
    path::{Path, PathBuf},
};

use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use tracing::{info, warn};

use crate::{art, egstore, state::State, steam, sunshine, win, xbox};

const EPIC_URI: &str = "com.epicgames.launcher://apps/";
/// The list last given to a car, in the data folder: answered at once while Sunshine starts.
const KEPT: &str = "games.json";

/// Keeps the list just given to a car, for the next car that asks while Sunshine is off.
pub fn keep(list: &[Game]) {
    if !list.is_empty()
        && let Err(err) = crate::state::write_json(KEPT, &list)
    {
        warn!("keep the games list: {err:#}");
    }
}

/// The list last given to a car, if there is one.
pub fn kept() -> Option<Vec<Value>> {
    kept_in(&crate::state::data_dir())
}

fn kept_in(dir: &Path) -> Option<Vec<Value>> {
    let list: Vec<Value> = serde_json::from_slice(&fs::read(dir.join(KEPT)).ok()?).ok()?;
    let named = |g: &Value| g.get("name").and_then(Value::as_str).is_some_and(|n| !n.is_empty());
    (!list.is_empty() && list.iter().all(named)).then_some(list)
}

#[derive(Serialize, Clone, Debug)]
pub struct Game {
    /// Sunshine's app name, which the car sends back to start it.
    pub name: String,
    pub label: String,
    /// What the car shows it as: steam (Big Picture), steam-game, epic, xbox, desktop or other.
    pub kind: &'static str,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub art: Option<String>,
    #[serde(skip)]
    played: u64,
}

#[derive(Deserialize, Debug)]
#[serde(rename_all = "PascalCase")]
struct EpicItem {
    #[serde(default)]
    display_name: String,
    #[serde(default)]
    app_name: String,
    #[serde(default)]
    main_game_app_name: String,
    #[serde(default)]
    catalog_namespace: String,
    #[serde(default)]
    catalog_item_id: String,
    #[serde(default)]
    install_location: String,
    #[serde(default)]
    app_categories: Vec<String>,
    #[serde(default, rename = "bIsIncompleteInstall")]
    incomplete: bool,
    #[serde(default = "yes", rename = "bIsApplication")]
    application: bool,
}

fn yes() -> bool {
    true
}

struct EpicGame {
    name: String,
    uri: String,
    folder: String,
    ns: String,
    item: String,
    app: String,
}

fn manifests_dir() -> PathBuf {
    win::program_data().join(r"Epic\EpicGamesLauncher\Data\Manifests")
}

#[derive(Deserialize, Debug)]
#[serde(rename_all = "PascalCase")]
struct Installed {
    #[serde(default)]
    install_location: String,
    #[serde(default)]
    namespace_id: String,
    #[serde(default)]
    item_id: String,
    #[serde(default)]
    app_name: String,
}

#[derive(Deserialize, Debug)]
#[serde(rename_all = "PascalCase")]
struct InstalledList {
    #[serde(default)]
    installation_list: Vec<Installed>,
}

#[derive(Deserialize, Debug)]
#[serde(rename_all = "PascalCase")]
struct Mancpn {
    #[serde(default)]
    app_name: String,
    #[serde(default)]
    catalog_namespace: String,
    #[serde(default)]
    catalog_item_id: String,
}

fn launcher_installed() -> Vec<Installed> {
    let path = win::program_data().join(r"Epic\UnrealEngineLauncher\LauncherInstalled.dat");
    fs::read(path).ok().and_then(|b| serde_json::from_slice::<InstalledList>(&b).ok()).map(|l| l.installation_list).unwrap_or_default()
}

fn library_folders(installed: &[Installed]) -> Vec<PathBuf> {
    let mut dirs: Vec<PathBuf> = Vec::new();
    for letter in b'C'..=b'Z' {
        let drive = format!("{}:\\", letter as char);
        dirs.push(PathBuf::from(&drive).join("Epic Games"));
        dirs.push(PathBuf::from(&drive).join(r"Program Files\Epic Games"));
    }
    for i in installed {
        if let Some(parent) = PathBuf::from(&i.install_location).parent() {
            dirs.push(parent.to_path_buf());
        }
    }
    let mut seen = std::collections::HashSet::new();
    dirs.retain(|d| d.is_dir() && seen.insert(d.to_string_lossy().to_lowercase()));
    dirs
}

fn egstore_games(folders: &[PathBuf]) -> Vec<(PathBuf, Mancpn)> {
    let mut out = Vec::new();
    for library in folders {
        let Ok(entries) = fs::read_dir(library) else { continue };
        for entry in entries.flatten() {
            let folder = entry.path();
            let Ok(store) = fs::read_dir(folder.join(".egstore")) else { continue };
            let mancpn = store
                .flatten()
                .filter(|e| e.path().extension().is_some_and(|x| x.eq_ignore_ascii_case("mancpn")))
                .find_map(|e| serde_json::from_slice::<Mancpn>(&fs::read(e.path()).ok()?).ok());
            let name = folder.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
            out.push((folder, mancpn.unwrap_or(Mancpn { app_name: name, catalog_namespace: String::new(), catalog_item_id: String::new() })));
        }
    }
    out
}

fn launch_uri(namespace: &str, item: &str, app: &str) -> String {
    if namespace.is_empty() || item.is_empty() {
        format!("{EPIC_URI}{app}?action=launch&silent=true")
    } else {
        format!("{EPIC_URI}{namespace}%3A{item}%3A{app}?action=launch&silent=true")
    }
}

fn folder_name(path: &str) -> String {
    PathBuf::from(path).file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_else(|| path.to_string())
}

fn is_tool(app: &str) -> bool {
    app.starts_with("UE_") || app.eq_ignore_ascii_case("UnrealEngine") || app.eq_ignore_ascii_case("EpicGamesLauncher")
}

pub fn counts() -> Value {
    json!({ "steam": steam::games().len(), "epic": epic_games(false).len(), "xbox": xbox::games().len() })
}

/// Installed Epic games, not add-ons, engines or tools: from the classic launcher's records, from
/// LauncherInstalled.dat (both launchers) and from `.egstore` in game folders. `titled`: read the
/// titles the records lack from each game's program.
fn epic_games(titled: bool) -> Vec<EpicGame> {
    let title = |folder: &str, app: &str| if titled { egstore::title(Path::new(folder), app) } else { app.to_string() };
    let mut games: Vec<(String, EpicGame)> = Vec::new();
    let mut add = |app: &str, game: EpicGame| {
        if is_tool(app) || game.name.is_empty() || games.iter().any(|(a, _)| a.eq_ignore_ascii_case(app)) {
            return;
        }
        games.push((app.to_string(), game));
    };

    if let Ok(entries) = fs::read_dir(manifests_dir()) {
        for g in entries
            .flatten()
            .filter(|e| e.path().extension().is_some_and(|x| x.eq_ignore_ascii_case("item")))
            .filter_map(|e| serde_json::from_slice::<EpicItem>(&fs::read(e.path()).ok()?).ok())
            .filter(|g| {
                !g.incomplete
                    && g.application
                    && !g.app_name.is_empty()
                    && (g.main_game_app_name.is_empty() || g.main_game_app_name == g.app_name)
                    && (g.app_categories.is_empty() || g.app_categories.iter().any(|c| c == "games"))
            })
        {
            let name = if g.display_name.trim().is_empty() { folder_name(&g.install_location) } else { g.display_name.trim().to_string() };
            add(
                &g.app_name,
                EpicGame {
                    name,
                    uri: launch_uri(&g.catalog_namespace, &g.catalog_item_id, &g.app_name),
                    folder: g.install_location.trim_end_matches(['\\', '/']).to_string(),
                    ns: g.catalog_namespace.clone(),
                    item: g.catalog_item_id.clone(),
                    app: g.app_name.clone(),
                },
            );
        }
    }

    let installed = launcher_installed();
    for i in &installed {
        if i.app_name.is_empty() || !PathBuf::from(&i.install_location).is_dir() {
            continue;
        }
        add(
            &i.app_name,
            EpicGame {
                name: title(i.install_location.trim_end_matches(['\\', '/']), &i.app_name),
                uri: launch_uri(&i.namespace_id, &i.item_id, &i.app_name),
                folder: i.install_location.trim_end_matches(['\\', '/']).to_string(),
                ns: i.namespace_id.clone(),
                item: i.item_id.clone(),
                app: i.app_name.clone(),
            },
        );
    }

    for (folder, m) in egstore_games(&library_folders(&installed)) {
        if m.app_name.is_empty() {
            continue;
        }
        let folder = folder.display().to_string();
        add(
            &m.app_name,
            EpicGame {
                name: title(&folder, &m.app_name),
                uri: launch_uri(&m.catalog_namespace, &m.catalog_item_id, &m.app_name),
                folder,
                ns: m.catalog_namespace.clone(),
                item: m.catalog_item_id.clone(),
                app: m.app_name.clone(),
            },
        );
    }

    let mut games: Vec<EpicGame> = games.into_iter().map(|(_, g)| g).collect();
    games.sort_by_key(|a| a.name.to_lowercase());
    games
}

pub fn epic_folders() -> Vec<PathBuf> {
    epic_games(false).into_iter().map(|g| PathBuf::from(g.folder)).collect()
}

pub fn xbox_folders() -> Vec<PathBuf> {
    xbox::games().into_iter().map(|g| PathBuf::from(g.folder)).collect()
}

const XBOX_LAUNCH: &str = "explorer.exe shell:AppsFolder\\";

fn xbox_launch(game: &xbox::XboxGame) -> String {
    format!("{XBOX_LAUNCH}{}", game.aumid)
}

fn xbox_launch_of(app: &Value) -> Option<String> {
    let first = app.get("detached")?.as_array()?.first()?.as_str()?;
    first.starts_with(XBOX_LAUNCH).then(|| first.to_string())
}

/// Started as the Start menu starts it, and "running" until End, which closes the game.
fn xbox_app(game: &xbox::XboxGame, name: &str) -> Value {
    json!({
        "name": name,
        "cmd": "",
        "detached": [xbox_launch(game)],
        "auto-detach": true,
        "wait-all": true,
        "prep-cmd": close_command(&game.folder),
        "index": -1,
    })
}

/// A site the car opens (chrome.rs): Chrome of its own on that address, running while the car
/// watches; End closes it (Sunshine ends the command, and Chrome ends with it).
fn site_app(name: &str, url: &str) -> Value {
    json!({
        "name": name,
        "cmd": format!("{} open-app \"{url}\"", this_program()),
        "auto-detach": true,
        "wait-all": true,
        // (closed gently first, so it saves its sign-ins: chrome.rs)
        "prep-cmd": [{ "do": "", "undo": format!("{} close-app", this_program()) }],
        "index": -1,
    })
}

/// The address of a site this program added, from its app.
fn site_of(app: &Value) -> Option<&str> {
    let cmd = app.get("cmd")?.as_str()?;
    let (exe, url) = cmd.rsplit_once(" open-app ")?;
    exe.to_lowercase().contains("gigaplay-pc.exe").then(|| url.trim().trim_matches('"'))
}

/// Puts a site the car asked for among Sunshine's apps (once: the same address again is the same
/// app, and so is a catalog app of the same name that moved) and answers the name the car starts it by.
pub async fn add_site(state: &State, name: &str, url: &str) -> Result<String> {
    if state.sunshine_user.is_none() {
        anyhow::bail!("Sunshine here wasn't set up by Gigaplay");
    }
    let apps = sunshine_apps(state).await.context("read Sunshine's apps")?;
    let moved = |a: &Value| {
        let app = crate::probe::app_of(url);
        app != "other" && a.get("name").and_then(Value::as_str) == Some(name) && site_of(a).is_some_and(|was| crate::probe::app_of(was) == app)
    };
    if let Some(i) = apps.iter().position(|a| site_of(a) == Some(url)).or_else(|| apps.iter().position(moved)) {
        let named = apps[i].get("name").and_then(Value::as_str).unwrap_or(name).to_string();
        // (one an earlier version added, without today's steps: brought up to date, its name kept)
        let now = site_app(&named, url);
        if apps[i].get("cmd") != now.get("cmd") || apps[i].get("prep-cmd") != now.get("prep-cmd") {
            let mut app = apps[i].clone();
            app["cmd"] = now["cmd"].clone();
            app["prep-cmd"] = now["prep-cmd"].clone();
            app["index"] = json!(i);
            save(state, &app).await?;
        }
        return Ok(named);
    }
    let name = free_name(&apps, name, "Gigaplay", None);
    save(state, &site_app(&name, url)).await?;
    Ok(name)
}

fn steam_launch(id: u32) -> String {
    format!("{} steam-game {id}", this_program())
}

fn steam_launch_of(app: &Value) -> Option<u32> {
    let first = app.get("detached")?.as_array()?.first()?.as_str()?;
    let (exe, id) = first.rsplit_once(" steam-game ")?;
    if !exe.to_lowercase().contains("gigaplay-pc.exe") {
        return None;
    }
    id.trim().parse().ok()
}

/// "Running" until End, which closes the game and then Big Picture: Sunshine undoes the steps
/// last to first.
fn steam_app(game: &steam::SteamGame, name: &str) -> Value {
    let mut prep = vec![json!({ "do": "", "undo": "steam://close/bigpicture" })];
    if let Value::Array(close) = close_command(&game.folder.display().to_string()) {
        prep.extend(close);
    }
    json!({
        "name": name,
        "cmd": "",
        "detached": [steam_launch(game.id)],
        "auto-detach": true,
        "wait-all": true,
        "prep-cmd": prep,
        "index": -1,
    })
}

async fn steam_games() -> Vec<(steam::SteamGame, art::SteamInfo)> {
    let games = steam::games();
    let ids: Vec<u32> = games.iter().map(|g| g.id).collect();
    let info = art::steam(&ids).await;
    games
        .into_iter()
        .map(|g| {
            let i = info.get(&g.id).cloned().unwrap_or_default();
            (g, i)
        })
        .filter(|(_, i)| i.playable())
        .collect()
}

fn recent_path() -> PathBuf {
    crate::state::data_dir().join("recent.json")
}

fn recent() -> HashMap<String, u64> {
    fs::read(recent_path()).ok().and_then(|b| serde_json::from_slice(&b).ok()).unwrap_or_default()
}

pub fn note_started(app: &str) {
    let mut recent = recent();
    recent.insert(app.to_string(), win::now_secs());
    if recent.len() > 200 {
        let mut newest: Vec<(String, u64)> = recent.into_iter().collect();
        newest.sort_by_key(|(_, at)| std::cmp::Reverse(*at));
        newest.truncate(200);
        recent = newest.into_iter().collect();
    }
    if let Ok(bytes) = serde_json::to_vec(&recent)
        && let Err(err) = fs::write(recent_path(), bytes)
    {
        warn!("couldn't note the game for the list's order: {err}");
    }
}

/// Steam (Big Picture and its games, through Steam Input) and Fortnite read a PlayStation
/// controller; every other game gets an Xbox one, which all Windows games read.
pub fn reads_playstation(app: &str) -> bool {
    let app = app.trim();
    app == "Steam Big Picture"
        || app.eq_ignore_ascii_case("Fortnite")
        || app.eq_ignore_ascii_case("Fortnite (Epic)")
        || steam::games().iter().any(|g| g.name == app || format!("{} (Steam)", g.name) == app)
}

pub fn this_program() -> String {
    let exe = std::env::current_exe().unwrap_or_else(|_| crate::install::install_dir().join(crate::install::EXE));
    format!("\"{}\"", exe.display())
}

fn close_command(folder: &str) -> Value {
    let folder = folder.trim_end_matches(['\\', '/']);
    json!([{ "do": "", "undo": format!("{} close-games \"{folder}\"", this_program()), "elevated": true }])
}

/// Started through the Epic launcher (sign-in and anti-cheat as usual); End closes the game,
/// which isn't Sunshine's own process.
fn sunshine_app(game: &EpicGame, name: &str) -> Value {
    json!({
        "name": name,
        "cmd": game.uri,
        "auto-detach": true,
        "wait-all": true,
        "prep-cmd": close_command(&game.folder),
        "index": -1,
    })
}

fn taken(apps: &[Value], name: &str, own: Option<usize>) -> bool {
    apps.iter().enumerate().any(|(i, a)| Some(i) != own && a.get("name").and_then(Value::as_str).is_some_and(|n| n.eq_ignore_ascii_case(name)))
}

fn free_name(apps: &[Value], name: &str, store: &str, own: Option<usize>) -> String {
    if taken(apps, name, own) { format!("{name} ({store})") } else { name.to_string() }
}

struct Found {
    epic: Vec<EpicGame>,
    xbox: Vec<xbox::XboxGame>,
    steam: Vec<(steam::SteamGame, art::SteamInfo)>,
}

impl Found {
    async fn scan() -> Self {
        let found = Self { epic: epic_games(true), xbox: xbox::games(), steam: steam_games().await };
        info!(epic = found.epic.len(), xbox = found.xbox.len(), steam = found.steam.len(), "games on this PC");
        found
    }

    fn stale(&self, app: &Value) -> bool {
        let cmd = app.get("cmd").and_then(Value::as_str).unwrap_or("");
        (cmd.starts_with(EPIC_URI) && !self.epic.iter().any(|g| g.uri == cmd))
            || xbox_launch_of(app).is_some_and(|launch| !self.xbox.iter().any(|g| xbox_launch(g) == launch))
            || steam_launch_of(app).is_some_and(|id| !self.steam.iter().any(|(g, _)| g.id == id))
    }
}

async fn sunshine_apps(state: &State) -> Result<Vec<Value>> {
    Ok(sunshine::api_get(state, "/api/apps").await?.get("apps").and_then(Value::as_array).cloned().unwrap_or_default())
}

/// Sunshine re-sorts its list on every save, so it's read again.
async fn save(state: &State, app: &Value) -> Result<Vec<Value>> {
    let name = app.get("name").and_then(Value::as_str).unwrap_or_default();
    sunshine::api_post(state, "/api/apps", app).await.with_context(|| format!("save {name}"))?;
    info!(game = %name, "saved in Sunshine");
    sunshine_apps(state).await
}

/// Sunshine's apps in line with the games on this PC. Only apps we added are touched, and only
/// in a Sunshine we set up.
async fn keep_in_line(state: &State, found: &Found) -> Result<Vec<Value>> {
    if state.sunshine_user.is_none() {
        return Ok(Vec::new());
    }
    let mut apps = sunshine_apps(state).await.context("read Sunshine's apps")?;
    for game in &found.epic {
        let at = apps.iter().position(|a| a.get("cmd").and_then(Value::as_str) == Some(game.uri.as_str()));
        let name = free_name(&apps, &game.name, "Epic", at);
        let close = close_command(&game.folder);
        apps = match at {
            None => save(state, &sunshine_app(game, &name)).await?,
            Some(i) if apps[i].get("name").and_then(Value::as_str) == Some(name.as_str()) && apps[i].get("prep-cmd") == Some(&close) => continue,
            Some(i) => {
                let mut app = apps[i].clone();
                app["prep-cmd"] = close;
                app["name"] = json!(name);
                app["index"] = json!(i);
                save(state, &app).await?
            }
        };
    }
    for game in &found.xbox {
        if !apps.iter().any(|a| xbox_launch_of(a).is_some_and(|launch| launch == xbox_launch(game))) {
            apps = save(state, &xbox_app(game, &free_name(&apps, &game.name, "Xbox", None))).await?;
        }
    }
    for (game, _) in &found.steam {
        if !apps.iter().any(|a| steam_launch_of(a) == Some(game.id)) {
            apps = save(state, &steam_app(game, &free_name(&apps, &game.name, "Steam", None))).await?;
        }
    }
    while let Some(index) = apps.iter().position(|a| found.stale(a)) {
        sunshine::api_delete(state, &format!("/api/apps/{index}")).await?;
        info!(index, "removed an uninstalled game from Sunshine");
        apps = sunshine_apps(state).await?;
    }
    Ok(apps)
}

pub async fn sync(state: &State) -> Result<()> {
    keep_in_line(state, &Found::scan().await).await.map(drop)
}

pub fn ours(app: &Value) -> bool {
    (app.get("cmd").and_then(Value::as_str).is_some_and(|c| c.starts_with(EPIC_URI)) || xbox_launch_of(app).is_some() || steam_launch_of(app).is_some())
        && app.get("prep-cmd").is_some_and(|p| p.to_string().to_lowercase().contains("gigaplay-pc.exe"))
}

pub async fn list(state: &State) -> Result<Vec<Game>> {
    let found = Found::scan().await;
    let apps = match keep_in_line(state, &found).await {
        Ok(apps) => apps,
        Err(err) => {
            warn!("Games in Sunshine: {err:#}");
            sunshine_apps(state).await.unwrap_or_default()
        }
    };
    let host = sunshine::host(state).await.context("Sunshine isn't answering")?;
    let store_ids: Vec<String> = found.xbox.iter().filter_map(|g| g.store_id.clone()).collect();
    let store_art = art::store(&store_ids).await;
    let steam_named: HashMap<&str, u32> = apps.iter().filter_map(|a| Some((a.get("name")?.as_str()?, steam_launch_of(a)?))).collect();
    let mut epic_art: HashMap<&str, (Option<String>, String)> = HashMap::new();
    for g in &found.epic {
        let mut picture = art::epic(&g.ns, &g.item, &g.app, &g.name);
        let mut label = g.name.clone();
        // Epic's cache has no picture for some games: the same game's on Steam, by title.
        if picture.is_none()
            && let Some((id, steam_name)) = art::steam_search(&g.name).await
        {
            picture = art::steam(&[id]).await.get(&id).and_then(|i| i.art.clone());
            if egstore::norm(&steam_name) == egstore::norm(&g.name) {
                label = egstore::clean(&steam_name);
            }
        }
        epic_art.insert(&g.name, (picture, label));
    }
    let recent = recent();
    let mut games: Vec<Game> = host
        .app_list()
        .await?
        .into_iter()
        .map(|app| {
            let title = app.title.as_str();
            let mut played = recent.get(title).copied().unwrap_or(0);
            let steam = steam_named.get(title).and_then(|id| found.steam.iter().find(|(g, _)| g.id == *id));
            let epic = found.epic.iter().find(|e| e.name == title || format!("{} (Epic)", e.name) == title);
            let xbox = found.xbox.iter().find(|g| g.name == title || format!("{} (Xbox)", g.name) == title);
            let site = apps.iter().any(|a| a.get("name").and_then(Value::as_str) == Some(title) && site_of(a).is_some());
            let (label, kind, art) = match (title, steam, epic, xbox) {
                _ if site => (title.to_string(), "app", None),
                ("Steam Big Picture", ..) => ("Steam".to_string(), "steam", None),
                ("Desktop", ..) => ("Desktop".to_string(), "desktop", None),
                (_, Some((g, info)), ..) => {
                    played = played.max(g.last_played);
                    (g.name.clone(), "steam-game", info.art.clone())
                }
                (_, _, Some(g), _) => {
                    let (picture, label) = epic_art.get(g.name.as_str()).cloned().unwrap_or((None, g.name.clone()));
                    (label, "epic", picture)
                }
                (_, _, _, Some(g)) => (g.name.clone(), "xbox", g.store_id.as_ref().and_then(|id| store_art.get(id).cloned())),
                _ => (title.to_string(), "other", None),
            };
            Game { name: app.title.clone(), label, kind, art, played }
        })
        .collect();
    let rank = |g: &Game| match g.kind {
        "steam" => 0,
        "desktop" => 2,
        _ => 1,
    };
    games.sort_by(|a, b| rank(a).cmp(&rank(b)).then_with(|| b.played.cmp(&a.played)).then_with(|| a.label.to_lowercase().cmp(&b.label.to_lowercase())));
    Ok(games)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sites() {
        let made = site_app("Netflix", "https://www.netflix.com/browse");
        assert!(made["cmd"].as_str().unwrap().ends_with(r#" open-app "https://www.netflix.com/browse""#));
        assert!(!ours(&made), "the games' tidying never touches it");
        let installed = json!({ "cmd": r#""C:\Program Files\Gigaplay\gigaplay-pc.exe" open-app "https://www.netflix.com/browse""# });
        assert_eq!(site_of(&installed), Some("https://www.netflix.com/browse"));
        assert_eq!(site_of(&json!({ "cmd": "other.exe open-app x" })), None, "not ours");
    }

    #[test]
    fn kept_list() {
        let dir = std::env::temp_dir().join(format!("gigaplay-games-list-{}", std::process::id()));
        fs::create_dir_all(&dir).unwrap();
        assert!(kept_in(&dir).is_none(), "nothing kept yet");
        fs::write(dir.join(KEPT), r#"[{"name":"Steam Big Picture","label":"Steam","kind":"steam"}]"#).unwrap();
        assert_eq!(kept_in(&dir).unwrap()[0]["label"], "Steam");
        fs::write(dir.join(KEPT), r#"[{"label":"no name"}]"#).unwrap();
        assert!(kept_in(&dir).is_none(), "a game without its name can't be started");
        fs::write(dir.join(KEPT), "[]").unwrap();
        assert!(kept_in(&dir).is_none(), "an empty list isn't an answer");
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn our_steam_apps() {
        let ours = json!({ "name": "Baldur's Gate 3", "cmd": "", "detached": [r#""C:\Program Files\Gigaplay\gigaplay-pc.exe" steam-game 1086940"#] });
        assert_eq!(steam_launch_of(&ours), Some(1086940));
        let xbox = json!({ "detached": [r"explorer.exe shell:AppsFolder\Microsoft.MinecraftUWP_8wekyb3d8bbwe!Game"] });
        assert_eq!(steam_launch_of(&xbox), None);
        let someone_elses = json!({ "detached": ["other.exe steam-game 5"] });
        assert_eq!(steam_launch_of(&someone_elses), None);

        let game = steam::SteamGame { id: 7, name: "Game".into(), folder: PathBuf::from(r"D:\SteamLibrary\steamapps\common\Game"), last_played: 0 };
        let app = steam_app(&game, "Game");
        assert!(app["detached"][0].as_str().unwrap().ends_with(" steam-game 7"));
        assert_eq!(app["cmd"], "");
        let prep = app["prep-cmd"].as_array().unwrap();
        assert_eq!(prep[0]["undo"], "steam://close/bigpicture");
        assert!(prep[1]["undo"].as_str().unwrap().ends_with(r#"close-games "D:\SteamLibrary\steamapps\common\Game""#));
    }
}
