//! macOS: launchd daemons in the `system` domain through `launchctl`.
//!
//! `stop` is `bootout`: a `KeepAlive` job that is merely killed comes
//! back. The plist stays, so the daemon loads again at the next boot.

use std::path::PathBuf;
use std::thread;
use std::time::{Duration, Instant};

use super::command::{Output, Tool};
use super::parse;
use crate::service::{ServiceControlError, ServiceState, ServiceStatus};

const LAUNCHCTL: Tool = Tool("launchctl");

/// Where system daemons are installed.
const DAEMON_DIR: &str = "/Library/LaunchDaemons";

fn plist_path(name: &str) -> PathBuf {
    PathBuf::from(DAEMON_DIR).join(format!("{name}.plist"))
}

fn target(name: &str) -> String {
    format!("system/{name}")
}

/// `launchctl print`, `None` when the job is not loaded.
fn print(name: &str) -> Result<Option<String>, ServiceControlError> {
    let output = LAUNCHCTL.output(&["print", &target(name)])?;
    Ok(output.success().then_some(output.stdout))
}

/// Run `launchctl` and require success; launchd answers "Operation not
/// permitted" to a caller it does not let into the system domain.
fn launchctl(args: &[&str]) -> Result<Output, ServiceControlError> {
    let output = LAUNCHCTL.output(args)?;
    if output.success() {
        Ok(output)
    } else if output.stderr.contains("not permitted") {
        Err(ServiceControlError::AccessDenied)
    } else {
        Err(LAUNCHCTL.failure(args, &output))
    }
}

pub(super) fn status(name: &str) -> Result<ServiceStatus, ServiceControlError> {
    match print(name)? {
        Some(text) => Ok(parse::launchctl_print(&text)),
        None if plist_path(name).exists() => Ok(ServiceStatus {
            state: ServiceState::Stopped,
            pid: None,
        }),
        None => Ok(ServiceStatus::NOT_INSTALLED),
    }
}

pub(super) fn start(name: &str) -> Result<(), ServiceControlError> {
    if print(name)?.is_none() {
        let path = plist_path(name);
        if !path.exists() {
            return Err(ServiceControlError::NotInstalled(name.to_owned()));
        }
        let path = path.to_string_lossy();
        launchctl(&["bootstrap", "system", &path])?;
    }
    launchctl(&["kickstart", &target(name)]).map(drop)
}

/// Unload the job and wait until launchd forgot it: `bootout` can return
/// while the job is still being removed, and a `bootstrap` right after
/// then fails with an I/O error.
pub(super) fn stop(name: &str) -> Result<(), ServiceControlError> {
    const POLL: Duration = Duration::from_millis(100);
    const GIVE_UP: Duration = Duration::from_secs(10);
    if print(name)?.is_none() {
        return if plist_path(name).exists() {
            Ok(())
        } else {
            Err(ServiceControlError::NotInstalled(name.to_owned()))
        };
    }
    launchctl(&["bootout", &target(name)])?;
    let started = Instant::now();
    while print(name)?.is_some() {
        if started.elapsed() >= GIVE_UP {
            tracing::warn!(target: "istmo.service_control", label = name, "launchd still lists the job after bootout");
            break;
        }
        thread::sleep(POLL);
    }
    Ok(())
}
