// Windows and scenes, for natives that anchor system sheets
// (`ASPresentationAnchor` is `UIWindow` on iOS). `connectedScenes` is a
// `Set<UIScene>` in UIKit; an array type-checks the same call sites.

import Foundation

open class UIWindow: NSObject {
    override public init() {}
    open var isKeyWindow: Bool { false }
}

open class UIScene: NSObject {}

open class UIWindowScene: UIScene {
    open var windows: [UIWindow] { [] }
}

public extension UIApplication {
    var connectedScenes: [UIScene] { [] }
}
