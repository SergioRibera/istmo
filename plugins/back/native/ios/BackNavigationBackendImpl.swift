import Foundation
import IstmoRuntime

/// Reference backend for `istmo.back` on iOS, which has no system back:
/// navigation controllers draw their own swipe-to-go-back, and a Rust UI
/// draws its own. `capabilities` reports none, `set_enabled` and
/// `default_back` are accepted, and the event stream ends at once, so
/// code shared with Android needs no platform check.
public final class BackNavigationBackendImpl: BackNavigationBackend {
    public init() {}

    public func capabilities() async throws -> BackNavigation.BackCapabilities {
        BackNavigation.BackCapabilities(systemBack: false, predictive: false)
    }

    public func set_enabled(enabled: Bool) async throws {}

    public func events() -> AsyncThrowingStream<BackNavigation.BackEvent, Error> {
        AsyncThrowingStream { $0.finish() }
    }

    public func default_back() async throws {}
}
