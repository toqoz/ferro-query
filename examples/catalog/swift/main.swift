let catalog = SearchStore(idleLimit: 8)
let a = catalog.observe(key: "ru", debounceMs: 0, keepPrevious: true)
precondition(catalog.runOne())
let initial = a.snapshot(applied: nil)!
precondition(initial.payload == .updated(value: ["Ruby", "Rust"]))
precondition(initial.phase == .idle)
let revision = initial.revision!

a.setKey(key: "rust")
let b = catalog.observe(key: "rust", debounceMs: 0, keepPrevious: true)
let pending = a.snapshot(applied: revision)!
precondition(pending.previous && pending.payload == .unchanged)
precondition(b.snapshot(applied: nil)?.payload == .missing)
precondition(catalog.runOne() && !catalog.runOne())
precondition(Set(catalog.takeChanged()) == Set([a.token(), b.token()]))

let current = b.snapshot(applied: nil)!
precondition(current.payload == .updated(value: ["Rust"]))
precondition(a.snapshot(applied: revision)?.payload == current.payload)
catalog.refresh()
precondition(catalog.runOne())
precondition(b.snapshot(applied: current.revision)?.payload == .unchanged)
precondition(b.snapshot(applied: nil)?.payload == current.payload)

a.setKey(key: String(repeating: "x", count: 65))
precondition(catalog.runOne())
let failed = a.snapshot(applied: current.revision)!
precondition(failed.previous && failed.error == .prefixTooLong && failed.payload == .unchanged)
a.unsubscribe()
b.unsubscribe()
catalog.refresh()
precondition(a.snapshot(applied: nil) == nil)
precondition(catalog.takeChanged().isEmpty && catalog.wakeAfterMs() == nil)
precondition(catalog.prefetch(key: "sw"))
precondition(catalog.runOne())
let warm = catalog.observe(key: "sw", debounceMs: 0, keepPrevious: false)
precondition(warm.snapshot(applied: nil)?.payload == .updated(value: ["Swift"]))
precondition(!catalog.runOne())
warm.unsubscribe()
print("Swift bridge passed")
try await checkReactive()
try await checkCommands()
await checkWorkers()
try await checkStartup()
try await checkPaging()
try await checkPosition()
try await checkForward()
checkDirectory()
try await checkManualModel()
try await checkLoading()
#if canImport(SwiftUI) || WHIT_OBSERVATION
checkObservation()
#endif
