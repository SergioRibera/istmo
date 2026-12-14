//! Pins the Swift code `istmo-build` generates for the `FlowProxy` and
//! `ProxyProvider` contracts; `native/ios` is written against it. iOS
//! only: no Kotlin.
//!
//! Refresh after an intended change with
//! `ISTMO_BUILD_UPDATE_GOLDEN=1 cargo test -p istmo-flow-proxy --test codegen_golden`.

use std::path::PathBuf;

use istmo_build::{
    Contract, check_swift_namespaces, extract_contract, generate_swift_codecs, generate_swift_host,
    generate_swift_types,
};

const SRC: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/src/lib.rs");

fn contract(name: &str) -> Contract {
    extract_contract(SRC, name).unwrap_or_else(|err| panic!("extract {name}: {err}"))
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
         `ISTMO_BUILD_UPDATE_GOLDEN=1 cargo test -p istmo-flow-proxy --test codegen_golden`",
    );
}

#[test]
fn swift_goldens() {
    for (prefix, name) in [
        ("flow_proxy", "FlowProxy"),
        ("proxy_provider", "ProxyProvider"),
    ] {
        let contract = contract(name);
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
fn swift_namespaces_do_not_clash() {
    check_swift_namespaces(&[&contract("FlowProxy"), &contract("ProxyProvider")])
        .expect("Swift namespaces");
}
