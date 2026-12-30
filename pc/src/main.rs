#![cfg_attr(not(test), windows_subsystem = "windows")]

mod acl;
mod agent;
mod api;
mod app;
mod art;
mod awake;
mod bridge;
mod chrome;
mod closer;
mod demand;
mod devtools;
mod driver;
mod egstore;
mod frame;
mod games;
mod install;
mod keeper;
mod keys;
mod latency;
mod loader;
mod local;
mod page;
mod pagepipe;
mod pin;
mod pinned;
mod screenpipe;
mod screens;
mod session;
mod setup;
mod showing;
mod signins;
mod silence;
mod sound;
mod state;
mod steam;
mod sunshine;
mod tray;
mod ui;
mod update;
mod usage;
mod win;
mod window;
mod winsvc;
mod xbox;

use tokio::sync::watch;
use tracing::error;

pub const VERSION: &str = env!("GIGAPLAY_VERSION");

fn main() {
    let _ = rustls::crypto::ring::default_provider().install_default();

    let args: Vec<String> = std::env::args().skip(1).collect();
    let default = if cfg!(feature = "bundle") { "install" } else { "app" };
    let cmd = args.first().map(String::as_str).unwrap_or(default);
    let quiet = args.iter().any(|a| a == "--quiet");
    let _logs = init_logs(cmd == "run");

    let result = match cmd {
        "install" => install::as_admin(&args, ui::Mode::Install),
        "uninstall-ui" => install::as_admin(&args, ui::Mode::Uninstall),
        "service" => winsvc::dispatch(),
        "agent" => {
            let (tell, stop) = watch::channel(false);
            keeper::obey(tell);
            run_agent(stop);
            Ok(())
        }
        "run" => {
            let (keep, stop) = watch::channel(false);
            run_agent(stop);
            drop(keep);
            Ok(())
        }
        "setup" => setup::run(args.iter().any(|a| a == "--fresh"), quiet),
        "app" | "code" => {
            let has = |flag: &str| args.iter().any(|a| a == flag);
            ui::run_app(cmd == "code", has("--tray"), has("--window"), has("--restarted"))
        }
        "repair" => install::as_admin(&args, ui::Mode::Repair),
        "forget-pin" => pin::forget(),
        // Sunshine runs these before and after each app: they must never fail.
        "stream-sound" => {
            sound::run();
            driver::check_in_background();
            Ok(())
        }
        "upkeep" => {
            screens::start();
            if let Err(err) = setup::migrate() {
                tracing::warn!("{err:#}");
            }
            driver::check_and_repair();
            Ok(())
        }
        "screens" => screens::run(),
        "close-games" => {
            closer::run(&args[1..]);
            Ok(())
        }
        "steam-game" => steam::launch(&args[1..]),
        "open-app" => chrome::open(&args[1..]),
        "sign-ins" => signins::diagnose(),
        "close-app" => {
            chrome::close();
            Ok(())
        }
        "uninstall" => install::uninstall(&ui::Progress::headless()),
        "version" => {
            println!("{VERSION}");
            Ok(())
        }
        other => Err(anyhow::anyhow!("unknown command: {other}")),
    };

    if let Err(err) = result {
        fail(cmd, quiet, err);
    }
}

fn fail(cmd: &str, quiet: bool, err: anyhow::Error) -> ! {
    error!("{cmd} failed: {err:#}");
    eprintln!("{err:#}");
    if !quiet && matches!(cmd, "setup" | "app" | "code" | "repair" | "install" | "uninstall-ui" | "sign-ins" | "forget-pin") {
        ui::message("Gigaplay for PC", &format!("Something went wrong.\n\n{err:#}"));
    }
    std::process::exit(1);
}

pub fn run_agent(stop: watch::Receiver<bool>) {
    let runtime = tokio::runtime::Builder::new_multi_thread().enable_all().build().expect("tokio runtime");
    runtime.block_on(agent::run(stop));
}

fn init_logs(stdout: bool) -> Option<tracing_appender::non_blocking::WorkerGuard> {
    use tracing_subscriber::{EnvFilter, fmt, prelude::*};

    let filter = EnvFilter::try_from_env("GIGAPLAY_LOG").unwrap_or_else(|_| EnvFilter::new("info"));
    let dir = install::logs_dir();
    let appender = state::make_dir(&dir).ok().and_then(|()| {
        tracing_appender::rolling::Builder::new()
            .rotation(tracing_appender::rolling::Rotation::DAILY)
            .filename_prefix("gigaplay-pc")
            .filename_suffix("log")
            .max_log_files(7)
            .build(&dir)
            .ok()
    });
    let (file_layer, guard) = match appender {
        Some(appender) => {
            let (writer, guard) = tracing_appender::non_blocking(appender);
            (Some(fmt::layer().with_writer(writer).with_ansi(false)), Some(guard))
        }
        None => (None, None),
    };
    let stdout_layer = stdout.then(|| fmt::layer().with_writer(std::io::stdout));

    let _ = tracing_subscriber::registry().with(filter).with(file_layer).with(stdout_layer).try_init();
    guard
}
