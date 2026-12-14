//! `ios/.istmo/` and the `istmo-plugins.yml` xcodegen fragment — what an
//! app's `build.rs` hands to the Xcode project.
//!
//! - `Istmo.xcconfig` carries the app identity from `[app]` (bundle id,
//!   version, build number, display name, deployment target, app icon)
//!   plus the linker settings for the Rust static library. It is the
//!   Xcode twin of what the `io.github.sergioribera.istmo` Gradle plugin applies on
//!   Android, and plays the role of Flutter's `Generated.xcconfig`.
//! - `build-rust.sh` is the pre-build phase that runs cargo for every
//!   architecture Xcode builds and stages `lib<crate>.a`.
//! - `istmo-plugins.yml` (next to the app sources) wires all of the above
//!   into xcodegen projects: plugin sources, the same build settings, the
//!   pre-build phase, the generated icon catalog and the staged asset
//!   folder.
//!
//! Hand-made Xcode projects base their target configuration on
//! `Istmo.xcconfig` and add `build-rust.sh` as a Run Script phase.

use std::fmt::Write as _;
use std::path::{Path, PathBuf};

use crate::app_config::AppMetadata;
use crate::app_icon::{AppIcon, IOS_APP_ICON_SET, IconError};
use crate::emit_app::{relativise, write_if_changed};
use crate::min_versions::OsVersion;
use crate::native_deps::SwiftRepository;

/// Generated directory, relative to the iOS project root.
pub const IOS_GENERATED_DIR: &str = ".istmo";

const XCCONFIG_FILE: &str = "Istmo.xcconfig";
const BUILD_SCRIPT_FILE: &str = "build-rust.sh";
const ASSET_CATALOG_DIR: &str = "Assets.xcassets";
/// Staged app + plugin assets. Shipped as a folder reference, so the
/// directory name is kept and the files land at `<bundle>/Assets/…`,
/// where `istmo_ios::assets` reads them.
const ASSET_FOLDER_DIR: &str = "Assets";
const FRAGMENT_FILE: &str = "istmo-plugins.yml";

#[derive(Debug, Clone, PartialEq, Eq)]
enum SettingValue {
    Scalar(String),
    List(Vec<String>),
}

/// The consuming app's Xcode project (`<crate>/ios/`) and its app
/// target directory.
#[derive(Debug, Clone)]
pub struct IosProject {
    root: PathBuf,
    app_dir: String,
}

impl IosProject {
    #[must_use]
    pub fn new(root: &Path, app_dir: &str) -> Self {
        Self {
            root: root.to_path_buf(),
            app_dir: app_dir.to_owned(),
        }
    }

    #[must_use]
    pub fn root(&self) -> &Path {
        &self.root
    }

    #[must_use]
    pub fn app_dir(&self) -> &str {
        &self.app_dir
    }

    /// `<root>/<app_dir>`, the app target's source directory.
    #[must_use]
    pub fn app_path(&self) -> PathBuf {
        self.root.join(&self.app_dir)
    }

    fn generated_dir(&self) -> PathBuf {
        self.root.join(IOS_GENERATED_DIR)
    }

    /// `<root>/.istmo/Assets`, the staged asset tree. It sits outside
    /// the app source directory: projects routinely list that directory
    /// as a source group, which would also copy every staged file flat
    /// into the bundle root next to the folder reference.
    #[must_use]
    pub fn asset_folder_path(&self) -> PathBuf {
        self.generated_dir().join(ASSET_FOLDER_DIR)
    }

    /// `<root>/.istmo/NotificationSounds`, the staged
    /// `[app.notifications] sounds`: bundle resources copied flat into the
    /// bundle root, where `UNNotificationSound(named:)` looks.
    #[must_use]
    pub fn notification_sounds_path(&self) -> PathBuf {
        self.root.join(crate::notifications::IOS_SOUNDS_DIR)
    }

    /// Write `Istmo.xcconfig` and `build-rust.sh`.
    pub fn write_generated(&self, app: &AppMetadata) {
        let dir = self.generated_dir();
        write_if_changed(&dir.join(XCCONFIG_FILE), &render_xcconfig(app));
        let script = dir.join(BUILD_SCRIPT_FILE);
        let crate_dir = relativise(&dir, &app.krate.manifest_dir)
            .unwrap_or_else(|| app.krate.manifest_dir.display().to_string());
        write_if_changed(&script, &render_build_script(app, &crate_dir));
        make_executable(&script);
        crate::fsx::mark_generated_dir(&dir);
    }

    /// Write the `IstmoAppIcon` asset catalog.
    pub fn write_icon(&self, icon: &AppIcon) -> Result<(), IconError> {
        icon.write_ios_app_icon_set(&self.generated_dir().join(ASSET_CATALOG_DIR))
    }

    /// Write `<app_dir>/istmo-plugins.yml`.
    ///
    /// `plugin_dirs` are the linked plugins' `native/ios/` directories;
    /// `plugin_min_ios` the strictest plugin `[min_versions] ios` with
    /// the plugin that requires it, checked again from Xcode;
    /// `swift_packages` the merged `[[swift_package]]` entries, declared
    /// as packages and linked into the app target; `notification_sounds`
    /// the staged sound directory, when it holds a sound.
    pub fn write_xcodegen_fragment(
        &self,
        app: &AppMetadata,
        plugin_dirs: &[(String, PathBuf)],
        plugin_min_ios: Option<&(OsVersion, String)>,
        asset_folder: Option<&Path>,
        notification_sounds: Option<&Path>,
        swift_packages: &[SwiftRepository],
    ) {
        let fragment_dir = self.app_path();
        let relative = |target: &Path| {
            relativise(&fragment_dir, target).unwrap_or_else(|| target.display().to_string())
        };
        let app_dir = &self.app_dir;
        let mut yaml = String::new();
        yaml.push_str("# GENERATED by istmo-build — DO NOT EDIT.\n");
        yaml.push_str("# Include this file from your app's `project.yml`:\n");
        yaml.push_str("#   include:\n");
        writeln!(yaml, "#     - path: {app_dir}/{FRAGMENT_FILE}").ok();
        yaml.push_str("# xcodegen merges the entries below into your app target; values set\n");
        yaml.push_str("# in project.yml take precedence over the ones here.\n");
        let (packages, dependencies) = swift_package_yaml(swift_packages);
        yaml.push_str(&packages);
        yaml.push_str("targets:\n");
        writeln!(yaml, "  {app_dir}:").ok();
        yaml.push_str(&dependencies);

        let icon_catalog = app
            .icon
            .image
            .as_ref()
            .map(|_| relative(&self.generated_dir().join(ASSET_CATALOG_DIR)));
        let has_sources = !plugin_dirs.is_empty()
            || icon_catalog.is_some()
            || asset_folder.is_some()
            || notification_sounds.is_some();
        if has_sources {
            yaml.push_str("    sources:\n");
        }
        for (name, dir) in plugin_dirs {
            // xcodegen resolves `path:` relative to the file declaring it;
            // a relative path keeps the fragment portable across machines.
            writeln!(yaml, "      - path: {}", yaml_string(&relative(dir))).ok();
            writeln!(yaml, "        name: {name}").ok();
            yaml.push_str("        type: group\n");
            yaml.push_str("        createIntermediateGroups: true\n");
            yaml.push_str("        excludes:\n");
            yaml.push_str("          - \"*.fragment\"\n");
        }
        if let Some(catalog) = icon_catalog {
            writeln!(yaml, "      - path: {}", yaml_string(&catalog)).ok();
        }
        // `type: folder` is a "blue folder reference": Xcode copies the
        // directory itself into Resources, hierarchy intact, so files
        // resolve at `<bundle>/Assets/<key>`. One reference only — two
        // folders of the same name would both produce `<bundle>/Assets`.
        if let Some(dir) = asset_folder {
            writeln!(yaml, "      - path: {}", yaml_string(&relative(dir))).ok();
            yaml.push_str("        type: folder\n");
            yaml.push_str("        buildPhase: resources\n");
        }
        // A group, not a folder reference: the sounds must sit in the
        // bundle root for `UNNotificationSound(named:)`.
        if let Some(dir) = notification_sounds {
            writeln!(yaml, "      - path: {}", yaml_string(&relative(dir))).ok();
            yaml.push_str("        type: group\n");
            yaml.push_str("        buildPhase: resources\n");
        }

        yaml.push_str("    settings:\n");
        yaml.push_str("      base:\n");
        for (key, value) in build_settings(app) {
            match value {
                SettingValue::Scalar(v) => {
                    writeln!(yaml, "        {key}: {}", yaml_string(&v)).ok();
                }
                SettingValue::List(items) => {
                    writeln!(yaml, "        {key}:").ok();
                    for item in items {
                        writeln!(yaml, "          - {}", yaml_string(&item)).ok();
                    }
                }
            }
        }

        yaml.push_str("    preBuildScripts:\n");
        if let Some((min, plugin)) = plugin_min_ios {
            yaml.push_str("      - name: istmo minimum iOS version\n");
            yaml.push_str("        basedOnDependencyAnalysis: false\n");
            yaml.push_str("        script: |\n");
            writeln!(yaml, "          required=\"{min}\"").ok();
            yaml.push_str("          actual=\"${IPHONEOS_DEPLOYMENT_TARGET:-0}\"\n");
            yaml.push_str(
                "          lowest=$(printf '%s\\n%s\\n' \"$required\" \"$actual\" | sort -t. -k1,1n -k2,2n -k3,3n | head -n1)\n",
            );
            yaml.push_str("          if [ \"$lowest\" != \"$required\" ]; then\n");
            writeln!(
                yaml,
                "            echo \"error: istmo plugin {plugin} requires iOS >= $required, but IPHONEOS_DEPLOYMENT_TARGET is $actual\""
            )
            .ok();
            yaml.push_str("            exit 1\n");
            yaml.push_str("          fi\n");
        }
        yaml.push_str("      - name: istmo cargo build\n");
        yaml.push_str("        basedOnDependencyAnalysis: false\n");
        writeln!(
            yaml,
            "        script: '\"${{PROJECT_DIR}}/{IOS_GENERATED_DIR}/{BUILD_SCRIPT_FILE}\"'"
        )
        .ok();

        write_if_changed(&fragment_dir.join(FRAGMENT_FILE), &yaml);
    }
}

/// `CFBundleShortVersionString` must be up to three dot-separated
/// integers: drop any `SemVer` pre-release / build suffix.
fn marketing_version(version: &str) -> &str {
    version.split(['-', '+']).next().unwrap_or(version)
}

fn build_settings(app: &AppMetadata) -> Vec<(&'static str, SettingValue)> {
    let lib = &app.krate.lib_name;
    let mut settings = vec![
        ("ISTMO_LIB_NAME", SettingValue::Scalar(lib.clone())),
        (
            "LIBRARY_SEARCH_PATHS",
            SettingValue::List(vec![
                "$(inherited)".to_owned(),
                "$(PROJECT_DIR)/build/rust/$(PLATFORM_NAME)/$(CURRENT_ARCH)".to_owned(),
            ]),
        ),
        (
            "OTHER_LDFLAGS",
            SettingValue::List(vec!["$(inherited)".to_owned(), format!("-l{lib}")]),
        ),
        // The cargo pre-build phase writes outside the declared outputs.
        (
            "ENABLE_USER_SCRIPT_SANDBOXING",
            SettingValue::Scalar("NO".to_owned()),
        ),
        (
            "MARKETING_VERSION",
            SettingValue::Scalar(marketing_version(&app.version).to_owned()),
        ),
        (
            "CURRENT_PROJECT_VERSION",
            SettingValue::Scalar(app.build.to_string()),
        ),
        ("ISTMO_DISPLAY_NAME", SettingValue::Scalar(app.name.clone())),
    ];
    if let Some(id) = &app.id {
        settings.push((
            "PRODUCT_BUNDLE_IDENTIFIER",
            SettingValue::Scalar(id.to_string()),
        ));
    }
    if let Some(min) = app.min_ios {
        settings.push((
            "IPHONEOS_DEPLOYMENT_TARGET",
            SettingValue::Scalar(min.to_string()),
        ));
    }
    if app.icon.image.is_some() {
        settings.push((
            "ASSETCATALOG_COMPILER_APPICON_NAME",
            SettingValue::Scalar(IOS_APP_ICON_SET.to_owned()),
        ));
    }
    settings
}

fn render_xcconfig(app: &AppMetadata) -> String {
    let mut out = String::from(
        "// GENERATED by istmo-build — DO NOT EDIT.\n\
         // App identity from istmo.toml `[app]` and the Rust library link\n\
         // settings. Base your app target's configuration on this file, and\n\
         // reference $(MARKETING_VERSION), $(CURRENT_PROJECT_VERSION) and\n\
         // $(ISTMO_DISPLAY_NAME) from Info.plist.\n",
    );
    for (key, value) in build_settings(app) {
        let rendered = match value {
            SettingValue::Scalar(v) => v,
            SettingValue::List(items) => items.join(" "),
        };
        writeln!(out, "{key} = {rendered}").ok();
    }
    out
}

fn render_build_script(app: &AppMetadata, crate_dir: &str) -> String {
    let package = &app.krate.package;
    let lib = &app.krate.lib_name;
    format!(
        r#"#!/bin/bash
# GENERATED by istmo-build — DO NOT EDIT.
# Xcode pre-build phase: compiles the Rust static library for every
# architecture Xcode builds and stages it where LIBRARY_SEARCH_PATHS
# expects it.
#
# Another target (an app extension linking its own Rust crate) reuses it
# with ISTMO_RUST_PACKAGE, ISTMO_RUST_LIB and ISTMO_RUST_MANIFEST set in
# its Run Script phase.
set -euo pipefail

SCRIPT_DIR="$(cd "$(dirname "${{BASH_SOURCE[0]}}")" && pwd)"
PACKAGE="${{ISTMO_RUST_PACKAGE:-{package}}}"
LIB_NAME="${{ISTMO_RUST_LIB:-{lib}}}"
MANIFEST_PATH="${{ISTMO_RUST_MANIFEST:-${{SCRIPT_DIR}}/{crate_dir}/Cargo.toml}}"

: "${{PLATFORM_NAME:=iphonesimulator}}"
: "${{ARCHS:=arm64}}"
: "${{CONFIGURATION:=Debug}}"
: "${{PROJECT_DIR:=$(cd "${{SCRIPT_DIR}}/.." && pwd)}}"

# Xcode launched from Finder or the Dock does not inherit the shell PATH.
export PATH="${{CARGO_HOME:-$HOME/.cargo}}/bin:${{PATH}}"

if ! command -v cargo >/dev/null 2>&1; then
    echo "error: istmo: cargo not found. Install Rust from https://rustup.rs (or set CARGO_HOME)."
    exit 1
fi

installed_targets=""
if command -v rustup >/dev/null 2>&1; then
    installed_targets="$(rustup target list --installed)"
fi

profile_flag=""
if [[ "${{CONFIGURATION}}" == "Release" ]]; then
    profile_flag="--release"
fi

for arch in ${{ARCHS}}; do
    case "${{PLATFORM_NAME}}-${{arch}}" in
        iphoneos-arm64)         triple="aarch64-apple-ios" ;;
        iphonesimulator-arm64)  triple="aarch64-apple-ios-sim" ;;
        iphonesimulator-x86_64) triple="x86_64-apple-ios" ;;
        *)
            echo "error: istmo: unsupported platform/architecture ${{PLATFORM_NAME}}/${{arch}}"
            exit 1
            ;;
    esac

    if [[ -n "${{installed_targets}}" ]] && ! grep -qx "${{triple}}" <<<"${{installed_targets}}"; then
        echo "error: istmo: the Rust target ${{triple}} is not installed. Run: rustup target add ${{triple}}"
        exit 1
    fi

    artifact="$(cargo build \
        --manifest-path "${{MANIFEST_PATH}}" \
        -p "${{PACKAGE}}" --lib \
        --target "${{triple}}" \
        ${{profile_flag}} \
        --message-format=json-render-diagnostics \
        | {{ grep -o "\"[^\"]*/lib${{LIB_NAME}}\.a\"" || true; }} \
        | tail -n 1 | tr -d '"')"
    if [[ -z "${{artifact}}" ]]; then
        echo "error: istmo: cargo produced no lib${{LIB_NAME}}.a; add \"staticlib\" to [lib] crate-type in Cargo.toml."
        exit 1
    fi

    dst_dir="${{PROJECT_DIR}}/build/rust/${{PLATFORM_NAME}}/${{arch}}"
    mkdir -p "${{dst_dir}}"
    cp "${{artifact}}" "${{dst_dir}}/lib${{LIB_NAME}}.a"
done
"#
    )
}

/// xcodegen `packages:` entries for `repos` and the matching app target
/// `dependencies:` lines, as `(packages, dependencies)`.
///
/// xcodegen merges an included file into `project.yml` key by key and
/// appends arrays, so these declarations add to the app's own packages
/// and dependencies; a package `project.yml` declares under the same
/// name keeps its own `url` / version.
fn swift_package_yaml(repos: &[SwiftRepository]) -> (String, String) {
    let mut packages = String::new();
    let mut dependencies = String::new();
    if repos.is_empty() {
        return (packages, dependencies);
    }
    packages.push_str("packages:\n");
    dependencies.push_str("    dependencies:\n");
    let mut names: Vec<String> = Vec::with_capacity(repos.len());
    for repo in repos {
        // Two repositories ending in the same segment still need
        // distinct package names.
        let mut name = repo.name().to_owned();
        let mut n = 2;
        while names.contains(&name) {
            name = format!("{}-{n}", repo.name());
            n += 1;
        }
        let key = yaml_string(&name);
        writeln!(packages, "  {key}:").ok();
        writeln!(packages, "    url: {}", yaml_string(&repo.url)).ok();
        writeln!(packages, "    from: {}", yaml_string(&repo.from_version)).ok();
        for product in &repo.products {
            writeln!(dependencies, "      - package: {key}").ok();
            writeln!(dependencies, "        product: {}", yaml_string(product)).ok();
        }
        names.push(name);
    }
    (packages, dependencies)
}

fn yaml_string(raw: &str) -> String {
    format!("\"{}\"", raw.replace('\\', "\\\\").replace('"', "\\\""))
}

#[cfg(unix)]
fn make_executable(path: &Path) {
    use std::os::unix::fs::PermissionsExt;
    if let Ok(meta) = std::fs::metadata(path) {
        let mut perms = meta.permissions();
        if perms.mode() & 0o111 != 0o111 {
            perms.set_mode(perms.mode() | 0o755);
            let _ = std::fs::set_permissions(path, perms);
        }
    }
}

#[cfg(not(unix))]
const fn make_executable(_path: &Path) {}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::app_config::{AppId, AppIdentity, CrateInfo};
    use crate::min_versions::MinVersions;

    fn app(icon: bool) -> AppMetadata {
        AppMetadata::resolve(
            &AppIdentity {
                id: Some(AppId::try_from("dev.istmo.demo").unwrap()),
                name: Some("Demo \"App\"".into()),
                build: Some(12),
                icon: crate::app_icon::IconConfig {
                    image: icon.then(|| PathBuf::from("icon.png")),
                    desktop: None,
                    android: None,
                },
                ..AppIdentity::default()
            },
            &MinVersions {
                ios: Some(OsVersion::new(15, 0, 0)),
                ..MinVersions::default()
            },
            CrateInfo {
                package: "demo-app".into(),
                version: "0.2.0-alpha.1".into(),
                lib_name: "demo_app".into(),
                crate_types: vec!["staticlib".into()],
                manifest_dir: PathBuf::from("/work/demo-app"),
            },
        )
    }

    #[test]
    fn marketing_version_drops_prerelease() {
        assert_eq!(marketing_version("1.2.3"), "1.2.3");
        assert_eq!(marketing_version("0.2.0-alpha.1"), "0.2.0");
        assert_eq!(marketing_version("1.0.0+build5"), "1.0.0");
    }

    #[test]
    fn xcconfig_carries_identity_and_link_settings() {
        let xcconfig = render_xcconfig(&app(true));
        for line in [
            "ISTMO_LIB_NAME = demo_app",
            "LIBRARY_SEARCH_PATHS = $(inherited) $(PROJECT_DIR)/build/rust/$(PLATFORM_NAME)/$(CURRENT_ARCH)",
            "OTHER_LDFLAGS = $(inherited) -ldemo_app",
            "MARKETING_VERSION = 0.2.0",
            "CURRENT_PROJECT_VERSION = 12",
            "PRODUCT_BUNDLE_IDENTIFIER = dev.istmo.demo",
            "IPHONEOS_DEPLOYMENT_TARGET = 15.0",
            "ASSETCATALOG_COMPILER_APPICON_NAME = IstmoAppIcon",
        ] {
            assert!(xcconfig.contains(line), "missing `{line}` in:\n{xcconfig}");
        }
    }

    #[test]
    fn xcconfig_omits_icon_without_app_icon() {
        assert!(!render_xcconfig(&app(false)).contains("ASSETCATALOG_COMPILER_APPICON_NAME"));
    }

    #[test]
    fn build_script_bakes_package_and_relative_crate_dir() {
        let script = render_build_script(&app(false), "../..");
        assert!(script.starts_with("#!/bin/bash\n"));
        assert!(script.contains("PACKAGE=\"${ISTMO_RUST_PACKAGE:-demo-app}\""));
        assert!(script.contains("LIB_NAME=\"${ISTMO_RUST_LIB:-demo_app}\""));
        assert!(
            script.contains(
                "MANIFEST_PATH=\"${ISTMO_RUST_MANIFEST:-${SCRIPT_DIR}/../../Cargo.toml}\""
            )
        );
        assert!(script.contains("rustup target add ${triple}"));
    }

    #[test]
    fn swift_packages_are_declared_and_linked_into_the_app_target() {
        let root = std::env::temp_dir().join(format!("istmo-xcodegen-spm-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(root.join("Demo")).unwrap();
        let repo = |url: &str, version: &str, products: &[&str]| SwiftRepository {
            url: url.to_owned(),
            from_version: version.to_owned(),
            products: products.iter().map(|p| (*p).to_owned()).collect(),
        };
        IosProject::new(&root, "Demo").write_xcodegen_fragment(
            &app(false),
            &[],
            None,
            None,
            None,
            &[
                repo("https://a.example/x/Kit.git", "1.2.0", &["Kit", "KitUI"]),
                repo("https://b.example/y/Kit", "3.0.0", &["Other"]),
            ],
        );
        let yaml = std::fs::read_to_string(root.join("Demo").join(FRAGMENT_FILE)).unwrap();
        let _ = std::fs::remove_dir_all(&root);
        let expected_packages = "packages:\n\
             \x20 \"Kit\":\n\
             \x20   url: \"https://a.example/x/Kit.git\"\n\
             \x20   from: \"1.2.0\"\n\
             \x20 \"Kit-2\":\n\
             \x20   url: \"https://b.example/y/Kit\"\n\
             \x20   from: \"3.0.0\"\n\
             targets:\n\
             \x20 Demo:\n\
             \x20   dependencies:\n\
             \x20     - package: \"Kit\"\n\
             \x20       product: \"Kit\"\n\
             \x20     - package: \"Kit\"\n\
             \x20       product: \"KitUI\"\n\
             \x20     - package: \"Kit-2\"\n\
             \x20       product: \"Other\"\n\
             \x20   settings:\n";
        assert!(yaml.contains(expected_packages), "{yaml}");
    }

    #[test]
    fn notification_sounds_are_bundle_root_resources() {
        let root =
            std::env::temp_dir().join(format!("istmo-xcodegen-sounds-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(root.join("Demo")).unwrap();
        let project = IosProject::new(&root, "Demo");
        let sounds = project.notification_sounds_path();
        std::fs::create_dir_all(&sounds).unwrap();
        project.write_xcodegen_fragment(&app(false), &[], None, None, Some(&sounds), &[]);
        let yaml = std::fs::read_to_string(root.join("Demo").join(FRAGMENT_FILE)).unwrap();
        let _ = std::fs::remove_dir_all(&root);
        assert!(
            yaml.contains(
                "    sources:\n      - path: \"../.istmo/NotificationSounds\"\n        \
                 type: group\n        buildPhase: resources\n"
            ),
            "{yaml}"
        );
    }

    #[test]
    fn no_swift_packages_leaves_the_fragment_without_packages() {
        assert_eq!(swift_package_yaml(&[]), (String::new(), String::new()));
    }

    #[test]
    fn yaml_strings_are_escaped() {
        assert_eq!(yaml_string("Demo \"App\""), "\"Demo \\\"App\\\"\"");
        assert_eq!(yaml_string("$(inherited)"), "\"$(inherited)\"");
    }
}
