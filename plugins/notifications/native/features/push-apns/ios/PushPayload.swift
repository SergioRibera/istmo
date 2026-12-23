import Foundation

/// The push payload convention, version 1: the port of
/// `src/push/payload.rs` for APNs payloads. APNs carries the alert text
/// in `aps.alert` (the system shows it), the rest as peers of `aps`
/// (`istmo-push-sender` writes both).
enum PushPayload {
    static let prefix = "istmo."
    static let idKey = "istmo.id"
    static let titleKey = "istmo.title"
    static let subtitleKey = "istmo.subtitle"
    static let bodyKey = "istmo.body"
    static let channelKey = "istmo.channel"
    static let groupKey = "istmo.group"
    static let urlKey = "istmo.url"
    static let userDataKey = "istmo.ud"
    static let visibilityKey = "istmo.vis"
    static let silentKey = "istmo.silent"

    /// Categories the backend registers per visibility; the server sets
    /// `aps.category` to one of them.
    static let categoryPublic = "istmo.push.public"
    static let categoryPrivate = "istmo.push.private"
    static let categorySecret = "istmo.push.secret"

    /// `[A-Za-z0-9._:-]{1,64}`, the notification id rule.
    static func isId(_ value: String) -> Bool {
        guard !value.isEmpty, value.utf8.count <= 64 else { return false }
        return value.utf8.allSatisfy { b in
            (b >= 0x30 && b <= 0x39) || (b >= 0x41 && b <= 0x5a) || (b >= 0x61 && b <= 0x7a)
                || b == 0x2e || b == 0x5f || b == 0x3a || b == 0x2d
        }
    }

    /// The message an APNs `userInfo` carries. `shown`: the system (or
    /// the foreground delegate) displayed it.
    static func message(
        userInfo: [AnyHashable: Any], shown: Bool, receivedMs: Int64
    ) -> PushNotifications.PushMessage {
        var map: [String: String] = [:]
        for (key, value) in userInfo {
            guard let key = key as? String, key != "aps" else { continue }
            if let text = value as? String {
                map[key] = text
            } else {
                map[key] = "\(value)"
            }
        }
        let aps = userInfo["aps"] as? [AnyHashable: Any]
        var title: String?
        var subtitle: String?
        var body: String?
        if let alert = aps?["alert"] as? [AnyHashable: Any] {
            title = alert["title"] as? String
            subtitle = alert["subtitle"] as? String
            body = alert["body"] as? String
        } else if let alert = aps?["alert"] as? String {
            body = alert
        }
        func field(_ key: String) -> String? {
            guard let value = map[key], !value.isEmpty else { return nil }
            return value
        }
        title = title ?? field(titleKey)
        subtitle = subtitle ?? field(subtitleKey)
        body = body ?? field(bodyKey)
        var alert: PushNotifications.PushAlert?
        if let title = title ?? body, !title.trimmingCharacters(in: .whitespaces).isEmpty {
            let visibility: PushNotifications.PushVisibility
            switch field(visibilityKey) {
            case "public": visibility = .public
            case "secret": visibility = .secret
            default: visibility = .private
            }
            alert = PushNotifications.PushAlert(
                title: title, subtitle: subtitle, body: title == body ? nil : body,
                channel: field(channelKey), group: (aps?["thread-id"] as? String) ?? field(groupKey),
                url: field(urlKey), visibility: visibility,
                silent: field(silentKey) == "1" || (aps != nil && aps?["sound"] == nil && aps?["alert"] != nil))
        }
        let data = map
            .filter { !$0.key.hasPrefix(prefix) }
            .map { PushNotifications.PushEntry(key: $0.key, value: $0.value) }
            .sorted { $0.key < $1.key }
        let id = field(idKey).flatMap { isId($0) ? $0 : nil }
        return PushNotifications.PushMessage(
            provider: .apns, notificationId: id, alert: alert, shown: shown && alert != nil,
            userData: field(userDataKey), data: data, whileClosed: false, receivedMs: receivedMs)
    }
}
