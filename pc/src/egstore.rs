use std::{
    collections::HashMap,
    fs,
    io::Read,
    path::{Path, PathBuf},
    sync::Mutex,
    time::SystemTime,
};

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Manifest {
    pub app: String,
    pub launch_exe: String,
}

/// The start of a binary manifest.
const MAGIC: u32 = 0x44BE_C00C;
const HEAD_BYTES: u64 = 512 * 1024;

fn u32_at(b: &[u8], at: usize) -> Option<u32> {
    b.get(at..at + 4).map(|x| u32::from_le_bytes([x[0], x[1], x[2], x[3]]))
}

/// Epic's FString: an i32 length (negative: UTF-16 units), ending in a NUL.
fn fstring(b: &[u8], at: &mut usize) -> Option<String> {
    let len = i32::from_le_bytes(b.get(*at..*at + 4)?.try_into().ok()?);
    *at += 4;
    if len == 0 {
        return Some(String::new());
    }
    let text = if len < 0 {
        let n = (len.unsigned_abs() as usize).checked_mul(2)?;
        let raw = b.get(*at..*at + n)?;
        *at += n;
        crate::win::utf16(raw)
    } else {
        let n = len as usize;
        let raw = b.get(*at..*at + n)?;
        *at += n;
        String::from_utf8_lossy(raw).into_owned()
    };
    Some(text.trim_end_matches('\0').to_string())
}

fn json_field(text: &str, key: &str) -> Option<String> {
    let at = text.find(&format!("\"{key}\""))? + key.len() + 2;
    let rest = &text[at..];
    let open = rest.find('"')?;
    if !rest[..open].trim().trim_start_matches(':').trim().is_empty() {
        return None;
    }
    let mut out = String::new();
    let mut chars = rest[open + 1..].chars();
    while let Some(c) = chars.next() {
        match c {
            '\\' => out.push(chars.next()?),
            '"' => return Some(out),
            _ => out.push(c),
        }
    }
    None
}

fn parse_manifest(bytes: &[u8]) -> Option<Manifest> {
    if bytes.iter().find(|b| !b.is_ascii_whitespace()) == Some(&b'{') {
        let text = String::from_utf8_lossy(bytes);
        return Some(Manifest {
            app: json_field(&text, "AppNameString").unwrap_or_default(),
            launch_exe: json_field(&text, "LaunchExeString").unwrap_or_default(),
        });
    }
    if u32_at(bytes, 0)? != MAGIC {
        return None;
    }
    // Magic, header size, sizes uncompressed and compressed, SHA-1, stored-as, version.
    let header = u32_at(bytes, 4)? as usize;
    let compressed = bytes.get(36)? & 1 == 1;
    let body = bytes.get(header..)?;
    let data = if compressed {
        // Only the start is needed, and only the start was read.
        match miniz_oxide::inflate::decompress_to_vec_zlib_with_limit(body, 64 * 1024) {
            Ok(v) => v,
            Err(e) => e.output,
        }
    } else {
        body.to_vec()
    };
    // FManifestMeta: size, data version, feature level, is file data, app id, then strings.
    let mut at = 4 + 1 + 4 + 1 + 4;
    let app = fstring(&data, &mut at)?;
    fstring(&data, &mut at)?;
    let launch_exe = fstring(&data, &mut at)?;
    Some(Manifest { app, launch_exe })
}

fn manifest_file(folder: &Path) -> Option<PathBuf> {
    fs::read_dir(folder.join(".egstore"))
        .ok()?
        .flatten()
        .filter(|e| e.path().extension().is_some_and(|x| x.eq_ignore_ascii_case("manifest")))
        .max_by_key(|e| e.metadata().and_then(|m| m.modified()).ok())
        .map(|e| e.path())
}

fn manifest(folder: &Path) -> Option<Manifest> {
    let mut head = Vec::new();
    fs::File::open(manifest_file(folder)?).ok()?.take(HEAD_BYTES).read_to_end(&mut head).ok()?;
    parse_manifest(&head)
}

pub fn clean(s: &str) -> String {
    let mut s = s.to_string();
    for mark in ["(TM)", "(tm)", "(Tm)", "(R)", "(r)", "(C)", "(c)"] {
        s = s.replace(mark, "");
    }
    s.replace(['™', '®', '©'], "").replace(['’', '‘'], "'").replace(['“', '”'], "\"").split_whitespace().collect::<Vec<_>>().join(" ")
}

pub fn norm(s: &str) -> String {
    s.chars().filter(|c| c.is_alphanumeric()).flat_map(char::to_lowercase).collect()
}

pub fn split_name(s: &str) -> String {
    let chars: Vec<char> = s.chars().map(|c| if c == '_' || c == '-' { ' ' } else { c }).collect();
    let mut out = String::new();
    for (i, &c) in chars.iter().enumerate() {
        if i > 0 && c != ' ' {
            let p = chars[i - 1];
            let next_lower = chars.get(i + 1).is_some_and(|n| n.is_lowercase());
            let boundary = (p.is_lowercase() && c.is_uppercase())
                || (p.is_uppercase() && c.is_uppercase() && next_lower)
                || (p.is_alphabetic() && c.is_ascii_digit())
                || (p.is_ascii_digit() && c.is_alphabetic());
            if boundary && !out.ends_with(' ') {
                out.push(' ');
            }
        }
        out.push(c);
    }
    out.split_whitespace().collect::<Vec<_>>().join(" ")
}

fn plausible(title: &str, exe: &Path, app: &str) -> bool {
    let n = norm(title);
    let stem = exe.file_stem().map(|s| norm(&s.to_string_lossy())).unwrap_or_default();
    let lower = title.to_lowercase();
    n.len() >= 3
        && n != stem
        && n != norm(app)
        && title.chars().any(char::is_alphabetic)
        && !["unreal", "shipping", "bootstrap", "launcher", "crash", "ue4", "ue5", "epic games"].iter().any(|w| lower.contains(w))
}

fn launch_exe(folder: &Path, m: Option<&Manifest>) -> Option<PathBuf> {
    if let Some(exe) = m.map(|m| m.launch_exe.trim()).filter(|e| !e.is_empty()) {
        let path = folder.join(exe.replace('/', "\\"));
        if path.is_file() {
            return Some(path);
        }
    }
    fs::read_dir(folder)
        .ok()?
        .flatten()
        .filter(|e| e.path().extension().is_some_and(|x| x.eq_ignore_ascii_case("exe")))
        .filter(|e| {
            let n = e.file_name().to_string_lossy().to_lowercase();
            !["unins", "setup", "crash", "redist", "vc_", "dxsetup", "eac", "easyanticheat", "battleye"].iter().any(|w| n.contains(w))
        })
        .max_by_key(|e| e.metadata().map(|m| m.len()).unwrap_or(0))
        .map(|e| e.path())
}

fn version_names(path: &Path) -> (Option<String>, Option<String>) {
    use crate::win::wide;
    use windows_sys::Win32::Storage::FileSystem::{GetFileVersionInfoSizeW, GetFileVersionInfoW, VerQueryValueW};

    let file = wide(path);
    let mut handle = 0u32;
    let size = unsafe { GetFileVersionInfoSizeW(file.as_ptr(), &mut handle) };
    if size == 0 {
        return (None, None);
    }
    let mut data = vec![0u8; size as usize];
    if unsafe { GetFileVersionInfoW(file.as_ptr(), 0, size, data.as_mut_ptr().cast()) } == 0 {
        return (None, None);
    }
    let query = |sub: &str| -> Option<(*const u16, u32)> {
        let sub = wide(sub);
        let mut ptr: *mut core::ffi::c_void = std::ptr::null_mut();
        let mut len = 0u32;
        let ok = unsafe { VerQueryValueW(data.as_ptr().cast(), sub.as_ptr(), &mut ptr, &mut len) };
        (ok != 0 && !ptr.is_null() && len > 0).then_some((ptr as *const u16, len))
    };
    // The languages it has (pairs of u16), then the usual ones.
    let mut langs: Vec<String> = Vec::new();
    if let Some((ptr, bytes)) = query(r"\VarFileInfo\Translation") {
        let pairs = unsafe { std::slice::from_raw_parts(ptr, (bytes / 2) as usize) };
        langs.extend(pairs.as_chunks::<2>().0.iter().map(|p| format!("{:04x}{:04x}", p[0], p[1])));
    }
    langs.extend(["040904b0", "040904e4", "000004b0"].map(String::from));
    let text = |key: &str| {
        langs.iter().find_map(|lang| {
            let (ptr, chars) = query(&format!(r"\StringFileInfo\{lang}\{key}"))?;
            let s = unsafe { std::slice::from_raw_parts(ptr, chars as usize) };
            let v = String::from_utf16_lossy(s).trim_end_matches('\0').trim().to_string();
            (!v.is_empty()).then_some(v)
        })
    };
    (text("ProductName"), text("FileDescription"))
}

/// Each folder's title, and when its manifest was written.
type Titles = HashMap<PathBuf, (Option<SystemTime>, String)>;

static TITLES: Mutex<Option<Titles>> = Mutex::new(None);

pub fn title(folder: &Path, app: &str) -> String {
    let stamp = manifest_file(folder).and_then(|f| f.metadata().and_then(|m| m.modified()).ok());
    if let Some((at, t)) = TITLES.lock().ok().and_then(|c| c.as_ref().and_then(|c| c.get(folder).cloned()))
        && at == stamp
    {
        return t;
    }
    let m = manifest(folder);
    let from_exe = launch_exe(folder, m.as_ref()).and_then(|exe| {
        let (product, description) = version_names(&exe);
        [product, description].into_iter().flatten().map(|t| clean(&t)).find(|t| plausible(t, &exe, app))
    });
    let name = if app.is_empty() { folder.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default() } else { app.to_string() };
    let t = from_exe.unwrap_or_else(|| split_name(&name));
    if let Ok(mut cache) = TITLES.lock() {
        cache.get_or_insert_with(HashMap::new).insert(folder.to_path_buf(), (stamp, t.clone()));
    }
    t
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fstr(s: &str) -> Vec<u8> {
        let mut v = ((s.len() + 1) as i32).to_le_bytes().to_vec();
        v.extend(s.as_bytes());
        v.push(0);
        v
    }

    #[test]
    fn binary_manifest() {
        let mut meta = vec![0u8; 4 + 1 + 4 + 1 + 4];
        meta.extend(fstr("LEGOStarWarsTSS"));
        meta.extend(fstr("1.0.0.123"));
        meta.extend(fstr("LEGOSTARWARSSKYWALKERSAGA_DX11.exe"));
        meta.extend(fstr(""));
        let body = miniz_oxide::deflate::compress_to_vec_zlib(&meta, 6);
        let mut file = MAGIC.to_le_bytes().to_vec();
        file.extend(41u32.to_le_bytes());
        file.extend((meta.len() as u32).to_le_bytes());
        file.extend((body.len() as u32).to_le_bytes());
        file.extend([0u8; 20]);
        file.push(1);
        file.extend(0u32.to_le_bytes());
        file.extend(&body);
        let m = parse_manifest(&file).unwrap();
        assert_eq!((m.app.as_str(), m.launch_exe.as_str()), ("LEGOStarWarsTSS", "LEGOSTARWARSSKYWALKERSAGA_DX11.exe"));
        let short = &file[..file.len() - 6];
        assert_eq!(parse_manifest(short).map(|m| m.app), Some("LEGOStarWarsTSS".into()));
        assert!(parse_manifest(b"nope").is_none());
    }

    #[test]
    fn json_manifest() {
        let text = br#"{ "ManifestFileVersion": "013000000000", "AppNameString" : "Sugar", "BuildVersionString": "1.2", "LaunchExeString": "Game\\Binaries\\Win64\\Game.exe" }"#;
        let m = parse_manifest(text).unwrap();
        assert_eq!((m.app.as_str(), m.launch_exe.as_str()), ("Sugar", r"Game\Binaries\Win64\Game.exe"));
    }

    #[test]
    fn names() {
        assert_eq!(split_name("LEGOStarWarsTSS"), "LEGO Star Wars TSS");
        assert_eq!(split_name("TonyHawksProSkater"), "Tony Hawks Pro Skater");
        assert_eq!(split_name("Some_Game-2"), "Some Game 2");
        assert_eq!(split_name("THPS12"), "THPS 12");
        assert_eq!(clean("LEGO® Star Wars™:  The Skywalker Saga"), "LEGO Star Wars: The Skywalker Saga");
        assert_eq!(clean("Tony Hawk’s™ Pro Skater™ 1 + 2"), "Tony Hawk's Pro Skater 1 + 2");
        assert_eq!(clean("Tony Hawks(TM) Pro Skater(TM) 1 + 2"), "Tony Hawks Pro Skater 1 + 2");
        assert_eq!(norm(&clean("Tony Hawks(TM) Pro Skater(TM) 1 + 2")), norm("Tony Hawk's™ Pro Skater™ 1 + 2"));
        assert_eq!(norm("Tony Hawk's™ Pro Skater™ 1 + 2"), "tonyhawksproskater12");
        let exe = Path::new(r"D:\Epic Games\THPS12\THPS12.exe");
        assert!(plausible("Tony Hawk's Pro Skater 1 + 2", exe, "TonyHawksProSkater"));
        assert!(!plausible("THPS12", exe, "TonyHawksProSkater"));
        assert!(!plausible("Unreal Engine 4 Game", exe, "x"));
        assert!(!plausible("BootstrapPackagedGame", exe, "x"));
    }
}
