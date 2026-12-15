import ferro.query.QueryDriver
import kotlinx.coroutines.*
import kotlinx.coroutines.flow.*
import uniffi.ferro_catalog.*

data class ViewState(
    val revision: ULong?,
    val items: List<String>?,
    val phase: SearchPhase,
    val previous: Boolean,
    val error: SearchFailure?,
)

fun SearchStore.searches(driver: QueryDriver, input: StateFlow<String>): Flow<ViewState> =
    channelFlow {
        val search = observe(input.value, 30u, true)
        val edits = launch {
            input.collect { prefix ->
                search.setKey(prefix)
                driver.wake()
            }
        }
        try {
            driver.observe<Search, ViewState>(
                open = { search },
                token = { it.token() },
                read = { handle, old ->
                    handle.snapshot(old?.revision)?.let { next ->
                        val items = when (val payload = next.payload) {
                            SearchPayload.Missing -> null
                            SearchPayload.Unchanged -> checkNotNull(old?.items)
                            is SearchPayload.Updated -> payload.value
                        }
                        ViewState(next.revision, items, next.phase, next.previous, next.error)
                    }
                },
                release = { it.unsubscribe() },
            ).collect { send(it) }
        } finally {
            withContext(NonCancellable) { edits.cancelAndJoin() }
            search.close()
        }
    }.conflate()

fun checkReactive() = runBlocking {
    withTimeout(5_000) {
        SearchStore(8u).use { catalog ->
            val driver = QueryDriver(this, catalog::runOne, catalog::wakeAfterMs, catalog::takeChanged)
            try {
                coroutineScope {
                    val input = MutableStateFlow("ru")
                    val state = catalog.searches(driver, input).stateIn(this)
                    state.first { it.items == listOf("Ruby", "Rust") }
                    input.value = "rus"
                    input.value = "rust"
                    state.first { it.items == listOf("Rust") && !it.previous }
                    input.value = "ru"
                    state.first { it.items == listOf("Ruby", "Rust") && !it.previous }
                    coroutineContext.cancelChildren()
                }
            } finally {
                driver.stop()
            }
            catalog.refresh()
            check(!catalog.runOne())
        }
    }
    println("Kotlin reactive search passed")
}
