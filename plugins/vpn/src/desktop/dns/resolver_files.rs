//! macOS split DNS through `/etc/resolver/<domain>` files (resolver(5)):
//! the system resolver sends names under `<domain>` to the `nameserver`
//! (and `port`) the file lists. Files carry a marker line; only marked
//! files are replaced or removed, so an administrator's own resolver files
//! are never touched.

use std::fmt::Write as _;
use std::fs;
use std::io::{self, Write};
use std::net::SocketAddr;
use std::path::{Path, PathBuf};

const MARKER: &str = "# Added by istmo-vpn";

/// The resolver file for `resolver`, written for `interface`.
pub(crate) fn render(interface: &str, resolver: SocketAddr) -> String {
    let mut text = format!(
        "{MARKER} for {interface}; removed when it stops.\nnameserver {}\n",
        resolver.ip()
    );
    if resolver.port() != 53 {
        let _ = writeln!(text, "port {}", resolver.port());
    }
    text
}

/// The resolver file that adds `domains` to the system's search list, for
/// names without a dot; `None` without any.
pub(crate) fn render_search(interface: &str, domains: &[String]) -> Option<String> {
    (!domains.is_empty()).then(|| {
        format!(
            "{MARKER} for {interface}; removed when it stops.\nsearch {}\n",
            domains.join(" ")
        )
    })
}

/// The name of the search file: no domain anybody resolves.
pub(crate) fn search_name(interface: &str) -> String {
    format!("search.{interface}")
}

/// Whether the file at `path` is one of ours (or missing).
pub(crate) fn ours_or_missing(path: &Path) -> io::Result<bool> {
    match fs::read_to_string(path) {
        Ok(text) => Ok(text.starts_with(MARKER)),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(true),
        // A binary or unreadable file is not ours.
        Err(error) if error.kind() == io::ErrorKind::InvalidData => Ok(false),
        Err(error) => Err(error),
    }
}

/// Whether the file at `path` exists and is one of ours.
pub(crate) fn is_ours(path: &Path) -> bool {
    fs::read_to_string(path).is_ok_and(|text| text.starts_with(MARKER))
}

/// `<dir>/<domain>`.
pub(crate) fn path(dir: &Path, domain: &str) -> PathBuf {
    dir.join(domain)
}

/// Writes the file for `domain` in `dir`, refusing to replace a file that
/// is not ours.
pub(crate) fn write(dir: &Path, domain: &str, contents: &str) -> io::Result<PathBuf> {
    let path = path(dir, domain);
    if !ours_or_missing(&path)? {
        return Err(io::Error::new(
            io::ErrorKind::AlreadyExists,
            format!("{} exists and was not written by istmo-vpn", path.display()),
        ));
    }
    fs::create_dir_all(dir)?;
    let tmp = dir.join(format!(".{domain}.istmo-vpn.tmp"));
    {
        let mut file = fs::File::create(&tmp)?;
        file.write_all(contents.as_bytes())?;
        file.sync_all()?;
    }
    fs::rename(&tmp, &path)?;
    Ok(path)
}

/// Removes `path` if it is ours.
pub(crate) fn remove(path: &Path) -> io::Result<()> {
    match fs::read_to_string(path) {
        Ok(text) if text.starts_with(MARKER) => fs::remove_file(path),
        Ok(_) => {
            tracing::warn!(path = %path.display(), "resolver file replaced meanwhile; leaving it");
            Ok(())
        }
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(()),
        Err(error) => Err(error),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_search_file_names_the_domains_and_no_server() {
        assert_eq!(render_search("utun4", &[]), None);
        let text = render_search("utun4", &["acme.internal".into(), "b.example".into()]).unwrap();
        assert!(text.starts_with(MARKER));
        assert!(text.ends_with("\nsearch acme.internal b.example\n"));
        assert!(!text.contains("nameserver"));
        assert_eq!(search_name("utun4"), "search.utun4");
    }

    #[test]
    fn writes_replaces_and_removes_only_its_own_files() {
        let dir = std::env::temp_dir().join(format!("istmo-vpn-resolver-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        let text = render("utun4", "100.100.100.100:5353".parse().unwrap());
        assert!(text.contains("nameserver 100.100.100.100\nport 5353\n"));
        assert!(!render("utun4", "100.100.100.100:53".parse().unwrap()).contains("port"));

        let path = write(&dir, "acme.internal", &text).unwrap();
        assert!(is_ours(&path));
        assert_eq!(fs::read_to_string(&path).unwrap(), text);
        write(&dir, "acme.internal", &text).unwrap();
        remove(&path).unwrap();
        assert!(!path.exists());

        fs::write(dir.join("corp.example"), "nameserver 10.0.0.1\n").unwrap();
        assert!(write(&dir, "corp.example", &text).is_err());
        remove(&dir.join("corp.example")).unwrap();
        assert!(dir.join("corp.example").exists());
        fs::remove_dir_all(&dir).unwrap();
    }
}
