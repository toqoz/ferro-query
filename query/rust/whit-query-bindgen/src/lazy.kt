
@Composable
fun @NAME@Queries.rememberQuery(
    filter: @KEY@,
    listState: LazyListState,
    itemKey: (@VALUE@) -> Any,
    anchor: @ANCHOR@ = null,
    placeholder: List<@VALUE@>? = null,
    debounceMs: UInt = defaultDebounceMs,
    keepPrevious: Boolean = defaultKeepPrevious,
    loadingDelayMillis: Long = defaultLoadingDelayMillis,
    lifecycle: androidx.lifecycle.Lifecycle = androidx.lifecycle.compose.LocalLifecycleOwner.current.lifecycle,
): QueryState<List<@VALUE@>, @ERROR@> {
    val filters = remember(this, listState, anchor) { MutableStateFlow(filter) }
    SideEffect { filters.value = filter }
    val ranges = remember(this, listState, anchor) { kotlinx.coroutines.flow.MutableSharedFlow<Viewport>(replay = 1) }
    val results = remember(this, ranges, debounceMs, keepPrevious, placeholder) {
        observeFilters(filters, ranges, anchor, debounceMs, keepPrevious, placeholder, itemKey)
    }
    val latestKey by rememberUpdatedState(itemKey)
    val state = results.rememberQueryState(lifecycle, loadingDelayMillis) { old, next ->
        restoreViewport(old, next, listState, latestKey)
    }
    rememberViewport(state, listState, ranges, itemKey)
    return state
}
