use std::{
    collections::HashMap,
    io,
    os::windows::io::AsRawHandle,
    process::Command,
    time::{Duration, Instant},
};

use anyhow::{Context, Result, anyhow};
use tokio::{
    io::{AsyncRead, AsyncWrite},
    net::windows::named_pipe::{ClientOptions, NamedPipeClient},
    sync::mpsc,
};
use tracing::{info, warn};

use crate::{
    screenpipe::{self, Ask, Said, What},
    showing::{Id, Screen},
    sunshine::{Area, Mode, Note},
    win,
};

const LOOK_EVERY: Duration = Duration::from_secs(1);
const STUCK_AFTER: Duration = Duration::from_secs(10);
const BACK_WITHIN: Duration = Duration::from_secs(60 * 60);
const PICTURE_SIDE: u32 = 320;
const GAME_EVERY: u32 = 2;

pub fn start() {
    let started = std::env::current_exe().and_then(|exe| win::hidden(Command::new(exe).arg("screens")).spawn());
    if let Err(err) = started {
        warn!("couldn't start the screens' helper: {err}");
    }
}

pub fn run() -> Result<()> {
    let runtime = tokio::runtime::Builder::new_multi_thread().worker_threads(1).enable_all().build()?;
    runtime.block_on(stay(connect, || there(screenpipe::PIPE), &mut Helper::new(desktop::Windows::default())));
    Ok(())
}

/// Nobody starts another one before the next app.
async fn stay<P>(connect: impl AsyncFn() -> io::Result<P>, there: impl Fn() -> bool, helper: &mut Helper<impl Desktop>)
where
    P: AsyncRead + AsyncWrite + Send + 'static,
{
    let mut left: Option<Instant> = None;
    loop {
        match connect().await {
            Ok(pipe) => {
                let began = Instant::now();
                work(pipe, helper).await;
                // A helper it doesn't want is closed at once.
                if began.elapsed() >= LOOK_EVERY {
                    left = None;
                }
            }
            Err(err) if left.is_none() => return info!("the service doesn't take this PC's screens: {err}"),
            Err(_) => {}
        }
        if left.is_none() && !gone(&there).await {
            return;
        }
        let since = *left.get_or_insert_with(Instant::now);
        tokio::time::sleep(LOOK_EVERY).await;
        let stuck = tokio::spawn(stuck());
        helper.look();
        stuck.abort();
        if helper.desktop.note().is_none() || since.elapsed() >= BACK_WITHIN {
            return;
        }
    }
}

/// A service that let us go, or took a newer helper, still has its pipe.
async fn gone(there: &impl Fn() -> bool) -> bool {
    for _ in 0..50 {
        if !there() {
            return true;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    false
}

fn there(pipe: &str) -> bool {
    let name: Vec<u16> = pipe.encode_utf16().chain([0]).collect();
    let free = unsafe { windows_sys::Win32::System::Pipes::WaitNamedPipeW(name.as_ptr(), 1) } != 0;
    free || io::Error::last_os_error().kind() != io::ErrorKind::NotFound
}

/// A call into Windows can hang for good.
async fn stuck() {
    tokio::time::sleep(STUCK_AFTER).await;
    std::process::exit(1);
}

async fn work(pipe: impl AsyncRead + AsyncWrite + Send + 'static, helper: &mut Helper<impl Desktop>) {
    let (mut from, mut to) = tokio::io::split(pipe);
    let (heard, mut asks) = mpsc::unbounded_channel::<Ask>();
    helper.places = None;
    let reading = tokio::spawn(async move {
        while let Ok(frame) = screenpipe::read(&mut from).await {
            if let Ok(ask) = serde_json::from_slice(&frame) {
                let _ = heard.send(ask);
            }
        }
        drop(heard);
        stuck().await;
    });
    let mut look = tokio::time::interval(LOOK_EVERY);
    'on: loop {
        let frames = tokio::select! {
            ask = asks.recv() => match ask {
                Some(ask) => helper.answer(ask),
                None => break,
            },
            _ = look.tick() => helper.look(),
        };
        for frame in frames {
            if screenpipe::write(&mut to, &frame).await.is_err() {
                break 'on;
            }
        }
    }
    helper.leave();
    reading.abort();
}

async fn connect() -> io::Result<NamedPipeClient> {
    const BUSY: i32 = windows_sys::Win32::Foundation::ERROR_PIPE_BUSY as i32;
    let mut tries = 0;
    loop {
        match ClientOptions::new().open(screenpipe::PIPE) {
            Err(err) if err.raw_os_error() == Some(BUSY) && tries < 40 => tries += 1,
            Ok(pipe) if session_of_server(&pipe) != Some(0) => return Err(io::Error::other("a program that isn't a service answers")),
            opened => return opened,
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
}

fn session_of_server(pipe: &impl AsRawHandle) -> Option<u32> {
    let mut session = 0;
    let read = unsafe { windows_sys::Win32::System::Pipes::GetNamedPipeServerSessionId(pipe.as_raw_handle(), &mut session) };
    (read != 0).then_some(session)
}

#[derive(Clone, Copy, PartialEq, Debug)]
struct Found {
    id: Id,
    area: Area,
    hz: (u32, u32),
    card: bool,
}

type Places = Vec<(String, Area)>;

#[derive(Clone, Copy, PartialEq, Debug)]
struct Window {
    area: Area,
    screen: Area,
    game: bool,
}

trait Desktop {
    fn places(&mut self) -> Places;
    /// The main one first.
    fn screens(&mut self) -> Option<Vec<Found>>;
    fn full(&mut self) -> Option<Area>;
    fn note(&mut self) -> Option<Note>;
    fn listed(&mut self, noted: i64) -> Option<Places>;
    fn set(&mut self, wanted: &[Found], save: bool) -> Result<()>;
    fn set_saved(&mut self) -> Result<()>;
    fn picture(&mut self, of: Area, w: u32, h: u32) -> Option<Vec<u8>>;
    fn windows(&mut self) -> Vec<Window>;
}

struct Helper<D> {
    desktop: D,
    places: Option<Places>,
    found: Vec<Found>,
    own: HashMap<Id, Found>,
    recalled: bool,
    away: bool,
    noted: Option<i64>,
    moved: bool,
    follows: bool,
    looks: u32,
    game: Option<Id>,
}

impl<D: Desktop> Helper<D> {
    fn new(desktop: D) -> Self {
        Self {
            desktop,
            places: None,
            found: Vec::new(),
            own: HashMap::new(),
            recalled: false,
            away: false,
            noted: None,
            moved: false,
            follows: false,
            looks: 0,
            game: None,
        }
    }

    fn refresh(&mut self, places: Places) -> bool {
        let found = if places.is_empty() { Some(Vec::new()) } else { self.desktop.screens() };
        let Some(found) = found else { return false };
        self.places = Some(places);
        self.found = found;
        self.meet();
        true
    }

    /// Sunshine made the main screen smaller before we came, and Windows moved its neighbours.
    fn meet(&mut self) {
        let Some(&main) = self.found.first() else { return };
        let note = if self.own.is_empty() { self.desktop.note().filter(|note| note.screens == self.found.len()) } else { None };
        if let Some(Note { main: Mode { w, h, hz }, .. }) = note {
            self.own.insert(main.id, Found { area: Area { w, h, ..main.area }, hz, ..main });
        }
        let own = self.own.entry(main.id).or_insert(main).area;
        for each in &self.found {
            let Area { x, y, w, h } = each.area;
            let (right, below) = (x >= main.area.w as i32, y >= main.area.h as i32);
            let (grown_x, grown_y) = match x + w as i32 <= 0 || y + h as i32 <= 0 {
                false if right => (own.w as i32 - main.area.w as i32, 0),
                false if below => (0, own.h as i32 - main.area.h as i32),
                _ => (0, 0),
            };
            let area = Area { x: own.x + x + grown_x, y: own.y + y + grown_y, w, h };
            self.own.entry(each.id).or_insert(Found { area, ..*each });
        }
    }

    fn see(&mut self, places: Places) -> bool {
        let was = self.found.clone();
        let read = self.refresh(places);
        let ids = |found: &[Found]| found.iter().map(|each| each.id).collect::<Vec<_>>();
        // Sunshine only moves a screen as it sizes one.
        let placed = same_sizes(&was, &self.found) && !same_places(&was, &self.found);
        self.moved |= !was.is_empty() && (placed || ids(&was) != ids(&self.found));
        read
    }

    fn stood(&mut self, sized: &[Found]) -> Option<Vec<Found>> {
        let name = |each: &Found| self.places.iter().flatten().find(|(_, area)| *area == each.area).map(|(name, _)| name);
        let names = self.found.iter().map(name).collect::<Option<Vec<_>>>()?;
        let list = self.desktop.listed(self.noted?)?;
        let place = |(name, each): (&String, &Found)| {
            let same = |(listed, area): &&(String, Area)| listed == name && (area.w, area.h) == (each.area.w, each.area.h);
            list.iter().find(same).map(|&(_, area)| Found { area, ..*each })
        };
        names.into_iter().zip(sized).map(place).collect()
    }

    fn note(&mut self) -> Option<Note> {
        let note = self.desktop.note()?;
        self.noted.get_or_insert(note.written);
        Some(note)
    }

    fn recall(&mut self) {
        if std::mem::replace(&mut self.recalled, true) {
            return;
        }
        let own = self.wanted(None, None);
        for Found { id, area, .. } in self.stood(&own).unwrap_or_default() {
            self.own.entry(id).and_modify(|own| own.area = area);
        }
    }

    /// Windows guesses the places when Sunshine puts the sizes back.
    fn put_in_place(&mut self) -> bool {
        if self.found.len() < 2 {
            return false;
        }
        if self.note().is_some() {
            return false;
        }
        let found = self.found.clone();
        let stood = if std::mem::take(&mut self.moved) { None } else { self.stood(&found) };
        self.noted = None;
        let Some(wanted) = stood.filter(|wanted| !same_places(wanted, &found)) else { return false };
        if (wanted[0].area.x, wanted[0].area.y) != (0, 0) {
            return false;
        }
        match self.desktop.set(&wanted, true) {
            Ok(()) => info!("the screens stand where they stood"),
            Err(err) => warn!("the screens' places: {err:#}"),
        }
        let places = self.desktop.places();
        self.refresh(places)
    }

    fn look(&mut self) -> Vec<Vec<u8>> {
        let places = self.desktop.places();
        let mut frames = Vec::new();
        let seen = self.places.as_ref() != Some(&places) && self.see(places);
        if self.put_in_place() || seen {
            frames.push(self.list());
        }
        self.looks = self.looks.wrapping_add(1);
        if self.follows && self.found.len() > 1 && self.looks.is_multiple_of(GAME_EVERY) {
            let on = playing_on(&self.desktop.windows(), &self.found);
            // Twice in a row: launchers pass by.
            if let Some(game) = on.filter(|_| on == self.game) {
                frames.push(frame(&Said::Game { game }));
            }
            self.game = on;
        }
        frames
    }

    fn list(&self) -> Vec<u8> {
        let screen = |each: &Found| Screen { id: each.id, x: each.area.x, y: each.area.y, w: each.area.w, h: each.area.h, card: each.card };
        frame(&Said::Screens { screens: self.found.iter().map(screen).collect() })
    }

    fn pictures(&mut self, ids: &[Id]) -> Vec<Vec<u8>> {
        let began = Instant::now();
        let mut pictures = Vec::new();
        for each in self.found.iter().filter(|each| ids.contains(&each.id)) {
            let (w, h) = small(each.area);
            let Some(points) = self.desktop.picture(each.area, w, h) else { continue };
            let mut picture = vec![screenpipe::PICTURE];
            picture.extend(each.id.0.to_be_bytes());
            picture.extend(png(w, h, &points));
            if picture.len() <= screenpipe::FRAME {
                pictures.push(picture);
            }
        }
        info!("{} pictures, {} ms", pictures.len(), began.elapsed().as_millis());
        pictures
    }

    fn answer(&mut self, ask: Ask) -> Vec<Vec<u8>> {
        let places = self.desktop.places();
        self.see(places);
        let sized = match ask.what {
            What::Show { id, w, h } => self.show(id, (w, h)),
            What::Own(_) => self.put_back(),
            What::Look(_) => Ok(()),
            What::Pics(ids) => return self.pictures(&ids),
            What::Follow(on) => {
                self.follows = on;
                return Vec::new();
            }
        };
        if let Err(err) = &sized {
            warn!("the screens' sizes: {err:#}");
        }
        let places = self.desktop.places();
        self.refresh(places);
        vec![self.list(), frame(&Said::Done { done: ask.n, ok: sized.is_ok() })]
    }

    fn wanted(&self, shown: Option<(Id, (u32, u32))>, full: Option<Id>) -> Vec<Found> {
        let own = |each: &Found| self.own.get(&each.id).copied().unwrap_or(*each);
        let Some(main) = self.found.first().map(own) else { return Vec::new() };
        let wanted = |each: &Found| {
            let own = own(each);
            let place = Area { x: own.area.x - main.area.x, y: own.area.y - main.area.y, ..own.area };
            match shown {
                _ if full == Some(each.id) => Found { area: Area { w: each.area.w, h: each.area.h, ..place }, ..*each },
                Some((id, (w, h))) if id == each.id && own.area.w >= own.area.h => Found { area: Area { w, h, ..place }, ..*each },
                _ => Found { area: place, ..own },
            }
        };
        self.found.iter().map(wanted).collect()
    }

    fn set(&mut self, wanted: &[Found], save: bool) -> Result<()> {
        if !same_sizes(wanted, &self.found) {
            self.desktop.set(wanted, save)?;
            self.away = true;
            let places = self.desktop.places();
            self.refresh(places);
        }
        Ok(())
    }

    fn show(&mut self, id: Id, car: (u32, u32)) -> Result<()> {
        // Without it Sunshine sized nothing, and would put nothing back.
        let note = self.note().context("Sunshine noted no sizes")?;
        self.recall();
        let main = self.found.first().context("no screen is on")?.id;
        let full = self.desktop.full().and_then(|area| self.found.iter().find(|each| each.area == area)).map(|each| each.id);
        let mut result = Ok(());
        for shown in [id, main] {
            if shown == main && note.screens == self.found.len() && full.is_none() {
                if self.away {
                    self.desktop.set_saved()?;
                    self.away = false;
                }
                break;
            }
            let wanted = self.wanted(Some((shown, car)), full);
            // Sunshine saves at the end only if a size differs.
            let own = self.wanted(None, None);
            if same_sizes(&wanted, &own) {
                continue;
            }
            match self.set(&wanted, false) {
                Ok(()) if same_sizes(&self.found, &own) => result = Err(anyhow!("Windows keeps the size it had")),
                Ok(()) => break,
                Err(err) => result = Err(err),
            }
        }
        result
    }

    fn put_back(&mut self) -> Result<()> {
        if self.note().is_some() {
            self.recall();
            let own = self.wanted(None, None);
            self.set(&own, true)?;
        }
        self.away = false;
        Ok(())
    }

    fn leave(&mut self) {
        if std::mem::take(&mut self.away)
            && self.desktop.note().is_some()
            && let Err(err) = self.desktop.set_saved()
        {
            warn!("the screens' saved sizes: {err:#}");
        }
        let places = self.desktop.places();
        self.see(places);
        self.put_in_place();
    }
}

fn same_sizes(these: &[Found], those: &[Found]) -> bool {
    these.iter().map(|each| (each.area.w, each.area.h)).eq(those.iter().map(|each| (each.area.w, each.area.h)))
}

fn same_places(these: &[Found], those: &[Found]) -> bool {
    these.iter().map(|each| each.area).eq(those.iter().map(|each| each.area))
}

fn playing_on(windows: &[Window], found: &[Found]) -> Option<Id> {
    let size = |area: Area| u64::from(area.w) * u64::from(area.h);
    let largest = |game: bool| {
        let fits =
            |window: &&Window| window.game == game && if game { size(window.area) * 4 >= size(window.screen) } else { covers(window.area, window.screen) };
        windows.iter().filter(fits).max_by_key(|window| size(window.area))
    };
    let window = largest(true).or_else(|| largest(false))?;
    found.iter().find(|each| each.area == window.screen).map(|each| each.id)
}

fn covers(window: Area, screen: Area) -> bool {
    let end = |area: Area| (area.x + area.w as i32, area.y + area.h as i32);
    window.x <= screen.x && window.y <= screen.y && end(window).0 >= end(screen).0 && end(window).1 >= end(screen).1
}

fn small(of: Area) -> (u32, u32) {
    let longer = of.w.max(of.h).max(PICTURE_SIDE);
    let side = |length: u32| (length * PICTURE_SIDE / longer).max(1);
    (side(of.w), side(of.h))
}

fn png(w: u32, h: u32, points: &[u8]) -> Vec<u8> {
    const UP: u8 = 2;
    let across = w as usize * 3;
    let (mut above, mut rows) = (vec![0; across], Vec::with_capacity((across + 1) * h as usize));
    for row in points.chunks_exact(w as usize * 4) {
        let colors: Vec<u8> = row.as_chunks::<4>().0.iter().flat_map(|&[b, g, r, _]| [r, g, b]).collect();
        rows.push(UP);
        rows.extend(colors.iter().zip(&above).map(|(here, above)| here.wrapping_sub(*above)));
        above = colors;
    }
    let mut out = b"\x89PNG\r\n\x1a\n".to_vec();
    let mut chunk = |kind: &[u8; 4], data: &[u8]| {
        out.extend((data.len() as u32).to_be_bytes());
        let from = out.len();
        out.extend(kind);
        out.extend(data);
        out.extend(crc32(&out[from..]).to_be_bytes());
    };
    let size = [w.to_be_bytes(), h.to_be_bytes()].concat();
    chunk(b"IHDR", &[&size[..], &[8, 2, 0, 0, 0]].concat());
    chunk(b"IDAT", &miniz_oxide::deflate::compress_to_vec_zlib(&rows, 6));
    chunk(b"IEND", &[]);
    out
}

fn crc32(bytes: &[u8]) -> u32 {
    !bytes.iter().fold(u32::MAX, |crc, &byte| (0..8).fold(crc ^ u32::from(byte), |crc, _| crc >> 1 ^ (0xEDB8_8320 & (crc & 1).wrapping_neg())))
}

fn frame(said: &Said) -> Vec<u8> {
    serde_json::to_vec(said).unwrap_or_default()
}

mod desktop {
    use std::collections::HashSet;

    use anyhow::{Context, Result, bail, ensure};
    use windows_sys::Win32::{
        Devices::Display::{
            DISPLAYCONFIG_DEVICE_INFO_GET_TARGET_NAME, DISPLAYCONFIG_MODE_INFO, DISPLAYCONFIG_MODE_INFO_TYPE_SOURCE, DISPLAYCONFIG_PATH_INFO,
            DISPLAYCONFIG_RATIONAL, DISPLAYCONFIG_TARGET_DEVICE_NAME, DisplayConfigGetDeviceInfo, GetDisplayConfigBufferSizes, QDC_ONLY_ACTIVE_PATHS,
            QDC_VIRTUAL_MODE_AWARE, QueryDisplayConfig, SDC_ALLOW_CHANGES, SDC_APPLY, SDC_SAVE_TO_DATABASE, SDC_USE_DATABASE_CURRENT,
            SDC_USE_SUPPLIED_DISPLAY_CONFIG, SDC_VIRTUAL_MODE_AWARE, SetDisplayConfig,
        },
        Foundation::{BOOL, ERROR_INSUFFICIENT_BUFFER, ERROR_SUCCESS, HWND, LPARAM, RECT},
        Graphics::Gdi::{
            BITMAPINFO, BITMAPINFOHEADER, CreateCompatibleBitmap, CreateCompatibleDC, DIB_RGB_COLORS, DISPLAYCONFIG_PATH_MODE_IDX_INVALID, DeleteDC,
            DeleteObject, EnumDisplayMonitors, GetDC, GetDIBits, GetMonitorInfoW, HALFTONE, HDC, HMONITOR, MONITOR_DEFAULTTONEAREST, MONITORINFO,
            MONITORINFOEXW, MonitorFromWindow, ReleaseDC, SRCCOPY, SelectObject, SetStretchBltMode, StretchBlt,
        },
        UI::{
            Shell::{QUNS_BUSY, QUNS_RUNNING_D3D_FULL_SCREEN, SHQueryUserNotificationState},
            WindowsAndMessaging::{GW_OWNER, GetForegroundWindow, GetWindow, GetWindowRect, IsIconic, IsWindowVisible},
        },
    };

    use super::{Area, Desktop, Found, Id, Note, Places, Window, covers};
    use crate::{closer, win};

    const LOG: u64 = 8 << 20;

    #[derive(Default)]
    pub struct Windows {
        started: Option<closer::Started>,
    }

    impl Desktop for Windows {
        fn places(&mut self) -> Places {
            unsafe extern "system" fn call(monitor: HMONITOR, _: HDC, _: *mut RECT, data: LPARAM) -> BOOL {
                let places = unsafe { &mut *(data as *mut Places) };
                if let Some((name, area)) = place(monitor).filter(|(name, _)| name != NOT_CONNECTED) {
                    places.push((name, area));
                }
                1
            }
            let mut places = Places::new();
            unsafe { EnumDisplayMonitors(std::ptr::null_mut(), std::ptr::null(), Some(call), &mut places as *mut Places as LPARAM) };
            places
        }

        fn screens(&mut self) -> Option<Vec<Found>> {
            Layout::read().ok()?.found(device_path)
        }

        fn full(&mut self) -> Option<Area> {
            let mut state = 0;
            let asked = unsafe { SHQueryUserNotificationState(&mut state) } == 0;
            if !asked || !matches!(state, QUNS_RUNNING_D3D_FULL_SCREEN | QUNS_BUSY) {
                return None;
            }
            on_screen(unsafe { GetForegroundWindow() }).filter(|&(window, screen)| covers(window, screen)).map(|(_, screen)| screen)
        }

        fn note(&mut self) -> Option<Note> {
            crate::sunshine::note()
        }

        fn listed(&mut self, noted: i64) -> Option<Places> {
            crate::sunshine::listed(&crate::sunshine::log_tail(LOG).ok()?, noted)
        }

        fn set(&mut self, wanted: &[Found], save: bool) -> Result<()> {
            let mut layout = Layout::read()?;
            layout.arrange(wanted, device_path).context("Windows doesn't name the screens")?;
            let kept = if save { SDC_SAVE_TO_DATABASE } else { 0 };
            let flags = SDC_APPLY | SDC_USE_SUPPLIED_DISPLAY_CONFIG | SDC_ALLOW_CHANGES | SDC_VIRTUAL_MODE_AWARE | kept;
            let set = unsafe { SetDisplayConfig(layout.paths.len() as u32, layout.paths.as_ptr(), layout.modes.len() as u32, layout.modes.as_ptr(), flags) };
            ensure!(set == 0, "Windows doesn't take them ({set})");
            Ok(())
        }

        fn set_saved(&mut self) -> Result<()> {
            let set = unsafe { SetDisplayConfig(0, std::ptr::null(), 0, std::ptr::null(), SDC_APPLY | SDC_USE_DATABASE_CURRENT) };
            ensure!(set == 0, "Windows doesn't go back to the saved ones ({set})");
            Ok(())
        }

        fn picture(&mut self, of: Area, w: u32, h: u32) -> Option<Vec<u8>> {
            copied(of, w as i32, h as i32)
        }

        fn windows(&mut self) -> Vec<Window> {
            let games = self.started.get_or_insert_with(closer::Started::now).processes();
            let steam: HashSet<u32> =
                win::processes().into_iter().filter(|(_, name)| name.eq_ignore_ascii_case("steamwebhelper.exe")).map(|(pid, _)| pid).collect();
            let mut windows = Vec::new();
            win::each_window(|window| {
                let pid = win::window_process(window);
                let game = games.contains(&pid);
                let shown = || unsafe { IsWindowVisible(window) != 0 && IsIconic(window) == 0 && GetWindow(window, GW_OWNER).is_null() };
                if (game || steam.contains(&pid))
                    && shown()
                    && let Some((area, screen)) = on_screen(window)
                {
                    windows.push(Window { area, screen, game });
                }
                true
            });
            windows
        }
    }

    fn copied(of: Area, w: i32, h: i32) -> Option<Vec<u8>> {
        let mut info: BITMAPINFO = unsafe { std::mem::zeroed() };
        info.bmiHeader.biSize = size_of::<BITMAPINFOHEADER>() as u32;
        (info.bmiHeader.biWidth, info.bmiHeader.biHeight) = (w, -h);
        (info.bmiHeader.biPlanes, info.bmiHeader.biBitCount) = (1, 32);
        let mut points = vec![0; w as usize * h as usize * 4];
        let read = unsafe {
            let screen = GetDC(std::ptr::null_mut());
            let memory = CreateCompatibleDC(screen);
            let bitmap = CreateCompatibleBitmap(screen, w, h);
            let before = SelectObject(memory, bitmap);
            SetStretchBltMode(memory, HALFTONE);
            let copied = StretchBlt(memory, 0, 0, w, h, screen, of.x, of.y, of.w as i32, of.h as i32, SRCCOPY) != 0;
            SelectObject(memory, before);
            let read = copied && GetDIBits(memory, bitmap, 0, h as u32, points.as_mut_ptr().cast(), &mut info, DIB_RGB_COLORS) == h;
            DeleteObject(bitmap);
            DeleteDC(memory);
            ReleaseDC(std::ptr::null_mut(), screen);
            read
        };
        read.then_some(points)
    }

    /// What Windows lists while no monitor is on.
    const NOT_CONNECTED: &str = "WinDisc";

    fn area(rect: &RECT) -> Area {
        Area { x: rect.left, y: rect.top, w: (rect.right - rect.left).max(0) as u32, h: (rect.bottom - rect.top).max(0) as u32 }
    }

    fn place(monitor: HMONITOR) -> Option<(String, Area)> {
        let mut info: MONITORINFOEXW = unsafe { std::mem::zeroed() };
        info.monitorInfo.cbSize = size_of::<MONITORINFOEXW>() as u32;
        let read = unsafe { GetMonitorInfoW(monitor, (&mut info as *mut MONITORINFOEXW).cast::<MONITORINFO>()) } != 0;
        read.then(|| (unsafe { win::text(info.szDevice.as_ptr()) }, area(&info.monitorInfo.rcMonitor)))
    }

    fn on_screen(window: HWND) -> Option<(Area, Area)> {
        let mut rect: RECT = unsafe { std::mem::zeroed() };
        let (_, screen) = place(unsafe { MonitorFromWindow(window, MONITOR_DEFAULTTONEAREST) })?;
        (unsafe { GetWindowRect(window, &mut rect) } != 0).then(|| (area(&rect), screen))
    }

    fn device_path(path: &DISPLAYCONFIG_PATH_INFO) -> Option<String> {
        let mut name: DISPLAYCONFIG_TARGET_DEVICE_NAME = unsafe { std::mem::zeroed() };
        name.header.r#type = DISPLAYCONFIG_DEVICE_INFO_GET_TARGET_NAME;
        name.header.size = size_of::<DISPLAYCONFIG_TARGET_DEVICE_NAME>() as u32;
        name.header.adapterId = path.targetInfo.adapterId;
        name.header.id = path.targetInfo.id;
        let read = unsafe { DisplayConfigGetDeviceInfo(&mut name.header) } == 0;
        Some(unsafe { win::text(name.monitorDevicePath.as_ptr()) }).filter(|path| read && !path.is_empty())
    }

    pub struct Layout {
        pub paths: Vec<DISPLAYCONFIG_PATH_INFO>,
        pub modes: Vec<DISPLAYCONFIG_MODE_INFO>,
    }

    struct Source {
        path: usize,
        mode: usize,
        area: Area,
        id: Id,
        chip: (i32, u32),
    }

    impl Layout {
        fn read() -> Result<Self> {
            const WHICH: u32 = QDC_ONLY_ACTIVE_PATHS | QDC_VIRTUAL_MODE_AWARE;
            for _ in 0..5 {
                let (mut paths, mut modes) = (0, 0);
                let sized = unsafe { GetDisplayConfigBufferSizes(WHICH, &mut paths, &mut modes) };
                ensure!(sized == ERROR_SUCCESS, "Windows doesn't list the screens ({sized})");
                let mut layout =
                    Self { paths: vec![unsafe { std::mem::zeroed() }; paths as usize], modes: vec![unsafe { std::mem::zeroed() }; modes as usize] };
                let read =
                    unsafe { QueryDisplayConfig(WHICH, &mut paths, layout.paths.as_mut_ptr(), &mut modes, layout.modes.as_mut_ptr(), std::ptr::null_mut()) };
                if read == ERROR_INSUFFICIENT_BUFFER {
                    continue;
                }
                ensure!(read == ERROR_SUCCESS, "Windows doesn't list the screens ({read})");
                layout.paths.truncate(paths as usize);
                layout.modes.truncate(modes as usize);
                return Ok(layout);
            }
            bail!("the screens change all the time")
        }

        /// Mirrored screens share a place, and the first one's id.
        fn sources(&self, name: impl Fn(&DISPLAYCONFIG_PATH_INFO) -> Option<String>) -> Option<Vec<Source>> {
            let mut all: Vec<Source> = Vec::new();
            for (path, info) in self.paths.iter().enumerate() {
                // The upper half is the index of the source's mode.
                let mode = (unsafe { info.sourceInfo.Anonymous.modeInfoIdx } >> 16) as usize;
                let Some(found) = self.modes.get(mode).filter(|found| found.infoType == DISPLAYCONFIG_MODE_INFO_TYPE_SOURCE) else { continue };
                let source = unsafe { found.Anonymous.sourceMode };
                let area = Area { x: source.position.x, y: source.position.y, w: source.width, h: source.height };
                let same = all.iter().find(|other| (other.area.x, other.area.y) == (area.x, area.y));
                let id = match same {
                    Some(other) => other.id,
                    None => Id::of(&name(info)?),
                };
                let chip = (info.sourceInfo.adapterId.HighPart, info.sourceInfo.adapterId.LowPart);
                all.push(Source { path, mode, area, id, chip });
            }
            Some(all)
        }

        pub fn found(&self, name: impl Fn(&DISPLAYCONFIG_PATH_INFO) -> Option<String>) -> Option<Vec<Found>> {
            let mut all = self.sources(name)?;
            let mut seen = HashSet::new();
            all.retain(|source| seen.insert(source.id));
            let main = |source: &Source| (source.area.x, source.area.y) == (0, 0);
            let chip = all.iter().find(|source| main(source)).map(|source| source.chip);
            all.sort_by_key(|source| (!main(source), Some(source.chip) != chip, self.paths[source.path].sourceInfo.id));
            let found = |source: &Source| {
                let hz = self.paths[source.path].targetInfo.refreshRate;
                Found { id: source.id, area: source.area, hz: (hz.Numerator, hz.Denominator), card: Some(source.chip) == chip }
            };
            Some(all.iter().map(found).collect())
        }

        pub fn arrange(&mut self, wanted: &[Found], name: impl Fn(&DISPLAYCONFIG_PATH_INFO) -> Option<String>) -> Option<()> {
            for source in self.sources(name)? {
                let Some(each) = wanted.iter().find(|each| each.id == source.id) else { continue };
                let mode = unsafe { &mut self.modes[source.mode].Anonymous.sourceMode };
                // Without it Windows picks a place once a neighbour grows.
                (mode.position.x, mode.position.y) = (each.area.x, each.area.y);
                if (mode.width, mode.height) == (each.area.w, each.area.h) {
                    continue;
                }
                (mode.width, mode.height) = (each.area.w, each.area.h);
                let target = &mut self.paths[source.path].targetInfo;
                target.refreshRate = DISPLAYCONFIG_RATIONAL { Numerator: each.hz.0, Denominator: each.hz.1 };
                // Windows picks the monitor's own timing for the new size.
                target.Anonymous.modeInfoIdx = DISPLAYCONFIG_PATH_MODE_IDX_INVALID;
            }
            Some(())
        }
    }
}

#[cfg(test)]
mod tests {
    use anyhow::bail;
    use serde_json::{Value, json};
    use windows_sys::Win32::{
        Devices::Display::{DISPLAYCONFIG_MODE_INFO, DISPLAYCONFIG_MODE_INFO_TYPE_SOURCE, DISPLAYCONFIG_MODE_INFO_TYPE_TARGET, DISPLAYCONFIG_PATH_INFO},
        Foundation::LUID,
    };

    use super::{desktop::Layout, *};

    const MAIN: Id = Id(1);
    const SIDE: Id = Id(2);
    const THIRD: Id = Id(3);
    const CAR: (u32, u32) = (1024, 768);

    /// No real screen is listed, sized or copied in a test.
    #[derive(Default, Clone)]
    struct Fake {
        on: Vec<Found>,
        saved: Vec<Found>,
        noted: Vec<Found>,
        listed: Vec<(i64, Places)>,
        written: i64,
        read: usize,
        ends_at: Option<u32>,
        full: Option<Id>,
        refused: Option<(u32, u32)>,
        ignored: Option<(u32, u32)>,
        locked: bool,
        silent: bool,
        windows: Vec<Window>,
        did: Vec<String>,
    }

    impl Fake {
        /// As seen on Windows Server 2025; the corners are a guess.
        fn stand(&mut self) {
            let Some(main) = self.on.first().map(|main| (main.area.w as i32, main.area.h as i32)) else { return };
            for area in self.on[1..].iter_mut().map(|each| &mut each.area) {
                let (w, h) = (area.w as i32, area.h as i32);
                let middle = (area.x * 2 + w - main.0, area.y * 2 + h - main.1);
                let beside = area.x >= main.0 || area.x + w <= 0;
                let over = !beside && area.y < main.1 && area.y + h > 0;
                if over && middle.0.abs() * (main.1 + h) >= middle.1.abs() * (main.0 + w) {
                    area.x = if middle.0 > 0 { main.0 } else { -w };
                } else if !beside {
                    area.y = if middle.1 > 0 { main.1 } else { -h };
                }
            }
            let mut row: Vec<&mut Area> = self.on[1..].iter_mut().map(|each| &mut each.area).collect();
            row.sort_by_key(|area| area.x.abs());
            let (mut right, mut left) = (main.0, 0);
            for area in row {
                if area.x >= main.0 || area.x + area.w as i32 <= 0 {
                    area.y = area.y.clamp(-(area.h as i32), main.1);
                }
                if area.x >= main.0 {
                    area.x = right;
                    right += area.w as i32;
                } else if area.x + area.w as i32 <= 0 {
                    left -= area.w as i32;
                    area.x = left;
                }
            }
        }

        fn sunshine_starts(&mut self) {
            self.noted = self.on.clone();
            let list = self.places();
            self.written += 1;
            self.listed.push((self.written, list));
            (self.on[0].area.w, self.on[0].area.h) = CAR;
            self.stand();
            self.saved = self.on.clone();
        }

        fn sunshine_ends(&mut self) {
            let same = |a: &Found, b: &Found| (a.area.w, a.area.h, a.hz) == (b.area.w, b.area.h, b.hz);
            let own = |each: &Found| self.noted.iter().find(|noted| noted.id == each.id).copied();
            if self.on.len() != self.noted.len() {
                return;
            }
            if !self.on.iter().all(|each| own(each).is_some_and(|own| same(each, &own))) {
                let sized = |each: &Found| own(each).map(|own| Found { area: Area { w: own.area.w, h: own.area.h, ..each.area }, ..own }).unwrap();
                self.on = self.on.iter().map(sized).collect();
                self.stand();
                self.saved = self.on.clone();
            }
            self.noted.clear();
        }

        fn windows_restarts(&mut self) {
            self.on = self.saved.clone();
        }
    }

    impl Desktop for Fake {
        fn places(&mut self) -> Places {
            self.ends_at = self.ends_at.map(|looks| looks - 1);
            if self.ends_at.take_if(|looks| *looks == 0).is_some() {
                self.sunshine_ends();
            }
            self.on.iter().map(|each| (String::from(each.id), each.area)).collect()
        }

        fn screens(&mut self) -> Option<Vec<Found>> {
            (!self.silent).then(|| self.on.clone())
        }

        fn full(&mut self) -> Option<Area> {
            self.on.iter().find(|each| Some(each.id) == self.full).map(|each| each.area)
        }

        fn note(&mut self) -> Option<Note> {
            let main = self.noted.first()?;
            Some(Note { main: Mode { w: main.area.w, h: main.area.h, hz: main.hz }, screens: self.noted.len(), written: self.written })
        }

        fn listed(&mut self, noted: i64) -> Option<Places> {
            self.read += 1;
            self.listed.iter().find(|(at, _)| *at == noted).map(|(_, list)| list.clone())
        }

        fn set(&mut self, wanted: &[Found], save: bool) -> Result<()> {
            let sizes: Vec<String> = wanted.iter().map(|each| format!("{} {}x{}", each.id.0, each.area.w, each.area.h)).collect();
            self.did.push(format!("{}{}", sizes.join(", "), if save { ", saved" } else { "" }));
            if self.locked || wanted.iter().any(|each| each.id != MAIN && Some((each.area.w, each.area.h)) == self.refused) {
                bail!("refused");
            }
            assert_eq!((wanted[0].area.x, wanted[0].area.y), (0, 0), "Windows wants a main screen");
            let taken = |(was, each): (&Found, &Found)| {
                let ignored = each.id != MAIN && Some((each.area.w, each.area.h)) == self.ignored;
                if ignored { Found { area: Area { w: was.area.w, h: was.area.h, ..each.area }, ..*was } } else { *each }
            };
            self.on = self.on.iter().zip(wanted).map(taken).collect();
            self.stand();
            if save {
                self.saved = self.on.clone();
            }
            Ok(())
        }

        fn picture(&mut self, of: Area, w: u32, h: u32) -> Option<Vec<u8>> {
            self.did.push(format!("{w}x{h} of {}x{} at {}", of.w, of.h, of.x));
            (!self.locked).then(|| vec![7; w as usize * h as usize * 4])
        }

        fn windows(&mut self) -> Vec<Window> {
            self.did.push("windows".into());
            self.windows.clone()
        }

        fn set_saved(&mut self) -> Result<()> {
            self.did.push("saved ones".into());
            if self.locked {
                bail!("refused");
            }
            self.on = self.saved.clone();
            Ok(())
        }
    }

    fn found(id: Id, x: i32, y: i32, w: u32, h: u32) -> Found {
        Found { id, area: Area { x, y, w, h }, hz: if id == MAIN { (144, 1) } else { (60, 1) }, card: true }
    }

    fn pc(others: &[Found]) -> Helper<Fake> {
        started(&[&[found(MAIN, 0, 0, 2560, 1440)], others].concat(), true)
    }

    fn started(screens: &[Found], logs: bool) -> Helper<Fake> {
        let mut desktop = Fake { on: screens.to_vec(), ..Fake::default() };
        desktop.sunshine_starts();
        if !logs {
            desktop.listed.clear();
        }
        let mut helper = Helper::new(desktop);
        assert_eq!(helper.look().len(), 1);
        helper
    }

    fn two() -> Helper<Fake> {
        pc(&[found(SIDE, 2560, 0, 1920, 1080)])
    }

    fn said(frames: &[Vec<u8>]) -> Vec<Value> {
        frames.iter().map(|frame| serde_json::from_slice(frame).unwrap()).collect()
    }

    fn ask(helper: &mut Helper<Fake>, what: What) -> bool {
        let said = said(&helper.answer(Ask { n: 7, what }));
        assert_eq!((said.len(), said[1]["done"].as_u64()), (2, Some(7)));
        let sizes: Vec<_> = said[0]["screens"].as_array().unwrap().iter().map(|s| (s["w"].as_u64().unwrap() as u32, s["h"].as_u64().unwrap() as u32)).collect();
        assert_eq!(sizes, now(helper), "a fresh list with each answer");
        said[1]["ok"].as_bool().unwrap()
    }

    /// After End, a kill or a power cut.
    fn all_comes_back(helper: &Helper<Fake>) {
        let areas = |screens: &[Found]| screens.iter().map(|each| (each.id, each.area)).collect::<Vec<_>>();
        let was = areas(&helper.desktop.noted);
        for power_cut in [false, true] {
            let mut desktop = helper.desktop.clone();
            if power_cut {
                desktop.windows_restarts();
            }
            desktop.sunshine_ends();
            assert_eq!(areas(&desktop.on), was, "power cut: {power_cut}");
            desktop.windows_restarts();
            assert_eq!(areas(&desktop.on), was, "power cut: {power_cut}, and Windows started again");
        }
    }

    fn show(helper: &mut Helper<Fake>, id: Id) -> bool {
        let ok = ask(helper, What::Show { id, w: CAR.0, h: CAR.1 });
        if helper.desktop.on.len() == helper.desktop.noted.len() {
            all_comes_back(helper);
        }
        ok
    }

    fn now(helper: &Helper<Fake>) -> Vec<(u32, u32)> {
        helper.desktop.on.iter().map(|each| (each.area.w, each.area.h)).collect()
    }

    #[test]
    fn one_screen_is_told_once_and_never_sized() {
        let mut helper = pc(&[]);
        assert!(helper.look().is_empty() && helper.look().is_empty());
        assert!(show(&mut helper, MAIN) && ask(&mut helper, What::Look(true)));
        helper.desktop.read = 0;
        helper.desktop.sunshine_ends();
        helper.look();
        helper.leave();
        assert!(helper.desktop.did.is_empty() && helper.desktop.read == 0);
    }

    #[test]
    fn a_change_is_told_and_a_question_windows_doesnt_answer_is_asked_again() {
        let mut helper = two();
        assert_eq!(
            said(&[helper.list()])[0],
            json!({ "screens": [
            { "id": "00000001", "x": 0, "y": 0, "w": 1024, "h": 768, "card": true },
            { "id": "00000002", "x": 1024, "y": 0, "w": 1920, "h": 1080, "card": true },
        ] })
        );
        helper.desktop.on.pop();
        helper.desktop.silent = true;
        assert!(helper.look().is_empty() && helper.found.len() == 2, "it isn't none");
        helper.desktop.silent = false;
        assert_eq!(said(&helper.look())[0]["screens"].as_array().unwrap().len(), 1);
        helper.desktop.on.clear();
        assert_eq!(said(&helper.look()), [json!({ "screens": [] })]);
    }

    #[test]
    fn the_shown_screen_has_the_cars_size_and_every_other_one_its_own() {
        let mut helper = pc(&[found(SIDE, 2560, 0, 1920, 1080), found(THIRD, 4480, 0, 3440, 1440)]);
        all_comes_back(&helper);
        assert!(show(&mut helper, SIDE));
        assert_eq!(now(&helper), [(2560, 1440), CAR, (3440, 1440)]);
        assert!(show(&mut helper, SIDE), "right already");
        assert!(show(&mut helper, THIRD));
        assert_eq!(now(&helper), [(2560, 1440), (1920, 1080), CAR]);
        assert!(show(&mut helper, MAIN));
        assert_eq!(now(&helper), [CAR, (1920, 1080), (3440, 1440)]);
        assert_eq!(
            helper.desktop.did,
            ["1 2560x1440, 2 1024x768, 3 3440x1440", "1 2560x1440, 2 1920x1080, 3 1024x768", "saved ones"],
            "one call each, none of them kept"
        );
        assert!(show(&mut helper, MAIN));
        helper.leave();
        assert_eq!(helper.desktop.did.len(), 3);
    }

    #[test]
    fn a_neighbour_stays_on_its_side() {
        for (x, y) in [(2560, 0), (2560, 360), (-1920, 0), (0, -1080), (300, -1080), (0, 1440)] {
            let mut helper = pc(&[found(SIDE, x, y, 1920, 1080)]);
            let place = |helper: &Helper<Fake>| (helper.desktop.on[1].area.x, helper.desktop.on[1].area.y);
            let there = (if x < 0 { -1024 } else { x }, if y < 0 { -768 } else { y });
            for _ in 0..2 {
                assert!(show(&mut helper, SIDE));
                assert_eq!((place(&helper), now(&helper)), (there, vec![(2560, 1440), CAR]), "{x},{y}");
                assert!(show(&mut helper, MAIN));
                assert_eq!(helper.desktop.on, helper.desktop.saved);
            }
        }
    }

    #[test]
    fn a_neighbour_past_the_small_main_screen_comes_back_to_its_true_place() {
        let main = found(MAIN, 0, 0, 3840, 2160);
        for (x, y, guess) in [(3840, 1080, (3840, 768)), (2600, -1080, (1024, -768)), (2600, 2160, (3840, 768)), (-1920, 1080, (-1024, 768))] {
            let screens = [main, found(SIDE, x, y, 1920, 1080)];
            let mut helper = started(&screens, true);
            let small = helper.desktop.on.iter().map(|each| (String::from(each.id), each.area)).collect();
            helper.desktop.listed.push((9, small));
            assert!(ask(&mut helper, What::Show { id: SIDE, w: CAR.0, h: CAR.1 }));
            let place = |helper: &Helper<Fake>| (helper.desktop.on[1].area.x, helper.desktop.on[1].area.y);
            assert_eq!(place(&helper), (x.max(-1024), y.max(-768)), "the log says where it was");
            helper.desktop.sunshine_ends();
            helper.desktop.windows_restarts();
            assert_eq!(helper.desktop.on, screens);

            let mut guessed = started(&screens, false);
            assert!(ask(&mut guessed, What::Show { id: SIDE, w: CAR.0, h: CAR.1 }));
            assert_eq!(place(&guessed), guess, "{x},{y}: on one side of the main one, touching it");
        }
        let mut other = started(&[main, found(SIDE, 3840, 1080, 1920, 1080)], true);
        other.desktop.listed[0].1[1].1.w = 1280;
        assert!(ask(&mut other, What::Show { id: SIDE, w: CAR.0, h: CAR.1 }));
        assert_eq!(other.desktop.on[1].area.y, 768, "another size: another desk");
    }

    const TALL: Found = Found { id: MAIN, area: Area { x: 0, y: 0, w: 3840, h: 2160 }, hz: (144, 1), card: true };

    fn beside_its_lower_half() -> (Vec<Found>, Helper<Fake>) {
        let screens = vec![TALL, found(SIDE, 3840, 1080, 1920, 1080)];
        (screens.clone(), started(&screens, true))
    }

    #[test]
    fn every_screen_stands_where_it_stood_once_sunshine_has_put_the_sizes_back() {
        for (x, y) in [(3840, 1080), (3840, 1500), (2600, -1080), (2600, 2160), (-1920, 1080), (3840, 0)] {
            let screens = [TALL, found(SIDE, x, y, 1920, 1080)];
            for tapped in [&[][..], &[SIDE], &[SIDE, MAIN]] {
                for seen in [true, false] {
                    let mut helper = started(&screens, true);
                    for &id in tapped {
                        assert!(ask(&mut helper, What::Show { id, w: CAR.0, h: CAR.1 }));
                    }
                    let resumed = helper.desktop.places();
                    helper.desktop.listed.push((9, resumed));
                    helper.look();
                    let did = helper.desktop.did.len();
                    helper.desktop.sunshine_ends();
                    let wrong = helper.desktop.on != screens;
                    if seen {
                        assert_eq!(said(&helper.look())[0]["screens"][1]["y"], json!(y), "the list has the true place");
                    }
                    helper.leave();
                    assert_eq!((&helper.desktop.on[..], &helper.desktop.saved[..]), (&screens[..], &screens[..]), "{x},{y}, {tapped:?}");
                    assert_eq!(helper.desktop.did.len() - did, usize::from(wrong), "{x},{y}, {tapped:?}: once, and only if it must");
                }
            }
        }
        let (_, mut helper) = beside_its_lower_half();
        helper.desktop.sunshine_ends();
        assert_ne!(helper.desktop.on[1].area.y, 1080, "this one does go wrong");
    }

    #[test]
    fn a_place_somebody_chose_since_is_left_alone() {
        let ends = |change: &dyn Fn(&mut Helper<Fake>)| {
            let (_, mut helper) = beside_its_lower_half();
            helper.look();
            change(&mut helper);
            let did = helper.desktop.did.len();
            helper.desktop.sunshine_ends();
            helper.look();
            helper.leave();
            helper.desktop.did.len() - did
        };
        assert_eq!(ends(&|_| {}), 1);
        let to_the_left = |helper: &mut Helper<Fake>| (helper.desktop.on[1].area.x, helper.desktop.on[1].area.y) = (-1920, 0);
        let moves = |helper: &mut Helper<Fake>| {
            to_the_left(helper);
            helper.look();
        };
        assert_eq!(ends(&moves), 0, "in Windows' settings, during the stream");
        let moves_before_a_tap = |helper: &mut Helper<Fake>| {
            to_the_left(helper);
            ask(helper, What::Look(true));
        };
        assert_eq!(ends(&moves_before_a_tap), 0);
        let goes = |helper: &mut Helper<Fake>| {
            let side = helper.desktop.on.pop().unwrap();
            helper.look();
            helper.desktop.on.push(side);
            helper.look();
        };
        assert_eq!(ends(&goes), 0, "a screen that went and came may have another name");
        assert_eq!(ends(&|helper| helper.desktop.listed.clear()), 0, "no list, no guess");
        assert_eq!(ends(&|helper| helper.desktop.listed[0].1[1].1.w = 1280), 0, "other sizes");
        assert_eq!(ends(&|helper| helper.desktop.listed[0].1[1].0 = "another".into()), 0, "another screen");
        assert_eq!(ends(&|helper| helper.desktop.listed[0].1[0].1.x = 7), 0, "another main one");
        assert_eq!(ends(&|helper| helper.desktop.locked = true), 1, "refused: not tried in a circle");
    }

    #[test]
    fn places_are_put_right_once_after_each_end_and_never_before() {
        let (screens, mut helper) = beside_its_lower_half();
        for _ in 0..3 {
            helper.look();
        }
        assert_eq!((helper.desktop.did.len(), helper.desktop.read), (0, 0), "the car may still come back");
        let mut early = Helper::new(helper.desktop.clone());
        early.look();
        early.leave();
        assert_eq!(early.desktop.did.len(), 0, "a helper that has to go early");

        helper.desktop.sunshine_ends();
        helper.look();
        assert_eq!(helper.desktop.on, screens);
        helper.desktop.on[1].area.y = 300;
        helper.look();
        helper.look();
        assert_eq!((helper.desktop.did.len(), helper.desktop.on[1].area.y), (1, 300), "moved by somebody after it");
        helper.desktop.sunshine_starts();
        helper.look();
        helper.desktop.sunshine_ends();
        helper.look();
        assert_eq!(helper.desktop.on[1].area.y, 300, "the next app: as it stood before that one");

        let on = vec![TALL, found(SIDE, 3840, 300, 1920, 1080)];
        let mut unnoted = Helper::new(Fake { on: on.clone(), ..Fake::default() });
        unnoted.desktop.listed = vec![(0, vec![(String::from(MAIN), TALL.area), (String::from(SIDE), screens[1].area)])];
        unnoted.look();
        unnoted.leave();
        assert_eq!((unnoted.desktop.on, unnoted.desktop.read), (on, 0), "Sunshine sized nothing: that list is an older stream's");
    }

    #[test]
    fn an_older_streams_list_undoes_nothing() {
        for tapped in [false, true] {
            let (_, mut helper) = beside_its_lower_half();
            helper.desktop.sunshine_ends();
            helper.look();
            (helper.desktop.on[1].area.x, helper.desktop.on[1].area.y) = (-1920, 1080);
            helper.desktop.sunshine_starts();
            helper.desktop.listed.pop();
            let mut next = Helper::new(helper.desktop);
            next.look();
            let did = next.desktop.did.len();
            if tapped {
                assert!(ask(&mut next, What::Show { id: SIDE, w: CAR.0, h: CAR.1 }));
                assert_eq!(next.desktop.on[1].area.x, -1024, "still on the left");
            }
            next.desktop.sunshine_ends();
            next.look();
            next.leave();
            assert!(next.desktop.on[1].area.x < 0 && next.desktop.did.len() == did + usize::from(tapped), "its own list is gone: nothing is put anywhere");
        }
    }

    #[test]
    fn a_screen_that_cant_be_sized_leaves_the_main_one_as_sunshine_left_it() {
        let mut upright = pc(&[found(SIDE, 2560, 0, 1080, 1920), found(THIRD, -1920, 0, 1920, 1080)]);
        assert!(show(&mut upright, SIDE) && upright.desktop.did.is_empty());
        assert!(show(&mut upright, THIRD));
        assert_eq!(now(&upright), [(2560, 1440), (1080, 1920), CAR]);
        assert!(show(&mut upright, SIDE));
        assert_eq!(now(&upright), [CAR, (1080, 1920), (1920, 1080)], "the one it leaves goes back to its own");
        upright.desktop.full = Some(MAIN);
        assert!(show(&mut upright, THIRD));
        assert_eq!(now(&upright), [CAR, (1080, 1920), CAR], "a main one the car leaves stays as the game has it");

        let mut full = two();
        full.desktop.full = Some(SIDE);
        assert!(show(&mut full, SIDE));
        assert_eq!((now(&full), full.desktop.did.len()), (vec![CAR, (1920, 1080)], 0), "a game fills it");
        full.desktop.full = None;
        assert!(show(&mut full, SIDE));
        full.desktop.full = Some(SIDE);
        assert!(show(&mut full, MAIN));
        assert_eq!(now(&full), [CAR, CAR], "a game that came to fill it since");

        let mut same = pc(&[found(SIDE, -1024, 0, CAR.0, CAR.1)]);
        assert!(show(&mut same, SIDE));
        assert_eq!(now(&same), [CAR, CAR], "the car's size is its own");

        let mut ignored = two();
        ignored.desktop.ignored = Some(CAR);
        assert!(!show(&mut ignored, SIDE), "Windows says yes and does nothing");
        assert_eq!(now(&ignored), [CAR, (1920, 1080)]);

        let mut refused = two();
        refused.desktop.refused = Some(CAR);
        assert!(!show(&mut refused, SIDE), "with bars");
        assert_eq!(now(&refused), [CAR, (1920, 1080)]);
        refused.desktop.refused = None;
        assert!(show(&mut refused, SIDE));
        refused.desktop.locked = true;
        assert!(!show(&mut refused, MAIN), "the lock screen, or an administrator's prompt");
        assert_eq!(now(&refused), [(2560, 1440), CAR]);
        refused.desktop.locked = false;
        assert!(show(&mut refused, MAIN));
        assert_eq!(now(&refused), [CAR, (1920, 1080)]);
    }

    #[test]
    fn when_all_would_be_at_their_own_size_nothing_is_done() {
        let mut helper = pc(&[found(SIDE, 2560, 0, 1080, 1920), found(THIRD, -1920, 0, 1920, 1080)]);
        assert!(show(&mut helper, THIRD));
        helper.desktop.full = Some(MAIN);
        assert!(show(&mut helper, SIDE), "the main one has its own size and a game on it, the wanted one is upright");
        assert_eq!(now(&helper), [(2560, 1440), (1080, 1920), CAR]);
    }

    #[test]
    fn a_missing_screen_leaves_the_sizing_and_the_putting_back_to_us() {
        let mut helper = two();
        assert!(show(&mut helper, SIDE));
        helper.desktop.on = vec![found(MAIN, 0, 0, 2560, 1440)];
        helper.desktop.saved = helper.desktop.on.clone();
        assert!(show(&mut helper, MAIN));
        assert_eq!(now(&helper), [CAR], "Windows had put it at its own size");
        assert!(ask(&mut helper, What::Own(true)));
        assert_eq!(now(&helper), [(2560, 1440)]);
        assert_eq!(helper.desktop.did.last().unwrap(), "1 2560x1440, saved");
        assert!(ask(&mut helper, What::Own(true)));
        helper.leave();
        assert_eq!(helper.desktop.did.len(), 3, "once");
        helper.desktop.noted.clear();
        assert!(ask(&mut helper, What::Own(true)), "Sunshine did it meanwhile");
    }

    #[test]
    fn a_missing_main_screen_gives_its_size_to_nobody() {
        let left = found(SIDE, 0, 0, 1920, 1080);
        let mut goes = two();
        goes.desktop.on = vec![left];
        goes.look();
        let mut gone = two().desktop;
        gone.on = vec![left];
        let mut gone = Helper::new(gone);
        gone.look();
        for mut helper in [goes, gone] {
            assert!(show(&mut helper, SIDE));
            assert_eq!(now(&helper), [CAR]);
            assert!(ask(&mut helper, What::Own(true)));
            assert_eq!((&helper.desktop.saved, &helper.desktop.on), (&vec![left], &vec![left]));
        }
    }

    #[test]
    fn what_sunshine_didnt_note_isnt_sized() {
        let mut helper = two();
        helper.desktop.noted.clear();
        assert!(!ask(&mut helper, What::Show { id: SIDE, w: CAR.0, h: CAR.1 }), "nobody would put it back");
        assert!(helper.desktop.did.is_empty());
    }

    #[test]
    fn a_service_that_goes_in_the_middle_leaves_the_saved_sizes() {
        let mut helper = two();
        show(&mut helper, SIDE);
        helper.leave();
        assert_eq!(now(&helper), [CAR, (1920, 1080)]);
        let mut helper = two();
        show(&mut helper, SIDE);
        helper.desktop.sunshine_ends();
        helper.leave();
        assert_eq!(helper.desktop.did.len(), 1, "after Sunshine put them back nothing is touched");
    }

    #[test]
    fn it_speaks_first_answers_and_leaves_with_its_pipe() {
        let runtime = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
        let mut helper = two();
        helper.places = None;
        runtime.block_on(async {
            let (mut service, pipe) = tokio::io::duplex(4096);
            let service = async {
                assert_eq!(said(&[screenpipe::read(&mut service).await.unwrap()])[0]["screens"].as_array().unwrap().len(), 2, "unasked");
                screenpipe::write(&mut service, b"not a question").await.unwrap();
                screenpipe::write(&mut service, br#"{"n":7,"show":{"id":"00000002","w":1024,"h":768}}"#).await.unwrap();
                let list = screenpipe::read(&mut service).await.unwrap();
                assert_eq!(said(&[list, screenpipe::read(&mut service).await.unwrap()])[1], json!({ "done": 7, "ok": true }));
                drop(service);
            };
            tokio::join!(work(pipe, &mut helper), service);
        });
        assert_eq!(helper.desktop.did, ["1 2560x1440, 2 1024x768", "saved ones"], "a service that goes in the middle");
    }

    /// The helpers that connected; None while the service is down.
    type Service = std::rc::Rc<std::cell::RefCell<Option<Vec<tokio::io::DuplexStream>>>>;

    fn goes_by_itself(helper: &mut Helper<Fake>, does: impl AsyncFn(&Service)) -> bool {
        let runtime = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
        let service = Service::default();
        *service.borrow_mut() = Some(Vec::new());
        let connect = async || {
            let (theirs, ours) = tokio::io::duplex(1 << 16);
            service.borrow_mut().as_mut().ok_or(io::ErrorKind::NotFound)?.push(theirs);
            Ok(ours)
        };
        let there = || service.borrow().is_some();
        let both = async { tokio::join!(stay(connect, there, helper), does(&service)) };
        runtime.block_on(async { tokio::time::timeout(Duration::from_secs(12), both).await.is_ok() })
    }

    async fn taken(service: &Service) -> tokio::io::DuplexStream {
        loop {
            let pipe = service.borrow_mut().as_mut().and_then(Vec::pop);
            if let Some(pipe) = pipe {
                return pipe;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    }

    const A_WHILE: Duration = Duration::from_millis(1100);

    #[test]
    fn a_helper_goes_back_to_a_service_that_was_started_again() {
        let mut helper = two();
        assert!(goes_by_itself(&mut helper, async |service| {
            let mut pipe = taken(service).await;
            screenpipe::write(&mut pipe, br#"{"n":7,"show":{"id":"00000002","w":1024,"h":768}}"#).await.unwrap();
            tokio::time::sleep(A_WHILE).await;
            *service.borrow_mut() = None;
            drop(pipe);
            tokio::time::sleep(A_WHILE).await;
            *service.borrow_mut() = Some(Vec::new());
            // It takes nobody until the car is back.
            drop(taken(service).await);
            let mut pipe = taken(service).await;
            let list = said(&[screenpipe::read(&mut pipe).await.unwrap()]);
            assert_eq!(list[0]["screens"].as_array().unwrap().len(), 2, "unasked, though nothing changed");
            tokio::time::sleep(A_WHILE).await;
        }));
        assert_eq!(helper.desktop.did, ["1 2560x1440, 2 1024x768", "saved ones"], "the main one is at the car's size when the car comes back");
    }

    #[test]
    fn a_helper_that_is_let_go_or_not_wanted_goes() {
        for lasts in [Duration::ZERO, A_WHILE] {
            assert!(goes_by_itself(&mut two(), async |service| {
                let pipe = taken(service).await;
                tokio::time::sleep(lasts).await;
                drop(pipe);
                tokio::time::sleep(A_WHILE * 3).await;
                assert!(service.borrow().as_ref().unwrap().is_empty(), "a newer one isn't pushed out");
            }));
        }
    }

    #[test]
    fn places_are_put_right_while_our_service_is_away_too() {
        let (screens, mut helper) = beside_its_lower_half();
        helper.desktop.ends_at = Some(4);
        assert!(goes_by_itself(&mut helper, async |service| {
            let pipe = taken(service).await;
            tokio::time::sleep(A_WHILE).await;
            *service.borrow_mut() = None;
            drop(pipe);
        }));
        assert_eq!((helper.desktop.on, helper.desktop.ends_at), (screens, None));
    }

    #[test]
    fn a_pipe_is_there_while_somebody_offers_it() {
        let name = format!(r"\\.\pipe\GigaplayScreensThere{}", std::process::id());
        let runtime = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
        runtime.block_on(async {
            assert!(!there(&name));
            let pipe = tokio::net::windows::named_pipe::ServerOptions::new().create(&name).unwrap();
            assert!(there(&name));
            let _taken = ClientOptions::new().open(&name).unwrap();
            assert!(there(&name), "busy");
            drop(pipe);
            assert!(!there(&name));
        });
    }

    #[test]
    fn a_small_picture_of_each_other_screen_and_none_of_one_that_fails() {
        let mut helper = pc(&[found(Id(0x07be11d2), 2560, 0, 1920, 1080), found(THIRD, 4480, 0, 1080, 1920)]);
        let frames = helper.answer(Ask { n: 7, what: What::Pics(vec![Id(0x07be11d2), THIRD, Id(9)]) });
        assert_eq!(helper.desktop.did, ["320x180 of 1920x1080 at 1024", "180x320 of 1080x1920 at 2944"]);
        assert_eq!(frames.len(), 2);
        assert_eq!(frames[0][..9], [0x0B, 0x07, 0xBE, 0x11, 0xD2, 0x89, 0x50, 0x4E, 0x47], "to the letter");
        helper.desktop.locked = true;
        assert!(helper.answer(Ask { n: 8, what: What::Pics(vec![THIRD]) }).is_empty());
        assert_eq!([small(Area { x: 0, y: 0, w: 5120, h: 1440 }), small(Area { x: 0, y: 0, w: 300, h: 200 })], [(320, 90), (300, 200)]);
    }

    #[test]
    fn a_png_reads_back_as_it_was() {
        let (w, h) = (5usize, 3usize);
        let points: Vec<u8> = (0..w * h * 4).map(|n| (n * 37 % 251) as u8).collect();
        let png = png(w as u32, h as u32, &points);
        assert_eq!(png[..8], *b"\x89PNG\r\n\x1a\n");
        let (mut at, mut chunks) = (8, Vec::new());
        while at < png.len() {
            let length = u32::from_be_bytes(png[at..at + 4].try_into().unwrap()) as usize;
            let whole = &png[at + 4..at + 8 + length];
            assert_eq!(png[at + 8 + length..at + 12 + length], crc32(whole).to_be_bytes());
            chunks.push((&whole[..4], &whole[4..]));
            at += length + 12;
        }
        assert_eq!(chunks.iter().map(|(kind, _)| *kind).collect::<Vec<_>>(), [b"IHDR", b"IDAT", b"IEND"]);
        assert_eq!(chunks[0].1, [0, 0, 0, 5, 0, 0, 0, 3, 8, 2, 0, 0, 0]);
        assert_eq!(crc32(b"IEND"), 0xAE42_6082, "the one in every PNG");
        let rows = miniz_oxide::inflate::decompress_to_vec_zlib(chunks[1].1).unwrap();
        let mut above = vec![0u8; w * 3];
        for (row, was) in rows.chunks_exact(w * 3 + 1).zip(points.chunks_exact(w * 4)) {
            assert_eq!(row[0], 2);
            above = row[1..].iter().zip(&above).map(|(here, above)| here.wrapping_add(*above)).collect();
            let colors: Vec<u8> = was.as_chunks::<4>().0.iter().flat_map(|&[b, g, r, _]| [r, g, b]).collect();
            assert_eq!(above, colors);
        }
        assert_eq!(rows.len(), (w * 3 + 1) * h);
    }

    /// Each: place, size, source number, chip.
    fn layout(screens: &[(i32, i32, u32, u32, u32, u32)]) -> Layout {
        let mut layout = Layout { paths: Vec::new(), modes: Vec::new() };
        for (n, &(x, y, w, h, source, chip)) in screens.iter().enumerate() {
            let mut path: DISPLAYCONFIG_PATH_INFO = unsafe { std::mem::zeroed() };
            let mut modes: [DISPLAYCONFIG_MODE_INFO; 2] = unsafe { std::mem::zeroed() };
            path.sourceInfo.adapterId = LUID { LowPart: chip, HighPart: 0 };
            path.sourceInfo.id = source;
            path.sourceInfo.Anonymous.modeInfoIdx = (n as u32 * 2) << 16 | 0xffff;
            path.targetInfo.id = n as u32;
            path.targetInfo.Anonymous.modeInfoIdx = (n as u32 * 2 + 1) << 16 | 0xffff;
            path.targetInfo.refreshRate.Numerator = 60;
            path.targetInfo.refreshRate.Denominator = 1;
            modes[0].infoType = DISPLAYCONFIG_MODE_INFO_TYPE_SOURCE;
            let place = unsafe { &mut modes[0].Anonymous.sourceMode };
            (place.position.x, place.position.y, place.width, place.height) = (x, y, w, h);
            modes[1].infoType = DISPLAYCONFIG_MODE_INFO_TYPE_TARGET;
            layout.paths.push(path);
            layout.modes.extend(modes);
        }
        layout
    }

    fn path(info: &DISPLAYCONFIG_PATH_INFO) -> Option<String> {
        Some(format!(r"\\?\DISPLAY#{}", info.targetInfo.id))
    }

    #[test]
    fn the_main_screen_comes_first_then_its_chips_by_number() {
        let all =
            layout(&[(-1920, 0, 1920, 1080, 2, 5), (3000, 0, 1280, 800, 0, 9), (0, 0, 1024, 768, 1, 5), (1024, 0, 2560, 1440, 0, 5)]).found(path).unwrap();
        let ids: Vec<Id> = [2, 3, 0, 1].map(|n| Id::of(&format!(r"\\?\DISPLAY#{n}"))).to_vec();
        assert_eq!(all.iter().map(|each| each.id).collect::<Vec<_>>(), ids);
        assert_eq!(all.iter().map(|each| each.card).collect::<Vec<_>>(), [true, true, true, false], "the last one is on another chip");
        assert_eq!((all[2].area, all[2].hz), (Area { x: -1920, y: 0, w: 1920, h: 1080 }, (60, 1)));
        let mirrored = layout(&[(0, 0, 1920, 1080, 0, 5), (0, 0, 1920, 1080, 1, 5), (1920, 0, 1920, 1080, 2, 5)]);
        assert_eq!(mirrored.found(path).unwrap().len(), 2, "two that show the same are one");
        assert_eq!(mirrored.found(|info| path(info).filter(|_| info.targetInfo.id != 2)), None, "one that Windows doesn't name: no list, not a wrong one");
    }

    #[test]
    fn windows_gets_every_place_and_only_the_sizes_that_change() {
        let mut all = layout(&[(0, 0, 1024, 768, 0, 5), (1024, 0, 1920, 1080, 1, 5), (1024, 0, 1920, 1080, 2, 5), (-800, 0, 800, 600, 3, 5)]);
        let mut wanted = all.found(path).unwrap();
        wanted[1].area = Area { x: 2560, y: 40, w: 1024, h: 768 };
        wanted[1].hz = (144, 1);
        wanted[2].area.y = 7;
        all.arrange(&wanted, path).unwrap();
        let area = |n: usize| {
            let mode = unsafe { all.modes[n * 2].Anonymous.sourceMode };
            (mode.position.x, mode.position.y, mode.width, mode.height)
        };
        assert_eq!([area(1), area(2)], [(2560, 40, 1024, 768); 2], "both of a mirrored pair");
        assert_eq!([area(0), area(3)], [(0, 0, 1024, 768), (-800, 7, 800, 600)]);
        let timing = |n: usize| unsafe { all.paths[n].targetInfo.Anonymous.modeInfoIdx };
        assert_eq!([0, 1, 2, 3].map(timing), [1 << 16 | 0xffff, u32::MAX, u32::MAX, 7 << 16 | 0xffff], "only theirs is chosen anew");
        assert_eq!((all.paths[0].targetInfo.refreshRate.Numerator, all.paths[1].targetInfo.refreshRate.Numerator), (60, 144));
        let before = area(0);
        assert!(all.arrange(&[], |_| None).is_none() && before == (0, 0, 1024, 768));
    }

    #[test]
    fn the_pipes_other_end_has_to_be_a_service() {
        use windows_sys::Win32::System::RemoteDesktop::ProcessIdToSessionId;
        let name = format!(r"\\.\pipe\GigaplayScreensServer{}", std::process::id());
        let runtime = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
        runtime.block_on(async {
            let _server = crate::local::create_for(crate::local::ours_only(), &name, true).unwrap();
            let pipe = ClientOptions::new().open(&name).unwrap();
            let mut here = u32::MAX;
            assert!(unsafe { ProcessIdToSessionId(std::process::id(), &mut here) } != 0);
            assert_eq!(session_of_server(&pipe), Some(here));
        });
        assert_eq!(session_of_server(&std::fs::File::open(std::env::current_exe().unwrap()).unwrap()), None);
    }

    #[test]
    fn a_window_fills_a_screen_or_it_doesnt() {
        let screen = Area { x: -1920, y: 0, w: 1920, h: 1080 };
        assert!(covers(screen, screen));
        assert!(covers(Area { x: -1928, y: -8, w: 1936, h: 1096 }, screen));
        assert!(!covers(Area { x: -1920, y: 0, w: 1920, h: 1040 }, screen), "the taskbar shows");
        assert!(!covers(Area { x: 0, y: 0, w: 1920, h: 1080 }, screen));
    }

    #[test]
    fn a_game_is_where_its_largest_window_is_seen_twice() {
        let mut helper = two();
        let [main, side] = [0, 1].map(|n| helper.found[n].area);
        let window = |screen: Area, w, h, game| Window { area: Area { w, h, ..screen }, screen, game };
        let game = |helper: &mut Helper<Fake>| {
            let mut frames = helper.look();
            frames.extend(helper.look());
            said(&frames).first().map(|said| said["game"].as_str().unwrap().to_string())
        };
        helper.desktop.windows = vec![window(side, 1920, 1080, true)];
        assert!(game(&mut helper).is_none() && helper.desktop.did.is_empty(), "nobody asked");
        assert!(helper.answer(Ask { n: 1, what: What::Follow(true) }).is_empty());
        assert_eq!(game(&mut helper), None, "once is a window passing by");
        assert_eq!(game(&mut helper).as_deref(), Some("00000002"));
        assert_eq!(helper.desktop.did.len(), 2, "every other look");

        let on = |windows: &[Window]| playing_on(windows, &helper.found);
        let (small, big) = (window(side, 800, 600, true), window(main, 1024, 768, true));
        assert_eq!((on(&[small]), on(&[small, big])), (None, Some(MAIN)), "less than a quarter of its screen is a launcher");
        let picture = window(main, 1024, 768, false);
        assert_eq!((on(&[picture]), on(&[picture, window(side, 1600, 900, true)])), (Some(MAIN), Some(SIDE)), "Big Picture until there is a game");
        assert_eq!(on(&[window(main, 1000, 700, false)]), None, "Steam's own window");

        let mut alone = pc(&[]);
        alone.answer(Ask { n: 1, what: What::Follow(true) });
        assert!(game(&mut alone).is_none() && alone.desktop.did.is_empty(), "one screen: never looked for");
    }
}
