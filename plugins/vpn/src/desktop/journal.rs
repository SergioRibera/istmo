//! A small file recording system changes before they are made, so a
//! process that dies before undoing them can undo them on its next start.

use std::fs;
use std::io::{self, Write};
use std::path::{Path, PathBuf};

/// Directory under [`istmo_core::path::state_dir`] holding journals.
const STATE_SUBDIR: &str = "istmo-vpn";

/// Where a [`LinkSetup`](super::LinkSetup) or [`SystemDns`](super::SystemDns)
/// records what it changed.
///
/// The file is rewritten atomically (temporary file and rename) before
/// every change and removed once everything is undone. Keep one journal
/// per component and tunnel: two live setups must not share a file.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct Journal {
    path: PathBuf,
}

impl Journal {
    /// A journal at `path`.
    #[must_use]
    pub fn at(path: impl Into<PathBuf>) -> Self {
        Self { path: path.into() }
    }

    /// `<state dir>/istmo-vpn/<name>.journal`, in the app's
    /// [`istmo_core::path::state_dir`] (for a system service, the state
    /// directory its unit or installer points `XDG_STATE_HOME` /
    /// `%LOCALAPPDATA%` at).
    #[must_use]
    pub fn in_state_dir(name: &str) -> Self {
        Self::at(
            istmo_core::path::state_dir()
                .join(STATE_SUBDIR)
                .join(format!("{name}.journal")),
        )
    }

    /// The journal file.
    #[must_use]
    pub fn path(&self) -> &Path {
        &self.path
    }

    /// The journal's contents, `None` when there is no journal.
    pub(crate) fn read(&self) -> io::Result<Option<String>> {
        match fs::read_to_string(&self.path) {
            Ok(text) => Ok(Some(text)),
            Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(None),
            Err(error) => Err(error),
        }
    }

    /// Replaces the journal with `contents`, durably: written to a
    /// sibling temporary file, synced, then renamed over the journal.
    pub(crate) fn write(&self, contents: &str) -> io::Result<()> {
        let dir = self.path.parent().unwrap_or_else(|| Path::new("."));
        create_private_dir(dir)?;
        let mut tmp_name = self.path.file_name().unwrap_or_default().to_owned();
        tmp_name.push(".tmp");
        let tmp = dir.join(tmp_name);
        {
            let mut file = private_file(&tmp)?;
            file.write_all(contents.as_bytes())?;
            file.sync_all()?;
        }
        fs::rename(&tmp, &self.path)
    }

    /// Removes the journal; a missing one is not an error.
    pub(crate) fn remove(&self) -> io::Result<()> {
        match fs::remove_file(&self.path) {
            Err(error) if error.kind() != io::ErrorKind::NotFound => Err(error),
            _ => Ok(()),
        }
    }

    /// A sibling file for data that belongs to this journal (a backup).
    #[cfg(unix)]
    pub(crate) fn sibling(&self, suffix: &str) -> PathBuf {
        let mut name = self.path.file_name().unwrap_or_default().to_owned();
        name.push(suffix);
        self.path.with_file_name(name)
    }
}

#[cfg(unix)]
fn create_private_dir(dir: &Path) -> io::Result<()> {
    use std::os::unix::fs::DirBuilderExt;
    fs::DirBuilder::new()
        .recursive(true)
        .mode(0o700)
        .create(dir)
}

#[cfg(not(unix))]
fn create_private_dir(dir: &Path) -> io::Result<()> {
    fs::create_dir_all(dir)
}

#[cfg(unix)]
fn private_file(path: &Path) -> io::Result<fs::File> {
    use std::os::unix::fs::OpenOptionsExt;
    fs::OpenOptions::new()
        .write(true)
        .create(true)
        .truncate(true)
        .mode(0o600)
        .open(path)
}

#[cfg(not(unix))]
fn private_file(path: &Path) -> io::Result<fs::File> {
    fs::OpenOptions::new()
        .write(true)
        .create(true)
        .truncate(true)
        .open(path)
}

/// Line-oriented journal text: a header line naming the format, then one
/// `key value` entry per line. Values never contain newlines.
pub(crate) struct Entries<'a> {
    lines: std::str::Lines<'a>,
}

impl<'a> Entries<'a> {
    /// Entries of `text` if its first line is `header`.
    pub(crate) fn parse(text: &'a str, header: &str) -> Option<Self> {
        let mut lines = text.lines();
        (lines.next()? == header).then_some(Self { lines })
    }
}

impl<'a> Iterator for Entries<'a> {
    type Item = (&'a str, &'a str);

    fn next(&mut self) -> Option<Self::Item> {
        loop {
            let line = self.lines.next()?.trim_end();
            if line.is_empty() {
                continue;
            }
            return Some(line.split_once(' ').unwrap_or((line, "")));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn writes_atomically_and_removes() {
        let dir = std::env::temp_dir().join(format!("istmo-vpn-journal-{}", std::process::id()));
        let journal = Journal::at(dir.join("nested").join("link.journal"));
        assert_eq!(journal.read().unwrap(), None);
        journal.write("v1\naddress 10.0.0.1/32\n").unwrap();
        journal.write("v1\nroute 10.0.0.0/8\n").unwrap();
        assert_eq!(
            journal.read().unwrap().as_deref(),
            Some("v1\nroute 10.0.0.0/8\n")
        );
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = fs::metadata(journal.path()).unwrap().permissions().mode();
            assert_eq!(mode & 0o777, 0o600);
        }
        #[cfg(unix)]
        assert!(journal.sibling(".bak").ends_with("link.journal.bak"));
        journal.remove().unwrap();
        journal.remove().unwrap();
        assert_eq!(journal.read().unwrap(), None);
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn parses_entries() {
        let entries: Vec<_> = Entries::parse("v1\na 1\n\nb two words\nc\n", "v1")
            .unwrap()
            .collect();
        assert_eq!(entries, vec![("a", "1"), ("b", "two words"), ("c", "")]);
        assert!(Entries::parse("v2\n", "v1").is_none());
    }
}
