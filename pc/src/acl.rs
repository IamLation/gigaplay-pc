use std::{
    fs::{self, File},
    io::{self, Read},
    os::windows::{fs::OpenOptionsExt, io::AsRawHandle},
    path::{Path, PathBuf},
};

use anyhow::{Context, Result, bail, ensure};
use windows_service::service::Service;
use windows_sys::Win32::{
    Foundation::{CloseHandle, HANDLE, LocalFree},
    Security::{
        AdjustTokenPrivileges,
        Authorization::{
            ConvertSecurityDescriptorToStringSecurityDescriptorW, ConvertSidToStringSidW, ConvertStringSecurityDescriptorToSecurityDescriptorW,
            ConvertStringSidToSidW,
        },
        CheckTokenMembership, DACL_SECURITY_INFORMATION, GetKernelObjectSecurity, LUID_AND_ATTRIBUTES, LookupAccountNameW, LookupPrivilegeValueW,
        OWNER_SECURITY_INFORMATION, PROTECTED_DACL_SECURITY_INFORMATION, PSECURITY_DESCRIPTOR, SE_PRIVILEGE_ENABLED, SECURITY_ATTRIBUTES,
        SetKernelObjectSecurity, TOKEN_ADJUST_PRIVILEGES, TOKEN_QUERY, UNPROTECTED_DACL_SECURITY_INFORMATION,
    },
    Storage::FileSystem::{
        BY_HANDLE_FILE_INFORMATION, CreateDirectoryW, FILE_ATTRIBUTE_DIRECTORY, FILE_ATTRIBUTE_REPARSE_POINT, FILE_FLAG_BACKUP_SEMANTICS,
        FILE_FLAG_OPEN_REPARSE_POINT, FILE_LIST_DIRECTORY, FILE_READ_ATTRIBUTES, FILE_SHARE_DELETE, FILE_SHARE_READ, FILE_SHARE_WRITE,
        GetFileInformationByHandle, READ_CONTROL, WRITE_DAC, WRITE_OWNER,
    },
    System::{
        Services::{QueryServiceObjectSecurity, SetServiceObjectSecurity},
        Threading::{GetCurrentProcess, OpenProcessToken},
    },
};

use crate::win::wide;

const SDDL_REVISION_1: u32 = 1;
/// Read, write, run and delete; not change who may.
pub const MODIFY: &str = "0x1301bf";

pub struct Descriptor(pub PSECURITY_DESCRIPTOR);

impl Descriptor {
    pub fn new(sddl: &str) -> Result<Self> {
        let mut descriptor = std::ptr::null_mut();
        let made = unsafe { ConvertStringSecurityDescriptorToSecurityDescriptorW(wide(sddl).as_ptr(), SDDL_REVISION_1, &mut descriptor, std::ptr::null_mut()) };
        ensure!(made != 0, "{sddl} isn't a security description: {}", io::Error::last_os_error());
        Ok(Self(descriptor))
    }
}

impl Drop for Descriptor {
    fn drop(&mut self) {
        unsafe { LocalFree(self.0) };
    }
}

/// An account's SID as SDDL writes it.
pub fn sid_of(account: &str) -> Result<String> {
    let (mut sid, mut domain) = (vec![0u8; 256], vec![0u16; 256]);
    let (mut sid_len, mut domain_len, mut kind) = (sid.len() as u32, domain.len() as u32, 0);
    let found = unsafe {
        LookupAccountNameW(std::ptr::null(), wide(account).as_ptr(), sid.as_mut_ptr().cast(), &mut sid_len, domain.as_mut_ptr(), &mut domain_len, &mut kind)
    };
    ensure!(found != 0, "no account {account}: {}", io::Error::last_os_error());
    let mut text = std::ptr::null_mut();
    ensure!(unsafe { ConvertSidToStringSidW(sid.as_mut_ptr().cast(), &mut text) } != 0, "unreadable SID for {account}");
    let len = (0..).take_while(|&i| unsafe { *text.add(i) } != 0).count();
    let sid = String::from_utf16_lossy(unsafe { std::slice::from_raw_parts(text, len) });
    unsafe { LocalFree(text.cast()) };
    Ok(sid)
}

pub fn runs_as(sid: &str) -> bool {
    let mut psid = std::ptr::null_mut();
    if unsafe { ConvertStringSidToSidW(wide(sid).as_ptr(), &mut psid) } == 0 {
        return false;
    }
    let mut member = 0;
    let checked = unsafe { CheckTokenMembership(std::ptr::null_mut(), psid, &mut member) } != 0;
    unsafe { LocalFree(psid) };
    checked && member != 0
}

/// The parts of a security descriptor that `what` names, as SDDL.
fn to_sddl(descriptor: &mut [u8], what: u32) -> Result<String> {
    let (mut text, mut len) = (std::ptr::null_mut(), 0);
    let made = unsafe { ConvertSecurityDescriptorToStringSecurityDescriptorW(descriptor.as_mut_ptr().cast(), SDDL_REVISION_1, what, &mut text, &mut len) };
    ensure!(made != 0, "unreadable permissions");
    let sddl = String::from_utf16_lossy(unsafe { std::slice::from_raw_parts(text, len as usize) }).trim_end_matches('\0').to_string();
    unsafe { LocalFree(text.cast()) };
    Ok(sddl)
}

/// The entry at `path` itself, never what a link points at, opened to read its attributes and to
/// read and change its owner and access list.
fn open_entry(path: &Path) -> io::Result<File> {
    fs::OpenOptions::new()
        .access_mode(READ_CONTROL | WRITE_DAC | WRITE_OWNER | FILE_READ_ATTRIBUTES)
        .custom_flags(FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OPEN_REPARSE_POINT)
        .open(path)
}

/// Its attributes and its number of names (hard links).
fn info(file: &File) -> io::Result<BY_HANDLE_FILE_INFORMATION> {
    let mut info = unsafe { std::mem::zeroed() };
    match unsafe { GetFileInformationByHandle(file.as_raw_handle(), &mut info) } {
        0 => Err(io::Error::last_os_error()),
        _ => Ok(info),
    }
}

fn is_link(info: &BY_HANDLE_FILE_INFORMATION) -> bool {
    info.dwFileAttributes & FILE_ATTRIBUTE_REPARSE_POINT != 0
}

fn is_folder(info: &BY_HANDLE_FILE_INFORMATION) -> bool {
    info.dwFileAttributes & FILE_ATTRIBUTE_DIRECTORY != 0
}

/// The owner and access list of the open entry, as SDDL.
fn read(file: &File) -> Result<String> {
    let what = OWNER_SECURITY_INFORMATION | DACL_SECURITY_INFORMATION;
    let mut needed = 0;
    unsafe { GetKernelObjectSecurity(file.as_raw_handle(), what, std::ptr::null_mut(), 0, &mut needed) };
    let mut buffer = vec![0u8; needed as usize];
    if unsafe { GetKernelObjectSecurity(file.as_raw_handle(), what, buffer.as_mut_ptr().cast(), needed, &mut needed) } == 0 {
        bail!("couldn't read who may use it: {}", io::Error::last_os_error());
    }
    to_sddl(&mut buffer, what)
}

/// `sddl`'s owner and access list on the open entry, exactly: nothing is added from the folder
/// above, and nothing is passed to what is inside.
fn write(file: &File, sddl: &str) -> Result<()> {
    let descriptor = Descriptor::new(sddl)?;
    let inherit = if sddl.contains("D:P") { PROTECTED_DACL_SECURITY_INFORMATION } else { UNPROTECTED_DACL_SECURITY_INFORMATION };
    let what = OWNER_SECURITY_INFORMATION | DACL_SECURITY_INFORMATION | inherit;
    ensure!(unsafe { SetKernelObjectSecurity(file.as_raw_handle(), what, descriptor.0) } != 0, "{}", io::Error::last_os_error());
    Ok(())
}

/// `sddl`'s owner and access list, exactly, on the file or folder at `path`. A link there is
/// refused: the check and the change are on one handle.
pub fn set_entry(path: &Path, sddl: &str) -> Result<()> {
    let file = open_entry(path).with_context(|| format!("open {}", path.display()))?;
    ensure!(!is_link(&info(&file)?), "{} is a link", path.display());
    write(&file, sddl).with_context(|| format!("set who may use {}", path.display()))
}

/// `aces` as a folder (`OICIID`) or a file (`ID`) inside their folder inherits them: those that
/// pass down (`OICI`, `OICIIO`), not those for the folder alone.
fn inherited(aces: &str, folder: bool) -> String {
    aces.split_inclusive(')')
        .filter_map(|ace| {
            let (kind, rest) = ace.split_once(';')?;
            let (flags, rest) = rest.split_once(';')?;
            flags.starts_with("OICI").then(|| format!("{kind};{};{rest}", if folder { "OICIID" } else { "ID" }))
        })
        .collect()
}

/// Makes the folder at `dir` and everything in it, but the folders `apart` in it, belong to
/// Administrators and hold exactly what `aces` grant, each "(A;<flags>;<rights>;;;<account>)". A
/// link at `dir` is refused. The folder gets `aces` as its protected list before its contents are
/// listed, so nobody else can add to it meanwhile; then each folder inside, in turn. Inside, a link
/// (the link itself, not what it points at), a file with more than one name, and an entry
/// Administrators may not change are deleted; every other entry holds only the inherited form of
/// `aces`. Each entry is set on its own, so nothing relies on Windows passing entries down.
pub fn secure_tree(dir: &Path, aces: &str, apart: &[PathBuf]) -> Result<()> {
    ensure!(aces.split_inclusive(')').all(|ace| ace.starts_with("(A;")), "{aces}: only allowing entries");
    set_entry(dir, &format!("O:BAD:PARAI{aces}"))?;
    reset_inside(dir, &format!("O:BAD:ARAI{}", inherited(aces, true)), &format!("O:BAD:ARAI{}", inherited(aces, false)), apart)
}

fn reset_inside(dir: &Path, folders: &str, files: &str, apart: &[PathBuf]) -> Result<()> {
    for entry in fs::read_dir(dir).with_context(|| format!("list {}", dir.display()))? {
        let path = entry?.path();
        if apart.contains(&path) {
            continue;
        }
        let file = match open_entry(&path) {
            Ok(file) => file,
            Err(err) if err.kind() == io::ErrorKind::NotFound => continue,
            Err(err) if err.kind() == io::ErrorKind::PermissionDenied => taken(&path)?,
            Err(err) => return Err(err).with_context(|| format!("open {}", path.display())),
        };
        let found = info(&file)?;
        if is_link(&found) || (!is_folder(&found) && found.nNumberOfLinks > 1) {
            drop(file);
            remove_entry(&path)?;
        } else if is_folder(&found) {
            write(&file, folders).with_context(|| format!("set who may use {}", path.display()))?;
            drop(file);
            reset_inside(&path, folders, files, &[])?;
        } else {
            write(&file, files).with_context(|| format!("set who may use {}", path.display()))?;
        }
    }
    Ok(())
}

/// The entry at `path` itself, opened to change its owner and access list although its own list
/// shuts Administrators out: with the right to restore and to take ownership, on only for this.
fn taken(path: &Path) -> Result<File> {
    let _privileged = Privileged::on(&["SeRestorePrivilege", "SeTakeOwnershipPrivilege"]);
    fs::OpenOptions::new()
        .access_mode(WRITE_DAC | WRITE_OWNER | FILE_READ_ATTRIBUTES)
        .custom_flags(FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OPEN_REPARSE_POINT)
        .open(path)
        .with_context(|| format!("take {}", path.display()))
}

#[repr(C)]
struct Privileges {
    count: u32,
    each: [LUID_AND_ATTRIBUTES; 2],
}

/// Privileges of this process turned on, and back to what they were when it goes.
struct Privileged {
    token: HANDLE,
    before: Privileges,
}

impl Privileged {
    fn on(names: &[&str; 2]) -> Option<Self> {
        let mut token = std::ptr::null_mut();
        if unsafe { OpenProcessToken(GetCurrentProcess(), TOKEN_ADJUST_PRIVILEGES | TOKEN_QUERY, &mut token) } == 0 {
            return None;
        }
        let mut wanted = Privileges { count: 2, each: unsafe { std::mem::zeroed() } };
        for (each, name) in wanted.each.iter_mut().zip(names) {
            each.Attributes = SE_PRIVILEGE_ENABLED;
            unsafe { LookupPrivilegeValueW(std::ptr::null(), wide(name).as_ptr(), &mut each.Luid) };
        }
        let mut before = Privileges { count: 0, each: unsafe { std::mem::zeroed() } };
        let mut size = 0;
        let new = std::ptr::from_ref(&wanted).cast();
        unsafe { AdjustTokenPrivileges(token, 0, new, size_of::<Privileges>() as u32, std::ptr::from_mut(&mut before).cast(), &mut size) };
        Some(Self { token, before })
    }
}

impl Drop for Privileged {
    fn drop(&mut self) {
        unsafe {
            AdjustTokenPrivileges(self.token, 0, std::ptr::from_ref(&self.before).cast(), 0, std::ptr::null_mut(), std::ptr::null_mut());
            CloseHandle(self.token);
        }
    }
}

/// Deletes the entry, a folder with what is in it; of a link, the link, not what it points at.
fn remove_entry(path: &Path) -> Result<()> {
    fs::remove_dir_all(path).or_else(|_| fs::remove_file(path)).with_context(|| format!("remove {}", path.display()))
}

/// The folder at `path` itself, open, if it is one and not a link; `held`: so that nobody can move
/// or delete it while open.
fn real_folder(path: &Path, held: bool) -> Option<File> {
    let share = if held { FILE_SHARE_READ | FILE_SHARE_WRITE } else { FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE };
    // Listing makes the handle count where sharing is checked; attributes alone don't.
    let file = fs::OpenOptions::new()
        .access_mode(FILE_LIST_DIRECTORY | READ_CONTROL | FILE_READ_ATTRIBUTES)
        .share_mode(share)
        .custom_flags(FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OPEN_REPARSE_POINT)
        .open(path)
        .ok()?;
    info(&file).is_ok_and(|found| is_folder(&found) && !is_link(&found)).then_some(file)
}

/// The folder at `path` itself, if it is one and not a link, held so that nobody can move or delete
/// it until the handle goes.
pub fn hold_folder(path: &Path) -> Option<File> {
    real_folder(path, true)
}

/// Whether `path` names a folder itself, not a link.
pub fn is_real_folder(path: &Path) -> bool {
    real_folder(path, false).is_some()
}

/// The owner and access list of the folder at `path` itself, as SDDL, if it is one and not a link.
pub fn folder_sddl(path: &Path) -> Option<String> {
    real_folder(path, false).and_then(|file| read(&file).ok())
}

#[cfg(test)]
pub fn sddl_at(path: &Path) -> String {
    sddl_of(path).unwrap()
}

/// The owner and access list of the entry at `path` itself, as SDDL, unless it is a link.
pub fn sddl_of(path: &Path) -> Option<String> {
    let file = fs::OpenOptions::new()
        .access_mode(READ_CONTROL | FILE_READ_ATTRIBUTES)
        .custom_flags(FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OPEN_REPARSE_POINT)
        .open(path)
        .ok()?;
    if is_link(&info(&file).ok()?) {
        return None;
    }
    read(&file).ok()
}

/// Creates the folder at `path` with `sddl`'s owner and access list; something already there is an
/// error.
pub fn make_dir(path: &Path, sddl: &str) -> Result<()> {
    let descriptor = Descriptor::new(sddl)?;
    let attributes = SECURITY_ATTRIBUTES { nLength: size_of::<SECURITY_ATTRIBUTES>() as u32, lpSecurityDescriptor: descriptor.0, bInheritHandle: 0 };
    ensure!(unsafe { CreateDirectoryW(wide(path).as_ptr(), &attributes) } != 0, "create {}: {}", path.display(), io::Error::last_os_error());
    Ok(())
}

/// What the file at `path` holds, if it is a file itself, not a link, with one name and at most
/// `max` bytes.
pub fn read_small(path: &Path, max: u64) -> io::Result<Vec<u8>> {
    let mut file = fs::OpenOptions::new().read(true).custom_flags(FILE_FLAG_OPEN_REPARSE_POINT).open(path)?;
    let found = info(&file)?;
    let size = u64::from(found.nFileSizeHigh) << 32 | u64::from(found.nFileSizeLow);
    if is_link(&found) || is_folder(&found) || found.nNumberOfLinks != 1 || size > max {
        return Err(io::Error::other(format!("{} isn't a plain file", path.display())));
    }
    let mut bytes = Vec::new();
    file.read_to_end(&mut bytes)?;
    Ok(bytes)
}

/// Opened with READ_CONTROL.
pub fn service_dacl(service: &Service) -> Result<String> {
    let handle = service.raw_handle() as _;
    let mut needed = 0;
    unsafe { QueryServiceObjectSecurity(handle, DACL_SECURITY_INFORMATION, std::ptr::null_mut(), 0, &mut needed) };
    let mut buffer = vec![0u8; needed as usize];
    if unsafe { QueryServiceObjectSecurity(handle, DACL_SECURITY_INFORMATION, buffer.as_mut_ptr().cast(), needed, &mut needed) } == 0 {
        bail!("couldn't read who may use the service: {}", io::Error::last_os_error());
    }
    to_sddl(&mut buffer, DACL_SECURITY_INFORMATION)
}

/// Opened with WRITE_DAC.
pub fn set_service_dacl(service: &Service, sddl: &str) -> Result<()> {
    let descriptor = Descriptor::new(sddl)?;
    ensure!(
        unsafe { SetServiceObjectSecurity(service.raw_handle() as _, DACL_SECURITY_INFORMATION, descriptor.0) } != 0,
        "couldn't change who may use the service: {}",
        io::Error::last_os_error()
    );
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn junction(link: &Path, target: &Path) {
        let made = std::process::Command::new("cmd").arg("/c").arg("mklink").arg("/J").arg(link).arg(target).output().unwrap();
        assert!(made.status.success(), "a junction");
    }

    #[test]
    fn accounts() {
        assert_eq!(sid_of(r"NT AUTHORITY\SYSTEM").unwrap(), "S-1-5-18");
        assert!(runs_as("S-1-1-0"), "everyone");
        assert!(!runs_as("S-1-5-19"), "tests don't run as LocalService");
        assert!(Descriptor::new("not sddl").is_err());
    }

    #[test]
    fn securing_resets_everything_inside_and_follows_no_link() {
        assert!(crate::install::elevated(), "run the tests elevated: they make Administrators the owner");
        let root = std::env::temp_dir().join(format!("gigaplay-acl-{}", std::process::id()));
        let (dir, elsewhere) = (root.join("ours"), root.join("elsewhere"));
        fs::create_dir_all(dir.join("logs")).unwrap();
        fs::create_dir_all(&elsewhere).unwrap();
        fs::write(elsewhere.join("keep.txt"), b"x").unwrap();
        fs::write(dir.join("state.json"), b"{}").unwrap();
        fs::write(dir.join(r"logs\a.log"), b"x").unwrap();
        set_entry(&dir.join("state.json"), "O:BAD:P(A;;FA;;;WD)").unwrap();
        set_entry(&dir.join("logs"), "O:BAD:P(A;OICI;FA;;;WD)").unwrap();
        fs::create_dir_all(dir.join(r"shut\inside")).unwrap();
        set_entry(&dir.join(r"shut\inside"), "O:BAD:P(A;OICI;FA;;;SY)").unwrap();
        set_entry(&dir.join("shut"), "O:BAD:P(A;OICI;FA;;;SY)").unwrap();
        fs::create_dir(dir.join("apart")).unwrap();
        set_entry(&dir.join("apart"), "O:BAD:P(A;OICI;FA;;;SY)(A;OICI;FA;;;BA)").unwrap();
        fs::hard_link(elsewhere.join("keep.txt"), dir.join("named-twice.txt")).unwrap();
        junction(&dir.join(r"logs\link"), &elsewhere);

        let aces = "(A;OICI;FA;;;SY)(A;OICI;FA;;;BA)(A;OICI;RC;;;OW)";
        secure_tree(&dir, aces, &[dir.join("apart")]).unwrap();
        assert_eq!(sddl_at(&dir.join("apart")), "O:BAD:P(A;OICI;FA;;;SY)(A;OICI;FA;;;BA)", "a folder apart keeps its own");
        assert!(sddl_at(&dir).starts_with("O:BAD:PAI("), "{}", sddl_at(&dir));
        for (path, flags) in [
            (dir.join("state.json"), "ID"),
            (dir.join("logs"), "OICIID"),
            (dir.join(r"logs\a.log"), "ID"),
            (dir.join("shut"), "OICIID"),
            (dir.join(r"shut\inside"), "OICIID"),
        ] {
            let sddl = sddl_at(&path);
            let (head, aces_found) = sddl.split_once('(').unwrap();
            assert_eq!(head, "O:BAD:AI", "{}: {sddl}", path.display());
            let found: Vec<&str> = aces_found.trim_end_matches(')').split(")(").collect();
            assert_eq!(found.len(), 3, "{}: {sddl}", path.display());
            assert!(found.iter().all(|ace| ace.split(';').nth(1) == Some(flags)), "{}: only inherited entries, {sddl}", path.display());
        }
        assert!(!dir.join("named-twice.txt").exists(), "a file with two names goes");
        assert!(fs::symlink_metadata(dir.join(r"logs\link")).is_err(), "a link inside goes");
        assert!(elsewhere.join("keep.txt").exists(), "what it pointed at stays");

        let outer = root.join("outer");
        junction(&outer, &elsewhere);
        assert!(secure_tree(&outer, aces, &[]).is_err(), "a link at the top is refused");
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn an_entry_that_shuts_administrators_out_is_taken() {
        let dir = std::env::temp_dir().join(format!("gigaplay-taken-{}", std::process::id()));
        fs::create_dir_all(&dir).unwrap();
        set_entry(&dir, "O:BAD:P(A;OICI;FA;;;SY)").unwrap();
        write(&taken(&dir).unwrap(), "O:BAD:P(A;OICI;FA;;;BA)").unwrap();
        assert_eq!(sddl_at(&dir), "O:BAD:P(A;OICI;FA;;;BA)");
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn small_files_and_held_folders() {
        let root = std::env::temp_dir().join(format!("gigaplay-small-{}", std::process::id()));
        fs::create_dir_all(root.join("folder")).unwrap();
        fs::write(root.join("plain"), b"{}").unwrap();
        assert_eq!(read_small(&root.join("plain"), 2).unwrap(), b"{}");
        assert!(read_small(&root.join("plain"), 1).is_err(), "too big");
        fs::hard_link(root.join("plain"), root.join("twice")).unwrap();
        assert!(read_small(&root.join("plain"), 2).is_err(), "a second name");
        junction(&root.join("link"), &root.join("folder"));
        assert!(hold_folder(&root.join("link")).is_none() && read_small(&root.join("link"), 2).is_err(), "a link");
        let held = hold_folder(&root.join("folder")).unwrap();
        assert!(fs::rename(root.join("folder"), root.join("moved")).is_err(), "held in place");
        drop(held);
        let _ = fs::remove_dir_all(&root);
    }
}
