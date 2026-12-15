import ferro.query.QueryDriver
import kotlinx.coroutines.*
import kotlinx.coroutines.flow.*
import uniffi.ferro_catalog.*

private data class PageState(val rows: FeedRows?)

fun checkPaging() = runBlocking {
    withTimeout(10_000) {
        FeedStore(0u).use { store ->
            val feed = store.observe(10_000u)
            val driver = QueryDriver(this, store::runOne, store::wakeAfterMs, store::takeChanged)
            try {
                val pages = driver.observe<Feed, PageState>(
                    open = { feed },
                    token = { it.token() },
                    read = { f, last ->
                        f.snapshot(last?.rows?.revision)?.let {
                            check(it.error == null)
                            PageState(it.updated ?: last?.rows)
                        }
                    },
                    release = { it.unsubscribe() },
                )
                var forward = true
                var previous: FeedRows? = null
                pages.mapNotNull { it.rows }.distinctUntilChangedBy { it.revision }.first { rows ->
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
                    check(feed.visible(rows.revision, start, start + 10u))
                    driver.wake()
                    false
                }
            } finally {
                driver.stop()
                feed.close()
            }
        }
    }
    println("Kotlin paging passed")
}
