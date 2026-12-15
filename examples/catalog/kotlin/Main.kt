import uniffi.ferro_catalog.*

fun main() {
    checkReactive()
    checkPaging()
    Catalog().use { catalog ->
        val a = catalog.observe("ru", 0u, true)
        check(catalog.runOne())
        val initial = a.snapshot(null)!!
        check(initial.results == Results.Updated(listOf("Ruby", "Rust")))
        check(initial.phase == SearchPhase.IDLE)
        val revision = initial.revision!!

        a.setPrefix("rust")
        val b = catalog.observe("rust", 0u, true)
        val pending = a.snapshot(revision)!!
        check(pending.previous && pending.results == Results.Unchanged)
        check(b.snapshot(null)?.results == Results.Missing)
        check(catalog.runOne() && !catalog.runOne())
        check(catalog.takeChanged().toSet() == setOf(a.token(), b.token()))

        val current = b.snapshot(null)!!
        check(current.results == Results.Updated(listOf("Rust")))
        check(a.snapshot(revision)?.results == current.results)
        catalog.refresh()
        check(catalog.runOne())
        check(b.snapshot(current.revision)?.results == Results.Unchanged)
        check(b.snapshot(null)?.results == current.results)

        a.unsubscribe()
        b.unsubscribe()
        catalog.refresh()
        check(a.snapshot(null) == null)
        check(catalog.takeChanged().isEmpty() && catalog.wakeAfterMs() == null)
        a.close()
        b.close()

        check(catalog.prefetch("sw"))
        check(catalog.runOne())
        catalog.observe("sw", 0u, false).use { warm ->
            check(warm.snapshot(null)?.results == Results.Updated(listOf("Swift")))
            check(!catalog.runOne())
            warm.unsubscribe()
        }
    }
    println("Kotlin bridge passed")
}
