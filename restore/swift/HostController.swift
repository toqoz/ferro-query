import Foundation
import Observation

/// Serialize ownership changes, including rapid A -> B -> A transitions.
/// A superseded request that acquired a lease closes it before its successor opens.
@MainActor @Observable
final class HostController<Navigation: Codable & Equatable & Sendable> {
    typealias Session = Restoration<Navigation>
    private(set) var owner: String?
    private(set) var session: Session?
    private(set) var error: (any Error)?
    @ObservationIgnored private var tail: Task<Void, Never>?
    @ObservationIgnored private var generation = 0

    func transition(owner: String, disposition: Session.CloseDisposition,
                    open: @escaping @MainActor () async throws -> Session) -> Task<Void, Never> {
        begin(owner: owner, disposition: self.owner == owner ? .save : disposition, open: open)
    }

    func stop() {
        _ = begin(owner: nil, disposition: .save, open: nil)
    }

    private func begin(owner: String?, disposition: Session.CloseDisposition,
                       open: (@MainActor () async throws -> Session)?) -> Task<Void, Never> {
        generation += 1
        let token = generation
        let previous = tail
        let outgoing = session
        self.owner = owner
        session = nil
        error = nil
        let work = Task {
            await previous?.value
            await outgoing?.close(disposition)
            guard token == generation, let open else { return }
            do {
                let next = try await open()
                guard token == generation else {
                    await next.close()
                    return
                }
                session = next
            } catch {
                guard token == generation else { return }
                self.error = error
            }
        }
        tail = work
        return work
    }
}
