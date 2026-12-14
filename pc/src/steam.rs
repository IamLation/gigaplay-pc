use std::{
    collections::HashSet,
    path::PathBuf,
    time::{Duration, Instant},
};

use windows_sys::Win32::System::Registry::{HKEY_CURRENT_USER, HKEY_LOCAL_MACHINE};

use crate::win;

pub struct SteamGame {
    pub id: u32,
    pub name: String,
    pub folder: PathBuf,
    pub last_played: u64,
}

/// appmanifest StateFlags: fully installed (an update may still be due).
const FULLY_INSTALLED: u64 = 4;

const NOT_GAMES: &[u32] = &[
    228980, // Steamworks Common Redistributables
    250820, // SteamVR
    431960, // Wallpaper Engine
];

fn is_tool(id: u32, name: &str) -> bool {
    let n = name.trim().to_lowercase();
    NOT_GAMES.contains(&id)
        || n == "proton"
        || n.starts_with("proton ")
        || n.starts_with("steam linux runtime")
        || n.starts_with("steamvr")
        || n.starts_with("steamworks")
        || n.starts_with("wallpaper engine")
        || n.contains("redistributable")
        || n.contains("dedicated server")
        || n.contains("soundtrack")
        || n.ends_with(" sdk")
        || n.contains(" sdk ")
}

/// The service sees only the machine's key; `close-games` and `launch` run in the person's
/// session and see theirs too.
fn installs() -> Vec<PathBuf> {
    [
        (HKEY_CURRENT_USER, r"Software\Valve\Steam", "SteamPath"),
        (HKEY_LOCAL_MACHINE, r"SOFTWARE\WOW6432Node\Valve\Steam", "InstallPath"),
        (HKEY_LOCAL_MACHINE, r"SOFTWARE\Valve\Steam", "InstallPath"),
    ]
    .into_iter()
    .filter_map(|(hive, key, value)| win::reg_text(hive, key, value))
    .map(|path| PathBuf::from(path.replace('/', "\\")))
    .collect()
}

pub fn libraries() -> Vec<PathBuf> {
    let installs = installs();
    let mut libraries = installs.clone();
    for install in &installs {
        for file in [install.join(r"steamapps\libraryfolders.vdf"), install.join(r"config\libraryfolders.vdf")] {
            if let Ok(bytes) = std::fs::read(&file) {
                libraries.extend(vdf_paths(&String::from_utf8_lossy(&bytes)));
            }
        }
    }
    let mut seen = HashSet::new();
    libraries.into_iter().filter(|l| l.join("steamapps").is_dir() && seen.insert(win::path_key(l))).collect()
}

pub fn common_folders() -> Vec<PathBuf> {
    libraries().into_iter().map(|l| l.join(r"steamapps\common")).filter(|c| c.is_dir()).collect()
}

pub fn games() -> Vec<SteamGame> {
    let mut seen = HashSet::new();
    let mut games = Vec::new();
    for library in libraries() {
        let apps = library.join("steamapps");
        let Ok(entries) = std::fs::read_dir(&apps) else { continue };
        for entry in entries.flatten() {
            let file = entry.file_name().to_string_lossy().to_lowercase();
            if !(file.starts_with("appmanifest_") && file.ends_with(".acf")) {
                continue;
            }
            let Ok(bytes) = std::fs::read(entry.path()) else { continue };
            let Some(m) = parse_manifest(&String::from_utf8_lossy(&bytes)) else { continue };
            // A folder's name, never a path: `..` would point End at the whole library.
            let plain = !m.installdir.is_empty() && !m.installdir.contains(['\\', '/']) && m.installdir != "." && m.installdir != "..";
            let folder = apps.join("common").join(&m.installdir);
            if m.flags & FULLY_INSTALLED == 0 || !plain || !folder.is_dir() || m.name.is_empty() || is_tool(m.id, &m.name) || !seen.insert(m.id) {
                continue;
            }
            games.push(SteamGame { id: m.id, name: m.name, folder, last_played: m.last_played });
        }
    }
    games.sort_by_key(|a| a.name.to_lowercase());
    games
}

#[derive(Debug, PartialEq)]
enum Token {
    Text(String),
    Open,
    Close,
}

fn tokens(text: &str) -> Vec<Token> {
    let mut out = Vec::new();
    let mut chars = text.chars().peekable();
    while let Some(c) = chars.next() {
        match c {
            '"' => {
                let mut s = String::new();
                while let Some(c) = chars.next() {
                    match c {
                        '\\' => match chars.next() {
                            Some('n') => s.push('\n'),
                            Some('t') => s.push('\t'),
                            Some(other) => s.push(other),
                            None => {}
                        },
                        '"' => break,
                        _ => s.push(c),
                    }
                }
                out.push(Token::Text(s));
            }
            '{' => out.push(Token::Open),
            '}' => out.push(Token::Close),
            '/' if chars.peek() == Some(&'/') => {
                for c in chars.by_ref() {
                    if c == '\n' {
                        break;
                    }
                }
            }
            _ => {}
        }
    }
    out
}

fn pairs(text: &str) -> Vec<(usize, String, String)> {
    let mut out = Vec::new();
    let mut depth = 0usize;
    let mut key: Option<String> = None;
    for token in tokens(text) {
        match token {
            Token::Open => {
                depth += 1;
                key = None;
            }
            Token::Close => {
                depth = depth.saturating_sub(1);
                key = None;
            }
            Token::Text(text) => match key.take() {
                None => key = Some(text),
                Some(k) => out.push((depth, k, text)),
            },
        }
    }
    out
}

/// `"path" "D:\\SteamLibrary"`, or `"1" "D:\\SteamLibrary"` in the old format.
fn vdf_paths(text: &str) -> Vec<PathBuf> {
    pairs(text)
        .into_iter()
        .filter(|(_, key, value)| key.eq_ignore_ascii_case("path") || (key.bytes().all(|b| b.is_ascii_digit()) && value.contains(":\\")))
        .map(|(_, _, value)| PathBuf::from(value))
        .collect()
}

struct Manifest {
    id: u32,
    name: String,
    installdir: String,
    flags: u64,
    last_played: u64,
}

fn parse_manifest(text: &str) -> Option<Manifest> {
    let mut m = Manifest { id: 0, name: String::new(), installdir: String::new(), flags: 0, last_played: 0 };
    for (depth, key, value) in pairs(text) {
        if depth != 1 {
            continue;
        }
        match key.to_ascii_lowercase().as_str() {
            "appid" => m.id = value.trim().parse().unwrap_or(0),
            "name" => m.name = value.trim().to_string(),
            "installdir" => m.installdir = value.trim().to_string(),
            "stateflags" => m.flags = value.trim().parse().unwrap_or(0),
            "lastplayed" => m.last_played = value.trim().parse().unwrap_or(0),
            _ => {}
        }
    }
    (m.id != 0).then_some(m)
}

const BIG_PICTURE_WAIT: Duration = Duration::from_secs(10);

pub fn launch(args: &[String]) -> anyhow::Result<()> {
    let id: u32 = args.first().and_then(|a| a.parse().ok()).ok_or_else(|| anyhow::anyhow!("which Steam game? (steam-game <app id>)"))?;
    let started = Instant::now();
    let open_already = big_picture_open();
    if !open_already {
        open("steam://open/bigpicture")?;
        while !big_picture_open() && started.elapsed() < BIG_PICTURE_WAIT {
            std::thread::sleep(Duration::from_millis(250));
        }
        // Let it finish drawing before the game takes the screen.
        std::thread::sleep(Duration::from_millis(800));
    }
    open(&format!("steam://rungameid/{id}"))?;
    tracing::info!(id, open_already, waited = ?started.elapsed(), "started the Steam game through Big Picture");
    Ok(())
}

fn open(url: &str) -> anyhow::Result<()> {
    win::shell_execute("open", url, "", windows_sys::Win32::UI::WindowsAndMessaging::SW_SHOWNORMAL)
}

fn big_picture_open() -> bool {
    if win::reg_number(HKEY_CURRENT_USER, r"Software\Valve\Steam", "BigPictureInForeground").is_some_and(|v| v != 0) {
        return true;
    }
    let mut found = false;
    win::each_window(|window| {
        if unsafe { windows_sys::Win32::UI::WindowsAndMessaging::IsWindowVisible(window) } != 0 {
            let title = win::window_title(window);
            found = title.starts_with("Steam Big Picture") || (win::window_class(window) == "SDL_app" && title.contains("Big Picture"));
        }
        !found
    });
    found
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn library_folders_from_vdf() {
        let text = "\"libraryfolders\"\n{\n\t\"0\"\n\t{\n\t\t\"path\"\t\t\"C:\\\\Program Files (x86)\\\\Steam\"\n\t\t\"apps\"\n\t\t{\n\t\t\t\"228980\"\t\t\"1234\"\n\t\t}\n\t}\n\t\"1\"\n\t{\n\t\t\"path\"\t\t\"D:\\\\SteamLibrary\"\n\t}\n}\n";
        assert_eq!(vdf_paths(text), vec![PathBuf::from(r"C:\Program Files (x86)\Steam"), PathBuf::from(r"D:\SteamLibrary")]);
        assert_eq!(vdf_paths("\"LibraryFolders\"\n{\n\t\"1\"\t\t\"E:\\\\Games\\\\Steam\"\n}"), vec![PathBuf::from(r"E:\Games\Steam")]);
    }

    #[test]
    fn app_manifest() {
        let text = "\"AppState\"\n{\n\t\"appid\"\t\t\"1086940\"\n\t\"universe\"\t\t\"1\"\n\t\"LauncherPath\"\t\t\"C:\\\\Program Files (x86)\\\\Steam\\\\steam.exe\"\n\t\"name\"\t\t\"Baldur's Gate 3\"\n\t\"StateFlags\"\t\t\"6\"\n\t\"installdir\"\t\t\"Baldurs Gate 3\"\n\t\"LastPlayed\"\t\t\"1793000000\"\n\t\"InstalledDepots\"\n\t{\n\t\t\"1086941\"\n\t\t{\n\t\t\t\"name\"\t\t\"not this\"\n\t\t}\n\t}\n}\n";
        let m = parse_manifest(text).unwrap();
        assert_eq!((m.id, m.name.as_str(), m.installdir.as_str(), m.flags, m.last_played), (1086940, "Baldur's Gate 3", "Baldurs Gate 3", 6, 1_793_000_000));
        assert!(m.flags & FULLY_INSTALLED != 0);
        let m = parse_manifest("\"AppState\" { \"appid\" \"7\" \"name\" \"The \\\"Game\\\"\" }").unwrap();
        assert_eq!(m.name, "The \"Game\"");
        assert!(parse_manifest("\"AppState\" { \"name\" \"no id\" }").is_none());
    }

    #[test]
    fn tools_are_not_games() {
        for name in [
            "Proton Experimental",
            "Proton 9.0",
            "Steam Linux Runtime 3.0 (sniper)",
            "Steamworks Common Redistributables",
            "SteamVR",
            "Wallpaper Engine",
            "ARK Dedicated Server",
            "Celeste Soundtrack",
        ] {
            assert!(is_tool(1, name), "{name}");
        }
        for name in ["Baldur's Gate 3", "Counter-Strike 2", "Portal 2", "Prototype"] {
            assert!(!is_tool(1, name), "{name}");
        }
        assert!(is_tool(228980, "anything"));
    }
}
