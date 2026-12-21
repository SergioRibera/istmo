//! The app's own executable as a keep-alive supervisor, where the OS has
//! none a user can register without privileges (unpackaged Windows: the
//! Task Scheduler restarts a task that failed to start, never one whose
//! process exited).
//!
//! The registered login command carries [`KEEP_ALIVE_FLAG`]; the process
//! started with it runs [`Watchdog::run`] instead of the app: it starts
//! the app without the flag (with [`SUPERVISED_ENV`] set) and starts it
//! again when it exits, for as long as the registration still asks for
//! it. One watchdog per app and user: a second one exits at once.

use std::ffi::{OsStr, OsString};
use std::fs::{File, TryLockError};
use std::path::{Path, PathBuf};
use std::process::{Command, ExitCode, ExitStatus};
use std::time::{Duration, Instant};

use crate::{AutostartConfig, KeepAlive, SUPERVISED_ENV};

/// The argument that turns a process into the watchdog, with the policy
/// as its value: `--istmo-keep-alive=always`, `--istmo-keep-alive=on-failure`.
pub(crate) const KEEP_ALIVE_FLAG: &str = "--istmo-keep-alive";

/// First delay before starting the app again.
const FIRST_DELAY: Duration = Duration::from_secs(2);
/// Longest delay, reached when the app keeps exiting right after it starts.
const MAX_DELAY: Duration = Duration::from_secs(60);
/// A run this long resets the delay to [`FIRST_DELAY`].
const STABLE_RUN: Duration = Duration::from_secs(10);

/// `--istmo-keep-alive=<policy>`, `None` for [`KeepAlive::Off`].
#[cfg_attr(
    not(target_os = "windows"),
    allow(dead_code, reason = "only the Run value carries the flag")
)]
pub(crate) fn flag(policy: KeepAlive) -> Option<String> {
    let value = match policy {
        KeepAlive::Off => return None,
        KeepAlive::OnFailure => "on-failure",
        KeepAlive::Always => "always",
    };
    Some(format!("{KEEP_ALIVE_FLAG}={value}"))
}

/// The policy of a [`KEEP_ALIVE_FLAG`] argument.
pub(crate) fn parse_flag(arg: &str) -> Option<KeepAlive> {
    match arg.strip_prefix(KEEP_ALIVE_FLAG)?.strip_prefix('=')? {
        "always" => Some(KeepAlive::Always),
        "on-failure" => Some(KeepAlive::OnFailure),
        _ => None,
    }
}

/// The policy named by the first [`KEEP_ALIVE_FLAG`] among `args`.
#[cfg_attr(
    not(target_os = "windows"),
    allow(dead_code, reason = "only the Run value carries the flag")
)]
pub(crate) fn policy_in<'a>(args: impl IntoIterator<Item = &'a str>) -> KeepAlive {
    args.into_iter()
        .find_map(parse_flag)
        .unwrap_or(KeepAlive::Off)
}

/// Run as the keep-alive watchdog when the keep-alive flag of the
/// Windows `Run` value started this process.
///
/// Returns the exit code to end the process with; `None` for every other
/// launch, which goes on as the app.
///
/// Call it first thing in `main`, before the runtime or any window
/// exists. It returns only once the registration no longer asks for the
/// app to be kept alive (or another watchdog already runs).
///
/// ```rust,ignore
/// fn main() -> std::process::ExitCode {
///     let config = istmo_autostart::autostart_config!();
///     if let Some(code) = istmo_autostart::supervise_if_requested(&config) {
///         return code;
///     }
///     // the app
/// }
/// ```
#[must_use]
pub fn supervise_if_requested(config: &AutostartConfig) -> Option<ExitCode> {
    let mut args = std::env::args_os();
    let program = args.next().map(PathBuf::from)?;
    let mut policy = None;
    let rest: Vec<OsString> = args
        .filter(|arg| {
            arg.to_str().and_then(parse_flag).is_none_or(|found| {
                policy.get_or_insert(found);
                false
            })
        })
        .collect();
    let policy = policy?;
    let program = std::env::current_exe().unwrap_or(program);
    let Some(lock) = WatchdogLock::acquire(config) else {
        tracing::debug!(target: "istmo.autostart", "a watchdog already runs");
        return Some(ExitCode::SUCCESS);
    };
    let app_id = config.app_id().to_owned();
    let mut watchdog = Watchdog::new(program, rest, policy, move || registered(&app_id, policy));
    let code = watchdog.run();
    drop(lock);
    Some(code)
}

/// What the registration asks for now.
#[cfg(target_os = "windows")]
fn registered(app_id: &str, _started_with: KeepAlive) -> KeepAlive {
    super::platform::registered_keep_alive(app_id)
}

/// Elsewhere nothing registers the flag: keep what it was started with.
#[cfg(not(target_os = "windows"))]
const fn registered(_app_id: &str, started_with: KeepAlive) -> KeepAlive {
    started_with
}

/// Restarts a program as its policy says.
pub(crate) struct Watchdog<F> {
    program: PathBuf,
    args: Vec<OsString>,
    policy: KeepAlive,
    /// The policy the registration asks for now; read after every exit.
    current: F,
    first_delay: Duration,
}

impl<F: FnMut() -> KeepAlive> Watchdog<F> {
    pub(crate) const fn new(
        program: PathBuf,
        args: Vec<OsString>,
        policy: KeepAlive,
        current: F,
    ) -> Self {
        Self {
            program,
            args,
            policy,
            current,
            first_delay: FIRST_DELAY,
        }
    }

    #[cfg(all(test, unix))]
    const fn with_first_delay(mut self, delay: Duration) -> Self {
        self.first_delay = delay;
        self
    }

    /// Start the program until the policy says to stop.
    pub(crate) fn run(&mut self) -> ExitCode {
        let mut delay = self.first_delay;
        loop {
            let started = Instant::now();
            let status = Command::new(&self.program)
                .args(&self.args)
                .env(SUPERVISED_ENV, "1")
                .status();
            let succeeded = match &status {
                Ok(status) => {
                    tracing::info!(target: "istmo.autostart", %status, "the supervised app exited");
                    exited_cleanly(*status)
                }
                Err(err) if err.kind() == std::io::ErrorKind::NotFound => {
                    // Uninstalled: nothing left to keep alive.
                    tracing::warn!(target: "istmo.autostart", %err, "the app is gone");
                    return ExitCode::FAILURE;
                }
                Err(err) => {
                    tracing::warn!(target: "istmo.autostart", %err, "cannot start the app");
                    false
                }
            };
            self.policy = (self.current)();
            let again = match self.policy {
                KeepAlive::Off => false,
                KeepAlive::OnFailure => !succeeded,
                KeepAlive::Always => true,
            };
            if !again {
                return ExitCode::SUCCESS;
            }
            delay = if started.elapsed() >= STABLE_RUN {
                self.first_delay
            } else {
                delay.saturating_mul(2).min(MAX_DELAY.max(self.first_delay))
            };
            std::thread::sleep(delay);
        }
    }
}

fn exited_cleanly(status: ExitStatus) -> bool {
    matches!(status.code(), Some(0))
}

/// The lock only one watchdog per app and user holds.
struct WatchdogLock {
    _file: Option<File>,
}

impl WatchdogLock {
    /// `None` when another watchdog holds it. A lock that cannot be made
    /// at all (no writable directory) does not stop the watchdog.
    fn acquire(config: &AutostartConfig) -> Option<Self> {
        let path = lock_path(config.app_id());
        let file = match open_lock(&path) {
            Ok(file) => file,
            Err(err) => {
                tracing::warn!(target: "istmo.autostart", %err, "no watchdog lock");
                return Some(Self { _file: None });
            }
        };
        match file.try_lock() {
            Ok(()) => Some(Self { _file: Some(file) }),
            Err(TryLockError::WouldBlock) => None,
            Err(TryLockError::Error(err)) => {
                tracing::warn!(target: "istmo.autostart", %err, "watchdog lock failed");
                Some(Self { _file: Some(file) })
            }
        }
    }
}

fn open_lock(path: &Path) -> std::io::Result<File> {
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir)?;
    }
    File::options()
        .create(true)
        .truncate(false)
        .write(true)
        .open(path)
}

/// A per-user directory: `%LOCALAPPDATA%\istmo-autostart` on Windows,
/// `$XDG_RUNTIME_DIR` (else the temporary directory) elsewhere.
fn lock_path(app_id: &str) -> PathBuf {
    let name = format!("{app_id}.watchdog.lock");
    let base = if cfg!(target_os = "windows") {
        std::env::var_os("LOCALAPPDATA").map(|dir| PathBuf::from(dir).join("istmo-autostart"))
    } else {
        std::env::var_os("XDG_RUNTIME_DIR").map(PathBuf::from)
    };
    base.filter(|dir| dir.is_absolute())
        .unwrap_or_else(|| std::env::temp_dir().join("istmo-autostart"))
        .join(name)
}

/// Whether `arg` is a keep-alive flag (any policy).
#[cfg_attr(
    not(target_os = "windows"),
    allow(dead_code, reason = "only the Run value carries the flag")
)]
pub(crate) fn is_flag(arg: &OsStr) -> bool {
    arg.to_str().is_some_and(|arg| {
        arg == KEEP_ALIVE_FLAG || arg.starts_with(&format!("{KEEP_ALIVE_FLAG}="))
    })
}

#[cfg(all(test, unix))]
mod tests {
    use std::cell::Cell;
    use std::rc::Rc;

    use super::*;

    #[test]
    fn flags_round_trip() {
        for policy in [KeepAlive::Always, KeepAlive::OnFailure] {
            let flag = flag(policy).unwrap();
            assert_eq!(parse_flag(&flag), Some(policy));
            assert!(is_flag(OsStr::new(&flag)));
        }
        assert_eq!(flag(KeepAlive::Off), None);
        assert_eq!(parse_flag("--istmo-keep-alive=sometimes"), None);
        assert_eq!(parse_flag("--autostart"), None);
        assert_eq!(
            policy_in(["--autostart", "--istmo-keep-alive=always"]),
            KeepAlive::Always
        );
        assert_eq!(policy_in(["--autostart"]), KeepAlive::Off);
    }

    /// A shell that appends a line to `log` and exits with `code`.
    fn shell(log: &Path, code: i32) -> (PathBuf, Vec<OsString>) {
        let script = format!(
            "echo \"run ${SUPERVISED_ENV}\" >> '{}'; exit {code}",
            log.display()
        );
        (
            PathBuf::from("/bin/sh"),
            vec![OsString::from("-c"), OsString::from(script)],
        )
    }

    fn runs(log: &Path) -> Vec<String> {
        std::fs::read_to_string(log)
            .unwrap_or_default()
            .lines()
            .map(str::to_owned)
            .collect()
    }

    fn log_path(name: &str) -> PathBuf {
        let path = std::env::temp_dir().join(format!(
            "istmo-autostart-watchdog-{name}-{}",
            std::process::id()
        ));
        let _ = std::fs::remove_file(&path);
        path
    }

    #[test]
    fn always_restarts_until_the_registration_stops_asking() {
        let log = log_path("always");
        let (program, args) = shell(&log, 0);
        let reads = Rc::new(Cell::new(0));
        let counter = Rc::clone(&reads);
        let mut watchdog = Watchdog::new(program, args, KeepAlive::Always, move || {
            counter.set(counter.get() + 1);
            if counter.get() < 3 {
                KeepAlive::Always
            } else {
                KeepAlive::Off
            }
        })
        .with_first_delay(Duration::from_millis(1));
        assert_eq!(watchdog.run(), ExitCode::SUCCESS);
        assert_eq!(runs(&log), ["run 1", "run 1", "run 1"]);
        let _ = std::fs::remove_file(&log);
    }

    #[test]
    fn on_failure_stops_after_a_clean_exit() {
        let clean = log_path("clean");
        let (program, args) = shell(&clean, 0);
        let mut watchdog =
            Watchdog::new(program, args, KeepAlive::OnFailure, || KeepAlive::OnFailure)
                .with_first_delay(Duration::from_millis(1));
        assert_eq!(watchdog.run(), ExitCode::SUCCESS);
        assert_eq!(runs(&clean).len(), 1);

        // A failing app is started again until the registration is gone.
        let failing = log_path("failing");
        let (program, args) = shell(&failing, 3);
        let reads = Rc::new(Cell::new(0));
        let counter = Rc::clone(&reads);
        let mut watchdog = Watchdog::new(program, args, KeepAlive::OnFailure, move || {
            counter.set(counter.get() + 1);
            if counter.get() < 2 {
                KeepAlive::OnFailure
            } else {
                KeepAlive::Off
            }
        })
        .with_first_delay(Duration::from_millis(1));
        assert_eq!(watchdog.run(), ExitCode::SUCCESS);
        assert_eq!(runs(&failing).len(), 2);
        let _ = std::fs::remove_file(&clean);
        let _ = std::fs::remove_file(&failing);
    }

    #[test]
    fn a_missing_program_ends_the_watchdog() {
        let mut watchdog = Watchdog::new(
            PathBuf::from("/nonexistent/istmo-app"),
            Vec::new(),
            KeepAlive::Always,
            || KeepAlive::Always,
        );
        assert_eq!(watchdog.run(), ExitCode::FAILURE);
    }

    #[test]
    fn one_watchdog_per_app() {
        let config = AutostartConfig::new(&format!("com.example.watchdog{}", std::process::id()));
        let first = WatchdogLock::acquire(&config);
        assert!(first.is_some());
        assert!(WatchdogLock::acquire(&config).is_none());
        drop(first);
        assert!(WatchdogLock::acquire(&config).is_some());
        let _ = std::fs::remove_file(lock_path(config.app_id()));
    }
}
