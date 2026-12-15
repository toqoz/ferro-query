import ferro.query.*
import kotlinx.coroutines.flow.Flow
import uniffi.ferro_catalog.*

fun FeedStore.pagesFor(driver: QueryDriver, count: UInt, ranges: Flow<Viewport>) =
    driver.pages<Feed, UInt, FeedPageError>(
        ranges = ranges,
        open = { observe(count) },
        token = { it.token() },
        visible = { feed, range ->
            feed.visible(range.revision, range.start.toUInt(), range.end.toUInt())
        },
        read = { feed, last ->
            feed.snapshot(last?.revision)?.let { snapshot ->
                val rows = snapshot.updated
                val cached = last?.takeIf { it.revision == snapshot.revision }
                PageSlice(
                    snapshot.revision,
                    rows?.items ?: cached?.items.orEmpty(),
                    snapshot.loading,
                    snapshot.error,
                    rows?.hasBefore ?: cached?.hasBefore ?: false,
                    rows?.hasAfter ?: cached?.hasAfter ?: false,
                    if (rows != null) rows.anchorIndex?.toInt() else cached?.anchorIndex,
                )
            }
        },
        release = { it.unsubscribe(); it.close() },
    )
