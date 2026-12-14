//! `[[app.ios_extension]]` end to end: the vpn plugin's real manifest and
//! `Tunnel` contract, an app asking for a packet tunnel, and what lands in
//! the iOS project.

use std::fs;
use std::path::{Path, PathBuf};

use istmo_build::android_project::AndroidPlugin;
use istmo_build::features::native_dirs;
use istmo_build::{
    AppOpts, Contract, FeatureSet, Manifest, emit_app_with, extract_contract_with_features,
};

fn vpn_plugin() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../../plugins/vpn")
}

fn scratch(name: &str) -> PathBuf {
    let root = std::env::temp_dir().join(format!("istmo-ios-ext-{name}-{}", std::process::id()));
    let _ = fs::remove_dir_all(&root);
    fs::create_dir_all(root.join("ios/Demo")).unwrap();
    fs::create_dir_all(root.join("src")).unwrap();
    fs::write(
        root.join("src/lib.rs"),
        "istmo::runtime!(plugins: [VpnClient]);\n",
    )
    .unwrap();
    for ext in ["tunnel", "proxy"] {
        fs::create_dir_all(root.join(ext)).unwrap();
        fs::write(
            root.join(ext).join("Cargo.toml"),
            format!("[package]\nname = \"demo-{ext}\"\n[lib]\ncrate-type = [\"staticlib\"]\n"),
        )
        .unwrap();
    }
    root
}

/// What the vpn plugin's build script hands over with `features` on: its
/// manifest, the contracts of its entries (each with its own features)
/// and its native directories.
struct Handover {
    manifest: Manifest,
    contracts: Vec<Contract>,
    ios_dirs: Vec<PathBuf>,
    android_dirs: Vec<PathBuf>,
}

fn handover(features: &[&str]) -> Handover {
    let vpn = vpn_plugin();
    let on = FeatureSet::only(features.iter().copied());
    let manifest = Manifest::from_path_with_features(vpn.join("istmo.toml"), &on).unwrap();
    let contracts = manifest
        .plugins
        .iter()
        .filter_map(|plugin| {
            let client = plugin.client_type.as_deref()?;
            let name = client.rsplit("::").next()?.strip_suffix("Client")?;
            Some(
                extract_contract_with_features(
                    vpn.join("src/lib.rs"),
                    name,
                    &[],
                    Some(&on.restrict(&plugin.features)),
                )
                .unwrap(),
            )
        })
        .collect();
    Handover {
        contracts,
        ios_dirs: native_dirs(&vpn, "ios", &on),
        android_dirs: native_dirs(&vpn, "android", &on),
        manifest,
    }
}

fn emit(root: &Path, features: &[&str]) -> Handover {
    let handover = handover(features);
    let id = handover.manifest.primary_id().to_owned();
    emit_app_with(AppOpts {
        root: Some(root.to_path_buf()),
        android: Some(false),
        ios_app_dir: Some("Demo".into()),
        lib_name: Some("demo".into()),
        extra_contracts: handover.contracts.clone(),
        extra_native_ios_dirs: handover
            .ios_dirs
            .iter()
            .map(|dir| (id.clone(), dir.clone()))
            .collect(),
        extra_manifests: vec![handover.manifest.clone()],
        ..AppOpts::default()
    });
    handover
}

/// The `AndroidManifest.xml` files the Gradle plugin would merge.
fn android_manifests(handover: &Handover) -> String {
    let dirs: Vec<(String, PathBuf)> = handover
        .android_dirs
        .iter()
        .map(|dir| ("ISTMO_VPN".to_owned(), dir.clone()))
        .collect();
    AndroidPlugin::link(
        &dirs,
        &[("ISTMO_VPN".to_owned(), handover.manifest.clone())],
    )
    .iter()
    .filter_map(|plugin| plugin.manifest.as_ref())
    .map(|path| fs::read_to_string(path).unwrap())
    .collect()
}

#[test]
fn packet_tunnel_target_is_generated_and_embedded() {
    let root = scratch("tunnel");
    fs::write(
        root.join("istmo.toml"),
        "[app]\nid = \"dev.istmo.demo\"\n\n[[app.ios_extension]]\npoint = \"packet-tunnel\"\n\
         crate = \"tunnel\"\napp_groups = [\"group.dev.istmo.demo\"]\n",
    )
    .unwrap();
    emit(&root, &["tunnel"]);

    let yaml = fs::read_to_string(root.join("ios/Demo/istmo-plugins.yml")).unwrap();
    let plist = fs::read_to_string(root.join("ios/.istmo/extensions/DemoPacketTunnel/Info.plist"));
    let entitlements = fs::read_to_string(
        root.join("ios/.istmo/extensions/DemoPacketTunnel/DemoPacketTunnel.entitlements"),
    );
    let app_entitlements = fs::read_to_string(root.join("ios/Demo/Demo.entitlements.plugins.xml"));
    let _ = fs::remove_dir_all(&root);

    for expected in [
        "      - target: \"DemoPacketTunnel\"\n        embed: true\n",
        "  \"DemoPacketTunnel\":\n    type: app-extension\n    platform: iOS\n    deploymentTarget: \"14.0\"\n",
        "IstmoPacketTunnelProvider.swift\"\n",
        "IstmoPacketFlowPump.swift\"\n",
        "      - path: \"Plugins/Tunnel/Generated\"\n",
        "        PRODUCT_BUNDLE_IDENTIFIER: \"dev.istmo.demo.tunnel\"\n",
        "ISTMO_RUST_PACKAGE='demo-tunnel' ISTMO_RUST_LIB='demo_tunnel'",
    ] {
        assert!(yaml.contains(expected), "missing {expected:?} in:\n{yaml}");
    }
    // The app's own backend is not part of the extension.
    assert!(!yaml.contains("VpnBackendImpl.swift"), "{yaml}");
    let plist = plist.unwrap();
    assert!(plist.contains("<string>com.apple.networkextension.packet-tunnel</string>"));
    assert!(plist.contains("<string>$(PRODUCT_MODULE_NAME).IstmoPacketTunnelProvider</string>"));
    assert!(
        entitlements
            .unwrap()
            .contains("<string>packet-tunnel-provider</string>")
    );
    let app_entitlements = app_entitlements.unwrap();
    assert!(
        app_entitlements.contains("<string>group.dev.istmo.demo</string>"),
        "{app_entitlements}"
    );
    assert!(
        app_entitlements.contains("<string>packet-tunnel-provider</string>"),
        "{app_entitlements}"
    );
}

#[test]
fn no_extension_requested_writes_no_target() {
    let root = scratch("none");
    fs::write(root.join("istmo.toml"), "[app]\nid = \"dev.istmo.demo\"\n").unwrap();
    emit(&root, &["tunnel"]);
    let yaml = fs::read_to_string(root.join("ios/Demo/istmo-plugins.yml")).unwrap();
    let dir = root.join("ios/.istmo/extensions").exists();
    let _ = fs::remove_dir_all(&root);
    assert!(!yaml.contains("app-extension"), "{yaml}");
    assert!(!dir);
}

/// An app enabling only `dns-settings` gets that entitlement value and
/// none of the others, no `VpnService` and no tunnel sources.
#[test]
fn dns_settings_alone_brings_only_its_own_native_pieces() {
    let root = scratch("dns-only");
    fs::write(root.join("istmo.toml"), "[app]\nid = \"dev.istmo.demo\"\n").unwrap();
    let handover = emit(&root, &["dns-settings"]);
    let entitlements = fs::read_to_string(root.join("ios/Demo/Demo.entitlements.plugins.xml"));
    let yaml = fs::read_to_string(root.join("ios/Demo/istmo-plugins.yml")).unwrap();
    let _ = fs::remove_dir_all(&root);

    let ids: Vec<&str> = handover.manifest.plugin_ids().collect();
    assert_eq!(ids, ["istmo.vpn.dns_settings"]);
    let contracts: Vec<&str> = handover
        .contracts
        .iter()
        .map(|c| c.type_name.as_str())
        .collect();
    assert_eq!(contracts, ["DnsSettings"]);
    assert_eq!(handover.manifest.ios_extensions, []);
    // No androidx.activity: only tunnel / system-vpn need it.
    assert_eq!(handover.manifest.native_deps.gradle_entries().count(), 0);

    let entitlements = entitlements.unwrap();
    assert!(
        entitlements.contains("<string>dns-settings</string>"),
        "{entitlements}"
    );
    for other in [
        "packet-tunnel-provider",
        "allow-vpn",
        "<string>relay</string>",
        "app-proxy-provider",
        "<string>dns-proxy</string>",
    ] {
        assert!(!entitlements.contains(other), "{other} in {entitlements}");
    }
    assert!(yaml.contains("native/features/dns-settings/ios"), "{yaml}");
    assert!(!yaml.contains("features/tunnel"), "{yaml}");

    let android = android_manifests(&handover);
    assert!(!android.contains("VpnService"), "{android}");
    assert!(
        !android.contains("IstmoVpnManagerEventService"),
        "{android}"
    );
    // The Android Private DNS backend ships, with its permission.
    assert!(
        handover
            .android_dirs
            .iter()
            .any(|d| d.ends_with("features/dns-settings/android"))
    );
    let dns = &handover.manifest.plugins[0];
    assert_eq!(dns.android_permissions.len(), 1);
}

/// The packet tunnel brings `VpnService`; the system VPN its event
/// service; neither brings the other.
#[test]
fn android_manifests_follow_the_features() {
    let tunnel = android_manifests(&handover(&["tunnel"]));
    assert!(tunnel.contains("IstmoVpnService"));
    assert!(!tunnel.contains("IstmoVpnManagerEventService"));
    let system = android_manifests(&handover(&["system-vpn"]));
    assert!(system.contains("IstmoVpnManagerEventService"));
    assert!(!system.contains("android.net.VpnService"));
    assert_eq!(android_manifests(&handover(&["relay"])), "");
}

#[test]
fn dns_proxy_target_is_generated_from_the_feature_dirs() {
    let root = scratch("dns-proxy");
    fs::write(
        root.join("istmo.toml"),
        "[app]\nid = \"dev.istmo.demo\"\n\n[[app.ios_extension]]\npoint = \"dns-proxy\"\n\
         crate = \"proxy\"\n",
    )
    .unwrap();
    // Cargo turns `flow-proxy` on with `dns-proxy`.
    emit(&root, &["dns-proxy", "flow-proxy"]);
    let yaml = fs::read_to_string(root.join("ios/Demo/istmo-plugins.yml")).unwrap();
    let plist = fs::read_to_string(root.join("ios/.istmo/extensions/DemoDNSProxy/Info.plist"));
    let entitlements = fs::read_to_string(
        root.join("ios/.istmo/extensions/DemoDNSProxy/DemoDNSProxy.entitlements"),
    );
    let app_entitlements = fs::read_to_string(root.join("ios/Demo/Demo.entitlements.plugins.xml"));
    let _ = fs::remove_dir_all(&root);

    for expected in [
        "  \"DemoDNSProxy\":\n    type: app-extension\n",
        "features/flow-proxy/ios/IstmoProxyProviders.swift\"\n",
        "features/flow-proxy/ios/IstmoFlowPump.swift\"\n",
        "      - path: \"Plugins/ProxyProvider/Generated\"\n",
        "        PRODUCT_BUNDLE_IDENTIFIER: \"dev.istmo.demo.dns-proxy\"\n",
    ] {
        assert!(yaml.contains(expected), "missing {expected:?} in:\n{yaml}");
    }
    assert!(!yaml.contains("app-proxy"), "{yaml}");
    let plist = plist.unwrap();
    assert!(plist.contains("<string>com.apple.networkextension.dns-proxy</string>"));
    assert!(plist.contains("<string>$(PRODUCT_MODULE_NAME).IstmoDNSProxyProvider</string>"));
    assert!(entitlements.unwrap().contains("<string>dns-proxy</string>"));
    let app_entitlements = app_entitlements.unwrap();
    assert!(
        app_entitlements.contains("<string>dns-proxy</string>"),
        "{app_entitlements}"
    );
    assert!(
        !app_entitlements.contains("app-proxy-provider"),
        "{app_entitlements}"
    );
}
