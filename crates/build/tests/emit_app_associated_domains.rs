//! `[[app.associated_domain]]` end to end: Android filters and
//! `asset_statements`, Apple entitlements and the server files.

use std::fs;
use std::path::{Path, PathBuf};

use istmo_build::{AppOpts, emit_app_with};

const FP: &str = "14:6D:E9:83:C5:73:06:50:D8:EE:B9:95:2F:34:FC:64:16:A0:83:42:E6:1D:BE:A8:8A:04:96:B2:3F:CF:44:E5";

fn scratch(name: &str) -> PathBuf {
    let root =
        std::env::temp_dir().join(format!("istmo-assoc-domains-{name}-{}", std::process::id()));
    let _ = fs::remove_dir_all(&root);
    fs::create_dir_all(root.join("src")).unwrap();
    fs::write(root.join("src/lib.rs"), "fn main() {}\n").unwrap();
    let main = root.join("android/app/src/main");
    fs::create_dir_all(main.join("java")).unwrap();
    fs::write(
        root.join("android/app/build.gradle.kts"),
        "android {\n    namespace = \"com.example.app\"\n}\n",
    )
    .unwrap();
    fs::write(
        main.join("AndroidManifest.xml"),
        "<manifest xmlns:android=\"http://schemas.android.com/apk/res/android\">\n\
         <application>\n<!-- istmo:services:start -->\n<!-- istmo:services:end -->\n\
         <activity android:name=\".Main\">\n<!-- istmo:documents:start -->\n\
         <!-- istmo:documents:end -->\n</activity>\n</application>\n</manifest>\n",
    )
    .unwrap();
    fs::create_dir_all(root.join("ios/Demo")).unwrap();
    root
}

fn emit(root: &Path) {
    emit_app_with(AppOpts {
        root: Some(root.to_path_buf()),
        ios_app_dir: Some("Demo".into()),
        lib_name: Some("demo".into()),
        ..AppOpts::default()
    });
}

#[test]
fn domains_reach_the_manifest_the_entitlements_and_the_server_files() {
    let root = scratch("full");
    fs::write(
        root.join("istmo.toml"),
        format!(
            "[app]\nid = \"com.example.app\"\n\n\
             [[app.associated_domain]]\nhost = \"links.example.com\"\npaths = [\"/r/\"]\n\
             web_credentials = true\n\n\
             [app.site_association]\napple_team_id = \"ABCDE12345\"\nandroid_sha256 = [\"{FP}\"]\n"
        ),
    )
    .unwrap();
    emit(&root);

    let manifest =
        fs::read_to_string(root.join("android/app/src/main/AndroidManifest.xml")).unwrap();
    assert!(
        manifest.contains("<intent-filter android:autoVerify=\"true\">"),
        "{manifest}"
    );
    assert!(manifest.contains("<data android:host=\"links.example.com\"/>"));
    assert!(manifest.contains("<data android:pathPrefix=\"/r/\"/>"));
    assert!(
        manifest.contains("android:name=\"asset_statements\""),
        "{manifest}"
    );

    let entitlements = fs::read_to_string(root.join("ios/Demo/Demo.entitlements.plugins.xml"))
        .expect("entitlements sidecar");
    assert!(entitlements.contains("com.apple.developer.associated-domains"));
    assert!(entitlements.contains("<string>applinks:links.example.com</string>"));
    assert!(entitlements.contains("<string>webcredentials:links.example.com</string>"));

    let well_known = root.join(".istmo/site-association/links.example.com/.well-known");
    let assetlinks = fs::read_to_string(well_known.join("assetlinks.json")).unwrap();
    assert!(assetlinks.contains("\"package_name\": \"com.example.app\""));
    assert!(assetlinks.contains(FP));
    assert!(assetlinks.contains("delegate_permission/common.get_login_creds"));
    let aasa = fs::read_to_string(well_known.join("apple-app-site-association")).unwrap();
    assert!(aasa.contains("ABCDE12345.com.example.app"));
    assert!(aasa.contains("\"/r/*\""));

    // Dropping the table removes every output.
    fs::write(root.join("istmo.toml"), "[app]\nid = \"com.example.app\"\n").unwrap();
    emit(&root);
    let manifest =
        fs::read_to_string(root.join("android/app/src/main/AndroidManifest.xml")).unwrap();
    assert!(!manifest.contains("autoVerify"), "{manifest}");
    assert!(!manifest.contains("asset_statements"), "{manifest}");
    assert!(!root.join(".istmo/site-association").exists());
    let _ = fs::remove_dir_all(&root);
}
