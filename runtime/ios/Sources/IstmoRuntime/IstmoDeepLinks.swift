import Foundation
#if canImport(UIKit) && !os(watchOS)
import ObjectiveC
import UIKit
#endif

/// Publishes the URLs the system asks the app to open (a custom scheme
/// declared with `[[app.url_scheme]]`, a universal link) as
/// `istmo_plugins::DeepLink`s on the `istmo.deeplinks` queue, buffered
/// until Rust subscribes.
///
/// `IstmoApp.run()` calls `install()`, which hands the application
/// delegate's URL callbacks to `publish` (see `install()`). An app with
/// its own delegate calls `publish(url:source:)` from
/// `application(_:open:options:)` instead.
public enum IstmoDeepLinks {
    /// Mirrors `istmo_plugins::DEEPLINKS_CHANNEL`.
    public static let deepLinksChannel = "istmo.deeplinks"
    /// Mirrors `istmo_plugins::DEFAULT_DEEPLINKS_CAPACITY`.
    public static let deepLinksCapacity: UInt32 = 16
    /// `DeepLink::source` of a URL opened through the app's scheme.
    public static let sourceOpenURL = "open-url"
    /// `DeepLink::source` of a universal link.
    public static let sourceUniversalLink = "universal-link"

    /// Publishes `url` on the deep-link queue.
    public static func publish(url: URL, source: String?) {
        let receivedAtMs = UInt64(max(0, Date().timeIntervalSince1970 * 1000))
        IstmoRuntime.shared.publishEarlyQueue(
            channel: deepLinksChannel,
            capacity: deepLinksCapacity,
            payload: encode(uri: url.absoluteString, source: source, receivedAtMs: receivedAtMs)
        )
    }

    /// `istmo_plugins::DeepLink { uri, source, received_at_ms }` in its
    /// wire layout (bincode 2 `standard()`): a string, an optional string,
    /// an optional varint `u64`.
    public static func encode(uri: String, source: String?, receivedAtMs: UInt64?) -> Data {
        var out = Data()
        Bincode.writeString(&out, uri)
        if let source = source {
            Bincode.writeU8(&out, 1)
            Bincode.writeString(&out, source)
        } else {
            Bincode.writeU8(&out, 0)
        }
        if let ms = receivedAtMs {
            Bincode.writeU8(&out, 1)
            Bincode.writeVarintU64(&out, ms)
        } else {
            Bincode.writeU8(&out, 0)
        }
        return out
    }
}

#if canImport(UIKit) && !os(watchOS)
@available(iOSApplicationExtension, unavailable)
@available(tvOSApplicationExtension, unavailable)
@available(visionOSApplicationExtension, unavailable)
extension IstmoDeepLinks {
    nonisolated(unsafe) private static var installed = false

    /// Gives whatever application delegate the app sets (winit's for a
    /// Rust-driven app) `application(_:open:options:)` and
    /// `application(_:continue:restorationHandler:)` publishing the URL,
    /// unless it implements them itself.
    ///
    /// Call it before `UIApplicationMain`: UIKit records which callbacks
    /// a delegate implements when the delegate is set, so the methods are
    /// added from `UIApplication.delegate`'s setter (swapped once here).
    /// Scene-based apps receive URLs in their scene delegate instead.
    public static func install() {
        guard !installed else { return }
        installed = true
        guard
            let original = class_getInstanceMethod(
                UIApplication.self, #selector(setter: UIApplication.delegate)),
            let replacement = class_getInstanceMethod(
                UIApplication.self, #selector(UIApplication.istmo_setDelegate(_:)))
        else { return }
        method_exchangeImplementations(original, replacement)
    }

    /// Adds the URL callbacks to `delegate`'s class where it lacks them.
    static func adopt(_ delegate: AnyObject) {
        guard let cls = object_getClass(delegate) else { return }
        let openURL: @convention(block) (AnyObject, UIApplication, NSURL, NSDictionary) -> Bool = {
            _, _, url, _ in
            IstmoDeepLinks.publish(url: url as URL, source: IstmoDeepLinks.sourceOpenURL)
            return true
        }
        // `false` when the delegate has its own: it stays.
        _ = class_addMethod(
            cls,
            #selector(UIApplicationDelegate.application(_:open:options:)),
            imp_implementationWithBlock(openURL),
            "B@:@@@"
        )
        let continueActivity:
            @convention(block) (AnyObject, UIApplication, NSUserActivity, AnyObject?) -> Bool = {
                _, _, activity, _ in
                guard activity.activityType == NSUserActivityTypeBrowsingWeb,
                    let url = activity.webpageURL
                else { return false }
                IstmoDeepLinks.publish(url: url, source: IstmoDeepLinks.sourceUniversalLink)
                return true
            }
        _ = class_addMethod(
            cls,
            #selector(UIApplicationDelegate.application(_:continue:restorationHandler:)),
            imp_implementationWithBlock(continueActivity),
            "B@:@@@?"
        )
    }
}

@available(iOSApplicationExtension, unavailable)
@available(tvOSApplicationExtension, unavailable)
@available(visionOSApplicationExtension, unavailable)
extension UIApplication {
    /// Swapped with `delegate`'s setter by `IstmoDeepLinks.install()`, so
    /// calling it here calls the original setter.
    @objc fileprivate func istmo_setDelegate(_ delegate: UIApplicationDelegate?) {
        if let delegate = delegate {
            IstmoDeepLinks.adopt(delegate)
        }
        istmo_setDelegate(delegate)
    }
}
#endif
