use std::sync::{
    Mutex,
    atomic::{AtomicBool, AtomicPtr, AtomicU32, Ordering},
};

use windows_sys::Win32::{
    Foundation::{HWND, LPARAM, LRESULT, POINT, WPARAM},
    System::LibraryLoader::GetModuleHandleW,
    UI::{
        Shell::{NIF_ICON, NIF_MESSAGE, NIF_TIP, NIM_ADD, NIM_DELETE, NIM_MODIFY, NOTIFYICONDATAW, Shell_NotifyIconW},
        WindowsAndMessaging::{
            AppendMenuW, CreatePopupMenu, CreateWindowExW, DefWindowProcW, DestroyMenu, DispatchMessageW, FindWindowExW, GetCursorPos, GetMessageW,
            GetSystemMetrics, HWND_MESSAGE, IDI_APPLICATION, IMAGE_ICON, LR_DEFAULTCOLOR, LoadIconW, LoadImageW, MF_CHECKED, MF_SEPARATOR, MF_STRING, MSG,
            PostMessageW, PostQuitMessage, RegisterClassW, RegisterWindowMessageW, SM_CXSMICON, SM_CYSMICON, SetForegroundWindow, TPM_NONOTIFY, TPM_RETURNCMD,
            TPM_RIGHTBUTTON, TrackPopupMenu, TranslateMessage, WM_APP, WM_CLOSE, WM_DESTROY, WM_LBUTTONUP, WM_NULL, WM_RBUTTONUP, WNDCLASSW, WNDPROC,
        },
    },
};

use crate::win::wide;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Event {
    Open,
    OpenCode,
    Off,
    On,
    KeepAwake,
    LetSleep,
    UpdatesOn,
    UpdatesOff,
    UnlinkAll,
    Quit,
    Leave,
}

const CLASS: &str = "GigaplayTray";
const WINDOW_CLASS: &str = "GigaplayWindow";
/// The icon's messages: lParam is the mouse message.
const ICON: u32 = WM_APP + 1;
/// wParam 1: open on a new code.
const OPEN: u32 = WM_APP + 2;
const LEAVE: u32 = WM_APP + 3;
const ICON_ID: u32 = 1;

static WINDOW: AtomicPtr<core::ffi::c_void> = AtomicPtr::new(std::ptr::null_mut());
static OFF: AtomicBool = AtomicBool::new(false);
static AWAKE: AtomicBool = AtomicBool::new(false);
static UPDATES: AtomicBool = AtomicBool::new(true);
static TIP: Mutex<String> = Mutex::new(String::new());
type Handler<T> = Box<dyn Fn(T) + Send>;

static CHOSEN: Mutex<Option<Handler<Event>>> = Mutex::new(None);
/// Explorer restarted: the icon has to be added again.
static TASKBAR_CREATED: AtomicU32 = AtomicU32::new(0);

fn chosen(event: Event) {
    if let Ok(chosen) = CHOSEN.lock()
        && let Some(f) = chosen.as_ref()
    {
        f(event);
    }
}

fn icon_data(window: HWND) -> NOTIFYICONDATAW {
    let mut data: NOTIFYICONDATAW = unsafe { std::mem::zeroed() };
    data.cbSize = std::mem::size_of::<NOTIFYICONDATAW>() as u32;
    data.hWnd = window;
    data.uID = ICON_ID;
    data
}

fn add_icon(window: HWND) {
    let mut data = icon_data(window);
    data.uFlags = NIF_ICON | NIF_MESSAGE | NIF_TIP;
    data.uCallbackMessage = ICON;
    unsafe {
        // This program's icon: resource 1 (build.rs).
        let own =
            LoadImageW(GetModuleHandleW(std::ptr::null()), 1 as _, IMAGE_ICON, GetSystemMetrics(SM_CXSMICON), GetSystemMetrics(SM_CYSMICON), LR_DEFAULTCOLOR);
        data.hIcon = if own.is_null() { LoadIconW(std::ptr::null_mut(), IDI_APPLICATION) } else { own };
    }
    set_tip(&mut data);
    unsafe { Shell_NotifyIconW(NIM_ADD, &data) };
}

fn set_tip(data: &mut NOTIFYICONDATAW) {
    let tip = TIP.lock().map(|t| t.clone()).unwrap_or_default();
    let tip = wide(if tip.is_empty() { "Gigaplay" } else { &tip });
    let n = tip.len().min(data.szTip.len() - 1);
    data.szTip[..n].copy_from_slice(&tip[..n]);
    data.szTip[n] = 0;
}

pub fn tip(text: &str) {
    match TIP.lock() {
        Ok(mut tip) if *tip != text => *tip = text.to_string(),
        _ => return,
    }
    let window = WINDOW.load(Ordering::SeqCst);
    if !window.is_null() {
        let mut data = icon_data(window);
        data.uFlags = NIF_TIP;
        set_tip(&mut data);
        unsafe { Shell_NotifyIconW(NIM_MODIFY, &data) };
    }
}

pub fn show_off(off: bool) {
    OFF.store(off, Ordering::SeqCst);
}

pub fn show_awake(awake: bool) {
    AWAKE.store(awake, Ordering::SeqCst);
}

pub fn show_updates(automatic: bool) {
    UPDATES.store(automatic, Ordering::SeqCst);
}

const OPEN_ID: usize = 1;
const SWITCH_ID: usize = 2;
const QUIT_ID: usize = 3;
const AWAKE_ID: usize = 4;
const UPDATES_ID: usize = 5;
const UNLINK_ID: usize = 6;

fn items(off: bool, awake: bool, updates: bool) -> [(usize, &'static str, bool); 8] {
    [
        (OPEN_ID, "Open Gigaplay", false),
        (SWITCH_ID, if off { "Turn on" } else { "Turn off" }, false),
        (AWAKE_ID, "Keep awake", awake),
        (UPDATES_ID, "Install updates automatically", updates),
        (0, "", false),
        (UNLINK_ID, "Unlink all cars…", false),
        (0, "", false),
        (QUIT_ID, "Quit (turns Gigaplay off)", false),
    ]
}

fn menu(window: HWND) {
    let off = OFF.load(Ordering::SeqCst);
    let awake = AWAKE.load(Ordering::SeqCst);
    let updates = UPDATES.load(Ordering::SeqCst);
    unsafe {
        let menu = CreatePopupMenu();
        for (id, words, ticked) in items(off, awake, updates) {
            if id == 0 {
                AppendMenuW(menu, MF_SEPARATOR, 0, std::ptr::null());
            } else {
                AppendMenuW(menu, MF_STRING | if ticked { MF_CHECKED } else { 0 }, id, wide(words).as_ptr());
            }
        }
        let mut at = POINT { x: 0, y: 0 };
        GetCursorPos(&mut at);
        // Windows closes the menu on a click elsewhere only for the foreground window.
        SetForegroundWindow(window);
        let picked = TrackPopupMenu(menu, TPM_RIGHTBUTTON | TPM_RETURNCMD | TPM_NONOTIFY, at.x, at.y, 0, window, std::ptr::null());
        PostMessageW(window, WM_NULL, 0, 0);
        DestroyMenu(menu);
        match picked as usize {
            OPEN_ID => chosen(Event::Open),
            SWITCH_ID => chosen(if off { Event::On } else { Event::Off }),
            AWAKE_ID => chosen(if awake { Event::LetSleep } else { Event::KeepAwake }),
            UPDATES_ID => chosen(if updates { Event::UpdatesOff } else { Event::UpdatesOn }),
            UNLINK_ID => chosen(Event::UnlinkAll),
            QUIT_ID => chosen(Event::Quit),
            _ => {}
        }
    }
}

unsafe extern "system" fn on_message(window: HWND, message: u32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    match message {
        ICON => match lparam as u32 {
            WM_LBUTTONUP => chosen(Event::Open),
            WM_RBUTTONUP => menu(window),
            _ => {}
        },
        OPEN => chosen(if wparam != 0 { Event::OpenCode } else { Event::Open }),
        LEAVE => chosen(Event::Leave),
        WM_DESTROY => {
            unsafe { Shell_NotifyIconW(NIM_DELETE, &icon_data(window)) };
            WINDOW.store(std::ptr::null_mut(), Ordering::SeqCst);
            unsafe { PostQuitMessage(0) };
        }
        other if other != 0 && other == TASKBAR_CREATED.load(Ordering::SeqCst) => add_icon(window),
        _ => return unsafe { DefWindowProcW(window, message, wparam, lparam) },
    }
    0
}

/// The icon by the clock, alone in its process. The window runs in its own process only while
/// open. Each finds the other through a message-only window.
pub fn start(on_choice: impl Fn(Event) + Send + 'static) {
    if let Ok(mut chosen) = CHOSEN.lock() {
        *chosen = Some(Box::new(on_choice));
    }
    TASKBAR_CREATED.store(unsafe { RegisterWindowMessageW(wide("TaskbarCreated").as_ptr()) }, Ordering::SeqCst);
    message_window(CLASS, Some(on_message), |window| {
        WINDOW.store(window, Ordering::SeqCst);
        add_icon(window);
    });
}

fn message_window(class: &'static str, proc: WNDPROC, made: impl FnOnce(HWND) + Send + 'static) {
    std::thread::spawn(move || unsafe {
        let class = wide(class);
        let instance = GetModuleHandleW(std::ptr::null());
        let mut info: WNDCLASSW = std::mem::zeroed();
        info.lpfnWndProc = proc;
        info.hInstance = instance;
        info.lpszClassName = class.as_ptr();
        RegisterClassW(&info);
        let window = CreateWindowExW(0, class.as_ptr(), class.as_ptr(), 0, 0, 0, 0, 0, HWND_MESSAGE, std::ptr::null_mut(), instance, std::ptr::null());
        if window.is_null() {
            tracing::warn!("no message window: {}", std::io::Error::last_os_error());
            return;
        }
        made(window);
        let mut message: MSG = std::mem::zeroed();
        while GetMessageW(&mut message, std::ptr::null_mut(), 0, 0) > 0 {
            TranslateMessage(&message);
            DispatchMessageW(&message);
        }
    });
}

pub fn remove() {
    let window = WINDOW.load(Ordering::SeqCst);
    if !window.is_null() {
        unsafe { Shell_NotifyIconW(NIM_DELETE, &icon_data(window)) };
        // The icon's thread owns the window, and ends with it.
        unsafe { PostMessageW(window, WM_CLOSE, 0, 0) };
    }
}

fn find(class: &str) -> HWND {
    unsafe { FindWindowExW(HWND_MESSAGE, std::ptr::null_mut(), wide(class).as_ptr(), std::ptr::null()) }
}

fn other() -> HWND {
    find(CLASS)
}

pub fn open_other(open: bool, code: bool) -> bool {
    let window = other();
    if window.is_null() {
        return false;
    }
    if open {
        unsafe {
            windows_sys::Win32::UI::WindowsAndMessaging::AllowSetForegroundWindow(windows_sys::Win32::UI::WindowsAndMessaging::ASFW_ANY);
            PostMessageW(window, OPEN, code as usize, 0);
        }
    }
    true
}

pub fn close_other() {
    for window in [other(), find(WINDOW_CLASS)] {
        if !window.is_null() {
            unsafe { PostMessageW(window, LEAVE, 0, 0) };
        }
    }
}

/// The window's process, if open, comes forward. The icon was just clicked, so this process
/// may hand it the right to come to the front.
pub fn open_window(code: bool) -> bool {
    use windows_sys::Win32::UI::WindowsAndMessaging::{AllowSetForegroundWindow, GetWindowThreadProcessId};
    let window = find(WINDOW_CLASS);
    if window.is_null() {
        return false;
    }
    unsafe {
        let mut pid = 0u32;
        GetWindowThreadProcessId(window, &mut pid);
        AllowSetForegroundWindow(pid);
        PostMessageW(window, OPEN, code as usize, 0);
    }
    true
}

pub fn close_window() {
    let window = find(WINDOW_CLASS);
    if !window.is_null() {
        unsafe { PostMessageW(window, LEAVE, 0, 0) };
    }
}

static WINDOW_OPEN: Mutex<Option<Handler<bool>>> = Mutex::new(None);

unsafe extern "system" fn on_window_message(window: HWND, message: u32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    match message {
        OPEN => {
            if let Ok(open) = WINDOW_OPEN.lock()
                && let Some(f) = open.as_ref()
            {
                f(wparam != 0);
            }
            0
        }
        LEAVE => std::process::exit(0),
        _ => unsafe { DefWindowProcW(window, message, wparam, lparam) },
    }
}

pub fn listen(on_open: impl Fn(bool) + Send + 'static) {
    if let Ok(mut open) = WINDOW_OPEN.lock() {
        *open = Some(Box::new(on_open));
    }
    message_window(WINDOW_CLASS, Some(on_window_message), |_| {});
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn keep_awake_is_ticked_in_the_menu_as_the_service_says() {
        let words =
            |off, awake, updates| items(off, awake, updates).iter().map(|(_, w, t)| format!("{w}{}", if *t { " (ticked)" } else { "" })).collect::<Vec<_>>();
        assert_eq!(
            words(false, true, true),
            [
                "Open Gigaplay",
                "Turn off",
                "Keep awake (ticked)",
                "Install updates automatically (ticked)",
                "",
                "Unlink all cars…",
                "",
                "Quit (turns Gigaplay off)"
            ]
        );
        assert_eq!(words(true, false, false)[1..4], ["Turn on".to_string(), "Keep awake".to_string(), "Install updates automatically".to_string()]);
    }
}
