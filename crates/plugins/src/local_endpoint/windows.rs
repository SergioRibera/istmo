//! Named-pipe endpoint.
//!
//! - **Ownership** is decided by `FILE_FLAG_FIRST_PIPE_INSTANCE`:
//!   creating the first instance of a name is atomic, so two
//!   simultaneous claims cannot both own the name.
//! - **Name** — per-user endpoints are
//!   `\\.\pipe\istmo-<hash>-<user SID>-<session>`: the pipe namespace is
//!   machine-wide; the SID (unlike `%USERNAME%`) is unique and cannot be
//!   spoofed by the environment, and the session keeps the same user's
//!   RDP and console desktops apart. System endpoints live where only
//!   the expected server account can create pipes:
//!   `\\.\pipe\ProtectedPrefix\Administrators\<name>` for a server
//!   running as `LocalSystem` or an administrator (the default),
//!   `ProtectedPrefix\LocalService\` / `ProtectedPrefix\NetworkService\`
//!   for those service accounts. No other user can create a pipe there,
//!   so nobody can take the name before the service starts. A server of
//!   any other configured account uses the unprotected
//!   `\\.\pipe\<name>`, which another user could create first: clients
//!   still refuse such a squatter (owner check), and the service logs
//!   who holds the name.
//! - **Trust** — the pipe gets an explicit DACL (the default one also
//!   lets everyone read, enough to occupy the server) that denies
//!   network logons outright: per-user endpoints grant the user and
//!   `SYSTEM`; system endpoints grant `SYSTEM`, administrators and the
//!   server's user everything and the policy's clients read/write only,
//!   never the right to create pipe instances.
//!   `PIPE_REJECT_REMOTE_CLIENTS` keeps SMB clients out as well. Another
//!   user could still create a pipe with the name first: a requester
//!   opens it with `SECURITY_IDENTIFICATION` (the server cannot act as
//!   it) and checks who serves it before it sends anything — the same
//!   user for a per-user endpoint, the pipe's owner for a system one.
//! - **Admission** — every connection is charged to the user of the
//!   client process (read from the process before anything is read from
//!   the pipe) against the server's caps, on the accept thread; that is
//!   only a claim. Then a thread of its own reads the 9-byte frame
//!   header, impersonates the client (Windows allows it only after
//!   reading from the pipe) and accepts its token only if it is the
//!   client process's own (same user and logon session, a process that
//!   existed when the pipe connected): a client with dynamic context
//!   tracking could otherwise present a token it borrowed. The charge
//!   moves to the confirmed user, the token is checked against the
//!   policy, and the body is read.
//! - **Liveness** — every handle is overlapped: each read, write and
//!   connect waits on an event with a deadline and is cancelled
//!   (`CancelIoEx`) when it passes, so no client can park a server
//!   thread, and a reply is followed by a bounded wait for the client to
//!   hang up (closing a pipe discards what the client has not read yet)
//!   instead of an unbounded `FlushFileBuffers`. The accept loop waits on
//!   a stop event too; dropping the server joins it.

use std::fs::{File, OpenOptions};
use std::io;
use std::os::windows::fs::OpenOptionsExt;
use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle};
use std::sync::Arc;
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use windows_sys::Win32::Foundation::{
    ERROR_ACCESS_DENIED, ERROR_BROKEN_PIPE, ERROR_FILE_NOT_FOUND, ERROR_INSUFFICIENT_BUFFER,
    ERROR_IO_PENDING, ERROR_NONE_MAPPED, ERROR_OPERATION_ABORTED, ERROR_PIPE_BUSY,
    ERROR_PIPE_CONNECTED, FILETIME, HANDLE, INVALID_HANDLE_VALUE, LocalFree, SetLastError,
    WAIT_OBJECT_0,
};
use windows_sys::Win32::Security::Authorization::{
    ConvertSidToStringSidW, ConvertStringSecurityDescriptorToSecurityDescriptorW,
    ConvertStringSidToSidW, GetSecurityInfo, SDDL_REVISION_1, SE_KERNEL_OBJECT,
};
use windows_sys::Win32::Security::{
    GetSidSubAuthority, GetSidSubAuthorityCount, GetTokenInformation, IsTokenRestricted,
    LookupAccountNameW, OWNER_SECURITY_INFORMATION, PSECURITY_DESCRIPTOR, PSID, RevertToSelf,
    SECURITY_ATTRIBUTES, SECURITY_IMPERSONATION_LEVEL, SID_AND_ATTRIBUTES, SID_NAME_USE,
    SecurityIdentification, SidTypeAlias, SidTypeGroup, SidTypeUser, SidTypeWellKnownGroup,
    TOKEN_GROUPS, TOKEN_INFORMATION_CLASS, TOKEN_MANDATORY_LABEL, TOKEN_QUERY, TOKEN_STATISTICS,
    TOKEN_USER, TokenGroups, TokenImpersonationLevel, TokenIntegrityLevel, TokenIsAppContainer,
    TokenStatistics, TokenUser,
};
use windows_sys::Win32::Storage::FileSystem::{
    FILE_FLAG_FIRST_PIPE_INSTANCE, FILE_FLAG_OVERLAPPED, FILE_GENERIC_READ, FILE_WRITE_DATA,
    PIPE_ACCESS_DUPLEX, READ_CONTROL, ReadFile, SECURITY_ANONYMOUS, SECURITY_IDENTIFICATION,
    WriteFile,
};
use windows_sys::Win32::System::IO::{CancelIoEx, GetOverlappedResult, OVERLAPPED};
use windows_sys::Win32::System::Pipes::{
    ConnectNamedPipe, CreateNamedPipeW, GetNamedPipeClientProcessId, GetNamedPipeServerProcessId,
    ImpersonateNamedPipeClient, PIPE_READMODE_BYTE, PIPE_REJECT_REMOTE_CLIENTS, PIPE_TYPE_BYTE,
    PIPE_UNLIMITED_INSTANCES, PIPE_WAIT,
};
use windows_sys::Win32::System::RemoteDesktop::ProcessIdToSessionId;
use windows_sys::Win32::System::SystemInformation::{
    ComputerNameNetBIOS, GetComputerNameExW, GetSystemTimeAsFileTime,
};
use windows_sys::Win32::System::SystemServices::{SE_GROUP_ENABLED, SE_GROUP_USE_FOR_DENY_ONLY};
use windows_sys::Win32::System::Threading::{
    CreateEventW, GetCurrentProcess, GetCurrentProcessId, GetCurrentThread, GetProcessTimes,
    INFINITE, OpenProcess, OpenProcessToken, OpenThreadToken, PROCESS_QUERY_LIMITED_INFORMATION,
    SetEvent, WaitForMultipleObjects, WaitForSingleObject,
};

use super::client::CONNECT_BACKOFF;
use super::credentials::{ADMINISTRATORS_SID, IntegrityLevel, SYSTEM_SID, TokenTraits};
use super::server::{Applicant, Core};
use super::wire::{self, Connection, Readiness};
use super::{AccessPolicy, EndpointError, EndpointName, GroupId, PeerCredentials, UserId};

/// The client and server end of a connection have the same type.
pub(super) type Stream = Pipe;

const PIPE_BUFFER: u32 = 64 * 1024;
/// What clients of a system endpoint may do: read, write and read the
/// pipe's security (to check its owner), but not create instances
/// (`FILE_CREATE_PIPE_INSTANCE` is part of `FILE_GENERIC_WRITE`).
const CLIENT_ACCESS: u32 = FILE_GENERIC_READ | FILE_WRITE_DATA;
/// First ACE of every pipe DACL: no network logon gets any access, on
/// top of `PIPE_REJECT_REMOTE_CLIENTS`.
const DENY_NETWORK: &str = "(D;;GA;;;NU)";
/// `NT AUTHORITY\LocalService`.
const LOCAL_SERVICE_SID: &str = "S-1-5-19";
/// `NT AUTHORITY\NetworkService`.
const NETWORK_SERVICE_SID: &str = "S-1-5-20";
/// Service SIDs and virtual service accounts (`NT SERVICE\…`).
const SERVICE_SID_PREFIX: &str = "S-1-5-80-";

/// Path of the system pipe `name` served by `server_user` (`None`:
/// `LocalSystem` or an administrator): inside the `ProtectedPrefix`
/// namespace only that account can create pipes in, when there is one.
fn system_pipe_path(name: &EndpointName, server_user: Option<&UserId>) -> String {
    let protected = match server_user.map(UserId::sid) {
        None | Some(SYSTEM_SID) => Some("Administrators"),
        Some(LOCAL_SERVICE_SID) => Some("LocalService"),
        Some(NETWORK_SERVICE_SID) => Some("NetworkService"),
        Some(_) => None,
    };
    protected.map_or_else(
        || format!(r"\\.\pipe\{name}"),
        |account| format!(r"\\.\pipe\ProtectedPrefix\{account}\{name}"),
    )
}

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

/// Variable-size token information of `class`: a buffer aligned for the
/// structures it starts with, and how many bytes of it are filled.
fn token_information(
    token: HANDLE,
    class: TOKEN_INFORMATION_CLASS,
) -> io::Result<(Vec<u64>, usize)> {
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
    let filled = (len as usize).min(buffer.len() * size_of::<u64>());
    Ok((buffer, filled))
}

/// The `T` a token information buffer starts with, after checking that
/// the filled part is at least that large.
fn header<T>(buffer: &[u64], filled: usize) -> io::Result<*const T> {
    if filled < size_of::<T>() {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "token information shorter than its structure",
        ));
    }
    Ok(buffer.as_ptr().cast())
}

/// String SID of the user a token belongs to.
fn token_user(token: HANDLE) -> io::Result<String> {
    let (buffer, filled) = token_information(token, TokenUser)?;
    let user = header::<TOKEN_USER>(&buffer, filled)?;
    // SAFETY: the buffer starts with a whole `TOKEN_USER` (checked above)
    // whose SID points inside the same buffer, which outlives this read.
    unsafe { sid_string((*user).User.Sid) }
}

/// String SIDs of the groups a token uses for access checks: enabled and
/// not deny-only (a non-elevated UAC token holds `Administrators` as
/// deny-only).
fn token_groups(token: HANDLE) -> io::Result<Vec<String>> {
    let (buffer, filled) = token_information(token, TokenGroups)?;
    let header = header::<TOKEN_GROUPS>(&buffer, filled)?;
    // SAFETY: the buffer starts with a whole `TOKEN_GROUPS` (checked).
    let count = unsafe { (*header).GroupCount } as usize;
    let fits = count
        .checked_mul(size_of::<SID_AND_ATTRIBUTES>())
        .and_then(|entries| entries.checked_add(std::mem::offset_of!(TOKEN_GROUPS, Groups)))
        .is_some_and(|end| end <= filled);
    if !fits {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "token groups overflow their buffer",
        ));
    }
    // SAFETY: `count` entries follow the header inside the filled part
    // of the buffer (checked above).
    let groups = unsafe {
        std::slice::from_raw_parts(
            (&raw const (*header).Groups).cast::<SID_AND_ATTRIBUTES>(),
            count,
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

/// Integrity level, restriction and `AppContainer` flags of a token.
fn token_traits(token: HANDLE) -> io::Result<TokenTraits> {
    // `IsTokenRestricted` returns 0 both for "no" and on failure; only
    // the last error tells them apart.
    // SAFETY: plain calls on a valid token handle.
    let restricted = unsafe {
        SetLastError(0);
        IsTokenRestricted(token) != 0
    };
    let last = io::Error::last_os_error();
    if !restricted && last.raw_os_error() != Some(0) {
        return Err(last);
    }
    let (buffer, filled) = token_information(token, TokenIsAppContainer)?;
    let flag = header::<u32>(&buffer, filled)?;
    // SAFETY: the buffer holds at least one `u32` (checked).
    let app_container = unsafe { *flag } != 0;
    let (buffer, filled) = token_information(token, TokenIntegrityLevel)?;
    let label = header::<TOKEN_MANDATORY_LABEL>(&buffer, filled)?;
    // SAFETY: the buffer starts with a whole `TOKEN_MANDATORY_LABEL`
    // whose SID points inside it; the sub-authority calls only read that
    // SID, and the last index is below its count.
    let rid = unsafe {
        let sid = (*label).Label.Sid;
        match *GetSidSubAuthorityCount(sid) {
            0 => 0,
            count => *GetSidSubAuthority(sid, u32::from(count) - 1),
        }
    };
    Ok(TokenTraits {
        integrity: IntegrityLevel::from_rid(rid),
        restricted,
        app_container,
    })
}

/// The primary token of `process`, opened for queries.
fn process_token(process: HANDLE) -> io::Result<OwnedHandle> {
    let mut token: HANDLE = std::ptr::null_mut();
    // SAFETY: `process` is a valid process handle with query access;
    // `token` is a valid out-pointer.
    if unsafe { OpenProcessToken(process, TOKEN_QUERY, &raw mut token) } == 0 {
        return Err(io::Error::last_os_error());
    }
    owned(token)
}

/// String SID of the user a process runs as.
fn process_user_sid(process: HANDLE) -> io::Result<String> {
    token_user(process_token(process)?.as_raw_handle())
}

/// Whether a token's enabled groups make it an administrator's:
/// `LocalSystem` or an elevated member of `Administrators`.
fn token_is_admin(token: HANDLE, user: &str) -> io::Result<bool> {
    Ok(user == SYSTEM_SID
        || token_groups(token)?
            .iter()
            .any(|group| group == ADMINISTRATORS_SID))
}

/// Logon session (`AuthenticationId`) a token belongs to, as one number.
fn token_logon_session(token: HANDLE) -> io::Result<u64> {
    let (buffer, filled) = token_information(token, TokenStatistics)?;
    let stats = header::<TOKEN_STATISTICS>(&buffer, filled)?;
    // SAFETY: the buffer starts with a whole `TOKEN_STATISTICS` (checked).
    let luid = unsafe { (*stats).AuthenticationId };
    Ok((u64::from(luid.HighPart.cast_unsigned()) << 32) | u64::from(luid.LowPart))
}

/// Impersonation level of an impersonation token.
fn token_impersonation_level(token: HANDLE) -> io::Result<SECURITY_IMPERSONATION_LEVEL> {
    let (buffer, filled) = token_information(token, TokenImpersonationLevel)?;
    let level = header::<SECURITY_IMPERSONATION_LEVEL>(&buffer, filled)?;
    // SAFETY: the buffer holds at least one level (checked).
    Ok(unsafe { *level })
}

/// A `FILETIME` as one count of 100 ns ticks.
fn filetime_ticks(time: FILETIME) -> u64 {
    (u64::from(time.dwHighDateTime) << 32) | u64::from(time.dwLowDateTime)
}

/// The system time now, in `FILETIME` ticks.
fn now_ticks() -> u64 {
    let mut now = FILETIME {
        dwLowDateTime: 0,
        dwHighDateTime: 0,
    };
    // SAFETY: `now` is a valid out-pointer; the call cannot fail.
    unsafe { GetSystemTimeAsFileTime(&raw mut now) };
    filetime_ticks(now)
}

/// The process `pid` as a pipe client: its primary token and when it was
/// created (`FILETIME` ticks).
struct ClientProcess {
    token: OwnedHandle,
    created: u64,
}

impl ClientProcess {
    fn open(pid: u32) -> io::Result<Self> {
        // SAFETY: plain call; the result is checked by `owned`.
        let process = owned(unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid) })?;
        let zero = || FILETIME {
            dwLowDateTime: 0,
            dwHighDateTime: 0,
        };
        let (mut created, mut exited, mut kernel, mut user) = (zero(), zero(), zero(), zero());
        // SAFETY: the handle has `PROCESS_QUERY_LIMITED_INFORMATION`; every
        // out-pointer is valid.
        let ok = unsafe {
            GetProcessTimes(
                process.as_raw_handle(),
                &raw mut created,
                &raw mut exited,
                &raw mut kernel,
                &raw mut user,
            )
        };
        if ok == 0 {
            return Err(io::Error::last_os_error());
        }
        Ok(Self {
            token: process_token(process.as_raw_handle())?,
            created: filetime_ticks(created),
        })
    }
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

/// `NetBIOS` name of this computer: the domain `LookupAccountNameW`
/// reports for local accounts.
fn computer_name() -> io::Result<String> {
    let mut len = 0_u32;
    // SAFETY: a null buffer with length 0 asks for the size.
    unsafe { GetComputerNameExW(ComputerNameNetBIOS, std::ptr::null_mut(), &raw mut len) };
    let mut name = vec![0_u16; len as usize];
    // SAFETY: `name` holds `len` writable units.
    if unsafe { GetComputerNameExW(ComputerNameNetBIOS, name.as_mut_ptr(), &raw mut len) } == 0 {
        return Err(io::Error::last_os_error());
    }
    name.truncate(len as usize);
    Ok(String::from_utf16_lossy(&name))
}

/// What an account name resolved to.
struct Resolved {
    sid: String,
    domain: String,
    kind: SID_NAME_USE,
}

/// `LookupAccountNameW` of `account` (NUL-terminated UTF-16).
fn lookup_account_name(account: &[u16]) -> io::Result<Option<Resolved>> {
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
            return Ok(None);
        }
        if !is_os_error(&err, ERROR_INSUFFICIENT_BUFFER) {
            return Err(err);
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
        return if is_os_error(&err, ERROR_NONE_MAPPED) {
            Ok(None)
        } else {
            Err(err)
        };
    }
    domain.truncate(domain_len as usize);
    // SAFETY: the lookup wrote a valid SID into `sid`.
    let sid = unsafe { sid_string(sid.as_mut_ptr().cast()) }?;
    Ok(Some(Resolved {
        sid,
        domain: String::from_utf16_lossy(&domain),
        kind,
    }))
}

/// SID of the account `name` whose kind is one of `kinds`.
///
/// `DOMAIN\name` is looked up as written, `.\name` on this computer. An
/// unqualified name is accepted only when it resolves on this machine
/// (local, `BUILTIN`, `NT AUTHORITY` or well-known accounts):
/// `LookupAccountNameW` would otherwise fall through to the domain and
/// return a domain account that happens to share the name.
fn lookup_account(name: &str, kinds: &[SID_NAME_USE]) -> io::Result<Option<String>> {
    let computer = computer_name()?;
    let qualified = name.contains('\\');
    let spelled = name
        .strip_prefix(".\\")
        .map_or_else(|| name.to_owned(), |local| format!("{computer}\\{local}"));
    let Some(resolved) = lookup_account_name(&wide(&spelled))? else {
        return Ok(None);
    };
    let local_domain = ["BUILTIN", "NT AUTHORITY", "", computer.as_str()]
        .iter()
        .any(|domain| domain.eq_ignore_ascii_case(&resolved.domain));
    let accepted = kinds.contains(&resolved.kind) && (qualified || local_domain);
    Ok(accepted.then_some(resolved.sid))
}

/// SID of the group named `name` (see [`lookup_account`]).
pub(super) fn lookup_group(name: &str) -> Result<GroupId, EndpointError> {
    lookup_account(name, &[SidTypeGroup, SidTypeAlias, SidTypeWellKnownGroup])
        .map_err(EndpointError::io("looking up the group"))?
        .map(GroupId::from_canonical_sid)
        .ok_or_else(|| EndpointError::UnknownGroup(name.to_owned()))
}

/// SID of the user named `name` (see [`lookup_account`]). Well-known
/// service accounts (`NT AUTHORITY\LocalService`) count as users.
pub(super) fn lookup_user(name: &str) -> Result<UserId, EndpointError> {
    lookup_account(name, &[SidTypeUser, SidTypeWellKnownGroup])
        .map_err(EndpointError::io("looking up the user"))?
        .map(UserId::from_canonical_sid)
        .ok_or_else(|| EndpointError::UnknownUser(name.to_owned()))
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

/// Why a client's token is not taken as its identity.
fn unverified(what: &str) -> io::Error {
    io::Error::new(
        io::ErrorKind::PermissionDenied,
        format!("pipe client refused: {what}"),
    )
}

/// Credentials of the client connected to `pipe` (server end), which
/// connected at `connected` (`FILETIME` ticks). The server must have read
/// from the pipe already: Windows refuses to impersonate the client
/// before.
///
/// The impersonated token is what the client's thread presented, and a
/// client that opened the pipe with dynamic context tracking can present
/// a token it borrowed (say, an identification token of `SYSTEM` that
/// some service handed to a pipe of its own). So it only counts when it
/// matches the primary token of the client process: same user and same
/// logon session. The process is found by the pid the pipe recorded at
/// connect time and must have existed by then, so a reused pid cannot
/// stand in for it. A client that cannot be checked this way (the server
/// may not open its process) is refused.
fn client_credentials(pipe: &OwnedHandle, connected: u64) -> io::Result<PeerCredentials> {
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
    let token = token.as_raw_handle();
    if token_impersonation_level(token)? < SecurityIdentification {
        return Err(unverified("anonymous token"));
    }
    let pid = client_pid(pipe).ok_or_else(|| unverified("no client process id"))?;
    let process = ClientProcess::open(pid)
        .map_err(|err| unverified(&format!("its process could not be checked: {err}")))?;
    if process.created > connected {
        return Err(unverified("its process id was reused"));
    }
    let user = token_user(token)?;
    if token_user(process.token.as_raw_handle())? != user
        || token_logon_session(process.token.as_raw_handle())? != token_logon_session(token)?
    {
        return Err(unverified(
            "its token is not its process's own (impersonating someone else)",
        ));
    }
    let groups = token_groups(token)?;
    let traits = token_traits(token)?;
    Ok(PeerCredentials::new(
        UserId::from_canonical_sid(user),
        groups
            .into_iter()
            .map(GroupId::from_canonical_sid)
            .collect(),
        Some(pid),
        traits,
    ))
}

fn client_pid(pipe: &OwnedHandle) -> Option<u32> {
    let mut pid = 0_u32;
    // SAFETY: `pipe` is the server end of a connected named pipe; `pid`
    // is a valid out-pointer.
    let ok = unsafe { GetNamedPipeClientProcessId(pipe.as_raw_handle(), &raw mut pid) } != 0;
    ok.then_some(pid)
}

/// Who a new connection claims to be before anything is read from it:
/// the user of the client process and whether its token is an
/// administrator's. A claim only — the pid may be reused — until
/// [`client_credentials`] checks the client's own token.
fn client_applicant(pipe: &OwnedHandle) -> Applicant {
    let claim = client_pid(pipe).and_then(|pid| {
        let process = ClientProcess::open(pid).ok()?;
        let token = process.token.as_raw_handle();
        let user = token_user(token).ok()?;
        let admin = token_is_admin(token, &user).ok()?;
        Some((user, admin))
    });
    claim.map_or(Applicant::Unknown, |(user, admin)| Applicant::Claimed {
        user: UserId::from_canonical_sid(user),
        admin,
    })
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
    /// String SID of the configured server account, also trusted.
    server_user: Option<String>,
    scope: Scope,
    /// The server runs as an account other services share and has no
    /// service SID to narrow the DACL to.
    shared_server: bool,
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
            sddl: format!("D:P{DENY_NETWORK}(A;;GA;;;{me})(A;;GA;;;SY)"),
            me,
            server_user: None,
            scope: Scope::User,
            shared_server: false,
        })
    }

    /// The system endpoint `name` served by `server_user` (`None`:
    /// `LocalSystem` or an administrator), open to `policy`.
    pub(super) fn system(
        name: &EndpointName,
        policy: &AccessPolicy,
        server_user: Option<&UserId>,
    ) -> Result<Self, EndpointError> {
        let me = current_user_sid().map_err(EndpointError::io("reading the user SID"))?;
        let path = system_pipe_path(name, server_user);
        let client = match policy {
            // Authenticated users: every logged-on account, not anonymous.
            AccessPolicy::AnyUser | AccessPolicy::Custom(_) => Some("AU"),
            AccessPolicy::Group(group) => Some(group.sid()),
            AccessPolicy::SameUser | AccessPolicy::AdminsOnly => None,
        };
        let client_ace = client
            .map(|client| format!("(A;;0x{CLIENT_ACCESS:x};;;{client})"))
            .unwrap_or_default();
        let server = ServerAces::of(&me);
        let sddl = format!(
            "D:P{DENY_NETWORK}(A;;GA;;;SY)(A;;GA;;;BA){}{client_ace}",
            server.aces
        );
        Ok(Self {
            wide: wide(&path),
            path,
            sddl,
            me,
            server_user: server_user.map(|user| user.sid().to_owned()),
            scope: Scope::System,
            shared_server: server.shared,
        })
    }

    /// Open the client end, overlapped. `SECURITY_IDENTIFICATION` (std
    /// adds `SECURITY_SQOS_PRESENT`) lets the server learn who we are but
    /// never act as us, in case the pipe belongs to an impostor. Without
    /// `SECURITY_CONTEXT_TRACKING` the server sees the identity this
    /// thread had when it opened the pipe (static tracking), never one
    /// it impersonates later.
    fn open_client(&self) -> io::Result<File> {
        let mut options = OpenOptions::new();
        options
            .read(true)
            .write(true)
            .custom_flags(FILE_FLAG_OVERLAPPED)
            .security_qos_flags(SECURITY_IDENTIFICATION);
        if self.scope == Scope::System {
            // Ask for no more than the DACL grants clients.
            options.access_mode(CLIENT_ACCESS);
        }
        options.open(&self.path)
    }

    /// Open the pipe only to read its owner: `READ_CONTROL` and an
    /// anonymous identity, so whoever holds the name learns nothing
    /// about this process (a service would otherwise hand a squatter an
    /// identification token of `SYSTEM`).
    fn open_anonymously(&self) -> io::Result<File> {
        OpenOptions::new()
            .access_mode(READ_CONTROL)
            .security_qos_flags(SECURITY_ANONYMOUS)
            .open(&self.path)
    }

    /// Whether the process serving `pipe` may answer us.
    fn trusts_server(&self, pipe: &File) -> io::Result<bool> {
        match self.scope {
            Scope::User => server_runs_as(pipe, &self.me),
            Scope::System => Ok(self.trusts_owner(&pipe_owner(pipe)?)),
        }
    }

    /// Whether a system pipe owned by `owner` may answer us: `SYSTEM`,
    /// administrators, this user (who could run any server anyway) or
    /// the configured server account. A non-administrator cannot make
    /// anyone else the owner of a pipe it creates.
    fn trusts_owner(&self, owner: &str) -> bool {
        owner == SYSTEM_SID
            || owner == ADMINISTRATORS_SID
            || owner == self.me
            || self.server_user.as_deref() == Some(owner)
    }
}

/// What the DACL of a system pipe grants the account the server runs
/// as.
struct ServerAces {
    aces: String,
    /// Granted to an account other services share.
    shared: bool,
}

impl ServerAces {
    /// Everything for the server's account — including creating pipe
    /// instances, which also lets a process serve the pipe's clients.
    /// `LocalService` and `NetworkService` are shared by many services,
    /// so for them that right goes to this service's own service SIDs
    /// (`NT SERVICE\…`, in the token of a service whose SID type is
    /// unrestricted) and the account itself only gets client access.
    /// Without a service SID the account keeps full access and `shared`
    /// is set, so the server can warn.
    fn of(me: &str) -> Self {
        if me != LOCAL_SERVICE_SID && me != NETWORK_SERVICE_SID {
            return Self {
                aces: format!("(A;;GA;;;{me})"),
                shared: false,
            };
        }
        let services = own_service_sids().unwrap_or_default();
        if services.is_empty() {
            return Self {
                aces: format!("(A;;GA;;;{me})"),
                shared: true,
            };
        }
        let aces: Vec<String> = services
            .iter()
            .map(|sid| format!("(A;;GA;;;{sid})"))
            .chain(std::iter::once(format!("(A;;0x{CLIENT_ACCESS:x};;;{me})")))
            .collect();
        Self {
            aces: aces.concat(),
            shared: false,
        }
    }
}

/// Service SIDs (`S-1-5-80-…`) enabled in this process's token.
fn own_service_sids() -> io::Result<Vec<String>> {
    // SAFETY: the pseudo-handle of the current process needs no closing.
    let token = process_token(unsafe { GetCurrentProcess() })?;
    Ok(token_groups(token.as_raw_handle())?
        .into_iter()
        .filter(|sid| sid.starts_with(SERVICE_SID_PREFIX))
        .collect())
}

/// A manual-reset event.
#[derive(Debug)]
struct Event(OwnedHandle);

impl Event {
    fn new() -> io::Result<Self> {
        // SAFETY: no attributes, no name; the result is checked by `owned`.
        owned(unsafe { CreateEventW(std::ptr::null(), 1, 0, std::ptr::null()) }).map(Self)
    }

    fn raw(&self) -> HANDLE {
        self.0.as_raw_handle()
    }

    fn set(&self) {
        // SAFETY: the handle is a live event.
        unsafe { SetEvent(self.raw()) };
    }
}

/// Milliseconds for a Win32 wait, rounded up, never `INFINITE`.
fn wait_millis(wait: Duration) -> u32 {
    u32::try_from(wait.as_nanos().div_ceil(1_000_000))
        .unwrap_or(u32::MAX)
        .min(INFINITE - 1)
}

/// Wait for the overlapped operation `overlapped` on `handle`, whose
/// completion sets `event`, until `deadline`; cancel it when the
/// deadline passes. Returns the bytes transferred. The operation has
/// always ended when this returns, so its buffer and `OVERLAPPED` may
/// go.
///
/// # Safety
///
/// `overlapped` must point at the live `OVERLAPPED` of an operation
/// started on `handle` with `event`.
unsafe fn finish_overlapped(
    handle: HANDLE,
    overlapped: *const OVERLAPPED,
    event: HANDLE,
    deadline: Instant,
) -> io::Result<usize> {
    let wait = wait_millis(deadline.saturating_duration_since(Instant::now()));
    // SAFETY: `event` is a live event handle.
    let waited = unsafe { WaitForSingleObject(event, wait) };
    let mut transferred = 0_u32;
    if waited != WAIT_OBJECT_0 {
        // SAFETY: `overlapped` names the operation to cancel (caller
        // contract); a finished one is left alone.
        unsafe { CancelIoEx(handle, overlapped) };
    }
    // Wait (`bWait = TRUE`) for completion or for the cancellation to
    // land: the kernel may write to the buffer until then.
    // SAFETY: `overlapped` is live (caller contract); `transferred` is a
    // valid out-pointer.
    let done = unsafe { GetOverlappedResult(handle, overlapped, &raw mut transferred, 1) };
    if done != 0 {
        return Ok(transferred as usize);
    }
    let err = io::Error::last_os_error();
    if is_os_error(&err, ERROR_OPERATION_ABORTED) {
        Err(io::Error::new(io::ErrorKind::TimedOut, "deadline"))
    } else {
        Err(err)
    }
}

/// One end of a pipe, opened overlapped, with an event for its
/// operations and at most one byte read ahead by [`Connection::readiness`].
#[derive(Debug)]
pub(super) struct Pipe {
    handle: OwnedHandle,
    event: Event,
    peeked: Option<u8>,
}

impl Pipe {
    fn new(handle: OwnedHandle) -> io::Result<Self> {
        Ok(Self {
            handle,
            event: Event::new()?,
            peeked: None,
        })
    }

    /// Run one overlapped `ReadFile` (`read`) or `WriteFile` of `len`
    /// bytes at `buffer`, bounded by `deadline`.
    ///
    /// # Safety
    ///
    /// `buffer` must be valid for `len` bytes (writable for a read) for
    /// the whole call.
    unsafe fn transfer(
        &self,
        buffer: *mut u8,
        len: usize,
        read: bool,
        deadline: Instant,
    ) -> io::Result<usize> {
        let handle = self.handle.as_raw_handle();
        let len = u32::try_from(len).unwrap_or(u32::MAX);
        let mut overlapped = OVERLAPPED {
            hEvent: self.event.raw(),
            ..OVERLAPPED::default()
        };
        // `ReadFile` / `WriteFile` reset the event when they start.
        // SAFETY: `buffer` is valid for `len` bytes (caller contract) and
        // `overlapped` lives on this frame until `finish_overlapped`
        // returns, which waits for the operation to end.
        let started = unsafe {
            if read {
                ReadFile(
                    handle,
                    buffer,
                    len,
                    std::ptr::null_mut(),
                    &raw mut overlapped,
                )
            } else {
                WriteFile(
                    handle,
                    buffer,
                    len,
                    std::ptr::null_mut(),
                    &raw mut overlapped,
                )
            }
        };
        if started == 0 {
            let err = io::Error::last_os_error();
            if !is_os_error(&err, ERROR_IO_PENDING) {
                return Err(err);
            }
        }
        // SAFETY: the operation was started on `handle` with this
        // `overlapped` and event.
        unsafe { finish_overlapped(handle, &raw const overlapped, self.event.raw(), deadline) }
    }
}

impl Connection for Pipe {
    fn read_until(&mut self, buf: &mut [u8], deadline: Instant) -> io::Result<usize> {
        if let (Some(byte), Some(first)) = (self.peeked, buf.first_mut()) {
            *first = byte;
            self.peeked = None;
            return Ok(1);
        }
        // SAFETY: `buf` is writable for its length for the whole call.
        match unsafe { self.transfer(buf.as_mut_ptr(), buf.len(), true, deadline) } {
            // The writer closed its end: the end of the stream.
            Err(err) if is_os_error(&err, ERROR_BROKEN_PIPE) => Ok(0),
            other => other,
        }
    }

    fn write_until(&mut self, buf: &[u8], deadline: Instant) -> io::Result<usize> {
        // SAFETY: `buf` is readable for its length for the whole call;
        // `WriteFile` never writes through the pointer.
        unsafe { self.transfer(buf.as_ptr().cast_mut(), buf.len(), false, deadline) }
    }

    fn readiness(&mut self, wait: Duration) -> io::Result<Readiness> {
        if self.peeked.is_some() {
            return Ok(Readiness::Readable);
        }
        let mut byte = [0_u8; 1];
        let deadline = wire::deadline_after(wait);
        // SAFETY: `byte` is writable for one byte for the whole call.
        match unsafe { self.transfer(byte.as_mut_ptr(), 1, true, deadline) } {
            Ok(1) => {
                self.peeked = Some(byte[0]);
                Ok(Readiness::Readable)
            }
            Ok(_) => Ok(Readiness::Idle),
            Err(err) if err.kind() == io::ErrorKind::TimedOut => Ok(Readiness::Idle),
            Err(err) if is_os_error(&err, ERROR_BROKEN_PIPE) || wire::hung_up(&err) => {
                Ok(Readiness::Closed)
            }
            Err(err) => Err(err),
        }
    }

    /// Wait (bounded) for the client to hang up after reading the reply:
    /// closing the server end first would discard what it has not read.
    fn finish(&mut self, deadline: Instant) {
        while let Ok(left) = wire::remaining(deadline) {
            match self.readiness(left) {
                Ok(Readiness::Idle) => {}
                Ok(Readiness::Readable | Readiness::Closed) | Err(_) => return,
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

/// Create one server instance of the pipe, overlapped. `first` asks for
/// exclusive ownership of the name.
fn create_instance(name: &[u16], security: &PipeSecurity, first: bool) -> io::Result<OwnedHandle> {
    let open_mode = PIPE_ACCESS_DUPLEX
        | FILE_FLAG_OVERLAPPED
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

/// Wait until a client connects to `instance` (`Ok(true)`) or `stop` is
/// set (`Ok(false)`).
fn wait_for_client(instance: &OwnedHandle, connected: &Event, stop: &Event) -> io::Result<bool> {
    let handle = instance.as_raw_handle();
    let mut overlapped = OVERLAPPED {
        hEvent: connected.raw(),
        ..OVERLAPPED::default()
    };
    // SAFETY: `handle` is a server end opened overlapped; `overlapped`
    // lives on this frame until the operation has ended (below).
    let ok = unsafe { ConnectNamedPipe(handle, &raw mut overlapped) };
    if ok != 0 {
        return Ok(true);
    }
    let err = io::Error::last_os_error();
    // The client connected between `CreateNamedPipeW` and here.
    if is_os_error(&err, ERROR_PIPE_CONNECTED) {
        return Ok(true);
    }
    if !is_os_error(&err, ERROR_IO_PENDING) {
        return Err(err);
    }
    let events = [connected.raw(), stop.raw()];
    // SAFETY: both handles are live events.
    let waited = unsafe { WaitForMultipleObjects(2, events.as_ptr(), 0, INFINITE) };
    let mut transferred = 0_u32;
    if waited != WAIT_OBJECT_0 {
        // Stopping (or the wait failed): cancel and let it land.
        // SAFETY: as above.
        unsafe {
            CancelIoEx(handle, &raw const overlapped);
            GetOverlappedResult(handle, &raw const overlapped, &raw mut transferred, 1);
        }
        return Ok(false);
    }
    // SAFETY: the operation completed; `overlapped` is still alive.
    if unsafe { GetOverlappedResult(handle, &raw const overlapped, &raw mut transferred, 0) } != 0 {
        Ok(true)
    } else {
        Err(io::Error::last_os_error())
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
    if location.shared_server {
        tracing::warn!(
            target: "istmo.endpoint",
            pipe = %location.path,
            account = %location.me,
            "serving as a shared service account without a service SID: every service of \
             that account may create instances of this pipe and answer its clients; give \
             the service an unrestricted SID type or run it as a virtual NT SERVICE account"
        );
    }
    let security =
        PipeSecurity::new(&location.sddl).map_err(EndpointError::io("building the pipe DACL"))?;
    match create_instance(&location.wide, &security, true) {
        Ok(first) => Ok(Claim::Owner(Endpoint {
            location,
            security,
            first,
        })),
        Err(err) if is_os_error(&err, ERROR_ACCESS_DENIED) => match location.scope {
            Scope::User => Ok(Claim::Taken),
            Scope::System => diagnose_taken(&location, err),
        },
        Err(err) => Err(EndpointError::io("creating the pipe")(err)),
    }
}

/// Why a system pipe could not be created: nobody serves it (then this
/// process may not create pipes in its namespace), or someone does —
/// another instance of the service, or a squatter, which is logged
/// loudly with its owner since the service cannot start until it is gone.
fn diagnose_taken(location: &Location, denied: io::Error) -> Result<Claim, EndpointError> {
    match location.open_anonymously() {
        Err(err) if is_os_error(&err, ERROR_FILE_NOT_FOUND) => Err(EndpointError::Io {
            op: "creating the pipe (its namespace takes LocalSystem, an administrator or the configured service account)",
            source: denied,
        }),
        Ok(pipe) => {
            match pipe_owner(&pipe) {
                Ok(owner) if !location.trusts_owner(&owner) => tracing::error!(
                    target: "istmo.endpoint",
                    pipe = %location.path,
                    %owner,
                    "another account holds this endpoint's pipe name; clients refuse it, \
                     and this service cannot serve until that process lets go"
                ),
                Ok(_) => {}
                Err(err) => tracing::warn!(
                    target: "istmo.endpoint",
                    pipe = %location.path,
                    %err,
                    "the endpoint's pipe is taken and its owner could not be read"
                ),
            }
            Ok(Claim::Taken)
        }
        Err(_) => Ok(Claim::Taken),
    }
}

/// Connect to the server of `location`, retrying until `window` while
/// nobody listens or every instance is busy, and check who serves it.
pub(super) fn connect(location: &Location, window: Instant) -> Result<Pipe, EndpointError> {
    loop {
        let busy = match location.open_client() {
            Ok(pipe) => {
                let trusted = location
                    .trusts_server(&pipe)
                    .map_err(EndpointError::io("checking who serves the pipe"))?;
                if !trusted {
                    return Err(EndpointError::ForeignOwner);
                }
                return Pipe::new(OwnedHandle::from(pipe))
                    .map_err(EndpointError::io("preparing the pipe"));
            }
            Err(err) if is_os_error(&err, ERROR_PIPE_BUSY) => true,
            Err(err) if is_os_error(&err, ERROR_FILE_NOT_FOUND) => false,
            Err(err) if is_os_error(&err, ERROR_ACCESS_DENIED) => {
                return Err(EndpointError::AccessDenied);
            }
            Err(err) => return Err(EndpointError::io("connecting to the endpoint")(err)),
        };
        if Instant::now() + CONNECT_BACKOFF >= window {
            return Err(if busy {
                EndpointError::Busy
            } else {
                EndpointError::NotListening
            });
        }
        thread::sleep(CONNECT_BACKOFF);
    }
}

#[derive(Debug)]
pub(super) struct Server {
    core: Arc<Core>,
    stop: Arc<Event>,
    thread: Option<JoinHandle<()>>,
}

impl Server {
    pub(super) fn spawn(endpoint: Endpoint, core: Arc<Core>) -> Result<Self, EndpointError> {
        let stop = Arc::new(Event::new().map_err(EndpointError::io("creating the stop event"))?);
        let thread = thread::Builder::new()
            .name("istmo-endpoint".to_owned())
            .spawn({
                let core = Arc::clone(&core);
                let stop = Arc::clone(&stop);
                move || {
                    serve(endpoint, &core, &stop);
                    core.mark_dead();
                }
            })
            .map_err(EndpointError::io("spawning the endpoint thread"))?;
        Ok(Self {
            core,
            stop,
            thread: Some(thread),
        })
    }

    pub(super) fn is_alive(&self) -> bool {
        self.core.is_alive()
    }
}

fn serve(endpoint: Endpoint, core: &Arc<Core>, stop: &Event) {
    let Endpoint {
        location,
        security,
        first,
    } = endpoint;
    let connected = match Event::new() {
        Ok(event) => event,
        Err(err) => {
            tracing::error!(target: "istmo.endpoint", %err, "creating the connect event");
            return;
        }
    };
    let mut pending = first;
    while !core.is_stopping() {
        let outcome = wait_for_client(&pending, &connected, stop);
        // Every process that connected to this instance existed by now.
        let connected_at = now_ticks();
        if matches!(outcome, Ok(false)) || core.is_stopping() {
            break;
        }
        // Keep one instance listening while this client is served, so a
        // requester in between never sees "no such pipe" and claims the
        // name. The old instance closes only after the new one exists.
        let next = match create_instance(&location.wide, &security, false) {
            Ok(next) => next,
            Err(err) => {
                tracing::error!(target: "istmo.endpoint", %err, "creating a pipe instance failed");
                break;
            }
        };
        let client = std::mem::replace(&mut pending, next);
        match outcome {
            Ok(_) => admit(client, connected_at, core),
            Err(err) => {
                // e.g. `ERROR_NO_DATA`: the client left before we
                // accepted; its instance is dropped and replaced.
                if core.warn.allow() {
                    tracing::warn!(target: "istmo.endpoint", %err, "waiting for a client failed");
                }
                thread::sleep(CONNECT_BACKOFF);
            }
        }
    }
}

/// Admit or turn away one connected client, on the accept thread: only
/// the client process's user is read here. A refused client's instance
/// is closed at once; its requester sees the pipe close and retries.
fn admit(pipe: OwnedHandle, connected: u64, core: &Arc<Core>) {
    let applicant = client_applicant(&pipe);
    let Ok(ticket) = core.admit(&applicant) else {
        if core.warn.allow() {
            tracing::warn!(target: "istmo.endpoint", ?applicant, "at capacity; turned a connection away");
        }
        return;
    };
    match Pipe::new(pipe) {
        Ok(pipe) => core.spawn(pipe, ticket, move |pipe| {
            client_credentials(&pipe.handle, connected)
        }),
        Err(err) => {
            if core.warn.allow() {
                tracing::warn!(target: "istmo.endpoint", %err, "preparing a client pipe");
            }
        }
    }
}

impl Drop for Server {
    fn drop(&mut self) {
        self.core.stop();
        self.stop.set();
        if let Some(thread) = self.thread.take() {
            drop(thread.join());
        }
    }
}

#[cfg(test)]
mod tests {
    use std::io::Write;

    use super::*;
    use crate::local_endpoint::wire::{Kind, Timed};
    use crate::local_endpoint::{Limits, SystemEndpoint, client};

    #[test]
    fn dacls_deny_network_logons_and_never_let_clients_create_instances() {
        let name = EndpointName::try_from("rs.example.system").unwrap();
        let any = Location::system(&name, &AccessPolicy::AnyUser, None).unwrap();
        assert!(any.sddl.starts_with("D:P(D;;GA;;;NU)"), "{}", any.sddl);
        assert!(any.sddl.ends_with("(A;;0x12008b;;;AU)"), "{}", any.sddl);
        assert_eq!(
            any.path,
            r"\\.\pipe\ProtectedPrefix\Administrators\rs.example.system"
        );
        let admins = Location::system(&name, &AccessPolicy::AdminsOnly, None).unwrap();
        assert!(!admins.sddl.contains(";AU)"), "{}", admins.sddl);
        let user = Location::user(&name).unwrap();
        assert!(user.sddl.starts_with("D:P(D;;GA;;;NU)"), "{}", user.sddl);
        PipeSecurity::new(&any.sddl).unwrap();
        PipeSecurity::new(&admins.sddl).unwrap();
        PipeSecurity::new(&user.sddl).unwrap();
    }

    #[test]
    fn shared_service_accounts_are_flagged_without_a_service_sid() {
        // A test process has no service SID.
        let shared = ServerAces::of(LOCAL_SERVICE_SID);
        assert!(shared.shared);
        assert_eq!(shared.aces, format!("(A;;GA;;;{LOCAL_SERVICE_SID})"));
        let own = ServerAces::of("S-1-5-80-1-2-3-4-5");
        assert!(!own.shared);
        assert_eq!(own.aces, "(A;;GA;;;S-1-5-80-1-2-3-4-5)");
    }

    #[test]
    fn connection_times_compare_as_filetime_ticks() {
        let before = now_ticks();
        // SAFETY: pseudo-handle of this process; no closing needed.
        let me = ClientProcess::open(unsafe { GetCurrentProcessId() }).unwrap();
        assert!(me.created <= before, "this process existed before now");
        assert_eq!(
            filetime_ticks(FILETIME {
                dwLowDateTime: 2,
                dwHighDateTime: 1
            }),
            (1 << 32) + 2
        );
    }

    #[test]
    fn accounts_resolve_locally_unless_qualified() {
        let admins = GroupId::lookup("Administrators").unwrap();
        assert_eq!(admins.sid(), ADMINISTRATORS_SID);
        assert_eq!(GroupId::lookup(r"BUILTIN\Administrators").unwrap(), admins);
        assert_eq!(canonical_sid("s-1-5-32-544").unwrap(), ADMINISTRATORS_SID);
        assert!(GroupId::from_sid("not a sid").is_err());
        assert_eq!(
            UserId::lookup(r"NT AUTHORITY\SYSTEM").unwrap().sid(),
            SYSTEM_SID
        );
        assert!(matches!(
            UserId::lookup("istmo-no-such-user-x"),
            Err(EndpointError::UnknownUser(_))
        ));
    }

    #[test]
    fn short_token_information_is_refused() {
        let buffer = [0_u64; 1];
        assert!(header::<TOKEN_GROUPS>(&buffer, 4).is_err());
        assert!(header::<u32>(&buffer, 4).is_ok());
        assert!(header::<TOKEN_USER>(&buffer, 0).is_err());
    }

    #[test]
    fn the_current_token_is_a_full_token() {
        // SAFETY: pseudo-handle of this process; no closing needed.
        let process = unsafe { GetCurrentProcess() };
        let mut token: HANDLE = std::ptr::null_mut();
        // SAFETY: `token` is a valid out-pointer.
        assert_ne!(
            unsafe { OpenProcessToken(process, TOKEN_QUERY, &raw mut token) },
            0
        );
        let token = owned(token).unwrap();
        let traits = token_traits(token.as_raw_handle()).unwrap();
        assert!(traits.is_full(), "{traits:?}");
    }

    /// A system endpoint served by this (unprivileged) user, which
    /// lives outside the protected namespaces.
    fn test_endpoint(tag: &str) -> SystemEndpoint {
        let name = format!("istmo-test-system-{tag}-{}", std::process::id());
        SystemEndpoint::from(EndpointName::try_from(name.as_str()).unwrap())
            .with_server_user(UserId::current().unwrap())
    }

    fn test_location(endpoint: &SystemEndpoint) -> Location {
        let me = UserId::current().unwrap();
        Location::system(endpoint.name(), &AccessPolicy::AnyUser, Some(&me)).unwrap()
    }

    #[test]
    fn system_pipes_live_where_only_the_server_account_can_create_them() {
        let name = EndpointName::try_from("rs.example.system").unwrap();
        let path = |user: Option<&str>| {
            let user = user.map(|sid| UserId::from_canonical_sid(sid.to_owned()));
            system_pipe_path(&name, user.as_ref())
        };
        let protected =
            |account: &str| format!(r"\\.\pipe\ProtectedPrefix\{account}\rs.example.system");
        assert_eq!(path(None), protected("Administrators"));
        assert_eq!(path(Some(SYSTEM_SID)), protected("Administrators"));
        assert_eq!(path(Some(LOCAL_SERVICE_SID)), protected("LocalService"));
        assert_eq!(path(Some(NETWORK_SERVICE_SID)), protected("NetworkService"));
        assert_eq!(
            path(Some("S-1-5-80-1-2-3-4-5")),
            r"\\.\pipe\rs.example.system"
        );
        let service = UserId::from_canonical_sid("S-1-5-80-1-2-3-4-5".to_owned());
        let location = Location::system(&name, &AccessPolicy::AnyUser, Some(&service)).unwrap();
        assert!(location.trusts_owner("S-1-5-80-1-2-3-4-5"));
        assert!(location.trusts_owner(SYSTEM_SID) && location.trusts_owner(ADMINISTRATORS_SID));
        assert!(!location.trusts_owner("S-1-5-21-9-9-9-1001"));
    }

    #[test]
    fn an_unprivileged_default_server_is_told_why_it_cannot_serve() {
        let me = UserId::current().unwrap();
        let elevated = {
            // SAFETY: pseudo-handle of this process; no closing needed.
            let process = unsafe { GetCurrentProcess() };
            let mut token: HANDLE = std::ptr::null_mut();
            // SAFETY: `token` is a valid out-pointer.
            assert_ne!(
                unsafe { OpenProcessToken(process, TOKEN_QUERY, &raw mut token) },
                0
            );
            let token = owned(token).unwrap();
            me.is_system()
                || token_groups(token.as_raw_handle())
                    .unwrap()
                    .iter()
                    .any(|sid| sid == ADMINISTRATORS_SID)
        };
        if elevated {
            return;
        }
        let name = format!("istmo-test-protected-{}", std::process::id());
        let endpoint = SystemEndpoint::from(EndpointName::try_from(name.as_str()).unwrap());
        assert!(matches!(
            endpoint.serve(AccessPolicy::AnyUser, |_, _| None),
            Err(EndpointError::Io { .. })
        ));
    }

    #[test]
    fn system_endpoint_round_trip_with_credentials() {
        let endpoint = test_endpoint("creds");
        let _server = endpoint
            .serve(AccessPolicy::SameUser, |peer, _| {
                Some(
                    format!(
                        "{}:{}:{}",
                        peer.user(),
                        peer.pid().unwrap_or(0),
                        peer.integrity_level().rid()
                    )
                    .into_bytes(),
                )
            })
            .unwrap();
        let reply = String::from_utf8(endpoint.request(b"hi").unwrap()).unwrap();
        let me = current_user_sid().unwrap();
        assert!(
            reply.starts_with(&format!("{me}:{}:", std::process::id())),
            "{reply}"
        );
        assert!(matches!(
            endpoint.serve(AccessPolicy::AnyUser, |_, _| None),
            Err(EndpointError::AlreadyServed)
        ));
    }

    #[test]
    fn silent_clients_cannot_hold_the_server() {
        let endpoint = test_endpoint("silent").with_request_budget(Duration::from_millis(300));
        let _server = endpoint
            .serve(AccessPolicy::SameUser, |_, request| Some(request))
            .unwrap();
        let location = test_location(&endpoint);
        // More silent connections than there are handler slots: each is
        // dropped at the request budget instead of holding its slot.
        let silent: Vec<_> = (0..12)
            .filter_map(|_| connect(&location, client::connect_window()).ok())
            .collect();
        let started = Instant::now();
        assert_eq!(endpoint.request(b"still here").unwrap(), b"still here");
        assert!(started.elapsed() < Duration::from_secs(3));
        drop(silent);
    }

    #[test]
    fn a_reply_larger_than_the_pipe_buffer_is_bounded_by_the_budget() {
        let endpoint = test_endpoint("large").with_request_budget(Duration::from_millis(300));
        let _server = endpoint
            .serve(AccessPolicy::SameUser, |_, _| Some(vec![1; 512 * 1024]))
            .unwrap();
        let location = test_location(&endpoint);
        let limits = Limits::default();
        let mut pipe = connect(&location, client::connect_window()).unwrap();
        let frame = wire::encode(Kind::Message, b"go", limits.max_message_len).unwrap();
        Timed::within(&mut pipe, limits.request_budget)
            .write_all(&frame)
            .unwrap();
        // Never read the reply: the server's write times out and its
        // slot comes back.
        std::thread::sleep(Duration::from_millis(800));
        assert_eq!(endpoint.request(b"x").unwrap().len(), 512 * 1024);
        drop(pipe);
    }
}
