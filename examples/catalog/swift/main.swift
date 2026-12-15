let catalog = Catalog()
let a = catalog.observe(prefix: "ru", debounceMs: 0, keepPrevious: true)
precondition(catalog.runOne())
let initial = a.snapshot(applied: nil)!
precondition(initial.results == .updated(items: ["Ruby", "Rust"]))
precondition(initial.phase == .idle)
let revision = initial.revision!

a.setPrefix(prefix: "rust")
let b = catalog.observe(prefix: "rust", debounceMs: 0, keepPrevious: true)
let pending = a.snapshot(applied: revision)!
precondition(pending.previous && pending.results == .unchanged)
precondition(b.snapshot(applied: nil)?.results == .missing)
precondition(catalog.runOne() && !catalog.runOne())
precondition(Set(catalog.takeChanged()) == Set([a.token(), b.token()]))

let current = b.snapshot(applied: nil)!
precondition(current.results == .updated(items: ["Rust"]))
precondition(a.snapshot(applied: revision)?.results == current.results)
catalog.refresh()
precondition(catalog.runOne())
precondition(b.snapshot(applied: current.revision)?.results == .unchanged)
precondition(b.snapshot(applied: nil)?.results == current.results)

a.unsubscribe()
b.unsubscribe()
catalog.refresh()
precondition(a.snapshot(applied: nil) == nil)
precondition(catalog.takeChanged().isEmpty && catalog.wakeAfterMs() == nil)
precondition(catalog.prefetch(prefix: "sw"))
precondition(catalog.runOne())
let warm = catalog.observe(prefix: "sw", debounceMs: 0, keepPrevious: false)
precondition(warm.snapshot(applied: nil)?.results == .updated(items: ["Swift"]))
precondition(!catalog.runOne())
warm.unsubscribe()
print("Swift bridge passed")
try await checkReactive()
await checkPaging()
