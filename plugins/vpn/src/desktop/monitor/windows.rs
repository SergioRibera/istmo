//! IP Helper change notifications: routes, interfaces and unicast
//! addresses, delivered on system threads and forwarded to the async
//! waiter through a channel.

use std::ffi::c_void;
use std::io;

use windows_sys::Win32::Foundation::{HANDLE, NO_ERROR};
use windows_sys::Win32::NetworkManagement::IpHelper::{
    CancelMibChangeNotify2, MIB_IPFORWARD_ROW2, MIB_IPINTERFACE_ROW, MIB_NOTIFICATION_TYPE,
    MIB_UNICASTIPADDRESS_ROW, NotifyIpInterfaceChange, NotifyRouteChange2,
    NotifyUnicastIpAddressChange,
};
use windows_sys::Win32::Networking::WinSock::AF_UNSPEC;

pub(super) struct Monitor {
    handles: Vec<HANDLE>,
    sender: *mut flume::Sender<()>,
    receiver: flume::Receiver<()>,
}

// SAFETY: the notification handles may be cancelled from any thread and
// the sender box is only freed after every notification is cancelled.
unsafe impl Send for Monitor {}
// SAFETY: `&Monitor` exposes nothing that mutates the handles.
unsafe impl Sync for Monitor {}

fn notify(context: *const c_void) {
    // SAFETY: `context` is the boxed sender, alive until every
    // notification is cancelled in `Drop`.
    if let Some(sender) = unsafe { context.cast::<flume::Sender<()>>().as_ref() } {
        let _ = sender.try_send(());
    }
}

unsafe extern "system" fn on_route(
    context: *const c_void,
    _row: *const MIB_IPFORWARD_ROW2,
    _kind: MIB_NOTIFICATION_TYPE,
) {
    notify(context);
}

unsafe extern "system" fn on_interface(
    context: *const c_void,
    _row: *const MIB_IPINTERFACE_ROW,
    _kind: MIB_NOTIFICATION_TYPE,
) {
    notify(context);
}

unsafe extern "system" fn on_address(
    context: *const c_void,
    _row: *const MIB_UNICASTIPADDRESS_ROW,
    _kind: MIB_NOTIFICATION_TYPE,
) {
    notify(context);
}

fn check(code: u32) -> io::Result<()> {
    if code == NO_ERROR {
        Ok(())
    } else {
        Err(io::Error::from_raw_os_error(code.cast_signed()))
    }
}

impl Monitor {
    pub(super) fn new() -> io::Result<Self> {
        let (sender, receiver) = flume::bounded(1);
        let mut monitor = Self {
            handles: Vec::with_capacity(3),
            sender: Box::into_raw(Box::new(sender)),
            receiver,
        };
        let context = monitor.sender.cast::<c_void>().cast_const();
        let mut handle: HANDLE = std::ptr::null_mut();
        // SAFETY: the callback and context stay valid until the
        // registration is cancelled in `Drop`; `handle` is writable.
        check(unsafe {
            NotifyRouteChange2(AF_UNSPEC, Some(on_route), context, false, &raw mut handle)
        })?;
        monitor.handles.push(handle);
        // SAFETY: as above.
        check(unsafe {
            NotifyIpInterfaceChange(
                AF_UNSPEC,
                Some(on_interface),
                context,
                false,
                &raw mut handle,
            )
        })?;
        monitor.handles.push(handle);
        // SAFETY: as above.
        check(unsafe {
            NotifyUnicastIpAddressChange(
                AF_UNSPEC,
                Some(on_address),
                context,
                false,
                &raw mut handle,
            )
        })?;
        monitor.handles.push(handle);
        Ok(monitor)
    }

    #[expect(
        clippy::needless_pass_by_ref_mut,
        reason = "same signature as the socket-backed monitors"
    )]
    pub(super) async fn changed(&mut self) -> io::Result<()> {
        self.receiver
            .recv_async()
            .await
            .map_err(|_| io::Error::new(io::ErrorKind::BrokenPipe, "notifications stopped"))?;
        // Drain the rest of the burst.
        while self.receiver.try_recv().is_ok() {}
        Ok(())
    }
}

impl Drop for Monitor {
    fn drop(&mut self) {
        for handle in self.handles.drain(..) {
            // SAFETY: `handle` came from a successful registration;
            // CancelMibChangeNotify2 waits for running callbacks.
            unsafe { CancelMibChangeNotify2(handle) };
        }
        // SAFETY: allocated by `Box::into_raw` in `new`; no callback can
        // run any more.
        drop(unsafe { Box::from_raw(self.sender) });
    }
}
