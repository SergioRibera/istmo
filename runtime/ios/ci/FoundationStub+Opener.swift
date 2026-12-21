// URL schemes and the character classes the opener native backend checks.

public struct CharacterSet: Sendable {
    public static let controlCharacters = CharacterSet()
    public func contains(_ member: Unicode.Scalar) -> Bool { false }
}

public extension URL {
    var scheme: String? { nil }
}
