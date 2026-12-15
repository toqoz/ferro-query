package ferro.query

import androidx.compose.foundation.lazy.LazyListState
import androidx.compose.runtime.*
import kotlinx.coroutines.flow.*

/** Keep the source Flow stable across recompositions, e.g. in a view model. */
@Composable
fun <T : Any> Flow<T>.collectAsQueryState(
    loadingDelayMillis: Long = 150,
    loading: (T) -> Boolean,
): State<Presentation<T>?> {
    val predicate by rememberUpdatedState(loading)
    return key(this, loadingDelayMillis) {
        remember { presented(loadingDelayMillis) { predicate(it) } }.collectAsState(null)
    }
}

/** A dedicated lazy list with no headers. Use the same stable key in LazyColumn. */
@Composable
fun <T, E> collectAsLazyItems(
    source: Any,
    listState: LazyListState,
    itemKey: (T) -> Any,
    loadingDelayMillis: Long = 150,
    pages: (Flow<Viewport>) -> Flow<PageSlice<T, E>>,
): Presentation<PageSlice<T, E>>? = key(source, listState) {
    val ranges = remember { MutableSharedFlow<Viewport>(replay = 1) }
    val flow = remember { pages(ranges) }
    val state by flow.collectAsQueryState(loadingDelayMillis) { it.loading }
    val page = state?.value
    val keyOf by rememberUpdatedState(itemKey)
    LaunchedEffect(page?.revision) {
        val rows = page ?: return@LaunchedEffect
        val revision = rows.revision ?: return@LaunchedEffect
        snapshotFlow {
            val info = listState.layoutInfo.visibleItemsInfo
            val first = info.firstOrNull()
            val last = info.lastOrNull()
            // Compose may still expose the previous layout after a window shift.
            if (first == null || last == null || first.index !in rows.items.indices ||
                last.index !in rows.items.indices ||
                first.key != keyOf(rows.items[first.index]) || last.key != keyOf(rows.items[last.index])) {
                null
            } else Viewport(revision, first.index, last.index + 1)
        }.filterNotNull().collect { ranges.emit(it) }
    }
    state
}
