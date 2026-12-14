//! Linux and macOS: the service runs in the foreground of its process;
//! `SIGTERM` / `SIGINT` stop it.

use std::sync::Arc;
use std::thread;
use std::time::Duration;

use istmo_core::{Dispatch, Plugin, Runtime};
use signal_hook::consts::{SIGINT, SIGTERM};
use signal_hook::iterator::Signals;

use super::{Notifier, ServiceHost, ServiceHostError, ServiceManager, Setup, StopTrigger};

#[cfg(target_os = "linux")]
fn probe(_name: &str) -> std::io::Result<(ServiceManager, Notifier, Option<Duration>)> {
    Ok(super::notify::NotifySocket::from_env()?.map_or_else(
        || (ServiceManager::Foreground, Notifier::None, None),
        |socket| {
            (
                ServiceManager::Systemd,
                Notifier::Systemd(socket),
                super::notify::watchdog_from_env(),
            )
        },
    ))
}

#[cfg(not(target_os = "linux"))]
#[expect(
    clippy::unnecessary_wraps,
    reason = "same signature as the Linux probe"
)]
fn probe(name: &str) -> std::io::Result<(ServiceManager, Notifier, Option<Duration>)> {
    // launchd names the job it runs in `XPC_SERVICE_NAME`.
    let manager = if std::env::var_os("XPC_SERVICE_NAME").is_some_and(|job| job == name) {
        ServiceManager::Launchd
    } else {
        ServiceManager::Foreground
    };
    Ok((manager, Notifier::None, None))
}

pub(super) fn run<A>(
    host: &ServiceHost,
    runtime: &Arc<Runtime>,
    adapter: A,
) -> Result<(), ServiceHostError>
where
    A: Dispatch + Plugin,
{
    let (manager, notifier, watchdog) = probe(&host.name).map_err(ServiceHostError::Notify)?;
    let (trigger, stop) = StopTrigger::pair();
    let mut signals = Signals::new([SIGTERM, SIGINT]).map_err(ServiceHostError::Signals)?;
    let handle = signals.handle();
    let watcher = thread::Builder::new()
        .name("istmo-service-signals".to_owned())
        .spawn({
            let trigger = trigger.clone();
            move || {
                if let Some(signal) = signals.forever().next() {
                    tracing::info!(target: "istmo.service", signal, "stop requested");
                    trigger.trigger();
                }
            }
        })
        .map_err(ServiceHostError::Signals)?;

    let result = host.serve(
        runtime,
        adapter,
        Setup {
            manager,
            notifier,
            watchdog,
            trigger,
            stop,
        },
    );

    handle.close();
    if watcher.join().is_err() {
        tracing::warn!(target: "istmo.service", "signal thread panicked");
    }
    result
}
