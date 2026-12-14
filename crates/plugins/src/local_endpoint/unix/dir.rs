//! The directory of an endpoint, held open.
//!
//! Every change the server makes to its files (lock, socket, staging
//! directory) goes through the directory's descriptor (`openat`,
//! `renameat`, `fchmodat`, ...), never through a path that could be
//! swapped after it was checked. The socket is bound inside a fresh
//! private staging directory, given its mode and group there, and only
//! then renamed into place: nobody else can enter the staging directory,
//! so nothing can be planted under the name being chmodded, and
//! `rename` replaces a symlink at the final name instead of following it.
//!
//! `bind` itself takes a path. On Linux that path goes through the
//! staging directory's descriptor (`/proc/self/fd/<fd>/s`), so renaming
//! a directory above it cannot redirect the bind. Elsewhere the path is
//! spelled out, so a system directory is only accepted when every
//! directory above it is root's (or this user's) and nobody else can
//! rename its entries (not writable by others, or sticky; group-writable
//! only for the `wheel` / `daemon` groups, as macOS's `/var/run` is).

use std::ffi::{CStr, CString};
use std::fs::File;
use std::io;
use std::os::fd::{AsRawFd, FromRawFd, OwnedFd};
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::{MetadataExt, PermissionsExt};
use std::os::unix::net::UnixListener;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU32, Ordering};

use super::FileId;

/// Pending connections the kernel queues for a listener. The accept
/// loop drains the queue right away (excess connections are answered
/// "busy"), so this only absorbs bursts.
const BACKLOG: libc::c_int = 32;

/// Name of the socket inside a staging directory.
const STAGED: &CStr = c"s";

/// Tells staging directories of one process apart.
static STAGING_COUNTER: AtomicU32 = AtomicU32::new(0);

/// The counter the next staging directory will use.
#[cfg(test)]
pub(super) fn peek_staging_counter() -> u32 {
    STAGING_COUNTER.load(Ordering::Relaxed)
}

fn cstring(bytes: &[u8]) -> io::Result<CString> {
    CString::new(bytes).map_err(|_| io::Error::new(io::ErrorKind::InvalidInput, "NUL in a path"))
}

fn check(rc: libc::c_int) -> io::Result<()> {
    if rc == 0 {
        Ok(())
    } else {
        Err(io::Error::last_os_error())
    }
}

/// The effective user of this process.
fn euid() -> u32 {
    // SAFETY: `geteuid` takes no arguments and cannot fail.
    unsafe { libc::geteuid() }
}

/// Open `name` under `dir` (or the path itself when `dir` is `None`)
/// with `flags`, close-on-exec.
fn open_at(dir: Option<&OwnedFd>, name: &CStr, flags: libc::c_int) -> io::Result<OwnedFd> {
    let dirfd = dir.map_or(libc::AT_FDCWD, AsRawFd::as_raw_fd);
    // SAFETY: `name` is NUL-terminated and outlives the call; the mode
    // argument is only read with `O_CREAT`.
    let fd = unsafe {
        libc::openat(
            dirfd,
            name.as_ptr(),
            flags | libc::O_CLOEXEC,
            libc::c_uint::from(0o600_u16),
        )
    };
    if fd < 0 {
        return Err(io::Error::last_os_error());
    }
    // SAFETY: `openat` just returned this descriptor; nothing else owns it.
    Ok(unsafe { OwnedFd::from_raw_fd(fd) })
}

fn metadata(fd: &OwnedFd) -> io::Result<std::fs::Metadata> {
    let file = File::from(fd.try_clone()?);
    file.metadata()
}

/// Whether `mode` grants nothing to the group and other users.
#[expect(
    clippy::verbose_bit_mask,
    reason = "`& 0o077` names the group and other permission bits"
)]
const fn is_private_mode(mode: u32) -> bool {
    mode & 0o077 == 0
}

fn denied(what: String) -> io::Error {
    io::Error::new(io::ErrorKind::PermissionDenied, what)
}

/// Whether a directory above an endpoint directory is safe: owned by root
/// (or by this user, when this process is not root), and nobody else can
/// rename or replace its entries.
fn is_safe_ancestor(meta: &std::fs::Metadata) -> bool {
    const STICKY: u32 = 0o1000;
    let me = euid();
    let owner = meta.uid() == 0 || (me != 0 && meta.uid() == me);
    let mode = meta.mode();
    let sticky = mode & STICKY != 0;
    // `wheel` and `daemon`: system groups, no user is a member.
    let group = mode & 0o020 == 0 || sticky || meta.gid() <= 1;
    let other = mode & 0o002 == 0 || sticky;
    meta.is_dir() && owner && group && other
}

/// Refuse `path` when a directory above it is not safe
/// ([`is_safe_ancestor`]): whoever can rename one could redirect a bind
/// made through the path.
#[cfg_attr(
    all(any(target_os = "linux", target_os = "android"), not(test)),
    expect(dead_code, reason = "Linux binds through the staging descriptor")
)]
fn check_ancestors(path: &Path) -> io::Result<()> {
    let real = std::fs::canonicalize(path)?;
    for ancestor in real.ancestors().skip(1) {
        if !is_safe_ancestor(&std::fs::symlink_metadata(ancestor)?) {
            return Err(denied(format!(
                "{} lies under {}, which users other than root can rename entries of",
                path.display(),
                ancestor.display()
            )));
        }
    }
    Ok(())
}

/// A directory holding endpoint files, checked once and then used only
/// through its descriptor.
#[derive(Debug)]
pub(in crate::local_endpoint) struct EndpointDir {
    fd: OwnedFd,
    path: PathBuf,
}

impl EndpointDir {
    /// A per-user private directory: a real directory (not a symlink) of
    /// this user that nobody else can enter.
    pub(super) fn open_private(path: &Path) -> io::Result<Self> {
        let fd = open_at(
            None,
            &cstring(path.as_os_str().as_bytes())?,
            libc::O_RDONLY | libc::O_DIRECTORY | libc::O_NOFOLLOW,
        )?;
        let meta = metadata(&fd)?;
        if !(meta.is_dir() && meta.uid() == euid() && is_private_mode(meta.mode())) {
            return Err(denied(format!(
                "{} is not a private directory of this user",
                path.display()
            )));
        }
        Ok(Self {
            fd,
            path: path.to_owned(),
        })
    }

    /// A system endpoint directory. `path` may be a symlink (`/var/run`
    /// is one on macOS); the directory it names must be owned by root
    /// (or by this user, when this process is not root) and writable by
    /// its owner only, so no other account can plant, replace or remove
    /// the endpoint's files.
    pub(super) fn open_system(path: &Path) -> io::Result<Self> {
        let fd = open_at(
            None,
            &cstring(path.as_os_str().as_bytes())?,
            libc::O_RDONLY | libc::O_DIRECTORY,
        )?;
        Self::checked_system(fd, path.to_owned())
    }

    /// The system endpoint directory `parent/leaf`, created `0755` when
    /// missing. Used where the usual system directory is itself writable
    /// by a group (`/var/run` on macOS is `root:daemon 0775`): the
    /// subdirectory is root's alone even if its parent is not.
    pub(super) fn open_or_create_system(parent: &Path, leaf: &str) -> io::Result<Self> {
        let parent_fd = open_at(
            None,
            &cstring(parent.as_os_str().as_bytes())?,
            libc::O_RDONLY | libc::O_DIRECTORY,
        )?;
        let leaf_c = cstring(leaf.as_bytes())?;
        // SAFETY: `leaf_c` is NUL-terminated; the descriptor is live.
        let created = unsafe { libc::mkdirat(parent_fd.as_raw_fd(), leaf_c.as_ptr(), 0o755) };
        let fd = open_at(
            Some(&parent_fd),
            &leaf_c,
            libc::O_RDONLY | libc::O_DIRECTORY | libc::O_NOFOLLOW,
        )?;
        if created == 0 {
            // The umask may have taken the bits clients need to reach
            // the socket.
            File::from(fd.try_clone()?).set_permissions(std::fs::Permissions::from_mode(0o755))?;
        }
        Self::checked_system(fd, parent.join(leaf))
    }

    fn checked_system(fd: OwnedFd, path: PathBuf) -> io::Result<Self> {
        let meta = metadata(&fd)?;
        let me = euid();
        let trusted_owner = meta.uid() == 0 || (me != 0 && meta.uid() == me);
        if meta.is_dir() && trusted_owner && meta.mode() & 0o022 == 0 {
            #[cfg(not(any(target_os = "linux", target_os = "android")))]
            check_ancestors(&path)?;
            Ok(Self { fd, path })
        } else {
            Err(denied(format!(
                "{} must be a directory owned by root{} and writable by its owner only",
                path.display(),
                if me == 0 { "" } else { " or this user" }
            )))
        }
    }

    /// Path of the entry `name`, for clients and for logs.
    pub(super) fn join(&self, name: &str) -> PathBuf {
        self.path.join(name)
    }

    /// Identity of the entry `name`, without following a symlink
    /// (`fstatat` on the directory's descriptor).
    pub(super) fn file_id(&self, name: &str) -> Option<FileId> {
        let name = cstring(name.as_bytes()).ok()?;
        // SAFETY: `stat` is plain old data, valid when zeroed.
        let mut stat: libc::stat = unsafe { std::mem::zeroed() };
        // SAFETY: `name` is NUL-terminated; the descriptor is live; `stat`
        // is a valid out-pointer.
        let rc = unsafe {
            libc::fstatat(
                self.fd.as_raw_fd(),
                name.as_ptr(),
                &raw mut stat,
                libc::AT_SYMLINK_NOFOLLOW,
            )
        };
        (rc == 0).then(|| FileId::from(&stat))
    }

    /// Open (or create, `0600`) the lock file `name`. It must be a
    /// regular file of this user with a single link: a symlink is
    /// refused by `O_NOFOLLOW`, and a planted hard link to some other
    /// file must never get its mode changed.
    pub(super) fn open_lock(&self, name: &str) -> io::Result<File> {
        let fd = open_at(
            Some(&self.fd),
            &cstring(name.as_bytes())?,
            libc::O_RDWR | libc::O_CREAT | libc::O_NOFOLLOW | libc::O_NONBLOCK,
        )?;
        let file = File::from(fd);
        let meta = file.metadata()?;
        if meta.is_file() && meta.nlink() == 1 && meta.uid() == euid() {
            Ok(file)
        } else {
            Err(denied(format!(
                "{} is not a single-link regular file of this user",
                self.join(name).display()
            )))
        }
    }

    /// Bind a listening socket at `name` with `mode` and, when given,
    /// group `gid`. Whatever held the name before is replaced.
    pub(super) fn bind(
        &self,
        name: &str,
        mode: libc::mode_t,
        gid: Option<u32>,
    ) -> io::Result<(UnixListener, FileId)> {
        let staging = Staging::create(self)?;
        let bound = staging.bind(mode, gid);
        let finished = bound.and_then(|listener| {
            let target = cstring(name.as_bytes())?;
            // SAFETY: both names are NUL-terminated; both descriptors
            // are live directories.
            check(unsafe {
                libc::renameat(
                    staging.fd.as_raw_fd(),
                    STAGED.as_ptr(),
                    self.fd.as_raw_fd(),
                    target.as_ptr(),
                )
            })?;
            let id = self.file_id(name).ok_or_else(|| {
                io::Error::other("the socket vanished after it was moved in place")
            })?;
            Ok((listener, id))
        });
        staging.remove(self);
        finished
    }

    /// Remove the entry `name` if it is still the file `id`.
    pub(super) fn remove_if(&self, name: &str, id: FileId) -> io::Result<()> {
        if self.file_id(name) != Some(id) {
            return Ok(());
        }
        let name = cstring(name.as_bytes())?;
        // SAFETY: `name` is NUL-terminated; the descriptor is live.
        check(unsafe { libc::unlinkat(self.fd.as_raw_fd(), name.as_ptr(), 0) })
    }

    /// Remove the entry `name` whatever it is (file, symlink or a
    /// directory holding at most a staged socket).
    fn remove_stale(&self, name: &CStr) -> io::Result<()> {
        // SAFETY: `name` is NUL-terminated; the descriptor is live.
        if unsafe { libc::unlinkat(self.fd.as_raw_fd(), name.as_ptr(), 0) } == 0 {
            return Ok(());
        }
        let err = io::Error::last_os_error();
        match err.raw_os_error() {
            Some(libc::ENOENT) => return Ok(()),
            // A directory: Linux says `EISDIR`, macOS `EPERM`.
            Some(libc::EISDIR | libc::EPERM) => {}
            _ => return Err(err),
        }
        let stale = open_at(
            Some(&self.fd),
            name,
            libc::O_RDONLY | libc::O_DIRECTORY | libc::O_NOFOLLOW,
        )?;
        // SAFETY: `STAGED` is NUL-terminated; the descriptor is live.
        let _ = unsafe { libc::unlinkat(stale.as_raw_fd(), STAGED.as_ptr(), 0) };
        // SAFETY: as above.
        check(unsafe { libc::unlinkat(self.fd.as_raw_fd(), name.as_ptr(), libc::AT_REMOVEDIR) })
    }
}

/// A private directory inside the endpoint directory where a socket is
/// bound and prepared before it is moved to its public name.
struct Staging {
    fd: OwnedFd,
    name: CString,
    path: PathBuf,
}

impl Staging {
    fn create(dir: &EndpointDir) -> io::Result<Self> {
        // Never a valid endpoint name (those cannot start with `.`).
        let leaf = format!(
            ".istmo-bind-{}-{}",
            std::process::id(),
            STAGING_COUNTER.fetch_add(1, Ordering::Relaxed)
        );
        let name = cstring(leaf.as_bytes())?;
        // A leftover of a crashed process that had the same pid.
        dir.remove_stale(&name)?;
        // SAFETY: `name` is NUL-terminated; the descriptor is live.
        check(unsafe { libc::mkdirat(dir.fd.as_raw_fd(), name.as_ptr(), 0o700) })?;
        let fd = open_at(
            Some(&dir.fd),
            &name,
            libc::O_RDONLY | libc::O_DIRECTORY | libc::O_NOFOLLOW,
        )?;
        let meta = metadata(&fd)?;
        if !(meta.is_dir() && meta.uid() == euid() && is_private_mode(meta.mode())) {
            return Err(denied(format!(
                "{} is not the private staging directory just created",
                dir.join(&leaf).display()
            )));
        }
        Ok(Self {
            fd,
            name,
            path: dir.join(&leaf),
        })
    }

    /// Bind in the staging directory, then set the socket's group and
    /// mode there: nobody else can enter it, so the name `s` is the
    /// socket just bound. A bind that went elsewhere (the path was
    /// swapped under us) makes the `*at` calls fail instead.
    fn bind(&self, mode: libc::mode_t, gid: Option<u32>) -> io::Result<UnixListener> {
        let listener = UnixListener::bind(self.bind_path())?;
        // SAFETY: the descriptor is owned by `listener`.
        check(unsafe { libc::listen(listener.as_raw_fd(), BACKLOG) })?;
        listener.set_nonblocking(true)?;
        if let Some(gid) = gid {
            // SAFETY: `STAGED` is NUL-terminated; `uid_t::MAX` (-1) keeps
            // the owner.
            check(unsafe {
                libc::fchownat(
                    self.fd.as_raw_fd(),
                    STAGED.as_ptr(),
                    libc::uid_t::MAX,
                    gid,
                    libc::AT_SYMLINK_NOFOLLOW,
                )
            })?;
        }
        // SAFETY: as above. Following is harmless here: only this
        // process can create entries in the staging directory.
        check(unsafe { libc::fchmodat(self.fd.as_raw_fd(), STAGED.as_ptr(), mode, 0) })?;
        Ok(listener)
    }

    /// Path to bind the socket at: through the staging directory's
    /// descriptor where `/proc` offers one, so no directory above can be
    /// swapped in between; else its path (whose ancestors were checked).
    fn bind_path(&self) -> PathBuf {
        #[cfg(any(target_os = "linux", target_os = "android"))]
        {
            let via_fd = PathBuf::from(format!("/proc/self/fd/{}", self.fd.as_raw_fd()));
            // `/proc` may be missing in a minimal sandbox.
            if via_fd.is_dir() {
                return via_fd.join("s");
            }
        }
        self.path.join("s")
    }

    fn remove(self, dir: &EndpointDir) {
        if let Err(err) = dir.remove_stale(&self.name) {
            tracing::debug!(target: "istmo.endpoint", %err, "removing the staging directory");
        }
    }
}

#[cfg(test)]
mod tests {
    use std::fs::{self, DirBuilder};
    use std::os::unix::fs::DirBuilderExt;

    use super::*;

    #[test]
    fn ancestors_others_can_rename_entries_of_are_refused() {
        if euid() == 0 {
            // Root's own directories are trusted whatever their mode.
            return;
        }
        let top = std::env::temp_dir().join(format!("istmo-test-ancestors-{}", std::process::id()));
        drop(fs::remove_dir_all(&top));
        let inner = top.join("run");
        DirBuilder::new()
            .mode(0o700)
            .recursive(true)
            .create(&inner)
            .unwrap();
        // The temp dir is sticky, `/` is root's: fine.
        check_ancestors(&inner).unwrap();
        fs::set_permissions(&top, fs::Permissions::from_mode(0o777)).unwrap();
        assert!(
            check_ancestors(&inner).is_err(),
            "world-writable, not sticky"
        );
        fs::set_permissions(&top, fs::Permissions::from_mode(0o1777)).unwrap();
        check_ancestors(&inner).unwrap();
        drop(fs::remove_dir_all(&top));
    }

    #[cfg(any(target_os = "linux", target_os = "android"))]
    #[test]
    fn sockets_are_bound_through_the_staging_descriptor() {
        let top = std::env::temp_dir().join(format!("istmo-test-bindfd-{}", std::process::id()));
        drop(fs::remove_dir_all(&top));
        DirBuilder::new().mode(0o700).create(&top).unwrap();
        let dir = EndpointDir::open_private(&top).unwrap();
        let staging = Staging::create(&dir).unwrap();
        let path = staging.bind_path();
        assert!(path.starts_with("/proc/self/fd/"), "{}", path.display());
        let listener = staging.bind(0o600, None).unwrap();
        assert!(staging.path.join("s").exists());
        drop(listener);
        staging.remove(&dir);
        drop(fs::remove_dir_all(&top));
    }
}
