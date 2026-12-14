// `FileHandle` over a descriptor, for natives that pump a socket the Rust
// side created (the flow-proxy bridge).

public final class FileHandle: NSObject, @unchecked Sendable {
    public init(fileDescriptor fd: Int32, closeOnDealloc closeopt: Bool) {}
    public var fileDescriptor: Int32 { -1 }
    public var availableData: Data { Data() }
    public var readabilityHandler: (@Sendable (FileHandle) -> Void)?
    public func write(contentsOf data: Data) throws {}
    public func close() throws {}
}
