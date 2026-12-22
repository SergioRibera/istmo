// UIKit's feedback generators, for the haptics native backend.

import Foundation

open class UIFeedbackGenerator: NSObject {
    open func prepare() {}
}

open class UIImpactFeedbackGenerator: UIFeedbackGenerator {
    public enum FeedbackStyle: Int, Sendable {
        case light, medium, heavy, soft, rigid
    }

    public init(style: FeedbackStyle) {}
    open func impactOccurred() {}
}

open class UISelectionFeedbackGenerator: UIFeedbackGenerator {
    override public init() {}
    open func selectionChanged() {}
}

open class UINotificationFeedbackGenerator: UIFeedbackGenerator {
    public enum FeedbackType: Int, Sendable {
        case success, warning, error
    }

    override public init() {}
    open func notificationOccurred(_ notificationType: FeedbackType) {}
}
