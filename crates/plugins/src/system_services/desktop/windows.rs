//! Windows: the Service Control Manager.
//!
//! Plain Win32 calls, no COM: the calling thread's apartment does not
//! matter.

use std::ptr;

use windows_sys::Win32::Foundation::{
    ERROR_ACCESS_DENIED, ERROR_SERVICE_ALREADY_RUNNING, ERROR_SERVICE_DOES_NOT_EXIST,
    ERROR_SERVICE_NEVER_STARTED, ERROR_SERVICE_NOT_ACTIVE, GetLastError, WIN32_ERROR,
};
use windows_sys::Win32::System::Services::{
    CloseServiceHandle, ControlService, OpenSCManagerW, OpenServiceW, QueryServiceStatusEx,
    SC_HANDLE, SC_MANAGER_CONNECT, SC_STATUS_PROCESS_INFO, SERVICE_CONTINUE_PENDING,
    SERVICE_CONTROL_STOP, SERVICE_PAUSE_PENDING, SERVICE_PAUSED, SERVICE_QUERY_STATUS,
    SERVICE_RUNNING, SERVICE_START, SERVICE_START_PENDING, SERVICE_STATUS, SERVICE_STATUS_PROCESS,
    SERVICE_STOP, SERVICE_STOP_PENDING, SERVICE_STOPPED, StartServiceW,
};

use crate::system_services::{SystemServiceError, SystemServiceState, SystemServiceStatus};

fn last_error() -> WIN32_ERROR {
    // SAFETY: reads the calling thread's last-error value; no arguments.
    unsafe { GetLastError() }
}

fn os_error(call: &'static str, code: WIN32_ERROR) -> SystemServiceError {
    if code == ERROR_ACCESS_DENIED {
        SystemServiceError::AccessDenied
    } else {
        let message = std::io::Error::from_raw_os_error(code.cast_signed());
        SystemServiceError::Platform(format!("{call} failed: {message}"))
    }
}

/// NUL-terminated UTF-16.
fn wide(value: &str) -> Vec<u16> {
    value.encode_utf16().chain(Some(0)).collect()
}

/// An owned `SC_HANDLE`.
struct Handle(SC_HANDLE);

impl Drop for Handle {
    fn drop(&mut self) {
        // SAFETY: the handle came from `OpenSCManagerW` or `OpenServiceW`
        // and is closed exactly once, here.
        if unsafe { CloseServiceHandle(self.0) } == 0 {
            tracing::debug!(target: "istmo.system_services", code = last_error(), "CloseServiceHandle failed");
        }
    }
}

impl Handle {
    fn manager() -> Result<Self, SystemServiceError> {
        // SAFETY: null machine and database names select the active
        // database of this machine.
        let handle = unsafe { OpenSCManagerW(ptr::null(), ptr::null(), SC_MANAGER_CONNECT) };
        if handle.is_null() {
            Err(os_error("OpenSCManagerW", last_error()))
        } else {
            Ok(Self(handle))
        }
    }

    /// The service `name`, `None` when there is none.
    fn service(&self, name: &str, access: u32) -> Result<Option<Self>, SystemServiceError> {
        let wide_name = wide(name);
        // SAFETY: `self` is an open manager handle; the name is
        // NUL-terminated and outlives the call.
        let handle = unsafe { OpenServiceW(self.0, wide_name.as_ptr(), access) };
        if !handle.is_null() {
            return Ok(Some(Self(handle)));
        }
        match last_error() {
            ERROR_SERVICE_DOES_NOT_EXIST => Ok(None),
            code => Err(os_error("OpenServiceW", code)),
        }
    }
}

fn open(name: &str, access: u32) -> Result<Handle, SystemServiceError> {
    Handle::manager()?
        .service(name, access)?
        .ok_or_else(|| SystemServiceError::NotInstalled(name.to_owned()))
}

pub(super) fn start(name: &str) -> Result<(), SystemServiceError> {
    let service = open(name, SERVICE_START)?;
    // SAFETY: an open service handle with `SERVICE_START`; no arguments.
    if unsafe { StartServiceW(service.0, 0, ptr::null()) } != 0 {
        return Ok(());
    }
    match last_error() {
        ERROR_SERVICE_ALREADY_RUNNING => Ok(()),
        code => Err(os_error("StartServiceW", code)),
    }
}

pub(super) fn stop(name: &str) -> Result<(), SystemServiceError> {
    let service = open(name, SERVICE_STOP)?;
    let mut status = SERVICE_STATUS {
        dwServiceType: 0,
        dwCurrentState: 0,
        dwControlsAccepted: 0,
        dwWin32ExitCode: 0,
        dwServiceSpecificExitCode: 0,
        dwCheckPoint: 0,
        dwWaitHint: 0,
    };
    // SAFETY: an open service handle with `SERVICE_STOP`; `status` is
    // writable for the call.
    if unsafe { ControlService(service.0, SERVICE_CONTROL_STOP, &raw mut status) } != 0 {
        return Ok(());
    }
    match last_error() {
        ERROR_SERVICE_NOT_ACTIVE => Ok(()),
        code => Err(os_error("ControlService", code)),
    }
}

pub(super) fn status(name: &str) -> Result<SystemServiceStatus, SystemServiceError> {
    let Some(service) = Handle::manager()?.service(name, SERVICE_QUERY_STATUS)? else {
        return Ok(SystemServiceStatus::NOT_INSTALLED);
    };
    let mut info = SERVICE_STATUS_PROCESS {
        dwServiceType: 0,
        dwCurrentState: 0,
        dwControlsAccepted: 0,
        dwWin32ExitCode: 0,
        dwServiceSpecificExitCode: 0,
        dwCheckPoint: 0,
        dwWaitHint: 0,
        dwProcessId: 0,
        dwServiceFlags: 0,
    };
    let mut needed = 0u32;
    let size = u32::try_from(size_of::<SERVICE_STATUS_PROCESS>())
        .expect("invariant: SERVICE_STATUS_PROCESS is a few dozen bytes");
    // SAFETY: an open service handle with `SERVICE_QUERY_STATUS`; the
    // buffer is a `SERVICE_STATUS_PROCESS`, the size this level writes.
    let ok = unsafe {
        QueryServiceStatusEx(
            service.0,
            SC_STATUS_PROCESS_INFO,
            ptr::from_mut(&mut info).cast::<u8>(),
            size,
            &raw mut needed,
        )
    };
    if ok == 0 {
        return Err(os_error("QueryServiceStatusEx", last_error()));
    }
    let state = match info.dwCurrentState {
        SERVICE_RUNNING | SERVICE_PAUSED | SERVICE_PAUSE_PENDING => SystemServiceState::Running,
        SERVICE_START_PENDING | SERVICE_CONTINUE_PENDING => SystemServiceState::Starting,
        SERVICE_STOP_PENDING => SystemServiceState::Stopping,
        SERVICE_STOPPED
            if info.dwWin32ExitCode != 0 && info.dwWin32ExitCode != ERROR_SERVICE_NEVER_STARTED =>
        {
            SystemServiceState::Failed
        }
        _ => SystemServiceState::Stopped,
    };
    Ok(SystemServiceStatus {
        state,
        pid: (info.dwProcessId != 0).then_some(info.dwProcessId),
    })
}
