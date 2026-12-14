use std::fs;

use anyhow::{Result, ensure};
use tracing::info;

use crate::{
    acl, api, install,
    local::{self, Ask},
    state::{self, Link, State},
    sunshine,
    ui::{self, Progress},
    winsvc,
};

const READ_RUN: &str = "0x1200a9";
/// The service restarted once to run with its SID.
const RESTARTED: &str = "sid-restart";

pub fn run(fresh: bool, quiet: bool) -> Result<()> {
    set_up(fresh, &Progress::headless())?;
    if !quiet {
        ui::run_or_plain(ui::Mode::Code)?;
    }
    Ok(())
}

pub fn repair(progress: &Progress) -> Result<()> {
    progress.steps(&["Sunshine", "Linking this PC", "Gigaplay’s service", "Controller driver"]);
    set_up(false, progress)?;
    progress.start(3);
    crate::driver::check_and_repair();
    progress.done(3);
    Ok(())
}

fn set_up(fresh: bool, progress: &Progress) -> Result<()> {
    info!(fresh, "setup started");
    ensure!(install::install_dir().join(install::EXE).exists(), "Gigaplay for PC isn't installed. Run Gigaplay Setup.");
    ensure!(sunshine::installed(), "Sunshine isn't installed. Run Gigaplay Setup again.");
    winsvc::configure()?;
    let sid = winsvc::sid()?;
    // LocalService keeps the rights an earlier version gave it until `migrate` hands them over.
    let local_service = state::local_service_kept();

    let mut state = State::load()?;
    if state.unique_id.is_none() {
        state.unique_id = Some(state::random_hex(8));
    }

    progress.start(0);
    sunshine::stop_service().ok();
    sunshine::write_config(fresh)?;
    // A login of ours where Sunshine has none, or has ours from an install that was removed with
    // its password. Someone else's login is left alone.
    if state.sunshine_user.is_none() && (fresh || !sunshine::has_credentials() || sunshine::login_is_ours()) {
        let user = "gigaplay".to_string();
        let pass = state::random_text(32);
        sunshine::set_credentials(&user, &pass)?;
        state.sunshine_user = Some(user);
        state.sunshine_pass = Some(pass);
    }
    state.save()?;
    secure_program_dir(&sid, local_service)?;
    sunshine::set_on_demand(&sid)?;
    if let Err(err) = sunshine::restart_on_failure() {
        tracing::warn!("{err:#}");
    }
    sunshine::start_service()?;
    progress.done(0);

    progress.start(1);
    let runtime = tokio::runtime::Builder::new_multi_thread().enable_all().build()?;
    runtime.block_on(async {
        sunshine::wait_ready(&state, 90).await?;
        if !sunshine::is_paired(&state).await {
            // So pairing pins the certificate in Sunshine's file, not the stale one.
            state.pairing = None;
            state.pairing = Some(sunshine::pair(&state).await?);
            state.save()?;
        }
        if state.device_id.is_none() || state.code_key.is_none() {
            let registered = api::register(&state).await?;
            state.device_id = Some(registered.id);
            state.device_key = Some(registered.key);
            state.code_key = Some(registered.code_key);
            state.save()?;
        }
        Ok::<_, anyhow::Error>(())
    })?;
    progress.done(1);

    progress.start(2);
    let link = Link { server: state.server(), device_id: state.device_id.clone().unwrap_or_default(), code_key: state.code_key.clone().unwrap_or_default() };
    link.save()?;
    winsvc::restart()?;
    sunshine::hand_over(&sid, local_service)?;
    let _ = fs::remove_file(state::data_dir().join(RESTARTED));
    progress.done(2);
    info!("setup finished");
    Ok(())
}

/// The program folder and everything in it are reset in place (`acl::secure_tree`), as only
/// administrators may write in Program Files: SYSTEM and Administrators everything, everyone (owners
/// too, so a file LocalService wrote for an earlier version stops being its) read and run, and the
/// service's entries (`state::service_aces`), LocalService's too while `local_service`: they may
/// replace the program (updates) but not move the folder. Nothing comes from Program Files, whose
/// CREATOR OWNER entry gave LocalService full control of each update it wrote. The logs and data
/// folders in it are made ours first (`state::make_dir`) and keep their own lists
/// (`state::private_aces`). Whether the hand-over is done is read from the program folder's own
/// list and the program's (`state::local_service_kept`).
fn secure_program_dir(sid: &str, local_service: bool) -> Result<()> {
    let own = [install::logs_dir(), state::data_dir()];
    for dir in &own {
        state::make_dir(dir)?;
        acl::secure_tree(dir, &state::private_aces(Some(sid), local_service), &[])?;
    }
    let aces = format!("(A;OICI;FA;;;SY)(A;OICI;FA;;;BA)(A;OICI;{READ_RUN};;;BU)(A;OICI;{READ_RUN};;;OW){}", state::service_aces(Some(sid), local_service));
    acl::secure_tree(&install::install_dir(), &aces, &own)
}

/// For a PC set up by an earlier version, before each app. First the service gets its own SID,
/// with LocalService keeping its rights in the program, logs and data folders and on Sunshine's
/// service. Once the service says it runs with that SID, those rights go, the program folder's
/// last: while it still grants them, the hand-over isn't done, so one that stops partway is done
/// again.
pub fn migrate() -> Result<()> {
    if !winsvc::has_own_sid() {
        // A service's SID resolves before it is given one.
        let sid = winsvc::sid()?;
        secure_program_dir(&sid, true)?;
        sunshine::hand_over(&sid, true)?;
        winsvc::give_own_sid()?;
        info!("the service has a SID of its own from its next start");
    } else if state::local_service_kept() && local::ask(Ask::Status).is_ok_and(|status| status.own_sid) {
        let sid = winsvc::sid()?;
        sunshine::hand_over(&sid, false)?;
        secure_program_dir(&sid, false)?;
        let _ = fs::remove_file(state::data_dir().join(RESTARTED));
        info!("LocalService's rights handed over to the service's own SID");
    }
    Ok(())
}

/// In the service, once idle: whether to exit so Windows restarts it with the SID `migrate` gave
/// it. Once only, so a SID that still doesn't come can't make it restart at every pause.
pub fn restart_for_own_sid() -> bool {
    if winsvc::runs_with_own_sid() {
        return false;
    }
    let restarted = state::data_dir().join(RESTARTED);
    let due = !restarted.exists() && winsvc::has_own_sid();
    due && fs::write(&restarted, b"").is_ok()
}
