import IstmoRuntime

/// Principal class of the packet tunnel extension (`NSExtensionPrincipalClass`
/// in `Info.plist`). Everything happens in `IstmoPacketTunnelProvider` and
/// in the Rust `TunnelHandler` of the extension's static library.
final class PacketTunnelProvider: IstmoPacketTunnelProvider {}
