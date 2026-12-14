---
title: Despliegue en escritorio
description: Distribuye tu código Rust como servicio systemd, agente launchd, servicio de Windows o entrada de escritorio XDG.
sidebar:
  order: 2
---

Istmo no es exclusivo de móvil — un ecosistema de plugins que escribes
una vez en Rust también corre en escritorio, tanto como app en primer
plano como servicio de larga duración en segundo plano.

El módulo `istmo_build::desktop` trae generadores para los cuatro tipos
de unidad canónicos:

- **systemd** (`.service`) — unidades de sistema y de usuario en Linux.
- **launchd** (`.plist`) — agentes y daemons de macOS.
- **Servicio de Windows** — scripts PowerShell de instalación /
  desinstalación alrededor de `sc.exe`.
- **XDG `.desktop`** — entradas de aplicación en Linux.

Son funciones simples: llámalas desde un `build.rs`, un `xtask` de
empaquetado o un test, y escribe el string devuelto donde lo espere tu
empaquetado. `emit()` no las llama.

## El contrato del servicio

systemd, launchd y Windows comparten una descripción,
`DesktopServiceContract`. `DesktopServiceContract::new(name,
description, exec_path)` llena los defaults; el resto se asigna como
campos:

| Campo | Default | Se usa para |
| --- | --- | --- |
| `name` | — | comentario de cabecera de systemd |
| `label` | `name` | `Label` de launchd, nombre del servicio de Windows |
| `description` | — | `Description` de systemd, descripción / nombre visible en Windows |
| `exec_path`, `args` | — / `[]` | la línea de comandos |
| `working_directory` | `None` | systemd, launchd |
| `env` | `[]` | `Environment` de systemd, `EnvironmentVariables` de launchd, valor `Environment` de la clave del servicio en Windows |
| `restart` | `RestartPolicy::OnFailure` | `Never` / `OnFailure` / `Always` |
| `restart_delay` | `None` | `RestartSec` de systemd, `ThrottleInterval` de launchd, demora de reinicio en Windows |
| `start_type` | `StartType::Manual` | `Auto` instala / carga al arrancar o al iniciar sesión |
| `scope` | `ServiceScope::User` | `User` o `System` |
| `user`, `group` | `None` | sólo servicios de sistema: `User=` / `Group=` de systemd, `UserName` / `GroupName` de launchd, `obj=` de Windows |
| `after` | `[]` | `After=` de systemd |
| `windows_display_name`, `windows_dependencies` | `None` / `[]` | `DisplayName=` / `depend=` de `sc.exe` |
| `launchd_keep_alive` | `None` (según `restart`) | `KeepAlive` de launchd |
| `stop_timeout_seconds` | `30` | `TimeoutStopSec` de systemd, `ExitTimeOut` de launchd |
| `systemd` | `SystemdOptions::default()` | tipo de unidad, usuario dinámico, capabilities, sandbox, directorios gestionados, watchdog |
| `launchd` | `LaunchdOptions::default()` | `StandardOutPath`, `StandardErrorPath`, `ProcessType` |
| `windows` | `WindowsOptions::default()` | cuenta, inicio diferido, acciones ante fallos |

La struct es `#[non_exhaustive]`: constrúyela con `new` y asigna campos.
`contract.validate()` devuelve un `ServiceContractError` para valores que
un gestor de servicios leería mal (un `exec_path` relativo, un salto de
línea en un argumento, espacios en un nombre de unidad o en una lista,
un directorio gestionado absoluto o con `..`, opciones de identidad en
un servicio `User`); los generadores escriben los valores tal cual, así
que llámalo primero en el paso de empaquetado.

## Unidad systemd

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

Con `StartType::Auto` la unidad lleva una sección `[Install]`
(`WantedBy=multi-user.target` en unidades de sistema, `default.target`
en las de usuario). Incluye el archivo en tu paquete de distribución —
`.deb`, `.rpm` o `install.sh` — y se integra con `systemctl` con
normalidad.

## Identidad y sandbox (systemd)

`contract.systemd` (`istmo_build::desktop::SystemdOptions`) lleva lo que
sólo entiende systemd. Un daemon de red endurecido, el coordinador de
acequia:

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

| Campo | Directiva de systemd |
| --- | --- |
| `service_type` | `Type=simple` (default), `exec`, o `notify` con `NotifyAccess=main` |
| `dynamic_user` | `DynamicUser=yes` (servicios de sistema; `user` / `group` le dan nombre) |
| `watchdog` | `WatchdogSec=` |
| `wants`, `wanted_by` | `Wants=`, `WantedBy=` (default `multi-user.target` / `default.target`) |
| `ambient_capabilities` | `AmbientCapabilities=` (`Capability` tipada, servicios de sistema) |
| `capability_bounding_set` | `CapabilityBoundingSet=`; `Some(vec![])` quita todas |
| `hardening` | `NoNewPrivileges=`, `ProtectSystem=`, `ProtectHome=`, `PrivateTmp=`, `PrivateDevices=`, `ProtectKernel*=`, `ProtectControlGroups=`, `ProtectClock=`, `ProtectHostname=`, `Restrict*=`, `LockPersonality=`, `MemoryDenyWriteExecute=` |
| `device_allow` | `DeviceAllow=<dispositivo> <rwm>` |
| `restrict_address_families` | `RestrictAddressFamilies=` |
| `system_call_filter` | `SystemCallFilter=` |
| `directories` | `StateDirectory=`, `RuntimeDirectory=`, `ConfigurationDirectory=`, `LogsDirectory=`, `CacheDirectory=` con sus `*DirectoryMode=` |
| `read_write_paths` | `ReadWritePaths=` |
| `extra` | cualquier otra directiva de `[Service]`, escrita al final |

`Hardening::strict()` activa todo interruptor que no requiere decidir
nada sobre el servicio: todo lo anterior salvo `PrivateDevices=` (oculta
`/dev/net/tun`; usa `device_allow`) y `ProtectKernelTunables=` (routers y
VPNs escriben `/proc/sys`). Con `Type=notify` el servicio debe avisar
`READY=1`: ejecútalo bajo [`ServiceHost`](#ejecutar-como-servicio-servicehost)
con `Readiness::Explicit`.

## Plist de launchd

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

`StartType::Auto` activa `RunAtLoad`. Agente de usuario →
`~/Library/LaunchAgents/`; daemon de sistema → `/Library/LaunchDaemons/`.
`launchctl load` lo recoge. `contract.launchd` añade `StandardOutPath` /
`StandardErrorPath` (`stdout_path`, `stderr_path`) y `ProcessType`
(`Background`, `Standard`, `Adaptive`, `Interactive` para daemons
sensibles a la latencia); `restart_delay` se convierte en
`ThrottleInterval`.

## Servicio de Windows

Devuelve scripts PowerShell de instalación y desinstalación:

```rust
use istmo_build::generate_windows_service;

let artifacts = generate_windows_service(&contract);
std::fs::write("packaging/install.ps1", artifacts.install_script).unwrap();
std::fs::write("packaging/uninstall.ps1", artifacts.uninstall_script).unwrap();
```

El script de instalación ejecuta `sc.exe create` (más `sc.exe
description`, las acciones de reinicio de `sc.exe failure` y el valor
`Environment` para `env`, que `sc.exe` no puede definir); el de
desinstalación detiene y borra el servicio. Ambos necesitan un
PowerShell elevado. `contract.windows` añade:

- `account`: `WindowsAccount::LocalSystem`, `LocalService`,
  `NetworkService` o `Virtual` (`NT SERVICE\<label>`), escrito como
  `obj=`; si no, el `user` del servicio de sistema.
- `delayed_auto_start`: `start= delayed-auto` con `StartType::Auto`.
- `failure_actions` (`FailureAction::Restart(demora)` /
  `Reboot(demora)`) y `failure_reset_period`; sin ellas, tres reinicios
  tras `restart_delay` (5, 10 y 30 s si no hay).
- `failure_actions_on_non_crash`: `sc.exe failureflag <nombre> 1`, para
  que también se reinicie un servicio que se detiene con un error, no
  sólo uno que se cae. `ServiceHost` informa así de un servicio fallido.

El binario mismo habla el protocolo del Service Control Manager cuando
corre bajo [`ServiceHost`](#ejecutar-como-servicio-servicehost).

## Ejecutar como servicio: `ServiceHost`

Registrar los archivos es tarea del instalador (el post-install de un
`.deb` / `.rpm`, el `.pkg`, el MSI). El binario que arrancan ejecuta su
[`#[istmo::service]`](/istmo/es/writing-plugins/services-workers/) bajo
`istmo::plugins::ServiceHost`, que habla con quien lo haya iniciado:

| Iniciado por | Se detecta por | Listo | Detener |
| --- | --- | --- | --- |
| systemd | `NOTIFY_SOCKET` | `READY=1` | `SIGTERM` → `STOPPING=1` |
| launchd | `XPC_SERVICE_NAME` igual al nombre del host | — | `SIGTERM` |
| SCM de Windows | `StartServiceCtrlDispatcherW` | `SERVICE_RUNNING` | control stop / shutdown → `SERVICE_STOP_PENDING` (wait hint = tiempo de parada) |
| una terminal | cualquier otro caso | — | `SIGTERM` / `SIGINT`, Ctrl+C |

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

`run` registra el adaptador (no hace falta entrada en `services:`), lo
inicia con su id de plugin como id de servicio y vuelve cuando se
detuvo: una parada del gestor, Ctrl+C o `ctx.stop_self()` ejecutan
`on_stop`; un `on_start` que termina por su cuenta también termina el
host. Un `Err` (o un panic) de `on_start` vuelve como
`ServiceHostError::Service`, que el host de Windows además informa como
código de salida específico del servicio para que se apliquen las
acciones ante fallos. `Readiness::OnStart` (el default) avisa que está
listo en cuanto corre `on_start`; `Readiness::Explicit` espera a
`ctx.ready()`, que es lo que necesita `Type=notify`. `ctx.watchdog()`
envía `WATCHDOG=1` cuando la unidad define `WatchdogSec=`
(`ctx.watchdog_interval()` lee `WATCHDOG_USEC`); `ctx.manager()` dice qué
gestor ejecuta el proceso. El host también responde a las llamadas de
`istmo.service_control` sobre su propio servicio: `stop_self` detiene el
proceso, las llamadas de notificación en primer plano tienen éxito sin
hacer nada y los wake locks fallan con `ServiceControlError::Platform`.
Las llamadas por nombre de abajo siguen funcionando dentro del servicio.

## Estado y control del servicio desde la app

El mismo contrato, `istmo.service_control`, controla un servicio desde
fuera. Una app que vigila su daemon (un cliente VPN y su servicio
privilegiado) le pregunta al sistema por nombre, sin registrar nada: todo
runtime de escritorio trae `DesktopServiceControl`.

```rust
use istmo::plugins::{ServiceControlClient, ServiceState};

let services = ServiceControlClient::from_runtime(&runtime)?;
let status = services.status("acequia-service".into()).await?;
if status.state != ServiceState::Running {
    services.start("acequia-service".into()).await?; // AccessDenied sin permisos
}
```

`status` no necesita privilegios y devuelve `ServiceStatus { state, pid }`
(`NotInstalled`, `Stopped`, `Starting`, `Running`, `Stopping`,
`Failed`). `start` y `stop` llegan hasta donde la política del sistema lo
permite: `systemctl --no-ask-password` en Linux (un rechazo de polkit es
`ServiceControlError::AccessDenied`, nunca un pedido de contraseña),
`launchctl bootstrap` / `kickstart` / `bootout` en el dominio `system` de
macOS, `StartService` / `ControlService` en Windows. Los nombres se
validan primero (`InvalidName`); un servicio que no existe es
`NotInstalled`. Las llamadas se bloquean en el gestor de servicios y
corren en un worker bloqueante. Instalar y quitar servicios queda en
manos del instalador.

Cómo encajan las piezas:

| Dónde | Registro | Llamadas por nombre | Llamadas sobre sí mismo |
|---|---|---|---|
| cualquier proceso de escritorio | automático (`DesktopServiceControl`) | systemd, launchd, el SCM | `UnknownService` |
| un proceso con `ServiceHost` | `ServiceHost::run` (reemplaza al anterior) | las mismas | su propio servicio |
| la app registró su propio host | `runtime.register_host(...)` | lo que responda | lo que responda |

`DesktopServiceControl::install(&runtime)` vuelve a poner el host por
defecto si la app lo reemplazó.

## Entregar los servicios al instalador

Declara los servicios una vez, en el `build.rs` del crate que los
distribuye, y deja que istmo-build los escriba para el instalador:

```rust
fn main() {
    istmo_build::emit_with(istmo_build::AppOpts {
        desktop_services: vec![coordinator(), client_service()],
        ..Default::default()
    });
}
```

`emit` valida cada contrato y escribe `desktop-services.json` junto a
`Cargo.toml` (`istmo_build::desktop::DESKTOP_SERVICES_FILE`); súbelo al
repositorio, los instaladores lo leen del árbol de fuentes.
`istmo_build::desktop::DesktopServices::from(vec![...]).write(path)` lo
escribe en otra ruta. El archivo es JSON versionado:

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

Los campos son los del contrato en `snake_case`, las duraciones van en
milisegundos (`*_ms`), los enums son las cadenas que usan los gestores
(`on-failure`, `CAP_NET_ADMIN`, `AF_INET`, `read-only`), los modos de
directorio son cadenas octales (`"0700"`) y todos los campos están
siempre presentes, así un lector puede rechazar claves que no conoce. La
versión sube cuando un campo cambia de significado o desaparece.
nix-bundle-app importa el archivo como entradas de `info.services` (ver
su README, "Services declared by an istmo app").

## Entrada de escritorio XDG

Para apps de escritorio en primer plano:

```rust
use istmo_build::{DesktopAppContract, generate_desktop_entry};

let mut app = DesktopAppContract::new("Acme", "/usr/local/bin/acme %F");
app.icon = Some("acme".into());
app.categories = vec!["Utility".into(), "Office".into()];
app.mime_types = vec!["application/pdf".into()];

let entry = generate_desktop_entry(&app);
std::fs::write("packaging/acme.desktop", entry).unwrap();
```

Los demás campos son `comment`, `keywords`, `visible` (default `true`;
`false` escribe `NoDisplay=true`), `terminal` (default `false`) y
`startup_notify` (default `true`). Copia el archivo a
`~/.local/share/applications/` o al `usr/share/applications/` de tu
paquete de distribución.

## Lo que el build ya hace para escritorio

Los generadores de arriba son opcionales, pero `istmo_build::emit()`
cubre algunos temas de escritorio en cada build de un crate de app con
target binario:

- el ícono de ventana detrás de `istmo::app_icon!()` y, en Windows, el
  ícono del `.exe` y el manifest de aplicación (ver
  [Proyectos nativos](/istmo/es/build-scripts/native-projects/#escritorio));
- los `[[assets]]` preparados para `istmo::assets` (ver la
  [referencia de `[[assets]]`](/istmo/es/build-scripts/istmo-toml-reference/#assets));
- `ISTMO_SINGLE_INSTANCE` para apps que abren documentos (ver
  [`[[app.document_type]]`](/istmo/es/build-scripts/istmo-toml-reference/#appdocument_type)).

## Background en iOS

Aunque esta sección trata de escritorio, la plomería de ejecución en
segundo plano de iOS vive en un módulo hermano que vale la pena
mencionar:

- `IosBackgroundContract` + `generate_ios_background` producen un shim
  Swift y el fragmento de `Info.plist`. Para los tipos `refresh` /
  `processing` el shim es un enum con `register()` (llámalo desde
  `application(_:didFinishLaunchingWithOptions:)`) y `schedule()`;
  ejecuta el `on_start` del plugin a través del runtime y, cuando iOS
  expira la tarea, la cancela con `IstmoRuntime.shared.cancel(pluginId:)`.
- `required_entitlements` devuelve los entitlements que necesita el modo
  de background (el entitlement de VoIP PushKit para
  `continuous_mode = "voip"`).

Normalmente los plugins declaran esto en `[plugin.ios_background]`, y el
build de la app genera el shim — ver
[Services y workers](/istmo/es/writing-plugins/services-workers/).

## Siguiente

- Referencia completa de `[app]`: [Referencia de `istmo.toml`](/istmo/es/build-scripts/istmo-toml-reference/).
- Auto-wiring del runtime: [Auto-wiring](/istmo/es/advanced/auto-wiring/).
