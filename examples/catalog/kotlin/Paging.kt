import ferro.query.*
import kotlinx.coroutines.*
import kotlinx.coroutines.flow.*
import uniffi.ferro_catalog.FeedStore
import uniffi.ferro_catalog.FeedQueries
import uniffi.ferro_catalog.FeedPageError

fun checkPaging() = runBlocking {
    withTimeout(10_000) {
        FeedStore(0u).use { store ->
            val ranges = MutableSharedFlow<Viewport>(replay = 1)
            val queries = FeedQueries(this, store)
            try {
                val pages = queries.observe(10_000u, ranges) { it.toLong() }
                var forward = true
                var previous: QueryResult<List<UInt>, FeedPageError>? = null
                pages.filter { it.revision != null }.distinctUntilChangedBy { it.revision }.first { rows ->
                    check(rows.data!!.size == 250)
                    previous?.let { last ->
                        val edge = if (forward) last.data!!.last() else last.data!!.first()
                        check(edge in rows.data!!)
                        check(if (forward) rows.data!!.first() > last.data!!.first()
                              else rows.data!!.first() < last.data!!.first())
                    }
                    if (!rows.window!!.hasAfter) {
                        check(rows.data!!.last() == 9999u)
                        forward = false
                    }
                    if (!forward && !rows.window!!.hasBefore) {
                        check(rows.data!!.first() == 0u)
                        return@first true
                    }
                    previous = rows
                    val start = if (forward) 230u else 5u
                    ranges.emit(Viewport(rows.revision!!, start.toInt(), start.toInt() + 10))
                    false
                }
            } finally {
                queries.stop()
                store.refresh()
                check(!store.runOne())
            }
        }
    }
    println("Kotlin paging passed")
}
