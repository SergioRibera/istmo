//! `std::fs` implementations of the folder-changing methods
//! (`create_file`, `create_folder`, `rename`, `move_to`, `copy_*`,
//! `delete`).
//!
//! Like Android document providers, nothing here replaces an existing
//! entry: a taken name becomes `stem (1).ext`, `stem (2).ext`, ... For
//! creation and copies the claim is atomic (`create_new`, `create_dir`);
//! `std::fs::rename` replaces its target on unix, so a rename or move
//! checks the name first and can still race with another process
//! creating the same name in between.

use std::fs;
use std::io;
use std::path::{Path, PathBuf};

use super::io_error;
use crate::FilePickerError;

/// Free names tried after the requested one, as Android's local storage
/// provider bounds its own search.
const MAX_SUFFIX: u32 = 99;

/// What [`Folder::receive`] does with the source.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Transfer {
    Move,
    Copy,
}

/// A folder on disk that entries are created in or moved / copied into.
#[derive(Debug, Clone, Copy)]
pub(super) struct Folder<'a>(pub(super) &'a Path);

impl Folder<'_> {
    /// Create an empty file named `name` (or a free variant of it).
    pub(super) fn create_file(self, name: &str) -> Result<PathBuf, FilePickerError> {
        self.claim(name, |path| {
            match fs::OpenOptions::new()
                .write(true)
                .create_new(true)
                .open(path)
            {
                Ok(_) => Ok(true),
                Err(e) if e.kind() == io::ErrorKind::AlreadyExists => Ok(false),
                Err(e) => Err(io_error(&e, format_args!("create {}", path.display()))),
            }
        })
    }

    /// Create an empty folder named `name` (or a free variant of it).
    pub(super) fn create_folder(self, name: &str) -> Result<PathBuf, FilePickerError> {
        self.claim(name, |path| match fs::create_dir(path) {
            Ok(()) => Ok(true),
            Err(e) if e.kind() == io::ErrorKind::AlreadyExists => Ok(false),
            Err(e) => Err(io_error(&e, format_args!("mkdir {}", path.display()))),
        })
    }

    /// Move or copy `source` into this folder under `name` (or a free
    /// variant of it); returns where it landed.
    pub(super) fn receive(
        self,
        source: &Path,
        name: &str,
        transfer: Transfer,
    ) -> Result<PathBuf, FilePickerError> {
        if fs::symlink_metadata(source)
            .map_err(|e| io_error(&e, format_args!("stat {}", source.display())))?
            .is_dir()
        {
            self.refuse_descendant_of(source)?;
        }
        self.claim(name, |target| match transfer {
            Transfer::Copy => copy_new(source, target),
            Transfer::Move => move_new(source, target),
        })
    }

    /// Fail when this folder is `dir` or lies inside it: copying or
    /// moving a folder into itself never ends.
    fn refuse_descendant_of(self, dir: &Path) -> Result<(), FilePickerError> {
        let canonical = |path: &Path| {
            fs::canonicalize(path)
                .map_err(|e| io_error(&e, format_args!("resolve {}", path.display())))
        };
        if canonical(self.0)?.starts_with(canonical(dir)?) {
            return Err(FilePickerError::UnsupportedOperation(format!(
                "{} cannot go into itself ({})",
                dir.display(),
                self.0.display()
            )));
        }
        Ok(())
    }

    /// Run `attempt` on `name` and then on its free variants until it
    /// reports the name was free (`Ok(true)`).
    fn claim(
        self,
        name: &str,
        mut attempt: impl FnMut(&Path) -> Result<bool, FilePickerError>,
    ) -> Result<PathBuf, FilePickerError> {
        validate_name(name)?;
        for candidate in FreeNames::new(name) {
            let path = self.0.join(&candidate);
            if attempt(&path)? {
                return Ok(path);
            }
        }
        Err(FilePickerError::Io(format!(
            "no free name for {name} in {}",
            self.0.display()
        )))
    }
}

/// Rename `path` within its folder; returns the new path (unchanged when
/// `name` already is its name).
pub(super) fn rename(path: &Path, name: &str) -> Result<PathBuf, FilePickerError> {
    validate_name(name)?;
    if path.file_name().is_some_and(|current| current == name) {
        return Ok(path.to_path_buf());
    }
    let parent = path.parent().ok_or_else(|| {
        FilePickerError::UnsupportedOperation(format!("{} has no parent folder", path.display()))
    })?;
    Folder(parent).receive(path, name, Transfer::Move)
}

/// Delete a file, or a folder with everything inside it. A symlink is
/// removed, never followed.
pub(super) fn delete(path: &Path) -> Result<(), FilePickerError> {
    let meta = fs::symlink_metadata(path)
        .map_err(|e| io_error(&e, format_args!("stat {}", path.display())))?;
    let res = if meta.is_dir() {
        fs::remove_dir_all(path)
    } else {
        fs::remove_file(path)
    };
    res.map_err(|e| io_error(&e, format_args!("delete {}", path.display())))
}

/// `name` must be one path component, the same rule every backend applies.
pub(super) fn validate_name(name: &str) -> Result<(), FilePickerError> {
    let separator = |c: char| c == '/' || c == '\0' || (cfg!(windows) && c == '\\');
    if name.is_empty() || name == "." || name == ".." || name.contains(separator) {
        return Err(FilePickerError::InvalidName(name.to_owned()));
    }
    Ok(())
}

/// `name`, then `stem (1).ext` up to [`MAX_SUFFIX`].
#[derive(Debug)]
struct FreeNames<'a> {
    name: &'a str,
    stem: &'a str,
    extension: Option<&'a str>,
    next: u32,
}

impl<'a> FreeNames<'a> {
    fn new(name: &'a str) -> Self {
        // A leading dot starts a hidden name, not an extension.
        let (stem, extension) = match name.rfind('.') {
            Some(dot) if dot > 0 => (&name[..dot], Some(&name[dot + 1..])),
            _ => (name, None),
        };
        Self {
            name,
            stem,
            extension,
            next: 0,
        }
    }
}

impl Iterator for FreeNames<'_> {
    type Item = String;

    fn next(&mut self) -> Option<String> {
        let n = self.next;
        if n > MAX_SUFFIX {
            return None;
        }
        self.next += 1;
        Some(match (n, self.extension) {
            (0, _) => self.name.to_owned(),
            (n, Some(ext)) => format!("{} ({n}).{ext}", self.stem),
            (n, None) => format!("{} ({n})", self.stem),
        })
    }
}

/// Copy `source` to the not-yet-existing `target`; `Ok(false)` when
/// `target` is taken. A partial copy is removed again on failure.
fn copy_new(source: &Path, target: &Path) -> Result<bool, FilePickerError> {
    let meta = fs::metadata(source)
        .map_err(|e| io_error(&e, format_args!("stat {}", source.display())))?;
    let created = if meta.is_dir() {
        fs::create_dir(target)
    } else {
        fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(target)
            .map(drop)
    };
    match created {
        Ok(()) => {}
        Err(e) if e.kind() == io::ErrorKind::AlreadyExists => return Ok(false),
        Err(e) => return Err(io_error(&e, format_args!("create {}", target.display()))),
    }
    let filled = if meta.is_dir() {
        copy_children(source, target)
    } else {
        fs::copy(source, target).map(drop)
    };
    filled.map_err(|e| {
        // Best effort: the error below is what the caller needs to see.
        let _ = delete(target);
        io_error(
            &e,
            format_args!("copy {} to {}", source.display(), target.display()),
        )
    })?;
    Ok(true)
}

/// Copy the contents of `source` into the fresh, empty folder `target`.
/// Symlinks to files are copied as files; symlinks to folders are
/// skipped so a link cycle cannot recurse forever.
fn copy_children(source: &Path, target: &Path) -> io::Result<()> {
    for entry in fs::read_dir(source)? {
        let entry = entry?;
        let from = entry.path();
        let to = target.join(entry.file_name());
        let link = entry.file_type()?.is_symlink();
        let Ok(meta) = fs::metadata(&from) else {
            // Dangling link.
            continue;
        };
        if meta.is_dir() {
            if link {
                continue;
            }
            fs::create_dir(&to)?;
            copy_children(&from, &to)?;
        } else {
            fs::copy(&from, &to)?;
        }
    }
    Ok(())
}

/// Move `source` to the not-yet-existing `target`; `Ok(false)` when
/// `target` is taken. Across filesystems it copies and then deletes the
/// source.
fn move_new(source: &Path, target: &Path) -> Result<bool, FilePickerError> {
    if fs::symlink_metadata(target).is_ok() {
        return Ok(false);
    }
    match fs::rename(source, target) {
        Ok(()) => Ok(true),
        Err(e) if e.kind() == io::ErrorKind::CrossesDevices => {
            if !copy_new(source, target)? {
                return Ok(false);
            }
            delete(source)?;
            Ok(true)
        }
        Err(e) => Err(io_error(
            &e,
            format_args!("move {} to {}", source.display(), target.display()),
        )),
    }
}

#[cfg(test)]
mod tests {
    use std::path::{Path, PathBuf};

    use super::{Folder, FreeNames, Transfer, delete, rename, validate_name};
    use crate::FilePickerError;

    fn scratch(tag: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "istmo-file-picker-ops-{tag}-{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("mkdir scratch");
        dir
    }

    fn name(path: &Path) -> &str {
        path.file_name()
            .and_then(|n| n.to_str())
            .expect("utf-8 name")
    }

    #[test]
    fn free_names_keep_the_extension() {
        let names: Vec<_> = FreeNames::new("notes.txt").take(3).collect();
        assert_eq!(names, ["notes.txt", "notes (1).txt", "notes (2).txt"]);
        let names: Vec<_> = FreeNames::new(".hidden").take(2).collect();
        assert_eq!(names, [".hidden", ".hidden (1)"]);
        assert_eq!(
            FreeNames::new("a.tar.gz").nth(1).as_deref(),
            Some("a.tar (1).gz")
        );
        assert_eq!(FreeNames::new("x").count(), 100);
    }

    #[test]
    fn names_must_be_one_component() {
        for bad in ["", ".", "..", "a/b", "nul\0"] {
            assert!(
                matches!(validate_name(bad), Err(FilePickerError::InvalidName(_))),
                "{bad:?}"
            );
        }
        validate_name("ok name.txt").expect("valid");
    }

    #[test]
    fn create_never_replaces() {
        let dir = scratch("create");
        let first = Folder(&dir).create_file("a.txt").expect("create");
        std::fs::write(&first, b"keep").expect("write");
        let second = Folder(&dir).create_file("a.txt").expect("create again");
        assert_eq!(name(&second), "a (1).txt");
        assert_eq!(std::fs::read(&first).expect("read"), b"keep");
        let sub = Folder(&dir).create_folder("a.txt").expect("mkdir");
        assert_eq!(name(&sub), "a (2).txt");
        assert!(sub.is_dir());
        std::fs::remove_dir_all(&dir).expect("cleanup");
    }

    #[test]
    fn rename_picks_a_free_name_and_keeps_same_name() {
        let dir = scratch("rename");
        let a = Folder(&dir).create_file("a.txt").expect("a");
        let b = Folder(&dir).create_file("b.txt").expect("b");
        assert_eq!(rename(&a, "a.txt").expect("same"), a);
        let renamed = rename(&a, "b.txt").expect("rename");
        assert_eq!(name(&renamed), "b (1).txt");
        assert!(b.exists() && renamed.exists() && !a.exists());
        std::fs::remove_dir_all(&dir).expect("cleanup");
    }

    #[test]
    fn copy_and_move_folders() {
        let dir = scratch("transfer");
        let src = Folder(&dir).create_folder("src").expect("src");
        std::fs::create_dir(src.join("deep")).expect("deep");
        std::fs::write(src.join("deep").join("f"), b"x").expect("f");
        let dst = Folder(&dir).create_folder("dst").expect("dst");

        let copy = Folder(&dst)
            .receive(&src, "src", Transfer::Copy)
            .expect("copy");
        assert_eq!(
            std::fs::read(copy.join("deep").join("f")).expect("read"),
            b"x"
        );
        assert!(src.exists());

        let moved = Folder(&dst)
            .receive(&src, "src", Transfer::Move)
            .expect("move");
        assert_eq!(name(&moved), "src (1)");
        assert!(!src.exists());

        assert!(matches!(
            Folder(&moved.join("deep")).receive(&moved, "again", Transfer::Copy),
            Err(FilePickerError::UnsupportedOperation(_))
        ));

        delete(&dst).expect("delete tree");
        assert!(!dst.exists());
        assert!(matches!(delete(&dst), Err(FilePickerError::NotFound(_))));
        std::fs::remove_dir_all(&dir).expect("cleanup");
    }
}
