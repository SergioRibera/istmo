//! `[[app.ios_extension]]` end to end: the vpn plugin's real manifest and
//! `Tunnel` contract, an app asking for a packet tunnel, and what lands in
//! the iOS project.

use std::fs;
use std::path::{Path, PathBuf};

use istmo_build::{AppOpts, Manifest, emit_app_with, extract_contract};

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
    fs::create_dir_all(root.join("tunnel")).unwrap();
    fs::write(
        root.join("tunnel/Cargo.toml"),
        "[package]\nname = \"demo-tunnel\"\n[lib]\ncrate-type = [\"staticlib\"]\n",
    )
    .unwrap();
    root
}

fn emit(root: &Path) {
    let vpn = vpn_plugin();
    let manifest = Manifest::from_path(vpn.join("istmo.toml")).unwrap();
    let tunnel = extract_contract(vpn.join("src/lib.rs"), "Tunnel").unwrap();
    emit_app_with(AppOpts {
        root: Some(root.to_path_buf()),
        android: Some(false),
        ios_app_dir: Some("Demo".into()),
        lib_name: Some("demo".into()),
        extra_contracts: vec![tunnel],
        extra_native_ios_dirs: vec![(manifest.primary_id().to_owned(), vpn.join("native/ios"))],
        extra_manifests: vec![manifest],
        ..AppOpts::default()
    });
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
    emit(&root);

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
    emit(&root);
    let yaml = fs::read_to_string(root.join("ios/Demo/istmo-plugins.yml")).unwrap();
    let dir = root.join("ios/.istmo/extensions").exists();
    let _ = fs::remove_dir_all(&root);
    assert!(!yaml.contains("app-extension"), "{yaml}");
    assert!(!dir);
}
