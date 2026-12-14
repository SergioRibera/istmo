//! `ServiceHost` running an `#[istmo::service]`: in a child process as
//! systemd drives it (`READY=1` on the notification socket, then `SIGTERM`
//! gives `STOPPING=1` and a clean exit), and in the foreground for the
//! service's own stop and failure.

#![cfg(any(target_os = "linux", target_os = "macos", target_os = "windows"))]

use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

use istmo_core::{IstmoError, Runtime, codec};
use istmo_plugins::{
    Readiness, ServiceContext, ServiceControlError, ServiceHost, ServiceHostError,
};

fn domain(err: IstmoError) -> ServiceControlError {
    match err {
        IstmoError::PluginError { bytes } => {
            codec::decode::<ServiceControlError>(&bytes)
                .expect("typed error")
                .0
        }
        other => panic!("expected a domain error, got {other:?}"),
    }
}

#[istmo_macros::service(
    name = "test.daemon",
    crate = "::istmo_core",
    plugins = "::istmo_plugins"
)]
pub trait Daemon {
    async fn on_start(&self, ctx: ServiceContext) -> Result<(), std::io::Error>;
    async fn on_stop(&self);
}

/// How the test daemon behaves.
#[derive(Debug, Clone, Copy)]
enum Mode {
    /// Reports to systemd, then waits for the stop.
    #[cfg(target_os = "linux")]
    Systemd,
    /// Stops itself through `istmo.service_control`.
    StopSelf,
    /// Fails right away.
    Fail,
}

#[derive(Debug)]
struct TestDaemon {
    mode: Mode,
    stops: Arc<AtomicUsize>,
}

impl Daemon for TestDaemon {
    async fn on_start(&self, ctx: ServiceContext) -> Result<(), std::io::Error> {
        match self.mode {
            #[cfg(target_os = "linux")]
            Mode::Systemd => {
                assert_eq!(ctx.manager(), Some(istmo_plugins::ServiceManager::Systemd));
                assert_eq!(
                    ctx.watchdog_interval(),
                    Some(std::time::Duration::from_secs(4))
                );
                ctx.set_status("serving")?;
                ctx.ready()?;
                ctx.ready()?;
                ctx.watchdog()?;
                ctx.stopped().await;
                Ok(())
            }
            Mode::StopSelf => {
                assert_eq!(ctx.service_id(), "test.daemon");
                // The host answers for its own service and still serves
                // the by-name calls.
                let other = ctx.control().stop_self("other.daemon".to_owned()).await;
                assert_eq!(
                    other.map_err(domain),
                    Err(ServiceControlError::UnknownService(
                        "other.daemon".to_owned()
                    ))
                );
                let by_name = ctx.control().status("--now".to_owned()).await;
                assert_eq!(
                    by_name.map_err(domain),
                    Err(ServiceControlError::InvalidName("--now".to_owned()))
                );
                ctx.ready()?;
                ctx.stop_self()
                    .await
                    .map_err(|err| std::io::Error::other(err.to_string()))?;
                ctx.stopped().await;
                Ok(())
            }
            Mode::Fail => Err(std::io::Error::other("no database")),
        }
    }

    async fn on_stop(&self) {
        self.stops.fetch_add(1, Ordering::SeqCst);
    }
}

fn host(mode: Mode) -> (Result<(), ServiceHostError>, usize) {
    let init = Runtime::mock().finish();
    let stops = Arc::new(AtomicUsize::new(0));
    let daemon = TestDaemon {
        mode,
        stops: Arc::clone(&stops),
    };
    let result = ServiceHost::new("istmo-test")
        .with_readiness(Readiness::Explicit)
        .run(&init.runtime, DaemonAdapter::new(daemon));
    (result, stops.load(Ordering::SeqCst))
}

#[test]
fn stop_self_stops_the_host() {
    let (result, stops) = host(Mode::StopSelf);
    result.unwrap();
    assert_eq!(stops, 1);
}

#[test]
fn a_failed_start_fails_the_host() {
    let (result, stops) = host(Mode::Fail);
    match result {
        Err(ServiceHostError::Service(reason)) => {
            assert!(reason.contains("no database"), "{reason}");
        }
        other => panic!("expected a service failure, got {other:?}"),
    }
    assert_eq!(stops, 1);
}

#[cfg(target_os = "linux")]
mod systemd {
    use std::os::unix::net::UnixDatagram;
    use std::process::Command;
    use std::time::Duration;

    use super::{Mode, host};

    const CHILD: &str = "ISTMO_SERVICE_HOST_CHILD";

    /// The daemon side; only does something in the child.
    #[test]
    fn child_daemon() {
        if std::env::var_os(CHILD).is_none() {
            return;
        }
        let (result, stops) = host(Mode::Systemd);
        result.unwrap();
        assert_eq!(stops, 1);
    }

    #[test]
    fn notify_protocol() {
        let dir = std::env::temp_dir().join(format!("istmo-service-host-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("notify.sock");
        let socket = UnixDatagram::bind(&path).unwrap();
        socket
            .set_read_timeout(Some(Duration::from_secs(20)))
            .unwrap();

        let mut child = Command::new(std::env::current_exe().unwrap())
            .args([
                "--exact",
                "systemd::child_daemon",
                "--nocapture",
                "--test-threads=1",
            ])
            .env(CHILD, "1")
            .env("NOTIFY_SOCKET", &path)
            .env("WATCHDOG_USEC", "4000000")
            .env_remove("WATCHDOG_PID")
            .spawn()
            .unwrap();
        let recv = || {
            let mut buf = [0u8; 256];
            let len = socket.recv(&mut buf).unwrap();
            String::from_utf8(buf[..len].to_vec()).unwrap()
        };
        assert_eq!(recv(), "STATUS=serving");
        // The second `ready()` sends nothing.
        assert_eq!(recv(), "READY=1");
        assert_eq!(recv(), "WATCHDOG=1");

        let pid = libc::pid_t::try_from(child.id()).unwrap();
        // SAFETY: `kill` takes plain integers; `pid` is our running child.
        assert_eq!(unsafe { libc::kill(pid, libc::SIGTERM) }, 0);
        assert_eq!(recv(), "STOPPING=1");
        assert!(child.wait().unwrap().success());
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
