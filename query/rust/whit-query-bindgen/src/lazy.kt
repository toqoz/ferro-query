@IF_POSITION@

val @NAME@PositionSaver = queryPositionSaver
@ELSE_POSITION@
@END_POSITION@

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
@IF_POSITION@
    restoring: MutableState<@NAME@Position?>? = null,
@ELSE_POSITION@
@END_POSITION@
): QueryState<List<@VALUE@>, @ERROR@> {
    val filters = remember(this, listState, anchor) { MutableStateFlow(filter) }
    SideEffect { filters.value = filter }
    val ranges = remember(this, listState, anchor) { kotlinx.coroutines.flow.MutableSharedFlow<Viewport>(replay = 1) }
@IF_POSITION@
    val access = remember(this, listState, ranges) { PositionAccess() }
    val latestSaved by rememberUpdatedState(restoring)
@ELSE_POSITION@
@END_POSITION@
    val results = remember(this, ranges, debounceMs, keepPrevious, placeholder) {
@IF_POSITION@
        observePositionedFilters(filters, ranges, anchor, debounceMs, keepPrevious, placeholder, itemKey,
            savedPosition = { latestSaved?.value }, positionAccess = access)
@ELSE_POSITION@
        observeFilters(filters, ranges, anchor, debounceMs, keepPrevious, placeholder, itemKey)
@END_POSITION@
    }
    val latestKey by rememberUpdatedState(itemKey)
@IF_POSITION@
    val layout = queryPositionLayout()
@ELSE_POSITION@
@END_POSITION@
    val state = results.rememberQueryState(lifecycle, loadingDelayMillis) { old, next ->
@IF_POSITION@
        restoreViewport(old, next, listState, layout, latestKey)
@ELSE_POSITION@
        restoreViewport(old, next, listState, latestKey)
@END_POSITION@
    }
    rememberViewport(state, listState, ranges, itemKey)
@IF_POSITION@
    rememberQueryPosition(state, listState, access, restoring, itemKey, layout, lifecycle, filter)
@ELSE_POSITION@
@END_POSITION@
    return state
}
