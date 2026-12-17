import Foundation
import Testing
@testable import WhitRestore

private struct DirectRoute: Codable, Sendable {
    let visit: VisitID
    init(visit: VisitID) { self.visit = visit }
    init(from decoder: Decoder) throws {
        visit = try decoder.singleValueContainer().decode(VisitID.self)
    }
    func encode(to encoder: Encoder) throws {
        var container = encoder.singleValueContainer()
        try container.encode(visit)
    }
}

private struct OpaqueRoute: Codable, Sendable {
    let visit: VisitID
    init(visit: VisitID) { self.visit = visit }
    init(from decoder: Decoder) throws {
        let data = try decoder.singleValueContainer().decode(Data.self)
        visit = try JSONDecoder().decode(VisitID.self, from: data)
    }
    func encode(to encoder: Encoder) throws {
        let data = try JSONEncoder().encode(visit)
        var container = encoder.singleValueContainer()
        try container.encode(data)
    }
}

@MainActor
struct DiagnosticsTests {
    @Test func customEncodingMustUseTheSuppliedEncoder() throws {
        let visit = VisitID()
        let direct = try EncodedNavigation(DirectRoute(visit: visit))
        #expect(direct.owners == [visit])
        #expect(try JSONDecoder().decode(DirectRoute.self, from: direct.data).visit == visit)
        let opaque = try EncodedNavigation(OpaqueRoute(visit: visit))
        #expect(opaque.owners.isEmpty)
        #expect(try JSONDecoder().decode(OpaqueRoute.self, from: opaque.data).visit == visit)
    }

    #if DEBUG
    @Test func differentTypesWarnOnceButSharedKeysAndExplicitNilDoNot() {
        var warnings = [String]()
        let scope = VisitScope(diagnostic: { warnings.append($0) })
        scope["shared", default: ""] = "value"
        #expect(scope["shared", default: ""] == "value")
        #expect(warnings.isEmpty)
        #expect(scope["shared", default: 0] == 0)
        #expect(scope["shared", default: 1] == 1)
        scope["shared", default: 0] = 2
        #expect(warnings.count == 1)
        let fallback: Int? = 4
        scope["optional", default: fallback] = nil
        #expect(scope["optional", default: fallback] == nil)
        #expect(warnings.count == 1)
    }

    @Test func failedDecodeWarnsOnceAndCanBeReplaced() throws {
        var warnings = [String]()
        let bytes = try JSONEncoder().encode("old type")
        let scope = VisitScope(["field": .bytes(bytes)], diagnostic: { warnings.append($0) })
        #expect(scope["field", default: 5] == 5)
        #expect(scope["field", default: 6] == 6)
        #expect(warnings.count == 1)
        scope["field", default: 0] = 9
        #expect(scope["field", default: 0] == 9)
        #expect(warnings.count == 1)
    }
    #endif
}
