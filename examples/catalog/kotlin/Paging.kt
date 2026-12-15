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
                val initial = queries.observe(10_000u, emptyFlow(), anchor = 500u) { it }
                    .first { it.revision != null }
                check(initial.data!![initial.window!!.anchorIndex!!] == 500u)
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

fun checkForward() = runBlocking {
    withTimeout(5_000) {
        uniffi.ferro_catalog.RecentStore(1u).use { store ->
            val queries = uniffi.ferro_catalog.RecentQueries(this, store)
            try {
                val ranges = MutableSharedFlow<Viewport>(replay = 1)
                var end = 0
                queries.observe(225u, ranges) { it }.filter { it.revision != null }
                    .distinctUntilChangedBy { it.revision }.first { frame ->
                        val rows = frame.data!!
                        end = minOf(end + 50, 225)
                        val start = maxOf(0, ((end - 1) / 50 - 2) * 50)
                        check(rows == (start until end).map { it.toUInt() })
                        if (end < 225) ranges.emit(Viewport(frame.revision!!, rows.size - 1, rows.size))
                        !frame.window!!.hasAfter
                    }
                check(end == 225 && store.edgeWaits() == 4uL)
            } finally { queries.stop() }
        }
    }
    println("Kotlin continuation tokens passed")
}
