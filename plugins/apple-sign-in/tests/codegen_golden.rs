//! Pins the Swift code `istmo-build` generates for the `AppleSignIn`
//! contract. The iOS backend under `native/ios` is written against this
//! output, so an unnoticed generator or contract change would break it
//! silently. No Kotlin: the plugin does not target Android.
//!
//! Refresh after an intended change with
//! `ISTMO_BUILD_UPDATE_GOLDEN=1 cargo test -p istmo-apple-sign-in --test codegen_golden`.

use std::path::PathBuf;

use istmo_build::{
    Contract, Manifest, extract_contract, generate_swift_client, generate_swift_codecs,
    generate_swift_host, generate_swift_types,
};

fn contract() -> Contract {
    let src = concat!(env!("CARGO_MANIFEST_DIR"), "/src/lib.rs");
    extract_contract(src, "AppleSignIn").expect("extract AppleSignIn contract")
}

fn assert_golden(file: &str, actual: &str) {
    let path = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("tests/golden")
        .join(format!("{file}.expected"));
    if std::env::var_os("ISTMO_BUILD_UPDATE_GOLDEN").is_some() {
        std::fs::create_dir_all(path.parent().expect("golden dir")).expect("create golden dir");
        std::fs::write(&path, actual).expect("update golden");
        return;
    }
    let expected = std::fs::read_to_string(&path)
        .unwrap_or_else(|err| panic!("read {}: {err}", path.display()));
    assert_eq!(
        actual, expected,
        "golden mismatch for {file}; refresh with \
         `ISTMO_BUILD_UPDATE_GOLDEN=1 cargo test -p istmo-apple-sign-in --test codegen_golden`",
    );
}

#[test]
fn swift_goldens() {
    let contract = contract();
    assert_golden(
        "apple_sign_in_types.swift",
        &generate_swift_types(&contract),
    );
    assert_golden(
        "apple_sign_in_codecs.swift",
        &generate_swift_codecs(&contract),
    );
    assert_golden("apple_sign_in_host.swift", &generate_swift_host(&contract));
    assert_golden(
        "apple_sign_in_client.swift",
        &generate_swift_client(&contract),
    );
}

/// The manifest keeps Android out: an app gets no Kotlin for this plugin.
#[test]
fn android_is_not_a_target() {
    let manifest = Manifest::parse(include_str!("../istmo.toml")).expect("istmo.toml");
    let root = std::env::temp_dir().join(format!("istmo-apple-sign-in-app-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    let android_root = root.join("android");
    let java = android_root.join("app/src/main/java");
    std::fs::create_dir_all(&java).expect("create java root");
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
    let package = java.join("dev/istmo/plugins/applesignin");
    assert!(
        !package.join("AppleSignInDispatcher.kt").exists(),
        "Kotlin generated for an iOS / desktop / web plugin"
    );
    let _ = std::fs::remove_dir_all(&root);
}
