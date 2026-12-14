//! The desktop services file: every [`DesktopServiceContract`] of an app
//! as versioned JSON, for installers that register the services
//! (nix-bundle-app's `info.services`) without restating them.
//!
//! The shape is a stable interface, separate from the Rust types: field
//! names are the contract's in `snake_case`, durations are integer
//! milliseconds (`*_ms`), enums are the strings the service managers use
//! (`on-failure`, `CAP_NET_ADMIN`, `AF_INET`, `read-only`) and directory
//! modes are octal strings (`"0700"`). Every field is always written, so
//! a reader can refuse keys it does not know. [`DESKTOP_SERVICES_FORMAT`] and [`DESKTOP_SERVICES_VERSION`]
//! head the file; the version goes up when a field changes meaning or is
//! removed.

use std::fmt;
use std::io;
use std::path::{Path, PathBuf};
use std::time::Duration;

use serde::Serialize;

use super::launchd::ProcessType;
use super::systemd::{
    DeviceAllow, Directories, Hardening, ManagedDirectory, ProtectHome, ProtectSystem,
    SystemdServiceType,
};
use super::windows::{FailureAction, WindowsAccount};
use super::{DesktopServiceContract, RestartPolicy, ServiceContractError, ServiceScope, StartType};

/// `format` of the file.
pub const DESKTOP_SERVICES_FORMAT: &str = "istmo-desktop-services";

/// `version` of the file this crate writes.
pub const DESKTOP_SERVICES_VERSION: u32 = 1;

/// Where [`emit`](crate::emit) writes the file, relative to the app
/// crate's root, when [`AppOpts::desktop_services`](crate::AppOpts) is
/// not empty. Commit it: installers read it from the source tree.
pub const DESKTOP_SERVICES_FILE: &str = "desktop-services.json";

/// The desktop services of one app, as written to the services file.
///
/// ```
/// use istmo_build::desktop::DesktopServices;
/// use istmo_build::{DesktopServiceContract, ServiceScope};
///
/// let mut daemon = DesktopServiceContract::new("demo", "Demo daemon", "/usr/bin/demo");
/// daemon.scope = ServiceScope::System;
/// let json = DesktopServices::from(vec![daemon]).to_json()?;
/// assert!(json.contains("\"format\": \"istmo-desktop-services\""));
/// # Ok::<(), istmo_build::desktop::DesktopServicesError>(())
/// ```
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct DesktopServices {
    services: Vec<DesktopServiceContract>,
}

impl From<Vec<DesktopServiceContract>> for DesktopServices {
    fn from(services: Vec<DesktopServiceContract>) -> Self {
        Self { services }
    }
}

impl DesktopServices {
    /// The services, in file order.
    #[must_use]
    pub fn services(&self) -> &[DesktopServiceContract] {
        &self.services
    }

    /// Validate every contract and render the file.
    ///
    /// # Errors
    ///
    /// [`DesktopServicesError::Invalid`] for a contract
    /// [`validate`](DesktopServiceContract::validate) refuses,
    /// [`DesktopServicesError::DuplicateLabel`] when two services would
    /// register under one name.
    pub fn to_json(&self) -> Result<String, DesktopServicesError> {
        for (index, service) in self.services.iter().enumerate() {
            service
                .validate()
                .map_err(|source| DesktopServicesError::Invalid {
                    service: service.name.clone(),
                    source,
                })?;
            if self.services[..index]
                .iter()
                .any(|earlier| earlier.label == service.label)
            {
                return Err(DesktopServicesError::DuplicateLabel(service.label.clone()));
            }
        }
        let file = File {
            format: DESKTOP_SERVICES_FORMAT,
            version: DESKTOP_SERVICES_VERSION,
            services: self.services.iter().map(Service::from).collect(),
        };
        let mut json = serde_json::to_string_pretty(&file)
            .expect("invariant: the file is plain strings, numbers, lists and maps");
        json.push('\n');
        Ok(json)
    }

    /// Render the file and write it to `path`, leaving an identical file
    /// untouched.
    ///
    /// # Errors
    ///
    /// The errors of [`to_json`](Self::to_json), or
    /// [`DesktopServicesError::Write`].
    pub fn write(&self, path: impl AsRef<Path>) -> Result<(), DesktopServicesError> {
        let path = path.as_ref();
        let json = self.to_json()?;
        crate::fsx::write_if_changed(path, json.as_bytes())
            .map(drop)
            .map_err(|source| DesktopServicesError::Write {
                path: path.to_path_buf(),
                source,
            })
    }
}

/// Why the services file could not be written.
#[derive(Debug)]
#[non_exhaustive]
pub enum DesktopServicesError {
    /// A contract failed [`DesktopServiceContract::validate`].
    Invalid {
        /// The contract's `name`.
        service: String,
        /// What was wrong with it.
        source: ServiceContractError,
    },
    /// Two services share this `label`.
    DuplicateLabel(String),
    /// The file could not be written.
    Write {
        /// Where.
        path: PathBuf,
        /// The I/O error.
        source: io::Error,
    },
}

impl fmt::Display for DesktopServicesError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Invalid { service, .. } => write!(f, "desktop service `{service}` is invalid"),
            Self::DuplicateLabel(label) => {
                write!(f, "two desktop services are labelled `{label}`")
            }
            Self::Write { path, .. } => write!(f, "cannot write {}", path.display()),
        }
    }
}

impl std::error::Error for DesktopServicesError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Invalid { source, .. } => Some(source),
            Self::DuplicateLabel(_) => None,
            Self::Write { source, .. } => Some(source),
        }
    }
}

#[derive(Serialize)]
struct File<'a> {
    format: &'static str,
    version: u32,
    services: Vec<Service<'a>>,
}

#[derive(Serialize)]
struct Service<'a> {
    name: &'a str,
    label: &'a str,
    description: &'a str,
    exec_path: &'a str,
    args: &'a [String],
    working_directory: Option<&'a str>,
    env: Vec<NameValue<'a>>,
    restart: &'static str,
    restart_delay_ms: Option<u64>,
    start_type: &'static str,
    scope: &'static str,
    user: Option<&'a str>,
    group: Option<&'a str>,
    after: &'a [String],
    windows_display_name: Option<&'a str>,
    windows_dependencies: &'a [String],
    launchd_keep_alive: Option<bool>,
    stop_timeout_seconds: u32,
    systemd: Systemd<'a>,
    launchd: Launchd<'a>,
    windows: Windows,
}

#[derive(Serialize)]
struct NameValue<'a> {
    name: &'a str,
    value: &'a str,
}

#[derive(Serialize)]
struct Systemd<'a> {
    service_type: &'static str,
    dynamic_user: bool,
    watchdog_ms: Option<u64>,
    wants: &'a [String],
    wanted_by: &'a [String],
    ambient_capabilities: Vec<&'static str>,
    capability_bounding_set: Option<Vec<&'static str>>,
    hardening: HardeningJson,
    device_allow: Vec<Device<'a>>,
    restrict_address_families: Vec<&'static str>,
    system_call_filter: &'a [String],
    directories: DirectoriesJson<'a>,
    read_write_paths: &'a [String],
    extra: Vec<NameValue<'a>>,
}

#[derive(Serialize)]
#[expect(
    clippy::struct_excessive_bools,
    reason = "mirrors `Hardening`, one systemd boolean per field"
)]
struct HardeningJson {
    no_new_privileges: bool,
    protect_system: Option<&'static str>,
    protect_home: Option<&'static str>,
    private_tmp: bool,
    private_devices: bool,
    protect_kernel_tunables: bool,
    protect_kernel_modules: bool,
    protect_kernel_logs: bool,
    protect_control_groups: bool,
    protect_clock: bool,
    protect_hostname: bool,
    restrict_namespaces: bool,
    restrict_realtime: bool,
    restrict_suid_sgid: bool,
    lock_personality: bool,
    memory_deny_write_execute: bool,
}

#[derive(Serialize)]
struct Device<'a> {
    device: &'a str,
    access: String,
}

#[derive(Serialize)]
struct DirectoriesJson<'a> {
    state: Directory<'a>,
    runtime: Directory<'a>,
    configuration: Directory<'a>,
    logs: Directory<'a>,
    cache: Directory<'a>,
}

#[derive(Serialize)]
struct Directory<'a> {
    names: &'a [String],
    mode: Option<String>,
}

#[derive(Serialize)]
struct Launchd<'a> {
    stdout_path: Option<&'a str>,
    stderr_path: Option<&'a str>,
    process_type: Option<&'static str>,
}

#[derive(Serialize)]
struct Windows {
    account: Option<&'static str>,
    delayed_auto_start: bool,
    failure_actions: Vec<Failure>,
    failure_reset_period_ms: Option<u64>,
    failure_actions_on_non_crash: bool,
}

#[derive(Serialize)]
struct Failure {
    action: &'static str,
    delay_ms: u64,
}

/// Whole milliseconds; a span past `u64::MAX` ms (half a billion years)
/// is clamped.
fn millis(duration: Duration) -> u64 {
    u64::try_from(duration.as_millis()).unwrap_or(u64::MAX)
}

fn pairs(pairs: &[(String, String)]) -> Vec<NameValue<'_>> {
    pairs
        .iter()
        .map(|(name, value)| NameValue { name, value })
        .collect()
}

impl<'a> From<&'a DesktopServiceContract> for Service<'a> {
    fn from(c: &'a DesktopServiceContract) -> Self {
        Self {
            name: &c.name,
            label: &c.label,
            description: &c.description,
            exec_path: &c.exec_path,
            args: &c.args,
            working_directory: c.working_directory.as_deref(),
            env: pairs(&c.env),
            restart: match c.restart {
                RestartPolicy::Never => "never",
                RestartPolicy::OnFailure => "on-failure",
                RestartPolicy::Always => "always",
            },
            restart_delay_ms: c.restart_delay.map(millis),
            start_type: match c.start_type {
                StartType::Auto => "auto",
                StartType::Manual => "manual",
                StartType::Disabled => "disabled",
            },
            scope: match c.scope {
                ServiceScope::User => "user",
                ServiceScope::System => "system",
            },
            user: c.user.as_deref(),
            group: c.group.as_deref(),
            after: &c.after,
            windows_display_name: c.windows_display_name.as_deref(),
            windows_dependencies: &c.windows_dependencies,
            launchd_keep_alive: c.launchd_keep_alive,
            stop_timeout_seconds: c.stop_timeout_seconds,
            systemd: Systemd::from(&c.systemd),
            launchd: Launchd {
                stdout_path: c.launchd.stdout_path.as_deref(),
                stderr_path: c.launchd.stderr_path.as_deref(),
                process_type: c.launchd.process_type.map(ProcessType::as_str),
            },
            windows: Windows {
                account: c.windows.account.map(|account| match account {
                    WindowsAccount::LocalSystem => "LocalSystem",
                    WindowsAccount::LocalService => "LocalService",
                    WindowsAccount::NetworkService => "NetworkService",
                    WindowsAccount::Virtual => "Virtual",
                }),
                delayed_auto_start: c.windows.delayed_auto_start,
                failure_actions: c
                    .windows
                    .failure_actions
                    .iter()
                    .map(|action| match *action {
                        FailureAction::Restart(delay) => Failure {
                            action: "restart",
                            delay_ms: millis(delay),
                        },
                        FailureAction::Reboot(delay) => Failure {
                            action: "reboot",
                            delay_ms: millis(delay),
                        },
                    })
                    .collect(),
                failure_reset_period_ms: c.windows.failure_reset_period.map(millis),
                failure_actions_on_non_crash: c.windows.failure_actions_on_non_crash,
            },
        }
    }
}

impl<'a> From<&'a super::SystemdOptions> for Systemd<'a> {
    fn from(s: &'a super::SystemdOptions) -> Self {
        Self {
            service_type: match s.service_type {
                SystemdServiceType::Simple => "simple",
                SystemdServiceType::Exec => "exec",
                SystemdServiceType::Notify => "notify",
            },
            dynamic_user: s.dynamic_user,
            watchdog_ms: s.watchdog.map(millis),
            wants: &s.wants,
            wanted_by: &s.wanted_by,
            ambient_capabilities: s.ambient_capabilities.iter().map(|c| c.as_str()).collect(),
            capability_bounding_set: s
                .capability_bounding_set
                .as_ref()
                .map(|set| set.iter().map(|c| c.as_str()).collect()),
            hardening: HardeningJson::from(&s.hardening),
            device_allow: s.device_allow.iter().map(Device::from).collect(),
            restrict_address_families: s
                .restrict_address_families
                .iter()
                .map(|family| family.as_str())
                .collect(),
            system_call_filter: &s.system_call_filter,
            directories: DirectoriesJson::from(&s.directories),
            read_write_paths: &s.read_write_paths,
            extra: pairs(&s.extra),
        }
    }
}

impl From<&Hardening> for HardeningJson {
    fn from(h: &Hardening) -> Self {
        Self {
            no_new_privileges: h.no_new_privileges,
            protect_system: h.protect_system.map(|protect| match protect {
                ProtectSystem::Yes => "yes",
                ProtectSystem::Full => "full",
                ProtectSystem::Strict => "strict",
            }),
            protect_home: h.protect_home.map(|protect| match protect {
                ProtectHome::Yes => "yes",
                ProtectHome::ReadOnly => "read-only",
                ProtectHome::Tmpfs => "tmpfs",
            }),
            private_tmp: h.private_tmp,
            private_devices: h.private_devices,
            protect_kernel_tunables: h.protect_kernel_tunables,
            protect_kernel_modules: h.protect_kernel_modules,
            protect_kernel_logs: h.protect_kernel_logs,
            protect_control_groups: h.protect_control_groups,
            protect_clock: h.protect_clock,
            protect_hostname: h.protect_hostname,
            restrict_namespaces: h.restrict_namespaces,
            restrict_realtime: h.restrict_realtime,
            restrict_suid_sgid: h.restrict_suid_sgid,
            lock_personality: h.lock_personality,
            memory_deny_write_execute: h.memory_deny_write_execute,
        }
    }
}

impl<'a> From<&'a DeviceAllow> for Device<'a> {
    fn from(d: &'a DeviceAllow) -> Self {
        Self {
            device: &d.device,
            access: d.access.letters(),
        }
    }
}

impl<'a> From<&'a Directories> for DirectoriesJson<'a> {
    fn from(d: &'a Directories) -> Self {
        Self {
            state: Directory::from(&d.state),
            runtime: Directory::from(&d.runtime),
            configuration: Directory::from(&d.configuration),
            logs: Directory::from(&d.logs),
            cache: Directory::from(&d.cache),
        }
    }
}

impl<'a> From<&'a ManagedDirectory> for Directory<'a> {
    fn from(d: &'a ManagedDirectory) -> Self {
        Self {
            names: &d.names,
            mode: d.mode.map(|mode| format!("{mode:04o}")),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn service(name: &str) -> DesktopServiceContract {
        let mut c = DesktopServiceContract::new(name, "Service", "/usr/bin/svc");
        c.scope = ServiceScope::System;
        c
    }

    #[test]
    fn refuses_invalid_and_duplicate_services() {
        let mut bad = service("svc");
        bad.exec_path = "svc".to_owned();
        assert!(matches!(
            DesktopServices::from(vec![bad]).to_json(),
            Err(DesktopServicesError::Invalid { service, .. }) if service == "svc"
        ));
        let mut twin = service("other");
        "svc".clone_into(&mut twin.label);
        assert!(matches!(
            DesktopServices::from(vec![service("svc"), twin]).to_json(),
            Err(DesktopServicesError::DuplicateLabel(label)) if label == "svc"
        ));
    }

    #[test]
    fn writes_every_field() {
        let json = DesktopServices::from(vec![service("svc")])
            .to_json()
            .unwrap();
        let value: serde_json::Value = serde_json::from_str(&json).unwrap();
        assert_eq!(value["version"], DESKTOP_SERVICES_VERSION);
        let svc = &value["services"][0];
        assert_eq!(svc["restart"], "on-failure");
        assert!(svc["restart_delay_ms"].is_null());
        assert_eq!(svc["systemd"]["hardening"]["private_tmp"], false);
        assert_eq!(svc["windows"]["failure_actions"], serde_json::json!([]));
    }
}
