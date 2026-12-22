//! `[[app.associated_domain]]` and `[app.site_association]` — verified
//! `https` links into the app.
//!
//! One declaration feeds every side:
//!
//! - **Android** — an `android:autoVerify="true"` `<intent-filter>` per
//!   domain for the launcher activity
//!   ([`ResolvedDomains::render_android_intent_filters`]), patched next to
//!   the `[[app.url_scheme]]` filters. Domains with `web_credentials`
//!   also get the `asset_statements` `<meta-data>` and string resource
//!   Credential Manager reads to share passwords with the site.
//! - **Apple** — `com.apple.developer.associated-domains` in the app's
//!   entitlements (`applinks:` and `webcredentials:` entries).
//! - **Server** — the files the site must serve at
//!   `https://<host>/.well-known/`: `assetlinks.json` (package name +
//!   signing certificate fingerprints) and `apple-app-site-association`
//!   (team id + bundle id), written under
//!   `<crate>/.istmo/site-association/<host>/.well-known/` on every app
//!   build ([`ResolvedDomains::write_site_files`]).
//!
//! Links that open the app reach Rust through the `istmo.deeplinks`
//! queue like custom-scheme links do (`DeepLinks` in `istmo-plugins`).
//!
//! Hosts, the team id and the fingerprints may come from the build
//! environment (see [`crate::env_value`]), so one source tree builds
//! for staging and production domains:
//!
//! ```toml
//! [[app.associated_domain]]
//! host = { env = "MYAPP_LINK_HOST", default = "links.example.com" }
//! paths = ["/r/", "/invite/"]
//! web_credentials = true
//!
//! [app.site_association]
//! apple_team_id = { env = "MYAPP_APPLE_TEAM_ID" }
//! android_sha256 = { env = "MYAPP_ANDROID_CERT_SHA256" }
//! ```

use std::fmt::Write as _;
use std::path::{Path, PathBuf};

use serde_json::{Value as Json, json};
use toml_edit::{Item, TableLike};

use crate::env_value::{EnvList, EnvLookup, EnvValue};
use crate::manifest::{ManifestError, expect_bool, expect_string, expect_table};

const DOMAIN_KEYS: &[&str] = &[
    "host",
    "paths",
    "app_links",
    "web_credentials",
    "apple_mode",
];
const SITE_KEYS: &[&str] = &["apple_team_id", "android_sha256"];

/// Entitlement holding the `applinks:` / `webcredentials:` entries.
pub const ASSOCIATED_DOMAINS_ENTITLEMENT: &str = "com.apple.developer.associated-domains";
/// Directory under the crate root that receives the server files.
pub const SITE_ASSOCIATION_DIR: &str = ".istmo/site-association";
/// Android string resource holding the Digital Asset Links statements.
pub const ASSET_STATEMENTS_RESOURCE: &str = "istmo_asset_statements";
/// File of [`ASSET_STATEMENTS_RESOURCE`] under the generated `res/`.
const ASSET_STATEMENTS_FILE: &str = "values/istmo_asset_statements.xml";

const HANDLE_ALL_URLS: &str = "delegate_permission/common.handle_all_urls";
const GET_LOGIN_CREDS: &str = "delegate_permission/common.get_login_creds";

/// `?mode=` of an Apple associated-domains entry.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AppleMode {
    /// Only devices in developer mode, any TLS certificate, apps signed
    /// with a development profile.
    Developer,
    /// Only devices managed by an MDM profile.
    Managed,
    /// Both of the above.
    DeveloperManaged,
}

impl AppleMode {
    fn parse(raw: &str) -> Option<Self> {
        match raw {
            "developer" => Some(Self::Developer),
            "managed" => Some(Self::Managed),
            "developer+managed" => Some(Self::DeveloperManaged),
            _ => None,
        }
    }

    const fn as_str(self) -> &'static str {
        match self {
            Self::Developer => "developer",
            Self::Managed => "managed",
            Self::DeveloperManaged => "developer+managed",
        }
    }
}

/// One `[[app.associated_domain]]` entry, as written.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AssociatedDomain {
    pub host: EnvValue,
    /// Path prefixes that open the app; empty = every path.
    pub paths: Vec<String>,
    /// Android App Links + Apple universal links (`applinks:`).
    pub app_links: bool,
    /// Shared credentials (`webcredentials:`, Android `get_login_creds`).
    pub web_credentials: bool,
    pub apple_mode: Option<AppleMode>,
}

impl AssociatedDomain {
    fn parse(table: &dyn TableLike) -> Result<Self, ManifestError> {
        for (name, _) in table.iter() {
            if !DOMAIN_KEYS.contains(&name) {
                return Err(ManifestError::UnknownKey {
                    key: format!("app.associated_domain.{name}"),
                });
            }
        }
        let host = table.get("host").ok_or(ManifestError::Missing {
            key: "app.associated_domain.host",
        })?;
        let paths = match table.get("paths") {
            Some(item) => parse_paths(item)?,
            None => Vec::new(),
        };
        let flag = |name: &str, key: &'static str, default: bool| {
            table
                .get(name)
                .map_or(Ok(default), |item| expect_bool(item, key))
        };
        let apple_mode = table
            .get("apple_mode")
            .map(|item| {
                let raw = expect_string(item, "app.associated_domain.apple_mode")?;
                AppleMode::parse(raw).ok_or_else(|| ManifestError::InvalidValue {
                    key: "app.associated_domain.apple_mode".to_owned(),
                    value: raw.to_owned(),
                    expected: "`developer`, `managed` or `developer+managed`",
                })
            })
            .transpose()?;
        let entry = Self {
            host: EnvValue::parse(host, "app.associated_domain.host")?,
            paths,
            app_links: flag("app_links", "app.associated_domain.app_links", true)?,
            web_credentials: flag(
                "web_credentials",
                "app.associated_domain.web_credentials",
                false,
            )?,
            apple_mode,
        };
        if !entry.app_links && !entry.web_credentials {
            return Err(ManifestError::InvalidValue {
                key: "app.associated_domain".to_owned(),
                value: "app_links = false, web_credentials = false".to_owned(),
                expected: "at least one of `app_links` / `web_credentials`",
            });
        }
        if !entry.app_links && !entry.paths.is_empty() {
            return Err(ManifestError::InvalidValue {
                key: "app.associated_domain.paths".to_owned(),
                value: entry.paths.join(", "),
                expected: "no paths when `app_links = false` (they only scope links)",
            });
        }
        Ok(entry)
    }
}

fn parse_paths(item: &Item) -> Result<Vec<String>, ManifestError> {
    let key = "app.associated_domain.paths";
    let array = item.as_array().ok_or_else(|| ManifestError::TypeMismatch {
        key: key.to_owned(),
        expected: "array of strings",
    })?;
    let mut paths: Vec<String> = Vec::new();
    for value in array {
        let path = value.as_str().ok_or_else(|| ManifestError::TypeMismatch {
            key: key.to_owned(),
            expected: "array of strings",
        })?;
        if !is_valid_path_prefix(path) {
            return Err(ManifestError::InvalidValue {
                key: key.to_owned(),
                value: path.to_owned(),
                expected: "a path prefix starting with `/`, without `*`, `?`, `#`, quotes or spaces",
            });
        }
        if !paths.iter().any(|p| p == path) {
            paths.push(path.to_owned());
        }
    }
    Ok(paths)
}

/// Literal path prefix: Android takes it as `pathPrefix`, Apple as a
/// component pattern, so the pattern characters of either are refused.
fn is_valid_path_prefix(path: &str) -> bool {
    path.starts_with('/')
        && path.chars().all(|c| {
            c.is_ascii_alphanumeric()
                || matches!(
                    c,
                    '/' | '-'
                        | '.'
                        | '_'
                        | '~'
                        | '!'
                        | '$'
                        | '&'
                        | '('
                        | ')'
                        | '+'
                        | ','
                        | ';'
                        | '='
                        | ':'
                        | '@'
                        | '%'
                )
        })
}

/// `[app.site_association]`: what the server files name besides the app id.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct SiteAssociation {
    /// Apple Developer Team ID (the App ID prefix).
    pub apple_team_id: Option<EnvValue>,
    /// SHA-256 fingerprints of the Android signing certificates (Play
    /// App Signing key, upload/debug keys).
    pub android_sha256: Option<EnvList>,
}

impl SiteAssociation {
    fn parse(item: &Item) -> Result<Self, ManifestError> {
        let table = expect_table(item, "app.site_association")?;
        for (name, _) in table.iter() {
            if !SITE_KEYS.contains(&name) {
                return Err(ManifestError::UnknownKey {
                    key: format!("app.site_association.{name}"),
                });
            }
        }
        Ok(Self {
            apple_team_id: table
                .get("apple_team_id")
                .map(|item| EnvValue::parse(item, "app.site_association.apple_team_id"))
                .transpose()?,
            android_sha256: table
                .get("android_sha256")
                .map(|item| EnvList::parse(item, "app.site_association.android_sha256"))
                .transpose()?,
        })
    }
}

/// `[[app.associated_domain]]` + `[app.site_association]`, as written.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct AssociatedDomains {
    pub domains: Vec<AssociatedDomain>,
    pub site: SiteAssociation,
}

impl AssociatedDomains {
    /// Parse `app.associated_domain` (one table or an array of tables)
    /// and `app.site_association`.
    pub fn parse(domains: Option<&Item>, site: Option<&Item>) -> Result<Self, ManifestError> {
        let domains = match domains {
            None => Vec::new(),
            Some(item) => {
                if let Some(array) = item.as_array_of_tables() {
                    array
                        .iter()
                        .map(|table| AssociatedDomain::parse(table))
                        .collect::<Result<_, _>>()?
                } else {
                    vec![AssociatedDomain::parse(expect_table(
                        item,
                        "app.associated_domain",
                    )?)?]
                }
            }
        };
        Ok(Self {
            domains,
            site: site
                .map(SiteAssociation::parse)
                .transpose()?
                .unwrap_or_default(),
        })
    }

    #[must_use]
    pub const fn is_empty(&self) -> bool {
        self.domains.is_empty()
    }

    /// Read the environment values and validate every host, team id and
    /// fingerprint.
    pub fn resolve(&self, env: &mut dyn EnvLookup) -> Result<ResolvedDomains, ManifestError> {
        let mut domains: Vec<ResolvedDomain> = Vec::with_capacity(self.domains.len());
        for entry in &self.domains {
            let host = entry.host.resolve("app.associated_domain.host", env)?;
            if !is_valid_host(&host) {
                return Err(ManifestError::InvalidValue {
                    key: "app.associated_domain.host".to_owned(),
                    value: host,
                    expected: "a lowercase domain name such as `links.example.com` or \
                               `*.example.com`, without scheme, port or path",
                });
            }
            if domains.iter().any(|d| d.host == host) {
                return Err(ManifestError::InvalidValue {
                    key: "app.associated_domain.host".to_owned(),
                    value: host,
                    expected: "each host declared once",
                });
            }
            domains.push(ResolvedDomain {
                host,
                paths: entry.paths.clone(),
                app_links: entry.app_links,
                web_credentials: entry.web_credentials,
                apple_mode: entry.apple_mode,
            });
        }
        let apple_team_id = self
            .site
            .apple_team_id
            .as_ref()
            .map(|value| value.resolve("app.site_association.apple_team_id", env))
            .transpose()?
            .map(|id| {
                if id.len() == 10
                    && id
                        .chars()
                        .all(|c| c.is_ascii_uppercase() || c.is_ascii_digit())
                {
                    Ok(id)
                } else {
                    Err(ManifestError::InvalidValue {
                        key: "app.site_association.apple_team_id".to_owned(),
                        value: id,
                        expected: "a 10-character Apple Team ID (`A-Z`, `0-9`)",
                    })
                }
            })
            .transpose()?;
        let android_sha256 = self
            .site
            .android_sha256
            .as_ref()
            .map(|list| list.resolve(env))
            .unwrap_or_default()
            .iter()
            .map(|raw| {
                normalize_fingerprint(raw).ok_or_else(|| ManifestError::InvalidValue {
                    key: "app.site_association.android_sha256".to_owned(),
                    value: raw.clone(),
                    expected: "a SHA-256 certificate fingerprint (32 hex bytes, `:` optional)",
                })
            })
            .collect::<Result<Vec<_>, _>>()?;
        Ok(ResolvedDomains {
            domains,
            apple_team_id,
            android_sha256,
        })
    }
}

/// DNS name of lowercase LDH labels, at least two of them, optionally
/// behind a `*.` wildcard.
fn is_valid_host(host: &str) -> bool {
    let name = host.strip_prefix("*.").unwrap_or(host);
    let labels: Vec<&str> = name.split('.').collect();
    name.len() <= 253
        && labels.len() >= 2
        && labels.iter().all(|label| {
            (1..=63).contains(&label.len())
                && !label.starts_with('-')
                && !label.ends_with('-')
                && label
                    .chars()
                    .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-')
        })
}

/// `AB:CD:…` (uppercase, 32 bytes) from hex with or without `:`.
fn normalize_fingerprint(raw: &str) -> Option<String> {
    let hex: String = raw.chars().filter(|c| *c != ':').collect();
    if hex.len() != 64 || !hex.chars().all(|c| c.is_ascii_hexdigit()) {
        return None;
    }
    let upper = hex.to_ascii_uppercase();
    let pairs: Vec<&str> = (0..32)
        .filter_map(|i| upper.get(i * 2..i * 2 + 2))
        .collect();
    Some(pairs.join(":"))
}

/// One domain with its host read and validated.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ResolvedDomain {
    /// `links.example.com` or `*.example.com`.
    pub host: String,
    pub paths: Vec<String>,
    pub app_links: bool,
    pub web_credentials: bool,
    pub apple_mode: Option<AppleMode>,
}

impl ResolvedDomain {
    /// The host the server files are fetched from: a wildcard's root
    /// domain for Android; Apple fetches them from every subdomain.
    fn file_host(&self) -> &str {
        self.host.strip_prefix("*.").unwrap_or(&self.host)
    }

    fn apple_entry(&self, service: &str) -> String {
        let mode = self
            .apple_mode
            .map(|mode| format!("?mode={}", mode.as_str()))
            .unwrap_or_default();
        format!("{service}:{}{mode}", self.host)
    }
}

/// Every associated domain, ready to render.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ResolvedDomains {
    pub domains: Vec<ResolvedDomain>,
    pub apple_team_id: Option<String>,
    /// Normalized `AB:CD:…` fingerprints.
    pub android_sha256: Vec<String>,
}

impl ResolvedDomains {
    #[must_use]
    pub const fn is_empty(&self) -> bool {
        self.domains.is_empty()
    }

    fn shares_credentials(&self) -> bool {
        self.domains.iter().any(|d| d.web_credentials)
    }

    /// One verified `<intent-filter>` per app-links domain, for the
    /// activity that receives links. Both `http` and `https` are declared
    /// (Android's App Links rules); each filter names one host so the
    /// `<data>` elements never combine across domains.
    #[must_use]
    pub fn render_android_intent_filters(&self) -> String {
        let mut out = String::new();
        for domain in self.domains.iter().filter(|d| d.app_links) {
            out.push_str("<intent-filter android:autoVerify=\"true\">\n");
            out.push_str("    <action android:name=\"android.intent.action.VIEW\"/>\n");
            out.push_str("    <category android:name=\"android.intent.category.DEFAULT\"/>\n");
            out.push_str("    <category android:name=\"android.intent.category.BROWSABLE\"/>\n");
            out.push_str("    <data android:scheme=\"http\"/>\n");
            out.push_str("    <data android:scheme=\"https\"/>\n");
            let _ = writeln!(
                out,
                "    <data android:host=\"{}\"/>",
                crate::xml::escape(&domain.host)
            );
            for path in &domain.paths {
                let _ = writeln!(
                    out,
                    "    <data android:pathPrefix=\"{}\"/>",
                    crate::xml::escape(path)
                );
            }
            out.push_str("</intent-filter>\n");
        }
        out
    }

    /// The `asset_statements` `<meta-data>` for `<application>`, when a
    /// domain shares credentials.
    #[must_use]
    pub fn render_android_application_meta_data(&self) -> Option<String> {
        self.shares_credentials().then(|| {
            format!(
                "<meta-data android:name=\"asset_statements\" \
                 android:resource=\"@string/{ASSET_STATEMENTS_RESOURCE}\"/>\n"
            )
        })
    }

    /// `res/values/istmo_asset_statements.xml`: the statement list that
    /// includes each credential domain's `assetlinks.json`.
    #[must_use]
    pub fn render_android_asset_statements(&self) -> Option<String> {
        if !self.shares_credentials() {
            return None;
        }
        let includes: Vec<Json> = self
            .domains
            .iter()
            .filter(|d| d.web_credentials)
            .map(|d| json!({ "include": format!("https://{}/.well-known/assetlinks.json", d.file_host()) }))
            .collect();
        let statements = Json::Array(includes).to_string();
        // Android string resources treat `"` and `'` specially: escape
        // them with a backslash, then XML-escape the result.
        let escaped = statements
            .replace('\\', "\\\\")
            .replace('"', "\\\"")
            .replace('\'', "\\'");
        Some(format!(
            "<?xml version=\"1.0\" encoding=\"utf-8\"?>\n\
             <!-- GENERATED by istmo-build from [[app.associated_domain]] - DO NOT EDIT. -->\n\
             <resources>\n    <string name=\"{ASSET_STATEMENTS_RESOURCE}\" translatable=\"false\">{}</string>\n</resources>\n",
            crate::xml::escape(&escaped)
        ))
    }

    /// Write (or remove) the asset statements resource under `res_dir`.
    ///
    /// # Errors
    ///
    /// When the file cannot be written or removed.
    pub fn write_android_resources(&self, res_dir: &Path) -> std::io::Result<()> {
        let path = res_dir.join(ASSET_STATEMENTS_FILE);
        let Some(xml) = self.render_android_asset_statements() else {
            return match std::fs::remove_file(&path) {
                Err(err) if err.kind() != std::io::ErrorKind::NotFound => Err(err),
                _ => Ok(()),
            };
        };
        crate::fsx::write_if_changed(&path, xml.as_bytes()).map(|_| ())
    }

    /// `com.apple.developer.associated-domains` entries.
    #[must_use]
    pub fn apple_entitlement_entries(&self) -> Vec<String> {
        let mut out = Vec::new();
        for domain in &self.domains {
            if domain.app_links {
                out.push(domain.apple_entry("applinks"));
            }
            if domain.web_credentials {
                out.push(domain.apple_entry("webcredentials"));
            }
        }
        out
    }

    /// `assetlinks.json` for `domain`, or `None` without fingerprints.
    #[must_use]
    pub fn assetlinks_json(&self, domain: &ResolvedDomain, package: &str) -> Option<String> {
        if self.android_sha256.is_empty() {
            return None;
        }
        let mut relation = Vec::new();
        if domain.app_links {
            relation.push(HANDLE_ALL_URLS);
        }
        if domain.web_credentials {
            relation.push(GET_LOGIN_CREDS);
        }
        let statement = json!([{
            "relation": relation,
            "target": {
                "namespace": "android_app",
                "package_name": package,
                "sha256_cert_fingerprints": self.android_sha256,
            }
        }]);
        serde_json::to_string_pretty(&statement)
            .ok()
            .map(|text| text + "\n")
    }

    /// `apple-app-site-association` for `domain`, or `None` without a
    /// team id.
    #[must_use]
    pub fn apple_app_site_association(
        &self,
        domain: &ResolvedDomain,
        bundle_id: &str,
    ) -> Option<String> {
        let team = self.apple_team_id.as_ref()?;
        let app_id = format!("{team}.{bundle_id}");
        let mut root = serde_json::Map::new();
        if domain.app_links {
            let components: Vec<Json> = if domain.paths.is_empty() {
                vec![json!({ "/": "*" })]
            } else {
                domain
                    .paths
                    .iter()
                    .map(|prefix| json!({ "/": format!("{prefix}*") }))
                    .collect()
            };
            root.insert(
                "applinks".to_owned(),
                json!({ "details": [{ "appIDs": [app_id], "components": components }] }),
            );
        }
        if domain.web_credentials {
            root.insert("webcredentials".to_owned(), json!({ "apps": [app_id] }));
        }
        serde_json::to_string_pretty(&Json::Object(root))
            .ok()
            .map(|text| text + "\n")
    }

    /// Write the server files of every domain under
    /// `<root>/.istmo/site-association/<host>/.well-known/` and return
    /// the directory. `app_id` is the Android package name and the Apple
    /// bundle id; a file whose inputs are missing (no fingerprint, no
    /// team id) is skipped and removed.
    ///
    /// # Errors
    ///
    /// When a file cannot be written or removed.
    pub fn write_site_files(&self, root: &Path, app_id: &str) -> std::io::Result<PathBuf> {
        let dir = root.join(SITE_ASSOCIATION_DIR);
        if dir.is_dir() {
            std::fs::remove_dir_all(&dir)?;
        }
        for domain in &self.domains {
            let well_known = dir.join(domain.file_host()).join(".well-known");
            if let Some(json) = self.assetlinks_json(domain, app_id) {
                crate::fsx::write_if_changed(&well_known.join("assetlinks.json"), json.as_bytes())?;
            }
            if let Some(json) = self.apple_app_site_association(domain, app_id) {
                crate::fsx::write_if_changed(
                    &well_known.join("apple-app-site-association"),
                    json.as_bytes(),
                )?;
            }
        }
        crate::fsx::mark_generated_dir(&dir);
        Ok(dir)
    }
}

#[cfg(test)]
mod tests {
    use std::collections::HashMap;

    use toml_edit::DocumentMut;

    use super::*;

    const FP: &str = "14:6D:E9:83:C5:73:06:50:D8:EE:B9:95:2F:34:FC:64:16:A0:83:42:E6:1D:BE:A8:8A:04:96:B2:3F:CF:44:E5";

    fn parse(source: &str) -> Result<AssociatedDomains, ManifestError> {
        let doc: DocumentMut = source.parse().unwrap();
        AssociatedDomains::parse(
            doc.get("app").and_then(|a| a.get("associated_domain")),
            doc.get("app").and_then(|a| a.get("site_association")),
        )
    }

    fn resolve(source: &str, vars: &[(&str, &str)]) -> Result<ResolvedDomains, ManifestError> {
        let map: HashMap<String, String> = vars
            .iter()
            .map(|(k, v)| ((*k).to_owned(), (*v).to_owned()))
            .collect();
        let mut env = move |name: &str| map.get(name).cloned();
        parse(source)?.resolve(&mut env)
    }

    const FULL: &str = r#"
[[app.associated_domain]]
host = { env = "LINK_HOST", default = "links.example.com" }
paths = ["/r/", "/i/"]
web_credentials = true

[[app.associated_domain]]
host = "*.example.org"
apple_mode = "developer"

[app.site_association]
apple_team_id = "ABCDE12345"
android_sha256 = { env = "CERTS" }
"#;

    #[test]
    fn android_filters_verify_each_host_with_its_prefixes() {
        let resolved = resolve(FULL, &[]).unwrap();
        let xml = resolved.render_android_intent_filters();
        assert_eq!(xml.matches("android:autoVerify=\"true\"").count(), 2);
        assert!(xml.contains("<data android:host=\"links.example.com\"/>"));
        assert!(xml.contains("<data android:pathPrefix=\"/r/\"/>"));
        assert!(xml.contains("<data android:host=\"*.example.org\"/>"));
        assert_eq!(xml.matches("android:scheme=\"https\"").count(), 2);
        assert_eq!(xml.matches("android:scheme=\"http\"").count(), 2);
        let meta = resolved.render_android_application_meta_data().unwrap();
        assert!(meta.contains("@string/istmo_asset_statements"));
        let res = resolved.render_android_asset_statements().unwrap();
        assert!(res.contains(
            "[{\\&quot;include\\&quot;:\\&quot;https://links.example.com/.well-known/assetlinks.json\\&quot;}]"
        ));
    }

    #[test]
    fn env_overrides_the_host_and_apple_entries_follow() {
        let resolved = resolve(FULL, &[("LINK_HOST", "staging.example.com")]).unwrap();
        assert_eq!(
            resolved.apple_entitlement_entries(),
            [
                "applinks:staging.example.com",
                "webcredentials:staging.example.com",
                "applinks:*.example.org?mode=developer",
            ]
        );
    }

    #[test]
    fn server_files_name_the_app_and_its_certificates() {
        let fp_no_colons = FP.replace(':', "").to_ascii_lowercase();
        let resolved = resolve(FULL, &[("CERTS", &format!("{fp_no_colons},{FP}"))]).unwrap();
        assert_eq!(resolved.android_sha256, [FP, FP]);
        let first = &resolved.domains[0];
        let links: Json =
            serde_json::from_str(&resolved.assetlinks_json(first, "com.example.app").unwrap())
                .unwrap();
        assert_eq!(
            links[0]["relation"],
            json!([HANDLE_ALL_URLS, GET_LOGIN_CREDS])
        );
        assert_eq!(links[0]["target"]["package_name"], "com.example.app");
        let aasa: Json = serde_json::from_str(
            &resolved
                .apple_app_site_association(first, "com.example.app")
                .unwrap(),
        )
        .unwrap();
        assert_eq!(
            aasa["applinks"]["details"][0]["appIDs"],
            json!(["ABCDE12345.com.example.app"])
        );
        assert_eq!(
            aasa["applinks"]["details"][0]["components"],
            json!([{ "/": "/r/*" }, { "/": "/i/*" }])
        );
        assert_eq!(
            aasa["webcredentials"]["apps"],
            json!(["ABCDE12345.com.example.app"])
        );
        let wildcard = &resolved.domains[1];
        let aasa: Json = serde_json::from_str(
            &resolved
                .apple_app_site_association(wildcard, "com.example.app")
                .unwrap(),
        )
        .unwrap();
        assert_eq!(
            aasa["applinks"]["details"][0]["components"],
            json!([{ "/": "*" }])
        );
        assert!(aasa.get("webcredentials").is_none());
    }

    #[test]
    fn missing_inputs_skip_the_server_files() {
        let resolved =
            resolve("[[app.associated_domain]]\nhost = \"a.example.com\"\n", &[]).unwrap();
        let domain = &resolved.domains[0];
        assert!(resolved.assetlinks_json(domain, "com.x.y").is_none());
        assert!(
            resolved
                .apple_app_site_association(domain, "com.x.y")
                .is_none()
        );
        assert!(resolved.render_android_application_meta_data().is_none());
    }

    #[test]
    fn writes_the_server_tree() {
        let root = std::env::temp_dir().join(format!("istmo-site-assoc-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let resolved = resolve(FULL, &[("CERTS", FP)]).unwrap();
        let dir = resolved.write_site_files(&root, "com.example.app").unwrap();
        assert!(
            dir.join("links.example.com/.well-known/assetlinks.json")
                .is_file()
        );
        assert!(
            dir.join("example.org/.well-known/apple-app-site-association")
                .is_file()
        );
        std::fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn rejects_bad_values() {
        for host in [
            "https://a.example",
            "A.example.com",
            "localhost",
            "a.example.com:8443",
            "a.example.com/x",
            "-a.example.com",
        ] {
            let source = format!("[[app.associated_domain]]\nhost = \"{host}\"\n");
            assert!(
                matches!(
                    resolve(&source, &[]),
                    Err(ManifestError::InvalidValue { .. })
                ),
                "{host}"
            );
        }
        assert!(parse("[[app.associated_domain]]\nhost = \"a.b\"\npaths = [\"r/\"]\n").is_err());
        assert!(parse("[[app.associated_domain]]\nhost = \"a.b\"\npaths = [\"/r/*\"]\n").is_err());
        assert!(parse("[[app.associated_domain]]\nhost = \"a.b\"\nport = 1\n").is_err());
        assert!(parse("[[app.associated_domain]]\nhost = \"a.b\"\napple_mode = \"x\"\n").is_err());
        assert!(parse("[[app.associated_domain]]\nhost = \"a.b\"\napp_links = false\n").is_err());
        assert!(parse("[[app.associated_domain]]\npaths = []\n").is_err());
        let dup = "[[app.associated_domain]]\nhost = \"a.b\"\n[[app.associated_domain]]\nhost = \"a.b\"\n";
        assert!(resolve(dup, &[]).is_err());
        let team = "[[app.associated_domain]]\nhost = \"a.b\"\n[app.site_association]\napple_team_id = \"abc\"\n";
        assert!(resolve(team, &[]).is_err());
        let fp = "[[app.associated_domain]]\nhost = \"a.b\"\n[app.site_association]\nandroid_sha256 = [\"12:34\"]\n";
        assert!(resolve(fp, &[]).is_err());
        let unset = "[[app.associated_domain]]\nhost = { env = \"NOPE\" }\n";
        assert!(matches!(
            resolve(unset, &[]),
            Err(ManifestError::EnvUnset { .. })
        ));
    }
}
