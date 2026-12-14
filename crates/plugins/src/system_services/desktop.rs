//! The desktop backend: `systemctl`, `launchctl` or the Service Control
//! Manager. Every call blocks on the service manager, so the trait's
//! methods run on a blocking worker.

use super::{SystemServiceError, SystemServiceStatus, SystemServices, check_name};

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
#[cfg(target_os = "windows")]
mod windows;
#[cfg(target_os = "windows")]
use windows as platform;

/// [`SystemServices`] for Linux (systemd), macOS (launchd) and Windows
/// (the Service Control Manager).
///
/// `start` and `stop` go as far as the system's policy lets this process:
/// a refusal is [`SystemServiceError::AccessDenied`], never a password
/// prompt.
#[derive(Debug, Clone, Copy, Default)]
pub struct DesktopSystemServices;

impl SystemServices for DesktopSystemServices {
    async fn status(&self, name: String) -> Result<SystemServiceStatus, SystemServiceError> {
        check_name(&name)?;
        platform::status(&name)
    }

    async fn start(&self, name: String) -> Result<(), SystemServiceError> {
        check_name(&name)?;
        platform::start(&name)
    }

    async fn stop(&self, name: String) -> Result<(), SystemServiceError> {
        check_name(&name)?;
        platform::stop(&name)
    }
}
