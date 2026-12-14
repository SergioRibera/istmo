//! State of a system service, and starting or stopping it where the
//! system's policy lets the caller.
//!
//! For an app watching its own daemon (a VPN client and its privileged
//! service). Installing and removing services is the installer's job and
//! is not offered here.
//!
//! | Platform | Backend | Name |
//! |---|---|---|
//! | Linux | `systemctl --no-ask-password` | the unit (`.service` appended when missing) |
//! | macOS | `launchctl` in the `system` domain | the launchd label |
//! | Windows | Service Control Manager | the service name |
//!
//! Desktop apps register [`DesktopSystemServices`]; mobile and web
//! register [`UnavailableSystemServices`], which reports
//! [`SystemServiceError::Unsupported`].
//!
//! ```rust,ignore
//! runtime.register_host(SystemServicesHost::new(DesktopSystemServices));
//! let services = SystemServicesClient::from_runtime(&runtime)?;
//! let status = services.status("acequia-service".to_owned()).await?;
//! ```

use istmo_macros::{message, plugin};

#[cfg(any(target_os = "linux", target_os = "macos", target_os = "windows"))]
mod desktop;
#[cfg(any(target_os = "linux", target_os = "macos"))]
mod parse;

#[cfg(any(target_os = "linux", target_os = "macos", target_os = "windows"))]
pub use desktop::DesktopSystemServices;

/// Wire identifier for the system-services plugin.
pub const SYSTEM_SERVICES_PLUGIN_ID: &str = "istmo.system_services";

/// Where a system service is in its life cycle.
#[message(wincode = "::wincode")]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum SystemServiceState {
    /// No service of this name.
    NotInstalled,
    /// Installed and not running.
    Stopped,
    /// Starting (systemd `activating`, Windows `START_PENDING`).
    Starting,
    /// Running (for systemd `Type=notify`, also ready).
    Running,
    /// Stopping (systemd `deactivating`, Windows `STOP_PENDING`).
    Stopping,
    /// Not running after a failure: a crash, a non-zero exit or a failed
    /// start.
    Failed,
}

/// The state of a system service and its main process.
#[message(wincode = "::wincode")]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct SystemServiceStatus {
    /// Life-cycle state.
    pub state: SystemServiceState,
    /// Main process id while it runs.
    pub pid: Option<u32>,
}

impl SystemServiceStatus {
    /// No service of that name.
    pub const NOT_INSTALLED: Self = Self {
        state: SystemServiceState::NotInstalled,
        pid: None,
    };
}

/// Why a system-services call failed.
#[message(wincode = "::wincode")]
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SystemServiceError {
    /// Not a service name: 1 to 256 ASCII letters, digits, `.`, `-`, `_`
    /// and `@`, starting with a letter or digit.
    InvalidName(String),
    /// No service of this name is installed.
    NotInstalled(String),
    /// The system's policy does not let this process do it (polkit,
    /// launchd's system domain, the service's security descriptor).
    AccessDenied,
    /// No service manager this backend knows (no systemd as PID 1, or a
    /// mobile or web target).
    Unsupported,
    /// The service manager failed otherwise.
    Platform(String),
}

impl core::fmt::Display for SystemServiceError {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        match self {
            Self::InvalidName(name) => write!(f, "invalid service name `{name}`"),
            Self::NotInstalled(name) => write!(f, "service `{name}` is not installed"),
            Self::AccessDenied => f.write_str("not allowed to control the service"),
            Self::Unsupported => f.write_str("no supported service manager"),
            Self::Platform(msg) => write!(f, "service manager error: {msg}"),
        }
    }
}

impl std::error::Error for SystemServiceError {}

/// Query, start and stop system services by name.
#[plugin(name = "istmo.system_services", crate = "::istmo_core")]
pub trait SystemServices {
    /// The state of service `name`; [`SystemServiceState::NotInstalled`]
    /// when there is none. Needs no privileges.
    #[istmo_macros::blocking]
    async fn status(&self, name: String) -> Result<SystemServiceStatus, SystemServiceError>;

    /// Ask the service manager to start service `name`. systemd waits
    /// until it is up; launchd and Windows return once the start was
    /// requested.
    #[istmo_macros::blocking]
    async fn start(&self, name: String) -> Result<(), SystemServiceError>;

    /// Ask the service manager to stop service `name`. It stays installed
    /// and starts again at the next boot when it is enabled.
    #[istmo_macros::blocking]
    async fn stop(&self, name: String) -> Result<(), SystemServiceError>;
}

/// Host for targets without system services (Android, iOS, web): every
/// call fails with [`SystemServiceError::Unsupported`].
#[derive(Debug, Clone, Copy, Default)]
pub struct UnavailableSystemServices;

impl SystemServices for UnavailableSystemServices {
    async fn status(&self, _name: String) -> Result<SystemServiceStatus, SystemServiceError> {
        Err(SystemServiceError::Unsupported)
    }

    async fn start(&self, _name: String) -> Result<(), SystemServiceError> {
        Err(SystemServiceError::Unsupported)
    }

    async fn stop(&self, _name: String) -> Result<(), SystemServiceError> {
        Err(SystemServiceError::Unsupported)
    }
}

/// Refuse names a service manager would read as something else (a path,
/// an option, a second argument).
#[cfg_attr(
    not(any(target_os = "linux", target_os = "macos", target_os = "windows")),
    expect(dead_code, reason = "only desktop backends take names")
)]
fn check_name(name: &str) -> Result<(), SystemServiceError> {
    const MAX_LEN: usize = 256;
    let valid = name.len() <= MAX_LEN
        && name
            .chars()
            .next()
            .is_some_and(|first| first.is_ascii_alphanumeric())
        && name
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '-' | '_' | '@'));
    if valid {
        Ok(())
    } else {
        Err(SystemServiceError::InvalidName(name.to_owned()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names() {
        for ok in [
            "acequia-service",
            "dev.acequia.coordinator",
            "getty@tty1.service",
            "A_1",
        ] {
            assert_eq!(check_name(ok), Ok(()));
        }
        for bad in ["", ".hidden", "-x", "a b", "a/b", "a\\b", "ñ", "--now"] {
            assert!(check_name(bad).is_err(), "{bad:?}");
        }
        assert!(check_name(&"a".repeat(257)).is_err());
    }
}
