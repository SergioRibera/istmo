//! Windows system DNS: NRPT rules route the domains (and `.` for the
//! default route) to the resolver, and the tunnel adapter's `NameServer`
//! lists it, so the DNS Client service sends matching names there. The
//! adapter's `SearchList` holds the search domains.
//!
//! Rules go to the local `DnsPolicyConfig` key, or to the Group Policy one
//! when that holds rules (Windows then ignores local rules). After each
//! change the resolver cache is flushed and the DNS Client is told its
//! parameters changed (`SERVICE_CONTROL_PARAMCHANGE`); Group Policy rules
//! are refreshed with `RefreshPolicyEx`. Windows only queries NRPT servers
//! on port 53.

use std::ffi::OsStr;
use std::io;
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr};
use std::os::windows::ffi::OsStrExt;
use std::thread::JoinHandle;

use windows_sys::Win32::Foundation::{CloseHandle, HANDLE, WAIT_OBJECT_0};
use windows_sys::Win32::Foundation::{
    ERROR_BUFFER_OVERFLOW, ERROR_FILE_NOT_FOUND, ERROR_SUCCESS, WIN32_ERROR,
};
use windows_sys::Win32::NetworkManagement::IpHelper::{
    ConvertInterfaceLuidToGuid, GAA_FLAG_SKIP_ANYCAST, GAA_FLAG_SKIP_FRIENDLY_NAME,
    GAA_FLAG_SKIP_MULTICAST, GetAdaptersAddresses, IP_ADAPTER_ADDRESSES_LH,
};
use windows_sys::Win32::NetworkManagement::Ndis::{IfOperStatusUp, NET_LUID_LH};
use windows_sys::Win32::Networking::WinSock::{
    AF_INET, AF_INET6, AF_UNSPEC, SOCKADDR, SOCKADDR_IN, SOCKADDR_IN6,
};
use windows_sys::Win32::System::GroupPolicy::{RP_FORCE, RefreshPolicyEx};
use windows_sys::Win32::System::LibraryLoader::{
    GetProcAddress, LOAD_LIBRARY_SEARCH_SYSTEM32, LoadLibraryExW,
};
use windows_sys::Win32::System::Registry::{
    HKEY, HKEY_LOCAL_MACHINE, KEY_ALL_ACCESS, KEY_NOTIFY, REG_DWORD, REG_MULTI_SZ,
    REG_NOTIFY_CHANGE_LAST_SET, REG_NOTIFY_CHANGE_NAME, REG_OPTION_NON_VOLATILE, REG_SZ,
    REG_VALUE_TYPE, RegCloseKey, RegCreateKeyExW, RegDeleteTreeW, RegDeleteValueW, RegEnumKeyExW,
    RegNotifyChangeKeyValue, RegOpenKeyExW, RegQueryValueExW, RegSetValueExW,
};
use windows_sys::Win32::System::Services::{
    CloseServiceHandle, ControlService, OpenSCManagerW, OpenServiceW, SC_MANAGER_CONNECT,
    SERVICE_CONTROL_PARAMCHANGE, SERVICE_PAUSE_CONTINUE, SERVICE_STATUS,
};
use windows_sys::Win32::System::Threading::{
    CreateEventW, INFINITE, SetEvent, WaitForMultipleObjects,
};
use windows_sys::core::GUID;

use super::nrpt::{self, RegValue};
use super::{DnsBackend, DnsError, DnsRouting, Record};
use crate::desktop::{Interface, Journal};

const TCPIP: &str = r"SYSTEM\CurrentControlSet\Services\Tcpip\Parameters\Interfaces";
const TCPIP6: &str = r"SYSTEM\CurrentControlSet\Services\Tcpip6\Parameters\Interfaces";

fn error(
    op: &'static str,
    source: impl Into<Box<dyn std::error::Error + Send + Sync>>,
) -> DnsError {
    DnsError::backend(DnsBackend::WindowsNrpt, op, source)
}

fn win32_error(op: &'static str, code: WIN32_ERROR) -> DnsError {
    error(op, std::io::Error::from_raw_os_error(code.cast_signed()))
}

fn wide(text: &str) -> Vec<u16> {
    OsStr::new(text).encode_wide().chain([0]).collect()
}

/// An open `HKLM` key, closed on drop.
struct Key(HKEY);

// SAFETY: registry key handles may be used and closed from any thread.
unsafe impl Send for Key {}

impl Drop for Key {
    fn drop(&mut self) {
        // SAFETY: the key was opened by this module and is closed once.
        unsafe { RegCloseKey(self.0) };
    }
}

impl Key {
    fn create(path: &str) -> Result<Self, WIN32_ERROR> {
        let path = wide(path);
        let mut key: HKEY = std::ptr::null_mut();
        // SAFETY: `path` is NUL-terminated and `key` writable.
        let code = unsafe {
            RegCreateKeyExW(
                HKEY_LOCAL_MACHINE,
                path.as_ptr(),
                0,
                std::ptr::null(),
                REG_OPTION_NON_VOLATILE,
                KEY_ALL_ACCESS,
                std::ptr::null(),
                &raw mut key,
                std::ptr::null_mut(),
            )
        };
        if code == ERROR_SUCCESS {
            Ok(Self(key))
        } else {
            Err(code)
        }
    }

    fn open(path: &str) -> Result<Self, WIN32_ERROR> {
        let path = wide(path);
        let mut key: HKEY = std::ptr::null_mut();
        // SAFETY: `path` is NUL-terminated and `key` writable.
        let code = unsafe {
            RegOpenKeyExW(
                HKEY_LOCAL_MACHINE,
                path.as_ptr(),
                0,
                KEY_ALL_ACCESS,
                &raw mut key,
            )
        };
        if code == ERROR_SUCCESS {
            Ok(Self(key))
        } else {
            Err(code)
        }
    }

    fn set(&self, name: &str, value: &RegValue) -> Result<(), WIN32_ERROR> {
        let kind: REG_VALUE_TYPE = match value {
            RegValue::Dword(_) => REG_DWORD,
            RegValue::Sz(_) => REG_SZ,
            RegValue::MultiSz(_) => REG_MULTI_SZ,
        };
        let bytes = value.bytes();
        let name = wide(name);
        let len = u32::try_from(bytes.len()).unwrap_or(u32::MAX);
        // SAFETY: `name` is NUL-terminated and `bytes` holds `len` bytes of
        // the value in the layout `kind` expects.
        let code = unsafe { RegSetValueExW(self.0, name.as_ptr(), 0, kind, bytes.as_ptr(), len) };
        if code == ERROR_SUCCESS {
            Ok(())
        } else {
            Err(code)
        }
    }

    /// A `REG_SZ` value, `None` when absent.
    fn get_string(&self, name: &str) -> Option<String> {
        let name = wide(name);
        let mut buf = vec![0u16; 1024];
        let mut len = u32::try_from(buf.len() * 2).unwrap_or(0);
        // SAFETY: `buf` is writable for `len` bytes.
        let code = unsafe {
            RegQueryValueExW(
                self.0,
                name.as_ptr(),
                std::ptr::null(),
                std::ptr::null_mut(),
                buf.as_mut_ptr().cast(),
                &raw mut len,
            )
        };
        if code != ERROR_SUCCESS {
            return None;
        }
        let units = usize::try_from(len).unwrap_or(0) / 2;
        let text = String::from_utf16_lossy(&buf[..units.min(buf.len())]);
        Some(text.trim_end_matches('\0').to_owned())
    }

    fn delete_value(&self, name: &str) {
        let name = wide(name);
        // SAFETY: `name` is NUL-terminated.
        unsafe { RegDeleteValueW(self.0, name.as_ptr()) };
    }

    fn has_subkeys(&self) -> bool {
        let mut name = [0u16; 256];
        let mut len = u32::try_from(name.len()).unwrap_or(0);
        // SAFETY: `name` is writable for `len` characters.
        let code = unsafe {
            RegEnumKeyExW(
                self.0,
                0,
                name.as_mut_ptr(),
                &raw mut len,
                std::ptr::null(),
                std::ptr::null_mut(),
                std::ptr::null_mut(),
                std::ptr::null_mut(),
            )
        };
        code == ERROR_SUCCESS
    }
}

fn delete_tree(parent: &str, name: &str) -> Result<(), DnsError> {
    let Ok(key) = Key::open(parent) else {
        return Ok(());
    };
    let name = wide(name);
    // SAFETY: `key` is open and `name` NUL-terminated.
    match unsafe { RegDeleteTreeW(key.0, name.as_ptr()) } {
        ERROR_SUCCESS | ERROR_FILE_NOT_FOUND => Ok(()),
        code => Err(win32_error("delete an NRPT rule", code)),
    }
}

/// Where rules go: the Group Policy key when it holds rules.
fn rules_parent() -> (&'static str, bool) {
    match Key::open(nrpt::POLICY_KEY) {
        Ok(key) if key.has_subkeys() => (nrpt::POLICY_KEY, true),
        _ => (nrpt::LOCAL_KEY, false),
    }
}

/// Flushes the DNS Client's cache; `false` when it could not.
fn flush_cache() -> bool {
    // SAFETY: plain calls with valid arguments.
    unsafe {
        let dnsapi = wide("dnsapi.dll");
        let module = LoadLibraryExW(
            dnsapi.as_ptr(),
            std::ptr::null_mut(),
            LOAD_LIBRARY_SEARCH_SYSTEM32,
        );
        if !module.is_null()
            && let Some(flush) = GetProcAddress(module, c"DnsFlushResolverCache".as_ptr().cast())
        {
            // `BOOL DnsFlushResolverCache(void)`, exported by dnsapi.dll.
            let flush: unsafe extern "system" fn() -> i32 = std::mem::transmute(flush);
            return flush() != 0;
        }
        false
    }
}

/// Flushes the cache and makes the DNS Client reread its configuration.
fn refresh(policy: bool) {
    // SAFETY: plain calls with valid arguments; failures are only logged.
    unsafe {
        if policy {
            RefreshPolicyEx(1, RP_FORCE);
        }
        flush_cache();
        let scm = OpenSCManagerW(std::ptr::null(), std::ptr::null(), SC_MANAGER_CONNECT);
        if !scm.is_null() {
            let name = wide("Dnscache");
            let service = OpenServiceW(scm, name.as_ptr(), SERVICE_PAUSE_CONTINUE);
            if service.is_null() {
                tracing::debug!("cannot open Dnscache to signal a parameter change");
            } else {
                let mut status: SERVICE_STATUS = std::mem::zeroed();
                if ControlService(service, SERVICE_CONTROL_PARAMCHANGE, &raw mut status) == 0 {
                    tracing::debug!(
                        error = %std::io::Error::last_os_error(),
                        "Dnscache refused SERVICE_CONTROL_PARAMCHANGE"
                    );
                }
                CloseServiceHandle(service);
            }
            CloseServiceHandle(scm);
        }
    }
}

fn interface_guid(luid: u64) -> Result<String, DnsError> {
    let luid = NET_LUID_LH { Value: luid };
    // SAFETY: GUID is plain data.
    let mut guid: GUID = unsafe { std::mem::zeroed() };
    // SAFETY: both pointers refer to live locals.
    let code = unsafe { ConvertInterfaceLuidToGuid(&raw const luid, &raw mut guid) };
    if code != ERROR_SUCCESS {
        return Err(win32_error("find the adapter GUID", code));
    }
    Ok(nrpt::guid_string(
        guid.data1, guid.data2, guid.data3, guid.data4,
    ))
}

/// What was applied.
#[derive(Debug)]
pub(crate) struct Applied {
    rules: Vec<(String, String)>,
    policy: bool,
    /// `(key, previous NameServer)`.
    name_server: Option<(String, Option<String>)>,
    /// `(key, previous SearchList)`.
    search: Vec<(String, Option<String>)>,
}

#[expect(clippy::unused_async, reason = "same signature as the D-Bus backends")]
pub(super) async fn detect() -> Result<DnsBackend, DnsError> {
    Ok(DnsBackend::WindowsNrpt)
}

#[expect(clippy::unused_async, reason = "same signature as the D-Bus backends")]
pub(super) async fn apply(
    backend: DnsBackend,
    interface: &Interface,
    routing: &DnsRouting,
    journal: &Journal,
    record: &mut Record,
) -> Result<Applied, DnsError> {
    if backend != DnsBackend::WindowsNrpt {
        return Err(DnsError::NoBackend {
            reason: format!("{backend} is not available on Windows"),
        });
    }
    let (parent, policy) = rules_parent();
    let mut applied = Applied {
        rules: Vec::new(),
        policy,
        name_server: None,
        search: Vec::new(),
    };
    let result = apply_into(interface, routing, journal, record, parent, &mut applied);
    refresh(policy);
    if let Err(failure) = result {
        let _ = revert_applied(&mut applied);
        return Err(failure);
    }
    Ok(applied)
}

fn apply_into(
    interface: &Interface,
    routing: &DnsRouting,
    journal: &Journal,
    record: &mut Record,
    parent: &str,
    applied: &mut Applied,
) -> Result<(), DnsError> {
    let server = routing.resolver().ip();
    for (n, namespaces) in nrpt::namespaces(routing).iter().enumerate() {
        let name = nrpt::rule_name(interface.luid(), n);
        record.push(journal, "nrpt-rule", format!("{parent}|{name}"))?;
        applied.rules.push((parent.to_owned(), name.clone()));
        let key = Key::create(&format!(r"{parent}\{name}"))
            .map_err(|code| win32_error("create an NRPT rule", code))?;
        for (value_name, value) in nrpt::rule_values(namespaces, server) {
            key.set(value_name, &value)
                .map_err(|code| win32_error("write an NRPT rule", code))?;
        }
    }
    let guid = interface_guid(interface.luid())?;
    let base = if server.is_ipv6() { TCPIP6 } else { TCPIP };
    let path = format!(r"{base}\{guid}");
    let key =
        Key::create(&path).map_err(|code| win32_error("open the adapter's TCP/IP key", code))?;
    let previous = key.get_string("NameServer");
    record.push(
        journal,
        "name-server",
        format!("{path}|{}", previous.as_deref().unwrap_or("-")),
    )?;
    applied.name_server = Some((path, previous));
    key.set("NameServer", &RegValue::Sz(server.to_string()))
        .map_err(|code| win32_error("set the adapter's name server", code))?;
    let Some(list) = nrpt::search_list(routing) else {
        return Ok(());
    };
    for base in [TCPIP, TCPIP6] {
        let path = format!(r"{base}\{guid}");
        let key = Key::create(&path)
            .map_err(|code| win32_error("open the adapter's TCP/IP key", code))?;
        let previous = key.get_string("SearchList");
        record.push(
            journal,
            "search-list",
            format!("{path}|{}", previous.as_deref().unwrap_or("-")),
        )?;
        applied.search.push((path, previous));
        key.set("SearchList", &RegValue::Sz(list.clone()))
            .map_err(|code| win32_error("set the adapter's search list", code))?;
    }
    Ok(())
}

/// Puts a value of an adapter's key back; the adapter may be gone.
fn restore_value(path: &str, name: &str, previous: Option<&str>) -> Result<(), DnsError> {
    let Ok(key) = Key::open(path) else {
        return Ok(());
    };
    previous.map_or_else(
        || {
            key.delete_value(name);
            Ok(())
        },
        |value| {
            key.set(name, &RegValue::Sz(value.to_owned()))
                .map_err(|code| win32_error("restore the adapter's DNS settings", code))
        },
    )
}

fn revert_applied(applied: &mut Applied) -> Result<(), DnsError> {
    let mut first = None;
    for (parent, name) in std::mem::take(&mut applied.rules) {
        if let Err(e) = delete_tree(&parent, &name) {
            first.get_or_insert(e);
        }
    }
    if let Some((path, previous)) = applied.name_server.take()
        && let Err(e) = restore_value(&path, "NameServer", previous.as_deref())
    {
        first.get_or_insert(e);
    }
    for (path, previous) in std::mem::take(&mut applied.search) {
        if let Err(e) = restore_value(&path, "SearchList", previous.as_deref()) {
            first.get_or_insert(e);
        }
    }
    refresh(applied.policy);
    first.map_or(Ok(()), Err)
}

#[expect(clippy::unused_async, reason = "same signature as the D-Bus backends")]
pub(super) async fn revert(
    _backend: DnsBackend,
    _interface: &Interface,
    applied: &mut Applied,
) -> Result<(), DnsError> {
    revert_applied(applied)
}

#[expect(clippy::unused_async, reason = "same signature as the D-Bus backends")]
pub(super) async fn upstreams(
    _backend: DnsBackend,
    interface: &Interface,
    _applied: &Applied,
) -> Result<Vec<SocketAddr>, DnsError> {
    adapter_dns_servers(interface.luid())
}

/// DNS servers of every up adapter except the one with `own` LUID.
fn adapter_dns_servers(own: u64) -> Result<Vec<SocketAddr>, DnsError> {
    let flags = GAA_FLAG_SKIP_ANYCAST | GAA_FLAG_SKIP_MULTICAST | GAA_FLAG_SKIP_FRIENDLY_NAME;
    let mut buf: Vec<u64> = vec![0; 2048];
    loop {
        let mut len = u32::try_from(buf.len() * 8).unwrap_or(u32::MAX);
        // SAFETY: `buf` is writable (and 8-aligned) for `len` bytes.
        let code = unsafe {
            GetAdaptersAddresses(
                u32::from(AF_UNSPEC),
                flags,
                std::ptr::null(),
                buf.as_mut_ptr().cast(),
                &raw mut len,
            )
        };
        match code {
            ERROR_SUCCESS => break,
            ERROR_BUFFER_OVERFLOW => buf.resize(usize::try_from(len).unwrap_or(0) / 8 + 1, 0),
            code => return Err(win32_error("list the adapters", code)),
        }
    }
    let mut servers = Vec::new();
    let mut adapter = buf.as_ptr().cast::<IP_ADAPTER_ADDRESSES_LH>();
    // SAFETY: GetAdaptersAddresses filled `buf` with a linked list of
    // adapters whose pointers stay valid while `buf` lives.
    unsafe {
        while let Some(current) = adapter.as_ref() {
            if current.Luid.Value != own && current.OperStatus == IfOperStatusUp {
                let mut dns = current.FirstDnsServerAddress.cast_const();
                while let Some(server) = dns.as_ref() {
                    if let Some(ip) = sockaddr_ip(server.Address.lpSockaddr) {
                        servers.push(SocketAddr::new(ip, 53));
                    }
                    dns = server.Next.cast_const();
                }
            }
            adapter = current.Next.cast_const();
        }
    }
    Ok(servers)
}

/// The address of a `SOCKADDR_IN` / `SOCKADDR_IN6`.
///
/// # Safety
///
/// `address` is null or points to a socket address of its family's size.
unsafe fn sockaddr_ip(address: *const SOCKADDR) -> Option<IpAddr> {
    // SAFETY: the caller guarantees a valid socket address or null.
    let family = unsafe { address.as_ref() }?.sa_family;
    if family == AF_INET {
        // SAFETY: an AF_INET address is a SOCKADDR_IN, possibly unaligned.
        let v4 = unsafe { address.cast::<SOCKADDR_IN>().read_unaligned() };
        // SAFETY: every bit pattern of the union is a valid u32.
        let raw = unsafe { v4.sin_addr.S_un.S_addr };
        Some(IpAddr::V4(Ipv4Addr::from(raw.to_ne_bytes())))
    } else if family == AF_INET6 {
        // SAFETY: an AF_INET6 address is a SOCKADDR_IN6, possibly unaligned.
        let v6 = unsafe { address.cast::<SOCKADDR_IN6>().read_unaligned() };
        // SAFETY: every bit pattern of the union is a valid byte array.
        Some(IpAddr::V6(Ipv6Addr::from(unsafe { v6.sin6_addr.u.Byte })))
    } else {
        None
    }
}

#[expect(clippy::unused_async, reason = "same signature as the D-Bus backends")]
pub(super) async fn recover(record: &Record, _journal: &Journal) -> Result<(), DnsError> {
    let mut policy = false;
    for value in record.values("nrpt-rule") {
        if let Some((parent, name)) = value.split_once('|') {
            policy |= parent == nrpt::POLICY_KEY;
            delete_tree(parent, name)?;
        }
    }
    for (entry, name) in [("name-server", "NameServer"), ("search-list", "SearchList")] {
        for value in record.values(entry) {
            if let Some((path, previous)) = value.split_once('|') {
                restore_value(path, name, (previous != "-").then_some(previous))?;
            }
        }
    }
    refresh(policy);
    Ok(())
}

#[expect(clippy::unused_async, reason = "same signature as the D-Bus backends")]
pub(super) async fn flush(_applied: &Applied) -> Result<bool, DnsError> {
    Ok(flush_cache())
}

#[expect(clippy::unused_async, reason = "same signature as the D-Bus backends")]
pub(super) async fn intact(
    _backend: DnsBackend,
    _interface: &Interface,
    routing: &DnsRouting,
    applied: &Applied,
) -> Result<Option<bool>, DnsError> {
    let rules = applied
        .rules
        .iter()
        .all(|(parent, name)| Key::open(&format!(r"{parent}\{name}")).is_ok());
    let server = routing.resolver().ip().to_string();
    let name_server = applied.name_server.as_ref().is_none_or(|(path, _)| {
        Key::open(path)
            .is_ok_and(|key| key.get_string("NameServer").as_deref() == Some(server.as_str()))
    });
    let search = nrpt::search_list(routing).is_none_or(|list| {
        applied.search.iter().all(|(path, _)| {
            Key::open(path)
                .is_ok_and(|key| key.get_string("SearchList").as_deref() == Some(list.as_str()))
        })
    });
    Ok(Some(rules && name_server && search))
}

/// Keys whose subtrees hold what this backend writes.
const WATCHED_KEYS: [&str; 4] = [
    r"SYSTEM\CurrentControlSet\Services\Dnscache\Parameters",
    r"SOFTWARE\Policies\Microsoft\Windows NT\DNSClient",
    TCPIP,
    TCPIP6,
];

/// An event handle closed on drop.
struct Event(HANDLE);

// SAFETY: event handles may be waited on, signalled and closed from any
// thread.
unsafe impl Send for Event {}
// SAFETY: as above.
unsafe impl Sync for Event {}

impl Event {
    fn new() -> io::Result<Self> {
        // SAFETY: an unnamed auto-reset event, initially unset.
        let handle = unsafe { CreateEventW(std::ptr::null(), 0, 0, std::ptr::null()) };
        if handle.is_null() {
            Err(io::Error::last_os_error())
        } else {
            Ok(Self(handle))
        }
    }
}

impl Drop for Event {
    fn drop(&mut self) {
        // SAFETY: the handle is owned and closed once.
        unsafe { CloseHandle(self.0) };
    }
}

/// Opens `path` for change notifications.
fn notify_key(path: &str) -> Option<Key> {
    let path = wide(path);
    let mut key: HKEY = std::ptr::null_mut();
    // SAFETY: `path` is NUL-terminated and `key` writable.
    let code = unsafe {
        RegOpenKeyExW(
            HKEY_LOCAL_MACHINE,
            path.as_ptr(),
            0,
            KEY_NOTIFY,
            &raw mut key,
        )
    };
    (code == ERROR_SUCCESS).then_some(Key(key))
}

/// Arms a one-shot notification of `key`'s subtree on `event`.
fn arm(key: &Key, event: &Event) -> bool {
    // SAFETY: `key` is open with KEY_NOTIFY and `event` a live event.
    let code = unsafe {
        RegNotifyChangeKeyValue(
            key.0,
            1,
            REG_NOTIFY_CHANGE_NAME | REG_NOTIFY_CHANGE_LAST_SET,
            event.0,
            1,
        )
    };
    code == ERROR_SUCCESS
}

/// A thread waiting on registry notifications of [`WATCHED_KEYS`].
pub(crate) struct Watcher {
    receiver: flume::Receiver<()>,
    quit: std::sync::Arc<Event>,
    thread: Option<JoinHandle<()>>,
}

impl Watcher {
    pub(crate) fn new() -> io::Result<Self> {
        let (sender, receiver) = flume::bounded(1);
        let quit = std::sync::Arc::new(Event::new()?);
        let mut watched = Vec::new();
        for path in WATCHED_KEYS {
            if let Some(key) = notify_key(path) {
                let event = Event::new()?;
                if arm(&key, &event) {
                    watched.push((key, event));
                }
            }
        }
        let thread = {
            let quit = std::sync::Arc::clone(&quit);
            std::thread::Builder::new()
                .name("istmo-vpn-dns-watch".to_owned())
                .spawn(move || {
                    let mut handles: Vec<HANDLE> =
                        watched.iter().map(|(_, event)| event.0).collect();
                    handles.push(quit.0);
                    let count = u32::try_from(handles.len()).unwrap_or(0);
                    loop {
                        // SAFETY: every handle is a live event owned by
                        // this thread or by the watcher.
                        let result =
                            unsafe { WaitForMultipleObjects(count, handles.as_ptr(), 0, INFINITE) };
                        let index = usize::try_from(result.wrapping_sub(WAIT_OBJECT_0))
                            .unwrap_or(usize::MAX);
                        let Some((key, event)) = watched.get(index) else {
                            break;
                        };
                        let _ = sender.try_send(());
                        if !arm(key, event) {
                            break;
                        }
                    }
                })?
        };
        Ok(Self {
            receiver,
            quit,
            thread: Some(thread),
        })
    }

    #[expect(
        clippy::needless_pass_by_ref_mut,
        reason = "same signature as the inotify watcher"
    )]
    pub(crate) async fn changed(&mut self) -> io::Result<()> {
        self.receiver
            .recv_async()
            .await
            .map_err(|_| io::Error::new(io::ErrorKind::BrokenPipe, "the DNS watcher stopped"))?;
        while self.receiver.try_recv().is_ok() {}
        Ok(())
    }
}

impl Drop for Watcher {
    fn drop(&mut self) {
        // SAFETY: `quit` is a live event.
        unsafe { SetEvent(self.quit.0) };
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}
