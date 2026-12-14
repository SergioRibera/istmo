# Packet tunnel extension (iOS)

On iOS the tunnel cannot run in the app: the system starts a **packet
tunnel provider**, a Network Extension target with its own process, its
own Rust static library and its own istmo runtime. `istmo-build`
generates that target; this page is what the app supplies.

| Process | Rust | Native side |
|---|---|---|
| App | `istmo::runtime!(plugins: [VpnClient])` | `VpnBackendImpl` (`NETunnelProviderManager`) |
| Extension | `istmo::runtime!(plugins: [TunnelClient], hosts: [TunnelHandler => …])` | `IstmoPacketTunnelProvider`, `TunnelBackendImpl` |

## 1. The extension's Rust crate

A separate crate built as `staticlib` for the extension only:

```toml
[package]
name = "myapp-tunnel"

[lib]
crate-type = ["staticlib"]

[dependencies]
istmo = { version = "…", default-features = false }
istmo-vpn = "…"
```

```rust
istmo::runtime!(
    plugins: [istmo_vpn::TunnelClient],
    hosts: [istmo_vpn::TunnelHandler => MyTunnel::default()],
);
```

No `#[istmo::mobile_app]`: the extension has no UI loop. The runtime
starts when the system calls `startTunnel`, and `TunnelHandler::start`
is the entry point. Keep the extension small: iOS kills packet tunnel
providers above roughly 50 MB of memory.

## 2. The app's `istmo.toml`

```toml
[[app.ios_extension]]
point = "packet-tunnel"
crate = "../tunnel"                    # the crate above, relative to the app crate
# name = "MyAppPacketTunnel"           # xcodegen target; default `<app dir>PacketTunnel`
# bundle_id_suffix = "tunnel"          # `<app id>.tunnel`, VpnProfile's default
# app_groups = ["group.com.example.myapp"]
# principal_class = "MyProvider"       # a subclass of IstmoPacketTunnelProvider in `sources`
# sources = ["ios/Tunnel"]             # more Swift, relative to the app crate
```

The app's `build.rs` then writes, next to `istmo-plugins.yml`:

* a target `<name>` of type `app-extension` in `istmo-plugins.yml`, with
  the plugin's extension sources (`IstmoPacketTunnelProvider`,
  `TunnelBackendImpl`, the handler bridge, the `packetFlow` pump and the
  provider messages), the generated `Plugins/Tunnel/Generated` Swift, the
  `IstmoRuntime` package product and `NetworkExtension.framework`;
* its `Info.plist` (`NSExtensionPointIdentifier` =
  `com.apple.networkextension.packet-tunnel`, principal class
  `$(PRODUCT_MODULE_NAME).IstmoPacketTunnelProvider`) and entitlements
  (`packet-tunnel-provider`, the App Groups) in
  `ios/.istmo/extensions/<name>/`;
* a pre-build phase running the app's `build-rust.sh` with
  `ISTMO_RUST_PACKAGE` / `ISTMO_RUST_LIB` / `ISTMO_RUST_MANIFEST` for the
  extension crate, and the matching `LIBRARY_SEARCH_PATHS` /
  `OTHER_LDFLAGS`; versions and deployment target follow the app;
* the app target's dependency on the extension (embedded), and the App
  Groups in the app's entitlements.

The app's `project.yml` must declare the runtime package under the name
`IstmoRuntime` (as every istmo app does) and include
`istmo-plugins.yml`. The `tunnel` feature's `App.entitlements.fragment` already
adds the Network Extension entitlement to the app.

Both bundle ids need the **Network Extensions** capability with *Packet
Tunnel* in the Apple developer portal (and the App Groups if used).

A hand-made Xcode project can point its extension target at the same
generated `Info.plist` and entitlements, compile the sources listed in
`plugins/vpn/istmo.toml` (`[[ios_extension]]`) plus the `Tunnel`
generated directory, and run `build-rust.sh` with the three variables.

## How the tunnel reaches Rust

* The app calls `VpnClient::start(options)`; the bytes travel in
  `startVPNTunnel(options:)` under `istmo.vpn.options` and reach
  `TunnelHandler::start(StartTrigger::App, options)` in the extension.
  On-demand starts and the Settings toggle arrive as
  `StartTrigger::OnDemand` with no bytes; the handler reads
  `TunnelClient::provider_configuration()` (the profile's
  `provider_configuration`, stored in `providerConfiguration`).
* `TunnelClient::open(config)` calls `setTunnelNetworkSettings` and then
  looks for the provider's `utun` socket (a `com.apple.net.utun_control`
  kernel control among the process's descriptors). Found: the
  `TunDevice` borrows it, packets carry a 4-byte address family prefix
  (`Framing::AfPrefixed`). Not found (the descriptor is not public API):
  Rust creates a datagram socket pair and hands one end to
  `IstmoPacketFlowPump`, which moves packets between it and
  `packetFlow`; the device owns the other end, bare IP packets
  (`Framing::RawIp`). `open_with(config, PacketPath::…)` picks either
  explicitly.
* Sockets the extension opens never enter its own tunnel, so
  `TunnelClient::protect_socket` is a no-op here;
  `bind_socket_to_underlay` pins a socket to the current physical
  interface.
* `TunnelClient::underlay()` follows the physical interfaces
  (`NWPathMonitor` without `.other`); call `open` again to apply new
  settings, `set_reasserting(true)` while reconnecting.
* Sleep and wake reach `TunnelHandler::lifecycle`; iOS waits for the
  sleep call to return.
* `VpnClient::send_message` → `handleAppMessage` →
  `TunnelHandler::app_message`, answer back. `TunnelClient::send_to_app`
  → `VpnClient::tunnel_messages`: the app keeps one provider message
  pending, which the extension answers when it has something to say
  (or empty after 20 s, and the app asks again).
