use serde::Deserialize;
use serde_json::{Value, json};

use crate::{
    app::{Act, Seen, Sign, Tone},
    local::{Ask, Stream},
};

/// The ids and their order are the car's. From `MORE` on they are its More apps.
pub const CATALOG: [(&str, &str, &str); 22] = [
    ("netflix", "Netflix", "https://www.netflix.com/browse"),
    ("youtubetv", "YouTube TV", "https://tv.youtube.com/"),
    ("hulu", "Hulu", "https://www.hulu.com/"),
    ("disneyplus", "Disney+", "https://www.disneyplus.com/"),
    ("hbomax", "HBO Max", "https://play.hbomax.com/"),
    ("primevideo", "Prime Video", "https://www.primevideo.com/"),
    ("peacock", "Peacock", "https://www.peacocktv.com/"),
    ("paramountplus", "Paramount+", "https://www.paramountplus.com/"),
    ("crunchyroll", "Crunchyroll", "https://www.crunchyroll.com/"),
    ("appletv", "Apple TV", "https://tv.apple.com/"),
    ("twitch", "Twitch", "https://www.twitch.tv/"),
    ("spotify", "Spotify", "https://open.spotify.com/"),
    ("tubi", "Tubi", "https://tubitv.com/"),
    ("plutotv", "Pluto TV", "https://pluto.tv/"),
    ("espn", "ESPN", "https://www.espn.com/watch/"),
    ("sling", "Sling TV", "https://watch.sling.com/"),
    ("fubo", "Fubo", "https://www.fubo.tv/"),
    ("instagram", "Instagram", "https://www.instagram.com/"),
    ("tiktok", "TikTok", "https://www.tiktok.com/"),
    ("x", "X", "https://x.com/"),
    ("reddit", "Reddit", "https://www.reddit.com/"),
    ("facebook", "Facebook", "https://www.facebook.com/"),
];
const MORE: usize = 12;

const MOVED: [(&str, &str); 1] = [("primevideo", "https://www.amazon.com/gp/video/storefront")];

pub fn site(id: &str) -> Option<&'static str> {
    CATALOG.iter().find(|(each, ..)| *each == id).map(|(.., url)| *url)
}

pub fn apps() -> Vec<Value> {
    CATALOG.iter().enumerate().map(|(i, (id, name, _))| json!({ "id": id, "name": name, "more": i >= MORE })).collect()
}

pub fn app_of(url: &str) -> &'static str {
    let asked = host(url);
    let on = |site: &str| {
        let site = host(site);
        asked == site || site.strip_prefix("www.").is_some_and(|domain| asked == domain || asked.strip_suffix(domain).is_some_and(|sub| sub.ends_with('.')))
    };
    CATALOG.iter().find(|(.., site)| on(site)).map(|(id, ..)| *id).or_else(|| MOVED.iter().find(|(_, site)| on(site)).map(|(id, _)| *id)).unwrap_or("other")
}

fn host(url: &str) -> String {
    let authority = url.strip_prefix("https://").unwrap_or_default().split(['/', '?', '#']).next().unwrap_or_default();
    let host = authority.rsplit('@').next().unwrap_or_default();
    host.split(':').next().unwrap_or_default().to_ascii_lowercase()
}

pub fn may_open(url: &str) -> bool {
    const ALLOWED: [&str; 3] = ["https://gigaplay.app/", "https://www.google.com/chrome/", crate::loader::DOWNLOAD];
    ALLOWED.iter().any(|allowed| url == *allowed || (url.starts_with(allowed) && allowed.ends_with('/') && !url.contains(char::is_whitespace)))
}

#[derive(Deserialize, Debug, PartialEq, Eq, Clone, Copy)]
#[serde(rename_all = "snake_case")]
pub enum PageAsk {
    End,
    Off,
    On,
    AwakeOn,
    AwakeOff,
    UpdatesOn,
    UpdatesOff,
    InstallUpdate,
}

impl PageAsk {
    pub fn ask(self) -> Ask {
        match self {
            PageAsk::End => Ask::End,
            PageAsk::Off => Ask::Off,
            PageAsk::On => Ask::On,
            PageAsk::AwakeOn => Ask::AwakeOn,
            PageAsk::AwakeOff => Ask::AwakeOff,
            PageAsk::UpdatesOn => Ask::UpdatesOn,
            PageAsk::UpdatesOff => Ask::UpdatesOff,
            PageAsk::InstallUpdate => Ask::InstallUpdate,
        }
    }
}

#[derive(Deserialize, Debug, PartialEq, Eq, Clone, Copy)]
#[serde(rename_all = "snake_case")]
pub enum WindowAct {
    Minimize,
    Maximize,
    Close,
    Caption,
}

#[derive(Deserialize, Debug, PartialEq)]
#[serde(tag = "do", rename_all = "snake_case")]
pub enum FromPage {
    Ready,
    Ask { ask: PageAsk },
    Window { act: WindowAct, max: Option<crate::frame::Rect> },
    Code,
    Copy { text: String },
    UnlinkAll,
    Cars,
    Unlink { id: String },
    Pin { pin: String, old: Option<String> },
    NoPin { old: String },
    ForgotPin,
    PinOffered,
    Games,
    Services,
    Chrome,
    SignIn { app: String },
    SignOut { app: String },
    StartWithWindows { on: bool },
    OpenLogs,
    Licenses,
    Repair,
    Open { url: String },
    Start,
    Close,
}

pub fn parse(text: &str) -> Option<FromPage> {
    (text.len() <= 4096).then(|| serde_json::from_str(text).ok()).flatten()
}

fn pill(sign: Sign) -> (&'static str, &'static str) {
    match sign {
        Sign::Checking => ("checking", "Checking"),
        Sign::Ready => ("ready", "Ready"),
        Sign::Playing | Sign::Left | Sign::Busy => ("streaming", "Streaming"),
        Sign::Off => ("off", "Off"),
        Sign::Offline => ("connecting", "Connecting"),
        Sign::Broken => ("repair", "Needs repair"),
    }
}

fn tone(tone: Tone) -> &'static str {
    match tone {
        Tone::Good => "good",
        Tone::Busy => "busy",
        Tone::Attention => "attention",
        Tone::Quiet => "quiet",
    }
}

fn ask_name(ask: Ask) -> Value {
    serde_json::to_value(ask).unwrap_or(Value::Null)
}

pub fn status(seen: &Seen) -> Value {
    let view = crate::app::view(seen);
    let answer = match seen {
        Seen::Answer(status) => Some(status),
        _ => None,
    };
    let (state, pill) = pill(view.sign);
    let stream = answer.map(|s| match s.stream {
        Stream::Playing => "playing",
        Stream::Left => "left",
        Stream::Closing => "closing",
        Stream::None | Stream::Unknown => "none",
    });
    json!({
        "kind": "status",
        "service": match seen { Seen::Waiting => "waiting", Seen::Silent => "silent", Seen::Answer(_) => "answer" },
        "state": state,
        "pill": pill,
        "title": view.title,
        "text": view.text,
        "main": view.main.map(|(act, label)| json!({ "do": match act { Act::Ask(ask) => ask_name(ask), Act::Repair => json!("repair") }, "label": label })),
        "switch": view.switch.map(|(ask, label)| json!({ "do": ask_name(ask), "label": label })),
        "rows": view.rows.iter().map(|row| json!({ "name": row.name, "value": row.value, "tone": tone(row.tone) })).collect::<Vec<_>>(),
        "awake": answer.filter(|s| s.set_up).map(|s| s.awake),
        "auto_update": answer.map(|s| s.auto_update),
        "pin": answer.map(|s| s.pin),
        "offer_pin": answer.is_some_and(|s| s.offer_pin),
        "online": answer.is_some_and(|s| s.online),
        "stream": stream,
        "playing": answer.and_then(|s| s.playing.clone()),
        "car_app": answer.is_some_and(|s| s.site),
        "update": answer.and_then(|s| s.update.clone()),
    })
}

pub fn games(list: &[Value]) -> Value {
    let shown: Vec<Value> = list
        .iter()
        .filter(|game| !matches!(game.get("kind").and_then(Value::as_str), Some("app" | "desktop")))
        .filter_map(|game| {
            let name = [game.get("label"), game.get("name")].into_iter().flatten().filter_map(Value::as_str).find(|n| !n.trim().is_empty())?;
            let art = game.get("art").and_then(Value::as_str).filter(|art| art.starts_with("https://"));
            let app = game.get("name").and_then(Value::as_str).unwrap_or(name);
            Some(json!({ "app": app, "name": name.trim(), "art": art, "kind": game.get("kind").and_then(Value::as_str).unwrap_or("other") }))
        })
        .collect();
    json!({ "kind": "games", "games": shown })
}

const OFFLINE: &str = "Couldn’t reach Gigaplay. Check this PC’s internet and try again.";
const STOPPED: &str = "Gigaplay’s service isn’t running. Repair starts it again.";

pub fn cars(answer: anyhow::Result<crate::local::Status>) -> Value {
    match answer {
        Ok(status) if too_old(&status) => json!({ "kind": "cars", "cars": null }),
        Ok(crate::local::Status { cars: Some(cars), .. }) => json!({ "kind": "cars", "cars": cars }),
        Ok(crate::local::Status { error: Some(_), .. }) => json!({ "kind": "cars", "cars": null, "error": OFFLINE }),
        Ok(_) => json!({ "kind": "cars", "cars": null }),
        Err(_) => json!({ "kind": "cars", "cars": null, "error": STOPPED }),
    }
}

pub fn unlinked(answer: anyhow::Result<crate::local::Status>) -> (bool, String) {
    match answer {
        Ok(status) => match status.unlinked {
            Some(0) => (true, "No cars were linked to this PC.".to_string()),
            Some(1) => (true, "1 car unlinked. It needs a new code to connect again.".to_string()),
            Some(n) => (true, format!("{n} cars unlinked. Each needs a new code to connect again.")),
            None if status.error.as_deref().is_some_and(|e| e.starts_with("unreadable question")) => {
                (false, "Gigaplay’s service is still the earlier version. Try again in a minute, or restart the PC.".to_string())
            }
            None => (false, OFFLINE.to_string()),
        },
        Err(_) => (false, STOPPED.to_string()),
    }
}

pub fn too_old(status: &crate::local::Status) -> bool {
    status.error.as_deref().is_some_and(|e| e.starts_with("unreadable question"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::local::{Part, Status};

    #[test]
    fn requests_from_the_page() {
        assert_eq!(parse(r#"{"do":"ready"}"#), Some(FromPage::Ready));
        assert_eq!(parse(r#"{"do":"ask","ask":"awake_on"}"#), Some(FromPage::Ask { ask: PageAsk::AwakeOn }));
        assert_eq!(parse(r#"{"do":"sign_in","app":"netflix"}"#), Some(FromPage::SignIn { app: "netflix".into() }));
        assert_eq!(parse(r#"{"do":"start_with_windows","on":false}"#), Some(FromPage::StartWithWindows { on: false }));
        assert_eq!(parse(r#"{"do":"copy","text":"482913"}"#), Some(FromPage::Copy { text: "482913".into() }));
        assert_eq!(parse(r#"{"do":"open","url":"https://gigaplay.app/"}"#), Some(FromPage::Open { url: "https://gigaplay.app/".into() }));
        assert_eq!(parse(r#"{"do":"window","act":"maximize"}"#), Some(FromPage::Window { act: WindowAct::Maximize, max: None }));
        assert_eq!(
            parse(r#"{"do":"window","act":"caption","max":{"x":812,"y":0,"w":46,"h":32.5}}"#),
            Some(FromPage::Window { act: WindowAct::Caption, max: Some(crate::frame::Rect { x: 812.0, y: 0.0, w: 46.0, h: 32.5 }) })
        );
        assert_eq!(parse(r#"{"do":"window","act":"caption","max":null}"#), Some(FromPage::Window { act: WindowAct::Caption, max: None }));
        assert_eq!(parse(r#"{"do":"services"}"#), Some(FromPage::Services));
        assert_eq!(parse(r#"{"do":"chrome"}"#), Some(FromPage::Chrome));
        assert_eq!(parse(r#"{"do":"sign_out","app":"peacock"}"#), Some(FromPage::SignOut { app: "peacock".into() }));
        assert_eq!(parse(r#"{"do":"cars"}"#), Some(FromPage::Cars));
        assert_eq!(parse(r#"{"do":"unlink","id":"0d52521379b0eeea"}"#), Some(FromPage::Unlink { id: "0d52521379b0eeea".into() }));
        assert_eq!(parse(r#"{"do":"pin","pin":"2468"}"#), Some(FromPage::Pin { pin: "2468".into(), old: None }));
        assert_eq!(parse(r#"{"do":"pin","pin":"2468","old":"1357"}"#), Some(FromPage::Pin { pin: "2468".into(), old: Some("1357".into()) }));
        assert_eq!(parse(r#"{"do":"no_pin","old":"1357"}"#), Some(FromPage::NoPin { old: "1357".into() }));
        assert_eq!(parse(r#"{"do":"forgot_pin"}"#), Some(FromPage::ForgotPin));
        assert_eq!(parse(r#"{"do":"pin_offered"}"#), Some(FromPage::PinOffered));
        for bad in [
            r#"{"do":"ask","ask":"code"}"#,
            r#"{"do":"ask","ask":"unlink_all"}"#,
            r#"{"do":"format_disk"}"#,
            "not json",
            r#"{"ask":"end"}"#,
            "",
            r#"{"do":"window","act":"fullscreen"}"#,
            r#"{"do":"window","act":"caption","max":{"x":"812"}}"#,
            r#"{"do":"unlink"}"#,
            r#"{"do":"no_pin"}"#,
        ] {
            assert_eq!(parse(bad), None, "{bad}");
        }
        assert_eq!(parse(&format!(r#"{{"do":"copy","text":"{}"}}"#, "x".repeat(5000))), None, "too long");
    }

    #[test]
    fn page_switches_are_the_services_questions() {
        assert_eq!(PageAsk::End.ask(), Ask::End);
        assert_eq!(PageAsk::AwakeOff.ask(), Ask::AwakeOff);
        assert_eq!(PageAsk::UpdatesOn.ask(), Ask::UpdatesOn);
        assert_eq!(PageAsk::InstallUpdate.ask(), Ask::InstallUpdate);
    }

    fn ready() -> Status {
        Status { v: "0.2.48".into(), set_up: true, online: true, sunshine: Part::Running, controller_driver: Part::Running, awake: true, ..Default::default() }
    }

    #[test]
    fn home_says_each_state() {
        let home = status(&Seen::Answer(Box::new(ready())));
        assert_eq!((home["state"].as_str(), home["pill"].as_str()), (Some("ready"), Some("Ready")));
        assert_eq!(home["switch"], json!({ "do": "off", "label": "Turn off" }));
        assert_eq!(home["main"], Value::Null);
        assert_eq!(home["awake"], true);
        assert_eq!(home["offer_pin"], false);
        assert_eq!(status(&Seen::Answer(Box::new(Status { offer_pin: true, ..ready() })))["offer_pin"], true);
        assert_eq!(home["rows"][0], json!({ "name": "Gigaplay’s server", "value": "Connected", "tone": "good" }));

        let playing = status(&Seen::Answer(Box::new(Status { stream: Stream::Playing, playing: Some("Cyberpunk 2077".into()), ..ready() })));
        assert_eq!(
            (playing["pill"].as_str(), playing["stream"].as_str(), playing["playing"].as_str()),
            (Some("Streaming"), Some("playing"), Some("Cyberpunk 2077"))
        );
        assert_eq!(playing["main"], json!({ "do": "end", "label": "End stream" }));
        assert_eq!(playing["car_app"], false, "a game leaves Chrome free for a sign-in");
        let app = Status { stream: Stream::Left, playing: Some("Netflix".into()), site: true, ..ready() };
        assert_eq!(status(&Seen::Answer(Box::new(app)))["car_app"], true);

        let off = status(&Seen::Answer(Box::new(Status { off: true, ..ready() })));
        assert_eq!((off["pill"].as_str(), &off["main"]), (Some("Off"), &json!({ "do": "on", "label": "Turn on" })));

        let silent = status(&Seen::Silent);
        assert_eq!((silent["pill"].as_str(), silent["service"].as_str()), (Some("Needs repair"), Some("silent")));
        assert_eq!(silent["main"], json!({ "do": "repair", "label": "Repair" }));
        assert_eq!(silent["awake"], Value::Null, "unknown, so no switch");

        let new = status(&Seen::Answer(Box::new(Status { set_up: false, ..ready() })));
        assert_eq!(new["awake"], Value::Null, "not set up: no switch");
        assert_eq!(status(&Seen::Answer(Box::new(Status { online: false, ..ready() })))["pill"], "Connecting");
        assert_eq!(status(&Seen::Waiting)["pill"], "Checking");
        assert_eq!(status(&Seen::Answer(Box::new(Status { update: Some("0.2.49".into()), ..ready() })))["update"], "0.2.49");
    }

    #[test]
    fn games_as_the_car_shows_its_library() {
        let list: Vec<Value> = serde_json::from_str(
            r#"[{"name":"Steam Big Picture","label":"Steam","kind":"steam"},
                {"name":"Desktop","label":"Desktop","kind":"desktop"},
                {"name":"Netflix","label":"Netflix","kind":"app"},
                {"name":"Hades II (Steam)","label":"Hades II","kind":"steam-game","art":"https://cdn.akamai.steamstatic.com/steam/apps/1145350/hero.jpg"},
                {"name":"Odd","label":" ","kind":"other","art":"file:///C:/x.png"},
                {"label":"","kind":"epic"}]"#,
        )
        .unwrap();
        let shown = games(&list);
        let names: Vec<&str> = shown["games"].as_array().unwrap().iter().map(|g| g["name"].as_str().unwrap()).collect();
        assert_eq!(names, ["Steam", "Hades II", "Odd"]);
        assert_eq!(shown["games"][1]["app"], "Hades II (Steam)", "Sunshine's name, to match what plays");
        assert_eq!(shown["games"][1]["art"], "https://cdn.akamai.steamstatic.com/steam/apps/1145350/hero.jpg");
        assert_eq!(shown["games"][2]["art"], Value::Null, "only https pictures");
        assert_eq!(games(&[])["games"], json!([]));
    }

    #[test]
    fn the_catalog_is_the_cars() {
        let ids: Vec<&str> = CATALOG.iter().map(|(id, ..)| *id).collect();
        assert_eq!(
            ids,
            [
                "netflix",
                "youtubetv",
                "hulu",
                "disneyplus",
                "hbomax",
                "primevideo",
                "peacock",
                "paramountplus",
                "crunchyroll",
                "appletv",
                "twitch",
                "spotify",
                "tubi",
                "plutotv",
                "espn",
                "sling",
                "fubo",
                "instagram",
                "tiktok",
                "x",
                "reddit",
                "facebook"
            ]
        );
        let apps = apps();
        assert_eq!(apps[11], json!({ "id": "spotify", "name": "Spotify", "more": false }));
        assert_eq!(apps[12], json!({ "id": "tubi", "name": "Tubi", "more": true }));
        assert!(CATALOG.iter().all(|(.., url)| url.starts_with("https://") && !url.contains(' ')));
        assert_eq!(site("peacock"), Some("https://www.peacocktv.com/"));
        assert_eq!(site("https://evil.example/"), None);
    }

    #[test]
    fn the_app_is_the_catalogs_by_its_host() {
        for (url, app) in [
            ("https://www.netflix.com/browse", "netflix"),
            ("https://netflix.com/watch/1", "netflix"),
            ("https://WWW.PEACOCKTV.COM:443/", "peacock"),
            ("https://www.primevideo.com/", "primevideo"),
            ("https://www.primevideo.com/detail/0ABC/ref=atv_hm", "primevideo"),
            ("https://www.amazon.com/gp/video/storefront", "primevideo"),
            ("https://tv.youtube.com/", "youtubetv"),
            ("https://play.hbomax.com/", "hbomax"),
            ("https://x.com/", "x"),
            ("https://www.espn.com/watch/", "espn"),
            ("https://pluto.tv/live-tv", "plutotv"),
            ("https://netflix.com.x.com.evil.example/", "other"),
            ("https://evilx.com/", "other"),
            ("https://www.youtube.com/", "other"),
            ("https://evilnetflix.com/", "other"),
            ("https://www.netflix.com.evil.example/", "other"),
            ("https://www.netflix.com@evil.example/", "other"),
            ("https://example.com/?u=https://www.netflix.com/", "other"),
        ] {
            assert_eq!(app_of(url), app, "{url}");
        }
    }

    #[test]
    fn only_known_pages_open_in_the_browser() {
        for good in ["https://gigaplay.app/", "https://gigaplay.app/pc", "https://www.google.com/chrome/", crate::loader::DOWNLOAD] {
            assert!(may_open(good), "{good}");
        }
        for bad in [
            "https://gigaplay.app.evil.example/",
            "http://gigaplay.app/",
            "file:///C:/Windows",
            "https://example.com/",
            "https://gigaplay.app/ x",
            "javascript:alert(1)",
        ] {
            assert!(!may_open(bad), "{bad}");
        }
    }

    #[test]
    fn the_linked_cars_or_why_not() {
        use crate::local::Car;
        let car = Car { id: "0d52521379b0eeea".into(), label: Some("Tesla".into()), linked: Some("2026-12-15T02:00:00.000Z".into()), used: None };
        let listed = cars(Ok(Status { cars: Some(vec![car]), ..Default::default() }));
        assert_eq!(
            listed,
            json!({ "kind": "cars", "cars": [{ "id": "0d52521379b0eeea", "label": "Tesla", "linked": "2026-12-15T02:00:00.000Z", "used": null }] })
        );
        assert_eq!(cars(Ok(Status::default())), json!({ "kind": "cars", "cars": null }), "a media server too old to say");
        assert_eq!(cars(Ok(Status { error: Some("unreadable question: x".into()), ..Default::default() })), json!({ "kind": "cars", "cars": null }));
        assert_eq!(cars(Ok(Status { error: Some("offline".into()), ..Default::default() }))["error"], OFFLINE);
        assert_eq!(cars(Err(anyhow::anyhow!("no pipe")))["error"], STOPPED);
    }

    #[test]
    fn unlinking_says_what_happened() {
        let with = |n| Ok(Status { unlinked: Some(n), ..Default::default() });
        assert_eq!(unlinked(with(0)), (true, "No cars were linked to this PC.".into()));
        assert_eq!(unlinked(with(3)).1, "3 cars unlinked. Each needs a new code to connect again.");
        assert!(!unlinked(Ok(Status::default())).0);
        assert!(unlinked(Ok(Status { error: Some("unreadable question: x".into()), ..Default::default() })).1.contains("earlier version"));
        assert!(!unlinked(Err(anyhow::anyhow!("no pipe"))).0);
    }
}
