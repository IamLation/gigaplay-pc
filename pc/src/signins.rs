//! Whether each of the car's apps is signed in, in Gigaplay's own Chrome profile. Chrome itself,
//! with no window, lists the profile's cookies over DevTools; only their names, domains and expiry
//! are read, never a value. A service is signed in while one of its sign-in cookies is there.
//! Signing out deletes the cookies on its domains and clears its sites' storage. Chrome opens a
//! profile once, so while a car streams from it or it is open at the desk, states stay as last
//! known.

use std::{
    io::{Read, Write},
    sync::Mutex,
    time::{Duration, Instant},
};

use anyhow::Result;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::devtools::Devtools;

/// One of the car's apps (`bridge::CATALOG`): the domains its sign-in lives on, and the cookies
/// there that only a signed-in browser has. With none known, its sign-in can't be told from
/// outside (`State::Hidden`): Netflix gives its ID cookies to visitors too, and Disney+ keeps its
/// sign-in in the page's storage.
pub struct Service {
    pub id: &'static str,
    pub domains: &'static [&'static str],
    pub markers: &'static [&'static str],
}

pub const SERVICES: [Service; 12] = [
    Service { id: "netflix", domains: &["netflix.com"], markers: &[] },
    Service { id: "youtubetv", domains: &["youtube.com", "google.com"], markers: &["LOGIN_INFO"] },
    Service { id: "hulu", domains: &["hulu.com"], markers: &["_hulu_session"] },
    Service { id: "disneyplus", domains: &["disneyplus.com"], markers: &[] },
    Service { id: "hbomax", domains: &["hbomax.com", "max.com"], markers: &[] },
    Service { id: "primevideo", domains: &["amazon.com", "primevideo.com"], markers: &["at-main", "sess-at-main"] },
    Service { id: "peacock", domains: &["peacocktv.com"], markers: &["idsession"] },
    Service { id: "paramountplus", domains: &["paramountplus.com"], markers: &[] },
    Service { id: "crunchyroll", domains: &["crunchyroll.com"], markers: &["etp_rt"] },
    Service { id: "appletv", domains: &["apple.com"], markers: &["media-user-token"] },
    Service { id: "twitch", domains: &["twitch.tv"], markers: &["auth-token"] },
    Service { id: "spotify", domains: &["spotify.com"], markers: &["sp_dc"] },
];

/// A check again only after this, however often the page asks.
const AGAIN: Duration = Duration::from_secs(30);

#[derive(Serialize, Clone, Copy, PartialEq, Eq, Debug)]
#[serde(rename_all = "lowercase")]
pub enum State {
    In,
    Out,
    Checking,
    /// No check has answered.
    Unknown,
    /// Its sign-in can't be told from outside: nothing to check.
    Hidden,
}

/// What is read of a cookie: never its value. `expires`: seconds since 1970, null for one that
/// never does; `size`: its name's and value's length together, so an emptied one shows.
#[derive(Deserialize, Debug, Clone)]
pub struct Cookie {
    pub name: String,
    pub domain: String,
    #[serde(default)]
    pub path: String,
    #[serde(default)]
    pub expires: Option<f64>,
    #[serde(default)]
    pub session: bool,
    #[serde(default)]
    pub size: Option<usize>,
}

#[derive(Deserialize)]
struct Cookies {
    cookies: Vec<Cookie>,
}

fn on(domain: &str, cookie: &Cookie) -> bool {
    let host = cookie.domain.trim_start_matches('.');
    host.strip_suffix(domain).is_some_and(|rest| rest.is_empty() || rest.ends_with('.'))
}

fn theirs<'a>(service: &'a Service, cookies: &'a [Cookie]) -> impl Iterator<Item = &'a Cookie> {
    cookies.iter().filter(|cookie| service.domains.iter().any(|domain| on(domain, cookie)))
}

/// `now`: seconds since 1970, as cookies' expiry.
pub fn state(service: &Service, cookies: &[Cookie], now: f64) -> State {
    if service.markers.is_empty() {
        return State::Hidden;
    }
    let signed_in = theirs(service, cookies).any(|cookie| {
        service.markers.contains(&cookie.name.as_str())
            && cookie.size.is_none_or(|size| size > cookie.name.len())
            && (cookie.session || cookie.expires.is_none_or(|at| at > now))
    });
    if signed_in { State::In } else { State::Out }
}

/// Every site a service's sign-in may keep storage on: its address in the car, its domains, and
/// each host its cookies name.
fn origins(service: &Service, cookies: &[&Cookie]) -> Vec<String> {
    let site = crate::bridge::site(service.id).and_then(|url| url.split('/').nth(2)).map(|host| format!("https://{host}"));
    let domains = service.domains.iter().flat_map(|domain| [format!("https://{domain}"), format!("https://www.{domain}")]);
    let hosts = cookies.iter().map(|cookie| format!("https://{}", cookie.domain.trim_start_matches('.')));
    let mut all: Vec<String> = site.into_iter().chain(domains).chain(hosts).collect();
    all.sort();
    all.dedup();
    all
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Target {
    target_id: String,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Session {
    session_id: String,
}

fn cookies<R: Read, W: Write>(devtools: &mut Devtools<R, W>) -> Result<Vec<Cookie>> {
    Ok(devtools.call::<Cookies>(None, "Storage.getCookies", json!({}))?.cookies)
}

/// Deletes each of the service's cookies (a page's Network.deleteCookies matches a cookie's own
/// domain exactly, so `.domain` cookies go too), then clears its sites' storage.
fn leave<R: Read, W: Write>(devtools: &mut Devtools<R, W>, service: &Service) -> Result<()> {
    let all = cookies(devtools)?;
    let theirs: Vec<&Cookie> = theirs(service, &all).collect();
    let page: Target = devtools.call(None, "Target.createTarget", json!({ "url": "about:blank" }))?;
    let session: Session = devtools.call(None, "Target.attachToTarget", json!({ "targetId": page.target_id, "flatten": true }))?;
    for cookie in &theirs {
        devtools.call::<Value>(
            Some(&session.session_id),
            "Network.deleteCookies",
            json!({ "name": cookie.name, "domain": cookie.domain, "path": cookie.path }),
        )?;
    }
    for origin in origins(service, &theirs) {
        devtools.call::<Value>(None, "Storage.clearDataForOrigin", json!({ "origin": origin, "storageTypes": "all" }))?;
    }
    Ok(())
}

/// The profile's cookies, after signing out of `leaving` first.
fn look(leaving: Option<&Service>) -> Result<Vec<Cookie>> {
    let mut chrome = crate::chrome::headless(Duration::from_secs(if leaving.is_some() { 40 } else { 20 }))?;
    if let Some(service) = leaving {
        leave(&mut chrome.devtools, service)?;
    }
    let found = cookies(&mut chrome.devtools)?;
    chrome.close();
    Ok(found)
}

fn now() -> f64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs_f64()).unwrap_or_default()
}

struct Known {
    states: Vec<(&'static str, State)>,
    at: Option<Instant>,
    working: bool,
    leaving: Vec<&'static str>,
}

static KNOWN: Mutex<Known> = Mutex::new(Known { states: Vec::new(), at: None, working: false, leaving: Vec::new() });
/// One Chrome on the profile at a time.
static RUN: Mutex<()> = Mutex::new(());

fn message(known: &Known) -> Value {
    let waiting = if known.working { State::Checking } else { State::Unknown };
    let services: Vec<Value> = SERVICES
        .iter()
        .map(|service| {
            let state = if known.leaving.contains(&service.id) {
                State::Checking
            } else if service.markers.is_empty() {
                State::Hidden
            } else {
                known.states.iter().find(|(id, _)| *id == service.id).map_or(waiting, |(_, state)| *state)
            };
            json!({ "id": service.id, "state": state })
        })
        .collect();
    json!({ "kind": "services", "services": services })
}

fn tell(known: &Known) {
    crate::window::send(message(known));
}

fn start(leaving: Option<&'static Service>) {
    std::thread::spawn(move || {
        let _one = RUN.lock();
        let found = look(leaving);
        let Ok(mut known) = KNOWN.lock() else { return };
        match leaving {
            Some(service) => known.leaving.retain(|id| *id != service.id),
            None => known.working = false,
        }
        match found {
            Ok(cookies) => {
                let now = now();
                known.states = SERVICES.iter().map(|service| (service.id, state(service, &cookies, now))).collect();
                known.at = Some(Instant::now());
            }
            Err(err) => tracing::info!("sign-ins stay as last known: {err:#}"),
        }
        tell(&known);
    });
}

fn begin(now: bool) -> bool {
    let Ok(mut known) = KNOWN.lock() else { return false };
    let due = !known.working && (now || known.at.is_none_or(|at| at.elapsed() >= AGAIN));
    known.working |= due;
    tell(&known);
    due
}

/// The page asks (opening Apps, and on focus): what is known at once, and a check when the last is old.
pub fn asked() {
    if begin(false) {
        start(None);
    }
}

/// After the desk's Chrome closes: a sign-in may have changed.
pub fn check_now() {
    if begin(true) {
        start(None);
    }
}

pub fn sign_out(app: &str) {
    let Some(service) = SERVICES.iter().find(|service| service.id == app) else { return };
    if let Ok(mut known) = KNOWN.lock() {
        known.leaving.push(service.id);
        tell(&known);
    }
    start(Some(service));
}

/// `gigaplay-pc.exe sign-ins`: each service's state and the names of the cookies on its domains
/// (never their values), in a text file the person can send.
pub fn diagnose() -> Result<()> {
    let cookies = look(None)?;
    let file = std::path::PathBuf::from(std::env::var("LOCALAPPDATA")?).join(r"Gigaplay\Logs\sign-ins.txt");
    std::fs::create_dir_all(file.parent().unwrap_or(&file))?;
    std::fs::write(&file, report(&cookies, now()))?;
    crate::win::open(&file)
}

fn report(cookies: &[Cookie], now: f64) -> String {
    let lines: Vec<String> = SERVICES
        .iter()
        .map(|service| {
            let mut names: Vec<&str> = theirs(service, cookies).map(|cookie| cookie.name.as_str()).collect();
            names.sort_unstable();
            names.dedup();
            let state = serde_json::to_value(state(service, cookies, now)).ok().and_then(|v| v.as_str().map(str::to_string)).unwrap_or_default();
            format!("{}: {state}\n  {}", service.id, if names.is_empty() { "no cookies".to_string() } else { names.join(", ") })
        })
        .collect();
    format!("Gigaplay for PC {}: sign-ins in Gigaplay's Chrome (cookie names only)\n\n{}\n", crate::VERSION, lines.join("\n"))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn cookie(name: &str, domain: &str, expires: f64) -> Cookie {
        Cookie { name: name.into(), domain: domain.into(), path: "/".into(), expires: Some(expires), session: false, size: Some(name.len() + 40) }
    }

    const NOW: f64 = 1_800_000_000.0;

    #[test]
    fn signed_in_by_a_live_sign_in_cookie_on_its_own_domains() {
        let spotify = SERVICES.iter().find(|s| s.id == "spotify").unwrap();
        assert_eq!(state(spotify, &[cookie("sp_dc", ".spotify.com", NOW + 3600.0)], NOW), State::In);
        assert_eq!(state(spotify, &[cookie("sp_dc", "open.spotify.com", NOW + 3600.0)], NOW), State::In);
        assert_eq!(state(spotify, &[cookie("sp_t", ".spotify.com", NOW + 3600.0)], NOW), State::Out, "a visitor's cookie");
        assert_eq!(state(spotify, &[cookie("sp_dc", ".spotify.com", NOW - 1.0)], NOW), State::Out, "expired");
        assert_eq!(state(spotify, &[Cookie { size: Some(5), ..cookie("sp_dc", ".spotify.com", NOW + 3600.0) }], NOW), State::Out, "emptied");
        assert_eq!(state(spotify, &[cookie("sp_dc", ".notspotify.com", NOW + 3600.0)], NOW), State::Out, "another site's");
        assert_eq!(state(spotify, &[cookie("sp_dc", "spotify.com.evil.example", NOW + 3600.0)], NOW), State::Out);
        assert_eq!(state(spotify, &[Cookie { session: true, ..cookie("sp_dc", ".spotify.com", -1.0) }], NOW), State::In);
        assert_eq!(state(spotify, &[], NOW), State::Out);
        let never: Cookies =
            serde_json::from_str(r#"{"cookies":[{"name":"sp_dc","value":"v","domain":".spotify.com","path":"/","expires":null,"size":6}]}"#).unwrap();
        assert_eq!(state(spotify, &never.cookies, NOW), State::In, "an expiry past what JSON holds");
        let netflix = &SERVICES[0];
        assert_eq!(state(netflix, &[cookie("NetflixId", ".netflix.com", NOW + 3600.0)], NOW), State::Hidden, "visitors have its ID cookies too");
        assert_eq!(state(netflix, &[], NOW), State::Hidden);
    }

    #[test]
    fn the_table_is_the_cars_catalog() {
        let ids: Vec<&str> = SERVICES.iter().map(|s| s.id).collect();
        let catalog: Vec<&str> = crate::bridge::CATALOG.iter().map(|(id, ..)| *id).collect();
        assert_eq!(ids, catalog);
        assert!(SERVICES.iter().all(|s| !s.domains.is_empty() && s.domains.iter().all(|d| !d.starts_with('.') && d.contains('.'))));
    }

    #[test]
    fn signing_out_reaches_every_site_of_the_service() {
        let prime = SERVICES.iter().find(|s| s.id == "primevideo").unwrap();
        let found = [cookie("at-main", ".amazon.com", NOW), cookie("csm-hit", "www.amazon.com", NOW), cookie("x", "na.primevideo.com", NOW)];
        let refs: Vec<&Cookie> = found.iter().collect();
        assert_eq!(
            origins(prime, &refs),
            ["https://amazon.com", "https://na.primevideo.com", "https://primevideo.com", "https://www.amazon.com", "https://www.primevideo.com"]
        );
    }

    #[test]
    fn sign_out_deletes_each_cookie_and_clears_each_site() {
        let netflix = &SERVICES[0];
        let replies = [
            r#"{"id":1,"result":{"cookies":[{"name":"NetflixId","value":"v","domain":".netflix.com","path":"/","expires":1900000000,"session":false},{"name":"SID","value":"v","domain":".google.com","path":"/","expires":1900000000}]}}"#,
            r#"{"id":2,"result":{"targetId":"T1"}}"#,
            r#"{"id":3,"result":{"sessionId":"S1"}}"#,
            r#"{"id":4,"sessionId":"S1","result":{}}"#,
            r#"{"id":5,"result":{}}"#,
            r#"{"id":6,"result":{}}"#,
        ];
        let from: Vec<u8> = replies.iter().flat_map(|r| r.bytes().chain([0])).collect();
        let mut sent = Vec::new();
        leave(&mut Devtools::new(from.as_slice(), &mut sent), netflix).unwrap();
        let calls: Vec<Value> = sent.split(|b| *b == 0).filter(|m| !m.is_empty()).map(|m| serde_json::from_slice(m).unwrap()).collect();
        let methods: Vec<&str> = calls.iter().map(|c| c["method"].as_str().unwrap()).collect();
        assert_eq!(
            methods,
            [
                "Storage.getCookies",
                "Target.createTarget",
                "Target.attachToTarget",
                "Network.deleteCookies",
                "Storage.clearDataForOrigin",
                "Storage.clearDataForOrigin"
            ]
        );
        assert_eq!(calls[3]["params"], json!({ "name": "NetflixId", "domain": ".netflix.com", "path": "/" }), "only Netflix's");
        assert_eq!(calls[3]["sessionId"], "S1");
        assert_eq!(calls[4]["params"], json!({ "origin": "https://netflix.com", "storageTypes": "all" }));
        assert_eq!(calls[5]["params"]["origin"], "https://www.netflix.com");
    }

    #[test]
    fn the_page_hears_each_state() {
        let known = Known { states: vec![("twitch", State::In), ("peacock", State::Out)], at: None, working: true, leaving: vec!["spotify"] };
        let said = message(&known);
        assert_eq!(said["kind"], "services");
        assert_eq!(said["services"][10], json!({ "id": "twitch", "state": "in" }));
        assert_eq!(said["services"][1], json!({ "id": "youtubetv", "state": "checking" }), "not known yet, being checked");
        assert_eq!(said["services"][6], json!({ "id": "peacock", "state": "out" }));
        assert_eq!(said["services"][11], json!({ "id": "spotify", "state": "checking" }), "being signed out");
        let hidden = |said: &Value| -> Vec<String> {
            said["services"].as_array().unwrap().iter().filter(|s| s["state"] == "hidden").map(|s| s["id"].as_str().unwrap().to_string()).collect()
        };
        assert_eq!(hidden(&said), ["netflix", "disneyplus", "hbomax", "paramountplus"], "nothing to check, so never checking");
        let idle = Known { working: false, leaving: Vec::new(), ..known };
        assert_eq!(message(&idle)["services"][1]["state"], "unknown", "no check has answered");
        assert_eq!(message(&idle)["services"][10]["state"], "in", "a failed check leaves the last known");
        assert_eq!(hidden(&message(&idle)), hidden(&said), "a failed check isn't theirs");
    }

    #[test]
    fn the_report_names_cookies_never_values() {
        let found = [cookie("sp_dc", ".spotify.com", NOW + 1.0), cookie("sp_t", ".spotify.com", NOW + 1.0), cookie("sp_t", "open.spotify.com", NOW + 1.0)];
        let text = report(&found, NOW);
        assert!(text.contains("spotify: in\n  sp_dc, sp_t\n"), "{text}");
        assert!(text.contains("peacock: out\n  no cookies"), "{text}");
        assert!(text.contains("netflix: hidden\n  no cookies"), "{text}");
    }
}
