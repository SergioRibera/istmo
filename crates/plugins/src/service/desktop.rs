//! `istmo.service_control` on desktop: services by name through the
//! system's service manager, and the self-oriented calls of the service a
//! [`ServiceHost`](super::ServiceHost) runs in this process.
//!
//! | Platform | Backend | Name |
//! |---|---|---|
//! | Linux | `systemctl --no-ask-password` | the unit (`.service` appended when missing) |
//! | macOS | `launchctl` in the `system` domain | the launchd label |
//! | Windows | Service Control Manager | the service name |
//!
//! Every runtime of a desktop process gets [`DesktopServiceControl`]
//! without registering anything: a static initializer hands
//! [`DesktopServiceControl::install`] to istmo-core, which runs it on each
//! new runtime. A `ServiceHost` replaces it with one that also knows the
//! hosted service.

use std::sync::Arc;

use istmo_core::Runtime;

use super::host::HostLink;
use super::{
    NotificationSpec, SERVICE_CONTROL_PLUGIN_ID, ServiceControl, ServiceControlError,
    ServiceControlHost, ServiceStatus, WakelockToken,
};

#[cfg(unix)]
mod command;
#[cfg(target_os = "linux")]
mod linux;
#[cfg(target_os = "linux")]
use linux as platform;
#[cfg(target_os = "macos")]
mod macos;
#[cfg(target_os = "macos")]
use macos as platform;
#[cfg(unix)]
mod parse;
#[cfg(target_os = "windows")]
mod windows;
#[cfg(target_os = "windows")]
use windows as platform;

/// [`ServiceControl`] for Linux (systemd), macOS (launchd) and Windows
/// (the Service Control Manager).
///
/// - [`status`](ServiceControl::status), [`start`](ServiceControl::start)
///   and [`stop`](ServiceControl::stop) reach any system service by name,
///   as far as the system's policy lets this process: a refusal is
///   [`ServiceControlError::AccessDenied`], never a password prompt.
/// - The self-oriented calls answer for the service a `ServiceHost` runs
///   in this process: `stop_self` stops the host, foreground notification
///   calls succeed and do nothing, wake locks fail with
///   [`ServiceControlError::Platform`]. Any other service id, or no
///   hosted service, is [`ServiceControlError::UnknownService`].
///
/// Registered on every runtime of a desktop process; register it by hand
/// only to put it back after replacing it.
#[derive(Debug, Clone, Default)]
pub struct DesktopServiceControl {
    hosted: Option<Arc<HostLink>>,
}

impl DesktopServiceControl {
    /// Declare `istmo.service_control` on `runtime` and register the
    /// by-name backend as its host.
    pub fn install(runtime: &Arc<Runtime>) {
        runtime.declare_plugin(SERVICE_CONTROL_PLUGIN_ID);
        runtime.register_host(ServiceControlHost::new(Self::default()));
    }

    /// The by-name backend plus the self-oriented calls of the service
    /// behind `link`.
    pub(super) const fn hosting(link: Arc<HostLink>) -> Self {
        Self { hosted: Some(link) }
    }

    /// The host link of `service_id`, when this process hosts it.
    fn hosted(&self, service_id: &str) -> Result<&HostLink, ServiceControlError> {
        self.hosted
            .as_deref()
            .filter(|link| link.service_id() == service_id)
            .ok_or_else(|| ServiceControlError::UnknownService(service_id.to_owned()))
    }
}

/// Runs before `main` in every desktop binary linking this crate.
extern "C" fn register_default_host() {
    istmo_core::__private::register_default_hosts(DesktopServiceControl::install);
}

// The loader (`.init_array`, `__mod_init_func`) or the C runtime
// (`.CRT$XCU`) calls each pointer in these sections once before `main`;
// the function only pushes onto a mutex-guarded list.
#[used]
#[cfg_attr(target_os = "linux", unsafe(link_section = ".init_array"))]
#[cfg_attr(target_os = "macos", unsafe(link_section = "__DATA,__mod_init_func"))]
#[cfg_attr(target_os = "windows", unsafe(link_section = ".CRT$XCU"))]
static REGISTER_DEFAULT_HOST: extern "C" fn() = register_default_host;

impl ServiceControl for DesktopServiceControl {
    async fn start_foreground(
        &self,
        service_id: String,
        _spec: NotificationSpec,
    ) -> Result<(), ServiceControlError> {
        self.hosted(&service_id).map(drop)
    }

    async fn update_notification(
        &self,
        service_id: String,
        _spec: NotificationSpec,
    ) -> Result<(), ServiceControlError> {
        self.hosted(&service_id).map(drop)
    }

    async fn stop_foreground(
        &self,
        service_id: String,
        _remove_notification: bool,
    ) -> Result<(), ServiceControlError> {
        self.hosted(&service_id).map(drop)
    }

    async fn acquire_wakelock(
        &self,
        service_id: String,
        _tag: String,
    ) -> Result<WakelockToken, ServiceControlError> {
        self.hosted(&service_id)?;
        Err(ServiceControlError::Platform(
            "wake locks are not available to desktop services".to_owned(),
        ))
    }

    async fn release_wakelock(
        &self,
        service_id: String,
        _token: WakelockToken,
    ) -> Result<(), ServiceControlError> {
        self.hosted(&service_id).map(drop)
    }

    async fn stop_self(&self, service_id: String) -> Result<(), ServiceControlError> {
        let link = self.hosted(&service_id)?;
        tracing::info!(target: "istmo.service", service_id, "service asked to stop");
        link.request_stop();
        Ok(())
    }

    async fn status(&self, name: String) -> Result<ServiceStatus, ServiceControlError> {
        check_name(&name)?;
        platform::status(&name)
    }

    async fn start(&self, name: String) -> Result<(), ServiceControlError> {
        check_name(&name)?;
        platform::start(&name)
    }

    async fn stop(&self, name: String) -> Result<(), ServiceControlError> {
        check_name(&name)?;
        platform::stop(&name)
    }
}

/// Refuse names a service manager would read as something else (a path,
/// an option, a second argument).
fn check_name(name: &str) -> Result<(), ServiceControlError> {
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
        Err(ServiceControlError::InvalidName(name.to_owned()))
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
