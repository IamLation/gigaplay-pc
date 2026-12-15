//! The window's own title bar, drawn by the page. The caption goes (WM_NCCALCSIZE, as Windows
//! Terminal does) and the frame's other sides stay, so the window keeps its resize edges, shadow,
//! Aero Snap, Win+arrows and Alt+Space. WebView2 covers the client area, so two invisible windows
//! lie on it: a band along the top edge that resizes, and one over the page's maximize button that
//! answers HTMAXBUTTON, which Windows 11's snap layouts flyout needs; the page hears its hover and
//! press. WebView2 drags the window by the page's `app-region: drag` itself.

use std::{
    ffi::c_void,
    sync::{
        Mutex,
        atomic::{AtomicBool, AtomicPtr, Ordering},
    },
};

use serde::Deserialize;
use serde_json::{Value, json};
use windows_sys::Win32::{
    Foundation::{HWND, LPARAM, LRESULT, POINT, RECT, WPARAM},
    Graphics::{
        Dwm::{
            DWM_BB_BLURREGION, DWM_BB_ENABLE, DWM_BLURBEHIND, DWMSBT_MAINWINDOW, DWMWA_SYSTEMBACKDROP_TYPE, DWMWA_USE_IMMERSIVE_DARK_MODE,
            DwmEnableBlurBehindWindow, DwmSetWindowAttribute,
        },
        Gdi::{
            BLACK_BRUSH, CreateRectRgn, CreateSolidBrush, DeleteObject, FillRect, GetMonitorInfoW, GetStockObject, HBRUSH, HDC, MONITOR_DEFAULTTONEAREST,
            MONITORINFO, MonitorFromWindow, ScreenToClient,
        },
    },
    System::{LibraryLoader::GetModuleHandleW, Registry::HKEY_CURRENT_USER},
    UI::{
        HiDpi::{GetDpiForWindow, GetSystemMetricsForDpi},
        Input::KeyboardAndMouse::{TME_LEAVE, TME_NONCLIENT, TRACKMOUSEEVENT, TrackMouseEvent},
        Shell::{ABE_BOTTOM, ABE_LEFT, ABE_RIGHT, ABE_TOP, ABM_GETAUTOHIDEBAREX, ABM_GETSTATE, ABS_AUTOHIDE, APPBARDATA, SHAppBarMessage},
        WindowsAndMessaging::{
            CreateWindowExW, DefWindowProcW, GWLP_ID, GetClientRect, GetParent, GetWindowLongPtrW, HTMAXBUTTON, HTTOP, HTTOPLEFT, HTTOPRIGHT, HWND_TOP,
            IsZoomed, LWA_ALPHA, PostMessageW, RegisterClassW, SC_CLOSE, SC_MAXIMIZE, SC_MINIMIZE, SC_RESTORE, SM_CXPADDEDBORDER, SM_CYSIZEFRAME, SW_HIDE,
            SWP_NOACTIVATE, SWP_SHOWWINDOW, SendMessageW, SetLayeredWindowAttributes, SetWindowPos, ShowWindow, WM_NCCALCSIZE, WM_NCHITTEST,
            WM_NCLBUTTONDBLCLK, WM_NCLBUTTONDOWN, WM_NCLBUTTONUP, WM_NCMOUSELEAVE, WM_NCMOUSEMOVE, WM_SYSCOMMAND, WNDCLASSW, WS_CHILD, WS_EX_LAYERED,
            WS_EX_NOREDIRECTIONBITMAP,
        },
    },
};

pub const INK: u32 = 0x0010_0d0c;
const SINK: &str = "GigaplaySink";
const EDGE: isize = 1;
const BUTTON: isize = 2;

/// The page's maximize button, in CSS pixels.
#[derive(Deserialize, Debug, PartialEq, Clone, Copy)]
pub struct Rect {
    pub x: f64,
    pub y: f64,
    pub w: f64,
    pub h: f64,
}

impl Rect {
    /// In the window's pixels at `dpi`, or nothing for a rect no button has.
    fn at(self, dpi: u32) -> Option<RECT> {
        let sane = [self.x, self.y].iter().all(|v| (0.0..=16384.0).contains(v)) && [self.w, self.h].iter().all(|v| (1.0..=512.0).contains(v));
        let scale = f64::from(dpi.max(96)) / 96.0;
        let px = |v: f64| (v * scale).round() as i32;
        sane.then(|| RECT { left: px(self.x), top: px(self.y), right: px(self.x + self.w), bottom: px(self.y + self.h) })
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Default, Debug)]
pub struct Look {
    pub maximized: bool,
    pub mica: bool,
    pub hover: bool,
    pub pressed: bool,
}

pub fn message(look: Look) -> Value {
    json!({ "kind": "window", "maximized": look.maximized, "mica": look.mica, "hover": look.hover.then_some("max"), "pressed": look.pressed })
}

static LOOK: Mutex<Look> = Mutex::new(Look { maximized: false, mica: false, hover: false, pressed: false });
static BACKDROP: AtomicBool = AtomicBool::new(false);
static RESIZABLE: AtomicBool = AtomicBool::new(false);
static TRACKING: AtomicBool = AtomicBool::new(false);
static EDGE_SINK: AtomicPtr<c_void> = AtomicPtr::new(std::ptr::null_mut());
static BUTTON_SINK: AtomicPtr<c_void> = AtomicPtr::new(std::ptr::null_mut());
static CAPTION: Mutex<Option<Rect>> = Mutex::new(None);

pub fn look() -> Look {
    LOOK.lock().map(|look| *look).unwrap_or_default()
}

fn update(change: impl FnOnce(&mut Look)) {
    let Ok(mut look) = LOOK.lock() else { return };
    let was = *look;
    change(&mut look);
    let now = *look;
    drop(look);
    if now != was {
        crate::window::send(message(now));
    }
}

/// Windows' own "Transparency effects" (Settings, Personalization, Colors): off, Mica is a plain colour.
fn transparency() -> bool {
    crate::win::reg_number(HKEY_CURRENT_USER, r"Software\Microsoft\Windows\CurrentVersion\Themes\Personalize", "EnableTransparency") != Some(0)
}

/// Dark frame, and Mica behind the whole window where Windows has it (11 22H2 and later). The
/// empty blur region lets the client area's transparent pixels show it. → whether Mica is behind
/// the window, so the page can be transparent
pub fn dress(window: HWND, resizable: bool) -> bool {
    let dark: i32 = 1;
    let mica = DWMSBT_MAINWINDOW;
    let size = std::mem::size_of::<i32>() as u32;
    RESIZABLE.store(resizable, Ordering::SeqCst);
    let backdrop = unsafe {
        DwmSetWindowAttribute(window, DWMWA_USE_IMMERSIVE_DARK_MODE as _, &dark as *const i32 as *const _, size);
        DwmSetWindowAttribute(window, DWMWA_SYSTEMBACKDROP_TYPE as _, &mica as *const i32 as *const _, size) == 0
    };
    if backdrop {
        unsafe {
            let region = CreateRectRgn(0, 0, -1, -1);
            let blur = DWM_BLURBEHIND { dwFlags: DWM_BB_ENABLE | DWM_BB_BLURREGION, fEnable: 1, hRgnBlur: region, fTransitionOnMaximized: 0 };
            DwmEnableBlurBehindWindow(window, &blur);
            DeleteObject(region);
        }
    }
    BACKDROP.store(backdrop, Ordering::SeqCst);
    update(|look| look.mica = backdrop && transparency());
    backdrop
}

/// WM_SETTINGCHANGE: transparency effects may have been switched.
pub fn settings_changed() {
    update(|look| look.mica = BACKDROP.load(Ordering::SeqCst) && transparency());
}

/// WM_ERASEBKGND: black lets Mica through (it is drawn transparent), ink is the page's own colour.
pub fn erase(window: HWND, dc: HDC) {
    let mut area = RECT { left: 0, top: 0, right: 0, bottom: 0 };
    unsafe {
        GetClientRect(window, &mut area);
        if BACKDROP.load(Ordering::SeqCst) {
            FillRect(dc, &area, GetStockObject(BLACK_BRUSH) as HBRUSH);
        } else {
            let ink = CreateSolidBrush(INK);
            FillRect(dc, &area, ink);
            DeleteObject(ink);
        }
    }
}

/// The resize frame's thickness: the top band's height, and how far a maximized window reaches
/// past its screen.
fn frame(dpi: u32) -> i32 {
    unsafe { GetSystemMetricsForDpi(SM_CYSIZEFRAME, dpi) + GetSystemMetricsForDpi(SM_CXPADDEDBORDER, dpi) }
}

/// The window's size without its caption. `client` is the window rect the system proposes;
/// Windows' own frame sizing has already taken the sides and bottom out of it.
fn without_caption(client: &mut RECT, top: i32, maximized: bool, frame: i32) {
    client.top = top + if maximized { frame } else { 0 };
}

/// An auto-hidden taskbar shows when the mouse reaches the screen's edge, which a window covering
/// all of it would take: a maximized window leaves it two pixels.
fn leave_room(client: &mut RECT, edge: u32) {
    match edge {
        ABE_TOP => client.top += 2,
        ABE_BOTTOM => client.bottom -= 2,
        ABE_LEFT => client.left += 2,
        ABE_RIGHT => client.right -= 2,
        _ => {}
    }
}

/// WM_NCCALCSIZE.
pub fn calc_size(window: HWND, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    let client = lparam as *mut RECT;
    let top = unsafe { (*client).top };
    let done = unsafe { DefWindowProcW(window, WM_NCCALCSIZE, wparam, lparam) };
    if done != 0 {
        return done;
    }
    let maximized = unsafe { IsZoomed(window) } != 0;
    let client = unsafe { &mut *client };
    without_caption(client, top, maximized, frame(unsafe { GetDpiForWindow(window) }.max(96)));
    if maximized {
        for edge in autohidden_taskbars(window) {
            leave_room(client, edge);
        }
    }
    0
}

fn autohidden_taskbars(window: HWND) -> Vec<u32> {
    let mut bar: APPBARDATA = unsafe { std::mem::zeroed() };
    bar.cbSize = std::mem::size_of::<APPBARDATA>() as u32;
    if unsafe { SHAppBarMessage(ABM_GETSTATE, &mut bar) } as u32 & ABS_AUTOHIDE == 0 {
        return Vec::new();
    }
    let mut screen: MONITORINFO = unsafe { std::mem::zeroed() };
    screen.cbSize = std::mem::size_of::<MONITORINFO>() as u32;
    unsafe { GetMonitorInfoW(MonitorFromWindow(window, MONITOR_DEFAULTTONEAREST), &mut screen) };
    [ABE_TOP, ABE_BOTTOM, ABE_LEFT, ABE_RIGHT]
        .into_iter()
        .filter(|&edge| {
            let mut bar: APPBARDATA = unsafe { std::mem::zeroed() };
            bar.cbSize = std::mem::size_of::<APPBARDATA>() as u32;
            bar.uEdge = edge;
            bar.rc = screen.rcMonitor;
            unsafe { SHAppBarMessage(ABM_GETAUTOHIDEBAREX, &mut bar) != 0 }
        })
        .collect()
}

/// WM_SIZE (not minimized): the window's state for the page, and the invisible windows moved.
pub fn sized(window: HWND) {
    update(|look| look.maximized = unsafe { IsZoomed(window) } != 0);
    place(window);
}

/// Along the top band, which way it resizes, by how near a corner `x` is.
fn top_edge(x: i32, width: i32, corner: i32) -> u32 {
    if x < corner {
        HTTOPLEFT
    } else if x >= width - corner {
        HTTOPRIGHT
    } else {
        HTTOP
    }
}

fn sink(window: HWND, id: isize) -> HWND {
    let (class, empty) = (crate::win::wide(SINK), crate::win::wide(""));
    unsafe {
        let mut info: WNDCLASSW = std::mem::zeroed();
        info.lpfnWndProc = Some(on_sink);
        info.hInstance = GetModuleHandleW(std::ptr::null());
        info.lpszClassName = class.as_ptr();
        RegisterClassW(&info);
        let made = CreateWindowExW(
            WS_EX_LAYERED | WS_EX_NOREDIRECTIONBITMAP,
            class.as_ptr(),
            empty.as_ptr(),
            WS_CHILD,
            0,
            0,
            0,
            0,
            window,
            id as _,
            GetModuleHandleW(std::ptr::null()),
            std::ptr::null(),
        );
        if !made.is_null() {
            SetLayeredWindowAttributes(made, 0, 255, LWA_ALPHA);
        }
        made
    }
}

/// After the page's WebView2 is made, so they lie above it.
pub fn attach(window: HWND) {
    BUTTON_SINK.store(sink(window, BUTTON), Ordering::SeqCst);
    EDGE_SINK.store(sink(window, EDGE), Ordering::SeqCst);
    sized(window);
}

fn place(window: HWND) {
    let dpi = unsafe { GetDpiForWindow(window) }.max(96);
    let mut area = RECT { left: 0, top: 0, right: 0, bottom: 0 };
    unsafe { GetClientRect(window, &mut area) };
    let maximized = unsafe { IsZoomed(window) } != 0;
    let button = CAPTION.lock().ok().and_then(|rect| *rect).and_then(|rect| rect.at(dpi));
    let edge = (RESIZABLE.load(Ordering::SeqCst) && !maximized).then(|| RECT { bottom: frame(dpi), ..area });
    for (sink, rect) in [(&BUTTON_SINK, button), (&EDGE_SINK, edge)] {
        let sink = sink.load(Ordering::SeqCst);
        if sink.is_null() {
            continue;
        }
        match rect {
            Some(r) => unsafe {
                SetWindowPos(sink, HWND_TOP, r.left, r.top, r.right - r.left, r.bottom - r.top, SWP_NOACTIVATE | SWP_SHOWWINDOW);
            },
            None => unsafe {
                ShowWindow(sink, SW_HIDE);
            },
        }
    }
}

/// The page's `window` asks: its buttons, and where its maximize button is.
pub fn act(window: HWND, act: crate::bridge::WindowAct, max: Option<Rect>) {
    use crate::bridge::WindowAct;
    let command = match act {
        WindowAct::Minimize => SC_MINIMIZE,
        WindowAct::Maximize if unsafe { IsZoomed(window) } != 0 => SC_RESTORE,
        WindowAct::Maximize => SC_MAXIMIZE,
        WindowAct::Close => SC_CLOSE,
        WindowAct::Caption => {
            if let Ok(mut caption) = CAPTION.lock() {
                *caption = max;
            }
            place(window);
            return;
        }
    };
    unsafe { PostMessageW(window, WM_SYSCOMMAND, command as usize, 0) };
}

fn point(lparam: LPARAM) -> POINT {
    POINT { x: (lparam & 0xffff) as i16 as i32, y: ((lparam >> 16) & 0xffff) as i16 as i32 }
}

unsafe extern "system" fn on_sink(sink: HWND, message: u32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    let button = unsafe { GetWindowLongPtrW(sink, GWLP_ID) } == BUTTON;
    let window = unsafe { GetParent(sink) };
    match message {
        WM_NCHITTEST if button => HTMAXBUTTON as LRESULT,
        WM_NCHITTEST => {
            let mut at = point(lparam);
            let mut area = RECT { left: 0, top: 0, right: 0, bottom: 0 };
            unsafe {
                ScreenToClient(sink, &mut at);
                GetClientRect(sink, &mut area);
            }
            top_edge(at.x, area.right, 2 * frame(unsafe { GetDpiForWindow(sink) }.max(96))) as LRESULT
        }
        WM_NCLBUTTONDOWN | WM_NCLBUTTONDBLCLK if !button => unsafe { SendMessageW(window, message, wparam, lparam) },
        WM_NCMOUSEMOVE if button => {
            if !TRACKING.swap(true, Ordering::SeqCst) {
                let mut leave = TRACKMOUSEEVENT {
                    cbSize: std::mem::size_of::<TRACKMOUSEEVENT>() as u32,
                    dwFlags: TME_LEAVE | TME_NONCLIENT,
                    hwndTrack: sink,
                    dwHoverTime: 0,
                };
                unsafe { TrackMouseEvent(&mut leave) };
            }
            update(|look| look.hover = true);
            unsafe { DefWindowProcW(sink, message, wparam, lparam) }
        }
        WM_NCMOUSELEAVE if button => {
            TRACKING.store(false, Ordering::SeqCst);
            update(|look| *look = Look { hover: false, pressed: false, ..*look });
            0
        }
        WM_NCLBUTTONDOWN | WM_NCLBUTTONDBLCLK if button => {
            update(|look| look.pressed = true);
            0
        }
        WM_NCLBUTTONUP if button => {
            let pressed = look().pressed;
            update(|look| look.pressed = false);
            if pressed {
                act(window, crate::bridge::WindowAct::Maximize, None);
            }
            0
        }
        _ => unsafe { DefWindowProcW(sink, message, wparam, lparam) },
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_page_hears_the_windows_state() {
        assert_eq!(message(Look::default()), json!({ "kind": "window", "maximized": false, "mica": false, "hover": null, "pressed": false }));
        let over = message(Look { maximized: true, mica: true, hover: true, pressed: true });
        assert_eq!((over["hover"].as_str(), over["pressed"].as_bool(), over["maximized"].as_bool()), (Some("max"), Some(true), Some(true)));
    }

    #[test]
    fn the_maximize_button_in_the_windows_pixels() {
        let rect = Rect { x: 812.0, y: 0.0, w: 46.0, h: 32.0 };
        let at = |dpi| rect.at(dpi).map(|r| (r.left, r.top, r.right, r.bottom));
        assert_eq!(at(96), Some((812, 0, 858, 32)));
        assert_eq!(at(144), Some((1218, 0, 1287, 48)));
        assert_eq!(at(120), Some((1015, 0, 1073, 40)), "rounded at 125%");
        for bad in
            [Rect { w: 0.0, ..rect }, Rect { x: -1.0, ..rect }, Rect { h: f64::NAN, ..rect }, Rect { x: f64::INFINITY, ..rect }, Rect { w: 4000.0, ..rect }]
        {
            assert_eq!(bad.at(96).map(|r| r.left), None, "{bad:?}");
        }
    }

    #[test]
    fn the_caption_goes_and_a_maximized_window_stays_on_its_screen() {
        let mut client = RECT { left: 8, top: 39, right: 1032, bottom: 712 };
        without_caption(&mut client, 0, false, 8);
        assert_eq!((client.left, client.top, client.bottom), (8, 0, 712), "the caption's height is the page's");
        let mut maximized = RECT { left: 0, top: 31, right: 1920, bottom: 1040 };
        without_caption(&mut maximized, -8, true, 8);
        assert_eq!(maximized.top, 0, "the frame that overhangs the screen's top");
        for (edge, side) in [(ABE_BOTTOM, 1038), (ABE_TOP, 1040)] {
            let mut client = maximized;
            leave_room(&mut client, edge);
            assert_eq!(client.bottom, side);
        }
        let mut left = maximized;
        leave_room(&mut left, ABE_LEFT);
        assert_eq!((left.left, left.top), (2, 0));
    }

    #[test]
    fn the_top_band_resizes_up_and_by_its_corners() {
        assert_eq!(top_edge(0, 1000, 16), HTTOPLEFT);
        assert_eq!(top_edge(15, 1000, 16), HTTOPLEFT);
        assert_eq!(top_edge(500, 1000, 16), HTTOP);
        assert_eq!(top_edge(984, 1000, 16), HTTOPRIGHT);
        assert_eq!(top_edge(999, 1000, 16), HTTOPRIGHT);
    }
}
