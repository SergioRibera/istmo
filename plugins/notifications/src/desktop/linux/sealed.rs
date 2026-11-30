//! Sealed memfd copies of files, for the notification portal's v2
//! `("file-descriptor", h)` icons and sounds.
//!
//! The portal accepts only fds it can seal-check: created by
//! `memfd_create(MFD_ALLOW_SEALING)` and sealed against writes and size
//! changes, so the content it validated is the content it shows. The
//! file is copied in the kernel (`copy_file_range` / `sendfile` through
//! `std::io::copy`), never through a buffer of this process.

use std::fs::File;
use std::io::{self, Read, Seek};
use std::os::fd::OwnedFd;
use std::path::Path;

use rustix::fs::{MemfdFlags, SealFlags};

/// Seals every sealed copy carries: no write, no shrink, no grow.
///
/// Not `F_SEAL_SEAL`: xdg-desktop-portal (1.20.4 checked) always calls
/// `F_ADD_SEALS` with these three, which fails with `EPERM` once
/// `F_SEAL_SEAL` is set ("The file descriptor needs to be sealable").
/// Seals can never be removed, so leaving more addable weakens nothing
/// the portal relies on.
pub(super) const SEALS: SealFlags = SealFlags::WRITE
    .union(SealFlags::SHRINK)
    .union(SealFlags::GROW);

/// A read-only, sealed memfd holding a copy of a file.
#[derive(Debug)]
pub(super) struct SealedCopy(OwnedFd);

impl SealedCopy {
    /// Copies `path` into a fresh close-on-exec memfd named `name`, seals
    /// it and rewinds it.
    ///
    /// # Errors
    /// The file cannot be opened or read, holds more than `cap` bytes
    /// (`FileTooLarge`), or `memfd_create` / sealing failed.
    pub(super) fn of_file(name: &str, path: &Path, cap: u64) -> io::Result<Self> {
        let source = File::open(path)?;
        if source.metadata()?.len() > cap {
            return Err(io::ErrorKind::FileTooLarge.into());
        }
        let fd = rustix::fs::memfd_create(name, MemfdFlags::CLOEXEC | MemfdFlags::ALLOW_SEALING)?;
        let mut memfd = File::from(fd);
        // One byte past the cap tells a file that grew since `metadata`.
        let copied = io::copy(&mut source.take(cap.saturating_add(1)), &mut memfd)?;
        if copied > cap {
            return Err(io::ErrorKind::FileTooLarge.into());
        }
        rustix::fs::fcntl_add_seals(&memfd, SEALS)?;
        // The fd travels with its offset: a reader using `read` (not
        // `mmap` / `pread`) starts at the first byte.
        memfd.rewind()?;
        Ok(Self(memfd.into()))
    }
}

impl From<SealedCopy> for OwnedFd {
    fn from(copy: SealedCopy) -> Self {
        copy.0
    }
}

#[cfg(test)]
mod tests {
    use std::os::unix::fs::FileExt;

    use super::*;

    fn scratch(name: &str, bytes: &[u8]) -> std::path::PathBuf {
        let path =
            std::env::temp_dir().join(format!("istmo-notif-sealed-{}-{name}", std::process::id()));
        std::fs::write(&path, bytes).unwrap();
        path
    }

    #[test]
    fn copy_is_sealed_rewound_and_complete() {
        let path = scratch("ok", b"\x89PNG\r\n\x1a\nrest");
        let fd = OwnedFd::from(SealedCopy::of_file("t", &path, 1024).unwrap());
        let _gone = std::fs::remove_file(&path);
        let seals = rustix::fs::fcntl_get_seals(&fd).unwrap();
        assert!(seals.contains(SEALS));
        // The portal adds the same seals itself: that must still work.
        assert!(!seals.contains(SealFlags::SEAL));
        rustix::fs::fcntl_add_seals(&fd, SEALS).unwrap();
        let mut file = File::from(fd);
        assert_eq!(file.stream_position().unwrap(), 0);
        let mut bytes = Vec::new();
        file.read_to_end(&mut bytes).unwrap();
        assert_eq!(bytes, b"\x89PNG\r\n\x1a\nrest");
        assert!(file.write_at(b"x", 0).is_err(), "write after F_SEAL_WRITE");
    }

    #[test]
    fn copy_refuses_files_above_the_cap() {
        let path = scratch("big", &[0; 9]);
        let err = SealedCopy::of_file("t", &path, 8).unwrap_err();
        let _gone = std::fs::remove_file(&path);
        assert_eq!(err.kind(), io::ErrorKind::FileTooLarge);
        let missing = SealedCopy::of_file("t", Path::new("/nonexistent/istmo"), 8).unwrap_err();
        assert_eq!(missing.kind(), io::ErrorKind::NotFound);
    }
}
