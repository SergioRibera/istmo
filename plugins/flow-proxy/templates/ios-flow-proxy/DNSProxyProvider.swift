import IstmoRuntime

/// Principal class of the dns-proxy extension (`NSExtensionPrincipalClass`
/// in `DNSProxy-Info.plist`). Everything happens in `IstmoDNSProxyProvider` and in the
/// Rust `FlowHandler` of the extension's static library.
final class DNSProxyProvider: IstmoDNSProxyProvider {}
