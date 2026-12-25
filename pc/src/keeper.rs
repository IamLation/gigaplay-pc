//! The service's process: it runs the agent in a process of its own, starts it again whenever it ends, and puts an
//! update in place. Windows starts a service again once: when that start fails (an antivirus still busy with the new
//! program), the PC can't be reached until its next restart.
//!
//! The two talk in words, a line each. This process outlives updates, for months on a PC that is never restarted: the
//! words, and "agent" as the agent's argument, mean the same in every version.

use std::{
    fs,
    io::{BufRead, BufReader, Write},
    os::windows::io::AsHandle,
    path::{Path, PathBuf},
    process::{Child, Command, Stdio},
    sync::mpsc::{Receiver, RecvTimeoutError, Sender},
    time::{Duration, Instant},
};

use anyhow::{Context, Result};
use tokio::sync::watch;
use tracing::{info, warn};

/// The agent's words.
const STARTED: &str = "started";
pub const CONNECTED: &str = "connected";
pub const UPDATE: &str = "update";
pub const NEW_SERVICE: &str = "new service";
/// The service's; no more of them means stop.
const SLEEP: &str = "sleep";

pub const NEW: &str = "gigaplay-pc.new.exe";
const OLD: &str = "gigaplay-pc.old";

/// Ends itself before the keeper ends it, and the keeper before `winsvc::stop` gives up.
const AGENT_STOPS_WITHIN: Duration = Duration::from_secs(10);
const STOPS_WITHIN: Duration = Duration::from_secs(15);

pub enum Event {
    Stop,
    Sleep,
    /// By which start: an agent ended by force can still be heard after the next one is there.
    Said(u32, String),
    Ended(u32),
}

#[derive(Debug, PartialEq, Eq)]
pub enum End {
    Stopped,
    /// Only a new process of the service gets the service's new rights.
    NewService,
}

enum Left {
    Stopped,
    Ended,
    Update,
    NewService,
    /// The update runs, but never reached the media server.
    Unproven,
}

struct Agent {
    process: Child,
    start: u32,
}

/// An update that hasn't shown yet that it works.
struct Trial {
    before: PathBuf,
    until: Instant,
}

pub struct Keeper {
    program: PathBuf,
    args: Vec<String>,
    /// After the first, second, … failure in a row; the last one from then on.
    pauses: Vec<Duration>,
    /// An agent that ran this long starts the count of failures anew.
    lasts: Duration,
    /// An update that failed this often in a row is taken back.
    tries: usize,
    /// So is one that hasn't reached the media server by then.
    proves_within: Duration,
    stops_within: Duration,
}

impl Keeper {
    pub fn new(program: PathBuf) -> Self {
        Self {
            program,
            args: vec!["agent".into()],
            pauses: [1, 2, 5, 10, 30, 60].map(Duration::from_secs).into(),
            lasts: Duration::from_secs(60),
            tries: 8,
            proves_within: Duration::from_secs(10 * 60),
            stops_within: STOPS_WITHIN,
        }
    }

    pub fn keep(&self, send: &Sender<Event>, events: &Receiver<Event>) -> End {
        let _ = fs::remove_file(self.program.with_file_name(NEW));
        self.remove_old();
        let mut trial: Option<Trial> = None;
        let mut failures = 0;
        for start in 0.. {
            let started = Instant::now();
            let left = self.start(start, send).map(|agent| self.watch(agent, events, &mut trial)).unwrap_or_else(|err| {
                warn!("{err:#}");
                Left::Ended
            });
            if started.elapsed() >= self.lasts {
                failures = 0;
            }
            failures += 1;
            match left {
                Left::Stopped => return End::Stopped,
                Left::NewService => return End::NewService,
                Left::Update => match self.put_in_place() {
                    Ok(before) => {
                        trial = Some(Trial { before, until: Instant::now() + self.proves_within });
                        failures = 0;
                        continue;
                    }
                    Err(err) => warn!("the update stays out: {err:#}"),
                },
                Left::Unproven => failures = self.tries,
                Left::Ended => {}
            }
            if failures >= self.tries
                && let Some(Trial { before, .. }) = &trial
            {
                // The icon in the tray can run from it already.
                match swap(before, &self.program, &self.dated()) {
                    Ok(()) => {
                        warn!("the update doesn't work here: the program before it is back");
                        trial = None;
                        failures = 0;
                        continue;
                    }
                    Err(err) => warn!("the program before the update can't come back yet: {err}"),
                }
            }
            if stops(events, self.pauses[(failures - 1).min(self.pauses.len() - 1)]) {
                break;
            }
        }
        End::Stopped
    }

    fn start(&self, start: u32, send: &Sender<Event>) -> Result<Agent> {
        let mut command = Command::new(&self.program);
        command.args(&self.args).stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::null());
        let mut process = crate::win::hidden(&mut command).spawn().context("the agent didn't start")?;
        let (handle, said, send) = (process.as_handle().try_clone_to_owned()?, process.stdout.take(), send.clone());
        std::thread::spawn(move || {
            // Its words end when it does.
            for word in said.into_iter().flat_map(|said| BufReader::new(said).lines()).map_while(std::result::Result::ok) {
                let _ = send.send(Event::Said(start, word));
            }
            crate::win::wait_for(&handle);
            let _ = send.send(Event::Ended(start));
        });
        Ok(Agent { process, start })
    }

    fn watch(&self, mut agent: Agent, events: &Receiver<Event>, trial: &mut Option<Trial>) -> Left {
        loop {
            let event = match trial {
                Some(trial) => events.recv_timeout(trial.until.saturating_duration_since(Instant::now())),
                None => events.recv().map_err(|_| RecvTimeoutError::Disconnected),
            };
            let left = match event {
                Ok(Event::Ended(whose)) if whose == agent.start => {
                    warn!(code = agent.process.wait().ok().and_then(|status| status.code()), "the agent ended");
                    return Left::Ended;
                }
                Ok(Event::Said(whose, word)) if whose == agent.start => match word.trim() {
                    STARTED => {
                        info!("the agent answers");
                        continue;
                    }
                    CONNECTED => {
                        if trial.take().is_some() {
                            info!("the update works");
                            self.remove_old();
                        }
                        continue;
                    }
                    UPDATE => Left::Update,
                    NEW_SERVICE => Left::NewService,
                    _ => continue,
                },
                Ok(Event::Sleep) => {
                    if let Some(orders) = &mut agent.process.stdin {
                        let _ = writeln!(orders, "{SLEEP}");
                    }
                    continue;
                }
                Ok(Event::Said(..) | Event::Ended(_)) => continue,
                Err(RecvTimeoutError::Timeout) => {
                    warn!("the update never reached the media server");
                    Left::Unproven
                }
                Ok(Event::Stop) | Err(RecvTimeoutError::Disconnected) => Left::Stopped,
            };
            return if self.end(agent, events) { Left::Stopped } else { left };
        }
    }

    /// Ends the agent, by force if it has to. True: the service is to stop too.
    fn end(&self, Agent { mut process, start }: Agent, events: &Receiver<Event>) -> bool {
        drop(process.stdin.take());
        let until = Instant::now() + self.stops_within;
        let mut stop = false;
        loop {
            match events.recv_timeout(until.saturating_duration_since(Instant::now())) {
                Ok(Event::Ended(whose)) if whose == start => break,
                Ok(Event::Stop) => stop = true,
                Ok(_) => {}
                Err(_) => {
                    warn!("the agent didn't end by itself");
                    let _ = process.kill();
                    break;
                }
            }
        }
        let _ = process.wait();
        stop
    }

    /// Gives where the program before it is now.
    fn put_in_place(&self) -> Result<PathBuf> {
        let mut old = self.program.with_file_name(format!("{OLD}.exe"));
        let _ = fs::remove_file(&old);
        if old.exists() {
            // This process still runs from it.
            old = self.dated();
        }
        swap(&self.program.with_file_name(NEW), &self.program, &old).context("put the new program in place")?;
        info!("the new program is in place");
        Ok(old)
    }

    fn dated(&self) -> PathBuf {
        self.program.with_file_name(format!("{OLD}.{}.exe", crate::win::now_secs()))
    }

    fn remove_old(&self) {
        let dir = self.program.parent().and_then(|dir| fs::read_dir(dir).ok());
        for entry in dir.into_iter().flatten().flatten() {
            let name = entry.file_name().to_string_lossy().to_lowercase();
            if name.starts_with(OLD) && name.ends_with(".exe") {
                let _ = fs::remove_file(entry.path());
            }
        }
    }
}

/// Waits, unless the service is to stop.
fn stops(events: &Receiver<Event>, within: Duration) -> bool {
    let until = Instant::now() + within;
    loop {
        match events.recv_timeout(until.saturating_duration_since(Instant::now())) {
            Ok(Event::Stop) | Err(RecvTimeoutError::Disconnected) => return true,
            Err(RecvTimeoutError::Timeout) => return false,
            Ok(_) => {}
        }
    }
}

/// Windows replaces a running program in one move only if it has a second name.
fn swap(new: &Path, exe: &Path, old: &Path) -> std::io::Result<()> {
    fs::metadata(new)?;
    if fs::hard_link(exe, old).is_err() {
        fs::rename(exe, old)?;
    }
    crate::win::replace(new, exe).inspect_err(|_| {
        if !exe.exists() {
            let _ = fs::rename(old, exe);
        }
    })
}

/// The agent's side: tells the keeper.
pub fn say(word: &str) {
    let mut keeper = std::io::stdout().lock();
    let _ = writeln!(keeper, "{word}").and_then(|()| keeper.flush());
}

/// The agent's side: tells the keeper what it leaves for.
pub fn leave_for(word: &str) -> ! {
    say(word);
    std::process::exit(0);
}

/// The agent's side: does what the keeper writes, and stops when that ends.
pub fn obey(stop: watch::Sender<bool>) {
    // The keeper hears of its end by them: no process it starts may hold them open.
    crate::win::keep_to_ourselves(&std::io::stdin());
    crate::win::keep_to_ourselves(&std::io::stdout());
    say(STARTED);
    std::thread::spawn(move || {
        for word in std::io::stdin().lock().lines().map_while(std::result::Result::ok) {
            if word == SLEEP && crate::agent::tell_server(&crate::agent::sleep_message()) {
                info!("going to sleep: told the media server");
            }
        }
        let _ = stop.send(true);
        std::thread::sleep(AGENT_STOPS_WITHIN);
        std::process::exit(1);
    });
}

#[cfg(test)]
mod tests {
    use std::{os::windows::fs::OpenOptionsExt, sync::mpsc, thread::JoinHandle};

    use super::*;

    /// A script plays the agent, run by a copy of cmd.exe as the program; each start adds a line to `starts`.
    struct Stage {
        dir: PathBuf,
        send: Sender<Event>,
        kept: JoinHandle<End>,
    }

    fn copy_of(system: &str, to: &Path) {
        let root = PathBuf::from(std::env::var("SystemRoot").unwrap()).join("System32");
        fs::copy(root.join(system), to).unwrap();
    }

    /// Longer than the first one, or no telling them apart.
    fn next_version(to: &Path) {
        copy_of("cmd.exe", to);
        fs::OpenOptions::new().append(true).open(to).unwrap().write_all(b"next").unwrap();
    }

    fn stage(name: &str, script: &str, prepare: impl FnOnce(&Path)) -> Stage {
        let dir = std::env::temp_dir().join(format!("gigaplay-keeper-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        copy_of("cmd.exe", &dir.join("gigaplay-pc.exe"));
        let agent = dir.join("agent.cmd");
        fs::write(&agent, format!("@echo off\r\ncd /d %~dp0\r\necho x>>starts\r\n{script}\r\n")).unwrap();
        prepare(&dir);
        let keeper = Keeper {
            program: dir.join("gigaplay-pc.exe"),
            args: vec!["/d".into(), "/c".into(), agent.display().to_string()],
            pauses: vec![Duration::from_millis(20)],
            lasts: Duration::from_secs(60),
            tries: 25,
            proves_within: Duration::from_secs(3),
            stops_within: Duration::from_secs(1),
        };
        let (send, events) = mpsc::channel();
        let kept = std::thread::spawn({
            let send = send.clone();
            move || keeper.keep(&send, &events)
        });
        Stage { dir, send, kept }
    }

    impl Stage {
        fn starts(&self) -> usize {
            fs::read_to_string(self.dir.join("starts")).unwrap_or_default().lines().count()
        }

        fn has(&self, name: &str) -> bool {
            self.dir.join(name).exists()
        }

        fn runs_next_version(&self) -> bool {
            let cmd = PathBuf::from(std::env::var("SystemRoot").unwrap()).join(r"System32\cmd.exe");
            fs::metadata(self.dir.join("gigaplay-pc.exe")).unwrap().len() == fs::metadata(cmd).unwrap().len() + 4
        }

        fn until(&self, what: &str, holds: impl Fn(&Self) -> bool) {
            let started = Instant::now();
            while !holds(self) {
                assert!(started.elapsed() < Duration::from_secs(20), "{what}");
                std::thread::sleep(Duration::from_millis(20));
            }
        }

        fn stop(self) -> End {
            let _ = self.send.send(Event::Stop);
            let end = self.kept.join().unwrap();
            fs::remove_dir_all(&self.dir).unwrap();
            end
        }
    }

    /// Reads its orders until there are no more.
    const UNTIL_THEY_END: &str = "findstr x >nul";

    /// Asks for the update there is, if any; else goes on with `then` and waits for its orders.
    fn updates(then: &str) -> String {
        format!("if exist next.exe (move next.exe {NEW} >nul & echo {UPDATE}& exit)\r\n{then}\r\n{UNTIL_THEY_END}")
    }

    #[test]
    fn an_agent_that_ends_is_started_again() {
        let stage = stage("again", "exit 1", |_| {});
        stage.until("started again", |s| s.starts() >= 3);
        assert_eq!(stage.stop(), End::Stopped);
    }

    #[test]
    fn it_gets_its_orders_and_stops_when_they_end() {
        let stage = stage("orders", &format!("set /p line=\r\necho %line%>order\r\n{UNTIL_THEY_END}\r\necho x>last"), |_| {});
        stage.until("started", |s| s.starts() == 1);
        let _ = stage.send.send(Event::Sleep);
        stage.until("the order arrives", |s| fs::read_to_string(s.dir.join("order")).is_ok_and(|order| order.trim() == SLEEP));
        let _ = stage.send.send(Event::Stop);
        stage.until("it goes on to its end", |s| s.has("last"));
        assert_eq!((stage.starts(), stage.stop()), (1, End::Stopped));
    }

    #[test]
    fn an_agent_that_hangs_is_ended() {
        let stage = stage("hangs", "for /l %%i in (0,0,1) do cd .", |_| {});
        stage.until("started", |s| s.starts() == 1);
        assert_eq!(stage.stop(), End::Stopped);
    }

    #[test]
    fn a_service_with_new_rights_starts_anew() {
        let stage = stage("rights", &format!("echo {NEW_SERVICE}"), |_| {});
        assert_eq!(stage.kept.join().unwrap(), End::NewService);
        fs::remove_dir_all(&stage.dir).unwrap();
    }

    #[test]
    fn an_update_that_works_stays() {
        let script = updates(&format!("set /p line=\r\necho {CONNECTED}"));
        let stage = stage("update", &script, |dir| {
            next_version(&dir.join("next.exe"));
            fs::write(dir.join("other.exe"), "not ours").unwrap();
        });
        stage.until("the new one runs", |s| s.starts() == 2);
        assert!(stage.has("gigaplay-pc.old.exe"), "kept until the new one works");
        let _ = stage.send.send(Event::Sleep);
        stage.until("the old one goes", |s| !s.has("gigaplay-pc.old.exe"));
        std::thread::sleep(Duration::from_secs(4));
        assert!(stage.runs_next_version() && !stage.has(NEW) && stage.has("other.exe"));
        assert_eq!((stage.starts(), stage.stop()), (2, End::Stopped));
    }

    #[test]
    fn an_update_by_an_agent_that_hangs_goes_on() {
        let script = format!("if exist next.exe (move next.exe {NEW} >nul & echo {UPDATE}& for /l %%i in (0,0,1) do cd .)\r\n{UNTIL_THEY_END}");
        let stage = stage("stuck", &script, |dir| next_version(&dir.join("next.exe")));
        stage.until("the new one runs", |s| s.starts() == 2);
        assert!(stage.runs_next_version());
        assert_eq!(stage.stop(), End::Stopped);
    }

    #[test]
    fn an_agent_that_is_heard_late_doesnt_end_the_next_one() {
        // The ping outlives the agent that is ended by force, and holds its words open for two seconds.
        let script = format!("if exist next.exe (move next.exe {NEW} >nul & echo {UPDATE}& ping -n 3 127.0.0.1)\r\necho {CONNECTED}\r\n{UNTIL_THEY_END}");
        let stage = stage("late", &script, |dir| next_version(&dir.join("next.exe")));
        stage.until("the new one runs", |s| s.starts() == 2);
        std::thread::sleep(Duration::from_secs(3));
        assert!(stage.runs_next_version());
        assert_eq!((stage.starts(), stage.stop()), (2, End::Stopped));
    }

    #[test]
    fn an_update_that_cannot_start_is_taken_back() {
        let stage = stage("back", &updates(""), |dir| fs::write(dir.join("next.exe"), "no program").unwrap());
        stage.until("the old one runs again", |s| s.starts() == 2);
        assert!(fs::metadata(stage.dir.join("gigaplay-pc.exe")).unwrap().len() > 1000);
        assert_eq!(stage.stop(), End::Stopped);
    }

    #[test]
    fn an_update_that_never_connects_is_taken_back() {
        let stage = stage("mute", &updates(""), |dir| next_version(&dir.join("next.exe")));
        stage.until("the new one runs", |s| s.starts() == 2 && s.runs_next_version());
        stage.until("the old one runs again", |s| s.starts() == 3);
        assert!(!stage.runs_next_version());
        assert_eq!(stage.stop(), End::Stopped);
    }

    #[test]
    fn an_update_that_somebody_runs_is_taken_back_too() {
        let stage = stage("run", &updates(""), |dir| next_version(&dir.join("next.exe")));
        stage.until("the new one runs", |s| s.starts() == 2 && s.runs_next_version());
        // As the icon in the tray does.
        let mut tray = Command::new(stage.dir.join("gigaplay-pc.exe")).arg("/d").stdin(Stdio::piped()).stdout(Stdio::null()).spawn().unwrap();
        stage.until("the old one runs again", |s| s.starts() == 3);
        assert!(!stage.runs_next_version());
        assert!(tray.try_wait().unwrap().is_none(), "and so does the tray's");
        drop(tray.stdin.take());
        tray.wait().unwrap();
        assert_eq!(stage.stop(), End::Stopped);
    }

    #[test]
    fn an_update_held_for_a_moment_starts_when_it_can() {
        let mut held = None;
        let stage = stage("held", &updates(""), |dir| {
            let next = dir.join("next.exe");
            next_version(&next);
            // As an antivirus does: it may be moved (FILE_SHARE_DELETE), but not opened.
            held = Some(fs::OpenOptions::new().read(true).share_mode(4).open(next).unwrap());
        });
        stage.until("the new one is in place", |s| s.has("gigaplay-pc.old.exe") && !s.has(NEW));
        std::thread::sleep(Duration::from_millis(150));
        assert_eq!(stage.starts(), 1, "it can't start yet");
        drop(held);
        stage.until("it runs", |s| s.starts() == 2);
        assert!(stage.runs_next_version(), "and wasn't taken back");
        assert_eq!(stage.stop(), End::Stopped);
    }

    #[test]
    fn an_update_that_is_not_there_changes_nothing() {
        let stage = stage("none", &format!("echo {UPDATE}"), |_| {});
        stage.until("started again", |s| s.starts() >= 2);
        assert!(!stage.has("gigaplay-pc.old.exe"));
        assert_eq!(stage.stop(), End::Stopped);
    }

    #[test]
    fn a_running_program_is_replaced_and_goes_on() {
        let dir = std::env::temp_dir().join(format!("gigaplay-swap-{}", std::process::id()));
        fs::create_dir_all(&dir).unwrap();
        let [new, exe, old] = ["new.exe", "program.exe", "old.exe"].map(|name| dir.join(name));
        copy_of("PING.EXE", &exe);
        fs::write(&new, "the new one").unwrap();
        let mut running = Command::new(&exe).args(["-n", "30", "127.0.0.1"]).stdout(Stdio::null()).spawn().unwrap();
        swap(&new, &exe, &old).unwrap();
        assert_eq!(fs::read(&exe).unwrap(), b"the new one");
        assert!(!new.exists() && fs::metadata(&old).unwrap().len() > 1000);
        assert!(running.try_wait().unwrap().is_none(), "still running");

        assert!(swap(&new, &exe, &dir.join("older.exe")).is_err(), "no new one");
        assert_eq!(fs::read(&exe).unwrap(), b"the new one", "what is there stays");
        running.kill().unwrap();
        running.wait().unwrap();
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn a_running_program_that_is_held_open_is_replaced_too() {
        // As an antivirus does, for as long as it likes: the others may read and move it, or all (FILE_SHARE_*).
        for others_may in [4 | 1, 4 | 2 | 1] {
            let dir = std::env::temp_dir().join(format!("gigaplay-held-{}-{others_may}", std::process::id()));
            fs::create_dir_all(&dir).unwrap();
            let [new, exe, old] = ["new.exe", "program.exe", "old.exe"].map(|name| dir.join(name));
            copy_of("PING.EXE", &exe);
            fs::write(&new, "the new one").unwrap();
            let mut running = Command::new(&exe).args(["-n", "30", "127.0.0.1"]).stdout(Stdio::null()).spawn().unwrap();
            let held = fs::OpenOptions::new().read(true).share_mode(others_may).open(&exe).unwrap();
            swap(&new, &exe, &old).unwrap();
            assert_eq!(fs::read(&exe).unwrap(), b"the new one");
            assert!(!new.exists() && fs::metadata(&old).unwrap().len() > 1000);
            assert!(running.try_wait().unwrap().is_none(), "still running");
            drop(held);
            running.kill().unwrap();
            running.wait().unwrap();
            fs::remove_dir_all(&dir).unwrap();
        }
    }
}
