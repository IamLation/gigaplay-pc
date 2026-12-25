use std::{
    ffi::{OsStr, OsString},
    time::{Duration, Instant},
};

use anyhow::{Context, Result, bail};
use tracing::{error, info, warn};
use windows_service::{
    define_windows_service,
    service::{
        PowerEventParam, ServiceAccess, ServiceAction, ServiceActionType, ServiceControl, ServiceControlAccept, ServiceErrorControl, ServiceExitCode,
        ServiceFailureActions, ServiceFailureResetPeriod, ServiceInfo, ServiceSidType, ServiceStartType, ServiceState, ServiceStatus, ServiceType,
    },
    service_control_handler::{self, ServiceControlHandlerResult},
    service_dispatcher,
    service_manager::{ServiceManager, ServiceManagerAccess},
};

use crate::keeper::{End, Event, Keeper};

pub const NAME: &str = "GigaplayPC";
const DISPLAY_NAME: &str = "Gigaplay for PC";
const DESCRIPTION: &str = "Lets Gigaplay in your car play games from this PC.";
const STARTS_WITHIN: Duration = Duration::from_secs(20);

define_windows_service!(ffi_service_main, service_main);

pub fn dispatch() -> Result<()> {
    service_dispatcher::start(NAME, ffi_service_main).context("start the service dispatcher")
}

fn service_main(_arguments: Vec<OsString>) {
    if let Err(err) = run_service() {
        error!("service: {err:#}");
    }
}

fn run_service() -> Result<()> {
    let (send, events) = std::sync::mpsc::channel();
    let tell = send.clone();
    let handler = move |control: ServiceControl| match control {
        ServiceControl::Stop | ServiceControl::Shutdown => {
            let _ = tell.send(Event::Stop);
            ServiceControlHandlerResult::NoError
        }
        ServiceControl::Interrogate => ServiceControlHandlerResult::NoError,
        ServiceControl::PowerEvent(PowerEventParam::Suspend) => {
            // Windows waits for this answer: time for the agent to tell the media server.
            let _ = tell.send(Event::Sleep);
            std::thread::sleep(Duration::from_millis(500));
            ServiceControlHandlerResult::NoError
        }
        ServiceControl::PowerEvent(_) => ServiceControlHandlerResult::NoError,
        _ => ServiceControlHandlerResult::NotImplemented,
    };
    let status = service_control_handler::register(NAME, handler)?;
    let report = |state: ServiceState, accept: ServiceControlAccept| {
        status.set_service_status(ServiceStatus {
            service_type: ServiceType::OWN_PROCESS,
            current_state: state,
            controls_accepted: accept,
            exit_code: ServiceExitCode::Win32(0),
            checkpoint: 0,
            wait_hint: Duration::default(),
            process_id: None,
        })
    };

    report(ServiceState::Running, ServiceControlAccept::STOP | ServiceControlAccept::SHUTDOWN | ServiceControlAccept::POWER_EVENT)?;
    let program = crate::app::installed_program().context("where the program is")?;
    if Keeper::new(program).keep(&send, &events) == End::NewService {
        info!("starting anew with the service's own SID");
        // Windows starts a service again that ends without a word.
        std::process::exit(1);
    }
    report(ServiceState::Stopped, ServiceControlAccept::empty())?;
    Ok(())
}

pub fn sid() -> Result<String> {
    crate::acl::sid_of(&format!(r"NT SERVICE\{NAME}"))
}

pub fn sid_type() -> Option<ServiceSidType> {
    let manager = ServiceManager::local_computer(None::<&str>, ServiceManagerAccess::CONNECT).ok()?;
    manager.open_service(NAME, ServiceAccess::QUERY_CONFIG).and_then(|service| service.get_config_service_sid_info()).ok()
}

pub fn has_own_sid() -> bool {
    sid_type() == Some(ServiceSidType::Unrestricted)
}

pub fn give_own_sid() -> Result<()> {
    let manager = ServiceManager::local_computer(None::<&str>, ServiceManagerAccess::CONNECT)?;
    let service = manager.open_service(NAME, ServiceAccess::CHANGE_CONFIG)?;
    service.set_config_service_sid_info(ServiceSidType::Unrestricted).context("give the service a SID of its own")?;
    Ok(())
}

pub fn runs_with_own_sid() -> bool {
    static RUNS: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *RUNS.get_or_init(|| sid().is_ok_and(|sid| crate::acl::runs_as(&sid)))
}

pub fn configure() -> Result<()> {
    let exe = crate::install::install_dir().join(crate::install::EXE);
    let manager = ServiceManager::local_computer(None::<&str>, ServiceManagerAccess::CONNECT | ServiceManagerAccess::CREATE_SERVICE)?;
    let info = ServiceInfo {
        name: OsString::from(NAME),
        display_name: OsString::from(DISPLAY_NAME),
        service_type: ServiceType::OWN_PROCESS,
        start_type: ServiceStartType::AutoStart,
        error_control: ServiceErrorControl::Normal,
        executable_path: exe,
        launch_arguments: vec![OsString::from("service")],
        dependencies: vec![],
        account_name: Some(OsString::from(r"NT AUTHORITY\LocalService")),
        account_password: None,
    };
    // Restart failure actions need START on the handle too.
    let access = ServiceAccess::CHANGE_CONFIG | ServiceAccess::START;
    let service = match manager.open_service(NAME, access) {
        Ok(service) => {
            service.change_config(&info).context("update the service")?;
            service
        }
        Err(_) => manager.create_service(&info, access).context("create the service")?,
    };
    service.set_description(DESCRIPTION)?;
    let restart = |secs| ServiceAction { action_type: ServiceActionType::Restart, delay: Duration::from_secs(secs) };
    service.update_failure_actions(ServiceFailureActions {
        reset_period: ServiceFailureResetPeriod::After(Duration::from_secs(24 * 60 * 60)),
        reboot_msg: None,
        command: None,
        actions: Some(vec![restart(3), restart(10), restart(30)]),
    })?;
    service.set_failure_actions_on_non_crash_failures(true)?;
    service.set_config_service_sid_info(ServiceSidType::Unrestricted)?;
    Ok(())
}

pub fn restart() -> Result<()> {
    let manager = ServiceManager::local_computer(None::<&str>, ServiceManagerAccess::CONNECT)?;
    let service = manager.open_service(NAME, ServiceAccess::QUERY_STATUS | ServiceAccess::START | ServiceAccess::STOP)?;
    stop(&service)?;
    // An antivirus can hold, or take away for a moment, a program it has never seen.
    let since = Instant::now();
    while let Err(err) = service.start::<&OsStr>(&[]) {
        if since.elapsed() >= STARTS_WITHIN {
            return Err(err).context("Windows couldn't start Gigaplay. If you have an antivirus, allow Gigaplay there, then try again");
        }
        warn!("the service doesn't start yet: {err}");
        std::thread::sleep(Duration::from_secs(1));
    }
    info!("service started");
    Ok(())
}

#[cfg(feature = "bundle")]
pub fn stop_if_running() {
    let Ok(manager) = ServiceManager::local_computer(None::<&str>, ServiceManagerAccess::CONNECT) else { return };
    if let Ok(service) = manager.open_service(NAME, ServiceAccess::QUERY_STATUS | ServiceAccess::STOP)
        && let Err(err) = stop(&service)
    {
        warn!("{err:#}");
    }
}

pub fn uninstall() -> Result<()> {
    let manager = ServiceManager::local_computer(None::<&str>, ServiceManagerAccess::CONNECT)?;
    let Ok(service) = manager.open_service(NAME, ServiceAccess::QUERY_STATUS | ServiceAccess::STOP | ServiceAccess::DELETE) else {
        return Ok(());
    };
    stop(&service)?;
    service.delete().context("remove the service")?;
    info!("service removed");
    Ok(())
}

pub fn state_of(name: &str) -> String {
    let Ok(manager) = ServiceManager::local_computer(None::<&str>, ServiceManagerAccess::CONNECT) else {
        return "unknown".into();
    };
    match manager.open_service(name, ServiceAccess::QUERY_STATUS) {
        Ok(service) => match service.query_status() {
            Ok(status) => match status.current_state {
                ServiceState::Running => "running".into(),
                ServiceState::Stopped => "stopped".into(),
                other => format!("{other:?}").to_lowercase(),
            },
            Err(_) => "unknown".into(),
        },
        Err(windows_service::Error::Winapi(err)) if err.raw_os_error() == Some(1060) => "missing".into(), // ERROR_SERVICE_DOES_NOT_EXIST
        Err(_) => "unknown".into(),
    }
}

fn stop(service: &windows_service::service::Service) -> Result<()> {
    if service.query_status()?.current_state == ServiceState::Stopped {
        return Ok(());
    }
    let _ = service.stop();
    let deadline = Instant::now() + Duration::from_secs(30);
    while Instant::now() < deadline {
        if service.query_status()?.current_state == ServiceState::Stopped {
            return Ok(());
        }
        std::thread::sleep(Duration::from_millis(250));
    }
    bail!("Gigaplay's service didn't stop")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn services_are_read() {
        assert_eq!(state_of("EventLog"), "running");
        assert_eq!(state_of("GigaplayNoSuchDriver"), "missing");
    }
}
