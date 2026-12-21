#if os(iOS)
import UIKit

/// Publishes the key window's safe area and the on-screen keyboard to the
/// `istmo.safe_area` stream for apps whose UI is drawn by Rust (winit),
/// which have no view controller to hear `viewSafeAreaInsetsDidChange`.
///
/// The keyboard is the part of the key window its end frame covers,
/// measured from the window's bottom edge, published when the keyboard
/// announces its frame (before it slides) and when it hides. Every
/// observer runs on the main queue.
@available(iOSApplicationExtension, unavailable)
@available(tvOSApplicationExtension, unavailable)
@available(visionOSApplicationExtension, unavailable)
public enum IstmoSafeArea {
    nonisolated(unsafe) private static var observers: [NSObjectProtocol] = []
    nonisolated(unsafe) private static var keyboard: CGFloat = 0

    /// Starts publishing; idempotent. `IstmoApp.run()` calls it.
    public static func install() {
        guard observers.isEmpty else { return }
        let center = NotificationCenter.default
        for name in [
            UIWindow.didBecomeKeyNotification,
            UIApplication.didBecomeActiveNotification,
            UIDevice.orientationDidChangeNotification,
        ] {
            observers.append(center.addObserver(
                forName: name, object: nil, queue: .main
            ) { _ in publish() })
        }
        observers.append(center.addObserver(
            forName: UIResponder.keyboardWillChangeFrameNotification, object: nil, queue: .main
        ) { note in
            let end = (note.userInfo?[UIResponder.keyboardFrameEndUserInfoKey] as? NSValue)?
                .cgRectValue
            keyboard = covered(by: end)
            publish()
        })
        observers.append(center.addObserver(
            forName: UIResponder.keyboardWillHideNotification, object: nil, queue: .main
        ) { _ in
            keyboard = 0
            publish()
        })
    }

    private static func keyWindow() -> UIWindow? {
        UIApplication.shared.connectedScenes
            .compactMap { $0 as? UIWindowScene }
            .filter { $0.activationState == .foregroundActive }
            .flatMap { $0.windows }
            .first { $0.isKeyWindow }
    }

    /// Height of the key window under `frame` (screen coordinates).
    private static func covered(by frame: CGRect?) -> CGFloat {
        guard let frame = frame, let window = keyWindow() else { return 0 }
        let local = window.convert(frame, from: window.screen.coordinateSpace)
        return max(0, window.bounds.maxY - local.minY)
    }

    private static func publish() {
        guard let window = keyWindow() else { return }
        let safe = window.safeAreaInsets
        IstmoRuntime.shared.publishSafeArea(
            systemBarTop: Float(safe.top), systemBarRight: Float(safe.right),
            systemBarBottom: Float(safe.bottom), systemBarLeft: Float(safe.left),
            imeTop: 0, imeRight: 0, imeBottom: Float(keyboard), imeLeft: 0,
            cutoutTop: 0, cutoutRight: 0, cutoutBottom: 0, cutoutLeft: 0
        )
    }
}
#endif
