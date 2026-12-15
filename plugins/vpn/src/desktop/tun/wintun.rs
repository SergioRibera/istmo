//! Wintun (<https://www.wintun.net>) loaded at run time from `wintun.dll`.
//!
//! The DLL is not embedded: its license allows redistributing the
//! unmodified, signed `wintun.dll` alongside software that uses its API, so
//! the app ships it next to its executable (nix-bundle-app copies DLLs
//! beside the `.exe`). It is loaded with `LOAD_LIBRARY_SEARCH_APPLICATION_DIR
//! | LOAD_LIBRARY_SEARCH_SYSTEM32`, never from the current directory or
//! `PATH`, or from the path the app configures.

use std::ffi::c_void;
use std::io;
use std::os::windows::ffi::OsStrExt;
use std::path::Path;
use std::ptr::NonNull;
use std::sync::OnceLock;

use windows_sys::Win32::Foundation::{FreeLibrary, HANDLE};
use windows_sys::Win32::NetworkManagement::Ndis::NET_LUID_LH;
use windows_sys::Win32::System::LibraryLoader::{
    GetProcAddress, LOAD_LIBRARY_SEARCH_APPLICATION_DIR, LOAD_LIBRARY_SEARCH_SYSTEM32,
    LOAD_WITH_ALTERED_SEARCH_PATH, LoadLibraryExW,
};
use windows_sys::core::GUID;

use super::TunError;

/// `WINTUN_MIN_RING_CAPACITY` / `WINTUN_MAX_RING_CAPACITY`.
pub(crate) const MIN_RING_CAPACITY: u32 = 0x2_0000;
pub(crate) const MAX_RING_CAPACITY: u32 = 0x400_0000;
/// 4 MiB per ring, as `WireGuard` uses.
pub(crate) const DEFAULT_RING_CAPACITY: u32 = 0x40_0000;
/// `WINTUN_MAX_IP_PACKET_SIZE`.
pub(crate) const MAX_IP_PACKET_SIZE: u32 = 0xffff;

type CreateAdapterFn =
    unsafe extern "system" fn(*const u16, *const u16, *const GUID) -> *mut c_void;
type CloseAdapterFn = unsafe extern "system" fn(*mut c_void);
type GetAdapterLuidFn = unsafe extern "system" fn(*mut c_void, *mut NET_LUID_LH);
type GetRunningDriverVersionFn = unsafe extern "system" fn() -> u32;
type StartSessionFn = unsafe extern "system" fn(*mut c_void, u32) -> *mut c_void;
type EndSessionFn = unsafe extern "system" fn(*mut c_void);
type GetReadWaitEventFn = unsafe extern "system" fn(*mut c_void) -> HANDLE;
type ReceivePacketFn = unsafe extern "system" fn(*mut c_void, *mut u32) -> *mut u8;
type ReleaseReceivePacketFn = unsafe extern "system" fn(*mut c_void, *const u8);
type AllocateSendPacketFn = unsafe extern "system" fn(*mut c_void, u32) -> *mut u8;
type SendPacketFn = unsafe extern "system" fn(*mut c_void, *const u8);

/// The Wintun API of one loaded `wintun.dll`.
pub(crate) struct Api {
    pub(crate) createadapter: CreateAdapterFn,
    pub(crate) closeadapter: CloseAdapterFn,
    pub(crate) getadapter_luid: GetAdapterLuidFn,
    pub(crate) get_running_driver_version: GetRunningDriverVersionFn,
    pub(crate) start_session: StartSessionFn,
    pub(crate) end_session: EndSessionFn,
    pub(crate) get_read_wait_event: GetReadWaitEventFn,
    pub(crate) receive_packet: ReceivePacketFn,
    pub(crate) release_receive_packet: ReleaseReceivePacketFn,
    pub(crate) allocate_send_packet: AllocateSendPacketFn,
    pub(crate) send_packet: SendPacketFn,
}

// SAFETY: the module stays loaded for the life of the process (it is never
// freed once stored), the fields are plain function pointers, and Wintun
// documents its functions as callable from any thread.
unsafe impl Send for Api {}
// SAFETY: as above; nothing in `Api` is mutated after loading.
unsafe impl Sync for Api {}

static LOADED: OnceLock<Api> = OnceLock::new();

/// The process's Wintun API, loading `wintun.dll` on first use (from
/// `path`, or the executable's directory and then `System32`). The first
/// successful load wins for the life of the process.
pub(crate) fn load(path: Option<&Path>) -> Result<&'static Api, TunError> {
    if let Some(api) = LOADED.get() {
        return Ok(api);
    }
    // A racing thread's load is dropped without `FreeLibrary`: the module
    // is the same one (reference counted), loaded for the process's life.
    let api = Api::load(path)?;
    Ok(LOADED.get_or_init(|| api))
}

fn wide(text: &std::ffi::OsStr) -> Vec<u16> {
    text.encode_wide().chain(std::iter::once(0)).collect()
}

impl Api {
    fn load(path: Option<&Path>) -> Result<Self, TunError> {
        let (name, flags, location) = path.map_or_else(
            || {
                (
                    wide(std::ffi::OsStr::new("wintun.dll")),
                    LOAD_LIBRARY_SEARCH_APPLICATION_DIR | LOAD_LIBRARY_SEARCH_SYSTEM32,
                    "wintun.dll next to the executable or in System32".to_owned(),
                )
            },
            |path| {
                (
                    wide(path.as_os_str()),
                    LOAD_WITH_ALTERED_SEARCH_PATH,
                    path.display().to_string(),
                )
            },
        );
        // SAFETY: `name` is NUL-terminated UTF-16 alive for the call.
        let module = unsafe { LoadLibraryExW(name.as_ptr(), std::ptr::null_mut(), flags) };
        if module.is_null() {
            return Err(TunError::DriverLoad {
                location,
                source: io::Error::last_os_error(),
            });
        }
        let symbol =
            |name: &'static str| -> Result<unsafe extern "system" fn() -> isize, TunError> {
                let c_name = format!("{name}\0");
                // SAFETY: `module` is loaded and `c_name` NUL-terminated.
                unsafe { GetProcAddress(module, c_name.as_ptr()) }
                    .ok_or(TunError::DriverSymbol(name))
            };
        macro_rules! resolve {
            ($name:literal, $ty:ty) => {
                // SAFETY: the symbol is the Wintun export of that name,
                // whose signature `wintun.h` declares as the target type.
                unsafe {
                    std::mem::transmute::<unsafe extern "system" fn() -> isize, $ty>(symbol($name)?)
                }
            };
        }
        let api = (|| {
            Ok(Self {
                createadapter: resolve!("WintunCreateAdapter", CreateAdapterFn),
                closeadapter: resolve!("WintunCloseAdapter", CloseAdapterFn),
                getadapter_luid: resolve!("WintunGetAdapterLUID", GetAdapterLuidFn),
                get_running_driver_version: resolve!(
                    "WintunGetRunningDriverVersion",
                    GetRunningDriverVersionFn
                ),
                start_session: resolve!("WintunStartSession", StartSessionFn),
                end_session: resolve!("WintunEndSession", EndSessionFn),
                get_read_wait_event: resolve!("WintunGetReadWaitEvent", GetReadWaitEventFn),
                receive_packet: resolve!("WintunReceivePacket", ReceivePacketFn),
                release_receive_packet: resolve!(
                    "WintunReleaseReceivePacket",
                    ReleaseReceivePacketFn
                ),
                allocate_send_packet: resolve!("WintunAllocateSendPacket", AllocateSendPacketFn),
                send_packet: resolve!("WintunSendPacket", SendPacketFn),
            })
        })();
        if api.is_err() {
            // SAFETY: `module` was loaded above and no symbol of it escaped.
            unsafe { FreeLibrary(module) };
        }
        api
    }
}

/// An open Wintun adapter, closed (and, for one this process created,
/// removed) on drop.
pub(crate) struct Adapter {
    api: &'static Api,
    handle: NonNull<c_void>,
}

// SAFETY: Wintun adapter handles may be used and closed from any thread.
unsafe impl Send for Adapter {}
// SAFETY: every call through `&Adapter` is a thread-safe Wintun function.
unsafe impl Sync for Adapter {}

impl Adapter {
    /// Creates adapter `name`, or opens it when it already exists.
    pub(crate) fn create(
        api: &'static Api,
        name: &str,
        tunnel_type: &str,
        guid: Option<u128>,
    ) -> Result<Self, TunError> {
        let name_w = wide(std::ffi::OsStr::new(name));
        let type_w = wide(std::ffi::OsStr::new(tunnel_type));
        let guid = guid.map(GUID::from_u128);
        let guid_ptr = guid.as_ref().map_or(std::ptr::null(), std::ptr::from_ref);
        // SAFETY: both strings are NUL-terminated UTF-16 alive for the call
        // and `guid_ptr` is null or points to a live GUID.
        let handle = unsafe { (api.createadapter)(name_w.as_ptr(), type_w.as_ptr(), guid_ptr) };
        let handle = NonNull::new(handle)
            .ok_or_else(|| TunError::os("WintunCreateAdapter", io::Error::last_os_error()))?;
        // SAFETY: plain query, no arguments.
        let version = unsafe { (api.get_running_driver_version)() };
        tracing::debug!(
            driver = format_args!("{}.{}", version >> 16, version & 0xffff),
            "Wintun adapter created"
        );
        Ok(Self { api, handle })
    }

    /// The adapter's `NET_LUID`.
    pub(crate) fn luid(&self) -> u64 {
        let mut luid = NET_LUID_LH { Value: 0 };
        // SAFETY: `handle` is an open adapter and `luid` a writable NET_LUID.
        unsafe { (self.api.getadapter_luid)(self.handle.as_ptr(), &raw mut luid) };
        // SAFETY: every bit pattern is a valid `u64`.
        unsafe { luid.Value }
    }

    pub(crate) fn start_session(self, capacity: u32) -> Result<Session, TunError> {
        // SAFETY: `handle` is an open adapter; the capacity was validated.
        let handle = unsafe { (self.api.start_session)(self.handle.as_ptr(), capacity) };
        let handle = NonNull::new(handle)
            .ok_or_else(|| TunError::os("WintunStartSession", io::Error::last_os_error()))?;
        // SAFETY: `handle` is the session just started; the event belongs
        // to it and lives until the session ends.
        let read_event = unsafe { (self.api.get_read_wait_event)(handle.as_ptr()) };
        Ok(Session {
            api: self.api,
            handle,
            read_event,
            adapter: self,
        })
    }
}

impl Drop for Adapter {
    fn drop(&mut self) {
        // SAFETY: `handle` is open and closed exactly once, here.
        unsafe { (self.api.closeadapter)(self.handle.as_ptr()) };
    }
}

/// A started session: the two packet rings of an adapter. Ending the
/// session happens before the adapter closes (field order).
pub(crate) struct Session {
    pub(crate) api: &'static Api,
    handle: NonNull<c_void>,
    pub(crate) read_event: HANDLE,
    adapter: Adapter,
}

// SAFETY: Wintun sessions may be used from any thread: receive from one
// consumer, send from any number of producers.
unsafe impl Send for Session {}
// SAFETY: as above.
unsafe impl Sync for Session {}

impl Session {
    pub(crate) const fn handle(&self) -> *mut c_void {
        self.handle.as_ptr()
    }

    pub(crate) fn adapter_luid(&self) -> u64 {
        self.adapter.luid()
    }
}

impl Drop for Session {
    fn drop(&mut self) {
        // SAFETY: the session is open and ended exactly once, here, before
        // `adapter` is dropped.
        unsafe { (self.api.end_session)(self.handle.as_ptr()) };
    }
}

/// Whether `capacity` is a ring size Wintun accepts.
pub(crate) const fn valid_ring_capacity(capacity: u32) -> bool {
    capacity.is_power_of_two() && capacity >= MIN_RING_CAPACITY && capacity <= MAX_RING_CAPACITY
}
