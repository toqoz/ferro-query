import kotlinx.coroutines.*
import kotlinx.coroutines.flow.*
import uniffi.ferro_catalog.*

fun checkCommands() = runBlocking {
    withTimeout(10_000) {
        CatalogSession().use { session ->
            val searches = session.searches()
            val feeds = session.feeds()
            val search = SearchQueries(this, searches)
            val feed = FeedQueries(this, feeds)
            val create = session.add()
            val delete = session.remove()
            val details = session.details()
            val detail = DetailQueries(this, details)
            val rename = session.rename()
            try {
                coroutineScope {
                    val add = AddProductAction(create)
                    val remove = RemoveProductAction(delete)
                    val names = search.observe(MutableStateFlow("")).stateIn(this)
                    val ids = feed.observe(0u, emptyFlow()) { it }.stateIn(this)
                    suspend fun expect(values: List<String>, keys: List<UInt>) {
                        names.first { it.data == values }
                        ids.first { it.data == keys && it.revision != null }
                    }
                    expect(emptyList(), emptyList())
                    val first = async(start = CoroutineStart.UNDISPATCHED) { add(" Rust ") }
                    check(add.isRunning.value)
                    check(add("Other") == AddProductOutcome.Busy)
                    check(first.await() == AddProductOutcome.Success("Rust"))
                    expect(listOf("Rust"), listOf(1u))
                    check(add("Rust") == AddProductOutcome.Failed(WriteFailure.DUPLICATE))
                    check(add.error.value == WriteFailure.DUPLICATE && !add.isRunning.value)
                    detail.setPaused(true)
                    val item = detail.observe(MutableStateFlow(1u), placeholder = "Summary").stateIn(this)
                    check(item.value.isPlaceholderData && item.value.data == "Summary")
                    detail.setPaused(false)
                    item.first { !it.isPlaceholderData && it.data == "Rust" }
                    check(RenameProductAction(rename)(Rename(1u, "Ruby")) == RenameProductOutcome.Success)
                    expect(listOf("Ruby"), listOf(1u))
                    item.first { it.data == "Ruby" }
                    check(remove("Ruby") == RemoveProductOutcome.Success)
                    expect(emptyList(), emptyList())
                    check(add("Swift") == AddProductOutcome.Success("Swift"))
                    check(add.error.value == null)
                    expect(listOf("Swift"), listOf(2u))
                    coroutineContext.cancelChildren()
                }
            } finally {
                detail.stop()
                details.close()
                rename.close()
                search.stop()
                feed.stop()
                create.close()
                delete.close()
                searches.close()
                feeds.close()
            }
        }
    }
    println("Kotlin command updates passed")
}
