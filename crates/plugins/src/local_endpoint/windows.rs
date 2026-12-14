//! Named-pipe endpoint.
//!
//! - **Ownership** is decided by `FILE_FLAG_FIRST_PIPE_INSTANCE`:
//!   creating the first instance of a name is atomic, so two
//!   simultaneous claims cannot both own the name.
//! - **Name** — per-user endpoints are
//!   `\\.\pipe\istmo-<hash>-<user SID>-<session>`: the pipe namespace is
//!   machine-wide; the SID (unlike `%USERNAME%`) is unique and cannot be
//!   spoofed by the environment, and the session keeps the same user's
//!   RDP and console desktops apart. System endpoints are
//!   `\\.\pipe\<name>`, one name for every user.
//! - **Trust** — the pipe gets an explicit DACL (the default one also
//!   lets everyone read, enough to occupy the server):
//!   per-user endpoints grant the user and `SYSTEM`; system endpoints
//!   grant `SYSTEM`, administrators and the server's user everything and
//!   the policy's clients read/write only, never the right to create
//!   pipe instances. `PIPE_REJECT_REMOTE_CLIENTS` keeps SMB clients out.
//!   The server reads each request, impersonates the client to read its
//!   token (user, enabled groups) and checks it against the access
//!   policy before handling it. Another user could still create a pipe
//!   with the name first: a requester opens it with
//!   `SECURITY_IDENTIFICATION` (the server cannot act as it) and checks
//!   who serves it before it sends anything — the same user for a
//!   per-user endpoint, the pipe's owner for a system one.
//! - **Liveness** — each client is served on its own thread, so the
//!   accept loop is back in `ConnectNamedPipe` right away and a stalled
//!   client only parks its own thread. Synchronous pipe reads have no
//!   timeout; such a thread stays parked until the client goes away.
//!   Shutdown never joins the loop: it flags it, nudges it with one
//!   connection and lets the thread end on its own, so quitting the app
//!   cannot hang on the pipe.

use std::fs::{File, OpenOptions};
use std::io;
use std::os::windows::fs::OpenOptionsExt;
use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread;

use windows_sys::Win32::Foundation::{
    ERROR_ACCESS_DENIED, ERROR_FILE_NOT_FOUND, ERROR_INSUFFICIENT_BUFFER, ERROR_NONE_MAPPED,
    ERROR_PIPE_BUSY, ERROR_PIPE_CONNECTED, HANDLE, INVALID_HANDLE_VALUE, LocalFree,
};
use windows_sys::Win32::Security::Authorization::{
    ConvertSidToStringSidW, ConvertStringSecurityDescriptorToSecurityDescriptorW,
    ConvertStringSidToSidW, GetSecurityInfo, SDDL_REVISION_1, SE_KERNEL_OBJECT,
};
use windows_sys::Win32::Security::{
    GetTokenInformation, LookupAccountNameW, OWNER_SECURITY_INFORMATION, PSECURITY_DESCRIPTOR,
    PSID, RevertToSelf, SECURITY_ATTRIBUTES, SID_AND_ATTRIBUTES, SID_NAME_USE, SidTypeAlias,
    SidTypeGroup, SidTypeWellKnownGroup, TOKEN_GROUPS, TOKEN_INFORMATION_CLASS, TOKEN_QUERY,
    TOKEN_USER, TokenGroups, TokenUser,
};
use windows_sys::Win32::Storage::FileSystem::{
    FILE_FLAG_FIRST_PIPE_INSTANCE, FILE_GENERIC_READ, FILE_WRITE_DATA, PIPE_ACCESS_DUPLEX,
    SECURITY_IDENTIFICATION,
};
use windows_sys::Win32::System::Pipes::{
    ConnectNamedPipe, CreateNamedPipeW, GetNamedPipeClientProcessId, GetNamedPipeServerProcessId,
    ImpersonateNamedPipeClient, PIPE_READMODE_BYTE, PIPE_REJECT_REMOTE_CLIENTS, PIPE_TYPE_BYTE,
    PIPE_UNLIMITED_INSTANCES, PIPE_WAIT,
};
use windows_sys::Win32::System::RemoteDesktop::ProcessIdToSessionId;
use windows_sys::Win32::System::SystemServices::{SE_GROUP_ENABLED, SE_GROUP_USE_FOR_DENY_ONLY};
use windows_sys::Win32::System::Threading::{
    GetCurrentProcess, GetCurrentProcessId, GetCurrentThread, OpenProcess, OpenProcessToken,
    OpenThreadToken, PROCESS_QUERY_LIMITED_INFORMATION,
};

use super::credentials::{ADMINISTRATORS_SID, Gate, SYSTEM_SID};
use super::{
    AccessPolicy, CONNECT_ATTEMPTS, CONNECT_BACKOFF, ClientSlots, EndpointError, EndpointName,
    GroupId, Handler, Limits, PeerCredentials, UserId, answer, exchange, read_frame,
};

const PIPE_BUFFER: u32 = 64 * 1024;
/// What clients of a system endpoint may do: read, write and read the
/// pipe's security (to check its owner), but not create instances
/// (`FILE_CREATE_PIPE_INSTANCE` is part of `FILE_GENERIC_WRITE`).
const CLIENT_ACCESS: u32 = FILE_GENERIC_READ | FILE_WRITE_DATA;

/// Win32 error codes are `u32`; `io::Error` stores them as `i32`.
fn is_os_error(err: &io::Error, code: u32) -> bool {
    err.raw_os_error().and_then(|raw| u32::try_from(raw).ok()) == Some(code)
}

/// `io::Error` of a call that returns its `WIN32_ERROR` instead of
/// setting the thread's last error.
fn win32_error(code: u32) -> io::Error {
    io::Error::from_raw_os_error(code.cast_signed())
}

fn wide(name: &str) -> Vec<u16> {
    name.encode_utf16().chain(std::iter::once(0)).collect()
}

/// Take ownership of a handle a Win32 call returned, `Err` when it
/// reports failure (`null` or `INVALID_HANDLE_VALUE`).
fn owned(handle: HANDLE) -> io::Result<OwnedHandle> {
    if handle.is_null() || handle == INVALID_HANDLE_VALUE {
        return Err(io::Error::last_os_error());
    }
    // SAFETY: the handle is valid and was just returned to us, so
    // nothing else owns it.
    Ok(unsafe { OwnedHandle::from_raw_handle(handle) })
}

/// String form (`S-1-5-21-…`) of a SID.
///
/// # Safety
///
/// `sid` must point at a valid SID for the duration of the call.
unsafe fn sid_string(sid: PSID) -> io::Result<String> {
    let mut text: windows_sys::core::PWSTR = std::ptr::null_mut();
    // SAFETY: `sid` is valid (caller contract); `text` receives a
    // `LocalAlloc`ed, NUL-terminated string that is freed below.
    if unsafe { ConvertSidToStringSidW(sid, &raw mut text) } == 0 {
        return Err(io::Error::last_os_error());
    }
    let mut len = 0;
    // SAFETY: `text` is NUL-terminated (see above), so every unit up to
    // the terminator is readable.
    while unsafe { *text.add(len) } != 0 {
        len += 1;
    }
    // SAFETY: `len` UTF-16 units before the terminator are readable.
    let string = String::from_utf16_lossy(unsafe { std::slice::from_raw_parts(text, len) });
    // SAFETY: `text` came from `LocalAlloc` inside the conversion and is
    // not used afterwards.
    unsafe { LocalFree(text.cast()) };
    Ok(string)
}

/// Canonical spelling of a string SID, `Err` when it is not one.
pub(super) fn canonical_sid(sid: &str) -> io::Result<String> {
    let text = wide(sid);
    let mut binary: PSID = std::ptr::null_mut();
    // SAFETY: `text` is NUL-terminated and outlives the call; `binary`
    // receives a `LocalAlloc`ed SID freed below.
    if unsafe { ConvertStringSidToSidW(text.as_ptr(), &raw mut binary) } == 0 {
        return Err(io::Error::last_os_error());
    }
    // SAFETY: the conversion produced a valid SID.
    let canonical = unsafe { sid_string(binary) };
    // SAFETY: `binary` came from `LocalAlloc` and is not used afterwards.
    unsafe { LocalFree(binary) };
    canonical
}

/// Variable-size token information of `class`, in a buffer aligned for
/// the structures it starts with.
fn token_information(token: HANDLE, class: TOKEN_INFORMATION_CLASS) -> io::Result<Vec<u64>> {
    let mut len = 0_u32;
    // SAFETY: a null buffer with length 0 asks for the required size.
    let sized = unsafe { GetTokenInformation(token, class, std::ptr::null_mut(), 0, &raw mut len) };
    if sized == 0 {
        let err = io::Error::last_os_error();
        if !is_os_error(&err, ERROR_INSUFFICIENT_BUFFER) {
            return Err(err);
        }
    }
    // `u64` storage keeps the structure headers pointer-aligned.
    let mut buffer = vec![0_u64; (len as usize).div_ceil(size_of::<u64>())];
    // SAFETY: `buffer` holds at least `len` writable bytes.
    let ok =
        unsafe { GetTokenInformation(token, class, buffer.as_mut_ptr().cast(), len, &raw mut len) };
    if ok == 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(buffer)
}

/// String SID of the user a token belongs to.
fn token_user(token: HANDLE) -> io::Result<String> {
    let buffer = token_information(token, TokenUser)?;
    // SAFETY: on success the buffer starts with a `TOKEN_USER` whose SID
    // points inside the same buffer, which outlives this read.
    unsafe { sid_string((*buffer.as_ptr().cast::<TOKEN_USER>()).User.Sid) }
}

/// String SIDs of the groups a token uses for access checks: enabled and
/// not deny-only (a non-elevated UAC token holds `Administrators` as
/// deny-only).
fn token_groups(token: HANDLE) -> io::Result<Vec<String>> {
    let buffer = token_information(token, TokenGroups)?;
    let header = buffer.as_ptr().cast::<TOKEN_GROUPS>();
    // SAFETY: on success the buffer starts with a `TOKEN_GROUPS` followed
    // by `GroupCount` entries, all inside the buffer.
    let groups = unsafe {
        std::slice::from_raw_parts(
            (&raw const (*header).Groups).cast::<SID_AND_ATTRIBUTES>(),
            (*header).GroupCount as usize,
        )
    };
    let enabled = SE_GROUP_ENABLED.cast_unsigned();
    let deny_only = SE_GROUP_USE_FOR_DENY_ONLY.cast_unsigned();
    groups
        .iter()
        .filter(|group| group.Attributes & enabled != 0 && group.Attributes & deny_only == 0)
        // SAFETY: every entry's SID points inside the buffer.
        .map(|group| unsafe { sid_string(group.Sid) })
        .collect()
}

/// String SID of the user a process runs as.
fn process_user_sid(process: HANDLE) -> io::Result<String> {
    let mut token: HANDLE = std::ptr::null_mut();
    // SAFETY: `process` is a valid process handle with query access;
    // `token` is a valid out-pointer.
    if unsafe { OpenProcessToken(process, TOKEN_QUERY, &raw mut token) } == 0 {
        return Err(io::Error::last_os_error());
    }
    let token = owned(token)?;
    token_user(token.as_raw_handle())
}

fn current_user_sid() -> io::Result<String> {
    // SAFETY: returns the pseudo-handle of the current process, which
    // needs no closing.
    process_user_sid(unsafe { GetCurrentProcess() })
}

pub(super) fn current_user() -> Result<UserId, EndpointError> {
    current_user_sid()
        .map(UserId::from_canonical_sid)
        .map_err(EndpointError::io("reading the user SID"))
}

/// SID of the group named `name` (`DOMAIN\name` or a local / well-known
/// group name).
pub(super) fn lookup_group(name: &str) -> Result<GroupId, EndpointError> {
    let unknown = || EndpointError::UnknownGroup(name.to_owned());
    let account = wide(name);
    let (mut sid_len, mut domain_len) = (0_u32, 0_u32);
    let mut kind: SID_NAME_USE = 0;
    // SAFETY: null buffers with zero lengths ask for the sizes.
    let sized = unsafe {
        LookupAccountNameW(
            std::ptr::null(),
            account.as_ptr(),
            std::ptr::null_mut(),
            &raw mut sid_len,
            std::ptr::null_mut(),
            &raw mut domain_len,
            &raw mut kind,
        )
    };
    if sized == 0 {
        let err = io::Error::last_os_error();
        if is_os_error(&err, ERROR_NONE_MAPPED) {
            return Err(unknown());
        }
        if !is_os_error(&err, ERROR_INSUFFICIENT_BUFFER) {
            return Err(EndpointError::io("looking up the group")(err));
        }
    }
    let mut sid = vec![0_u64; (sid_len as usize).div_ceil(size_of::<u64>())];
    let mut domain = vec![0_u16; domain_len as usize];
    // SAFETY: `sid` holds `sid_len` writable bytes and `domain`
    // `domain_len` units, the sizes the first call asked for.
    let ok = unsafe {
        LookupAccountNameW(
            std::ptr::null(),
            account.as_ptr(),
            sid.as_mut_ptr().cast(),
            &raw mut sid_len,
            domain.as_mut_ptr(),
            &raw mut domain_len,
            &raw mut kind,
        )
    };
    if ok == 0 {
        let err = io::Error::last_os_error();
        return Err(if is_os_error(&err, ERROR_NONE_MAPPED) {
            unknown()
        } else {
            EndpointError::io("looking up the group")(err)
        });
    }
    if ![SidTypeGroup, SidTypeAlias, SidTypeWellKnownGroup].contains(&kind) {
        return Err(unknown());
    }
    // SAFETY: the lookup wrote a valid SID into `sid`.
    unsafe { sid_string(sid.as_mut_ptr().cast()) }
        .map(GroupId::from_canonical_sid)
        .map_err(EndpointError::io("reading the group SID"))
}

/// Whether the process with `pid` runs as `sid`.
fn process_runs_as(pid: u32, sid: &str) -> io::Result<bool> {
    // SAFETY: plain call; the result is checked by `owned`.
    let process = owned(unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid) })?;
    Ok(process_user_sid(process.as_raw_handle())? == sid)
}

/// Whether the process serving `pipe` (client end) runs as `sid`.
fn server_runs_as(pipe: &File, sid: &str) -> io::Result<bool> {
    let mut pid = 0_u32;
    // SAFETY: `pipe` is the client end of a named pipe; `pid` is a
    // valid out-pointer.
    if unsafe { GetNamedPipeServerProcessId(pipe.as_raw_handle(), &raw mut pid) } == 0 {
        return Err(io::Error::last_os_error());
    }
    process_runs_as(pid, sid)
}

/// Owner SID of the pipe `pipe` (client end) is connected to: the user
/// who created its first instance. A non-administrator cannot make
/// anyone else the owner, so `SYSTEM` or `Administrators` here proves a
/// privileged server — unlike its process token, which an ordinary user
/// may not open.
fn pipe_owner(pipe: &File) -> io::Result<String> {
    let mut owner: PSID = std::ptr::null_mut();
    let mut descriptor: PSECURITY_DESCRIPTOR = std::ptr::null_mut();
    // SAFETY: the handle was opened with `READ_CONTROL`; `owner` and
    // `descriptor` are valid out-pointers; `owner` points into
    // `descriptor`, a `LocalAlloc`ed block freed below.
    let status = unsafe {
        GetSecurityInfo(
            pipe.as_raw_handle(),
            SE_KERNEL_OBJECT,
            OWNER_SECURITY_INFORMATION,
            &raw mut owner,
            std::ptr::null_mut(),
            std::ptr::null_mut(),
            std::ptr::null_mut(),
            &raw mut descriptor,
        )
    };
    if status != 0 {
        return Err(win32_error(status));
    }
    // SAFETY: `owner` points into the live descriptor.
    let sid = unsafe { sid_string(owner) };
    // SAFETY: allocated by `GetSecurityInfo`, not used afterwards.
    unsafe { LocalFree(descriptor) };
    sid
}

/// Reverts the thread to its own identity when dropped.
struct Impersonation;

impl Drop for Impersonation {
    fn drop(&mut self) {
        // SAFETY: plain call on the current thread.
        if unsafe { RevertToSelf() } == 0 {
            // A thread that keeps running as the client must not serve
            // anyone else: stop the process.
            tracing::error!(
                target: "istmo.endpoint",
                err = %io::Error::last_os_error(),
                "could not stop impersonating a pipe client"
            );
            std::process::abort();
        }
    }
}

/// Credentials of the client connected to `pipe` (server end). The
/// client must have written to the pipe already: Windows refuses to
/// impersonate it before.
fn client_credentials(pipe: &File) -> io::Result<PeerCredentials> {
    let token = {
        // SAFETY: `pipe` is the server end of a connected named pipe.
        if unsafe { ImpersonateNamedPipeClient(pipe.as_raw_handle()) } == 0 {
            return Err(io::Error::last_os_error());
        }
        let _revert = Impersonation;
        let mut token: HANDLE = std::ptr::null_mut();
        // SAFETY: the pseudo-handle of the current thread needs no
        // closing; `token` is a valid out-pointer. `OpenAsSelf` checks
        // access as the server, not as the client.
        let ok = unsafe { OpenThreadToken(GetCurrentThread(), TOKEN_QUERY, 1, &raw mut token) };
        if ok == 0 {
            return Err(io::Error::last_os_error());
        }
        owned(token)?
    };
    let user = token_user(token.as_raw_handle())?;
    let groups = token_groups(token.as_raw_handle())?;
    let mut pid = 0_u32;
    // SAFETY: `pipe` is the server end of a connected named pipe; `pid`
    // is a valid out-pointer.
    let has_pid = unsafe { GetNamedPipeClientProcessId(pipe.as_raw_handle(), &raw mut pid) } != 0;
    Ok(PeerCredentials::new(
        UserId::from_canonical_sid(user),
        groups
            .into_iter()
            .map(GroupId::from_canonical_sid)
            .collect(),
        has_pid.then_some(pid),
    ))
}

fn current_session() -> io::Result<u32> {
    let mut session = 0_u32;
    // SAFETY: `session` is a valid out-pointer; `GetCurrentProcessId`
    // cannot fail.
    if unsafe { ProcessIdToSessionId(GetCurrentProcessId(), &raw mut session) } == 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(session)
}

/// Who an endpoint serves.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Scope {
    /// Processes of the current user in the current session.
    User,
    /// Any local process the policy admits.
    System,
}

/// Pipe of one endpoint name and its DACL.
#[derive(Debug, Clone)]
pub(super) struct Location {
    path: String,
    wide: Vec<u16>,
    /// SDDL of the pipe's security descriptor.
    sddl: String,
    /// String SID of this process's user.
    me: String,
    scope: Scope,
}

impl Location {
    /// The per-user endpoint `name`.
    pub(super) fn user(name: &EndpointName) -> Result<Self, EndpointError> {
        let me = current_user_sid().map_err(EndpointError::io("reading the user SID"))?;
        let session = current_session().map_err(EndpointError::io("reading the session"))?;
        let path = format!(r"\\.\pipe\{}-{me}-{session}", name.stem());
        Ok(Self {
            wide: wide(&path),
            path,
            // Full access for the user and `SYSTEM`, nothing for anyone
            // else (`P` blocks inherited entries).
            sddl: format!("D:P(A;;GA;;;{me})(A;;GA;;;SY)"),
            me,
            scope: Scope::User,
        })
    }

    /// The system endpoint `name`, open to `policy`.
    pub(super) fn system(
        name: &EndpointName,
        policy: &AccessPolicy,
    ) -> Result<Self, EndpointError> {
        let me = current_user_sid().map_err(EndpointError::io("reading the user SID"))?;
        let path = format!(r"\\.\pipe\{name}");
        let client = match policy {
            // Authenticated users: every logged-on account, not anonymous.
            AccessPolicy::AnyUser | AccessPolicy::Custom(_) => Some("AU"),
            AccessPolicy::Group(group) => Some(group.sid()),
            AccessPolicy::SameUser | AccessPolicy::AdminsOnly => None,
        };
        let client_ace = client
            .map(|client| format!("(A;;0x{CLIENT_ACCESS:x};;;{client})"))
            .unwrap_or_default();
        let sddl = format!("D:P(A;;GA;;;SY)(A;;GA;;;BA)(A;;GA;;;{me}){client_ace}");
        Ok(Self {
            wide: wide(&path),
            path,
            sddl,
            me,
            scope: Scope::System,
        })
    }

    /// Open the client end. `SECURITY_IDENTIFICATION` (std adds
    /// `SECURITY_SQOS_PRESENT`) lets the server learn who we are but
    /// never act as us, in case the pipe belongs to an impostor.
    fn open_client(&self) -> io::Result<File> {
        let mut options = OpenOptions::new();
        options
            .read(true)
            .write(true)
            .security_qos_flags(SECURITY_IDENTIFICATION);
        if self.scope == Scope::System {
            // Ask for no more than the DACL grants clients.
            options.access_mode(CLIENT_ACCESS);
        }
        options.open(&self.path)
    }

    /// Whether the process serving `pipe` may answer us.
    fn trusts_server(&self, pipe: &File) -> io::Result<bool> {
        match self.scope {
            Scope::User => server_runs_as(pipe, &self.me),
            Scope::System => {
                let owner = pipe_owner(pipe)?;
                Ok(owner == SYSTEM_SID || owner == ADMINISTRATORS_SID || owner == self.me)
            }
        }
    }
}

/// Security descriptor of the pipe, built from the location's SDDL.
#[derive(Debug)]
struct PipeSecurity(PSECURITY_DESCRIPTOR);

// SAFETY: the descriptor is an immutable `LocalAlloc` block owned only by
// this value; Win32 reads it from any thread.
unsafe impl Send for PipeSecurity {}

impl PipeSecurity {
    fn new(sddl: &str) -> io::Result<Self> {
        let sddl = wide(sddl);
        let mut descriptor: PSECURITY_DESCRIPTOR = std::ptr::null_mut();
        // SAFETY: `sddl` is NUL-terminated and outlives the call;
        // `descriptor` receives a `LocalAlloc`ed block freed in `Drop`.
        let ok = unsafe {
            ConvertStringSecurityDescriptorToSecurityDescriptorW(
                sddl.as_ptr(),
                SDDL_REVISION_1,
                &raw mut descriptor,
                std::ptr::null_mut(),
            )
        };
        if ok == 0 {
            return Err(io::Error::last_os_error());
        }
        Ok(Self(descriptor))
    }

    fn attributes(&self) -> SECURITY_ATTRIBUTES {
        SECURITY_ATTRIBUTES {
            nLength: u32::try_from(size_of::<SECURITY_ATTRIBUTES>()).unwrap_or(u32::MAX),
            lpSecurityDescriptor: self.0,
            bInheritHandle: 0,
        }
    }
}

impl Drop for PipeSecurity {
    fn drop(&mut self) {
        // SAFETY: the block came from `LocalAlloc` in the conversion and
        // nothing references it after this value.
        unsafe { LocalFree(self.0) };
    }
}

/// Create one server instance of the pipe. `first` asks for exclusive
/// ownership of the name.
fn create_instance(name: &[u16], security: &PipeSecurity, first: bool) -> io::Result<OwnedHandle> {
    let open_mode = PIPE_ACCESS_DUPLEX
        | if first {
            FILE_FLAG_FIRST_PIPE_INSTANCE
        } else {
            0
        };
    let attributes = security.attributes();
    // SAFETY: `name` is a NUL-terminated UTF-16 string and `attributes`
    // points at a live descriptor; both outlive the call. The returned
    // handle is checked by `owned`.
    owned(unsafe {
        CreateNamedPipeW(
            name.as_ptr(),
            open_mode,
            PIPE_TYPE_BYTE | PIPE_READMODE_BYTE | PIPE_WAIT | PIPE_REJECT_REMOTE_CLIENTS,
            PIPE_UNLIMITED_INSTANCES,
            PIPE_BUFFER,
            PIPE_BUFFER,
            0,
            &raw const attributes,
        )
    })
}

/// Block until a client connects to `instance`.
fn wait_for_client(instance: &OwnedHandle) -> io::Result<()> {
    // SAFETY: the handle is a valid server end of a pipe opened without
    // `FILE_FLAG_OVERLAPPED`, so a null `OVERLAPPED` is allowed.
    let ok = unsafe { ConnectNamedPipe(instance.as_raw_handle(), std::ptr::null_mut()) };
    if ok != 0 {
        return Ok(());
    }
    let err = io::Error::last_os_error();
    // The client connected between `CreateNamedPipeW` and here.
    if is_os_error(&err, ERROR_PIPE_CONNECTED) {
        Ok(())
    } else {
        Err(err)
    }
}

#[derive(Debug)]
pub(super) struct Endpoint {
    location: Location,
    security: PipeSecurity,
    first: OwnedHandle,
}

#[derive(Debug)]
pub(super) enum Claim {
    Owner(Endpoint),
    Taken,
}

pub(super) fn claim(location: Location) -> Result<Claim, EndpointError> {
    let security =
        PipeSecurity::new(&location.sddl).map_err(EndpointError::io("building the pipe DACL"))?;
    match create_instance(&location.wide, &security, true) {
        Ok(first) => Ok(Claim::Owner(Endpoint {
            location,
            security,
            first,
        })),
        Err(err) if is_os_error(&err, ERROR_ACCESS_DENIED) => Ok(Claim::Taken),
        Err(err) => Err(EndpointError::io("creating the pipe")(err)),
    }
}

pub(super) fn request(
    location: &Location,
    limits: &Limits,
    body: &[u8],
) -> Result<Vec<u8>, EndpointError> {
    let location = location.clone();
    let limits = *limits;
    let body = body.to_vec();
    // Synchronous pipe handles have no read timeout: run the exchange on
    // a helper thread and stop waiting if the owner hangs. A thread left
    // behind ends once the owner answers or closes the pipe.
    let (tx, rx) = flume::bounded(1);
    thread::Builder::new()
        .name("istmo-endpoint-request".to_owned())
        .spawn(move || {
            let _ = tx.send(connect_and_exchange(&location, &limits, &body));
        })
        .map_err(EndpointError::io("spawning the request thread"))?;
    let deadline = limits.reply_wait + CONNECT_BACKOFF * CONNECT_ATTEMPTS;
    rx.recv_timeout(deadline)
        .unwrap_or(Err(EndpointError::NoReply))
}

fn connect_and_exchange(
    location: &Location,
    limits: &Limits,
    body: &[u8],
) -> Result<Vec<u8>, EndpointError> {
    for _ in 0..CONNECT_ATTEMPTS {
        match location.open_client() {
            Ok(mut pipe) => {
                let trusted = location
                    .trusts_server(&pipe)
                    .map_err(EndpointError::io("checking who serves the pipe"))?;
                if !trusted {
                    return Err(EndpointError::ForeignOwner);
                }
                return exchange(&mut pipe, body, limits);
            }
            Err(err)
                if is_os_error(&err, ERROR_PIPE_BUSY)
                    || is_os_error(&err, ERROR_FILE_NOT_FOUND) =>
            {
                thread::sleep(CONNECT_BACKOFF);
            }
            Err(err) if is_os_error(&err, ERROR_ACCESS_DENIED) => {
                return Err(EndpointError::AccessDenied);
            }
            Err(err) => {
                return Err(EndpointError::io("connecting to the endpoint")(err));
            }
        }
    }
    Err(EndpointError::NotListening)
}

struct Shared {
    stop: AtomicBool,
    alive: AtomicBool,
    slots: ClientSlots,
    limits: Limits,
    handler: Handler,
    gate: Gate,
}

impl std::fmt::Debug for Shared {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Shared")
            .field("stop", &self.stop)
            .field("alive", &self.alive)
            .field("slots", &self.slots)
            .field("limits", &self.limits)
            .field("gate", &self.gate)
            .finish_non_exhaustive()
    }
}

#[derive(Debug)]
pub(super) struct Server {
    shared: Arc<Shared>,
    location: Location,
}

impl Server {
    pub(super) fn spawn(
        endpoint: Endpoint,
        limits: Limits,
        handler: Handler,
        gate: Gate,
    ) -> Result<Self, EndpointError> {
        let shared = Arc::new(Shared {
            stop: AtomicBool::new(false),
            alive: AtomicBool::new(true),
            slots: ClientSlots::new(limits.max_clients),
            limits,
            handler,
            gate,
        });
        let location = endpoint.location.clone();
        thread::Builder::new()
            .name("istmo-endpoint".to_owned())
            .spawn({
                let shared = Arc::clone(&shared);
                move || {
                    serve(endpoint, &shared);
                    shared.alive.store(false, Ordering::Release);
                }
            })
            .map_err(EndpointError::io("spawning the endpoint thread"))?;
        Ok(Self { shared, location })
    }

    pub(super) fn is_alive(&self) -> bool {
        self.shared.alive.load(Ordering::Acquire)
    }
}

fn serve(endpoint: Endpoint, shared: &Arc<Shared>) {
    let Endpoint {
        location,
        security,
        first,
    } = endpoint;
    let mut pending = first;
    while !shared.stop.load(Ordering::Acquire) {
        let connected = wait_for_client(&pending);
        if shared.stop.load(Ordering::Acquire) {
            break;
        }
        // Keep one instance listening while this client is served, so
        // a requester in between never sees "no such pipe" and claims
        // the name. The old instance closes only after the new one
        // exists.
        let next = match create_instance(&location.wide, &security, false) {
            Ok(next) => next,
            Err(err) => {
                tracing::warn!(target: "istmo.endpoint", %err, "creating a pipe instance failed");
                break;
            }
        };
        let client = std::mem::replace(&mut pending, next);
        match connected {
            Ok(()) => spawn_client(File::from(client), shared),
            Err(err) => {
                // e.g. `ERROR_NO_DATA`: the client left before we
                // accepted; its instance is dropped and replaced.
                tracing::debug!(target: "istmo.endpoint", %err, "waiting for a client failed");
                thread::sleep(CONNECT_BACKOFF);
            }
        }
    }
}

fn spawn_client(mut pipe: File, shared: &Arc<Shared>) {
    let Some(slot) = shared.slots.take() else {
        tracing::warn!(target: "istmo.endpoint", "too many requests at once; dropping one");
        return;
    };
    let shared = Arc::clone(shared);
    let spawned = thread::Builder::new()
        .name("istmo-endpoint-client".to_owned())
        .spawn(move || {
            let _slot = slot;
            // Stopping: no reply, so the requester can retry and reach
            // the next owner once this process lets go of the name.
            if shared.stop.load(Ordering::Acquire) {
                return;
            }
            if let Err(err) = serve_client(&mut pipe, &shared) {
                tracing::warn!(target: "istmo.endpoint", %err, "rejected a request");
            }
        });
    if let Err(err) = spawned {
        tracing::warn!(target: "istmo.endpoint", %err, "spawning a client thread");
    }
}

/// Read the request, check who sent it, answer. The DACL already limits
/// who can connect; the policy check sits next to the handler it
/// protects.
fn serve_client(pipe: &mut File, shared: &Shared) -> Result<(), EndpointError> {
    let request = read_frame(pipe, shared.limits.max_message_len)?;
    let peer = match client_credentials(pipe) {
        Ok(peer) => peer,
        Err(err) => {
            tracing::warn!(target: "istmo.endpoint", %err, "could not tell who connected");
            return Ok(());
        }
    };
    if !shared.gate.admits(&peer) {
        tracing::warn!(
            target: "istmo.endpoint",
            sid = peer.user().sid(),
            pid = peer.pid(),
            "refused a request the access policy does not admit"
        );
        return Ok(());
    }
    answer(
        pipe,
        &shared.handler,
        &peer,
        request,
        &shared.limits,
        |_| {},
    )?;
    // Closing a pipe discards unread data: wait until the client has read
    // the reply.
    drop(pipe.sync_all());
    Ok(())
}

impl Drop for Server {
    fn drop(&mut self) {
        self.shared.stop.store(true, Ordering::Release);
        // Wake the blocking `ConnectNamedPipe` so the loop sees the flag
        // and closes its listening instance. Not joined: if the nudge
        // loses a race the thread ends with the process instead of
        // holding up quitting.
        drop(self.location.open_client());
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn system_dacl_never_lets_clients_create_instances() {
        let name = EndpointName::try_from("rs.example.system").unwrap();
        let any = Location::system(&name, &AccessPolicy::AnyUser).unwrap();
        assert!(any.sddl.ends_with("(A;;0x12008b;;;AU)"), "{}", any.sddl);
        assert_eq!(any.path, r"\\.\pipe\rs.example.system");
        let admins = Location::system(&name, &AccessPolicy::AdminsOnly).unwrap();
        assert!(!admins.sddl.contains(";AU)"), "{}", admins.sddl);
        PipeSecurity::new(&any.sddl).unwrap();
        PipeSecurity::new(&admins.sddl).unwrap();
    }

    #[test]
    fn well_known_groups_resolve() {
        let admins = GroupId::lookup("Administrators").unwrap();
        assert_eq!(admins.sid(), ADMINISTRATORS_SID);
        assert_eq!(canonical_sid("s-1-5-32-544").unwrap(), ADMINISTRATORS_SID);
        assert!(GroupId::from_sid("not a sid").is_err());
    }

    #[test]
    fn system_endpoint_round_trip_with_credentials() {
        let name =
            EndpointName::try_from(format!("istmo-test-system-{}", std::process::id()).as_str())
                .unwrap();
        let endpoint = crate::local_endpoint::SystemEndpoint::from(name);
        let _server = endpoint
            .serve(AccessPolicy::SameUser, |peer, _| {
                Some(format!("{}:{}", peer.user(), peer.pid().unwrap_or(0)).into_bytes())
            })
            .unwrap();
        let reply = String::from_utf8(endpoint.request(b"hi").unwrap()).unwrap();
        let me = current_user_sid().unwrap();
        assert_eq!(reply, format!("{me}:{}", std::process::id()));
        assert!(matches!(
            endpoint.serve(AccessPolicy::AnyUser, |_, _| None),
            Err(EndpointError::AlreadyServed)
        ));
    }
}
