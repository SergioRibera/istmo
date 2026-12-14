//! Long-running background services: defined with
//! [`#[istmo::service]`](../../../istmo_macros/attr.service.html),
//! controlled through one contract, `istmo.service_control`
//! ([`ServiceControl`]).
//!
//! - **From inside**, the service's `on_start` gets a [`ServiceContext`]:
//!   its stop signal, foreground notification, wake locks, `stop_self`
//!   and, on desktop, readiness and the systemd watchdog.
//! - **From outside** (an app watching its own daemon), a
//!   [`ServiceControlClient`] asks for a service's
//!   [`status`](ServiceControl::status) and
//!   [`start`](ServiceControl::start)s or [`stop`](ServiceControl::stop)s
//!   it by name.
//!
//! | Platform | By-name calls | Self-oriented calls |
//! |---|---|---|
//! | Linux, macOS, Windows | systemd, launchd, the SCM (`DesktopServiceControl`, registered on every runtime) | the service a `ServiceHost` runs in this process |
//! | Android | the app's own `#[istmo::service]` classes (Kotlin backend) | the running Android `Service` |
//! | iOS, web | [`ServiceControlError::Unsupported`] ([`UnavailableServiceControl`]) | [`ServiceControlError::Platform`] |
//!
//! On desktop, `ServiceHost` runs a service as the process of a system
//! service: under systemd, launchd or the Windows Service Control
//! Manager, or in the foreground of a terminal.

use std::io;
use std::mem;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Weak};
use std::time::Duration;

use flume::{Receiver, Sender, bounded};
use istmo_core::{CancelToken, IstmoError, Runtime, codec};
use istmo_macros::{message, plugin};

#[cfg(any(target_os = "linux", target_os = "macos", target_os = "windows"))]
mod desktop;
#[cfg(any(target_os = "linux", target_os = "macos", target_os = "windows"))]
mod host;
#[cfg(not(any(target_os = "linux", target_os = "macos", target_os = "windows")))]
mod no_host;

#[cfg(any(target_os = "linux", target_os = "macos", target_os = "windows"))]
pub use desktop::DesktopServiceControl;
#[cfg(any(target_os = "linux", target_os = "macos", target_os = "windows"))]
use host::HostLink;
#[cfg(any(target_os = "linux", target_os = "macos", target_os = "windows"))]
pub use host::{Readiness, ServiceHost, ServiceHostError};
#[cfg(not(any(target_os = "linux", target_os = "macos", target_os = "windows")))]
use no_host::HostLink;

/// Key of the desktop host's link in the runtime's typed slots.
const HOST_LINK_KEY: &str = "istmo.service_host";

/// What runs the process of a service hosted on desktop.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum ServiceManager {
    /// systemd, with a notification socket (`NOTIFY_SOCKET`).
    Systemd,
    /// launchd, running the job of the host's name (`XPC_SERVICE_NAME`).
    Launchd,
    /// The Windows Service Control Manager.
    WindowsScm,
    /// A terminal or anything else; `SIGTERM` / `SIGINT` (Ctrl+C on
    /// Windows) stop it.
    Foreground,
}

/// Wire identifier for the service-control plugin.
pub const SERVICE_CONTROL_PLUGIN_ID: &str = "istmo.service_control";

/// Foreground-service notification shown while a service runs.
#[message(wincode = "::wincode")]
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NotificationSpec {
    /// Android notification channel id.
    pub channel_id: String,
    /// Id the notification is posted (and later updated) under.
    pub notification_id: i32,
    /// Title line.
    pub title: String,
    /// Body text.
    pub body: String,
    /// Drawable resource name for the small icon; the app icon when
    /// `None`.
    pub small_icon: Option<String>,
    /// Non-dismissable while the service runs.
    pub ongoing: bool,
    /// Android `ServiceInfo.FOREGROUND_SERVICE_TYPE_*` bit set.
    pub foreground_service_type: Option<u32>,
}

/// Opaque id of a wake lock the platform holds for a service.
#[message(wincode = "::wincode")]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct WakelockToken {
    /// Platform-assigned id.
    pub token: u64,
}

impl WakelockToken {
    /// Token with the platform-assigned id `token`.
    #[must_use]
    pub const fn new(token: u64) -> Self {
        Self { token }
    }
}

impl From<u64> for WakelockToken {
    fn from(token: u64) -> Self {
        Self::new(token)
    }
}

/// Where a service is in its life cycle.
#[message(wincode = "::wincode")]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ServiceState {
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

/// The state of a service and its main process.
#[message(wincode = "::wincode")]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct ServiceStatus {
    /// Life-cycle state.
    pub state: ServiceState,
    /// Main process id while it runs.
    pub pid: Option<u32>,
}

impl ServiceStatus {
    /// No service of that name.
    pub const NOT_INSTALLED: Self = Self {
        state: ServiceState::NotInstalled,
        pid: None,
    };
}

/// Failure reported by the platform's service-control host.
#[message(wincode = "::wincode")]
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ServiceControlError {
    /// No running service is registered under this id (self-oriented
    /// calls).
    UnknownService(String),
    /// The platform refused the wake lock.
    WakelockDenied(String),
    /// Any other platform failure.
    Platform(String),
    /// Not a service name: 1 to 256 ASCII letters, digits, `.`, `-`, `_`
    /// and `@`, starting with a letter or digit.
    InvalidName(String),
    /// No service of this name: not installed on desktop, not one of the
    /// app's `#[istmo::service]`s on Android.
    NotInstalled(String),
    /// The system's policy does not let this process do it (polkit,
    /// launchd's system domain, the service's security descriptor); an
    /// elevated process may.
    AccessDenied,
    /// This platform cannot control services by name (iOS, the web, or a
    /// Linux without systemd as PID 1).
    Unsupported,
}

impl core::fmt::Display for ServiceControlError {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        match self {
            Self::UnknownService(id) => write!(f, "unknown service `{id}`"),
            Self::WakelockDenied(msg) => write!(f, "wakelock denied: {msg}"),
            Self::Platform(msg) => write!(f, "service control platform error: {msg}"),
            Self::InvalidName(name) => write!(f, "invalid service name `{name}`"),
            Self::NotInstalled(name) => write!(f, "service `{name}` is not installed"),
            Self::AccessDenied => f.write_str("not allowed to control the service"),
            Self::Unsupported => f.write_str("services cannot be controlled by name here"),
        }
    }
}

impl std::error::Error for ServiceControlError {}

/// Platform side of services, from inside and from outside.
///
/// A running service calls the self-oriented methods with its service id
/// (foreground notification, wake locks, self-stop); anyone calls
/// [`status`](Self::status), [`start`](Self::start) and
/// [`stop`](Self::stop) with a service name.
#[plugin(name = "istmo.service_control", crate = "::istmo_core")]
pub trait ServiceControl {
    /// Promote `service_id` to a foreground service showing `spec`.
    async fn start_foreground(
        &self,
        service_id: String,
        spec: NotificationSpec,
    ) -> Result<(), ServiceControlError>;

    /// Replace the foreground notification of `service_id`.
    async fn update_notification(
        &self,
        service_id: String,
        spec: NotificationSpec,
    ) -> Result<(), ServiceControlError>;

    /// Leave the foreground, optionally removing the notification.
    async fn stop_foreground(
        &self,
        service_id: String,
        remove_notification: bool,
    ) -> Result<(), ServiceControlError>;

    /// Acquire a partial wake lock tagged `tag` for `service_id`.
    async fn acquire_wakelock(
        &self,
        service_id: String,
        tag: String,
    ) -> Result<WakelockToken, ServiceControlError>;

    /// Release a wake lock from [`acquire_wakelock`](Self::acquire_wakelock).
    async fn release_wakelock(
        &self,
        service_id: String,
        token: WakelockToken,
    ) -> Result<(), ServiceControlError>;

    /// Stop the platform service hosting `service_id`.
    async fn stop_self(&self, service_id: String) -> Result<(), ServiceControlError>;

    /// The state of service `name`; [`ServiceState::NotInstalled`] when
    /// there is none. Needs no privileges. `name` is the systemd unit,
    /// launchd label or Windows service name on desktop, the
    /// `#[istmo::service]` plugin id on Android.
    #[istmo_macros::blocking]
    async fn status(&self, name: String) -> Result<ServiceStatus, ServiceControlError>;

    /// Ask the platform to start service `name`. systemd waits until it
    /// is up; launchd, Windows and Android return once the start was
    /// requested.
    #[istmo_macros::blocking]
    async fn start(&self, name: String) -> Result<(), ServiceControlError>;

    /// Ask the platform to stop service `name`. A desktop service stays
    /// installed and starts again at the next boot when it is enabled.
    #[istmo_macros::blocking]
    async fn stop(&self, name: String) -> Result<(), ServiceControlError>;
}

/// Host for platforms without services (iOS, web): the by-name calls fail
/// with [`ServiceControlError::Unsupported`], the self-oriented ones with
/// [`ServiceControlError::Platform`] naming the missing backend.
///
/// ```rust,ignore
/// runtime.register_host(ServiceControlHost::new(UnavailableServiceControl));
/// ```
#[derive(Debug, Clone, Copy, Default)]
pub struct UnavailableServiceControl;

impl UnavailableServiceControl {
    fn error() -> ServiceControlError {
        ServiceControlError::Platform(
            "foreground services are not available on this platform".to_owned(),
        )
    }
}

impl ServiceControl for UnavailableServiceControl {
    async fn start_foreground(
        &self,
        _service_id: String,
        _spec: NotificationSpec,
    ) -> Result<(), ServiceControlError> {
        Err(Self::error())
    }

    async fn update_notification(
        &self,
        _service_id: String,
        _spec: NotificationSpec,
    ) -> Result<(), ServiceControlError> {
        Err(Self::error())
    }

    async fn stop_foreground(
        &self,
        _service_id: String,
        _remove_notification: bool,
    ) -> Result<(), ServiceControlError> {
        Err(Self::error())
    }

    async fn acquire_wakelock(
        &self,
        _service_id: String,
        _tag: String,
    ) -> Result<WakelockToken, ServiceControlError> {
        Err(Self::error())
    }

    async fn release_wakelock(
        &self,
        _service_id: String,
        _token: WakelockToken,
    ) -> Result<(), ServiceControlError> {
        Err(Self::error())
    }

    async fn stop_self(&self, _service_id: String) -> Result<(), ServiceControlError> {
        Err(Self::error())
    }

    async fn status(&self, _name: String) -> Result<ServiceStatus, ServiceControlError> {
        Err(ServiceControlError::Unsupported)
    }

    async fn start(&self, _name: String) -> Result<(), ServiceControlError> {
        Err(ServiceControlError::Unsupported)
    }

    async fn stop(&self, _name: String) -> Result<(), ServiceControlError> {
        Err(ServiceControlError::Unsupported)
    }
}

/// Sending half of a service's stop signal.
#[derive(Debug, Clone)]
pub struct StopNotifier {
    tx: Sender<()>,
}

impl StopNotifier {
    /// Ask the service to stop. Repeated signals collapse into one.
    pub fn signal(&self) {
        // A full channel already holds a pending stop.
        let _ = self.tx.try_send(());
    }
}

/// A stop signal pair: the notifier for the host, the receiver for the
/// [`ServiceContext`].
#[must_use]
pub fn stop_channel() -> (StopNotifier, Receiver<()>) {
    let (tx, rx) = bounded(1);
    (StopNotifier { tx }, rx)
}

/// Handed to a service's `on_start`: its identity, stop signal and the
/// calls it can make on its own platform service.
#[derive(Debug)]
pub struct ServiceContext {
    control: ServiceControlClient,
    service_id: String,
    stop_rx: Receiver<()>,
    stopped_flag: AtomicBool,
    cancel: CancelToken,
    /// The desktop host running this service, `None` elsewhere.
    host: Option<Arc<HostLink>>,
}

impl ServiceContext {
    /// Context for the service `service_id` running on `runtime`.
    ///
    /// Declares the service-control plugin on `runtime`: a running
    /// service implies the platform host that runs it.
    #[must_use]
    #[expect(
        clippy::needless_pass_by_value,
        reason = "owned `Arc` is the signature `#[istmo::service]` expansions call"
    )]
    pub fn new(
        runtime: Arc<Runtime>,
        service_id: String,
        stop_rx: Receiver<()>,
        cancel: CancelToken,
    ) -> Self {
        runtime.declare_plugin(SERVICE_CONTROL_PLUGIN_ID);
        let control = ServiceControlClient::from_runtime(&runtime)
            .expect("invariant: the plugin was declared just above");
        let host = runtime
            .typed_host::<HostLink>(HOST_LINK_KEY)
            .filter(|host| host.service_id() == service_id);
        Self {
            control,
            service_id,
            stop_rx,
            stopped_flag: AtomicBool::new(false),
            cancel,
            host,
        }
    }

    /// What runs this process, when a desktop `ServiceHost` runs the
    /// service; `None` on mobile.
    #[must_use]
    pub fn manager(&self) -> Option<ServiceManager> {
        self.host.as_ref().map(|host| host.manager())
    }

    /// Tell the service manager the service is up: systemd `READY=1`
    /// (what `Type=notify` waits for), Windows `SERVICE_RUNNING` (stop and
    /// shutdown controls are accepted from then on). Only needed with
    /// `Readiness::Explicit`; later calls do nothing. Nothing under
    /// launchd, in the foreground or on mobile.
    ///
    /// # Errors
    ///
    /// The service manager could not be told.
    pub fn ready(&self) -> io::Result<()> {
        self.host.as_ref().map_or(Ok(()), |host| host.ready())
    }

    /// One status line for `systemctl status` (`STATUS=`). Nothing
    /// elsewhere.
    ///
    /// # Errors
    ///
    /// systemd could not be told.
    pub fn set_status(&self, text: &str) -> io::Result<()> {
        self.host.as_ref().map_or(Ok(()), |host| host.status(text))
    }

    /// How often systemd expects [`watchdog`](Self::watchdog)
    /// (`WatchdogSec=`), `None` without a watchdog. Ping at half of it.
    #[must_use]
    pub fn watchdog_interval(&self) -> Option<Duration> {
        self.host.as_ref().and_then(|host| host.watchdog_interval())
    }

    /// Tell systemd the service is alive (`WATCHDOG=1`). Call it from the
    /// loop whose progress proves the service works, not from a timer.
    ///
    /// # Errors
    ///
    /// systemd could not be told.
    pub fn watchdog(&self) -> io::Result<()> {
        self.host.as_ref().map_or(Ok(()), |host| host.watchdog())
    }

    /// Where `#[istmo::service]` adapters report how `on_start` ended.
    #[doc(hidden)]
    #[must_use]
    pub fn __exit_reporter(&self) -> ServiceExit {
        ServiceExit {
            host: self.host.clone(),
        }
    }

    /// Cooperative cancellation for this run of the service.
    #[must_use]
    pub const fn cancel_token(&self) -> &CancelToken {
        &self.cancel
    }

    /// Id the service was registered under.
    #[must_use]
    pub fn service_id(&self) -> &str {
        &self.service_id
    }

    /// Runtime the service runs on.
    #[must_use]
    pub const fn runtime(&self) -> &Arc<Runtime> {
        self.control.runtime()
    }

    /// Generated client for the service-control plugin.
    #[must_use]
    pub const fn control(&self) -> &ServiceControlClient {
        &self.control
    }

    /// Promote the service to the foreground with `spec` as its
    /// notification.
    ///
    /// # Errors
    ///
    /// Transport errors, or [`IstmoError::PluginError`] carrying a
    /// [`ServiceControlError`].
    pub async fn set_foreground(&self, spec: NotificationSpec) -> Result<(), IstmoError> {
        self.control
            .start_foreground(self.service_id.clone(), spec)
            .await
    }

    /// Replace the foreground notification.
    ///
    /// # Errors
    ///
    /// Same as [`set_foreground`](Self::set_foreground).
    pub async fn update_notification(&self, spec: NotificationSpec) -> Result<(), IstmoError> {
        self.control
            .update_notification(self.service_id.clone(), spec)
            .await
    }

    /// Leave the foreground, optionally removing the notification.
    ///
    /// # Errors
    ///
    /// Same as [`set_foreground`](Self::set_foreground).
    pub async fn stop_foreground(&self, remove_notification: bool) -> Result<(), IstmoError> {
        self.control
            .stop_foreground(self.service_id.clone(), remove_notification)
            .await
    }

    /// Acquire a wake lock tagged `tag`, released when the returned
    /// [`WakeLock`] is released or dropped.
    ///
    /// # Errors
    ///
    /// Same as [`set_foreground`](Self::set_foreground).
    pub async fn acquire_wakelock(&self, tag: &str) -> Result<WakeLock, IstmoError> {
        let token = self
            .control
            .acquire_wakelock(self.service_id.clone(), tag.to_owned())
            .await?;
        Ok(WakeLock {
            token,
            runtime: Arc::downgrade(self.runtime()),
            service_id: self.service_id.clone(),
        })
    }

    /// Ask the platform to stop this service.
    ///
    /// # Errors
    ///
    /// Same as [`set_foreground`](Self::set_foreground).
    pub async fn stop_self(&self) -> Result<(), IstmoError> {
        self.control.stop_self(self.service_id.clone()).await
    }

    /// Resolve once the service is asked to stop.
    pub async fn stopped(&self) {
        if self.is_stopped() {
            return;
        }
        // A disconnect means the host is gone, which is a stop too.
        let _ = self.stop_rx.recv_async().await;
        self.stopped_flag.store(true, Ordering::Release);
    }

    /// Whether a stop was signalled, the host went away or the run was
    /// cancelled.
    #[must_use]
    pub fn is_stopped(&self) -> bool {
        if self.stopped_flag.load(Ordering::Acquire) {
            return true;
        }
        if self.cancel.is_cancelled() || self.stop_rx.is_disconnected() || !self.stop_rx.is_empty()
        {
            self.stopped_flag.store(true, Ordering::Release);
            return true;
        }
        false
    }
}

/// How `on_start` ended, for the desktop host waiting on it.
#[doc(hidden)]
#[derive(Debug)]
pub struct ServiceExit {
    host: Option<Arc<HostLink>>,
}

impl ServiceExit {
    /// `on_start` returned `outcome` (the error's debug text on failure).
    pub fn finished(self, outcome: Result<(), String>) {
        if let Some(host) = self.host {
            host.finished(outcome);
        }
    }
}

/// A held wake lock. Dropping it releases the lock with a
/// fire-and-forget notify; [`release`](Self::release) waits for the
/// platform instead.
#[derive(Debug)]
pub struct WakeLock {
    token: WakelockToken,
    runtime: Weak<Runtime>,
    service_id: String,
}

impl WakeLock {
    /// The platform's id for this lock.
    #[must_use]
    pub const fn token(&self) -> WakelockToken {
        self.token
    }

    /// Release the lock and wait for the platform to confirm.
    ///
    /// # Errors
    ///
    /// [`IstmoError::RuntimeNotStarted`] when the runtime is gone, else
    /// the errors of [`ServiceContext::set_foreground`].
    pub async fn release(mut self) -> Result<(), IstmoError> {
        let runtime = self
            .runtime
            .upgrade()
            .ok_or(IstmoError::RuntimeNotStarted)?;
        // Disarm `Drop` before the call so the lock is released once.
        self.runtime = Weak::new();
        let service_id = mem::take(&mut self.service_id);
        ServiceControlClient::from_runtime(&runtime)?
            .release_wakelock(service_id, self.token)
            .await
    }
}

impl Drop for WakeLock {
    fn drop(&mut self) {
        let Some(runtime) = self.runtime.upgrade() else {
            return;
        };
        let service_id = mem::take(&mut self.service_id);
        let payload = match codec::encode(&(service_id, self.token)) {
            Ok(p) => p,
            Err(err) => {
                tracing::warn!(target: "istmo.service", %err, "wakelock release: encode failed");
                return;
            }
        };
        // Same method and argument tuple as the generated
        // `release_wakelock` call, sent as a notify because `Drop`
        // cannot wait for the response.
        if let Err(err) =
            runtime.notify(SERVICE_CONTROL_PLUGIN_ID, None, "release_wakelock", payload)
        {
            tracing::warn!(target: "istmo.service", %err, "wakelock release: notify submit failed");
        }
    }
}
