//! Unix domain socket endpoint guarded by an `flock`ed lock file.
//!
//! The accept loop polls a non-blocking listener, so stopping never
//! depends on reaching the socket through its path (which may have been
//! removed by a temp cleaner). It only reads the peer's uid before it
//! admits a connection against the server's caps; every admitted client
//! gets its own short-lived thread with a deadline for each exchange,
//! and connections over the caps are answered "busy" at once instead of
//! waiting in the listen queue. The loop also checks every few seconds
//! that the lock file and the socket on disk are still the ones this
//! process owns: a deleted socket is bound again, a deleted lock means
//! another process may already have taken over, so this one stops
//! serving instead of competing.

use std::fs::{self, DirBuilder, File};
use std::io::{self, Read};
use std::os::fd::{AsRawFd, FromRawFd, OwnedFd};
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::{DirBuilderExt, MetadataExt, PermissionsExt};
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

mod dir;

use self::dir::EndpointDir;
use super::client::CONNECT_BACKOFF;
use super::server::{Applicant, Core, POLL};
use super::wire::{self, Connection, Readiness};
use super::{AccessPolicy, EndpointError, EndpointName, GroupId, PeerCredentials, UserId};
/// How often the loop checks that its files are still on disk.
const CHECK_EVERY: Duration = Duration::from_secs(5);
/// `S_ISVTX` on a file in `$XDG_RUNTIME_DIR` exempts it from the
/// periodic clean-up the XDG Base Directory spec allows.
const STICKY_PRIVATE: u32 = if cfg!(target_os = "linux") {
    0o1600
} else {
    // macOS rejects the sticky bit on non-directories for non-root
    // users (`EFTYPE`) and does not need it.
    0o600
};
/// [`STICKY_PRIVATE`] for `fchmodat`, whose mode type is narrower on
/// macOS.
const STICKY_PRIVATE_SOCKET: libc::mode_t = if cfg!(target_os = "linux") {
    0o1600
} else {
    0o600
};

/// Who an endpoint serves.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Scope {
    /// Processes of the current user, in its private runtime directory.
    User,
    /// Any local process the policy admits, in a system directory.
    System,
}

/// Where the files of an endpoint live, and how the directory is
/// checked before the server touches anything in it.
#[derive(Debug, Clone)]
enum DirSpec {
    /// The user's private runtime directory.
    Private(PathBuf),
    /// An existing system directory.
    System(PathBuf),
    /// A subdirectory of a system directory, created when missing.
    SystemSub { parent: PathBuf, leaf: &'static str },
}

impl DirSpec {
    fn path(&self) -> PathBuf {
        match self {
            Self::Private(path) | Self::System(path) => path.clone(),
            Self::SystemSub { parent, leaf } => parent.join(leaf),
        }
    }

    fn open(&self) -> io::Result<EndpointDir> {
        match self {
            Self::Private(path) => EndpointDir::open_private(path),
            Self::System(path) => EndpointDir::open_system(path),
            Self::SystemSub { parent, leaf } => EndpointDir::open_or_create_system(parent, leaf),
        }
    }
}

/// Default directory of system endpoints: an `istmo` directory of root's
/// inside the system runtime directory, never the runtime directory
/// itself, so an endpoint name can never clash with another daemon's
/// files there (`/run/docker.sock`, `/run/xtables.lock`). On macOS
/// `/var/run` is also `root:daemon 0775`: not closed enough to hold the
/// files itself.
fn default_system_dir() -> DirSpec {
    let parent = if cfg!(target_os = "linux") {
        "/run"
    } else {
        "/var/run"
    };
    DirSpec::SystemSub {
        parent: PathBuf::from(parent),
        leaf: "istmo",
    }
}

/// Files of one endpoint name and the permissions of its socket.
#[derive(Debug, Clone)]
pub(super) struct Location {
    dir: DirSpec,
    lock: String,
    socket_name: String,
    socket: PathBuf,
    socket_mode: libc::mode_t,
    socket_group: Option<u32>,
    scope: Scope,
    /// A user besides root and this one whose server a requester trusts.
    server_user: Option<u32>,
}

impl Location {
    /// The per-user endpoint `name`.
    pub(super) fn user(name: &EndpointName) -> Result<Self, EndpointError> {
        let dir = private_dir().map_err(EndpointError::io("preparing the runtime directory"))?;
        let stem = name.stem();
        let socket_name = format!("{stem}.sock");
        Ok(Self {
            socket: dir.join(&socket_name),
            dir: DirSpec::Private(dir),
            lock: format!("{stem}.lock"),
            socket_name,
            socket_mode: STICKY_PRIVATE_SOCKET,
            socket_group: None,
            scope: Scope::User,
            server_user: None,
        })
    }

    /// The system endpoint `name` in `dir` (the default system directory
    /// when `None`), its socket open to `policy`; requesters also trust a
    /// server running as `server_user`.
    pub(super) fn system(
        dir: Option<&Path>,
        name: &EndpointName,
        policy: &AccessPolicy,
        server_user: Option<&UserId>,
    ) -> Self {
        let (socket_mode, socket_group) = match policy {
            AccessPolicy::AnyUser | AccessPolicy::Custom(_) => (0o666, None),
            AccessPolicy::Group(group) => (0o660, Some(group.gid())),
            AccessPolicy::SameUser | AccessPolicy::AdminsOnly => (0o600, None),
        };
        let dir = dir.map_or_else(default_system_dir, |dir| DirSpec::System(dir.to_owned()));
        let socket_name = format!("{name}.sock");
        Self {
            socket: dir.path().join(&socket_name),
            dir,
            lock: format!("{name}.lock"),
            socket_name,
            socket_mode,
            socket_group,
            scope: Scope::System,
            server_user: server_user.map(UserId::uid),
        }
    }

    /// Whether a server running as `uid` may answer requests: this user
    /// only for a per-user endpoint; root, this user (who could run any
    /// server anyway) or the configured server user for a system one.
    fn trusts_server(&self, uid: u32) -> bool {
        match self.scope {
            Scope::User => uid == euid(),
            Scope::System => uid == 0 || uid == euid() || self.server_user == Some(uid),
        }
    }

    /// Path clients connect to.
    pub(super) fn socket_path(&self) -> &Path {
        &self.socket
    }

    const fn lock_mode(&self) -> u32 {
        match self.scope {
            Scope::User => STICKY_PRIVATE,
            Scope::System => 0o600,
        }
    }
}

/// The effective user of this process.
fn euid() -> u32 {
    // SAFETY: `geteuid` takes no arguments and cannot fail.
    unsafe { libc::geteuid() }
}

#[expect(
    clippy::unnecessary_wraps,
    reason = "same signature as the Windows backend, where reading the token can fail"
)]
pub(super) fn current_user() -> Result<UserId, EndpointError> {
    // SAFETY: `geteuid` takes no arguments and cannot fail.
    Ok(UserId::from_uid(unsafe { libc::geteuid() }))
}

/// Group id of the group named `name` (`getgrnam_r`, so NSS sources
/// count).
pub(super) fn lookup_group(name: &str) -> Result<GroupId, EndpointError> {
    let unknown = || EndpointError::UnknownGroup(name.to_owned());
    let c_name = std::ffi::CString::new(name).map_err(|_| unknown())?;
    let mut buffer = vec![0_u8; 1024];
    loop {
        // SAFETY: `group` is plain old data, valid when zeroed.
        let mut group: libc::group = unsafe { std::mem::zeroed() };
        let mut found: *mut libc::group = std::ptr::null_mut();
        // SAFETY: every pointer is valid for the call; `buffer` is
        // writable for its length and only referenced by `group`, which
        // is read before the buffer changes.
        let rc = unsafe {
            libc::getgrnam_r(
                c_name.as_ptr(),
                &raw mut group,
                buffer.as_mut_ptr().cast(),
                buffer.len(),
                &raw mut found,
            )
        };
        match rc {
            0 if found.is_null() => return Err(unknown()),
            0 => return Ok(GroupId::from_gid(group.gr_gid)),
            libc::ERANGE if buffer.len() < 1 << 20 => buffer.resize(buffer.len() * 4, 0),
            libc::EINTR => {}
            // POSIX lists these as "not found" spellings of some libcs.
            libc::ENOENT | libc::ESRCH | libc::EBADF | libc::EPERM => return Err(unknown()),
            code => {
                return Err(EndpointError::io("looking up the group")(
                    io::Error::from_raw_os_error(code),
                ));
            }
        }
    }
}

/// User id of the account named `name` (`getpwnam_r`, so NSS sources
/// count).
pub(super) fn lookup_user(name: &str) -> Result<UserId, EndpointError> {
    let unknown = || EndpointError::UnknownUser(name.to_owned());
    let c_name = std::ffi::CString::new(name).map_err(|_| unknown())?;
    let mut buffer = vec![0_u8; 1024];
    loop {
        // SAFETY: `passwd` is plain old data, valid when zeroed.
        let mut entry: libc::passwd = unsafe { std::mem::zeroed() };
        let mut found: *mut libc::passwd = std::ptr::null_mut();
        // SAFETY: every pointer is valid for the call; `buffer` is
        // writable for its length and only referenced by `entry`, which
        // is read before the buffer changes.
        let rc = unsafe {
            libc::getpwnam_r(
                c_name.as_ptr(),
                &raw mut entry,
                buffer.as_mut_ptr().cast(),
                buffer.len(),
                &raw mut found,
            )
        };
        match rc {
            0 if found.is_null() => return Err(unknown()),
            0 => return Ok(UserId::from_uid(entry.pw_uid)),
            libc::ERANGE if buffer.len() < 1 << 20 => buffer.resize(buffer.len() * 4, 0),
            libc::EINTR => {}
            // POSIX lists these as "not found" spellings of some libcs.
            libc::ENOENT | libc::ESRCH | libc::EBADF | libc::EPERM => return Err(unknown()),
            code => {
                return Err(EndpointError::io("looking up the user")(
                    io::Error::from_raw_os_error(code),
                ));
            }
        }
    }
}

/// Whether `dir` is a real directory (not a symlink) owned by `uid` that
/// nobody else can enter.
#[expect(
    clippy::verbose_bit_mask,
    reason = "`& 0o077` names the group and other permission bits"
)]
fn is_private(dir: &Path, uid: u32) -> io::Result<bool> {
    let meta = fs::symlink_metadata(dir)?;
    Ok(meta.is_dir() && meta.uid() == uid && meta.mode() & 0o077 == 0)
}

/// A directory only the current user can enter: `$XDG_RUNTIME_DIR` on
/// Linux (created `0700` by the session manager), the per-user `$TMPDIR`
/// on macOS, else a private `istmo-<uid>` directory under the temp dir.
/// The environment is not trusted blindly: `sudo -E` or a container may
/// point those variables at someone else's or a shared directory.
fn private_dir() -> io::Result<PathBuf> {
    // SAFETY: `geteuid` takes no arguments, cannot fail and has no
    // side effects.
    let uid = unsafe { libc::geteuid() };
    let candidates = std::env::var_os("XDG_RUNTIME_DIR")
        .map(PathBuf::from)
        .into_iter()
        // The session's runtime dir even when a process lost the variable
        // (a launcher, `env -i`): every process must land on the same
        // endpoint, or two of them own the name.
        .chain(cfg!(target_os = "linux").then(|| PathBuf::from(format!("/run/user/{uid}"))))
        .chain(cfg!(target_os = "macos").then(std::env::temp_dir));
    for dir in candidates {
        if dir.is_absolute() && is_private(&dir, uid).unwrap_or(false) {
            return Ok(dir);
        }
    }
    let dir = std::env::temp_dir().join(format!("istmo-{uid}"));
    match DirBuilder::new().mode(0o700).create(&dir) {
        Ok(()) => {}
        Err(err) if err.kind() == io::ErrorKind::AlreadyExists => {}
        Err(err) => return Err(err),
    }
    // Someone else may have created the directory first (shared
    // `/tmp`): refuse anything that is not ours and private.
    if !is_private(&dir, uid)? {
        return Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            format!("{} is not a private directory of this user", dir.display()),
        ));
    }
    Ok(dir)
}

/// Exclusive, non-blocking `flock`. Held for the life of the file
/// descriptor; the kernel releases it when the process dies.
fn try_lock(file: &File) -> io::Result<bool> {
    loop {
        // SAFETY: the descriptor is owned by `file`, which outlives the
        // call; `flock` only reads its arguments.
        let rc = unsafe { libc::flock(file.as_raw_fd(), libc::LOCK_EX | libc::LOCK_NB) };
        if rc == 0 {
            return Ok(true);
        }
        let err = io::Error::last_os_error();
        match err.raw_os_error() {
            Some(libc::EWOULDBLOCK) => return Ok(false),
            Some(libc::EINTR) => {}
            _ => return Err(err),
        }
    }
}

/// Device and inode: what a path points at, to tell our file from a
/// newer one with the same name.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct FileId {
    dev: u64,
    ino: u64,
}

impl From<&fs::Metadata> for FileId {
    fn from(meta: &fs::Metadata) -> Self {
        Self {
            dev: meta.dev(),
            ino: meta.ino(),
        }
    }
}

impl From<&libc::stat> for FileId {
    #[allow(
        clippy::cast_sign_loss,
        clippy::unnecessary_cast,
        clippy::useless_conversion,
        reason = "`dev_t` / `ino_t` are `i32` / `u64` on Apple and `u64` elsewhere; \
                  widened like std's `MetadataExt`"
    )]
    fn from(stat: &libc::stat) -> Self {
        Self {
            dev: stat.st_dev as u64,
            ino: stat.st_ino as u64,
        }
    }
}

/// Bind the socket in `dir` with the location's permissions, replacing
/// whatever holds its name (the caller owns the lock, so it is stale).
fn bind(dir: &EndpointDir, location: &Location) -> Result<(UnixListener, FileId), EndpointError> {
    dir.bind(
        &location.socket_name,
        location.socket_mode,
        location.socket_group,
    )
    .map_err(EndpointError::io("binding the socket"))
}

#[derive(Debug)]
pub(super) struct Endpoint {
    listener: UnixListener,
    socket_id: FileId,
    location: Location,
    dir: EndpointDir,
    lock: File,
}

#[derive(Debug)]
pub(super) enum Claim {
    Owner(Endpoint),
    Taken,
}

pub(super) fn claim(location: Location) -> Result<Claim, EndpointError> {
    let dir = location
        .dir
        .open()
        .map_err(EndpointError::io("checking the endpoint directory"))?;
    // Opened through the directory descriptor, never following a
    // symlink, and refused unless it is a private single-link file.
    let lock = dir
        .open_lock(&location.lock)
        .map_err(EndpointError::io("opening the endpoint lock"))?;
    if !try_lock(&lock).map_err(EndpointError::io("locking the endpoint lock"))? {
        return Ok(Claim::Taken);
    }
    // Through the descriptor (`fchmod`), never the path.
    lock.set_permissions(fs::Permissions::from_mode(location.lock_mode()))
        .map_err(EndpointError::io("restricting the endpoint lock"))?;
    let (listener, socket_id) = bind(&dir, &location)?;
    Ok(Claim::Owner(Endpoint {
        listener,
        socket_id,
        location,
        dir,
        lock,
    }))
}

/// A `sockaddr_un` for `path`.
fn socket_address(path: &Path) -> io::Result<(libc::sockaddr_un, libc::socklen_t)> {
    // SAFETY: `sockaddr_un` is plain old data, valid when zeroed.
    let mut addr: libc::sockaddr_un = unsafe { std::mem::zeroed() };
    let bytes = path.as_os_str().as_bytes();
    // Room for the terminating NUL.
    if bytes.len() >= addr.sun_path.len() || bytes.contains(&0) {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            format!(
                "socket path {} is too long or not a C string",
                path.display()
            ),
        ));
    }
    for (slot, &byte) in addr.sun_path.iter_mut().zip(bytes) {
        *slot = libc::c_char::from_ne_bytes([byte]);
    }
    addr.sun_family = libc::sa_family_t::try_from(libc::AF_UNIX)
        .map_err(|_| io::Error::other("AF_UNIX does not fit sa_family_t"))?;
    let len = std::mem::offset_of!(libc::sockaddr_un, sun_path) + bytes.len() + 1;
    let len = libc::socklen_t::try_from(len).map_err(|_| io::Error::other("address length"))?;
    #[cfg(target_vendor = "apple")]
    {
        addr.sun_len = u8::try_from(len).map_err(|_| io::Error::other("address length"))?;
    }
    Ok((addr, len))
}

/// A new non-blocking, close-on-exec stream socket.
fn stream_socket() -> io::Result<OwnedFd> {
    #[cfg(any(target_os = "linux", target_os = "android"))]
    let flags = libc::SOCK_STREAM | libc::SOCK_CLOEXEC | libc::SOCK_NONBLOCK;
    #[cfg(not(any(target_os = "linux", target_os = "android")))]
    let flags = libc::SOCK_STREAM;
    // SAFETY: plain call; the result is checked below.
    let fd = unsafe { libc::socket(libc::AF_UNIX, flags, 0) };
    if fd < 0 {
        return Err(io::Error::last_os_error());
    }
    // SAFETY: `socket` just returned this descriptor; nothing else owns it.
    let fd = unsafe { OwnedFd::from_raw_fd(fd) };
    #[cfg(not(any(target_os = "linux", target_os = "android")))]
    {
        // SAFETY: the descriptor is valid; these `fcntl`s only set flags.
        let ok = unsafe {
            libc::fcntl(fd.as_raw_fd(), libc::F_SETFD, libc::FD_CLOEXEC) == 0
                && libc::fcntl(fd.as_raw_fd(), libc::F_SETFL, libc::O_NONBLOCK) == 0
        };
        if !ok {
            return Err(io::Error::last_os_error());
        }
    }
    Ok(fd)
}

/// Milliseconds to `deadline` for `poll`, rounded up, at least 0.
fn poll_millis(wait: Duration) -> libc::c_int {
    let millis = wait.as_nanos().div_ceil(1_000_000);
    libc::c_int::try_from(millis).unwrap_or(libc::c_int::MAX)
}

/// Wait up to `wait` for `events` on `fd`; the returned events, or 0.
fn poll_fd(fd: libc::c_int, events: libc::c_short, wait: Duration) -> io::Result<libc::c_short> {
    let mut entry = libc::pollfd {
        fd,
        events,
        revents: 0,
    };
    loop {
        // SAFETY: `entry` is one valid `pollfd`.
        let rc = unsafe { libc::poll(&raw mut entry, 1, poll_millis(wait)) };
        if rc >= 0 {
            return Ok(if rc == 0 { 0 } else { entry.revents });
        }
        let err = io::Error::last_os_error();
        if err.kind() != io::ErrorKind::Interrupted {
            return Err(err);
        }
    }
}

/// Why one connection attempt failed.
enum Attempt {
    /// Nobody listens yet; retry.
    NotListening,
    /// The listener's queue is full; retry.
    Busy,
    Failed(EndpointError),
}

/// One non-blocking `connect`, waiting no later than `window` for it to
/// complete. A full listen queue fails right away (`EAGAIN` on Linux,
/// `ECONNREFUSED` on BSDs) instead of blocking the requester.
fn connect_once(
    addr: &libc::sockaddr_un,
    len: libc::socklen_t,
    window: Instant,
) -> Result<UnixStream, Attempt> {
    let io_failed = |err| Attempt::Failed(EndpointError::io("connecting to the endpoint")(err));
    let fd = stream_socket().map_err(io_failed)?;
    // SAFETY: `addr` is a valid `sockaddr_un` of `len` bytes.
    let rc = unsafe { libc::connect(fd.as_raw_fd(), std::ptr::from_ref(addr).cast(), len) };
    if rc != 0 {
        let err = io::Error::last_os_error();
        match err.raw_os_error() {
            Some(libc::EINPROGRESS | libc::EINTR) => {
                let left = window.saturating_duration_since(Instant::now());
                let ready = poll_fd(fd.as_raw_fd(), libc::POLLOUT, left).map_err(io_failed)?;
                if ready == 0 {
                    return Err(Attempt::Busy);
                }
                let mut code: libc::c_int = 0;
                let mut code_len = libc::socklen_t::try_from(size_of::<libc::c_int>())
                    .map_err(|_| io_failed(io::Error::other("int size")))?;
                // SAFETY: `code` and `code_len` are valid out-pointers sized
                // for `SO_ERROR`.
                let rc = unsafe {
                    libc::getsockopt(
                        fd.as_raw_fd(),
                        libc::SOL_SOCKET,
                        libc::SO_ERROR,
                        (&raw mut code).cast(),
                        &raw mut code_len,
                    )
                };
                if rc != 0 {
                    return Err(io_failed(io::Error::last_os_error()));
                }
                if code != 0 {
                    return Err(classify_connect(io::Error::from_raw_os_error(code)));
                }
            }
            _ => return Err(classify_connect(err)),
        }
    }
    let stream = UnixStream::from(fd);
    stream.set_nonblocking(false).map_err(io_failed)?;
    no_sigpipe(&stream).map_err(io_failed)?;
    Ok(stream)
}

fn classify_connect(err: io::Error) -> Attempt {
    match err.raw_os_error() {
        Some(libc::ENOENT | libc::ECONNREFUSED) => Attempt::NotListening,
        Some(libc::EAGAIN) => Attempt::Busy,
        Some(libc::EACCES | libc::EPERM) => Attempt::Failed(EndpointError::AccessDenied),
        _ => Attempt::Failed(EndpointError::io("connecting to the endpoint")(err)),
    }
}

/// Connect to `path`, retrying until `window` while nobody listens or
/// the listen queue is full.
fn connect_path(path: &Path, window: Instant) -> Result<UnixStream, EndpointError> {
    let (addr, len) = socket_address(path).map_err(EndpointError::io("naming the socket"))?;
    loop {
        let busy = match connect_once(&addr, len, window) {
            Ok(stream) => return Ok(stream),
            Err(Attempt::Failed(err)) => return Err(err),
            Err(Attempt::NotListening) => false,
            Err(Attempt::Busy) => true,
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

/// Connect to the server of `location` and check who it is
/// ([`Location::trusts_server`]): never a squatter.
pub(super) fn connect(location: &Location, window: Instant) -> Result<Stream, EndpointError> {
    let stream = connect_path(&location.socket, window)?;
    let server =
        peer_uid(&stream).map_err(EndpointError::io("checking who serves the endpoint"))?;
    if location.trusts_server(server) {
        Ok(Stream(stream))
    } else {
        Err(EndpointError::ForeignOwner)
    }
}

/// A socket timeout surfaces as `WouldBlock`; call it what it is.
fn timed_out(err: io::Error) -> io::Error {
    if err.kind() == io::ErrorKind::WouldBlock {
        io::Error::new(io::ErrorKind::TimedOut, "deadline")
    } else {
        err
    }
}

/// Write to `stream` without raising `SIGPIPE` when the peer is gone
/// (a host process embedding this library may not ignore the signal):
/// `MSG_NOSIGNAL` on Linux, `SO_NOSIGPIPE` (set by [`no_sigpipe`])
/// elsewhere.
fn send(stream: &UnixStream, buf: &[u8]) -> io::Result<usize> {
    #[cfg(any(target_os = "linux", target_os = "android"))]
    let flags = libc::MSG_NOSIGNAL;
    #[cfg(not(any(target_os = "linux", target_os = "android")))]
    let flags = 0;
    // SAFETY: `buf` is readable for its length; the descriptor is owned
    // by `stream`.
    let sent = unsafe { libc::send(stream.as_raw_fd(), buf.as_ptr().cast(), buf.len(), flags) };
    usize::try_from(sent).map_err(|_| io::Error::last_os_error())
}

/// Keep writes to `stream` from raising `SIGPIPE` where `send` has no
/// per-call flag for it.
#[cfg(target_vendor = "apple")]
fn no_sigpipe(stream: &UnixStream) -> io::Result<()> {
    let on: libc::c_int = 1;
    let len = libc::socklen_t::try_from(size_of::<libc::c_int>())
        .map_err(|_| io::Error::other("int size"))?;
    // SAFETY: `on` is a valid `int` option value of `len` bytes; the
    // descriptor is owned by `stream`.
    let rc = unsafe {
        libc::setsockopt(
            stream.as_raw_fd(),
            libc::SOL_SOCKET,
            libc::SO_NOSIGPIPE,
            (&raw const on).cast(),
            len,
        )
    };
    if rc == 0 {
        Ok(())
    } else {
        Err(io::Error::last_os_error())
    }
}

/// Linux and Android pass `MSG_NOSIGNAL` to every `send` instead.
#[cfg(not(target_vendor = "apple"))]
#[expect(
    clippy::unnecessary_wraps,
    reason = "same signature as the macOS variant, which can fail"
)]
const fn no_sigpipe(_stream: &UnixStream) -> io::Result<()> {
    Ok(())
}

/// One end of a connection: a blocking socket whose every call gets the
/// time left until its deadline as `SO_RCVTIMEO` / `SO_SNDTIMEO`.
#[derive(Debug)]
pub(super) struct Stream(UnixStream);

impl Connection for Stream {
    fn read_until(&mut self, buf: &mut [u8], deadline: Instant) -> io::Result<usize> {
        self.0.set_read_timeout(Some(wire::remaining(deadline)?))?;
        self.0.read(buf).map_err(timed_out)
    }

    fn write_until(&mut self, buf: &[u8], deadline: Instant) -> io::Result<usize> {
        self.0.set_write_timeout(Some(wire::remaining(deadline)?))?;
        send(&self.0, buf).map_err(timed_out)
    }

    fn readiness(&mut self, wait: Duration) -> io::Result<Readiness> {
        let events = poll_fd(self.0.as_raw_fd(), libc::POLLIN, wait)?;
        if events == 0 {
            return Ok(Readiness::Idle);
        }
        let mut byte = [0_u8; 1];
        // SAFETY: `byte` is writable for one byte; the descriptor is owned
        // by the stream. `MSG_PEEK` leaves the byte for the next read.
        let peeked = unsafe {
            libc::recv(
                self.0.as_raw_fd(),
                byte.as_mut_ptr().cast(),
                1,
                libc::MSG_PEEK | libc::MSG_DONTWAIT,
            )
        };
        Ok(match peeked {
            0 => Readiness::Closed,
            1.. => Readiness::Readable,
            _ if io::Error::last_os_error().kind() == io::ErrorKind::WouldBlock => Readiness::Idle,
            _ => Readiness::Closed,
        })
    }
}

#[derive(Debug)]
pub(super) struct Server {
    core: Arc<Core>,
    thread: Option<JoinHandle<()>>,
    /// Dropped after the accept loop removed the socket, so the next
    /// owner never sees our socket without our lock.
    _lock: File,
}

impl Server {
    pub(super) fn spawn(endpoint: Endpoint, core: Arc<Core>) -> Result<Self, EndpointError> {
        let Endpoint {
            listener,
            socket_id,
            location,
            dir,
            lock,
        } = endpoint;
        let lock_id = lock
            .metadata()
            .map(|meta| FileId::from(&meta))
            .map_err(EndpointError::io("reading the endpoint lock"))?;
        let thread = thread::Builder::new()
            .name("istmo-endpoint".to_owned())
            .spawn({
                let core = Arc::clone(&core);
                move || {
                    let mut state = Serving {
                        listener,
                        socket_id,
                        lock_id,
                        location,
                        dir,
                    };
                    state.run(&core);
                    core.mark_dead();
                }
            })
            .map_err(EndpointError::io("spawning the endpoint thread"))?;
        Ok(Self {
            core,
            thread: Some(thread),
            _lock: lock,
        })
    }

    pub(super) fn is_alive(&self) -> bool {
        self.core.is_alive()
    }
}

/// State of the accept loop.
struct Serving {
    listener: UnixListener,
    socket_id: FileId,
    lock_id: FileId,
    location: Location,
    dir: EndpointDir,
}

impl Serving {
    /// Accept until asked to stop, then remove the socket if it is still
    /// ours: a later owner may own the name once our lock was lost.
    fn run(&mut self, core: &Arc<Core>) {
        let mut last_check = Instant::now();
        while !core.is_stopping() {
            match poll_fd(self.listener.as_raw_fd(), libc::POLLIN, POLL) {
                Ok(0) => {}
                Ok(_) => self.accept_all(core),
                Err(err) => {
                    if core.warn.allow() {
                        tracing::warn!(target: "istmo.endpoint", %err, "waiting for clients failed");
                    }
                    thread::sleep(POLL);
                }
            }
            if last_check.elapsed() >= CHECK_EVERY {
                last_check = Instant::now();
                if !self.endpoint_still_ours() {
                    return;
                }
            }
        }
        if let Err(err) = self
            .dir
            .remove_if(&self.location.socket_name, self.socket_id)
        {
            tracing::debug!(target: "istmo.endpoint", %err, "removing the socket");
        }
    }

    /// Take every pending connection off the queue. Connections over the
    /// caps are told "busy" and closed at once, so the queue never fills
    /// up with requesters waiting on a server that is not reading.
    fn accept_all(&self, core: &Arc<Core>) {
        loop {
            match self.listener.accept() {
                Ok((stream, _)) => admit(stream, core),
                Err(err) if err.kind() == io::ErrorKind::WouldBlock => return,
                Err(err) if err.kind() == io::ErrorKind::Interrupted => {}
                Err(err) => {
                    // EMFILE and friends: back off instead of spinning.
                    if core.warn.allow() {
                        tracing::warn!(target: "istmo.endpoint", %err, "accept failed");
                    }
                    thread::sleep(POLL);
                    return;
                }
            }
        }
    }

    /// `false` when another process may own the name now.
    fn endpoint_still_ours(&mut self) -> bool {
        if self.dir.file_id(&self.location.lock) != Some(self.lock_id) {
            // A new lock file means another process could lock it and
            // own the name: two servers must not compete.
            tracing::error!(
                target: "istmo.endpoint",
                lock = %self.dir.join(&self.location.lock).display(),
                "the endpoint lock was removed; no longer serving"
            );
            return false;
        }
        if self.dir.file_id(&self.location.socket_name) != Some(self.socket_id) {
            tracing::warn!(target: "istmo.endpoint", "the socket was removed; binding it again");
            match bind(&self.dir, &self.location) {
                Ok((listener, id)) => {
                    self.listener = listener;
                    self.socket_id = id;
                }
                Err(err) => {
                    tracing::error!(target: "istmo.endpoint", %err, "binding the socket again failed");
                    return false;
                }
            }
        }
        true
    }
}

/// Admit or turn away one accepted connection. Only the peer's uid is
/// read here, on the accept thread; groups and the policy check happen
/// on the connection's own thread.
fn admit(stream: UnixStream, core: &Arc<Core>) {
    let uid = match peer_uid(&stream) {
        Ok(uid) => uid,
        Err(err) => {
            if core.warn.allow() {
                tracing::warn!(target: "istmo.endpoint", %err, "could not tell who connected");
            }
            return;
        }
    };
    let Ok(ticket) = core.admit(&Applicant::Verified(UserId::from_uid(uid))) else {
        if core.warn.allow() {
            tracing::warn!(target: "istmo.endpoint", uid, "at capacity; turned a connection away");
        }
        // Never blocks: a fresh socket's buffer takes nine bytes.
        if stream.set_nonblocking(true).is_ok() && no_sigpipe(&stream).is_ok() {
            drop(send(&stream, &wire::BUSY_FRAME));
        }
        return;
    };
    // BSDs pass the listener's `O_NONBLOCK` on to accepted sockets.
    if let Err(err) = stream
        .set_nonblocking(false)
        .and_then(|()| no_sigpipe(&stream))
    {
        if core.warn.allow() {
            tracing::warn!(target: "istmo.endpoint", %err, "configuring a client socket");
        }
        return;
    }
    core.spawn(Stream(stream), ticket, |conn| peer_credentials(&conn.0));
}

/// The effective uid of the process on the other end of `stream`, as of
/// `connect` / `listen`.
#[cfg(any(target_os = "linux", target_os = "android"))]
fn peer_uid(stream: &UnixStream) -> io::Result<u32> {
    peer_ucred(stream).map(|cred| cred.uid)
}

/// The effective uid of the process on the other end of `stream`, as of
/// `connect` / `listen`.
#[cfg(not(any(target_os = "linux", target_os = "android")))]
fn peer_uid(stream: &UnixStream) -> io::Result<u32> {
    let (mut uid, mut gid) = (0, 0);
    // SAFETY: `uid` and `gid` are valid out-pointers; the descriptor is
    // owned by `stream`.
    if unsafe { libc::getpeereid(stream.as_raw_fd(), &raw mut uid, &raw mut gid) } == 0 {
        Ok(uid)
    } else {
        Err(io::Error::last_os_error())
    }
}

#[cfg(any(target_os = "linux", target_os = "android"))]
fn peer_ucred(stream: &UnixStream) -> io::Result<libc::ucred> {
    let mut cred = libc::ucred {
        pid: 0,
        uid: 0,
        gid: 0,
    };
    let mut len = libc::socklen_t::try_from(size_of::<libc::ucred>())
        .map_err(|_| io::Error::other("ucred size"))?;
    // SAFETY: `cred` and `len` are valid out-pointers sized for
    // `SO_PEERCRED`; the descriptor is owned by `stream`.
    let rc = unsafe {
        libc::getsockopt(
            stream.as_raw_fd(),
            libc::SOL_SOCKET,
            libc::SO_PEERCRED,
            (&raw mut cred).cast(),
            &raw mut len,
        )
    };
    if rc == 0 {
        Ok(cred)
    } else {
        Err(io::Error::last_os_error())
    }
}

/// `SO_PEERGROUPS` (Linux 4.13). `libc` exports it for Linux with the
/// value of each architecture (sparc differs); its Android module lacks
/// it, and every Android ABI uses the generic number.
#[cfg(target_os = "linux")]
const SO_PEERGROUPS: libc::c_int = libc::SO_PEERGROUPS;
#[cfg(target_os = "android")]
const SO_PEERGROUPS: libc::c_int = 59;

/// Credentials of the process on the other end of `stream`, as of
/// `connect` / `listen`. The pid is for logs only: it may belong to
/// another process by the time anyone looks at it.
#[cfg(any(target_os = "linux", target_os = "android"))]
fn peer_credentials(stream: &UnixStream) -> io::Result<PeerCredentials> {
    let cred = peer_ucred(stream)?;
    let supplementary = peer_groups(stream)?;
    Ok(PeerCredentials::new(
        UserId::from_uid(cred.uid),
        PeerCredentials::group_list(cred.gid, supplementary),
        u32::try_from(cred.pid).ok().filter(|&pid| pid != 0),
    ))
}

/// Supplementary groups of the peer; empty on kernels without
/// `SO_PEERGROUPS`.
#[cfg(any(target_os = "linux", target_os = "android"))]
fn peer_groups(stream: &UnixStream) -> io::Result<Vec<u32>> {
    let mut groups: Vec<libc::gid_t> = vec![0; 32];
    loop {
        let mut len = libc::socklen_t::try_from(groups.len() * size_of::<libc::gid_t>())
            .map_err(|_| io::Error::other("group buffer size"))?;
        // SAFETY: `groups` is writable for `len` bytes; the descriptor is
        // owned by `stream`.
        let rc = unsafe {
            libc::getsockopt(
                stream.as_raw_fd(),
                libc::SOL_SOCKET,
                SO_PEERGROUPS,
                groups.as_mut_ptr().cast(),
                &raw mut len,
            )
        };
        if rc == 0 {
            groups.truncate(len as usize / size_of::<libc::gid_t>());
            return Ok(groups);
        }
        let err = io::Error::last_os_error();
        match err.raw_os_error() {
            // `len` now holds the size needed (NGROUPS_MAX caps it).
            Some(libc::ERANGE) if (len as usize) > groups.len() * size_of::<libc::gid_t>() => {
                groups.resize((len as usize).div_ceil(size_of::<libc::gid_t>()), 0);
            }
            Some(libc::ENOPROTOOPT) => return Ok(Vec::new()),
            _ => return Err(err),
        }
    }
}

/// Credentials of the process on the other end of `stream`, as of
/// `connect` / `listen`.
#[cfg(target_vendor = "apple")]
fn peer_credentials(stream: &UnixStream) -> io::Result<PeerCredentials> {
    // SAFETY: `xucred` is plain old data, valid when zeroed.
    let mut cred: libc::xucred = unsafe { std::mem::zeroed() };
    let mut len = libc::socklen_t::try_from(size_of::<libc::xucred>())
        .map_err(|_| io::Error::other("xucred size"))?;
    // SAFETY: `cred` and `len` are valid out-pointers sized for
    // `LOCAL_PEERCRED`; the descriptor is owned by `stream`.
    let rc = unsafe {
        libc::getsockopt(
            stream.as_raw_fd(),
            libc::SOL_LOCAL,
            libc::LOCAL_PEERCRED,
            (&raw mut cred).cast(),
            &raw mut len,
        )
    };
    if rc != 0 {
        return Err(io::Error::last_os_error());
    }
    if cred.cr_version != libc::XUCRED_VERSION {
        return Err(io::Error::other("unknown xucred version"));
    }
    let count = usize::try_from(cred.cr_ngroups).unwrap_or(0);
    let groups = cred.cr_groups.get(..count).unwrap_or(&cred.cr_groups);
    let (&primary, reported) = groups
        .split_first()
        .ok_or_else(|| io::Error::other("peer credentials without a group"))?;
    let mut supplementary = reported.to_vec();
    if count >= cred.cr_groups.len() {
        // The list may have been cut short: add every group the
        // directory says the user belongs to.
        match directory_groups(cred.cr_uid, primary) {
            Ok(more) => supplementary.extend(more),
            Err(err) => tracing::debug!(
                target: "istmo.endpoint",
                uid = cred.cr_uid,
                %err,
                "reading the peer's full group list"
            ),
        }
    }

    let mut pid: libc::pid_t = 0;
    let mut len = libc::socklen_t::try_from(size_of::<libc::pid_t>())
        .map_err(|_| io::Error::other("pid size"))?;
    // SAFETY: `pid` and `len` are valid out-pointers sized for
    // `LOCAL_PEERPID`; the descriptor is owned by `stream`.
    let rc = unsafe {
        libc::getsockopt(
            stream.as_raw_fd(),
            libc::SOL_LOCAL,
            libc::LOCAL_PEERPID,
            (&raw mut pid).cast(),
            &raw mut len,
        )
    };
    let pid = (rc == 0).then(|| u32::try_from(pid).ok()).flatten();
    Ok(PeerCredentials::new(
        UserId::from_uid(cred.cr_uid),
        PeerCredentials::group_list(primary, supplementary),
        pid,
    ))
}

/// Every group the account `uid` belongs to per the directory
/// (`getgrouplist`), for when `LOCAL_PEERCRED`'s 16 slots are full. This
/// is the account's membership, not the process's: a process that
/// dropped a group with `setgroups` still counts as a member here.
#[cfg(target_vendor = "apple")]
fn directory_groups(uid: u32, primary: u32) -> io::Result<Vec<u32>> {
    let name = user_name(uid)?;
    let mut groups: Vec<libc::c_int> = vec![0; 64];
    loop {
        let mut count = libc::c_int::try_from(groups.len())
            .map_err(|_| io::Error::other("group buffer size"))?;
        // SAFETY: `name` is NUL-terminated; `groups` holds `count`
        // writable entries; `count` is a valid in/out pointer.
        let rc = unsafe {
            libc::getgrouplist(
                name.as_ptr(),
                primary.cast_signed(),
                groups.as_mut_ptr(),
                &raw mut count,
            )
        };
        if rc == 0 {
            groups.truncate(usize::try_from(count).unwrap_or(0));
            return Ok(groups.into_iter().map(libc::c_int::cast_unsigned).collect());
        }
        // macOS does not say how many it needs: grow and try again.
        if groups.len() >= 1 << 16 {
            return Err(io::Error::other("the user belongs to too many groups"));
        }
        groups.resize(groups.len() * 4, 0);
    }
}

/// Login name of the account `uid` (`getpwuid_r`).
#[cfg(target_vendor = "apple")]
fn user_name(uid: u32) -> io::Result<std::ffi::CString> {
    let mut buffer = vec![0_u8; 1024];
    loop {
        // SAFETY: `passwd` is plain old data, valid when zeroed.
        let mut entry: libc::passwd = unsafe { std::mem::zeroed() };
        let mut found: *mut libc::passwd = std::ptr::null_mut();
        // SAFETY: every pointer is valid for the call; `buffer` is
        // writable for its length and only referenced by `entry`, which
        // is read before the buffer changes.
        let rc = unsafe {
            libc::getpwuid_r(
                uid,
                &raw mut entry,
                buffer.as_mut_ptr().cast(),
                buffer.len(),
                &raw mut found,
            )
        };
        match rc {
            0 if found.is_null() => return Err(io::Error::other("no account with this uid")),
            // SAFETY: on success `pw_name` points at a NUL-terminated
            // string inside `buffer`.
            0 => return Ok(unsafe { std::ffi::CStr::from_ptr(entry.pw_name) }.to_owned()),
            libc::ERANGE if buffer.len() < 1 << 20 => buffer.resize(buffer.len() * 4, 0),
            libc::EINTR => {}
            code => return Err(io::Error::from_raw_os_error(code)),
        }
    }
}

/// Credentials of the process on the other end of `stream`: user and
/// primary group only.
#[cfg(not(any(target_os = "linux", target_os = "android", target_vendor = "apple")))]
fn peer_credentials(stream: &UnixStream) -> io::Result<PeerCredentials> {
    let (mut uid, mut gid) = (0, 0);
    // SAFETY: `uid` and `gid` are valid out-pointers; the descriptor is
    // owned by `stream`.
    if unsafe { libc::getpeereid(stream.as_raw_fd(), &raw mut uid, &raw mut gid) } == 0 {
        Ok(PeerCredentials::new(
            UserId::from_uid(uid),
            PeerCredentials::group_list(gid, []),
            None,
        ))
    } else {
        Err(io::Error::last_os_error())
    }
}

impl Drop for Server {
    fn drop(&mut self) {
        self.core.stop();
        // The loop wakes up within `POLL` and removes the socket.
        if let Some(thread) = self.thread.take() {
            drop(thread.join());
        }
    }
}

#[cfg(test)]
mod tests {
    use std::io::Write;
    use std::os::unix::fs::FileTypeExt;

    use super::*;
    use crate::local_endpoint::credentials::Gate;
    use crate::local_endpoint::server::UserService;
    use crate::local_endpoint::wire::{Kind, Timed};
    use crate::local_endpoint::{Limits, client};

    fn euid_user() -> UserId {
        UserId::from_uid(euid())
    }

    fn test_name(name: &str) -> EndpointName {
        EndpointName::try_from(format!("istmo-test-{name}-{}", std::process::id()).as_str())
            .unwrap()
    }

    /// An echo server core admitting anyone, as if it ran as `server`.
    fn echo_core(limits: Limits, server: UserId) -> Arc<Core> {
        Core::new(
            limits,
            Arc::new(UserService(Some)),
            Gate::new(AccessPolicy::AnyUser, server),
        )
    }

    fn cleanup(name: &EndpointName) {
        let paths = Location::user(name).unwrap();
        let _ = fs::remove_file(paths.dir.path().join(&paths.lock));
        let _ = fs::remove_file(paths.socket);
    }

    #[test]
    fn private_dir_is_private() {
        let dir = private_dir().unwrap();
        let meta = fs::metadata(&dir).unwrap();
        assert!(meta.is_dir());
        // SAFETY: see `private_dir`.
        assert_eq!(meta.uid(), unsafe { libc::geteuid() });
    }

    #[test]
    fn socket_path_is_short() {
        let key = EndpointName::try_from("x".repeat(64).as_str()).unwrap();
        let paths = Location::user(&key).unwrap();
        let name = paths.socket.file_name().unwrap().len();
        assert_eq!(name, "istmo-0123456789abcdef.sock".len());
    }

    #[test]
    fn second_lock_is_refused() {
        let key = test_name("lock");
        let Claim::Owner(endpoint) = claim(Location::user(&key).unwrap()).unwrap() else {
            panic!("first claim must win");
        };
        // A second descriptor of the same file conflicts with the first
        // even inside one process: `flock` locks are per open file.
        assert!(matches!(
            claim(Location::user(&key).unwrap()).unwrap(),
            Claim::Taken
        ));
        drop(endpoint);
        cleanup(&key);
    }

    #[test]
    fn removed_socket_is_bound_again_and_shutdown_does_not_hang() {
        let key = test_name("rebind");
        let Claim::Owner(endpoint) = claim(Location::user(&key).unwrap()).unwrap() else {
            panic!("first claim must win");
        };
        let server = Server::spawn(endpoint, echo_core(Limits::default(), euid_user())).unwrap();
        let paths = Location::user(&key).unwrap();
        fs::remove_file(&paths.socket).unwrap();
        let rebound = Instant::now();
        while fs::symlink_metadata(&paths.socket).is_err() {
            assert!(
                rebound.elapsed() < CHECK_EVERY * 3,
                "socket never came back"
            );
            thread::sleep(POLL);
        }
        let started = Instant::now();
        drop(server);
        assert!(
            started.elapsed() < POLL * 5,
            "shutdown took {:?}",
            started.elapsed()
        );
        assert!(
            fs::symlink_metadata(&paths.socket).is_err(),
            "own socket removed on exit"
        );
        cleanup(&key);
    }

    #[test]
    fn removed_lock_stops_serving() {
        let key = test_name("lostlock");
        let Claim::Owner(endpoint) = claim(Location::user(&key).unwrap()).unwrap() else {
            panic!("first claim must win");
        };
        let server = Server::spawn(endpoint, echo_core(Limits::default(), euid_user())).unwrap();
        let paths = Location::user(&key).unwrap();
        fs::remove_file(paths.dir.path().join(&paths.lock)).unwrap();
        let since = Instant::now();
        while server.is_alive() {
            assert!(
                since.elapsed() < CHECK_EVERY * 3,
                "kept serving without a lock"
            );
            thread::sleep(POLL);
        }
        drop(server);
        cleanup(&key);
    }

    #[test]
    fn peer_credentials_of_a_socket_pair_are_this_process() {
        let (left, right) = UnixStream::pair().unwrap();
        for end in [&left, &right] {
            let peer = peer_credentials(end).unwrap();
            // SAFETY: `geteuid` / `getegid` take no arguments and cannot fail.
            let (uid, gid) = unsafe { (libc::geteuid(), libc::getegid()) };
            assert_eq!(peer.user().uid(), uid);
            assert_eq!(peer.groups().first(), Some(&GroupId::from_gid(gid)));
            assert!(!peer.is_admin() || uid == 0);
            #[cfg(any(target_os = "linux", target_os = "android", target_vendor = "apple"))]
            assert_eq!(peer.pid(), Some(std::process::id()));
        }
    }

    #[cfg(any(target_os = "linux", target_os = "android"))]
    #[test]
    fn peer_credentials_carry_the_supplementary_groups() {
        // SAFETY: a null list with size 0 asks for the count.
        let count = unsafe { libc::getgroups(0, std::ptr::null_mut()) };
        let mut own = vec![0; usize::try_from(count).unwrap()];
        // SAFETY: `own` holds `count` writable entries.
        let filled = unsafe { libc::getgroups(count, own.as_mut_ptr()) };
        own.truncate(usize::try_from(filled).unwrap());
        let (left, _right) = UnixStream::pair().unwrap();
        let peer = peer_credentials(&left).unwrap();
        for gid in own {
            assert!(
                peer.is_member_of(&GroupId::from_gid(gid)),
                "missing group {gid}"
            );
        }
    }

    #[test]
    fn unknown_groups_are_reported() {
        assert!(matches!(
            lookup_group("istmo-no-such-group-x"),
            Err(EndpointError::UnknownGroup(_))
        ));
        assert!(matches!(
            lookup_group("bad\0name"),
            Err(EndpointError::UnknownGroup(_))
        ));
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn root_group_resolves() {
        assert_eq!(lookup_group("root").unwrap(), GroupId::from_gid(0));
    }

    /// A fresh directory of this user with `mode`, removed on drop.
    struct ScratchDir(PathBuf);

    impl ScratchDir {
        fn new(tag: &str, mode: u32) -> Self {
            let dir = std::env::temp_dir().join(format!("istmo-test-{tag}-{}", std::process::id()));
            drop(fs::remove_dir_all(&dir));
            DirBuilder::new().mode(0o700).create(&dir).unwrap();
            fs::set_permissions(&dir, fs::Permissions::from_mode(mode)).unwrap();
            Self(dir)
        }

        fn location(&self, policy: &AccessPolicy) -> Location {
            Location::system(
                Some(&self.0),
                &EndpointName::try_from("rs.example.hardening").unwrap(),
                policy,
                None,
            )
        }
    }

    impl Drop for ScratchDir {
        fn drop(&mut self) {
            drop(fs::remove_dir_all(&self.0));
        }
    }

    fn mode_of(path: &Path) -> u32 {
        fs::symlink_metadata(path).unwrap().permissions().mode() & 0o7777
    }

    #[test]
    fn system_directories_must_be_writable_by_their_owner_only() {
        for (mode, trusted) in [
            (0o777, false),
            (0o770, false),
            (0o730, false),
            (0o755, true),
        ] {
            let dir = ScratchDir::new(&format!("dir-{mode:o}"), mode);
            let opened = EndpointDir::open_system(&dir.0);
            assert_eq!(opened.is_ok(), trusted, "mode {mode:o}: {opened:?}");
            let claimed = claim(dir.location(&AccessPolicy::AnyUser));
            assert_eq!(claimed.is_ok(), trusted, "mode {mode:o}");
        }
        assert!(EndpointDir::open_system(Path::new("/")).is_ok());
    }

    #[test]
    fn a_symlink_at_the_socket_name_is_replaced_not_followed() {
        let dir = ScratchDir::new("symlink-socket", 0o755);
        let victim = dir.0.join("victim");
        fs::write(&victim, b"secret").unwrap();
        fs::set_permissions(&victim, fs::Permissions::from_mode(0o600)).unwrap();
        let location = dir.location(&AccessPolicy::AnyUser);
        std::os::unix::fs::symlink(&victim, location.socket_path()).unwrap();

        let Claim::Owner(endpoint) = claim(location.clone()).unwrap() else {
            panic!("first claim must win");
        };
        assert_eq!(mode_of(&victim), 0o600, "the symlink target was chmodded");
        let meta = fs::symlink_metadata(location.socket_path()).unwrap();
        assert!(meta.file_type().is_socket(), "the socket replaced the link");
        assert_eq!(meta.permissions().mode() & 0o7777, 0o666);
        drop(endpoint);
    }

    #[test]
    fn a_symlink_at_the_staging_name_is_never_followed() {
        let dir = ScratchDir::new("symlink-staging", 0o755);
        let decoy = ScratchDir::new("symlink-staging-decoy", 0o755);
        let victim = decoy.0.join("s");
        fs::write(&victim, b"secret").unwrap();
        fs::set_permissions(&victim, fs::Permissions::from_mode(0o600)).unwrap();
        // Plant links at the next few staging names this process uses.
        let next = dir::peek_staging_counter();
        for n in next..next + 64 {
            let name = format!(".istmo-bind-{}-{n}", std::process::id());
            std::os::unix::fs::symlink(&decoy.0, dir.0.join(name)).unwrap();
        }
        let location = dir.location(&AccessPolicy::AnyUser);
        let Claim::Owner(endpoint) = claim(location.clone()).unwrap() else {
            panic!("first claim must win");
        };
        assert_eq!(
            mode_of(&victim),
            0o600,
            "a file behind the link was chmodded"
        );
        assert_eq!(fs::read(&victim).unwrap(), b"secret");
        assert!(
            fs::symlink_metadata(location.socket_path())
                .unwrap()
                .file_type()
                .is_socket()
        );
        drop(endpoint);
    }

    #[test]
    fn a_hard_linked_or_symlinked_lock_is_refused() {
        let dir = ScratchDir::new("lock-links", 0o755);
        let location = dir.location(&AccessPolicy::AnyUser);
        let lock = dir.0.join(&location.lock);
        let victim = dir.0.join("victim");
        fs::write(&victim, b"secret").unwrap();
        fs::set_permissions(&victim, fs::Permissions::from_mode(0o644)).unwrap();

        fs::hard_link(&victim, &lock).unwrap();
        assert!(matches!(
            claim(location.clone()),
            Err(EndpointError::Io { .. })
        ));
        assert_eq!(mode_of(&victim), 0o644, "the linked file was chmodded");

        fs::remove_file(&lock).unwrap();
        std::os::unix::fs::symlink(&victim, &lock).unwrap();
        assert!(matches!(
            claim(location.clone()),
            Err(EndpointError::Io { .. })
        ));
        assert_eq!(mode_of(&victim), 0o644);

        fs::remove_file(&lock).unwrap();
        assert!(matches!(claim(location).unwrap(), Claim::Owner(_)));
        assert_eq!(mode_of(&lock), 0o600);
    }

    #[test]
    fn many_groups_are_deduplicated_quickly() {
        // NGROUPS_MAX distinct groups, each reported twice.
        let groups = (0..65_536_u32).chain(0..65_536).rev();
        let started = Instant::now();
        let list = PeerCredentials::group_list(70_000, groups);
        let took = started.elapsed();
        assert_eq!(list.len(), 65_537);
        assert_eq!(list.first(), Some(&GroupId::from_gid(70_000)));
        assert!(list.windows(2).skip(1).all(|pair| pair[0] < pair[1]));
        assert!(took < Duration::from_millis(500), "took {took:?}");
        let primary_again = PeerCredentials::group_list(5, [5, 3, 5, 3]);
        assert_eq!(primary_again, [5, 3].map(GroupId::from_gid));
    }

    #[test]
    fn a_full_listen_queue_fails_within_the_connect_window() {
        let dir = ScratchDir::new("backlog", 0o700);
        let path = dir.0.join("full.sock");
        let listener = UnixListener::bind(&path).unwrap();
        // Never accepted; Linux queues backlog + 1 connections.
        // SAFETY: the descriptor is owned by `listener`.
        assert_eq!(unsafe { libc::listen(listener.as_raw_fd(), 0) }, 0);
        let (addr, len) = socket_address(&path).unwrap();
        let mut queued = Vec::new();
        for _ in 0..64 {
            match connect_once(&addr, len, Instant::now() + Duration::from_millis(50)) {
                Ok(stream) => queued.push(stream),
                Err(_) => break,
            }
        }
        let started = Instant::now();
        let window = started + Duration::from_millis(400);
        let outcome = connect_path(&path, window);
        let took = started.elapsed();
        assert!(
            matches!(
                outcome,
                Err(EndpointError::Busy | EndpointError::NotListening)
            ),
            "{outcome:?}"
        );
        assert!(
            took < Duration::from_secs(2),
            "connect blocked for {took:?}"
        );
        drop(queued);
    }

    /// Open a subscription by hand and never read from it.
    fn raw_subscriber(
        path: &Path,
        limits: &Limits,
    ) -> (UnixStream, Result<Vec<u8>, EndpointError>) {
        let mut stream = Stream(connect_path(path, client::connect_window()).unwrap());
        let frame = wire::encode(Kind::Subscribe, b"", limits.max_message_len).unwrap();
        Timed::within(&mut stream, limits.request_budget)
            .write_all(&frame)
            .unwrap();
        let reply = wire::read_frame(
            &mut Timed::within(&mut stream, limits.reply_wait),
            limits.max_message_len,
        )
        .and_then(|(kind, body)| match kind {
            Kind::Message => Ok(body),
            Kind::Busy => Err(EndpointError::Busy),
            Kind::Subscribe | Kind::Event => Err(EndpointError::Protocol("kind")),
        });
        (stream.0, reply)
    }

    #[test]
    fn one_user_cannot_take_every_slot() {
        if euid() == 0 {
            // Root is exempt from the per-user cap.
            return;
        }
        let dir = ScratchDir::new("per-uid", 0o700);
        let location = dir.location(&AccessPolicy::AnyUser);
        let Claim::Owner(endpoint) = claim(location.clone()).unwrap() else {
            panic!("first claim must win");
        };
        let limits = Limits {
            max_clients_per_user: 2,
            ..Limits::default()
        };
        // Pretend the server runs as someone else, so this user is capped.
        let core = echo_core(limits, UserId::from_uid(euid() + 1));
        let server = Server::spawn(endpoint, Arc::clone(&core)).unwrap();
        let publisher = core.publisher();

        let (first, reply) = raw_subscriber(location.socket_path(), &limits);
        reply.unwrap();
        let (_second, reply) = raw_subscriber(location.socket_path(), &limits);
        reply.unwrap();
        let (_third, reply) = raw_subscriber(location.socket_path(), &limits);
        assert!(matches!(reply, Err(EndpointError::Busy)), "{reply:?}");
        // Requests of this user are turned away too, after retrying.
        let quick = Limits {
            reply_wait: Duration::from_millis(300),
            ..limits
        };
        assert!(matches!(
            client::request(&location, &quick, b"x"),
            Err(EndpointError::Busy)
        ));
        assert_eq!(publisher.subscribers(), 2);

        // A subscriber that hangs up gives its slot back promptly.
        drop(first);
        let since = Instant::now();
        while publisher.subscribers() > 1 {
            assert!(since.elapsed() < POLL * 10, "slot never came back");
            thread::sleep(POLL / 4);
        }
        assert_eq!(client::request(&location, &limits, b"ok").unwrap(), b"ok");
        drop(server);
    }

    #[test]
    fn silent_connections_give_their_slot_back_after_the_header_budget() {
        let dir = ScratchDir::new("silent", 0o700);
        let location = dir.location(&AccessPolicy::AnyUser);
        let Claim::Owner(endpoint) = claim(location.clone()).unwrap() else {
            panic!("first claim must win");
        };
        let limits = Limits {
            max_clients: 2,
            reserved_clients: 0,
            header_budget: Duration::from_millis(100),
            ..Limits::default()
        };
        let core = echo_core(limits, euid_user());
        let _server = Server::spawn(endpoint, Arc::clone(&core)).unwrap();
        // Take every slot and say nothing.
        let silent: Vec<_> = (0..2)
            .map(|_| connect_path(location.socket_path(), client::connect_window()).unwrap())
            .collect();
        let started = Instant::now();
        assert_eq!(client::request(&location, &limits, b"hi").unwrap(), b"hi");
        assert!(
            started.elapsed() < limits.request_budget,
            "waited {:?} for a slot",
            started.elapsed()
        );
        for mut stream in silent {
            stream
                .set_read_timeout(Some(Duration::from_secs(1)))
                .unwrap();
            let mut buf = [0_u8; 1];
            assert_eq!(stream.read(&mut buf).unwrap(), 0, "closed by the server");
        }
    }

    #[test]
    fn a_subscriber_that_stops_reading_is_dropped_without_blocking_the_publisher() {
        let dir = ScratchDir::new("slow", 0o700);
        let location = dir.location(&AccessPolicy::AnyUser);
        let Claim::Owner(endpoint) = claim(location.clone()).unwrap() else {
            panic!("first claim must win");
        };
        let limits = Limits {
            event_queue: 4,
            ..Limits::default()
        };
        let core = echo_core(limits, euid_user());
        let _server = Server::spawn(endpoint, Arc::clone(&core)).unwrap();
        let publisher = core.publisher();
        let (stalled, reply) = raw_subscriber(location.socket_path(), &limits);
        reply.unwrap();
        let event = vec![7_u8; 64 * 1024];
        let started = Instant::now();
        for _ in 0..200 {
            publisher.publish(&event).unwrap();
            if publisher.subscribers() == 0 {
                break;
            }
        }
        assert_eq!(publisher.subscribers(), 0, "the stalled subscriber stayed");
        assert!(
            started.elapsed() < Duration::from_secs(1),
            "publishing blocked for {:?}",
            started.elapsed()
        );
        drop(stalled);
    }

    #[test]
    fn system_endpoints_default_to_a_directory_of_their_own() {
        let name = EndpointName::try_from("xtables").unwrap();
        let location = Location::system(None, &name, &AccessPolicy::AnyUser, None);
        let expected = if cfg!(target_os = "linux") {
            "/run/istmo/xtables.sock"
        } else {
            "/var/run/istmo/xtables.sock"
        };
        assert_eq!(location.socket_path(), Path::new(expected));
        assert_eq!(location.lock, "xtables.lock");
    }

    #[test]
    fn a_created_system_subdirectory_is_checked_like_any_system_directory() {
        let parent = ScratchDir::new("sub-parent", 0o755);
        let dir = EndpointDir::open_or_create_system(&parent.0, "istmo").unwrap();
        assert_eq!(dir.join("x"), parent.0.join("istmo").join("x"));
        assert_eq!(mode_of(&parent.0.join("istmo")), 0o755);
        // Someone made it writable for others: refused from then on.
        fs::set_permissions(parent.0.join("istmo"), fs::Permissions::from_mode(0o777)).unwrap();
        assert!(EndpointDir::open_or_create_system(&parent.0, "istmo").is_err());
    }

    #[test]
    fn requesters_trust_root_themselves_and_the_configured_server_user_only() {
        let name = EndpointName::try_from("rs.example.trust").unwrap();
        let me = euid();
        let stranger = me.wrapping_add(4242).max(1);
        let service = me.wrapping_add(777).max(1);
        let default = Location::system(None, &name, &AccessPolicy::AnyUser, None);
        assert!(default.trusts_server(0) && default.trusts_server(me));
        assert!(!default.trusts_server(stranger) && !default.trusts_server(service));
        let configured = Location::system(
            None,
            &name,
            &AccessPolicy::AnyUser,
            Some(&UserId::from_uid(service)),
        );
        assert!(configured.trusts_server(service));
        assert!(configured.trusts_server(0) && configured.trusts_server(me));
        assert!(!configured.trusts_server(stranger));
        let user = Location::user(&name).unwrap();
        assert!(user.trusts_server(me));
        assert!(
            me == 0 || !user.trusts_server(0),
            "per-user endpoints trust only their user"
        );
    }
}
