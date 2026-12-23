//! Pins the Kotlin / Swift code `istmo-build` generates for the
//! `Notifications` contract. The native backends under `native/` are written
//! against this output, so an unnoticed generator or contract change
//! would break them silently.
//!
//! Refresh after an intended change with
//! `ISTMO_BUILD_UPDATE_GOLDEN=1 cargo test -p istmo-notifications --test codegen_golden`.

use std::path::PathBuf;

use istmo_build::features::FeatureSet;
use istmo_build::{
    Contract, extract_contract_with_features, generate_kotlin_codecs, generate_kotlin_host,
    generate_kotlin_types, generate_swift_codecs, generate_swift_host, generate_swift_types,
};

/// The contract an app without the push features receives.
fn contract() -> Contract {
    let src = concat!(env!("CARGO_MANIFEST_DIR"), "/src/lib.rs");
    extract_contract_with_features(src, "Notifications", &[], Some(&FeatureSet::only([])))
        .expect("extract Notifications contract")
}

/// The push contract, as its gated entry is extracted (only `push` on).
fn push_contract() -> Contract {
    let src = concat!(env!("CARGO_MANIFEST_DIR"), "/src/lib.rs");
    extract_contract_with_features(
        src,
        "PushNotifications",
        &[],
        Some(&FeatureSet::only(["push"])),
    )
    .expect("extract PushNotifications contract")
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
         `ISTMO_BUILD_UPDATE_GOLDEN=1 cargo test -p istmo-notifications --test codegen_golden`",
    );
}

#[test]
fn kotlin_types() {
    assert_golden(
        "notifications_types.kt",
        &generate_kotlin_types(&contract()),
    );
}

#[test]
fn kotlin_host() {
    assert_golden("notifications_host.kt", &generate_kotlin_host(&contract()));
}

#[test]
fn kotlin_codecs() {
    assert_golden(
        "notifications_codecs.kt",
        &generate_kotlin_codecs(&contract()),
    );
}

#[test]
fn swift_types() {
    assert_golden(
        "notifications_types.swift",
        &generate_swift_types(&contract()),
    );
}

#[test]
fn swift_host() {
    assert_golden(
        "notifications_host.swift",
        &generate_swift_host(&contract()),
    );
}

#[test]
fn swift_codecs() {
    assert_golden(
        "notifications_codecs.swift",
        &generate_swift_codecs(&contract()),
    );
}

#[test]
fn push_kotlin_types() {
    assert_golden("push_types.kt", &generate_kotlin_types(&push_contract()));
}

#[test]
fn push_kotlin_host() {
    assert_golden("push_host.kt", &generate_kotlin_host(&push_contract()));
}

#[test]
fn push_kotlin_codecs() {
    assert_golden("push_codecs.kt", &generate_kotlin_codecs(&push_contract()));
}

#[test]
fn push_swift_types() {
    assert_golden("push_types.swift", &generate_swift_types(&push_contract()));
}

#[test]
fn push_swift_host() {
    assert_golden("push_host.swift", &generate_swift_host(&push_contract()));
}

#[test]
fn push_swift_codecs() {
    assert_golden(
        "push_codecs.swift",
        &generate_swift_codecs(&push_contract()),
    );
}

/// The push types stay out of an app built without the `push` feature.
#[test]
fn push_types_are_gated() {
    assert!(
        !contract()
            .types
            .iter()
            .any(|ty| ty.name() == "PushRegistration")
    );
    assert!(
        push_contract()
            .types
            .iter()
            .any(|ty| ty.name() == "PushRegistration")
    );
}

/// The Kotlin an app receives (package line and imports included), which
/// `scripts/check-plugin-native.sh` compiles the natives against.
#[test]
fn kotlin_app_files() {
    let root = std::env::temp_dir().join(format!("istmo-notif-app-kt-{}", std::process::id()));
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
        extra_contracts: vec![contract(), push_contract()],
        ..istmo_build::AppOpts::default()
    });
    let package = java.join("dev/istmo/plugins/notifications");
    for (file, golden) in [
        ("NotificationsTypes.kt", "app_notifications_types.kt"),
        ("NotificationsCodecsImpl.kt", "app_notifications_codecs.kt"),
        ("NotificationsDispatcher.kt", "app_notifications_host.kt"),
    ] {
        let path = package.join(file);
        let source = std::fs::read_to_string(&path)
            .unwrap_or_else(|err| panic!("read {}: {err}", path.display()));
        assert_golden(golden, &source);
    }
    let package = java.join("dev/istmo/plugins/notifications/push");
    for (file, golden) in [
        ("PushNotificationsTypes.kt", "app_push_types.kt"),
        ("PushNotificationsCodecsImpl.kt", "app_push_codecs.kt"),
        ("PushNotificationsDispatcher.kt", "app_push_host.kt"),
    ] {
        let path = package.join(file);
        let source = std::fs::read_to_string(&path)
            .unwrap_or_else(|err| panic!("read {}: {err}", path.display()));
        assert_golden(golden, &source);
    }
    let _ = std::fs::remove_dir_all(&root);
}

/// The Swift namespace (`Notifications`) must not clash with the runtime
/// or the generated symbols (`Notification` is a Foundation type, but the
/// namespace shadows it only inside its own extension).
#[test]
fn swift_namespace_is_clean() {
    let contract = contract();
    let push = push_contract();
    istmo_build::check_swift_namespaces(&[&contract, &push]).expect("no Swift namespace clash");
}

/// Every message type reaches the contract, including the ones only the
/// responses lane uses.
#[test]
fn lane_types_are_in_the_contract() {
    let contract = contract();
    for name in ["NotificationResponse", "ResponseAction", "AckToken"] {
        assert!(
            contract.types.iter().any(|ty| ty.name() == name),
            "{name} missing from the contract"
        );
    }
}
