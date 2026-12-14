//! Default desktop directory resolution.
//!
//! Follows the XDG Base Directory Specification on Linux, Apple's
//! [File System Basics] on macOS, and the Windows Known Folders IDs on
//! Windows — the same layout the `directories` crate produces, without
//! the crate dependency. All Windows lookups go through environment
//! variables (`%APPDATA%`, `%LOCALAPPDATA%`, `%USERPROFILE%`); the
//! Known Folders C API is not called since that would require
//! `winapi`.
//!
//! [File System Basics]: https://developer.apple.com/library/archive/documentation/FileManagement/Conceptual/FileSystemProgrammingGuide/FileSystemOverview/FileSystemOverview.html

#[cfg(any(target_os = "linux", target_os = "macos", target_os = "windows"))]
use std::path::PathBuf;
use std::sync::OnceLock;

use super::PlatformPaths;

/// The bundle id baked into the binary at build time by
/// `emit_app` — falls back to `CARGO_PKG_NAME` when unset. Values
/// captured here reflect *`istmo-core`'s* compile environment;
/// the consuming app overrides them via [`set_app_info`] (called
/// automatically from the `istmo::runtime!` macro so the constants
/// expand at the app crate site).
const BAKED_BUNDLE_ID: Option<&str> = option_env!("ISTMO_APP_BUNDLE_ID");
const CARGO_CRATE_NAME: &str = env!("CARGO_PKG_NAME");

struct AppInfoOverride {
    bundle_id: Option<&'static str>,
    crate_name: &'static str,
}

static APP_INFO_OVERRIDE: OnceLock<AppInfoOverride> = OnceLock::new();

/// Override the app-identity strings used by [`default_paths`].
///
/// The `istmo::runtime!` macro forwards `option_env!("ISTMO_APP_BUNDLE_ID")`
/// and `env!("CARGO_PKG_NAME")` from the **app crate**'s compile
/// environment — otherwise `default_paths` would resolve the bundle id
/// out of `istmo-core`'s own compile and end up under
/// `<data_home>/istmo-core/`. Idempotent — the first call wins so tests
/// that install a stub before the macro fires stay in control.
pub fn set_app_info(bundle_id: Option<&'static str>, crate_name: &'static str) {
    let _ = APP_INFO_OVERRIDE.set(AppInfoOverride {
        bundle_id,
        crate_name,
    });
}

/// Build the default [`PlatformPaths`] for the running desktop OS.
///
/// Callers rarely invoke this directly — [`super::install`] delegates
/// to it on first lookup.
#[must_use]
pub fn default_paths() -> PlatformPaths {
    let (baked, cargo) = APP_INFO_OVERRIDE
        .get()
        .map_or((BAKED_BUNDLE_ID, CARGO_CRATE_NAME), |o| {
            (o.bundle_id, o.crate_name)
        });
    let id = baked.unwrap_or(cargo);
    resolve_for_os(id)
}

#[cfg(target_os = "linux")]
fn resolve_for_os(id: &str) -> PlatformPaths {
    let home = home_dir().unwrap_or_else(|| PathBuf::from("/"));
    let xdg = |var: &str, fallback: PathBuf| -> PathBuf {
        std::env::var_os(var)
            .filter(|v| !v.is_empty())
            .map_or(fallback, PathBuf::from)
    };
    let data_home = xdg("XDG_DATA_HOME", home.join(".local/share"));
    let config_home = xdg("XDG_CONFIG_HOME", home.join(".config"));
    let cache_home = xdg("XDG_CACHE_HOME", home.join(".cache"));
    let state_home = xdg("XDG_STATE_HOME", home.join(".local/state"));
    let documents = user_dir("XDG_DOCUMENTS_DIR", &home, &config_home)
        .unwrap_or_else(|| home.join("Documents"));
    let downloads =
        user_dir("XDG_DOWNLOAD_DIR", &home, &config_home).unwrap_or_else(|| home.join("Downloads"));
    let runtime = std::env::var_os("XDG_RUNTIME_DIR")
        .filter(|v| !v.is_empty())
        .map_or_else(std::env::temp_dir, PathBuf::from);
    let data = data_home.join(id);
    let config = config_home.join(id);
    let cache = cache_home.join(id);
    let state = state_home.join(id);
    PlatformPaths {
        data_local_dir: data.clone(),
        data_dir: data,
        config_local_dir: config.clone(),
        preference_dir: config.clone(),
        config_dir: config,
        cache_dir: cache,
        state_dir: state,
        documents_dir: documents,
        download_dir: downloads,
        runtime_dir: runtime,
        temp_dir: std::env::temp_dir(),
    }
}

/// A user directory as xdg-user-dirs records it in `user-dirs.dirs`
/// (`XDG_DOWNLOAD_DIR="$HOME/Downloads"`); the environment variable
/// of the same name wins.
#[cfg(target_os = "linux")]
fn user_dir(key: &str, home: &std::path::Path, config_home: &std::path::Path) -> Option<PathBuf> {
    if let Some(dir) = env_path(key) {
        return Some(dir);
    }
    let file = std::fs::read_to_string(config_home.join("user-dirs.dirs")).ok()?;
    user_dir_in(&file, key, home)
}

#[cfg(target_os = "linux")]
fn user_dir_in(file: &str, key: &str, home: &std::path::Path) -> Option<PathBuf> {
    file.lines().find_map(|line| {
        let value = line.trim().strip_prefix(key)?.strip_prefix('=')?;
        let value = value.trim().trim_matches('"');
        let dir = value.strip_prefix("$HOME").map_or_else(
            || PathBuf::from(value),
            |rest| home.join(rest.trim_start_matches('/')),
        );
        // `"$HOME/"` is how xdg-user-dirs says the directory is unset.
        (dir.is_absolute() && dir != home).then_some(dir)
    })
}

#[cfg(target_os = "macos")]
fn resolve_for_os(id: &str) -> PlatformPaths {
    let home = home_dir().unwrap_or_else(|| PathBuf::from("/"));
    let lib = home.join("Library");
    let app_support = lib.join("Application Support").join(id);
    let caches = lib.join("Caches").join(id);
    let prefs = lib.join("Preferences").join(id);
    PlatformPaths {
        data_dir: app_support.clone(),
        data_local_dir: app_support.clone(),
        config_dir: app_support.clone(),
        config_local_dir: app_support.clone(),
        cache_dir: caches,
        state_dir: app_support,
        preference_dir: prefs,
        documents_dir: home.join("Documents"),
        download_dir: home.join("Downloads"),
        runtime_dir: std::env::temp_dir(),
        temp_dir: std::env::temp_dir(),
    }
}

#[cfg(target_os = "windows")]
fn resolve_for_os(id: &str) -> PlatformPaths {
    let appdata = env_path("APPDATA")
        .unwrap_or_else(|| home_dir().unwrap_or_default().join("AppData/Roaming"));
    let localappdata = env_path("LOCALAPPDATA")
        .unwrap_or_else(|| home_dir().unwrap_or_default().join("AppData/Local"));
    let userprofile = env_path("USERPROFILE").unwrap_or_else(|| home_dir().unwrap_or_default());
    let roaming = appdata.join(id);
    let local = localappdata.join(id);
    PlatformPaths {
        data_dir: roaming.join("data"),
        data_local_dir: local.join("data"),
        config_dir: roaming.join("config"),
        config_local_dir: local.join("config"),
        cache_dir: local.join("cache"),
        state_dir: local.join("state"),
        preference_dir: roaming.join("config"),
        documents_dir: userprofile.join("Documents"),
        download_dir: userprofile.join("Downloads"),
        runtime_dir: std::env::temp_dir(),
        temp_dir: std::env::temp_dir(),
    }
}

/// Fallback for platforms that never see this branch (Android / iOS
/// install their own [`PlatformPaths`]). Kept so `cargo check` on
/// unusual targets still compiles.
#[cfg(not(any(target_os = "linux", target_os = "macos", target_os = "windows")))]
fn resolve_for_os(_id: &str) -> PlatformPaths {
    let tmp = std::env::temp_dir();
    PlatformPaths {
        data_dir: tmp.clone(),
        data_local_dir: tmp.clone(),
        config_dir: tmp.clone(),
        config_local_dir: tmp.clone(),
        cache_dir: tmp.clone(),
        state_dir: tmp.clone(),
        preference_dir: tmp.clone(),
        documents_dir: tmp.clone(),
        download_dir: tmp.clone(),
        runtime_dir: tmp.clone(),
        temp_dir: tmp,
    }
}

#[cfg(any(target_os = "linux", target_os = "macos", target_os = "windows"))]
fn home_dir() -> Option<PathBuf> {
    #[cfg(target_os = "windows")]
    {
        env_path("USERPROFILE")
            .or_else(|| {
                env_path("HOMEDRIVE")
                    .zip(env_path("HOMEPATH"))
                    .map(join_pair)
            })
            .or_else(|| env_path("USERNAME").map(|user| PathBuf::from("C:\\Users").join(user)))
    }
    #[cfg(not(target_os = "windows"))]
    {
        env_path("HOME").or_else(home_from_subprocess)
    }
}

#[cfg(any(target_os = "linux", target_os = "macos"))]
fn home_from_subprocess() -> Option<PathBuf> {
    if let Some(user) = std::env::var_os("USER").filter(|v| !v.is_empty()) {
        return Some(user_home_root().join(user));
    }
    if let Some(root) = home_from_id() {
        return Some(root);
    }
    home_from_whoami()
}

#[cfg(any(target_os = "linux", target_os = "macos"))]
fn user_home_root() -> PathBuf {
    #[cfg(target_os = "macos")]
    {
        PathBuf::from("/Users")
    }
    #[cfg(target_os = "linux")]
    {
        PathBuf::from("/home")
    }
}

#[cfg(any(target_os = "linux", target_os = "macos"))]
fn home_from_id() -> Option<PathBuf> {
    let out = std::process::Command::new("id").arg("-u").output().ok()?;
    if !out.status.success() {
        return None;
    }
    let uid: i32 = String::from_utf8_lossy(&out.stdout).trim().parse().ok()?;
    (uid == 0).then(|| PathBuf::from("/root"))
}

#[cfg(any(target_os = "linux", target_os = "macos"))]
fn home_from_whoami() -> Option<PathBuf> {
    let out = std::process::Command::new("whoami").output().ok()?;
    if !out.status.success() {
        return None;
    }
    let user = String::from_utf8_lossy(&out.stdout).trim().to_owned();
    (!user.is_empty()).then(|| user_home_root().join(user))
}

#[cfg(target_os = "windows")]
fn join_pair((a, b): (PathBuf, PathBuf)) -> PathBuf {
    a.join(b)
}

#[cfg(any(target_os = "linux", target_os = "macos", target_os = "windows"))]
fn env_path(name: &str) -> Option<PathBuf> {
    std::env::var_os(name)
        .filter(|v| !v.is_empty())
        .map(PathBuf::from)
}

#[cfg(all(test, target_os = "linux"))]
mod linux_tests {
    use super::*;

    #[test]
    fn xdg_overrides_take_precedence() {
        // Best-effort — respects the caller's real env, only reads.
        let paths = resolve_for_os("istmo.test.app");
        // Every path ends with the bundle id (except tmp/documents/runtime).
        assert!(paths.data_dir.ends_with("istmo.test.app"));
        assert!(paths.cache_dir.ends_with("istmo.test.app"));
        assert!(paths.config_dir.ends_with("istmo.test.app"));
    }

    #[test]
    fn user_dirs_expand_home_and_skip_unset_ones() {
        let home = std::path::Path::new("/home/me");
        let file = r#"# written by xdg-user-dirs-update
XDG_DESKTOP_DIR="$HOME/"
XDG_DOWNLOAD_DIR="$HOME/Descargas"
XDG_DOCUMENTS_DIR="/data/docs"
"#;
        assert_eq!(
            user_dir_in(file, "XDG_DOWNLOAD_DIR", home),
            Some(home.join("Descargas"))
        );
        assert_eq!(
            user_dir_in(file, "XDG_DOCUMENTS_DIR", home),
            Some(PathBuf::from("/data/docs"))
        );
        assert_eq!(user_dir_in(file, "XDG_DESKTOP_DIR", home), None);
        assert_eq!(user_dir_in(file, "XDG_MUSIC_DIR", home), None);
    }
}
