use std::fs;

use anyhow::{Context, Result, ensure};
use tracing::info;

use crate::{
    acl, api, awake, install,
    local::{self, Ask},
    state::{self, Link, State},
    sunshine,
    ui::{self, Progress},
    winsvc,
};

const READ_RUN: &str = "0x1200a9";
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
    let local_service = state::local_service_kept();

    let mut state = State::load_or_new()?;
    if state.unique_id.is_none() {
        state.unique_id = Some(state::random_hex(8));
    }

    progress.start(0);
    sunshine::stop_service().ok();
    sunshine::write_config(fresh)?;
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
        sunshine::wait_ready(&state, 90).await.context("Sunshine didn't start")?;
        if !sunshine::is_paired(&state).await {
            // `pair` would pin the old certificate while `pairing` still holds it.
            state.pairing = None;
            state.pairing = Some(sunshine::pair(&state).await?);
            state.save()?;
        }
        if state.device_id.is_none() || state.code_key.is_none() {
            let new = state.device_id.is_none();
            let registered = api::register(&state).await?;
            state.device_id = Some(registered.id);
            state.device_key = Some(registered.key);
            state.code_key = Some(registered.code_key);
            state.save()?;
            if new && let Err(err) = awake::on_from_the_start() {
                tracing::warn!("keep awake stays off: {err}");
            }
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

fn secure_program_dir(sid: &str, local_service: bool) -> Result<()> {
    let own = [install::logs_dir(), state::data_dir()];
    for dir in &own {
        state::make_dir(dir)?;
        acl::secure_tree(dir, &state::private_aces(Some(sid), local_service), &[])?;
    }
    let aces = format!("(A;OICI;FA;;;SY)(A;OICI;FA;;;BA)(A;OICI;{READ_RUN};;;BU)(A;OICI;{READ_RUN};;;OW){}", state::service_aces(Some(sid), local_service));
    acl::secure_tree(&install::install_dir(), &aces, &own)
}

/// The program folder goes last: `state::local_service_kept` reads from it whether this is done.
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

pub fn restart_for_own_sid() -> bool {
    if winsvc::runs_with_own_sid() {
        return false;
    }
    let restarted = state::data_dir().join(RESTARTED);
    let due = !restarted.exists() && winsvc::has_own_sid();
    due && fs::write(&restarted, b"").is_ok()
}
