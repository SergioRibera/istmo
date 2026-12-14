//! Pins the Swift code `istmo-build` generates for the `DnsSettings` contract;
//! `native/ios` is written against it. iOS only: no Kotlin.
//!
//! Refresh after an intended change with
//! `ISTMO_BUILD_UPDATE_GOLDEN=1 cargo test -p istmo-dns-settings --test codegen_golden`.

use std::path::PathBuf;

use istmo_build::{
    extract_contract, generate_swift_codecs, generate_swift_host, generate_swift_types,
};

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
         `ISTMO_BUILD_UPDATE_GOLDEN=1 cargo test -p istmo-dns-settings --test codegen_golden`",
    );
}

#[test]
fn swift_goldens() {
    let contract = extract_contract(
        concat!(env!("CARGO_MANIFEST_DIR"), "/src/lib.rs"),
        "DnsSettings",
    )
    .expect("extract DnsSettings contract");
    assert_golden("dns_settings_types.swift", &generate_swift_types(&contract));
    assert_golden(
        "dns_settings_codecs.swift",
        &generate_swift_codecs(&contract),
    );
    assert_golden("dns_settings_host.swift", &generate_swift_host(&contract));
}
