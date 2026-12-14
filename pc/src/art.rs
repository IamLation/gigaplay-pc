use std::{
    collections::HashMap,
    fs,
    hash::Hash,
    path::PathBuf,
    sync::Mutex,
    time::{Duration, Instant, SystemTime},
};

use serde_json::{Value, json};

fn catcache_path() -> PathBuf {
    crate::win::program_data().join(r"Epic\EpicGamesLauncher\Data\Catalog\catcache.bin")
}

const EPIC_KINDS: &[&str] = &["DieselGameBox", "OfferImageWide", "DieselStoreFrontWide", "Featured", "Thumbnail", "DieselGameBoxTall", "OfferImageTall"];
const STORE_KINDS: &[&str] = &["TitledHeroArt", "SuperHeroArt", "Screenshot", "BoxArt", "Poster"];

fn base64_decode(input: &[u8]) -> Option<Vec<u8>> {
    let mut out = Vec::with_capacity(input.len() * 3 / 4);
    let (mut acc, mut bits) = (0u32, 0u32);
    for &c in input {
        let v = match c {
            b'A'..=b'Z' => c - b'A',
            b'a'..=b'z' => c - b'a' + 26,
            b'0'..=b'9' => c - b'0' + 52,
            b'+' | b'-' => 62,
            b'/' | b'_' => 63,
            b'=' | b'\r' | b'\n' | b' ' | b'\t' => continue,
            _ => return None,
        };
        acc = (acc << 6) | u32::from(v);
        bits += 6;
        if bits >= 8 {
            bits -= 8;
            out.push((acc >> bits) as u8);
            acc &= (1 << bits) - 1;
        }
    }
    Some(out)
}

fn pick(images: &[Value], kinds: &[&str], kind_key: &str, url_key: &str) -> Option<String> {
    kinds.iter().find_map(|kind| {
        images
            .iter()
            .find(|i| i.get(kind_key).and_then(Value::as_str) == Some(kind))
            .and_then(|i| i.get(url_key).and_then(Value::as_str))
            .map(|u| if u.starts_with("//") { format!("https:{u}") } else { u.to_string() })
            .filter(|u| u.starts_with("https://"))
    })
}

fn sized(url: String) -> String {
    let join = if url.contains('?') { '&' } else { '?' };
    if url.starts_with("https://cdn1.epicgames.com/") {
        format!("{url}{join}h=360&quality=medium&resize=1&w=640")
    } else if url.starts_with("https://store-images.s-microsoft.com/") {
        format!("{url}{join}w=640&q=90")
    } else {
        url
    }
}

#[derive(Default)]
struct EpicArt {
    by_id: HashMap<(String, String), String>,
    by_app: HashMap<String, (String, bool)>,
    by_title: HashMap<String, (String, bool)>,
}

/// A game's own picture wins over its add-ons'.
fn keep_best(map: &mut HashMap<String, (String, bool)>, key: String, url: &str, addon: bool) {
    match map.get(&key) {
        Some((_, false)) => {}
        Some((_, true)) if addon => {}
        _ => {
            map.insert(key, (url.to_string(), addon));
        }
    }
}

static EPIC: Mutex<Option<(SystemTime, EpicArt)>> = Mutex::new(None);

fn parse_catcache(bytes: &[u8]) -> EpicArt {
    let mut art = EpicArt::default();
    let Some(json) = base64_decode(bytes) else { return art };
    let Ok(items) = serde_json::from_slice::<Vec<Value>>(&json) else { return art };
    for item in &items {
        let (Some(ns), Some(id)) = (item.get("namespace").and_then(Value::as_str), item.get("id").and_then(Value::as_str)) else { continue };
        let images = item.get("keyImages").and_then(Value::as_array).map(Vec::as_slice).unwrap_or_default();
        let Some(url) = pick(images, EPIC_KINDS, "type", "url").map(sized) else { continue };
        art.by_id.insert((ns.to_string(), id.to_string()), url.clone());
        // Every entry has a mainGameItem, its own too: an add-on's names another.
        let addon = item.pointer("/mainGameItem/id").and_then(Value::as_str).is_some_and(|main| main != id);
        for release in item.get("releaseInfo").and_then(Value::as_array).map(Vec::as_slice).unwrap_or_default() {
            if let Some(app) = release.get("appId").and_then(Value::as_str) {
                keep_best(&mut art.by_app, app.to_lowercase(), &url, addon);
            }
        }
        if let Some(title) = item.get("title").and_then(Value::as_str) {
            keep_best(&mut art.by_title, title.trim().to_lowercase(), &url, addon);
        }
    }
    art
}

impl EpicArt {
    fn find(&self, namespace: &str, item: &str, app: &str, title: &str) -> Option<String> {
        self.by_id
            .get(&(namespace.to_string(), item.to_string()))
            .or_else(|| self.by_app.get(&app.to_lowercase()).map(|(url, _)| url))
            .or_else(|| self.by_title.get(&title.trim().to_lowercase()).map(|(url, _)| url))
            .cloned()
    }
}

pub fn epic(namespace: &str, item: &str, app: &str, title: &str) -> Option<String> {
    let path = catcache_path();
    let modified = fs::metadata(&path).and_then(|m| m.modified()).ok()?;
    let mut cache = EPIC.lock().ok()?;
    if cache.as_ref().is_none_or(|(at, _)| *at != modified) {
        let bytes = fs::read(&path).ok()?;
        *cache = Some((modified, parse_catcache(&bytes)));
    }
    cache.as_ref()?.1.find(namespace, item, app, title)
}

struct Kept<K, V> {
    answers: Mutex<Option<HashMap<K, (Instant, V)>>>,
    found: fn(&V) -> bool,
}

impl<K: Eq + Hash, V: Clone> Kept<K, V> {
    const fn new(found: fn(&V) -> bool) -> Self {
        Self { answers: Mutex::new(None), found }
    }

    fn get(&self, key: &K) -> Option<V> {
        let answers = self.answers.lock().ok()?;
        let (at, value) = answers.as_ref()?.get(key)?;
        let keep = Duration::from_secs(if (self.found)(value) { 12 * 3600 } else { 30 * 60 });
        (at.elapsed() < keep).then(|| value.clone())
    }

    fn put(&self, key: K, value: V) {
        if let Ok(mut answers) = self.answers.lock() {
            answers.get_or_insert_with(HashMap::new).insert(key, (Instant::now(), value));
        }
    }
}

static STORE: Kept<String, Option<String>> = Kept::new(Option::is_some);

async fn fetch_store(id: &str) -> Option<String> {
    let url = format!("https://displaycatalog.mp.microsoft.com/v7.0/products?bigIds={id}&market=US&languages=en-US");
    let v: Value = crate::api::client().get(url).timeout(Duration::from_secs(4)).send().await.ok()?.error_for_status().ok()?.json().await.ok()?;
    let images = v.pointer("/Products/0/LocalizedProperties/0/Images")?.as_array()?;
    pick(images, STORE_KINDS, "ImagePurpose", "Uri").map(sized)
}

pub async fn store(ids: &[String]) -> HashMap<String, String> {
    let ids: Vec<String> = ids.iter().filter(|id| !id.is_empty() && id.chars().all(|c| c.is_ascii_alphanumeric())).cloned().collect();
    let missing: Vec<&String> = ids.iter().filter(|id| STORE.get(id).is_none()).collect();
    for (id, url) in futures_util::future::join_all(missing.into_iter().map(|id| async move { (id.clone(), fetch_store(id).await) })).await {
        STORE.put(id, url);
    }
    ids.into_iter().filter_map(|id| STORE.get(&id).flatten().map(|url| (id, url))).collect()
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct SteamInfo {
    pub art: Option<String>,
    pub kind: Option<u64>,
}

impl SteamInfo {
    fn known(&self) -> bool {
        self.kind.is_some()
    }

    /// Steam's store types: 0 game, 1 demo, 2 mod, 12 playtest; None when it doesn't know it.
    pub fn playable(&self) -> bool {
        matches!(self.kind, None | Some(0 | 1 | 2 | 12))
    }
}

static STEAM: Kept<u32, SteamInfo> = Kept::new(SteamInfo::known);
const STEAM_ASSETS: &str = "https://shared.akamai.steamstatic.com/store_item_assets/";

fn steam_guess(id: u32) -> SteamInfo {
    SteamInfo { art: Some(format!("{STEAM_ASSETS}steam/apps/{id}/header.jpg")), kind: None }
}

fn steam_item(item: &Value) -> Option<SteamInfo> {
    if item.get("success").and_then(Value::as_u64) != Some(1) {
        return None;
    }
    let assets = item.get("assets");
    let format = assets.and_then(|a| a.get("asset_url_format")).and_then(Value::as_str).unwrap_or("");
    let file = ["main_capsule", "header"].iter().find_map(|k| assets.and_then(|a| a.get(*k)).and_then(Value::as_str));
    let art = file
        .filter(|_| format.starts_with("steam/") && format.contains("${FILENAME}") && !format.contains(".."))
        .map(|file| format!("{STEAM_ASSETS}{}", format.replace("${FILENAME}", file)));
    Some(SteamInfo { art, kind: item.get("type").and_then(Value::as_u64).or(Some(0)) })
}

async fn fetch_steam(ids: &[u32]) -> Option<Vec<(u32, SteamInfo)>> {
    let input = json!({
        "ids": ids.iter().map(|id| json!({ "appid": id })).collect::<Vec<_>>(),
        "context": { "language": "english", "country_code": "US" },
        "data_request": { "include_assets": true },
    });
    let url = reqwest::Url::parse_with_params("https://api.steampowered.com/IStoreBrowseService/GetItems/v1/", &[("input_json", input.to_string())]).ok()?;
    let v: Value = crate::api::client().get(url).timeout(Duration::from_secs(5)).send().await.ok()?.error_for_status().ok()?.json().await.ok()?;
    let items = v.pointer("/response/store_items")?.as_array()?;
    Some(
        ids.iter()
            .enumerate()
            .map(|(i, &id)| {
                // In the order asked; ids the store doesn't know come back as appid 0.
                let item = items
                    .iter()
                    .find(|x| x.get("appid").and_then(Value::as_u64) == Some(u64::from(id)))
                    .or_else(|| items.get(i).filter(|x| x.get("appid").and_then(Value::as_u64) == Some(0)));
                (
                    id,
                    item.and_then(steam_item)
                        .map(|mut info| {
                            if info.art.is_none() {
                                info.art = steam_guess(id).art;
                            }
                            info
                        })
                        .unwrap_or_else(|| steam_guess(id)),
                )
            })
            .collect(),
    )
}

static SEARCH: Kept<String, Option<(u32, String)>> = Kept::new(Option::is_some);

fn search_words(title: &str) -> String {
    title
        .replace(['\'', '’', '™', '®', '©'], "")
        .chars()
        .map(|c| if c.is_alphanumeric() { c } else { ' ' })
        .collect::<String>()
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
}

fn search_pick(title: &str, items: &[(u32, String)]) -> Option<(u32, String)> {
    let want = crate::egstore::norm(title);
    if want.len() < 3 {
        return None;
    }
    items
        .iter()
        .find(|(_, n)| crate::egstore::norm(n) == want)
        .or_else(|| items.iter().find(|(_, n)| want.len() >= 8 && crate::egstore::norm(n).starts_with(&want)))
        .cloned()
}

pub async fn steam_search(title: &str) -> Option<(u32, String)> {
    let key = crate::egstore::norm(title);
    if let Some(hit) = SEARCH.get(&key) {
        return hit;
    }
    let words = search_words(title);
    let hit = async {
        let url =
            reqwest::Url::parse_with_params("https://store.steampowered.com/api/storesearch/", &[("term", words.as_str()), ("l", "english"), ("cc", "US")])
                .ok()?;
        let v: Value = crate::api::client().get(url).timeout(Duration::from_secs(5)).send().await.ok()?.error_for_status().ok()?.json().await.ok()?;
        let items: Vec<(u32, String)> = v
            .get("items")?
            .as_array()?
            .iter()
            .filter_map(|i| Some((u32::try_from(i.get("id")?.as_u64()?).ok()?, i.get("name")?.as_str()?.to_string())))
            .collect();
        search_pick(title, &items)
    }
    .await;
    SEARCH.put(key, hit.clone());
    hit
}

pub async fn steam(ids: &[u32]) -> HashMap<u32, SteamInfo> {
    let missing: Vec<u32> = ids.iter().copied().filter(|id| STEAM.get(id).is_none()).collect();
    for chunk in missing.chunks(100) {
        // The store didn't answer: a guess for now, asked again in a while.
        for (id, info) in fetch_steam(chunk).await.unwrap_or_else(|| chunk.iter().map(|&id| (id, steam_guess(id))).collect()) {
            STEAM.put(id, info);
        }
    }
    ids.iter().filter_map(|&id| STEAM.get(&id).map(|info| (id, info))).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn base64() {
        assert_eq!(base64_decode(b"aGVsbG8gd29ybGQ=").unwrap(), b"hello world");
        assert_eq!(base64_decode(b"YQ==\r\n").unwrap(), b"a");
        assert!(base64_decode(b"!!").is_none());
    }

    #[test]
    fn epic_cache() {
        let items = r#"[{"id":"dlc","namespace":"fn","title":"Fortnite","mainGameItem":{"id":"abc"},"releaseInfo":[{"appId":"Fortnite"}],"keyImages":[{"type":"DieselGameBox","url":"https://cdn1.epicgames.com/dlc.jpg"}]},{"id":"abc","namespace":"fn","title":"Fortnite","mainGameItem":{"id":"abc","namespace":"fn"},"releaseInfo":[{"appId":"Fortnite"}],"keyImages":[{"type":"Thumbnail","url":"https://cdn1.epicgames.com/t.jpg"},{"type":"DieselGameBox","url":"https://cdn1.epicgames.com/wide.jpg"}]},{"id":"x","namespace":"y","keyImages":[]}]"#;
        let encoded = {
            const T: &[u8] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
            let b = items.as_bytes();
            let mut s = String::new();
            for chunk in b.chunks(3) {
                let n = (u32::from(chunk[0]) << 16) | (u32::from(*chunk.get(1).unwrap_or(&0)) << 8) | u32::from(*chunk.get(2).unwrap_or(&0));
                for i in 0..4 {
                    if i <= chunk.len() {
                        s.push(T[((n >> (18 - 6 * i)) & 63) as usize] as char);
                    } else {
                        s.push('=');
                    }
                }
            }
            s
        };
        let art = parse_catcache(encoded.as_bytes());
        let wide = "https://cdn1.epicgames.com/wide.jpg?h=360&quality=medium&resize=1&w=640";
        assert_eq!(art.find("fn", "abc", "", "").as_deref(), Some(wide));
        assert_eq!(art.by_id.len(), 2);
        assert_eq!(art.find("", "", "Fortnite", "").as_deref(), Some(wide));
        assert_eq!(art.find("", "", "", "fortnite ").as_deref(), Some(wide));
        assert_eq!(art.find("", "", "Nope", "Nope"), None);
    }

    #[test]
    fn steam_search_pick() {
        assert_eq!(search_words("Tony Hawk’s™ Pro Skater™ 1 + 2"), "Tony Hawks Pro Skater 1 2");
        assert_eq!(search_words("LEGO® Star Wars™: The Skywalker Saga"), "LEGO Star Wars The Skywalker Saga");
        let items = vec![(2395210, "Tony Hawk's™ Pro Skater™ 1 + 2".to_string()), (2545710, "Tony Hawk's™ Pro Skater™ 3 + 4".to_string())];
        assert_eq!(search_pick("Tony Hawk's Pro Skater 3 + 4", &items).map(|x| x.0), Some(2545710));
        let lego =
            vec![(1353946, "LEGO® Star Wars™: The Skywalker Saga Trooper Pack".to_string()), (920210, "LEGO® Star Wars™: The Skywalker Saga".to_string())];
        assert_eq!(search_pick("LEGO Star Wars: The Skywalker Saga", &lego).map(|x| x.0), Some(920210));
        let gta = vec![(3240220, "Grand Theft Auto V Enhanced".to_string()), (1546990, "Grand Theft Auto: Vice City".to_string())];
        assert_eq!(search_pick("Grand Theft Auto V", &gta).map(|x| x.0), Some(3240220));
        assert_eq!(search_pick("GTA", &gta), None);
        assert_eq!(search_pick("Something Else Entirely", &gta), None);
    }

    #[test]
    fn steam_picture() {
        let item: Value = serde_json::from_str(r#"{"appid":730,"success":1,"type":0,"name":"Counter-Strike 2","assets":{"asset_url_format":"steam/apps/730/${FILENAME}?t=1793054556","main_capsule":"6328493f/capsule_616x353.jpg","header":"162664aa/header.jpg"}}"#).unwrap();
        let info = steam_item(&item).unwrap();
        assert_eq!(
            info.art.as_deref(),
            Some("https://shared.akamai.steamstatic.com/store_item_assets/steam/apps/730/6328493f/capsule_616x353.jpg?t=1793054556")
        );
        assert!(info.playable());
        let software: Value = serde_json::from_str(r#"{"appid":431960,"success":1,"type":6,"assets":{}}"#).unwrap();
        let info = steam_item(&software).unwrap();
        assert_eq!(info.art, None);
        assert!(!info.playable());
        assert_eq!(steam_item(&serde_json::from_str(r#"{"appid":0,"success":15}"#).unwrap()), None);
        assert!(steam_guess(228980).playable());
    }

    #[test]
    fn store_picture() {
        let images: Vec<Value> = serde_json::from_str(r#"[{"ImagePurpose":"BoxArt","Uri":"//store-images.s-microsoft.com/image/box"},{"ImagePurpose":"SuperHeroArt","Uri":"//store-images.s-microsoft.com/image/hero"}]"#).unwrap();
        assert_eq!(pick(&images, STORE_KINDS, "ImagePurpose", "Uri").map(sized).as_deref(), Some("https://store-images.s-microsoft.com/image/hero?w=640&q=90"));
    }
}
