import kotlinx.coroutines.*
import kotlinx.coroutines.flow.*
import uniffi.ferro_catalog.*

fun checkReactive() = runBlocking {
    withTimeout(5_000) {
        SearchStore(8u).use { catalog ->
            val queries = SearchQueries(this, catalog)
            try {
                coroutineScope {
                    val input = MutableStateFlow("ru")
                    val state = queries.observe(input, debounceMs = 30u, keepPrevious = true, itemKey = { it }).stateIn(this)
                    val initial = state.first { it.data == listOf("Ruby", "Rust") }
                    input.value = "rus"
                    input.value = "rust"
                    val narrowed = state.first { it.data == listOf("Rust") && !it.isPreviousData }
                    check(initial.data!![1] === narrowed.data!![0])
                    input.value = "ru"
                    state.first { it.data == listOf("Ruby", "Rust") && !it.isPreviousData }
                    coroutineContext.cancelChildren()
                }
            } finally {
                queries.stop()
            }
            catalog.refresh()
            check(!catalog.runOne())
        }
    }
    println("Kotlin reactive search passed")
}
