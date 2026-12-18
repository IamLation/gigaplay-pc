use std::sync::{Arc, Mutex};

use anyhow::Result;
use serde_json::{Value, json};

use crate::{
    bridge::{self, FromPage},
    local::{self, Ask},
    win, window,
};

pub const TITLE: &str = "Gigaplay";

const APP: window::Shape = window::Shape { title: TITLE, size: (960, 640), min: (640, 480), resizable: true };
const SETUP: window::Shape = window::Shape { title: "Gigaplay for PC", size: (560, 600), min: (560, 600), resizable: false };

/// Unlink all cars, from the tray: asked first, then said what happened.
fn unlink_all_cars() {
    use windows_sys::Win32::UI::WindowsAndMessaging::{IDYES, MB_ICONWARNING, MB_SETFOREGROUND, MB_TOPMOST, MB_YESNO, MessageBoxW};
    let title = win::wide("Gigaplay for PC");
    let question = win::wide("Unlink every car linked to this PC?\n\nEach one needs a new code from this PC to connect again.");
    let sure = unsafe { MessageBoxW(std::ptr::null_mut(), question.as_ptr(), title.as_ptr(), MB_YESNO | MB_ICONWARNING | MB_SETFOREGROUND | MB_TOPMOST) };
    if sure != IDYES {
        return;
    }
    message("Gigaplay for PC", &bridge::unlinked(local::ask(Ask::UnlinkAll)).1);
}

pub fn message(title: &str, text: &str) {
    use windows_sys::Win32::UI::WindowsAndMessaging::{MB_ICONINFORMATION, MB_OK, MB_SETFOREGROUND, MB_TOPMOST, MessageBoxW};

    let (text, title) = (win::wide(text), win::wide(title));
    unsafe {
        MessageBoxW(std::ptr::null_mut(), text.as_ptr(), title.as_ptr(), MB_OK | MB_ICONINFORMATION | MB_SETFOREGROUND | MB_TOPMOST);
    }
}

fn no_window(why: &anyhow::Error) {
    use windows_sys::Win32::UI::WindowsAndMessaging::{IDYES, MB_ICONWARNING, MB_SETFOREGROUND, MB_YESNO, MessageBoxW};
    tracing::warn!("the window couldn't open: {why:#}");
    let text = format!(
        "Gigaplay for PC’s window needs Microsoft Edge WebView2 Runtime, which Windows 11 includes.\n\n{why:#}.\n\nGet it free from Microsoft (the Evergreen Bootstrapper), then open Gigaplay again:\n{}\n\nYour car still reaches this PC meanwhile.\n\nOpen Microsoft’s download page now?",
        crate::loader::DOWNLOAD
    );
    let (text, title) = (win::wide(text), win::wide("Gigaplay for PC"));
    if unsafe { MessageBoxW(std::ptr::null_mut(), text.as_ptr(), title.as_ptr(), MB_YESNO | MB_ICONWARNING | MB_SETFOREGROUND) } == IDYES {
        let _ = win::open(crate::loader::DOWNLOAD);
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Mode {
    Install,
    Code,
    Uninstall,
    Repair,
    App,
}

impl Mode {
    fn name(self) -> &'static str {
        match self {
            Mode::Install => "install",
            Mode::Code => "code",
            Mode::Uninstall => "uninstall",
            Mode::Repair => "repair",
            Mode::App => "app",
        }
    }

    fn starts_at_once(self) -> bool {
        matches!(self, Mode::Code | Mode::Repair)
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Default, Debug)]
enum Stage {
    #[default]
    Ready,
    Working,
    Done,
    Failed,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Mark {
    Pending,
    Active,
    Done,
}

#[derive(Default, Clone)]
struct Shared {
    stage: Stage,
    steps: Vec<(String, Mark)>,
    code: Option<String>,
    error: Option<String>,
}

type Changed = Arc<dyn Fn(&Shared) + Send + Sync>;

#[derive(Clone)]
pub struct Progress {
    shared: Arc<Mutex<Shared>>,
    changed: Option<Changed>,
}

impl Progress {
    pub fn headless() -> Self {
        Self { shared: Arc::default(), changed: None }
    }

    fn update(&self, f: impl FnOnce(&mut Shared)) {
        let now = self.shared.lock().map(|mut s| {
            f(&mut s);
            s.clone()
        });
        if let (Ok(now), Some(changed)) = (now, &self.changed) {
            changed(&now);
        }
    }

    pub fn steps(&self, names: &[&str]) {
        let steps = names.iter().map(|n| (n.to_string(), Mark::Pending)).collect();
        self.update(|s| s.steps = steps);
    }

    pub fn start(&self, i: usize) {
        self.update(|s| {
            if let Some(step) = s.steps.get_mut(i) {
                step.1 = Mark::Active;
            }
        });
    }

    pub fn done(&self, i: usize) {
        self.update(|s| {
            if let Some(step) = s.steps.get_mut(i) {
                step.1 = Mark::Done;
            }
        });
    }

    fn now(&self) -> Shared {
        self.shared.lock().map(|s| s.clone()).unwrap_or_default()
    }
}

fn flow_message(s: &Shared) -> Value {
    let stage = match s.stage {
        Stage::Ready => "ready",
        Stage::Working => "working",
        Stage::Done => "done",
        Stage::Failed => "failed",
    };
    let steps: Vec<Value> = s
        .steps
        .iter()
        .map(|(name, mark)| {
            let mark = match mark {
                Mark::Pending => "pending",
                Mark::Active => "active",
                Mark::Done => "done",
            };
            json!({ "name": name, "mark": mark })
        })
        .collect();
    json!({ "kind": "flow", "stage": stage, "steps": steps, "code": s.code, "error": s.error })
}

type Job = fn(&Progress) -> Result<Option<String>>;

fn install_job(progress: &Progress) -> Result<Option<String>> {
    #[cfg(feature = "bundle")]
    {
        crate::install::run(progress)
    }
    #[cfg(not(feature = "bundle"))]
    {
        let _ = progress;
        Err(anyhow::anyhow!("This is Gigaplay for PC itself. Run GigaplaySetup.exe to install it."))
    }
}

fn code_job(_: &Progress) -> Result<Option<String>> {
    local::link_code().map(Some)
}

fn uninstall_job(progress: &Progress) -> Result<Option<String>> {
    crate::install::uninstall(progress).map(|()| None)
}

fn repair_job(progress: &Progress) -> Result<Option<String>> {
    crate::setup::repair(progress).map(|()| None)
}

fn job_of(mode: Mode) -> Job {
    match mode {
        Mode::Install => install_job,
        Mode::Code | Mode::App => code_job,
        Mode::Uninstall => uninstall_job,
        Mode::Repair => repair_job,
    }
}

fn start_job(mode: Mode, progress: &Progress) {
    if progress.now().stage == Stage::Working {
        return;
    }
    window::set_closable(mode == Mode::Code);
    progress.update(|s| *s = Shared { stage: Stage::Working, ..Default::default() });
    let progress = progress.clone();
    std::thread::spawn(move || {
        let result = job_of(mode)(&progress);
        window::set_closable(true);
        progress.update(|s| match result {
            Ok(code) => {
                s.code = code;
                s.stage = Stage::Done;
            }
            Err(err) => {
                tracing::error!("{err:#}");
                s.error = Some(format!("{err:#}"));
                s.stage = Stage::Failed;
            }
        });
    });
}

/// Without WebView2 the same job runs with message boxes: installing never depends on the window.
pub fn run_or_plain(mode: Mode) -> Result<()> {
    let Err(err) = flow(mode) else { return Ok(()) };
    tracing::warn!("{err:#}; plain mode");
    let progress = Progress::headless();
    match mode {
        Mode::Install => {
            message(
                "Gigaplay Setup",
                &format!(
                    "Gigaplay for PC will now install, with Sunshine and a controller driver. It takes a minute or two; a message shows your code when it's done.\n\nIts window needs Microsoft Edge WebView2 Runtime, which this PC doesn't have yet. Get it free from Microsoft:\n{}",
                    crate::loader::DOWNLOAD
                ),
            );
            let code = install_job(&progress)?.unwrap_or_default();
            message("Gigaplay for PC", &plain_code(&code));
        }
        Mode::Code | Mode::App => {
            let code = code_job(&progress)?.unwrap_or_default();
            message("Gigaplay for PC", &plain_code(&code));
        }
        Mode::Uninstall => {
            uninstall_job(&progress)?;
            message("Gigaplay for PC", "Gigaplay for PC is removed. Sunshine stays installed; remove it in Settings → Apps if you don't need it.");
        }
        Mode::Repair => {
            repair_job(&progress)?;
            message("Gigaplay for PC", "Gigaplay is repaired and ready for your car.");
        }
    }
    Ok(())
}

fn flow(mode: Mode) -> Result<()> {
    let progress = Progress { shared: Arc::default(), changed: Some(Arc::new(|s: &Shared| window::send(flow_message(s)))) };
    let page = progress.clone();
    let title = if mode == Mode::Install { "Gigaplay Setup" } else { SETUP.title };
    window::run(window::Shape { title, ..SETUP }, &format!("index.html?mode={}", mode.name()), move |request| on_flow_page(mode, &page, request), |_| {})
}

fn on_flow_page(mode: Mode, progress: &Progress, request: FromPage) {
    let stage = progress.now().stage;
    match request {
        FromPage::Ready => {
            window::send(hello(mode, ""));
            window::send(flow_message(&progress.now()));
            if mode.starts_at_once() && stage == Stage::Ready {
                start_job(mode, progress);
            }
        }
        FromPage::Start if matches!(stage, Stage::Ready | Stage::Failed) => start_job(mode, progress),
        FromPage::Code if mode == Mode::Code && stage != Stage::Working => start_job(mode, progress),
        FromPage::Finish => {
            if mode == Mode::Install {
                crate::install::open_app();
            }
            window::close();
        }
        FromPage::Close => window::close(),
        FromPage::Copy { text } => copy(text),
        _ => {}
    }
}

pub fn run_app(code: bool, tray_only: bool, window: bool, restarted: bool) -> Result<()> {
    if window {
        if crate::tray::open_window(code) {
            return Ok(());
        }
        return run_window(code);
    }
    if tray_only && !restarted && !crate::app::sign_in_wanted() {
        return Ok(());
    }
    if crate::tray::open_other(!tray_only, code) {
        return Ok(());
    }
    if !tray_only {
        crate::app::start_at_sign_in();
    }
    run_tray((!tray_only).then_some(code))
}

fn run_window(code: bool) -> Result<()> {
    let link = Arc::new(crate::app::Link::start(true, |seen| window::send(bridge::status(seen))));
    crate::tray::listen(window::show);
    let theirs = link.clone();
    let opened = window::run(
        APP,
        &format!("index.html?mode=app&page={}", if code { "cars" } else { "apps" }),
        move |request| on_app_page(&theirs, request),
        |code| window::send(json!({ "kind": "go", "page": if code { "cars" } else { "" } })),
    );
    if let Err(err) = opened {
        no_window(&err);
    }
    Ok(())
}

fn hello(mode: Mode, page: &str) -> Value {
    let apps: Vec<Value> = bridge::CATALOG.iter().map(|(id, name, _)| json!({ "id": id, "name": name })).collect();
    json!({
        "kind": "hello",
        "mode": mode.name(),
        "page": page,
        "version": crate::VERSION,
        "pc": crate::state::host_name(),
        "apps": apps,
        "chrome": mode == Mode::App && crate::chrome::installed(),
        "start_with_windows": mode == Mode::App && crate::app::starts_with_windows(),
        "logs": crate::install::logs_dir().display().to_string(),
    })
}

fn answer(work: impl FnOnce() -> Value + Send + 'static) {
    std::thread::spawn(move || window::send(work()));
}

fn pinned(status: Result<local::Status>) -> Value {
    match status {
        Ok(status) if status.error.is_none() => json!({ "kind": "pin", "ok": true, "pin": status.pin }),
        Ok(status) => json!({ "kind": "pin", "error": status.error }),
        Err(err) => json!({ "kind": "pin", "error": format!("{err:#}") }),
    }
}

fn copy(text: String) {
    let copied = win::copy_text(&text);
    window::send(json!({ "kind": "copied", "ok": copied.is_ok() }));
}

fn open(url: &str) {
    if bridge::may_open(url) {
        let url = url.to_string();
        std::thread::spawn(move || win::open(&url));
    }
}

/// The logs folder is the service's; the newest log is copied where the person can read it.
fn open_logs() {
    let said = (|| -> Result<Value> {
        let status = local::ask(Ask::Logs)?;
        if bridge::too_old(&status) {
            anyhow::bail!("Gigaplay’s service is still the earlier version. Try again in a minute, or restart the PC.");
        }
        let dir = std::path::PathBuf::from(std::env::var("LOCALAPPDATA")?).join(r"Gigaplay\Logs");
        std::fs::create_dir_all(&dir)?;
        let file = dir.join("gigaplay-pc.log");
        std::fs::write(&file, status.logs.unwrap_or_default())?;
        win::shell_execute("open", "explorer.exe", &format!("/select,\"{}\"", file.display()), windows_sys::Win32::UI::WindowsAndMessaging::SW_SHOWNORMAL)?;
        Ok(json!({ "kind": "logs", "ok": true }))
    })();
    window::send(said.unwrap_or_else(|err| json!({ "kind": "logs", "ok": false, "error": format!("{err:#}") })));
}

fn on_app_page(link: &crate::app::Link, request: FromPage) {
    match request {
        FromPage::Ready => {
            window::send(hello(Mode::App, ""));
            window::send(bridge::status(&link.seen()));
        }
        FromPage::Ask { ask } => link.ask(ask.ask()),
        FromPage::Code => answer(|| match local::link_code() {
            Ok(code) => json!({ "kind": "code", "code": code }),
            Err(err) => json!({ "kind": "code", "error": format!("{err:#}") }),
        }),
        FromPage::Copy { text } => copy(text),
        FromPage::UnlinkAll => answer(|| {
            let (ok, text) = bridge::unlinked(local::ask(Ask::UnlinkAll));
            json!({ "kind": "unlinked", "ok": ok, "text": text })
        }),
        FromPage::Cars => answer(|| bridge::cars(local::ask(Ask::Cars))),
        FromPage::Unlink { id } => answer(move || {
            if let Err(err) = local::unlink(&id) {
                tracing::warn!("unlink a car: {err:#}");
            }
            bridge::cars(local::ask(Ask::Cars))
        }),
        FromPage::Pin { pin } => answer(move || pinned(local::set_pin(&pin))),
        FromPage::NoPin => answer(|| pinned(local::ask(Ask::NoPin))),
        FromPage::Games => answer(|| match local::ask(Ask::Games) {
            Ok(status) if bridge::too_old(&status) => {
                json!({ "kind": "games", "error": "Gigaplay’s service is still the earlier version. Try again in a minute, or restart the PC." })
            }
            Ok(status) => bridge::games(&status.games.unwrap_or_default()),
            Err(_) => json!({ "kind": "games", "error": "Gigaplay’s service isn’t running. Repair starts it again." }),
        }),
        FromPage::Services => crate::signins::asked(),
        FromPage::SignIn { app } => answer(move || {
            let opened = bridge::site(&app).ok_or_else(|| anyhow::anyhow!("not one of the car's apps")).and_then(crate::chrome::sign_in);
            if let Ok(desk) = opened {
                std::thread::spawn(move || {
                    crate::chrome::wait_for(desk);
                    crate::signins::check_now();
                });
            }
            json!({ "kind": "signed_in", "app": app, "error": opened.err().map(|err| format!("{err:#}")) })
        }),
        FromPage::SignOut { app } => crate::signins::sign_out(&app),
        FromPage::StartWithWindows { on } => {
            let set = crate::app::set_start_with_windows(on);
            if let Err(err) = &set {
                tracing::warn!("start with Windows: {err:#}");
            }
            window::send(
                json!({ "kind": "settings", "start_with_windows": crate::app::starts_with_windows(), "error": set.err().map(|err| format!("{err:#}")) }),
            );
        }
        FromPage::CheckUpdates => answer(|| match local::ask(Ask::Status) {
            Ok(status) => json!({ "kind": "checked", "online": status.online, "update": status.update, "auto_update": status.auto_update }),
            Err(_) => json!({ "kind": "checked", "error": "Gigaplay’s service isn’t running. Repair starts it again." }),
        }),
        FromPage::OpenLogs => {
            std::thread::spawn(open_logs);
        }
        FromPage::Licenses => {
            let notices = crate::install::install_dir().join("THIRD-PARTY.txt");
            std::thread::spawn(move || win::open(notices));
        }
        FromPage::Repair => {
            std::thread::spawn(crate::app::repair);
        }
        FromPage::Open { url } => open(&url),
        FromPage::Close => window::close(),
        FromPage::Start | FromPage::Finish | FromPage::Window { .. } => {}
    }
}

fn run_tray(open: Option<bool>) -> Result<()> {
    let icon = crate::app::Link::start(false, |_| {});
    crate::tray::start(move |event| {
        use crate::tray::Event;
        match event {
            Event::Open => open_window(false),
            Event::OpenCode => open_window(true),
            Event::Off => icon.ask(Ask::Off),
            Event::On => icon.ask(Ask::On),
            Event::KeepAwake => icon.ask(Ask::AwakeOn),
            Event::LetSleep => icon.ask(Ask::AwakeOff),
            Event::UpdatesOn => icon.ask(Ask::UpdatesOn),
            Event::UpdatesOff => icon.ask(Ask::UpdatesOff),
            Event::UnlinkAll => {
                std::thread::spawn(unlink_all_cars);
            }
            Event::Quit | Event::Leave => {
                if event == Event::Quit {
                    let _ = local::ask(Ask::Off);
                }
                crate::tray::close_window();
                crate::tray::remove();
                std::process::exit(0);
            }
        }
    });
    if let Some(code) = open {
        open_window(code);
    }
    loop {
        std::thread::park();
    }
}

/// A second click while the window starts isn't a second window.
static OPENED_AT: Mutex<Option<std::time::Instant>> = Mutex::new(None);

fn open_window(code: bool) {
    if crate::tray::open_window(code) {
        return;
    }
    let Ok(mut opened) = OPENED_AT.lock() else { return };
    if opened.is_some_and(|at| at.elapsed() < std::time::Duration::from_secs(3)) {
        return;
    }
    let Some(exe) = crate::app::installed_program() else { return };
    match std::process::Command::new(exe).args([if code { "code" } else { "app" }, "--window"]).spawn() {
        Ok(_) => *opened = Some(std::time::Instant::now()),
        Err(err) => tracing::warn!("couldn't open the window: {err}"),
    }
}

fn plain_code(code: &str) -> String {
    format!(
        "In your car, open gigaplay.app, tap PC and type:

{code}

Type it within an hour. Your car stays linked after that; for another car, open Gigaplay from the Start menu."
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn setup_windows_say_each_step() {
        let progress = Progress::headless();
        progress.steps(&["Controller driver", "Streaming engine"]);
        progress.start(0);
        progress.done(0);
        progress.start(1);
        let mut now = progress.now();
        now.stage = Stage::Working;
        let said = flow_message(&now);
        assert_eq!(said["stage"], "working");
        assert_eq!(said["steps"], json!([{ "name": "Controller driver", "mark": "done" }, { "name": "Streaming engine", "mark": "active" }]));
        let failed = flow_message(&Shared { stage: Stage::Failed, error: Some("Sunshine didn't install".into()), ..Default::default() });
        assert_eq!((failed["stage"].as_str(), failed["error"].as_str(), &failed["code"]), (Some("failed"), Some("Sunshine didn't install"), &Value::Null));
    }

    #[test]
    fn progress_tells_the_window_each_change() {
        let seen = Arc::new(Mutex::new(Vec::new()));
        let theirs = seen.clone();
        let progress = Progress { shared: Arc::default(), changed: Some(Arc::new(move |s: &Shared| theirs.lock().unwrap().push(s.steps.len()))) };
        progress.steps(&["a", "b", "c"]);
        progress.start(5);
        assert_eq!(*seen.lock().unwrap(), [3, 3]);
    }

    #[test]
    fn which_windows_start_by_themselves() {
        assert!(Mode::Repair.starts_at_once() && Mode::Code.starts_at_once());
        assert!(!Mode::Install.starts_at_once() && !Mode::Uninstall.starts_at_once(), "they wait for the person's yes");
        assert_eq!(Mode::Uninstall.name(), "uninstall");
    }
}
