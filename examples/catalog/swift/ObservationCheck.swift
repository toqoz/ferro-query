#if canImport(SwiftUI) || FERRO_OBSERVATION
import Observation
import Dispatch

@MainActor
func checkObservation() {
    let model = SearchQueries(SearchStore(idleLimit: 0)).observed("r")
    let rows = DispatchSemaphore(value: 0)
    let status = DispatchSemaphore(value: 0)
    model.apply(.init(revision: 1, data: ["Rust"], error: nil, isFetching: false, isPreviousData: false))
    _ = withObservationTracking { model.data } onChange: { rows.signal() }
    _ = withObservationTracking { model.isFetching } onChange: { status.signal() }
    model.apply(.init(revision: 1, data: ["Rust"], error: .prefixTooLong, isFetching: true, isPreviousData: true))
    precondition(status.wait(timeout: .now()) == .success)
    precondition(rows.wait(timeout: .now()) == .timedOut)
    // The consumer skipped revision 2, but the latest frame carries a full value.
    model.apply(.init(revision: 3, data: ["Ruby"], error: nil, isFetching: false, isPreviousData: false))
    precondition(rows.wait(timeout: .now()) == .success && model.data == ["Ruby"])
    model.apply(.init(revision: nil, data: nil, error: nil, isFetching: true, isPreviousData: false))
    precondition(model.data == nil)
    print("Swift observation passed")
}
#endif
