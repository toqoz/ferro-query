
@Composable
fun @NAME@Queries.rememberQuery(
    key: @KEY@,
    debounceMs: UInt = defaultDebounceMs,
    keepPrevious: Boolean = defaultKeepPrevious,
    @ITEM_KEY@
    placeholder: @PLACEHOLDER@ = null,
    loadingDelayMillis: Long = defaultLoadingDelayMillis,
    lifecycle: androidx.lifecycle.Lifecycle = androidx.lifecycle.compose.LocalLifecycleOwner.current.lifecycle,
): QueryState<@VALUE@, @ERROR@> {
    val keys = remember(this, placeholder) { MutableStateFlow(key) }
    SideEffect { keys.value = key }
    val preview = remember(this, key) { placeholder }
    val results = remember(this, keys, debounceMs, keepPrevious, preview) {
        observe(keys, debounceMs, keepPrevious@PASS_KEY@, placeholder = preview)
    }
    return results.rememberQueryState(lifecycle, loadingDelayMillis)
}
