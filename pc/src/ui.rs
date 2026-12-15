use std::{
    sync::{Arc, Mutex},
    time::Duration,
};

use anyhow::Result;
use eframe::egui::{self, Align2, Color32, CornerRadius, Rect, Sense, Stroke, Vec2, pos2, vec2};

use crate::{
    app::{Act, Sign, Tone},
    glyph::Glyph,
    look::{self, CARD_2, CARD_3, FG, FG_2, FG_3, INK, KEY_M, KEY_S, Key, Kind, LINE_2, ONLINE, PC, SIDE},
    win,
};

pub const TITLE: &str = "Gigaplay";

const SIZE: [f32; 2] = [460.0, 600.0];

const BAR: f32 = 64.0;
const PICTURE: f32 = 112.0;
const UNDER_PICTURE: f32 = 160.0;
const HEADLINE: f32 = 96.0;
const BODY: f32 = 178.0;
const SIZE_APP: [f32; 2] = [SIZE[0], SIZE[1] + AWAKE_ROW + 12.0];
const AWAKE_ROW: f32 = 60.0;

const LINK: &str = "Link a car";

/// Found by winit's window class, without waiting on the window's thread.
fn own_window() -> windows_sys::Win32::Foundation::HWND {
    let mut found = std::ptr::null_mut();
    win::each_window(|window| {
        if win::window_process(window) == std::process::id() && win::window_class(window) == "Window Class" {
            found = window;
        }
        found.is_null()
    });
    found
}

/// Rounded corners, shadow and border from Windows: a borderless window can't rely on
/// see-through corners with every graphics driver.
fn style_window() -> bool {
    use windows_sys::Win32::{
        Graphics::Dwm::{
            DWMWA_BORDER_COLOR, DWMWA_USE_IMMERSIVE_DARK_MODE, DWMWA_WINDOW_CORNER_PREFERENCE, DWMWCP_ROUND, DwmExtendFrameIntoClientArea,
            DwmSetWindowAttribute,
        },
        UI::Controls::MARGINS,
    };
    let window = own_window();
    if window.is_null() {
        return false;
    }
    let round: i32 = DWMWCP_ROUND;
    let dark: i32 = 1;
    let border: u32 = 0x0024_2323; // COLORREF is 0x00BBGGRR
    let size4 = std::mem::size_of::<i32>() as u32;
    unsafe {
        DwmSetWindowAttribute(window, DWMWA_WINDOW_CORNER_PREFERENCE as _, &round as *const i32 as *const _, size4);
        DwmSetWindowAttribute(window, DWMWA_USE_IMMERSIVE_DARK_MODE as _, &dark as *const i32 as *const _, size4);
        DwmSetWindowAttribute(window, DWMWA_BORDER_COLOR as _, &border as *const u32 as *const _, size4);
        // A hairline of frame gives a borderless window the system's shadow.
        let margins = MARGINS { cxLeftWidth: 1, cxRightWidth: 1, cyTopHeight: 1, cyBottomHeight: 1 };
        DwmExtendFrameIntoClientArea(window, &margins);
    }
    true
}

/// The window by the clock comes forward in its corner. Through Windows, from any thread: a
/// hidden window isn't drawn, so it couldn't show itself.
pub fn show_window() {
    use windows_sys::Win32::{
        Foundation::RECT,
        UI::WindowsAndMessaging::{
            GetWindowRect, SPI_GETWORKAREA, SW_SHOWNORMAL, SWP_NOSIZE, SWP_NOZORDER, SetForegroundWindow, SetWindowPos, ShowWindow, SystemParametersInfoW,
        },
    };
    let window = own_window();
    if window.is_null() {
        return;
    }
    const MARGIN: i32 = 16;
    let mut area = RECT { left: 0, top: 0, right: 0, bottom: 0 };
    let mut own = RECT { left: 0, top: 0, right: 0, bottom: 0 };
    unsafe {
        if SystemParametersInfoW(SPI_GETWORKAREA, 0, &mut area as *mut RECT as *mut _, 0) != 0 && GetWindowRect(window, &mut own) != 0 {
            let (w, h) = (own.right - own.left, own.bottom - own.top);
            SetWindowPos(window, std::ptr::null_mut(), area.right - w - MARGIN, area.bottom - h - MARGIN, 0, 0, SWP_NOSIZE | SWP_NOZORDER);
        }
        ShowWindow(window, SW_SHOWNORMAL);
        SetForegroundWindow(window);
    }
}

/// Unlink all cars, from the tray: asked first, then said what happened.
fn unlink_all_cars() {
    use windows_sys::Win32::UI::WindowsAndMessaging::{IDYES, MB_ICONWARNING, MB_SETFOREGROUND, MB_TOPMOST, MB_YESNO, MessageBoxW};
    let title = crate::win::wide("Gigaplay for PC");
    let question = crate::win::wide("Unlink every car linked to this PC?\n\nEach one needs a new code from this PC to connect again.");
    let sure = unsafe { MessageBoxW(std::ptr::null_mut(), question.as_ptr(), title.as_ptr(), MB_YESNO | MB_ICONWARNING | MB_SETFOREGROUND | MB_TOPMOST) };
    if sure != IDYES {
        return;
    }
    let said = match crate::local::ask(crate::local::Ask::UnlinkAll) {
        Ok(status) => match (status.unlinked, status.error) {
            (Some(0), _) => "No cars were linked to this PC.".to_string(),
            (Some(1), _) => "1 car unlinked. It needs a new code to connect again.".to_string(),
            (Some(n), _) => format!("{n} cars unlinked. Each needs a new code to connect again."),
            (None, _) => "Couldn’t reach Gigaplay. Check this PC’s internet and try again.".to_string(),
        },
        Err(_) => "Gigaplay’s service isn’t running. Open Gigaplay and try again.".to_string(),
    };
    message("Gigaplay for PC", &said);
}

pub fn message(title: &str, text: &str) {
    use windows_sys::Win32::UI::WindowsAndMessaging::{MB_ICONINFORMATION, MB_OK, MB_SETFOREGROUND, MB_TOPMOST, MessageBoxW};

    let (text, title) = (win::wide(text), win::wide(title));
    unsafe {
        MessageBoxW(std::ptr::null_mut(), text.as_ptr(), title.as_ptr(), MB_OK | MB_ICONINFORMATION | MB_SETFOREGROUND | MB_TOPMOST);
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Mode {
    Install,
    Code,
    Uninstall,
    Repair,
    App,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Page {
    Status,
    Code,
}

#[derive(Clone, Copy, PartialEq, Eq, Default)]
enum Stage {
    #[default]
    Ready,
    Working,
    Done,
    Failed,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Mark {
    Pending,
    Active,
    Done,
}

#[derive(Default)]
struct Shared {
    stage: Stage,
    steps: Vec<(String, Mark)>,
    code: Option<String>,
    error: Option<String>,
}

#[derive(Clone)]
pub struct Progress {
    shared: Arc<Mutex<Shared>>,
    ctx: Option<egui::Context>,
}

impl Progress {
    pub fn headless() -> Self {
        Self { shared: Arc::default(), ctx: None }
    }

    fn update(&self, f: impl FnOnce(&mut Shared)) {
        if let Ok(mut s) = self.shared.lock() {
            f(&mut s);
        }
        if let Some(ctx) = &self.ctx {
            ctx.request_repaint();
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
    crate::local::link_code().map(Some)
}

fn uninstall_job(progress: &Progress) -> Result<Option<String>> {
    crate::install::uninstall(progress).map(|()| None)
}

fn repair_job(progress: &Progress) -> Result<Option<String>> {
    crate::setup::repair(progress).map(|()| None)
}

/// The window or, with no usable OpenGL, the same job with message boxes: installing never
/// depends on graphics drivers.
pub fn run_or_plain(mode: Mode) -> Result<()> {
    let Err(err) = run(mode, Page::Status) else { return Ok(()) };
    tracing::warn!("{err:#}; plain mode");
    let progress = Progress::headless();
    match mode {
        Mode::Install => {
            message(
                "Gigaplay Setup",
                "Gigaplay for PC will now install, with Sunshine and a controller driver. It takes a minute or two; a message shows your code when it's done.",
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

pub fn run_app(code: bool, tray_only: bool, window: bool) -> Result<()> {
    if window {
        if crate::tray::open_window(code) {
            return Ok(());
        }
        return run_window(code);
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
    let page = if code { Page::Code } else { Page::Status };
    let Err(err) = run(Mode::App, page) else { return Ok(()) };
    tracing::warn!("{err:#}");
    let code = code_job(&Progress::headless())?.unwrap_or_default();
    message("Gigaplay for PC", &plain_code(&code));
    Ok(())
}

fn run_tray(open: Option<bool>) -> Result<()> {
    let icon = crate::app::Link::start(false, || {});
    crate::tray::start(move |event| {
        use crate::{local::Ask, tray::Event};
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
                    let _ = crate::local::ask(Ask::Off);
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
        "In your car, open gigaplay.app, tap Games and type:

{code}

Type it within an hour. Your car stays linked after that; for another car, open Gigaplay from the Start menu."
    )
}

fn run(mode: Mode, page: Page) -> Result<()> {
    let app = mode == Mode::App;
    let mut viewport = egui::ViewportBuilder::default()
        .with_title(TITLE)
        .with_inner_size(if app { SIZE_APP } else { SIZE })
        .with_resizable(false)
        .with_maximize_button(false)
        .with_decorations(false)
        .with_visible(!app)
        // The icon by the clock is its place.
        .with_taskbar(!app);
    let mark = mark_rgba();
    if let Some((rgba, width, height)) = mark.clone() {
        viewport = viewport.with_icon(Arc::new(egui::IconData { rgba, width, height }));
    }
    if app {
        std::thread::spawn(move || {
            // The window exists a moment after the loop below starts.
            for _ in 0..400 {
                if style_window() {
                    show_window();
                    return;
                }
                std::thread::sleep(std::time::Duration::from_millis(25));
            }
        });
    }
    let options = eframe::NativeOptions { viewport, centered: !app, ..Default::default() };
    eframe::run_native(TITLE, options, Box::new(move |cc| Ok(Box::new(App::new(cc, mode, page, mark)))))
        .map_err(|err| anyhow::anyhow!("couldn't open the window: {err}"))
}

fn mark_rgba() -> Option<(Vec<u8>, u32, u32)> {
    let img = image::load_from_memory(include_bytes!("../res/mark.png")).ok()?.to_rgba8();
    let (w, h) = img.dimensions();
    Some((img.into_raw(), w, h))
}

struct App {
    mode: Mode,
    job: Job,
    shared: Arc<Mutex<Shared>>,
    ctx: egui::Context,
    mark: Option<egui::TextureHandle>,
    copied_at: Option<f64>,
    styled: bool,
    link: Option<crate::app::Link>,
    page: Page,
    want_code: Arc<std::sync::atomic::AtomicBool>,
}

impl App {
    fn new(cc: &eframe::CreationContext<'_>, mode: Mode, page: Page, mark: Option<(Vec<u8>, u32, u32)>) -> Self {
        look::fonts(&cc.egui_ctx);
        cc.egui_ctx.set_visuals(egui::Visuals::dark());
        let mark = mark.map(|(rgba, w, h)| {
            let image = egui::ColorImage::from_rgba_unmultiplied([w as usize, h as usize], &rgba);
            cc.egui_ctx.load_texture("mark", image, egui::TextureOptions::LINEAR)
        });
        let job: Job = match mode {
            Mode::Install => install_job,
            Mode::Code | Mode::App => code_job,
            Mode::Uninstall => uninstall_job,
            Mode::Repair => repair_job,
        };
        let want_code = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let link = (mode == Mode::App).then(|| {
            let ctx = cc.egui_ctx.clone();
            let link = crate::app::Link::start(true, move || ctx.request_repaint());
            let (ctx, wants) = (cc.egui_ctx.clone(), want_code.clone());
            crate::tray::listen(move |code| {
                show_window();
                if code {
                    wants.store(true, std::sync::atomic::Ordering::SeqCst);
                }
                ctx.request_repaint();
            });
            link
        });
        let app = Self { mode, job, shared: Arc::default(), ctx: cc.egui_ctx.clone(), mark, copied_at: None, styled: false, link, page, want_code };
        if matches!(mode, Mode::Code | Mode::Repair) || (mode == Mode::App && page == Page::Code) {
            app.start();
        }
        app
    }

    fn start(&self) {
        let progress = Progress { shared: self.shared.clone(), ctx: Some(self.ctx.clone()) };
        progress.update(|s| {
            *s = Shared { stage: Stage::Working, ..Default::default() };
        });
        let job = self.job;
        std::thread::spawn(move || {
            let result = job(&progress);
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
}

struct Screen<'a> {
    ui: &'a mut egui::Ui,
    area: Rect,
}

impl Screen<'_> {
    fn painter(&self) -> egui::Painter {
        self.ui.painter().clone()
    }

    fn x(&self) -> f32 {
        self.area.center().x
    }

    fn left(&self) -> f32 {
        self.area.min.x + SIDE
    }

    fn top(&self) -> f32 {
        self.area.min.y
    }

    fn width(&self) -> f32 {
        self.area.width() - SIDE * 2.0
    }

    fn picture(&self, fill: Color32, glyph: Option<(Glyph, Color32)>, online: bool) {
        look::badge(&self.painter(), pos2(self.x(), self.top() + PICTURE), fill, glyph, online);
    }

    fn headline(&self, y: f32, title: &str, line: &str) -> f32 {
        let painter = self.painter();
        let mut y = self.top() + y;
        y += look::centred(&painter, pos2(self.x(), y), title, look::bold(26.0), FG, self.width(), 1.15);
        if !line.is_empty() {
            y += 8.0 + look::centred(&painter, pos2(self.x(), y + 8.0), line, look::medium(15.0), FG_2, self.width(), 1.3);
        }
        y
    }

    fn keys(&mut self, y: f32, height: f32, keys: Vec<(&str, Key)>) -> Option<usize> {
        let (x, top, width) = (self.left(), self.top(), self.width());
        look::row(self.ui, x, top + y, width, height, keys)
    }

    fn status(&mut self, view: &crate::app::View, awake: Option<bool>) -> Option<Clicked> {
        let (top, w, x0) = (self.top(), self.width(), self.left());
        let painter = self.painter();
        let (fill, glyph, online) = match view.sign {
            Sign::Checking => (CARD_3, None, false),
            Sign::Ready => (PC, Some((Glyph::Pc, INK)), true),
            Sign::Playing => (PC, Some((Glyph::Car, INK)), true),
            Sign::Left => (CARD_3, Some((Glyph::Clock, FG)), false),
            Sign::Busy => (CARD_3, Some((Glyph::Gauge, FG)), false),
            Sign::Off => (CARD_3, Some((Glyph::Pc, FG_3)), false),
            Sign::Offline => (CARD_3, Some((Glyph::NoSignal, FG)), false),
            Sign::Broken => (CARD_3, Some((Glyph::Alert, FG)), false),
        };
        self.picture(fill, glyph, online);
        self.headline(UNDER_PICTURE, view.title, &view.text);

        if !view.rows.is_empty() {
            const ROW: f32 = 44.0;
            let group = Rect::from_min_size(pos2(x0, top + 274.0), vec2(w, ROW * view.rows.len() as f32));
            look::group(&painter, group);
            for (i, row) in view.rows.iter().enumerate() {
                let y = group.min.y + ROW * (i as f32 + 0.5);
                if i > 0 {
                    look::divider(&painter, y - ROW / 2.0, group.min.x + 16.0, group.max.x - 16.0);
                }
                painter.text(pos2(group.min.x + 16.0, y), Align2::LEFT_CENTER, row.name, look::medium(15.0), FG_2);
                let value = painter.text(pos2(group.max.x - 16.0, y), Align2::RIGHT_CENTER, row.value, look::bold(15.0), FG);
                match row.tone {
                    Tone::Good => {
                        painter.circle_filled(pos2(value.min.x - 13.0, y), 5.0, ONLINE);
                    }
                    Tone::Attention => look::glyph(&painter, Glyph::Alert, pos2(value.min.x - 18.0, y), 20.0, FG),
                    Tone::Busy | Tone::Quiet => {
                        painter.circle_filled(pos2(value.min.x - 13.0, y), 5.0, FG_3);
                    }
                }
            }
        }

        let mut clicked = None;
        if let Some(on) = awake.filter(|_| !view.rows.is_empty()) {
            let group = Rect::from_min_size(pos2(x0, top + 274.0 + 44.0 * view.rows.len() as f32 + 12.0), vec2(w, AWAKE_ROW));
            look::group(&painter, group);
            let y = group.center().y;
            painter.text(pos2(group.min.x + 16.0, y - 10.0), Align2::LEFT_CENTER, "Keep this PC awake", look::medium(15.0), FG);
            painter.text(pos2(group.min.x + 16.0, y + 11.0), Align2::LEFT_CENTER, "For your car, so it never finds it asleep", look::medium(13.0), FG_3);
            if look::switch(self.ui, "awake", pos2(group.max.x - 16.0 - 27.0, y), on, "Keep this PC awake") {
                clicked = Some(Clicked::Awake(!on));
            }
        }
        let keys = self.area.max.y - 24.0 - KEY_M;
        if let Some((act, label)) = view.main
            && self.keys(keys - 98.0, KEY_M, vec![("main", Key::new(label, Kind::White))]).is_some()
        {
            clicked = Some(Clicked::Act(act));
        }
        let code = Key::new(LINK, if view.main.is_some() { Kind::Graphite } else { Kind::White });
        match view.switch {
            Some((ask, label)) => match self.keys(keys - 34.0, KEY_S, vec![("code", code), ("switch", Key::new(label, Kind::Graphite))]) {
                Some(0) => clicked = Some(Clicked::Code),
                Some(_) => clicked = Some(Clicked::Act(Act::Ask(ask))),
                None => {}
            },
            None if view.main.is_none_or(|(act, _)| act != Act::Repair)
                && !view.rows.is_empty()
                && self.keys(keys - 34.0, KEY_S, vec![("code", code)]).is_some() =>
            {
                clicked = Some(Clicked::Code);
            }
            None => {}
        }

        let foot = self.area.max.y - 8.0 - KEY_S / 2.0;
        look::meta(&painter, pos2(x0, foot), Align2::LEFT_CENTER, &format!("Version {}", crate::VERSION));
        let repair_fits = view.sign != Sign::Playing && view.main.is_none_or(|(act, _)| act != Act::Repair);
        if repair_fits {
            let words = painter.layout_no_wrap("Repair".into(), look::bold(17.0), FG_2).size().x;
            let rect = Rect::from_min_max(pos2(x0 + w + 12.0 - words - 24.0, foot - KEY_S / 2.0), pos2(x0 + w + 12.0, foot + KEY_S / 2.0));
            if Key::new("Repair", Kind::Quiet).show(self.ui, "repair", rect) {
                clicked = Some(Clicked::Act(Act::Repair));
            }
        }
        clicked
    }

    fn steps(&self, steps: &[(String, Mark)], time: f64) {
        const ROW: f32 = 56.0;
        let painter = self.painter();
        let group = Rect::from_min_size(pos2(self.left(), self.top() + BODY), vec2(self.width(), ROW * steps.len() as f32));
        if !steps.is_empty() {
            look::group(&painter, group);
        }
        for (i, (name, mark)) in steps.iter().enumerate() {
            let y = group.min.y + ROW * (i as f32 + 0.5);
            if i > 0 {
                look::divider(&painter, y - ROW / 2.0, group.min.x + 16.0, group.max.x - 16.0);
            }
            let c = pos2(group.min.x + 16.0 + 14.0, y);
            match mark {
                Mark::Done => {
                    painter.circle_filled(c, 14.0, FG);
                    look::glyph(&painter, Glyph::Check, c, 20.0, INK);
                }
                Mark::Active => look::spinner(&painter, c, 11.0, time, FG, LINE_2),
                Mark::Pending => {
                    painter.circle_stroke(c, 13.0, Stroke::new(2.0_f32, FG_3));
                }
            }
            let (font, color) = match mark {
                Mark::Done => (look::medium(17.0), FG_2),
                Mark::Active => (look::bold(17.0), FG),
                Mark::Pending => (look::medium(17.0), FG_3),
            };
            painter.text(pos2(c.x + 14.0 + 12.0, y), Align2::LEFT_CENTER, name, font, color);
        }
    }

    fn code(&mut self, code: Option<&str>, copied: bool) -> bool {
        let painter = self.painter();
        let group = Rect::from_min_size(pos2(self.left(), self.top() + BODY), vec2(self.width(), 96.0));
        look::group(&painter, group);
        let wide = ["Copy", "Copied"].iter().map(|w| painter.layout_no_wrap((*w).into(), look::bold(17.0), FG).size().x).fold(0.0, f32::max);
        let key_w = 16.0 + 24.0 + 8.0 + wide + 16.0;
        let key = Rect::from_min_size(pos2(group.max.x - 24.0 - key_w, group.center().y - KEY_S / 2.0), vec2(key_w, KEY_S));
        match code {
            Some(code) => {
                // As large as fits left of the Copy key (48 at most): never under it.
                let room = key.min.x - 16.0 - (group.min.x + 24.0);
                let natural = look::layout(&painter, code, look::sign(48.0), FG, f32::INFINITY, 1.0, 0.06, egui::Align::LEFT).rect.width();
                let size = if natural > room { (48.0 * room / natural).floor().max(24.0) } else { 48.0 };
                let readout = look::layout(&painter, code, look::sign(size), FG, f32::INFINITY, 1.0, 0.06, egui::Align::LEFT);
                let at = pos2(group.min.x + 24.0, group.center().y - readout.rect.height() / 2.0);
                painter.galley(at, readout, FG);
            }
            None => {
                let still = Rect::from_min_size(pos2(group.min.x + 24.0, group.center().y - 20.0), vec2(key.min.x - group.min.x - 48.0, 40.0));
                painter.rect_filled(still, CornerRadius::same(8), CARD_2);
            }
        }
        let (label, glyph) = if copied { ("Copied", Glyph::Check) } else { ("Copy", Glyph::Copy) };
        Key::new(label, Kind::Graphite).glyph(glyph).enabled(code.is_some()).show(self.ui, "copy", key)
    }

    fn problem(&self, text: &str) {
        let painter = self.painter();
        let inner = self.width() - 16.0 - 20.0 - 12.0 - 16.0;
        let words = look::layout(&painter, text, look::medium(15.0), FG, inner, 1.3, 0.0, egui::Align::LEFT);
        let height = words.rect.height().max(20.0) + 24.0;
        let group = Rect::from_min_size(pos2(self.left(), self.top() + BODY - 32.0), vec2(self.width(), height));
        look::group(&painter, group);
        look::glyph(&painter, Glyph::Alert, pos2(group.min.x + 16.0 + 10.0, group.min.y + 12.0 + 10.0), 20.0, FG);
        painter.galley(pos2(group.min.x + 16.0 + 20.0 + 12.0, group.min.y + 12.0), words, FG);
        let logs = crate::install::logs_dir();
        look::left(
            &painter,
            pos2(group.min.x + 4.0, group.max.y + 12.0),
            &format!("Details are in {}", logs.display()),
            look::medium(14.0),
            FG_3,
            self.width() - 8.0,
            1.3,
        );
    }
}

#[derive(Clone, Copy)]
enum Clicked {
    Act(Act),
    Code,
    Awake(bool),
}

impl eframe::App for App {
    fn clear_color(&self, _visuals: &egui::Visuals) -> [f32; 4] {
        egui::Rgba::from(INK).to_array()
    }

    fn update(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        let (stage, steps, code, error) = {
            let s = self.shared.lock().map(|s| (s.stage, s.steps.clone(), s.code.clone(), s.error.clone()));
            s.unwrap_or((Stage::Failed, Vec::new(), None, Some("internal error".into())))
        };
        let time = ctx.input(|i| i.time);
        let by_the_clock = self.mode == Mode::App;
        if self.want_code.swap(false, std::sync::atomic::Ordering::SeqCst) {
            self.page = Page::Code;
            self.start();
        }
        if !self.styled && !by_the_clock {
            self.styled = style_window();
            ctx.request_repaint();
        }
        let on_status = by_the_clock && self.page == Page::Status;
        if stage == Stage::Working && !on_status {
            ctx.request_repaint();
        }
        let seen = self.link.as_ref().map(|link| link.seen());

        egui::CentralPanel::default().frame(egui::Frame::NONE).show(ctx, |ui| {
            let full = ui.max_rect();
            let painter = ui.painter().clone();
            painter.rect_filled(full, CornerRadius::ZERO, INK);

            let bar = Rect::from_min_size(full.min, vec2(full.width(), BAR));
            let drag = ui.interact(bar, ui.id().with("bar"), Sense::click_and_drag());
            if drag.drag_started_by(egui::PointerButton::Primary) {
                ctx.send_viewport_cmd(egui::ViewportCommand::StartDrag);
            }
            let close = Rect::from_min_size(pos2(full.max.x - 8.0 - KEY_S, full.min.y + 8.0), Vec2::splat(KEY_S));
            look::brand(&painter, pos2(full.min.x + 24.0, close.min.y + KEY_S / 2.0), &self.mark);
            let can_close = by_the_clock || stage != Stage::Working;
            let mut close_now = Key::icon(Glyph::Close, "Close", Kind::Graphite).enabled(can_close).show(ui, "close", close);

            let mut s = Screen { ui, area: full };
            let mut start = false;
            let mut back = false;

            if on_status {
                let seen = seen.unwrap_or_default();
                let awake = match &seen {
                    crate::app::Seen::Answer(status) if status.set_up => Some(status.awake),
                    _ => None,
                };
                let view = crate::app::view(&seen);
                match s.status(&view, awake) {
                    Some(Clicked::Code) => {
                        self.page = Page::Code;
                        start = true;
                    }
                    Some(Clicked::Act(Act::Ask(ask))) => {
                        if let Some(link) = &self.link {
                            link.ask(ask);
                        }
                    }
                    Some(Clicked::Act(Act::Repair)) => crate::app::repair(),
                    Some(Clicked::Awake(on)) => {
                        if let Some(link) = &self.link {
                            link.ask(if on { crate::local::Ask::AwakeOn } else { crate::local::Ask::AwakeOff });
                        }
                    }
                    None => {}
                }
            } else {
                let mode = if by_the_clock { Mode::Code } else { self.mode };
                let keys = s.area.max.y - 24.0 - KEY_M;
                match (mode, stage) {
                    (Mode::Install, Stage::Ready) => {
                        s.picture(PC, Some((Glyph::Pc, INK)), false);
                        s.headline(UNDER_PICTURE, "Gigaplay for PC", "Play this PC’s games on your car’s screen: your Steam library, Epic and Xbox app games, or the whole desktop.");
                        start = s.keys(keys - 52.0, KEY_M, vec![("install", Key::new("Install", Kind::White))]).is_some();
                        let (x, top, w) = (s.x(), s.top(), s.width());
                        look::centred(&painter, pos2(x, top + keys + 20.0), "Also installs Sunshine, the open-source streaming engine, and a controller driver.", look::medium(14.0), FG_3, w, 1.3);
                    }
                    (Mode::Uninstall, Stage::Ready) => {
                        s.picture(PC, Some((Glyph::Pc, INK)), false);
                        s.headline(
                            UNDER_PICTURE,
                            "Remove Gigaplay for PC?",
                            "Your car won’t reach this PC’s games anymore. Sunshine stays installed; remove it from Windows’ installed apps if you don’t need it.",
                        );
                        match s.keys(keys, KEY_M, vec![("cancel", Key::new("Cancel", Kind::Graphite)), ("remove", Key::new("Remove", Kind::White))]) {
                            Some(0) => close_now = true,
                            Some(_) => start = true,
                            None => {}
                        }
                    }
                    (Mode::Code, Stage::Working | Stage::Ready) => {
                        s.headline(HEADLINE, "Your code", "Getting a code for your car…");
                        s.code(None, false);
                        s.keys(keys, KEY_M, vec![("again", Key::new("New code", Kind::Graphite).waiting(true)), ("done", Key::new("Done", Kind::White).enabled(false))]);
                    }
                    (_, Stage::Working | Stage::Ready) => {
                        let (title, sub) = match mode {
                            Mode::Uninstall => ("Removing Gigaplay", "This takes a few seconds."),
                            Mode::Repair => ("Repairing Gigaplay", "About a minute. Keep this window open."),
                            _ => ("Setting things up", "About a minute. Keep this window open."),
                        };
                        s.headline(HEADLINE, title, sub);
                        s.steps(&steps, time);
                    }
                    (Mode::Uninstall | Mode::Repair, Stage::Done) => {
                        let (title, sub, glyph) = if mode == Mode::Repair {
                            ("Gigaplay is repaired", "It’s ready for your car.", Glyph::Wrench)
                        } else {
                            ("Gigaplay for PC is removed", "Thanks for playing.", Glyph::Check)
                        };
                        s.picture(CARD_3, Some((glyph, FG)), false);
                        s.headline(UNDER_PICTURE, title, sub);
                        close_now |= s.keys(keys, KEY_M, vec![("finish", Key::new("Close", Kind::White))]).is_some();
                    }
                    (_, Stage::Done) => {
                        let code = code.unwrap_or_default();
                        let title = if mode == Mode::Install { "Your PC is ready" } else { "Your code" };
                        s.headline(HEADLINE, title, "Type this code in your car");
                        let copied = self.copied_at.is_some_and(|t| time - t < 2.0);
                        if s.code(Some(&code), copied) {
                            ctx.copy_text(code.clone());
                            self.copied_at = Some(time);
                        }
                        if let Some(t) = self.copied_at.filter(|_| copied) {
                            ctx.request_repaint_after(Duration::from_secs_f64((t + 2.0 - time).max(0.0)));
                        }
                        let (x, top, w) = (s.x(), s.top(), s.width());
                        look::centred(&painter, pos2(x, top + BODY + 96.0 + 16.0), "In the car: gigaplay.app, then Games. Type it within an hour; your car stays linked after that.", look::medium(15.0), FG_2, w, 1.3);
                        if mode == Mode::Install {
                            if s.keys(keys, KEY_M, vec![("done", Key::new("Done", Kind::White))]).is_some() {
                                crate::install::open_app();
                                close_now = true;
                            }
                        } else {
                            match s.keys(keys, KEY_M, vec![("again", Key::new("New code", Kind::Graphite).glyph(Glyph::Refresh)), ("done", Key::new("Done", Kind::White))]) {
                                Some(0) => start = true,
                                Some(_) => back = true,
                                None => {}
                            }
                        }
                    }
                    (_, Stage::Failed) => {
                        s.headline(HEADLINE, "That didn’t work", "");
                        s.problem(&error.unwrap_or_default());
                        let leave = if by_the_clock { "Back" } else { "Close" };
                        match s.keys(keys, KEY_M, vec![("back", Key::new(leave, Kind::Graphite)), ("again", Key::new("Try again", Kind::White).glyph(Glyph::Refresh))]) {
                            Some(0) => back = true,
                            Some(_) => start = true,
                            None => {}
                        }
                    }
                }
            }

            if back && by_the_clock {
                self.page = Page::Status;
            } else if back {
                close_now = true;
            }
            if close_now {
                ctx.send_viewport_cmd(egui::ViewportCommand::Close);
            }
            if start {
                self.start();
            }
        });
    }
}
