// Stand-in for the Core Haptics hardware check the haptics native
// backend reads.

import Foundation

public protocol CHHapticDeviceCapability {
    var supportsHaptics: Bool { get }
    var supportsAudio: Bool { get }
}

private struct StubCapability: CHHapticDeviceCapability {
    var supportsHaptics: Bool { false }
    var supportsAudio: Bool { false }
}

open class CHHapticEngine: NSObject {
    public class func capabilitiesForHardware() -> any CHHapticDeviceCapability { StubCapability() }
}
