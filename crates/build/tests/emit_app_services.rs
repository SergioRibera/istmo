use std::fs;

use istmo_build::{AppOpts, Manifest, emit_app_with};

const SERVICE_MANIFEST: &str = r#"
[plugin]
id = "myapp.sync"

[plugin.android_service]
class_name = "SyncForegroundService"
foreground_service_type = "dataSync"
exported = false

[plugin.ios_background]
class_name = "SyncBackgroundHandler"
task_identifier = "com.myapp.sync.refresh"
kind = "refresh"
interval_minutes = 15
"#;

fn scratch_root(subdir: &str) -> std::path::PathBuf {
    let mut path = std::env::temp_dir();
    path.push(format!("istmo-emit-app-{}-{}", subdir, std::process::id()));
    let _ = fs::remove_dir_all(&path);
    fs::create_dir_all(&path).unwrap();
    path
}

#[test]
fn emit_app_writes_kotlin_service_class_and_sidecar() {
    let root = scratch_root("android-service");
    let android_root = root.join("android");
    fs::create_dir_all(android_root.join("app/src/main/java")).unwrap();
    fs::create_dir_all(android_root.join("app")).unwrap();
    fs::write(
        android_root.join("app/build.gradle.kts"),
        "android {\n    namespace = \"com.example.app\"\n}\n",
    )
    .unwrap();

    let manifest = Manifest::parse(SERVICE_MANIFEST).unwrap();
    let opts = AppOpts {
        root: Some(root.clone()),
        android_root: Some(android_root.clone()),
        ios: Some(false),
        extra_manifests: vec![manifest],
        lib_name: Some("myapp".to_owned()),
        // A dummy contract keeps the run on the full codegen path that
        // reaches the service/background emit.
        extra_contracts: vec![dummy_contract()],
        ..AppOpts::default()
    };

    emit_app_with(opts);

    let kotlin =
        android_root.join("app/src/main/java/com/example/app/gen/SyncForegroundService.kt");
    assert!(
        kotlin.is_file(),
        "kotlin class file expected at {}",
        kotlin.display()
    );
    let contents = fs::read_to_string(&kotlin).unwrap();
    assert!(contents.contains("class SyncForegroundService"));
    assert!(contents.contains("const val PLUGIN_ID: String = \"myapp.sync\""));
    assert!(contents.contains("private const val LIBRARY_NAME: String = \"myapp\""));

    let sidecar = android_root.join("app/src/main/AndroidManifest.services.xml");
    assert!(sidecar.is_file());
    let sidecar_body = fs::read_to_string(&sidecar).unwrap();
    assert!(sidecar_body.contains("<service"));
    assert!(sidecar_body.contains("com.example.app.gen.SyncForegroundService"));
    assert_well_formed_comments(&sidecar_body);
    assert!(sidecar_body.contains("android:foregroundServiceType=\"dataSync\""));

    let _ = fs::remove_dir_all(&root);
}

#[test]
fn emit_app_writes_swift_bgtask_and_sidecar() {
    let root = scratch_root("ios-bg");
    let ios_root = root.join("ios");
    fs::create_dir_all(ios_root.join("MyApp")).unwrap();
    fs::create_dir_all(ios_root.join("MyApp.xcodeproj")).unwrap();

    let manifest = Manifest::parse(SERVICE_MANIFEST).unwrap();
    let opts = AppOpts {
        root: Some(root.clone()),
        ios_root: Some(ios_root.clone()),
        android: Some(false),
        extra_manifests: vec![manifest],
        extra_contracts: vec![dummy_contract()],
        ..AppOpts::default()
    };

    emit_app_with(opts);

    let swift = ios_root.join("MyApp/Plugins/Background/SyncBackgroundHandler.swift");
    assert!(swift.is_file(), "swift class file at {}", swift.display());
    let contents = fs::read_to_string(&swift).unwrap();
    assert!(contents.contains("public enum SyncBackgroundHandler"));
    assert!(contents.contains("TASK_ID: String = \"com.myapp.sync.refresh\""));
    assert!(contents.contains("BGAppRefreshTaskRequest"));

    let sidecar = ios_root.join("MyApp/Info.plist.background.xml");
    assert!(sidecar.is_file());
    let sidecar_body = fs::read_to_string(&sidecar).unwrap();
    assert!(sidecar_body.contains("BGTaskSchedulerPermittedIdentifiers"));
    assert!(sidecar_body.contains("com.myapp.sync.refresh"));
    assert_well_formed_comments(&sidecar_body);

    let _ = fs::remove_dir_all(&root);
}

#[test]
fn emit_app_patches_android_manifest_between_markers() {
    let root = scratch_root("android-patch");
    let android_root = root.join("android");
    fs::create_dir_all(android_root.join("app/src/main/java")).unwrap();
    fs::write(
        android_root.join("app/build.gradle.kts"),
        "android {\n    namespace = \"com.example.app\"\n}\n",
    )
    .unwrap();
    let android_manifest_path = android_root.join("app/src/main/AndroidManifest.xml");
    fs::write(
        &android_manifest_path,
        r#"<?xml version="1.0" encoding="utf-8"?>
<manifest xmlns:android="http://schemas.android.com/apk/res/android">
    <application>
        <activity android:name=".MainActivity" />
        <!-- istmo:services:start -->
        <!-- istmo:services:end -->
    </application>
</manifest>
"#,
    )
    .unwrap();

    let manifest = Manifest::parse(SERVICE_MANIFEST).unwrap();
    let opts = AppOpts {
        root: Some(root.clone()),
        android_root: Some(android_root.clone()),
        ios: Some(false),
        extra_manifests: vec![manifest],
        lib_name: Some("myapp".to_owned()),
        extra_contracts: vec![dummy_contract()],
        ..AppOpts::default()
    };

    emit_app_with(opts);

    let patched = fs::read_to_string(&android_manifest_path).unwrap();
    let start = patched.find("<!-- istmo:services:start -->").unwrap();
    let end = patched.find("<!-- istmo:services:end -->").unwrap();
    let managed = &patched[start..end];
    assert!(
        managed.contains("com.example.app.gen.SyncForegroundService"),
        "managed block should carry service element, got: {managed}",
    );

    // Idempotent: second run must not grow the managed block.
    let manifest = Manifest::parse(SERVICE_MANIFEST).unwrap();
    let opts = AppOpts {
        root: Some(root.clone()),
        android_root: Some(android_root),
        ios: Some(false),
        extra_manifests: vec![manifest],
        lib_name: Some("myapp".to_owned()),
        extra_contracts: vec![dummy_contract()],
        ..AppOpts::default()
    };
    emit_app_with(opts);
    let second = fs::read_to_string(&android_manifest_path).unwrap();
    assert_eq!(patched, second);

    let _ = fs::remove_dir_all(&root);
}

#[test]
fn emit_app_patches_ios_info_plist_between_markers() {
    let root = scratch_root("ios-patch");
    let ios_root = root.join("ios");
    fs::create_dir_all(ios_root.join("MyApp")).unwrap();
    fs::create_dir_all(ios_root.join("MyApp.xcodeproj")).unwrap();
    let plist_path = ios_root.join("MyApp/Info.plist");
    fs::write(
        &plist_path,
        r#"<?xml version="1.0" encoding="UTF-8"?>
<plist version="1.0">
<dict>
    <key>CFBundleIdentifier</key>
    <string>com.example.app</string>
    <!-- istmo:background:start -->
    <!-- istmo:background:end -->
</dict>
</plist>
"#,
    )
    .unwrap();

    let manifest = Manifest::parse(SERVICE_MANIFEST).unwrap();
    let opts = AppOpts {
        root: Some(root.clone()),
        ios_root: Some(ios_root),
        android: Some(false),
        extra_manifests: vec![manifest],
        extra_contracts: vec![dummy_contract()],
        ..AppOpts::default()
    };

    emit_app_with(opts);

    let patched = fs::read_to_string(&plist_path).unwrap();
    let start = patched.find("<!-- istmo:background:start -->").unwrap();
    let end = patched.find("<!-- istmo:background:end -->").unwrap();
    let managed = &patched[start..end];
    assert!(managed.contains("BGTaskSchedulerPermittedIdentifiers"));
    assert!(managed.contains("com.myapp.sync.refresh"));

    let _ = fs::remove_dir_all(&root);
}

const INFO_PLIST_MANIFEST: &str = r#"
[plugin]
id = "istmo.biometric"

[plugin.info_plist]
NSFaceIDUsageDescription = "Plugin default reason"
"#;

const OTHER_INFO_PLIST_MANIFEST: &str = r#"
[plugin]
id = "istmo.other"

[plugin.info_plist]
NSFaceIDUsageDescription = "Conflicting reason"
UIFileSharingEnabled = true
"#;

#[test]
fn emit_app_merges_plugin_info_plist_entries_with_app_overrides() {
    let root = scratch_root("ios-info-plist");
    let ios_root = root.join("ios");
    fs::create_dir_all(ios_root.join("MyApp")).unwrap();
    fs::create_dir_all(ios_root.join("MyApp.xcodeproj")).unwrap();
    let plist_path = ios_root.join("MyApp/Info.plist");
    fs::write(
        &plist_path,
        r#"<?xml version="1.0" encoding="UTF-8"?>
<plist version="1.0">
<dict>
    <!-- istmo:background:start -->
    <!-- istmo:background:end -->
</dict>
</plist>
"#,
    )
    .unwrap();

    let emit = |app_toml: &str| {
        fs::write(root.join("istmo.toml"), app_toml).unwrap();
        let opts = AppOpts {
            root: Some(root.clone()),
            ios_root: Some(ios_root.clone()),
            android: Some(false),
            extra_manifests: vec![
                Manifest::parse(INFO_PLIST_MANIFEST).unwrap(),
                Manifest::parse(OTHER_INFO_PLIST_MANIFEST).unwrap(),
            ],
            extra_contracts: vec![dummy_contract()],
            ..AppOpts::default()
        };
        emit_app_with(opts);
        fs::read_to_string(&plist_path).unwrap()
    };

    // First plugin wins on conflicting keys; unrelated keys are kept.
    let patched = emit("[app]\n");
    assert!(
        patched.contains(
            "<key>NSFaceIDUsageDescription</key>\n<string>Plugin default reason</string>"
        )
    );
    assert!(!patched.contains("Conflicting reason"));
    assert!(patched.contains("<key>UIFileSharingEnabled</key>\n<true/>"));
    let sidecar = fs::read_to_string(ios_root.join("MyApp/Info.plist.background.xml")).unwrap();
    assert!(sidecar.contains("Plugin default reason"));
    assert_well_formed_comments(&sidecar);

    // `[app.info_plist]` overrides the plugin default.
    let patched = emit("[app]\n\n[app.info_plist]\nNSFaceIDUsageDescription = \"App reason\"\n");
    assert!(patched.contains("<string>App reason</string>"));
    assert!(!patched.contains("Plugin default reason"));
    assert_eq!(patched.matches("NSFaceIDUsageDescription").count(), 1);

    let _ = fs::remove_dir_all(&root);
}

/// XML comments do not nest: every `<!--` must be closed by `-->`
/// before the next `<!--` opens, and `--` may not appear inside.
fn assert_well_formed_comments(xml: &str) {
    let mut rest = xml;
    while let Some(open) = rest.find("<!--") {
        let after = &rest[open + 4..];
        let close = after
            .find("-->")
            .unwrap_or_else(|| panic!("unterminated comment in:\n{xml}"));
        let body = &after[..close];
        assert!(
            !body.contains("<!--") && !body.contains("--"),
            "malformed comment `{body}` in:\n{xml}"
        );
        rest = &after[close + 3..];
    }
}

fn dummy_contract() -> istmo_build::Contract {
    istmo_build::Contract {
        plugin_id: "myapp.dummy".to_owned(),
        type_name: "Dummy".to_owned(),
        methods: vec![istmo_build::Method {
            name: "ping".to_owned(),
            kind: istmo_build::MethodKind::Unary,
            args: vec![],
            returns: istmo_build::TypeRef::Unit,
            error: None,
        }],
        init: None,
        shared: Vec::new(),
        types: vec![],
    }
}

#[test]
fn emit_app_merges_plugin_plist_fragments_into_marked_info_plist() {
    let root = scratch_root("ios-plist-fragments");
    let ios_root = root.join("ios");
    let app_dir = ios_root.join("MyApp");
    fs::create_dir_all(&app_dir).unwrap();
    fs::write(
        app_dir.join("Info.plist"),
        "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n<plist version=\"1.0\">\n<dict>\n\
         \t<key>CFBundleName</key>\n\t<string>MyApp</string>\n\
         \t<!-- istmo:plugins:start -->\n\t<!-- istmo:plugins:end -->\n</dict>\n</plist>\n",
    )
    .unwrap();

    let plugin_dir = root.join("plugin-native-ios");
    fs::create_dir_all(&plugin_dir).unwrap();
    fs::write(
        plugin_dir.join("Info.plist.fragment"),
        "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n<plist version=\"1.0\"><dict>\
         <key>NSPhotoLibraryAddUsageDescription</key><string>Save shared images</string>\
         <key>CFBundleName</key><string>Ignored</string>\
         </dict></plist>\n",
    )
    .unwrap();
    fs::write(
        plugin_dir.join("App.entitlements.fragment"),
        "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n<plist version=\"1.0\"><dict>\
         <key>com.apple.security.application-groups</key>\
         <array><string>group.$(PRODUCT_BUNDLE_IDENTIFIER)</string></array>\
         </dict></plist>\n",
    )
    .unwrap();

    let opts = AppOpts {
        root: Some(root.clone()),
        ios_root: Some(ios_root),
        ios_app_dir: Some("MyApp".to_owned()),
        android: Some(false),
        extra_contracts: vec![dummy_contract()],
        extra_native_ios_dirs: vec![("ISTMO_SHARE".to_owned(), plugin_dir)],
        ..AppOpts::default()
    };
    emit_app_with(opts);

    let info = fs::read_to_string(app_dir.join("Info.plist")).unwrap();
    assert!(info.contains("NSPhotoLibraryAddUsageDescription"), "{info}");
    assert!(!info.contains("Ignored"), "app keys must win: {info}");
    assert!(app_dir.join("Info.plist.plugins.xml").is_file());

    let sidecar = fs::read_to_string(app_dir.join("MyApp.entitlements.plugins.xml")).unwrap();
    assert!(
        sidecar.contains("com.apple.security.application-groups"),
        "{sidecar}"
    );

    let yaml = fs::read_to_string(app_dir.join("istmo-plugins.yml")).unwrap();
    assert!(yaml.contains("\"*.fragment\""), "{yaml}");

    let _ = fs::remove_dir_all(&root);
}

#[test]
fn emit_app_writes_registry_in_fixed_package() {
    let root = scratch_root("android-registry");
    let android_root = root.join("android");
    fs::create_dir_all(android_root.join("app")).unwrap();
    fs::write(
        android_root.join("app/build.gradle.kts"),
        "android {\n    namespace = \"com.example.app\"\n}\n",
    )
    .unwrap();

    let share = Manifest::parse(
        "[plugin]\nid = \"myapp.dummy\"\nandroid_backend = \"dev.acme.DummyBackendImpl\"\n\
         android_backend_arg = \"activity\"\nios_backend = \"AcmeDummy\"\n",
    )
    .unwrap();
    let ios_root = root.join("ios");
    fs::create_dir_all(ios_root.join("MyApp")).unwrap();

    emit_app_with(AppOpts {
        root: Some(root.clone()),
        android_root: Some(android_root.clone()),
        ios_root: Some(ios_root.clone()),
        ios_app_dir: Some("MyApp".to_owned()),
        extra_manifests: vec![share],
        extra_contracts: vec![dummy_contract()],
        ..AppOpts::default()
    });

    let registry = fs::read_to_string(
        android_root.join("app/src/main/java/dev/istmo/generated/IstmoPluginRegistry.kt"),
    )
    .unwrap();
    assert!(
        registry.contains("val backend = dev.acme.DummyBackendImpl(host)"),
        "{registry}"
    );
    assert!(registry.contains("com.example.app.gen.DummyDispatcher.PLUGIN_ID"));
    assert!(
        !android_root
            .join("app/src/main/java/com/example/app/gen/IstmoPluginRegistry.kt")
            .exists()
    );

    let swift =
        fs::read_to_string(ios_root.join("MyApp/Plugins/IstmoPluginRegistry.swift")).unwrap();
    assert!(swift.contains("DummyDispatcher(backend: AcmeDummy(), codecs: DummyCodecsImpl())"));

    let _ = fs::remove_dir_all(&root);
}

#[test]
fn emit_app_generates_into_the_plugin_android_package() {
    let root = scratch_root("android-plugin-package");
    let android_root = root.join("android");
    let java = android_root.join("app/src/main/java");
    fs::create_dir_all(android_root.join("app")).unwrap();
    fs::write(
        android_root.join("app/build.gradle.kts"),
        "android {\n    namespace = \"com.example.app\"\n}\n",
    )
    .unwrap();
    let plugin = Manifest::parse(
        "[plugin]\nid = \"myapp.dummy\"\nandroid_package = \"dev.acme.dummy\"\n\
         android_backend_arg = \"activity\"\n",
    )
    .unwrap();

    emit_app_with(AppOpts {
        root: Some(root.clone()),
        android_root: Some(android_root),
        ios: Some(false),
        seed_backends: true,
        extra_manifests: vec![plugin],
        extra_contracts: vec![dummy_contract()],
        // An inline manifest advertises no `native/android/` dir.
        per_plugin: opt_in("myapp.dummy"),
        ..AppOpts::default()
    });

    let dispatcher = fs::read_to_string(java.join("dev/acme/dummy/DummyDispatcher.kt")).unwrap();
    assert!(
        dispatcher.starts_with("package dev.acme.dummy\n"),
        "{dispatcher}"
    );
    assert!(java.join("dev/acme/dummy/DummyTypes.kt").is_file());
    assert!(java.join("dev/acme/dummy/.gitignore").is_file());
    assert!(
        !java.join("dev/acme/dummy/DummyBackendImpl.kt").exists(),
        "the plugin ships its own backend"
    );
    assert!(
        !java.join("com/example/app/gen/DummyTypes.kt").exists(),
        "nothing lands in the app package"
    );

    let registry =
        fs::read_to_string(java.join("dev/istmo/generated/IstmoPluginRegistry.kt")).unwrap();
    assert!(
        registry.contains("val backend = dev.acme.dummy.DummyBackendImpl(host)"),
        "{registry}"
    );
    assert!(registry.contains("dev.acme.dummy.DummyDispatcher.PLUGIN_ID"));
    assert!(!registry.contains("com.example.app.gen"), "{registry}");

    let _ = fs::remove_dir_all(&root);
}

#[test]
fn emit_app_writes_ios_project_files() {
    let root = scratch_root("ios-project");
    fs::write(
        root.join("istmo.toml"),
        "[app]\nid = \"com.example.myapp\"\nname = \"My App\"\nbuild = 5\nrust_entry = true\n\n\
         [min_versions]\nios = \"15.0\"\n",
    )
    .unwrap();
    let ios_root = root.join("ios");
    let app_dir = ios_root.join("MyApp");
    fs::create_dir_all(&app_dir).unwrap();

    emit_app_with(AppOpts {
        root: Some(root.clone()),
        ios_root: Some(ios_root.clone()),
        android: Some(false),
        lib_name: Some("my_app".to_owned()),
        ..AppOpts::default()
    });

    let xcconfig = fs::read_to_string(ios_root.join(".istmo/Istmo.xcconfig")).unwrap();
    assert!(
        xcconfig.contains("PRODUCT_BUNDLE_IDENTIFIER = com.example.myapp"),
        "{xcconfig}"
    );
    assert!(xcconfig.contains("CURRENT_PROJECT_VERSION = 5"));
    assert!(xcconfig.contains("ISTMO_DISPLAY_NAME = My App"));
    assert!(xcconfig.contains("IPHONEOS_DEPLOYMENT_TARGET = 15.0"));
    assert!(xcconfig.contains("OTHER_LDFLAGS = $(inherited) -lmy_app"));

    let script = ios_root.join(".istmo/build-rust.sh");
    let body = fs::read_to_string(&script).unwrap();
    assert!(body.contains("LIB_NAME=\"${ISTMO_RUST_LIB:-my_app}\""));
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        assert_ne!(
            fs::metadata(&script).unwrap().permissions().mode() & 0o111,
            0
        );
    }

    let yaml = fs::read_to_string(app_dir.join("istmo-plugins.yml")).unwrap();
    assert!(
        yaml.contains("PRODUCT_BUNDLE_IDENTIFIER: \"com.example.myapp\""),
        "{yaml}"
    );
    assert!(
        yaml.contains("${PROJECT_DIR}/.istmo/build-rust.sh"),
        "{yaml}"
    );

    let entry = fs::read_to_string(app_dir.join("Plugins/IstmoMain.swift")).unwrap();
    assert!(entry.contains("@_silgen_name(\"istmo_run_ios\")"));
    assert!(app_dir.join("Plugins/IstmoPluginRegistry.swift").is_file());

    let _ = fs::remove_dir_all(&root);
}

#[test]
#[should_panic(expected = "app.andorid_package")]
fn emit_app_fails_on_unknown_app_key() {
    let root = scratch_root("bad-app-key");
    fs::write(
        root.join("istmo.toml"),
        "[app]\nandorid_package = \"x.y\"\n",
    )
    .unwrap();
    fs::create_dir_all(root.join("android")).unwrap();
    emit_app_with(AppOpts {
        root: Some(root),
        ..AppOpts::default()
    });
}

fn opt_in(plugin_id: &str) -> std::collections::HashMap<String, istmo_build::AppPluginOpts> {
    std::collections::HashMap::from([(
        plugin_id.to_owned(),
        istmo_build::AppPluginOpts {
            auto_register: Some(true),
            ..istmo_build::AppPluginOpts::default()
        },
    )])
}

/// Android + iOS app roots for registry tests.
fn registry_roots(subdir: &str) -> (std::path::PathBuf, std::path::PathBuf, std::path::PathBuf) {
    let root = scratch_root(subdir);
    let android_root = root.join("android");
    fs::create_dir_all(android_root.join("app")).unwrap();
    fs::write(
        android_root.join("app/build.gradle.kts"),
        "android {\n    namespace = \"com.example.app\"\n}\n",
    )
    .unwrap();
    let ios_root = root.join("ios");
    fs::create_dir_all(ios_root.join("MyApp")).unwrap();
    (root, android_root, ios_root)
}

/// The Kotlin and Swift registries emitted for `manifest` + the dummy
/// contract.
fn registries(subdir: &str, manifest: Option<&str>, opts: AppOpts) -> (String, String) {
    let (root, android_root, ios_root) = registry_roots(subdir);
    emit_app_with(AppOpts {
        root: Some(root.clone()),
        android_root: Some(android_root.clone()),
        ios_root: Some(ios_root.clone()),
        ios_app_dir: Some("MyApp".to_owned()),
        extra_manifests: manifest
            .map(|m| Manifest::parse(m).unwrap())
            .into_iter()
            .collect(),
        extra_contracts: vec![dummy_contract()],
        ..opts
    });
    let kotlin = fs::read_to_string(
        android_root.join("app/src/main/java/dev/istmo/generated/IstmoPluginRegistry.kt"),
    )
    .unwrap();
    let swift =
        fs::read_to_string(ios_root.join("MyApp/Plugins/IstmoPluginRegistry.swift")).unwrap();
    let _ = fs::remove_dir_all(&root);
    (kotlin, swift)
}

#[test]
fn rust_hosted_plugin_stays_out_of_both_registries() {
    let (kotlin, swift) = registries(
        "registry-rust-hosted",
        Some("[plugin]\nid = \"myapp.dummy\"\nclient_type = \"::dummy::DummyClient\"\n"),
        AppOpts::default(),
    );
    assert!(!kotlin.contains("Dummy"), "{kotlin}");
    assert!(!swift.contains("Dummy"), "{swift}");
}

#[test]
fn app_local_contract_without_backend_stays_out_of_both_registries() {
    let (kotlin, swift) = registries("registry-app-local", None, AppOpts::default());
    assert!(!kotlin.contains("Dummy"), "{kotlin}");
    assert!(!swift.contains("Dummy"), "{swift}");
}

#[test]
fn declared_backend_registers_only_on_its_platform() {
    let (kotlin, swift) = registries(
        "registry-android-only",
        Some("[plugin]\nid = \"myapp.dummy\"\nandroid_backend = \"dev.acme.DummyImpl\"\n"),
        AppOpts::default(),
    );
    assert!(
        kotlin.contains("dev.acme.DummyImpl(appContext)"),
        "{kotlin}"
    );
    assert!(!swift.contains("Dummy"), "{swift}");

    let (kotlin, swift) = registries(
        "registry-ios-only",
        Some("[plugin]\nid = \"myapp.dummy\"\nios_backend = \"AcmeDummy\"\n"),
        AppOpts::default(),
    );
    assert!(!kotlin.contains("Dummy"), "{kotlin}");
    assert!(
        swift.contains("DummyDispatcher(backend: AcmeDummy()"),
        "{swift}"
    );
}

#[test]
fn seeded_or_opted_in_app_local_backend_registers_on_both_platforms() {
    for (subdir, opts) in [
        (
            "registry-seeded",
            AppOpts {
                seed_backends: true,
                ..AppOpts::default()
            },
        ),
        (
            "registry-opt-in",
            AppOpts {
                per_plugin: opt_in("myapp.dummy"),
                ..AppOpts::default()
            },
        ),
    ] {
        let (kotlin, swift) = registries(subdir, None, opts);
        assert!(
            kotlin.contains("com.example.app.gen.DummyBackendImpl(appContext)"),
            "{kotlin}"
        );
        assert!(
            swift.contains("DummyDispatcher(backend: DummyBackendImpl()"),
            "{swift}"
        );
    }
}

#[test]
fn auto_register_false_still_wins_over_a_declared_backend() {
    let (kotlin, swift) = registries(
        "registry-opt-out",
        Some(
            "[plugin]\nid = \"myapp.dummy\"\nauto_register = false\n\
             android_backend = \"dev.acme.DummyImpl\"\nios_backend = \"AcmeDummy\"\n",
        ),
        AppOpts::default(),
    );
    assert!(!kotlin.contains("Dummy"), "{kotlin}");
    assert!(!swift.contains("Dummy"), "{swift}");
}

#[test]
fn desktop_only_plugin_generates_no_mobile_sources() {
    let (root, android_root, ios_root) = registry_roots("targets-desktop");
    emit_app_with(AppOpts {
        root: Some(root.clone()),
        android_root: Some(android_root.clone()),
        ios_root: Some(ios_root.clone()),
        ios_app_dir: Some("MyApp".to_owned()),
        extra_manifests: vec![
            Manifest::parse(
                "[plugin]\nid = \"myapp.dummy\"\ntargets = [\"desktop\", \"web\"]\n\
                 android_backend = \"dev.acme.DummyImpl\"\nios_backend = \"AcmeDummy\"\n",
            )
            .unwrap(),
        ],
        extra_contracts: vec![dummy_contract()],
        seed_backends: true,
        ..AppOpts::default()
    });
    let kotlin_dir = android_root.join("app/src/main/java/com/example/app/gen");
    assert!(!kotlin_dir.join("DummyDispatcher.kt").exists());
    assert!(!kotlin_dir.join("DummyBackendImpl.kt").exists());
    assert!(!ios_root.join("MyApp/Plugins/Dummy").exists());
    let kotlin = fs::read_to_string(
        android_root.join("app/src/main/java/dev/istmo/generated/IstmoPluginRegistry.kt"),
    )
    .unwrap();
    let swift =
        fs::read_to_string(ios_root.join("MyApp/Plugins/IstmoPluginRegistry.swift")).unwrap();
    assert!(!kotlin.contains("Dummy"), "{kotlin}");
    assert!(!swift.contains("Dummy"), "{swift}");
    let _ = fs::remove_dir_all(&root);
}

#[test]
fn android_target_only_skips_swift() {
    let (kotlin, swift) = registries(
        "targets-android",
        Some(
            "[plugin]\nid = \"myapp.dummy\"\ntargets = [\"android\", \"desktop\"]\n\
             android_backend = \"dev.acme.DummyImpl\"\nios_backend = \"AcmeDummy\"\n",
        ),
        AppOpts::default(),
    );
    assert!(
        kotlin.contains("dev.acme.DummyImpl(appContext)"),
        "{kotlin}"
    );
    assert!(!swift.contains("Dummy"), "{swift}");
}

#[test]
fn app_swift_packages_land_in_the_xcodegen_fragment() {
    let root = scratch_root("ios-swift-packages");
    fs::write(
        root.join("istmo.toml"),
        "[app]\nid = \"com.example.myapp\"\n\n\
         [[swift_package]]\nurl = \"https://github.com/google/GoogleSignIn-iOS.git\"\n\
         product = \"GoogleSignIn\"\nfrom_version = \"7.0.0\"\n\n\
         [[swift_package]]\nurl = \"https://github.com/google/GoogleSignIn-iOS.git\"\n\
         product = \"GoogleSignInSwift\"\nfrom_version = \"7.1.0\"\n",
    )
    .unwrap();
    let ios_root = root.join("ios");
    fs::create_dir_all(ios_root.join("MyApp")).unwrap();

    emit_app_with(AppOpts {
        root: Some(root.clone()),
        ios_root: Some(ios_root.clone()),
        android: Some(false),
        lib_name: Some("my_app".to_owned()),
        ..AppOpts::default()
    });

    let yaml = fs::read_to_string(ios_root.join("MyApp/istmo-plugins.yml")).unwrap();
    assert!(
        yaml.contains(
            "packages:\n  \"GoogleSignIn-iOS\":\n    \
             url: \"https://github.com/google/GoogleSignIn-iOS.git\"\n    from: \"7.1.0\"\n"
        ),
        "{yaml}"
    );
    assert!(
        yaml.contains(
            "      - package: \"GoogleSignIn-iOS\"\n        product: \"GoogleSignInSwift\"\n"
        ),
        "{yaml}"
    );
    let _ = fs::remove_dir_all(&root);
}

#[test]
fn switching_role_removes_the_other_roles_generated_files() {
    let (root, android_root, ios_root) = registry_roots("role-switch");
    let java = android_root.join("app/src/main/java/com/example/app/gen");
    let swift = ios_root.join("MyApp/Plugins/Dummy/Generated");
    let emit = |role: istmo_build::Role| {
        emit_app_with(AppOpts {
            root: Some(root.clone()),
            android_root: Some(android_root.clone()),
            ios_root: Some(ios_root.clone()),
            ios_app_dir: Some("MyApp".to_owned()),
            extra_contracts: vec![dummy_contract()],
            per_plugin: std::collections::HashMap::from([(
                "myapp.dummy".to_owned(),
                istmo_build::AppPluginOpts {
                    role: Some(role),
                    ..istmo_build::AppPluginOpts::default()
                },
            )]),
            ..AppOpts::default()
        });
    };
    let host_files = [
        java.join("DummyDispatcher.kt"),
        swift.join("DummyDispatcher.swift"),
    ];
    let client_files = [
        java.join("DummyClient.kt"),
        java.join("DummyCodecs.kt"),
        swift.join("DummyClient.swift"),
    ];

    emit(istmo_build::Role::Client);
    assert!(client_files.iter().all(|f| f.is_file()));
    emit(istmo_build::Role::Host);
    assert!(host_files.iter().all(|f| f.is_file()));
    assert!(
        client_files.iter().all(|f| !f.exists()),
        "client files survived the switch to host"
    );

    emit(istmo_build::Role::Client);
    assert!(client_files.iter().all(|f| f.is_file()));
    assert!(host_files.iter().all(|f| !f.exists()));

    // A hand-written file of the same name is never touched.
    fs::write(&client_files[0], "package com.example.app.gen\n").unwrap();
    emit(istmo_build::Role::Host);
    assert!(client_files[0].is_file());
    let _ = fs::remove_dir_all(&root);
}
