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
//!   folder, plus one target per `[[app.ios_extension]]`
//!   ([`crate::ios_extension`]) with its `Info.plist` and entitlements
//!   under `.istmo/extensions/<name>/`.
//! - `.istmo/plugins/<group>/` holds copies of the linked plugins'
//!   `native/ios/` directories ([`IosProject::stage_native_dirs`]), so
//!   the fragment names paths inside the project rather than into the
//!   Cargo home.
//!
//! Hand-made Xcode projects base their target configuration on
//! `Istmo.xcconfig` and add `build-rust.sh` as a Run Script phase.

use std::fmt::Write as _;
use std::path::{Path, PathBuf};

use crate::app_config::AppMetadata;
use crate::app_icon::{AppIcon, IOS_APP_ICON_SET, IconError};
use crate::emit_app::{relativise, write_if_changed};
use crate::ios_extension::ResolvedExtension;
use crate::min_versions::OsVersion;
use crate::native_deps::SwiftRepository;

mod native_sources;

pub use native_sources::{NATIVE_SOURCES_DIR, StagedNativeDir};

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
/// Generated `Info.plist` / entitlements of app extensions, one directory
/// per target, under [`IOS_GENERATED_DIR`].
const EXTENSIONS_DIR: &str = "extensions";
/// The Swift package product of the istmo runtime, as app projects
/// declare it (`packages: IstmoRuntime:`); extension targets link it too.
const RUNTIME_PACKAGE: &str = "IstmoRuntime";

/// The iOS-specific inputs of [`IosProject::write_xcodegen_fragment`].
#[derive(Debug, Clone, Copy, Default)]
pub struct FragmentInputs<'a> {
    /// The linked plugins' `native/ios/` directories, as copied into the
    /// project by [`IosProject::stage_native_dirs`].
    pub plugin_dirs: &'a [StagedNativeDir],
    /// The strictest plugin `[min_versions] ios` and the plugin requiring
    /// it, checked again from Xcode.
    pub plugin_min_ios: Option<&'a (OsVersion, String)>,
    pub asset_folder: Option<&'a Path>,
    /// The staged sound directory, when it holds a sound.
    pub notification_sounds: Option<&'a Path>,
    /// Merged `[[swift_package]]` entries, declared as packages and linked
    /// into the app target.
    pub swift_packages: &'a [SwiftRepository],
    /// App extension targets, embedded in the app.
    pub extensions: &'a [ResolvedExtension],
}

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

    /// `<root>/.istmo/extensions/<name>`.
    fn extension_dir(&self, name: &str) -> PathBuf {
        self.generated_dir().join(EXTENSIONS_DIR).join(name)
    }

    /// Write each extension's `Info.plist` and entitlements, and drop the
    /// directories of extensions no longer configured.
    pub fn write_extensions(&self, extensions: &[ResolvedExtension]) {
        for extension in extensions {
            let dir = self.extension_dir(&extension.name);
            write_if_changed(&dir.join("Info.plist"), &extension.info_plist());
            write_if_changed(
                &dir.join(format!("{}.entitlements", extension.name)),
                &extension.entitlements(),
            );
        }
        let Ok(entries) = std::fs::read_dir(self.generated_dir().join(EXTENSIONS_DIR)) else {
            return;
        };
        for entry in entries.filter_map(Result::ok) {
            let stale = !extensions
                .iter()
                .any(|e| entry.file_name().to_str() == Some(e.name.as_str()));
            if stale {
                let _ = std::fs::remove_dir_all(entry.path());
            }
        }
    }

    /// Write the `IstmoAppIcon` asset catalog.
    pub fn write_icon(&self, icon: &AppIcon) -> Result<(), IconError> {
        icon.write_ios_app_icon_set(&self.generated_dir().join(ASSET_CATALOG_DIR))
    }

    /// Write `<app_dir>/istmo-plugins.yml`.
    pub fn write_xcodegen_fragment(&self, app: &AppMetadata, inputs: &FragmentInputs<'_>) {
        let FragmentInputs {
            plugin_dirs,
            plugin_min_ios,
            asset_folder,
            notification_sounds,
            swift_packages,
            extensions,
        } = *inputs;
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
        let (packages, dependencies) = app_dependencies_yaml(swift_packages, extensions);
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
        for staged in plugin_dirs {
            // xcodegen resolves `path:` relative to the file declaring it;
            // the copies sit at the same place relative to it everywhere.
            writeln!(
                yaml,
                "      - path: {}",
                yaml_string(&relative(staged.dir()))
            )
            .ok();
            writeln!(yaml, "        name: {}", staged.group()).ok();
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
        write_settings(&mut yaml, &build_settings(app));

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

        // The app's floor, raised to what the plugins need.
        let min_ios = match (app.min_ios, plugin_min_ios.map(|(min, _)| *min)) {
            (Some(app_min), Some(plugin_min)) => Some(app_min.max(plugin_min)),
            (app_min, plugin_min) => app_min.or(plugin_min),
        };
        for extension in extensions {
            self.extension_target_yaml(&mut yaml, app, min_ios, extension, &relative);
        }

        write_if_changed(&fragment_dir.join(FRAGMENT_FILE), &yaml);
    }

    /// The xcodegen target of one app extension.
    fn extension_target_yaml(
        &self,
        yaml: &mut String,
        app: &AppMetadata,
        min_ios: Option<OsVersion>,
        extension: &ResolvedExtension,
        relative: &dyn Fn(&Path) -> String,
    ) {
        let name = &extension.name;
        writeln!(yaml, "  {}:", yaml_string(name)).ok();
        yaml.push_str("    type: app-extension\n");
        yaml.push_str("    platform: iOS\n");
        if let Some(min) = min_ios {
            writeln!(
                yaml,
                "    deploymentTarget: {}",
                yaml_string(&min.to_string())
            )
            .ok();
        }
        yaml.push_str("    sources:\n");
        for source in &extension.sources {
            writeln!(yaml, "      - path: {}", yaml_string(&relative(source))).ok();
        }
        yaml.push_str("    dependencies:\n");
        writeln!(yaml, "      - package: {}", yaml_string(RUNTIME_PACKAGE)).ok();
        writeln!(yaml, "        product: {}", yaml_string(RUNTIME_PACKAGE)).ok();
        for framework in extension.frameworks() {
            writeln!(yaml, "      - sdk: {}", yaml_string(framework)).ok();
        }
        yaml.push_str("    settings:\n      base:\n");
        write_settings(yaml, &extension_settings(app, min_ios, extension));

        let manifest = relativise(&self.root, &extension.rust.manifest_path).map_or_else(
            || extension.rust.manifest_path.display().to_string(),
            |rel| format!("${{PROJECT_DIR}}/{rel}"),
        );
        yaml.push_str("    preBuildScripts:\n");
        writeln!(
            yaml,
            "      - name: {}",
            yaml_string(&format!("istmo cargo build ({name})"))
        )
        .ok();
        yaml.push_str("        basedOnDependencyAnalysis: false\n");
        yaml.push_str("        script: |\n");
        writeln!(
            yaml,
            "          ISTMO_RUST_PACKAGE={} ISTMO_RUST_LIB={} ISTMO_RUST_MANIFEST=\"{manifest}\" \\",
            shell_quote(&extension.rust.package),
            shell_quote(&extension.rust.lib_name),
        )
        .ok();
        writeln!(
            yaml,
            "            \"${{PROJECT_DIR}}/{IOS_GENERATED_DIR}/{BUILD_SCRIPT_FILE}\""
        )
        .ok();
    }
}

/// Build settings of an app extension target.
fn extension_settings(
    app: &AppMetadata,
    min_ios: Option<OsVersion>,
    extension: &ResolvedExtension,
) -> Vec<(&'static str, SettingValue)> {
    let name = &extension.name;
    let generated = format!("$(SRCROOT)/{IOS_GENERATED_DIR}/{EXTENSIONS_DIR}/{name}");
    let lib = &extension.rust.lib_name;
    let mut settings = vec![
        (
            "INFOPLIST_FILE",
            SettingValue::Scalar(format!("{generated}/Info.plist")),
        ),
        (
            "CODE_SIGN_ENTITLEMENTS",
            SettingValue::Scalar(format!("{generated}/{name}.entitlements")),
        ),
        (
            "GENERATE_INFOPLIST_FILE",
            SettingValue::Scalar("NO".to_owned()),
        ),
        (
            "APPLICATION_EXTENSION_API_ONLY",
            SettingValue::Scalar("YES".to_owned()),
        ),
        ("SKIP_INSTALL", SettingValue::Scalar("YES".to_owned())),
        // The cargo pre-build phase writes outside the declared outputs.
        (
            "ENABLE_USER_SCRIPT_SANDBOXING",
            SettingValue::Scalar("NO".to_owned()),
        ),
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
        // App Store validation rejects an extension whose versions differ
        // from its app's.
        (
            "MARKETING_VERSION",
            SettingValue::Scalar(marketing_version(&app.version).to_owned()),
        ),
        (
            "CURRENT_PROJECT_VERSION",
            SettingValue::Scalar(app.build.to_string()),
        ),
    ];
    if let Some(id) = &extension.bundle_id {
        settings.push((
            "PRODUCT_BUNDLE_IDENTIFIER",
            SettingValue::Scalar(id.clone()),
        ));
    }
    if let Some(min) = min_ios {
        settings.push((
            "IPHONEOS_DEPLOYMENT_TARGET",
            SettingValue::Scalar(min.to_string()),
        ));
    }
    settings
}

/// The app target's `dependencies:`: Swift package products, then the
/// embedded extension targets. Returns `(packages, dependencies)`.
fn app_dependencies_yaml(
    repos: &[SwiftRepository],
    extensions: &[ResolvedExtension],
) -> (String, String) {
    let (packages, mut dependencies) = swift_package_yaml(repos);
    if !extensions.is_empty() && dependencies.is_empty() {
        dependencies.push_str("    dependencies:\n");
    }
    for extension in extensions {
        writeln!(
            dependencies,
            "      - target: {}",
            yaml_string(&extension.name)
        )
        .ok();
        dependencies.push_str("        embed: true\n");
    }
    (packages, dependencies)
}

fn write_settings(yaml: &mut String, settings: &[(&str, SettingValue)]) {
    for (key, value) in settings {
        match value {
            SettingValue::Scalar(v) => {
                writeln!(yaml, "        {key}: {}", yaml_string(v)).ok();
            }
            SettingValue::List(items) => {
                writeln!(yaml, "        {key}:").ok();
                for item in items {
                    writeln!(yaml, "          - {}", yaml_string(item)).ok();
                }
            }
        }
    }
}

/// Single-quote `raw` for `sh`.
fn shell_quote(raw: &str) -> String {
    format!("'{}'", raw.replace('\'', "'\\''"))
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

/// Xcode group name of a plugin's native directory: the crate's name,
/// with the feature appended for `native/features/<feature>/ios/`, so a
/// crate's directories stay apart in the project navigator.
fn native_group_name(name: &str, dir: &Path) -> String {
    let feature = dir
        .parent()
        .filter(|feature_dir| {
            feature_dir.parent().and_then(Path::file_name)
                == Some(std::ffi::OsStr::new(crate::features::NATIVE_FEATURES_DIR))
        })
        .and_then(Path::file_name)
        .and_then(std::ffi::OsStr::to_str);
    feature.map_or_else(|| name.to_owned(), |f| format!("{name}-{f}"))
}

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
            &FragmentInputs {
                swift_packages: &[
                    repo("https://a.example/x/Kit.git", "1.2.0", &["Kit", "KitUI"]),
                    repo("https://b.example/y/Kit", "3.0.0", &["Other"]),
                ],
                ..FragmentInputs::default()
            },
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
        project.write_xcodegen_fragment(
            &app(false),
            &FragmentInputs {
                notification_sounds: Some(&sounds),
                ..FragmentInputs::default()
            },
        );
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
    fn extensions_become_embedded_targets_building_their_crate() {
        use crate::ios_extension::{ExtensionCrate, ExtensionPoint};

        let root = std::env::temp_dir().join(format!("istmo-xcodegen-ext-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(root.join("Demo")).unwrap();
        std::fs::create_dir_all(root.join("tunnel")).unwrap();
        std::fs::create_dir_all(root.join("Demo/Plugins/Tunnel/Generated")).unwrap();
        std::fs::write(root.join("tunnel/Cargo.toml"), "").unwrap();
        std::fs::create_dir_all(root.join(".istmo/extensions/Gone")).unwrap();
        let project = IosProject::new(&root, "Demo");
        let extension = ResolvedExtension {
            name: "DemoPacketTunnel".into(),
            point: ExtensionPoint::PacketTunnel,
            bundle_id: Some("dev.istmo.demo.tunnel".into()),
            app_groups: vec!["group.dev.istmo.demo".into()],
            principal_class: "IstmoPacketTunnelProvider".into(),
            sources: vec![root.join("Demo/Plugins/Tunnel/Generated")],
            rust: ExtensionCrate {
                package: "demo-tunnel".into(),
                lib_name: "demo_tunnel".into(),
                manifest_path: root.join("tunnel/Cargo.toml"),
            },
        };
        project.write_extensions(std::slice::from_ref(&extension));
        project.write_xcodegen_fragment(
            &app(false),
            &FragmentInputs {
                extensions: std::slice::from_ref(&extension),
                ..FragmentInputs::default()
            },
        );
        let yaml = std::fs::read_to_string(root.join("Demo").join(FRAGMENT_FILE)).unwrap();
        let plist = root.join(".istmo/extensions/DemoPacketTunnel/Info.plist");
        let entitlements =
            root.join(".istmo/extensions/DemoPacketTunnel/DemoPacketTunnel.entitlements");
        let wrote = plist.is_file() && entitlements.is_file();
        let pruned = !root.join(".istmo/extensions/Gone").exists();
        let _ = std::fs::remove_dir_all(&root);
        assert!(wrote && pruned);
        for expected in [
            "  Demo:\n    dependencies:\n      - target: \"DemoPacketTunnel\"\n        embed: true\n",
            "  \"DemoPacketTunnel\":\n    type: app-extension\n    platform: iOS\n    deploymentTarget: \"15.0\"\n",
            "      - path: \"Plugins/Tunnel/Generated\"\n",
            "      - package: \"IstmoRuntime\"\n        product: \"IstmoRuntime\"\n      - sdk: \"NetworkExtension.framework\"\n",
            "        INFOPLIST_FILE: \"$(SRCROOT)/.istmo/extensions/DemoPacketTunnel/Info.plist\"\n",
            "        PRODUCT_BUNDLE_IDENTIFIER: \"dev.istmo.demo.tunnel\"\n",
            "          - \"-ldemo_tunnel\"\n",
            "        MARKETING_VERSION: \"0.2.0\"\n        CURRENT_PROJECT_VERSION: \"12\"\n",
            "          ISTMO_RUST_PACKAGE='demo-tunnel' ISTMO_RUST_LIB='demo_tunnel' \
             ISTMO_RUST_MANIFEST=\"${PROJECT_DIR}/tunnel/Cargo.toml\" \\\n            \
             \"${PROJECT_DIR}/.istmo/build-rust.sh\"\n",
        ] {
            assert!(yaml.contains(expected), "missing {expected:?} in:\n{yaml}");
        }
    }

    #[test]
    fn shell_quotes_survive_single_quotes() {
        assert_eq!(shell_quote("it's"), "'it'\\''s'");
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
