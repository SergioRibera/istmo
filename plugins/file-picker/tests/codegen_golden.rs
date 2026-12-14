//! Pins the Kotlin / Swift code `istmo-build` generates for the
//! `FilePicker` contract. The native backends under `native/` are
//! written against this output, so an unnoticed generator or contract
//! change would break them silently.
//!
//! Refresh after an intended change with
//! `ISTMO_BUILD_UPDATE_GOLDEN=1 cargo test -p istmo-file-picker --test codegen_golden`.

use std::path::PathBuf;

use istmo_build::{
    Contract, extract_contract, generate_swift_codecs, generate_swift_host, generate_swift_types,
};

fn contract() -> Contract {
    extract_contract(
        concat!(env!("CARGO_MANIFEST_DIR"), "/src/lib.rs"),
        "FilePicker",
    )
    .expect("extract FilePicker contract")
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
         `ISTMO_BUILD_UPDATE_GOLDEN=1 cargo test -p istmo-file-picker --test codegen_golden`",
    );
}

#[test]
fn swift_types() {
    assert_golden(
        "file_picker_types.swift",
        &generate_swift_types(&contract()),
    );
}

#[test]
fn swift_host() {
    assert_golden("file_picker_host.swift", &generate_swift_host(&contract()));
}

#[test]
fn swift_codecs() {
    assert_golden(
        "file_picker_codecs.swift",
        &generate_swift_codecs(&contract()),
    );
}

/// The Kotlin files an app receives for this plugin, whole: package line
/// and the imports `emit_app` writes. `scripts/check-plugin-native.sh`
/// compiles the backend against these.
#[test]
fn kotlin_app_files() {
    let root = std::env::temp_dir().join(format!("istmo-fp-app-kt-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    let android_root = root.join("android");
    let java = android_root.join("app/src/main/java");
    std::fs::create_dir_all(&java).expect("create java root");
    let manifest = istmo_build::Manifest::parse(include_str!("../istmo.toml")).expect("istmo.toml");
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
    let package = java.join("dev/istmo/plugins/filepicker");
    for (file, golden) in [
        ("FilePickerTypes.kt", "app_file_picker_types.kt"),
        ("FilePickerCodecsImpl.kt", "app_file_picker_codecs.kt"),
        ("FilePickerDispatcher.kt", "app_file_picker_host.kt"),
    ] {
        let path = package.join(file);
        let source = std::fs::read_to_string(&path)
            .unwrap_or_else(|err| panic!("read {}: {err}", path.display()));
        assert_golden(golden, &source);
    }
    let _ = std::fs::remove_dir_all(&root);
}
