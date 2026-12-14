use std::{
    fs,
    io::{ErrorKind, Write},
    path::{Path, PathBuf},
};

use anyhow::{Context, Result, anyhow, ensure};
use serde::{Deserialize, Serialize, de::DeserializeOwned};
use windows_service::service::ServiceSidType;

use crate::acl;

pub const DEFAULT_SERVER: &str = "https://media.gigaplay.app:8443";
const STATE: &str = "state.json";
const LINK: &str = "link.json";

/// In the program folder, which only administrators and the service may write: nothing there can
/// be planted.
pub fn data_dir() -> PathBuf {
    if cfg!(test) {
        return std::env::temp_dir().join(format!("gigaplay-test-{}", std::process::id()));
    }
    crate::install::install_dir().join("data")
}

/// List, read, run, and add files and folders; not delete.
const FOLDER_ONLY: &str = "0x1200af";

/// The service's entries on a folder of ours, and LocalService's the same while `local_service`: on
/// the folder itself everything but deleting, so neither can move or replace it; on what is
/// inside, read, write, run and delete.
pub fn service_aces(sid: Option<&str>, local_service: bool) -> String {
    let accounts = sid.into_iter().chain((sid.is_some() && local_service).then_some("LS"));
    accounts.map(|account| format!("(A;;{FOLDER_ONLY};;;{account})(A;OICIIO;{};;;{account})", acl::MODIFY)).collect()
}

/// The data and logs folders' entries: SYSTEM and Administrators everything, a file's owner only
/// reading its permissions, and the service's (`service_aces`). Nobody else, not even everyone's
/// read and run of the program folder.
pub fn private_aces(sid: Option<&str>, local_service: bool) -> String {
    format!("(A;OICI;FA;;;SY)(A;OICI;FA;;;BA)(A;OICI;RC;;;OW){}", service_aces(sid, local_service))
}

/// Whether LocalService still has rights in the program folder: the hand-over isn't done. Read
/// from the program folder's own list and the program's, which LocalService can't change: a reset
/// that stopped partway leaves the program's entries as they were.
pub fn local_service_kept() -> bool {
    local_service_kept_in(&crate::install::install_dir())
}

fn local_service_kept_in(program: &Path) -> bool {
    [program.to_path_buf(), program.join(crate::install::EXE)].iter().any(|path| acl::sddl_of(path).is_some_and(|sddl| sddl.contains(";;;LS)")))
}

/// Makes sure the data or logs folder at `dir` is a folder itself with its own protected list
/// (`private_aces`), owned by Administrators, SYSTEM or the service, or by LocalService while it
/// keeps its rights if the folder still has exactly the list it was made with. An elevated run
/// deletes anything else there, a link as the link, and makes the folder again; other runs only
/// make a missing one, so the service never deletes its own.
pub fn make_dir(dir: &Path) -> Result<()> {
    let sid = crate::winsvc::sid().ok();
    let local_service = sid.is_some() && local_service_kept();
    let found = acl::folder_sddl(dir).and_then(|sddl| {
        let (owner, dacl) = sddl.strip_prefix("O:")?.split_once("D:")?;
        Some((owner.to_string(), dacl[dacl.find('(')?..].to_string()))
    });
    let made_by_local_service = |aces: &str| local_service && aces == private_aces(sid.as_deref(), true);
    if let Some((owner, aces)) = found
        && (owner == "BA" || owner == "SY" || sid.as_ref() == Some(&owner) || (owner == "LS" && made_by_local_service(&aces)))
    {
        return Ok(());
    }
    let elevated = crate::install::elevated();
    if fs::symlink_metadata(dir).is_ok() {
        ensure!(elevated, "{} isn't ours", dir.display());
        fs::remove_dir_all(dir).or_else(|_| fs::remove_file(dir)).with_context(|| format!("remove {}", dir.display()))?;
    }
    if let Some(parent) = dir.parent() {
        fs::create_dir_all(parent).with_context(|| format!("create {}", parent.display()))?;
    }
    let owner = if elevated { "O:BA" } else { "" };
    acl::make_dir(dir, &format!("{owner}D:P{}", private_aces(sid.as_deref(), local_service)))
}

/// Where versions before this one kept their state.
fn old_data_dir() -> PathBuf {
    if cfg!(test) {
        return std::env::temp_dir().join(format!("gigaplay-old-{}", std::process::id()));
    }
    crate::win::program_data().join("Gigaplay")
}

/// Makes the data folder where it isn't one yet, and only then: once any install has run, this does
/// nothing. Only for a service of an earlier version, which never had a SID of its own (`sid_type`
/// None, not `Unrestricted`), an earlier version's state comes over from C:\ProgramData\Gigaplay
/// into it: only state.json and link.json (their values) and the off, keep-awake and Sunshine
/// markers, each only if it is a file itself, with one name and under 1 MB, read while the old
/// folder is held so nobody can move it. Anywhere else the data folder starts empty, and the PC
/// is linked again. Then what is at that old path goes, a link as the link.
pub fn take_over() -> Result<()> {
    take_over_from(&old_data_dir(), &data_dir(), crate::winsvc::sid_type())
}

fn take_over_from(old: &Path, data: &Path, sid_type: Option<ServiceSidType>) -> Result<()> {
    if acl::is_real_folder(data) {
        return Ok(());
    }
    make_dir(data)?;
    if sid_type == Some(ServiceSidType::None)
        && let Some(_held) = acl::hold_folder(old)
    {
        if let Some(state) = carried::<State>(&old.join(STATE)) {
            put(data, STATE, &serde_json::to_vec_pretty(&state)?)?;
        }
        if let Some(link) = carried::<Link>(&old.join(LINK)) {
            put(data, LINK, &serde_json::to_vec_pretty(&link)?)?;
        }
        for marker in [crate::session::OFF_FILE, crate::awake::FILE, crate::install::SUNSHINE_OURS] {
            if acl::read_small(&old.join(marker), 0).is_ok() {
                put(data, marker, b"")?;
            }
        }
    }
    remove_old(old);
    Ok(())
}

/// Deletes what is at the old data folder's path, a link as the link. What can't go is left.
pub fn remove_old_data_dir() {
    remove_old(&old_data_dir());
}

fn remove_old(old: &Path) {
    if fs::symlink_metadata(old).is_ok()
        && let Err(err) = fs::remove_dir_all(old).or_else(|_| fs::remove_file(old))
    {
        tracing::warn!("{} stays: {err}", old.display());
    }
}

/// A file itself, with one name and under 1 MB, that reads as `T`: only its values come along.
fn carried<T: DeserializeOwned>(path: &Path) -> Option<T> {
    serde_json::from_slice(&acl::read_small(path, 1 << 20).ok()?).ok()
}

/// Writes the file `name` in the folder `dir` anew, as a new file moved over it.
fn put(dir: &Path, name: &str, bytes: &[u8]) -> Result<()> {
    let (path, tmp) = (dir.join(name), dir.join(format!("{name}.tmp")));
    let _ = fs::remove_file(&tmp);
    fs::File::create_new(&tmp).and_then(|mut file| file.write_all(bytes)).with_context(|| format!("write {}", tmp.display()))?;
    fs::rename(&tmp, &path).with_context(|| format!("replace {}", path.display()))
}

#[derive(Serialize, Deserialize, Clone)]
pub struct Pairing {
    pub client_cert: String,
    pub client_key: String,
    pub server_cert: String,
}

#[derive(Serialize, Deserialize, Default, Clone)]
pub struct State {
    #[serde(default)]
    pub server: Option<String>,
    #[serde(default)]
    pub device_id: Option<String>,
    #[serde(default)]
    pub device_key: Option<String>,
    #[serde(default)]
    pub code_key: Option<String>,
    #[serde(default)]
    pub sunshine_user: Option<String>,
    #[serde(default)]
    pub sunshine_pass: Option<String>,
    #[serde(default)]
    pub unique_id: Option<String>,
    #[serde(default)]
    pub pairing: Option<Pairing>,
}

impl State {
    fn path() -> PathBuf {
        data_dir().join(STATE)
    }

    pub fn load() -> Result<State> {
        match fs::read_to_string(Self::path()) {
            Ok(text) => serde_json::from_str(&text).context("state.json is damaged"),
            Err(err) if err.kind() == ErrorKind::NotFound => Ok(State::default()),
            Err(err) => Err(err).context("read state.json"),
        }
    }

    pub fn save(&self) -> Result<()> {
        write_json(STATE, self)
    }

    pub fn server(&self) -> String {
        self.server.clone().unwrap_or_else(|| DEFAULT_SERVER.to_string())
    }

    pub fn device(&self) -> Result<(&str, &str)> {
        match (&self.device_id, &self.device_key) {
            (Some(id), Some(key)) => Ok((id, key)),
            _ => Err(anyhow!("this PC isn't registered yet; run the installer again")),
        }
    }
}

/// What the service asks for this PC's link code with, for the window (`local::Ask::Code`).
#[derive(Serialize, Deserialize)]
pub struct Link {
    pub server: String,
    pub device_id: String,
    pub code_key: String,
}

impl Link {
    pub fn path() -> PathBuf {
        data_dir().join(LINK)
    }

    pub fn load() -> Result<Link> {
        let text = fs::read_to_string(Self::path()).context("Gigaplay for PC isn't set up on this PC yet. Run the installer again.")?;
        serde_json::from_str(&text).context("link.json is damaged")
    }

    pub fn save(&self) -> Result<()> {
        write_json(LINK, self)
    }
}

/// Into the data folder, made first if missing.
pub fn write_json<T: Serialize>(name: &str, value: &T) -> Result<()> {
    let dir = data_dir();
    make_dir(&dir)?;
    put(&dir, name, &serde_json::to_vec_pretty(value)?)
}

pub fn random_text(len: usize) -> String {
    use rand::{Rng, distr::Alphanumeric};
    rand::rng().sample_iter(&Alphanumeric).take(len).map(char::from).collect()
}

pub fn random_hex(bytes: usize) -> String {
    (0..bytes).map(|_| format!("{:02X}", rand::random::<u8>())).collect()
}

pub fn host_name() -> String {
    std::env::var("COMPUTERNAME").unwrap_or_else(|_| "PC".to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A service of an earlier version: no SID of its own.
    const EARLIER: Option<ServiceSidType> = Some(ServiceSidType::None);

    fn folder(name: &str) -> PathBuf {
        assert!(crate::install::elevated(), "run the tests elevated: they read what only Administrators may");
        let dir = std::env::temp_dir().join(format!("gigaplay-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        dir
    }

    fn names(dir: &Path) -> Vec<String> {
        let mut names: Vec<String> = fs::read_dir(dir).unwrap().flatten().map(|entry| entry.file_name().to_string_lossy().into_owned()).collect();
        names.sort();
        names
    }

    fn earlier(old: &Path) {
        fs::create_dir_all(old).unwrap();
        fs::write(old.join(STATE), r#"{"server":"https://example.invalid","extra":1}"#).unwrap();
        fs::write(old.join(LINK), r#"{"server":"https://example.invalid","device_id":"d","code_key":"k"}"#).unwrap();
        for marker in [crate::session::OFF_FILE, crate::awake::FILE, crate::install::SUNSHINE_OURS] {
            fs::write(old.join(marker), b"").unwrap();
        }
        fs::write(old.join("planted.txt"), b"x").unwrap();
    }

    #[test]
    fn the_data_folder_and_its_files_are_for_administrators_and_the_service() {
        let dir = folder("private");
        make_dir(&dir).unwrap();
        put(&dir, STATE, b"{}").unwrap();
        put(&dir, LINK, b"{}").unwrap();
        let own = acl::folder_sddl(&dir).unwrap();
        assert!(own.contains("D:P(A;OICI;FA;;;SY)(A;OICI;FA;;;BA)(A;OICI;RC;;;OW)") && !own.contains(";;;BU)"), "{own}");
        acl::secure_tree(&dir, &private_aces(None, false), &[]).unwrap();
        for file in [STATE, LINK] {
            assert!(!acl::sddl_at(&dir.join(file)).contains(";;;BU)"), "{file}");
        }
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn neither_the_service_nor_local_service_may_move_the_folder() {
        let dir = folder("split");
        make_dir(&dir).unwrap();
        let sid = "S-1-5-80-1-2-3-4-5";
        acl::secure_tree(&dir, &private_aces(Some(sid), true), &[]).unwrap();
        put(&dir, STATE, b"{}").unwrap();
        let own = acl::folder_sddl(&dir).unwrap();
        for account in [sid, "LS"] {
            assert!(own.contains(&format!("(A;;0x1200af;;;{account})(A;OICIIO;0x1301bf;;;{account})")), "{own}");
        }
        let file = acl::sddl_at(&dir.join(STATE));
        assert!(file.contains(&format!("(A;ID;0x1301bf;;;{sid})")) && !file.contains("0x1200af"), "{file}");
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn a_link_at_the_data_folder_is_replaced_not_followed() {
        let (dir, elsewhere) = (folder("data-link"), folder("data-target"));
        earlier(&elsewhere);
        let made = std::process::Command::new("cmd").arg("/c").arg("mklink").arg("/J").arg(&dir).arg(&elsewhere).output().unwrap();
        assert!(made.status.success(), "a junction");
        make_dir(&dir).unwrap();
        assert!(acl::is_real_folder(&dir) && names(&dir).is_empty());
        assert_eq!(names(&elsewhere).len(), 6, "what it pointed at stays");
        fs::remove_dir_all(&dir).unwrap();
        fs::remove_dir_all(&elsewhere).unwrap();
    }

    #[test]
    fn the_hand_over_is_read_from_the_program_folder() {
        let program = folder("program");
        make_dir(&program).unwrap();
        acl::secure_tree(&program, &format!("(A;OICI;FA;;;SY)(A;OICI;FA;;;BA)(A;OICI;{};;;LS)", acl::MODIFY), &[]).unwrap();
        let data = program.join("data");
        make_dir(&data).unwrap();
        assert!(!acl::folder_sddl(&data).unwrap().contains(";;;LS)"));
        assert!(local_service_kept_in(&program), "a data folder without LocalService doesn't end it");
        fs::write(program.join(crate::install::EXE), b"").unwrap();
        acl::secure_tree(&program, "(A;OICI;FA;;;SY)(A;OICI;FA;;;BA)", &[]).unwrap();
        assert!(!local_service_kept_in(&program));
        acl::set_entry(&program.join(crate::install::EXE), &format!("O:BAD:(A;;FA;;;BA)(A;;{};;;LS)", acl::MODIFY)).unwrap();
        assert!(local_service_kept_in(&program), "nor does a program folder whose reset stopped before the program");
        fs::remove_dir_all(&program).unwrap();
    }

    #[test]
    fn an_update_takes_five_files_over_and_nothing_else() {
        let (old, data) = (folder("old"), folder("data"));
        earlier(&old);
        take_over_from(&old, &data, EARLIER).unwrap();
        assert_eq!(names(&data), ["keep-awake", "link.json", "off", "state.json", "sunshine-installed-by-gigaplay"]);
        let state: State = serde_json::from_slice(&fs::read(data.join(STATE)).unwrap()).unwrap();
        assert_eq!(state.server.as_deref(), Some("https://example.invalid"));
        assert!(!old.exists(), "the old folder goes");
        fs::remove_dir_all(&data).unwrap();
    }

    #[test]
    fn a_link_a_second_name_or_a_big_file_stays_behind() {
        let (old, data, elsewhere) = (folder("old-odd"), folder("data-odd"), folder("elsewhere"));
        fs::create_dir_all(&old).unwrap();
        fs::create_dir_all(&elsewhere).unwrap();
        fs::write(elsewhere.join("state.json"), r#"{"server":"https://example.invalid"}"#).unwrap();
        fs::write(elsewhere.join("off"), b"").unwrap();
        fs::hard_link(elsewhere.join("state.json"), old.join(STATE)).unwrap();
        std::os::windows::fs::symlink_file(elsewhere.join("off"), old.join(crate::session::OFF_FILE)).unwrap();
        fs::write(old.join(LINK), vec![b' '; (1 << 20) + 1]).unwrap();
        fs::write(old.join(crate::awake::FILE), b"x").unwrap();
        take_over_from(&old, &data, EARLIER).unwrap();
        assert!(names(&data).is_empty(), "{:?}", names(&data));
        assert!(elsewhere.join("state.json").exists() && elsewhere.join("off").exists());
        fs::remove_dir_all(&data).unwrap();
        fs::remove_dir_all(&elsewhere).unwrap();
    }

    #[test]
    fn a_fresh_install_takes_nothing_and_a_link_at_the_old_path_goes_alone() {
        let (old, data, elsewhere) = (folder("old-fresh"), folder("data-fresh"), folder("pointed-at"));
        earlier(&old);
        take_over_from(&old, &data, None).unwrap();
        assert!(!old.exists() && names(&data).is_empty(), "the old folder goes, and nothing comes from it");

        earlier(&old);
        take_over_from(&old, &data, EARLIER).unwrap();
        assert!(names(&data).is_empty(), "once the data folder exists, nothing is ever taken over");
        fs::remove_dir_all(&data).unwrap();
        take_over_from(&old, &data, Some(ServiceSidType::Unrestricted)).unwrap();
        assert!(names(&data).is_empty() && !old.exists(), "a service of this version never takes anything over");
        fs::remove_dir_all(&data).unwrap();

        earlier(&elsewhere);
        let made = std::process::Command::new("cmd").arg("/c").arg("mklink").arg("/J").arg(&old).arg(&elsewhere).output().unwrap();
        assert!(made.status.success(), "a junction");
        take_over_from(&old, &data, EARLIER).unwrap();
        assert!(fs::symlink_metadata(&old).is_err() && names(&data).is_empty(), "the link goes, and nothing comes through it");
        assert_eq!(names(&elsewhere).len(), 6, "what it pointed at stays");
        fs::remove_dir_all(&data).unwrap();
        fs::remove_dir_all(&elsewhere).unwrap();
    }
}
