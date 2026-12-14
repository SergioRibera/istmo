//! Windows: the service dispatcher (`StartServiceCtrlDispatcherW`), the
//! control handler, and Ctrl+C in the foreground.
//!
//! The SCM calls back through plain functions without a closure, so the
//! service body and the stop trigger live in process-wide slots; a
//! `SERVICE_WIN32_OWN_PROCESS` process hosts exactly one service.
//! Plain Win32 calls, no COM: the thread apartment does not matter.

use std::ffi::c_void;
use std::io;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, OnceLock, PoisonError};
use std::time::Duration;

use istmo_core::{Dispatch, Plugin, Runtime};
use windows_sys::Win32::Foundation::{
    ERROR_CALL_NOT_IMPLEMENTED, ERROR_FAILED_SERVICE_CONTROLLER_CONNECT,
    ERROR_SERVICE_SPECIFIC_ERROR, GetLastError, NO_ERROR,
};
use windows_sys::Win32::System::Console::SetConsoleCtrlHandler;
use windows_sys::Win32::System::Services::{
    RegisterServiceCtrlHandlerExW, SERVICE_ACCEPT_SHUTDOWN, SERVICE_ACCEPT_STOP,
    SERVICE_CONTROL_INTERROGATE, SERVICE_CONTROL_SHUTDOWN, SERVICE_CONTROL_STOP, SERVICE_RUNNING,
    SERVICE_START_PENDING, SERVICE_STATUS, SERVICE_STATUS_CURRENT_STATE, SERVICE_STATUS_HANDLE,
    SERVICE_STOP_PENDING, SERVICE_STOPPED, SERVICE_TABLE_ENTRYW, SERVICE_WIN32_OWN_PROCESS,
    SetServiceStatus, StartServiceCtrlDispatcherW,
};
use windows_sys::core::PWSTR;

use super::{Notifier, ServiceHost, ServiceHostError, ServiceManager, Setup, StopTrigger};

/// How long the SCM waits for the first progress report while the service
/// starts.
const START_WAIT_HINT: Duration = Duration::from_secs(30);

/// The service body, type-erased; `true` when it succeeded.
type Job = Box<dyn FnOnce(Setup) -> bool + Send>;

static STARTED: AtomicBool = AtomicBool::new(false);
static JOB: Mutex<Option<Job>> = Mutex::new(None);
static NAME: OnceLock<Vec<u16>> = OnceLock::new();
static STOP_WAIT_HINT: OnceLock<Duration> = OnceLock::new();
/// The running service's stop, for the control and console handlers.
static RUNNING: OnceLock<StopTrigger> = OnceLock::new();

fn last_error() -> io::Error {
    // SAFETY: reads the calling thread's last-error value; no arguments.
    let code = unsafe { GetLastError() };
    io::Error::from_raw_os_error(code.cast_signed())
}

/// `SERVICE_STATUS_HANDLE`, reported to from any thread.
#[derive(Debug)]
struct StatusHandle(SERVICE_STATUS_HANDLE);

// SAFETY: a service status handle is an opaque token the SCM hands out
// once per service; `SetServiceStatus` accepts it from any thread, and it
// is never closed.
unsafe impl Send for StatusHandle {}
// SAFETY: as above; the handle is only passed by value to
// `SetServiceStatus`, which the `checkpoint` mutex serialises.
unsafe impl Sync for StatusHandle {}

/// Reports the service state to the SCM.
#[derive(Debug)]
pub(super) struct Status {
    handle: StatusHandle,
    /// Progress counter of the pending states; held while reporting.
    checkpoint: Mutex<u32>,
    stop_wait_hint: Duration,
}

#[derive(Debug, Clone, Copy)]
enum Exit {
    Success,
    Failure,
}

impl Status {
    fn set(
        &self,
        state: SERVICE_STATUS_CURRENT_STATE,
        exit: Exit,
        wait_hint: Duration,
    ) -> io::Result<()> {
        let mut checkpoint = self
            .checkpoint
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        let pending = state == SERVICE_START_PENDING || state == SERVICE_STOP_PENDING;
        *checkpoint = if pending {
            checkpoint.wrapping_add(1)
        } else {
            0
        };
        let (win32, specific) = match exit {
            Exit::Success => (NO_ERROR, 0),
            Exit::Failure => (ERROR_SERVICE_SPECIFIC_ERROR, 1),
        };
        let status = SERVICE_STATUS {
            dwServiceType: SERVICE_WIN32_OWN_PROCESS,
            dwCurrentState: state,
            dwControlsAccepted: if state == SERVICE_RUNNING {
                SERVICE_ACCEPT_STOP | SERVICE_ACCEPT_SHUTDOWN
            } else {
                0
            },
            dwWin32ExitCode: win32,
            dwServiceSpecificExitCode: specific,
            dwCheckPoint: *checkpoint,
            dwWaitHint: if pending {
                u32::try_from(wait_hint.as_millis()).unwrap_or(u32::MAX)
            } else {
                0
            },
        };
        // SAFETY: the handle came from `RegisterServiceCtrlHandlerExW` and
        // `status` is a complete structure that outlives the call.
        if unsafe { SetServiceStatus(self.handle.0, &raw const status) } == 0 {
            Err(last_error())
        } else {
            Ok(())
        }
    }

    pub(super) fn running(&self) -> io::Result<()> {
        self.set(SERVICE_RUNNING, Exit::Success, Duration::ZERO)
    }

    pub(super) fn stopping(&self) -> io::Result<()> {
        self.set(SERVICE_STOP_PENDING, Exit::Success, self.stop_wait_hint)
    }
}

pub(super) fn run<A>(
    host: ServiceHost,
    runtime: &Arc<Runtime>,
    adapter: A,
) -> Result<(), ServiceHostError>
where
    A: Dispatch + Plugin,
{
    if STARTED.swap(true, Ordering::AcqRel) {
        return Err(ServiceHostError::Dispatcher(io::Error::new(
            io::ErrorKind::AlreadyExists,
            "a service host already ran in this process",
        )));
    }
    let (result_tx, result_rx) = flume::bounded(1);
    let runtime = Arc::clone(runtime);
    let name = host.name.clone();
    let _ = STOP_WAIT_HINT.set(host.stop_timeout);
    let job: Job = Box::new(move |setup| {
        let result = host.serve(&runtime, adapter, setup);
        let ok = result.is_ok();
        // `run` holds the receiver until the dispatcher returns.
        let _ = result_tx.send(result);
        ok
    });
    *JOB.lock().unwrap_or_else(PoisonError::into_inner) = Some(job);
    let wide_name: Vec<u16> = name.encode_utf16().chain(Some(0)).collect();
    let name_ptr = NAME.get_or_init(|| wide_name).as_ptr();
    let table = [
        SERVICE_TABLE_ENTRYW {
            // The SCM only reads it.
            lpServiceName: name_ptr.cast_mut(),
            lpServiceProc: Some(service_main),
        },
        SERVICE_TABLE_ENTRYW {
            lpServiceName: std::ptr::null_mut(),
            lpServiceProc: None,
        },
    ];
    // SAFETY: a null-terminated table whose name lives in a static; the
    // call blocks until the service stopped.
    if unsafe { StartServiceCtrlDispatcherW(table.as_ptr()) } != 0 {
        return result_rx.try_recv().unwrap_or_else(|_| {
            Err(ServiceHostError::Dispatcher(io::Error::other(
                "the service stopped before it ran",
            )))
        });
    }
    let err = last_error();
    if err.raw_os_error() != Some(ERROR_FAILED_SERVICE_CONTROLLER_CONNECT.cast_signed()) {
        return Err(ServiceHostError::Dispatcher(err));
    }
    foreground(&name)?;
    result_rx.try_recv().unwrap_or_else(|_| {
        Err(ServiceHostError::Dispatcher(io::Error::other(
            "the service did not run",
        )))
    })
}

/// Not started by the SCM: run on this thread, Ctrl+C stops.
fn foreground(name: &str) -> Result<(), ServiceHostError> {
    let Some(job) = JOB.lock().unwrap_or_else(PoisonError::into_inner).take() else {
        return Ok(());
    };
    let (trigger, stop) = StopTrigger::pair();
    let _ = RUNNING.set(trigger.clone());
    // SAFETY: `console_handler` matches `PHANDLER_ROUTINE` and stays valid
    // for the life of the process.
    if unsafe { SetConsoleCtrlHandler(Some(console_handler), 1) } == 0 {
        return Err(ServiceHostError::Signals(last_error()));
    }
    tracing::debug!(target: "istmo.service", name, "service running in the foreground");
    // The outcome travels through the job's channel.
    job(Setup {
        manager: ServiceManager::Foreground,
        notifier: Notifier::None,
        watchdog: None,
        trigger,
        stop,
    });
    Ok(())
}

/// Ctrl+C, Ctrl+Break, console close, logoff and shutdown.
unsafe extern "system" fn console_handler(_ctrl_type: u32) -> i32 {
    RUNNING.get().map_or(0, |trigger| {
        trigger.trigger();
        1
    })
}

/// `ServiceMain`, on a thread the dispatcher created.
unsafe extern "system" fn service_main(_argc: u32, _argv: *mut PWSTR) {
    let Some(job) = JOB.lock().unwrap_or_else(PoisonError::into_inner).take() else {
        return;
    };
    let name = NAME.get().map_or(std::ptr::null(), Vec::as_ptr);
    // SAFETY: the name lives in a static; `control_handler` matches
    // `LPHANDLER_FUNCTION_EX` and stays valid for the life of the process.
    let handle =
        unsafe { RegisterServiceCtrlHandlerExW(name, Some(control_handler), std::ptr::null()) };
    if handle.is_null() {
        tracing::error!(target: "istmo.service", err = %last_error(), "RegisterServiceCtrlHandlerExW failed");
        return;
    }
    let status = Status {
        handle: StatusHandle(handle),
        checkpoint: Mutex::new(0),
        stop_wait_hint: STOP_WAIT_HINT
            .get()
            .copied()
            .unwrap_or(Duration::from_secs(30)),
    };
    if let Err(err) = status.set(SERVICE_START_PENDING, Exit::Success, START_WAIT_HINT) {
        tracing::warn!(target: "istmo.service", %err, "could not report the service as starting");
    }
    let status = Arc::new(status);
    let (trigger, stop) = StopTrigger::pair();
    let _ = RUNNING.set(trigger.clone());
    let succeeded = job(Setup {
        manager: ServiceManager::WindowsScm,
        notifier: Notifier::Scm(Arc::clone(&status)),
        watchdog: None,
        trigger,
        stop,
    });
    let exit = if succeeded {
        Exit::Success
    } else {
        Exit::Failure
    };
    if let Err(err) = status.set(SERVICE_STOPPED, exit, Duration::ZERO) {
        tracing::warn!(target: "istmo.service", %err, "could not report the service as stopped");
    }
}

/// `HandlerEx`, on the dispatcher thread.
unsafe extern "system" fn control_handler(
    control: u32,
    _event_type: u32,
    _event_data: *mut c_void,
    _context: *mut c_void,
) -> u32 {
    match control {
        SERVICE_CONTROL_STOP | SERVICE_CONTROL_SHUTDOWN => {
            if let Some(trigger) = RUNNING.get() {
                trigger.trigger();
            }
            NO_ERROR
        }
        SERVICE_CONTROL_INTERROGATE => NO_ERROR,
        _ => ERROR_CALL_NOT_IMPLEMENTED,
    }
}
