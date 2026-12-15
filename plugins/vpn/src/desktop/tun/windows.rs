//! Windows tunnel device over Wintun: one adapter, one session, two
//! packet rings shared with the driver. Reads wait on the session's read
//! event from a helper thread, so any executor can await them.

use std::ffi::OsStr;
use std::io::{self, IoSlice};
use std::os::windows::ffi::OsStrExt;
use std::os::windows::io::BorrowedHandle;
use std::sync::Arc;
use std::thread::JoinHandle;

use windows_sys::Win32::Foundation::{
    CloseHandle, ERROR_BUFFER_OVERFLOW, ERROR_HANDLE_EOF, ERROR_NO_MORE_ITEMS, ERROR_NOT_FOUND,
    GetLastError, HANDLE, NO_ERROR, WAIT_OBJECT_0,
};
use windows_sys::Win32::NetworkManagement::IpHelper::{
    ConvertInterfaceAliasToLuid, ConvertInterfaceIndexToLuid, ConvertInterfaceLuidToAlias,
    ConvertInterfaceLuidToIndex, GetIpInterfaceEntry, InitializeIpInterfaceEntry,
    MIB_IPINTERFACE_ROW, SetIpInterfaceEntry,
};
use windows_sys::Win32::NetworkManagement::Ndis::NET_LUID_LH;
use windows_sys::Win32::Networking::WinSock::{AF_INET, AF_INET6};
use windows_sys::Win32::System::Threading::{
    CreateEventW, INFINITE, SetEvent, WaitForMultipleObjects,
};

use super::wintun::{self, Session};
use super::{Created, FrameFormat, Offloads, TunConfig, TunError};
use crate::desktop::Interface;

const DEFAULT_NAME: &str = "istmo";
/// `MAX_ADAPTER_NAME` minus the terminating NUL.
const MAX_NAME: usize = 127;

/// The adapter's single queue.
pub(crate) struct Queue {
    session: Arc<Session>,
    waiter: Waiter,
}

/// The adapter name for a name hint: `%d` removed (Windows numbers nothing).
fn adapter_name(hint: Option<&str>) -> Result<String, TunError> {
    let name = hint.unwrap_or(DEFAULT_NAME).replace("%d", "");
    if name.is_empty() || name.len() > MAX_NAME || name.contains('\0') {
        return Err(TunError::InvalidName(name));
    }
    Ok(name)
}

pub(super) fn create(config: &TunConfig) -> Result<Created, TunError> {
    let options = config.wintun_options();
    if !wintun::valid_ring_capacity(options.ring_capacity) {
        return Err(TunError::os(
            "WintunStartSession",
            io::Error::new(
                io::ErrorKind::InvalidInput,
                format!(
                    "ring capacity {} is not a power of two in {}..={}",
                    options.ring_capacity,
                    wintun::MIN_RING_CAPACITY,
                    wintun::MAX_RING_CAPACITY
                ),
            ),
        ));
    }
    let name = adapter_name(config.name_hint())?;
    if config.queue_count().get() > 1 {
        tracing::debug!("Wintun has one queue per adapter; opening one");
    }
    let api = wintun::load(options.dll.as_deref())?;
    let adapter = wintun::Adapter::create(api, &name, &options.tunnel_type, options.guid)?;
    let luid = adapter.luid();
    let session = Arc::new(adapter.start_session(options.ring_capacity)?);
    let index =
        luid_index(luid).map_err(|source| TunError::os("ConvertInterfaceLuidToIndex", source))?;
    set_mtu(luid, config.mtu_value())
        .map_err(|source| TunError::os("SetIpInterfaceEntry", source))?;
    let waiter =
        Waiter::spawn(&session).map_err(|source| TunError::os("start the read waiter", source))?;
    debug_assert_eq!(session.adapter_luid(), luid);
    Ok(Created {
        interface: Interface { name, index, luid },
        offloads: Offloads::default(),
        format: FrameFormat::Ip,
        qdisc_replaced: false,
        queues: vec![Queue { session, waiter }],
    })
}

fn win32(code: u32) -> io::Result<()> {
    if code == NO_ERROR {
        Ok(())
    } else {
        Err(io::Error::from_raw_os_error(code.cast_signed()))
    }
}

fn luid_index(luid: u64) -> io::Result<u32> {
    let luid = NET_LUID_LH { Value: luid };
    let mut index = 0;
    // SAFETY: both pointers refer to live locals for the call.
    win32(unsafe { ConvertInterfaceLuidToIndex(&raw const luid, &raw mut index) })?;
    Ok(index)
}

/// Sets the MTU of both families; a family the system has disabled (no
/// IPv6 interface) is skipped.
pub(crate) fn set_mtu(luid: u64, mtu: u32) -> io::Result<()> {
    for family in [AF_INET, AF_INET6] {
        let mut row: MIB_IPINTERFACE_ROW = unsafe_zeroed_row();
        // SAFETY: `row` is a writable MIB_IPINTERFACE_ROW.
        unsafe { InitializeIpInterfaceEntry(&raw mut row) };
        row.Family = family;
        row.InterfaceLuid = NET_LUID_LH { Value: luid };
        // SAFETY: `row` names the interface and family to read.
        let code = unsafe { GetIpInterfaceEntry(&raw mut row) };
        if code == ERROR_NOT_FOUND {
            continue;
        }
        win32(code)?;
        row.NlMtu = mtu;
        if family == AF_INET {
            // SetIpInterfaceEntry rejects IPv4 rows with this field set.
            row.SitePrefixLength = 0;
        }
        // SAFETY: `row` is the entry just read, modified in place.
        win32(unsafe { SetIpInterfaceEntry(&raw mut row) })?;
    }
    Ok(())
}

const fn unsafe_zeroed_row() -> MIB_IPINTERFACE_ROW {
    // SAFETY: MIB_IPINTERFACE_ROW is plain data for which all zeroes is a
    // valid value; InitializeIpInterfaceEntry fills in the defaults.
    unsafe { std::mem::zeroed() }
}

pub(super) fn lookup_interface(name: &str) -> io::Result<Interface> {
    let alias: Vec<u16> = OsStr::new(name).encode_wide().chain(Some(0)).collect();
    let mut luid = NET_LUID_LH { Value: 0 };
    // SAFETY: `alias` is NUL-terminated UTF-16 and `luid` writable.
    win32(unsafe { ConvertInterfaceAliasToLuid(alias.as_ptr(), &raw mut luid) }).map_err(|_| {
        io::Error::new(
            io::ErrorKind::NotFound,
            format!("no interface named {name}"),
        )
    })?;
    // SAFETY: every bit pattern is a valid u64.
    let luid = unsafe { luid.Value };
    Ok(Interface {
        name: name.to_owned(),
        index: luid_index(luid)?,
        luid,
    })
}

pub(super) fn interface_by_index(index: u32) -> io::Result<Interface> {
    let mut luid = NET_LUID_LH { Value: 0 };
    // SAFETY: `luid` is writable.
    win32(unsafe { ConvertInterfaceIndexToLuid(index, &raw mut luid) }).map_err(|_| {
        io::Error::new(
            io::ErrorKind::NotFound,
            format!("no interface with index {index}"),
        )
    })?;
    let mut alias = [0u16; 257];
    // SAFETY: `alias` is writable for its length in characters.
    win32(unsafe {
        ConvertInterfaceLuidToAlias(&raw const luid, alias.as_mut_ptr(), alias.len())
    })?;
    let len = alias.iter().position(|&c| c == 0).unwrap_or(alias.len());
    // SAFETY: every bit pattern is a valid u64.
    let luid = unsafe { luid.Value };
    Ok(Interface {
        name: String::from_utf16_lossy(&alias[..len]),
        index,
        luid,
    })
}

impl Queue {
    pub(super) async fn recv(&self, buf: &mut [u8]) -> io::Result<usize> {
        loop {
            match self.read_now(buf) {
                Err(error) if error.kind() == io::ErrorKind::WouldBlock => {}
                done => return done,
            }
            self.waiter.wait().await?;
        }
    }

    /// The session's read event: Wintun sets it when the receive ring
    /// has packets.
    pub(super) fn read_event(&self) -> BorrowedHandle<'_> {
        // SAFETY: the event belongs to the session, which `self` keeps
        // open for the lifetime of the borrow.
        unsafe { BorrowedHandle::borrow_raw(self.session.read_event) }
    }

    /// One packet, or [`io::ErrorKind::WouldBlock`] when the ring is empty.
    pub(super) fn read_now(&self, buf: &mut [u8]) -> io::Result<usize> {
        let api = self.session.api;
        let mut size = 0u32;
        // SAFETY: the session is open; `size` is writable.
        let packet = unsafe { (api.receive_packet)(self.session.handle(), &raw mut size) };
        if packet.is_null() {
            // SAFETY: reads the calling thread's last error.
            return match unsafe { GetLastError() } {
                ERROR_NO_MORE_ITEMS => Err(io::ErrorKind::WouldBlock.into()),
                ERROR_HANDLE_EOF => Err(io::Error::new(
                    io::ErrorKind::BrokenPipe,
                    "the Wintun adapter is gone",
                )),
                code => Err(io::Error::from_raw_os_error(code.cast_signed())),
            };
        }
        let len = usize::try_from(size).unwrap_or(0).min(buf.len());
        // SAFETY: Wintun hands out `size` readable bytes at `packet` until
        // the packet is released; `len` never exceeds `size`.
        let bytes = unsafe { std::slice::from_raw_parts(packet, len) };
        buf[..len].copy_from_slice(bytes);
        // SAFETY: `packet` came from this session's ReceivePacket and is
        // released exactly once.
        unsafe { (api.release_receive_packet)(self.session.handle(), packet) };
        Ok(len)
    }

    #[expect(
        clippy::unused_async,
        reason = "same signature as the reactor-driven backends"
    )]
    pub(super) async fn send_vectored(&self, frame: &[IoSlice<'_>]) -> io::Result<()> {
        self.write_now(frame)
    }

    /// Writes one packet; never waits (a full ring drops it).
    pub(super) fn write_now(&self, frame: &[IoSlice<'_>]) -> io::Result<()> {
        let total: usize = frame.iter().map(|s| s.len()).sum();
        let size = u32::try_from(total)
            .ok()
            .filter(|&size| size > 0 && size <= wintun::MAX_IP_PACKET_SIZE)
            .ok_or_else(|| {
                io::Error::new(io::ErrorKind::InvalidInput, "packet size out of range")
            })?;
        let api = self.session.api;
        // SAFETY: the session is open; `size` is within Wintun's limit.
        let packet = unsafe { (api.allocate_send_packet)(self.session.handle(), size) };
        if packet.is_null() {
            // SAFETY: reads the calling thread's last error.
            return match unsafe { GetLastError() } {
                // A full ring drops the packet, as a congested link would.
                ERROR_BUFFER_OVERFLOW => Ok(()),
                ERROR_HANDLE_EOF => Err(io::Error::new(
                    io::ErrorKind::BrokenPipe,
                    "the Wintun adapter is gone",
                )),
                code => Err(io::Error::from_raw_os_error(code.cast_signed())),
            };
        }
        // SAFETY: Wintun reserved `size` writable bytes at `packet`, and the
        // slices add up to exactly `size` bytes.
        let out = unsafe { std::slice::from_raw_parts_mut(packet, total) };
        let mut at = 0;
        for slice in frame {
            out[at..at + slice.len()].copy_from_slice(slice);
            at += slice.len();
        }
        // SAFETY: `packet` was allocated from this session and is sent once.
        unsafe { (api.send_packet)(self.session.handle(), packet) };
        Ok(())
    }
}

/// A thread waiting on the session's read event whenever a reader asks,
/// so readers can await instead of blocking.
struct Waiter {
    arm: Option<flume::Sender<()>>,
    ready: flume::Receiver<()>,
    quit: OwnedEvent,
    thread: Option<JoinHandle<()>>,
}

struct OwnedEvent(HANDLE);

// SAFETY: event handles may be signalled and closed from any thread.
unsafe impl Send for OwnedEvent {}
// SAFETY: as above.
unsafe impl Sync for OwnedEvent {}

impl Drop for OwnedEvent {
    fn drop(&mut self) {
        // SAFETY: the handle was created by CreateEventW and is closed once.
        unsafe { CloseHandle(self.0) };
    }
}

impl Waiter {
    fn spawn(session: &Arc<Session>) -> io::Result<Self> {
        // SAFETY: creates an unnamed manual-reset event, initially unset.
        let quit = unsafe { CreateEventW(std::ptr::null(), 1, 0, std::ptr::null()) };
        if quit.is_null() {
            return Err(io::Error::last_os_error());
        }
        let quit = OwnedEvent(quit);
        let (arm_tx, arm_rx) = flume::bounded::<()>(1);
        let (ready_tx, ready_rx) = flume::bounded::<()>(1);
        let handles = WaitHandles {
            handles: [session.read_event, quit.0],
            _session: Arc::clone(session),
        };
        let thread = std::thread::Builder::new()
            .name("istmo-vpn-wintun".to_owned())
            .spawn(move || {
                while arm_rx.recv().is_ok() {
                    if !handles.wait_readable() {
                        break;
                    }
                    let _ = ready_tx.try_send(());
                }
            })?;
        Ok(Self {
            arm: Some(arm_tx),
            ready: ready_rx,
            quit,
            thread: Some(thread),
        })
    }

    async fn wait(&self) -> io::Result<()> {
        if let Some(arm) = &self.arm {
            // A pending request already covers this one.
            let _ = arm.try_send(());
        }
        self.ready
            .recv_async()
            .await
            .map_err(|_| io::Error::new(io::ErrorKind::BrokenPipe, "the Wintun waiter stopped"))
    }
}

impl Drop for Waiter {
    fn drop(&mut self) {
        // SAFETY: `quit` is a live event handle.
        unsafe { SetEvent(self.quit.0) };
        self.arm.take();
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

/// The handles the waiter thread waits on; holds the session so its read
/// event stays valid while the thread runs.
struct WaitHandles {
    handles: [HANDLE; 2],
    _session: Arc<Session>,
}

// SAFETY: the event handles may be waited on from any thread.
unsafe impl Send for WaitHandles {}

impl WaitHandles {
    /// Waits until the read event or the quit event is set; `true` for
    /// the read event.
    fn wait_readable(&self) -> bool {
        // SAFETY: both handles are live events for the duration of the
        // wait (the session and the quit event outlive this thread).
        let result = unsafe { WaitForMultipleObjects(2, self.handles.as_ptr(), 0, INFINITE) };
        result == WAIT_OBJECT_0
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn adapter_names() {
        assert_eq!(adapter_name(None).unwrap(), "istmo");
        assert_eq!(adapter_name(Some("acme%d")).unwrap(), "acme");
        assert!(adapter_name(Some("%d")).is_err());
    }
}
