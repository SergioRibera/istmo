---
title: Native projects
description: How build.rs, istmo.toml and the Gradle / Xcode integration keep android/ and ios/ in sync — no CLI involved.
sidebar:
  order: 4
---

istmo has no CLI. An app is a Cargo crate with an `android/` Gradle
project and/or an `ios/` Xcode project next to it, and three pieces keep
them in sync:

| Piece | Runs | Does |
| --- | --- | --- |
| `build.rs` → `istmo_build::emit()` | every `cargo build` / `cargo check` | codegen, plugin metadata, app identity, doctor warnings |
| `io.github.sergioribera.istmo` Gradle plugin | every Gradle build | builds the Rust crate, links plugins, applies `[app]` |
| `istmo-plugins.yml` + `ios/.istmo/build-rust.sh` | every Xcode build | builds the Rust crate, links plugins, applies `[app]` |

`istmo.toml` is the single source of truth. The native manifests
(`AndroidManifest.xml`, `Info.plist`) stay yours; they reference values
istmo provides.

## App identity: `[app]`

```toml
[app]
id      = "com.example.myapp"   # applicationId + PRODUCT_BUNDLE_IDENTIFIER
name    = "My App"              # launcher label / CFBundleDisplayName
build   = 12                    # versionCode / CFBundleVersion (default 1)
# version = "1.2.0"             # default: Cargo.toml `package.version`

[app.icon]
image   = "assets/icon.png"     # iOS app icon + legacy Android mipmaps
desktop = "assets/icon-tile.png" # window + Windows .exe icon (default: image)

[app.icon.android]              # adaptive icon, Android 8+ (API 26)
foreground = "assets/icon-foreground.xml"  # vector drawable .xml, or a 432 px .png
background = "#EFE6D4"                     # #RRGGBB / #AARRGGBB, .xml or .png
monochrome = "assets/icon-monochrome.xml"  # optional: themed icons (Android 13+)

[min_versions]
android = 24                    # minSdk
ios     = "15.0"                # IPHONEOS_DEPLOYMENT_TARGET
```

Every key is optional. Leave `id` out when Android and iOS need
different identifiers — the native projects keep theirs.

### Launcher icon: `[app.icon]`

Every key is optional; set the ones your platforms need.

- `image` — one square image (1024 px recommended). It becomes the iOS
  app icon set (flattened onto white: the App Store rejects alpha) and
  the legacy Android `mipmap-*dpi/istmo_launcher.png`.
- `[app.icon.android]` — the layers of an
  [adaptive icon](https://developer.android.com/develop/ui/views/launch/icon_design_adaptive).
  `foreground` and `background` are required in this table,
  `monochrome` is optional. A layer is either an Android vector drawable
  (`.xml`, copied verbatim to `drawable/`) or a PNG (resized to 108 dp
  at every density, 432 px at xxxhdpi). The background can also be a
  colour. Keep the artwork inside the central 66 dp safe zone: launchers
  mask the outer edge.

The adaptive icon is written as `mipmap-anydpi-v26/istmo_launcher.xml`,
the same resource name as the legacy PNGs, so `${istmoIcon}` stays
`@mipmap/istmo_launcher` and Android picks the adaptive one on API 26+.
Without `image`, devices below Android 8 get no launcher icon (the
build warns when `[min_versions] android` is below 26).

## Desktop

When building for a desktop target, `istmo_build::emit()` takes
`[app.icon] desktop` (or `image` when unset) — desktops never mask
icons, so point `desktop` at an already shaped image:

- **Window icon.** A 256 px PNG is staged in `OUT_DIR`;
  `istmo::app_icon!()` expands to `Option<&'static [u8]>` with its
  bytes (`None` on mobile or without an icon). Hand it to your UI
  toolkit, e.g. Freya:

  ```rust
  let mut window = WindowConfig::new(app);
  if let Some(png) = istmo::app_icon!() {
      window = window.with_icon(LaunchConfig::window_icon(png));
  }
  ```

  Wayland compositors ignore window icons and use the `.desktop` entry
  matching the app id instead.
- **Windows executable.** A multi-resolution `.ico` (16–256 px) is
  compiled into the `.exe` through a generated `.rc`
  ([`embed-resource`](https://crates.io/crates/embed-resource): `rc.exe`
  on MSVC, `windres` / `llvm-rc` when cross-compiling). The same step
  embeds the application manifest composed from every
  `[[windows_manifest_fragment]]` (see the `istmo.toml` reference).

## Android

The plugin is published to Maven Central; declare its version once in
`android/settings.gradle.kts`, next to the repositories it resolves
from:

```kotlin
pluginManagement {
    repositories {
        google()
        mavenCentral()
        gradlePluginPortal()
    }
    plugins {
        id("io.github.sergioribera.istmo") version "0.1.1-alpha.11" // same as the istmo crates
    }
}
```

Then apply it to the app module:

```kotlin
// android/app/build.gradle.kts
plugins {
    id("com.android.application")
    id("org.jetbrains.kotlin.android")
    id("io.github.sergioribera.istmo")
}

android {
    namespace = "com.example.myapp"
    compileSdk = 34
    defaultConfig {
        targetSdk = 34
        ndk { abiFilters += setOf("arm64-v8a", "x86_64") }
    }
}
```

and reference the placeholders from the manifest:

```xml
<application
    android:label="${istmoLabel}"
    android:icon="${istmoIcon}">
    <activity android:name="dev.istmo.runtime.IstmoGameActivity" android:exported="true">
        <meta-data android:name="android.app.lib_name" android:value="my_app" />
        <!-- MAIN / LAUNCHER intent filter -->
    </activity>
</application>
```

`io.github.sergioribera.istmo` then:

- **builds the crate** with `cargo build --target <triple> --profile <p>`
  for every ABI in `abiFilters` (default `arm64-v8a` + `x86_64`) and
  every build type (`debug` → `dev`, others → `release`), and packages
  `lib<crate>.so`. The NDK's clang is used as linker and as `CC` / `AR`
  for `cc`-based build scripts unless you exported your own;
- **links every plugin** the crate depends on — from the workspace,
  crates.io or git — using `android/.istmo/istmo.json`, written by
  `build.rs`: Kotlin sources, manifests, resources, `[[gradle]]`
  dependencies, and the `[min_versions] android` check;
- **applies `[app]`**: `applicationId`, `versionName`, `versionCode`,
  `minSdk`, `${istmoLabel}`, `${istmoIcon}`. A value set in Gradle that
  disagrees is replaced, with a warning.

If `istmo.json` is missing, older than `Cargo.toml`, `Cargo.lock` or
`istmo.toml`, or names paths that do not exist in this checkout, the
plugin refreshes it with `cargo check --lib --target <first ABI>` before
configuring. When cargo changes the plugin set during a build, the build
stops and asks you to run it again. AGP 8.3+ merges plugin manifests per
variant; older AGPs get one combined overlay manifest per build type.

Optional configuration:

```kotlin
istmo {
    profiles.put("debug", "release")   // cargo profile per build type
    cargoArgs.addAll("--features", "extra")
    defaultAbis.set(listOf("arm64-v8a"))
    cargo.set("/opt/rust/bin/cargo")    // default: PATH, then $CARGO_HOME/bin, then ~/.cargo/bin
    crateDir.set(file("../rust"))       // default: the Gradle root's parent
}
```

## iOS

`build.rs` writes, next to your app sources, `istmo-plugins.yml`, and
under `ios/.istmo/`:

- `Istmo.xcconfig` — bundle id, `MARKETING_VERSION`,
  `CURRENT_PROJECT_VERSION`, `ISTMO_DISPLAY_NAME`, deployment target,
  app icon set and the Rust library link settings;
- `build-rust.sh` — the pre-build phase: runs cargo for every
  architecture Xcode builds and stages `lib<crate>.a`;
- `Assets.xcassets/IstmoAppIcon.appiconset` when `[app.icon] image` is set;
- `Assets/` — every app and plugin `[[assets]]` entry (plugin ones under
  `Assets/plugin-<id>/`), shipped as one folder reference so the files
  land at `<bundle>/Assets/…`, where `istmo::assets` reads them;
- `plugins/<group>/` — a copy of every linked plugin's `native/ios/`
  (and enabled `native/features/<feature>/ios/`) directory. The
  fragment names these copies instead of the crates in the Cargo
  registry or a git checkout, so it holds only paths inside `ios/` and
  is the same on every machine and checkout. Files are rewritten only
  when they change, and copies of plugins no longer linked are removed.
  Edit plugin sources in the plugin crate: the copies are overwritten.

With xcodegen, include the fragment — it carries the plugin sources, the
same build settings, the pre-build phase and the asset folder:

```yaml
# ios/project.yml
name: MyApp
include:
  - path: MyApp/istmo-plugins.yml
targets:
  MyApp:
    type: application
    platform: iOS
    sources: [MyApp]
    info: { path: MyApp/Info.plist }
    dependencies:
      - package: IstmoRuntime
```

Settings in `project.yml` win over the fragment's, so drop
`PRODUCT_BUNDLE_IDENTIFIER`, `OTHER_LDFLAGS` and friends from it. For a
hand-made Xcode project, base the target on `Istmo.xcconfig` and add
`"${PROJECT_DIR}/.istmo/build-rust.sh"` as a Run Script phase; if the
app has assets, add `.istmo/Assets` to the target as a folder reference
(not a group).

The fragment also declares the SwiftPM packages your plugins and your
own `istmo.toml` ask for (`[[swift_package]]`) under `packages:` and
links their products into the app target, so nothing has to be added
by hand; a package `project.yml` declares under the same name keeps
its own `url` / version. A hand-made Xcode project adds those packages
through File → Add Package Dependencies.

In `Info.plist`, reference the generated values:

```xml
<key>CFBundleDisplayName</key>        <string>$(ISTMO_DISPLAY_NAME)</string>
<key>CFBundleShortVersionString</key> <string>$(MARKETING_VERSION)</string>
<key>CFBundleVersion</key>            <string>$(CURRENT_PROJECT_VERSION)</string>
```

`MARKETING_VERSION` drops any pre-release suffix (`0.3.0-beta.1` →
`0.3.0`), as App Store Connect requires.

The generated files are regenerated on every build; run one
`cargo build` (any target) after cloning, before `xcodegen generate`.

## Doctor

Setup mistakes are reported where you already look, with the fix
spelled out:

- **`cargo build`** — `build.rs` prints `istmo doctor:` warnings: a
  missing `cdylib` / `staticlib` crate type, `android/app` without
  `io.github.sergioribera.istmo`, a manifest that ignores `${istmoLabel}` /
  `${istmoIcon}`, a `project.yml` without the fragment, an `Info.plist`
  that hardcodes the version. A malformed or misspelled `istmo.toml` key
  fails the build.
- **Gradle** — before cargo runs, missing pieces fail the build:
  `cargo` not found (also when Android Studio was started without your
  shell `PATH`), Rust target not installed, no NDK. `./gradlew
  istmoDoctor` prints the whole report:

  ```text
  istmo doctor
    ✓ cargo: /home/me/.cargo/bin/cargo
    ✗ Rust target x86_64-linux-android is not installed
        → run `rustup target add x86_64-linux-android`
    ✓ linker for aarch64-linux-android: NDK 26.1.10909125
    ✓ android/.istmo/istmo.json: 2 plugin(s), app com.example.myapp
  1 issue(s) found.
  ```
- **Xcode** — `build-rust.sh` stops with an `error:` line when cargo or
  the Rust target is missing.

## What to commit

Everything `build.rs` generates is rebuilt on each build. Fully
generated directories get their own `.gitignore` (containing `*`), so
git skips them without configuration:

```text
android/.istmo/
ios/.istmo/
android/app/src/main/java/dev/istmo/generated/
android/app/src/main/java/<namespace>/gen/      # default codegen package
android/app/src/main/java/<plugin android_package>/
ios/<App>/Plugins/<T>/Generated/
```

The loose generated files are not covered and are worth ignoring:

```text
ios/*/Plugins/IstmoMain.swift
ios/*/Plugins/IstmoPluginRegistry.swift
```

A directory you share with hand-written code (an explicit
`android_package`, a seeded `<T>BackendImpl`) is never marked.

Commit `istmo-plugins.yml` if your `project.yml` includes it: it names
only paths inside `ios/`, so it does not change between machines,
worktrees or CI. The plugin sources it names live in `ios/.istmo/plugins/`,
which the build script fills, so on a fresh checkout run a cargo build
(`cargo check` is enough) before `xcodegen generate`.
