use std::{
    process::Command,
    sync::{Arc, Mutex, mpsc},
    time::Duration,
};

use windows_sys::Win32::System::Registry::{HKEY_CURRENT_USER, HKEY_LOCAL_MACHINE};

use crate::{
    local::{self, Ask, Part, Status, Stream},
    win,
};

#[derive(Clone, PartialEq, Eq, Debug, Default)]
pub enum Seen {
    #[default]
    Waiting,
    Answer(Box<Status>),
    Silent,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Tone {
    Good,
    Busy,
    Attention,
    Quiet,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Act {
    Ask(Ask),
    Repair,
}

#[derive(Clone, PartialEq, Eq, Debug)]
pub struct Row {
    pub name: &'static str,
    pub value: &'static str,
    pub tone: Tone,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Sign {
    Checking,
    Ready,
    Playing,
    Left,
    Busy,
    Off,
    Offline,
    Broken,
}

#[derive(Clone, PartialEq, Eq, Debug)]
pub struct View {
    pub tone: Tone,
    pub sign: Sign,
    pub title: &'static str,
    pub text: String,
    pub main: Option<(Act, &'static str)>,
    pub switch: Option<(Ask, &'static str)>,
    pub rows: Vec<Row>,
    pub tip: &'static str,
}

fn minutes(secs: u64) -> String {
    match secs.div_ceil(60) {
        _ if secs < 60 => "under a minute".to_string(),
        1 => "about a minute".to_string(),
        n => format!("about {n} minutes"),
    }
}

fn rows(s: &Status) -> Vec<Row> {
    let part = |part: Part, missing: Tone| match part {
        Part::Running => ("Running", Tone::Good),
        Part::Stopped => ("Not running", missing),
        Part::Missing => ("Not installed", missing),
        Part::Unknown => ("Unknown", Tone::Quiet),
    };
    let server = if s.online { ("Connected", Tone::Good) } else { ("Connecting…", Tone::Busy) };
    let sunshine = if s.on_demand && s.sunshine == Part::Stopped { ("Starts when you play", Tone::Quiet) } else { part(s.sunshine, Tone::Attention) };
    let driver = part(s.controller_driver, Tone::Busy);
    vec![
        Row { name: "Gigaplay’s server", value: server.0, tone: server.1 },
        Row { name: "Sunshine", value: sunshine.0, tone: sunshine.1 },
        Row { name: "Controller driver", value: driver.0, tone: driver.1 },
    ]
}

/// A view's tone, sign, title, text, main key, switch and tip.
type Words = (Tone, Sign, &'static str, String, Option<(Act, &'static str)>, Option<(Ask, &'static str)>, &'static str);

pub const STOPPED: &str = "Its background service has stopped, so your car can’t reach this PC. Repair starts it again.";

pub fn view(seen: &Seen) -> View {
    let s = match seen {
        Seen::Waiting => {
            return View {
                tone: Tone::Quiet,
                sign: Sign::Checking,
                title: "Gigaplay",
                text: "Checking this PC…".into(),
                main: None,
                switch: None,
                rows: Vec::new(),
                tip: "Gigaplay",
            };
        }
        Seen::Silent => {
            return View {
                tone: Tone::Attention,
                sign: Sign::Broken,
                title: "Gigaplay isn’t running",
                text: STOPPED.into(),
                main: Some((Act::Repair, "Repair")),
                switch: None,
                rows: Vec::new(),
                tip: "Gigaplay isn’t running",
            };
        }
        Seen::Answer(status) => status,
    };
    let off = (Ask::Off, "Turn off");
    let (tone, sign, title, text, main, switch, tip): Words = if !s.set_up {
        (
            Tone::Attention,
            Sign::Broken,
            "This PC isn’t set up yet",
            "Setup didn’t finish linking this PC. Repair picks up where it stopped.".into(),
            Some((Act::Repair, "Finish setup")),
            None,
            "Gigaplay isn’t set up yet",
        )
    } else if s.sunshine == Part::Missing || (s.sunshine == Part::Stopped && !s.on_demand) {
        (
            Tone::Attention,
            Sign::Broken,
            "Sunshine isn’t running",
            "Sunshine is the engine that streams your games. Repair starts it again.".into(),
            Some((Act::Repair, "Repair")),
            None,
            "Gigaplay: Sunshine isn’t running",
        )
    } else if s.stream == Stream::Closing {
        (
            Tone::Busy,
            Sign::Busy,
            "Closing the game…",
            "This PC’s screen goes back to its own size in a moment.".into(),
            None,
            None,
            "Gigaplay: closing the game",
        )
    } else if s.stream == Stream::Playing {
        (
            Tone::Good,
            Sign::Playing,
            "Playing in your car",
            "This PC’s screen is at the car’s size while it plays. Ending it here closes it and puts the screen back.".into(),
            Some((Act::Ask(Ask::End), "End stream")),
            Some(off),
            "Gigaplay: playing in your car",
        )
    } else if s.stream == Stream::Left {
        let when = minutes(s.closes_in.unwrap_or(0));
        (
            Tone::Busy,
            Sign::Left,
            "Your car left a game running",
            format!("It closes by itself in {when}, and this PC’s screen goes back. Play in the car picks it up again until then."),
            Some((Act::Ask(Ask::End), "Close it now")),
            Some(off),
            "Gigaplay: a game is still running",
        )
    } else if s.off {
        (
            Tone::Quiet,
            Sign::Off,
            "Gigaplay is off",
            "Your car can’t start games on this PC until you turn it on.".into(),
            Some((Act::Ask(Ask::On), "Turn on")),
            None,
            "Gigaplay is off",
        )
    } else if !s.online {
        (
            Tone::Busy,
            Sign::Offline,
            "Connecting to Gigaplay…",
            "This PC can’t reach Gigaplay’s server yet. Check its internet connection if this stays.".into(),
            None,
            Some(off),
            "Gigaplay: connecting",
        )
    } else {
        (Tone::Good, Sign::Ready, "Ready for your car", "In the car, open gigaplay.app and tap PC.".into(), None, Some(off), "Gigaplay: ready for your car")
    };
    View { tone, sign, title, text, main, switch, rows: rows(s), tip }
}

pub struct Link {
    seen: Arc<Mutex<Seen>>,
    asks: mpsc::Sender<Ask>,
}

impl Link {
    pub fn start(open: bool, changed: impl Fn(&Seen) + Send + 'static) -> Link {
        let seen = Arc::new(Mutex::new(Seen::Waiting));
        let (asks, asked) = mpsc::channel();
        let theirs = seen.clone();
        std::thread::spawn(move || {
            let born_as = on_disk();
            let mut ask = Ask::Status;
            loop {
                let now = match local::ask(ask) {
                    Ok(status) => Seen::Answer(Box::new(status)),
                    Err(_) => Seen::Silent,
                };
                let view = view(&now);
                crate::tray::tip(view.tip);
                crate::tray::show_off(matches!(&now, Seen::Answer(s) if s.off));
                crate::tray::show_awake(matches!(&now, Seen::Answer(s) if s.awake));
                crate::tray::show_updates(!matches!(&now, Seen::Answer(s) if !s.auto_update));
                if let Seen::Answer(s) = &now {
                    // Updated on disk: restart as the new program once closed. Only if the file changed, or a
                    // service of another version would restart it for ever.
                    if !open && !s.v.is_empty() && s.v != crate::VERSION && on_disk() != born_as {
                        restart();
                    }
                }
                let new = theirs.lock().map(|mut seen| {
                    let new = *seen != now;
                    seen.clone_from(&now);
                    new
                });
                if new.unwrap_or(true) {
                    changed(&now);
                }
                let wait = Duration::from_secs(if open { 1 } else { 10 });
                ask = match asked.recv_timeout(wait) {
                    Ok(ask) => ask,
                    Err(mpsc::RecvTimeoutError::Timeout) => Ask::Status,
                    Err(mpsc::RecvTimeoutError::Disconnected) => return,
                };
            }
        });
        Link { seen, asks }
    }

    pub fn seen(&self) -> Seen {
        self.seen.lock().map(|seen| seen.clone()).unwrap_or_default()
    }

    pub fn ask(&self, ask: Ask) {
        let _ = self.asks.send(ask);
    }
}

/// By name: an update renames the running copy aside.
pub fn installed_program() -> Option<std::path::PathBuf> {
    Some(std::env::current_exe().ok()?.with_file_name(crate::install::EXE))
}

fn on_disk() -> Option<(u64, std::time::SystemTime)> {
    let meta = std::fs::metadata(installed_program()?).ok()?;
    Some((meta.len(), meta.modified().ok()?))
}

fn restart() -> ! {
    crate::tray::remove();
    // The next copy looks for this one's icon window.
    std::thread::sleep(Duration::from_millis(400));
    if let Some(exe) = installed_program() {
        let _ = Command::new(exe).args(["app", "--tray", "--restarted"]).spawn();
    }
    std::process::exit(0);
}

pub fn repair() {
    crate::install::relaunch_elevated(&["repair".to_string()]);
}

pub const RUN_KEY: &str = r"Software\Microsoft\Windows\CurrentVersion\Run";
pub const RUN_NAME: &str = "Gigaplay";

pub fn run_command(exe: &std::path::Path) -> String {
    format!("\"{}\" app --tray", exe.display())
}

/// Windows' own Startup switch: an odd first byte means turned off.
const APPROVED_KEY: &str = r"Software\Microsoft\Windows\CurrentVersion\Explorer\StartupApproved\Run";
/// The installer's Run entry is every account's, so an account's "off" is kept here and read at sign-in.
pub const CHOICE_KEY: &str = r"Software\Gigaplay";
const CHOICE_NAME: &str = "StartWithWindows";

#[derive(Default, Clone, Copy, PartialEq, Eq, Debug)]
struct Startup {
    chosen_off: bool,
    machine: Option<bool>,
    user: Option<bool>,
}

impl Startup {
    fn starts(self) -> bool {
        !self.chosen_off && (self.machine == Some(true) || self.user == Some(true))
    }
}

fn approved(value: Option<Vec<u8>>) -> bool {
    value.and_then(|bytes| bytes.first().copied()).is_none_or(|first| first & 1 == 0)
}

fn startup() -> Startup {
    let entry = |hive| win::reg_has(hive, RUN_KEY, RUN_NAME).then(|| approved(win::reg_bytes(hive, APPROVED_KEY, RUN_NAME)));
    Startup { chosen_off: !sign_in_wanted(), machine: entry(HKEY_LOCAL_MACHINE), user: entry(HKEY_CURRENT_USER) }
}

pub fn starts_with_windows() -> bool {
    startup().starts()
}

pub fn sign_in_wanted() -> bool {
    win::reg_number(HKEY_CURRENT_USER, CHOICE_KEY, CHOICE_NAME) != Some(0)
}

pub fn set_start_with_windows(on: bool) -> anyhow::Result<()> {
    win::reg_set_number(HKEY_CURRENT_USER, CHOICE_KEY, CHOICE_NAME, on as u32)?;
    if !on {
        win::reg_delete_value(HKEY_CURRENT_USER, RUN_KEY, RUN_NAME);
        return Ok(());
    }
    win::reg_delete_value(HKEY_CURRENT_USER, APPROVED_KEY, RUN_NAME);
    if !startup().starts() {
        let exe = installed_program().ok_or_else(|| anyhow::anyhow!("this program's folder is unknown"))?;
        win::reg_set_text(HKEY_CURRENT_USER, RUN_KEY, RUN_NAME, &run_command(&exe))?;
    }
    Ok(())
}

/// For a PC that got the icon as an update: added for whoever opens the window, unless
/// an entry exists. Windows' own Startup switch turns an entry off without removing it,
/// so this never argues with that choice. Only for the installed program.
pub fn start_at_sign_in() {
    if !sign_in_wanted() {
        return;
    }
    let installed = crate::install::install_dir().join(crate::install::EXE);
    if !std::env::current_exe().is_ok_and(|exe| exe.to_string_lossy().eq_ignore_ascii_case(&installed.to_string_lossy())) {
        return;
    }
    if win::reg_has(HKEY_LOCAL_MACHINE, RUN_KEY, RUN_NAME) || win::reg_has(HKEY_CURRENT_USER, RUN_KEY, RUN_NAME) {
        return;
    }
    let Some(exe) = installed_program() else { return };
    if let Err(err) = win::reg_set_text(HKEY_CURRENT_USER, RUN_KEY, RUN_NAME, &run_command(&exe)) {
        tracing::warn!("{err:#}");
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ready() -> Status {
        Status { v: "0.2.40".into(), set_up: true, online: true, sunshine: Part::Running, controller_driver: Part::Running, ..Default::default() }
    }

    fn title(s: Status) -> &'static str {
        view(&Seen::Answer(Box::new(s))).title
    }

    #[test]
    fn each_state_has_its_headline_and_one_thing_to_do() {
        let v = view(&Seen::Answer(Box::new(ready())));
        assert_eq!((v.title, v.main, v.switch), ("Ready for your car", None, Some((Ask::Off, "Turn off"))));
        assert_eq!(v.rows.iter().map(|r| r.value).collect::<Vec<_>>(), ["Connected", "Running", "Running"]);

        let v = view(&Seen::Answer(Box::new(Status { stream: Stream::Playing, ..ready() })));
        assert_eq!((v.title, v.main), ("Playing in your car", Some((Act::Ask(Ask::End), "End stream"))));

        let v = view(&Seen::Answer(Box::new(Status { stream: Stream::Left, closes_in: Some(540), ..ready() })));
        assert_eq!((v.title, v.main), ("Your car left a game running", Some((Act::Ask(Ask::End), "Close it now"))));
        assert!(v.text.contains("about 9 minutes"), "{}", v.text);

        let v = view(&Seen::Answer(Box::new(Status { off: true, ..ready() })));
        assert_eq!((v.title, v.main, v.switch), ("Gigaplay is off", Some((Act::Ask(Ask::On), "Turn on")), None));

        assert_eq!(view(&Seen::Silent).main, Some((Act::Repair, "Repair")));
        assert_eq!(view(&Seen::Waiting).main, None);
    }

    #[test]
    fn the_picture_says_linked_only_when_the_car_can_reach_this_pc() {
        let sign = |s: Status| view(&Seen::Answer(Box::new(s))).sign;
        assert_eq!(sign(ready()), Sign::Ready);
        assert_eq!(sign(Status { stream: Stream::Playing, ..ready() }), Sign::Playing);
        assert_eq!(sign(Status { online: false, ..ready() }), Sign::Offline);
        assert_eq!(sign(Status { off: true, ..ready() }), Sign::Off);
        assert_eq!(sign(Status { stream: Stream::Left, closes_in: Some(60), ..ready() }), Sign::Left);
        assert_eq!(sign(Status { sunshine: Part::Missing, ..ready() }), Sign::Broken);
        assert_eq!(view(&Seen::Silent).sign, Sign::Broken);
        assert_eq!(view(&Seen::Waiting).sign, Sign::Checking);
    }

    #[test]
    fn what_is_broken_comes_before_what_is_playing() {
        assert_eq!(title(Status { set_up: false, stream: Stream::Left, ..ready() }), "This PC isn’t set up yet");
        assert_eq!(title(Status { sunshine: Part::Stopped, ..ready() }), "Sunshine isn’t running");
        let resting = Status { sunshine: Part::Stopped, on_demand: true, ..ready() };
        assert_eq!(title(resting.clone()), "Ready for your car");
        assert_eq!(view(&Seen::Answer(Box::new(resting))).rows[1].value, "Starts when you play");
        assert_eq!(title(Status { sunshine: Part::Missing, on_demand: true, ..ready() }), "Sunshine isn’t running");
        assert_eq!(title(Status { off: true, stream: Stream::Closing, ..ready() }), "Closing the game…");
        assert_eq!(title(Status { online: false, ..ready() }), "Connecting to Gigaplay…");
        assert_eq!(title(Status { sunshine: Part::Unknown, stream: Stream::Unknown, ..ready() }), "Ready for your car");
    }

    #[test]
    fn the_wait_is_said_in_minutes() {
        assert_eq!(minutes(600), "about 10 minutes");
        assert_eq!(minutes(61), "about 2 minutes");
        assert_eq!(minutes(60), "about a minute");
        assert_eq!(minutes(59), "under a minute");
        assert_eq!(minutes(0), "under a minute");
    }

    #[test]
    fn start_with_windows_reads_every_entry_and_the_choice() {
        assert!(approved(None), "no value: Windows never switched it");
        assert!(approved(Some(vec![2, 0, 0, 0])) && approved(Some(vec![6])));
        assert!(!approved(Some(vec![3, 0, 0, 0])) && !approved(Some(vec![7])));
        assert!(approved(Some(Vec::new())));

        let machine = Startup { machine: Some(true), ..Default::default() };
        assert!(machine.starts());
        assert!(!Startup { chosen_off: true, ..machine }.starts(), "this account said no");
        assert!(!Startup { machine: Some(false), ..machine }.starts(), "Windows' switch said no");
        assert!(Startup { machine: Some(false), user: Some(true), ..machine }.starts());
        assert!(!Startup::default().starts(), "no entry at all");
    }

    #[test]
    fn sign_in_starts_only_the_icon() {
        assert_eq!(
            run_command(std::path::Path::new(r"C:\Program Files\Gigaplay\gigaplay-pc.exe")),
            r#""C:\Program Files\Gigaplay\gigaplay-pc.exe" app --tray"#
        );
    }
}
