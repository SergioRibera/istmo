//! Copies of the linked plugins' `native/ios/` directories under
//! `ios/.istmo/plugins/<group>/`.
//!
//! A plugin's native directory sits wherever Cargo keeps the crate: the
//! registry, a git checkout or a path dependency, all under the user's
//! Cargo home or next to the checkout. A path from the app's iOS
//! directory to there depends on the machine and on how deep the
//! checkout sits, so the committed `istmo-plugins.yml` would differ in
//! every clone, worktree and CI runner. The fragment names the copies
//! instead, which sit at the same place relative to the app everywhere.
//!
//! Files are only rewritten when their bytes change, so Xcode's
//! incremental build sees no churn; files and directories the source no
//! longer has, and copies of directories no longer linked, are removed.

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::io;
use std::path::{Path, PathBuf};

use super::{IOS_GENERATED_DIR, IosProject, native_group_name};

/// Directory under [`IOS_GENERATED_DIR`] holding one copy per linked
/// native directory.
pub const NATIVE_SOURCES_DIR: &str = "plugins";

/// Directory levels followed below a native directory. Symlinked
/// directories are followed, so a deeper tree is taken for a loop.
const MAX_DEPTH: usize = 32;

/// A plugin's `native/ios/` (or `native/features/<f>/ios/`) directory,
/// copied into the iOS project by [`IosProject::stage_native_dirs`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StagedNativeDir {
    links: String,
    group: String,
    dir: PathBuf,
}

impl StagedNativeDir {
    /// The `links` name (or plugin id) the directory was handed over
    /// under.
    #[must_use]
    pub fn links(&self) -> &str {
        &self.links
    }

    /// Xcode group name, also the copy's directory name: the crate's
    /// name, with the feature appended for a feature directory.
    #[must_use]
    pub fn group(&self) -> &str {
        &self.group
    }

    /// The copy, `<ios root>/.istmo/plugins/<group>`.
    #[must_use]
    pub fn dir(&self) -> &Path {
        &self.dir
    }
}

impl IosProject {
    /// `<root>/.istmo/plugins`.
    fn native_sources_dir(&self) -> PathBuf {
        self.root.join(IOS_GENERATED_DIR).join(NATIVE_SOURCES_DIR)
    }

    /// Copy every `(links, native dir)` into `.istmo/plugins/<group>/`
    /// and drop the copies of directories no longer linked. The sources
    /// are tracked for `rerun-if-changed`, so an edit reaches the copy on
    /// the next cargo build (Xcode's pre-build phase runs one).
    ///
    /// A copy that fails is reported as a `cargo::warning`; it is still
    /// returned so the fragment stays the same on every machine, and the
    /// next build retries.
    #[must_use = "the fragment must name the copies, not the sources"]
    pub fn stage_native_dirs(&self, dirs: &[(String, PathBuf)]) -> Vec<StagedNativeDir> {
        let root = self.native_sources_dir();
        let mut staged: Vec<StagedNativeDir> = Vec::with_capacity(dirs.len());
        for (links, source) in dirs {
            let group = unique_group(&staged, &native_group_name(links, source));
            let dir = root.join(&group);
            crate::directive::rerun_if_exists(source);
            if let Err(error) = sync_tree(source, &dir) {
                crate::directive::warning(&format!(
                    "failed to copy {} to {}: {error}",
                    source.display(),
                    dir.display()
                ));
            }
            staged.push(StagedNativeDir {
                links: links.clone(),
                group,
                dir,
            });
        }
        let keep: BTreeSet<&str> = staged.iter().map(|s| s.group.as_str()).collect();
        if let Err(error) = remove_unlisted(&root, |name| keep.contains(name)) {
            crate::directive::warning(&format!("failed to prune {}: {error}", root.display()));
        }
        staged
    }
}

/// `base` with characters outside `[A-Za-z0-9._-]` replaced, made
/// distinct from the groups already taken by a `-2`, `-3`… suffix.
fn unique_group(taken: &[StagedNativeDir], base: &str) -> String {
    let base: String = base
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-') {
                c
            } else {
                '_'
            }
        })
        .collect();
    let is_taken = |name: &str| taken.iter().any(|s| s.group == name);
    let mut name = base.clone();
    let mut n = 2;
    while is_taken(&name) {
        name = format!("{base}-{n}");
        n += 1;
    }
    name
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum EntryKind {
    File,
    Dir,
}

/// One entry of a source tree, keyed by its path relative to the root.
type Tree = BTreeMap<PathBuf, (EntryKind, PathBuf)>;

/// Make `dest` hold exactly the files of `source`: rewrite what
/// differs, remove what `source` no longer has. Hidden entries
/// (`.DS_Store`, `.gitignore`…) are not copied.
fn sync_tree(source: &Path, dest: &Path) -> io::Result<()> {
    let mut tree = Tree::new();
    scan(source, Path::new(""), 0, &mut tree)?;
    // Pruning first clears paths whose kind changed (a file that became
    // a directory) before the writes need them.
    prune(dest, Path::new(""), &tree)?;
    fs::create_dir_all(dest)?;
    for (rel, (kind, from)) in &tree {
        let to = dest.join(rel);
        match kind {
            EntryKind::Dir => fs::create_dir_all(&to)?,
            EntryKind::File => {
                crate::fsx::write_if_changed(&to, &fs::read(from)?)?;
            }
        }
    }
    Ok(())
}

fn is_hidden(name: &std::ffi::OsStr) -> bool {
    name.as_encoded_bytes().first() == Some(&b'.')
}

fn scan(root: &Path, rel: &Path, depth: usize, tree: &mut Tree) -> io::Result<()> {
    if depth > MAX_DEPTH {
        return Err(io::Error::other(format!(
            "{} is nested more than {MAX_DEPTH} levels deep (a symlink loop?)",
            root.join(rel).display()
        )));
    }
    for entry in fs::read_dir(root.join(rel))? {
        let entry = entry?;
        let name = entry.file_name();
        if is_hidden(&name) {
            continue;
        }
        let path = entry.path();
        let rel = rel.join(&name);
        // Follows symlinks: the copy holds the files they point at.
        let meta = fs::metadata(&path)?;
        if meta.is_dir() {
            scan(root, &rel, depth + 1, tree)?;
            tree.insert(rel, (EntryKind::Dir, path));
        } else if meta.is_file() {
            tree.insert(rel, (EntryKind::File, path));
        }
    }
    Ok(())
}

/// Remove the entries under `dest/rel` that `tree` does not list with
/// the same kind. A missing `dest` has nothing to prune.
fn prune(dest: &Path, rel: &Path, tree: &Tree) -> io::Result<()> {
    let entries = match fs::read_dir(dest.join(rel)) {
        Ok(entries) => entries,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(()),
        Err(error) => return Err(error),
    };
    for entry in entries {
        let entry = entry?;
        let rel = rel.join(entry.file_name());
        let is_dir = entry.file_type()?.is_dir();
        let wanted = tree.get(&rel).map(|(kind, _)| *kind);
        match (wanted, is_dir) {
            (Some(EntryKind::Dir), true) => prune(dest, &rel, tree)?,
            (Some(EntryKind::File), false) => {}
            (_, true) => fs::remove_dir_all(entry.path())?,
            (_, false) => fs::remove_file(entry.path())?,
        }
    }
    Ok(())
}

/// Remove the entries of `dir` whose name `keep` rejects. A missing
/// `dir` has nothing to remove.
fn remove_unlisted(dir: &Path, keep: impl Fn(&str) -> bool) -> io::Result<()> {
    let entries = match fs::read_dir(dir) {
        Ok(entries) => entries,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(()),
        Err(error) => return Err(error),
    };
    for entry in entries {
        let entry = entry?;
        if entry.file_name().to_str().is_some_and(&keep) {
            continue;
        }
        if entry.file_type()?.is_dir() {
            fs::remove_dir_all(entry.path())?;
        } else {
            fs::remove_file(entry.path())?;
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use super::*;

    fn scratch(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "istmo-native-sources-{name}-{}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn write(path: &Path, contents: &str) {
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, contents).unwrap();
    }

    #[test]
    fn copies_are_named_by_group_and_kept_distinct() {
        let root = scratch("groups");
        let base = root.join("registry/vpn-0.1.0/native/ios");
        let feature = root.join("registry/vpn-0.1.0/native/features/tunnel/ios");
        let other = root.join("elsewhere/native/ios");
        write(&base.join("A.swift"), "a");
        write(&feature.join("Sub/B.swift"), "b");
        write(&other.join("C.swift"), "c");
        let project = IosProject::new(&root.join("app/ios"), "Demo");
        let staged = project.stage_native_dirs(&[
            ("ISTMO_VPN".into(), base),
            ("ISTMO_VPN".into(), feature),
            ("ISTMO_VPN".into(), other),
        ]);
        let groups: Vec<&str> = staged.iter().map(StagedNativeDir::group).collect();
        let plugins = root.join("app/ios/.istmo/plugins");
        let copied = [
            plugins.join("ISTMO_VPN/A.swift"),
            plugins.join("ISTMO_VPN-tunnel/Sub/B.swift"),
            plugins.join("ISTMO_VPN-2/C.swift"),
        ]
        .map(|p| fs::read_to_string(p).unwrap());
        let _ = fs::remove_dir_all(&root);
        assert_eq!(groups, ["ISTMO_VPN", "ISTMO_VPN-tunnel", "ISTMO_VPN-2"]);
        assert_eq!(copied, ["a", "b", "c"]);
        assert_eq!(unique_group(&[], "a b/c"), "a_b_c");
    }

    #[test]
    fn unchanged_files_keep_their_mtime_and_stale_entries_go() {
        let root = scratch("sync");
        let source = root.join("src");
        write(&source.join("Keep.swift"), "keep");
        write(&source.join("Gone.swift"), "gone");
        write(&source.join("Dir/Gone.swift"), "gone");
        write(&source.join("Flip"), "file");
        write(&source.join(".DS_Store"), "hidden");
        let project = IosProject::new(&root.join("ios"), "Demo");
        let dirs = [("P".to_owned(), source.clone())];
        let _ = project.stage_native_dirs(&dirs);
        let copy = root.join("ios/.istmo/plugins/P");
        let before = fs::metadata(copy.join("Keep.swift"))
            .unwrap()
            .modified()
            .unwrap();
        let hidden_copied = copy.join(".DS_Store").exists();

        std::thread::sleep(Duration::from_millis(20));
        fs::remove_file(source.join("Gone.swift")).unwrap();
        fs::remove_dir_all(source.join("Dir")).unwrap();
        fs::remove_file(source.join("Flip")).unwrap();
        write(&source.join("Flip/Inner.swift"), "dir now");
        write(&copy.join("Stray.swift"), "not from the source");
        let _ = project.stage_native_dirs(&dirs);

        let after = fs::metadata(copy.join("Keep.swift"))
            .unwrap()
            .modified()
            .unwrap();
        let mut names: Vec<String> = fs::read_dir(&copy)
            .unwrap()
            .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
            .collect();
        names.sort();
        let inner = fs::read_to_string(copy.join("Flip/Inner.swift")).unwrap();

        let _ = project.stage_native_dirs(&[]);
        let pruned = !root.join("ios/.istmo/plugins/P").exists();
        let _ = fs::remove_dir_all(&root);

        assert!(!hidden_copied);
        assert_eq!(before, after);
        assert_eq!(names, ["Flip", "Keep.swift"]);
        assert_eq!(inner, "dir now");
        assert!(pruned);
    }

    #[cfg(unix)]
    #[test]
    fn symlink_loops_are_reported_not_followed_forever() {
        let root = scratch("loop");
        let source = root.join("src");
        write(&source.join("A.swift"), "a");
        std::os::unix::fs::symlink(&source, source.join("again")).unwrap();
        let result = sync_tree(&source, &root.join("dest"));
        let _ = fs::remove_dir_all(&root);
        assert!(result.is_err());
    }
}
