# istmo-vpn

Mobile VPN and network extension points for
[istmo](https://github.com/SergioRibera/istmo), one cargo feature per OS
capability. An app gets only the native pieces of the features it enables:
entitlement values, `AndroidManifest.xml` services, permissions, Kotlin /
Swift sources and generated iOS extension targets.

| Feature | Rust | iOS | Android | Native pieces |
|---|---|---|---|---|
| `tunnel` (default) | crate root | `NEPacketTunnelProvider` | `VpnService` | `packet-tunnel-provider`, `IstmoVpnService`, packet tunnel extension |
| `tunnel-process` | crate root | — | `IstmoVpnService` in its own process | `android:process=":tunnel"` on `IstmoVpnService` |
| `system-vpn` | `system_vpn` | `NEVPNManager` (IKEv2, IKEv1) | `VpnManager` + `Ikev2VpnProfile` (11+) | Personal VPN `allow-vpn`, `IstmoVpnManagerEventService` |
| `relay` | `relay` | `NERelayManager` (17+) | — | `relay` |
| `dns-settings` | `dns_settings` | `NEDNSSettingsManager` (14+) | Private DNS state (9+) | `dns-settings`, `ACCESS_NETWORK_STATE` |
| `app-proxy` | `flow_proxy` | `NEAppProxyProvider` | — | `app-proxy-provider`, app proxy extension |
| `dns-proxy` | `flow_proxy` | `NEDNSProxyProvider` | — | `dns-proxy`, DNS proxy extension |
| none (always on Linux, macOS, Windows) | `desktop` | — | — | none; tunnel device, addresses and routes, system DNS ([below](#desktop-no-feature)) |

```toml
[dependencies]
# The packet tunnel only (the default).
istmo-vpn = "0.1.1-alpha.14"
# Only system-wide encrypted DNS: no VpnService, no packet tunnel entitlement.
istmo-vpn = { version = "0.1.1-alpha.14", default-features = false, features = ["dns-settings"] }
```

`app-proxy` and `dns-proxy` both turn on `flow-proxy`, the contracts and
flow bridge they share. `OnDemand` rules (connect, disconnect, ignore,
evaluate connection) and `StopReason` are shared by the features that use
them.

How the selection reaches the app: the plugin's `istmo.toml` marks each
entry with `features = [...]` and keeps each feature's native files in
`native/features/<feature>/`; its build script hands over only what the
enabled cargo features select (`istmo_build::features`). Nothing to set in
the app beyond the features of this dependency.

## Packet tunnel (`tunnel`)

| Contract | Rust | Process | Android | iOS |
|---|---|---|---|---|
| `istmo.vpn` | `VpnClient` | app | `VpnService.prepare`, `IstmoVpnService` | `NETunnelProviderManager` |
| `istmo.vpn.tunnel` | `TunnelClient` | tunnel | `VpnService.Builder`, `protect` | `setTunnelNetworkSettings`, `utun` / `packetFlow` |
| `istmo.vpn.handler` | `TunnelHandler` (you implement) | tunnel | called by `IstmoVpnService` | called by `IstmoPacketTunnelProvider` |

The tunnel process is the packet tunnel extension on iOS, which
`istmo-build` generates
([`templates/ios-packet-tunnel`](templates/ios-packet-tunnel/README.md)).
On Android it is the app process, or with `tunnel-process` a process of
its own (`:tunnel`) that loads the app's Rust library headless, as the
extension does on iOS. Either way `istmo.vpn` reaches the service through
a binder link, so the Rust API is the same; see
[the Android notes](#platform-notes) for when to pick which.
For apps whose data plane is Rust (a mesh or exit-node VPN over UDP).

### Usage

```rust
use istmo_vpn::{
    Consent, DnsConfig, IpNet, LifecycleEvent, StartTrigger, StopReason, TunDevice,
    TunnelClient, TunnelConfig, TunnelError, TunnelHandler, VpnClient, VpnProfile,
};

// App process.
let vpn = VpnClient::acquire()?;
let profile = VpnProfile::new("Acme mesh", "coord.acme.example")
    .provider_configuration(saved_session.clone());
if vpn.prepare(profile).await? == Consent::Granted {
    vpn.start(session_token.to_vec()).await?;
}

// Tunnel process.
#[derive(Default)]
struct MyTunnel { device: std::sync::Mutex<Option<TunDevice>> }

impl TunnelHandler for MyTunnel {
    async fn start(&self, trigger: StartTrigger, options: Vec<u8>) -> Result<(), TunnelError> {
        let tunnel = TunnelClient::acquire().map_err(TunnelError::from)?;
        // Always-on / on-demand starts carry no options: read the profile's.
        let session = match trigger {
            StartTrigger::App => options,
            _ => tunnel.provider_configuration().await?,
        };
        let config = TunnelConfig::builder("acme")
            .address("100.64.0.7/32".parse()?)
            .route("100.64.0.0/10".parse()?)
            .route(IpNet::default_v4()) // exit node
            .dns(DnsConfig::new(["100.100.100.100".parse()?]).match_domains(["acme.internal"]))
            .build()?;
        let device = tunnel.open(config).await.map_err(|e| TunnelError::Failed(e.to_string()))?;
        let underlay = std::net::UdpSocket::bind("0.0.0.0:0")?;
        tunnel.protect_socket(std::os::fd::AsFd::as_fd(&underlay)).await?;
        // hand `device` (device.framing()) and `underlay` to the data plane
        *self.device.lock().unwrap() = Some(device);
        Ok(())
    }

    async fn stop(&self, _reason: StopReason) {
        self.device.lock().unwrap().take();
    }

    async fn lifecycle(&self, _event: LifecycleEvent) {}

    async fn app_message(&self, message: Vec<u8>) -> Result<Vec<u8>, TunnelError> {
        Ok(message)
    }
}

istmo::runtime!(
    plugins: [istmo_vpn::VpnClient, istmo_vpn::TunnelClient],
    hosts: [istmo_vpn::TunnelHandler => MyTunnel::default()],
);
```

(Error conversions are abbreviated; `?` on parse / IO errors needs a
`From` into your error type.)

### Protecting sockets from a socket hook

`protect_socket` is async; a transport's socket hook
(`Fn(&Socket) -> io::Result<()>`, run whenever it creates or rebinds a
socket) cannot await. `TunnelClient::protect_handle()` returns a
`ProtectHandle` (`Copy`, `Send`, `Sync`) whose `protect(&socket)` is
synchronous:

- Android: `IstmoVpnProtector.protect(fd)` → `VpnService.protect(fd)`
  through JNI on the calling thread, never through the istmo runtime (no
  pump hop, no executor, no deadlock against a call in flight). A thread
  the JVM does not know is attached on its first call and detached when
  it exits. The service binds the JNI entry point before it calls
  `TunnelHandler::start`; before that `protect_handle` answers
  `ProtectError::NotBound`. A handle kept across a service restart
  protects through the new service (`NotRunning` while none runs).
- iOS (and macOS / tvOS providers): succeeds without doing anything; the
  provider's own sockets never enter its tunnel.
- Elsewhere: `ProtectError::Unsupported` (desktop services use
  `desktop::SocketBypass`).

`ProtectError` converts into `io::Error`, so the hook is one line:

```rust
let protect = tunnel.protect_handle()?;
let hook = move |socket: &socket2::Socket| -> std::io::Result<()> { Ok(protect.protect(socket)?) };
```

### Moving packets

`TunDevice` reads and writes bare IP packets whatever its `Framing`: the
4-byte family prefix of an iOS `utun` (`Framing::AfPrefixed`) is stripped
on reads and derived from the version nibble on writes, in the same
`readv` / `writev`.

| Method | Does |
|---|---|
| `set_nonblocking(bool)` | switches the descriptor's `O_NONBLOCK` |
| `try_recv(&mut buf)` | one packet; `Ok(None)` when none is queued |
| `try_send(&packet)` | one packet; `Ok(false)` when the descriptor would block; neither IPv4 nor IPv6 → `InvalidInput` |

With the `tokio` feature, `TokioTunDevice::new(device)` makes it
non-blocking and registers it with the current runtime; `recv` and `send`
wait and take `&self`, so one `Arc<TokioTunDevice>` serves a reader task
and a writer task. Any other reactor polls the descriptor (`AsFd`) and
calls `try_recv` / `try_send`.

```rust
let device = std::sync::Arc::new(istmo_vpn::TokioTunDevice::new(device)?);
let mut packet = vec![0u8; 1500];
let len = device.recv(&mut packet).await?;
device.send(&packet[..len]).await?;
```

### What each platform does

`Unsupported` means the call fails with `VpnError::Unsupported` /
`TunnelError::Unsupported`; "ignored" means the setting is a label or a
hint the platform has no place for. `VpnClient::capabilities` answers the
same at run time, for the OS version the app runs on.

#### Tunnel settings (`TunnelConfig`)

| Setting | Android | iOS |
|---|---|---|
| addresses, routes, MTU, DNS servers, search domains | yes | yes |
| excluded routes | 13+ (`excludeRoute`) | yes |
| DNS match domains (split DNS), `match_domains_no_search` | ignored: every query uses the servers | yes |
| DNS over HTTPS / TLS (`DnsTransport`) | unsupported | 14+ |
| per-app include / exclude (`AppFilter`) | yes | unsupported (MDM `NEAppRule` only) |
| `allow_bypass` | yes | unsupported |
| `allow_family` | yes | ignored (iOS never blocks an unconfigured family) |
| `blocking` descriptor | yes | unsupported |
| `metered` | 10+ | unsupported |
| HTTP proxy, one server | 10+ (`ProxyInfo.buildDirectProxy`) | yes |
| HTTP proxy, separate HTTP / HTTPS servers, credentials, match domains, simple host names | unsupported | yes |
| PAC proxy (URL or script) | unsupported (not over a VPN) | yes |
| `remote_address` | ignored | `tunnelRemoteAddress` |
| `tunnel_overhead` | unsupported | `tunnelOverheadBytes` |
| session name | `setSession` | ignored |
| configure intent | launcher activity, or `IstmoVpnService.configureIntentFactory` | n/a |
| underlying networks | `setUnderlyingNetworks` (22+), automatic | n/a |

#### Tunnel process (`TunnelClient`, `TunnelHandler`)

| Feature | Android | iOS |
|---|---|---|
| packet path | detached `establish()` descriptor | provider `utun` descriptor, else `packetFlow` through a socket pair (`PacketPath`) |
| `protect_socket` | `VpnService.protect` | no-op (provider sockets bypass the tunnel) |
| `protect_handle` → `ProtectHandle::protect` (synchronous, for socket hooks) | `VpnService.protect` through JNI on the calling thread | no-op |
| `bind_socket_to_underlay` | 6+ `Network.bindSocket` | `IP_BOUND_IF` / `IPV6_BOUND_IF` |
| `underlay` stream (with interface name) | non-VPN networks | `NWPathMonitor` without `.other` |
| `UnderlayPath::dns_servers` (the underlay's resolvers, for a stub inside the tunnel) | `LinkProperties.dnsServers` of the reported network | always empty (`NWPath` exposes no resolvers): use split DNS `match_domains` |
| `provider_configuration` | saved by `prepare` in app storage | `providerConfiguration` |
| `always_on` (always-on, lockdown) | 10+ | unsupported |
| `set_reasserting` | no-op | `reasserting` |
| `stop(error)` | stops the service | `cancelTunnelWithError` |
| `send_to_app` → `VpnClient::tunnel_messages` | the service's binder link (64 queued, the oldest dropped) | long-poll provider message |
| `device_security` (`DeviceSecurity`: screen lock, storage encryption, OS version, patch level) | 6+ `KeyguardManager.isDeviceSecure`, `DevicePolicyManager.storageEncryptionStatus`, `Build.VERSION.RELEASE` / `SECURITY_PATCH` | `LAContext.canEvaluatePolicy(.deviceOwnerAuthentication)` (storage encrypted exactly when a passcode is set), `operatingSystemVersion`, no patch level |
| `process_exits` (`ProcessExit`: how the app's earlier processes ended, at most 16) | 11+ `ActivityManager.getHistoricalProcessExitReasons`; empty before | empty (iOS records none for apps) |
| `TunnelHandler::lifecycle` (sleep / wake) | never sent | `sleep` / `wake` |
| `TunnelHandler::app_message` ← `VpnClient::send_message` | the service's binder link (60 s for the answer, 16 MiB each way) | `handleAppMessage` |
| stop reasons | `onRevoke`, requested, failed, system | `NEProviderStopReason` |

#### App process (`VpnClient`)

| Feature | Android | iOS |
|---|---|---|
| consent / `prepare` | `VpnService.prepare` dialog | saving the profile (system prompt) |
| profile: name, server, bundle id | ignored | `NETunnelProviderManager` / protocol |
| profile: username, password / identity references, `disconnect_on_sleep` | ignored | yes |
| `ProfileRouting` | ignored | `includeAllNetworks` 14.0, `excludeLocalNetworks` / `enforceRoutes` 14.2, `excludeCellularServices` / `excludeAPNs` 16.4, `excludeDeviceCommunication` 17.4 |
| on-demand rules (connect, disconnect, ignore, evaluate connection; interface, SSID, DNS domain / server, probe URL) | unsupported (always-on is a system setting) | yes (Ethernet rules macOS only) |
| `state` cause, `connected_since_ms` | yes | cause 16+ (`fetchLastDisconnectError`), `connectedDate` |
| `always_on` | 10+, while the tunnel runs | unsupported |
| `open_settings` | VPN settings screen | unsupported |
| `remove_profile` | no-op | `removeFromPreferences` |
| `set_notification` (also on `TunnelClient`) | foreground service notification | accepted, ignored |
| `battery_optimization` | 6+ `isIgnoringBatteryOptimizations`, 9+ `isBackgroundRestricted` | `NotApplicable` |
| `request_battery_exemption` | 6+ system dialog (list or app page as fallback) | `NotApplicable` |

### Platform notes

**Android**

* `IstmoVpnService` is declared by the feature's manifest
  (`BIND_VPN_SERVICE`, `android.net.VpnService` action,
  `SUPPORTS_ALWAYS_ON`, `systemExempted` foreground type). When the person
  turns on always-on, the system starts it without the app: the runtime
  starts headless (`IstmoHost.startHeadless`) and the handler gets
  `StartTrigger::AlwaysOn` with no options.
* The descriptor from `establish()` is detached and owned by the
  `TunDevice`; packets are bare IP (`Framing::RawIp`). Calling `open`
  again builds a new interface; drop the old device after switching.
* Without an address, route or resolver of a family, Android blocks that
  family unless `allow_family` lets it through.
* Vendors such as Xiaomi stop background services soon after the app
  leaves the screen. Set a `ForegroundNotification` (from the app with
  `VpnClient::set_notification`, or from the tunnel with
  `TunnelClient::set_notification`) and `IstmoVpnService` runs in the
  foreground (`systemExempted` on Android 14+) while the tunnel is up:
  posted before the service's start returns, updated in place when set
  again (an equal notification is a no-op), removed when the tunnel
  stops. It is kept in the app's private storage, so always-on starts
  and restarts after the process was killed show it too. Tapping it opens
  `open_uri` in the app (else the launcher activity); `stop_action` adds
  a button that stops the tunnel (`StopReason::Requested`). Android 13+
  shows it only once `POST_NOTIFICATIONS` is granted
  (`istmo-notifications`' `request_permission`). A refused promotion
  leaves the tunnel running. `IstmoVpnService.notificationFactory`, set
  from Kotlin, still wins over it.
* Starts are sticky: when the system kills the process while the tunnel
  runs, it restarts the service and the handler gets
  `StartTrigger::AlwaysOn` with no options, as for an always-on start.
* `VpnClient` reaches `IstmoVpnService` through a binder link (a
  `Messenger` the service hands out for its own intent action) that does
  not create the service: it connects whenever the service runs, started
  by the app or by the system, and binds again when the service stops or
  its process restarts. State, `send_message` and `tunnel_messages` go
  over it, in chunks of 128 KiB; `send_message` waits up to 5 s for the
  link of a service that runs and 60 s for the answer, and fails with
  `NotRunning` when the service is gone. The provider configuration and
  the notification are kept in files of the app (`no_backup/istmo-vpn/`),
  read anew by either process.
* `tunnel-process` runs `IstmoVpnService`, the Rust `TunnelHandler` and
  `istmo.vpn.tunnel` in a process of their own (`:tunnel`), as iOS runs
  the tunnel in its extension. The app's process can then end while the
  tunnel runs on: with winit (under `IstmoGameActivity` /
  `IstmoNativeActivity`) an activity cannot be torn down in a living
  process (winit never returns from its event loop, and `onDestroy`
  waits for it), so a foreground tunnel in the same process turns a
  swiped task or a reclaimed activity into an ANR. Those activities end
  their process before that wait when no service was started in it
  (`ExitOnDestroy`), which with `tunnel-process` is always the case. The
  tunnel's process registers the app's context-bound plugins only
  (`IstmoHost.startHeadless`): `VpnClient`, and anything else needing an
  activity, is not available to Rust code there, and state the app's
  Rust code keeps in memory is not shared; talk to the tunnel with
  `send_message` / `tunnel_messages`. Kotlin set on `IstmoVpnService`
  (`notificationFactory`, `configureIntentFactory`) must be set in the
  tunnel's process, e.g. from the `Application`.
* `battery_optimization` / `request_battery_exemption` read and ask for
  the battery exemption (`REQUEST_IGNORE_BATTERY_OPTIMIZATIONS` comes with
  the `tunnel` feature; Google Play accepts it for VPN apps). The battery,
  notification, VPN and Xiaomi autostart settings pages open through
  `istmo-opener`'s `open_settings`.

```rust,ignore
let vpn = VpnClient::from_runtime(&runtime)?;
vpn.set_notification(Some(
    ForegroundNotification::new("Estado de la VPN", "Conectado a Acme", "3 dispositivos en línea")
        .sub_text("Acme")
        .public_text("acequia está activa")
        .small_icon("ic_stat_acequia")
        .open_uri("acequia://network")
        .stop_action("Desconectar"),
))
.await?;
if vpn.battery_optimization().await? != BatteryOptimization::Unrestricted {
    vpn.request_battery_exemption().await?;
}
```

**iOS**

* The packet tunnel extension target is generated; see the extension
  README.
* `TunDevice` borrows the provider's `utun` (`Framing::AfPrefixed`) when
  it finds it. The descriptor is not public API: if a future iOS hides
  it, `open` falls back to `packetFlow` (owned socket, `Framing::RawIp`).
  `open_with(config, PacketPath::PacketFlow)` forces the public path.

## OS-run IKEv2 / IPsec (`system-vpn`)

The app hands the OS a profile (server, identities, credentials,
proposals) and the OS runs the tunnel: no packet path in the app, no
extension, no `VpnService`. Both this and the packet tunnel can live in
one app.

| | iOS | Android |
|---|---|---|
| Profile | `NEVPNManager.shared()` (personal VPN) | `VpnManager.provisionVpnProfile` (11+) |
| IKEv2 | `NEVPNProtocolIKEv2` | `Ikev2VpnProfile`: from `IkeTunnelConnectionParams` on 13+, the classic builder on 11–12 |
| IKEv1 IPsec | `NEVPNProtocolIPSec` | `Unsupported` |
| Start / stop | `startVPNTunnel` / `stopVPNTunnel` | `startProvisionedVpnProfileSession` (13+; `startProvisionedVpnProfile` on 11–12) / `stopProvisionedVpnProfile` |
| State | `NEVPNStatusDidChange` | `getProvisionedVpnProfileState` (13+), `VPN_MANAGER_EVENT` (13+); `Unknown` on 11–12 |
| Last failure | `fetchLastDisconnectError` (16+) | event categories and error codes (13+) |
| On-demand | `onDemandRules` | `Unsupported` (always-on is a system setting) |

```rust
use istmo_vpn::system_vpn::{
    Credentials, Ikev2Auth, Ikev2Config, NetworkOptions, Secret, SystemVpnClient, SystemVpnConsent,
    SystemVpnProfile,
};

let ikev2 = Ikev2Config::builder(
    "vpn.example.com",                  // server
    "vpn.example.com",                  // remote identity
    Ikev2Auth::UsernamePassword(Credentials::new("alice", Secret::text(password))),
)
.mtu(1400)
.build()?;                              // ConfigError before anything reaches the OS

let vpn = SystemVpnClient::acquire()?;
let profile = SystemVpnProfile::new("Example VPN", ikev2.into())
    .network(NetworkOptions { include_all_networks: true, ..NetworkOptions::default() });
if vpn.install(profile).await? == SystemVpnConsent::Granted {
    let session = vpn.start().await?;   // Some(key) on Android 13+
}
```

| Option | iOS | Android |
|---|---|---|
| remote identity | yes | 13+ (11–12: the server address) |
| proposals: encryption, integrity | yes | yes |
| proposals: DH group, lifetime | yes | 13+ (MODP 2048 and Curve25519; ECP groups `Unsupported`) |
| dead peer detection | yes | 13+ (off: 15+) |
| PFS, MOBIKE | yes | 13+ (child DH group, `IKE_OPTION_MOBIKE`) |
| certificate type, EAP-TLS versions, revocation (strict), redirect, internal subnet | yes (Ed25519 13+, RSA-PSS 17+) | ignored |
| `enable_fallback` | 13+ | ignored |
| post-quantum PPK | 18+ | `Unsupported` |
| `include_all_networks`, `exclude_local_networks`, `enforce_routes` | 14.0, 14.2, 14.2 | local networks 13+ |
| `exclude_cellular_services`, `exclude_apns` / `exclude_device_communication` | 16.4 / 17.4 | ignored |
| bypassable, metered, internet validation | ignored | yes (validation 13+) |

Credentials: `Secret::Value` is stored by the backend in the iOS keychain
(the profile only takes persistent references) and passed as is on
Android. `Identity::Pkcs12` works on both; `Identity::KeychainRef` is iOS
only, `Identity::AndroidKeyChain` Android only. iOS cannot take a server
root CA per profile: install it with a configuration profile.

iOS needs the *Personal VPN* capability (`allow-vpn`, added by the
feature). Android needs `FEATURE_IPSEC_TUNNELS`; the feature's manifest
declares `IstmoVpnManagerEventService` (not exported: the system starts
it with `VpnManager` events from its own uid) and no `VpnService`.

## Relays (`relay`)

`NERelayManager` (iOS 17+) routes traffic for chosen domains through
HTTP/3 or HTTP/2 MASQUE relays. No VPN, no extension. Earlier iOS answers
`Unsupported`; `last_errors` needs iOS 18. Android has no app API.

```rust
use istmo_vpn::relay::{RelayClient, RelayConfig, RelayServer};

let config = RelayConfig::builder(
    "Example relay",
    RelayServer::http3("https://relay.example.com/")
        .header("Proxy-Authorization", format!("Bearer {token}")),
)
.match_domain("internal.example.com")
.build()?;
RelayClient::acquire()?.install(config).await?;
```

## System DNS (`dns-settings`)

iOS `NEDNSSettingsManager` (14+) installs a DNS-over-HTTPS or DNS-over-TLS
resolver for the whole device; the person turns it on in Settings
(`status().enabled` is read only). Android apps cannot set Private DNS
(`WRITE_SECURE_SETTINGS` is privileged): configuration calls answer
`Unsupported`, and `private_dns()` reads whether Private DNS is active on
the default network and its strict-mode host name (9+).

```rust
use istmo_vpn::dns_settings::{DnsSettingsClient, DnsSettingsConfig, DnsSettingsTransport};

let dns = DnsSettingsClient::acquire()?;
if dns.capabilities().await?.encrypted_dns {
    let config = DnsSettingsConfig::builder(
        "Example DNS",
        DnsSettingsTransport::Https("https://dns.example.com/dns-query".into()),
    )
    .server("192.0.2.53".parse()?)
    .build()?;
    dns.install(config).await?;
} else {
    let private = dns.private_dns().await?; // Android
}
```

## Flow proxies (`app-proxy`, `dns-proxy`)

`NEAppProxyProvider` (per-app VPN) and `NEDNSProxyProvider`: every TCP and
UDP flow the system gives the provider reaches Rust as a `Flow`, a framed
`UnixStream` read and written like a socket.

| Provider | iOS | Configured by |
|---|---|---|
| App proxy | managed devices only | MDM (`com.apple.vpn.managed.applayer`); the app can only list it |
| DNS proxy | 11+ supervised; 16+ per-app on managed devices | the app (`install_dns_proxy`) or MDM |

Each provider is an app extension with its own Rust static library;
`istmo-build` generates the target from `[[app.ios_extension]] point =
"app-proxy"` / `"dns-proxy"`
([`templates/ios-flow-proxy`](templates/ios-flow-proxy/README.md)). The
pump uses the iOS 18 `Network.NWEndpoint` flow API, and the
`NWHostEndpoint` one before. A DNS proxy reads the system resolvers to
forward to with `ProxyProviderClient::system_dns`. Android has no such
providers; use the packet tunnel there.

## Packets and prefixes (every target)

Pure Rust, built on Android, iOS and desktop whatever the features, so a
packet engine in `VpnService` or the packet tunnel extension shares code
with a desktop client service:

- `packet`: IP header views (`IpHeader`, ports, fragments), incremental
  internet checksums, the virtio-net header and the GSO splitting / GRO
  coalescing of offloading Linux TUNs.
- `IpPrefix` / `PrefixError`: an address with a prefix length (parse,
  network, mask, truncate).

## Desktop (no feature)

Rust only, for the privileged client service of a mesh or exit-node VPN,
built on Linux, macOS and Windows whatever the features (never on
Android or iOS):

- `desktop::Tun`: Linux `/dev/net/tun` with virtio-net offloads and
  multi-queue, macOS `utun`, Windows Wintun (ship the signed `wintun.dll`
  next to the executable). Each queue splits into its one `TunReader` and
  `Clone`able `TunWriter`.
- `desktop::LinkSetup`: link up, addresses without DAD, routes (`/0` as two
  `/1` halves), host routes for fixed, trusted addresses through the
  physical default gateway (`Gateway::find`, `set_bypass`,
  `refresh_bypass`; never for addresses peers report); exact cleanup and
  crash recovery through a journal in the app's state directory.
- `desktop::SocketBypass`: the tunnel's own sockets leave through the
  physical network whatever their destination while an exit node holds
  the default route: `SO_MARK` plus policy routing rules and a table of
  its own on Linux (journaled), `IP_BOUND_IF` / `IPV6_BOUND_IF` on macOS,
  `IP_UNICAST_IF` / `IPV6_UNICAST_IF` on Windows; `refresh` follows the
  default gateway. Opt-in on Linux
  (`SocketBypassConfig::loosen_rp_filter`): a strict IPv4 reverse path
  filter, which drops the replies, goes loose for the bypass's lifetime,
  journaled and restored.
- `desktop::RouteGuard` (opt-in): while the tunnel holds the default route, only
  the ranges listed (the private ones, or none) may use the local
  network's routes; a hostile access point that hands out a public range
  or pushes routes over DHCP takes nothing out of the tunnel. Policy
  rules by destination on Linux (journaled); more specific routes that
  follow the host's on macOS and Windows, where single-address routes are
  not covered.
- `desktop::SystemDns`: split DNS and the default resolver through
  systemd-resolved, NetworkManager, openresolv, Debian resolvconf or
  `/etc/resolv.conf` on Linux, `/etc/resolver` and the dynamic store on
  macOS, NRPT on Windows; `enforce` re-applies what the system reverted.
- `desktop::NetworkInterfaces`: every interface (up, running, loopback,
  point-to-point, wireless, istmo's own TUNs, MTU) with its unicast
  addresses (prefix length, scope, IPv6 temporary / deprecated /
  tentative), and the endpoint candidates to offer peers on a
  multi-homed host.
- `desktop::NetworkMonitor` and `desktop::DnsWatcher`: when to call
  `SocketBypass::refresh`, `refresh_bypass` and `enforce`, and to take a
  new interface snapshot.
- `desktop::HostSecurity`: whether the system volume is encrypted, the
  firewall on and the screen locked for everyone signed in, and when the
  system was last updated; `None` where the system does not tell. Meant
  for a privileged service: without root (or an elevated token) the
  firewall and disk answers may be missing. Linux asks each session's bus
  for a locker (GNOME, KDE Plasma, Cinnamon, MATE, Xfce and shells with a
  `Lock` method) and looks for `swayidle`, `hypridle` and the like; a
  window manager that locks by hand only is unknown.
- `desktop::packet` and `desktop::IpPrefix`: re-exports of the crate's
  [`packet`](#packets-and-prefixes-every-target) module and `IpPrefix`,
  which are built on every target.

Backends follow the target and are detected at run time. Guide:
<https://sergioribera.rs/istmo/plugins/vpn-desktop/>.
