//! Desktop host for an `#[istmo::service]`: runs it as the process of a
//! system service and translates between the service manager and the
//! service's `on_start` / `on_stop`.
//!
//! | Manager | Detected by | Ready | Stop |
//! |---|---|---|---|
//! | systemd | `NOTIFY_SOCKET` | `READY=1` | `SIGTERM` → `STOPPING=1` |
//! | launchd | `XPC_SERVICE_NAME` = the host's name | — | `SIGTERM` |
//! | Windows SCM | `StartServiceCtrlDispatcherW` succeeds | `SERVICE_RUNNING` | stop / shutdown control → `SERVICE_STOP_PENDING` |
//! | foreground | anything else | — | `SIGTERM` / `SIGINT`, Ctrl+C |

use std::convert::Infallible;
use std::fmt;
use std::io;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use flume::{Receiver, Sender};
use istmo_core::codec::{self, Encode};
use istmo_core::{CallHandle, Dispatch, IstmoError, Plugin, Runtime};

use super::{
    HOST_LINK_KEY, NotificationSpec, ServiceControl, ServiceControlError, ServiceControlHost,
    ServiceManager, WakelockToken,
};

#[cfg(target_os = "linux")]
mod notify;
#[cfg(unix)]
mod unix;
#[cfg(unix)]
use unix as platform;
#[cfg(target_os = "windows")]
mod windows;
#[cfg(target_os = "windows")]
use windows as platform;

/// When the host tells the service manager the service is up.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum Readiness {
    /// As soon as `on_start` was handed the context.
    #[default]
    OnStart,
    /// When the service calls
    /// [`ServiceContext::ready`](super::ServiceContext::ready); pairs with
    /// systemd `Type=notify` so units ordered after the service wait for
    /// it to be usable.
    Explicit,
}

/// Runs one `#[istmo::service]` as the process of the system service
/// `name`.
///
/// ```rust,ignore
/// let RuntimeInit { runtime, outbound } = Runtime::init(RuntimeConfig::inline())?;
/// std::thread::Builder::new()
///     .name("outbound-drain".to_owned())
///     .spawn(move || while outbound.recv().is_ok() {})?;
/// ServiceHost::new("acequia-coordinator")
///     .with_readiness(Readiness::Explicit)
///     .run(&runtime, CoordinatorServiceAdapter::new(Coordinator::default()))?;
/// ```
///
/// [`run`](Self::run) registers the adapter, starts it with its plugin id
/// as the service id, and returns once it stopped: after the service
/// manager (or Ctrl+C, or
/// [`ServiceContext::stop_self`](super::ServiceContext::stop_self)) asked
/// for a stop and `on_stop` ran, or after `on_start` returned on its own.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ServiceHost {
    name: String,
    readiness: Readiness,
    stop_timeout: Duration,
}

impl ServiceHost {
    /// Host for the system service registered as `name`: the systemd unit
    /// name, the launchd label, the Windows service name (the contract's
    /// `label`).
    #[must_use]
    pub fn new(name: impl Into<String>) -> Self {
        Self {
            name: name.into(),
            readiness: Readiness::default(),
            stop_timeout: Duration::from_secs(30),
        }
    }

    /// When the service counts as up.
    #[must_use]
    pub const fn with_readiness(mut self, readiness: Readiness) -> Self {
        self.readiness = readiness;
        self
    }

    /// How long stopping may take: the wait hint of the Windows
    /// `SERVICE_STOP_PENDING` report. Match the contract's
    /// `stop_timeout_seconds`.
    #[must_use]
    pub const fn with_stop_timeout(mut self, timeout: Duration) -> Self {
        self.stop_timeout = timeout;
        self
    }

    /// The registered service name.
    #[must_use]
    pub fn name(&self) -> &str {
        &self.name
    }

    /// Register `adapter` on `runtime` and run its service until it stops.
    ///
    /// Also registers the desktop `istmo.service_control` host, so
    /// `stop_self` stops the process; foreground notification calls
    /// succeed and do nothing, wake locks fail with
    /// [`ServiceControlError::Platform`].
    ///
    /// # Errors
    ///
    /// [`ServiceHostError::Service`] when `on_start` returned an error or
    /// panicked; the other variants when the host could not be set up.
    pub fn run<A>(self, runtime: &Arc<Runtime>, adapter: A) -> Result<(), ServiceHostError>
    where
        A: Dispatch + Plugin,
    {
        #[cfg(unix)]
        return platform::run(&self, runtime, adapter);
        // The Windows dispatcher moves the host onto the service thread.
        #[cfg(target_os = "windows")]
        return platform::run(self, runtime, adapter);
    }

    /// Start the service, wait for a stop or for it to end, stop it.
    fn serve<A>(
        &self,
        runtime: &Arc<Runtime>,
        adapter: A,
        setup: Setup,
    ) -> Result<(), ServiceHostError>
    where
        A: Dispatch + Plugin,
    {
        let service_id = A::PLUGIN_ID;
        let (exit_tx, exit_rx) = flume::bounded(1);
        let link = Arc::new(HostLink {
            service_id: service_id.to_owned(),
            manager: setup.manager,
            notifier: setup.notifier,
            watchdog: setup.watchdog,
            ready_sent: AtomicBool::new(false),
            stop: setup.trigger,
            exit: exit_tx,
        });
        runtime.register_typed_host(HOST_LINK_KEY, Arc::clone(&link));
        runtime.register_host(ServiceControlHost::new(DesktopServiceControl {
            link: Arc::clone(&link),
        }));
        runtime.register_host(adapter);
        tracing::debug!(
            target: "istmo.service",
            manager = ?link.manager,
            name = %self.name,
            service_id,
            "starting service"
        );

        call(runtime, service_id, "on_start", &(service_id.to_owned(),))?;
        if self.readiness == Readiness::OnStart
            && let Err(err) = link.ready()
        {
            tracing::warn!(target: "istmo.service", %err, "could not report the service as ready");
        }

        let ended = flume::Selector::new()
            .recv(&setup.stop.rx, |_| None)
            .recv(&exit_rx, Result::ok)
            .wait();
        if let Err(err) = link.notifier.stopping() {
            tracing::warn!(target: "istmo.service", %err, "could not report the service as stopping");
        }
        call(runtime, service_id, "on_stop", &())?;
        // `on_stop` joined the `on_start` thread, which reported first.
        match ended.or_else(|| exit_rx.try_recv().ok()) {
            Some(Ok(())) => Ok(()),
            Some(Err(reason)) => Err(ServiceHostError::Service(reason)),
            None => Err(ServiceHostError::Service("on_start panicked".to_owned())),
        }
    }
}

/// What a platform hands [`ServiceHost::serve`].
struct Setup {
    manager: ServiceManager,
    notifier: Notifier,
    watchdog: Option<Duration>,
    trigger: StopTrigger,
    stop: StopSignal,
}

/// Call `method` of the service adapter and wait for its answer.
fn call<T: Encode + ?Sized>(
    runtime: &Arc<Runtime>,
    service_id: &'static str,
    method: &'static str,
    args: &T,
) -> Result<(), ServiceHostError> {
    let failed = |source| ServiceHostError::Call { method, source };
    let payload = codec::encode(args).map_err(|err| failed(IstmoError::Codec(err)))?;
    match runtime
        .call(service_id, None, method, payload)
        .and_then(CallHandle::recv_blocking)
    {
        Ok(Ok(_)) => Ok(()),
        Ok(Err(_)) => Err(ServiceHostError::Refused { method }),
        Err(source) => Err(failed(source)),
    }
}

/// Why [`ServiceHost::run`] failed.
#[derive(Debug)]
#[non_exhaustive]
pub enum ServiceHostError {
    /// `on_start` returned this error (its debug text) or panicked.
    Service(String),
    /// The runtime could not deliver `on_start` or `on_stop`.
    Call {
        /// The adapter method.
        method: &'static str,
        /// The runtime's error.
        source: IstmoError,
    },
    /// The adapter answered `on_start` or `on_stop` with an error.
    Refused {
        /// The adapter method.
        method: &'static str,
    },
    /// The `SIGTERM` / `SIGINT` (Ctrl+C) handler could not be installed.
    Signals(io::Error),
    /// `NOTIFY_SOCKET` names a socket that cannot be used.
    Notify(io::Error),
    /// The Windows service dispatcher failed, or a host already ran in
    /// this process.
    Dispatcher(io::Error),
}

impl fmt::Display for ServiceHostError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Service(reason) => write!(f, "service failed: {reason}"),
            Self::Call { method, source } => write!(f, "cannot call `{method}`: {source}"),
            Self::Refused { method } => write!(f, "the service adapter refused `{method}`"),
            Self::Signals(err) => write!(f, "cannot install the stop signal handler: {err}"),
            Self::Notify(err) => write!(f, "cannot use the systemd notification socket: {err}"),
            Self::Dispatcher(err) => write!(f, "service dispatcher failed: {err}"),
        }
    }
}

impl std::error::Error for ServiceHostError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Service(_) | Self::Refused { .. } => None,
            Self::Call { source, .. } => Some(source),
            Self::Signals(err) | Self::Notify(err) | Self::Dispatcher(err) => Some(err),
        }
    }
}

/// Fires the host's stop. Clones share it; it fires once.
#[derive(Debug, Clone)]
struct StopTrigger {
    // Nothing is ever sent: dropping the only sender disconnects the
    // receiver.
    tx: Arc<Mutex<Option<Sender<Infallible>>>>,
}

/// The stop the host waits on.
#[derive(Debug)]
struct StopSignal {
    rx: Receiver<Infallible>,
}

impl StopTrigger {
    fn pair() -> (Self, StopSignal) {
        let (tx, rx) = flume::bounded(0);
        (
            Self {
                tx: Arc::new(Mutex::new(Some(tx))),
            },
            StopSignal { rx },
        )
    }

    fn trigger(&self) {
        drop(
            self.tx
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .take(),
        );
    }
}

/// How the host talks back to the service manager.
#[derive(Debug)]
enum Notifier {
    None,
    #[cfg(target_os = "linux")]
    Systemd(notify::NotifySocket),
    #[cfg(target_os = "windows")]
    Scm(Arc<windows::Status>),
}

#[cfg_attr(
    not(target_os = "linux"),
    allow(
        clippy::unnecessary_wraps,
        clippy::missing_const_for_fn,
        reason = "some notifications exist only for systemd"
    )
)]
impl Notifier {
    fn ready(&self) -> io::Result<()> {
        match self {
            Self::None => Ok(()),
            #[cfg(target_os = "linux")]
            Self::Systemd(socket) => socket.send("READY=1"),
            #[cfg(target_os = "windows")]
            Self::Scm(status) => status.running(),
        }
    }

    fn stopping(&self) -> io::Result<()> {
        match self {
            Self::None => Ok(()),
            #[cfg(target_os = "linux")]
            Self::Systemd(socket) => socket.send("STOPPING=1"),
            #[cfg(target_os = "windows")]
            Self::Scm(status) => status.stopping(),
        }
    }

    #[cfg_attr(
        not(target_os = "linux"),
        allow(unused_variables, reason = "only systemd shows a status line")
    )]
    fn status(&self, text: &str) -> io::Result<()> {
        match self {
            Self::None => Ok(()),
            #[cfg(target_os = "linux")]
            Self::Systemd(socket) => {
                // One line: a newline would start another assignment.
                let line = text.replace(['\n', '\r'], " ");
                socket.send(&format!("STATUS={line}"))
            }
            #[cfg(target_os = "windows")]
            Self::Scm(_) => Ok(()),
        }
    }

    fn watchdog(&self) -> io::Result<()> {
        match self {
            Self::None => Ok(()),
            #[cfg(target_os = "linux")]
            Self::Systemd(socket) => socket.send("WATCHDOG=1"),
            #[cfg(target_os = "windows")]
            Self::Scm(_) => Ok(()),
        }
    }
}

/// What a running service's [`ServiceContext`](super::ServiceContext)
/// reaches of its desktop host.
#[derive(Debug)]
pub(crate) struct HostLink {
    service_id: String,
    manager: ServiceManager,
    notifier: Notifier,
    watchdog: Option<Duration>,
    ready_sent: AtomicBool,
    stop: StopTrigger,
    exit: Sender<Result<(), String>>,
}

impl HostLink {
    pub(crate) fn service_id(&self) -> &str {
        &self.service_id
    }

    pub(crate) const fn manager(&self) -> ServiceManager {
        self.manager
    }

    pub(crate) fn ready(&self) -> io::Result<()> {
        if self.ready_sent.swap(true, Ordering::AcqRel) {
            return Ok(());
        }
        self.notifier.ready()
    }

    pub(crate) fn status(&self, text: &str) -> io::Result<()> {
        self.notifier.status(text)
    }

    pub(crate) const fn watchdog_interval(&self) -> Option<Duration> {
        self.watchdog
    }

    pub(crate) fn watchdog(&self) -> io::Result<()> {
        self.notifier.watchdog()
    }

    pub(crate) fn finished(&self, outcome: Result<(), String>) {
        // Only the first run reports; the host reads one outcome.
        let _ = self.exit.try_send(outcome);
    }

    fn request_stop(&self) {
        self.stop.trigger();
    }
}

/// `istmo.service_control` for a desktop-hosted service: `stop_self` stops
/// the host; there is no foreground notification to show and no wake
/// lock to take.
#[derive(Debug)]
struct DesktopServiceControl {
    link: Arc<HostLink>,
}

impl DesktopServiceControl {
    fn known(&self, service_id: &str) -> Result<(), ServiceControlError> {
        if service_id == self.link.service_id {
            Ok(())
        } else {
            Err(ServiceControlError::UnknownService(service_id.to_owned()))
        }
    }
}

impl ServiceControl for DesktopServiceControl {
    async fn start_foreground(
        &self,
        service_id: String,
        _spec: NotificationSpec,
    ) -> Result<(), ServiceControlError> {
        self.known(&service_id)
    }

    async fn update_notification(
        &self,
        service_id: String,
        _spec: NotificationSpec,
    ) -> Result<(), ServiceControlError> {
        self.known(&service_id)
    }

    async fn stop_foreground(
        &self,
        service_id: String,
        _remove_notification: bool,
    ) -> Result<(), ServiceControlError> {
        self.known(&service_id)
    }

    async fn acquire_wakelock(
        &self,
        service_id: String,
        _tag: String,
    ) -> Result<WakelockToken, ServiceControlError> {
        self.known(&service_id)?;
        Err(ServiceControlError::Platform(
            "wake locks are not available to desktop services".to_owned(),
        ))
    }

    async fn release_wakelock(
        &self,
        service_id: String,
        _token: WakelockToken,
    ) -> Result<(), ServiceControlError> {
        self.known(&service_id)
    }

    async fn stop_self(&self, service_id: String) -> Result<(), ServiceControlError> {
        self.known(&service_id)?;
        tracing::info!(target: "istmo.service", service_id, "service asked to stop");
        self.link.request_stop();
        Ok(())
    }
}
