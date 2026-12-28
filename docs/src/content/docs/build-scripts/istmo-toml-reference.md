---
title: istmo.toml reference
description: Every key, every default, every valid value.
sidebar:
  order: 2
---

Every plugin crate and every app crate can have an `istmo.toml` next to
its `Cargo.toml`. Every section is optional; an empty (or missing) file
is legal. Parsing is strict: an unknown key, a value of the wrong type
or an invalid value fails the build (see [Errors](#errors)).

## Top-level tables

| Key                             | Type            | Where       | Purpose                                              |
| ------------------------------- | --------------- | ----------- | ---------------------------------------------------- |
| `[plugin]` / `[[plugin]]`       | table / array   | plugin      | Declare one or more plugin traits                    |
| `[[gradle]]`                    | array of tables | plugin, app | Gradle dependencies (shared by every plugin in the crate) |
| `[[swift_package]]`             | array of tables | plugin, app | SwiftPM packages                                     |
| `[[assets]]`                    | array of tables | plugin, app | Files bundled with the app                           |
| `[app]`                         | table           | app         | App identity and Kotlin/Swift codegen configuration  |
| `[[remote_override]]`           | array of tables | app         | Move a plugin to (or out of) the `:remote` process   |
| `[min_versions]`                | table           | plugin, app | Minimum OS versions (requirements / app floor)       |
| `[[windows_manifest_fragment]]` | array of tables | plugin, app | Entries of the Windows application manifest          |
| `[[ios_extension]]`             | array of tables | plugin      | Sources of an iOS app extension target ([below](#ios_extension-and-appios_extension)) |

Any table may carry `features = [...]` to tie it to cargo features of the
crate ([Cargo feature gating](#cargo-feature-gating-features)).

---

## `[plugin]` — single form

Use when a crate hosts exactly one plugin trait:

```toml
[plugin]
id                  = "acme.telemetry"
client_type         = "::acme_telemetry::TelemetryClient"
default_deployment  = "local"          # or "remote"
android_package     = "com.acme.telemetry"

[[plugin.gradle]]
group    = "androidx.work"
artifact = "work-runtime-ktx"
version  = "2.9.0"

[[plugin.swift_package]]
url          = "https://github.com/apple/swift-log"
product      = "Logging"
from_version = "1.5.0"
```

### Keys

- **`id`** *(required, string)* — plugin identifier, the same string as
  the trait's `#[istmo::plugin(name = "…")]`. ASCII letters, digits,
  `.`, `_` and `-` only. Convention: `<org>.<name>` (`istmo.data_store`,
  `acme.telemetry`).
- **`client_type`** *(optional, string)* — path to the Rust client type
  (`::my_crate::FooClient`); it must parse as a Rust path and its last
  segment must end in `Client`. If set, `emit()` extracts the `Foo`
  trait's contract from `src/lib.rs`, and auto-wiring adds the client to
  `istmo::runtime!`. Omit it for crates that carry only shared types or
  only a service/background shim.
- **`default_deployment`** *(optional, `"local"` \| `"remote"`,
  default `"local"`)* — where the plugin's backend runs by default.
  Apps can override it via `[[remote_override]]`.
- **`auto_register`** *(optional, bool, default `true`)* — whether
  `emit()` includes this plugin in the generated
  `IstmoPluginRegistry` on the platforms where it has a native backend
  (`native/<platform>/` sources or `android_backend` / `ios_backend`;
  a plugin hosted in Rust is never registered). Set to `false` when the
  backend's construction varies per app (an API key, a view the app
  owns) and the app author must register the dispatcher manually. See
  [Auto-registration](/istmo/build-scripts/auto-register/).
- **`targets`** *(optional, array, default every target)* — the targets
  the plugin runs on, from `"android"`, `"ios"`, `"desktop"` and
  `"web"`, each listed once. The app generates Kotlin sources and a
  registry entry for the plugin only when `"android"` is listed, Swift
  only when `"ios"` is, and shared type groups only for plugins that run
  on a mobile target. A desktop-only plugin sets
  `targets = ["desktop"]`. Auto-wiring is not affected.
- **`android_package`** *(optional, string)* — Kotlin package the app
  generates this plugin's dispatcher, `<T>Backend` interface, types and
  codecs into (a dotted Kotlin package, e.g. `dev.istmo.plugins.share`).
  Set it to the package your `native/android/` sources declare: they
  then name the generated types without imports and compile whatever
  `[app] android_package` the consuming app uses. Default: the app's
  codegen package (fine for plugins whose backend the app writes).
- **`android_backend`** *(optional, string)* — fully-qualified Kotlin
  class the registry hands to the dispatcher. Default: `<T>BackendImpl`
  / `<T>FactoryImpl` in `android_package`, else in the app's codegen
  package.
- **`android_backend_arg`** *(optional, default `"context"`)* — what
  that class's constructor receives: `"context"`, `"activity"`
  (`androidx.activity.ComponentActivity`) or a fully-qualified
  `Activity` subclass (`"androidx.fragment.app.FragmentActivity"`).
- **`ios_backend`** *(optional, string)* — Swift type the registry
  constructs with no arguments. Default: `<T>BackendImpl` /
  `<T>FactoryImpl`.
- **`android_permissions`** *(optional, array)* — Android permissions
  the plugin needs. Each entry is a string or an inline table with an
  upper API bound:
  ```toml
  android_permissions = [
      "android.permission.CAMERA",
      { name = "android.permission.WRITE_EXTERNAL_STORAGE", max_sdk_version = 28 },
  ]
  ```
  Names outside `android.permission.*`, `com.android.vending.*` and
  `com.google.android.*` get a build warning. The app writes the
  permissions of the plugins it wires into
  `android/.istmo/istmo-permissions.xml`, which the Gradle plugin merges
  into every variant's manifest.
- **`[[plugin.gradle]]`** — Gradle deps scoped to this plugin, same keys
  as [`[[gradle]]`](#gradle). Merged with any top-level `[[gradle]]`.
- **`[[plugin.swift_package]]`** — SwiftPM deps scoped to this plugin,
  same keys as [`[[swift_package]]`](#swift_package).
- **`[plugin.android_service]`** *(optional, table)* — declares a
  Kotlin `LifecycleService` shim the app-side build generates. Fields:
  `class_name` (required), `foreground_service_type`, `exported`
  (default `false`), `permission`, `process`. See
  [Services and workers](/istmo/writing-plugins/services-workers/) for the
  full flow.
- **`[plugin.ios_background]`** *(optional, table)* — declares an iOS
  `BGTaskScheduler` shim (or continuous background mode). Fields:
  `class_name` (required), `kind` (required: `refresh` | `processing` |
  `continuous`), `task_identifier`, plus kind-specific keys:
  `interval_minutes` (required) for `refresh`; `requires_power` /
  `requires_network` (default `false`) for `processing`;
  `continuous_mode` (required: `audio` | `location` | `voip` |
  `external_accessory` | `bluetooth_central` | `bluetooth_peripheral`)
  for `continuous`.
- **`[plugin.info_plist]`** *(optional, table)* — top-level `Info.plist`
  entries the plugin needs on iOS (usage descriptions, capability
  flags). Keys are `Info.plist` keys; values are strings or booleans:
  ```toml
  [plugin.info_plist]
  NSFaceIDUsageDescription = "Authenticate to unlock protected content."
  ```
  The app merges the entries of the plugins it wires (first declaration
  wins on conflicting values, with a build warning), applies its own
  [`[app.info_plist]`](#appinfo_plist) overrides and writes them into
  the `Info.plist` managed block and the `Info.plist.background.xml`
  sidecar.

Permissions, `Info.plist` entries, service shims and background shims
only reach the app for the plugins it wires — auto-wired ones (every
direct dependency with a `client_type`) and those named in the
`plugins:` / `remote:` sections of `istmo::runtime!` — plus plugins
without a `client_type`, which cannot be wired.

## `[[plugin]]` — array form

Use when a single crate hosts multiple plugin traits. Each entry takes
the same keys as `[plugin]`; two entries may not share an `id`:

```toml
[[plugin]]
id          = "acme.permissions"
client_type = "::acme_platform::PermissionsClient"

[[plugin]]
id          = "acme.notifications"
client_type = "::acme_platform::NotificationsClient"

  [[plugin.gradle]]
  group    = "androidx.core"
  artifact = "core-ktx"
  version  = "1.13.1"

# Applies to every [[plugin]] in this crate.
[[gradle]]
group    = "androidx.work"
artifact = "work-runtime-ktx"
version  = "2.9.0"
```

## `[[gradle]]`

```toml
[[gradle]]
scope    = "implementation"    # implementation | api | runtimeOnly | compileOnly (default: implementation)
group    = "com.example"       # required
artifact = "widget"            # required
version  = "1.2.3"             # required
```

The app merges the `[[gradle]]` entries of every plugin with its own.
When two crates ask for the same artifact in the same scope at different
versions, the highest version wins and the build prints a warning. The
`io.github.sergioribera.istmo` Gradle plugin adds the result to the app
module.

## `[[swift_package]]`

```toml
[[swift_package]]
url          = "https://github.com/apple/swift-nio"   # required
product      = "NIO"                                  # required
from_version = "2.62.0"                               # required
```

Only `from_version` ("up to next major") is supported. The app merges
the entries of every plugin with its own `istmo.toml` ones, grouped by
`url`: one package per repository at the highest `from_version` any
entry asks for (the same rule as Gradle), with every requested product.
The generated `istmo-plugins.yml` declares each package under the
top-level `packages:` key (`url` + `from`) and links its products into
the app target's `dependencies:`, so xcodegen adds them to the Xcode
project. The package name is the last segment of the `url` without
`.git` (`GoogleSignIn-iOS`); two repositories ending in the same
segment get `-2`, `-3`, … suffixes. A package your own `project.yml`
declares under the same name keeps its own `url` / version. Plugin
entries are also readable from a build script through
`istmo_build::collect_dep_native_deps().swift_entries()`.

## `[[assets]]`

Files bundled with the app, readable at run time through
`istmo::assets`:

```toml
[[assets]]
path = "assets/logo.png"       # a single file

[[assets]]
path = "assets/fonts"          # a directory, walked recursively

[[assets]]
path = "assets/i18n/*.json"    # a glob

[[assets]]
path = "web/sw.js"
targets = ["web"]              # only into web bundles
```

- **`path`** *(required, non-empty string)* — relative to the crate
  root, and must stay inside it. A path that does not exist, or a glob
  that matches nothing, fails the build.
- **`targets`** *(optional, non-empty array)* — `android`, `ios`,
  `desktop`, `web`: the asset trees the entry is staged into (a wasm32
  build stages the `web` ones, other host builds the `desktop` ones).
  Every target by default. A file two entries name goes wherever either
  sends it.

The lookup key drops a leading `assets/`: the entry
`assets/logo.png` is read with `istmo::assets::read("logo.png")`.
An app's own assets sit at the root of the bundle; a plugin's sit under
`plugin-<id>/` and are read with
`istmo::assets::plugin("<id>").read("…")`.

Where they land:

- **Android** — `android/app/src/main/assets/` (plugins under
  `plugin-<id>/`), packaged by Gradle's asset merger.
- **iOS** — `ios/.istmo/Assets/`, shipped as one folder reference so the
  files land at `<bundle>/Assets/…` (see
  [Native projects](/istmo/build-scripts/native-projects/#ios)).
- **Desktop** — staged under the build's `OUT_DIR` and baked into the
  binary as `ISTMO_APP_ASSETS_DIR`, unless `[app] assets_dir` names
  another directory. The `ISTMO_ASSETS_DIR` environment variable
  overrides both at run time.

Assets that are no longer declared are removed from these trees on the
next build.

---

## `[app]`

App identity and codegen. Every key is optional; defaults in comments:

```toml
[app]
# Identity — applied by the `io.github.sergioribera.istmo` Gradle plugin and the
# generated `ios/.istmo/Istmo.xcconfig` (see Native projects).
id      = "com.myapp"            # applicationId + PRODUCT_BUNDLE_IDENTIFIER (default: left to the native projects)
name    = "My App"               # launcher label / CFBundleDisplayName (default: Cargo package name)
version = "1.2.0"                # versionName / MARKETING_VERSION (default: Cargo package.version)
build   = 12                     # versionCode / CURRENT_PROJECT_VERSION, 1..=2100000000 (default: 1)

# Codegen
android            = true             # default: true (skipped if no ./android)
android_package    = "com.myapp.gen"  # default: "<gradle namespace>.gen"
ios                = true             # default: true (skipped if no ./ios)
ios_app_dir        = "MyApp"          # default: the single ./ios/* app subdir
ios_plugins_subdir = "Plugins"        # default: "Plugins"
auto_register      = true             # default: true (register plugins in IstmoPluginRegistry)
rust_entry         = true             # default: detected (`#[istmo::mobile_app]` in src/); emits IstmoApp.run()

# Platform extras
android_permissions = ["android.permission.INTERNET"]  # same format as [plugin] android_permissions
assets_dir          = "assets"        # desktop asset root (default: the staged [[assets]] dir)
single_instance     = true            # desktop; default: true when any [[app.document_type]] is declared

# Launcher icon (see Native projects). Every key is optional.
[app.icon]
image   = "assets/icon.png"      # iOS app icon + legacy Android mipmaps (default: none)
desktop = "assets/tile.png"      # window icon + Windows .exe icon (default: image)

[app.icon.android]               # adaptive icon, API 26+ (default: none)
foreground = "assets/fg.xml"     # required: vector drawable .xml or .png
background = "#EFE6D4"           # required: #RRGGBB / #AARRGGBB, .xml or .png
monochrome = "assets/mono.xml"   # themed icon, Android 13+ (default: none)
```

- `id` must be a reverse-DNS identifier (`com.example.app`: two or more
  dot-separated segments of ASCII letters, digits and `_`, each starting
  with a letter).
- `android_package` only holds the contracts whose plugin declares no
  `[plugin] android_package` (the app's own plugins and the built-in
  contracts). Official plugins generate into `dev.istmo.plugins.<name>`
  next to their Kotlin sources, so hand-written app code that names one
  of their generated types (a dispatcher registered by hand, a codec)
  imports it from there, e.g.
  `import dev.istmo.plugins.share.ShareDispatcher`.
- `android_permissions` adds permissions the app's own code needs on top
  of the wired plugins' ones.
- `assets_dir` is resolved against the crate root when relative.
- `[min_versions] android` / `ios` are the app's `minSdk` and deployment
  target.

How each value reaches Gradle and Xcode is described in
[Native projects](/istmo/build-scripts/native-projects/).

### `[[app.plugin]]`

Per-plugin overrides (a single `[app.plugin]` table also works):

```toml
[[app.plugin]]
id            = "istmo.echo"
role          = "client"                # host | client (default: host)
platforms     = ["android"]             # subset of ["android", "ios"] (default: every active one)
auto_register = false                   # skip this plugin in the generated registry

[[app.plugin]]
type      = "Notifier"                  # match by generated type name instead of id
role      = "client"
```

Every entry needs `id` or `type`; when both are set, `id` is used. A
contract is matched by its plugin id first, then by its type name.

`auto_register` (default: unset) — `false` keeps the plugin out of
`IstmoPluginRegistry`. `true` also registers it on platforms where
istmo knows of no native backend (no `native/<platform>/`, no
`android_backend` / `ios_backend`): the way to register an app-local
contract whose `<T>BackendImpl` the app writes itself. See
[Auto-registration](/istmo/build-scripts/auto-register/#what-eligible-means).

### `[app.info_plist]`

Overrides (or adds) `Info.plist` entries on top of the ones declared by
plugins through `[plugin.info_plist]` — typically to localise a usage
description:

```toml
[app.info_plist]
NSFaceIDUsageDescription = "Use Face ID to open your vault."
```

Entries land between the managed markers of the app's `Info.plist`,
shared with `[plugin.ios_background]`:

```xml
<dict>
    <!-- istmo:background:start -->
    <!-- istmo:background:end -->
</dict>
```

Without the markers, copy the entries from the generated
`Info.plist.background.xml` sidecar by hand.

### `[[app.document_type]]`

File types the app opens. One declaration feeds every platform:

```toml
[app]
single_instance = true          # desktop; default: true when any document_type is declared

[[app.document_type]]
name       = "PDF document"     # required: name the system shows
id         = "com.adobe.pdf"    # UTI (Apple) / ProgID base (Windows); required when exported
extensions = ["pdf"]            # without the dot
mime_types = ["application/pdf"]
role       = "viewer"           # viewer | editor (default: viewer)
rank       = "alternate"        # owner | default | alternate (default: alternate)

[[app.document_type]]
name        = "Notes document"
id          = "com.example.notes.document"
extensions  = ["note"]
mime_types  = ["application/x-note"]
role        = "editor"
rank        = "owner"           # only on exported types
exported    = true              # the app defines this type (default: false)
conforms_to = ["public.data"]   # Apple parent types (default: ["public.data"])
```

Every entry needs `extensions` or `mime_types`; an exported entry needs
`id` and `extensions`. Extensions are written without the leading dot,
MIME types as `type/subtype`.

- **Android** — `VIEW` and `SEND` intent filters by MIME type, plus a
  path-pattern `VIEW` filter for the extensions of exported types. They
  belong to one activity, so they land between markers you place inside
  the `<activity>` that receives documents:

  ```xml
  <activity android:name="dev.istmo.runtime.IstmoGameActivity" ...>
      <!-- istmo:documents:start -->
      <!-- istmo:documents:end -->
  </activity>
  ```

  Without the markers, copy them from `app/src/main/AndroidManifest.documents.xml`.
- **iOS** — `CFBundleDocumentTypes`, `UTExportedTypeDeclarations`,
  `UTImportedTypeDeclarations` (system types such as `com.adobe.pdf`
  are not re-imported) and, when a type is an `editor`,
  `LSSupportsOpeningDocumentsInPlace`, written between the
  `istmo:background` markers of `Info.plist`.
- **Desktop** — packaging tools read the same table (for example
  nix-bundle-app's `fileAssociations`). At run time,
  `istmo::plugins::DocumentsPublisher` publishes the documents of the
  command line and, with `single_instance`, forwards the documents of a
  later launch to the running instance (Unix socket guarded by an
  `flock` on Linux and macOS, named pipe on Windows). The build emits
  `ISTMO_SINGLE_INSTANCE`; `istmo::single_instance!()` turns it into the
  instance key.

Opened documents arrive on the `istmo.documents` plugin
(`Documents::stream()`); Android and iOS shells publish to the same
channel from their intent / URL handlers.

### `[[app.associated_domain]]` and `[app.site_association]`

Verified `https` links into the app (Android App Links, Apple universal
links) and, optionally, credentials shared with the website (Apple
`webcredentials`, Android Credential Manager). Links that open the app
arrive on the `istmo.deeplinks` queue like custom-scheme links:
[`DeepLinks::stream()`](/istmo/plugins/built-in/#deep-links) yields
`https://links.example.com/r/abc`.

```toml
[[app.associated_domain]]
host            = { env = "MYAPP_LINK_HOST", default = "links.example.com" }
paths           = ["/r/", "/invite/"]   # path prefixes; default: every path
app_links       = true                  # default: true
web_credentials = true                  # default: false
# apple_mode    = "developer"           # `?mode=` on the Apple entries

[app.site_association]
apple_team_id  = { env = "MYAPP_APPLE_TEAM_ID" }
android_sha256 = { env = "MYAPP_ANDROID_CERT_SHA256" }  # or ["AB:CD:…", …]
```

- `host` — a lowercase domain name (`links.example.com`), or
  `*.example.com` for every subdomain. No scheme, port or path. Each
  host is declared once.
- `paths` — literal path prefixes starting with `/`. `*`, `?`, `#`,
  quotes and spaces are refused (Android takes them as `pathPrefix`,
  Apple as `"/": "<prefix>*"` components).
- `app_links` — Android App Links and Apple universal links
  (`applinks:`). At least one of `app_links` / `web_credentials` must be
  on; `paths` needs `app_links`.
- `web_credentials` — Apple `webcredentials:` and the Android
  `delegate_permission/common.get_login_creds` relation, plus the
  `asset_statements` `<meta-data>` and string resource Credential
  Manager reads to share passwords and passkeys with the site.
- `apple_mode` — `developer`, `managed` or `developer+managed`: Apple's
  alternate modes (developer mode reaches a server the CDN cannot, with
  any certificate; only development-signed builds).
- `apple_team_id` — the 10-character Apple Team ID (the App ID prefix).
- `android_sha256` — SHA-256 fingerprints of the signing certificates
  (with Play App Signing, the one Play Console shows under *App
  signing*; add the upload or debug certificate for local builds). `:`
  is optional; an environment variable may hold several, separated by
  commas or whitespace.

**Values from the build environment.** `host`, `apple_team_id` and
`android_sha256` take a string (a list for `android_sha256`) or a table
`{ env = "VAR", default = "…" }`: the build script reads `VAR` (an empty
value counts as unset), falls back to `default`, and fails the build
when neither is set (`android_sha256` becomes an empty list). Changing
the variable rebuilds the app, so one tree builds staging and production
domains.

**What the build writes.**

- *Android* — one `<intent-filter android:autoVerify="true">` per
  `app_links` domain (`VIEW`, `DEFAULT`, `BROWSABLE`, `http` + `https`,
  the host, a `pathPrefix` per path) between the `istmo:documents`
  markers of the launcher activity, next to the `[[app.url_scheme]]`
  filters. With `web_credentials`, `<meta-data
  android:name="asset_statements" android:resource="@string/istmo_asset_statements"/>`
  goes between the `istmo:services` markers of `<application>` and the
  string (an `include` of each domain's `assetlinks.json`) into
  `android/.istmo/res/values/`.
- *Apple* — `com.apple.developer.associated-domains` in the app's
  entitlements (`applinks:<host>`, `webcredentials:<host>`, with
  `?mode=` when set). Enable the *Associated Domains* capability for the
  App ID in the Apple Developer portal, or signing fails.
- *Server* — `.istmo/site-association/<host>/.well-known/assetlinks.json`
  (needs `[app] id` and `android_sha256`) and
  `.istmo/site-association/<host>/.well-known/apple-app-site-association`
  (needs `[app] id` and `apple_team_id`), in the crate root, rewritten on
  every app build and git-ignored. Copy them to the site so they are
  served at `https://<host>/.well-known/…` with
  `Content-Type: application/json`, over `https`, without redirects.
  A missing input skips its file.

For `*.example.com`, Android fetches `assetlinks.json` from
`example.com`; Apple fetches `apple-app-site-association` from each
subdomain the app opens. The server files name `[app] id` as both the
Android package and the Apple bundle id: a build with an
`applicationIdSuffix` needs its own entry in `assetlinks.json`.
Android 11 and lower verify an app only when every host of its filters
verifies; Android 12+ verifies each host on its own. Apple fetches the
file through its CDN, which may lag up to a day.

### `[app.actions]`

What the app offers with the [`istmo-app-actions`](/istmo/plugins/app-actions/)
plugin. The build reads the trait and writes `app-actions/<app id>.json`,
`istmo_app_functions.xml` for Android and `AppActionIntents.swift` for iOS.
Needs `[app] id`.

```toml
[app.actions]
trait   = "NoteActions"      # the `#[app_actions]` trait
source  = "src/actions.rs"   # default: src/lib.rs, else src/main.rs
dynamic = true               # default: false; the app adds others while it runs
```

### `[app.autostart]`

Settings of the [`istmo-autostart`](/istmo/plugins/autostart/) plugin.
Nothing here turns autostart on: the app enables it at run time, from a
user action.

```toml
[app.autostart]
marker          = "--autostart"   # default: none (no marker)
windows_task_id = "MyStartup"     # MSIX StartupTask id (default: "IstmoAutostart")
```

- `marker` — an argument the plugin appends to the registered command
  line, so a login start can be told apart where the OS does not say so
  (Windows `Run` key, Linux without a systemd-managed session, Flatpak,
  macOS LaunchAgent). It must start with `-`, have a character after
  the dashes, be printable ASCII without `"`, `'`, `\`, `` ` ``, `$` or
  `%`, and be at most 64 characters.
- `windows_task_id` — the `TaskId` of the `uap5:StartupTask` extension
  in the MSIX package manifest: 1 to 64 ASCII letters, digits, `.`, `_`
  or `-`.

Unknown keys fail the build. The build emits `ISTMO_AUTOSTART_MARKER`
and `ISTMO_AUTOSTART_TASK_ID` for the app crate (only the keys that are
set), next to `ISTMO_APP_BUNDLE_ID`;
`istmo_autostart::autostart_config!()` reads all three.

### `[[app.launcher_action]]`

Static entries of the app icon's menu (Android app shortcuts, iOS Home
Screen quick actions). Activating one publishes its `url` as a deep link
through the [`istmo-launcher-actions`](/istmo/plugins/launcher-actions/)
plugin, which the app must depend on.

```toml
[[app.launcher_action]]
id         = "compose"              # required: 1..=64 of [A-Za-z0-9._-], unique
title      = "New note"             # required: short label
subtitle   = "Start an empty note"  # optional: Android long label, iOS subtitle
url        = "notes://compose"      # required: a scheme of the app's own, not http(s)
icon       = "assets/compose.png"   # optional, Android: .png or a vector drawable .xml
ios_symbol = "square.and.pencil"    # optional, iOS: SF Symbol name
```

The rules are the plugin's `LauncherAction::validate`: the URL has an
RFC 3986 scheme other than `http` / `https` and holds no whitespace,
`"` or control characters; titles are at most 128 characters, subtitles
256. Unknown keys fail the build.

- **Android** — `res/xml/istmo_launcher_actions.xml` (`<shortcuts>`), the
  labels and the icons are written into the generated `android/.istmo/res`
  (added as a resource directory by the istmo Gradle plugin), and the
  `android.app.shortcuts` `<meta-data>` lands between the
  `istmo:documents` markers of the launcher activity (or in
  `AndroidManifest.documents.xml`). Shortcuts target `[app] id`, which is
  therefore required; a build variant with an `applicationIdSuffix` does
  not match it, since static shortcuts cannot use placeholders.
- **iOS** — `UIApplicationShortcutItems` between the `istmo:background`
  markers of `Info.plist`: `type` = `id`, `userInfo.url` = `url`. Forward
  quick actions from the scene delegate with
  `IstmoLauncherActions.perform(item)`.
- **Desktop** — packaging tools read the table (`.desktop` `Actions=`
  with `Exec=<app> <url>`). Windows Jump Lists and the macOS Dock menu
  have no static form: set them with `set_actions` at start.

### `[app.notifications]` and `[[app.notification_channel]]`

Build-time settings of the
[`istmo-notifications`](/istmo/plugins/notifications/) plugin. Both
tables are optional and every key in them too.

```toml
[app.notifications]
small_icon   = "assets/notif.xml"   # Android: vector .xml or a transparent .png
accent       = "#E0662B"            # #RRGGBB or #AARRGGBB
sounds       = ["assets/ding.caf", "assets/ding.ogg"]  # Sound::Named("ding")
exact_alarms = "none"               # "none" | "schedule" | "use"
full_screen  = false                # USE_FULL_SCREEN_INTENT
live_updates = false                # POST_PROMOTED_NOTIFICATIONS (Android 16)
apple = { time_sensitive = false, communication = false, critical = false }
web_service_worker = true           # stage the plugin's service worker for web builds

[app.notifications.push]            # with istmo-notifications' push-* features
apns_environment = "development"    # aps-environment: development (default) | production
apple_background = false            # UIBackgroundModes remote-notification (silent pushes)
# push-fcm: the Firebase Android app's values, each a string or { env = "VAR", default = "…" }
fcm = { project_id = "myos-prod", application_id = { env = "MYOS_FCM_APP_ID" },
        api_key = { env = "MYOS_FCM_API_KEY" }, sender_id = "123456789012" }

[[app.notification_channel]]
id          = "messages"            # required: 1..=64 of [A-Za-z0-9._:-], unique
name        = "Messages"            # required: at most 256 characters
description = "New messages"        # at most 4096 characters
importance  = "high"                # passive | normal (default) | high | urgent | critical
sound       = "ding"                # default | silent | a name from `sounds`
vibration   = [0, 250, 100, 250]    # milliseconds off / on, at most 32 steps
light_color = "#00FF00"
show_badge  = true                  # default true
lock_screen = "hide_content"        # public | hide_content | hidden
bypass_dnd  = false
group       = "Chats"               # at most 128 characters
```

- `small_icon` — Android draws the small icon from its alpha channel
  only: a PNG is turned into a white mask at every density (24 dp) and
  a PNG without any transparent pixel fails the build; a vector drawable
  is copied. Without it, `[app.icon.android] monochrome` is used (its
  central 72 dp).
- `sounds` — the file name without its extension is the sound's name
  (`[a-z][a-z0-9_]*`, at most 64 characters). Android plays `.wav`,
  `.ogg` and `.mp3`, Apple `.wav`, `.caf` and `.aiff` (30 s at most):
  give one file per name for each, such as `ding.caf` and `ding.ogg`.
- `exact_alarms` — `schedule` declares `SCHEDULE_EXACT_ALARM` (the user
  grants it; denied by default on Android 14+), `use` declares
  `USE_EXACT_ALARM` (Android 13+, alarm and calendar apps only under
  Play policy) plus `SCHEDULE_EXACT_ALARM` up to API 32.
- `apple` — `time_sensitive`, `communication` and `critical` add the
  `com.apple.developer.usernotifications.time-sensitive`,
  `.communication` and `.critical-alerts` entitlements (critical alerts
  need Apple's approval); `communication` also lists
  `INSendMessageIntent` and `INStartCallIntent` in
  `NSUserActivityTypes`.
- Channels follow the plugin's `ChannelSpec::validate`. They are created
  when the native backend starts; `set_channels` adds dynamic ones.
  `[[app.notification_channel]]` may also be one table, or an inline
  array inside `[app]`: `notification_channel = [{ id = "a", name = "A" }]`.

Unknown keys, invalid values, duplicate channel ids and channel sounds
missing from `sounds` fail the build. What each target gets:

- **Android** — into the generated `android/.istmo/res`:
  `drawable*/istmo_notification_icon`, `values/istmo_notifications.xml`
  (the `istmo_notification_accent` colour, only with `accent`),
  `raw/istmo_notification_channels.bin` (the channels in wire format)
  and `raw/istmo_notification_sound_<name>.<ext>`. The permissions
  (`POST_NOTIFICATIONS`, `RECEIVE_BOOT_COMPLETED` and the opt-ins above)
  go into `android/.istmo/istmo-permissions.xml`, only when the app
  depends on `istmo-notifications`. `exact_alarms`, `full_screen` and
  `live_updates` only add permissions: the backend reads what the
  merged manifest requests.
- **iOS** — an `IstmoNotifications` dictionary (the flags and a
  `Sounds` map from name to bundle file), `NSUserActivityTypes` and the
  entitlements, merged into the `istmo:plugins` blocks of `Info.plist`
  and the `.entitlements` file; the sounds are staged in
  `ios/.istmo/NotificationSounds` and copied into the bundle root by the
  xcodegen fragment, with the static channels as
  `istmo_notification_channels.bin` (the wire bytes Android gets in
  `res/raw`).
- **Desktop and web** — rustc envs for the app crate, when it depends
  on `istmo-notifications`:
  - `ISTMO_NOTIFICATION_CHANNELS`, read by
    `istmo_notifications::static_channels!()`.
  - `ISTMO_NOTIFICATION_ACCENT` (Windows, through `windows_app!()`).
  - `ISTMO_NOTIFICATION_SOUND_DIR`: the sounds staged in `OUT_DIR`, read
    by `istmo_notifications::bundled_sounds!()` and handed to
    `DesktopNotifications::platform().with_sound_dir(..)`. Linux plays
    `Sound::Named(name)` from there through the fdo `sound-file` hint
    (`.oga`, `.ogg` or `.wav`). The path serves `cargo run`; a packaged
    app installs the sounds and passes that directory. Windows plays
    bundled sounds only from packaged apps (`ms-appx:`); unpackaged
    apps get `ms-winsoundevent:` sounds only. macOS plays sounds from
    the bundle's `Library/Sounds`, which packaging fills.
  - wasm32 builds (also a `cdylib` without a binary, and also without an
    `[app.notifications]` table): `ISTMO_NOTIFICATION_SERVICE_WORKER`,
    the staged service worker in `OUT_DIR`, and a copy at
    `.istmo/web/istmo-notifications-sw.js` in the crate (generated,
    git-ignored). Serve it as `istmo-notifications-sw.js` next to
    `index.html`, same origin, `text/javascript`: with trunk, a
    `post_build` hook
    (`[[hooks]] stage = "post_build"`, `command = "sh"`,
    `command_arguments = ["-c", "cp .istmo/web/istmo-notifications-sw.js \"$TRUNK_STAGING_DIR/\""]`);
    with wasm-pack, copy it next to the page after `wasm-pack build`.
    `web_service_worker = false` stages nothing.

  `[app.notifications.push]` writes the `aps-environment` entitlement
  (and `remote-notification` with `apple_background`) and, with `fcm`,
  `values/istmo_notifications_firebase.xml` holding `google_app_id`,
  `google_api_key`, `project_id` and `gcm_defaultSenderId` (what the
  google-services plugin would generate; do not combine the two). Values
  outside `[A-Za-z0-9:._-]` fail the build. UnifiedPush needs nothing
  here.

  The `apple` flags have no desktop output: istmo-build writes no macOS
  entitlements; a macOS app signs with them in its own packaging.

## `[[remote_override]]`

Override a plugin's `default_deployment` from the app:

```toml
[[remote_override]]
plugin     = "acme.large_model"       # required: plugin id
deployment = "remote"                 # required: local | remote
```

Auto-wiring then declares the plugin's client remote (or local) in
`istmo::runtime!`. See [Remote process](/istmo/advanced/remote-process/)
for the bridge shape.

---

## `[min_versions]`

Oldest OS release the crate supports. Every key is optional.

| Key | Type | Meaning |
|---|---|---|
| `android` | integer | Android API level (`minSdk`). |
| `ios` | string | iOS deployment target, e.g. `"15.0"`. |
| `macos` | string | macOS deployment target, e.g. `"11.0"`. |
| `windows` | string | Windows build, e.g. `"10.0.17763"`. |

Versions are `major[.minor[.patch]]`; a bare integer (`ios = 15`) is
accepted too.

```toml
[min_versions]
android = 24
ios     = "15.0"
macos   = "11.0"
windows = "10.0.17763"
```

On a **plugin** crate these are requirements. On an **app** crate they
are the floor the app ships to. `istmo_build::emit()` compares every
plugin dependency against the app floor of the target being compiled
and fails the build, listing every offending plugin, when one needs a
newer OS. The floor is taken from the app's own `[min_versions]` when
present; otherwise it is detected:

| Target | Detected from |
|---|---|
| Android | `minSdk` in `android/app/build.gradle(.kts)` |
| iOS | `$IPHONEOS_DEPLOYMENT_TARGET` |
| macOS | `$MACOSX_DEPLOYMENT_TARGET` |
| Windows | only the app's `[min_versions]` |

With no floor to compare against, the check is skipped. Other targets
(Linux, wasm, …) are never checked.

The platform tools repeat the check on their own: the
`io.github.sergioribera.istmo` Gradle plugin compares `android` against
each variant's resolved `minSdk`, and the generated `istmo-plugins.yml`
adds an Xcode pre-build script that compares the strictest plugin `ios`
against `IPHONEOS_DEPLOYMENT_TARGET`.

## Cargo feature gating (`features`)

A plugin crate with several capabilities behind cargo features can hand
each one's native pieces to the app only when the app enables it. Every
table of `istmo.toml` (`[[plugin]]`, `[[gradle]]`, `[[swift_package]]`,
`[[ios_extension]]`, `[[assets]]`, `[app]` entries, …) accepts:

| Key | Type | Default | Meaning |
|---|---|---|---|
| `features` | array of strings | — (always kept) | Cargo features of this crate; the entry is kept when **any** of them is on |

```toml
[[plugin]]
id = "istmo.vpn.relay"
client_type = "::istmo_vpn::relay::RelayClient"
features = ["relay"]

[[gradle]]
group = "androidx.activity"
artifact = "activity"
version = "1.8.1"
features = ["tunnel", "system-vpn"]
```

Native files of a feature go in their own directory, linked exactly like
`native/<platform>/` (sources, `AndroidManifest.xml`, `res/`, plist
fragments, extension sources) when the feature is on:

```text
native/android/                       always
native/ios/
native/features/<feature>/android/    with <feature> on
native/features/<feature>/ios/
```

The plugin's build script (`istmo_build::emit()`) reads its own
`CARGO_FEATURE_*`, drops the entries whose features are all off, hands
over the enabled feature directories, and checks every name against
`Cargo.toml` `[features]` (a typo fails the build). With `features` in
use, contract extraction also honours `#[cfg(feature = "…")]`: a gated
`[[plugin]]` entry's contract carries the message types visible with its
own features on. Apps select pieces by enabling the dependency's
features; nothing goes in the app's `istmo.toml`. Crates that never write
`features` behave as before.

## `[[ios_extension]]` and `[[app.ios_extension]]`

iOS app extension targets (a second process with its own Rust static
library). A plugin ships the Swift and names the contracts it needs:

| Key | Type | Meaning |
|---|---|---|
| `point` | string | `packet-tunnel`, `app-proxy` or `dns-proxy` |
| `principal_class` | string | The provider class among `sources` |
| `sources` | array of strings | Files under the plugin's linked `native/ios/` directories |
| `contracts` | array of strings | Plugin ids whose generated Swift the sources use |

The app asks for the target:

| Key | Type | Default | Meaning |
|---|---|---|---|
| `point` | string | — | Extension point |
| `crate` | string | — | Directory of the extension's `staticlib` crate, relative to the app crate |
| `name` | string | `<app dir>PacketTunnel` / `AppProxy` / `DNSProxy` | xcodegen target |
| `bundle_id_suffix` | string | `tunnel` / `app-proxy` / `dns-proxy` | `<app id>.<suffix>` |
| `app_groups` | array of strings | `[]` | App Groups on the extension and the app |
| `principal_class` | string | the plugin's | Replaces the plugin's principal class |
| `sources` | array of strings | `[]` | More Swift, relative to the app crate |

`istmo-build` writes the target into `istmo-plugins.yml`, its
`Info.plist` and entitlements under `ios/.istmo/extensions/<name>/`, and
embeds it in the app.

## Native manifest fragments

Plugins that need entries in the host app's platform manifests beyond
permissions and `Info.plist` keys ship them as files next to their
native sources; nothing goes in `istmo.toml`.

| File | Merged into | By |
|---|---|---|
| `native/android/AndroidManifest.xml` | every variant's manifest | `io.github.sergioribera.istmo` Gradle plugin |
| `native/android/res/` | app resources | `io.github.sergioribera.istmo` Gradle plugin |
| `native/ios/Info.plist.fragment` | app `Info.plist` | `istmo-build` |
| `native/ios/App.entitlements.fragment` | app `.entitlements` | `istmo-build` |

The Android fragment is a regular library-style manifest
(`<manifest>` with `<application>` children, `<queries>`,
`<uses-permission>`); `${applicationId}` placeholders work.

The Apple fragments are property lists whose top-level value is a
`<dict>`. `istmo-build` merges them (dicts recursively, arrays
concatenated, first plugin wins on scalar conflicts, the app always
wins over plugins) and writes the result between markers placed inside
the app's `<dict>`:

```xml
<!-- istmo:plugins:start -->
<!-- istmo:plugins:end -->
```

Without markers, the merged keys are written to a sidecar
(`Info.plist.plugins.xml`, `<App>.entitlements.plugins.xml`) to copy by
hand.

### `[[windows_manifest_fragment]]`

Windows application-manifest entries do live in `istmo.toml` (plugin or
app). Both keys are required; each `xml` is a direct child of
`<assembly>`:

```toml
[[windows_manifest_fragment]]
name = "dpi_aware"
xml  = """
<application xmlns="urn:schemas-microsoft-com:asm.v3">
  <windowsSettings>
    <dpiAwareness xmlns="http://schemas.microsoft.com/SMI/2016/WindowsSettings">PerMonitorV2</dpiAwareness>
  </windowsSettings>
</application>
"""
```

When the app builds for Windows, `istmo-build` keeps one fragment per
`name` (first declaration wins), wraps them in an `<assembly>` and
embeds the result: `/MANIFEST:EMBED /MANIFESTINPUT:` on MSVC, an
`RT_MANIFEST` resource next to the `.exe` icon on GNU.

## Full example (plugin crate)

```toml
[plugin]
id                  = "istmo.google_sign_in"
client_type         = "::istmo_google_sign_in::SignInClient"
android_package     = "dev.istmo.plugins.googlesignin"
android_backend     = "dev.istmo.plugins.googlesignin.GoogleSignInFactoryImpl"
android_backend_arg = "activity"
ios_backend         = "GoogleSignInFactoryImpl"

[[gradle]]
group    = "androidx.credentials"
artifact = "credentials"
version  = "1.3.0"

[[gradle]]
group    = "androidx.credentials"
artifact = "credentials-play-services-auth"
version  = "1.3.0"

[[gradle]]
scope    = "api"
group    = "com.google.android.libraries.identity.googleid"
artifact = "googleid"
version  = "1.1.1"

[[swift_package]]
url          = "https://github.com/google/GoogleSignIn-iOS.git"
product      = "GoogleSignIn"
from_version = "7.1.0"

[min_versions]
android = 21
```

## Full example (app crate)

```toml
[app]
id              = "com.myapp"
name            = "My App"
build           = 3
android_package = "com.myapp.gen"
ios_app_dir     = "MyApp"

[app.icon]
image = "assets/icon.png"

[min_versions]
android = 24
ios     = "15.0"

[[assets]]
path = "assets/data"

[[app.plugin]]
id   = "istmo.echo"
role = "client"

[[remote_override]]
plugin     = "acme.large_model"
deployment = "remote"
```

## Errors

Every error names the key and stops the build in `build.rs`, before any
code is generated:

- **Unknown key** → ``istmo.toml unknown key `widget` `` (nested keys
  are spelled out: `` `plugin.foo` ``, `` `app.andorid_package` ``).
  The `[app]` section is validated as strictly as the rest.
- **Wrong type** → ``istmo.toml key `plugin.id` expected string``.
- **Missing required key** → ``istmo.toml missing required key `plugin.id` ``.
- **Invalid value** → ``istmo.toml key `app.id` = `demo` (expected a
  reverse-DNS id such as `com.example.app`)``. The same shape reports a
  bad plugin id, `client_type`, Kotlin package, build number, duplicate
  `[[plugin]]` id, icon layer or document type.
- **Unknown enum value** → for `deployment` / `default_deployment`,
  Gradle `scope`, `ios_background.kind` and `continuous_mode`, the
  message lists the accepted values.
- **Invalid version** → ``istmo.toml key `min_versions.ios` = `15.x`
  (expected an API level integer for `android`, or a
  `major[.minor[.patch]]` string)``.
- **TOML syntax** → `parsing istmo.toml: …` with the parser's location.
