//! A site the car opens on this PC (`gigaplay-pc.exe open-app <address>`): Sunshine runs it as the
//! signed-in person when the car starts one of its apps. Chrome of its own: its own profile under
//! %LOCALAPPDATA%\Gigaplay\Chrome, so sign-ins stay there and the person's own Chrome is untouched;
//! graphics acceleration off in that profile only (with it on, Chrome draws protected video where
//! screen capture can't see it, and the car gets black); full screen, without the address bar.
//!
//! `sign_in` opens the same profile at the desk; the car's Chrome closes that one first, or it would only hand it the address.
//! `headless` opens it with no window for the sign-in check (`crate::signins`); the car's and the
//! desk's Chrome end that one first, for the same reason.
//!
//! It closes with the stream, gently: Sunshine runs `close-app` (the app's undo step) when the car
//! stops, which closes Chrome's windows the way their X does and waits for it to exit, so it saves
//! the person's sign-ins (Chrome writes new ones to disk only now and then: killed right after
//! signing in, the sign-in was lost and the next drive asked again). Then Sunshine ends this
//! process, and the job ends anything of Chrome's still running.

use std::{
    fs,
    io::{PipeReader, PipeWriter},
    os::windows::io::AsRawHandle,
    path::{Path, PathBuf},
    process::{Child, Command, Stdio},
    sync::Mutex,
    time::Duration,
};

use anyhow::{Context, Result, bail};
use serde_json::{Value, json};

use crate::{devtools::Devtools, win};

/// Chrome starts from this process one at a time: the check's pipe ends are inheritable only
/// while its Chrome starts.
static SPAWN: Mutex<()> = Mutex::new(());

pub fn open(args: &[String]) -> Result<()> {
    let url = args.first().map(String::as_str).unwrap_or_default();
    if !fit(url) {
        bail!("not an https address");
    }
    let (chrome, profile) = ready()?;
    end_check();
    close_by(&desk_pid_file());
    let mut child = Command::new(&chrome).args(arguments(&profile, url)).spawn().with_context(|| format!("start {}", chrome.display()))?;
    let _ = fs::write(pid_file(), child.id().to_string());
    let _job = job::ending_with_us(&child);
    child.wait().context("wait for Chrome")?;
    Ok(())
}

fn ready() -> Result<(PathBuf, PathBuf)> {
    let chrome = find().context("Chrome isn't installed on this PC")?;
    let profile = PathBuf::from(std::env::var("LOCALAPPDATA").context("no local app data folder")?).join(r"Gigaplay\Chrome");
    fs::create_dir_all(&profile).with_context(|| format!("make {}", profile.display()))?;
    if let Err(err) = acceleration_off(&profile) {
        tracing::warn!("Chrome's own setting: {err:#}");
    }
    Ok((chrome, profile))
}

pub fn installed() -> bool {
    find().is_some()
}

/// → the process id of the desk's Chrome, which exits when the person closes it
pub fn sign_in(url: &str) -> Result<u32> {
    if !fit(url) {
        bail!("not an https address");
    }
    let (chrome, profile) = ready()?;
    end_check();
    let child = {
        let _spawning = SPAWN.lock();
        Command::new(&chrome).args(desk_arguments(&profile, url)).spawn().with_context(|| format!("start {}", chrome.display()))?
    };
    if let Some(desk) = read_pid(&desk_pid_file()).filter(|&pid| is_chrome(pid)) {
        return Ok(desk);
    }
    let _ = fs::write(desk_pid_file(), child.id().to_string());
    Ok(child.id())
}

/// Waits until the process `pid` has exited.
pub fn wait_for(pid: u32) {
    if let Some(process) = process::open(pid) {
        process.wait(Duration::from_millis(u64::from(u32::MAX)));
    }
}

/// Chrome on Gigaplay's profile with no window, for DevTools: ended within `within` whatever happens.
pub struct Headless {
    pub devtools: Devtools<PipeReader, PipeWriter>,
    child: Child,
    _job: Option<job::Job>,
}

impl Headless {
    /// Closes Chrome as its Exit does, so what changed is saved, and waits for it.
    pub fn close(mut self) {
        let _ = self.devtools.call::<serde_json::Value>(None, "Browser.close", json!({}));
        let _ = self.child.wait();
    }
}

impl Drop for Headless {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
        if read_pid(&check_pid_file()) == Some(self.child.id()) {
            let _ = fs::remove_file(check_pid_file());
        }
    }
}

pub fn headless(within: Duration) -> Result<Headless> {
    let (chrome, profile) = ready()?;
    if in_use(&profile) {
        bail!("Chrome has Gigaplay's profile open");
    }
    let _spawning = SPAWN.lock();
    let (from_chrome, chrome_writes) = std::io::pipe()?;
    let (chrome_reads, to_chrome) = std::io::pipe()?;
    for end in [chrome_reads.as_raw_handle(), chrome_writes.as_raw_handle()] {
        inheritable(end)?;
    }
    let args = headless_arguments(&profile, chrome_reads.as_raw_handle() as usize, chrome_writes.as_raw_handle() as usize);
    let child = Command::new(&chrome)
        .args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .with_context(|| format!("start {}", chrome.display()))?;
    drop((chrome_reads, chrome_writes));
    let _ = fs::write(check_pid_file(), child.id().to_string());
    let job = job::ending_with_us(&child);
    let pid = child.id();
    std::thread::spawn(move || {
        std::thread::sleep(within);
        if read_pid(&check_pid_file()) == Some(pid) {
            end_check();
        }
    });
    Ok(Headless { devtools: Devtools::new(from_chrome, to_chrome), child, _job: job })
}

fn inheritable(handle: std::os::windows::io::RawHandle) -> Result<()> {
    use windows_sys::Win32::Foundation::{HANDLE_FLAG_INHERIT, SetHandleInformation};
    let set = unsafe { SetHandleInformation(handle, HANDLE_FLAG_INHERIT, HANDLE_FLAG_INHERIT) };
    anyhow::ensure!(set != 0, "pipe for Chrome: {}", std::io::Error::last_os_error());
    Ok(())
}

/// Chrome holds `lockfile` in its profile, unshared, while it runs.
fn in_use(profile: &Path) -> bool {
    fs::OpenOptions::new().write(true).open(profile.join("lockfile")).is_err_and(|err| err.kind() != std::io::ErrorKind::NotFound)
}

/// Where the Chrome this program opened is noted (its process id), for `close-app`.
fn pid_file() -> PathBuf {
    PathBuf::from(std::env::var("LOCALAPPDATA").unwrap_or_default()).join(r"Gigaplay\chrome.pid")
}

fn desk_pid_file() -> PathBuf {
    pid_file().with_file_name("chrome-desk.pid")
}

fn check_pid_file() -> PathBuf {
    pid_file().with_file_name("chrome-check.pid")
}

/// The sign-in check's Chrome ends at once: it has no window to close and nothing of its own to save.
fn end_check() {
    let Some(pid) = read_pid(&check_pid_file()) else { return };
    let _ = fs::remove_file(check_pid_file());
    if is_chrome(pid) {
        process::end(pid);
    }
}

/// A noted process id may since name another program.
fn is_chrome(pid: u32) -> bool {
    win::processes().iter().any(|(p, name)| *p == pid && name.eq_ignore_ascii_case("chrome.exe"))
}

fn read_pid(file: &Path) -> Option<u32> {
    fs::read_to_string(file).ok()?.trim().parse().ok()
}

/// `gigaplay-pc.exe close-app`, Sunshine's undo step when the car stops: closes the Chrome that
/// `open-app` opened the way its windows' X does and waits for it to exit (10 s at most), so it
/// saves its sign-ins. Never fails: Sunshine ends what is left after it.
pub fn close() {
    close_by(&pid_file());
}

fn close_by(file: &Path) {
    let Some(pid) = read_pid(file) else { return };
    let _ = fs::remove_file(file);
    if !is_chrome(pid) {
        return;
    }
    let Some(process) = process::open(pid) else { return };
    let mut asked = 0;
    win::each_window(|window| {
        if win::window_process(window) == pid {
            process::close_window(window);
            asked += 1;
        }
        true
    });
    if asked > 0 && !process.wait(std::time::Duration::from_secs(10)) {
        tracing::warn!("Chrome didn't close within 10 s; Sunshine ends it");
    }
}

mod process {
    use windows_sys::Win32::{
        Foundation::{CloseHandle, HANDLE, HWND, WAIT_OBJECT_0},
        System::Threading::{OpenProcess, PROCESS_SYNCHRONIZE, PROCESS_TERMINATE, TerminateProcess, WaitForSingleObject},
        UI::WindowsAndMessaging::{PostMessageW, WM_CLOSE},
    };

    pub struct Process(HANDLE);

    impl Drop for Process {
        fn drop(&mut self) {
            unsafe { CloseHandle(self.0) };
        }
    }

    impl Process {
        /// Waits for it to exit: true once it has.
        pub fn wait(&self, at_most: std::time::Duration) -> bool {
            unsafe { WaitForSingleObject(self.0, at_most.as_millis() as u32) == WAIT_OBJECT_0 }
        }
    }

    pub fn open(pid: u32) -> Option<Process> {
        let handle = unsafe { OpenProcess(PROCESS_SYNCHRONIZE, 0, pid) };
        (!handle.is_null()).then_some(Process(handle))
    }

    pub fn close_window(window: HWND) {
        unsafe { PostMessageW(window, WM_CLOSE, 0, 0) };
    }

    pub fn end(pid: u32) {
        let handle = unsafe { OpenProcess(PROCESS_TERMINATE | PROCESS_SYNCHRONIZE, 0, pid) };
        if handle.is_null() {
            return;
        }
        let process = Process(handle);
        unsafe { TerminateProcess(process.0, 1) };
        process.wait(std::time::Duration::from_secs(5));
    }
}

/// Only an https address of a sensible length, with nothing that could break out of its argument.
fn fit(url: &str) -> bool {
    url.starts_with("https://") && url.len() > "https://".len() && url.len() <= 500 && !url.chars().any(|c| c.is_control() || c == '"' || c == ' ')
}

fn profile_arguments(profile: &Path) -> Vec<String> {
    vec![
        format!("--user-data-dir={}", profile.display()),
        "--disable-gpu".into(),
        "--no-first-run".into(),
        "--no-default-browser-check".into(),
        "--disable-session-crashed-bubble".into(),
        "--hide-crash-restore-bubble".into(),
    ]
}

fn arguments(profile: &Path, url: &str) -> Vec<String> {
    let mut args = profile_arguments(profile);
    args.extend(["--autoplay-policy=no-user-gesture-required".into(), "--start-fullscreen".into(), format!("--app={url}")]);
    args
}

fn headless_arguments(profile: &Path, reads: usize, writes: usize) -> Vec<String> {
    let mut args = profile_arguments(profile);
    args.extend(["--headless".into(), "--remote-debugging-pipe".into(), format!("--remote-debugging-io-pipes={reads},{writes}")]);
    args
}

/// With its address bar, so the person sees where they sign in.
fn desk_arguments(profile: &Path, url: &str) -> Vec<String> {
    let mut args = profile_arguments(profile);
    args.extend(["--new-window".into(), url.to_string()]);
    args
}

/// The profile's own "Use graphics acceleration when available", off (Chrome reads it at start).
fn acceleration_off(profile: &Path) -> Result<()> {
    let path = profile.join("Local State");
    let mut state: Value = fs::read(&path).ok().and_then(|b| serde_json::from_slice(&b).ok()).unwrap_or_else(|| json!({}));
    if !state.is_object() {
        state = json!({});
    }
    state["hardware_acceleration_mode"] = json!({ "enabled": false });
    fs::write(&path, serde_json::to_vec(&state)?).with_context(|| format!("write {}", path.display()))
}

fn find() -> Option<PathBuf> {
    use windows_sys::Win32::System::Registry::{HKEY_CURRENT_USER, HKEY_LOCAL_MACHINE};
    const KEY: &str = r"SOFTWARE\Microsoft\Windows\CurrentVersion\App Paths\chrome.exe";
    let registered = [HKEY_LOCAL_MACHINE, HKEY_CURRENT_USER].into_iter().filter_map(|hive| win::reg_text(hive, KEY, "")).map(PathBuf::from);
    let usual = [win::program_files(), win::program_files_x86()]
        .into_iter()
        .chain(std::env::var("LOCALAPPDATA").ok().map(PathBuf::from))
        .map(|dir| dir.join(r"Google\Chrome\Application\chrome.exe"));
    registered.chain(usual).find(|path| path.is_file())
}

mod job {
    use std::os::windows::io::AsRawHandle;

    use windows_sys::Win32::{
        Foundation::{CloseHandle, HANDLE},
        System::JobObjects::{
            AssignProcessToJobObject, CreateJobObjectW, JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE, JOBOBJECT_EXTENDED_LIMIT_INFORMATION,
            JobObjectExtendedLimitInformation, SetInformationJobObject,
        },
    };

    /// Chrome and everything it starts end when this job's last handle closes: when this process
    /// ends, however it ends.
    pub struct Job(HANDLE);

    impl Drop for Job {
        fn drop(&mut self) {
            unsafe { CloseHandle(self.0) };
        }
    }

    pub fn ending_with_us(child: &std::process::Child) -> Option<Job> {
        let job = unsafe { CreateJobObjectW(std::ptr::null(), std::ptr::null()) };
        if job.is_null() {
            return None;
        }
        let job = Job(job);
        let mut limits: JOBOBJECT_EXTENDED_LIMIT_INFORMATION = unsafe { std::mem::zeroed() };
        limits.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
        let size = std::mem::size_of::<JOBOBJECT_EXTENDED_LIMIT_INFORMATION>() as u32;
        let set =
            unsafe { SetInformationJobObject(job.0, JobObjectExtendedLimitInformation, (&limits as *const JOBOBJECT_EXTENDED_LIMIT_INFORMATION).cast(), size) };
        let joined = set != 0 && unsafe { AssignProcessToJobObject(job.0, child.as_raw_handle() as HANDLE) } != 0;
        if !joined {
            tracing::warn!("Chrome won't close with the stream: {}", std::io::Error::last_os_error());
        }
        joined.then_some(job)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_plain_https_addresses() {
        assert!(fit("https://www.netflix.com/browse"));
        assert!(fit("https://www.amazon.com/gp/video/storefront?x=1&y=2"));
        for bad in ["http://www.netflix.com/", "https://", "file:///C:/x", "https://a.com/\" --x", "https://a.com/ b", "https://a.com/\n"] {
            assert!(!fit(bad), "{bad}");
        }
        assert!(!fit(&format!("https://a.com/{}", "a".repeat(500))));
    }

    /// As Chrome opens it: for writing, others may only read.
    fn windows_lock(path: &Path) -> fs::File {
        use std::os::windows::fs::OpenOptionsExt;
        fs::OpenOptions::new().write(true).share_mode(1).open(path).unwrap()
    }

    #[test]
    fn its_own_profile_without_acceleration() {
        let args = arguments(Path::new(r"C:\Users\x\AppData\Local\Gigaplay\Chrome"), "https://www.peacocktv.com/");
        assert_eq!(args[0], r"--user-data-dir=C:\Users\x\AppData\Local\Gigaplay\Chrome");
        assert!(args.contains(&"--disable-gpu".to_string()));
        assert_eq!(args.last().unwrap(), "--app=https://www.peacocktv.com/");
        assert!(args.contains(&"--start-fullscreen".to_string()));

        let desk = desk_arguments(Path::new(r"C:\Users\x\AppData\Local\Gigaplay\Chrome"), "https://www.peacocktv.com/");
        assert_eq!(desk[0], args[0], "the same profile, so the car finds the sign-in");
        assert!(desk.contains(&"--disable-gpu".to_string()));
        assert!(!desk.iter().any(|a| a == "--start-fullscreen" || a.starts_with("--app=")), "a normal window: {desk:?}");
        assert_eq!(desk.last().unwrap(), "https://www.peacocktv.com/");

        let check = headless_arguments(Path::new(r"C:\Users\x\AppData\Local\Gigaplay\Chrome"), 1204, 1208);
        assert_eq!(check[0], args[0], "the same profile, so it reads the sign-ins");
        assert!(check.iter().any(|a| a == "--headless") && !check.iter().any(|a| a.starts_with("--remote-debugging-port")), "no window, no port");
        assert_eq!(check.last().unwrap(), "--remote-debugging-io-pipes=1204,1208");

        let dir = std::env::temp_dir().join(format!("gigaplay-chrome-profile-{}", std::process::id()));
        fs::create_dir_all(&dir).unwrap();
        fs::write(dir.join("Local State"), r#"{"browser":{"x":1},"hardware_acceleration_mode":{"enabled":true}}"#).unwrap();
        acceleration_off(&dir).unwrap();
        let state: Value = serde_json::from_slice(&fs::read(dir.join("Local State")).unwrap()).unwrap();
        assert_eq!(state["hardware_acceleration_mode"]["enabled"], false);
        assert_eq!(state["browser"]["x"], 1, "the rest of Chrome's state stays");

        assert!(!in_use(&dir), "no lockfile: Chrome isn't running");
        fs::write(dir.join("lockfile"), "").unwrap();
        assert!(!in_use(&dir), "one left by a Chrome that crashed");
        let held = windows_lock(&dir.join("lockfile"));
        assert!(in_use(&dir), "held as Chrome holds it");
        drop(held);
        let _ = fs::remove_dir_all(&dir);
    }
}
