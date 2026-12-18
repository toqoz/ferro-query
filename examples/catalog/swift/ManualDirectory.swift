#if canImport(WhitQuery)
import WhitQuery
#endif

// A direct UniFFI reader for comparing the same list and rendering code.
@MainActor
final class ManualDirectory {
    private let session: CatalogSession
    private var reload: (() -> Void)?
    init(_ session: CatalogSession) { self.session = session }
    func refresh() { reload?() }

    func observed() -> DirectoryModel {
        DirectoryModel(key: "") { [self] initial in
            let (values, output) = AsyncStream<DirectoryModel.Frame>.makeStream(bufferingPolicy: .bufferingNewest(1))
            var filter = initial
            var current: DirectoryRows?
            var top: UInt32? = initial.isEmpty ? 100500 : nil
            let (requests, input) = AsyncStream<(String, UInt32?)>.makeStream(bufferingPolicy: .bufferingNewest(1))
            let worker = Task { [session] in
                for await (text, anchor) in requests {
                    let rows = await Task.detached(priority: .userInitiated) {
                        session.manualWindow(filter: text, anchor: anchor)
                    }.value
                    guard !Task.isCancelled, text == filter else { continue }
                    current = rows
                    let window = QueryWindow(anchorIndex: rows.anchorIndex.map(Int.init),
                                             hasBefore: rows.hasBefore, hasAfter: rows.hasAfter)
                    output.yield(QueryFrame(revision: rows.revision, data: rows.items, error: nil,
                                            isFetching: false, isPreviousData: false, window: window))
                }
            }
            let subscription = Subscription(values: values) {
                input.finish()
                worker.cancel()
                output.finish()
            }
            reload = { input.yield((filter, top)) }
            reload?()
            return QuerySession(subscription: subscription, setKey: { next in
                filter = next
                current = nil
                top = nil
                input.yield((filter, nil))
            }, visible: { revision, range in
                guard let rows = current, rows.revision == revision, range.upperBound <= rows.items.count else { return }
                top = range.lowerBound == 0 && !rows.hasBefore ? nil : rows.items[range.lowerBound].id
                if (rows.hasBefore && range.lowerBound <= 15) ||
                    (rows.hasAfter && rows.items.count - range.upperBound <= 15) {
                    current = nil
                    input.yield((filter, rows.items[range.lowerBound + range.count / 2].id))
                }
            })
        }
    }
}
