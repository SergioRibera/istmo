import Foundation
import IstmoRuntime
#if canImport(UIKit)
import UIKit
#endif

/// Reference backend for `istmo.opener` on top of `UIApplication.open`.
///
/// Only URLs whose scheme is in `allowedSchemes` are opened, mirroring
/// the Rust-side `SchemePolicy`; anything else fails with
/// `Opener.OpenError.schemeNotAllowed`.
public final class OpenerBackendImpl: OpenerBackend {
    /// Same list as the Rust `DEFAULT_ALLOWED_SCHEMES`.
    public static let defaultAllowedSchemes: Set<String> = [
        "http", "https", "mailto", "tel", "sms", "geo",
    ]

    private let allowedSchemes: Set<String>

    public init(allowedSchemes: Set<String> = OpenerBackendImpl.defaultAllowedSchemes) {
        self.allowedSchemes = Set(allowedSchemes.map { $0.lowercased() })
    }

    public func open(url: String) async throws {
        // `controlCharacters` is general categories Cc *and* Cf, so this
        // also refuses invisible format characters (zero-width spaces,
        // bidi overrides and isolates, BOM) that make a URL read
        // differently from where it goes.
        let hasControl = url.unicodeScalars.contains { CharacterSet.controlCharacters.contains($0) }
        guard !url.isEmpty, !url.hasPrefix("-"), !hasControl,
              let target = URL(string: url), let scheme = target.scheme?.lowercased()
        else {
            throw Opener.OpenError.invalid
        }
        guard allowedSchemes.contains(scheme) else {
            throw Opener.OpenError.schemeNotAllowed(scheme)
        }
        #if canImport(UIKit)
        let opened = await withCheckedContinuation { cont in
            DispatchQueue.main.async {
                UIApplication.shared.open(target, options: [:]) { ok in cont.resume(returning: ok) }
            }
        }
        if !opened {
            throw Opener.OpenError.noHandler
        }
        #else
        throw Opener.OpenError.noHandler
        #endif
    }

    /// The app's page in Settings, and (iOS 16+) its notification page;
    /// iOS has no public link to any other settings page.
    public func open_settings(page: Opener.SettingsPage) async throws -> Opener.SettingsPage {
        #if canImport(UIKit)
        let target: (Opener.SettingsPage, String)
        switch page {
        case .app:
            target = (.app, UIApplication.openSettingsURLString)
        case .appNotifications:
            if #available(iOS 16.0, *) {
                target = (.appNotifications, UIApplication.openNotificationSettingsURLString)
            } else {
                target = (.app, UIApplication.openSettingsURLString)
            }
        case .vpn, .batteryOptimization, .vendorAutostart:
            throw Opener.OpenError.unsupported
        }
        guard let url = URL(string: target.1) else { throw Opener.OpenError.invalid }
        let opened = await withCheckedContinuation { cont in
            DispatchQueue.main.async {
                UIApplication.shared.open(url, options: [:]) { ok in cont.resume(returning: ok) }
            }
        }
        if !opened {
            throw Opener.OpenError.noHandler
        }
        return target.0
        #else
        throw Opener.OpenError.unsupported
        #endif
    }

    public func has_settings(page: Opener.SettingsPage) async throws -> Bool {
        #if canImport(UIKit)
        switch page {
        case .app:
            return true
        case .appNotifications:
            if #available(iOS 16.0, *) { return true }
            return false
        case .vpn, .batteryOptimization, .vendorAutostart:
            return false
        }
        #else
        return false
        #endif
    }
}
