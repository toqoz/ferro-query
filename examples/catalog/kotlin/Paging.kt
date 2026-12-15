import ferro.query.*
import kotlinx.coroutines.*
import kotlinx.coroutines.flow.*
import uniffi.ferro_catalog.FeedStore
import uniffi.ferro_catalog.FeedPageError

fun checkPaging() = runBlocking {
    withTimeout(10_000) {
        FeedStore(0u).use { store ->
            val ranges = MutableSharedFlow<Viewport>(replay = 1)
            val driver = QueryDriver(this, store::runOne, store::wakeAfterMs, store::takeChanged)
            try {
                val pages = store.pagesFor(driver, 10_000u, ranges)
                var forward = true
                var previous: PageSlice<UInt, FeedPageError>? = null
                pages.filter { it.revision != null }.distinctUntilChangedBy { it.revision }.first { rows ->
                    check(rows.items.size == 250)
                    previous?.let { last ->
                        val edge = if (forward) last.items.last() else last.items.first()
                        check(edge in rows.items)
                        check(if (forward) rows.items.first() > last.items.first()
                              else rows.items.first() < last.items.first())
                    }
                    if (!rows.hasAfter) {
                        check(rows.items.last() == 9999u)
                        forward = false
                    }
                    if (!forward && !rows.hasBefore) {
                        check(rows.items.first() == 0u)
                        return@first true
                    }
                    previous = rows
                    val start = if (forward) 230u else 5u
                    ranges.emit(Viewport(rows.revision!!, start.toInt(), start.toInt() + 10))
                    false
                }
            } finally {
                driver.stop()
                store.refresh()
                check(!store.runOne())
            }
        }
    }
    println("Kotlin paging passed")
}
