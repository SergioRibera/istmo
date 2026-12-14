//! systemd: the unit file, its identity and its sandboxing options.

use std::fmt::Write as _;
use std::time::Duration;

use super::{
    DesktopServiceContract, RestartPolicy, ServiceContractError, ServiceScope, StartType,
    single_line, word, words,
};

mod capability;

pub use capability::Capability;

/// How systemd learns the service is up (`Type=`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum SystemdServiceType {
    /// `Type=simple`: up once the process was forked.
    #[default]
    Simple,
    /// `Type=exec`: up once the program was executed.
    Exec,
    /// `Type=notify` with `NotifyAccess=main`: up once the process sends
    /// `READY=1`, which istmo's desktop service host does when the service
    /// is ready (`istmo::plugins::ServiceHost`).
    Notify,
}

/// `ProtectSystem=`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ProtectSystem {
    /// `/usr` and the boot loader directories read-only.
    Yes,
    /// `Yes` plus `/etc`.
    Full,
    /// The whole file system read-only except the API file systems and
    /// the managed [`Directories`].
    Strict,
}

/// `ProtectHome=`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ProtectHome {
    /// `/home`, `/root` and `/run/user` inaccessible.
    Yes,
    /// Read-only.
    ReadOnly,
    /// Empty tmpfs mounts.
    Tmpfs,
}

/// Sandboxing switches written as `<Directive>=yes`.
///
/// [`Hardening::strict`] turns on everything that does not need a
/// decision about the service; the default is all off.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
#[non_exhaustive]
#[expect(
    clippy::struct_excessive_bools,
    reason = "each field is one systemd boolean directive"
)]
pub struct Hardening {
    /// `NoNewPrivileges=`.
    pub no_new_privileges: bool,
    /// `ProtectSystem=`.
    pub protect_system: Option<ProtectSystem>,
    /// `ProtectHome=`.
    pub protect_home: Option<ProtectHome>,
    /// `PrivateTmp=`.
    pub private_tmp: bool,
    /// `PrivateDevices=`. Hides every device node, `/dev/net/tun`
    /// included; use [`SystemdOptions::device_allow`] instead when the
    /// service needs one.
    pub private_devices: bool,
    /// `ProtectKernelTunables=`. Makes `/proc/sys` read-only, so a
    /// service setting sysctls must leave it off.
    pub protect_kernel_tunables: bool,
    /// `ProtectKernelModules=`.
    pub protect_kernel_modules: bool,
    /// `ProtectKernelLogs=`.
    pub protect_kernel_logs: bool,
    /// `ProtectControlGroups=`.
    pub protect_control_groups: bool,
    /// `ProtectClock=`.
    pub protect_clock: bool,
    /// `ProtectHostname=`.
    pub protect_hostname: bool,
    /// `RestrictNamespaces=`.
    pub restrict_namespaces: bool,
    /// `RestrictRealtime=`.
    pub restrict_realtime: bool,
    /// `RestrictSUIDSGID=`.
    pub restrict_suid_sgid: bool,
    /// `LockPersonality=`.
    pub lock_personality: bool,
    /// `MemoryDenyWriteExecute=`.
    pub memory_deny_write_execute: bool,
}

impl Hardening {
    /// `ProtectSystem=strict`, `ProtectHome=yes` and every switch except
    /// `PrivateDevices=` (device access goes through
    /// [`SystemdOptions::device_allow`]) and `ProtectKernelTunables=`
    /// (routers and VPNs write `/proc/sys`).
    #[must_use]
    pub const fn strict() -> Self {
        Self {
            no_new_privileges: true,
            protect_system: Some(ProtectSystem::Strict),
            protect_home: Some(ProtectHome::Yes),
            private_tmp: true,
            private_devices: false,
            protect_kernel_tunables: false,
            protect_kernel_modules: true,
            protect_kernel_logs: true,
            protect_control_groups: true,
            protect_clock: true,
            protect_hostname: true,
            restrict_namespaces: true,
            restrict_realtime: true,
            restrict_suid_sgid: true,
            lock_personality: true,
            memory_deny_write_execute: true,
        }
    }

    fn write(&self, unit: &mut Unit) {
        if let Some(protect) = self.protect_system {
            let value = match protect {
                ProtectSystem::Yes => "yes",
                ProtectSystem::Full => "full",
                ProtectSystem::Strict => "strict",
            };
            unit.line(format_args!("ProtectSystem={value}"));
        }
        if let Some(protect) = self.protect_home {
            let value = match protect {
                ProtectHome::Yes => "yes",
                ProtectHome::ReadOnly => "read-only",
                ProtectHome::Tmpfs => "tmpfs",
            };
            unit.line(format_args!("ProtectHome={value}"));
        }
        for (on, directive) in [
            (self.no_new_privileges, "NoNewPrivileges"),
            (self.private_tmp, "PrivateTmp"),
            (self.private_devices, "PrivateDevices"),
            (self.protect_kernel_tunables, "ProtectKernelTunables"),
            (self.protect_kernel_modules, "ProtectKernelModules"),
            (self.protect_kernel_logs, "ProtectKernelLogs"),
            (self.protect_control_groups, "ProtectControlGroups"),
            (self.protect_clock, "ProtectClock"),
            (self.protect_hostname, "ProtectHostname"),
            (self.restrict_namespaces, "RestrictNamespaces"),
            (self.restrict_realtime, "RestrictRealtime"),
            (self.restrict_suid_sgid, "RestrictSUIDSGID"),
            (self.lock_personality, "LockPersonality"),
            (self.memory_deny_write_execute, "MemoryDenyWriteExecute"),
        ] {
            if on {
                unit.line(format_args!("{directive}=yes"));
            }
        }
    }
}

/// Access granted by a [`DeviceAllow`] entry.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct DeviceAccess {
    /// `r`.
    pub read: bool,
    /// `w`.
    pub write: bool,
    /// `m` (create the node).
    pub mknod: bool,
}

impl DeviceAccess {
    /// `r`.
    pub const READ: Self = Self {
        read: true,
        write: false,
        mknod: false,
    };
    /// `rw`.
    pub const READ_WRITE: Self = Self {
        read: true,
        write: true,
        mknod: false,
    };

    pub(super) fn letters(self) -> String {
        [(self.read, 'r'), (self.write, 'w'), (self.mknod, 'm')]
            .into_iter()
            .filter_map(|(on, letter)| on.then_some(letter))
            .collect()
    }
}

/// `DeviceAllow=<device> <access>`. Any entry closes every other device
/// except the standard pseudo devices.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct DeviceAllow {
    /// Device node (`/dev/net/tun`) or class (`char-rtc`).
    pub device: String,
    /// What the service may do with it.
    pub access: DeviceAccess,
}

impl DeviceAllow {
    /// `device` with `access`.
    #[must_use]
    pub fn new(device: impl Into<String>, access: DeviceAccess) -> Self {
        Self {
            device: device.into(),
            access,
        }
    }
}

/// A socket address family for `RestrictAddressFamilies=`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
#[non_exhaustive]
pub enum AddressFamily {
    /// `AF_UNIX`.
    Unix,
    /// `AF_INET`.
    Inet,
    /// `AF_INET6`.
    Inet6,
    /// `AF_NETLINK`.
    Netlink,
    /// `AF_PACKET`.
    Packet,
    /// `AF_VSOCK`.
    Vsock,
}

impl AddressFamily {
    /// The `AF_*` name.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Unix => "AF_UNIX",
            Self::Inet => "AF_INET",
            Self::Inet6 => "AF_INET6",
            Self::Netlink => "AF_NETLINK",
            Self::Packet => "AF_PACKET",
            Self::Vsock => "AF_VSOCK",
        }
    }
}

/// One kind of systemd-managed directory: `<Kind>Directory=` with
/// `<Kind>DirectoryMode=`.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Default)]
pub struct ManagedDirectory {
    /// Paths relative to the kind's base (`/var/lib` for state), created
    /// and owned for the service user.
    pub names: Vec<String>,
    /// Access mode, `0o755` (systemd's default) when `None`.
    pub mode: Option<u32>,
}

impl ManagedDirectory {
    /// One directory `name` with `mode`.
    #[must_use]
    pub fn new(name: impl Into<String>, mode: Option<u32>) -> Self {
        Self {
            names: vec![name.into()],
            mode,
        }
    }
}

/// Directories systemd creates for the service, the writable places under
/// `ProtectSystem=strict` and `DynamicUser=yes`.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Default)]
#[non_exhaustive]
pub struct Directories {
    /// `StateDirectory=` under `/var/lib`.
    pub state: ManagedDirectory,
    /// `RuntimeDirectory=` under `/run`, removed when the service stops.
    pub runtime: ManagedDirectory,
    /// `ConfigurationDirectory=` under `/etc`.
    pub configuration: ManagedDirectory,
    /// `LogsDirectory=` under `/var/log`.
    pub logs: ManagedDirectory,
    /// `CacheDirectory=` under `/var/cache`.
    pub cache: ManagedDirectory,
}

impl Directories {
    const fn kinds(&self) -> [(&'static str, &ManagedDirectory); 5] {
        [
            ("State", &self.state),
            ("Runtime", &self.runtime),
            ("Configuration", &self.configuration),
            ("Logs", &self.logs),
            ("Cache", &self.cache),
        ]
    }
}

/// systemd options of a [`DesktopServiceContract`].
///
/// ```
/// use istmo_build::desktop::{
///     AddressFamily, Capability, DeviceAccess, DeviceAllow, Hardening, ManagedDirectory,
///     SystemdOptions, SystemdServiceType,
/// };
///
/// let mut systemd = SystemdOptions::default();
/// systemd.service_type = SystemdServiceType::Notify;
/// systemd.dynamic_user = true;
/// systemd.ambient_capabilities = vec![Capability::NetAdmin, Capability::NetBindService];
/// systemd.capability_bounding_set = Some(systemd.ambient_capabilities.clone());
/// systemd.hardening = Hardening::strict();
/// systemd.device_allow = vec![DeviceAllow::new("/dev/net/tun", DeviceAccess::READ_WRITE)];
/// systemd.restrict_address_families = vec![
///     AddressFamily::Inet,
///     AddressFamily::Inet6,
///     AddressFamily::Netlink,
///     AddressFamily::Unix,
/// ];
/// systemd.system_call_filter = vec!["@system-service".to_owned()];
/// systemd.directories.state = ManagedDirectory::new("acequia-coordinator", Some(0o700));
/// ```
#[derive(Debug, Clone, PartialEq, Eq, Default)]
#[non_exhaustive]
pub struct SystemdOptions {
    /// `Type=`.
    pub service_type: SystemdServiceType,
    /// `DynamicUser=yes` (system services): a transient user allocated at
    /// start, with the `ProtectSystem=strict`, `ProtectHome=read-only`,
    /// `PrivateTmp=yes` and `NoNewPrivileges=yes` it implies. State belongs
    /// in [`Directories`]. The contract's `user` / `group`, when set, name
    /// it.
    pub dynamic_user: bool,
    /// `WatchdogSec=`: systemd restarts the service when it does not
    /// report `WATCHDOG=1` within it.
    pub watchdog: Option<Duration>,
    /// `Wants=` units.
    pub wants: Vec<String>,
    /// `WantedBy=` targets for [`StartType::Auto`]; `multi-user.target`
    /// (system) or `default.target` (user) when empty.
    pub wanted_by: Vec<String>,
    /// `AmbientCapabilities=` (system services).
    pub ambient_capabilities: Vec<Capability>,
    /// `CapabilityBoundingSet=`: not written when `None`, every
    /// capability dropped when `Some` and empty.
    pub capability_bounding_set: Option<Vec<Capability>>,
    /// Sandboxing switches.
    pub hardening: Hardening,
    /// `DeviceAllow=` entries.
    pub device_allow: Vec<DeviceAllow>,
    /// `RestrictAddressFamilies=`; not written when empty.
    pub restrict_address_families: Vec<AddressFamily>,
    /// `SystemCallFilter=` entries (`@system-service`, `~@mount`).
    pub system_call_filter: Vec<String>,
    /// Managed directories.
    pub directories: Directories,
    /// `ReadWritePaths=`.
    pub read_write_paths: Vec<String>,
    /// Any other `[Service]` directive, written as `name=value` after the
    /// typed ones; the value is written as is.
    pub extra: Vec<(String, String)>,
}

impl SystemdOptions {
    pub(super) fn validate(&self) -> Result<(), ServiceContractError> {
        words("systemd.wants", &self.wants)?;
        words("systemd.wanted_by", &self.wanted_by)?;
        words("systemd.system_call_filter", &self.system_call_filter)?;
        for device in &self.device_allow {
            word("systemd.device_allow", &device.device)?;
        }
        for (_, dir) in self.directories.kinds() {
            for name in &dir.names {
                directory(name)?;
            }
        }
        for path in &self.read_write_paths {
            single_line("systemd.read_write_paths", path)?;
        }
        for (name, value) in &self.extra {
            if name.is_empty() || !name.chars().all(|c| c.is_ascii_alphabetic()) {
                return Err(ServiceContractError::InvalidDirective(name.clone()));
            }
            single_line("systemd.extra", value)?;
        }
        Ok(())
    }

    /// Capabilities, sandboxing, managed directories and extra directives.
    fn write_sandbox(&self, unit: &mut Unit) {
        unit.list(
            "AmbientCapabilities",
            self.ambient_capabilities.iter().map(|cap| cap.as_str()),
        );
        if let Some(bounding) = &self.capability_bounding_set {
            // Empty drops every capability: the directive is still written.
            let names: Vec<&str> = bounding.iter().map(|cap| cap.as_str()).collect();
            unit.line(format_args!("CapabilityBoundingSet={}", names.join(" ")));
        }
        self.hardening.write(unit);
        for device in &self.device_allow {
            unit.line(format_args!(
                "DeviceAllow={} {}",
                device.device,
                device.access.letters()
            ));
        }
        unit.list(
            "RestrictAddressFamilies",
            self.restrict_address_families
                .iter()
                .map(|family| family.as_str()),
        );
        unit.list(
            "SystemCallFilter",
            self.system_call_filter.iter().map(String::as_str),
        );
        for (kind, dir) in self.directories.kinds() {
            if dir.names.is_empty() {
                continue;
            }
            unit.list(
                &format!("{kind}Directory"),
                dir.names.iter().map(String::as_str),
            );
            if let Some(mode) = dir.mode {
                unit.line(format_args!("{kind}DirectoryMode={mode:04o}"));
            }
        }
        let paths: Vec<String> = self
            .read_write_paths
            .iter()
            .map(|path| quote(path))
            .collect();
        unit.list("ReadWritePaths", paths.iter().map(String::as_str));
        for (name, value) in &self.extra {
            unit.line(format_args!("{name}={value}"));
        }
    }
}

/// A unit file being written, one directive per line.
#[derive(Debug, Default)]
struct Unit(String);

impl Unit {
    fn line(&mut self, args: std::fmt::Arguments<'_>) {
        // Writing to a `String` cannot fail.
        let _ = writeln!(self.0, "{args}");
    }

    /// `directive=values…` unless there are no values.
    fn list<'a>(&mut self, directive: &str, values: impl IntoIterator<Item = &'a str>) {
        let values: Vec<&str> = values.into_iter().collect();
        if !values.is_empty() {
            self.line(format_args!("{directive}={}", values.join(" ")));
        }
    }
}

pub(super) fn render(contract: &DesktopServiceContract) -> String {
    let options = &contract.systemd;
    let system = contract.scope == ServiceScope::System;
    let mut unit = Unit::default();
    unit.line(format_args!("# GENERATED by istmo-build - DO NOT EDIT."));
    unit.line(format_args!("# service name: {}", contract.name));
    unit.line(format_args!("\n[Unit]"));
    unit.line(format_args!(
        "Description={}",
        escape_specifiers(&contract.description)
    ));
    for after in &contract.after {
        unit.line(format_args!("After={after}"));
    }
    for wants in &options.wants {
        unit.line(format_args!("Wants={wants}"));
    }

    unit.line(format_args!("\n[Service]"));
    match options.service_type {
        SystemdServiceType::Simple => unit.line(format_args!("Type=simple")),
        SystemdServiceType::Exec => unit.line(format_args!("Type=exec")),
        SystemdServiceType::Notify => {
            unit.line(format_args!("Type=notify"));
            unit.line(format_args!("NotifyAccess=main"));
        }
    }
    unit.line(format_args!(
        "ExecStart={}",
        exec_line(&contract.exec_path, &contract.args)
    ));
    if let Some(dir) = &contract.working_directory {
        unit.line(format_args!("WorkingDirectory={}", escape_specifiers(dir)));
    }
    for (key, value) in &contract.env {
        unit.line(format_args!(
            "Environment={}",
            quote(&format!("{key}={value}"))
        ));
    }
    if system {
        if let Some(user) = &contract.user {
            unit.line(format_args!("User={user}"));
        }
        if let Some(group) = &contract.group {
            unit.line(format_args!("Group={group}"));
        }
        if options.dynamic_user {
            unit.line(format_args!("DynamicUser=yes"));
        }
    }
    let restart = match contract.restart {
        RestartPolicy::Never => "no",
        RestartPolicy::OnFailure => "on-failure",
        RestartPolicy::Always => "always",
    };
    unit.line(format_args!("Restart={restart}"));
    if contract.restart != RestartPolicy::Never
        && let Some(delay) = contract.restart_delay
    {
        unit.line(format_args!("RestartSec={}", timespan(delay)));
    }
    unit.line(format_args!(
        "TimeoutStopSec={}",
        contract.stop_timeout_seconds
    ));
    if let Some(watchdog) = options.watchdog {
        unit.line(format_args!("WatchdogSec={}", timespan(watchdog)));
    }
    if system {
        options.write_sandbox(&mut unit);
    } else {
        // Per-user managers cannot grant capabilities; the rest of the
        // sandbox still applies.
        let mut user_options = options.clone();
        user_options.ambient_capabilities.clear();
        user_options.write_sandbox(&mut unit);
    }

    if contract.start_type == StartType::Auto {
        unit.line(format_args!("\n[Install]"));
        if options.wanted_by.is_empty() {
            let target = if system {
                "multi-user.target"
            } else {
                "default.target"
            };
            unit.line(format_args!("WantedBy={target}"));
        } else {
            unit.list("WantedBy", options.wanted_by.iter().map(String::as_str));
        }
    }
    unit.0
}

fn directory(name: &str) -> Result<(), ServiceContractError> {
    let valid = word("systemd.directories", name).is_ok()
        && !name.starts_with('/')
        && name.split('/').all(|part| !part.is_empty() && part != "..");
    if valid {
        Ok(())
    } else {
        Err(ServiceContractError::InvalidDirectory(name.to_owned()))
    }
}

/// A duration in systemd's time span syntax.
fn timespan(duration: Duration) -> String {
    let millis = duration.as_millis();
    if millis.is_multiple_of(1000) {
        format!("{}s", millis / 1000)
    } else {
        format!("{millis}ms")
    }
}

/// `%` starts a specifier in almost every directive.
fn escape_specifiers(value: &str) -> String {
    value.replace('%', "%%")
}

/// One double-quoted word of a list-valued directive.
fn quote(value: &str) -> String {
    let mut out = String::with_capacity(value.len() + 2);
    out.push('"');
    for c in value.chars() {
        match c {
            '"' | '\\' => {
                out.push('\\');
                out.push(c);
            }
            '%' => out.push_str("%%"),
            _ => out.push(c),
        }
    }
    out.push('"');
    out
}

/// `ExecStart=`: words quoted when they need it, `%` and `$` escaped.
fn exec_line(exec: &str, args: &[String]) -> String {
    std::iter::once(exec)
        .chain(args.iter().map(String::as_str))
        .map(|word| {
            let needs_quotes = word.is_empty()
                || word
                    .chars()
                    .any(|c| c.is_whitespace() || matches!(c, '"' | '\'' | '\\' | ';'));
            let word = if needs_quotes {
                quote(word)
            } else {
                escape_specifiers(word)
            };
            // `$` starts a variable in `ExecStart=` only.
            word.replace('$', "$$")
        })
        .collect::<Vec<_>>()
        .join(" ")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn service() -> DesktopServiceContract {
        DesktopServiceContract::new("svc", "Service", "/opt/svc")
    }

    #[test]
    fn exec_line_escapes() {
        assert_eq!(
            exec_line(
                "/opt/my svc",
                &[
                    "$HOME".to_owned(),
                    "50%".to_owned(),
                    "say \"hi\"".to_owned(),
                    String::new(),
                ]
            ),
            r#""/opt/my svc" $$HOME 50%% "say \"hi\"" """#
        );
    }

    #[test]
    fn user_scope_drops_identity() {
        let mut c = service();
        c.user = Some("svc".to_owned());
        c.systemd.dynamic_user = true;
        c.systemd.ambient_capabilities = vec![Capability::NetAdmin];
        c.systemd.hardening.no_new_privileges = true;
        c.start_type = StartType::Auto;
        let unit = render(&c);
        assert!(!unit.contains("User="));
        assert!(!unit.contains("DynamicUser"));
        assert!(!unit.contains("AmbientCapabilities"));
        assert!(unit.contains("NoNewPrivileges=yes\n"));
        assert!(unit.contains("WantedBy=default.target\n"));
    }

    #[test]
    fn minimal_options() {
        let mut c = service();
        c.scope = ServiceScope::System;
        c.restart = RestartPolicy::Never;
        c.restart_delay = Some(Duration::from_secs(3));
        c.systemd.capability_bounding_set = Some(Vec::new());
        c.env = vec![("A".to_owned(), "say \"$x\" \\ 50%".to_owned())];
        let unit = render(&c);
        assert!(unit.contains("Type=simple\nExecStart=/opt/svc\n"));
        assert!(!unit.contains("NotifyAccess"));
        assert!(unit.contains("Environment=\"A=say \\\"$x\\\" \\\\ 50%%\"\n"));
        assert!(unit.contains("Restart=no\nTimeoutStopSec=30\n"));
        assert!(!unit.contains("RestartSec"));
        assert!(unit.contains("CapabilityBoundingSet=\n"));
        assert!(!unit.contains("[Install]"));
    }

    #[test]
    fn strict_hardening_and_extra() {
        let mut c = service();
        c.scope = ServiceScope::System;
        c.start_type = StartType::Auto;
        c.systemd.hardening = Hardening::strict();
        c.systemd.extra = vec![("LimitNOFILE".to_owned(), "65536".to_owned())];
        c.systemd.wanted_by = vec!["graphical.target".to_owned()];
        c.systemd.read_write_paths = vec!["/srv/my data".to_owned()];
        c.systemd.watchdog = Some(Duration::from_millis(1500));
        let unit = render(&c);
        for directive in [
            "WatchdogSec=1500ms",
            "ProtectSystem=strict",
            "ProtectHome=yes",
            "NoNewPrivileges=yes",
            "RestrictSUIDSGID=yes",
            "MemoryDenyWriteExecute=yes",
            "ReadWritePaths=\"/srv/my data\"",
            "LimitNOFILE=65536",
            "WantedBy=graphical.target",
        ] {
            assert!(unit.contains(&format!("{directive}\n")), "{directive}");
        }
        assert!(!unit.contains("PrivateDevices"));
        assert!(!unit.contains("ProtectKernelTunables"));
    }
}
