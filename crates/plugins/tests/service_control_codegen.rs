//! The Kotlin and Swift an app generates for `istmo.service_control`,
//! kept as goldens so CI compiles them (`runtime/android/ci/compile-goldens.sh`,
//! `runtime/ios/ci/typecheck-goldens.sh`) and native backends are checked
//! against them.

use std::fs;
use std::path::PathBuf;

use istmo_build::{
    generate_kotlin_codecs, generate_kotlin_host, generate_kotlin_types, generate_swift_codecs,
    generate_swift_host, generate_swift_types,
};

fn assert_matches(name: &str, actual: &str) {
    let path = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("tests/golden")
        .join(format!("{name}.expected"));
    if std::env::var("ISTMO_BUILD_UPDATE_GOLDEN").is_ok() {
        fs::write(&path, actual).expect("update golden");
        return;
    }
    let expected =
        fs::read_to_string(&path).unwrap_or_else(|e| panic!("read {}: {e}", path.display()));
    assert_eq!(
        actual, expected,
        "golden mismatch for {name}\nRun `ISTMO_BUILD_UPDATE_GOLDEN=1 cargo test -p istmo-plugins --test service_control_codegen` to refresh.",
    );
}

#[test]
fn service_control_native_code_matches_golden() {
    let contract = istmo_plugins_schema::service_control();
    assert_matches(
        "service_control_types.kt",
        &generate_kotlin_types(&contract),
    );
    assert_matches(
        "service_control_codecs.kt",
        &generate_kotlin_codecs(&contract),
    );
    assert_matches("service_control_host.kt", &generate_kotlin_host(&contract));
    assert_matches(
        "service_control_types.swift",
        &generate_swift_types(&contract),
    );
    assert_matches(
        "service_control_codecs.swift",
        &generate_swift_codecs(&contract),
    );
    assert_matches(
        "service_control_host.swift",
        &generate_swift_host(&contract),
    );
}
