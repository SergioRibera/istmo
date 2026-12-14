//! Pins the Kotlin / Swift code `istmo-build` generates for the `Vpn` and
//! `Tunnel` contracts. The native backends under `native/` are written
//! against this output, so an unnoticed generator or contract change
//! would break them silently.
//!
//! Refresh after an intended change with
//! `ISTMO_BUILD_UPDATE_GOLDEN=1 cargo test -p istmo-vpn --test codegen_golden`.

use std::path::PathBuf;

use istmo_build::{
    Contract, check_swift_namespaces, extract_contract, generate_kotlin_codecs,
    generate_kotlin_host, generate_kotlin_types, generate_swift_codecs, generate_swift_host,
    generate_swift_types,
};

const SRC: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/src/lib.rs");

fn vpn() -> Contract {
    extract_contract(SRC, "Vpn").expect("extract Vpn contract")
}

fn tunnel() -> Contract {
    extract_contract(SRC, "Tunnel").expect("extract Tunnel contract")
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
         `ISTMO_BUILD_UPDATE_GOLDEN=1 cargo test -p istmo-vpn --test codegen_golden`",
    );
}

#[test]
fn swift_goldens() {
    for (prefix, contract) in [("vpn", vpn()), ("tunnel", tunnel())] {
        assert_golden(
            &format!("{prefix}_types.swift"),
            &generate_swift_types(&contract),
        );
        assert_golden(
            &format!("{prefix}_codecs.swift"),
            &generate_swift_codecs(&contract),
        );
        assert_golden(
            &format!("{prefix}_host.swift"),
            &generate_swift_host(&contract),
        );
    }
}

#[test]
fn kotlin_goldens() {
    for (prefix, contract) in [("vpn", vpn()), ("tunnel", tunnel())] {
        assert_golden(
            &format!("{prefix}_types.kt"),
            &generate_kotlin_types(&contract),
        );
        assert_golden(
            &format!("{prefix}_codecs.kt"),
            &generate_kotlin_codecs(&contract),
        );
        assert_golden(
            &format!("{prefix}_host.kt"),
            &generate_kotlin_host(&contract),
        );
    }
}

/// Every message type of the crate lands in both contracts (the
/// extractor does not prune by trait), so each contract has its own
/// Kotlin package and Swift namespace; the namespaces must not clash.
#[test]
fn swift_namespaces_do_not_clash() {
    check_swift_namespaces(&[&vpn(), &tunnel()]).expect("Swift namespaces");
}

/// The Kotlin files an app receives for this plugin, whole: package line
/// and the imports `emit_app` writes. `scripts/check-plugin-native.sh`
/// compiles the backends against these.
#[test]
fn kotlin_app_files() {
    let root = std::env::temp_dir().join(format!("istmo-vpn-app-kt-{}", std::process::id()));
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
        extra_contracts: vec![vpn(), tunnel()],
        ..istmo_build::AppOpts::default()
    });
    for (prefix, name, package) in [
        ("vpn", "Vpn", "dev/istmo/plugins/vpn"),
        ("tunnel", "Tunnel", "dev/istmo/plugins/vpn/tunnel"),
    ] {
        let package = java.join(package);
        for (file, part) in [
            (format!("{name}Types.kt"), "types"),
            (format!("{name}CodecsImpl.kt"), "codecs"),
            (format!("{name}Dispatcher.kt"), "host"),
        ] {
            let path = package.join(&file);
            let source = std::fs::read_to_string(&path)
                .unwrap_or_else(|err| panic!("read {}: {err}", path.display()));
            assert_golden(&format!("app_{prefix}_{part}.kt"), &source);
        }
    }
    let _ = std::fs::remove_dir_all(&root);
}
