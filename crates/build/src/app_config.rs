//! The `[app]` section of an app crate's `istmo.toml`.
//!
//! It answers two questions:
//!
//! - **Codegen** — where the generated Kotlin / Swift goes and which
//!   plugins get registered (`android_package`, `ios_app_dir`,
//!   `[[app.plugin]]`, …).
//! - **Identity** — the app id, display name, version, build number and
//!   launcher icon. `istmo.toml` is the single source of truth for them:
//!   the Gradle plugin (`io.github.sergioribera.istmo`) applies them to the Android
//!   project and the generated `ios/.istmo/Istmo.xcconfig` to the Xcode
//!   project, so neither `build.gradle.kts` nor `project.yml` repeat them.
//!
//! Parsing is strict: an unknown key or a value of the wrong shape fails
//! the build instead of being silently ignored.

use std::collections::HashMap;
use std::fmt;
use std::fs;
use std::path::{Path, PathBuf};

use toml_edit::{DocumentMut, Item, Table, Value};

use crate::app_actions::AppActionsConfig;
use crate::app_icon::IconConfig;
use crate::associated_domains::AssociatedDomains;
use crate::autostart::AutostartConfig;
use crate::document_types::DocumentTypes;
use crate::launcher_actions::LauncherActions;
use crate::manifest::{
    AndroidPermission, InfoPlistEntry, ManifestError, expect_bool, expect_integer, expect_string,
    expect_table, parse_android_permissions,
};
use crate::min_versions::{MinVersions, OsVersion};
use crate::notifications::AppNotifications;
use crate::url_schemes::UrlSchemes;

const KNOWN_APP_KEYS: &[&str] = &[
    "android",
    "android_package",
    "ios",
    "ios_app_dir",
    "ios_plugins_subdir",
    "auto_register",
    "rust_entry",
    "info_plist",
    "android_permissions",
    "plugin",
    "id",
    "name",
    "version",
    "build",
    "icon",
    "assets_dir",
    "document_type",
    "url_scheme",
    "associated_domain",
    "site_association",
    "launcher_action",
    "single_instance",
    "autostart",
    "actions",
    "notifications",
    "notification_channel",
    "ios_extension",
];

const KNOWN_APP_PLUGIN_KEYS: &[&str] = &["id", "type", "role", "platforms", "auto_register"];

/// Largest `versionCode` Google Play accepts.
const MAX_BUILD_NUMBER: i64 = 2_100_000_000;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Platform {
    Android,
    Ios,
}

impl Platform {
    fn parse(literal: &str) -> Option<Self> {
        match literal {
            "android" => Some(Self::Android),
            "ios" => Some(Self::Ios),
            _ => None,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Role {
    Host,
    Client,
}

impl Role {
    fn parse(literal: &str) -> Option<Self> {
        match literal {
            "host" => Some(Self::Host),
            "client" => Some(Self::Client),
            _ => None,
        }
    }
}

#[derive(Debug, Clone, Default)]
pub struct AppPluginOpts {
    pub role: Option<Role>,
    pub platforms: Option<Vec<Platform>>,
    /// `false` keeps the plugin out of `IstmoPluginRegistry`. `true` also
    /// registers it where istmo knows of no native backend (an app-local
    /// contract whose `<T>BackendImpl` the app writes itself).
    pub auto_register: Option<bool>,
}

/// Reverse-DNS application identifier, used as the Android
/// `applicationId` and the iOS `PRODUCT_BUNDLE_IDENTIFIER`.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct AppId(String);

impl AppId {
    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl TryFrom<&str> for AppId {
    type Error = ManifestError;

    /// Accepts at least two dot-separated segments, each starting with
    /// an ASCII letter and made of ASCII letters, digits and `_` — the
    /// intersection of what Android and Apple accept.
    fn try_from(raw: &str) -> Result<Self, Self::Error> {
        let valid_segment = |segment: &str| {
            let mut chars = segment.chars();
            chars.next().is_some_and(|c| c.is_ascii_alphabetic())
                && chars.all(|c| c.is_ascii_alphanumeric() || c == '_')
        };
        if raw.split('.').count() >= 2 && raw.split('.').all(valid_segment) {
            Ok(Self(raw.to_owned()))
        } else {
            Err(ManifestError::InvalidValue {
                key: "app.id".to_owned(),
                value: raw.to_owned(),
                expected: "a reverse-DNS id such as `com.example.app`",
            })
        }
    }
}

impl fmt::Display for AppId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

/// App identity keys of `[app]`, as written. Unset keys fall back to
/// Cargo metadata when resolved into an [`AppMetadata`].
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct AppIdentity {
    pub id: Option<AppId>,
    /// Display name (launcher label / `CFBundleDisplayName`).
    pub name: Option<String>,
    /// User-facing version. Defaults to the crate's `package.version`.
    pub version: Option<String>,
    /// Monotonic build number (`versionCode` / `CFBundleVersion`).
    pub build: Option<u32>,
    /// `[app.icon]`, paths relative to the crate root.
    pub icon: IconConfig,
}

/// Parsed `[app]` section.
#[derive(Debug, Clone, Default)]
pub struct AppConfig {
    pub android: Option<bool>,
    pub android_package: Option<String>,
    pub ios: Option<bool>,
    pub ios_app_dir: Option<String>,
    pub ios_plugins_subdir: Option<String>,
    pub auto_register: Option<bool>,
    /// Whether the crate exports a `#[istmo::mobile_app]` entry point.
    /// Unset means "detect from the crate sources".
    pub rust_entry: Option<bool>,
    pub per_plugin: HashMap<String, AppPluginOpts>,
    pub info_plist: Vec<InfoPlistEntry>,
    /// `android.permission.*` entries declared by the app itself,
    /// outside of any plugin — forced into the generated sidecar on
    /// top of the wired-plugin set. Useful when the app's own
    /// (non-plugin) code uses an Android permission.
    pub android_permissions: Vec<AndroidPermission>,
    pub identity: AppIdentity,
    /// Desktop asset root, baked into the binary via
    /// `cargo::rustc-env=ISTMO_APP_ASSETS_DIR`. Used as the second tier
    /// in the runtime resolution chain after the `ISTMO_ASSETS_DIR`
    /// env override. Absolute paths are used verbatim; relative paths
    /// are resolved against the crate root at emit time.
    pub assets_dir: Option<PathBuf>,
    /// `[[app.document_type]]`: the file types the app opens.
    pub document_types: DocumentTypes,
    /// `[[app.url_scheme]]`: the custom URL schemes the app answers.
    pub url_schemes: UrlSchemes,
    /// `[[app.associated_domain]]` + `[app.site_association]`: verified
    /// `https` links and shared credentials (values may come from the
    /// build environment; resolved when the build script runs).
    pub associated_domains: AssociatedDomains,
    /// `[[app.launcher_action]]`: the static launcher actions (icon
    /// paths relative to the crate).
    pub launcher_actions: LauncherActions,
    /// Desktop: forward documents opened while the app runs to the
    /// running instance. Unset means "on when `document_types` or
    /// `url_schemes` is not empty"; see [`Self::single_instance`].
    pub single_instance: Option<bool>,
    /// `[app.autostart]`: login-start marker and MSIX task id for the
    /// `istmo-autostart` plugin.
    pub autostart: AutostartConfig,
    /// `[app.actions]`: what the app offers with the `istmo-app-actions`
    /// plugin.
    pub actions: Option<AppActionsConfig>,
    /// `[app.notifications]` and `[[app.notification_channel]]` for the
    /// `istmo-notifications` plugin (paths relative to the crate).
    pub notifications: AppNotifications,
    /// `[[app.ios_extension]]`: iOS app extension targets the xcodegen
    /// fragment adds (see [`crate::ios_extension`]).
    pub ios_extensions: Vec<crate::ios_extension::AppExtension>,
}

impl AppConfig {
    /// Effective `[app] single_instance`: explicit value, else on when
    /// the app declares document types or URL schemes (a link opened
    /// while the app runs starts a second process that must forward it).
    #[must_use]
    pub fn single_instance(&self) -> bool {
        self.single_instance
            .unwrap_or_else(|| !self.document_types.is_empty() || !self.url_schemes.is_empty())
    }

    pub fn parse(source: &str) -> Result<Self, ManifestError> {
        let mut doc: DocumentMut = source.parse().map_err(ManifestError::Parse)?;
        crate::features::gate_document(&mut doc, &crate::features::FeatureSet::All)?;
        Self::from_document(&doc)
    }

    /// Read the `[app]` section of the `istmo.toml` at `path`. A missing
    /// file is an empty configuration, not an error.
    pub fn from_path(path: &Path) -> Result<Self, ManifestError> {
        match fs::read_to_string(path) {
            Ok(text) => Self::parse(&text),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(Self::default()),
            Err(error) => Err(ManifestError::Io {
                path: path.to_path_buf(),
                error,
            }),
        }
    }

    pub(crate) fn from_document(doc: &DocumentMut) -> Result<Self, ManifestError> {
        let Some(item) = doc.get("app") else {
            return Ok(Self::default());
        };
        let table = expect_table(item, "app")?;
        for (name, _) in table.iter() {
            if !KNOWN_APP_KEYS.contains(&name) {
                return Err(ManifestError::UnknownKey {
                    key: format!("app.{name}"),
                });
            }
        }
        let string = |key: &'static str, full: &'static str| {
            table
                .get(key)
                .map(|item| expect_string(item, full).map(str::to_owned))
                .transpose()
        };
        let boolean = |key: &'static str, full: &'static str| {
            table
                .get(key)
                .map(|item| expect_bool(item, full))
                .transpose()
        };
        let info_plist = match table.get("info_plist") {
            Some(item) => InfoPlistEntry::parse_table(
                expect_table(item, "app.info_plist")?,
                "app.info_plist",
            )?,
            None => Vec::new(),
        };
        let android_permissions = match table.get("android_permissions") {
            Some(item) => parse_android_permissions(item, "app.android_permissions")?,
            None => Vec::new(),
        };
        Ok(Self {
            android: boolean("android", "app.android")?,
            android_package: string("android_package", "app.android_package")?,
            ios: boolean("ios", "app.ios")?,
            ios_app_dir: string("ios_app_dir", "app.ios_app_dir")?,
            ios_plugins_subdir: string("ios_plugins_subdir", "app.ios_plugins_subdir")?,
            auto_register: boolean("auto_register", "app.auto_register")?,
            rust_entry: boolean("rust_entry", "app.rust_entry")?,
            per_plugin: parse_per_plugin(table.get("plugin"))?,
            info_plist,
            android_permissions,
            identity: AppIdentity {
                id: string("id", "app.id")?
                    .map(|id| AppId::try_from(id.as_str()))
                    .transpose()?,
                name: string("name", "app.name")?,
                version: string("version", "app.version")?,
                build: table.get("build").map(parse_build_number).transpose()?,
                icon: table
                    .get("icon")
                    .map(IconConfig::parse)
                    .transpose()?
                    .unwrap_or_default(),
            },
            assets_dir: string("assets_dir", "app.assets_dir")?.map(PathBuf::from),
            document_types: table
                .get("document_type")
                .map(DocumentTypes::parse)
                .transpose()?
                .unwrap_or_default(),
            url_schemes: table
                .get("url_scheme")
                .map(UrlSchemes::parse)
                .transpose()?
                .unwrap_or_default(),
            associated_domains: AssociatedDomains::parse(
                table.get("associated_domain"),
                table.get("site_association"),
            )?,
            launcher_actions: table
                .get("launcher_action")
                .map(LauncherActions::parse)
                .transpose()?
                .unwrap_or_default(),
            single_instance: boolean("single_instance", "app.single_instance")?,
            autostart: table
                .get("autostart")
                .map(AutostartConfig::parse)
                .transpose()?
                .unwrap_or_default(),
            actions: table
                .get("actions")
                .map(AppActionsConfig::parse)
                .transpose()?,
            notifications: AppNotifications::parse(
                table.get("notifications"),
                table.get("notification_channel"),
            )?,
            ios_extensions: table
                .get("ios_extension")
                .map(crate::ios_extension::AppExtension::parse_all)
                .transpose()?
                .unwrap_or_default(),
        })
    }
}

fn parse_build_number(item: &Item) -> Result<u32, ManifestError> {
    let raw = expect_integer(item, "app.build")?;
    if (1..=MAX_BUILD_NUMBER).contains(&raw) {
        u32::try_from(raw).map_err(|_| unreachable_build_number(raw))
    } else {
        Err(unreachable_build_number(raw))
    }
}

fn unreachable_build_number(raw: i64) -> ManifestError {
    ManifestError::InvalidValue {
        key: "app.build".to_owned(),
        value: raw.to_string(),
        expected: "an integer between 1 and 2100000000",
    }
}

fn parse_per_plugin(item: Option<&Item>) -> Result<HashMap<String, AppPluginOpts>, ManifestError> {
    let Some(item) = item else {
        return Ok(HashMap::new());
    };
    let tables: Vec<&Table> = if let Some(table) = item.as_table() {
        vec![table]
    } else if let Some(array) = item.as_array_of_tables() {
        array.iter().collect()
    } else {
        return Err(ManifestError::TypeMismatch {
            key: "app.plugin".to_owned(),
            expected: "table ([app.plugin]) or array of tables ([[app.plugin]])",
        });
    };
    tables
        .into_iter()
        .map(parse_plugin_opts)
        .collect::<Result<_, _>>()
}

fn parse_plugin_opts(table: &Table) -> Result<(String, AppPluginOpts), ManifestError> {
    for (name, _) in table {
        if !KNOWN_APP_PLUGIN_KEYS.contains(&name) {
            return Err(ManifestError::UnknownKey {
                key: format!("app.plugin.{name}"),
            });
        }
    }
    let key = match (table.get("id"), table.get("type")) {
        (Some(item), _) => expect_string(item, "app.plugin.id")?,
        (None, Some(item)) => expect_string(item, "app.plugin.type")?,
        (None, None) => {
            return Err(ManifestError::Missing {
                key: "app.plugin.id",
            });
        }
    };
    let role = table
        .get("role")
        .map(|item| {
            let literal = expect_string(item, "app.plugin.role")?;
            Role::parse(literal).ok_or_else(|| ManifestError::InvalidValue {
                key: "app.plugin.role".to_owned(),
                value: literal.to_owned(),
                expected: "`host` or `client`",
            })
        })
        .transpose()?;
    let platforms = table.get("platforms").map(parse_platforms).transpose()?;
    let auto_register = table
        .get("auto_register")
        .map(|item| expect_bool(item, "app.plugin.auto_register"))
        .transpose()?;
    Ok((
        key.to_owned(),
        AppPluginOpts {
            role,
            platforms,
            auto_register,
        },
    ))
}

fn parse_platforms(item: &Item) -> Result<Vec<Platform>, ManifestError> {
    let mismatch = || ManifestError::TypeMismatch {
        key: "app.plugin.platforms".to_owned(),
        expected: "array of strings",
    };
    let array = item.as_array().ok_or_else(mismatch)?;
    array
        .iter()
        .map(|value| {
            let Value::String(s) = value else {
                return Err(mismatch());
            };
            let literal = s.value();
            Platform::parse(literal).ok_or_else(|| ManifestError::InvalidValue {
                key: "app.plugin.platforms".to_owned(),
                value: literal.clone(),
                expected: "`android` or `ios`",
            })
        })
        .collect()
}

/// Crate facts the build script knows but `istmo.toml` does not repeat.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CrateInfo {
    /// Cargo package name (`-p` argument).
    pub package: String,
    pub version: String,
    /// Artifact stem: `lib<lib_name>.so` / `lib<lib_name>.a`.
    pub lib_name: String,
    /// `[lib] crate-type`, empty when the crate does not set it.
    pub crate_types: Vec<String>,
    pub manifest_dir: PathBuf,
}

impl CrateInfo {
    /// Build from the `CARGO_PKG_*` variables Cargo hands a build script
    /// plus the `[lib]` table of `<manifest_dir>/Cargo.toml`.
    #[must_use]
    pub fn from_build_env(manifest_dir: &Path) -> Self {
        let package = std::env::var("CARGO_PKG_NAME").unwrap_or_else(|_| "istmo-app".to_owned());
        let version = std::env::var("CARGO_PKG_VERSION").unwrap_or_else(|_| "0.0.0".to_owned());
        let lib_table = fs::read_to_string(manifest_dir.join("Cargo.toml"))
            .ok()
            .and_then(|text| text.parse::<DocumentMut>().ok())
            .and_then(|doc| doc.get("lib").and_then(Item::as_table).cloned());
        let lib_name = lib_table
            .as_ref()
            .and_then(|lib| lib.get("name"))
            .and_then(Item::as_str)
            .map_or_else(|| package.replace('-', "_"), str::to_owned);
        let crate_types = lib_table
            .as_ref()
            .and_then(|lib| lib.get("crate-type"))
            .and_then(Item::as_array)
            .map(|array| {
                array
                    .iter()
                    .filter_map(Value::as_str)
                    .map(str::to_owned)
                    .collect()
            })
            .unwrap_or_default();
        Self {
            package,
            version,
            lib_name,
            crate_types,
            manifest_dir: manifest_dir.to_path_buf(),
        }
    }

    #[must_use]
    pub fn has_crate_type(&self, crate_type: &str) -> bool {
        self.crate_types.iter().any(|t| t == crate_type)
    }

    /// Whether the package builds an executable: `src/main.rs`,
    /// `src/bin/` or a `[[bin]]` target — Cargo's own auto-discovery.
    #[must_use]
    pub fn has_binaries(&self) -> bool {
        let src = self.manifest_dir.join("src");
        src.join("main.rs").is_file()
            || src.join("bin").is_dir()
            || fs::read_to_string(self.manifest_dir.join("Cargo.toml"))
                .ok()
                .and_then(|text| text.parse::<DocumentMut>().ok())
                .is_some_and(|doc| doc.get("bin").is_some())
    }

    /// Whether any source file under `src/` carries a
    /// `#[istmo::mobile_app]` (or `#[mobile_app]`) attribute — i.e. the
    /// crate exports the `istmo_run_ios` entry point.
    #[must_use]
    pub fn declares_mobile_app(&self) -> bool {
        fn scan(dir: &Path) -> bool {
            let Ok(entries) = fs::read_dir(dir) else {
                return false;
            };
            entries.filter_map(Result::ok).any(|entry| {
                let path = entry.path();
                if path.is_dir() {
                    scan(&path)
                } else {
                    path.extension().is_some_and(|ext| ext == "rs")
                        && fs::read_to_string(&path).is_ok_and(|text| {
                            text.lines().any(|line| {
                                let line = line.trim_start();
                                line.starts_with("#[") && line.contains("mobile_app")
                            })
                        })
                }
            })
        }
        scan(&self.manifest_dir.join("src"))
    }
}

/// App identity with every Cargo fallback applied — what the native
/// projects actually receive.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AppMetadata {
    pub id: Option<AppId>,
    pub name: String,
    pub version: String,
    pub build: u32,
    /// `[app.icon]` with absolute paths.
    pub icon: IconConfig,
    pub min_android: Option<u32>,
    pub min_ios: Option<OsVersion>,
    pub krate: CrateInfo,
}

impl AppMetadata {
    #[must_use]
    pub fn resolve(identity: &AppIdentity, min_versions: &MinVersions, krate: CrateInfo) -> Self {
        Self {
            id: identity.id.clone(),
            name: identity
                .name
                .clone()
                .unwrap_or_else(|| krate.package.clone()),
            version: identity
                .version
                .clone()
                .unwrap_or_else(|| krate.version.clone()),
            build: identity.build.unwrap_or(1),
            icon: identity.icon.rooted(&krate.manifest_dir),
            min_android: min_versions.android,
            min_ios: min_versions.ios,
            krate,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn launcher_actions_are_parsed_and_checked() {
        let config = AppConfig::parse(
            "[[app.launcher_action]]\nid = \"compose\"\ntitle = \"New note\"\nurl = \"notes://compose\"\n",
        )
        .unwrap();
        assert_eq!(config.launcher_actions.iter().count(), 1);
        assert!(
            AppConfig::parse(
                "[[app.launcher_action]]\nid = \"a\"\ntitle = \"A\"\nurl = \"https://x\"\n"
            )
            .is_err()
        );
        assert!(
            AppConfig::parse("[app]\n")
                .unwrap()
                .launcher_actions
                .is_empty()
        );
    }

    #[test]
    fn single_instance_follows_document_types() {
        let plain = AppConfig::parse("[app]\nname = \"x\"\n").unwrap();
        assert!(!plain.single_instance());
        let with_docs =
            AppConfig::parse("[[app.document_type]]\nname = \"PDF\"\nextensions = [\"pdf\"]\n")
                .unwrap();
        assert!(with_docs.single_instance());
        let opted_out = AppConfig::parse(
            "[app]\nsingle_instance = false\n[[app.document_type]]\nname = \"PDF\"\nextensions = [\"pdf\"]\n",
        )
        .unwrap();
        assert!(!opted_out.single_instance());
    }

    #[test]
    fn missing_app_section_is_default() {
        let cfg = AppConfig::parse("[min_versions]\nandroid = 24\n").unwrap();
        assert!(cfg.android_package.is_none());
        assert_eq!(cfg.identity, AppIdentity::default());
    }

    #[test]
    fn parses_codegen_keys() {
        let cfg = AppConfig::parse(
            r#"
[app]
android_package = "com.example.app.generated"
ios_app_dir = "MyApp"
android = false
ios = true

[[app.plugin]]
id = "istmo.echo"
role = "client"
platforms = ["android"]
"#,
        )
        .unwrap();
        assert_eq!(
            cfg.android_package.as_deref(),
            Some("com.example.app.generated")
        );
        assert_eq!(cfg.ios_app_dir.as_deref(), Some("MyApp"));
        assert_eq!(cfg.android, Some(false));
        assert_eq!(cfg.ios, Some(true));
        let per = &cfg.per_plugin["istmo.echo"];
        assert_eq!(per.role, Some(Role::Client));
        assert_eq!(per.platforms.as_deref(), Some(&[Platform::Android][..]));
    }

    #[test]
    fn parses_identity() {
        let cfg = AppConfig::parse(
            r#"
[app]
id = "dev.istmo.demo"
name = "istmo demo"
version = "1.2.3"
build = 42

[app.icon]
image = "assets/icon.png"
"#,
        )
        .unwrap();
        assert_eq!(cfg.identity.id.unwrap().as_str(), "dev.istmo.demo");
        assert_eq!(cfg.identity.name.as_deref(), Some("istmo demo"));
        assert_eq!(cfg.identity.version.as_deref(), Some("1.2.3"));
        assert_eq!(cfg.identity.build, Some(42));
        assert_eq!(
            cfg.identity.icon.image,
            Some(PathBuf::from("assets/icon.png"))
        );
        assert!(cfg.identity.icon.android.is_none());
    }

    #[test]
    fn rejects_unknown_app_key() {
        let err = AppConfig::parse("[app]\nandorid_package = \"x.y\"\n").unwrap_err();
        assert!(
            matches!(err, ManifestError::UnknownKey { ref key } if key == "app.andorid_package")
        );
    }

    #[test]
    fn rejects_unknown_platform() {
        let err = AppConfig::parse("[[app.plugin]]\nid = \"a\"\nplatforms = [\"andriod\"]\n")
            .unwrap_err();
        assert!(matches!(err, ManifestError::InvalidValue { .. }));
    }

    #[test]
    fn rejects_bad_app_id() {
        for id in ["demo", "dev..demo", "dev.1demo", "dev.demo-app"] {
            let err = AppConfig::parse(&format!("[app]\nid = \"{id}\"\n")).unwrap_err();
            assert!(matches!(err, ManifestError::InvalidValue { .. }), "{id}");
        }
    }

    #[test]
    fn rejects_out_of_range_build() {
        for build in ["0", "-3", "2100000001"] {
            let err = AppConfig::parse(&format!("[app]\nbuild = {build}\n")).unwrap_err();
            assert!(matches!(err, ManifestError::InvalidValue { .. }), "{build}");
        }
    }

    #[test]
    fn rejects_wrong_type() {
        let err = AppConfig::parse("[app]\nauto_register = \"yes\"\n").unwrap_err();
        assert!(matches!(err, ManifestError::TypeMismatch { .. }));
    }

    fn krate() -> CrateInfo {
        CrateInfo {
            package: "my-app".to_owned(),
            version: "0.3.0".to_owned(),
            lib_name: "my_app".to_owned(),
            crate_types: vec!["cdylib".to_owned()],
            manifest_dir: PathBuf::from("/work/my-app"),
        }
    }

    #[test]
    fn metadata_falls_back_to_cargo() {
        let meta = AppMetadata::resolve(&AppIdentity::default(), &MinVersions::default(), krate());
        assert_eq!(meta.name, "my-app");
        assert_eq!(meta.version, "0.3.0");
        assert_eq!(meta.build, 1);
        assert!(meta.id.is_none());
        assert_eq!(meta.icon, IconConfig::default());
    }

    #[test]
    fn detects_binary_targets() {
        let root = std::env::temp_dir().join(format!("istmo-bins-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        fs::create_dir_all(root.join("src")).unwrap();
        fs::write(root.join("Cargo.toml"), "[package]\nname = \"p\"\n").unwrap();
        let info = CrateInfo {
            manifest_dir: root.clone(),
            ..krate()
        };
        assert!(!info.has_binaries());
        fs::write(
            root.join("Cargo.toml"),
            "[package]\nname = \"p\"\n[[bin]]\nname = \"p\"\npath = \"x.rs\"\n",
        )
        .unwrap();
        assert!(info.has_binaries());
        fs::write(root.join("Cargo.toml"), "[package]\nname = \"p\"\n").unwrap();
        fs::write(root.join("src/main.rs"), "fn main() {}").unwrap();
        assert!(info.has_binaries());
    }

    #[test]
    fn metadata_prefers_app_section() {
        let identity = AppIdentity {
            id: Some(AppId::try_from("com.example.app").unwrap()),
            name: Some("Example".to_owned()),
            version: Some("2.0.0".to_owned()),
            build: Some(7),
            icon: IconConfig {
                image: Some(PathBuf::from("icon.png")),
                desktop: None,
                android: None,
            },
        };
        let min = MinVersions {
            android: Some(26),
            ..MinVersions::default()
        };
        let meta = AppMetadata::resolve(&identity, &min, krate());
        assert_eq!(meta.name, "Example");
        assert_eq!(meta.version, "2.0.0");
        assert_eq!(meta.build, 7);
        assert_eq!(
            meta.icon.image,
            Some(PathBuf::from("/work/my-app/icon.png"))
        );
        assert_eq!(meta.min_android, Some(26));
    }
}
