package whit.query

import androidx.compose.foundation.lazy.LazyListState
import androidx.compose.runtime.*
import androidx.lifecycle.Lifecycle
import androidx.lifecycle.repeatOnLifecycle
import kotlinx.coroutines.flow.*

/** A stable holder with independent snapshot reads. Row data is immutable. */
@Stable
class QueryState<T, E> internal constructor() {
    var data: T? by mutableStateOf(null, referentialEqualityPolicy<T?>())
        private set
    var revision: ULong? by mutableStateOf(null)
        private set
    var isFetching by mutableStateOf(false)
        private set
    var isPlaceholderData by mutableStateOf(false)
        private set
    var isPreviousData by mutableStateOf(false)
        private set
    var showLoading by mutableStateOf(false)
        private set
    var readerPanicked by mutableStateOf(false)
        private set
    var startupError: Throwable? by mutableStateOf(null)
        private set
    var error: E? by mutableStateOf(null)
        private set
    var window: WindowInfo? by mutableStateOf(null)
        private set
    internal var positionedSession: ULong? = null

    internal fun apply(next: QueryResult<T, E>, show: Boolean) {
        if (revision != next.revision || isPlaceholderData != next.isPlaceholderData || (isPlaceholderData && data !== next.data)) {
            isPlaceholderData = next.isPlaceholderData
            revision = next.revision
            data = next.data
        }
        readerPanicked = next.readerPanicked
        startupError = next.startupError
        error = next.error
        isFetching = next.isFetching
        isPreviousData = next.isPreviousData
        window = next.window
        showLoading = show
    }

    internal fun stopped() {
        isFetching = false
        showLoading = false
    }
}

/** Keep the last value while stopped. Restart with a fresh native handle. */
@Composable
fun <T, E> Flow<QueryResult<T, E>>.rememberQueryState(
    lifecycle: Lifecycle,
    loadingDelayMillis: Long,
    beforeApply: (QueryState<T, E>, QueryResult<T, E>) -> Unit = { _, _ -> },
): QueryState<T, E> {
    val state = remember(this, lifecycle, loadingDelayMillis) { QueryState<T, E>() }
    val prepare by rememberUpdatedState(beforeApply)
    LaunchedEffect(state) {
        lifecycle.repeatOnLifecycle(Lifecycle.State.STARTED) {
            try {
                presented(loadingDelayMillis) { it.isFetching }.collect {
                    if (state.revision != it.value.revision || state.window?.session != it.value.window?.session ||
                        state.isPreviousData != it.value.isPreviousData) prepare(state, it.value)
                    state.apply(it.value, it.showLoading)
                }
            } finally {
                state.stopped()
            }
        }
    }
    return state
}

@Composable
fun <T, E> rememberViewport(
    state: QueryState<List<T>, E>,
    listState: LazyListState,
    ranges: MutableSharedFlow<Viewport>,
    itemKey: (T) -> Any,
) {
    val keyOf by rememberUpdatedState(itemKey)
    LaunchedEffect(state, listState, ranges) {
        snapshotFlow {
            val revision = state.revision ?: return@snapshotFlow null
            val rows = state.data ?: return@snapshotFlow null
            val info = listState.layoutInfo.visibleItemsInfo
            val first = info.firstOrNull() ?: return@snapshotFlow null
            val last = info.last()
            if (first.index !in rows.indices || last.index !in rows.indices ||
                first.key != keyOf(rows[first.index]) || last.key != keyOf(rows[last.index])) {
                null
            } else Viewport(revision, first.index, last.index + 1, state.window?.session)
        }.filterNotNull().collect { ranges.emit(it) }
    }
}

/** Snapshot the old layout before publishing new rows. Never interrupt a fling. */
fun <T, E> restoreViewport(
    old: QueryState<List<T>, E>,
    next: QueryResult<List<T>, E>,
    list: LazyListState,
    key: (T) -> Any,
) = restoreViewport(old, next, list, "", key)

fun <T, E> restoreViewport(
    old: QueryState<List<T>, E>,
    next: QueryResult<List<T>, E>,
    list: LazyListState,
    layout: String,
    key: (T) -> Any,
) {
    val rows = next.data ?: return
    if (next.isPreviousData || next.isPlaceholderData) return
    val window = next.window
    val initial = window?.session != null && old.positionedSession != window.session
    if (initial) old.positionedSession = window?.session
    if (list.isScrollInProgress || rows.isEmpty()) return
    val index = list.firstVisibleItemIndex
    val prior = old.data
    if (initial) {
        val saved = window.initialPosition
        val target = window.anchorIndex
        if (saved != null && target != null && target in rows.indices) {
            list.requestScrollToItem(target, saved.offsetIn(layout, window.anchorExact))
            return
        }
    }
    if (prior == null) {
        val initial = next.window?.anchorIndex ?: return
        if (initial in rows.indices && initial > 0) list.requestScrollToItem(initial)
        return
    }
    val visible = list.layoutInfo.visibleItemsInfo.firstOrNull { it.index == index } ?: return
    if (index !in prior.indices || key(prior[index]) != visible.key) return
    if (index == 0 && old.window?.hasBefore == false && list.firstVisibleItemScrollOffset == 0) return
    val retained = rows.indexOfFirst { key(it) == visible.key }.takeIf { it >= 0 }
    val target = retained ?: next.window?.anchorIndex ?: return
    if (target in rows.indices) list.requestScrollToItem(target, if (retained != null) list.firstVisibleItemScrollOffset else 0)
}
