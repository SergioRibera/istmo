use std::collections::BTreeMap;
use std::path::PathBuf;

use wincode::config::Configuration;
use wincode::int_encoding::{LittleEndian, VarInt};
use wincode::len::BincodeLen;
use wincode::{ReadError as DecodeError, WriteError as EncodeError};

use crate::assets::AssetsPayload;
use crate::contract::{Contract, SharedTypes};
use crate::manifest::Manifest;
use crate::native_deps::NativeDeps;

/// Build-time handover between our own build scripts. Payloads are a few
/// KiB; the limit only keeps a broken `DEP_*` value from claiming memory.
type Codec = Configuration<true, { 64 << 20 }, BincodeLen, LittleEndian, VarInt>;

const fn codec() -> Codec {
    Codec::new()
}

/// Key of the payload carrying every contract of one crate. Cargo keeps
/// only the last value a build script prints per key, so a crate with
/// several `[[plugin]]` entries must hand them over in one payload.
pub const CONTRACTS_KEY: &str = "ISTMO_CONTRACTS";

pub const NATIVE_DEPS_KEY: &str = "ISTMO_NATIVE_DEPS";

pub const MANIFEST_KEY: &str = "ISTMO_MANIFEST";

pub const ASSETS_KEY: &str = "ISTMO_ASSETS";

/// Key of the payload a shared types crate (`istmo-media`) hands to the
/// plugins that depend on it: [`SharedTypes`], encoded like contracts
/// (same format byte).
pub const SHARED_TYPES_KEY: &str = "ISTMO_SHARED_TYPES";

#[derive(Debug)]
#[non_exhaustive]
pub enum HandoverError {
    InvalidHex,

    /// A contract payload written by an `istmo-build` with another
    /// contract format.
    ContractFormat {
        found: u8,
        expected: u8,
    },

    Decode(DecodeError),

    Encode(EncodeError),
}

impl std::fmt::Display for HandoverError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::InvalidHex => f.write_str("handover payload was not valid hex"),
            Self::ContractFormat { found, expected } => write!(
                f,
                "contract handover format {found}, this istmo-build reads {expected}: build \
                 every plugin crate with the same istmo-build version"
            ),
            Self::Decode(err) => write!(f, "handover decode: {err}"),
            Self::Encode(err) => write!(f, "handover encode: {err}"),
        }
    }
}

impl std::error::Error for HandoverError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Decode(err) => Some(err),
            Self::Encode(err) => Some(err),
            Self::InvalidHex | Self::ContractFormat { .. } => None,
        }
    }
}

/// Format of a [`CONTRACTS_KEY`] payload: its first byte. Bumped whenever
/// the encoding of [`Contract`] changes (2: `TypeRef::FrameSink`, 3:
/// `Contract::shared`).
pub const CONTRACTS_FORMAT: u8 = 3;

/// Hex payload for [`CONTRACTS_KEY`]: every contract of one crate.
///
/// # Errors
///
/// [`HandoverError::Encode`] when the contracts exceed the codec limit.
pub fn serialize_contracts(contracts: &[Contract]) -> Result<String, HandoverError> {
    let mut bytes = vec![CONTRACTS_FORMAT];
    bytes.extend(wincode::config::serialize(contracts, codec()).map_err(HandoverError::Encode)?);
    Ok(hex_encode(&bytes))
}

/// Inverse of [`serialize_contracts`].
///
/// # Errors
///
/// [`HandoverError::InvalidHex`] or [`HandoverError::Decode`] for a
/// payload that is not exactly one encoded contract list.
pub fn deserialize_contracts(hex: &str) -> Result<Vec<Contract>, HandoverError> {
    let bytes = hex_decode(hex)?;
    let Some((&format, body)) = bytes.split_first() else {
        return Err(HandoverError::ContractFormat {
            found: 0,
            expected: CONTRACTS_FORMAT,
        });
    };
    if format != CONTRACTS_FORMAT {
        return Err(HandoverError::ContractFormat {
            found: format,
            expected: CONTRACTS_FORMAT,
        });
    }
    wincode::config::deserialize_exact::<Vec<Contract>, _>(body, codec())
        .map_err(HandoverError::Decode)
}

pub fn serialize_native_deps(deps: &NativeDeps) -> Result<String, HandoverError> {
    let bytes = wincode::config::serialize(deps, codec()).map_err(HandoverError::Encode)?;
    Ok(hex_encode(&bytes))
}

pub fn deserialize_native_deps(hex: &str) -> Result<NativeDeps, HandoverError> {
    let bytes = hex_decode(hex)?;
    let deps = wincode::config::deserialize_exact::<NativeDeps, _>(&bytes, codec())
        .map_err(HandoverError::Decode)?;
    Ok(deps)
}

/// The build-script line [`emit_contracts`] prints: one
/// `cargo:ISTMO_CONTRACTS=<hex>` line carrying every contract of the
/// crate, read back as `DEP_<LINKS>_ISTMO_CONTRACTS`.
///
/// # Errors
///
/// [`HandoverError::Encode`] when the contracts exceed the codec limit.
pub fn contracts_handover_line(contracts: &[Contract]) -> Result<String, HandoverError> {
    Ok(format!(
        "cargo:{CONTRACTS_KEY}={}",
        serialize_contracts(contracts)?
    ))
}

/// Hex payload for [`SHARED_TYPES_KEY`].
///
/// # Errors
///
/// [`HandoverError::Encode`] when the types exceed the codec limit.
pub fn serialize_shared_types(shared: &SharedTypes) -> Result<String, HandoverError> {
    let mut bytes = vec![CONTRACTS_FORMAT];
    bytes.extend(wincode::config::serialize(shared, codec()).map_err(HandoverError::Encode)?);
    Ok(hex_encode(&bytes))
}

/// Inverse of [`serialize_shared_types`].
///
/// # Errors
///
/// A payload of another format, or one that does not decode.
pub fn deserialize_shared_types(hex: &str) -> Result<SharedTypes, HandoverError> {
    let bytes = hex_decode(hex)?;
    match bytes.split_first() {
        Some((&CONTRACTS_FORMAT, body)) => {
            wincode::config::deserialize_exact::<SharedTypes, _>(body, codec())
                .map_err(HandoverError::Decode)
        }
        Some((&found, _)) => Err(HandoverError::ContractFormat {
            found,
            expected: CONTRACTS_FORMAT,
        }),
        None => Err(HandoverError::ContractFormat {
            found: 0,
            expected: CONTRACTS_FORMAT,
        }),
    }
}

/// For the build script of a shared types crate (one with a `links` key).
///
/// Hands the `#[istmo::message]` types of `src/lib.rs` (and its modules)
/// to dependent plugins as group `group`, generated in Kotlin package
/// `kotlin_package`.
///
/// # Panics
///
/// When the types cannot be extracted or encoded, which fails the build.
pub fn emit_shared_types(group: &str, kotlin_package: &str) {
    let root = PathBuf::from(
        std::env::var_os("CARGO_MANIFEST_DIR")
            .expect("CARGO_MANIFEST_DIR is set for build scripts"),
    );
    let source = root.join("src/lib.rs");
    let shared = crate::extract::extract_shared_types(&source, group, kotlin_package)
        .unwrap_or_else(|err| panic!("istmo-build emit_shared_types(): {err}"));
    crate::directive::rerun_if_changed(&root.join("src"));
    let payload = serialize_shared_types(&shared).expect("serialize istmo shared types");
    println!("cargo:{SHARED_TYPES_KEY}={payload}");
}

/// The shared type groups of every dependency, by `links` name. A
/// payload that does not decode fails the build: a plugin would
/// otherwise lose types its contract needs.
#[must_use]
pub fn collect_dep_shared_types() -> Vec<SharedTypes> {
    shared_types_from(collect_env_payloads(SHARED_TYPES_KEY))
}

/// Decodes `(variable, payload)` pairs into groups. A group equal to one
/// already read is the same crate seen under a second name (Nix's
/// `buildRustCrate` also exports `DEP_<LINKS>_<VERSION>_<KEY>`), so it is
/// kept once.
fn shared_types_from<I>(vars: I) -> Vec<SharedTypes>
where
    I: IntoIterator<Item = (String, String)>,
{
    let mut groups: Vec<SharedTypes> = Vec::new();
    for (var, payload) in vars {
        let group = deserialize_shared_types(&payload)
            .unwrap_or_else(|err| panic!("istmo: cannot read {var}: {err}"));
        if !groups.contains(&group) {
            groups.push(group);
        }
    }
    groups
}

/// Hands `contracts` over to dependent build scripts as
/// `DEP_<LINKS>_ISTMO_CONTRACTS`. Call it once per build script with
/// every contract of the crate: Cargo keeps only the last value printed
/// for a key.
///
/// # Panics
///
/// When the contracts exceed the codec limit, which fails the build.
pub fn emit_contracts(contracts: &[Contract]) {
    let line = contracts_handover_line(contracts).expect("serialize istmo contracts");
    println!("{line}");
}

pub fn emit_native_deps(deps: &NativeDeps) {
    let payload = serialize_native_deps(deps).expect("serialize istmo native deps");
    println!("cargo:{NATIVE_DEPS_KEY}={payload}");
}

pub fn serialize_manifest(manifest: &Manifest) -> Result<String, HandoverError> {
    let bytes = wincode::config::serialize(manifest, codec()).map_err(HandoverError::Encode)?;
    Ok(hex_encode(&bytes))
}

pub fn deserialize_manifest(hex: &str) -> Result<Manifest, HandoverError> {
    let bytes = hex_decode(hex)?;
    let manifest = wincode::config::deserialize_exact::<Manifest, _>(&bytes, codec())
        .map_err(HandoverError::Decode)?;
    Ok(manifest)
}

pub fn emit_manifest(manifest: &Manifest) {
    let payload = serialize_manifest(manifest).expect("serialize istmo manifest");
    println!("cargo:{MANIFEST_KEY}={payload}");
}

pub fn serialize_assets(payload: &AssetsPayload) -> Result<String, HandoverError> {
    let bytes = wincode::config::serialize(payload, codec()).map_err(HandoverError::Encode)?;
    Ok(hex_encode(&bytes))
}

pub fn deserialize_assets(hex: &str) -> Result<AssetsPayload, HandoverError> {
    let bytes = hex_decode(hex)?;
    let payload = wincode::config::deserialize_exact::<AssetsPayload, _>(&bytes, codec())
        .map_err(HandoverError::Decode)?;
    Ok(payload)
}

pub fn emit_assets(payload: &AssetsPayload) {
    let encoded = serialize_assets(payload).expect("serialize istmo assets payload");
    println!("cargo:{ASSETS_KEY}={encoded}");
}

/// Every dep-advertised assets bundle as `(links, payload)` pairs
/// sorted by `links` for deterministic output.
#[must_use]
pub fn collect_dep_assets() -> Vec<(String, AssetsPayload)> {
    let mut out: Vec<(String, AssetsPayload)> = collect_env_payloads(ASSETS_KEY)
        .into_iter()
        .filter_map(|(var, payload)| match deserialize_assets(&payload) {
            Ok(p) => Some((links_name(&var, ASSETS_KEY), p)),
            Err(err) => {
                println!("cargo::warning=istmo assets handover decode failed for {var}: {err}");
                None
            }
        })
        .collect();
    out.sort_by(|a, b| a.0.cmp(&b.0));
    out
}

#[must_use]
pub fn collect_dep_manifests() -> Vec<Manifest> {
    collect_dep_manifests_by_links()
        .into_iter()
        .map(|(_, manifest)| manifest)
        .collect()
}

/// Like [`collect_dep_manifests`], paired with the `links` name of the
/// plugin crate that advertised each manifest (the `<LINKS>` in
/// `DEP_<LINKS>_ISTMO_MANIFEST`), sorted by that name.
#[must_use]
pub fn collect_dep_manifests_by_links() -> Vec<(String, Manifest)> {
    let mut out: Vec<(String, Manifest)> = collect_env_payloads(MANIFEST_KEY)
        .into_iter()
        .filter_map(|(var, payload)| match deserialize_manifest(&payload) {
            Ok(m) => Some((links_name(&var, MANIFEST_KEY), m)),
            Err(err) => {
                println!("cargo::warning=istmo handover decode failed for {var}: {err}");
                None
            }
        })
        .collect();
    out.sort_by(|a, b| a.0.cmp(&b.0));
    out
}

/// Platform directory a plugin crate ships under `native/`, advertised
/// by [`emit_manifest_metadata`](crate::emit_manifest_metadata) as
/// `DEP_<LINKS>_ISTMO_NATIVE_<PLATFORM>`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NativePlatform {
    Android,
    Ios,
    Macos,
}

impl NativePlatform {
    const fn env_key(self) -> &'static str {
        match self {
            Self::Android => "ISTMO_NATIVE_ANDROID",
            Self::Ios => "ISTMO_NATIVE_IOS",
            Self::Macos => "ISTMO_NATIVE_MACOS",
        }
    }
}

/// Every dependency's linked native directories as `(links, dir)` pairs,
/// sorted by `links` name so generated output is deterministic.
///
/// A crate hands over its `native/<platform>/` and those of its enabled
/// features (`native/features/<f>/<platform>/`, see [`crate::features`]):
/// it appears once per directory, base directory first.
#[must_use]
pub fn collect_dep_native_dirs(platform: NativePlatform) -> Vec<(String, PathBuf)> {
    native_dirs_from(collect_env_payloads(platform.env_key()), platform)
}

/// [`collect_dep_native_dirs`] over explicit `(variable, value)` pairs.
fn native_dirs_from(
    vars: Vec<(String, String)>,
    platform: NativePlatform,
) -> Vec<(String, PathBuf)> {
    let key = platform.env_key();
    let mut out: Vec<(String, PathBuf)> = vars
        .into_iter()
        .flat_map(|(var, dirs)| {
            let links = links_name(&var, key);
            // One path list per crate (`std::env::join_paths`); a single
            // directory reads back as itself.
            std::env::split_paths(&dirs)
                .filter(|dir| !dir.as_os_str().is_empty())
                .map(|dir| (links.clone(), dir))
                .collect::<Vec<_>>()
        })
        .collect();
    // Stable: a crate's directories keep their order.
    out.sort_by(|a, b| a.0.cmp(&b.0));
    out
}

fn links_name(var: &str, key: &str) -> String {
    var.strip_prefix("DEP_")
        .and_then(|rest| rest.strip_suffix(key))
        .and_then(|rest| rest.strip_suffix('_'))
        .unwrap_or(var)
        .to_owned()
}

/// Every dependency's contracts, ordered by the advertising crate's
/// `links` name (then by the crate's own order) so generated output does
/// not depend on env-var order.
///
/// A plugin id handed over twice by one crate keeps its first contract;
/// when two crates claim an id, the contract of the crate first by
/// `links` name is kept and a `cargo::warning` names both. A payload
/// that fails to decode is skipped with a `cargo::warning`.
#[must_use]
pub fn collect_dep_contracts() -> Vec<Contract> {
    collect_contracts_from(std::env::vars())
}

/// [`collect_dep_contracts`] over an explicit set of environment
/// variables instead of the build script's own.
#[must_use]
pub fn collect_contracts_from<I>(vars: I) -> Vec<Contract>
where
    I: IntoIterator<Item = (String, String)>,
{
    // Keyed by `links` name, so the result does not depend on the order
    // of `vars`; Cargo sets one variable per key and crate.
    let mut by_links: BTreeMap<String, (String, String)> = BTreeMap::new();
    for (var, payload) in vars {
        if let Some(links) = key_links(&var, CONTRACTS_KEY) {
            by_links.insert(links, (var, payload));
        }
    }

    let mut owners: BTreeMap<String, String> = BTreeMap::new();
    let mut out = Vec::new();
    for (links, (var, payload)) in by_links {
        // A contract that does not decode would silently drop a plugin's
        // generated code: stop the build instead.
        let contracts = deserialize_contracts(&payload)
            .unwrap_or_else(|err| panic!("istmo: cannot read {var}: {err}"));
        for contract in contracts {
            match owners.get(&contract.plugin_id) {
                None => {
                    owners.insert(contract.plugin_id.clone(), links.clone());
                    out.push(contract);
                }
                Some(owner) if *owner == links => {}
                Some(owner) => println!(
                    "cargo::warning=istmo: plugin `{}` is handed over by both `{owner}` and \
                     `{links}`; keeping the contract from `{owner}`",
                    contract.plugin_id,
                ),
            }
        }
    }
    out
}

/// `links` name of `DEP_<LINKS>_<key>`, or `None` for any other variable.
fn key_links(var: &str, key: &str) -> Option<String> {
    let links = var
        .strip_prefix("DEP_")?
        .strip_suffix(key)?
        .strip_suffix('_')?;
    (!links.is_empty()).then(|| links.to_owned())
}

fn warn_decode(var: &str, err: &HandoverError) {
    println!("cargo::warning=istmo handover decode failed for {var}: {err}");
}

/// Every dependency's native deps merged in `links`-name order, so
/// conflict resolution is deterministic.
#[must_use]
pub fn collect_dep_native_deps() -> NativeDeps {
    let mut out = NativeDeps::new();
    for (var, payload) in collect_env_payloads(NATIVE_DEPS_KEY) {
        match deserialize_native_deps(&payload) {
            Ok(deps) => {
                out.merge(deps);
            }
            Err(err) => warn_decode(&var, &err),
        }
    }
    out
}

/// `DEP_*_<key>` variables, sorted by name.
fn collect_env_payloads(key: &str) -> Vec<(String, String)> {
    let suffix = format!("_{key}");
    let mut out: Vec<(String, String)> = std::env::vars()
        .filter(|(k, _)| k.starts_with("DEP_") && k.ends_with(&suffix))
        .collect();
    out.sort();
    out
}

fn hex_encode(bytes: &[u8]) -> String {
    let mut out = String::with_capacity(bytes.len() * 2);
    for byte in bytes {
        let _ = std::fmt::Write::write_fmt(&mut out, format_args!("{byte:02X}"));
    }
    out
}

fn hex_decode(hex: &str) -> Result<Vec<u8>, HandoverError> {
    if !hex.len().is_multiple_of(2) {
        return Err(HandoverError::InvalidHex);
    }
    let mut out = Vec::with_capacity(hex.len() / 2);
    for chunk in hex.as_bytes().chunks(2) {
        let hi = hex_digit(chunk[0])?;
        let lo = hex_digit(chunk[1])?;
        out.push((hi << 4) | lo);
    }
    Ok(out)
}

const fn hex_digit(byte: u8) -> Result<u8, HandoverError> {
    match byte {
        b'0'..=b'9' => Ok(byte - b'0'),
        b'a'..=b'f' => Ok(byte - b'a' + 10),
        b'A'..=b'F' => Ok(byte - b'A' + 10),
        _ => Err(HandoverError::InvalidHex),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::contract::{Arg, Method, MethodKind, TypeRef};
    use crate::native_deps::{GradleCoord, GradleDep, GradleScope};

    #[test]
    fn a_crate_hands_over_its_base_and_feature_native_dirs() {
        let list = std::env::join_paths(["/p/vpn/native/ios", "/p/vpn/native/features/relay/ios"])
            .unwrap()
            .into_string()
            .unwrap();
        let dirs = native_dirs_from(
            vec![
                ("DEP_ISTMO_VPN_ISTMO_NATIVE_IOS".to_owned(), list),
                (
                    "DEP_ISTMO_A_ISTMO_NATIVE_IOS".to_owned(),
                    "/p/a/native/ios".to_owned(),
                ),
            ],
            NativePlatform::Ios,
        );
        assert_eq!(
            dirs,
            [
                ("ISTMO_A".to_owned(), PathBuf::from("/p/a/native/ios")),
                ("ISTMO_VPN".to_owned(), PathBuf::from("/p/vpn/native/ios")),
                (
                    "ISTMO_VPN".to_owned(),
                    PathBuf::from("/p/vpn/native/features/relay/ios")
                ),
            ]
        );
    }

    fn sample_contract() -> Contract {
        Contract {
            plugin_id: "com.example.roundtrip".to_owned(),
            type_name: "Echo".to_owned(),
            methods: vec![Method {
                name: "ping".to_owned(),
                kind: MethodKind::Unary,
                args: vec![Arg {
                    name: "msg".to_owned(),
                    ty: TypeRef::String,
                }],
                returns: TypeRef::String,
                error: None,
            }],
            init: None,
            shared: Vec::new(),
            types: vec![],
        }
    }

    #[test]
    fn contract_round_trip_matches_original() {
        let contracts = vec![sample_contract()];
        let hex = serialize_contracts(&contracts).expect("serialize");
        assert!(hex.chars().all(|c| c.is_ascii_hexdigit()));
        let back = deserialize_contracts(&hex).expect("deserialize");
        assert_eq!(back, contracts);
    }

    #[test]
    fn native_deps_round_trip_matches_original() {
        let mut deps = NativeDeps::new();
        deps.add_gradle(&GradleDep::new(
            GradleScope::Implementation,
            GradleCoord::new("androidx.core", "core-ktx", "1.13.0"),
        ));
        let hex = serialize_native_deps(&deps).expect("serialize");
        let back = deserialize_native_deps(&hex).expect("deserialize");
        assert_eq!(back, deps);
    }

    #[test]
    fn deserialize_reports_invalid_hex() {
        let err = deserialize_contracts("not-hex-at-all").expect_err("should fail");
        assert!(matches!(err, HandoverError::InvalidHex));
    }

    #[test]
    fn deserialize_reports_decode_failure_on_valid_hex_bad_bytes() {
        let hex = format!("{CONTRACTS_FORMAT:02x}DEADBEEF");
        let err = deserialize_contracts(&hex).expect_err("decode should fail");
        assert!(matches!(err, HandoverError::Decode(_)));
    }

    #[test]
    fn deserialize_refuses_trailing_bytes() {
        let hex = serialize_contracts(&[sample_contract()]).expect("serialize") + "00";
        let err = deserialize_contracts(&hex).expect_err("trailing byte");
        assert!(matches!(err, HandoverError::Decode(_)));
    }

    #[test]
    fn links_name_strips_prefix_and_key() {
        assert_eq!(
            links_name("DEP_ISTMO_SHARE_ISTMO_MANIFEST", MANIFEST_KEY),
            "ISTMO_SHARE"
        );
        assert_eq!(
            links_name(
                "DEP_PEN_ISTMO_NATIVE_ANDROID",
                NativePlatform::Android.env_key()
            ),
            "PEN"
        );
    }

    #[test]
    fn hex_decode_accepts_both_cases() {
        let upper = "48454C4C4F";
        let lower = "48454c4c4f";
        assert_eq!(hex_decode(upper).unwrap(), b"HELLO");
        assert_eq!(hex_decode(lower).unwrap(), b"HELLO");
    }

    #[test]
    fn shared_types_under_a_second_name_are_read_once() {
        let media = SharedTypes {
            group: "IstmoMedia".to_owned(),
            kotlin_package: "dev.istmo.media".to_owned(),
            types: vec![],
        };
        let other = SharedTypes {
            group: "IstmoMenu".to_owned(),
            ..media.clone()
        };
        let hex = |group: &SharedTypes| serialize_shared_types(group).expect("serialize");
        let groups = shared_types_from([
            ("DEP_ISTMO_MEDIA_ISTMO_SHARED_TYPES".to_owned(), hex(&media)),
            (
                "DEP_ISTMO_MEDIA_0_1_1_ALPHA_9_ISTMO_SHARED_TYPES".to_owned(),
                hex(&media),
            ),
            ("DEP_ISTMO_MENU_ISTMO_SHARED_TYPES".to_owned(), hex(&other)),
        ]);
        assert_eq!(groups, [media, other]);
    }
}
