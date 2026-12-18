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
    @ObservationIgnored private var current: Request?

    // Only the immediate successor decides how to close this request's session,
    // even if several owner changes arrive while open() is suspended.
    @MainActor private final class Request {
        var closeDisposition: Session.CloseDisposition?
    }

    func transition(owner: String, disposition: Session.CloseDisposition,
                    open: @escaping @MainActor () async throws -> Session) -> Task<Void, Never> {
        begin(owner: owner, disposition: self.owner == owner ? .save : disposition, open: open)
    }

    func stop() {
        _ = begin(owner: nil, disposition: .save, open: nil)
    }

    private func begin(owner: String?, disposition: Session.CloseDisposition,
                       open: (@MainActor () async throws -> Session)?) -> Task<Void, Never> {
        current?.closeDisposition = disposition
        let request = Request()
        current = request
        let previous = tail
        let outgoing = session
        self.owner = owner
        session = nil
        error = nil
        let work = Task {
            await previous?.value
            await outgoing?.close(disposition)
            guard request.closeDisposition == nil, let open else { return }
            do {
                let next = try await open()
                if let disposition = request.closeDisposition {
                    await next.close(disposition)
                    return
                }
                session = next
            } catch {
                guard request.closeDisposition == nil else { return }
                self.error = error
            }
        }
        tail = work
        return work
    }
}
