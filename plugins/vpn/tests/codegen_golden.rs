//! Pins the Kotlin / Swift code `istmo-build` generates for every contract
//! of the crate, each extracted the way an app's build sees it: with only
//! its own cargo feature on (`istmo.toml` `features`), so it carries the
//! shared message types plus its feature's. The native backends under
//! `native/features/` are written against this output, so an unnoticed
//! generator or contract change would break them silently.
//!
//! Refresh after an intended change with
//! `ISTMO_BUILD_UPDATE_GOLDEN=1 cargo test -p istmo-vpn --test codegen_golden`.

use std::path::PathBuf;

use istmo_build::{
    Contract, FeatureSet, Manifest, check_swift_namespaces, extract_contract_with_features,
    generate_kotlin_codecs, generate_kotlin_host, generate_kotlin_types, generate_swift_codecs,
    generate_swift_host, generate_swift_types,
};

const SRC: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/src/lib.rs");

/// One generated contract: golden prefix, trait, the feature that hands it
/// over, and its Kotlin package (`None`: iOS only).
struct Generated {
    prefix: &'static str,
    trait_name: &'static str,
    feature: &'static str,
    kotlin_package: Option<&'static str>,
}

const CONTRACTS: &[Generated] = &[
    Generated {
        prefix: "vpn",
        trait_name: "Vpn",
        feature: "tunnel",
        kotlin_package: Some("dev.istmo.plugins.vpn"),
    },
    Generated {
        prefix: "tunnel",
        trait_name: "Tunnel",
        feature: "tunnel",
        kotlin_package: Some("dev.istmo.plugins.vpn.tunnel"),
    },
    Generated {
        prefix: "system_vpn",
        trait_name: "SystemVpn",
        feature: "system-vpn",
        kotlin_package: Some("dev.istmo.plugins.vpn.system"),
    },
    Generated {
        prefix: "relay",
        trait_name: "Relay",
        feature: "relay",
        kotlin_package: None,
    },
    Generated {
        prefix: "dns_settings",
        trait_name: "DnsSettings",
        feature: "dns-settings",
        kotlin_package: Some("dev.istmo.plugins.vpn.dnssettings"),
    },
    Generated {
        prefix: "flow_proxy",
        trait_name: "FlowProxy",
        feature: "flow-proxy",
        kotlin_package: None,
    },
    Generated {
        prefix: "proxy_provider",
        trait_name: "ProxyProvider",
        feature: "flow-proxy",
        kotlin_package: None,
    },
];

impl Generated {
    fn contract(&self) -> Contract {
        extract_contract_with_features(
            SRC,
            self.trait_name,
            &[],
            Some(&FeatureSet::only([self.feature])),
        )
        .unwrap_or_else(|err| panic!("extract {}: {err}", self.trait_name))
    }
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
    for generated in CONTRACTS {
        let contract = generated.contract();
        let prefix = generated.prefix;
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
    for generated in CONTRACTS.iter().filter(|g| g.kotlin_package.is_some()) {
        let contract = generated.contract();
        let prefix = generated.prefix;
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

/// An app enabling every feature gets all these contracts in one Swift
/// module; their namespaces must not clash.
#[test]
fn swift_namespaces_do_not_clash() {
    let contracts: Vec<Contract> = CONTRACTS.iter().map(Generated::contract).collect();
    let refs: Vec<&Contract> = contracts.iter().collect();
    check_swift_namespaces(&refs).expect("Swift namespaces");
}

/// A contract carries the shared types and its own feature's, never
/// another feature's.
#[test]
fn contracts_carry_only_their_features_types() {
    let names = |trait_name: &str| -> Vec<String> {
        let generated = CONTRACTS
            .iter()
            .find(|g| g.trait_name == trait_name)
            .expect("listed");
        generated
            .contract()
            .types
            .iter()
            .map(|t| t.name().to_owned())
            .collect()
    };
    let relay = names("Relay");
    assert!(relay.iter().any(|n| n == "RelayConfig"));
    assert!(relay.iter().any(|n| n == "OnDemandRule"));
    assert!(
        !relay
            .iter()
            .any(|n| n == "TunnelConfig" || n == "SystemVpnState")
    );
    let tunnel = names("Tunnel");
    assert!(tunnel.iter().any(|n| n == "TunnelConfig"));
    assert!(tunnel.iter().any(|n| n == "StopReason"));
    assert!(!tunnel.iter().any(|n| n == "RelayConfig" || n == "FlowInfo"));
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
    let manifest = Manifest::parse(include_str!("../istmo.toml")).expect("istmo.toml");
    let android: Vec<&Generated> = CONTRACTS
        .iter()
        .filter(|g| g.kotlin_package.is_some())
        .collect();
    istmo_build::emit_app_with(istmo_build::AppOpts {
        root: Some(root.clone()),
        android_root: Some(android_root),
        android_package: Some("com.example.app".to_owned()),
        ios: Some(false),
        auto_register: Some(false),
        extra_manifests: vec![manifest],
        extra_contracts: android.iter().map(|g| g.contract()).collect(),
        ..istmo_build::AppOpts::default()
    });
    for generated in android {
        let package = java.join(
            generated
                .kotlin_package
                .expect("filtered")
                .replace('.', "/"),
        );
        let name = generated.trait_name;
        for (file, part) in [
            (format!("{name}Types.kt"), "types"),
            (format!("{name}CodecsImpl.kt"), "codecs"),
            (format!("{name}Dispatcher.kt"), "host"),
        ] {
            let path = package.join(&file);
            let source = std::fs::read_to_string(&path)
                .unwrap_or_else(|err| panic!("read {}: {err}", path.display()));
            assert_golden(&format!("app_{}_{part}.kt", generated.prefix), &source);
        }
    }
    let _ = std::fs::remove_dir_all(&root);
}
