import Foundation
import IstmoRuntime
#if canImport(UIKit)
import UIKit
#endif

/// Reference backend for `istmo.clipboard` on top of `UIPasteboard.general`.
///
/// Sensitive copies are `localOnly`, so Universal Clipboard does not hand
/// them to the user's other devices (iOS keeps no clipboard history). A
/// timeout becomes the item's `expirationDate`: the system removes that
/// item when it expires, and only that item, so whatever the user copied
/// since is left alone, and it happens even if the app is no longer
/// running.
///
/// Reading another app's content makes iOS 16+ ask the user for
/// permission unless the read follows a paste action (`UIPasteControl`)
/// or the user allowed pasting for the app in Settings; a refusal reads
/// as no text.
public final class ClipboardBackendImpl: ClipboardBackend {
    /// `UTType.utf8PlainText`, which `UIPasteboard.string` reads.
    private static let plainText = "public.utf8-plain-text"

    public init() {}

    public func read_text() async throws -> String? {
        #if canImport(UIKit)
        return await MainActor.run { UIPasteboard.general.string }
        #else
        throw Clipboard.ClipboardError.unavailable
        #endif
    }

    public func copy_text(item: Clipboard.CopyText) async throws {
        #if canImport(UIKit)
        await MainActor.run {
            var options: [UIPasteboard.OptionsKey: Any] = [:]
            if item.sensitivity == .sensitive {
                options[.localOnly] = true
            }
            if let ms = item.clearAfterMs {
                options[.expirationDate] = Date(timeIntervalSinceNow: TimeInterval(ms) / 1000)
            }
            UIPasteboard.general.setItems([[Self.plainText: item.text]], options: options)
        }
        #else
        throw Clipboard.ClipboardError.unavailable
        #endif
    }

    public func clear() async throws {
        #if canImport(UIKit)
        await MainActor.run { UIPasteboard.general.items = [] }
        #else
        throw Clipboard.ClipboardError.unavailable
        #endif
    }
}
