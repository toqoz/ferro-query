import Foundation
import Testing
@testable import WhitRestore

struct SavePolicyTests {
    private let start = ContinuousClock.now
    private let policy = SavePolicy(debounce: .seconds(3), maximumDelay: .seconds(5),
                                    retryDelays: [.seconds(1), .seconds(2), .seconds(4)])

    @Test func quietPeriodNeverExtendsTheFirstEditsLimit() {
        let first = policy.transition(.fieldChanged, at: start).state
        let quiet = start + .seconds(3)
        #expect(first.deadline == quiet)
        #expect(first.transition(.timer, at: quiet).state.write?.revision == 1)

        let edited = first.transition(.fieldChanged, at: start + .seconds(2)).state
        let again = edited.transition(.fieldChanged, at: start + .seconds(4)).state
        let limit = start + .seconds(5)
        #expect(again.deadline == limit)
        let early = again.transition(.timer, at: limit - .nanoseconds(1)).state
        #expect(early == again)
        let due = again.transition(.timer, at: limit).state
        #expect(due.write?.revision == 3)
        #expect(due.deadline == nil)
    }

    @Test func aDueChangeBehindAWriteCannotBePostponed() {
        let writing = policy.transition(.navigationChanged, at: start).state
        let queued = writing.transition(.navigationChanged, at: start + .seconds(1)).state
        let edited = queued.transition(.fieldChanged, at: start + .seconds(2)).state
        #expect(edited.write?.revision == 1)
        #expect(edited.deadline == nil)
        let completed = edited.transition(.completed(.saved), at: start + .seconds(2))
        #expect(completed.report == .unchanged)
        #expect(completed.state.write?.revision == 3)
    }

    @Test func joiningTheSharedRetryDoesNotGrantAnotherOne() {
        let first = policy.transition(.navigationChanged, at: start).state
        let joined = first.transition(.flush, at: start).state
        let edited = joined.transition(.fieldChanged, at: start).state
        let retry = edited.transition(.completed(.ioFailure), at: start).state
        #expect(retry.write?.kind == .sharedRetry)
        #expect(retry.write?.revision == 2)
        #expect(retry.transition(.flush, at: start).state == retry)

        var state = retry
        var now = start
        for seconds in [1, 2, 4] {
            let waiting = state.transition(.completed(.ioFailure), at: now).state
            let wake = now + .seconds(seconds)
            #expect(waiting.deadline == wake)
            now = wake
            state = waiting.transition(.timer, at: now).state
            #expect(state.write?.kind == .automatic)
        }
        let exhausted = state.transition(.completed(.ioFailure), at: now)
        #expect(exhausted.report == .failed)
        #expect(exhausted.state.deadline == nil)
        #expect(exhausted.state.write == nil)
        #expect(exhausted.state.transition(.flush, at: now).state.write?.retries == 0)
    }

    @Test func editsDuringBackoffReplaceTheSnapshotWithoutMovingTheDeadline() {
        let writing = policy.transition(.navigationChanged, at: start).state
        let failed = writing.transition(.completed(.ioFailure), at: start).state
        let edited = failed.transition(.fieldChanged, at: start + .milliseconds(500)).state
        let wake = start + .seconds(1)
        #expect(edited.deadline == wake)
        #expect(edited.transition(.timer, at: wake).state.write?.revision == 2)
    }

    @Test func invalidNavigationSurvivesAnOlderCompletion() {
        let writing = policy.transition(.navigationChanged, at: start).state
        let invalid = writing.transition(.invalidNavigation, at: start)
        #expect(invalid.report == .failed)
        let old = invalid.state.transition(.completed(.saved), at: start)
        #expect(old.report == .unchanged)
        #expect(old.state.deadline == nil)
        #expect(old.state.write == nil)
        let manual = old.state.transition(.flush, at: start).state
        #expect(manual.write?.revision == 2)
        let failed = manual.transition(.completed(.encodingFailure), at: start)
        #expect(failed.report == .failed)
        #expect(failed.state.deadline == nil)
        #expect(failed.state.write == nil)
    }

    @Test func validNavigationAfterEncodingFailureHasAFreshRetryBudget() {
        let single = SavePolicy(debounce: .zero, maximumDelay: .zero, retryDelays: [.seconds(1)])
        let writing = single.transition(.navigationChanged, at: start).state
        let backoff = writing.transition(.completed(.ioFailure), at: start).state
        let now = start + .seconds(1)
        let retry = backoff.transition(.timer, at: now).state
        #expect(retry.write?.retries == 1)

        // The last retry is still running as navigation first fails to
        // encode and then becomes valid again. Its failure belongs to v1.
        let invalid = retry.transition(.invalidNavigation, at: now).state
        let valid = invalid.transition(.navigationChanged, at: now).state
        let failure = valid.transition(.completed(.ioFailure), at: now)
        #expect(failure.report == .unchanged)
        let wake = now + .seconds(1)
        #expect(failure.state.deadline == wake)
        #expect(failure.state.transition(.timer, at: wake).state.write?.revision == 3)
    }

    @Test func closeAbsorbsLateCompletionsAndTimers() {
        let pending = policy.transition(.fieldChanged, at: start).state
        let writing = pending.transition(.flush, at: start).state
        let retry = writing.transition(.completed(.ioFailure), at: start).state
        for state in [pending, writing, retry] {
            let closed = state.transition(.close, at: start).state
            #expect(closed.write == nil)
            #expect(closed.deadline == nil)
            let events: [SavePolicy.Event] = [.timer, .flush, .completed(.ioFailure),
                                              .completed(.saved), .fieldChanged, .navigationChanged]
            for event in events {
                let late = closed.transition(event, at: start + .seconds(60))
                #expect(late.state == closed)
                #expect(late.report == .unchanged)
            }
        }
    }
}
