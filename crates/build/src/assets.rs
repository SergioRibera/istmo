//! Build-time resolution of `[[assets]]` entries.
//!
//! Each entry from an `istmo.toml` file names either a single file, a
//! directory (walked recursively), or a glob pattern rooted at the
//! crate directory. Resolution turns those entries into a flat list of
//! [`ResolvedAsset`] records that carry both the absolute source path
//! (for the copy / link step that happens on the app side) and the
//! *bundle path* — the relative key runtime code uses to look the
//! asset up via `istmo::assets::read`.

use std::io;
use std::path::{Component, Path, PathBuf};

use globset::{Glob, GlobMatcher};
use wincode::{SchemaRead, SchemaWrite};

use crate::manifest::{AssetEntry, PluginTargets};

const GLOB_META: &[char] = &['*', '?', '[', ']'];

/// A single asset entry after resolution.
///
/// The [`bundle_path`](ResolvedAsset::bundle_path) is the addressable
/// path a caller passes to `istmo::assets::read`. It is derived from
/// the entry's declared path by stripping a leading `assets/` (or
/// `assets\`) segment when present, so authors can keep an `assets/`
/// prefix in `istmo.toml` without needing to repeat it in every
/// [`read`](../../../istmo_core/assets/fn.read.html) call.
#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord, SchemaWrite, SchemaRead)]
pub struct ResolvedAsset {
    pub bundle_path: String,
    /// Absolute source path, kept as UTF-8 so it crosses the build-script
    /// handover.
    pub source_abs: String,
    /// Targets whose bundles get it (from its `[[assets]]` entry).
    pub targets: PluginTargets,
}

impl ResolvedAsset {
    /// [`Self::source_abs`] as a path.
    #[must_use]
    pub fn source(&self) -> &Path {
        Path::new(&self.source_abs)
    }
}

/// Bundle payload emitted per plugin crate and collected app-side.
///
/// Each plugin (or plugin-shaped crate) advertises a single payload;
/// the app walks every `DEP_*_ISTMO_ASSETS` env var to collect them.
#[derive(Debug, Clone, PartialEq, Eq, Default, SchemaWrite, SchemaRead)]
pub struct AssetsPayload {
    /// Every plugin id in the emitting crate — an asset lookup issued
    /// under any of these ids resolves to entries in [`resolved`](Self::resolved).
    pub plugin_ids: Vec<String>,
    pub resolved: Vec<ResolvedAsset>,
}

#[derive(Debug)]
pub enum AssetResolveError {
    NotFound {
        path: PathBuf,
    },
    Io {
        path: PathBuf,
        error: io::Error,
    },
    Glob {
        pattern: String,
        error: globset::Error,
    },
    NoMatches {
        pattern: String,
    },
    OutsideRoot {
        path: PathBuf,
    },
    NonUtf8 {
        path: PathBuf,
    },
}

impl std::fmt::Display for AssetResolveError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::NotFound { path } => write!(f, "asset not found: {}", path.display()),
            Self::Io { path, error } => write!(f, "asset io error at {}: {error}", path.display()),
            Self::Glob { pattern, error } => write!(f, "invalid asset glob `{pattern}`: {error}"),
            Self::NoMatches { pattern } => {
                write!(f, "asset glob `{pattern}` matched zero files")
            }
            Self::OutsideRoot { path } => write!(
                f,
                "asset `{}` resolves outside the crate root",
                path.display()
            ),
            Self::NonUtf8 { path } => {
                write!(f, "asset path `{}` is not UTF-8", path.display())
            }
        }
    }
}

impl std::error::Error for AssetResolveError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Io { error, .. } => Some(error),
            Self::Glob { error, .. } => Some(error),
            _ => None,
        }
    }
}

/// Walk every [`AssetEntry`], classify it and expand into
/// [`ResolvedAsset`] records.
///
/// - `entries` — from `manifest.assets`.
/// - `root`    — the crate root the entries are relative to. All
///   entries whose declared path is not already absolute are joined to
///   this directory before resolution.
pub fn resolve_assets(
    entries: &[AssetEntry],
    root: &Path,
) -> Result<Vec<ResolvedAsset>, AssetResolveError> {
    let mut out = Vec::new();
    for entry in entries {
        let from = out.len();
        resolve_one(&entry.path, root, &mut out)?;
        for asset in &mut out[from..] {
            asset.targets = entry.targets;
        }
    }
    out.sort();
    // One file named by two entries ships wherever either sends it.
    out.dedup_by(|later, kept| {
        let same = later.bundle_path == kept.bundle_path && later.source_abs == kept.source_abs;
        if same {
            kept.targets = kept.targets.union(later.targets);
        }
        same
    });
    Ok(out)
}

/// Directories named by `entries`, resolved against `root`. Their file
/// sets are inputs too: a file added under one changes the resolution,
/// which per-file `rerun-if-changed` lines would miss.
/// A glob contributes its literal leading directory; one starting with
/// a wildcard contributes nothing, as watching the whole crate root
/// would rerun on every build output.
pub(crate) fn declared_asset_dirs(entries: &[AssetEntry], root: &Path) -> Vec<PathBuf> {
    entries
        .iter()
        .map(|entry| {
            if is_glob(&entry.path) {
                glob_base(root, &entry.path)
            } else {
                join_root(root, &entry.path)
            }
        })
        .filter(|path| path != root && path.is_dir())
        .collect()
}

/// Deepest directory `pattern` can only match below: its leading
/// components up to the first one holding a glob metacharacter.
fn glob_base(root: &Path, pattern: &str) -> PathBuf {
    let parts: Vec<&str> = pattern.split(['/', '\\']).collect();
    // The final component names files, never a directory to descend.
    let dirs = parts[..parts.len() - 1]
        .iter()
        .take_while(|part| !part.contains(GLOB_META) && !part.contains(['{', '}']));
    let mut base = root.to_path_buf();
    for part in dirs.filter(|part| !part.is_empty() && **part != ".") {
        base.push(part);
    }
    base
}

fn resolve_one(
    raw: &str,
    root: &Path,
    out: &mut Vec<ResolvedAsset>,
) -> Result<(), AssetResolveError> {
    if is_glob(raw) {
        return expand_glob(raw, root, out);
    }
    let candidate = join_root(root, raw);
    let metadata = match std::fs::metadata(&candidate) {
        Ok(m) => m,
        Err(error) if error.kind() == io::ErrorKind::NotFound => {
            return Err(AssetResolveError::NotFound { path: candidate });
        }
        Err(error) => {
            return Err(AssetResolveError::Io {
                path: candidate,
                error,
            });
        }
    };
    if metadata.is_dir() {
        walk_dir(&candidate, root, out)
    } else {
        let source_abs = canonical_or_absolute(&candidate)?;
        let bundle_path = bundle_key(&source_abs, root)?;
        let source_abs = utf8(source_abs)?;
        out.push(ResolvedAsset {
            bundle_path,
            source_abs,
            targets: PluginTargets::default(),
        });
        Ok(())
    }
}

fn walk_dir(
    dir: &Path,
    root: &Path,
    out: &mut Vec<ResolvedAsset>,
) -> Result<(), AssetResolveError> {
    let read = std::fs::read_dir(dir).map_err(|error| AssetResolveError::Io {
        path: dir.to_path_buf(),
        error,
    })?;
    for entry in read {
        let entry = entry.map_err(|error| AssetResolveError::Io {
            path: dir.to_path_buf(),
            error,
        })?;
        let path = entry.path();
        let file_type = entry.file_type().map_err(|error| AssetResolveError::Io {
            path: path.clone(),
            error,
        })?;
        if file_type.is_dir() {
            walk_dir(&path, root, out)?;
        } else if file_type.is_file() {
            let source_abs = canonical_or_absolute(&path)?;
            let bundle_path = bundle_key(&source_abs, root)?;
            let source_abs = utf8(source_abs)?;
            out.push(ResolvedAsset {
                bundle_path,
                source_abs,
                targets: PluginTargets::default(),
            });
        }
    }
    Ok(())
}

fn expand_glob(
    pattern: &str,
    root: &Path,
    out: &mut Vec<ResolvedAsset>,
) -> Result<(), AssetResolveError> {
    let glob = Glob::new(pattern).map_err(|error| AssetResolveError::Glob {
        pattern: pattern.to_owned(),
        error,
    })?;
    let matcher = glob.compile_matcher();
    let before = out.len();
    // Only the pattern's literal leading directory can hold matches, so
    // a pattern like `assets/**/*.png` never walks `target/`.
    let base = glob_base(root, pattern);
    if base.is_dir() {
        walk_glob(&base, root, &matcher, out)?;
    }
    if out.len() == before {
        return Err(AssetResolveError::NoMatches {
            pattern: pattern.to_owned(),
        });
    }
    Ok(())
}

fn walk_glob(
    dir: &Path,
    root: &Path,
    matcher: &GlobMatcher,
    out: &mut Vec<ResolvedAsset>,
) -> Result<(), AssetResolveError> {
    let read = std::fs::read_dir(dir).map_err(|error| AssetResolveError::Io {
        path: dir.to_path_buf(),
        error,
    })?;
    for entry in read {
        let entry = entry.map_err(|error| AssetResolveError::Io {
            path: dir.to_path_buf(),
            error,
        })?;
        let path = entry.path();
        let file_type = entry.file_type().map_err(|error| AssetResolveError::Io {
            path: path.clone(),
            error,
        })?;
        if file_type.is_dir() {
            walk_glob(&path, root, matcher, out)?;
            continue;
        }
        if !file_type.is_file() {
            continue;
        }
        let Ok(rel) = path.strip_prefix(root) else {
            continue;
        };
        if matcher.is_match(rel) {
            let source_abs = canonical_or_absolute(&path)?;
            let bundle_path = bundle_key(&source_abs, root)?;
            let source_abs = utf8(source_abs)?;
            out.push(ResolvedAsset {
                bundle_path,
                source_abs,
                targets: PluginTargets::default(),
            });
        }
    }
    Ok(())
}

fn is_glob(path: &str) -> bool {
    path.chars().any(|c| GLOB_META.contains(&c))
}

fn join_root(root: &Path, raw: &str) -> PathBuf {
    let candidate = Path::new(raw);
    if candidate.is_absolute() {
        candidate.to_path_buf()
    } else {
        root.join(candidate)
    }
}

fn utf8(path: PathBuf) -> Result<String, AssetResolveError> {
    path.into_os_string()
        .into_string()
        .map_err(|raw| AssetResolveError::NonUtf8 { path: raw.into() })
}

fn canonical_or_absolute(path: &Path) -> Result<PathBuf, AssetResolveError> {
    match std::fs::canonicalize(path) {
        Ok(p) => Ok(p),
        Err(error) => Err(AssetResolveError::Io {
            path: path.to_path_buf(),
            error,
        }),
    }
}

/// Derive the bundle-relative key for an absolute file. The rule:
///
/// 1. Strip the crate root prefix (canonicalised to match `source_abs`).
/// 2. Strip a leading `assets/` (or `assets\`) segment when present.
/// 3. Return the rest with forward slashes so the key is
///    platform-neutral.
fn bundle_key(source_abs: &Path, root: &Path) -> Result<String, AssetResolveError> {
    let root_canon = std::fs::canonicalize(root).unwrap_or_else(|_| root.to_path_buf());
    let rel = source_abs
        .strip_prefix(&root_canon)
        .map_err(|_| AssetResolveError::OutsideRoot {
            path: source_abs.to_path_buf(),
        })?;
    let mut components = rel.components().peekable();
    if let Some(Component::Normal(first)) = components.peek()
        && first.to_string_lossy().eq_ignore_ascii_case("assets")
    {
        components.next();
    }
    let mut parts = Vec::new();
    for component in components {
        if let Component::Normal(part) = component {
            parts.push(part.to_string_lossy().into_owned());
        }
    }
    Ok(parts.join("/"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    fn tmp_root(name: &str) -> PathBuf {
        let path =
            std::env::temp_dir().join(format!("istmo-assets-test-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&path);
        fs::create_dir_all(&path).expect("create tmp");
        path
    }

    #[test]
    fn resolves_single_file() {
        let root = tmp_root("single");
        fs::create_dir_all(root.join("assets")).unwrap();
        fs::write(root.join("assets/schema.sql"), b"select 1").unwrap();
        let entries = vec![AssetEntry::new("assets/schema.sql")];
        let resolved = resolve_assets(&entries, &root).expect("resolve");
        assert_eq!(resolved.len(), 1);
        assert_eq!(resolved[0].bundle_path, "schema.sql");
    }

    #[test]
    fn resolves_recursive_dir_stripping_assets_prefix() {
        let root = tmp_root("dir");
        fs::create_dir_all(root.join("assets/img/icons")).unwrap();
        fs::write(root.join("assets/img/logo.png"), b"png").unwrap();
        fs::write(root.join("assets/img/icons/gear.png"), b"png").unwrap();
        let entries = vec![AssetEntry::new("assets/img/")];
        let resolved = resolve_assets(&entries, &root).expect("resolve");
        let keys: Vec<&str> = resolved.iter().map(|r| r.bundle_path.as_str()).collect();
        assert_eq!(keys, ["img/icons/gear.png", "img/logo.png"]);
    }

    #[test]
    fn resolves_glob_pattern() {
        let root = tmp_root("glob");
        fs::create_dir_all(root.join("assets/sounds")).unwrap();
        fs::write(root.join("assets/sounds/a.wav"), b"a").unwrap();
        fs::write(root.join("assets/sounds/b.mp3"), b"b").unwrap();
        fs::write(root.join("assets/sounds/c.wav"), b"c").unwrap();
        let entries = vec![AssetEntry::new("assets/**/*.wav")];
        let resolved = resolve_assets(&entries, &root).expect("resolve");
        let keys: Vec<&str> = resolved.iter().map(|r| r.bundle_path.as_str()).collect();
        assert_eq!(keys, ["sounds/a.wav", "sounds/c.wav"]);
    }

    #[test]
    fn glob_walk_starts_at_the_literal_prefix() {
        let root = Path::new("/crate");
        assert_eq!(glob_base(root, "assets/**/*.wav"), root.join("assets"));
        assert_eq!(
            glob_base(root, "assets/img/logo*.png"),
            root.join("assets/img")
        );
        assert_eq!(glob_base(root, "./a/{b,c}/*.png"), root.join("a"));
        assert_eq!(glob_base(root, "**/*.png"), root);
        assert_eq!(glob_base(root, "*.png"), root);
    }

    #[test]
    fn declared_dirs_cover_dir_entries_and_glob_prefixes() {
        let root = tmp_root("declared-dirs");
        fs::create_dir_all(root.join("assets/img")).unwrap();
        fs::write(root.join("assets/x.txt"), b"x").unwrap();
        let entries: Vec<AssetEntry> = ["assets/img", "assets/x.txt", "assets/**/*.png", "*.png"]
            .into_iter()
            .map(AssetEntry::new)
            .collect();
        assert_eq!(
            declared_asset_dirs(&entries, &root),
            [root.join("assets/img"), root.join("assets")]
        );
    }

    #[test]
    fn missing_file_reports_error() {
        let root = tmp_root("missing");
        let entries = vec![AssetEntry::new("nope.bin")];
        let err = resolve_assets(&entries, &root).expect_err("must fail");
        assert!(matches!(err, AssetResolveError::NotFound { .. }));
    }

    #[test]
    fn empty_glob_match_reports_error() {
        let root = tmp_root("empty-glob");
        fs::create_dir_all(root.join("assets")).unwrap();
        let entries = vec![AssetEntry::new("assets/*.png")];
        let err = resolve_assets(&entries, &root).expect_err("must fail");
        assert!(matches!(err, AssetResolveError::NoMatches { .. }));
    }

    #[test]
    fn dedup_across_entries() {
        let root = tmp_root("dedup");
        fs::create_dir_all(root.join("assets")).unwrap();
        fs::write(root.join("assets/x.txt"), b"x").unwrap();
        let entries = vec![AssetEntry::new("assets/x.txt"), AssetEntry::new("assets/")];
        let resolved = resolve_assets(&entries, &root).expect("resolve");
        assert_eq!(resolved.len(), 1);
    }

    #[test]
    fn a_file_named_twice_ships_to_both_entries_targets() {
        let root = tmp_root("dedup-targets");
        fs::create_dir_all(root.join("assets")).unwrap();
        fs::write(root.join("assets/x.txt"), b"x").unwrap();
        let only = |web: bool| PluginTargets {
            android: !web,
            ios: false,
            desktop: false,
            web,
        };
        let entries = vec![
            AssetEntry {
                targets: only(true),
                ..AssetEntry::new("assets/x.txt")
            },
            AssetEntry {
                targets: only(false),
                ..AssetEntry::new("assets/")
            },
        ];
        let resolved = resolve_assets(&entries, &root).expect("resolve");
        assert_eq!(resolved.len(), 1);
        assert_eq!(resolved[0].targets, only(true).union(only(false)));
    }
}
