//! Build-script helpers for the [`istmo`](https://docs.rs/istmo)
//! framework.
//!
//! Plugin authors call the generators in this crate from a
//! `build.rs` to emit matching Kotlin and Swift bindings, aggregate
//! native-side dependencies, and hand off metadata to consuming apps
//! through Cargo's build-script `DEP_*` env-var mechanism.
//!
//! # Typical usage
//!
//! Most plugin crates only need the one-line
//! [`manifest::emit`] entry point plus [`extract_contract`] driven by
//! the `istmo.toml` manifest.
//!
//! ```ignore
//! fn main() {
//!     istmo_build::emit();
//! }
//! ```
//!
//! Downstream apps aggregate every plugin's contract and native-side
//! wiring by calling [`collect_dep_contracts`] +
//! [`collect_dep_native_deps`] plus [`emit_wiring_env`] so the
//! [`istmo::runtime!`](../../istmo_macros/macro.runtime.html) macro can
//! pick them up transparently.
//!
//! # Error policy
//!
//! The `emit` entry points run inside a build script, where panicking is
//! how the build fails. They split failures in two:
//!
//! - **Bad user configuration fails the build**, naming the file: a
//!   malformed or invalid `istmo.toml` (unknown keys, bad plugin ids or
//!   client types, duplicate `[[plugin]]` ids), unresolvable `[[assets]]`,
//!   an unreadable `[app.icon]` source, a contract that cannot be
//!   extracted, or a plugin requiring a newer OS than the app targets.
//! - **I/O on generated output only warns** (`cargo::warning`): a file
//!   istmo-build could not write into a directory it generates is
//!   retried on the next build, so the build carries on.
//!
//! Every generated file is written only when its contents change, so
//! repeated builds leave mtimes (and Gradle / Xcode up-to-date checks)
//! alone, and every input the pass reads is tracked with
//! `cargo:rerun-if-changed`.
//!
//! # Module map
//!
//! - [`contract`] — the [`Contract`] IR shared by every generator.
//! - [`extract`] — parse a plugin crate's `src/lib.rs` into a
//!   [`Contract`].
//! - [`manifest`] — parse `istmo.toml`; it also re-exports the [`emit`]
//!   build-script entry points.
//! - [`app_config`] — the app crate's `[app]` section: codegen targets
//!   and app identity (id, name, version, build, `[app.icon]`).
//! - [`handover`] — hex-encoded metadata piped between plugin
//!   `build.rs`es and consuming apps via `DEP_*` env vars.
//! - [`kotlin`] / [`kotlin_client`] / [`kotlin_host`] / [`kotlin_types`]
//!   — Kotlin code generators.
//! - [`swift`] / [`swift_host`] / [`swift_types`] — Swift generators.
//! - [`rust`] — Rust-side type generators (used by the plugin schema
//!   crate).
//! - [`native_deps`] — Gradle / `SwiftPM` dependency aggregation.
//! - [`ios`] — iOS background mode + entitlements contract.
//! - [`service`] / [`worker`] — Android service / worker artefacts.
//! - [`desktop`] — systemd unit (with typed identity and sandboxing),
//!   launchd plist, Windows sc.exe and XDG `.desktop` generators.
//! - [`entitlements`] — Apple entitlements plist builder.
//! - [`apple_plist`] — per-plugin `Info.plist` / entitlements fragments
//!   merged into the host app.
//! - [`min_versions`] — `[min_versions]` parsing and the app-floor
//!   check run from [`emit`].
//! - [`notifications`] — `[app.notifications]` and
//!   `[[app.notification_channel]]` for the `istmo-notifications` plugin.

#![doc(html_root_url = "https://docs.rs/istmo-build")]

pub mod android_project;
pub mod app_actions;
pub mod app_config;
pub mod app_icon;
pub mod apple_plist;
pub mod assets;
pub mod associated_domains;
pub mod autostart;
pub mod builtins;
mod codegen;
pub mod contract;
pub mod desktop;
mod directive;
pub mod doc_extract;
pub mod doctor;
pub mod document_types;
mod emit;
pub mod emit_app;
pub mod entitlements;
pub mod env_value;
pub mod extract;
pub mod features;
mod fsx;
pub mod handover;
pub mod ios;
pub mod ios_extension;
pub mod ios_project;
pub mod kotlin;
pub mod kotlin_client;
pub mod kotlin_host;
pub mod kotlin_types;
pub mod launcher_actions;
pub mod manifest;
pub mod min_versions;
pub mod native_deps;
pub mod notifications;
pub mod plugin_registry;
pub mod rust;
pub mod service;
pub mod swift;
pub mod swift_host;
pub mod swift_types;
pub mod url_schemes;
pub mod windows_resources;
pub mod wired_plugins;
pub mod worker;
mod xml;

pub use crate::app_config::{
    AppConfig, AppId, AppIdentity, AppMetadata, AppPluginOpts, CrateInfo, Platform, Role,
};
pub use crate::app_icon::{AdaptiveIconConfig, IconBackground, IconColor, IconConfig, IconLayer};
pub use crate::apple_plist::{
    ENTITLEMENTS_FRAGMENT, INFO_PLIST_FRAGMENT, MergeWarning, PlistFragmentError, PlistFragments,
};
pub use crate::assets::{AssetResolveError, AssetsPayload, ResolvedAsset, resolve_assets};
pub use crate::contract::{
    Arg, Contract, ContractError, EnumDef, EnumVariant, Field, Method, MethodKind, SharedTypes,
    StructDef, TypeDef, TypeRef,
};
pub use crate::desktop::{
    DesktopAppContract, DesktopServiceContract, RestartPolicy, ServiceContractError, ServiceScope,
    StartType, WindowsServiceArtifacts, generate_desktop_entry, generate_launchd_plist,
    generate_systemd_unit, generate_windows_service,
};
pub use crate::doc_extract::{
    FieldDoc, PluginTypeDoc, PluginTypeDocKind, VariantDoc, extract_from_file,
    extract_message_docs, render_types_mdx, write_types_mdx,
};
pub use crate::emit_app::{
    AppOpts, detect_android_package, detect_ios_app_dir, emit_app, emit_app_with,
};
pub use crate::entitlements::{EntitlementValue, IosEntitlements};
pub use crate::extract::{
    ExtractError, extract_contract, extract_contract_with_features, extract_contract_with_shared,
    extract_shared_types,
};
pub use crate::features::FeatureSet;
pub use crate::handover::{
    ASSETS_KEY, CONTRACTS_FORMAT, CONTRACTS_KEY, HandoverError, MANIFEST_KEY, NATIVE_DEPS_KEY,
    NativePlatform, SHARED_TYPES_KEY, collect_contracts_from, collect_dep_assets,
    collect_dep_contracts, collect_dep_manifests, collect_dep_manifests_by_links,
    collect_dep_native_deps, collect_dep_native_dirs, collect_dep_shared_types,
    contracts_handover_line, deserialize_assets, deserialize_contracts, deserialize_manifest,
    deserialize_native_deps, deserialize_shared_types, emit_assets, emit_contracts, emit_manifest,
    emit_native_deps, emit_shared_types, serialize_assets, serialize_contracts, serialize_manifest,
    serialize_native_deps, serialize_shared_types,
};
pub use crate::ios::{
    BackgroundKind, ContinuousMode, IosBackgroundArtifacts, IosBackgroundContract,
    generate_ios_background, required_entitlements,
};
pub use crate::kotlin::generate_kotlin;
pub use crate::kotlin_client::generate_kotlin_client;
pub use crate::kotlin_host::{generate_kotlin_codecs_interface, generate_kotlin_host};
pub use crate::kotlin_types::{
    generate_kotlin_codecs, generate_kotlin_shared_types, generate_kotlin_types,
};
pub use crate::manifest::{
    AndroidBackendArg, AndroidQuery, AndroidServiceSpec, AssetEntry, Deployment, InfoPlistEntry,
    InfoPlistValue, IosBackgroundKindSpec, IosBackgroundSpec, IosContinuousModeSpec, Manifest,
    ManifestError, PluginEntry, PluginTargets, RemoteOverride, ResolvedWiring,
    WindowsManifestFragment, emit, emit_from, emit_manifest_metadata,
    emit_manifest_metadata_with_contracts, emit_wiring_env, emit_with, resolve_wiring,
};
pub use crate::min_versions::{
    FloorSource, InvalidOsVersion, MinVersionPlatform, MinVersionViolation, MinVersions, OsVersion,
    PluginRequirement, check_min_versions, detect_app_floor, enforce_min_versions,
};
pub use crate::native_deps::{
    GradleCoord, GradleDep, GradleKey, GradleScope, NativeDeps, SwiftPackageDep, VersionConflict,
};
pub use crate::plugin_registry::{
    RegistryEntry, generate_kotlin_plugin_registry, generate_swift_plugin_registry,
};
pub use crate::rust::generate_rust_types;
pub use crate::service::{
    AndroidServiceArtifacts, SERVICE_ID_META_DATA, ServiceContract, generate_android_service,
};
pub use crate::swift::{generate_swift, generate_swift_client};
pub use crate::swift_host::generate_swift_host;
pub use crate::swift_types::{
    check_swift_namespaces, generate_swift_codecs, generate_swift_shared_types,
    generate_swift_types,
};
pub use crate::worker::{WorkerContract, generate_android_worker};
