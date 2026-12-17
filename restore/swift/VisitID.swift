import Foundation

/// Identity of a presentation. Make a fresh ID when opening a screen, even if
/// the same item is already open somewhere else.
public struct VisitID: Hashable, Codable, Sendable {
    private let id: UUID

    public init() { id = UUID() }

    public init(from decoder: Decoder) throws {
        id = try decoder.singleValueContainer().decode(UUID.self)
    }

    public func encode(to encoder: Encoder) throws {
        (encoder.userInfo[.visits] as? Visits)?.record(self)
        var container = encoder.singleValueContainer()
        try container.encode(id)
    }
}

private extension CodingUserInfoKey {
    static let visits = CodingUserInfoKey(rawValue: "dev.whit.restore.visits")!
}

/// Each synchronous encoding owns one collector. Only visits present in the
/// navigation payload are eligible to restore fields, including hidden tabs.
private final class Visits: @unchecked Sendable {
    // JSONEncoder requires Sendable user info. All mutable state uses this lock.
    private let lock = NSLock()
    private var visits: Set<VisitID> = []

    var ids: Set<VisitID> { lock.withLock { visits } }
    func record(_ id: VisitID) { lock.withLock { _ = visits.insert(id) } }
}

struct EncodedNavigation {
    let data: Data
    let owners: Set<VisitID>

    init(_ navigation: some Encodable) throws {
        let encoder = JSONEncoder()
        encoder.outputFormatting = .sortedKeys
        let visits = Visits()
        encoder.userInfo[.visits] = visits
        data = try encoder.encode(navigation)
        owners = visits.ids
    }
}
