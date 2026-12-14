use std::{
    fs,
    path::{Path, PathBuf},
};

use sha2::{Digest, Sha256};

#[derive(Clone, Debug)]
pub struct XboxGame {
    pub name: String,
    pub folder: String,
    pub aumid: String,
    pub store_id: Option<String>,
}

/// The Minecraft Launcher: Java Edition reads no controller, and runs from outside the game
/// folder, so End couldn't close it.
const SKIP: &[&str] = &["Microsoft.4297127D64EC6"];

/// `.GamingRoot`: "RGBX", 4 more bytes, then UTF-16 folder names (relative to the drive),
/// each ending in a 0.
fn gaming_root_dirs(bytes: &[u8]) -> Vec<String> {
    if bytes.len() < 8 || &bytes[..4] != b"RGBX" {
        return Vec::new();
    }
    crate::win::utf16(&bytes[8..])
        .split('\0')
        .map(|s| s.trim().trim_start_matches(['\\', '/']).to_string())
        .filter(|s| !s.is_empty() && !s.chars().any(|c| c.is_control() || c == '\u{FFFD}'))
        .collect()
}

fn library_folders() -> Vec<PathBuf> {
    let mut dirs = Vec::new();
    for letter in b'C'..=b'Z' {
        let drive = PathBuf::from(format!("{}:\\", letter as char));
        if let Ok(bytes) = fs::read(drive.join(".GamingRoot")) {
            for dir in gaming_root_dirs(&bytes) {
                dirs.push(if dir.contains(':') { PathBuf::from(dir) } else { drive.join(dir) });
            }
        }
        dirs.push(drive.join("XboxGames"));
    }
    let mut seen = std::collections::HashSet::new();
    dirs.retain(|d| seen.insert(d.to_string_lossy().to_lowercase()) && d.is_dir());
    dirs
}

fn decode(bytes: &[u8]) -> String {
    if bytes.starts_with(&[0xFF, 0xFE]) {
        return crate::win::utf16(&bytes[2..]);
    }
    let bytes = bytes.strip_prefix(&[0xEF, 0xBB, 0xBF]).unwrap_or(bytes);
    String::from_utf8_lossy(bytes).into_owned()
}

fn tag<'a>(xml: &'a str, name: &str) -> Option<&'a str> {
    let open = format!("<{name}");
    let mut from = 0;
    while let Some(at) = xml[from..].find(&open) {
        let start = from + at + open.len();
        let next = xml[start..].chars().next()?;
        if next.is_whitespace() || next == '>' || next == '/' {
            let end = xml[start..].find('>')? + start;
            return Some(&xml[start..end]);
        }
        from = start;
    }
    None
}

fn attr(tag: &str, name: &str) -> Option<String> {
    let mut from = 0;
    while let Some(at) = tag[from..].find(name) {
        let start = from + at;
        let before_ok = start == 0 || tag[..start].ends_with(char::is_whitespace);
        let rest = tag[start + name.len()..].trim_start();
        if before_ok && let Some(rest) = rest.strip_prefix('=') {
            let rest = rest.trim_start();
            let quote = rest.chars().next()?;
            if quote == '"' || quote == '\'' {
                let value = &rest[1..];
                let end = value.find(quote)?;
                return Some(unescape(&value[..end]));
            }
        }
        from = start + name.len();
    }
    None
}

fn text(xml: &str, name: &str) -> Option<String> {
    let open = format!("<{name}>");
    let close = format!("</{name}>");
    let start = xml.find(&open)? + open.len();
    let end = xml[start..].find(&close)? + start;
    let value = unescape(xml[start..end].trim());
    (!value.is_empty()).then_some(value)
}

fn unescape(s: &str) -> String {
    s.replace("&quot;", "\"").replace("&apos;", "'").replace("&lt;", "<").replace("&gt;", ">").replace("&amp;", "&")
}

#[derive(Debug, PartialEq)]
struct Config {
    name: String,
    publisher: String,
    app_id: String,
    display_name: Option<String>,
    store_id: Option<String>,
}

fn parse_config(xml: &str) -> Option<Config> {
    let identity = tag(xml, "Identity")?;
    let name = attr(identity, "Name")?;
    let publisher = attr(identity, "Publisher")?;
    let list = xml.find("<ExecutableList").map_or(xml, |at| &xml[at..]);
    let app_id = attr(tag(list, "Executable")?, "Id")?;
    let display_name = tag(xml, "ShellVisuals")
        .and_then(|t| attr(t, "DefaultDisplayName"))
        .map(|d| d.trim().to_string())
        .filter(|d| !d.is_empty() && !d.starts_with("ms-resource"));
    let store_id = text(xml, "StoreId").filter(|id| id.len() <= 20 && id.chars().all(|c| c.is_ascii_alphanumeric()));
    Some(Config { name, publisher, app_id, display_name, store_id })
}

/// Windows' publisher id, as in a package family name: the first 8 bytes of SHA-256 over the
/// publisher (UTF-16), shifted to 65 bits, as 13 characters of Crockford base32.
fn publisher_id(publisher: &str) -> String {
    let utf16: Vec<u8> = publisher.encode_utf16().flat_map(u16::to_le_bytes).collect();
    let hash = Sha256::digest(&utf16);
    let first: [u8; 8] = hash[..8].try_into().unwrap_or_default();
    let bits = u128::from(u64::from_be_bytes(first)) << 1;
    const ALPHABET: &[u8; 32] = b"0123456789abcdefghjkmnpqrstvwxyz";
    (0..13).rev().map(|i| ALPHABET[((bits >> (i * 5)) & 31) as usize] as char).collect()
}

fn config_in(folder: &Path) -> Option<String> {
    [folder.join("Content").join("MicrosoftGame.config"), folder.join("MicrosoftGame.config")]
        .iter()
        .find_map(|path| fs::read(path).ok())
        .map(|bytes| decode(&bytes))
}

fn game_in(folder: &Path) -> Option<XboxGame> {
    let config = parse_config(&config_in(folder)?)?;
    if SKIP.iter().any(|s| s.eq_ignore_ascii_case(&config.name)) {
        return None;
    }
    let folder_name = folder.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
    Some(XboxGame {
        name: config.display_name.unwrap_or(folder_name),
        folder: folder.display().to_string(),
        aumid: format!("{}_{}!{}", config.name, publisher_id(&config.publisher), config.app_id),
        store_id: config.store_id,
    })
}

pub fn games() -> Vec<XboxGame> {
    let mut games: Vec<XboxGame> = Vec::new();
    for library in library_folders() {
        let Ok(entries) = fs::read_dir(&library) else { continue };
        for entry in entries.flatten().filter(|e| e.path().is_dir()) {
            if let Some(game) = game_in(&entry.path())
                && !games.iter().any(|g| g.aumid.eq_ignore_ascii_case(&game.aumid))
            {
                games.push(game);
            }
        }
    }
    games.sort_by_key(|a| a.name.to_lowercase());
    games
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn microsofts_publisher_id() {
        assert_eq!(publisher_id("CN=Microsoft Corporation, O=Microsoft Corporation, L=Redmond, S=Washington, C=US"), "8wekyb3d8bbwe");
    }

    #[test]
    fn gaming_root() {
        let mut bytes = b"RGBX".to_vec();
        bytes.extend_from_slice(&[1, 0, 0, 0]);
        for unit in "XboxGames\0".encode_utf16() {
            bytes.extend_from_slice(&unit.to_le_bytes());
        }
        assert_eq!(gaming_root_dirs(&bytes), vec!["XboxGames".to_string()]);
        assert!(gaming_root_dirs(b"nope").is_empty());
    }

    #[test]
    fn minecraft_config() {
        let xml = r#"<?xml version="1.0" encoding="utf-8"?>
<Game configVersion="1">
  <Identity Name="Microsoft.MinecraftUWP" Publisher="CN=Microsoft Corporation, O=Microsoft Corporation, L=Redmond, S=Washington, C=US" Version="1.21.12001.0"/>
  <ExecutableList>
    <Executable Name="Minecraft.Windows.exe" Id="Game" TargetDeviceFamily="PC"/>
  </ExecutableList>
  <ShellVisuals DefaultDisplayName="Minecraft for Windows" PublisherDisplayName="Microsoft Studios" Square150x150Logo="Square150x150Logo.png"/>
  <StoreId>9NBLGGH2JHXJ</StoreId>
</Game>"#;
        let config = parse_config(xml).expect("parsed");
        assert_eq!(config.name, "Microsoft.MinecraftUWP");
        assert_eq!(config.app_id, "Game");
        assert_eq!(config.display_name.as_deref(), Some("Minecraft for Windows"));
        assert_eq!(config.store_id.as_deref(), Some("9NBLGGH2JHXJ"));
        let aumid = format!("{}_{}!{}", config.name, publisher_id(&config.publisher), config.app_id);
        assert_eq!(aumid, "Microsoft.MinecraftUWP_8wekyb3d8bbwe!Game");
    }

    #[test]
    fn display_name_from_resources_falls_back() {
        let xml = r#"<Game><Identity Name="X.Y" Publisher="CN=A &amp; B"/><ExecutableList><Executable Name="a.exe" Id="App"/></ExecutableList><ShellVisuals DefaultDisplayName="ms-resource:Title"/></Game>"#;
        let config = parse_config(xml).expect("parsed");
        assert_eq!(config.publisher, "CN=A & B");
        assert_eq!(config.display_name, None);
        assert_eq!(config.store_id, None);
    }
}
