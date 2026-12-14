//! Cargo features gating what a plugin crate hands to the app.
//!
//! A crate with several capabilities behind cargo features declares, in
//! its `istmo.toml`, which entries belong to which feature, and puts the
//! native files of each feature in a directory of its own:
//!
//! ```toml
//! [[plugin]]
//! id = "istmo.vpn.relay"
//! client_type = "::istmo_vpn::relay::RelayClient"
//! features = ["relay"]          # handed over only with `relay` on
//!
//! [[gradle]]
//! group = "androidx.activity"
//! artifact = "activity"
//! version = "1.8.1"
//! features = ["tunnel", "system-vpn"]   # any of them
//! ```
//!
//! ```text
//! native/android/                       always
//! native/ios/                           always
//! native/features/<feature>/android/    with <feature> on
//! native/features/<feature>/ios/
//! ```
//!
//! `features` is accepted on every table of the manifest (`[[plugin]]`,
//! `[[gradle]]`, `[[swift_package]]`, `[[ios_extension]]`, `[[assets]]`,
//! `[[app.…]]` entries, …): an entry whose features are all off is
//! dropped before the manifest is parsed, as if it were not written. A
//! feature directory brings everything a `native/<platform>/` directory
//! does: Kotlin / Swift sources, `AndroidManifest.xml`, `res/`,
//! `Info.plist.fragment`, `App.entitlements.fragment` and the sources an
//! `[[ios_extension]]` names.
//!
//! The selection is the crate's own cargo features, read by its build
//! script from `CARGO_FEATURE_*`: an app picks the native pieces it gets
//! by enabling the plugin crate's features in its `Cargo.toml`, nothing
//! else. Every name is checked against the crate's `[features]`, so a
//! typo fails the build instead of silently dropping an entry.
//!
//! With features in use, contract extraction also honours
//! `#[cfg(feature = "…")]` on items and modules: the contract of a gated
//! `[[plugin]]` entry carries the message types visible with that entry's
//! features on, so it does not depend on which other features the app
//! enabled. Crates that never write `features` keep the old behaviour
//! (every message type, `cfg` ignored).

use std::collections::BTreeSet;
use std::fs;
use std::path::{Path, PathBuf};

use syn::punctuated::Punctuated;
use syn::{Attribute, Meta, Token};
use toml_edit::{ArrayOfTables, DocumentMut, Item, Table, Value};

use crate::manifest::ManifestError;

/// The manifest key naming an entry's features.
pub const FEATURES_KEY: &str = "features";

/// Directory, under `native/`, holding one directory per feature.
pub const NATIVE_FEATURES_DIR: &str = "features";

/// Top-level array whose entries keep their `features` key, recorded on
/// [`PluginEntry::features`](crate::PluginEntry::features).
const PLUGIN_KEY: &str = "plugin";

/// The cargo features a manifest is read with.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub enum FeatureSet {
    /// Every feature on: the manifest describes the whole crate. What
    /// tools reading a plugin's `istmo.toml` outside its build see.
    #[default]
    All,
    /// Exactly these features on (names as cargo spells them in
    /// `CARGO_FEATURE_*`: upper case, `-` as `_`).
    Enabled(BTreeSet<String>),
}

impl FeatureSet {
    /// The features of the crate whose build script is running.
    #[must_use]
    pub fn from_env() -> Self {
        Self::from_vars(std::env::vars())
    }

    /// The features named by `CARGO_FEATURE_*` among `vars`.
    #[must_use]
    pub fn from_vars<I>(vars: I) -> Self
    where
        I: IntoIterator<Item = (String, String)>,
    {
        Self::Enabled(
            vars.into_iter()
                .filter_map(|(key, _)| key.strip_prefix("CARGO_FEATURE_").map(str::to_owned))
                .collect(),
        )
    }

    /// Exactly `names` on, spelled as in `Cargo.toml`.
    #[must_use]
    pub fn only<'a>(names: impl IntoIterator<Item = &'a str>) -> Self {
        Self::Enabled(names.into_iter().map(env_name).collect())
    }

    /// Whether feature `name` (as `Cargo.toml` spells it) is on.
    #[must_use]
    pub fn contains(&self, name: &str) -> bool {
        match self {
            Self::All => true,
            Self::Enabled(set) => set.contains(&env_name(name)),
        }
    }

    /// Whether an entry gated by `features` is kept: any of them is on.
    #[must_use]
    pub fn any(&self, features: &[String]) -> bool {
        features.iter().any(|f| self.contains(f))
    }

    /// The features of an entry gated by `features`, as seen with this
    /// set on: those of `features` that are on.
    #[must_use]
    pub fn restrict(&self, features: &[String]) -> Self {
        Self::only(
            features
                .iter()
                .filter(|f| self.contains(f))
                .map(String::as_str),
        )
    }

    /// Evaluate a `#[cfg(…)]` / `cfg_attr` predicate: `Some` when it only
    /// depends on features, `None` when it names anything else
    /// (`unix`, `target_os = …`), which the extractor cannot know.
    fn predicate(&self, meta: &Meta) -> Option<bool> {
        match meta {
            Meta::NameValue(nv) if nv.path.is_ident("feature") => match &nv.value {
                syn::Expr::Lit(syn::ExprLit {
                    lit: syn::Lit::Str(s),
                    ..
                }) => Some(self.contains(&s.value())),
                _ => None,
            },
            Meta::List(list) => {
                let args = list
                    .parse_args_with(Punctuated::<Meta, Token![,]>::parse_terminated)
                    .ok()?;
                let values: Vec<Option<bool>> = args.iter().map(|m| self.predicate(m)).collect();
                if list.path.is_ident("all") {
                    if values.contains(&Some(false)) {
                        Some(false)
                    } else {
                        values.iter().all(Option::is_some).then_some(true)
                    }
                } else if list.path.is_ident("any") {
                    if values.contains(&Some(true)) {
                        Some(true)
                    } else {
                        values.iter().all(Option::is_some).then_some(false)
                    }
                } else if list.path.is_ident("not") {
                    match values.as_slice() {
                        [Some(value)] => Some(!value),
                        _ => None,
                    }
                } else {
                    None
                }
            }
            _ => None,
        }
    }

    /// Whether an item with `attrs` is compiled out: one of its
    /// `#[cfg(…)]` is false with these features. Predicates that depend
    /// on anything but features keep the item.
    pub(crate) fn excludes(&self, attrs: &[Attribute]) -> bool {
        attrs
            .iter()
            .filter(|a| a.path().is_ident("cfg"))
            .filter_map(|a| a.parse_args::<Meta>().ok())
            .any(|meta| self.predicate(&meta) == Some(false))
    }
}

/// `CARGO_FEATURE_*` spelling of a feature name.
fn env_name(name: &str) -> String {
    name.to_ascii_uppercase().replace('-', "_")
}

/// What gating a manifest found.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Gating {
    /// Every feature name a `features` key used, kept or not.
    pub names: BTreeSet<String>,
}

impl Gating {
    /// Whether the manifest uses `features` at all.
    #[must_use]
    pub fn is_used(&self) -> bool {
        !self.names.is_empty()
    }
}

/// Drop every entry of `doc` whose features are all off, and the
/// `features` keys of what stays (except on top-level `[[plugin]]`
/// entries, which record them).
///
/// # Errors
/// [`ManifestError`] for a `features` value that is not a non-empty
/// array of non-empty strings.
pub fn gate_document(
    doc: &mut DocumentMut,
    features: &FeatureSet,
) -> Result<Gating, ManifestError> {
    let mut gating = Gating::default();
    gate_table(doc.as_table_mut(), "", features, &mut gating)?;
    Ok(gating)
}

fn gate_table(
    table: &mut Table,
    path: &str,
    features: &FeatureSet,
    gating: &mut Gating,
) -> Result<(), ManifestError> {
    let keys: Vec<String> = table.iter().map(|(k, _)| k.to_owned()).collect();
    for key in keys {
        let child_path = if path.is_empty() {
            key.clone()
        } else {
            format!("{path}.{key}")
        };
        let keep_key = path.is_empty() && key == PLUGIN_KEY;
        let Some(item) = table.get_mut(&key) else {
            continue;
        };
        let remove = match item {
            Item::Table(child) => {
                let kept = gate_entry(child, &child_path, features, gating, keep_key)?;
                if kept {
                    gate_table(child, &child_path, features, gating)?;
                }
                !kept
            }
            Item::ArrayOfTables(array) => {
                gate_array(array, &child_path, features, gating, keep_key)?;
                array.is_empty()
            }
            Item::None | Item::Value(_) => false,
        };
        if remove {
            table.remove(&key);
        }
    }
    Ok(())
}

fn gate_array(
    array: &mut ArrayOfTables,
    path: &str,
    features: &FeatureSet,
    gating: &mut Gating,
    keep_key: bool,
) -> Result<(), ManifestError> {
    let mut index = 0;
    while let Some(entry) = array.get_mut(index) {
        if gate_entry(entry, path, features, gating, keep_key)? {
            gate_table(entry, path, features, gating)?;
            index += 1;
        } else {
            array.remove(index);
        }
    }
    Ok(())
}

/// Whether `table` stays; strips its `features` key unless `keep_key`.
fn gate_entry(
    table: &mut Table,
    path: &str,
    features: &FeatureSet,
    gating: &mut Gating,
    keep_key: bool,
) -> Result<bool, ManifestError> {
    let Some(item) = table.get(FEATURES_KEY) else {
        return Ok(true);
    };
    let names = feature_list(item, &format!("{path}.{FEATURES_KEY}"))?;
    gating.names.extend(names.iter().cloned());
    let kept = features.any(&names);
    if !keep_key {
        table.remove(FEATURES_KEY);
    }
    Ok(kept)
}

/// A `features = ["…", …]` value.
///
/// # Errors
/// [`ManifestError::TypeMismatch`] / [`ManifestError::InvalidValue`].
pub(crate) fn feature_list(item: &Item, key: &str) -> Result<Vec<String>, ManifestError> {
    let mismatch = || ManifestError::TypeMismatch {
        key: key.to_owned(),
        expected: "a non-empty array of feature names",
    };
    let array = item.as_array().ok_or_else(mismatch)?;
    let names = array
        .iter()
        .map(|value| match value {
            Value::String(s) if is_feature_name(s.value()) => Ok(s.value().clone()),
            Value::String(s) => Err(ManifestError::InvalidValue {
                key: key.to_owned(),
                value: s.value().clone(),
                expected: "a cargo feature name",
            }),
            _ => Err(mismatch()),
        })
        .collect::<Result<Vec<_>, _>>()?;
    if names.is_empty() {
        return Err(mismatch());
    }
    Ok(names)
}

fn is_feature_name(name: &str) -> bool {
    !name.is_empty()
        && name
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '+' | '.'))
}

/// The directories of `crate_root` an app links for `platform`, existing
/// ones only: `native/<platform>/`, then
/// `native/features/<feature>/<platform>/` of every feature on.
#[must_use]
pub fn native_dirs(crate_root: &Path, platform: &str, features: &FeatureSet) -> Vec<PathBuf> {
    let native = crate_root.join("native");
    let base = native.join(platform);
    let mut dirs: Vec<PathBuf> = if base.is_dir() {
        vec![base]
    } else {
        Vec::new()
    };
    for feature in native_feature_names(crate_root) {
        let dir = native
            .join(NATIVE_FEATURES_DIR)
            .join(&feature)
            .join(platform);
        if features.contains(&feature) && dir.is_dir() {
            dirs.push(dir);
        }
    }
    dirs
}

/// Names of the directories under `native/features/`, sorted.
#[must_use]
pub fn native_feature_names(crate_root: &Path) -> Vec<String> {
    let Ok(entries) = fs::read_dir(crate_root.join("native").join(NATIVE_FEATURES_DIR)) else {
        return Vec::new();
    };
    let mut names: Vec<String> = entries
        .filter_map(Result::ok)
        .filter(|e| e.path().is_dir())
        .filter_map(|e| e.file_name().into_string().ok())
        .collect();
    names.sort();
    names
}

/// The feature names `<crate_root>/Cargo.toml` declares: `[features]`
/// keys and optional dependencies (their implicit features).
///
/// # Errors
/// [`ManifestError::Io`] / [`ManifestError::Parse`] for the manifest.
pub fn cargo_features(crate_root: &Path) -> Result<BTreeSet<String>, ManifestError> {
    let path = crate_root.join("Cargo.toml");
    let text = fs::read_to_string(&path).map_err(|error| ManifestError::Io { path, error })?;
    let doc: DocumentMut = text.parse().map_err(ManifestError::Parse)?;
    let mut names: BTreeSet<String> = doc
        .get("features")
        .and_then(Item::as_table_like)
        .map(|t| t.iter().map(|(k, _)| k.to_owned()).collect())
        .unwrap_or_default();
    let optional = |deps: Option<&Item>| -> Vec<String> {
        deps.and_then(Item::as_table_like)
            .map(|t| {
                t.iter()
                    .filter(|(_, dep)| dep.get("optional").and_then(Item::as_bool) == Some(true))
                    .map(|(k, _)| k.to_owned())
                    .collect()
            })
            .unwrap_or_default()
    };
    names.extend(optional(doc.get("dependencies")));
    if let Some(targets) = doc.get("target").and_then(Item::as_table_like) {
        for (_, target) in targets.iter() {
            names.extend(optional(target.get("dependencies")));
        }
    }
    Ok(names)
}

/// Feature names `istmo.toml` (`used`) or `native/features/` uses that
/// `Cargo.toml` does not declare.
#[must_use]
pub fn undeclared(
    declared: &BTreeSet<String>,
    used: &BTreeSet<String>,
    crate_root: &Path,
) -> Vec<String> {
    used.iter()
        .cloned()
        .chain(native_feature_names(crate_root))
        .filter(|name| !declared.contains(name))
        .collect::<BTreeSet<_>>()
        .into_iter()
        .collect()
}

#[cfg(test)]
mod tests {
    use std::fmt::Write as _;

    use super::*;

    /// `doc` as `path.key = value` lines (the parse-only `toml_edit` has
    /// no `Display`): strings bare, arrays of strings as `[a, b]`.
    fn dump(table: &Table, path: &str, out: &mut String) {
        for (key, item) in table {
            let path = if path.is_empty() {
                key.to_owned()
            } else {
                format!("{path}.{key}")
            };
            match item {
                Item::Table(t) => dump(t, &path, out),
                Item::ArrayOfTables(array) => {
                    for t in array {
                        dump(t, &path, out);
                    }
                }
                Item::Value(Value::String(v)) => {
                    writeln!(out, "{path} = {}", v.value()).unwrap();
                }
                Item::Value(Value::Array(a)) => {
                    let items: Vec<&str> = a.iter().filter_map(Value::as_str).collect();
                    writeln!(out, "{path} = [{}]", items.join(", ")).unwrap();
                }
                Item::Value(_) | Item::None => writeln!(out, "{path}").unwrap(),
            }
        }
    }

    fn gate(source: &str, features: &FeatureSet) -> (String, Gating) {
        let mut doc: DocumentMut = source.parse().unwrap();
        let gating = gate_document(&mut doc, features).unwrap();
        let mut out = String::new();
        dump(doc.as_table(), "", &mut out);
        (out, gating)
    }

    const MANIFEST: &str = r#"[[plugin]]
id = "a.base"

[[plugin]]
id = "a.relay"
features = ["relay"]

[[gradle]]
group = "g"
artifact = "x"
version = "1"
features = ["tunnel", "system-vpn"]

[[ios_extension]]
point = "packet-tunnel"
features = ["tunnel"]
"#;

    #[test]
    fn drops_entries_whose_features_are_off_and_keeps_plugin_features() {
        let (out, gating) = gate(MANIFEST, &FeatureSet::only(["system-vpn"]));
        assert!(out.contains("a.base"));
        assert!(!out.contains("a.relay"));
        // Kept through `system-vpn`, its `features` key stripped.
        assert!(out.contains("gradle.artifact = x"));
        assert!(!out.contains("gradle.features"));
        // An emptied array goes away entirely.
        assert!(!out.contains("ios_extension"));
        assert_eq!(
            gating.names.into_iter().collect::<Vec<_>>(),
            ["relay", "system-vpn", "tunnel"]
        );
    }

    #[test]
    fn plugin_entries_keep_their_features_key() {
        let (out, _) = gate(MANIFEST, &FeatureSet::All);
        assert!(out.contains("plugin.features = [relay]"));
        assert!(out.contains("ios_extension"));
    }

    #[test]
    fn a_manifest_without_features_is_untouched() {
        let source = "[plugin]\nid = \"a\"\n\n[[gradle]]\ngroup = \"g\"\nartifact = \"x\"\nversion = \"1\"\n";
        let (out, gating) = gate(source, &FeatureSet::only([]));
        assert_eq!(
            out,
            "plugin.id = a\ngradle.group = g\ngradle.artifact = x\ngradle.version = 1\n"
        );
        assert!(!gating.is_used());
    }

    #[test]
    fn single_tables_and_nested_arrays_are_gated() {
        let source = "[plugin]\nid = \"a\"\nfeatures = [\"x\"]\n\n[app]\n[[app.ios_extension]]\npoint = \"packet-tunnel\"\nfeatures = [\"y\"]\n";
        let (out, _) = gate(source, &FeatureSet::only(["y"]));
        assert!(!out.contains("plugin.id"));
        assert!(out.contains("packet-tunnel"));
        assert!(!out.contains("features"));
    }

    #[test]
    fn rejects_malformed_features() {
        for bad in [
            "features = []",
            "features = \"x\"",
            "features = [\"\"]",
            "features = [1]",
        ] {
            let mut doc: DocumentMut = format!("[[plugin]]\nid = \"a\"\n{bad}\n").parse().unwrap();
            assert!(gate_document(&mut doc, &FeatureSet::All).is_err(), "{bad}");
        }
    }

    #[test]
    fn reads_cargo_feature_vars() {
        let set = FeatureSet::from_vars([
            ("CARGO_FEATURE_DNS_SETTINGS".to_owned(), "1".to_owned()),
            ("CARGO_MANIFEST_DIR".to_owned(), "/x".to_owned()),
        ]);
        assert!(set.contains("dns-settings"));
        assert!(!set.contains("tunnel"));
    }

    #[test]
    fn evaluates_feature_predicates_only() {
        let set = FeatureSet::only(["relay"]);
        let file: syn::File = syn::parse_str(
            r#"
            #[cfg(feature = "relay")] struct A;
            #[cfg(feature = "tunnel")] struct B;
            #[cfg(not(feature = "tunnel"))] struct C;
            #[cfg(any(feature = "tunnel", feature = "relay"))] struct D;
            #[cfg(all(unix, feature = "tunnel"))] struct E;
            #[cfg(all(unix, feature = "relay"))] struct F;
            #[cfg(unix)] struct G;
            "#,
        )
        .unwrap();
        let excluded: Vec<bool> = file
            .items
            .iter()
            .map(|item| match item {
                syn::Item::Struct(s) => set.excludes(&s.attrs),
                _ => unreachable!(),
            })
            .collect();
        assert_eq!(excluded, [false, true, false, false, true, false, false]);
    }

    #[test]
    fn native_dirs_follow_the_enabled_features() {
        let root = std::env::temp_dir().join(format!("istmo-features-{}", std::process::id()));
        for dir in [
            "native/ios",
            "native/features/relay/ios",
            "native/features/tunnel/ios",
            "native/features/tunnel/android",
        ] {
            fs::create_dir_all(root.join(dir)).unwrap();
        }
        let ios = native_dirs(&root, "ios", &FeatureSet::only(["relay"]));
        let android = native_dirs(&root, "android", &FeatureSet::only(["relay"]));
        let all = native_dirs(&root, "ios", &FeatureSet::All);
        let _ = fs::remove_dir_all(&root);
        assert_eq!(
            ios,
            [
                root.join("native/ios"),
                root.join("native/features/relay/ios")
            ]
        );
        assert_eq!(android, Vec::<PathBuf>::new());
        assert_eq!(all.len(), 3);
    }

    #[test]
    fn names_missing_from_cargo_features_are_reported() {
        let root =
            std::env::temp_dir().join(format!("istmo-features-cargo-{}", std::process::id()));
        fs::create_dir_all(root.join("native/features/typo/ios")).unwrap();
        fs::write(
            root.join("Cargo.toml"),
            "[package]\nname = \"x\"\n\n[features]\ntunnel = []\n\n[dependencies]\n\
             extra = { version = \"1\", optional = true }\n",
        )
        .unwrap();
        let declared = cargo_features(&root).unwrap();
        let used: BTreeSet<String> = ["tunnel", "extra", "relay"].map(str::to_owned).into();
        let unknown = undeclared(&declared, &used, &root);
        let _ = fs::remove_dir_all(&root);
        assert_eq!(unknown, ["relay", "typo"]);
    }
}
