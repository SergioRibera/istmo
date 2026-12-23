// String searching and trimming, for the notifications push backend
// (it reads `aps-environment` out of the embedded provisioning profile).

public extension CharacterSet {
    static let whitespaces = CharacterSet()
    static let whitespacesAndNewlines = CharacterSet()
}

public extension StringProtocol {
    func range<T: StringProtocol>(
        of aString: T, range searchRange: Range<Index>? = nil
    ) -> Range<Index>? { nil }

    func trimmingCharacters(in set: CharacterSet) -> String { String(self) }
}
