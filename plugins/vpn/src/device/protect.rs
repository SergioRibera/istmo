//! Synchronous socket protection, for code that cannot await: socket
//! option hooks of transports (`Fn(&Socket) -> io::Result<()>`) run while
//! the socket is created or rebound, on whatever thread does that.

#[cfg(target_os = "android")]
mod android;

use std::fmt;
use std::io;
use std::os::fd::AsFd;
#[cfg(target_os = "android")]
use std::os::fd::AsRawFd;

use crate::TunnelClient;

/// What [`ProtectHandle::protect`] answers for a result code of the
/// Kotlin `IstmoVpnProtector.protect`.
#[cfg(any(target_os = "android", test))]
mod code {
    /// The socket is protected.
    pub(super) const PROTECTED: i32 = 0;
    /// No `IstmoVpnService` runs in this process.
    pub(super) const NOT_RUNNING: i32 = 1;
    /// `VpnService.protect` answered `false`.
    pub(super) const REFUSED: i32 = 2;
}

/// Keeps sockets out of the tunnel without awaiting: the synchronous
/// counterpart of [`TunnelClient::protect_socket`], for socket hooks that
/// run inside a transport's socket setup and cannot await.
///
/// Obtain it once with [`TunnelClient::protect_handle`]; it is `Copy`,
/// `Send` and `Sync` and costs nothing to keep in a closure.
///
/// | Platform | [`ProtectHandle::protect`] |
/// | -------- | -------------------------- |
/// | Android | `VpnService.protect(fd)` through JNI, on the calling thread |
/// | iOS, macOS, tvOS | succeeds without doing anything: a packet tunnel provider's own sockets never enter its tunnel |
/// | others | [`ProtectError::Unsupported`]: no `VpnService` there (desktop services exempt sockets with `desktop::SocketBypass`) |
///
/// # Threads (Android)
///
/// Call it from any thread. A thread the JVM does not know is attached to
/// it on its first call and stays attached until it exits (detached by a
/// thread-local guard), so later calls on that thread cost one JNI call
/// and the `protect` system call, no attach. `VpnService.protect` is safe
/// to call concurrently. It never goes through the istmo runtime, so it
/// cannot deadlock against the runtime's pump or a call in flight, and it
/// needs no executor.
///
/// It reaches the running `IstmoVpnService` at call time: a handle kept
/// across a service restart protects through the new service, and answers
/// [`ProtectError::NotRunning`] while none runs.
///
/// ```ignore
/// let protect = tunnel.protect_handle()?;
/// let hook = move |socket: &socket2::Socket| protect.protect(socket).map_err(Into::into);
/// ```
#[derive(Debug, Clone, Copy)]
pub struct ProtectHandle {
    backend: Backend,
}

#[derive(Clone, Copy)]
enum Backend {
    #[cfg(target_os = "android")]
    Jni(&'static android::Bound),
    #[cfg(any(target_os = "ios", target_os = "macos", target_os = "tvos"))]
    Provider,
    #[cfg(not(any(
        target_os = "android",
        target_os = "ios",
        target_os = "macos",
        target_os = "tvos"
    )))]
    Unsupported,
}

impl fmt::Debug for Backend {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            #[cfg(target_os = "android")]
            Self::Jni(_) => "Jni",
            #[cfg(any(target_os = "ios", target_os = "macos", target_os = "tvos"))]
            Self::Provider => "Provider",
            #[cfg(not(any(
                target_os = "android",
                target_os = "ios",
                target_os = "macos",
                target_os = "tvos"
            )))]
            Self::Unsupported => "Unsupported",
        })
    }
}

impl ProtectHandle {
    /// Keep `socket` out of the tunnel, now, on this thread. Call it before
    /// the socket sends, for every new socket.
    ///
    /// # Errors
    ///
    /// [`ProtectError`]: no service runs, the system refused, the JNI call
    /// failed, or the platform has no `VpnService`.
    pub fn protect(
        &self,
        #[cfg_attr(
            not(target_os = "android"),
            expect(
                unused_variables,
                reason = "only Android hands the descriptor to the system"
            )
        )]
        socket: impl AsFd,
    ) -> Result<(), ProtectError> {
        match self.backend {
            #[cfg(target_os = "android")]
            Backend::Jni(bound) => bound.protect(socket.as_fd().as_raw_fd()),
            #[cfg(any(target_os = "ios", target_os = "macos", target_os = "tvos"))]
            Backend::Provider => Ok(()),
            #[cfg(not(any(
                target_os = "android",
                target_os = "ios",
                target_os = "macos",
                target_os = "tvos"
            )))]
            Backend::Unsupported => Err(ProtectError::Unsupported),
        }
    }
}

impl TunnelClient {
    /// A [`ProtectHandle`] for protecting sockets synchronously.
    ///
    /// # Errors
    ///
    /// Android: [`ProtectError::NotBound`] until `IstmoVpnService` has
    /// started once in this process (it binds the JNI entry point before it
    /// calls [`TunnelHandler::start`](crate::TunnelHandler::start), so a
    /// handler always gets a handle). Never fails elsewhere.
    #[cfg_attr(
        not(target_os = "android"),
        expect(
            clippy::missing_const_for_fn,
            reason = "Android reads a OnceLock; one signature for every target"
        )
    )]
    pub fn protect_handle(&self) -> Result<ProtectHandle, ProtectError> {
        #[cfg(target_os = "android")]
        let backend = Backend::Jni(android::bound().ok_or(ProtectError::NotBound)?);
        #[cfg(any(target_os = "ios", target_os = "macos", target_os = "tvos"))]
        let backend = Backend::Provider;
        #[cfg(not(any(
            target_os = "android",
            target_os = "ios",
            target_os = "macos",
            target_os = "tvos"
        )))]
        let backend = Backend::Unsupported;
        Ok(ProtectHandle { backend })
    }
}

/// Why [`ProtectHandle::protect`] (or [`TunnelClient::protect_handle`])
/// failed.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum ProtectError {
    /// Android: `IstmoVpnService` never started in this process, so the
    /// JNI entry point is not bound yet.
    NotBound,
    /// Android: no `IstmoVpnService` runs now.
    NotRunning,
    /// Android: `VpnService.protect` refused the socket (not a socket, or
    /// the VPN was revoked).
    Refused,
    /// Android: attaching the thread to the JVM or the call itself failed.
    Jni(String),
    /// This platform has no `VpnService` to protect sockets from.
    Unsupported,
}

impl ProtectError {
    /// The error for a result code of `IstmoVpnProtector.protect`.
    #[cfg(any(target_os = "android", test))]
    fn from_code(code: i32) -> Result<(), Self> {
        match code {
            code::PROTECTED => Ok(()),
            code::NOT_RUNNING => Err(Self::NotRunning),
            code::REFUSED => Err(Self::Refused),
            other => Err(Self::Jni(format!("unknown protect result {other}"))),
        }
    }
}

impl fmt::Display for ProtectError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::NotBound => f.write_str("the VPN service has not started in this process"),
            Self::NotRunning => f.write_str("no tunnel is running in this process"),
            Self::Refused => f.write_str("the system refused to protect the socket"),
            Self::Jni(detail) => write!(f, "protecting the socket through JNI failed: {detail}"),
            Self::Unsupported => {
                f.write_str("this platform has no VPN service to protect sockets from")
            }
        }
    }
}

impl std::error::Error for ProtectError {}

impl From<ProtectError> for io::Error {
    /// For socket hooks returning `io::Result`: [`ProtectError::Unsupported`]
    /// is [`io::ErrorKind::Unsupported`], [`ProtectError::NotBound`] and
    /// [`ProtectError::NotRunning`] are [`io::ErrorKind::NotConnected`],
    /// the rest [`io::ErrorKind::Other`].
    fn from(error: ProtectError) -> Self {
        let kind = match error {
            ProtectError::Unsupported => io::ErrorKind::Unsupported,
            ProtectError::NotBound | ProtectError::NotRunning => io::ErrorKind::NotConnected,
            ProtectError::Refused | ProtectError::Jni(_) => io::ErrorKind::Other,
        };
        Self::new(kind, error)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const fn send_sync_copy<T: Send + Sync + Copy + 'static>() {}

    #[test]
    fn handle_can_live_in_a_socket_hook() {
        send_sync_copy::<ProtectHandle>();
    }

    #[test]
    fn result_codes_match_the_kotlin_protector() {
        assert_eq!(ProtectError::from_code(code::PROTECTED), Ok(()));
        assert_eq!(
            ProtectError::from_code(code::NOT_RUNNING),
            Err(ProtectError::NotRunning)
        );
        assert_eq!(
            ProtectError::from_code(code::REFUSED),
            Err(ProtectError::Refused)
        );
        assert!(matches!(
            ProtectError::from_code(9),
            Err(ProtectError::Jni(_))
        ));
    }

    #[test]
    fn errors_map_to_io_kinds() {
        let kind = |error| io::Error::from(error).kind();
        assert_eq!(kind(ProtectError::Unsupported), io::ErrorKind::Unsupported);
        assert_eq!(kind(ProtectError::NotRunning), io::ErrorKind::NotConnected);
        assert_eq!(kind(ProtectError::NotBound), io::ErrorKind::NotConnected);
        assert_eq!(kind(ProtectError::Refused), io::ErrorKind::Other);
        let inner = io::Error::from(ProtectError::Refused).into_inner().unwrap();
        assert_eq!(
            *inner.downcast::<ProtectError>().unwrap(),
            ProtectError::Refused
        );
    }
}
