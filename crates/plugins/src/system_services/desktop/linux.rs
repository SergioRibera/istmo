//! Linux: systemd system units through `systemctl`.

use std::path::Path;

use super::command::{Output, Tool};
use crate::system_services::parse;
use crate::system_services::{SystemServiceError, SystemServiceState, SystemServiceStatus};

const SYSTEMCTL: Tool = Tool("systemctl");

/// `name` as a unit name.
fn unit(name: &str) -> String {
    if Path::new(name)
        .extension()
        .is_some_and(|ext| ext == "service")
    {
        name.to_owned()
    } else {
        format!("{name}.service")
    }
}

/// systemd is PID 1 (`sd_booted`).
fn require_systemd() -> Result<(), SystemServiceError> {
    if Path::new("/run/systemd/system").is_dir() {
        Ok(())
    } else {
        Err(SystemServiceError::Unsupported)
    }
}

/// `systemctl` with no polkit prompt: a refusal becomes
/// [`SystemServiceError::AccessDenied`] instead of a password dialog.
fn systemctl(args: &[&str]) -> Result<Output, SystemServiceError> {
    let mut full = vec!["--no-ask-password"];
    full.extend_from_slice(args);
    let output = SYSTEMCTL.output(&full)?;
    if output.success() {
        Ok(output)
    } else if refused(&output.stderr) {
        Err(SystemServiceError::AccessDenied)
    } else {
        Err(SYSTEMCTL.failure(&full, &output))
    }
}

/// polkit's and the bus's refusals.
fn refused(stderr: &str) -> bool {
    let stderr = stderr.to_ascii_lowercase();
    stderr.contains("access denied")
        || stderr.contains("interactive authentication required")
        || stderr.contains("permission denied")
}

fn require_installed(name: &str) -> Result<(), SystemServiceError> {
    if status(name)?.state == SystemServiceState::NotInstalled {
        Err(SystemServiceError::NotInstalled(name.to_owned()))
    } else {
        Ok(())
    }
}

pub(super) fn status(name: &str) -> Result<SystemServiceStatus, SystemServiceError> {
    require_systemd()?;
    let args = [
        "show",
        "--property=LoadState,ActiveState,MainPID",
        &unit(name),
    ];
    let output = SYSTEMCTL.output(&args)?;
    if !output.success() {
        return Err(SYSTEMCTL.failure(&args, &output));
    }
    Ok(parse::systemctl_show(&output.stdout))
}

pub(super) fn start(name: &str) -> Result<(), SystemServiceError> {
    require_installed(name)?;
    systemctl(&["start", &unit(name)]).map(drop)
}

pub(super) fn stop(name: &str) -> Result<(), SystemServiceError> {
    require_installed(name)?;
    systemctl(&["stop", &unit(name)]).map(drop)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn units() {
        assert_eq!(unit("acequia-service"), "acequia-service.service");
        assert_eq!(unit("getty@tty1.service"), "getty@tty1.service");
        assert_eq!(unit("dev.acequia.service"), "dev.acequia.service");
    }

    #[test]
    fn refusals() {
        assert!(refused(
            "Failed to start x.service: Access denied\nSee system logs and 'systemctl status x.service' for details."
        ));
        assert!(refused(
            "Failed to stop x.service: Interactive authentication required."
        ));
        assert!(!refused(
            "Failed to start x.service: Unit x.service not found."
        ));
    }

    #[test]
    fn status_of_a_missing_unit() {
        // Reads only; skipped where systemd is not PID 1.
        if require_systemd().is_err() {
            return;
        }
        let name = "istmo-system-services-test-missing";
        assert_eq!(status(name).unwrap(), SystemServiceStatus::NOT_INSTALLED);
        assert_eq!(
            start(name),
            Err(SystemServiceError::NotInstalled(name.to_owned()))
        );
    }
}
