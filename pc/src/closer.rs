use std::{
    collections::HashSet,
    path::{Path, PathBuf},
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};

use tracing::{info, warn};

use crate::{games, state, win};

const GRACE: Duration = Duration::from_secs(4);
const HELPERS: Duration = Duration::from_secs(1);
const PROTECTED: &[&str] = &[
    "steam.exe",
    "steamwebhelper.exe",
    "steamservice.exe",
    "epicgameslauncher.exe",
    "epicwebhelper.exe",
    "explorer.exe",
    "sunshine.exe",
    "gigaplay-pc.exe",
    "wallpaper32.exe",
    "wallpaper64.exe",
];

pub fn since_path() -> PathBuf {
    state::data_dir().join("games-since.txt")
}

fn now_ms() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_millis() as u64).unwrap_or(0)
}

pub fn mark_start() {
    if let Err(err) = std::fs::write(since_path(), now_ms().to_string()) {
        warn!("couldn't note when the stream started: {err}");
    }
}

fn since() -> Option<u64> {
    std::fs::read_to_string(since_path()).ok()?.trim().parse().ok()
}

pub fn run(args: &[String]) {
    let started = Instant::now();
    let own: Vec<PathBuf> = args.iter().map(PathBuf::from).filter(|p| usable(p) && game_folder(p)).collect();
    let roots = libraries();
    let since = since();

    let me = std::process::id();
    let all = processes();
    let targets: Vec<&Proc> = all.iter().filter(|p| p.pid != me && is_target(p, &own, &roots, since)).collect();
    info!(
        own = own.len(),
        libraries = roots.len(),
        since = ?since,
        seen = all.len(),
        closing = targets.len(),
        "closing games"
    );
    if !targets.is_empty() {
        close(&targets);
    }
    info!(took = ?started.elapsed(), "closing games: done");
}

fn libraries() -> Vec<PathBuf> {
    let mut roots = crate::steam::common_folders();
    roots.extend(games::epic_folders().into_iter().filter(|p| game_folder(p)));
    roots.extend(games::xbox_folders());
    roots.retain(|p| usable(p));
    roots
}

pub struct Started {
    roots: Vec<PathBuf>,
    since: Option<u64>,
}

impl Started {
    pub fn now() -> Self {
        Self { roots: libraries(), since: since() }
    }

    pub fn processes(&self) -> HashSet<u32> {
        processes().iter().filter(|p| is_target(p, &[], &self.roots, self.since)).map(|p| p.pid).collect()
    }
}

struct Proc {
    pid: u32,
    path: String,
    created: u64,
}

impl Proc {
    fn name(&self) -> &str {
        self.path.rsplit(['\\', '/']).next().unwrap_or(&self.path)
    }
}

fn usable(folder: &Path) -> bool {
    let text = win::path_key(folder);
    if text.split('\\').filter(|p| !p.is_empty()).count() < 2 || !folder.is_absolute() {
        return false;
    }
    let windows = win::path_key(&win::windows_dir());
    let broad = [win::program_files(), win::program_files_x86(), win::program_data(), win::users()];
    !(text == windows || text.starts_with(&(windows + "\\")) || broad.iter().any(|b| win::path_key(b) == text))
}

fn game_folder(folder: &Path) -> bool {
    let named = |p: Option<&Path>, name: &str| p.and_then(Path::file_name).is_some_and(|n| n.eq_ignore_ascii_case(name));
    folder.join(".egstore").is_dir()
        || folder.join("MicrosoftGame.config").is_file()
        || folder.join(r"Content\MicrosoftGame.config").is_file()
        || (named(folder.parent(), "common") && named(folder.parent().and_then(Path::parent), "steamapps"))
}

fn under(path: &str, folder: &Path) -> bool {
    let (folder, path) = (win::path_key(folder), win::path_key(Path::new(path)));
    path.len() > folder.len() + 1 && path.starts_with(&folder) && path.as_bytes()[folder.len()] == b'\\'
}

fn is_target(p: &Proc, own: &[PathBuf], roots: &[PathBuf], since: Option<u64>) -> bool {
    if PROTECTED.iter().any(|n| p.name().eq_ignore_ascii_case(n)) {
        return false;
    }
    if own.iter().any(|f| under(&p.path, f)) {
        return true;
    }
    roots.iter().any(|f| under(&p.path, f)) && since.is_none_or(|s| p.created + 1000 >= s)
}

fn processes() -> Vec<Proc> {
    use windows_sys::Win32::{
        Foundation::{CloseHandle, FILETIME},
        System::Threading::{GetProcessTimes, OpenProcess, PROCESS_NAME_WIN32, PROCESS_QUERY_LIMITED_INFORMATION, QueryFullProcessImageNameW},
    };

    // Anti-cheat blocks reading a game's modules, but not QueryFullProcessImageName.
    win::processes()
        .into_iter()
        .filter(|&(pid, _)| pid > 4)
        .filter_map(|(pid, _)| unsafe {
            let handle = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid);
            if handle.is_null() {
                return None;
            }
            let mut buffer = [0u16; 1024];
            let mut len = buffer.len() as u32;
            let path = (QueryFullProcessImageNameW(handle, PROCESS_NAME_WIN32, buffer.as_mut_ptr(), &mut len) != 0)
                .then(|| String::from_utf16_lossy(&buffer[..len as usize]));
            let zero = FILETIME { dwLowDateTime: 0, dwHighDateTime: 0 };
            let (mut created, mut exited, mut kernel, mut user) = (zero, zero, zero, zero);
            let created = if GetProcessTimes(handle, &mut created, &mut exited, &mut kernel, &mut user) != 0 { filetime_ms(created) } else { 0 };
            CloseHandle(handle);
            Some(Proc { pid, path: path?, created })
        })
        .collect()
}

pub fn filetime_ms(time: windows_sys::Win32::Foundation::FILETIME) -> u64 {
    // 100 ns steps since 1601 to ms since 1970.
    let ticks = (u64::from(time.dwHighDateTime) << 32) | u64::from(time.dwLowDateTime);
    (ticks / 10_000).saturating_sub(11_644_473_600_000)
}

fn close(targets: &[&Proc]) {
    use windows_sys::Win32::{
        Foundation::{CloseHandle, HANDLE, WAIT_OBJECT_0},
        System::Threading::{OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION, PROCESS_SYNCHRONIZE, PROCESS_TERMINATE, TerminateProcess, WaitForSingleObject},
        UI::WindowsAndMessaging::{PostMessageW, WM_CLOSE},
    };

    // Opened first: Windows can't reuse an ended process's id while a handle to it is open.
    let handles: Vec<(u32, HANDLE)> = targets
        .iter()
        .filter_map(|p| {
            let handle = unsafe { OpenProcess(PROCESS_SYNCHRONIZE | PROCESS_TERMINATE | PROCESS_QUERY_LIMITED_INFORMATION, 0, p.pid) };
            if handle.is_null() {
                warn!(pid = p.pid, error = %std::io::Error::last_os_error(), "can't close it (no access)");
                None
            } else {
                Some((p.pid, handle))
            }
        })
        .collect();
    let gone = |handle: HANDLE| (unsafe { WaitForSingleObject(handle, 0) }) == WAIT_OBJECT_0;

    let pids: Vec<u32> = handles.iter().map(|(pid, _)| *pid).collect();
    let windows = windows_of(&pids);
    for (window, _) in &windows {
        unsafe { PostMessageW(*window as _, WM_CLOSE, 0, 0) };
    }
    if !windows.is_empty() {
        let windowed: HashSet<u32> = windows.iter().map(|(_, pid)| *pid).collect();
        let deadline = Instant::now() + GRACE;
        let mut windows_gone: Option<Instant> = None;
        while Instant::now() < deadline && !handles.iter().all(|(_, h)| gone(*h)) {
            if windows_gone.is_none() && handles.iter().filter(|(pid, _)| windowed.contains(pid)).all(|(_, h)| gone(*h)) {
                windows_gone = Some(Instant::now());
            }
            if windows_gone.is_some_and(|at| at.elapsed() >= HELPERS) {
                break;
            }
            std::thread::sleep(Duration::from_millis(150));
        }
    }

    for (pid, handle) in &handles {
        if gone(*handle) {
            info!(pid, "closed");
        } else if (unsafe { TerminateProcess(*handle, 1) }) != 0 {
            unsafe { WaitForSingleObject(*handle, 3000) };
            info!(pid, "ended (it didn't close by itself)");
        } else {
            warn!(pid, error = %std::io::Error::last_os_error(), "couldn't end it");
        }
        unsafe { CloseHandle(*handle) };
    }
}

fn windows_of(pids: &[u32]) -> Vec<(usize, u32)> {
    use windows_sys::Win32::UI::WindowsAndMessaging::{GW_OWNER, GetWindow, IsWindowVisible};
    let mut found = Vec::new();
    win::each_window(|window| {
        let pid = win::window_process(window);
        if pids.contains(&pid) && unsafe { IsWindowVisible(window) } != 0 && unsafe { GetWindow(window, GW_OWNER) }.is_null() {
            found.push((window as usize, pid));
        }
        true
    });
    found
}

#[cfg(test)]
mod tests {
    use super::*;

    fn proc(path: &str, created: u64) -> Proc {
        Proc { pid: 100, path: path.into(), created }
    }

    #[test]
    fn inside_a_folder() {
        assert!(under(r"D:\SteamLibrary\steamapps\common\Game\game.exe", Path::new(r"d:\steamlibrary\steamapps\common")));
        assert!(under("D:/Epic Games/Fortnite/FortniteGame/Binaries/Win64/FortniteClient-Win64-Shipping.exe", Path::new(r"D:\Epic Games\Fortnite\")));
        assert!(!under(r"D:\Epic Games\FortniteOther\a.exe", Path::new(r"D:\Epic Games\Fortnite")));
        assert!(!under(r"D:\Epic Games\Fortnite", Path::new(r"D:\Epic Games\Fortnite")));
    }

    #[test]
    fn what_gets_closed() {
        let common = vec![PathBuf::from(r"D:\SteamLibrary\steamapps\common")];
        let own = vec![PathBuf::from(r"D:\Epic Games\Fortnite")];
        let since = Some(1_000_000);
        assert!(is_target(&proc(r"D:\SteamLibrary\steamapps\common\Game\game.exe", 1_000_500), &[], &common, since));
        assert!(!is_target(&proc(r"D:\SteamLibrary\steamapps\common\wallpaper_engine\ui32.exe", 900_000), &[], &common, since));
        assert!(is_target(&proc(r"D:\Epic Games\Fortnite\FortniteGame\Binaries\Win64\FortniteClient-Win64-Shipping.exe", 5), &own, &common, since));
        assert!(!is_target(&proc(r"D:\SteamLibrary\steamapps\common\x\steam.exe", 2_000_000), &[], &common, since));
        assert!(!is_target(&proc(r"C:\Program Files\Other\app.exe", 2_000_000), &own, &common, since));
        assert!(is_target(&proc(r"D:\SteamLibrary\steamapps\common\Game\game.exe", 5), &[], &common, None));
    }

    #[test]
    fn folders_that_are_too_broad() {
        assert!(!usable(Path::new(r"C:\")));
        assert!(!usable(Path::new(r"D:\")));
        assert!(usable(Path::new(r"D:\Fortnite")));
        assert!(usable(Path::new(r"D:\Epic Games\Fortnite")));
        assert!(!usable(Path::new("relative\\path")));
        for broad in [win::program_files(), win::program_files_x86(), win::program_data(), win::users(), win::windows_dir(), win::system_dir()] {
            assert!(!usable(&broad), "{}", broad.display());
        }
        assert!(usable(&win::program_files().join(r"Epic Games\Fortnite")));
    }

    #[test]
    fn only_game_folders_are_closed_by_folder() {
        let root = std::env::temp_dir().join(format!("gigaplay-closer-{}", std::process::id()));
        let epic = root.join("Fort");
        let steam = root.join(r"steamapps\common\Game");
        let plain = root.join("Documents");
        for dir in [epic.join(".egstore"), steam.clone(), plain.clone()] {
            std::fs::create_dir_all(dir).unwrap();
        }
        assert!(game_folder(&epic) && game_folder(&steam));
        assert!(!game_folder(&plain) && !game_folder(&root));
        let _ = std::fs::remove_dir_all(&root);
    }
}
