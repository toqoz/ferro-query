import ferro.query.QueryDriver
import kotlinx.coroutines.*
import kotlinx.coroutines.flow.*
import uniffi.ferro_catalog.*

private data class PageState(val rows: Rows?)

fun checkPaging() = runBlocking {
    withTimeout(10_000) {
        Feed().use { feed ->
            val driver = QueryDriver(this, feed::runOne, { null }, feed::takeChanged)
            try {
                val pages = driver.observe<Feed, PageState>(
                    open = { feed },
                    token = { it.token() },
                    read = { f, last -> PageState(f.rows(last?.rows?.revision) ?: last?.rows) },
                    release = { it.unsubscribe() },
                )
                var forward = true
                var previous: Rows? = null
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
            }
        }
    }
    println("Kotlin paging passed")
}
