use std::{
    fs,
    path::{Path, PathBuf},
    process::Command,
    sync::atomic::{AtomicBool, Ordering},
};

#[cfg(feature = "bundle")]
use anyhow::bail;
use anyhow::{Context, Result, ensure};
use tracing::{info, warn};
use windows_sys::Win32::System::Registry::{HKEY_CURRENT_USER, HKEY_LOCAL_MACHINE};

use crate::{acl, state, ui::Progress, win, winsvc};

pub const EXE: &str = "gigaplay-pc.exe";
const UNINSTALL_KEY: &str = r"SOFTWARE\Microsoft\Windows\CurrentVersion\Uninstall\Gigaplay";
const SHORTCUT: &str = "Gigaplay.lnk";
const NOTICES: [(&str, &str); 2] = [("LICENSE.txt", include_str!("../../LICENSE")), ("THIRD-PARTY.txt", include_str!("../../installer/THIRD-PARTY.txt"))];

#[cfg(feature = "bundle")]
mod payload {
    pub const PROGRAM: &[u8] = include_bytes!(concat!(env!("GIGAPLAY_PAYLOAD"), "/gigaplay-pc.exe"));
    pub const SUNSHINE: &[u8] = include_bytes!(concat!(env!("GIGAPLAY_PAYLOAD"), "/Sunshine.msi"));
    pub const VIGEM: &[u8] = include_bytes!(concat!(env!("GIGAPLAY_PAYLOAD"), "/ViGEmBus_Setup.exe"));
}

pub fn install_dir() -> PathBuf {
    win::program_files().join("Gigaplay")
}

pub fn logs_dir() -> PathBuf {
    install_dir().join("logs")
}

pub fn write_notices() -> Result<()> {
    let dir = install_dir();
    if !dir.join(EXE).exists() {
        return Ok(());
    }
    for (name, text) in NOTICES {
        let path = dir.join(name);
        if fs::read(&path).ok().as_deref() != Some(text.as_bytes()) {
            fs::write(&path, text).with_context(|| format!("write {}", path.display()))?;
        }
    }
    Ok(())
}

pub fn elevated() -> bool {
    unsafe { windows_sys::Win32::UI::Shell::IsUserAnAdmin() != 0 }
}

pub fn relaunch_elevated(args: &[String]) -> bool {
    let params = args.iter().map(|a| format!("\"{a}\"")).collect::<Vec<_>>().join(" ");
    std::env::current_exe().is_ok_and(|exe| win::shell_execute("runas", exe, &params, windows_sys::Win32::UI::WindowsAndMessaging::SW_SHOWNORMAL).is_ok())
}

pub fn as_admin(args: &[String], mode: crate::ui::Mode) -> Result<()> {
    const DECLINED: &str = "Gigaplay needs permission to change this PC (the Windows prompt was declined).";
    if elevated() {
        crate::ui::run_or_plain(mode)?;
        if THEIRS_TO_OPEN.load(Ordering::SeqCst) {
            std::process::exit(OPEN_IT);
        }
        return Ok(());
    }
    if mode != crate::ui::Mode::Install {
        ensure!(relaunch_elevated(args), DECLINED);
        return Ok(());
    }
    let params = format!("\"install\" \"{ASKED_BY}{}\"", account());
    let ended = win::shell_execute_wait("runas", std::env::current_exe()?, &params).ok().context(DECLINED)?;
    if ended == OPEN_IT {
        open_app();
    }
    Ok(())
}

/// Somebody who isn't an administrator lets Setup through with another account's password, and it runs as that account.
/// The program must not open as it: their sign-ins would land in the other account's Chrome, and the car opens theirs.
const ASKED_BY: &str = "--asked-by=";
const OPEN_IT: i32 = 10;
static THEIRS_TO_OPEN: AtomicBool = AtomicBool::new(false);

fn account() -> String {
    std::env::var("LOCALAPPDATA").unwrap_or_default()
}

fn asked_by_another(args: &[String], account: &str) -> bool {
    args.iter().find_map(|arg| arg.strip_prefix(ASKED_BY)).is_some_and(|theirs| !theirs.is_empty() && !theirs.eq_ignore_ascii_case(account))
}

pub fn open_after_setup() {
    if asked_by_another(&std::env::args().collect::<Vec<_>>(), &account()) {
        info!("Setup runs as another account: the one that asked for it opens the program");
        THEIRS_TO_OPEN.store(true, Ordering::SeqCst);
    } else {
        crate::tray::hand_over(open_app);
    }
}

pub fn setup_dir() -> PathBuf {
    install_dir().join("setup")
}

#[cfg(feature = "bundle")]
fn unpack(name: &str, bytes: &[u8]) -> Result<PathBuf> {
    fs::create_dir_all(setup_dir())?;
    let path = setup_dir().join(name);
    fs::write(&path, bytes).with_context(|| format!("write {}", path.display()))?;
    Ok(path)
}

#[cfg(feature = "bundle")]
fn wait(cmd: &mut Command) -> Result<i32> {
    let status = cmd.status().with_context(|| format!("run {:?}", cmd.get_program()))?;
    Ok(status.code().unwrap_or(-1))
}

#[cfg(any(feature = "bundle", test))]
const INSTALLER_BUSY: i32 = 1618;
#[cfg(feature = "bundle")]
const BUSY_TRIES: u32 = 36;
#[cfg(feature = "bundle")]
const BUSY_GAP: std::time::Duration = std::time::Duration::from_secs(5);

#[cfg(any(feature = "bundle", test))]
fn when_installer_is_free(mut run: impl FnMut() -> Result<i32>, tries: u32, gap: std::time::Duration) -> Result<i32> {
    let mut code = run()?;
    for n in 0..tries {
        if code != INSTALLER_BUSY {
            break;
        }
        if n == 0 {
            info!("Windows Installer is busy with another installation: waiting for it");
        }
        std::thread::sleep(gap);
        code = run()?;
    }
    Ok(code)
}

#[cfg(feature = "bundle")]
fn controller_driver() -> Result<()> {
    let before = crate::driver::service();
    if before == "running" {
        return Ok(());
    }
    info!(service = %before, "installing the controller driver");
    let setup = unpack(crate::driver::SETUP, payload::VIGEM)?;
    let mut code = when_installer_is_free(|| crate::driver::run_quietly(&setup), BUSY_TRIES, BUSY_GAP)?;
    // 3010: done once Windows restarts.
    if code != 0 && code != 3010 {
        warn!(code, "the controller driver's quiet install didn't work; opening its installer");
        code = wait(&mut Command::new(&setup))?;
    }
    match crate::driver::service().as_str() {
        "running" => info!(code, "controller driver running"),
        after => warn!(code, service = after, "the controller driver isn't running after its install; each stream checks again"),
    }
    Ok(())
}

pub const SUNSHINE_OURS: &str = "sunshine-installed-by-gigaplay";

#[cfg(feature = "bundle")]
fn ours_marker() -> PathBuf {
    state::data_dir().join(SUNSHINE_OURS)
}

#[cfg(feature = "bundle")]
fn streaming_engine() -> Result<bool> {
    if crate::sunshine::installed() {
        return Ok(ours_marker().exists());
    }
    let msi = unpack("Sunshine.msi", payload::SUNSHINE)?;
    let code =
        when_installer_is_free(|| wait(win::hidden(&mut Command::new("msiexec.exe")).arg("/i").arg(&msi).args(["/qn", "/norestart"])), BUSY_TRIES, BUSY_GAP)?;
    let _ = fs::remove_file(&msi);
    ensure!(
        code != INSTALLER_BUSY,
        "Windows is still installing something else (Windows Update, or another program’s setup) and only does one installation at a time, so Sunshine couldn’t install. Let that finish, then run Gigaplay Setup again. If nothing else seems to be installing, restart the PC and wait a few minutes after signing in before you try."
    );
    ensure!(code == 0 || code == 3010, "Sunshine didn't install (error {code}). Restart the PC and run Gigaplay Setup again.");
    state::make_dir(&state::data_dir())?;
    fs::write(ours_marker(), b"")?;
    Ok(true)
}

#[cfg(feature = "bundle")]
fn write_program(path: &Path) -> Result<()> {
    crate::tray::close_other();
    for attempt in 0..20 {
        match fs::write(path, payload::PROGRAM) {
            Ok(()) => return Ok(()),
            Err(err) if attempt < 19 => {
                warn!("{} is busy: {err}", path.display());
                if attempt == 5 {
                    let _ = fs::rename(path, path.with_file_name("gigaplay-pc.old.setup.exe"));
                }
                std::thread::sleep(std::time::Duration::from_millis(500));
            }
            Err(err) => return Err(err).with_context(|| format!("write {}", path.display())),
        }
    }
    Ok(())
}

#[cfg(feature = "bundle")]
fn register(dir: &Path, exe: &Path) -> Result<()> {
    let shown = exe.display().to_string();
    let texts = [
        ("DisplayName", "Gigaplay for PC".to_string()),
        ("DisplayVersion", crate::VERSION.to_string()),
        ("Publisher", "Gigaplay".to_string()),
        ("DisplayIcon", format!("{shown},0")),
        ("UninstallString", format!("\"{shown}\" uninstall-ui")),
        ("QuietUninstallString", format!("\"{shown}\" uninstall")),
        ("InstallLocation", dir.display().to_string()),
        ("URLInfoAbout", "https://gigaplay.app".to_string()),
    ];
    for (name, text) in texts {
        win::reg_set_text(HKEY_LOCAL_MACHINE, UNINSTALL_KEY, name, &text)?;
    }
    for (name, number) in [("NoModify", 1), ("NoRepair", 1), ("EstimatedSize", (payload::PROGRAM.len() / 1024) as u32)] {
        win::reg_set_number(HKEY_LOCAL_MACHINE, UNINSTALL_KEY, name, number)?;
    }
    win::reg_set_text(HKEY_LOCAL_MACHINE, crate::app::RUN_KEY, crate::app::RUN_NAME, &crate::app::run_command(exe))
}

/// Through Explorer: anything started from here runs as administrator.
fn open_app() {
    let _ = Command::new("explorer.exe").arg(win::start_menu().join(SHORTCUT)).spawn();
}

#[cfg(any(feature = "bundle", test))]
fn shortcut(exe: &Path, lnk: &Path) -> Result<()> {
    use windows::{
        Win32::{
            Foundation::BOOL,
            System::Com::{CLSCTX_INPROC_SERVER, COINIT_APARTMENTTHREADED, CoCreateInstance, CoInitializeEx, CoUninitialize, IPersistFile},
            UI::Shell::{IShellLinkW, ShellLink},
        },
        core::{Interface, PCWSTR},
    };
    let (target, folder, file, about) = (win::wide(exe), win::wide(exe.parent().unwrap_or(exe)), win::wide(lnk), win::wide("Gigaplay for PC"));
    unsafe {
        let com = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
        let made = (|| -> windows::core::Result<()> {
            let link: IShellLinkW = CoCreateInstance(&ShellLink, None, CLSCTX_INPROC_SERVER)?;
            link.SetPath(PCWSTR(target.as_ptr()))?;
            link.SetWorkingDirectory(PCWSTR(folder.as_ptr()))?;
            link.SetIconLocation(PCWSTR(target.as_ptr()), 0)?;
            link.SetDescription(PCWSTR(about.as_ptr()))?;
            link.cast::<IPersistFile>()?.Save(PCWSTR(file.as_ptr()), BOOL::from(true))
        })();
        if com.is_ok() {
            CoUninitialize();
        }
        made.context("couldn't add Gigaplay to the Start menu")
    }
}

#[cfg(feature = "bundle")]
pub fn run(progress: &Progress) -> Result<()> {
    info!(version = crate::VERSION, "installing");
    state::take_over()?;
    progress.steps(&["Controller driver", "Streaming engine", "Gigaplay for PC", "Getting this PC ready"]);
    progress.start(0);
    controller_driver()?;
    progress.done(0);

    progress.start(1);
    let fresh = streaming_engine()?;
    progress.done(1);

    progress.start(2);
    winsvc::stop_if_running();
    let dir = install_dir();
    fs::create_dir_all(&dir).with_context(|| format!("create {}", dir.display()))?;
    let exe = dir.join(EXE);
    write_program(&exe)?;
    write_notices()?;
    register(&dir, &exe)?;
    shortcut(&exe, &win::start_menu().join(SHORTCUT))?;
    progress.done(2);

    progress.start(3);
    let mut setup = Command::new(&exe);
    setup.arg("setup").arg("--quiet");
    if fresh {
        setup.arg("--fresh");
    }
    let out = win::hidden(&mut setup).output().context("run Gigaplay's setup")?;
    if !out.status.success() {
        let text = String::from_utf8_lossy(&out.stderr).trim().to_string();
        bail!(if text.is_empty() { "Setup didn't finish.".to_string() } else { text });
    }
    crate::local::wait_connected(std::time::Duration::from_secs(10));
    progress.done(3);
    info!("installed");
    Ok(())
}

fn remove_folder(dir: &Path) {
    if fs::remove_dir_all(dir).is_ok() || fs::symlink_metadata(dir).is_err() {
        return;
    }
    if !acl::is_real_folder(dir) {
        warn!("{} stays", dir.display());
        return;
    }
    for (n, entry) in fs::read_dir(dir).into_iter().flatten().flatten().enumerate() {
        let path = entry.path();
        if fs::remove_dir_all(&path).or_else(|_| fs::remove_file(&path)).is_ok() {
            continue;
        }
        match entry.file_type() {
            Ok(kind) if kind.is_file() => {
                let aside = dir.join(format!("gigaplay-pc.old.{}.{n}.exe", std::process::id()));
                match fs::rename(&path, &aside) {
                    Ok(()) => delete_at_boot(&aside),
                    Err(err) => warn!("{} stays: {err}", path.display()),
                }
            }
            Ok(kind) if kind.is_dir() => remove_folder(&path),
            _ => warn!("{} stays", path.display()),
        }
    }
    if fs::remove_dir(dir).is_err() && dir.exists() {
        delete_at_boot(dir);
    }
}

fn delete_at_boot(path: &Path) {
    use windows_sys::Win32::Storage::FileSystem::{MOVEFILE_DELAY_UNTIL_REBOOT, MoveFileExW};
    unsafe { MoveFileExW(win::wide(path).as_ptr(), std::ptr::null(), MOVEFILE_DELAY_UNTIL_REBOOT) };
}

pub fn uninstall(progress: &Progress) -> Result<()> {
    ensure!(elevated(), "Removing Gigaplay for PC needs an administrator.");
    info!("removing Gigaplay for PC");
    progress.steps(&["Stopping Gigaplay", "Cleaning up Sunshine", "Removing files"]);
    progress.start(0);
    crate::tray::close_other();
    let sid = winsvc::sid().ok();
    winsvc::uninstall()?;
    progress.done(0);

    progress.start(1);
    if let Err(err) = crate::sunshine::give_back(sid.as_deref()) {
        warn!("Sunshine: {err:#}");
    }
    progress.done(1);

    progress.start(2);
    let _ = fs::remove_file(win::start_menu().join(SHORTCUT));
    win::reg_delete_key(HKEY_LOCAL_MACHINE, UNINSTALL_KEY);
    win::reg_delete_value(HKEY_LOCAL_MACHINE, crate::app::RUN_KEY, crate::app::RUN_NAME);
    win::reg_delete_value(HKEY_CURRENT_USER, crate::app::RUN_KEY, crate::app::RUN_NAME);
    win::reg_delete_key(HKEY_CURRENT_USER, crate::app::CHOICE_KEY);
    state::remove_old_data_dir();
    if install_dir().join(EXE).exists() {
        remove_folder(&install_dir());
    }
    progress.done(2);
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    #[test]
    fn who_asked_for_setup_opens_the_program() {
        let args = |who: &str| vec!["install".to_string(), format!("{ASKED_BY}{who}")];
        let (kid, parent) = (r"C:\Users\Kid\AppData\Local", r"C:\Users\Parent\AppData\Local");
        assert!(asked_by_another(&args(kid), parent));
        assert!(!asked_by_another(&args(&parent.to_lowercase()), parent));
        assert!(!asked_by_another(&args(""), parent), "not known: as before");
        assert!(!asked_by_another(&["install".to_string()], parent), "run as administrator from the start");
    }

    #[test]
    fn removing_a_folder_takes_its_contents_but_not_what_links_point_at() {
        let dir = std::env::temp_dir().join(format!("gigaplay-remove-{}", std::process::id()));
        let elsewhere = std::env::temp_dir().join(format!("gigaplay-kept-{}", std::process::id()));
        fs::create_dir_all(dir.join(r"logs\old")).unwrap();
        fs::create_dir_all(&elsewhere).unwrap();
        fs::write(dir.join("state.json"), b"{}").unwrap();
        fs::write(dir.join(r"logs\old\a.log"), b"x").unwrap();
        fs::write(elsewhere.join("keep.txt"), b"x").unwrap();
        let made = Command::new("cmd").arg("/c").arg("mklink").arg("/J").arg(dir.join(r"logs\link")).arg(&elsewhere).output().unwrap();
        assert!(made.status.success(), "a junction");
        remove_folder(&dir);
        assert!(!dir.exists());
        assert!(elsewhere.join("keep.txt").exists());

        let made = Command::new("cmd").arg("/c").arg("mklink").arg("/J").arg(&dir).arg(&elsewhere).output().unwrap();
        assert!(made.status.success(), "a junction in the folder's place");
        remove_folder(&dir);
        assert!(fs::symlink_metadata(&dir).is_err(), "the link goes");
        assert!(elsewhere.join("keep.txt").exists(), "what it pointed at stays");
        let _ = fs::remove_dir_all(&elsewhere);
    }

    #[test]
    fn the_notices_are_built_in() {
        assert!(NOTICES[0].1.contains("GNU GENERAL PUBLIC LICENSE"));
        assert!(NOTICES[1].1.starts_with("Gigaplay for PC"));
    }

    #[test]
    fn the_start_menu_entry_points_at_the_program() {
        let dir = std::env::temp_dir().join(format!("gigaplay-shortcut-{}", std::process::id()));
        fs::create_dir_all(&dir).unwrap();
        let lnk = dir.join("Gigaplay.lnk");
        let exe = std::env::current_exe().unwrap();
        shortcut(&exe, &lnk).unwrap();
        let bytes = fs::read(&lnk).unwrap();
        assert_eq!(bytes[..4], [0x4C, 0, 0, 0], "a shell link");
        let utf16: Vec<u8> = exe.display().to_string().encode_utf16().flat_map(u16::to_le_bytes).collect();
        assert!(bytes.windows(utf16.len()).any(|w| w == utf16), "names the program");
        let _ = fs::remove_dir_all(&dir);
    }

    fn runs(codes: &[i32]) -> (impl FnMut() -> Result<i32> + '_, std::rc::Rc<std::cell::Cell<usize>>) {
        let count = std::rc::Rc::new(std::cell::Cell::new(0));
        let seen = count.clone();
        let run = move || {
            let n = seen.get();
            seen.set(n + 1);
            Ok(codes[n.min(codes.len() - 1)])
        };
        (run, count)
    }

    #[test]
    fn setup_waits_while_windows_installs_something_else() {
        let (run, count) = runs(&[INSTALLER_BUSY, INSTALLER_BUSY, 0]);
        assert_eq!((when_installer_is_free(run, 36, Duration::ZERO).unwrap(), count.get()), (0, 3));
        let (run, count) = runs(&[INSTALLER_BUSY]);
        assert_eq!((when_installer_is_free(run, 4, Duration::ZERO).unwrap(), count.get()), (INSTALLER_BUSY, 5));
        for code in [1603, 0, 3010] {
            let codes = [code];
            let (run, count) = runs(&codes);
            assert_eq!((when_installer_is_free(run, 36, Duration::ZERO).unwrap(), count.get()), (code, 1));
        }
    }
}
