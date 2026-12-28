//! Where the files an action returns to the command line go.

use std::fs::{self, File, OpenOptions};
use std::io::{self, Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};
use std::time::Duration;

use crate::ActionFile;

const LONGEST_NAME: usize = 120;
const MOST_BYTES: u64 = 1 << 30;
const KEPT: Duration = Duration::from_secs(7 * 24 * 60 * 60);

/// The folder used when the caller names none. What is there is removed
/// after a week.
pub(crate) fn default_folder() -> PathBuf {
    istmo_core::path::cache_dir().join("app-actions")
}

pub(crate) fn remove_old(folder: &Path) {
    for entry in fs::read_dir(folder).into_iter().flatten().flatten() {
        let old = entry.metadata().is_ok_and(|entry| {
            let age = entry.modified().ok().and_then(|time| time.elapsed().ok());
            entry.is_file() && age.is_some_and(|age| age > KEPT)
        });
        if old && let Err(error) = fs::remove_file(entry.path()) {
            tracing::debug!(%error, "an old file of an action stays");
        }
    }
}

/// Saves `files` in `folder`, never over another one.
pub(crate) fn save(files: Vec<ActionFile>, folder: &Path) -> io::Result<Vec<PathBuf>> {
    fs::create_dir_all(folder)?;
    files
        .into_iter()
        .map(|file| {
            let (path, mut target) = free_place(folder, &plain(file.name()))?;
            let mut source = file.into_file();
            source.seek(SeekFrom::Start(0))?;
            let copied = io::copy(&mut source.take(MOST_BYTES + 1), &mut target)?;
            if copied > MOST_BYTES {
                fs::remove_file(&path)?;
                return Err(io::Error::from(io::ErrorKind::FileTooLarge));
            }
            Ok(path)
        })
        .collect()
}

fn free_place(folder: &Path, name: &str) -> io::Result<(PathBuf, File)> {
    let (stem, extension) = match name.rsplit_once('.') {
        Some((stem, extension)) if !stem.is_empty() => (stem, format!(".{extension}")),
        _ => (name, String::new()),
    };
    let names = std::iter::once(name.to_owned())
        .chain((2..1000).map(|number| format!("{stem} ({number}){extension}")));
    for name in names {
        let path = folder.join(name);
        match OpenOptions::new().write(true).create_new(true).open(&path) {
            Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {}
            opened => return Ok((path, opened?)),
        }
    }
    Err(io::Error::from(io::ErrorKind::AlreadyExists))
}

/// The name without what makes it a path, hides the file or misleads who
/// reads it.
fn plain(name: &str) -> String {
    let kept: String = name
        .chars()
        .map(|c| match c {
            '/' | '\\' | ':' | '*' | '?' | '"' | '<' | '>' | '|' => '-',
            other => other,
        })
        .filter(|c| !c.is_control() && !matches!(c, '\u{200B}'..='\u{200F}' | '\u{202A}'..='\u{202E}' | '\u{2060}'..='\u{206F}' | '\u{FEFF}'))
        .take(LONGEST_NAME)
        .collect();
    let kept = kept.trim_matches(|c: char| c == '.' || c.is_whitespace());
    if kept.is_empty() {
        "file".to_owned()
    } else {
        kept.to_owned()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_returned_name_is_never_a_path() {
        assert_eq!(plain("../../etc/passwd"), "-..-etc-passwd");
        assert_eq!(plain(".bashrc"), "bashrc");
        assert_eq!(plain("a\u{202E}gpj.exe"), "agpj.exe");
        assert_eq!(plain("..."), "file");
    }

    #[test]
    fn a_file_is_never_written_over_another() {
        let folder = tempfile::tempdir().unwrap();
        let file = || {
            let path = folder.path().join("source");
            fs::write(&path, "text").unwrap();
            ActionFile::new("note.txt", "text/plain", File::open(path).unwrap())
        };
        let paths = save(vec![file(), file()], folder.path()).unwrap();
        assert_eq!(paths[0].file_name().unwrap(), "note.txt");
        assert_eq!(paths[1].file_name().unwrap(), "note (2).txt");
        assert_eq!(fs::read_to_string(&paths[1]).unwrap(), "text");
    }
}
