use std::{
    ffi::OsStr,
    os::windows::{
        ffi::OsStrExt,
        io::{AsRawHandle, FromRawHandle, OwnedHandle},
        process::CommandExt,
    },
    path::{Path, PathBuf},
    process::{Command, Stdio},
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};

use anyhow::{Context, Result, bail, ensure};
use windows_sys::{
    Win32::{
        Foundation::{BOOL, CloseHandle, ERROR_SUCCESS, HANDLE_FLAG_INHERIT, HWND, INVALID_HANDLE_VALUE, LPARAM, SetHandleInformation},
        System::{
            Diagnostics::ToolHelp::{CreateToolhelp32Snapshot, PROCESSENTRY32W, Process32FirstW, Process32NextW, TH32CS_SNAPPROCESS},
            Registry::{
                HKEY, KEY_SET_VALUE, REG_OPTION_NON_VOLATILE, REG_ROUTINE_FLAGS, REG_SZ, REG_VALUE_TYPE, RRF_RT_ANY, RRF_RT_REG_BINARY, RRF_RT_REG_DWORD,
                RRF_RT_REG_SZ, RegCloseKey, RegCreateKeyExW, RegDeleteKeyValueW, RegDeleteTreeW, RegGetValueW, RegSetValueExW,
            },
            Threading::{CREATE_NO_WINDOW, INFINITE, WaitForSingleObject},
        },
        UI::{
            Shell::{
                FOLDERID_CommonPrograms, FOLDERID_ProgramData, FOLDERID_ProgramFiles, FOLDERID_ProgramFilesX86, FOLDERID_System, FOLDERID_UserProfiles,
                FOLDERID_Windows, SHGetKnownFolderPath, ShellExecuteW,
            },
            WindowsAndMessaging::{EnumWindows, GetClassNameW, GetWindowTextW, GetWindowThreadProcessId, SHOW_WINDOW_CMD},
        },
    },
    core::GUID,
};

pub fn wide(text: impl AsRef<OsStr>) -> Vec<u16> {
    text.as_ref().encode_wide().chain(Some(0)).collect()
}

pub fn replace(from: &Path, to: &Path) -> std::io::Result<()> {
    use windows_sys::Win32::Storage::FileSystem::{MOVEFILE_REPLACE_EXISTING, MOVEFILE_WRITE_THROUGH, MoveFileExW};
    let moved = unsafe { MoveFileExW(wide(from).as_ptr(), wide(to).as_ptr(), MOVEFILE_REPLACE_EXISTING | MOVEFILE_WRITE_THROUGH) };
    if moved != 0 {
        return Ok(());
    }
    // Refused while anybody has `to` open (an antivirus). The standard library then asks for the move that isn't.
    std::fs::rename(from, to)
}

pub fn utf16(bytes: &[u8]) -> String {
    let units: Vec<u16> = bytes.as_chunks::<2>().0.iter().map(|pair| u16::from_le_bytes(*pair)).collect();
    String::from_utf16_lossy(&units)
}

pub fn hidden(command: &mut Command) -> &mut Command {
    command.creation_flags(CREATE_NO_WINDOW)
}

/// Runs it, hidden, to its good end.
pub fn runs(command: &mut Command, within: Duration) -> Result<()> {
    let mut process = hidden(command.stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null())).spawn().context("doesn't start")?;
    let started = Instant::now();
    while started.elapsed() < within {
        if let Some(status) = process.try_wait()? {
            ensure!(status.success(), "ends with {status}");
            return Ok(());
        }
        std::thread::sleep(Duration::from_millis(50));
    }
    let _ = process.kill();
    bail!("doesn't end")
}

/// No process started from here on gets this one's end of the pipe.
pub fn keep_to_ourselves(pipe: &impl AsRawHandle) {
    unsafe { SetHandleInformation(pipe.as_raw_handle(), HANDLE_FLAG_INHERIT, 0) };
}

pub fn wait_for(process: &OwnedHandle) {
    unsafe { WaitForSingleObject(process.as_raw_handle(), INFINITE) };
}

pub fn now_secs() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |d| d.as_secs())
}

pub fn shell_execute(verb: &str, file: impl AsRef<OsStr>, params: &str, show: SHOW_WINDOW_CMD) -> Result<()> {
    let (verb, target, params) = (wide(verb), wide(&file), wide(params));
    let result = unsafe { ShellExecuteW(std::ptr::null_mut(), verb.as_ptr(), target.as_ptr(), params.as_ptr(), std::ptr::null(), show) } as isize;
    ensure!(result > 32, "Windows couldn't open {} ({result})", file.as_ref().to_string_lossy());
    Ok(())
}

/// The exit code of what it started.
pub fn shell_execute_wait(verb: &str, file: impl AsRef<OsStr>, params: &str) -> Result<i32> {
    use windows_sys::Win32::{
        System::Threading::GetExitCodeProcess,
        UI::{
            Shell::{SEE_MASK_NOCLOSEPROCESS, SHELLEXECUTEINFOW, ShellExecuteExW},
            WindowsAndMessaging::SW_SHOWNORMAL,
        },
    };
    let (verb, target, params) = (wide(verb), wide(&file), wide(params));
    let mut info: SHELLEXECUTEINFOW = unsafe { std::mem::zeroed() };
    info.cbSize = size_of::<SHELLEXECUTEINFOW>() as u32;
    info.fMask = SEE_MASK_NOCLOSEPROCESS;
    info.lpVerb = verb.as_ptr();
    info.lpFile = target.as_ptr();
    info.lpParameters = params.as_ptr();
    info.nShow = SW_SHOWNORMAL;
    let started = unsafe { ShellExecuteExW(&mut info) } != 0 && !info.hProcess.is_null();
    ensure!(started, "Windows couldn't open {} ({})", file.as_ref().to_string_lossy(), std::io::Error::last_os_error());
    let process = unsafe { OwnedHandle::from_raw_handle(info.hProcess) };
    wait_for(&process);
    let mut code = 0;
    ensure!(unsafe { GetExitCodeProcess(process.as_raw_handle(), &mut code) } != 0, "no exit code");
    Ok(code as i32)
}

/// # Safety
/// `text` is null (then this is empty) or ends with a 0.
pub unsafe fn text(text: *const u16) -> String {
    if text.is_null() {
        return String::new();
    }
    let len = (0..).take_while(|&i| unsafe { *text.add(i) } != 0).count();
    String::from_utf16_lossy(unsafe { std::slice::from_raw_parts(text, len) })
}

fn known_folder(id: &GUID, fallback: &str) -> PathBuf {
    let mut path = std::ptr::null_mut();
    let found = unsafe { SHGetKnownFolderPath(id, 0, std::ptr::null_mut(), &mut path) } == 0;
    let folder = found.then(|| PathBuf::from(unsafe { text(path) }));
    unsafe { windows_sys::Win32::System::Com::CoTaskMemFree(path as *const _) };
    folder.unwrap_or_else(|| PathBuf::from(fallback))
}

pub fn file_tail(path: &Path, max: u64) -> std::io::Result<String> {
    use std::io::{Read, Seek, SeekFrom};
    let mut file = std::fs::File::open(path)?;
    let start = file.metadata()?.len().saturating_sub(max);
    file.seek(SeekFrom::Start(start))?;
    let mut bytes = Vec::new();
    file.take(max).read_to_end(&mut bytes)?;
    Ok(String::from_utf8_lossy(&bytes).into_owned())
}

pub fn path_key(path: &Path) -> String {
    path.to_string_lossy().replace('/', "\\").trim_end_matches('\\').to_lowercase()
}

pub fn program_data() -> PathBuf {
    known_folder(&FOLDERID_ProgramData, r"C:\ProgramData")
}

pub fn program_files() -> PathBuf {
    known_folder(&FOLDERID_ProgramFiles, r"C:\Program Files")
}

pub fn program_files_x86() -> PathBuf {
    known_folder(&FOLDERID_ProgramFilesX86, r"C:\Program Files (x86)")
}

pub fn start_menu() -> PathBuf {
    known_folder(&FOLDERID_CommonPrograms, r"C:\ProgramData\Microsoft\Windows\Start Menu\Programs")
}

pub fn users() -> PathBuf {
    known_folder(&FOLDERID_UserProfiles, r"C:\Users")
}

pub fn windows_dir() -> PathBuf {
    known_folder(&FOLDERID_Windows, r"C:\Windows")
}

pub fn system_dir() -> PathBuf {
    known_folder(&FOLDERID_System, r"C:\Windows\System32")
}

pub fn processes() -> Vec<(u32, String)> {
    let mut found = Vec::new();
    unsafe {
        let snapshot = CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0);
        if snapshot == INVALID_HANDLE_VALUE {
            return found;
        }
        let mut entry: PROCESSENTRY32W = std::mem::zeroed();
        entry.dwSize = size_of::<PROCESSENTRY32W>() as u32;
        let mut more = Process32FirstW(snapshot, &mut entry) != 0;
        while more {
            let len = entry.szExeFile.iter().position(|&c| c == 0).unwrap_or(entry.szExeFile.len());
            found.push((entry.th32ProcessID, String::from_utf16_lossy(&entry.szExeFile[..len])));
            more = Process32NextW(snapshot, &mut entry) != 0;
        }
        CloseHandle(snapshot);
    }
    found
}

/// Nobody is signed in at the PC itself: Sunshine can't start anything then. Not so while Windows doesn't say.
pub fn signed_out() -> bool {
    use windows_sys::Win32::System::RemoteDesktop::{
        WTS_CURRENT_SERVER_HANDLE, WTSFreeMemory, WTSGetActiveConsoleSessionId, WTSQuerySessionInformationW, WTSUserName,
    };
    let (mut name, mut bytes) = (std::ptr::null_mut(), 0);
    unsafe {
        if WTSQuerySessionInformationW(WTS_CURRENT_SERVER_HANDLE, WTSGetActiveConsoleSessionId(), WTSUserName, &mut name, &mut bytes) == 0 || name.is_null() {
            return false;
        }
        let nobody = *name == 0;
        WTSFreeMemory(name.cast());
        nobody
    }
}

pub fn each_window(mut each: impl FnMut(HWND) -> bool) {
    unsafe extern "system" fn call(window: HWND, data: LPARAM) -> BOOL {
        let each = unsafe { &mut *(data as *mut &mut dyn FnMut(HWND) -> bool) };
        BOOL::from(each(window))
    }
    let mut each: &mut dyn FnMut(HWND) -> bool = &mut each;
    unsafe { EnumWindows(Some(call), &mut each as *mut _ as LPARAM) };
}

pub fn window_process(window: HWND) -> u32 {
    let mut pid = 0;
    unsafe { GetWindowThreadProcessId(window, &mut pid) };
    pid
}

pub fn largest_window(pid: u32) -> Option<(HWND, u32, u32, u32)> {
    use windows_sys::Win32::{
        Foundation::RECT,
        UI::{
            HiDpi::GetDpiForWindow,
            WindowsAndMessaging::{GetWindowRect, IsWindowVisible},
        },
    };
    let mut largest: Option<(HWND, u32, u32)> = None;
    each_window(|window| {
        let mut rect: RECT = unsafe { std::mem::zeroed() };
        if window_process(window) == pid && unsafe { IsWindowVisible(window) } != 0 && unsafe { GetWindowRect(window, &mut rect) } != 0 {
            let (w, h) = ((rect.right - rect.left).max(0) as u32, (rect.bottom - rect.top).max(0) as u32);
            if largest.is_none_or(|(_, lw, lh)| u64::from(w) * u64::from(h) > u64::from(lw) * u64::from(lh)) {
                largest = Some((window, w, h));
            }
        }
        true
    });
    let (window, w, h) = largest.filter(|&(_, w, h)| w > 0 && h > 0)?;
    Some((window, w, h, unsafe { GetDpiForWindow(window) }.max(96)))
}

pub fn window_class(window: HWND) -> String {
    let mut class = [0u16; 256];
    let n = unsafe { GetClassNameW(window, class.as_mut_ptr(), class.len() as i32) };
    String::from_utf16_lossy(&class[..n.max(0) as usize])
}

pub fn reg_set_text(hive: HKEY, key: &str, name: &str, text: &str) -> Result<()> {
    let bytes: Vec<u8> = wide(text).iter().flat_map(|unit| unit.to_le_bytes()).collect();
    reg_set(hive, key, name, REG_SZ, &bytes)
}

pub fn reg_set_number(hive: HKEY, key: &str, name: &str, number: u32) -> Result<()> {
    reg_set(hive, key, name, windows_sys::Win32::System::Registry::REG_DWORD, &number.to_le_bytes())
}

fn reg_set(hive: HKEY, key: &str, name: &str, kind: REG_VALUE_TYPE, bytes: &[u8]) -> Result<()> {
    let mut opened = std::ptr::null_mut();
    let created = unsafe {
        RegCreateKeyExW(
            hive,
            wide(key).as_ptr(),
            0,
            std::ptr::null(),
            REG_OPTION_NON_VOLATILE,
            KEY_SET_VALUE,
            std::ptr::null(),
            &mut opened,
            std::ptr::null_mut(),
        )
    };
    ensure!(created == ERROR_SUCCESS, "couldn't open {key} ({created})");
    let set = unsafe { RegSetValueExW(opened, wide(name).as_ptr(), 0, kind, bytes.as_ptr(), bytes.len() as u32) };
    unsafe { RegCloseKey(opened) };
    ensure!(set == ERROR_SUCCESS, "couldn't set {name} in {key} ({set})");
    Ok(())
}

pub fn reg_has(hive: HKEY, key: &str, name: &str) -> bool {
    let found =
        unsafe { RegGetValueW(hive, wide(key).as_ptr(), wide(name).as_ptr(), RRF_RT_ANY, std::ptr::null_mut(), std::ptr::null_mut(), std::ptr::null_mut()) };
    found == ERROR_SUCCESS
}

pub fn reg_text(hive: HKEY, key: &str, name: &str) -> Option<String> {
    reg_text_in_view(hive, key, name, 0)
}

pub fn reg_text_in_view(hive: HKEY, key: &str, name: &str, view: REG_ROUTINE_FLAGS) -> Option<String> {
    let mut buffer = vec![0u16; 2048];
    let mut size = (buffer.len() * 2) as u32;
    let found = unsafe {
        RegGetValueW(hive, wide(key).as_ptr(), wide(name).as_ptr(), RRF_RT_REG_SZ | view, std::ptr::null_mut(), buffer.as_mut_ptr().cast(), &mut size)
    };
    if found != ERROR_SUCCESS {
        return None;
    }
    let text = String::from_utf16_lossy(&buffer[..(size as usize / 2).min(buffer.len())]).trim_end_matches('\0').to_string();
    (!text.is_empty()).then_some(text)
}

pub fn reg_bytes(hive: HKEY, key: &str, name: &str) -> Option<Vec<u8>> {
    let mut buffer = vec![0u8; 256];
    let mut size = buffer.len() as u32;
    let found =
        unsafe { RegGetValueW(hive, wide(key).as_ptr(), wide(name).as_ptr(), RRF_RT_REG_BINARY, std::ptr::null_mut(), buffer.as_mut_ptr().cast(), &mut size) };
    (found == ERROR_SUCCESS).then(|| {
        buffer.truncate(size as usize);
        buffer
    })
}

pub fn open(target: impl AsRef<OsStr>) -> Result<()> {
    shell_execute("open", target, "", windows_sys::Win32::UI::WindowsAndMessaging::SW_SHOWNORMAL)
}

pub fn copy_text(text: &str) -> Result<()> {
    use windows_sys::Win32::System::{
        DataExchange::{CloseClipboard, EmptyClipboard, OpenClipboard, SetClipboardData},
        Memory::{GMEM_MOVEABLE, GlobalAlloc, GlobalLock, GlobalUnlock},
    };
    const CF_UNICODETEXT: u32 = 13;
    let units = wide(text);
    unsafe {
        ensure!(OpenClipboard(std::ptr::null_mut()) != 0, "the clipboard is busy");
        EmptyClipboard();
        let memory = GlobalAlloc(GMEM_MOVEABLE, units.len() * 2);
        let locked = if memory.is_null() { std::ptr::null_mut() } else { GlobalLock(memory) as *mut u16 };
        let placed = !locked.is_null() && {
            std::ptr::copy_nonoverlapping(units.as_ptr(), locked, units.len());
            GlobalUnlock(memory);
            !SetClipboardData(CF_UNICODETEXT, memory).is_null()
        };
        if !placed && !memory.is_null() {
            windows_sys::Win32::Foundation::GlobalFree(memory);
        }
        CloseClipboard();
        ensure!(placed, "couldn't put the code on the clipboard");
    }
    Ok(())
}

pub fn reg_number(hive: HKEY, key: &str, name: &str) -> Option<u32> {
    let (mut number, mut size) = (0u32, 4u32);
    let found = unsafe {
        RegGetValueW(hive, wide(key).as_ptr(), wide(name).as_ptr(), RRF_RT_REG_DWORD, std::ptr::null_mut(), (&mut number as *mut u32).cast(), &mut size)
    };
    (found == ERROR_SUCCESS).then_some(number)
}

pub fn reg_delete_value(hive: HKEY, key: &str, name: &str) {
    unsafe { RegDeleteKeyValueW(hive, wide(key).as_ptr(), wide(name).as_ptr()) };
}

pub fn reg_delete_key(hive: HKEY, key: &str) {
    unsafe { RegDeleteTreeW(hive, wide(key).as_ptr()) };
}

pub fn window_title(window: HWND) -> String {
    let mut title = [0u16; 256];
    let n = unsafe { GetWindowTextW(window, title.as_mut_ptr(), title.len() as i32) };
    String::from_utf16_lossy(&title[..n.max(0) as usize])
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hears_how_what_it_started_ended() {
        assert_eq!(shell_execute_wait("open", system_dir().join("cmd.exe"), "/c exit 10").unwrap(), 10);
    }

    #[test]
    fn known_folders_are_found() {
        assert!(program_data().join("Microsoft").is_dir());
        assert!(system_dir().join("kernel32.dll").is_file());
        assert!(windows_dir().join("System32").is_dir());
        assert!(program_files().is_dir());
    }

    #[test]
    fn registry_values_round_trip() {
        use windows_sys::Win32::System::Registry::HKEY_CURRENT_USER;
        let key = format!(r"Software\GigaplayTest{}", std::process::id());
        reg_set_text(HKEY_CURRENT_USER, &key, "text", "Gigaplay for PC").unwrap();
        reg_set_number(HKEY_CURRENT_USER, &key, "number", 7).unwrap();
        assert_eq!(reg_text(HKEY_CURRENT_USER, &key, "text").as_deref(), Some("Gigaplay for PC"));
        assert_eq!(reg_number(HKEY_CURRENT_USER, &key, "number"), Some(7));
        reg_delete_value(HKEY_CURRENT_USER, &key, "text");
        assert!(!reg_has(HKEY_CURRENT_USER, &key, "text") && reg_has(HKEY_CURRENT_USER, &key, "number"));
        reg_delete_key(HKEY_CURRENT_USER, &key);
        assert!(!reg_has(HKEY_CURRENT_USER, &key, "number"));
    }

    #[test]
    fn this_process_is_listed() {
        assert!(processes().iter().any(|(pid, _)| *pid == std::process::id()));
    }
}
