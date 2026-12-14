import IstmoRuntime

/// Principal class of the app-proxy extension (`NSExtensionPrincipalClass`
/// in `AppProxy-Info.plist`). Everything happens in `IstmoAppProxyProvider` and in the
/// Rust `FlowHandler` of the extension's static library.
final class AppProxyProvider: IstmoAppProxyProvider {}
