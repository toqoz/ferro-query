/// An opt-in checkpoint for a seekable query. The versioned cursor and filter
/// token is made and validated by Rust; the offset is in native SwiftUI points.
public struct QueryPosition: Codable, Sendable, Equatable {
    public let token: String
    public let offset: Double
    public let layout: String

    public init(token: String, offset: Double, layout: String) {
        self.token = token
        self.offset = offset
        self.layout = layout
    }

    public func offset(in layout: String, exact: Bool) -> Double {
        exact && self.layout == layout && offset.isFinite ? max(0, offset) : 0
    }
}
