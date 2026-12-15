//! Watching `/etc/resolv.conf` (and the file it links to) with inotify:
//! whoever rewrites it (a DHCP client, `NetworkManager`, resolvconf) may
//! have dropped the routing.

use std::ffi::{CString, OsStr};
use std::fs::File;
use std::io::{self, Read};
use std::os::fd::{AsRawFd, FromRawFd, OwnedFd};
use std::os::unix::ffi::OsStrExt;
use std::path::{Path, PathBuf};

use async_io::Async;

/// Directory changes that replace or rewrite a file in it.
const MASK: u32 = libc::IN_CLOSE_WRITE
    | libc::IN_MOVED_TO
    | libc::IN_MOVED_FROM
    | libc::IN_CREATE
    | libc::IN_DELETE;
/// `sizeof(struct inotify_event)` without the name.
const EVENT_HEADER: usize = 16;

/// The files to watch for `file`: itself and, when it is a symlink, its
/// target (resolved once, relative targets against the link's directory).
pub(crate) fn watched_files(file: &Path) -> Vec<PathBuf> {
    let mut files = vec![file.to_owned()];
    if let Ok(target) = std::fs::read_link(file) {
        // `join` keeps an absolute target as it is.
        files.push(match file.parent() {
            Some(dir) => dir.join(target),
            None => target,
        });
    }
    files
}

/// `(watch descriptor, name)` of every event in `buf`.
pub(crate) fn events(buf: &[u8]) -> Vec<(i32, Vec<u8>)> {
    let mut out = Vec::new();
    let mut offset = 0;
    while let Some(header) = buf.get(offset..offset + EVENT_HEADER) {
        let wd = i32::from_ne_bytes([header[0], header[1], header[2], header[3]]);
        let len = u32::from_ne_bytes([header[12], header[13], header[14], header[15]]);
        let len = usize::try_from(len).unwrap_or(0);
        let name = buf
            .get(offset + EVENT_HEADER..offset + EVENT_HEADER + len)
            .unwrap_or(&[]);
        let end = name.iter().position(|&b| b == 0).unwrap_or(name.len());
        out.push((wd, name[..end].to_vec()));
        offset += EVENT_HEADER + len;
    }
    out
}

pub(crate) struct Watcher {
    fd: Async<File>,
    /// `(watch descriptor, file name)` per watched directory.
    names: Vec<(i32, Vec<u8>)>,
    buf: Vec<u8>,
}

impl Watcher {
    pub(crate) fn new(files: &[PathBuf]) -> io::Result<Self> {
        // SAFETY: plain inotify instance creation; the result is checked.
        let raw = unsafe { libc::inotify_init1(libc::IN_NONBLOCK | libc::IN_CLOEXEC) };
        if raw < 0 {
            return Err(io::Error::last_os_error());
        }
        // SAFETY: `raw` was just returned and is owned by nobody else.
        let fd = unsafe { OwnedFd::from_raw_fd(raw) };
        let mut names = Vec::new();
        for file in files {
            let (Some(dir), Some(name)) = (file.parent(), file.file_name()) else {
                continue;
            };
            let dir = if dir.as_os_str().is_empty() {
                Path::new(".")
            } else {
                dir
            };
            let c_dir = CString::new(dir.as_os_str().as_bytes())
                .map_err(|_| io::Error::new(io::ErrorKind::InvalidInput, "NUL in path"))?;
            // SAFETY: `fd` is an inotify instance and `c_dir` a valid path.
            let wd = unsafe { libc::inotify_add_watch(fd.as_raw_fd(), c_dir.as_ptr(), MASK) };
            if wd < 0 {
                return Err(io::Error::last_os_error());
            }
            names.push((wd, OsStr::as_bytes(name).to_vec()));
        }
        Ok(Self {
            fd: Async::new(File::from(fd))?,
            names,
            buf: vec![0; 4096],
        })
    }

    fn concerns(&self, read: usize) -> bool {
        events(&self.buf[..read])
            .iter()
            .any(|(wd, name)| self.names.iter().any(|(w, n)| w == wd && n == name))
    }

    pub(crate) async fn changed(&mut self) -> io::Result<()> {
        loop {
            let buf = &mut self.buf;
            let read = self.fd.read_with(|mut file| file.read(buf)).await?;
            let mut hit = self.concerns(read);
            loop {
                match self.fd.get_ref().read(&mut self.buf) {
                    Ok(read) => hit |= self.concerns(read),
                    Err(error) if error.kind() == io::ErrorKind::WouldBlock => break,
                    Err(error) => return Err(error),
                }
            }
            if hit {
                return Ok(());
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use super::*;

    #[test]
    fn parses_events() {
        let mut buf = Vec::new();
        for (wd, name) in [(1i32, &b"resolv.conf\0\0\0\0\0"[..]), (2, &b""[..])] {
            buf.extend_from_slice(&wd.to_ne_bytes());
            buf.extend_from_slice(&libc::IN_CLOSE_WRITE.to_ne_bytes());
            buf.extend_from_slice(&0u32.to_ne_bytes());
            buf.extend_from_slice(&u32::try_from(name.len()).unwrap().to_ne_bytes());
            buf.extend_from_slice(name);
        }
        assert_eq!(
            events(&buf),
            vec![(1, b"resolv.conf".to_vec()), (2, Vec::new())]
        );
    }

    #[test]
    fn reports_rewrites_of_the_watched_file_only() {
        let dir = std::env::temp_dir().join(format!("istmo-vpn-watch-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("run")).unwrap();
        let target = dir.join("run/stub.conf");
        std::fs::write(&target, "nameserver 127.0.0.53\n").unwrap();
        let file = dir.join("resolv.conf");
        std::os::unix::fs::symlink("run/stub.conf", &file).unwrap();
        let files = watched_files(&file);
        assert_eq!(files.len(), 2);
        let mut watcher = Watcher::new(&files).unwrap();

        // An unrelated file in the same directory is ignored, a rewrite of
        // the link's target is reported.
        std::fs::write(dir.join("other"), "x").unwrap();
        let writer = {
            let dir = dir.clone();
            std::thread::spawn(move || {
                std::thread::sleep(Duration::from_millis(100));
                std::fs::write(dir.join("run/stub.conf"), "nameserver 10.0.0.1\n").unwrap();
            })
        };
        let started = std::time::Instant::now();
        async_io::block_on(watcher.changed()).unwrap();
        assert!(
            started.elapsed() >= Duration::from_millis(80),
            "woke for an unrelated file"
        );
        writer.join().unwrap();
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
