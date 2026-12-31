# Changelog

## Unreleased

### Added

- `istmo-app-actions`: what an app offers to launchers, scripts, assistants
  and AI agents, declared once as a Rust trait (`#[app_actions]`,
  `#[derive(ActionValue)]`). On Linux through the App Actions broker, and on
  the command line of every desktop. It also runs without a window, and asks
  the person which document a client may use.
  On Android 16 the same actions are `AppFunctions`, and on iOS 16 App
  Intents for Siri and Shortcuts, once the app hosts `SystemActions`.
- `istmo-build`: `[app.actions]` writes the manifest of those actions from
  their source to `app-actions/<app id>.json`, their `AppFunctions` metadata
  to the Android assets, and their App Intents in Swift.
- `istmo-notifications` (Linux): `LinuxOptions::with_app_name`, the name
  the notification server shows instead of the app id.
- `istmo-notifications` (Linux): `LinuxOptions::with_connection`, for an
  app that serves D-Bus interfaces of its own under its app id. A bus name
  has one owner: the app and the notification portal's actions now share
  it, so other programs reach the app and a click still starts it when it
  is closed.
- `istmo-vpn` (macOS, Windows): `DnsRouting::search_domain` completes names
  without a dot there too, as on Linux.
- `istmo-vpn` (desktop): `desktop::HostSecurity`, what the computer says
  about its protection: system volume encrypted, firewall on, screen lock
  of everyone signed in, last system update (Linux, macOS, Windows).
- `istmo-opener` (desktop): `ActivationToken::for_window` and
  `DesktopOpener::open_activated`, so that a link opened from a Wayland
  window brings the browser to the front; Linux opens links through the
  desktop portal, and `xdg-open` when there is none.
  `DesktopOpener::with_activation` and `istmo-web-auth`'s
  `DesktopWebAuth::with_activation` ask for the token by themselves.

### Changed

- Linux: zbus 6 instead of 5 in every crate that talks to D-Bus
  (`istmo-notifications`, `istmo-plugins`, `istmo-biometric`,
  `istmo-dnd`, `istmo-launcher-actions`, `istmo-opener`,
  `istmo-secure-storage`, `istmo-tray`, `istmo-vpn`), the major that
  `istmo-screen-capture`, `istmo-autostart` and ashpd already bring.
  Connections that are kept, or used by calls that block, run on a thread
  of the new internal crate `istmo-bus`, whether or not the app turns on
  zbus's `tokio` feature.
- `istmo-vpn` (Android): `VpnClient` reaches `IstmoVpnService` through a
  binder link (a `Messenger` bound with its own intent action, without
  creating the service, bound again when the service stops or its process
  restarts) instead of in-process objects: state, `send_message`
  (chunked, 60 s for the answer), `tunnel_messages` (64 queued), `stop`,
  `always_on` and notification changes. The provider configuration and
  the notification are kept in files under `no_backup/istmo-vpn/` instead
  of `SharedPreferences`, read anew by every process; values kept by
  earlier versions are not carried over (`prepare` and `set_notification`
  again).

- `istmo-vpn` (Android): `VpnClient` reaches `IstmoVpnService` through a
  binder link (a `Messenger` bound with its own intent action, without
  creating the service, bound again when the service stops or its process
  restarts) instead of in-process objects: state, `send_message`
  (chunked, 60 s for the answer), `tunnel_messages` (64 queued), `stop`,
  `always_on` and notification changes. The provider configuration and
  the notification are kept in files under `no_backup/istmo-vpn/` instead
  of `SharedPreferences`, read anew by every process; values kept by
  earlier versions are not carried over (`prepare` and `set_notification`
  again).

- `istmo-vpn` (Android): `VpnClient` reaches `IstmoVpnService` through a
  binder link (a `Messenger` bound with its own intent action, without
  creating the service, bound again when the service stops or its process
  restarts) instead of in-process objects: state, `send_message`
  (chunked, 60 s for the answer), `tunnel_messages` (64 queued), `stop`,
  `always_on` and notification changes. The provider configuration and
  the notification are kept in files under `no_backup/istmo-vpn/` instead
  of `SharedPreferences`, read anew by every process; values kept by
  earlier versions are not carried over (`prepare` and `set_notification`
  again).

- `istmo-vpn` (Android): `VpnClient` reaches `IstmoVpnService` through a
  binder link (a `Messenger` bound with its own intent action, without
  creating the service, bound again when the service stops or its process
  restarts) instead of in-process objects: state, `send_message`
  (chunked, 60 s for the answer), `tunnel_messages` (64 queued), `stop`,
  `always_on` and notification changes. The provider configuration and
  the notification are kept in files under `no_backup/istmo-vpn/` instead
  of `SharedPreferences`, read anew by every process; values kept by
  earlier versions are not carried over (`prepare` and `set_notification`
  again).

- `istmo-web-auth`: `SignInFlow::complete` also takes `http` authorization
  URLs on a loopback address (`127.0.0.0/8`, `[::1]`, `localhost`), for a
  provider running on the same machine in development and tests; the
  desktop host opens them. Anything else must still be `https`, and the
  Android backend keeps refusing plain `http`.

### Added

- `istmo-vpn` `desktop::SystemDns::flush`: empties the system's DNS cache
  (systemd-resolved, macOS, Windows), for an app whose resolver starts
  answering differently.

- `istmo-vpn` `desktop::RouteGuard` / `RouteGuardConfig`: keeps every
  destination but the listed ranges in a tunnel that holds the default
  route, whatever routes the local network gave the host. Also
  `IpPrefix::contains` and `IpPrefix::covers`.
- `istmo-notifications`: remote push, also with the app closed, behind
  cargo features: `push` (the `istmo.notifications.push` contract,
  `PushNotificationsClient`), and one feature per provider:
  `push-unifiedpush` (Android, UnifiedPush connector 3.3.6; no Google
  services, first in the default order), `push-fcm` (Android,
  `firebase-messaging` 26.0.3 only, minSdk 24), `push-apns` (iOS) and
  `push-web` (Web Push through the plugin's service worker). Pushed
  alerts are shown through the app's channels and lock-screen
  visibility; taps arrive on the responses lane. `register` /
  `registration` / `unregister`, `registrations()` (token rotations),
  `messages()` (data messages received while closed are kept and
  replayed), `capabilities()` with the installed UnifiedPush
  distributors, `KNOWN_DISTRIBUTORS`. Desktop: `UnavailablePush`
  (`PushUnavailable::Desktop`).
- `istmo-build`: `[app.notifications.push]` (`apns_environment`,
  `apple_background`, `fcm` values as strings or environment variables)
  writes the `aps-environment` entitlement, the `remote-notification`
  background mode and the Firebase string resources (no
  google-services.json, no google-services Gradle plugin).
- `istmo-push-sender`: a new crate for app servers. APNs over HTTP/2
  with token auth (ES256), FCM HTTP v1 with a service account (RS256,
  cached access token), Web Push and UnifiedPush (RFC 8030, RFC 8291
  encryption, RFC 8292 VAPID). Typed `SendError` with `drop_token()`,
  `is_retryable()` and `retry_after()`; a `Transport` seam with a
  `reqwest` (rustls, ring) default; no logging, no tokens or payload
  text in errors.

- `istmo.soft_keyboard`: text typed on Android's on-screen keyboard.
  winit drops `GameActivity`'s text input state, through which keyboards
  such as Gboard deliver letters; `IstmoGameActivity` now publishes every
  change of it (`IstmoSoftKeyboard`) on the `istmo.soft_keyboard` queue
  as the characters removed from the end of the keyboard's text and the
  text added there (little-endian `u32`, then UTF-8), the editor action
  as `"\n"`, starting from an empty text each time the keyboard hides.
  Rust reads it with `SoftKeyboard` (`from_runtime`, `stream()` of
  `SoftKeyboardEdit { removed, added }`), and `SoftKeyboardEdit::actions`
  turns an edit into ordered `KeyAction`s (`Backspace`, `Text`, `Enter`)
  without depending on a UI toolkit. `publishesSoftKeyboard = false`
  keeps `GameActivity`'s native text input events.

- `istmo-apple-sign-in` (`istmo.apple_sign_in`): native Sign in with
  Apple. `sign_in(AppleIdRequest)` returns `AppleIdCredential` (user id,
  identity token, authorization code, authorized scopes, and the email
  and name Apple sends on the first sign-in only, real user status,
  state); `AppleIdRequest::with_nonce` takes the server's raw nonce and
  sends its SHA-256 (lowercase hex), the value the token's `nonce` claim
  echoes; `sign_in_checked` refuses a raw nonce put in `hashed_nonce`.
  `credential_state(user)` (`Authorized`, `Revoked`, `NotFound`,
  `Transferred`), a `revocations()` stream over
  `credentialRevokedNotification`, `availability()`. iOS Swift backend
  over `ASAuthorizationAppleIDProvider` / `ASAuthorizationController`
  (entitlement fragment `com.apple.developer.applesignin` = `Default`);
  macOS `DesktopAppleSignIn` drives AuthenticationServices from Rust
  (needs a signed `.app` bundle, else `NotBundled`); Android, Linux,
  Windows and the web register `UnavailableAppleSignIn` (no native API:
  use `istmo-web-auth`). Tokens, code, nonce, state, user id, email and
  name are redacted from `Debug`. New Swift stubs:
  `AuthenticationServicesStub.swift`, `UIKitStub+Window.swift`,
  `FoundationStub+Names.swift`.
- `istmo-build`: `[[app.associated_domain]]` + `[app.site_association]`
  for verified `https` links into the app. Android gets an
  `android:autoVerify="true"` intent filter per domain (`http` + `https`,
  host, `pathPrefix` per path) next to the `[[app.url_scheme]]` filters;
  Apple gets `com.apple.developer.associated-domains` (`applinks:`,
  optional `webcredentials:` and `?mode=`) in the app's entitlements.
  `web_credentials` also adds the Android `get_login_creds` relation and
  the `asset_statements` `<meta-data>` + string resource for Credential
  Manager. Every build writes the files the site serves,
  `.istmo/site-association/<host>/.well-known/assetlinks.json` (package
  + SHA-256 certificate fingerprints) and `apple-app-site-association`
  (`<team id>.<bundle id>`, path components). Hosts, the team id and the
  fingerprints take `{ env = "VAR", default = "…" }` (new
  `istmo_build::env_value`, tracked with `rerun-if-env-changed`), so one
  tree builds for several domains. Links that open the app arrive on
  `istmo.deeplinks` as before. `ManifestError::EnvUnset` added. The
  `istmo:services` block of `AndroidManifest.xml` is now cleared when no
  fragment is left (a stale entry used to stay).
- `istmo-health` (`istmo.health`): health and fitness data through
  Android Health Connect (connect-client 1.1.0, minSdk 26) and Apple
  HealthKit. Record kinds: workouts (activity type, energy, distance,
  average / max heart rate, laps, swim strokes and pool length on
  HealthKit), heart rate series, resting heart rate, body mass, body fat,
  height, steps, active energy, sleep sessions with stages, menstrual flow
  and periods. Quantities are integer newtypes (`Mass` grams, `Length`
  millimetres, `Energy` joules, `HeartRate` bpm, `Proportion` basis
  points, `Timestamp` Unix ms). `availability()` (`NotInstalled`,
  `UpdateRequired`, `Unsupported`, `Restricted`), `open_provider()`,
  per-kind read / write permissions plus `ReadHistory` with the states
  each platform discloses (`NotGranted`, `Undisclosed`, `NotDeclared`,
  ...), `read` by time range, `changes` as a per-kind feed with an
  opaque `SyncAnchor` the app stores (Health Connect changes token after
  an initial paged read, archived `HKQueryAnchor`; deletions included),
  idempotent `write` under `ClientRecordId` + version
  (`clientRecordId` / `HKMetadataKeySyncIdentifier`), `delete` by client
  id, `HealthRecord::own` for re-imports of the app's own exports,
  `write_checked` with `NewRecord::validate`. One cargo feature per
  record group and direction (`read-activity`, `write-body`,
  `read-cycle`, `read-history`, ...) adds only that group's Health
  Connect permissions to the manifest. The plugin manifest ships the
  privacy policy activity (`ACTION_SHOW_PERMISSIONS_RATIONALE` and the
  Android 14 `VIEW_PERMISSION_USAGE` alias, URL from the
  `istmo_health_privacy_policy_url` string) and the provider `<queries>`
  entry; iOS gets the HealthKit entitlement and both usage strings.
  Desktop and web register `UnavailableHealth`. Shared stubs gained
  `HealthKitStub.swift`, Foundation predicates / archiving /
  `DateInterval`, `PackageManager.PackageInfoFlags` /
  `requestedPermissions`, `Activity.onCreate` / `finish`.
- `istmo-back` (`istmo.back`): system back for a Rust UI.
  `set_enabled(bool)` (on only while the app can go back, as predictive
  back needs), `#[stream] events()` with `BackEvent::{Started,
  Progressed, Cancelled, Invoked}` and `BackProgress` (progress, touch,
  edge), `default_back()` for an `Invoked` the app cannot use,
  `capabilities()` (`system_back`, `predictive`). Android:
  `OnBackPressedCallback` on a `ComponentActivity` (androidx.activity
  1.8.1), else the platform `OnBackInvokedDispatcher` (API 33+), with
  progress on API 34+; the plugin's manifest sets
  `android:enableOnBackInvokedCallback="true"`. iOS (Swift backend) and
  desktop / web (`NoSystemBack`) report no system back and end the event
  stream at once; the guide lists the desktop inputs that mean back.
  Shared Kotlin stubs gained `android.window` back callbacks and
  `Activity.onBackInvokedDispatcher` / `onBackPressed`.
- `istmo-secure-storage` (`istmo.secure_storage`): small secrets at rest
  without user prompts. `get` / `set` / `delete` / `clear` under a
  validated `Namespace` and `SecretKey` (1–64 of `[A-Za-z0-9._-]`, not
  starting with `.`, same rule in Kotlin and Swift), values up to 16 KiB
  (`SecretValue`, `#[redact]`ed `Debug`), `availability()`
  (`Available` / `Locked` / `Unavailable`), errors `Unavailable`,
  `Locked`, `InvalidNamespace`, `InvalidKey`, `ValueTooLarge`,
  `Corrupted`, `Backend`; client sugar `load` / `store` / `remove`.
  Android: one AES-256-GCM key in the Android Keystore (API 23), one file
  per value under `getNoBackupFilesDir()` written through `AtomicFile`,
  namespace and key as associated data. iOS: generic-password keychain
  items, `kSecAttrAccessibleAfterFirstUnlockThisDeviceOnly`. macOS
  (`DesktopSecureStorage`): the same items in the data-protection
  keychain only (needs a keychain access group in the signed
  entitlements, else `Unavailable`). Windows: DPAPI
  (`CryptProtectData`, UI forbidden, namespace and key as entropy) into
  files under istmo's local data directory. Linux: the Secret Service's
  default collection over zbus; a locked collection or item is `Locked`
  and prompts are dismissed, never shown. Web: `UnavailableSecureStorage`.
  Swift stub `SecurityStub+SecureStorage.swift` (`SecItemUpdate`,
  `kSecReturnData`, two status codes).
- `istmo-haptics` (`istmo.haptics`): `play(Feedback)` with
  `Feedback::{Impact(ImpactStyle), Selection, Notification(NotificationType)}`,
  `prepare`, `capabilities` (`available`, `enabled`), client sugar
  `impact` / `selection_changed` / `notify`. Android
  `View.performHapticFeedback` with constants per API level (`CONFIRM` /
  `REJECT` 30+, `SEGMENT_TICK` 34+), `Vibrator` fallback with predefined
  effects (29+) gated on the touch feedback setting, `VIBRATE`
  declared; iOS UIKit feedback generators kept between calls so `prepare`
  carries over, Core Haptics hardware check; macOS `DesktopHaptics` over
  `NSHapticFeedbackManager`; Linux, Windows (`DesktopHaptics`) and the web
  (`UnavailableHaptics`) report nothing available and accept calls as
  no-ops. Shared Kotlin stubs gained `Activity.window`, `View`, `Window`,
  `Context.contentResolver`; Swift stubs `CoreHaptics` and the UIKit
  feedback generators.
- `istmo-i18n` (new crate, not a plugin): Fluent catalogs under
  `locales/<language>/*.ftl` embedded by `build::emit` + `catalog!`, which
  fail the build on syntax errors, duplicate ids, bad language folders,
  and languages that miss or add messages or read other variables than
  the reference language (`Catalog::check` reruns it in tests). `t!`
  picks number or text arguments; numbers in messages use the user's
  separators (`NUMBER(..., style: "percent")` too). `I18n` negotiates the
  interface language (app choice, then system languages, against the
  shipped ones, then the default) with fluent-langneg, exposes the
  fallback chain, a `generation` counter and a coalescing `Changes` feed;
  `follow_system` (feature `istmo`, default) follows `SystemInfoClient`
  languages, locale and formats on one thread. `Formatter`: numbers,
  percentages, dates (four lengths plus month-day / weekday / year-month
  patterns), 12/24-hour times, weekday and month names, the user's week,
  relative days, durations (short, narrow, clock) and typed SI units
  (`Mass`, `Distance`, `Energy`, `Length`) shown per measurement system
  (kg/lb, km/mi, kcal/kJ, cm/in), from an embedded CLDR 49 subset (en,
  en-001, es, pt, pt-PT, fr, de, it; `tools/fetch-cldr.sh` regenerates it)
  and istmo `Formats`.
- `istmo-plugins`: `private_files` creates, restricts and checks files and
  directories only their owner and the system can open: `0600`/`0700` on
  Unix; on Windows a protected DACL granting `SYSTEM`, `Administrators`
  and the process's user (inherited inside directories), and `exposure`
  reports any allow entry for someone else (or no DACL at all).

- `istmo-autostart`: keep-alive. `AutostartOptions::keep_alive`
  (`KeepAlive::{Off, OnFailure, Always}`) makes a supervisor of the
  user's session start the app at login and again after it exits, and
  starts it under that supervisor at once: on Linux a systemd user unit
  `<id>.istmo-autostart.service` (`Restart=`, `RestartSec=2`, wanted by
  `graphical-session.target`, enabled and started with `systemctl
  --user`; without a user manager a plain XDG entry), on macOS a
  `LaunchAgent` `<id>.istmo-keepalive` (`KeepAlive` with `PathState` on a
  flag file for `Always`, `SuccessfulExit=false` for `OnFailure`), on
  unpackaged Windows the app's own executable as a watchdog started from
  the `Run` value (`supervise_if_requested`, one per app and user, which
  stops once the value no longer asks for it). Turning it off never
  stops the running app. `Autostart::keep_alive` reads what is
  registered; supervised processes see `ISTMO_AUTOSTART_SUPERVISED=1`
  (`is_supervised`) and their starts are login starts.
- `DocumentsPublisher::take_over`: a supervised launch waits for the
  running instance to quit and becomes the primary instead of forwarding
  to it (which the supervisor would undo every few seconds).
- `istmo.system_info` publishes the person's interface languages,
  most preferred first (`PreferredLanguages`, channel
  `istmo.system_info.languages`; `SystemInfoClient::current_languages`
  and `languages_stream`, `PreferredLanguages::first_of` to pick the
  first one an app translates). Android: the app's
  `Configuration.locales` (the per-app language of Android 13+ when set),
  on every locale change; Apple: `Locale.preferredLanguages`; desktop
  (`SystemInfoPublisher`): `LANGUAGE` then `LC_ALL`/`LC_MESSAGES`/`LANG`
  on Linux, `NSLocale.preferredLanguages` on macOS,
  `GetUserPreferredUILanguages` on Windows. Unlike `Locale` (the
  formatting region) it follows the language setting where the two
  differ.
- `istmo.safe_area` is published for Rust-driven apps without code of
  their own. Android: `IstmoGameActivity` and `IstmoNativeActivity`
  publish every window insets change in dp (`systemBars`, `ime`,
  `displayCutout`; with gesture navigation `systemBars.bottom` is the
  handle's strip, never the system-gesture area) and every frame of the
  keyboard's show and hide animation (`IstmoSafeArea`). iOS:
  `IstmoApp.run()` publishes the key window's safe area and the
  keyboard's height above the window's bottom edge from the keyboard
  frame notifications (`IstmoSafeArea`). Before, nothing published on
  either unless the app did, and readers fell back to guesses.
- `istmo-vpn`: `tunnel-process` feature (Android): `IstmoVpnService`, the
  Rust `TunnelHandler` and `istmo.vpn.tunnel` run in a process of their
  own (`android:process=":tunnel"`, the runtime started headless there),
  as the packet tunnel extension does on iOS, so the app's process can
  end while the tunnel runs.

- Android runtime: `IstmoGameActivity` and `IstmoNativeActivity` end their
  process before the platform teardown when destroyed for good and no
  service of the app was started in it (`ExitOnDestroy`, overridable;
  `Never` keeps the old behaviour). winit never returns from its event
  loop, so `onDestroy` used to block the main thread for good in a process
  something else kept alive (an ANR).

- `istmo-vpn`: `tunnel-process` feature (Android): `IstmoVpnService`, the
  Rust `TunnelHandler` and `istmo.vpn.tunnel` run in a process of their
  own (`android:process=":tunnel"`, the runtime started headless there),
  as the packet tunnel extension does on iOS, so the app's process can
  end while the tunnel runs.

- Android runtime: `IstmoGameActivity` and `IstmoNativeActivity` end their
  process before the platform teardown when destroyed for good and no
  service of the app was started in it (`ExitOnDestroy`, overridable;
  `Never` keeps the old behaviour). winit never returns from its event
  loop, so `onDestroy` used to block the main thread for good in a process
  something else kept alive (an ANR).

- `istmo-vpn`: `tunnel-process` feature (Android): `IstmoVpnService`, the
  Rust `TunnelHandler` and `istmo.vpn.tunnel` run in a process of their
  own (`android:process=":tunnel"`, the runtime started headless there),
  as the packet tunnel extension does on iOS, so the app's process can
  end while the tunnel runs.

- `istmo-vpn`: `ForegroundNotification` and `set_notification` on
  `VpnClient` and `TunnelClient`. On Android `IstmoVpnService` then runs
  as a foreground service (`systemExempted`) with an ongoing notification
  while the tunnel is up (low-importance channel, lock-screen public
  version, tap target URI, a stop button), kept across always-on starts;
  service starts are sticky. iOS accepts it and does nothing.
- `istmo-vpn`: `battery_optimization` and `request_battery_exemption` on
  `VpnClient` (`Unrestricted`, `Optimized`, `Restricted`,
  `NotApplicable`); the `tunnel` feature declares
  `REQUEST_IGNORE_BATTERY_OPTIMIZATIONS`.
- `istmo-opener`: `open_settings(SettingsPage)` and `has_settings` for the
  app's settings, its notification settings, the VPN settings, the
  battery optimization list and Xiaomi's autostart screen, with
  fallbacks; `OpenError::Unsupported`.

- Host activities and the iOS app entry publish opened links on the
  `istmo.deeplinks` queue: `IstmoGameActivity` and `IstmoNativeActivity`
  publish the `ACTION_VIEW` intent that created them and every one
  `onNewIntent` delivers (`IstmoDeepLinks.publish`; `content:`/`file:`
  URIs stay documents), and `IstmoApp.run()` installs `IstmoDeepLinks`,
  which gives the application delegate (winit's) `application(_:open:options:)`
  and `application(_:continue:restorationHandler:)` for universal links,
  added from the delegate setter before UIKit records the delegate's
  callbacks. `[[app.url_scheme]]` apps on istmo hosts need no native code
  to receive links.
- `istmo-clipboard`: clipboard text on Android (`ClipboardManager`), iOS
  (`UIPasteboard`) and desktop (`DesktopClipboard`: `NSPasteboard` on
  macOS, arboard on Windows and on Linux, Wayland data-control with an
  X11 fallback). `read_text`, `copy_text`, `clear`, plus
  `copy_plain` / `copy_sensitive` on the client. A
  `CopyText` marked `Sensitivity::Sensitive` is kept out of clipboard
  history, cross-device sync and previews where the platform allows it:
  `ClipDescription.EXTRA_IS_SENSITIVE` on Android, `localOnly` on iOS,
  `currentHostOnly` + `org.nspasteboard.ConcealedType` on macOS,
  `ExcludeClipboardContentFromMonitorProcessing` /
  `CanIncludeInClipboardHistory = 0` / `CanUploadToCloudClipboard = 0`
  on Windows, `x-kde-passwordManagerHint = secret` on Linux.
  `clear_after_ms` clears the item after a timeout only if the clipboard
  still holds it (Android: token in the clip's extras; iOS: the item's
  `expirationDate`; macOS: change count; Windows: sequence number;
  Linux: the text). Dropping `DesktopClipboard` clears a pending item at
  once. `CopyText`'s `Debug` redacts sensitive text.
- `DeviceInfo::name`: the user-visible device name. Linux:
  systemd-hostnamed `PrettyHostname` / `Hostname`, else
  `/etc/machine-info` `PRETTY_HOSTNAME`, else the kernel host name;
  macOS: `SCDynamicStoreCopyComputerName` (Swift observer:
  `Host.current().localizedName`); Windows:
  `GetComputerNameExW(ComputerNamePhysicalDnsHostname)`; Android:
  `Settings.Global.DEVICE_NAME` (API 25+), else `Build.MODEL`; iOS:
  `UIDevice.current.name` (the generic model name on iOS 16+ without the
  user-assigned-device-name entitlement). Desktop
  `istmo_plugins::device_name()` reads it without a runtime. The
  `DeviceInfo` wire layout gains a trailing field: the Kotlin
  `publishDeviceInfo` and Swift `publishDeviceInfo(…)` take `name`.

- `istmo-vpn` `TunnelClient::protect_handle` returns a `ProtectHandle`
  (`Copy`, `Send`, `Sync`) whose `protect(&socket)` keeps a socket out of
  the tunnel synchronously, for transport socket hooks that cannot await
  (`Fn(&Socket) -> io::Result<()>`). On Android it calls
  `VpnService.protect` through JNI on the calling thread (attached to the
  JVM on its first call, detached when it exits), bypassing the istmo
  runtime: `IstmoVpnService` binds the new `IstmoVpnProtector` entry point
  once the native library is loaded, before `TunnelHandler::start`. iOS,
  macOS and tvOS providers succeed without doing anything; other targets
  answer `ProtectError::Unsupported`. `ProtectError` converts into
  `io::Error`. Native code and Rust must come from the same istmo version.
- `istmo-vpn` `SocketBypassConfig::loosen_rp_filter` (opt-in, off by
  default): on Linux, when strict IPv4 reverse path filtering
  (`net.ipv4.conf.{all,<physical interface>}.rp_filter = 1`) would drop
  the replies to bypassing sockets, the switches that are `1` go to loose
  (`2`), each recorded in the bypass journal before it is written;
  `cleanup` and `recover` restore them, leaving alone a switch someone
  else changed meanwhile.

- `istmo-vpn` `desktop::SocketBypass` keeps chosen sockets out of a tunnel
  that holds the default route, whatever their destination, so an exit
  node's own encrypted traffic reaches peers without per-peer host
  routes: on Linux the socket gets a firewall mark (`SO_MARK`) and three
  rules per family ahead of the main table send marked packets through
  the main table without its default and `/1` routes, then a table of
  the bypass's own holding the physical default routes, then
  unreachable (`SocketBypassConfig` sets the mark, table and priority;
  rules and table are journaled and recovered); on macOS `IP_BOUND_IF` /
  `IPV6_BOUND_IF` and on Windows `IP_UNICAST_IF` / `IPV6_UNICAST_IF` bind
  it to the physical interface. `refresh` follows the default gateway and
  says whether sockets need `apply` again (`BypassChange`).
  `LinkSetup::set_bypass` is now documented as for fixed, trusted
  addresses only: a host route takes every socket's traffic to that
  address out of the tunnel. `LinkError` gains `Config`.

- `istmo-vpn` `UnderlayPath::dns_servers`: the underlying (non-VPN)
  network's resolvers, which a stub resolver inside the tunnel forwards
  names to. Android fills it from `LinkProperties.dnsServers` of the
  network it reports (and now reports a path only when it changed); iOS
  sends it empty, as `NWPath` exposes no resolvers, so apps there route
  their own domains to the tunnel with split DNS (`match_domains`). The
  field is appended to the message, so native code and Rust must come from
  the same istmo version.
- `istmo-vpn` `TunDevice` moves packets itself: `try_recv` / `try_send`
  read and write bare IP packets whatever the `Framing` (the 4-byte family
  prefix of an iOS `utun` is stripped on reads and derived from the
  version nibble on writes, in one `readv` / `writev`), answer
  `Ok(None)` / `Ok(false)` when the descriptor would block and refuse a
  packet that is neither IPv4 nor IPv6 with `InvalidInput`;
  `set_nonblocking` switches the descriptor's mode. With `tunnel` and
  `tokio`, `TokioTunDevice` registers the device with the current tokio
  runtime: `recv` / `send` wait on it and take `&self`, so one
  `Arc<TokioTunDevice>` serves a reader and a writer task. The `tokio`
  dependency is now available on every unix target, Android and iOS
  included.
- `istmo-vpn` `packet` (IP header views, internet checksums, the
  virtio-net header, GSO splitting and GRO coalescing) and `IpPrefix` /
  `PrefixError` moved to the crate root and are built on every target
  whatever the features, Android and iOS included, so a packet engine in
  the `VpnService` or the packet tunnel extension shares them with a
  desktop client service. `desktop::packet`, `desktop::IpPrefix` and
  `desktop::PrefixError` stay as re-exports.
- `istmo-vpn` `desktop::NetworkInterfaces` lists the host's network
  interfaces and their unicast addresses, on Linux (rtnetlink link and
  address dumps), macOS (`getifaddrs`, `SIOCGIFAFLAG_IN6`, `SIOCGIFMEDIA`)
  and Windows (`GetAdaptersAddresses`), without a feature or privileges.
  Each `NetworkInterface` has its `Interface`, MTU and whether it is up,
  running, loopback, point-to-point, wireless or a tunnel a live `Tun` of
  this process created; each `InterfaceAddress` its on-link prefix, an
  `AddressScope` (loopback, link-local, private, global) and the IPv6
  temporary, deprecated, tentative and duplicate states.
  `endpoint_candidates(CandidateFilter)` picks the addresses a peer could
  reach a multi-homed host on (up and running, not loopback, not istmo's
  own tunnels, global or private, link-local only when asked, never
  tentative, duplicate or deprecated), global first and stable before
  temporary. Re-list when `NetworkMonitor::changed` resolves.
- `istmo-vpn` `desktop::Forwarding`: a VPN gateway (exit node) forwards
  its tunnel's traffic to the host's other networks with source NAT.
  `ForwardingConfig` names the clients' source prefixes, an optional cap
  of tracked connections per client address and whether clients may reach
  the host's own non-tunnel addresses (default no). Linux turns on
  `ip_forward` / IPv6 forwarding (raising `accept_ra` 1 → 2 so the host
  keeps its router advertisements) and installs one nftables `inet` table
  per tunnel (masquerade, `ct count` cap, no new connections into the
  tunnel, no routing between the host's other interfaces when this call
  turned forwarding on, `fib daddr . iif` host guard), falling back to
  iptables / ip6tables rules; macOS uses the forwarding sysctls and a `pf`
  anchor under `com.apple/` (enabled with a `pfctl -E` reference); Windows
  enables interface forwarding and a `WinNAT` (IPv4). Every change is
  journaled and `Forwarding::recover` undoes a crashed run's.
  `tests/desktop_forward_netns.rs` checks both Linux backends in user
  namespaces (`connlimit` through iptables-nft did not enforce the cap
  there; nftables did). The dev shell gains `nftables`, `iptables`,
  `iproute2` and `util-linux`.
- `istmo-vpn` desktop tunnel queues can wait on the application's own
  runtime instead of `async-io`'s reactor thread. The `tokio` feature (an
  executor integration; every platform works without it) adds
  `desktop::TokioTunQueue`, which registers the queue with the current
  tokio runtime's I/O driver (the `unsafe` `AsyncFd::register` is done by
  istmo, which owns the descriptor) and splits into `TokioTunReader` /
  `TokioTunWriter` with the methods of `TunReader` / `TunWriter`. For any
  other reactor, `TunWriter::try_send` / `try_send_vectored` complete the
  non-blocking `try_recv`, the descriptor (`AsFd`) is documented to stay
  open and the same while any half of the queue lives, and on Windows
  `TunReader::read_event` hands out Wintun's read event. Queues register
  with `async-io` only when an async method first has to wait, so callers
  on their own reactor never start its thread. Measured through a mirrored
  tunnel on tokio: a UDP round trip about 20 µs → 11 µs, one bulk TCP flow
  with super-packets about 35–38 → 45–54 Gb/s (medians;
  `tests/desktop_tun_tokio.rs`, `--ignored`).
- `istmo-vpn` `desktop::Tun::create` makes `noqueue` the root qdisc of the
  Linux TUN it creates (rtnetlink, as kernel WireGuard interfaces have):
  a qdisc that splits GSO packets, such as `cake` by default (the system
  default on some hosts), kept TSO / USO super-packets from ever reaching
  the queue. `TunConfig::queue_discipline(QueueDiscipline::System)` keeps
  the system's qdisc; a refusal does not fail creation and shows in
  `Tun::qdisc_replaced()`. macOS and Windows have no configurable qdisc
  layer in front of `utun` / Wintun, which take no segmentation offloads.
  The namespace tests require TCP (IPv4, IPv6) and UDP super-packets to
  arrive and be split.
- `istmo-vpn` `desktop` module, built on Linux, macOS and Windows without a
  feature (never on Android or iOS): the network primitives of a VPN
  client service. `desktop::Tun` creates the tunnel device (Linux
  `/dev/net/tun` with `IFF_VNET_HDR` checksum, TSO and USO offloads
  negotiated down as the kernel allows, multi-queue; macOS `utun`; Windows
  Wintun loaded from `wintun.dll` beside the executable); each queue
  splits into one `TunReader` and `Clone`able `TunWriter` on async-io,
  usable from any executor. `desktop::LinkSetup` brings the link up and
  applies addresses (IPv6 without DAD) and routes (`/0` as two `/1`
  halves) through rtnetlink, `ioctl` and the routing socket, or IP Helper,
  updates them by difference, routes exit-node underlay endpoints through
  the physical default gateway (`Gateway::find`, `set_bypass`,
  `refresh_bypass`) and removes exactly what it added; a `Journal` in the
  app's state directory lets the next start undo what a crashed run left.
  `desktop::SystemDns` routes domains (split DNS) or every name to a
  resolver through systemd-resolved, NetworkManager, openresolv, Debian
  resolvconf or a backed-up `/etc/resolv.conf` on Linux (detected at run
  time), `/etc/resolver` files and the dynamic store on macOS, and NRPT
  rules on Windows, reports the upstream servers, re-applies what the
  system reverted (`enforce`) and reverts. `desktop::NetworkMonitor` and
  `desktop::DnsWatcher` report link, address, route and resolver
  configuration changes. `desktop::packet` splits GSO super-packets and
  coalesces segments into them. `just clippy-cross` runs clippy for macOS
  and Windows targets from Linux.
- `istmo-build`: `DesktopServiceContract` describes a hardened system
  service. `systemd` (`SystemdOptions`): `Type=notify` / `exec`,
  `DynamicUser=`, typed `AmbientCapabilities=` and
  `CapabilityBoundingSet=` (`Capability`), `Hardening` with a `strict()`
  preset (`NoNewPrivileges=`, `ProtectSystem=`, `ProtectHome=`,
  `PrivateTmp=`, kernel / clock / hostname protections, `Restrict*=`),
  `DeviceAllow=`, `RestrictAddressFamilies=`, `SystemCallFilter=`, state /
  runtime / configuration / logs / cache directories with modes,
  `ReadWritePaths=`, `WatchdogSec=`, `Wants=`, `WantedBy=` and extra
  directives. `launchd` (`LaunchdOptions`): `StandardOutPath`,
  `StandardErrorPath`, `ProcessType`. `windows` (`WindowsOptions`):
  `LocalSystem` / `LocalService` / `NetworkService` / virtual account,
  delayed automatic start, failure actions, reset period and
  `failureflag`. `restart_delay` (`RestartSec=`, `ThrottleInterval`,
  Windows restart delay) and `validate()` with `ServiceContractError`.
- `istmo-plugins`: `ServiceHost` runs an `#[istmo::service]` as the
  process of a system service: under systemd (`READY=1`, `STATUS=`,
  `WATCHDOG=1` honouring `WATCHDOG_USEC` / `WATCHDOG_PID`, `STOPPING=1`
  on `SIGTERM` / `SIGINT`), launchd (`SIGTERM`), the Windows Service
  Control Manager (`StartServiceCtrlDispatcherW`, stop and shutdown
  controls, `SERVICE_STOP_PENDING` with the stop timeout as wait hint, a
  service-specific exit code on failure) or in the foreground (Ctrl+C).
  `Readiness::{OnStart, Explicit}`; `ServiceHostError`. The host answers
  the self-oriented `istmo.service_control` calls for its service
  (`stop_self` stops the process).
- `ServiceContext::{ready, set_status, watchdog, watchdog_interval,
  manager}` and `ServiceManager`; no-ops on mobile.
- `istmo.service_control`: `status` / `start` / `stop` of a service by
  name, returning `ServiceStatus { state: ServiceState, pid }`. On
  desktop `DesktopServiceControl` (`systemctl --no-ask-password`,
  `launchctl` in the `system` domain, the Service Control Manager) is
  registered on every runtime, with or without a `ServiceHost`; on
  Android the backend controls the app's own `#[istmo::service]`s, found
  through the `dev.istmo.service.id` `<meta-data>` now written into every
  generated `<service>` element (`SERVICE_ID_META_DATA`,
  `IstmoRuntime.SERVICE_ID_META_DATA`); `UnavailableServiceControl`
  answers `Unsupported`. Kotlin and Swift goldens for the contract.
- `istmo-core`: `__private::register_default_hosts`, hosts a linked
  first-party crate installs on every runtime before the app's own.
- `istmo-build`: `DesktopServices` writes the app's
  `DesktopServiceContract`s as versioned JSON
  (`format = "istmo-desktop-services"`, `version = 1`, stable
  `snake_case` names, durations in `*_ms`); `AppOpts::desktop_services`
  makes `emit` write it to `desktop-services.json` in the crate root, for
  nix-bundle-app's importer.
- `istmo-vpn` plugin: mobile VPN and network extension points, one cargo
  feature per OS capability. `tunnel` (default): Android `VpnService` and
  iOS `NEPacketTunnelProvider`, with the tunnel descriptor (or a
  `packetFlow` socket pair) handed to Rust, typed tunnel settings,
  always-on / on-demand starts, app ↔ tunnel messages. `system-vpn`:
  OS-run IKEv2 / IKEv1 through iOS `NEVPNManager` (including
  `enforceRoutes`, `excludeCellularServices`, `excludeAPNs`,
  `excludeDeviceCommunication`, certificate type, EAP-TLS versions,
  post-quantum PPK on iOS 18) and Android `VpnManager` +
  `Ikev2VpnProfile` (built from `IkeTunnelConnectionParams` on Android
  13+: remote identity, DH groups, lifetimes, dead peer detection).
  `relay`: iOS `NERelayManager`. `dns-settings`: iOS
  `NEDNSSettingsManager`, Android Private DNS state. `app-proxy` /
  `dns-proxy`: iOS `NEAppProxyProvider` / `NEDNSProxyProvider` flows
  bridged to Rust sockets, on the iOS 18 `NWEndpoint` flow API with a
  fallback, and the system resolvers for DNS proxies
  (`ProxyProviderClient::system_dns`). On-demand rules and `StopReason`
  are shared across features.
- `istmo.toml` `features = [...]` on any table, and
  `native/features/<feature>/{android,ios}/` directories: a plugin's
  entries, Gradle / SwiftPM dependencies, iOS extensions, manifests,
  entitlement fragments and native sources are handed to an app only
  when one of the listed cargo features of the plugin crate is on (read
  from `CARGO_FEATURE_*` by the plugin's build script; names are checked
  against `Cargo.toml`). Contract extraction then honours
  `#[cfg(feature = "…")]` per entry. `istmo_build::FeatureSet`,
  `Manifest::parse_with_features`, `extract_contract_with_features`.
  Manifests without `features` are unchanged.
- iOS app extension targets generated from `[[app.ios_extension]]`
  (`packet-tunnel`, `app-proxy`, `dns-proxy`): sources, generated
  contract Swift, `Info.plist`, entitlements, the Rust build phase and
  embedding in the app.
- `istmo-notifications` plugin (`istmo.notifications`, local only), core
  and desktop host: one notification model for every target, with what a
  platform lacks simulated and reported per feature in `capabilities()`.
  Styles (big text, inbox, picture, conversation, call), actions with
  inline replies, choices and snoozes (a "More" action past the
  platform's maximum), groups, channels, progress, sounds, interruption
  levels, timeouts. `LiveNotification` streams progress through one
  shared sender per runtime; the host coalesces updates per id under a
  per-app token bucket (alerts and finishes jump the queue, dismissed
  notifications drop silent updates). Scheduling once, on an interval or
  on a `CalendarRule` (IANA zones, DST gaps and overlaps, `until`) with a
  `MissedPolicy`; `tests/schedule_vectors.tsv` pins the rule for every
  port. Responses (tap, action, reply, with an ack token for background
  actions) on the `istmo.notifications.responses` early queue, and as a
  `DeepLink` when they carry a URL. `DesktopNotifications` runs
  validation, render fallbacks, coalescing, the in-process scheduler and
  its store, image files and events over a platform `Backend`;
  `UnavailableNotifications`, `FakeNotifications` (feature `testing`).
- `istmo.toml` `[app.notifications]` (`small_icon`, `accent`, `sounds`,
  `exact_alarms`, `full_screen`, `live_updates`, `apple`,
  `web_service_worker`) and `[[app.notification_channel]]`, checked with
  the plugin's limits (unknown keys, bad values, duplicate channel ids
  and unknown channel sounds fail the build). Android gets the small
  icon (a PNG becomes a white mask per density, opaque PNGs are refused,
  `[app.icon.android] monochrome` is the fallback), the accent
  in `values/istmo_notifications.xml`, the channels as wire bytes in
  `raw/istmo_notification_channels.bin` and the sounds in `raw/`, all in
  `android/.istmo/res`, plus the permissions in the sidecar. iOS gets an
  `IstmoNotifications` `Info.plist` dictionary, `NSUserActivityTypes`
  and the time-sensitive / communication / critical-alerts entitlements
  in the `istmo:plugins` blocks, and the sounds as bundle resources from
  `ios/.istmo/NotificationSounds`. Desktop and web builds get
  `ISTMO_NOTIFICATION_*` rustc envs; `istmo_notifications::static_channels!()`
  decodes the channels for `DesktopNotifications::platform().with_channels(..)`.
- `ISTMO_APP_NAME` rustc env (`[app] name`) for every app crate.
- `[[assets]] targets = [...]` (`android`, `ios`, `desktop`, `web`):
  the asset trees an entry is staged into, every target by default.
- `istmo_notifications::bundled_sounds!()` and
  `DesktopNotificationsBuilder::with_sound_dir`: Linux plays bundled
  `[app.notifications] sounds` by path. A wasm32 app also gets the
  service worker at `.istmo/web/istmo-notifications-sw.js`.
- `istmo-notifications` Linux backend: `org.freedesktop.Notifications`
  (updates through `replaces_id`, the `value` progress hint on dunst,
  mako, swaync and xfce4-notifyd, KDE inline replies, close reasons as
  dismissals while running), KDE Plasma job views for progress, and the
  notification portal v1 / v2 in Flatpak, Snap and registered host apps
  (reply and call purposes, exported actions through
  `org.freedesktop.Application.ActivateAction`; v2 icons from files and
  bundled sounds as sealed memfd `file-descriptor` values, v1 icon
  bytes). `LinuxOptions` sets the
  app id and the route; `take_activation_token()` hands back the XDG
  activation token of the latest activation.
- `istmo-notifications` web host (`WebNotifications`, `wasm32`): the
  plugin's service worker (`web/istmo-notifications-sw.js`, also
  `web_assets::SERVICE_WORKER_JS`) for buttons, pictures, taps while the
  page is closed and the delivered list, page notifications without it;
  capabilities from feature detection; schedules from a `setTimeout`
  while a page runs, stored in IndexedDB one record per notification,
  run by one elected tab (Web Locks, else a `BroadcastChannel` lease);
  taps queued by the worker in IndexedDB and drained by the page.
  `now_ms` reads `Date.now()` on `wasm32` (`SystemTime::now` panics
  there).

- `istmo-notifications` Windows backend: toasts (data-binding progress
  updates, `SuppressPopup` silent replaces, expiration, history, Dismissed
  and Failed events), scheduled toasts for deliveries in the next 14 days,
  a COM activator for taps and buttons on a closed app, registry-only
  registration (`DesktopNotifications::install` / `unregister`,
  `windows_app!()`), elevated processes refused. New `Backend::arm` hook
  (default no-op) hands backends the upcoming deliveries, re-armed when
  an entry enters the 14-day window. `DesktopNotifications::revoke_activator`
  for forwarding instances of single-instance apps. New
  `Backend::remove_all` hook (default no-op, Windows clears the toast
  group) for `cancel_all`; `remove` is now also called for ids the host
  has no record of (shown by an earlier process). Snoozes up to a day
  use the system snooze (one interval list and one Windows-worded Snooze
  button per toast; works while the app is closed, emits no `Snoozed`
  event); longer ones stay the host's.


- `istmo-notifications` Android backend (Kotlin, API 21+):
  `NotificationCompat` styles, inline replies and choices, call style,
  groups with plugin-posted summaries, channels (static ones from
  `res/raw/istmo_notification_channels.bin`), `ProgressStyle` and Live
  Updates promotion on API 36 (reflection, apps keep compileSdk 34),
  coalesced updates at 4 per second, one `AlarmManager` alarm for the
  schedule re-armed on boot, clock and zone changes and app updates, a
  tap activity and receivers that publish responses (queued in a file
  while no runtime runs). Registered by the generated registry.

- `istmo-notifications` Apple backends: iOS in Swift
  (`NotificationsBackendImpl`, auto-registered; the delegate is installed
  before launch finishes, `IstmoNotifications.willPresent` / `didReceive`
  for apps with their own delegate), native triggers with the 64-request
  top-up, categories built from actions, attachments, threads,
  interruption levels, communication notifications (iOS 15); macOS in
  Rust over objc2 (`NotBundled` outside an `.app`, communication
  notifications on macOS 12).
- `istmo-autostart` plugin (`istmo.autostart`, desktop only): start the
  app at login from a user action (`SMAppService.mainApp` on macOS 13+,
  a LaunchAgent before that or for bare binaries, MSIX `StartupTask` or
  the `HKCU\…\Run` key on Windows, the Background portal in Flatpak, an
  XDG autostart entry on Linux), never re-enabling an entry the user
  turned off. `AutostartPublisher::install` publishes the `LaunchReason`
  of the process on the `istmo.autostart.launch` lane (macOS login-item
  Apple Event, MSIX activation kind, systemd `@autostart.service`, else
  the configured marker), strips the marker from argv and rewrites an
  enabled entry whose executable path moved (AppImage, Nix profile
  links). `UnavailableAutostart` for Android, iOS and the web.
- `istmo.toml` `[app.autostart] marker / windows_task_id`, emitted as
  `ISTMO_AUTOSTART_MARKER` / `ISTMO_AUTOSTART_TASK_ID` for the app
  crate; unknown keys and invalid markers fail the build.
- `istmo-launcher-actions` plugin (`istmo.launcher_actions`, local only):
  the app icon's menu, badge, progress, attention and recent documents.
  Activating an action publishes its URL as a `DeepLink` on
  `istmo.deeplinks` (`source = "launcher-action:<id>"` on Android, iOS
  and macOS). Android: `ShortcutManager` dynamic shortcuts (API 25+),
  `requestPinShortcut` (API 26+), rate limiting, PNG icons, and the
  `IstmoLauncherActionActivity` trampoline. iOS: `shortcutItems` with SF
  Symbols, the badge count (`setBadgeCount` on 16+), and
  `IstmoLauncherActions.perform(_:)` for the scene delegate. Linux:
  `com.canonical.Unity.LauncherEntry` (count, progress, urgent) on one
  kept session-bus connection that also answers `Query`. Windows: Jump
  List tasks, taskbar progress, `FlashWindowEx` and recent documents on
  one COM thread that keeps its objects. macOS: Dock badge label,
  `requestUserAttention`, a Dock menu added to the app delegate's class,
  `NSDocumentController` recent documents. Unsupported features answer
  `LauncherError::Unsupported`; `capabilities()` reports them.
- `istmo.toml` `[[app.launcher_action]]` (`id`, `title`, `subtitle`,
  `url`, `icon`, `ios_symbol`; unknown keys fail): Android static
  shortcuts in the generated `.istmo/res` plus the `android.app.shortcuts`
  `<meta-data>` in the `istmo:documents` block, and iOS
  `UIApplicationShortcutItems`. Static shortcuts need `[app] id`.
- `android/.istmo/istmo.json` `app.generated_res`: the Gradle plugin adds
  `.istmo/res` as a resource directory when it is set (launcher icon or
  launcher actions), no longer only with an icon.
- `istmo.toml` `[plugin] targets = ["android", "ios", "desktop", "web"]`:
  an app generates a plugin's Kotlin / Swift sources, registry entries
  and shared type groups only for the mobile targets it lists. Default:
  every target.
- `istmo-menu`: menu model for tray and app menus, with no dependencies
  (feature `istmo` adds the wire derives and the shared type group
  `IstmoMenu`). Flat node list with parent links, check / radio / header
  / separator / submenu items, shortcuts (parsed from text such as
  `Ctrl+Shift+S` or `CmdOrCtrl+Q`), subtitles, badges, icons (SVG / PNG
  / JPEG / platform names, inline or by `IconHandle`), patches,
  validation, automatic check toggling and radio exclusivity, and a diff
  that turns a replacement menu into property patches when nothing moved.
- `istmo-tray`: tray items for Linux, Windows, macOS and the web, usable
  from plain Rust. `Tray<A>` is generic over the app's action type: menus
  are built with `Menu` (typestate builder: `build` needs an icon,
  modifiers compile only after the entries they fit; `each` / `when` for
  loops and conditions) or rendered from app state by a `MenuSource`
  (entries borrow from the source, a GAT), and clicks come back as
  `Event::Item(A)` / `Check(A, state)` / `Radio(A)`. `set_menu` diffs
  against the current menu, `edit` changes single items all or none,
  `events()` iterates / polls / awaits, `on_event` / `on_menu` /
  `on_click` run handlers on a thread of the tray's own with a
  non-owning `TrayHandle`. `Icon` decodes once; `Animation` runs on the
  crate's timer; changes coalesce per item. `run_event_loop` / `quit`
  for tray-only apps. Feature `istmo` adds `istmo_tray::plugin`: the
  same engine as the `istmo.tray` plugin (desktop and web targets), with
  `register_icon` for icons swapped by handle and the bus event stream.
  Linux backend: `StatusNotifierItem` + `com.canonical.dbusmenu` over
  zbus, one bus connection per item, re-registration when the watcher
  comes back. Windows backend: `Shell_NotifyIconW` (version 4) on a hidden
  top-level window with per-monitor DPI, popup menus built when they
  open at the shell's point, clear of the icon (radio items native,
  mixed checks drawn as a dash, default item, shortcut text), property
  changes shown while a menu is open, icon size following the primary
  monitor's DPI, icons added again on `TaskbarCreated` (and retried after
  a stale GUID), optional `windows_guid`, removal applied before the
  drop returns.
  macOS backend: `NSStatusItem` + `NSMenu` driven from the main queue
  (callers never wait for the main thread), radio items with a dot
  image, section headers / subtitles / badges where macOS 14 has them,
  template images, SF Symbol names, scroll events, double click and the
  default item with `PrimaryAction::Activate`, images cached per icon
  and size.
  Web backend: the favicon, one item per document, images passed to the
  browser as Blob URLs, animations on `setTimeout`.
  Other targets: building a tray fails with `TrayError::Unsupported`
  (`plugin::UnavailableTray` for istmo apps on Android / iOS).
- `istmo-build`: the contract extractor finds a `#[plugin]` trait in a
  module file, and reads `#[cfg_attr(feature = "...", message(...))]` as
  a message type, for crates whose istmo derives sit behind a feature.
- `istmo-screen-capture` plugin (`istmo.screen_capture`): screenshots
  (frames into a sink, or raw pixels with `screenshot_pixels`, never
  encoded; multi-monitor CPU composite) and live sessions into frame
  sinks, with a capability report that says per section whether a fact
  was probed, comes from a table or is known only after consent.
  Linux backends behind features: `linux-wlr-screencopy` (GBM DMA-BUF
  zero-copy), `linux-ext-image-copy`, `linux-x11`, `linux-portal`
  (PipeWire, shared memory only for now) and `linux-audio` (PipeWire).
  Android and iOS backends answer `NoBackendCompiled` for now.
  `scripts/check-plugin-native.sh` compiles a plugin's `native/`
  backends against its generated Kotlin / Swift.
- Screen capture `Source`: `make`, `model`, `connector` and
  `description` of monitors (Wayland `wl_output` / xdg-output, X11
  `RandR` output names and `EDID`).
- Screen capture lists Wayland windows from the compositor's toplevel
  list (`ext_foreign_toplevel_list_v1`, else
  `zwlr_foreign_toplevel_manager_v1`), also on backends that capture
  outputs only (wlr-screencopy, niri). `Source::capture`
  (`SourceCapture::ById` / `PickerOnly(backends)`) says whether an id
  captures it or only a picker of those backends can.
- Screen capture `watch_sources` (stream, same-process only): the source
  listing, then `Added` / `Changed` / `Removed` as monitors are plugged
  or reconfigured (Wayland `wl_output` / xdg-output, X11 `RandR`) and
  windows open, close, retitle or refocus. Rust sugar
  `ScreenCaptureClientExt::source_watch` keeps the current list
  (`SourceWatch`). Android and iOS answer `NoBackendCompiled`.
- Screen capture audio-only sessions: `open_audio` (sink-taking,
  same-process only) with the rate, channels and format asked per open,
  its own handle (`AudioCaptureSession`, `AudioSessionTag`) and
  `update_audio` (`Pause` / `Resume` / `Mute` / `Unmute`),
  `close_audio`, `audio_events` (`AudioEvent`). Chunks keep the
  sample-count UNIX-epoch `wall_us`. `CapabilityReport.audio`
  (`AudioReport`) says whether audio capture runs here. Rust sugar
  `open_audio_session` / `AudioSessionHandle`. Android and iOS answer
  `NoBackendCompiled`.
- Screen capture on Apple platforms, not yet run on hardware (out of
  `Auto` until then): `macos-sck` (Rust, objc2 ScreenCaptureKit; displays,
  windows and applications, `IOSurface` / `CVPixelBuffer` / locked-memory
  frames without a copy as `IoSurfaceFrame`, damage and content rect
  from frame info, the content-sharing picker and `SCScreenshotManager` on
  14+, system / application audio on 13+, Screen Recording grant through
  `access` / `request_access` with `RequiresRestart`), and the iOS /
  iPadOS Swift backend (ScreenCaptureKit 27 through the system picker,
  ReplayKit in-app before; retained `CVPixelBuffer` frames, previews into
  an `AVSampleBufferDisplayLayer`, app audio). Desktop backends can now
  report standing grants, a picker beside their listing, and receive
  `exclude` / `exclude_own_process`. `check-plugin-native.sh` type-checks
  iOS natives against stub Apple media frameworks.
- `istmo-media` crate: message types that mean the same in several media
  plugins (for now `AccessStatus`, used by camera and screen capture).
  Each shared type is generated once per app (Kotlin package
  `dev.istmo.media`, Swift `Plugins/IstmoMedia/Generated/IstmoMediaTypes.swift`)
  however many plugins use it. A shared crate calls
  `istmo_build::emit_shared_types` from its build script; plugins that
  disagree on a shared type's shape fail the app build.
- `NativeBuffer::into_dmabuf`: moves the `Arc<DmaBuf>` out together with
  the `BufferLease` that holds the release hooks.
- Native frame sinks (`istmo_core::native_frame`): `FrameSink` /
  `FrameSender` / `NativeBuffer` move buffers (DMA-BUF,
  `AHardwareBuffer`, `CVPixelBuffer` / `IOSurface` / `CMSampleBuffer`,
  CPU memory) from a producer to a consumer without encoding or copying.
  `FrameSink` is also a `futures_core::Stream`; `end_reason()` tells why
  a sink ended; `FrameSender::close_with(error)`.
- `HostCtx` host-method argument: the call's origin and runtime
  (`ctx.frame_sender(id)`).
- `#[istmo::blocking]` method attribute, `#[plugin(shortcut = false)]`,
  `#[plugin(native = false)]`, `runtime!(hosts: [#[wire_only] T => …])`,
  `Runtime::register_host_wire_only`, `RuntimeInit::host_wire_only`.
- Generated clients: `is_local()`. `IstmoError::domain_error::<E>()`
  decodes a plugin's domain error.
- Kotlin `IstmoFrameSender` / Swift `IstmoFrameSender` with
  `IstmoSubmitStatus.shouldStop`; Kotlin `IstmoRuntime.registerObject` /
  Swift `IstmoRuntime.registerObject(_:)` hand app objects (a preview
  surface) to plugins as `NativeHandleId`s.
- Native entry version check (`nativeAbiVersion` / `istmo_abi_version`):
  the Kotlin and Swift runtimes refuse a mismatched Rust library at start.
- Direct paths between Rust and the platform:
  `Dispatch::method_mode`; `Runtime::serve_peer_call` (an inline host's
  answer comes back from the call itself), `serve_peer_stream` +
  `grant_stream_credit` (credit-based peer streams);
  `DirectPeer` / `DirectOutcome` + `Runtime::install_direct_peer`,
  `outbound_delivered`, `track_outbound_deliveries` (Rust → Kotlin calls
  and stream items on the caller's thread); `DeliveryScope` (a thread
  that must never block on the outbound channel).
- JNI `nativeCall`, `nativeSubmitStream`, `nativeStreamCredit`; Kotlin
  callbacks `onCallDirect` and `onEvents`; C `istmo_ios_call` +
  `IstmoIosReply` + `istmo_ios_free_reply`. `nativeSubmitEvent` and
  `nativeSubmitStreamEnd` return `false` for an item or end that a
  thread that must not block could not deliver (Kotlin resubmits it
  from `Dispatchers.IO`).
- `istmo_core::spin::SpinWait` (bounded adaptive spinning before a park,
  `spin::set_enabled` for A/B); `native_frame::BytePool` (recycled CPU
  frame buffers); Kotlin `IstmoBytesOut`.
- `istmo.toml` `android_start_in_place = false`: the generated registry
  registers that plugin's backend with `startInPlace = false`.
- `Runtime::outbound_spill()` (`SpillStats`: frames queued behind a full
  outbound channel), `BlockingThreads::now()` (blocking workers alive
  and their peak; a warning past 256), `DeliveryScope::may_block()`,
  `Runtime::offer_peer_event`, `Runtime::offer_peer_stream_end`.
- Screen capture Windows backends (default features, inert elsewhere),
  not yet in `Auto` (named with `Fixed` / `Ordered` until their
  checklist passes on a real Windows session):
  - `windows-wgc`: Windows.Graphics.Capture, monitors and windows
    (Windows 10 1903+). Zero-copy frame-pool textures, shareable
    NT-handle copies for another device (`GpuPreference::Same` +
    `CopyStage::CrossDevice`), CPU readback, FP16 for HDR, dirty
    regions and `MinUpdateInterval` where the OS has them, cursor on /
    off, borderless capture behind `CapturePolicy::allow_borderless`.
  - `windows-dxgi`: Desktop Duplication of monitors
    (`CopyStage::DxgiMandatory` into an NT-handle pool), dirty / move
    rectangles, pointer metadata, scan-out rotation in
    `FrameMeta::orientation`, `protected_content`, `ACCESS_LOST`
    re-creation and `Paused(SecureDesktop)`.
  - `windows-gdi`: `BitBlt` / `PrintWindow` into pooled DIB sections.
  - `windows-audio`: WASAPI loopback of the default render endpoint,
    and process loopback (`ExcludeSelf`, `Application`) on build
    20348+, alone or with video, on the shared sample-count clock.
  - Monitor and window listing (EDID make / model, connector, refresh,
    executable as `app_id`), `watch_sources` (`WM_DISPLAYCHANGE` +
    WinEvent hooks), `Focused` / `UnderCursor`, and
    `access` / `request_access(BorderlessCapture)`.
  - `D3d11Frame`: the backing of `BufferMemory::D3d11Texture` frames
    (texture, device, adapter LUID, optional NT handle).
  - `examples/win_probe.rs`: the per-backend checklist on a Windows
    desktop, with a PASS / FAIL report.
- `CopyStage::GpuReadback`: a GPU texture read back into CPU memory.
  `FormatTier::cpu_rgb()` (and `FormatRequest::cpu()`, `cpu_frames()`,
  CPU screenshots) accepts it and `DxgiMandatory` next to
  `ShmTransport`.
- `istmo-file-picker`: folders. `pick_folder` / `pick_folders` return
  `PickedFolder`s (`NativeHandle<FolderRef>`); `list_files` /
  `list_folders` hand out the direct children as ordinary `PickedFile`s
  and more folders; `bookmark_folder` / `restore_folder` /
  `forget_folder` keep a folder across restarts. Android uses
  `ACTION_OPEN_DOCUMENT_TREE` and `DocumentsContract` under the tree
  grant (kept persisted for bookmarked folders), iOS
  `UIDocumentPickerViewController` for `UTType.folder` with the folder's
  security scope shared by its children and bookmark data, desktop
  `rfd` (`FOS_PICKFOLDERS`, `NSOpenPanel` directories, portal
  `directory: true`). `OwnedPickedFolder::list_files` / `list_folders` /
  `bookmark` and `FolderBookmark::restore` return `FilePickerError`.
- `istmo-file-picker`: change picked folders. `create_file`,
  `create_folder`, `rename`, `move_to`, `copy_file`, `copy_folder` and
  `delete` on every backend (also as methods on `OwnedPickedFolder` /
  `OwnedPickedFile`, plus `path()` on both); a taken name becomes
  `name (1).ext` instead of being replaced, and a renamed or moved
  entry's handle follows it. Android goes through `DocumentsContract`
  after checking the document's `FLAG_SUPPORTS_*` /
  `FLAG_DIR_SUPPORTS_CREATE` (copy and move: API 24, one provider), iOS
  through `FileManager` inside `NSFileCoordinator` writes, desktop
  through `std::fs`. New `FilePickerError::InvalidName`; custom
  `FilePicker` impls must implement the new methods.

### Fixed

- `istmo-dnd` (Linux): files dragged out of a Flatpak reach the target. The
  connection that offered them closed at once, and the document portal
  drops the transfers of a connection that closes.
- `istmo-vpn` (Linux): the system resolver is configured when
  `/etc/resolv.conf` is a mount point, as container engines make it: the
  file is rewritten in place where a rename fails with `EBUSY`.
- `istmo-vpn` (Linux): forwarding is set up where `/proc/sys` is read-only
  (containers) when IPv4 and IPv6 forwarding are on already: `accept_ra` is
  only changed when the plugin itself turns IPv6 forwarding on.
- Gradle plugin, AGP before 8.3: the combined plugin manifest merges
  components two plugin directories declare under one name (as the
  manifest merger does across files) instead of declaring them twice.

- `istmo-vpn` (Android): `device_security` reads the keyguard and device
  policy services by name, so it no longer fails on Android 5 (API 21 /
  22), where `getSystemService(Class)` does not exist.

- `istmo-vpn` (Android): `device_security` reads the keyguard and device
  policy services by name, so it no longer fails on Android 5 (API 21 /
  22), where `getSystemService(Class)` does not exist.

- `istmo-vpn` (Android): `device_security` reads the keyguard and device
  policy services by name, so it no longer fails on Android 5 (API 21 /
  22), where `getSystemService(Class)` does not exist.

- `istmo-vpn` (Android): `device_security` reads the keyguard and device
  policy services by name, so it no longer fails on Android 5 (API 21 /
  22), where `getSystemService(Class)` does not exist.

- `istmo-vpn` (Android): `device_security` reads the keyguard and device
  policy services by name, so it no longer fails on Android 5 (API 21 /
  22), where `getSystemService(Class)` does not exist.

- `istmo-vpn` rustdoc without the `tokio` feature: the `TunDevice` docs
  linked `TokioTunDevice`, which only exists with it.

- `istmo-build`: `istmo-plugins.yml` no longer depends on the machine.
  Plugin `native/ios/` directories (and extension sources from them)
  were named by a path from the app's iOS directory into the Cargo
  registry, a git checkout or a sibling path dependency, which changed
  with the Cargo home and the checkout's depth and broke Xcode builds
  from another clone, worktree or CI runner. They are now copied to
  `ios/.istmo/plugins/<group>/` (regenerated, already ignored by git,
  rewritten only when a file changes, stale copies removed) and the
  fragment names the copies. Regenerate with a cargo build and commit
  the new fragment.

- `istmo-build`: the Windows install script writes `env` as the service
  key's `Environment` `REG_MULTI_SZ` value, which the Service Control
  Manager reads, instead of an `Environment` subkey it ignores.

- `istmo-dnd`: a `DndPublisher` dropped while Wayland windows are still
  attached no longer crashes the app on exit. Those windows are
  abandoned without touching their display, which the app has usually
  closed by then (winit closes it with the event loop); detaching a
  window on unregister still releases it cleanly.

### Changed (breaking)

- `istmo.system_services` is gone; its calls are part of
  `istmo.service_control`. `SystemServicesClient::{status, start, stop}`
  → `ServiceControlClient::{status, start, stop}`, `SystemServiceStatus` /
  `SystemServiceState` → `ServiceStatus` / `ServiceState`,
  `SystemServiceError` → `ServiceControlError` (new variants
  `InvalidName`, `NotInstalled`, `AccessDenied`, `Unsupported`),
  `DesktopSystemServices` → `DesktopServiceControl` (registered
  automatically), `UnavailableSystemServices` →
  `UnavailableServiceControl`. Native `istmo.service_control` backends
  implement `status`, `start` and `stop`.

- `istmo-build`: `DesktopServiceContract` is `#[non_exhaustive]`; build
  it with `DesktopServiceContract::new` and set fields.

- `istmo-build`: `ios_project::FragmentInputs::plugin_dirs` takes the
  `StagedNativeDir`s `IosProject::stage_native_dirs` returns instead of
  `(name, dir)` pairs.

- The `istmo:plugins` blocks of `Info.plist` and the entitlements are
  emptied once no plugin fragment or app key is left; they used to keep
  the last merged keys.
- **The built-in `istmo.notifications` contract is gone** from
  `istmo-plugins` (`NotificationsClient`, `NotificationRequest`, ...)
  and `istmo-plugins-schema` (`notifications()`); `istmo-notifications`
  takes the same plugin id. Apps passing
  `istmo_plugins_schema::notifications()` to `extra_contracts` drop it;
  the plugin crate hands its contract over itself.
- **iOS apps refer to plugin types as `<Plugin>.<Type>`.** Each plugin's
  generated Swift message types are nested in a `public enum <Plugin>`
  namespace (`Camera.SessionConfig`, `ScreenCapture.SessionConfig`,
  `Biometric.Availability`), types shared through `istmo-media` in
  `IstmoMedia` (`IstmoMedia.AccessStatus`), so plugins declaring the same
  type name can share one app. Generated codecs, clients, dispatchers and
  backend protocols use the qualified names; hand-written backends must
  too. Kotlin and the wire format are unchanged. Two namespaces, or a
  namespace and a generated symbol (`<T>Client`, `<T>Backend`, a runtime
  type), with the same name, and a message type that would shadow a name
  inside its namespace (`Data`, `Error`, `IstmoMedia`), fail the build
  (`istmo_build::check_swift_namespaces`). `TypeRef::to_swift` is
  removed; `generate_swift` names its protocols `<T>Interface` /
  `<T>InterfaceFactory`.
- **The typed in-process shortcut is installed by every host
  registration** (`runtime!(hosts: …)`, `RuntimeInit::host`,
  `Runtime::register_host`) for stateless plugins: a client in the same
  process polls the host's futures on its own task instead of a
  dispatcher thread. Methods that block or need a particular executor
  must be marked `#[istmo::blocking]`. `<Trait>Host::register` is gone.
- `#[plugin]` rejects argument and return types Kotlin and Swift cannot
  map, at the offending type (opt out with `native = false`).
- `TypedStream::into_inner` became `into_wire() -> Option<StreamHandle>`;
  a `TypedStream` whose item is `!Send` is `!Send` (local streams hold
  the producer's receiver).
- `Dispatch` gained `dispatch_from` (origin-aware) and `typed_shortcut`,
  both with defaults; `DispatchError::OriginRefused`.
- `IstmoError::FrameSinkTypeMismatch` names both metadata types;
  `IstmoError::FrameSinkNotShareable`.
- Generated Swift message types conform to `Sendable`; generated
  Kotlin / Swift clients have no methods taking frame sinks.
- The contract handover (`ISTMO_CONTRACTS`) starts with a format byte
  (`CONTRACTS_FORMAT`); a contract that does not decode fails the build.
  The format is now 3 (contracts carry the shared types they use): a
  format 2 handover is refused, so every plugin crate of an app must be
  built with the same `istmo-build` version.
- **Camera `AccessStatus` moved to `istmo-media`** and grew three states:
  - Rust: `istmo_camera::AccessStatus` is a re-export of
    `istmo_media::AccessStatus`, now `#[non_exhaustive]`, with
    `RequiresRestart`, `PerSession` and `NotApplicable` added. A `match`
    on it needs a wildcard arm.
  - Wire values 0..3 (`Granted`, `Denied`, `NotDetermined`, `Restricted`)
    are unchanged; the new states are 4..6.
  - Kotlin: `dev.istmo.camera.AccessStatus` is now
    `dev.istmo.media.AccessStatus` (update the imports), a `sealed class`
    (see `#[non_exhaustive]` below); an exhaustive `when` gains three
    branches and `is AccessStatus.Unknown`.
  - Swift: the type is `IstmoMedia.AccessStatus`, generated in
    `Plugins/IstmoMedia/Generated/IstmoMediaTypes.swift`, without a raw
    value; an exhaustive `switch` gains three cases and `.unknown`.
  - An app generated against an older `istmo-media` decodes a state added
    later as `Unknown` / `.unknown` instead of failing.
- **`#[non_exhaustive]` message enums keep variants they do not know.**
  Generated Kotlin and Swift give such an enum one more variant, Kotlin
  `Unknown(discriminant: Int, payload: ByteArray)` and Swift
  `.unknown(discriminant: UInt32, payload: Data)`, which an unknown
  discriminant decodes into (instead of a `DecodeException` /
  `DecodeError.invalidTag`) and which writes back the same bytes. The
  payload is the rest of the message, so a value read after it fails to
  decode: this helps where the enum is the last value of its message (a
  return value, an error, a stream item, a last field). Such an enum is a
  Kotlin `sealed class` (unit variants are `object`s; no `entries`,
  `ordinal` or `valueOf`) and a Swift enum without raw values (no
  `rawValue`; unit-only ones stay `Hashable`) even when every variant is a
  unit. Affects `AccessStatus`, `BarcodeFormat` and `CaptureError`: an
  exhaustive `when` / `switch` on them needs the new branch. Generated
  Rust types carry `#[non_exhaustive]` too. `EnumDef` gained
  `non_exhaustive`; a `#[non_exhaustive]` enum with a variant named
  `Unknown`, or carrying a type named `Unknown`, fails the build
  (`ContractError::ReservedUnknown`).
- `NativeBuffer::downcast_ref::<Arc<DmaBuf>>()` now returns `None`: a
  DMA-BUF backing is only borrowed (`dmabuf()`) or moved out with its
  lease (`into_dmabuf()`), so its fds cannot outlive the release hooks.
- **No thread per hosted call.** `DispatchMode::OnCallerExecutor` is
  removed (it was never implemented; `DispatchMode` is not
  `#[non_exhaustive]`, so a `match` on it breaks). `Inline` work starts
  on the thread that delivered it (the Rust caller, the Kotlin / Swift
  caller, the bridge reader) and continues on a few persistent async
  workers after its first wait; `Isolated` work runs on persistent
  blocking workers, an idle one or a new one (no cap, no queueing),
  `available_parallelism` of them kept, the others exiting after 30 s
  idle.
- **Generated hosts are `Inline`** on every path, stateful plugins
  (`init = …`) and calls from Kotlin, Swift and other processes
  included: a host method that blocks must be `#[istmo::blocking]` (the
  in-tree plugins are marked). A stateful plugin's in-process call runs
  its body inside `Runtime::call` on the caller's thread until it first
  waits. `register_host_wire_only` / `#[wire_only]` run every call of
  that host on a blocking worker; `#[plugin(shortcut = false)]` alone
  only removes the shortcut.
- **Notifications follow `method_mode`** (inline for generated hosts)
  instead of always getting a thread of their own.
- The desktop data-store serves reads inline (they never wait for a
  write); writes stay `#[istmo::blocking]`.
- A thread the outbound channel may depend on (a transport pump, a
  process bridge's reader, frame-sink ingress, a synchronous send on an
  async worker) never blocks on a full outbound channel: its frames
  queue behind the channel in order and a drain thread moves them on;
  cancels and releases queue the same way instead of being dropped.
  Other threads, callers polling an inline host included, keep the
  backpressure. `Runtime::outbound_spill()` counts the queue.
- `NATIVE_ABI_VERSION` 1 → 2 (`PROTOCOL_VERSION` stays 4): new JNI and C
  entries above; the Kotlin and Swift runtimes must match.
- **Android:** a unary call Rust makes reaches Kotlin on the Rust
  caller's thread (`onCallDirect`) while nothing queued before it is on
  its way, and the backend starts there with `CoroutineStart.UNDISPATCHED`
  (it must not block before its first suspension; opt out with
  `registerHandler(id, handler, startInPlace = false)` or
  `android_start_in_place = false`). Calls, streams, notifications and
  instance creation the pump delivers start on `Dispatchers.Default`. A
  `CancellationException` that is not the call's own cancellation (an
  uncaught `withTimeout`) answers Rust with an error instead of leaving
  the call pending, and ends a stream with an error. `IstmoRuntime.call` throws `CancellationException`
  for a cancelled caller even when the host answered in place, and takes
  `(payload, payloadLen)` (`@JvmOverloads`).
- **Android streams:** `IstmoRuntime.stream` opens a credit-based stream
  (`bufferCapacity` is the credit window): a Rust producer that runs
  ahead waits instead of overflowing the Kotlin buffer
  (`StreamOverflowException` only on a credit overrun). Consecutive
  items cross in one `onEvents` call.
- An answer to a peer call comes back from the call itself only while no
  frame queued before it (a notification the host sent first) is on its
  way; the iOS pump now reports deliveries too.
- **iOS:** `IstmoRuntime.call` calls `istmo_ios_call` from the caller's
  task, off the runtime's serial queue, and `stream` submits on the
  caller's thread too (so streams and calls reach Rust in the order they
  were made); `istmo_ios_call` answers `ERR` (with an encoded message)
  for a call it could not submit, so the continuation always resumes.
- `FilePicker` gained the folder methods (`pick_folder`, `pick_folders`,
  `list_files`, `list_folders`, `bookmark_folder`, `restore_folder`,
  `forget_folder`); custom backends implement them.

### Release notes

- `istmo-core` dev-depends on `istmo-macros` (its stream benchmark
  declares a plugin): publish `istmo-macros` before `istmo-core`.
