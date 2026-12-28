import AppIntents
import Foundation
import IstmoRuntime

/// The arguments of an action, as the intent has them.
@available(iOS 16.0, macOS 13.0, tvOS 16.0, watchOS 9.0, visionOS 1.0, *)
struct IstmoActionArguments {
    fileprivate var values: [String: Any] = [:]
    fileprivate var files: [[String: String]] = []
    /// Where the files are while the action runs.
    fileprivate let folder = FileManager.default.temporaryDirectory
        .appendingPathComponent("istmo-action-\(UUID().uuidString)")

    mutating func set(_ name: String, _ value: Any?) {
        if let value { values[name] = value }
    }

    mutating func set(_ name: String, file: IntentFile?) throws {
        if let file { values[name] = try add(file) }
    }

    mutating func set(_ name: String, files: [IntentFile]?) throws {
        if let files { values[name] = try files.map { try add($0) } }
    }

    /// The name by which the action finds it.
    private mutating func add(_ file: IntentFile) throws -> String {
        try FileManager.default.createDirectory(at: folder, withIntermediateDirectories: true, attributes: nil)
        let path = folder.appendingPathComponent("\(files.count)")
        try file.data.write(to: path)
        let taken = files.contains { $0["name"] == file.filename }
        let name = taken ? "\(files.count) \(file.filename)" : file.filename
        files.append([
            "name": name,
            "media_type": file.type?.preferredMIMEType ?? "application/octet-stream",
            "path": path.path,
        ])
        return name
    }
}

/// What an action gives back.
@available(iOS 16.0, macOS 13.0, tvOS 16.0, watchOS 9.0, visionOS 1.0, *)
struct IstmoActionResult {
    let text: String
    let files: [IntentFile]
}

/// Why it did not end well, in the words of the app.
@available(iOS 16.0, macOS 13.0, tvOS 16.0, watchOS 9.0, visionOS 1.0, *)
struct IstmoActionError: Error, CustomLocalizedStringResourceConvertible {
    let message: String

    var localizedStringResource: LocalizedStringResource { "\(message)" }
}

/// Runs the actions of the app for its App Intents.
@available(iOS 16.0, macOS 13.0, tvOS 16.0, watchOS 9.0, visionOS 1.0, *)
enum IstmoAppActions {
    /// `confirm` asks the person, and throws when they refuse.
    static func run(
        _ action: String,
        _ arguments: IstmoActionArguments,
        confirm: (String) async throws -> Void
    ) async throws -> IstmoActionResult {
        defer { try? FileManager.default.removeItem(at: arguments.folder) }
        // The system may start the app for the intent alone.
        try IstmoRuntime.shared.start()
        var request: [String: Any] = [
            "action": action,
            "arguments": arguments.values,
            "files": arguments.files,
            "client": ["id": "apple:shortcuts", "name": "Siri & Shortcuts"],
            "can_ask": true,
        ]
        while true {
            let answer = try await send(request)
            if let error = answer["error"] as? [String: Any] {
                throw IstmoActionError(message: error["message"] as? String ?? "")
            }
            guard let question = answer["ask"] as? [String: Any], let run = question["run"] else {
                return result(answer["ok"] as? [String: Any] ?? [:])
            }
            do {
                try await confirm(question["text"] as? String ?? "")
            } catch {
                _ = try? await send(["answer": ["run": run]])
                throw error
            }
            let always = question["can_remember"] as? Bool ?? false
            request = ["answer": ["run": run, "choice": 0, "always": always]]
        }
    }

    private static func send(_ request: [String: Any]) async throws -> [String: Any] {
        var payload = Data()
        let json = try JSONSerialization.data(withJSONObject: request, options: [])
        Bincode.writeString(&payload, String(decoding: Array(json), as: UTF8.self))
        let reply = try await IstmoRuntime.shared.call(
            pluginId: "istmo.app_actions", method: "run", payload: payload)
        var cursor = Bincode.Cursor(reply)
        let text = try Bincode.readString(&cursor)
        let answer = try JSONSerialization.jsonObject(with: Data(Array(text.utf8)), options: [])
        return answer as? [String: Any] ?? [:]
    }

    private static func result(_ ok: [String: Any]) -> IstmoActionResult {
        var text = ok["text"] as? String ?? ""
        if text.isEmpty, let data = ok["data"],
            let json = try? JSONSerialization.data(withJSONObject: data, options: [.sortedKeys])
        {
            text = String(decoding: Array(json), as: UTF8.self)
        }
        let files = (ok["files"] as? [[String: Any]] ?? []).compactMap { $0["path"] as? String }
        // Only the text is returned by an action that is not marked `files`.
        if !files.isEmpty { text += "\n\(files.count) files were left out." }
        return IstmoActionResult(
            text: text,
            files: files.map { IntentFile(fileURL: URL(fileURLWithPath: $0), filename: nil, type: nil) }
        )
    }
}

@available(iOS 16.0, macOS 13.0, tvOS 16.0, watchOS 9.0, visionOS 1.0, *)
extension AppIntent {
    /// Asks the person, with the words of the app.
    func istmoConfirm(_ text: String) async throws {
        let dialog = IntentDialog(stringLiteral: text)
        #if os(iOS) || os(macOS)
        if #available(iOS 18.0, macOS 15.0, *) {
            try await requestConfirmation(dialog: dialog)
            return
        }
        #endif
        try await requestConfirmation(result: .result(dialog: dialog))
    }
}
