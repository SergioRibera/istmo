//! Owner-only DACLs on Windows.
//!
//! The DACL is written as SDDL and applied with `SetNamedSecurityInfoW`
//! as a protected DACL, so nothing inherited from the parent widens it.

use std::io;
use std::os::windows::ffi::OsStrExt as _;
use std::path::Path;

use windows_sys::Win32::Foundation::{CloseHandle, HANDLE, LocalFree};
use windows_sys::Win32::Security::Authorization::{
    ConvertSidToStringSidW, ConvertStringSecurityDescriptorToSecurityDescriptorW,
    GetNamedSecurityInfoW, SDDL_REVISION_1, SE_FILE_OBJECT, SetNamedSecurityInfoW,
};
use windows_sys::Win32::Security::{
    ACCESS_ALLOWED_ACE, ACE_HEADER, ACL, DACL_SECURITY_INFORMATION, GetAce,
    GetSecurityDescriptorDacl, GetTokenInformation, OWNER_SECURITY_INFORMATION,
    PROTECTED_DACL_SECURITY_INFORMATION, PSECURITY_DESCRIPTOR, PSID, TOKEN_QUERY, TOKEN_USER,
    TokenUser,
};
use windows_sys::Win32::System::Threading::{GetCurrentProcess, OpenProcessToken};

use super::Exposure;

/// `LocalSystem`.
const SYSTEM: &str = "S-1-5-18";
/// `BUILTIN\Administrators`.
const ADMINISTRATORS: &str = "S-1-5-32-544";
/// `OWNER RIGHTS`: whoever owns the object.
const OWNER_RIGHTS: &str = "S-1-3-4";

/// ACE types that deny access (plain, object, callback, callback object).
const DENY_TYPES: [u8; 4] = [1, 6, 10, 12];
/// The plain allow ACE.
const ALLOW_TYPE: u8 = 0;

/// Replaces the DACL of `path` with a protected one granting `SYSTEM`,
/// `Administrators` and the process's user full control; a directory's
/// entries are inherited by what is created inside it.
pub(super) fn restrict(path: &Path, is_dir: bool) -> io::Result<()> {
    let user = process_user()?;
    let inherit = if is_dir { "OICI" } else { "" };
    let sddl = format!("D:P(A;{inherit};FA;;;SY)(A;{inherit};FA;;;BA)(A;{inherit};FA;;;{user})");
    let sddl = wide(sddl.encode_utf16());
    let mut descriptor: PSECURITY_DESCRIPTOR = std::ptr::null_mut();
    // SAFETY: `sddl` is NUL-terminated and outlives the call; `descriptor`
    // receives a `LocalAlloc`ed block freed below.
    let converted = unsafe {
        ConvertStringSecurityDescriptorToSecurityDescriptorW(
            sddl.as_ptr(),
            SDDL_REVISION_1,
            &raw mut descriptor,
            std::ptr::null_mut(),
        )
    };
    if converted == 0 {
        return Err(io::Error::last_os_error());
    }
    let applied = apply_dacl(path, descriptor);
    // SAFETY: allocated by the conversion above, not used afterwards.
    unsafe { LocalFree(descriptor) };
    applied
}

/// Sets the DACL of `descriptor` on `path` as a protected DACL.
fn apply_dacl(path: &Path, descriptor: PSECURITY_DESCRIPTOR) -> io::Result<()> {
    let mut present = 0;
    let mut defaulted = 0;
    let mut dacl: *mut ACL = std::ptr::null_mut();
    // SAFETY: `descriptor` is a valid descriptor (caller); the out-pointers
    // are valid; `dacl` points into `descriptor`, which outlives its use.
    if unsafe {
        GetSecurityDescriptorDacl(
            descriptor,
            &raw mut present,
            &raw mut dacl,
            &raw mut defaulted,
        )
    } == 0
    {
        return Err(io::Error::last_os_error());
    }
    if present == 0 || dacl.is_null() {
        return Err(io::Error::other("the owner-only descriptor has no DACL"));
    }
    let name = wide(path.as_os_str().encode_wide());
    // SAFETY: `name` is NUL-terminated and outlives the call; `dacl` is a
    // valid ACL inside the live descriptor; owner, group and SACL are not
    // changed (null with their flags absent).
    let status = unsafe {
        SetNamedSecurityInfoW(
            name.as_ptr(),
            SE_FILE_OBJECT,
            DACL_SECURITY_INFORMATION | PROTECTED_DACL_SECURITY_INFORMATION,
            std::ptr::null_mut(),
            std::ptr::null_mut(),
            dacl,
            std::ptr::null(),
        )
    };
    if status != 0 {
        return Err(io::Error::from_raw_os_error(status.cast_signed()));
    }
    Ok(())
}

/// The first allow entry of the DACL of `path` for someone other than its
/// owner, `SYSTEM`, `Administrators` or `OWNER RIGHTS`.
pub(super) fn exposure(path: &Path) -> io::Result<Option<Exposure>> {
    let name = wide(path.as_os_str().encode_wide());
    let mut owner: PSID = std::ptr::null_mut();
    let mut dacl: *mut ACL = std::ptr::null_mut();
    let mut descriptor: PSECURITY_DESCRIPTOR = std::ptr::null_mut();
    // SAFETY: `name` is NUL-terminated and outlives the call; the
    // out-pointers are valid; `owner` and `dacl` point into `descriptor`,
    // a `LocalAlloc`ed block freed below.
    let status = unsafe {
        GetNamedSecurityInfoW(
            name.as_ptr(),
            SE_FILE_OBJECT,
            OWNER_SECURITY_INFORMATION | DACL_SECURITY_INFORMATION,
            &raw mut owner,
            std::ptr::null_mut(),
            &raw mut dacl,
            std::ptr::null_mut(),
            &raw mut descriptor,
        )
    };
    if status != 0 {
        return Err(io::Error::from_raw_os_error(status.cast_signed()));
    }
    // SAFETY: `owner` and `dacl` point into the live descriptor.
    let found = unsafe { first_exposure(owner, dacl) };
    // SAFETY: allocated by `GetNamedSecurityInfoW`, not used afterwards.
    unsafe { LocalFree(descriptor) };
    found
}

/// # Safety
///
/// `owner` must be a valid SID and `dacl` null or a valid ACL, both alive
/// for the call.
unsafe fn first_exposure(owner: PSID, dacl: *const ACL) -> io::Result<Option<Exposure>> {
    if dacl.is_null() {
        return Ok(Some(Exposure::NoDacl));
    }
    // SAFETY: valid SID (caller contract).
    let owner = unsafe { sid_string(owner) }?;
    // SAFETY: valid ACL (caller contract).
    let count = unsafe { (*dacl).AceCount };
    for index in 0..u32::from(count) {
        let mut ace: *mut core::ffi::c_void = std::ptr::null_mut();
        // SAFETY: `index` is below the ACL's entry count; `ace` receives a
        // pointer into the ACL.
        if unsafe { GetAce(dacl, index, &raw mut ace) } == 0 {
            return Err(io::Error::last_os_error());
        }
        // SAFETY: every ACE starts with its header.
        let kind = unsafe { (*ace.cast::<ACE_HEADER>()).AceType };
        if DENY_TYPES.contains(&kind) {
            continue;
        }
        if kind != ALLOW_TYPE {
            return Ok(Some(Exposure::UnreadableEntry(kind)));
        }
        let allowed = ace.cast::<ACCESS_ALLOWED_ACE>();
        // SAFETY: a plain allow ACE holds its SID from `SidStart` on,
        // inside the ACL.
        let sid = unsafe { sid_string((&raw mut (*allowed).SidStart).cast()) }?;
        if !(sid == owner || sid == SYSTEM || sid == ADMINISTRATORS || sid == OWNER_RIGHTS) {
            return Ok(Some(Exposure::Sid(sid)));
        }
    }
    Ok(None)
}

/// String SID of the user the process runs as.
fn process_user() -> io::Result<String> {
    let mut token: HANDLE = std::ptr::null_mut();
    // SAFETY: the pseudo handle of the current process needs no closing;
    // `token` is a valid out-pointer, closed below.
    if unsafe { OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &raw mut token) } == 0 {
        return Err(io::Error::last_os_error());
    }
    let user = token_user(token);
    // SAFETY: opened above, not used afterwards.
    unsafe { CloseHandle(token) };
    user
}

fn token_user(token: HANDLE) -> io::Result<String> {
    let mut len = 0_u32;
    // SAFETY: a null buffer with length 0 asks for the size; the call
    // fails with `ERROR_INSUFFICIENT_BUFFER`, checked through `len`.
    unsafe { GetTokenInformation(token, TokenUser, std::ptr::null_mut(), 0, &raw mut len) };
    if (len as usize) < size_of::<TOKEN_USER>() {
        return Err(io::Error::last_os_error());
    }
    // `u64` storage keeps the structure pointer-aligned.
    let mut buffer = vec![0_u64; (len as usize).div_ceil(size_of::<u64>())];
    // SAFETY: `buffer` holds at least `len` writable bytes.
    if unsafe {
        GetTokenInformation(
            token,
            TokenUser,
            buffer.as_mut_ptr().cast(),
            len,
            &raw mut len,
        )
    } == 0
    {
        return Err(io::Error::last_os_error());
    }
    let user = buffer.as_ptr().cast::<TOKEN_USER>();
    // SAFETY: the buffer starts with a whole `TOKEN_USER` (size checked
    // above) whose SID points inside the same buffer, alive here.
    unsafe { sid_string((*user).User.Sid) }
}

/// String form (`S-1-…`) of a SID.
///
/// # Safety
///
/// `sid` must point at a valid SID for the duration of the call.
unsafe fn sid_string(sid: PSID) -> io::Result<String> {
    let mut text: windows_sys::core::PWSTR = std::ptr::null_mut();
    // SAFETY: valid SID (caller contract); `text` receives a `LocalAlloc`ed,
    // NUL-terminated string freed below.
    if unsafe { ConvertSidToStringSidW(sid, &raw mut text) } == 0 {
        return Err(io::Error::last_os_error());
    }
    let mut len = 0;
    // SAFETY: `text` is NUL-terminated, so every unit up to it is readable.
    while unsafe { *text.add(len) } != 0 {
        len += 1;
    }
    // SAFETY: `len` units before the terminator are readable.
    let string = String::from_utf16_lossy(unsafe { std::slice::from_raw_parts(text, len) });
    // SAFETY: allocated by the conversion, not used afterwards.
    unsafe { LocalFree(text.cast()) };
    Ok(string)
}

fn wide(units: impl Iterator<Item = u16>) -> Vec<u16> {
    units.chain(std::iter::once(0)).collect()
}
