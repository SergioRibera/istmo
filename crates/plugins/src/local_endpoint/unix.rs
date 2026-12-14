//! Unix domain socket endpoint guarded by an `flock`ed lock file.
//!
//! The accept loop polls a non-blocking listener, so stopping never
//! depends on reaching the socket through its path (which may have been
//! removed by a temp cleaner). Every client gets its own short-lived
//! thread with a deadline for the whole request; a stalled client never
//! delays the others. The loop also checks every few seconds that the
//! lock file and the socket on disk are still the ones this process
//! owns: a deleted socket is bound again, a deleted lock means another
//! process may already have taken over, so this one stops serving
//! instead of competing.

use std::fs::{self, DirBuilder, File, OpenOptions};
use std::io::{self, Read, Write};
use std::os::fd::AsRawFd;
use std::os::unix::fs::{DirBuilderExt, MetadataExt, OpenOptionsExt, PermissionsExt};
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use super::credentials::Gate;
use super::{
    AccessPolicy, CONNECT_ATTEMPTS, CONNECT_BACKOFF, ClientSlots, EndpointError, EndpointName,
    GroupId, Handler, Limits, PeerCredentials, UserId, answer, exchange, read_frame,
};

/// How often the accept loop wakes up when idle.
const POLL: Duration = Duration::from_millis(200);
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

/// Who an endpoint serves.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Scope {
    /// Processes of the current user, in its private runtime directory.
    User,
    /// Any local process the policy admits, in a system directory.
    System,
}

/// Files of one endpoint name and the permissions of its socket.
#[derive(Debug, Clone)]
pub(super) struct Location {
    lock: PathBuf,
    socket: PathBuf,
    socket_mode: u32,
    socket_group: Option<u32>,
    scope: Scope,
}

impl Location {
    /// The per-user endpoint `name`.
    pub(super) fn user(name: &EndpointName) -> Result<Self, EndpointError> {
        let dir = private_dir().map_err(EndpointError::io("preparing the runtime directory"))?;
        let stem = name.stem();
        Ok(Self {
            lock: dir.join(format!("{stem}.lock")),
            socket: dir.join(format!("{stem}.sock")),
            socket_mode: STICKY_PRIVATE,
            socket_group: None,
            scope: Scope::User,
        })
    }

    /// The system endpoint `name` in `dir`, its socket open to `policy`.
    pub(super) fn system(
        dir: &Path,
        name: &EndpointName,
        policy: &AccessPolicy,
    ) -> Result<Self, EndpointError> {
        check_system_dir(dir).map_err(EndpointError::io("checking the endpoint directory"))?;
        let (socket_mode, socket_group) = match policy {
            AccessPolicy::AnyUser | AccessPolicy::Custom(_) => (0o666, None),
            AccessPolicy::Group(group) => (0o660, Some(group.gid())),
            AccessPolicy::SameUser | AccessPolicy::AdminsOnly => (0o600, None),
        };
        Ok(Self {
            lock: dir.join(format!("{name}.lock")),
            socket: Self::system_socket(dir, name),
            socket_mode,
            socket_group,
            scope: Scope::System,
        })
    }

    pub(super) fn system_socket(dir: &Path, name: &EndpointName) -> PathBuf {
        dir.join(format!("{name}.sock"))
    }

    const fn lock_mode(&self) -> u32 {
        match self.scope {
            Scope::User => STICKY_PRIVATE,
            Scope::System => 0o600,
        }
    }
}

/// A system endpoint directory must be a directory owned by root or the
/// current user that not everybody can write to, so no other user can
/// plant the lock or the socket. Symlinks are followed: `/var/run` is
/// one on macOS.
fn check_system_dir(dir: &Path) -> io::Result<()> {
    let meta = fs::metadata(dir)?;
    // SAFETY: `geteuid` takes no arguments and cannot fail.
    let me = unsafe { libc::geteuid() };
    let trusted_owner = meta.uid() == 0 || meta.uid() == me;
    if meta.is_dir() && trusted_owner && meta.mode() & 0o002 == 0 {
        Ok(())
    } else {
        Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            format!(
                "{} is not a directory of root or this user closed to other users",
                dir.display()
            ),
        ))
    }
}

/// Whether a server running as `uid` may answer a system endpoint
/// request: root, or this user (who could run any server anyway).
fn trusted_server(uid: u32) -> bool {
    // SAFETY: `geteuid` takes no arguments and cannot fail.
    uid == 0 || uid == unsafe { libc::geteuid() }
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

/// Whether `dir` is a real directory (not a symlink) owned by `uid` that
/// nobody else can enter.
#[allow(clippy::verbose_bit_mask)] // `& 0o077` names the group and other bits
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

impl FileId {
    fn at(path: &Path) -> Option<Self> {
        fs::symlink_metadata(path)
            .ok()
            .map(|meta| Self::from(&meta))
    }
}

/// Bind the socket (removing whatever holds its name: the caller owns
/// the lock, so it is stale) and give it the location's permissions.
fn bind(location: &Location) -> Result<(UnixListener, FileId), EndpointError> {
    let path = &location.socket;
    match fs::remove_file(path) {
        Ok(()) => {}
        Err(err) if err.kind() == io::ErrorKind::NotFound => {}
        Err(err) => return Err(EndpointError::io("removing a stale socket")(err)),
    }
    let listener = UnixListener::bind(path).map_err(EndpointError::io("binding the socket"))?;
    // Until the chmod below the socket has umask permissions: harmless
    // in the private directory (nobody else can enter it), and a system
    // umask never grants other users write access, which connecting
    // needs.
    if let Some(gid) = location.socket_group {
        std::os::unix::fs::chown(path, None, Some(gid))
            .map_err(EndpointError::io("setting the socket group"))?;
    }
    fs::set_permissions(path, fs::Permissions::from_mode(location.socket_mode))
        .map_err(EndpointError::io("restricting the socket"))?;
    listener
        .set_nonblocking(true)
        .map_err(EndpointError::io("configuring the socket"))?;
    let id = FileId::at(path).ok_or(EndpointError::Protocol("the socket vanished after bind"))?;
    Ok((listener, id))
}

#[derive(Debug)]
pub(super) struct Endpoint {
    listener: UnixListener,
    socket_id: FileId,
    location: Location,
    lock: File,
}

#[derive(Debug)]
pub(super) enum Claim {
    Owner(Endpoint),
    Taken,
}

pub(super) fn claim(location: Location) -> Result<Claim, EndpointError> {
    // std opens with `O_CLOEXEC`: child processes never inherit the lock.
    let lock = OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .mode(0o600)
        // A symlink planted under the lock's name must not redirect it.
        .custom_flags(libc::O_NOFOLLOW)
        .open(&location.lock)
        .map_err(EndpointError::io("opening the endpoint lock"))?;
    if !try_lock(&lock).map_err(EndpointError::io("locking the endpoint lock"))? {
        return Ok(Claim::Taken);
    }
    // Through the descriptor (`fchmod`), never the path.
    let _ = lock.set_permissions(fs::Permissions::from_mode(location.lock_mode()));
    let (listener, socket_id) = bind(&location)?;
    Ok(Claim::Owner(Endpoint {
        listener,
        socket_id,
        location,
        lock,
    }))
}

pub(super) fn request(
    location: &Location,
    limits: &Limits,
    body: &[u8],
) -> Result<Vec<u8>, EndpointError> {
    for _ in 0..CONNECT_ATTEMPTS {
        if location.scope == Scope::User {
            // Only talk to a socket this user created.
            // SAFETY: `geteuid` takes no arguments and cannot fail.
            let ours = fs::symlink_metadata(&location.socket)
                .map(|meta| meta.uid() == unsafe { libc::geteuid() });
            if matches!(ours, Ok(false)) {
                return Err(EndpointError::ForeignOwner);
            }
        }
        match UnixStream::connect(&location.socket) {
            Ok(mut stream) => {
                if location.scope == Scope::System {
                    // Whoever bound the socket answers: it must be root or
                    // this user, never a squatter.
                    let server = peer_credentials(&stream)
                        .map_err(EndpointError::io("checking who serves the endpoint"))?;
                    if !trusted_server(server.user().uid()) {
                        return Err(EndpointError::ForeignOwner);
                    }
                }
                stream
                    .set_write_timeout(Some(limits.request_budget))
                    .and_then(|()| stream.set_read_timeout(Some(limits.reply_wait)))
                    .map_err(EndpointError::io("configuring the socket"))?;
                return exchange(&mut stream, body, limits);
            }
            // The owner holds the lock but is not listening yet.
            Err(err)
                if matches!(
                    err.kind(),
                    io::ErrorKind::NotFound | io::ErrorKind::ConnectionRefused
                ) =>
            {
                thread::sleep(CONNECT_BACKOFF);
            }
            Err(err) if err.kind() == io::ErrorKind::PermissionDenied => {
                return Err(EndpointError::AccessDenied);
            }
            Err(err) => {
                return Err(EndpointError::io("connecting to the endpoint")(err));
            }
        }
    }
    Err(EndpointError::NotListening)
}

/// A socket timeout surfaces as `WouldBlock`; call it what it is.
fn timed_out(err: io::Error) -> io::Error {
    if err.kind() == io::ErrorKind::WouldBlock {
        io::Error::new(io::ErrorKind::TimedOut, "request deadline")
    } else {
        err
    }
}

/// A connected client with a deadline: every read and write gets the
/// time that is left, so a client sending a byte at a time cannot hold
/// its handler past the request budget. Re-armed before the reply, so
/// the handler's own run time does not eat into it.
struct Deadline {
    stream: UnixStream,
    until: Instant,
}

impl Deadline {
    fn remaining(&self) -> io::Result<Duration> {
        let left = self.until.saturating_duration_since(Instant::now());
        if left.is_zero() {
            Err(io::Error::new(io::ErrorKind::TimedOut, "request deadline"))
        } else {
            Ok(left)
        }
    }
}

impl Read for Deadline {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        self.stream.set_read_timeout(Some(self.remaining()?))?;
        self.stream.read(buf).map_err(timed_out)
    }
}

impl Write for Deadline {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        self.stream.set_write_timeout(Some(self.remaining()?))?;
        self.stream.write(buf).map_err(timed_out)
    }

    fn flush(&mut self) -> io::Result<()> {
        self.stream.flush()
    }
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
    thread: Option<JoinHandle<Option<FileId>>>,
    socket: PathBuf,
    /// Dropped after the socket is removed, so the next owner never
    /// sees our socket without our lock.
    _lock: File,
}

impl Server {
    pub(super) fn spawn(
        endpoint: Endpoint,
        limits: Limits,
        handler: Handler,
        gate: Gate,
    ) -> Result<Self, EndpointError> {
        let Endpoint {
            listener,
            socket_id,
            location,
            lock,
        } = endpoint;
        let lock_id = lock
            .metadata()
            .map(|meta| FileId::from(&meta))
            .map_err(EndpointError::io("reading the endpoint lock"))?;
        let shared = Arc::new(Shared {
            stop: AtomicBool::new(false),
            alive: AtomicBool::new(true),
            slots: ClientSlots::new(limits.max_clients),
            limits,
            handler,
            gate,
        });
        let socket = location.socket.clone();
        let thread = thread::Builder::new()
            .name("istmo-endpoint".to_owned())
            .spawn({
                let shared = Arc::clone(&shared);
                move || {
                    let mut state = Serving {
                        listener,
                        socket_id,
                        lock_id,
                        location,
                    };
                    let owned = state.run(&shared);
                    shared.alive.store(false, Ordering::Release);
                    owned
                }
            })
            .map_err(EndpointError::io("spawning the endpoint thread"))?;
        Ok(Self {
            shared,
            thread: Some(thread),
            socket,
            _lock: lock,
        })
    }

    pub(super) fn is_alive(&self) -> bool {
        self.shared.alive.load(Ordering::Acquire)
    }
}

/// State of the accept loop.
struct Serving {
    listener: UnixListener,
    socket_id: FileId,
    lock_id: FileId,
    location: Location,
}

impl Serving {
    /// Accept until asked to stop. Returns the identity of the socket
    /// file this process still owns, if any, for removal.
    fn run(&mut self, shared: &Arc<Shared>) -> Option<FileId> {
        let mut last_check = Instant::now();
        while !shared.stop.load(Ordering::Acquire) {
            // With every handler busy, leave new connections in the kernel
            // backlog: the requester waits for its reply instead of being
            // reset.
            let accepted = if shared.slots.is_full() {
                Err(io::ErrorKind::WouldBlock.into())
            } else {
                self.listener.accept()
            };
            match accepted {
                Ok((stream, _)) => serve(stream, shared),
                Err(err) if err.kind() == io::ErrorKind::WouldBlock => thread::sleep(POLL),
                Err(err) => {
                    // EMFILE and friends: back off instead of spinning.
                    tracing::warn!(target: "istmo.endpoint", %err, "accept failed");
                    thread::sleep(POLL);
                }
            }
            if last_check.elapsed() >= CHECK_EVERY {
                last_check = Instant::now();
                if !self.endpoint_still_ours() {
                    return None;
                }
            }
        }
        Some(self.socket_id)
    }

    /// `false` when another process may own the name now.
    fn endpoint_still_ours(&mut self) -> bool {
        if FileId::at(&self.location.lock) != Some(self.lock_id) {
            // A new lock file means another process could lock it and
            // own the name: two servers must not compete.
            tracing::error!(
                target: "istmo.endpoint",
                lock = %self.location.lock.display(),
                "the endpoint lock was removed; no longer serving"
            );
            return false;
        }
        if FileId::at(&self.location.socket) != Some(self.socket_id) {
            tracing::warn!(target: "istmo.endpoint", "the socket was removed; binding it again");
            match bind(&self.location) {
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

fn serve(stream: UnixStream, shared: &Arc<Shared>) {
    // Defence in depth: the directory or the socket mode already keeps
    // most unwanted peers out.
    let peer = match peer_credentials(&stream) {
        Ok(peer) if shared.gate.admits(&peer) => peer,
        Ok(peer) => {
            tracing::warn!(
                target: "istmo.endpoint",
                uid = peer.user().uid(),
                pid = peer.pid(),
                "refused a request the access policy does not admit"
            );
            return;
        }
        Err(err) => {
            tracing::warn!(target: "istmo.endpoint", %err, "could not tell who connected");
            return;
        }
    };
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
            // the next owner once this process lets go of the lock.
            if shared.stop.load(Ordering::Acquire) {
                return;
            }
            let budget = shared.limits.request_budget;
            let mut client = Deadline {
                stream,
                until: Instant::now() + budget,
            };
            let ready = client.stream.set_nonblocking(false);
            if let Err(err) = ready {
                tracing::warn!(target: "istmo.endpoint", %err, "configuring a client socket");
                return;
            }
            let served =
                read_frame(&mut client, shared.limits.max_message_len).and_then(|request| {
                    answer(
                        &mut client,
                        &shared.handler,
                        &peer,
                        request,
                        &shared.limits,
                        |client| client.until = Instant::now() + budget,
                    )
                });
            if let Err(err) = served {
                tracing::warn!(target: "istmo.endpoint", %err, "rejected a request");
            }
        });
    if let Err(err) = spawned {
        tracing::warn!(target: "istmo.endpoint", %err, "spawning a client thread");
    }
}

/// The primary group first, then the supplementary ones, without
/// duplicates.
fn group_list(primary: u32, supplementary: impl IntoIterator<Item = u32>) -> Vec<GroupId> {
    let mut groups = vec![GroupId::from_gid(primary)];
    for gid in supplementary {
        let group = GroupId::from_gid(gid);
        if !groups.contains(&group) {
            groups.push(group);
        }
    }
    groups
}

/// `SO_PEERGROUPS` (Linux 4.13); the `libc` crate only exports it for
/// its own use.
#[cfg(any(target_os = "linux", target_os = "android"))]
const SO_PEERGROUPS: libc::c_int = if cfg!(target_arch = "sparc64") {
    0x003d
} else {
    59
};

/// Credentials of the process on the other end of `stream`, as of
/// `connect` / `listen`.
#[cfg(any(target_os = "linux", target_os = "android"))]
fn peer_credentials(stream: &UnixStream) -> io::Result<PeerCredentials> {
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
    if rc != 0 {
        return Err(io::Error::last_os_error());
    }
    let supplementary = peer_groups(stream)?;
    Ok(PeerCredentials::new(
        UserId::from_uid(cred.uid),
        group_list(cred.gid, supplementary),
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
    let (&primary, supplementary) = groups
        .split_first()
        .ok_or_else(|| io::Error::other("peer credentials without a group"))?;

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
        group_list(primary, supplementary.iter().copied()),
        pid,
    ))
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
            group_list(gid, []),
            None,
        ))
    } else {
        Err(io::Error::last_os_error())
    }
}

impl Drop for Server {
    fn drop(&mut self) {
        self.shared.stop.store(true, Ordering::Release);
        // The loop polls: it notices within `POLL`, no wake-up needed.
        let owned = self
            .thread
            .take()
            .and_then(|thread| thread.join().ok().flatten());
        // Only remove the socket if it is still ours: a later owner
        // may own the name after our lock was lost.
        if owned.is_some()
            && FileId::at(&self.socket) == owned
            && let Err(err) = fs::remove_file(&self.socket)
        {
            tracing::debug!(target: "istmo.endpoint", %err, "removing the socket");
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn test_name(name: &str) -> EndpointName {
        EndpointName::try_from(format!("istmo-test-{name}-{}", std::process::id()).as_str())
            .unwrap()
    }

    fn any_user() -> Gate {
        Gate::new(AccessPolicy::AnyUser, current_user().unwrap())
    }

    fn cleanup(name: &EndpointName) {
        let paths = Location::user(name).unwrap();
        let _ = fs::remove_file(paths.lock);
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
        let server = Server::spawn(
            endpoint,
            Limits::default(),
            Arc::new(|_: &PeerCredentials, _| None),
            any_user(),
        )
        .unwrap();
        let paths = Location::user(&key).unwrap();
        fs::remove_file(&paths.socket).unwrap();
        let rebound = Instant::now();
        while FileId::at(&paths.socket).is_none() {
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
            FileId::at(&paths.socket).is_none(),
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
        let server = Server::spawn(
            endpoint,
            Limits::default(),
            Arc::new(|_: &PeerCredentials, _| None),
            any_user(),
        )
        .unwrap();
        let paths = Location::user(&key).unwrap();
        fs::remove_file(&paths.lock).unwrap();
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

    #[test]
    fn system_directories_must_be_closed_to_other_users() {
        let dir = std::env::temp_dir().join(format!("istmo-test-open-dir-{}", std::process::id()));
        DirBuilder::new().mode(0o700).create(&dir).unwrap();
        fs::set_permissions(&dir, fs::Permissions::from_mode(0o777)).unwrap();
        assert!(check_system_dir(&dir).is_err());
        fs::set_permissions(&dir, fs::Permissions::from_mode(0o755)).unwrap();
        assert!(check_system_dir(&dir).is_ok());
        fs::remove_dir(&dir).unwrap();
        assert!(check_system_dir(Path::new("/")).is_ok());
    }
}
