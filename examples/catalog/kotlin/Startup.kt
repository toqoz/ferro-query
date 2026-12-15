import ferro.query.*
import java.io.File
import kotlinx.coroutines.*
import kotlinx.coroutines.flow.*
import uniffi.ferro_catalog.*

private fun File.restoreRows(): List<UInt>? {
    if (length() > 4096) return null
    val rows = readLines().map { it.toUIntOrNull() ?: return null }
    return rows.takeIf { it.size <= 250 && it.distinct().size == it.size }
}

fun checkStartup() = runBlocking {
    val file = File.createTempFile("feed", ".rows")
    try {
        file.writeText("77")
        checkRestoration(file)
    } finally { file.delete() }
}

private suspend fun checkRestoration(file: File) {
    withTimeout(5000) {
        val ready = CompletableDeferred<Unit>()
        val cached = listOf(77u)
        val failed = deferredQuery<List<UInt>, FeedPageError>(restore = { file.restoreRows() }) {
            error("locked")
        }.last()
        check(failed.isPlaceholderData && failed.data == cached && failed.startupError != null)
        FeedStore(0u).use { store ->
            val pages = FeedQueries(this, store)
            try {
                coroutineScope {
                    val filters = MutableStateFlow(3u)
                    val state = deferredQuery(restore = { file.restoreRows() }) {
                        ready.await()
                        pages.observeFilters(filters, emptyFlow(), keepPrevious = true, debounceMs = 80u) { it }
                    }.stateIn(this)
                    state.first { it.isPlaceholderData && it.data == cached }
                    check(store.observerCount() == 0uL)
                    ready.complete(Unit)
                    state.first { it.data == listOf(0u, 1u, 2u) && !it.isPlaceholderData }
                    pages.setPaused(true)
                    filters.value = 5u
                    state.first { it.isPreviousData && it.data?.size == 3 }
                    check(store.observerCount() == 1uL)
                    pages.setPaused(false)
                    state.first { !it.isPreviousData && it.data?.size == 5 }
                    coroutineContext.cancelChildren()
                }
            } finally { pages.stop() }
        }
        val restored = CompletableDeferred<Unit>()
        val value = deferredQuery<List<UInt>, String>(restore = {
            restored.await()
            cached
        }) {
            flow {
                emit(QueryResult(1uL, listOf(42u), false, false, null))
                restored.complete(Unit)
            }
        }.last()
        check(value.data == listOf(42u) && !value.isPlaceholderData)
    }
    println("Kotlin deferred startup and filter continuity passed")
}
