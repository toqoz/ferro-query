import uniffi.whit_catalog.*

fun main() {
    checkLoading()
    checkRows()
    checkReactive()
    checkCommands()
    checkWorkers()
    checkStartup()
    checkPaging()
    checkPosition()
    checkForward()
    checkDirectory()
    checkManualModel()
    SearchStore(8u).use { catalog ->
        val a = catalog.observe("ru", 0u, true)
        check(catalog.runOne())
        val initial = a.snapshot(null)!!
        check(initial.payload == SearchPayload.Updated(listOf("Ruby", "Rust")))
        check(initial.phase == SearchPhase.IDLE)
        val revision = initial.revision!!

        a.setKey("rust")
        val b = catalog.observe("rust", 0u, true)
        val pending = a.snapshot(revision)!!
        check(pending.previous && pending.payload == SearchPayload.Unchanged)
        check(b.snapshot(null)?.payload == SearchPayload.Missing)
        check(catalog.runOne() && !catalog.runOne())
        check(catalog.takeChanged().toSet() == setOf(a.token(), b.token()))

        val current = b.snapshot(null)!!
        check(current.payload == SearchPayload.Updated(listOf("Rust")))
        check(a.snapshot(revision)?.payload == current.payload)
        catalog.refresh()
        check(catalog.runOne())
        check(b.snapshot(current.revision)?.payload == SearchPayload.Unchanged)
        check(b.snapshot(null)?.payload == current.payload)

        a.setKey("x".repeat(65))
        check(catalog.runOne())
        val failed = a.snapshot(current.revision)!!
        check(failed.previous && failed.error == SearchFailure.PREFIX_TOO_LONG)
        check(failed.payload == SearchPayload.Unchanged)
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
            check(warm.snapshot(null)?.payload == SearchPayload.Updated(listOf("Swift")))
            check(!catalog.runOne())
            warm.unsubscribe()
        }
    }
    println("Kotlin bridge passed")
}
