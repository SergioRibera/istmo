//! iOS app extension targets added to the generated xcodegen fragment
//! (`istmo-plugins.yml`): a second process with its own Rust static
//! library, such as the packet tunnel provider of `istmo-vpn`.
//!
//! A plugin ships the Swift the extension compiles and names the
//! contracts whose generated code it needs:
//!
//! ```toml
//! [[ios_extension]]
//! point = "packet-tunnel"
//! principal_class = "IstmoPacketTunnelProvider"
//! sources = ["IstmoPacketTunnelProvider.swift", "TunnelBackendImpl.swift"] # under native/ios/
//! contracts = ["istmo.vpn.tunnel"]
//! ```
//!
//! The app asks for the target and names the crate it links:
//!
//! ```toml
//! [[app.ios_extension]]
//! point = "packet-tunnel"
//! crate = "../tunnel"                 # the crate's directory, relative to the app crate
//! name = "PacketTunnel"               # optional; default `<app dir>PacketTunnel`
//! bundle_id_suffix = "tunnel"         # optional; `<app id>.<suffix>`, default per point
//! app_groups = ["group.dev.example"]  # optional; on the extension and the app
//! principal_class = "MyProvider"      # optional; replaces the plugin's
//! sources = ["ios/Tunnel"]            # optional; more Swift, relative to the app crate
//! ```
//!
//! The target gets the listed sources, the `Generated` directories of the
//! named contracts, a generated `Info.plist` and entitlements under
//! `ios/.istmo/extensions/<name>/`, the app's `IstmoRuntime` package, the
//! point's frameworks, and a pre-build phase running the app's
//! `build-rust.sh` for the extension's crate (`ISTMO_RUST_*`). The app
//! target embeds it.

use std::fmt;
use std::fmt::Write as _;
use std::fs;
use std::path::{Component, Path, PathBuf};

use toml_edit::{DocumentMut, Item, TableLike};
use wincode::{SchemaRead, SchemaWrite};

use crate::manifest::{ManifestError, expect_array_of_tables, expect_string};
use crate::xml::escape;

const KNOWN_PLUGIN_KEYS: &[&str] = &["point", "principal_class", "sources", "contracts"];

const KNOWN_APP_KEYS: &[&str] = &[
    "point",
    "crate",
    "name",
    "bundle_id_suffix",
    "app_groups",
    "principal_class",
    "sources",
];

/// The kind of extension, as `NSExtensionPointIdentifier` names it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, SchemaWrite, SchemaRead)]
pub enum ExtensionPoint {
    /// `com.apple.networkextension.packet-tunnel`.
    PacketTunnel,
    /// `com.apple.networkextension.app-proxy`.
    AppProxy,
    /// `com.apple.networkextension.dns-proxy`.
    DnsProxy,
}

impl ExtensionPoint {
    const ALL: [Self; 3] = [Self::PacketTunnel, Self::AppProxy, Self::DnsProxy];

    /// The `point = "…"` spelling.
    #[must_use]
    pub const fn name(self) -> &'static str {
        match self {
            Self::PacketTunnel => "packet-tunnel",
            Self::AppProxy => "app-proxy",
            Self::DnsProxy => "dns-proxy",
        }
    }

    fn parse(raw: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|point| point.name() == raw)
    }

    /// `NSExtensionPointIdentifier`.
    #[must_use]
    pub const fn identifier(self) -> &'static str {
        match self {
            Self::PacketTunnel => "com.apple.networkextension.packet-tunnel",
            Self::AppProxy => "com.apple.networkextension.app-proxy",
            Self::DnsProxy => "com.apple.networkextension.dns-proxy",
        }
    }

    /// Default last component of the extension's bundle id.
    const fn default_bundle_suffix(self) -> &'static str {
        match self {
            Self::PacketTunnel => "tunnel",
            Self::AppProxy => "app-proxy",
            Self::DnsProxy => "dns-proxy",
        }
    }

    /// Default target name after the app's.
    const fn default_target_suffix(self) -> &'static str {
        match self {
            Self::PacketTunnel => "PacketTunnel",
            Self::AppProxy => "AppProxy",
            Self::DnsProxy => "DNSProxy",
        }
    }

    /// The entitlement the extension (and the app) must carry.
    const fn entitlement(self) -> (&'static str, &'static str) {
        match self {
            Self::PacketTunnel => (NETWORK_EXTENSION_KEY, "packet-tunnel-provider"),
            Self::AppProxy => (NETWORK_EXTENSION_KEY, "app-proxy-provider"),
            Self::DnsProxy => (NETWORK_EXTENSION_KEY, "dns-proxy"),
        }
    }

    const fn frameworks(self) -> &'static [&'static str] {
        match self {
            Self::PacketTunnel | Self::AppProxy | Self::DnsProxy => &["NetworkExtension.framework"],
        }
    }
}

const EXPECTED_POINTS: &str =
    "an extension point istmo-build knows: `packet-tunnel`, `app-proxy` or `dns-proxy`";

/// The Network Extension entitlement key; its array names the provider
/// kinds a target may host.
const NETWORK_EXTENSION_KEY: &str = "com.apple.developer.networking.networkextension";

/// A plugin's `[[ios_extension]]`: what it contributes to an extension
/// target of `point`.
#[derive(Debug, Clone, PartialEq, Eq, SchemaWrite, SchemaRead)]
pub struct PluginExtension {
    pub point: ExtensionPoint,
    /// The extension's principal class, defined in [`Self::sources`].
    pub principal_class: Option<String>,
    /// Files under one of the plugin's linked `native/ios/` directories
    /// (`native/ios/` or an enabled `native/features/<f>/ios/`).
    pub sources: Vec<String>,
    /// Plugin ids whose generated Swift the sources use.
    pub contracts: Vec<String>,
}

impl PluginExtension {
    /// Parse the plugin manifest's `[[ios_extension]]` array.
    pub(crate) fn parse_all(doc: &DocumentMut) -> Result<Vec<Self>, ManifestError> {
        let Some(item) = doc.get("ios_extension") else {
            return Ok(Vec::new());
        };
        expect_array_of_tables(item, "ios_extension")?
            .iter()
            .map(|table| Self::parse(table))
            .collect()
    }

    fn parse(table: &dyn TableLike) -> Result<Self, ManifestError> {
        reject_unknown(table, KNOWN_PLUGIN_KEYS, "ios_extension")?;
        let sources = string_list(table.get("sources"), "ios_extension.sources")?;
        if let Some(bad) = sources.iter().find(|s| !is_relative_inside(Path::new(s))) {
            return Err(ManifestError::InvalidValue {
                key: "ios_extension.sources".to_owned(),
                value: bad.clone(),
                expected: "a path under the plugin's native/ios/ directory",
            });
        }
        let contracts = string_list(table.get("contracts"), "ios_extension.contracts")?;
        if let Some(bad) = contracts.iter().find(|c| c.trim().is_empty()) {
            return Err(ManifestError::InvalidValue {
                key: "ios_extension.contracts".to_owned(),
                value: bad.clone(),
                expected: "a plugin id",
            });
        }
        Ok(Self {
            point: parse_point(table, "ios_extension.point")?,
            principal_class: optional_class(table, "ios_extension.principal_class")?,
            sources,
            contracts,
        })
    }
}

/// An app's `[[app.ios_extension]]`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AppExtension {
    pub point: ExtensionPoint,
    /// The extension crate's directory, relative to the app crate.
    pub crate_dir: PathBuf,
    pub name: Option<String>,
    pub bundle_id_suffix: Option<String>,
    pub app_groups: Vec<String>,
    pub principal_class: Option<String>,
    /// More sources, relative to the app crate.
    pub sources: Vec<PathBuf>,
}

impl AppExtension {
    /// Parse the `app.ios_extension` array.
    pub(crate) fn parse_all(item: &Item) -> Result<Vec<Self>, ManifestError> {
        let extensions: Vec<Self> = expect_array_of_tables(item, "app.ios_extension")?
            .iter()
            .map(|table| Self::parse(table))
            .collect::<Result<_, _>>()?;
        for (i, extension) in extensions.iter().enumerate() {
            let name = |e: &Self| e.name.clone().unwrap_or_else(|| e.point.name().to_owned());
            if extensions[..i].iter().any(|e| name(e) == name(extension)) {
                return Err(ManifestError::InvalidValue {
                    key: "app.ios_extension.name".to_owned(),
                    value: name(extension),
                    expected: "a name no other [[app.ios_extension]] uses",
                });
            }
        }
        Ok(extensions)
    }

    fn parse(table: &dyn TableLike) -> Result<Self, ManifestError> {
        reject_unknown(table, KNOWN_APP_KEYS, "app.ios_extension")?;
        let crate_dir = table
            .get("crate")
            .ok_or(ManifestError::Missing {
                key: "app.ios_extension.crate",
            })
            .and_then(|item| expect_string(item, "app.ios_extension.crate"))?;
        let name = optional_string(table, "name", "app.ios_extension.name")?;
        if let Some(name) = name.as_deref().filter(|n| !is_target_name(n)) {
            return Err(ManifestError::InvalidValue {
                key: "app.ios_extension.name".to_owned(),
                value: name.to_owned(),
                expected: "ASCII letters, digits, `_` or `-`",
            });
        }
        let bundle_id_suffix = optional_string(
            table,
            "bundle_id_suffix",
            "app.ios_extension.bundle_id_suffix",
        )?;
        if let Some(suffix) = bundle_id_suffix.as_deref().filter(|s| !is_bundle_suffix(s)) {
            return Err(ManifestError::InvalidValue {
                key: "app.ios_extension.bundle_id_suffix".to_owned(),
                value: suffix.to_owned(),
                expected: "dot-separated ASCII letters, digits or `-`",
            });
        }
        let app_groups = string_list(table.get("app_groups"), "app.ios_extension.app_groups")?;
        if let Some(bad) = app_groups
            .iter()
            .find(|g| !g.starts_with("group.") || g.len() <= 6)
        {
            return Err(ManifestError::InvalidValue {
                key: "app.ios_extension.app_groups".to_owned(),
                value: bad.clone(),
                expected: "an App Group id starting with `group.`",
            });
        }
        Ok(Self {
            point: parse_point(table, "app.ios_extension.point")?,
            crate_dir: PathBuf::from(crate_dir),
            name,
            bundle_id_suffix,
            app_groups,
            principal_class: optional_class(table, "app.ios_extension.principal_class")?,
            sources: string_list(table.get("sources"), "app.ios_extension.sources")?
                .into_iter()
                .map(PathBuf::from)
                .collect(),
        })
    }
}

/// The Rust crate an extension links, read from its `Cargo.toml`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ExtensionCrate {
    pub package: String,
    /// `[lib] name`, else the package name with `-` → `_`.
    pub lib_name: String,
    pub manifest_path: PathBuf,
}

impl ExtensionCrate {
    /// Read `<dir>/Cargo.toml`.
    ///
    /// # Errors
    /// [`ExtensionError::Crate`] when the manifest cannot be read or
    /// parsed, has no `[package] name`, or its `[lib] crate-type` lacks
    /// `staticlib`.
    pub fn read(dir: &Path) -> Result<Self, ExtensionError> {
        let manifest_path = dir.join("Cargo.toml");
        let fail = |detail: String| ExtensionError::Crate {
            path: manifest_path.clone(),
            detail,
        };
        let text = fs::read_to_string(&manifest_path).map_err(|err| fail(err.to_string()))?;
        let doc: DocumentMut = text
            .parse()
            .map_err(|err: toml_edit::TomlError| fail(err.to_string()))?;
        let package = doc
            .get("package")
            .and_then(|p| p.get("name"))
            .and_then(Item::as_str)
            .ok_or_else(|| fail("no [package] name".to_owned()))?
            .to_owned();
        let lib = doc.get("lib");
        let lib_name = lib
            .and_then(|l| l.get("name"))
            .and_then(Item::as_str)
            .map_or_else(|| package.replace('-', "_"), str::to_owned);
        let static_lib = lib
            .and_then(|l| l.get("crate-type"))
            .and_then(Item::as_array)
            .is_some_and(|types| types.iter().any(|t| t.as_str() == Some("staticlib")));
        if !static_lib {
            return Err(fail(
                "add \"staticlib\" to [lib] crate-type: the extension links it".to_owned(),
            ));
        }
        Ok(Self {
            package,
            lib_name,
            manifest_path,
        })
    }
}

/// One extension target, everything resolved.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ResolvedExtension {
    /// xcodegen target name and `ios/.istmo/extensions/<name>/`.
    pub name: String,
    pub point: ExtensionPoint,
    /// `None` when the app has no `[app] id`.
    pub bundle_id: Option<String>,
    pub app_groups: Vec<String>,
    pub principal_class: String,
    /// Source files and directories, absolute.
    pub sources: Vec<PathBuf>,
    pub rust: ExtensionCrate,
}

/// The plugin side of one extension, with the plugin crate's linked
/// `native/ios/` directories (base first, then enabled features).
#[derive(Debug, Clone)]
pub struct PluginExtensionDir<'a> {
    pub native_dirs: Vec<&'a Path>,
    pub extension: &'a PluginExtension,
}

impl PluginExtensionDir<'_> {
    /// `source` in the first directory holding it; under the first
    /// directory when none does (the build then names the missing file).
    fn source(&self, source: &str) -> PathBuf {
        self.native_dirs
            .iter()
            .map(|dir| dir.join(source))
            .find(|path| path.exists())
            .or_else(|| self.native_dirs.first().map(|dir| dir.join(source)))
            .unwrap_or_else(|| PathBuf::from(source))
    }
}

impl ResolvedExtension {
    /// Combine the app's request with what the linked plugins ship.
    /// `generated_dir` maps a plugin id to its generated Swift directory.
    ///
    /// # Errors
    /// [`ExtensionError::NoProvider`] when no linked plugin ships the
    /// point, [`ExtensionError::NoPrincipalClass`] when neither the app
    /// nor a plugin names one, [`ExtensionError::Crate`] for the
    /// extension crate, [`ExtensionError::UnknownContract`] for a contract
    /// with no generated Swift.
    pub fn resolve(
        app: &AppExtension,
        app_dir: &str,
        app_id: Option<&str>,
        crate_root: &Path,
        plugins: &[PluginExtensionDir<'_>],
        generated_dir: impl Fn(&str) -> Option<PathBuf>,
    ) -> Result<Self, ExtensionError> {
        let providers: Vec<_> = plugins
            .iter()
            .filter(|p| p.extension.point == app.point)
            .collect();
        if providers.is_empty() {
            return Err(ExtensionError::NoProvider { point: app.point });
        }
        let principal_class = app
            .principal_class
            .clone()
            .or_else(|| {
                providers
                    .iter()
                    .find_map(|p| p.extension.principal_class.clone())
            })
            .ok_or(ExtensionError::NoPrincipalClass { point: app.point })?;
        let mut sources = Vec::new();
        for provider in &providers {
            sources.extend(
                provider
                    .extension
                    .sources
                    .iter()
                    .map(|s| provider.source(s)),
            );
            for id in &provider.extension.contracts {
                let dir = generated_dir(id)
                    .ok_or_else(|| ExtensionError::UnknownContract { id: id.clone() })?;
                if !sources.contains(&dir) {
                    sources.push(dir);
                }
            }
        }
        sources.extend(app.sources.iter().map(|s| crate_root.join(s)));
        let suffix = app
            .bundle_id_suffix
            .as_deref()
            .unwrap_or_else(|| app.point.default_bundle_suffix());
        Ok(Self {
            name: app
                .name
                .clone()
                .unwrap_or_else(|| format!("{app_dir}{}", app.point.default_target_suffix())),
            point: app.point,
            bundle_id: app_id.map(|id| format!("{id}.{suffix}")),
            app_groups: app.app_groups.clone(),
            principal_class,
            sources,
            rust: ExtensionCrate::read(&crate_root.join(&app.crate_dir))?,
        })
    }

    /// The extension's `Info.plist`.
    #[must_use]
    pub fn info_plist(&self) -> String {
        let mut out = String::from(PLIST_HEAD);
        out.push_str("<dict>\n");
        for (key, value) in [
            ("CFBundleDevelopmentRegion", "$(DEVELOPMENT_LANGUAGE)"),
            ("CFBundleDisplayName", self.name.as_str()),
            ("CFBundleExecutable", "$(EXECUTABLE_NAME)"),
            ("CFBundleIdentifier", "$(PRODUCT_BUNDLE_IDENTIFIER)"),
            ("CFBundleInfoDictionaryVersion", "6.0"),
            ("CFBundleName", "$(PRODUCT_NAME)"),
            ("CFBundlePackageType", "$(PRODUCT_BUNDLE_PACKAGE_TYPE)"),
            ("CFBundleShortVersionString", "$(MARKETING_VERSION)"),
            ("CFBundleVersion", "$(CURRENT_PROJECT_VERSION)"),
        ] {
            plist_string(&mut out, 1, key, value);
        }
        out.push_str("    <key>NSExtension</key>\n    <dict>\n");
        plist_string(
            &mut out,
            2,
            "NSExtensionPointIdentifier",
            self.point.identifier(),
        );
        plist_string(
            &mut out,
            2,
            "NSExtensionPrincipalClass",
            &format!("$(PRODUCT_MODULE_NAME).{}", self.principal_class),
        );
        out.push_str("    </dict>\n</dict>\n</plist>\n");
        out
    }

    /// The extension's entitlements.
    #[must_use]
    pub fn entitlements(&self) -> String {
        let mut out = String::from(PLIST_HEAD);
        out.push_str("<dict>\n");
        let (key, value) = self.point.entitlement();
        plist_array(&mut out, key, &[value.to_owned()]);
        if !self.app_groups.is_empty() {
            plist_array(&mut out, APP_GROUPS_KEY, &self.app_groups);
        }
        out.push_str("</dict>\n</plist>\n");
        out
    }

    /// Frameworks the target links.
    #[must_use]
    pub const fn frameworks(&self) -> &'static [&'static str] {
        self.point.frameworks()
    }
}

/// The App Groups entitlement key.
pub const APP_GROUPS_KEY: &str = "com.apple.security.application-groups";

const PLIST_HEAD: &str = "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n\
<!DOCTYPE plist PUBLIC \"-//Apple//DTD PLIST 1.0//EN\" \"http://www.apple.com/DTDs/PropertyList-1.0.dtd\">\n\
<!-- GENERATED by istmo-build — DO NOT EDIT. -->\n\
<plist version=\"1.0\">\n";

fn plist_string(out: &mut String, depth: usize, key: &str, value: &str) {
    let indent = "    ".repeat(depth);
    writeln!(out, "{indent}<key>{}</key>", escape(key)).ok();
    writeln!(out, "{indent}<string>{}</string>", escape(value)).ok();
}

fn plist_array(out: &mut String, key: &str, values: &[String]) {
    writeln!(out, "    <key>{}</key>\n    <array>", escape(key)).ok();
    for value in values {
        writeln!(out, "        <string>{}</string>", escape(value)).ok();
    }
    out.push_str("    </array>\n");
}

/// Why an extension target cannot be generated.
#[derive(Debug)]
#[non_exhaustive]
pub enum ExtensionError {
    /// No linked plugin ships sources for the point.
    NoProvider { point: ExtensionPoint },
    /// Neither the app nor a plugin names the principal class.
    NoPrincipalClass { point: ExtensionPoint },
    /// A plugin names a contract with no generated Swift in this app.
    UnknownContract { id: String },
    /// The extension crate's `Cargo.toml` is unusable.
    Crate { path: PathBuf, detail: String },
}

impl fmt::Display for ExtensionError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::NoProvider { point } => write!(
                f,
                "no linked plugin ships an iOS `{}` extension; add the plugin that provides it",
                point.name()
            ),
            Self::NoPrincipalClass { point } => write!(
                f,
                "the iOS `{}` extension has no principal class; set `principal_class` in [[app.ios_extension]]",
                point.name()
            ),
            Self::UnknownContract { id } => {
                write!(
                    f,
                    "extension contract `{id}` has no generated Swift in this app"
                )
            }
            Self::Crate { path, detail } => write!(f, "{}: {detail}", path.display()),
        }
    }
}

impl std::error::Error for ExtensionError {}

fn reject_unknown(
    table: &dyn TableLike,
    known: &[&str],
    prefix: &str,
) -> Result<(), ManifestError> {
    for (name, _) in table.iter() {
        if !known.contains(&name) {
            return Err(ManifestError::UnknownKey {
                key: format!("{prefix}.{name}"),
            });
        }
    }
    Ok(())
}

fn parse_point(table: &dyn TableLike, key: &'static str) -> Result<ExtensionPoint, ManifestError> {
    let raw = table
        .get("point")
        .ok_or(ManifestError::Missing { key })
        .and_then(|item| expect_string(item, key))?;
    ExtensionPoint::parse(raw).ok_or_else(|| ManifestError::InvalidValue {
        key: key.to_owned(),
        value: raw.to_owned(),
        expected: EXPECTED_POINTS,
    })
}

fn optional_string(
    table: &dyn TableLike,
    name: &str,
    key: &'static str,
) -> Result<Option<String>, ManifestError> {
    table
        .get(name)
        .map(|item| expect_string(item, key).map(str::to_owned))
        .transpose()
}

fn optional_class(
    table: &dyn TableLike,
    key: &'static str,
) -> Result<Option<String>, ManifestError> {
    let class = optional_string(table, "principal_class", key)?;
    if let Some(class) = class.as_deref().filter(|c| !is_swift_identifier(c)) {
        return Err(ManifestError::InvalidValue {
            key: key.to_owned(),
            value: class.to_owned(),
            expected: "a Swift class name",
        });
    }
    Ok(class)
}

fn string_list(item: Option<&Item>, key: &'static str) -> Result<Vec<String>, ManifestError> {
    let Some(item) = item else {
        return Ok(Vec::new());
    };
    let mismatch = || ManifestError::TypeMismatch {
        key: key.to_owned(),
        expected: "array of strings",
    };
    item.as_array()
        .ok_or_else(mismatch)?
        .iter()
        .map(|value| value.as_str().map(str::to_owned).ok_or_else(mismatch))
        .collect()
}

fn is_relative_inside(path: &Path) -> bool {
    !path.as_os_str().is_empty()
        && path
            .components()
            .all(|c| matches!(c, Component::Normal(_) | Component::CurDir))
}

fn is_target_name(name: &str) -> bool {
    !name.is_empty()
        && name
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')
}

fn is_bundle_suffix(suffix: &str) -> bool {
    suffix.split('.').all(|part| {
        !part.is_empty() && part.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-')
    })
}

fn is_swift_identifier(name: &str) -> bool {
    let mut bytes = name.bytes();
    bytes
        .next()
        .is_some_and(|b| b.is_ascii_alphabetic() || b == b'_')
        && bytes.all(|b| b.is_ascii_alphanumeric() || b == b'_')
}

#[cfg(test)]
mod tests {
    use super::*;

    fn app(toml: &str) -> Result<Vec<AppExtension>, ManifestError> {
        let doc: DocumentMut = toml.parse().unwrap();
        AppExtension::parse_all(doc.get("ios_extension").unwrap())
    }

    fn plugin(toml: &str) -> Result<Vec<PluginExtension>, ManifestError> {
        PluginExtension::parse_all(&toml.parse().unwrap())
    }

    #[test]
    fn parses_a_plugin_extension() {
        let parsed = plugin(
            "[[ios_extension]]\npoint = \"packet-tunnel\"\nprincipal_class = \"P\"\n\
             sources = [\"P.swift\"]\ncontracts = [\"istmo.vpn.tunnel\"]\n",
        )
        .unwrap();
        assert_eq!(
            parsed,
            vec![PluginExtension {
                point: ExtensionPoint::PacketTunnel,
                principal_class: Some("P".into()),
                sources: vec!["P.swift".into()],
                contracts: vec!["istmo.vpn.tunnel".into()],
            }]
        );
    }

    #[test]
    fn rejects_bad_plugin_entries() {
        assert!(matches!(
            plugin("[[ios_extension]]\npoint = \"share\"\n"),
            Err(ManifestError::InvalidValue { .. })
        ));
        assert!(matches!(
            plugin("[[ios_extension]]\npoint = \"packet-tunnel\"\nsources = [\"../x.swift\"]\n"),
            Err(ManifestError::InvalidValue { .. })
        ));
        assert!(matches!(
            plugin("[[ios_extension]]\npoint = \"packet-tunnel\"\nextra = 1\n"),
            Err(ManifestError::UnknownKey { .. })
        ));
    }

    #[test]
    fn rejects_bad_app_entries() {
        assert!(matches!(
            app("[[ios_extension]]\npoint = \"packet-tunnel\"\n"),
            Err(ManifestError::Missing { .. })
        ));
        assert!(matches!(
            app(
                "[[ios_extension]]\npoint = \"packet-tunnel\"\ncrate = \"t\"\napp_groups = [\"dev.x\"]\n"
            ),
            Err(ManifestError::InvalidValue { .. })
        ));
        assert!(matches!(
            app("[[ios_extension]]\npoint = \"packet-tunnel\"\ncrate = \"t\"\nname = \"a b\"\n"),
            Err(ManifestError::InvalidValue { .. })
        ));
        assert!(matches!(
            app(
                "[[ios_extension]]\npoint = \"packet-tunnel\"\ncrate = \"t\"\nbundle_id_suffix = \"a..b\"\n"
            ),
            Err(ManifestError::InvalidValue { .. })
        ));
        assert!(matches!(
            app(
                "[[ios_extension]]\npoint = \"packet-tunnel\"\ncrate = \"a\"\n\
                 [[ios_extension]]\npoint = \"packet-tunnel\"\ncrate = \"b\"\n"
            ),
            Err(ManifestError::InvalidValue { .. })
        ));
    }

    fn scratch(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("istmo-ext-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn reads_the_extension_crate() {
        let dir = scratch("crate");
        fs::write(
            dir.join("Cargo.toml"),
            "[package]\nname = \"demo-tunnel\"\n[lib]\ncrate-type = [\"staticlib\"]\n",
        )
        .unwrap();
        let read = ExtensionCrate::read(&dir).unwrap();
        assert_eq!(read.package, "demo-tunnel");
        assert_eq!(read.lib_name, "demo_tunnel");
        fs::write(dir.join("Cargo.toml"), "[package]\nname = \"x\"\n").unwrap();
        assert!(matches!(
            ExtensionCrate::read(&dir),
            Err(ExtensionError::Crate { .. })
        ));
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn resolves_and_renders_a_packet_tunnel() {
        let root = scratch("resolve");
        fs::create_dir_all(root.join("tunnel")).unwrap();
        fs::write(
            root.join("tunnel/Cargo.toml"),
            "[package]\nname = \"demo-tunnel\"\n[lib]\nname = \"tun\"\ncrate-type = [\"staticlib\"]\n",
        )
        .unwrap();
        let app = app(
            "[[ios_extension]]\npoint = \"packet-tunnel\"\ncrate = \"tunnel\"\n\
             app_groups = [\"group.dev.demo\"]\n",
        )
        .unwrap()
        .remove(0);
        let shipped = PluginExtension {
            point: ExtensionPoint::PacketTunnel,
            principal_class: Some("IstmoPacketTunnelProvider".into()),
            sources: vec!["Provider.swift".into()],
            contracts: vec!["istmo.vpn.tunnel".into()],
        };
        let native = PathBuf::from("/plugins/vpn/native/ios");
        let resolved = ResolvedExtension::resolve(
            &app,
            "Demo",
            Some("dev.demo"),
            &root,
            &[PluginExtensionDir {
                native_dirs: vec![&native],
                extension: &shipped,
            }],
            |id| {
                (id == "istmo.vpn.tunnel")
                    .then(|| PathBuf::from("/ios/Demo/Plugins/Tunnel/Generated"))
            },
        )
        .unwrap();
        assert_eq!(resolved.name, "DemoPacketTunnel");
        assert_eq!(resolved.bundle_id.as_deref(), Some("dev.demo.tunnel"));
        assert_eq!(resolved.rust.lib_name, "tun");
        assert_eq!(
            resolved.sources,
            vec![
                native.join("Provider.swift"),
                PathBuf::from("/ios/Demo/Plugins/Tunnel/Generated")
            ]
        );
        let plist = resolved.info_plist();
        assert!(plist.contains(
            "<key>NSExtensionPointIdentifier</key>\n        <string>com.apple.networkextension.packet-tunnel</string>"
        ));
        assert!(
            plist.contains("<string>$(PRODUCT_MODULE_NAME).IstmoPacketTunnelProvider</string>")
        );
        let entitlements = resolved.entitlements();
        assert!(entitlements.contains("<string>packet-tunnel-provider</string>"));
        assert!(entitlements.contains("<string>group.dev.demo</string>"));

        let none = ResolvedExtension::resolve(&app, "Demo", None, &root, &[], |_| None);
        assert!(matches!(none, Err(ExtensionError::NoProvider { .. })));
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn resolves_proxy_extensions_with_sources_across_feature_dirs() {
        let root = scratch("proxy");
        let shared = root.join("vpn/native/features/flow-proxy/ios");
        let dns = root.join("vpn/native/features/dns-proxy/ios");
        fs::create_dir_all(&shared).unwrap();
        fs::create_dir_all(&dns).unwrap();
        fs::write(shared.join("Pump.swift"), "").unwrap();
        fs::write(dns.join("Dns.swift"), "").unwrap();
        fs::create_dir_all(root.join("ext")).unwrap();
        fs::write(
            root.join("ext/Cargo.toml"),
            "[package]\nname = \"demo-dns\"\n[lib]\ncrate-type = [\"staticlib\"]\n",
        )
        .unwrap();
        let app = app("[[ios_extension]]\npoint = \"dns-proxy\"\ncrate = \"ext\"\n")
            .unwrap()
            .remove(0);
        let shipped = PluginExtension {
            point: ExtensionPoint::DnsProxy,
            principal_class: Some("IstmoDNSProxyProvider".into()),
            sources: vec!["Pump.swift".into(), "Dns.swift".into()],
            contracts: Vec::new(),
        };
        let resolved = ResolvedExtension::resolve(
            &app,
            "Demo",
            Some("dev.demo"),
            &root,
            &[PluginExtensionDir {
                native_dirs: vec![&shared, &dns],
                extension: &shipped,
            }],
            |_| None,
        )
        .unwrap();
        let _ = fs::remove_dir_all(&root);
        assert_eq!(resolved.name, "DemoDNSProxy");
        assert_eq!(resolved.bundle_id.as_deref(), Some("dev.demo.dns-proxy"));
        assert_eq!(
            resolved.sources,
            [shared.join("Pump.swift"), dns.join("Dns.swift")]
        );
        assert!(
            resolved
                .info_plist()
                .contains("com.apple.networkextension.dns-proxy")
        );
        assert!(
            resolved
                .entitlements()
                .contains("<string>dns-proxy</string>")
        );
        assert_eq!(
            ExtensionPoint::parse("app-proxy"),
            Some(ExtensionPoint::AppProxy)
        );
        assert_eq!(
            ExtensionPoint::AppProxy.entitlement().1,
            "app-proxy-provider"
        );
    }
}
