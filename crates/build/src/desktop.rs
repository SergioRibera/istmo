//! Desktop deployment artefacts: a systemd unit, a launchd plist and a
//! Windows `sc.exe` script rendered from one [`DesktopServiceContract`],
//! plus the XDG `.desktop` entry of a [`DesktopAppContract`].
//!
//! The renderers are plain functions returning text; packaging (a `.deb`,
//! a `.pkg`, an installer) ships and registers the files.
//! [`DesktopServiceContract::validate`] reports values a service manager
//! would misread; call it before writing the files. [`DesktopServices`]
//! writes the contracts as versioned JSON for installers that register
//! the services themselves (nix-bundle-app).

use std::fmt::{self, Write as _};
use std::time::Duration;

mod json;
pub mod launchd;
pub mod systemd;
pub mod windows;

pub use json::{
    DESKTOP_SERVICES_FILE, DESKTOP_SERVICES_FORMAT, DESKTOP_SERVICES_VERSION, DesktopServices,
    DesktopServicesError,
};

pub use launchd::{LaunchdOptions, ProcessType};
pub use systemd::{
    AddressFamily, Capability, DeviceAccess, DeviceAllow, Directories, Hardening, ManagedDirectory,
    ProtectHome, ProtectSystem, SystemdOptions, SystemdServiceType,
};
pub use windows::{FailureAction, WindowsAccount, WindowsOptions};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RestartPolicy {
    Never,

    OnFailure,

    Always,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StartType {
    Auto,

    Manual,

    Disabled,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ServiceScope {
    User,

    System,
}

/// One service for every desktop service manager.
///
/// [`DesktopServiceContract::new`] fills the defaults; set the rest field
/// by field. The fields shared by every manager sit at the top level, the
/// ones only one manager understands in [`systemd`](Self::systemd),
/// [`launchd`](Self::launchd) and [`windows`](Self::windows).
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct DesktopServiceContract {
    /// Service name: the systemd header comment.
    pub name: String,

    /// launchd `Label` and Windows service name; `name` by default.
    pub label: String,

    /// systemd `Description=`, Windows description and default display
    /// name.
    pub description: String,

    /// Absolute path of the executable.
    pub exec_path: String,

    /// Arguments after the executable.
    pub args: Vec<String>,

    /// Working directory; the manager's default when `None`.
    pub working_directory: Option<String>,

    /// Extra environment variables.
    pub env: Vec<(String, String)>,

    /// When the manager restarts the process.
    pub restart: RestartPolicy,

    /// Wait before a restart: systemd `RestartSec=`, launchd
    /// `ThrottleInterval`, and the Windows restart delay when
    /// [`WindowsOptions::failure_actions`] is empty. Each manager's
    /// default when `None`.
    pub restart_delay: Option<Duration>,

    /// Started at boot / login, on request, or never.
    pub start_type: StartType,

    /// Per-user agent or system-wide daemon.
    pub scope: ServiceScope,

    /// Account of a system service: systemd `User=`, launchd `UserName`,
    /// Windows `obj=` (unless [`WindowsOptions::account`] is set).
    pub user: Option<String>,

    /// Group of a system service: systemd `Group=`, launchd `GroupName`.
    pub group: Option<String>,

    /// systemd `After=` units.
    pub after: Vec<String>,

    /// Windows display name; `description` when `None`.
    pub windows_display_name: Option<String>,

    /// Windows services started before this one (`Tcpip`, `Dnscache`).
    pub windows_dependencies: Vec<String>,

    /// launchd `KeepAlive`; derived from `restart` when `None`.
    pub launchd_keep_alive: Option<bool>,

    /// How long a stop may take before the process is killed: systemd
    /// `TimeoutStopSec=`, launchd `ExitTimeOut`.
    pub stop_timeout_seconds: u32,

    /// systemd-only options: unit type, identity, sandboxing, managed
    /// directories.
    pub systemd: SystemdOptions,

    /// launchd-only options: log files, process type.
    pub launchd: LaunchdOptions,

    /// Windows-only options: account, delayed start, failure actions.
    pub windows: WindowsOptions,
}

impl DesktopServiceContract {
    #[must_use]
    pub fn new(
        name: impl Into<String>,
        description: impl Into<String>,
        exec_path: impl Into<String>,
    ) -> Self {
        let name = name.into();
        Self {
            label: name.clone(),
            name,
            description: description.into(),
            exec_path: exec_path.into(),
            args: Vec::new(),
            working_directory: None,
            env: Vec::new(),
            restart: RestartPolicy::OnFailure,
            restart_delay: None,
            start_type: StartType::Manual,
            scope: ServiceScope::User,
            user: None,
            group: None,
            after: Vec::new(),
            windows_display_name: None,
            windows_dependencies: Vec::new(),
            launchd_keep_alive: None,
            stop_timeout_seconds: 30,
            systemd: SystemdOptions::default(),
            launchd: LaunchdOptions::default(),
            windows: WindowsOptions::default(),
        }
    }

    /// Check the values the renderers write as they are: names, paths,
    /// single-line text, space-separated words, managed directories and
    /// the identity options that only a system service can use.
    ///
    /// # Errors
    ///
    /// The first [`ServiceContractError`] found.
    pub fn validate(&self) -> Result<(), ServiceContractError> {
        name(&self.name)?;
        name(&self.label)?;
        if !absolute(&self.exec_path) {
            return Err(ServiceContractError::RelativeExecPath(
                self.exec_path.clone(),
            ));
        }
        single_line("exec_path", &self.exec_path)?;
        single_line("description", &self.description)?;
        for arg in &self.args {
            single_line("args", arg)?;
        }
        if let Some(dir) = &self.working_directory {
            single_line("working_directory", dir)?;
        }
        for (key, value) in &self.env {
            if key.is_empty() || key.contains('=') {
                return Err(ServiceContractError::InvalidEnvName(key.clone()));
            }
            single_line("env", key)?;
            single_line("env", value)?;
        }
        for (field, value) in [("user", &self.user), ("group", &self.group)] {
            if let Some(value) = value {
                word(field, value)?;
            }
        }
        words("after", &self.after)?;
        if let Some(display) = &self.windows_display_name {
            single_line("windows_display_name", display)?;
        }
        words("windows_dependencies", &self.windows_dependencies)?;
        if self.scope == ServiceScope::User {
            self.require_system_scope()?;
        }
        self.systemd.validate()?;
        self.launchd.validate()
    }

    /// Identity options a per-user service manager cannot apply.
    const fn require_system_scope(&self) -> Result<(), ServiceContractError> {
        let field = if self.systemd.dynamic_user {
            "systemd.dynamic_user"
        } else if !self.systemd.ambient_capabilities.is_empty() {
            "systemd.ambient_capabilities"
        } else if self.windows.account.is_some() {
            "windows.account"
        } else {
            return Ok(());
        };
        Err(ServiceContractError::SystemScopeOnly { field })
    }

    /// The Windows display name, falling back to the description.
    fn display_name(&self) -> &str {
        self.windows_display_name
            .as_deref()
            .unwrap_or(&self.description)
    }
}

/// A value [`DesktopServiceContract::validate`] refused.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum ServiceContractError {
    /// `name` or `label` is empty or has characters other than ASCII
    /// letters, digits, `.`, `-`, `_` and `@`.
    InvalidName(String),
    /// `exec_path` is not absolute (`/usr/bin/x` or `C:\x`).
    RelativeExecPath(String),
    /// A line break or NUL in a single-line value.
    ControlCharacter {
        /// The field holding it.
        field: &'static str,
    },
    /// An environment variable name that is empty or holds `=`.
    InvalidEnvName(String),
    /// An empty value, or one with whitespace, in a space-separated list.
    InvalidWord {
        /// The field holding it.
        field: &'static str,
        /// The value.
        value: String,
    },
    /// A managed directory that is absolute or climbs out with `..`.
    InvalidDirectory(String),
    /// An extra systemd directive name that is not a plain word.
    InvalidDirective(String),
    /// An identity option set on a [`ServiceScope::User`] service.
    SystemScopeOnly {
        /// The field.
        field: &'static str,
    },
}

impl fmt::Display for ServiceContractError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::InvalidName(name) => write!(f, "invalid service name `{name}`"),
            Self::RelativeExecPath(path) => write!(f, "exec_path `{path}` is not absolute"),
            Self::ControlCharacter { field } => {
                write!(f, "`{field}` holds a line break or NUL")
            }
            Self::InvalidEnvName(name) => write!(f, "invalid environment variable name `{name}`"),
            Self::InvalidWord { field, value } => {
                write!(f, "`{field}` value `{value}` is empty or holds whitespace")
            }
            Self::InvalidDirectory(dir) => {
                write!(f, "managed directory `{dir}` must be relative without `..`")
            }
            Self::InvalidDirective(name) => write!(f, "invalid systemd directive `{name}`"),
            Self::SystemScopeOnly { field } => {
                write!(f, "`{field}` needs a system service (ServiceScope::System)")
            }
        }
    }
}

impl std::error::Error for ServiceContractError {}

fn name(value: &str) -> Result<(), ServiceContractError> {
    let valid = !value.is_empty()
        && value
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '-' | '_' | '@'));
    if valid {
        Ok(())
    } else {
        Err(ServiceContractError::InvalidName(value.to_owned()))
    }
}

/// Absolute on the platform the file is written for, whatever the host
/// rendering it: rooted (`/usr/bin/x`) or a Windows drive path (`C:\x`).
fn absolute(path: &str) -> bool {
    path.starts_with('/')
        || matches!(path.as_bytes(), [letter, b':', b'\\' | b'/', ..] if letter.is_ascii_alphabetic())
}

/// Refuse line breaks and NULs, which end a unit-file line.
fn single_line(field: &'static str, value: &str) -> Result<(), ServiceContractError> {
    if value.contains(['\n', '\r', '\0']) {
        Err(ServiceContractError::ControlCharacter { field })
    } else {
        Ok(())
    }
}

/// Refuse empty values and values with whitespace or control characters.
fn word(field: &'static str, value: &str) -> Result<(), ServiceContractError> {
    if value.is_empty() || value.chars().any(|c| c.is_whitespace() || c.is_control()) {
        Err(ServiceContractError::InvalidWord {
            field,
            value: value.to_owned(),
        })
    } else {
        Ok(())
    }
}

fn words(field: &'static str, values: &[String]) -> Result<(), ServiceContractError> {
    values.iter().try_for_each(|value| word(field, value))
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WindowsServiceArtifacts {
    pub install_script: String,

    pub uninstall_script: String,
}

/// The systemd unit (`<name>.service`) of `contract`.
#[must_use]
pub fn generate_systemd_unit(contract: &DesktopServiceContract) -> String {
    systemd::render(contract)
}

/// The launchd property list of `contract`.
#[must_use]
pub fn generate_launchd_plist(contract: &DesktopServiceContract) -> String {
    launchd::render(contract)
}

/// PowerShell install and uninstall scripts of `contract`, around `sc.exe`.
#[must_use]
pub fn generate_windows_service(contract: &DesktopServiceContract) -> WindowsServiceArtifacts {
    WindowsServiceArtifacts {
        install_script: windows::render_install(contract),
        uninstall_script: windows::render_uninstall(contract),
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DesktopAppContract {
    pub name: String,

    pub comment: String,

    pub exec: String,

    pub icon: Option<String>,

    pub categories: Vec<String>,

    pub mime_types: Vec<String>,

    pub visible: bool,

    pub terminal: bool,

    pub startup_notify: bool,

    pub keywords: Vec<String>,
}

impl DesktopAppContract {
    #[must_use]
    pub fn new(name: impl Into<String>, exec: impl Into<String>) -> Self {
        Self {
            name: name.into(),
            comment: String::new(),
            exec: exec.into(),
            icon: None,
            categories: Vec::new(),
            mime_types: Vec::new(),
            visible: true,
            terminal: false,
            startup_notify: true,
            keywords: Vec::new(),
        }
    }
}

#[must_use]
pub fn generate_desktop_entry(contract: &DesktopAppContract) -> String {
    let mut out = String::new();
    let _ = writeln!(out, "# GENERATED by istmo-build - DO NOT EDIT.");
    let _ = writeln!(out, "[Desktop Entry]");
    let _ = writeln!(out, "Type=Application");
    let _ = writeln!(out, "Version=1.5");
    let _ = writeln!(out, "Name={}", contract.name);
    if !contract.comment.is_empty() {
        let _ = writeln!(out, "Comment={}", contract.comment);
    }
    let _ = writeln!(out, "Exec={}", contract.exec);
    if let Some(icon) = &contract.icon {
        let _ = writeln!(out, "Icon={icon}");
    }
    let _ = writeln!(out, "Terminal={}", contract.terminal);
    if !contract.visible {
        let _ = writeln!(out, "NoDisplay=true");
    }
    if contract.startup_notify {
        let _ = writeln!(out, "StartupNotify=true");
    }
    if !contract.categories.is_empty() {
        let _ = writeln!(out, "Categories={};", contract.categories.join(";"));
    }
    if !contract.mime_types.is_empty() {
        let _ = writeln!(out, "MimeType={};", contract.mime_types.join(";"));
    }
    if !contract.keywords.is_empty() {
        let _ = writeln!(out, "Keywords={};", contract.keywords.join(";"));
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn contract() -> DesktopServiceContract {
        DesktopServiceContract::new("svc", "Service", "/usr/bin/svc")
    }

    #[test]
    fn validates_shared_fields() {
        assert_eq!(contract().validate(), Ok(()));
        let mut c = contract();
        c.exec_path = "bin/svc".to_owned();
        assert_eq!(
            c.validate(),
            Err(ServiceContractError::RelativeExecPath("bin/svc".to_owned()))
        );
        c.exec_path = r"C:\Program Files\svc\svc.exe".to_owned();
        assert_eq!(c.validate(), Ok(()));
        c.args = vec!["a\nb".to_owned()];
        assert_eq!(
            c.validate(),
            Err(ServiceContractError::ControlCharacter { field: "args" })
        );
        c.args.clear();
        c.env = vec![("A=B".to_owned(), "c".to_owned())];
        assert_eq!(
            c.validate(),
            Err(ServiceContractError::InvalidEnvName("A=B".to_owned()))
        );
        c.env.clear();
        c.label = "a b".to_owned();
        assert_eq!(
            c.validate(),
            Err(ServiceContractError::InvalidName("a b".to_owned()))
        );
    }

    #[test]
    fn identity_needs_a_system_service() {
        let mut c = contract();
        c.systemd.dynamic_user = true;
        assert_eq!(
            c.validate(),
            Err(ServiceContractError::SystemScopeOnly {
                field: "systemd.dynamic_user"
            })
        );
        c.scope = ServiceScope::System;
        assert_eq!(c.validate(), Ok(()));
    }

    #[test]
    fn validates_systemd_values() {
        let mut c = contract();
        c.scope = ServiceScope::System;
        c.systemd.directories.state = ManagedDirectory::new("../etc", None);
        assert_eq!(
            c.validate(),
            Err(ServiceContractError::InvalidDirectory("../etc".to_owned()))
        );
        c.systemd.directories.state = ManagedDirectory::default();
        c.systemd.extra = vec![("Exec Start".to_owned(), "x".to_owned())];
        assert_eq!(
            c.validate(),
            Err(ServiceContractError::InvalidDirective(
                "Exec Start".to_owned()
            ))
        );
        c.systemd.extra.clear();
        c.systemd.wants = vec!["a b".to_owned()];
        assert!(matches!(
            c.validate(),
            Err(ServiceContractError::InvalidWord {
                field: "systemd.wants",
                ..
            })
        ));
    }
}
