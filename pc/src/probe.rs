//! What a site the car opens offers a player of our own, measured while the car watches it: the
//! page's videos, how a video's length reads (its own `duration`, its seekable range, the player's
//! slider, its time labels), whether its clock moves, whether it is protected, its size, decoder
//! and key system as Chrome's Media domain reports them, Media Session, text tracks, captions
//! boxes, skip and next buttons. Through the DevTools pipe `open-app` holds (`crate::chrome`).
//!
//! Only read: `probe.js` runs in a world of its own that the page's scripts can't see, so
//! `Runtime.enable` is never called; nothing is clicked, filled or hidden. What it finds goes to
//! the service's log (`crate::local`) as fixed words and numbers under the app's catalog id: never
//! a title, an address or other text of the page. A line when something new is found, at most
//! every 10 s, and one when Chrome closes. `crate::page`, which holds the pipe for the car's
//! player, looks every `EVERY` and hands it what Chrome says.

use std::{
    collections::HashSet,
    io::Write,
    time::{Duration, Instant},
};

use anyhow::{Context, Result, bail};
use serde::Deserialize;
use serde_json::{Value, json};

use crate::devtools::Live;

const SCRIPT: &str = include_str!("probe.js");
pub const EVERY: Duration = Duration::from_secs(2);
const TELL_EVERY: Duration = Duration::from_secs(10);
pub const PAGE_WITHIN: Duration = Duration::from_secs(30);
/// Frames of other sites looked at, at most: a page's ads are frames too.
const FRAMES: usize = 12;
/// The length ladder's rungs, in order (`Found::length`).
const RUNGS: [&str; 4] = ["element", "seekable", "bar", "label"];

/// Chrome started without the pipe, as it did before it had one.
pub fn unpiped(url: &str, err: &anyhow::Error) {
    off(app_of(url), "start", err);
}

pub fn off(app: &str, why: &str, err: &anyhow::Error) {
    tracing::warn!("Chrome without its DevTools pipe: {err:#}");
    tell(&format!("app={app} pipe=off why={why}"));
}

pub fn tell(found: &str) {
    if let Err(err) = crate::local::measured(found) {
        tracing::info!("measured {found} ({err:#})");
    }
}

/// The car's catalog id of the site `open-app` opened, by its address's host; "other" for any
/// other site.
pub fn app_of(url: &str) -> &'static str {
    let asked = host(url);
    let on = |site: &str| {
        let site = host(site);
        asked == site || site.strip_prefix("www.").is_some_and(|domain| asked == domain || asked.strip_suffix(domain).is_some_and(|sub| sub.ends_with('.')))
    };
    crate::bridge::CATALOG
        .iter()
        .find(|(.., site)| on(site))
        .map(|(id, ..)| *id)
        .or_else(|| crate::bridge::MOVED.iter().find(|(_, site)| on(site)).map(|(id, _)| *id))
        .unwrap_or("other")
}

fn host(url: &str) -> String {
    let authority = url.strip_prefix("https://").unwrap_or_default().split(['/', '?', '#']).next().unwrap_or_default();
    let host = authority.rsplit('@').next().unwrap_or_default();
    host.split(':').next().unwrap_or_default().to_ascii_lowercase()
}

struct Frame {
    session: String,
    /// A frame of another site, in a target of its own.
    iframe: bool,
    root: Option<String>,
    /// The playing video's position and length when last looked at.
    last: Option<(Option<f64>, Option<f64>, Instant)>,
}

impl Frame {
    fn new(session: &str, iframe: bool) -> Self {
        Self { session: session.into(), iframe, root: None, last: None }
    }
}

/// One stream's measures: its frames (the page's, then those of other sites in it), and all they
/// showed.
pub struct Measure {
    app: &'static str,
    frames: Vec<Frame>,
    found: Found,
    players: HashSet<String>,
    looks: u32,
    failed: u32,
    told: Found,
    told_at: Instant,
}

impl Measure {
    /// `page`: the page's session (`attach`).
    pub fn new(app: &'static str, page: &str) -> Self {
        Self {
            app,
            frames: vec![Frame::new(page, false)],
            found: Found::default(),
            players: HashSet::new(),
            looks: 0,
            failed: 0,
            told: Found::default(),
            told_at: Instant::now(),
        }
    }

    /// The page again, attached after its session was lost.
    pub fn page(&mut self, page: &str) {
        if self.frames.iter().all(|frame| frame.iframe) {
            self.frames.insert(0, Frame::new(page, false));
        }
    }

    pub fn look<W: Write>(&mut self, chrome: &mut Live<W>, tell: &mut dyn FnMut(&str)) {
        for frame in &mut self.frames {
            self.looks += 1;
            match look(chrome, frame) {
                Ok(seen) => note(frame, &seen, &mut self.found),
                Err(_) => self.failed += 1,
            }
        }
        if self.found != self.told && self.told_at.elapsed() >= TELL_EVERY {
            tell(&self.line(false));
            (self.told, self.told_at) = (self.found.clone(), Instant::now());
        }
    }

    pub fn heard<W: Write>(&mut self, chrome: &mut Live<W>, event: &Value) {
        heard(chrome, &mut self.frames, &mut self.found, &mut self.players, event);
    }

    pub fn line(&self, closed: bool) -> String {
        self.found.line(self.app, self.looks, self.failed, closed)
    }
}

/// The page's target and session, its Media domain on and the frames of other sites in it attached.
pub fn attach<W: Write>(chrome: &mut Live<W>, within: Duration) -> Result<(String, String)> {
    let until = Instant::now() + within;
    let page = loop {
        let targets = chrome.call::<Value>(None, "Target.getTargets", json!({}));
        let pages = targets.iter().flat_map(|targets| targets["targetInfos"].as_array().into_iter().flatten());
        if let Some(page) = pages.filter(|target| target["type"] == "page").find_map(|page| page["targetId"].as_str()) {
            break page.to_string();
        }
        if Instant::now() >= until {
            targets?;
            bail!("no page");
        }
        std::thread::sleep(Duration::from_millis(500));
    };
    let attached: Value = chrome.call(None, "Target.attachToTarget", json!({ "targetId": page, "flatten": true }))?;
    let session = attached["sessionId"].as_str().context("no session")?;
    watch(chrome, session);
    Ok((page, session.to_string()))
}

/// The Media domain's reports, and the frames of other sites inside, each in a session of its own.
fn watch<W: Write>(chrome: &mut Live<W>, session: &str) {
    let _ = chrome.call::<Value>(Some(session), "Media.enable", json!({}));
    let frames_only = json!([{ "type": "iframe" }, { "exclude": true }]);
    let auto = json!({ "autoAttach": true, "waitForDebuggerOnStart": false, "flatten": true, "filter": frames_only });
    let _ = chrome.call::<Value>(Some(session), "Target.setAutoAttach", auto);
}

fn look<W: Write>(chrome: &mut Live<W>, frame: &mut Frame) -> Result<Seen> {
    let session = Some(frame.session.as_str());
    if frame.root.is_none() {
        let tree: Value = chrome.call(session, "Page.getFrameTree", json!({}))?;
        frame.root = tree["frameTree"]["frame"]["id"].as_str().map(str::to_string);
    }
    let world: Value =
        chrome.call(session, "Page.createIsolatedWorld", json!({ "frameId": frame.root, "worldName": "gigaplay" })).inspect_err(|_| frame.root = None)?;
    let probe = json!({ "expression": SCRIPT, "contextId": world["executionContextId"], "returnByValue": true, "silent": true });
    let evaluated: Value = chrome.call(session, "Runtime.evaluate", probe)?;
    if evaluated.get("exceptionDetails").is_some() {
        bail!("the probe failed on this page");
    }
    Ok(serde_json::from_value(evaluated["result"]["value"].clone())?)
}

fn note(frame: &mut Frame, seen: &Seen, found: &mut Found) {
    let now = Instant::now();
    let film = seen.main().filter(|video| !video.paused && !video.muted);
    let moved = match (film, frame.last) {
        (Some(video), Some((t, d, at))) => moved((t, d), video, (now - at).as_secs_f64()),
        _ => false,
    };
    frame.last = film.map(|video| (video.t, video.d, now));
    found.saw(seen, frame.iframe, moved);
}

/// Its own clock went on with the wall's while it played: `currentTime` is its position.
fn moved((t, d): (Option<f64>, Option<f64>), after: &Video, elapsed: f64) -> bool {
    let (Some(before), Some(now)) = (t, after.t) else { return false };
    let same = match (d, after.d) {
        (Some(was), Some(is)) => (was - is).abs() < 1.0,
        (was, is) => was.is_none() && is.is_none(),
    };
    same && elapsed >= 1.0 && (elapsed * 0.5..=elapsed * 2.0).contains(&(now - before))
}

fn heard<W: Write>(chrome: &mut Live<W>, frames: &mut Vec<Frame>, found: &mut Found, players: &mut HashSet<String>, event: &Value) {
    let params = &event["params"];
    match event["method"].as_str().unwrap_or_default() {
        "Target.attachedToTarget" if params["targetInfo"]["type"] == "iframe" && frames.len() < FRAMES => {
            if let Some(session) = params["sessionId"].as_str() {
                watch(chrome, session);
                frames.push(Frame::new(session, true));
            }
        }
        "Target.detachedFromTarget" => frames.retain(|frame| params["sessionId"] != frame.session.as_str()),
        "Media.playerPropertiesChanged" => {
            players.insert(format!("{} {}", event["sessionId"], params["playerId"]));
            found.players = players.len();
            for property in params["properties"].as_array().into_iter().flatten() {
                found.media(property["name"].as_str().unwrap_or_default(), property["value"].as_str().unwrap_or_default());
            }
        }
        "Media.playerErrorsRaised" => {
            for error in params["errors"].as_array().into_iter().flatten() {
                found.errors += 1;
                let kind = word(error["errorType"].as_str().unwrap_or_default());
                found.error.get_or_insert_with(|| format!("{}.{}", if kind.is_empty() { "unknown" } else { &kind }, error["code"].as_i64().unwrap_or(0)));
            }
        }
        _ => {}
    }
}

/// What `probe.js` returns: numbers, true or false, and its own words.
#[derive(Deserialize, Default)]
#[serde(default, rename_all = "camelCase")]
struct Seen {
    vw: f64,
    vh: f64,
    videos: Vec<Video>,
    bar: Option<[f64; 2]>,
    label: bool,
    session: Option<Session>,
    boxes: Vec<String>,
    named: bool,
    skip: Option<String>,
    next: bool,
    skip_known: bool,
    next_known: bool,
}

#[derive(Deserialize, Default)]
#[serde(default)]
struct Video {
    shown: bool,
    w: f64,
    h: f64,
    rw: f64,
    rh: f64,
    muted: bool,
    paused: bool,
    t: Option<f64>,
    d: Option<f64>,
    live: bool,
    seekable: Option<[Option<f64>; 2]>,
    buffered: Option<[Option<f64>; 2]>,
    eme: bool,
    tracks: f64,
    showing: f64,
    #[serde(rename = "where")]
    inside: String,
}

#[derive(Deserialize, Default)]
#[serde(default)]
struct Session {
    metadata: bool,
    title: bool,
    artwork: bool,
    state: String,
}

impl Seen {
    /// The largest unmuted video that could be a player's, else the largest.
    fn main(&self) -> Option<&Video> {
        let mut shown = self.videos.iter().filter(|video| video.candidate());
        shown.clone().find(|video| !video.muted).or_else(|| shown.next())
    }
}

impl Video {
    /// Shown, with a picture, and at least Video Speed Controller's 200×100.
    fn candidate(&self) -> bool {
        self.shown && self.w > 0.0 && self.rw >= 200.0 && self.rh >= 100.0
    }

    /// More than a minute, and not only what is loaded (Disney+'s range ended where its buffer did).
    fn seekable_length(&self) -> bool {
        let Some([Some(start), Some(end)]) = self.seekable else { return false };
        end - start > 60.0 && self.buffered.and_then(|[_, loaded]| loaded).is_none_or(|loaded| (end - loaded).abs() > 1.0)
    }
}

/// Everything one stream's pages showed: each field only grows.
#[derive(Default, Clone, PartialEq, Debug)]
struct Found {
    videos: usize,
    /// A muted video played: a billboard or a trailer.
    preview: bool,
    /// An unmuted video played.
    film: bool,
    /// The film's share of the frame's window, in percent.
    share: u32,
    size: (u32, u32),
    /// Five minutes or more, live, or of no known length.
    long: bool,
    length: [bool; 4],
    moves: bool,
    live: bool,
    eme: bool,
    tracks: u32,
    showing: bool,
    inside: Vec<String>,
    session: Vec<String>,
    captions: Vec<String>,
    skip: Vec<String>,
    next: Vec<String>,
    players: usize,
    cdm: bool,
    keys: Vec<String>,
    hardware: bool,
    decrypting: bool,
    media_size: (u32, u32),
    decoders: Vec<String>,
    platform: bool,
    renderers: Vec<String>,
    errors: u32,
    error: Option<String>,
}

fn add(list: &mut Vec<String>, item: &str) {
    if !item.is_empty() && list.len() < 4 && !list.iter().any(|had| had == item) {
        list.push(item.to_string());
    }
}

/// Chrome's names for its decoders and renderers, as one plain word.
fn word(text: &str) -> String {
    text.chars().filter(char::is_ascii_alphanumeric).take(32).collect()
}

fn area((w, h): (u32, u32)) -> u64 {
    u64::from(w) * u64::from(h)
}

fn key(system: &str) -> &'static str {
    match system {
        s if s.starts_with("com.widevine.") => "widevine",
        s if s.starts_with("com.microsoft.playready") => "playready",
        "org.w3.clearkey" => "clearkey",
        s if s.starts_with("com.apple.fps") => "fairplay",
        _ => "other",
    }
}

impl Found {
    fn saw(&mut self, seen: &Seen, iframe: bool, moved: bool) {
        self.videos = self.videos.max(seen.videos.iter().filter(|video| video.candidate()).count());
        if let Some(session) = &seen.session {
            for (on, name) in [(session.metadata, "metadata"), (session.title, "title"), (session.artwork, "artwork"), (session.state == "playing", "playing")]
            {
                if on {
                    add(&mut self.session, name);
                }
            }
        }
        for box_name in &seen.boxes {
            add(&mut self.captions, &word(box_name));
        }
        if seen.named {
            add(&mut self.captions, "named");
        }
        let skip = match seen.skip.as_deref() {
            Some("intro") => "intro",
            Some("recap") => "recap",
            Some("credits") => "credits",
            _ => "",
        };
        add(&mut self.skip, skip);
        if seen.skip_known {
            add(&mut self.skip, "known");
        }
        if seen.next {
            add(&mut self.next, "name");
        }
        if seen.next_known {
            add(&mut self.next, "known");
        }
        let Some(video) = seen.main().filter(|video| !video.paused) else { return };
        if video.muted {
            self.preview = true;
            return;
        }
        self.film = true;
        let size = (video.w as u32, video.h as u32);
        if area(size) > area(self.size) {
            self.size = size;
        }
        if seen.vw > 0.0 && seen.vh > 0.0 {
            self.share = self.share.max((video.rw * video.rh / (seen.vw * seen.vh) * 100.0).round().min(100.0) as u32);
        }
        self.long |= video.live || video.d.is_none_or(|d| d >= 300.0);
        let read = [video.d.is_some_and(|d| d > 0.0 && d < 86_400.0), video.seekable_length(), seen.bar.is_some_and(|[_, max]| max > 60.0), seen.label];
        for (rung, now) in self.length.iter_mut().zip(read) {
            *rung |= now;
        }
        self.moves |= moved;
        self.live |= video.live;
        self.eme |= video.eme;
        self.tracks = self.tracks.max(video.tracks as u32);
        self.showing |= video.showing > 0.0;
        let inside = match video.inside.as_str() {
            _ if iframe => "iframe",
            "shadow" => "shadow",
            "frame" => "frame",
            _ => "page",
        };
        add(&mut self.inside, inside);
    }

    /// One of a player's properties, as the Media domain sends them: strings as they are, other
    /// values as JSON. Its frame's address and title are among them, and never read.
    fn media(&mut self, name: &str, value: &str) {
        let yes = value == "true";
        match name {
            "kResolution" => {
                let size = value.split_once('x').and_then(|(w, h)| Some((w.trim().parse().ok()?, h.trim().parse().ok()?)));
                if let Some(size) = size
                    && area(size) > area(self.media_size)
                {
                    self.media_size = size;
                }
            }
            "kVideoDecoderName" => add(&mut self.decoders, &word(value)),
            "kIsPlatformVideoDecoder" => self.platform |= yes,
            "kIsCdmAttached" => self.cdm |= yes,
            "kSetCdm" => {
                let config: Value = serde_json::from_str(value).unwrap_or_default();
                if let Some(system) = config["key_system"].as_str() {
                    add(&mut self.keys, key(system));
                }
                self.hardware |= config["use_hw_secure_codecs"] == true;
            }
            "kIsVideoDecryptingDemuxerStream" => self.decrypting |= yes,
            "kRendererName" => add(&mut self.renderers, &word(value)),
            _ => {}
        }
    }

    fn line(&self, app: &str, looks: u32, failed: u32, closed: bool) -> String {
        let flag = u8::from;
        let size = |(w, h): (u32, u32)| if w == 0 { "-".to_string() } else { format!("{w}x{h}") };
        let list = |items: &[String]| if items.is_empty() { "-".to_string() } else { items.join(",") };
        let length: Vec<String> = RUNGS.iter().zip(self.length).filter(|(_, read)| *read).map(|(rung, _)| rung.to_string()).collect();
        format!(
            "app={app} pipe=on looks={looks} failed={failed} videos={} preview={} film={} share={} size={} long={} length={} moves={} live={} eme={} \
             tracks={} showing={} inside={} session={} captions={} skip={} next={} players={} cdm={} key={} hardware={} decrypting={} media={} \
             decoder={} platform={} renderer={} errors={} error={} closed={}",
            self.videos,
            flag(self.preview),
            flag(self.film),
            self.share,
            size(self.size),
            flag(self.long),
            list(&length),
            flag(self.moves),
            flag(self.live),
            flag(self.eme),
            self.tracks,
            flag(self.showing),
            list(&self.inside),
            list(&self.session),
            list(&self.captions),
            list(&self.skip),
            list(&self.next),
            self.players,
            flag(self.cdm),
            list(&self.keys),
            flag(self.hardware),
            flag(self.decrypting),
            size(self.media_size),
            list(&self.decoders),
            flag(self.platform),
            list(&self.renderers),
            self.errors,
            self.error.as_deref().unwrap_or("-"),
            flag(closed),
        )
    }
}

#[cfg(test)]
mod tests {
    use std::io::{BufRead, BufReader, PipeWriter};

    use super::*;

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
            ("https://www.youtube.com/", "other"),
            ("https://evilnetflix.com/", "other"),
            ("https://www.netflix.com.evil.example/", "other"),
            ("https://www.netflix.com@evil.example/", "other"),
            ("https://example.com/?u=https://www.netflix.com/", "other"),
        ] {
            assert_eq!(app_of(url), app, "{url}");
        }
    }

    fn film() -> Value {
        json!({
            "shown": true, "w": 1280, "h": 720, "rw": 1280, "rh": 720, "muted": false, "paused": false, "t": 61.5, "d": 2700.2,
            "live": false, "seekable": [0, 2700.2], "buffered": [0, 95.0], "eme": true, "tracks": 2, "showing": 0, "where": "shadow"
        })
    }

    fn page(videos: Value) -> Seen {
        serde_json::from_value(json!({
            "vw": 1280, "vh": 960, "videos": videos, "bar": [61.5, 2700.2], "label": true,
            "session": { "metadata": true, "title": true, "artwork": false, "state": "playing" },
            "boxes": ["peacock"], "named": true, "skip": "intro", "next": false, "skipKnown": true, "nextKnown": false
        }))
        .unwrap()
    }

    #[test]
    fn the_film_is_the_largest_unmuted_video_and_a_muted_one_a_preview() {
        let billboard = json!({ "shown": true, "w": 1920, "h": 1080, "rw": 1280, "rh": 720, "muted": true, "t": 3.0, "d": 60.0 });
        let tile = json!({ "shown": true, "w": 640, "h": 360, "rw": 180, "rh": 100, "muted": false });
        let hidden = json!({ "shown": false, "w": 1280, "h": 720, "rw": 1280, "rh": 720, "muted": false });

        let mut found = Found::default();
        found.saw(&page(json!([billboard, tile, hidden])), false, false);
        assert!(found.preview && !found.film, "{found:?}");
        assert_eq!(found.videos, 1, "only the billboard could be a player's");

        found.saw(&page(json!([billboard, film()])), false, true);
        assert!(found.film);
        assert_eq!((found.size, found.share, found.long, found.eme, found.moves), ((1280, 720), 75, true, true, true));
        assert_eq!(found.length, [true, true, true, true]);
        assert_eq!((found.tracks, found.showing, found.inside.clone()), (2, false, vec!["shadow".to_string()]));
        assert_eq!(found.session, ["metadata", "title", "playing"]);
        assert_eq!(
            (found.captions.clone(), found.skip.clone(), found.next.clone()),
            (vec!["peacock".into(), "named".into()], vec!["intro".into(), "known".into()], vec![])
        );

        let before = found.clone();
        let mut paused = film();
        paused["paused"] = json!(true);
        paused["w"] = json!(3840);
        found.saw(&page(json!([paused])), true, false);
        assert_eq!(found, before, "a paused video tells nothing new");
    }

    #[test]
    fn a_length_only_its_buffer_reaches_is_no_length() {
        let mut disney = film();
        disney["d"] = Value::Null;
        disney["seekable"] = json!([0, 95.4]);
        let mut found = Found::default();
        found.saw(&page(json!([disney])), true, false);
        assert_eq!(found.length, [false, false, true, true], "{found:?}");
        assert_eq!(found.inside, ["iframe"]);
        assert!(found.long, "no known length");
    }

    #[test]
    fn its_clock_moves_with_the_wall_while_it_plays() {
        let now: Video = serde_json::from_value(film()).unwrap();
        assert!(moved((Some(59.5), Some(2700.2)), &now, 2.0));
        assert!(moved((Some(57.5), Some(2700.2)), &now, 2.0), "at 2x");
        assert!(!moved((Some(61.5), Some(2700.2)), &now, 2.0), "stood still");
        assert!(!moved((Some(59.5), Some(30.0)), &now, 2.0), "another video");
        assert!(!moved((None, None), &now, 2.0));
        assert!(!moved((Some(61.4), Some(2700.2)), &now, 0.1), "too soon to tell");
    }

    #[test]
    fn the_media_domain_tells_size_decoder_and_keys_never_the_frames_address_or_title() {
        let mut found = Found::default();
        for (name, value) in [
            ("kFrameUrl", "https://www.peacocktv.com/watch/playback/vod/secret"),
            ("kFrameTitle", "Secret Film | Peacock"),
            ("kResolution", "640x360"),
            ("kResolution", "1280x720"),
            ("kResolution", "320x180"),
            ("kVideoDecoderName", "DecryptingVideoDecoder"),
            ("kVideoDecoderName", "Vpx Video Decoder/<script>"),
            ("kIsPlatformVideoDecoder", "false"),
            ("kIsCdmAttached", "true"),
            (
                "kSetCdm",
                r#"{"allow_distinctive_identifier":true,"allow_persistent_state":true,"key_system":"com.widevine.alpha","use_hw_secure_codecs":false}"#,
            ),
            ("kIsVideoDecryptingDemuxerStream", "true"),
            ("kRendererName", "RendererImpl"),
        ] {
            found.media(name, value);
        }
        assert_eq!(found.media_size, (1280, 720));
        assert_eq!(found.decoders, ["DecryptingVideoDecoder", "VpxVideoDecoderscript"]);
        assert_eq!((found.cdm, found.decrypting, found.platform, found.hardware), (true, true, false, false));
        assert_eq!(found.keys, ["widevine"]);
        let line = found.line("peacock", 3, 1, false);
        assert!(!line.contains("ecret") && !line.contains("://"), "{line}");
        assert!(line.contains(" cdm=1 key=widevine hardware=0 decrypting=1 media=1280x720 decoder=DecryptingVideoDecoder,VpxVideoDecoderscript "), "{line}");
    }

    #[test]
    fn the_longest_line_is_one_the_service_logs() {
        let chromes = |n| (0..9).map(|i| format!("{i}{}", "A".repeat(60))).take(n).collect::<Vec<_>>();
        let mut found = Found {
            size: (u32::MAX, u32::MAX),
            media_size: (u32::MAX, u32::MAX),
            length: [true; 4],
            error: Some(format!("{}.-2147483648", word(&chromes(1)[0]))),
            ..Found::default()
        };
        let words: [(&mut Vec<String>, Vec<String>); 8] = [
            (&mut found.inside, ["page", "shadow", "frame", "iframe"].map(String::from).to_vec()),
            (&mut found.session, ["metadata", "title", "artwork", "playing"].map(String::from).to_vec()),
            (&mut found.captions, ["netflix", "peacock", "youtube", "named", "disney"].map(String::from).to_vec()),
            (&mut found.skip, ["credits", "intro", "recap", "known"].map(String::from).to_vec()),
            (&mut found.next, ["name", "known"].map(String::from).to_vec()),
            (&mut found.keys, ["playready", "widevine", "clearkey", "fairplay", "other"].map(String::from).to_vec()),
            (&mut found.decoders, chromes(9)),
            (&mut found.renderers, chromes(9)),
        ];
        for (list, items) in words {
            for item in items {
                add(list, &word(&item));
            }
        }
        let line = found.line("paramountplus", u32::MAX, u32::MAX, true);
        assert!(crate::local::plain(&line), "{} chars: {line}", line.len());
        assert!(crate::local::plain(&Found::default().line("other", 0, 0, false)));
    }

    type Answers = Box<dyn Fn(&Value) -> (Value, Vec<Value>) + Send>;

    /// Chrome on the other end of real pipes: each call answered by `answers`, with the events it
    /// gives after the answer; the pipe closed once `evaluations` probes are answered. → every call.
    fn chrome(answers: Answers, evaluations: usize) -> (Live<PipeWriter>, std::thread::JoinHandle<Vec<Value>>) {
        let (from_chrome, mut chrome_writes) = std::io::pipe().unwrap();
        let (chrome_reads, to_chrome) = std::io::pipe().unwrap();
        let calls = std::thread::spawn(move || {
            let (mut calls, mut evaluated, mut from) = (Vec::new(), 0, BufReader::new(chrome_reads));
            while evaluated < evaluations {
                let mut message = Vec::new();
                if from.read_until(0, &mut message).unwrap_or(0) == 0 {
                    break;
                }
                message.pop();
                let call: Value = serde_json::from_slice(&message).unwrap();
                let (result, events) = answers(&call);
                let mut reply = json!({ "id": call["id"], "result": result });
                if let Some(session) = call.get("sessionId") {
                    reply["sessionId"] = session.clone();
                }
                for said in std::iter::once(reply).chain(events) {
                    chrome_writes.write_all(&[serde_json::to_vec(&said).unwrap(), vec![0]].concat()).unwrap();
                }
                evaluated += usize::from(call["method"] == "Runtime.evaluate");
                calls.push(call);
            }
            calls
        });
        (Live::new(from_chrome, to_chrome), calls)
    }

    #[test]
    fn a_stream_is_measured_without_touching_the_page() {
        let seen = json!({
            "vw": 1280, "vh": 960, "videos": [film()], "bar": [61.5, 2700.2], "label": false,
            "session": { "metadata": true, "title": true, "artwork": true, "state": "playing" },
            "boxes": ["peacock"], "named": false, "skip": null, "next": true, "skipKnown": false, "nextKnown": false
        });
        let player = json!({ "method": "Media.playerPropertiesChanged", "sessionId": "S1", "params": { "playerId": "P1", "properties": [
            { "name": "kFrameTitle", "value": "Secret Film" },
            { "name": "kFrameUrl", "value": "https://www.peacocktv.com/watch/secret" },
            { "name": "kResolution", "value": "1280x720" },
            { "name": "kSetCdm", "value": r#"{"key_system":"com.widevine.alpha","use_hw_secure_codecs":false}"# },
            { "name": "kVideoDecoderName", "value": "DecryptingVideoDecoder" }
        ] } });
        let ad_frame = json!({ "method": "Target.attachedToTarget", "sessionId": "S1", "params": {
            "sessionId": "F1", "targetInfo": { "targetId": "F1", "type": "iframe", "url": "https://ads.example/secret" }, "waitingForDebugger": false
        } });
        let error = json!({ "method": "Media.playerErrorsRaised", "sessionId": "F1", "params": { "playerId": "P2", "errors": [
            { "errorType": "PipelineStatus", "code": 3, "stack": [], "cause": [], "data": { "url": "https://ads.example/secret.mp4" } }
        ] } });
        let started = std::sync::atomic::AtomicBool::new(false);
        let answers: Answers = Box::new(move |call| {
            let in_page = call["sessionId"] == "S1";
            match call["method"].as_str().unwrap() {
                "Target.getTargets" if !started.swap(true, std::sync::atomic::Ordering::Relaxed) => (json!({ "targetInfos": [] }), vec![]),
                "Target.getTargets" => {
                    (json!({ "targetInfos": [{ "targetId": "W1", "type": "service_worker" }, { "targetId": "T1", "type": "page" }] }), vec![])
                }
                "Target.attachToTarget" => (json!({ "sessionId": "S1" }), vec![]),
                "Media.enable" if in_page => (json!({}), vec![player.clone()]),
                "Target.setAutoAttach" if in_page => (json!({}), vec![ad_frame.clone()]),
                "Media.enable" => (json!({}), vec![error.clone()]),
                "Page.getFrameTree" => {
                    (json!({ "frameTree": { "frame": { "id": call["sessionId"], "url": "https://www.peacocktv.com/watch/secret" } } }), vec![])
                }
                "Page.createIsolatedWorld" => (json!({ "executionContextId": if in_page { 7 } else { 8 } }), vec![]),
                "Runtime.evaluate" if in_page => (json!({ "result": { "type": "object", "value": seen.clone() } }), vec![]),
                "Runtime.evaluate" => (json!({ "result": { "type": "object", "value": { "vw": 300, "vh": 250, "videos": [] } } }), vec![]),
                _ => (json!({}), vec![]),
            }
        });
        let (mut live, calls) = chrome(answers, 6);
        let mut told = Vec::new();
        crate::page::run(&crate::page::Opened::named("peacock"), &mut live, &crate::page::Car::none(), Duration::from_millis(10), &mut |line| {
            told.push(line.to_string())
        });
        let calls = calls.join().unwrap();

        assert_eq!(told.len(), 2, "{told:?}");
        assert!(told[0].starts_with("app=peacock pipe=on looks=0 failed=0 videos=0 preview=0 film=0 "), "{}", told[0]);
        let last = &told[1];
        for part in [
            " film=1 share=75 size=1280x720 long=1 length=element,seekable,bar moves=0 live=0 eme=1 tracks=2 showing=0 inside=shadow ",
            " session=metadata,title,artwork,playing captions=peacock skip=- next=name players=1 cdm=0 key=widevine hardware=0 ",
            " media=1280x720 decoder=DecryptingVideoDecoder platform=0 renderer=- errors=1 error=PipelineStatus.3 closed=1",
        ] {
            assert!(last.contains(part), "{part} in {last}");
        }
        assert!(!last.contains("ecret") && !last.contains("://") && !last.contains("example"), "{last}");
        assert!(told.iter().all(|line| crate::local::plain(line)));

        let read_only = [
            "Target.getTargets",
            "Target.attachToTarget",
            "Target.setDiscoverTargets",
            "Media.enable",
            "Target.setAutoAttach",
            "Page.getFrameTree",
            "Page.createIsolatedWorld",
            "Runtime.evaluate",
        ];
        assert!(calls.iter().all(|call| read_only.contains(&call["method"].as_str().unwrap())), "{calls:?}");
        let probes: Vec<&Value> = calls.iter().filter(|call| call["method"] == "Runtime.evaluate").collect();
        assert!(probes.iter().any(|call| call["sessionId"] == "F1"), "the frame of another site is looked at in its own session");
        for call in probes {
            let world = if call["sessionId"] == "S1" { 7 } else { 8 };
            assert_eq!(call["params"]["contextId"], world, "in the probe's own world");
            assert_eq!(call["params"]["returnByValue"], true);
            assert!(call["params"].get("userGesture").is_none(), "never as the person");
        }
        let worlds = calls.iter().filter(|call| call["method"] == "Page.createIsolatedWorld");
        assert!(worlds.into_iter().all(|call| call["params"]["frameId"] == call["sessionId"] && call["params"]["worldName"] == "gigaplay"));
        let auto = calls.iter().find(|call| call["method"] == "Target.setAutoAttach").unwrap();
        assert_eq!(auto["params"]["waitForDebuggerOnStart"], false, "frames are never held up");
    }

    #[test]
    fn without_a_page_the_log_says_so_and_chrome_goes_on() {
        let (from_chrome, chrome_writes) = std::io::pipe().unwrap();
        let (_chrome_reads, to_chrome) = std::io::pipe().unwrap();
        drop(chrome_writes);
        let mut told = Vec::new();
        crate::page::run(
            &crate::page::Opened::named("netflix"),
            &mut Live::new(from_chrome, to_chrome),
            &crate::page::Car::none(),
            Duration::from_millis(10),
            &mut |line| told.push(line.to_string()),
        );
        assert_eq!(told, ["app=netflix pipe=off why=page"]);
    }

    const PAGE: &str = r#"<body style="margin:0">
<video id="preview" muted style="width:480px;height:270px"></video>
<iframe src="http://localhost:PORT/frame" style="width:1000px;height:600px;border:0"></iframe>
<div class="player-timedtext"></div>
<div id="host"></div>
<script>
const canvas = Object.assign(document.createElement("canvas"), { width: 640, height: 360 });
const paint = canvas.getContext("2d");
setInterval(() => { paint.fillStyle = "rgb(" + ((Date.now() / 10) & 255) + ",90,160)"; paint.fillRect(0, 0, 640, 360); }, 40);
preview.srcObject = canvas.captureStream(25);
preview.play();
navigator.mediaSession.metadata = new MediaMetadata({ title: "Secret Film" });
navigator.mediaSession.playbackState = "playing";
host.attachShadow({ mode: "open" }).innerHTML = "<button>Next episode</button>";
</script>"#;

    const FRAME: &str = r#"<body style="margin:0">
<video id="film" style="width:960px;height:540px"></video>
<div role="slider" aria-label="Seek" aria-valuenow="10" aria-valuemax="1300" style="width:900px;height:8px"></div>
<span>1:02:03</span>
<button aria-label="Skip Intro">Skip</button>
<script>
const canvas = Object.assign(document.createElement("canvas"), { width: 640, height: 360 });
const paint = canvas.getContext("2d");
setInterval(() => { paint.fillStyle = "rgb(90," + ((Date.now() / 10) & 255) + ",160)"; paint.fillRect(0, 0, 640, 360); }, 40);
film.srcObject = canvas.captureStream(25);
film.play();
</script>"#;

    /// `probe.js` in a real Chrome with a window, on pages served here (the film in a frame of
    /// another site), then closed as `close-app` closes it while the pipe is still held. By hand:
    /// `cargo test probes_pages_in_chrome -- --ignored --nocapture`. (`--do-not-de-elevate`: run
    /// as administrator, Chrome would start itself again unelevated, without the pipe.)
    #[test]
    #[ignore]
    fn probes_pages_in_chrome() {
        use std::io::Read;

        use windows_sys::Win32::UI::WindowsAndMessaging::{PostMessageW, WM_CLOSE};

        let server = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let port = server.local_addr().unwrap().port();
        std::thread::spawn(move || {
            for mut stream in server.incoming().flatten() {
                std::thread::spawn(move || {
                    let mut request = [0; 4096];
                    let read = stream.read(&mut request).unwrap_or(0);
                    let body = if request[..read].starts_with(b"GET /frame ") { FRAME.to_string() } else { PAGE.replace("PORT", &port.to_string()) };
                    let _ = write!(stream, "HTTP/1.1 200 OK\r\nContent-Type: text/html\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}", body.len());
                });
            }
        });
        let profile = std::env::temp_dir().join(format!("gigaplay-probe-{}", std::process::id()));
        let chrome = crate::chrome::find().expect("Chrome");
        let (mut child, from_chrome, to_chrome) = crate::chrome::spawn_piped(&chrome, |reads, writes| {
            let flags = [
                "--no-first-run",
                "--no-default-browser-check",
                "--disable-gpu",
                "--disable-background-networking",
                "--do-not-de-elevate",
                "--window-size=1280,960",
            ];
            let mut args: Vec<String> = flags.map(String::from).to_vec();
            args.extend([
                format!("--user-data-dir={}", profile.display()),
                "--autoplay-policy=no-user-gesture-required".into(),
                "--remote-debugging-pipe".into(),
                format!("--remote-debugging-io-pipes={reads},{writes}"),
                format!("--app=http://127.0.0.1:{port}/"),
            ]);
            args
        })
        .unwrap();
        let mut live = Live::new(from_chrome, to_chrome.try_clone().unwrap());
        let probing = std::thread::spawn(move || {
            let mut told = Vec::new();
            crate::page::run(&crate::page::Opened::named("other"), &mut live, &crate::page::Car::none(), Duration::from_millis(1200), &mut |line| {
                told.push(line.to_string())
            });
            told
        });
        std::thread::sleep(Duration::from_secs(20));
        crate::win::each_window(|window| {
            if crate::win::window_process(window) == child.id() {
                unsafe { PostMessageW(window, WM_CLOSE, 0, 0) };
            }
            true
        });
        let closed = (0..200).any(|_| {
            std::thread::sleep(Duration::from_millis(100));
            child.try_wait().unwrap().is_some()
        });
        let _ = child.kill();
        drop(to_chrome);
        let told = probing.join().unwrap();
        for _ in 0..20 {
            if std::fs::remove_dir_all(&profile).is_ok() {
                break;
            }
            std::thread::sleep(Duration::from_millis(250));
        }
        println!("{}", told.join("\n"));
        assert!(closed, "closed by its window's X, the pipe still held");
        let last = told.last().unwrap();
        for part in [
            " preview=1 film=1 ",
            " length=bar,label moves=1 live=1 eme=0 ",
            " inside=iframe session=metadata,title,playing captions=netflix,named skip=intro next=name ",
            " closed=1",
        ] {
            assert!(last.contains(part), "{part} in {last}");
        }
        assert!(!last.contains("ecret"));
    }
}
