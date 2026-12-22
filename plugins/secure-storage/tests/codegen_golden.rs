//! Pins the Kotlin / Swift code `istmo-build` generates for the
//! `SecureStorage` contract. The native backends under `native/` are written
//! against this output, so an unnoticed generator or contract change
//! would break them silently.
//!
//! Refresh after an intended change with
//! `ISTMO_BUILD_UPDATE_GOLDEN=1 cargo test -p istmo-secure-storage --test codegen_golden`.

use std::path::PathBuf;

use istmo_build::{
    Contract, Manifest, extract_contract, generate_kotlin_client, generate_kotlin_codecs,
    generate_kotlin_host, generate_kotlin_types, generate_swift_client, generate_swift_codecs,
    generate_swift_host, generate_swift_types,
};

const KOTLIN_PACKAGE: &str = "dev.istmo.plugins.securestorage";

fn contract() -> Contract {
    let src = concat!(env!("CARGO_MANIFEST_DIR"), "/src/lib.rs");
    extract_contract(src, "SecureStorage").expect("extract SecureStorage contract")
}

fn assert_golden(file: &str, actual: &str) {
    let path = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("tests/golden")
        .join(format!("{file}.expected"));
    if std::env::var_os("ISTMO_BUILD_UPDATE_GOLDEN").is_some() {
        std::fs::write(&path, actual).expect("update golden");
        return;
    }
    let expected = std::fs::read_to_string(&path)
        .unwrap_or_else(|err| panic!("read {}: {err}", path.display()));
    assert_eq!(
        actual, expected,
        "golden mismatch for {file}; refresh with \
         `ISTMO_BUILD_UPDATE_GOLDEN=1 cargo test -p istmo-secure-storage --test codegen_golden`",
    );
}

#[test]
fn kotlin_goldens() {
    let contract = contract();
    assert_golden("secure_storage_types.kt", &generate_kotlin_types(&contract));
    assert_golden(
        "secure_storage_codecs.kt",
        &generate_kotlin_codecs(&contract),
    );
    assert_golden("secure_storage_host.kt", &generate_kotlin_host(&contract));
    assert_golden(
        "secure_storage_client.kt",
        &generate_kotlin_client(&contract),
    );
}

#[test]
fn swift_goldens() {
    let contract = contract();
    assert_golden(
        "secure_storage_types.swift",
        &generate_swift_types(&contract),
    );
    assert_golden(
        "secure_storage_codecs.swift",
        &generate_swift_codecs(&contract),
    );
    assert_golden("secure_storage_host.swift", &generate_swift_host(&contract));
    assert_golden(
        "secure_storage_client.swift",
        &generate_swift_client(&contract),
    );
}

/// The Kotlin files an app receives for this plugin, whole: package line
/// and the imports `emit_app` writes. `scripts/check-plugin-native.sh`
/// compiles the backend against these.
#[test]
fn kotlin_app_files() {
    let root = std::env::temp_dir().join(format!(
        "istmo-secure-storage-app-kt-{}",
        std::process::id()
    ));
    let _ = std::fs::remove_dir_all(&root);
    let android_root = root.join("android");
    let java = android_root.join("app/src/main/java");
    std::fs::create_dir_all(&java).expect("create java root");
    let manifest = Manifest::parse(include_str!("../istmo.toml")).expect("istmo.toml");
    istmo_build::emit_app_with(istmo_build::AppOpts {
        root: Some(root.clone()),
        android_root: Some(android_root),
        android_package: Some("com.example.app".to_owned()),
        ios: Some(false),
        auto_register: Some(false),
        extra_manifests: vec![manifest],
        extra_contracts: vec![contract()],
        ..istmo_build::AppOpts::default()
    });
    let package = java.join(KOTLIN_PACKAGE.replace('.', "/"));
    for (file, part) in [
        ("SecureStorageTypes.kt", "types"),
        ("SecureStorageCodecsImpl.kt", "codecs"),
        ("SecureStorageDispatcher.kt", "host"),
    ] {
        let path = package.join(file);
        let source = std::fs::read_to_string(&path)
            .unwrap_or_else(|err| panic!("read {}: {err}", path.display()));
        assert_golden(&format!("app_secure_storage_{part}.kt"), &source);
    }
    let _ = std::fs::remove_dir_all(&root);
}
