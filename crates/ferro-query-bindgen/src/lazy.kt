
@Composable
fun @NAME@Queries.rememberQuery(
    filter: @KEY@,
    listState: LazyListState,
    itemKey: (@VALUE@) -> Any,
    anchor: @ANCHOR@ = null,
    loadingDelayMillis: Long = 150,
    lifecycle: androidx.lifecycle.Lifecycle = androidx.lifecycle.compose.LocalLifecycleOwner.current.lifecycle,
): QueryState<List<@VALUE@>, @ERROR@> {
    val ranges = remember(this, listState, filter, anchor) { kotlinx.coroutines.flow.MutableSharedFlow<Viewport>(replay = 1) }
    val results = remember(this, ranges, filter) { observe(filter, ranges, anchor, itemKey) }
    val latestKey by rememberUpdatedState(itemKey)
    val state = results.rememberQueryState(lifecycle, loadingDelayMillis) { old, next ->
        restoreViewport(old, next, listState, latestKey)
    }
    rememberViewport(state, listState, ranges, itemKey)
    return state
}
