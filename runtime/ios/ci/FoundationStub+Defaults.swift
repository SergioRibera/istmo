// `UserDefaults`, for the notifications push backend (the registration it
// keeps between launches).

public final class UserDefaults: @unchecked Sendable {
    public static let standard = UserDefaults()
    public func string(forKey defaultName: String) -> String? { nil }
    public func integer(forKey defaultName: String) -> Int { 0 }
    public func set(_ value: Any?, forKey defaultName: String) {}
    public func set(_ value: Int, forKey defaultName: String) {}
    public func removeObject(forKey defaultName: String) {}
}
