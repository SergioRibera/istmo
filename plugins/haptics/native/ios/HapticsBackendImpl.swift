import Foundation
import IstmoRuntime
#if canImport(CoreHaptics)
import CoreHaptics
#endif
#if canImport(UIKit)
import UIKit
#endif

/// Reference backend for `istmo.haptics` on top of UIKit's feedback
/// generators: `UIImpactFeedbackGenerator` (one per style),
/// `UISelectionFeedbackGenerator` and `UINotificationFeedbackGenerator`.
///
/// The generators are kept, so `prepare` wakes the Taptic Engine for the
/// next `play` of that kind (it stays ready for a few seconds). iOS
/// plays nothing on devices without a Taptic Engine, while the app is in
/// the background, or when the user turned System Haptics off; apps
/// cannot read that switch, so `capabilities` reports `enabled` and
/// only `available` (Core Haptics' hardware check) can be false.
public final class HapticsBackendImpl: HapticsBackend {
    public init() {}

    public func capabilities() async throws -> Haptics.HapticsCapabilities {
        #if canImport(CoreHaptics)
        let available = CHHapticEngine.capabilitiesForHardware().supportsHaptics
        #else
        let available = false
        #endif
        return Haptics.HapticsCapabilities(available: available, enabled: true)
    }

    public func prepare(feedback: Haptics.Feedback) async throws {
        #if canImport(UIKit)
        await MainActor.run { HapticGenerators.shared.prepare(feedback) }
        #endif
    }

    public func play(feedback: Haptics.Feedback) async throws {
        #if canImport(UIKit)
        await MainActor.run { HapticGenerators.shared.play(feedback) }
        #endif
    }
}

#if canImport(UIKit)
/// The generators, created on first use and kept so a `prepare` carries
/// over to the next `play`.
@MainActor
private final class HapticGenerators {
    static let shared = HapticGenerators()

    private var impacts: [Haptics.ImpactStyle: UIImpactFeedbackGenerator] = [:]
    private lazy var selection = UISelectionFeedbackGenerator()
    private lazy var notification = UINotificationFeedbackGenerator()

    func prepare(_ feedback: Haptics.Feedback) {
        switch feedback {
        case .impact(let style): impact(style).prepare()
        case .selection: selection.prepare()
        case .notification: notification.prepare()
        }
    }

    func play(_ feedback: Haptics.Feedback) {
        switch feedback {
        case .impact(let style): impact(style).impactOccurred()
        case .selection: selection.selectionChanged()
        case .notification(let kind): notification.notificationOccurred(Self.uiType(kind))
        }
    }

    private func impact(_ style: Haptics.ImpactStyle) -> UIImpactFeedbackGenerator {
        if let generator = impacts[style] { return generator }
        let generator = UIImpactFeedbackGenerator(style: Self.uiStyle(style))
        impacts[style] = generator
        return generator
    }

    private static func uiStyle(_ style: Haptics.ImpactStyle) -> UIImpactFeedbackGenerator.FeedbackStyle {
        switch style {
        case .light: return .light
        case .medium: return .medium
        case .heavy: return .heavy
        case .soft: return .soft
        case .rigid: return .rigid
        }
    }

    private static func uiType(_ kind: Haptics.NotificationType) -> UINotificationFeedbackGenerator.FeedbackType {
        switch kind {
        case .success: return .success
        case .warning: return .warning
        case .failure: return .error
        }
    }
}
#endif
