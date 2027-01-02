use std::{
    borrow::Cow,
    cell::RefCell,
    ffi::c_void,
    num::NonZeroIsize,
    path::PathBuf,
    sync::{
        Mutex,
        atomic::{AtomicBool, AtomicPtr, Ordering},
    },
};

use anyhow::{Context, Result, bail};
use serde_json::Value;
use windows_sys::Win32::{
    Foundation::{HWND, LPARAM, LRESULT, RECT, WPARAM},
    System::LibraryLoader::GetModuleHandleW,
    UI::{
        HiDpi::{AdjustWindowRectExForDpi, GetDpiForSystem, GetDpiForWindow},
        WindowsAndMessaging::{
            CREATESTRUCTW, CS_HREDRAW, CS_VREDRAW, CreateWindowExW, DefWindowProcW, DestroyWindow, DispatchMessageW, GWLP_USERDATA, GetMessageW,
            GetWindowLongPtrW, ICON_BIG, ICON_SMALL, IDC_ARROW, IMAGE_ICON, IsIconic, LR_DEFAULTCOLOR, LR_DEFAULTSIZE, LoadCursorW, LoadImageW, MINMAXINFO,
            MSG, PostMessageW, PostQuitMessage, RegisterClassW, SIZE_MINIMIZED, SPI_GETWORKAREA, SW_RESTORE, SW_SHOW, SWP_NOACTIVATE, SWP_NOZORDER,
            SendMessageW, SetForegroundWindow, SetWindowLongPtrW, SetWindowPos, ShowWindow, SystemParametersInfoW, TranslateMessage, WM_APP, WM_CLOSE,
            WM_CREATE, WM_DPICHANGED, WM_ERASEBKGND, WM_GETMINMAXINFO, WM_NCCALCSIZE, WM_SETICON, WM_SETTINGCHANGE, WM_SIZE, WNDCLASSW, WS_CAPTION,
            WS_MINIMIZEBOX, WS_OVERLAPPED, WS_OVERLAPPEDWINDOW, WS_SYSMENU,
        },
    },
};
use wry::{
    NewWindowResponse, Theme, WebContext, WebViewBuilder, WebViewBuilderExtWindows,
    http::{Request, Response, header},
    raw_window_handle::{HandleError, HasWindowHandle, RawWindowHandle, Win32WindowHandle, WindowHandle},
};

use crate::{bridge::FromPage, frame, win};

const CLASS: &str = "GigaplayApp";
pub const ORIGIN: &str = "https://gigaplay.localhost/";
const WAKE: u32 = WM_APP + 20;
const SHOW: u32 = WM_APP + 21;

pub const CSP: &str = "default-src 'none'; script-src 'self'; style-src 'self'; img-src 'self' https:; font-src 'self'; connect-src 'none'; base-uri 'none'; form-action 'none'; frame-ancestors 'none'";

struct Asset {
    path: &'static str,
    kind: &'static str,
    bytes: &'static [u8],
}

macro_rules! assets {
    ($($path:literal => $kind:literal),* $(,)?) => {
        &[$(Asset { path: $path, kind: $kind, bytes: include_bytes!(concat!("../ui/", $path)) }),*]
    };
}

static ASSETS: &[Asset] = assets! {
    "index.html" => "text/html; charset=utf-8",
    "app.css" => "text/css; charset=utf-8",
    "app.js" => "text/javascript; charset=utf-8",
    "mark.svg" => "image/svg+xml",
    "fonts/Inter.woff2" => "font/woff2",
    "fonts/JetBrainsMono.woff2" => "font/woff2",
    "marks/netflix.svg" => "image/svg+xml",
    "marks/youtubetv.svg" => "image/svg+xml",
    "marks/hulu.svg" => "image/svg+xml",
    "marks/disneyplus.svg" => "image/svg+xml",
    "marks/hbomax.svg" => "image/svg+xml",
    "marks/primevideo.svg" => "image/svg+xml",
    "marks/peacock.svg" => "image/svg+xml",
    "marks/paramountplus.svg" => "image/svg+xml",
    "marks/crunchyroll.svg" => "image/svg+xml",
    "marks/appletv.svg" => "image/svg+xml",
    "marks/twitch.svg" => "image/svg+xml",
    "marks/spotify.svg" => "image/svg+xml",
    "marks/tubi.svg" => "image/svg+xml",
    "marks/plutotv.svg" => "image/svg+xml",
    "marks/espn.svg" => "image/svg+xml",
    "marks/sling.svg" => "image/svg+xml",
    "marks/fubo.svg" => "image/svg+xml",
    "marks/instagram.svg" => "image/svg+xml",
    "marks/tiktok.svg" => "image/svg+xml",
    "marks/x.svg" => "image/svg+xml",
    "marks/reddit.svg" => "image/svg+xml",
    "marks/facebook.svg" => "image/svg+xml",
};

fn asset(path: &str) -> Option<&'static Asset> {
    let path = path.trim_start_matches('/');
    let path = if path.is_empty() { "index.html" } else { path };
    ASSETS.iter().find(|asset| asset.path == path)
}

fn serve(request: Request<Vec<u8>>) -> Response<Cow<'static, [u8]>> {
    let found = asset(request.uri().path());
    let response = Response::builder()
        .header(header::CONTENT_SECURITY_POLICY, CSP)
        .header(header::X_CONTENT_TYPE_OPTIONS, "nosniff")
        .header(header::CACHE_CONTROL, "no-store");
    let made = match found {
        Some(asset) => response.status(200).header(header::CONTENT_TYPE, asset.kind).body(Cow::Borrowed(asset.bytes)),
        None => response.status(404).header(header::CONTENT_TYPE, "text/plain").body(Cow::Borrowed(&b"not found"[..])),
    };
    made.unwrap_or_else(|_| Response::new(Cow::Borrowed(&b""[..])))
}

/// Sizes in pixels at 100%.
#[derive(Clone, Copy)]
pub struct Shape {
    pub title: &'static str,
    pub size: (i32, i32),
    pub min: (i32, i32),
    pub resizable: bool,
}

static WINDOW: AtomicPtr<c_void> = AtomicPtr::new(std::ptr::null_mut());
static OUTBOX: Mutex<Vec<String>> = Mutex::new(Vec::new());
static READY: AtomicBool = AtomicBool::new(false);
static CLOSABLE: AtomicBool = AtomicBool::new(true);

type OnShow = Box<dyn Fn(bool)>;

thread_local! {
    static PAGE: RefCell<Option<wry::WebView>> = const { RefCell::new(None) };
    static ON_SHOW: RefCell<Option<OnShow>> = const { RefCell::new(None) };
}

pub fn send(message: Value) {
    if let Ok(mut outbox) = OUTBOX.lock() {
        outbox.push(message.to_string());
    }
    let window = WINDOW.load(Ordering::SeqCst);
    if !window.is_null() && READY.load(Ordering::SeqCst) {
        unsafe { PostMessageW(window, WAKE, 0, 0) };
    }
}

pub fn set_closable(closable: bool) {
    CLOSABLE.store(closable, Ordering::SeqCst);
}

pub fn close() {
    CLOSABLE.store(true, Ordering::SeqCst);
    let window = WINDOW.load(Ordering::SeqCst);
    if !window.is_null() {
        unsafe { PostMessageW(window, WM_CLOSE, 0, 0) };
    }
}

pub fn show(code: bool) {
    let window = WINDOW.load(Ordering::SeqCst);
    if !window.is_null() {
        unsafe { PostMessageW(window, SHOW, code as usize, 0) };
    }
}

/// WebView2 won't share a data folder between elevated and normal processes.
fn data_dir() -> Result<PathBuf> {
    let local = PathBuf::from(std::env::var("LOCALAPPDATA").context("no local app data folder")?);
    let dir = local.join(r"Gigaplay\WebView2");
    Ok(if crate::install::elevated() { dir.join("Admin") } else { dir })
}

struct Handle(HWND);

impl HasWindowHandle for Handle {
    fn window_handle(&self) -> std::result::Result<WindowHandle<'_>, HandleError> {
        let mut handle = Win32WindowHandle::new(NonZeroIsize::new(self.0 as isize).ok_or(HandleError::Unavailable)?);
        handle.hinstance = NonZeroIsize::new(unsafe { GetModuleHandleW(std::ptr::null()) } as isize);
        Ok(unsafe { WindowHandle::borrow_raw(RawWindowHandle::Win32(handle)) })
    }
}

fn scaled(px: i32, dpi: u32) -> i32 {
    (px as i64 * dpi as i64 / 96) as i32
}

unsafe extern "system" fn on_message(window: HWND, message: u32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    match message {
        WM_CREATE => {
            let made = unsafe { &*(lparam as *const CREATESTRUCTW) };
            unsafe { SetWindowLongPtrW(window, GWLP_USERDATA, made.lpCreateParams as isize) };
            0
        }
        WM_GETMINMAXINFO => {
            let min = unsafe { GetWindowLongPtrW(window, GWLP_USERDATA) } as *const (i32, i32);
            if !min.is_null() {
                let (w, h) = unsafe { *min };
                let dpi = unsafe { GetDpiForWindow(window) }.max(96);
                let info = unsafe { &mut *(lparam as *mut MINMAXINFO) };
                info.ptMinTrackSize.x = scaled(w, dpi);
                info.ptMinTrackSize.y = scaled(h, dpi);
            }
            0
        }
        WM_NCCALCSIZE => frame::calc_size(window, wparam, lparam),
        WM_SIZE => {
            if wparam != SIZE_MINIMIZED as usize {
                frame::sized(window);
            }
            0
        }
        WM_SETTINGCHANGE => {
            frame::settings_changed();
            unsafe { DefWindowProcW(window, message, wparam, lparam) }
        }
        WM_ERASEBKGND => {
            frame::erase(window, wparam as _);
            1
        }
        WM_DPICHANGED => {
            let to = unsafe { &*(lparam as *const RECT) };
            unsafe { SetWindowPos(window, std::ptr::null_mut(), to.left, to.top, to.right - to.left, to.bottom - to.top, SWP_NOZORDER | SWP_NOACTIVATE) };
            0
        }
        WM_CLOSE => {
            if CLOSABLE.load(Ordering::SeqCst) {
                unsafe { PostQuitMessage(0) };
            }
            0
        }
        WAKE => {
            deliver();
            0
        }
        SHOW => {
            to_front(window);
            ON_SHOW.with_borrow(|shown| {
                if let Some(shown) = shown {
                    shown(wparam != 0);
                }
            });
            0
        }
        _ => unsafe { DefWindowProcW(window, message, wparam, lparam) },
    }
}

fn register_class() {
    let class = win::wide(CLASS);
    unsafe {
        let mut info: WNDCLASSW = std::mem::zeroed();
        info.style = CS_HREDRAW | CS_VREDRAW;
        info.lpfnWndProc = Some(on_message);
        info.hInstance = GetModuleHandleW(std::ptr::null());
        info.hCursor = LoadCursorW(std::ptr::null_mut(), IDC_ARROW);
        info.lpszClassName = class.as_ptr();
        RegisterClassW(&info);
    }
}

fn create(shape: &Shape, min: &'static (i32, i32)) -> Result<HWND> {
    register_class();
    let style = if shape.resizable { WS_OVERLAPPEDWINDOW } else { WS_OVERLAPPED | WS_CAPTION | WS_SYSMENU | WS_MINIMIZEBOX };
    let dpi = unsafe { GetDpiForSystem() }.max(96);
    let mut frame = RECT { left: 0, top: 0, right: scaled(shape.size.0, dpi), bottom: scaled(shape.size.1, dpi) };
    unsafe { AdjustWindowRectExForDpi(&mut frame, style, 0, 0, dpi) };
    let (w, h) = (frame.right - frame.left, frame.bottom);
    let mut area = RECT { left: 0, top: 0, right: 1280, bottom: 800 };
    unsafe { SystemParametersInfoW(SPI_GETWORKAREA, 0, &mut area as *mut RECT as *mut _, 0) };
    let (w, h) = (w.min(area.right - area.left), h.min(area.bottom - area.top));
    let (x, y) = (area.left + (area.right - area.left - w) / 2, area.top + (area.bottom - area.top - h) / 2);
    let (class, title) = (win::wide(CLASS), win::wide(shape.title));
    let window = unsafe {
        CreateWindowExW(
            0,
            class.as_ptr(),
            title.as_ptr(),
            style,
            x,
            y,
            w,
            h,
            std::ptr::null_mut(),
            std::ptr::null_mut(),
            GetModuleHandleW(std::ptr::null()),
            min as *const (i32, i32) as *const c_void,
        )
    };
    if window.is_null() {
        bail!("couldn't make the window: {}", std::io::Error::last_os_error());
    }
    icons(window);
    Ok(window)
}

fn icons(window: HWND) {
    unsafe {
        let module = GetModuleHandleW(std::ptr::null());
        for (which, big) in [(ICON_BIG, true), (ICON_SMALL, false)] {
            let side = if big { 0 } else { 16 };
            let icon = LoadImageW(module, 1 as _, IMAGE_ICON, side, side, LR_DEFAULTCOLOR | if big { LR_DEFAULTSIZE } else { 0 });
            if !icon.is_null() {
                SendMessageW(window, WM_SETICON, which as usize, icon as isize);
            }
        }
    }
}

fn to_front(window: HWND) {
    unsafe {
        if IsIconic(window) != 0 {
            ShowWindow(window, SW_RESTORE);
        }
        ShowWindow(window, SW_SHOW);
        SetForegroundWindow(window);
    }
}

pub fn run(shape: Shape, path: &str, on_page: impl Fn(FromPage) + 'static, on_show: impl Fn(bool) + 'static) -> Result<()> {
    let runtime = crate::loader::find().context("Microsoft Edge WebView2 Runtime isn't installed")?;
    tracing::info!(version = %runtime.version_text(), "opening the window");
    let min: &'static (i32, i32) = Box::leak(Box::new(shape.min));
    let window = create(&shape, min)?;
    WINDOW.store(window, Ordering::SeqCst);
    let mica = frame::dress(window, shape.resizable);

    let mut context = WebContext::new(Some(data_dir()?));
    let built = WebViewBuilder::new_with_web_context(&mut context)
        .with_url(format!("{ORIGIN}{path}"))
        .with_custom_protocol("gigaplay".into(), |_, request| serve(request))
        .with_ipc_handler(move |request: Request<String>| {
            if !request.uri().to_string().starts_with(ORIGIN) {
                return;
            }
            let Some(message) = crate::bridge::parse(request.body()) else { return };
            if let FromPage::Window { act, max } = message {
                return frame::act(window, act, max);
            }
            let ready = message == FromPage::Ready;
            if ready {
                if let Ok(mut outbox) = OUTBOX.lock() {
                    outbox.clear();
                }
                READY.store(true, Ordering::SeqCst);
            }
            on_page(message);
            if ready {
                send(frame::message(frame::look()));
            }
        })
        .with_navigation_handler(|url| url.starts_with(ORIGIN))
        .with_new_window_req_handler(|url, _| {
            if crate::bridge::may_open(&url) {
                let _ = win::open(&url);
            }
            NewWindowResponse::Deny
        })
        .with_transparent(mica)
        .with_background_color((12, 13, 16, 255))
        .with_devtools(false)
        .with_https_scheme(true)
        .with_default_context_menus(false)
        .with_browser_accelerator_keys(false)
        .with_theme(Theme::Dark)
        .build(&Handle(window));
    let webview = match built {
        Ok(webview) => webview,
        Err(err) => {
            WINDOW.store(std::ptr::null_mut(), Ordering::SeqCst);
            unsafe { DestroyWindow(window) };
            bail!("WebView2 {} didn't start: {err}", runtime.version_text());
        }
    };
    PAGE.with_borrow_mut(|page| *page = Some(webview));
    ON_SHOW.with_borrow_mut(|shown| *shown = Some(Box::new(on_show)));
    deliver();
    frame::attach(window);
    to_front(window);

    let mut message: MSG = unsafe { std::mem::zeroed() };
    while unsafe { GetMessageW(&mut message, std::ptr::null_mut(), 0, 0) } > 0 {
        unsafe {
            TranslateMessage(&message);
            DispatchMessageW(&message);
        }
    }
    WINDOW.store(std::ptr::null_mut(), Ordering::SeqCst);
    drop(ON_SHOW.with_borrow_mut(Option::take));
    drop(PAGE.with_borrow_mut(Option::take));
    unsafe { DestroyWindow(window) };
    Ok(())
}

fn deliver() {
    PAGE.with_borrow(|page| {
        let Some(webview) = page else { return };
        let waiting = OUTBOX.lock().map(|mut outbox| std::mem::take(&mut *outbox)).unwrap_or_default();
        for json in waiting {
            if let Err(err) = webview.evaluate_script(&format!("window.gigaplay&&window.gigaplay.receive({json})")) {
                tracing::warn!("the page: {err}");
            }
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_page_is_built_in_and_nothing_else_is_served() {
        assert_eq!(asset("/").unwrap().path, "index.html");
        assert_eq!(asset("/app.js").unwrap().kind, "text/javascript; charset=utf-8");
        assert!(asset("/marks/netflix.svg").is_some());
        for missing in ["/demo.js", "/../Cargo.toml", "/index.html/..", "/C:/Windows/win.ini", "/fonts/"] {
            assert!(asset(missing).is_none(), "{missing}");
        }
        for (id, ..) in crate::bridge::CATALOG {
            assert!(asset(&format!("/marks/{id}.svg")).is_some(), "{id}'s logo");
        }
    }

    #[test]
    fn the_page_and_its_answers_hold_one_policy() {
        let page = std::str::from_utf8(asset("/").unwrap().bytes).unwrap();
        assert!(page.contains(&format!(r#"content="{CSP}""#)));
        let response = serve(Request::builder().uri(format!("{ORIGIN}app.css")).body(Vec::new()).unwrap());
        assert_eq!(response.status(), 200);
        assert_eq!(response.headers()[header::CONTENT_SECURITY_POLICY], CSP);
        assert_eq!(response.headers()[header::CONTENT_TYPE], "text/css; charset=utf-8");
        let missing = serve(Request::builder().uri(format!("{ORIGIN}nope.html")).body(Vec::new()).unwrap());
        assert_eq!(missing.status(), 404);
        for script in ["<script>", "onclick=", "style=\""] {
            assert!(!page.contains(script), "{script}");
        }
    }

    #[test]
    fn sizes_follow_the_screens_scale() {
        assert_eq!(scaled(960, 96), 960);
        assert_eq!(scaled(960, 144), 1440);
        assert_eq!(scaled(820, 120), 1025);
    }
}
