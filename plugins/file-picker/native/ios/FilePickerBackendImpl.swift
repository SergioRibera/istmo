import Foundation
import IstmoRuntime
#if canImport(UIKit)
import UIKit
import UniformTypeIdentifiers
#endif

/// Reference `UIDocumentPickerViewController` backend for
/// `istmo.file_picker`.
///
/// The generated `IstmoPluginRegistry.registerAll()` registers it.
/// Registering by hand wraps it in the generated dispatcher:
///
/// ```swift
/// IstmoRuntime.shared.registerHandler(
///     FilePickerDispatcher.PLUGIN_ID,
///     FilePickerDispatcher(backend: FilePickerBackendImpl(), codecs: FilePickerCodecsImpl())
/// )
/// ```
///
/// The backend serialises picker launches — `UIDocumentPickerViewController`
/// only tolerates one modal at a time.
///
/// Folders are picked for `UTType.folder`. The picked folder's security
/// scope covers everything inside it, so listed children share that
/// scope: it is given back when the last handle of the folder or of
/// anything listed from it is released. `bookmark_folder` returns the
/// folder's bookmark data, which `restore_folder` resolves (and starts
/// accessing) after a restart.
///
/// Creating, renaming, moving, copying and deleting entries run inside
/// `NSFileCoordinator` writes: Apple requires file coordination for
/// documents outside the app container, and File Provider extensions
/// (iCloud Drive, third-party providers) learn about changes through it.
/// A plain POSIX write on the path would not tell them. Like Android
/// providers, a taken name becomes `name (1).ext` instead of being
/// replaced. A renamed or moved entry's handle is pointed at its new URL;
/// handles listed from inside a renamed or moved folder are not. Renaming
/// the picked folder itself can lose its security scope (pick it again).
///
/// `open_read` / `open_write` hand out a raw descriptor and so cannot
/// stay inside a coordinated block for the whole read or write; writing a
/// document that lives in a non-replicated File Provider may then not
/// reach the provider.
public final class FilePickerBackendImpl: FilePickerBackend, HandleReleaser {

    #if canImport(UIKit)
    private enum Kind {
        case file
        case folder
    }

    private struct Entry {
        let url: URL
        let kind: Kind
        /// The scope this entry reads through: its own for a picked or
        /// restored URL, the folder's for a listed child.
        let scope: SecurityScope
    }

    private enum Request {
        case open(FilePicker.PickConfig, multi: Bool)
        case save(FilePicker.SaveConfig)
        case folder(FilePicker.FolderPickConfig, multi: Bool)
    }

    private let queue = DispatchQueue(label: "dev.istmo.plugins.file-picker.backend")
    private var files: [UInt64: Entry] = [:]
    private let launchGate = LaunchGate()

    public init() {}

    // ------------------------------------------------------- FilePicker impl

    public func pick_file(config: FilePicker.PickConfig) async throws -> FilePicker.PickedFile? {
        let urls = try await present(.open(config, multi: false))
        guard let url = urls.first else { return nil }
        return registerFile(url: url, scope: SecurityScope(url))
    }

    public func pick_files(config: FilePicker.PickConfig) async throws -> [FilePicker.PickedFile] {
        let urls = try await present(.open(config, multi: config.allowMultiple))
        return urls.map { registerFile(url: $0, scope: SecurityScope($0)) }
    }

    public func save_file(config: FilePicker.SaveConfig) async throws -> FilePicker.PickedFile? {
        let urls = try await present(.save(config))
        guard let url = urls.first else { return nil }
        return registerFile(url: url, scope: SecurityScope(url))
    }

    public func open_read(file: NativeHandleId) async throws -> FilePicker.RawFileHandle {
        let entry = try lookup(file, kind: .file)
        let fd = Darwin.open(entry.url.path, O_RDONLY)
        if fd < 0 {
            throw FilePicker.FilePickerError.io("open(\(entry.url.path), O_RDONLY) failed: errno \(errno)")
        }
        return FilePicker.RawFileHandle(raw: Int64(fd))
    }

    public func open_write(file: NativeHandleId) async throws -> FilePicker.RawFileHandle {
        let entry = try lookup(file, kind: .file)
        let fd = Darwin.open(entry.url.path, O_WRONLY | O_TRUNC)
        if fd < 0 {
            throw FilePicker.FilePickerError.io("open(\(entry.url.path), O_WRONLY) failed: errno \(errno)")
        }
        return FilePicker.RawFileHandle(raw: Int64(fd))
    }

    public func path(file: NativeHandleId) async throws -> String? {
        let entry = try lookup(file, kind: nil)
        return entry.url.path
    }

    public func pick_folder(config: FilePicker.FolderPickConfig) async throws -> FilePicker.PickedFolder? {
        let urls = try await present(.folder(config, multi: false))
        guard let url = urls.first else { return nil }
        return registerFolder(url: url, scope: SecurityScope(url))
    }

    public func pick_folders(config: FilePicker.FolderPickConfig) async throws -> [FilePicker.PickedFolder] {
        let urls = try await present(.folder(config, multi: config.allowMultiple))
        return urls.map { registerFolder(url: $0, scope: SecurityScope($0)) }
    }

    public func list_files(folder: NativeHandleId) async throws -> [FilePicker.PickedFile] {
        let entry = try lookup(folder, kind: .folder)
        return try Self.children(of: entry.url, folders: false)
            .map { registerFile(url: $0, scope: entry.scope) }
    }

    public func list_folders(folder: NativeHandleId) async throws -> [FilePicker.PickedFolder] {
        let entry = try lookup(folder, kind: .folder)
        return try Self.children(of: entry.url, folders: true)
            .map { registerFolder(url: $0, scope: entry.scope) }
    }

    public func bookmark_folder(folder: NativeHandleId) async throws -> FilePicker.FolderBookmark {
        let entry = try lookup(folder, kind: .folder)
        do {
            // Default options: on iOS bookmark data of a URL the user
            // picked carries its security scope (`.withSecurityScope`
            // is macOS only).
            let data = try entry.url.bookmarkData(options: [], includingResourceValuesForKeys: nil, relativeTo: nil)
            return FilePicker.FolderBookmark(bytes: data)
        } catch {
            throw Self.typed(error, "bookmark \(entry.url.path)")
        }
    }

    public func restore_folder(bookmark: FilePicker.FolderBookmark) async throws -> FilePicker.PickedFolder {
        var stale = false
        let url: URL
        do {
            url = try URL(resolvingBookmarkData: bookmark.bytes, options: [], relativeTo: nil, bookmarkDataIsStale: &stale)
        } catch {
            throw FilePicker.FilePickerError.notFound("resolve bookmark: \(error)")
        }
        // A stale bookmark still resolved; the app refreshes it with
        // `bookmark_folder` on the restored handle.
        let scope = SecurityScope(url)
        let isFolder = (try? url.resourceValues(forKeys: [.isDirectoryKey]))?.isDirectory
        guard let isFolder else {
            throw FilePicker.FilePickerError.notFound("\(url.path) is not reachable")
        }
        guard isFolder else {
            throw FilePicker.FilePickerError.notFound("\(url.path) is no longer a folder")
        }
        return registerFolder(url: url, scope: scope)
    }

    public func forget_folder(bookmark: FilePicker.FolderBookmark) async throws {
        // Bookmark data holds no system resource: nothing to give back.
    }

    // ------------------------------------------------------- folder changes

    public func create_file(folder: NativeHandleId, name: String, mime_type: String?) async throws -> FilePicker.PickedFile {
        let entry = try lookup(folder, kind: .folder)
        let url = try Self.claim(in: entry.url, name: name) { target in
            try Self.coordinatedWrite(target, options: .forReplacing) { url in
                try Data().write(to: url, options: .withoutOverwriting)
            }
        }
        return registerFile(url: url, scope: entry.scope)
    }

    public func create_folder(parent: NativeHandleId, name: String) async throws -> FilePicker.PickedFolder {
        let entry = try lookup(parent, kind: .folder)
        let url = try Self.claim(in: entry.url, name: name) { target in
            try Self.coordinatedWrite(target, options: .forReplacing) { url in
                try FileManager.default.createDirectory(at: url, withIntermediateDirectories: false)
            }
        }
        return registerFolder(url: url, scope: entry.scope)
    }

    public func rename(item: NativeHandleId, name: String) async throws -> String {
        let entry = try lookup(item, kind: nil)
        try Self.checkName(name)
        if name == entry.url.lastPathComponent {
            return name
        }
        let url = try Self.claim(in: entry.url.deletingLastPathComponent(), name: name) { target in
            try Self.coordinatedMove(entry.url, to: target)
        }
        rebind(item, to: Entry(url: url, kind: entry.kind, scope: entry.scope))
        return url.lastPathComponent
    }

    public func move_to(item: NativeHandleId, folder: NativeHandleId) async throws -> String {
        let entry = try lookup(item, kind: nil)
        let target = try lookup(folder, kind: .folder)
        try Self.refuseInto(entry, target)
        let url = try Self.claim(in: target.url, name: entry.url.lastPathComponent) { destination in
            try Self.coordinatedMove(entry.url, to: destination)
        }
        // The target folder's scope covers the entry from now on.
        rebind(item, to: Entry(url: url, kind: entry.kind, scope: target.scope))
        return url.lastPathComponent
    }

    public func copy_file(file: NativeHandleId, folder: NativeHandleId) async throws -> FilePicker.PickedFile {
        let entry = try lookup(file, kind: .file)
        let target = try lookup(folder, kind: .folder)
        let url = try copy(entry, into: target)
        return registerFile(url: url, scope: target.scope)
    }

    public func copy_folder(source: NativeHandleId, folder: NativeHandleId) async throws -> FilePicker.PickedFolder {
        let entry = try lookup(source, kind: .folder)
        let target = try lookup(folder, kind: .folder)
        let url = try copy(entry, into: target)
        return registerFolder(url: url, scope: target.scope)
    }

    public func delete(item: NativeHandleId) async throws {
        let entry = try lookup(item, kind: nil)
        do {
            try Self.coordinatedWrite(entry.url, options: .forDeleting) { url in
                try FileManager.default.removeItem(at: url)
            }
        } catch {
            throw Self.typed(error, "delete \(entry.url.path)")
        }
    }

    // ------------------------------------------------------- HandleReleaser

    public func releaseNativeHandle(_ handleId: UInt64) {
        // The entry leaves the queue here; its scope stops accessing once
        // no other entry (a folder and its listed children) holds it.
        _ = queue.sync { files.removeValue(forKey: handleId) }
    }

    // ------------------------------------------------------- helpers

    /// The entry behind `id`; `kind` nil accepts files and folders.
    private func lookup(_ id: NativeHandleId, kind: Kind?) throws -> Entry {
        let entry: Entry? = queue.sync { files[id] }
        guard let entry else {
            throw FilePicker.FilePickerError.notFound("handle \(id)")
        }
        switch (kind, entry.kind) {
        case (nil, _), (.file, .file), (.folder, .folder):
            return entry
        case (.file, .folder):
            throw FilePicker.FilePickerError.unsupportedOperation("handle \(id) is a folder, not a file")
        case (.folder, .file):
            throw FilePicker.FilePickerError.unsupportedOperation("handle \(id) is a file, not a folder")
        }
    }

    /// Point a live handle at its entry's new place; a handle released
    /// meanwhile stays released.
    private func rebind(_ id: NativeHandleId, to entry: Entry) {
        queue.sync {
            if files[id] != nil {
                files[id] = entry
            }
        }
    }

    private func copy(_ entry: Entry, into target: Entry) throws -> URL {
        try Self.refuseInto(entry, target)
        return try Self.claim(in: target.url, name: entry.url.lastPathComponent) { destination in
            var coordinationError: NSError?
            var copyError: Error?
            NSFileCoordinator().coordinate(
                readingItemAt: entry.url, options: [],
                writingItemAt: destination, options: .forReplacing,
                error: &coordinationError
            ) { from, to in
                do {
                    try FileManager.default.copyItem(at: from, to: to)
                } catch {
                    copyError = error
                }
            }
            if let coordinationError {
                throw coordinationError
            }
            if let copyError {
                throw copyError
            }
        }
    }

    /// Free names tried after the requested one, as Android's local
    /// storage provider bounds its own search.
    private static let maxSuffix = 99

    /// `name` must be one path component, the rule every backend applies.
    private static func checkName(_ name: String) throws {
        if name.isEmpty || name == "." || name == ".." || name.contains("/") || name.contains("\0") {
            throw FilePicker.FilePickerError.invalidName(name)
        }
    }

    /// `name`, then `stem (1).ext` up to `maxSuffix`. A leading dot starts
    /// a hidden name, not an extension.
    private static func candidates(_ name: String) -> [String] {
        var stem = Substring(name)
        var ext: Substring?
        if let dot = name.lastIndex(of: "."), dot != name.startIndex {
            stem = name[..<dot]
            ext = name[name.index(after: dot)...]
        }
        return [name] + (1...maxSuffix).map { n in
            if let ext {
                return "\(stem) (\(n)).\(ext)"
            }
            return "\(stem) (\(n))"
        }
    }

    /// Run `attempt` on `name` inside `folder`, then on its free variants,
    /// until one is not taken; returns the URL that was used.
    private static func claim(in folder: URL, name: String, _ attempt: (URL) throws -> Void) throws -> URL {
        try checkName(name)
        for candidate in candidates(name) {
            let url = folder.appendingPathComponent(candidate)
            if FileManager.default.fileExists(atPath: url.path) {
                continue
            }
            do {
                try attempt(url)
                return url
            } catch where isFileExists(error) {
                continue
            } catch {
                throw typed(error, "\(candidate) in \(folder.path)")
            }
        }
        throw FilePicker.FilePickerError.io("no free name for \(name) in \(folder.path)")
    }

    private static func isFileExists(_ error: Error) -> Bool {
        let ns = error as NSError
        return (ns.domain == NSCocoaErrorDomain && ns.code == NSFileWriteFileExistsError)
            || (ns.domain == NSPOSIXErrorDomain && ns.code == Int(EEXIST))
    }

    /// A folder cannot be copied or moved into itself or below itself.
    private static func refuseInto(_ entry: Entry, _ target: Entry) throws {
        guard entry.kind == .folder else { return }
        let source = entry.url.standardizedFileURL.path
        let destination = target.url.standardizedFileURL.path
        if destination == source || destination.hasPrefix(source + "/") {
            throw FilePicker.FilePickerError.unsupportedOperation("\(source) cannot go into itself")
        }
    }

    /// `body` inside a coordinated write of `url`.
    private static func coordinatedWrite(
        _ url: URL,
        options: NSFileCoordinator.WritingOptions,
        _ body: (URL) throws -> Void
    ) throws {
        var coordinationError: NSError?
        var bodyError: Error?
        NSFileCoordinator().coordinate(writingItemAt: url, options: options, error: &coordinationError) { url in
            do {
                try body(url)
            } catch {
                bodyError = error
            }
        }
        if let coordinationError {
            throw coordinationError
        }
        if let bodyError {
            throw bodyError
        }
    }

    /// Move `source` to the free `target`, telling file presenters (and
    /// File Provider extensions) about the move.
    private static func coordinatedMove(_ source: URL, to target: URL) throws {
        let coordinator = NSFileCoordinator()
        var coordinationError: NSError?
        var moveError: Error?
        coordinator.coordinate(
            writingItemAt: source, options: .forMoving,
            writingItemAt: target, options: .forReplacing,
            error: &coordinationError
        ) { from, to in
            do {
                coordinator.item(at: from, willMoveTo: to)
                try FileManager.default.moveItem(at: from, to: to)
                coordinator.item(at: from, didMoveTo: to)
            } catch {
                moveError = error
            }
        }
        if let coordinationError {
            throw coordinationError
        }
        if let moveError {
            throw moveError
        }
    }

    private func alloc(_ entry: Entry) -> NativeHandleId {
        let id: NativeHandleId = IstmoRuntime.shared.allocHandleId(pluginId: "istmo.file_picker")
        queue.sync {
            files[id] = entry
        }
        return id
    }

    private func registerFile(url: URL, scope: SecurityScope) -> FilePicker.PickedFile {
        let id = alloc(Entry(url: url, kind: .file, scope: scope))
        let (name, size, mime) = describe(url: url)
        return FilePicker.PickedFile(displayName: name, mimeType: mime, size: size, handle: id)
    }

    private func registerFolder(url: URL, scope: SecurityScope) -> FilePicker.PickedFolder {
        let id = alloc(Entry(url: url, kind: .folder, scope: scope))
        return FilePicker.PickedFolder(displayName: url.lastPathComponent, handle: id)
    }

    /// Direct children of `folder` that are (or are not) folders, sorted
    /// by name. Coordinated, so a file provider can materialise the
    /// folder's contents first.
    private static func children(of folder: URL, folders: Bool) throws -> [URL] {
        var coordinationError: NSError?
        var result: Result<[URL], Error> = .success([])
        NSFileCoordinator().coordinate(readingItemAt: folder, options: [], error: &coordinationError) { url in
            result = Result {
                try FileManager.default.contentsOfDirectory(
                    at: url,
                    includingPropertiesForKeys: [.isDirectoryKey],
                    options: []
                )
            }
        }
        if let coordinationError {
            throw typed(coordinationError, "coordinate \(folder.path)")
        }
        let urls: [URL]
        do {
            urls = try result.get()
        } catch {
            throw typed(error, "list \(folder.path)")
        }
        return urls
            .filter { ((try? $0.resourceValues(forKeys: [.isDirectoryKey]))?.isDirectory ?? false) == folders }
            .sorted { $0.lastPathComponent < $1.lastPathComponent }
    }

    /// A Cocoa file error as the matching `FilePickerError`.
    private static func typed(_ error: Error, _ context: String) -> FilePicker.FilePickerError {
        let ns = error as NSError
        guard ns.domain == NSCocoaErrorDomain else {
            return .io("\(context): \(error)")
        }
        switch ns.code {
        case NSFileReadNoSuchFileError, NSFileNoSuchFileError:
            return .notFound("\(context): \(error)")
        case NSFileReadNoPermissionError, NSFileWriteNoPermissionError, NSFileWriteVolumeReadOnlyError:
            return .permissionDenied("\(context): \(error)")
        default:
            return .io("\(context): \(error)")
        }
    }

    private func describe(url: URL) -> (String, UInt64?, String?) {
        let name = url.lastPathComponent
        let attrs = try? FileManager.default.attributesOfItem(atPath: url.path)
        let size = (attrs?[.size] as? NSNumber)?.uint64Value
        var mime: String?
        if #available(iOS 14.0, *) {
            mime = UTType(filenameExtension: url.pathExtension)?.preferredMIMEType
        }
        return (name, size, mime)
    }

    private func present(_ request: Request) async throws -> [URL] {
        // An actor gate rather than a semaphore: blocking a cooperative
        // thread inside `async` code can starve the Swift concurrency pool.
        await launchGate.acquire()
        do {
            let urls = try await presentLocked(request)
            await launchGate.release()
            return urls
        } catch {
            await launchGate.release()
            throw error
        }
    }

    private func presentLocked(_ request: Request) async throws -> [URL] {
        // Save flow: an empty placeholder, named after the sanitised
        // suggestion, inside a temp directory of its own. Exporting it
        // with `asCopy: false` *moves* it to the location the user picks
        // and reports that destination URL — security-scoped and
        // writable — which `open_write` then targets. A copy would leave
        // us holding only the placeholder.
        var export: (dir: URL, file: URL)?
        if case .save(let saveConfig) = request {
            export = try Self.makeSavePlaceholder(suggestedName: saveConfig.suggestedName)
        }
        defer {
            if let export {
                try? FileManager.default.removeItem(at: export.dir)
            }
        }
        let placeholder = export?.file

        return try await withCheckedThrowingContinuation { (cont: CheckedContinuation<[URL], Error>) in
            DispatchQueue.main.async {
                guard let root = Self.topViewController() else {
                    cont.resume(throwing: FilePicker.FilePickerError.backend("no root view controller to present from"))
                    return
                }
                let picker: UIDocumentPickerViewController
                switch request {
                case .save:
                    guard let placeholder else {
                        cont.resume(throwing: FilePicker.FilePickerError.backend("save placeholder missing"))
                        return
                    }
                    if #available(iOS 14.0, *) {
                        picker = UIDocumentPickerViewController(forExporting: [placeholder], asCopy: false)
                    } else {
                        picker = UIDocumentPickerViewController(url: placeholder, in: .moveToService)
                    }
                case .open(let config, let multi):
                    if #available(iOS 14.0, *) {
                        let types = Self.utTypes(from: config.filter)
                        picker = UIDocumentPickerViewController(forOpeningContentTypes: types, asCopy: false)
                    } else {
                        picker = UIDocumentPickerViewController(documentTypes: ["public.item"], in: .open)
                    }
                    picker.allowsMultipleSelection = multi
                case .folder(let config, let multi):
                    if #available(iOS 14.0, *) {
                        picker = UIDocumentPickerViewController(forOpeningContentTypes: [.folder], asCopy: false)
                    } else {
                        picker = UIDocumentPickerViewController(documentTypes: ["public.folder"], in: .open)
                    }
                    picker.allowsMultipleSelection = multi
                    picker.directoryURL = Self.directoryURL(from: config.startDirectoryHint)
                }
                let delegate = FilePickerDelegate(continuation: cont)
                picker.delegate = delegate
                objc_setAssociatedObject(picker, &FilePickerDelegate.assocKey, delegate, .OBJC_ASSOCIATION_RETAIN)
                root.present(picker, animated: true)
            }
        }
    }

    private static func makeSavePlaceholder(suggestedName: String?) throws -> (dir: URL, file: URL) {
        let dir = FileManager.default.temporaryDirectory
            .appendingPathComponent("istmo-file-picker-\(UUID().uuidString)", isDirectory: true)
        do {
            try FileManager.default.createDirectory(at: dir, withIntermediateDirectories: false)
            let file = dir.appendingPathComponent(sanitizedFileName(suggestedName))
            try Data().write(to: file)
            return (dir, file)
        } catch {
            try? FileManager.default.removeItem(at: dir)
            throw FilePicker.FilePickerError.io("create save placeholder: \(error)")
        }
    }

    /// Last path component of `suggested`, so a name like `../../x` or
    /// `a/b` cannot point the placeholder outside its temp directory.
    private static func sanitizedFileName(_ suggested: String?) -> String {
        let cleaned = (suggested ?? "")
            .replacingOccurrences(of: "\0", with: "")
            .replacingOccurrences(of: "/", with: "_")
            .replacingOccurrences(of: ":", with: "_")
        // `URL(fileURLWithPath: "")` is the working directory, whose name
        // would otherwise become the suggestion.
        if cleaned.isEmpty {
            return "untitled"
        }
        let name = URL(fileURLWithPath: cleaned).lastPathComponent
        if name.isEmpty || name == "." || name == ".." || name == "/" {
            return "untitled"
        }
        return name
    }

    /// A `file://` URL or an absolute path as a URL; anything else nil.
    private static func directoryURL(from hint: String?) -> URL? {
        guard let hint, !hint.isEmpty else { return nil }
        if let url = URL(string: hint), url.isFileURL {
            return url
        }
        return hint.hasPrefix("/") ? URL(fileURLWithPath: hint, isDirectory: true) : nil
    }

    @available(iOS 14.0, *)
    private static func utTypes(from filter: FilePicker.FileFilter) -> [UTType] {
        var out: [UTType] = []
        out.append(contentsOf: filter.utiTypes.compactMap(UTType.init(_:)))
        out.append(contentsOf: filter.mimeTypes.compactMap(UTType.init(mimeType:)))
        out.append(contentsOf: filter.extensions.compactMap(UTType.init(filenameExtension:)))
        return out.isEmpty ? [.item] : out
    }

    private static func topViewController() -> UIViewController? {
        // `UIWindowScene.keyWindow` is iOS 15+; `isKeyWindow` keeps iOS 13.
        var top: UIViewController? = UIApplication.shared.connectedScenes
            .compactMap { $0 as? UIWindowScene }
            .flatMap(\.windows)
            .first(where: \.isKeyWindow)?
            .rootViewController
        while let presented = top?.presentedViewController {
            top = presented
        }
        return top
    }

    #else
    public init() {}
    public func pick_file(config: FilePicker.PickConfig) async throws -> FilePicker.PickedFile? {
        throw FilePicker.FilePickerError.unsupportedOperation("file-picker requires UIKit")
    }
    public func pick_files(config: FilePicker.PickConfig) async throws -> [FilePicker.PickedFile] {
        throw FilePicker.FilePickerError.unsupportedOperation("file-picker requires UIKit")
    }
    public func save_file(config: FilePicker.SaveConfig) async throws -> FilePicker.PickedFile? {
        throw FilePicker.FilePickerError.unsupportedOperation("file-picker requires UIKit")
    }
    public func open_read(file: NativeHandleId) async throws -> FilePicker.RawFileHandle {
        throw FilePicker.FilePickerError.unsupportedOperation("file-picker requires UIKit")
    }
    public func open_write(file: NativeHandleId) async throws -> FilePicker.RawFileHandle {
        throw FilePicker.FilePickerError.unsupportedOperation("file-picker requires UIKit")
    }
    public func path(file: NativeHandleId) async throws -> String? {
        throw FilePicker.FilePickerError.unsupportedOperation("file-picker requires UIKit")
    }
    public func pick_folder(config: FilePicker.FolderPickConfig) async throws -> FilePicker.PickedFolder? {
        throw FilePicker.FilePickerError.unsupportedOperation("file-picker requires UIKit")
    }
    public func pick_folders(config: FilePicker.FolderPickConfig) async throws -> [FilePicker.PickedFolder] {
        throw FilePicker.FilePickerError.unsupportedOperation("file-picker requires UIKit")
    }
    public func list_files(folder: NativeHandleId) async throws -> [FilePicker.PickedFile] {
        throw FilePicker.FilePickerError.unsupportedOperation("file-picker requires UIKit")
    }
    public func list_folders(folder: NativeHandleId) async throws -> [FilePicker.PickedFolder] {
        throw FilePicker.FilePickerError.unsupportedOperation("file-picker requires UIKit")
    }
    public func bookmark_folder(folder: NativeHandleId) async throws -> FilePicker.FolderBookmark {
        throw FilePicker.FilePickerError.unsupportedOperation("file-picker requires UIKit")
    }
    public func restore_folder(bookmark: FilePicker.FolderBookmark) async throws -> FilePicker.PickedFolder {
        throw FilePicker.FilePickerError.unsupportedOperation("file-picker requires UIKit")
    }
    public func forget_folder(bookmark: FilePicker.FolderBookmark) async throws {
        throw FilePicker.FilePickerError.unsupportedOperation("file-picker requires UIKit")
    }
    public func create_file(folder: NativeHandleId, name: String, mime_type: String?) async throws -> FilePicker.PickedFile {
        throw FilePicker.FilePickerError.unsupportedOperation("file-picker requires UIKit")
    }
    public func create_folder(parent: NativeHandleId, name: String) async throws -> FilePicker.PickedFolder {
        throw FilePicker.FilePickerError.unsupportedOperation("file-picker requires UIKit")
    }
    public func rename(item: NativeHandleId, name: String) async throws -> String {
        throw FilePicker.FilePickerError.unsupportedOperation("file-picker requires UIKit")
    }
    public func move_to(item: NativeHandleId, folder: NativeHandleId) async throws -> String {
        throw FilePicker.FilePickerError.unsupportedOperation("file-picker requires UIKit")
    }
    public func copy_file(file: NativeHandleId, folder: NativeHandleId) async throws -> FilePicker.PickedFile {
        throw FilePicker.FilePickerError.unsupportedOperation("file-picker requires UIKit")
    }
    public func copy_folder(source: NativeHandleId, folder: NativeHandleId) async throws -> FilePicker.PickedFolder {
        throw FilePicker.FilePickerError.unsupportedOperation("file-picker requires UIKit")
    }
    public func delete(item: NativeHandleId) async throws {
        throw FilePicker.FilePickerError.unsupportedOperation("file-picker requires UIKit")
    }
    public func releaseNativeHandle(_ handleId: UInt64) {}
    #endif
}

#if canImport(UIKit)
/// Access to a security-scoped URL, held while any handle needs it and
/// given back when the last one goes.
private final class SecurityScope {
    let url: URL
    private let active: Bool

    init(_ url: URL) {
        self.url = url
        // `false` for URLs that need no scope (inside the app container).
        active = url.startAccessingSecurityScopedResource()
    }

    deinit {
        if active {
            url.stopAccessingSecurityScopedResource()
        }
    }
}
#endif

/// One picker at a time; waiters resume in FIFO order.
private actor LaunchGate {
    private var busy = false
    private var waiters: [CheckedContinuation<Void, Never>] = []

    func acquire() async {
        if !busy {
            busy = true
            return
        }
        await withCheckedContinuation { waiters.append($0) }
    }

    func release() {
        if waiters.isEmpty {
            busy = false
        } else {
            // Ownership passes straight to the next waiter; `busy` stays set.
            waiters.removeFirst().resume()
        }
    }
}

#if canImport(UIKit)
private final class FilePickerDelegate: NSObject, UIDocumentPickerDelegate {
    static var assocKey: UInt8 = 0
    private let continuation: CheckedContinuation<[URL], Error>
    private var resumed = false

    init(continuation: CheckedContinuation<[URL], Error>) {
        self.continuation = continuation
    }

    func documentPicker(_ controller: UIDocumentPickerViewController, didPickDocumentsAt urls: [URL]) {
        guard !resumed else { return }
        resumed = true
        continuation.resume(returning: urls)
    }

    func documentPickerWasCancelled(_ controller: UIDocumentPickerViewController) {
        guard !resumed else { return }
        resumed = true
        continuation.resume(returning: [])
    }
}
#endif
