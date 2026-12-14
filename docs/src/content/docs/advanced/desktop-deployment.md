---
title: Desktop deployment
description: Ship your Rust code as a systemd service, launchd agent, Windows service, or XDG desktop entry.
sidebar:
  order: 2
---

Istmo is not exclusive to mobile — a plugin ecosystem you write once
in Rust also runs on desktop, both as a foreground app and as a
long-lived background service.

The `istmo_build::desktop` module ships generators for the four
canonical unit types:

- **systemd** (`.service`) — Linux system + user units.
- **launchd** (`.plist`) — macOS agents and daemons.
- **Windows Service** — PowerShell install / uninstall scripts around
  `sc.exe`.
- **XDG `.desktop`** — Linux application entries.

They are plain functions: call them from a `build.rs`, a packaging
`xtask`, or a test, and write the returned string wherever your
packaging expects it. `emit()` does not call them.

## The service contract

systemd, launchd and Windows share one description,
`DesktopServiceContract`. `DesktopServiceContract::new(name,
description, exec_path)` fills the defaults; set the rest as fields:

| Field | Default | Used for |
| --- | --- | --- |
| `name` | — | systemd header comment |
| `label` | `name` | launchd `Label`, Windows service name |
| `description` | — | systemd `Description`, Windows description / display name |
| `exec_path`, `args` | — / `[]` | the command line |
| `working_directory` | `None` | systemd, launchd |
| `env` | `[]` | systemd `Environment`, launchd `EnvironmentVariables`, the Windows service key's `Environment` value |
| `restart` | `RestartPolicy::OnFailure` | `Never` / `OnFailure` / `Always` |
| `restart_delay` | `None` | systemd `RestartSec`, launchd `ThrottleInterval`, Windows restart delay |
| `start_type` | `StartType::Manual` | `Auto` installs / loads at boot or login |
| `scope` | `ServiceScope::User` | `User` or `System` |
| `user`, `group` | `None` | system services only: systemd `User=` / `Group=`, launchd `UserName` / `GroupName`, Windows `obj=` |
| `after` | `[]` | systemd `After=` |
| `windows_display_name`, `windows_dependencies` | `None` / `[]` | `sc.exe` `DisplayName=` / `depend=` |
| `launchd_keep_alive` | `None` (from `restart`) | launchd `KeepAlive` |
| `stop_timeout_seconds` | `30` | systemd `TimeoutStopSec`, launchd `ExitTimeOut` |
| `systemd` | `SystemdOptions::default()` | unit type, dynamic user, capabilities, sandboxing, managed directories, watchdog |
| `launchd` | `LaunchdOptions::default()` | `StandardOutPath`, `StandardErrorPath`, `ProcessType` |
| `windows` | `WindowsOptions::default()` | account, delayed start, failure actions |

The struct is `#[non_exhaustive]`: build it with `new` and set fields.
`contract.validate()` returns a `ServiceContractError` for values a
service manager would misread (a relative `exec_path`, a line break in
an argument, whitespace in a unit name or capability list, an absolute
or `..` managed directory, identity options on a `User` service); the
generators write values as they are, so call it first in the packaging
step.

## systemd unit

```rust
use istmo_build::{
    DesktopServiceContract, RestartPolicy, ServiceScope, StartType, generate_systemd_unit,
};

fn main() {
    let mut contract = DesktopServiceContract::new(
        "acme-sync",
        "Acme background sync",
        "/usr/local/bin/acme-sync",
    );
    contract.scope = ServiceScope::System;
    contract.start_type = StartType::Auto;
    contract.restart = RestartPolicy::OnFailure;
    contract.env = vec![("RUST_LOG".into(), "info".into())];

    let unit = generate_systemd_unit(&contract);
    std::fs::write("packaging/acme-sync.service", unit).unwrap();
}
```

With `StartType::Auto` the unit gets an `[Install]` section
(`WantedBy=multi-user.target` for system units, `default.target` for
user units). Ship the file inside your distribution package — `.deb`,
`.rpm`, or `install.sh` — and it wires into `systemctl` normally.

## Identity and sandboxing (systemd)

`contract.systemd` (`istmo_build::desktop::SystemdOptions`) carries what
only systemd understands. A hardened network daemon, the acequia
coordinator:

```rust
use std::time::Duration;

use istmo_build::desktop::{
    AddressFamily, Capability, DeviceAccess, DeviceAllow, ManagedDirectory, ProtectHome,
    ProtectSystem, SystemdServiceType,
};
use istmo_build::{DesktopServiceContract, ServiceScope, StartType, generate_systemd_unit};

let mut c = DesktopServiceContract::new(
    "acequia-coordinator",
    "acequia coordinator",
    "/usr/bin/acequia-coordinator",
);
c.scope = ServiceScope::System;
c.start_type = StartType::Auto;
c.restart_delay = Some(Duration::from_secs(5));
c.after = vec!["network-online.target".into()];

let systemd = &mut c.systemd;
systemd.service_type = SystemdServiceType::Notify;
systemd.dynamic_user = true;
systemd.wants = vec!["network-online.target".into()];
systemd.ambient_capabilities = vec![Capability::NetAdmin, Capability::NetBindService];
systemd.capability_bounding_set = Some(systemd.ambient_capabilities.clone());
systemd.hardening.no_new_privileges = true;
systemd.hardening.protect_system = Some(ProtectSystem::Strict);
systemd.hardening.protect_home = Some(ProtectHome::Yes);
systemd.hardening.private_tmp = true;
systemd.device_allow = vec![DeviceAllow::new("/dev/net/tun", DeviceAccess::READ_WRITE)];
systemd.restrict_address_families = vec![
    AddressFamily::Inet,
    AddressFamily::Inet6,
    AddressFamily::Netlink,
    AddressFamily::Unix,
];
systemd.system_call_filter = vec!["@system-service".into()];
systemd.directories.state = ManagedDirectory::new("acequia-coordinator", Some(0o700));

c.validate()?;
let unit = generate_systemd_unit(&c);
```

| Field | systemd directive |
| --- | --- |
| `service_type` | `Type=simple` (default), `exec`, or `notify` with `NotifyAccess=main` |
| `dynamic_user` | `DynamicUser=yes` (system services; `user` / `group` name it) |
| `watchdog` | `WatchdogSec=` |
| `wants`, `wanted_by` | `Wants=`, `WantedBy=` (default `multi-user.target` / `default.target`) |
| `ambient_capabilities` | `AmbientCapabilities=` (typed `Capability`, system services) |
| `capability_bounding_set` | `CapabilityBoundingSet=`; `Some(vec![])` drops every capability |
| `hardening` | `NoNewPrivileges=`, `ProtectSystem=`, `ProtectHome=`, `PrivateTmp=`, `PrivateDevices=`, `ProtectKernel*=`, `ProtectControlGroups=`, `ProtectClock=`, `ProtectHostname=`, `Restrict*=`, `LockPersonality=`, `MemoryDenyWriteExecute=` |
| `device_allow` | `DeviceAllow=<device> <rwm>` |
| `restrict_address_families` | `RestrictAddressFamilies=` |
| `system_call_filter` | `SystemCallFilter=` |
| `directories` | `StateDirectory=`, `RuntimeDirectory=`, `ConfigurationDirectory=`, `LogsDirectory=`, `CacheDirectory=` with their `*DirectoryMode=` |
| `read_write_paths` | `ReadWritePaths=` |
| `extra` | any other `[Service]` directive, written last |

`Hardening::strict()` turns on every switch that needs no decision
about the service: everything above except `PrivateDevices=` (it hides
`/dev/net/tun`; use `device_allow`) and `ProtectKernelTunables=` (routers
and VPNs write `/proc/sys`). With `Type=notify` the service must report
`READY=1`: run it under [`ServiceHost`](#running-as-the-service-servicehost)
with `Readiness::Explicit`.

## launchd plist

```rust
use istmo_build::{DesktopServiceContract, generate_launchd_plist};

let mut contract = DesktopServiceContract::new(
    "acme-sync",
    "Acme background sync",
    "/usr/local/bin/acme-sync",
);
contract.label = "com.acme.sync".into();
let plist = generate_launchd_plist(&contract);
std::fs::write("packaging/com.acme.sync.plist", plist).unwrap();
```

`StartType::Auto` sets `RunAtLoad`. User agent →
`~/Library/LaunchAgents/`; system daemon → `/Library/LaunchDaemons/`.
`launchctl load` picks it up. `contract.launchd` adds
`StandardOutPath` / `StandardErrorPath` (`stdout_path`, `stderr_path`)
and `ProcessType` (`Background`, `Standard`, `Adaptive`, `Interactive`
for latency-bound daemons); `restart_delay` becomes `ThrottleInterval`.

## Windows service

Returns install + uninstall PowerShell scripts:

```rust
use istmo_build::generate_windows_service;

let artifacts = generate_windows_service(&contract);
std::fs::write("packaging/install.ps1", artifacts.install_script).unwrap();
std::fs::write("packaging/uninstall.ps1", artifacts.uninstall_script).unwrap();
```

The install script runs `sc.exe create` (plus `sc.exe description`,
`sc.exe failure` restart actions, and the `Environment` value for `env`,
which `sc.exe` cannot set); the uninstall script stops and deletes the
service. Both need an elevated PowerShell. `contract.windows` adds:

- `account`: `WindowsAccount::LocalSystem`, `LocalService`,
  `NetworkService` or `Virtual` (`NT SERVICE\<label>`), written as
  `obj=`; otherwise the system service's `user`.
- `delayed_auto_start`: `start= delayed-auto` for `StartType::Auto`.
- `failure_actions` (`FailureAction::Restart(delay)` /
  `Reboot(delay)`) and `failure_reset_period`; without them, three
  restarts after `restart_delay` (5, 10 and 30 s without one).
- `failure_actions_on_non_crash`: `sc.exe failureflag <name> 1`, so a
  service that stops itself with an error is restarted too, not only one
  that crashes. `ServiceHost` reports a failed service that way.

The binary itself speaks the Service Control Manager protocol when it
runs under [`ServiceHost`](#running-as-the-service-servicehost).

## Running as the service: `ServiceHost`

Registering the files is the installer's job (a `.deb` / `.rpm` post
install, the `.pkg`, the MSI). The binary they start runs its
[`#[istmo::service]`](/istmo/writing-plugins/services-workers/) under
`istmo::plugins::ServiceHost`, which speaks to whatever started it:

| Started by | Detected by | Ready | Stop |
| --- | --- | --- | --- |
| systemd | `NOTIFY_SOCKET` | `READY=1` | `SIGTERM` → `STOPPING=1` |
| launchd | `XPC_SERVICE_NAME` equals the host's name | — | `SIGTERM` |
| Windows SCM | `StartServiceCtrlDispatcherW` | `SERVICE_RUNNING` | stop / shutdown control → `SERVICE_STOP_PENDING` (wait hint = stop timeout) |
| a terminal | anything else | — | `SIGTERM` / `SIGINT`, Ctrl+C |

```rust
use std::process::ExitCode;
use std::time::Duration;

use istmo::plugins::{Readiness, ServiceContext, ServiceHost};
use istmo::{Runtime, RuntimeConfig, RuntimeInit};

#[istmo::service(name = "acequia.coordinator")]
pub trait CoordinatorService {
    async fn on_start(&self, ctx: ServiceContext) -> Result<(), CoordinatorError>;
    async fn on_stop(&self);
}

impl CoordinatorService for Coordinator {
    async fn on_start(&self, ctx: ServiceContext) -> Result<(), CoordinatorError> {
        let server = self.bind().await?;
        ctx.ready()?; // READY=1 / SERVICE_RUNNING
        ctx.set_status("serving")?; // `systemctl status`
        server.run_until(ctx.stopped()).await
    }

    async fn on_stop(&self) {
        self.flush().await;
    }
}

fn main() -> ExitCode {
    let RuntimeInit { runtime, outbound } = Runtime::init(RuntimeConfig::inline()).expect("runtime");
    // Every call is served in this process.
    std::thread::spawn(move || while outbound.recv().is_ok() {});
    let host = ServiceHost::new("acequia-coordinator") // unit / label / Windows name
        .with_readiness(Readiness::Explicit)
        .with_stop_timeout(Duration::from_secs(30));
    match host.run(&runtime, CoordinatorServiceAdapter::new(Coordinator::default())) {
        Ok(()) => ExitCode::SUCCESS,
        Err(err) => {
            tracing::error!(%err, "coordinator stopped");
            ExitCode::FAILURE
        }
    }
}
```

`run` registers the adapter (no `services:` entry needed), starts it
with its plugin id as the service id, and returns once it stopped: a
stop from the manager, Ctrl+C, or `ctx.stop_self()` runs `on_stop`; an
`on_start` that returns on its own ends the host too. An `Err` (or a
panic) from `on_start` comes back as `ServiceHostError::Service`, which
the Windows host also reports as a service-specific exit code so the
failure actions apply. `Readiness::OnStart` (the default) reports ready
as soon as `on_start` runs; `Readiness::Explicit` waits for
`ctx.ready()`, which `Type=notify` needs. `ctx.watchdog()` sends
`WATCHDOG=1` when the unit sets `WatchdogSec=` (`ctx.watchdog_interval()`
reads `WATCHDOG_USEC`); `ctx.manager()` tells which manager runs the
process. The host also answers the self-oriented `istmo.service_control`
calls for its service: `stop_self` stops the process, the foreground
notification calls succeed and do nothing, wake locks fail with
`ServiceControlError::Platform`. The by-name calls below keep working
inside the service.

## Service status and control from the app

The same contract, `istmo.service_control`, controls a service from
outside. An app watching its daemon (a VPN client and its privileged
service) asks the system by name, with nothing to register: every
desktop runtime comes with `DesktopServiceControl`.

```rust
use istmo::plugins::{ServiceControlClient, ServiceState};

let services = ServiceControlClient::from_runtime(&runtime)?;
let status = services.status("acequia-service".into()).await?;
if status.state != ServiceState::Running {
    services.start("acequia-service".into()).await?; // AccessDenied without the rights
}
```

`status` needs no privileges and returns `ServiceStatus { state, pid }`
(`NotInstalled`, `Stopped`, `Starting`, `Running`, `Stopping`,
`Failed`). `start` and `stop` go as far as the system's policy allows:
`systemctl --no-ask-password` on Linux (a polkit refusal is
`ServiceControlError::AccessDenied`, never a password prompt), `launchctl
bootstrap` / `kickstart` / `bootout` in the `system` domain on macOS,
`StartService` / `ControlService` on Windows. Names are checked first
(`InvalidName`); a missing service is `NotInstalled`. The calls block on
the service manager and run on a blocking worker. Installing and
removing services is left to the installer.

How the pieces fit:

| Where | Registered | By-name calls | Self-oriented calls |
|---|---|---|---|
| any desktop process | automatically (`DesktopServiceControl`) | systemd, launchd, the SCM | `UnknownService` |
| a `ServiceHost` process | by `ServiceHost::run` (replaces the above) | the same | its own service |
| the app registered its own host | `runtime.register_host(...)` | whatever it answers | whatever it answers |

`DesktopServiceControl::install(&runtime)` puts the default back after
an app replaced it.

## Handing the services to the installer

Declare the services once, in the `build.rs` of the crate that ships
them, and let istmo-build write them for the installer:

```rust
fn main() {
    istmo_build::emit_with(istmo_build::AppOpts {
        desktop_services: vec![coordinator(), client_service()],
        ..Default::default()
    });
}
```

`emit` validates every contract and writes `desktop-services.json` next
to `Cargo.toml` (`istmo_build::desktop::DESKTOP_SERVICES_FILE`); commit
it, installers read it from the source tree.
`istmo_build::desktop::DesktopServices::from(vec![...]).write(path)`
writes it anywhere else. The file is versioned JSON:

```json
{
  "format": "istmo-desktop-services",
  "version": 1,
  "services": [
    {
      "name": "acequia-coordinator",
      "label": "dev.acequia.coordinator",
      "exec_path": "/usr/bin/acequia-coordinator",
      "args": ["--config", "/etc/acequia-coordinator/coordinator.toml"],
      "restart": "on-failure",
      "restart_delay_ms": 5000,
      "start_type": "auto",
      "scope": "system",
      "systemd": { "service_type": "notify", "dynamic_user": true, "...": "..." },
      "launchd": { "process_type": "Interactive", "...": "..." },
      "windows": { "account": "LocalSystem", "failure_actions": [], "...": "..." }
    }
  ]
}
```

Field names are the contract's in `snake_case`, durations are
milliseconds (`*_ms`), enums are the strings the managers use
(`on-failure`, `CAP_NET_ADMIN`, `AF_INET`, `read-only`), directory modes
are octal strings (`"0700"`), and every field is always present so a
reader can refuse keys it does not know. The version goes up when a
field changes meaning or disappears. nix-bundle-app imports the file as
`info.services` entries (see its README, "Services declared by an istmo app").

## XDG desktop entry

For foreground desktop apps:

```rust
use istmo_build::{DesktopAppContract, generate_desktop_entry};

let mut app = DesktopAppContract::new("Acme", "/usr/local/bin/acme %F");
app.icon = Some("acme".into());
app.categories = vec!["Utility".into(), "Office".into()];
app.mime_types = vec!["application/pdf".into()];

let entry = generate_desktop_entry(&app);
std::fs::write("packaging/acme.desktop", entry).unwrap();
```

The other fields are `comment`, `keywords`, `visible` (default `true`;
`false` writes `NoDisplay=true`), `terminal` (default `false`) and
`startup_notify` (default `true`). Drop the file into
`~/.local/share/applications/` or your distribution package's
`usr/share/applications/`.

## What the build already does for desktop

The generators above are opt-in, but `istmo_build::emit()` covers a few
desktop concerns on every build of an app crate with a binary target:

- the window icon behind `istmo::app_icon!()` and, on Windows, the
  `.exe` icon and application manifest (see
  [Native projects](/istmo/build-scripts/native-projects/#desktop));
- `[[assets]]` staged for `istmo::assets` (see the
  [`[[assets]]` reference](/istmo/build-scripts/istmo-toml-reference/#assets));
- `ISTMO_SINGLE_INSTANCE` for document-opening apps (see
  [`[[app.document_type]]`](/istmo/build-scripts/istmo-toml-reference/#appdocument_type)).

## iOS background

Even though this section is about desktop, iOS's background execution
plumbing lives in a sibling module worth mentioning here:

- `IosBackgroundContract` + `generate_ios_background` produce a Swift
  shim and the `Info.plist` fragment. For `refresh` / `processing`
  kinds the shim is an enum with `register()` (call it from
  `application(_:didFinishLaunchingWithOptions:)`) and `schedule()`; it
  runs the plugin's `on_start` through the runtime and, when iOS expires
  the task, cancels it with `IstmoRuntime.shared.cancel(pluginId:)`.
- `required_entitlements` returns the entitlements the background mode
  needs (the VoIP PushKit entitlement for `continuous_mode = "voip"`).

Plugins normally declare this in `[plugin.ios_background]` instead, and
the app build generates the shim — see
[Services and workers](/istmo/writing-plugins/services-workers/).

## Next

- Full `[app]` reference: [`istmo.toml` reference](/istmo/build-scripts/istmo-toml-reference/).
- Runtime auto-wiring: [Auto-wiring](/istmo/advanced/auto-wiring/).
