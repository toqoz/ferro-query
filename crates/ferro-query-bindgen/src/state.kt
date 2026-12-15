
@Composable
fun @NAME@Queries.rememberQuery(
    key: @KEY@,
    debounceMs: UInt = 0u,
    keepPrevious: Boolean = false,
    @ITEM_KEY@
    loadingDelayMillis: Long = 150,
    lifecycle: androidx.lifecycle.Lifecycle = androidx.lifecycle.compose.LocalLifecycleOwner.current.lifecycle,
): QueryState<@VALUE@, @ERROR@> {
    val keys = remember(this) { MutableStateFlow(key) }
    SideEffect { keys.value = key }
    val results = remember(this, keys, debounceMs, keepPrevious) {
        observe(keys, debounceMs, keepPrevious@PASS_KEY@)
    }
    return results.rememberQueryState(lifecycle, loadingDelayMillis)
}
