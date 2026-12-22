//! Files and directories only their owner (and the system) can open: key
//! files, tokens, state directories of desktop services.
//!
//! | | Unix | Windows |
//! |---|---|---|
//! | [`create_dir_all`] | directories it creates are `0700` | directories it creates get a protected DACL granting `SYSTEM`, `Administrators` and the process's user full control, inherited by what is created inside |
//! | [`create_new`] | `create_new` with mode `0600` | `create_new`, then the same DACL without inheritance (the file is empty until the DACL is set) |
//! | [`restrict`] | `0600` for files, `0700` for directories | the DACL above, replacing whatever was there |
//! | [`exposure`] | a group or other permission bit | an allow entry for anyone but the file's owner, `SYSTEM`, `Administrators` or `OWNER RIGHTS`, an allow entry this module cannot read, or no DACL at all (everyone) |
//!
//! Windows grants `Administrators` because they can take ownership of
//! anything anyway, and `SYSTEM` because services run as it; neither is
//! "someone else" in the sense of a group or other bit. On phones the Unix
//! rules apply inside the app's sandbox.

use std::fs::{self, File, OpenOptions};
use std::io;
use std::path::Path;
#[cfg(target_os = "windows")]
use std::path::PathBuf;

#[cfg(target_os = "windows")]
mod windows;

/// Why a file or directory is not private.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Exposure {
    /// Unix permission bits (`mode & 0o777`) granting the group or others
    /// some access.
    Mode(u32),
    /// A Windows allow entry for this SID (`S-1-…`), which is neither the
    /// owner, `SYSTEM`, `Administrators` nor `OWNER RIGHTS`.
    Sid(String),
    /// A Windows allow entry of a kind this module does not read (object
    /// or callback entries), taken as exposure.
    UnreadableEntry(u8),
    /// A Windows object without a DACL: everyone has full access.
    NoDacl,
}

impl std::fmt::Display for Exposure {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Mode(mode) => write!(f, "mode {mode:o} lets the group or others in"),
            Self::Sid(sid) => write!(f, "the ACL grants {sid} access"),
            Self::UnreadableEntry(kind) => write!(f, "the ACL holds an allow entry of type {kind}"),
            Self::NoDacl => f.write_str("there is no ACL: everyone has access"),
        }
    }
}

/// Creates `dir` and its missing parents; the directories it creates are
/// private (see the module documentation). Existing ones are left alone.
///
/// # Errors
///
/// Those of creating a directory or setting its permissions.
pub fn create_dir_all(dir: &Path) -> io::Result<()> {
    #[cfg(target_os = "windows")]
    let missing = missing_ancestors(dir);
    let mut builder = fs::DirBuilder::new();
    builder.recursive(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::DirBuilderExt as _;
        builder.mode(0o700);
    }
    builder.create(dir)?;
    #[cfg(target_os = "windows")]
    for created in &missing {
        windows::restrict(created, true)?;
    }
    Ok(())
}

/// The directories of `dir` and its ancestors that do not exist, outermost
/// first.
#[cfg(target_os = "windows")]
fn missing_ancestors(dir: &Path) -> Vec<PathBuf> {
    let mut missing: Vec<PathBuf> = dir
        .ancestors()
        .filter(|path| !path.as_os_str().is_empty())
        .take_while(|path| !path.exists())
        .map(Path::to_path_buf)
        .collect();
    missing.reverse();
    missing
}

/// Creates the file `path` for writing, failing when it exists; the file
/// is private (see the module documentation).
///
/// # Errors
///
/// Those of creating the file (`AlreadyExists` when it exists) or setting
/// its permissions; a file whose permissions could not be set is removed.
pub fn create_new(path: &Path) -> io::Result<File> {
    let mut options = OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt as _;
        options.mode(0o600);
    }
    let file = options.open(path)?;
    #[cfg(target_os = "windows")]
    if let Err(error) = windows::restrict(path, false) {
        drop(file);
        // The file is empty: nothing is lost by removing it.
        let _ = fs::remove_file(path);
        return Err(error);
    }
    Ok(file)
}

/// Makes the existing file or directory `path` private (see the module
/// documentation).
///
/// # Errors
///
/// Those of reading its metadata or setting its permissions.
pub fn restrict(path: &Path) -> io::Result<()> {
    let is_dir = fs::metadata(path)?.is_dir();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        let mode = if is_dir { 0o700 } else { 0o600 };
        fs::set_permissions(path, fs::Permissions::from_mode(mode))
    }
    #[cfg(target_os = "windows")]
    {
        windows::restrict(path, is_dir)
    }
}

/// Whether someone other than the owner (and the system) can open `path`;
/// `None` when nobody can.
///
/// # Errors
///
/// Those of reading its metadata or security information.
pub fn exposure(path: &Path) -> io::Result<Option<Exposure>> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        let mode = fs::metadata(path)?.permissions().mode() & 0o777;
        Ok((mode & 0o077 != 0).then_some(Exposure::Mode(mode)))
    }
    #[cfg(target_os = "windows")]
    {
        windows::exposure(path)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write as _;

    #[test]
    fn created_files_and_directories_are_private() {
        let root = std::env::temp_dir().join(format!("istmo-private-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        let dir = root.join("state").join("keys");
        create_dir_all(&dir).expect("create the directories");
        for created in [&root, &root.join("state"), &dir] {
            assert_eq!(
                exposure(created).expect("read"),
                None,
                "{}",
                created.display()
            );
        }
        // Existing directories are left as they are.
        create_dir_all(&dir).expect("create again");

        let key = dir.join("key");
        create_new(&key)
            .and_then(|mut file| file.write_all(b"secret"))
            .expect("write the key");
        assert_eq!(exposure(&key).expect("read"), None);
        assert_eq!(
            create_new(&key).map(drop).map_err(|e| e.kind()),
            Err(io::ErrorKind::AlreadyExists)
        );
        assert_eq!(fs::read(&key).expect("read back"), b"secret");
        fs::remove_dir_all(&root).expect("clean up");
    }

    #[cfg(unix)]
    #[test]
    fn group_or_other_bits_are_exposure_until_restricted() {
        use std::os::unix::fs::PermissionsExt as _;
        let root = std::env::temp_dir().join(format!("istmo-exposed-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        fs::create_dir_all(&root).expect("create");
        fs::set_permissions(&root, fs::Permissions::from_mode(0o755)).expect("chmod dir");
        let file = root.join("file");
        fs::write(&file, b"x").expect("write");
        fs::set_permissions(&file, fs::Permissions::from_mode(0o640)).expect("chmod file");

        assert_eq!(exposure(&root).expect("read"), Some(Exposure::Mode(0o755)));
        assert_eq!(exposure(&file).expect("read"), Some(Exposure::Mode(0o640)));
        restrict(&root).expect("restrict dir");
        restrict(&file).expect("restrict file");
        assert_eq!(exposure(&root).expect("read"), None);
        assert_eq!(exposure(&file).expect("read"), None);
        let mode = |path: &Path| fs::metadata(path).expect("stat").permissions().mode() & 0o777;
        assert_eq!((mode(&root), mode(&file)), (0o700, 0o600));
        fs::remove_dir_all(&root).expect("clean up");
    }
}
