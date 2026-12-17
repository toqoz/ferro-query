
private class @NAME@DriverWake(driver: QueryDriver) : @NAME@Wake {
    private val target = java.lang.ref.WeakReference(driver)
    override fun wake() { target.get()?.wake() }
}
@IF_POSITION@

typealias @NAME@Position = QueryPosition
@ELSE_POSITION@
@END_POSITION@

class @NAME@Queries(scope: CoroutineScope, private val store: @NAME@Store, parallelism: Int = 2) {
    val defaultDebounceMs = store.defaultDebounceMs()
    val defaultKeepPrevious = store.defaultKeepPrevious()
    val defaultLoadingDelayMillis = store.defaultLoadingDelayMs().toLong()
    private val driver = QueryDriver(scope, store::runOne, store::wakeAfterMs, store::takeChanged, parallelism = parallelism)
    init { store.setWaker(@NAME@DriverWake(driver)) }
    fun wake() = driver.wake()
    fun discard() { store.discard(); wake() }
    fun refresh() { store.refresh(); wake() }
    fun setPaused(paused: Boolean) { store.setPaused(paused); wake() }
    suspend fun stop() { store.clearWaker(); driver.stop() }

    fun observe(
        filter: @KEY@,
        ranges: Flow<Viewport>,
        anchor: @ANCHOR@ = null,
        placeholder: List<@VALUE@>? = null,
        itemKey: (@VALUE@) -> Any,
    ): Flow<QueryResult<List<@VALUE@>, @ERROR@>> =
        observeFilters(MutableStateFlow(filter), ranges, anchor, placeholder = placeholder, itemKey = itemKey)

    fun observeFilters(
        filters: StateFlow<@KEY@>,
        ranges: Flow<Viewport>,
        anchor: @ANCHOR@ = null,
        debounceMs: UInt = defaultDebounceMs,
        keepPrevious: Boolean = defaultKeepPrevious,
        placeholder: List<@VALUE@>? = null,
        itemKey: (@VALUE@) -> Any,
@IF_POSITION@
    ): Flow<QueryResult<List<@VALUE@>, @ERROR@>> = observePositionedFilters(
        filters, ranges, anchor, debounceMs, keepPrevious, placeholder, itemKey, null, null)

    fun observePositionedFilters(
        filters: StateFlow<@KEY@>,
        ranges: Flow<Viewport>,
        anchor: @ANCHOR@ = null,
        debounceMs: UInt = defaultDebounceMs,
        keepPrevious: Boolean = defaultKeepPrevious,
        placeholder: List<@VALUE@>? = null,
        itemKey: (@VALUE@) -> Any,
        savedPosition: (() -> QueryPosition?)?,
        positionAccess: PositionAccess?,
@ELSE_POSITION@
@END_POSITION@
    ): Flow<QueryResult<List<@VALUE@>, @ERROR@>> {
        val original = filters.value
        return flow {
            val initial = filters.value
@IF_POSITION@
            val saved = savedPosition?.invoke()
            val restored = saved?.let { store.positionAnchor(initial, it.token) }
            val initialPosition = saved.takeIf { restored != null }
@ELSE_POSITION@
@END_POSITION@
            val stream = driver.pages<@NAME@, @VALUE@, @ERROR@>(
                ranges = ranges,
@IF_POSITION@
                open = {
                    store.observeAt(initial, restored ?: if (original == initial) anchor else null).also { handle ->
                        positionAccess?.attach(handle.token()) { revision, index ->
                            handle.positionAt(revision, index.toUInt())
                        }
                    }
                },
@ELSE_POSITION@
                open = { store.observeAt(initial, if (original == initial) anchor else null) },
@END_POSITION@
                edits = { handle ->
                    filters.collect { filter ->
                        handle.switchFilter(filter, keepPrevious, debounceMs)
                        wake()
                    }
                },
                token = { it.token() },
@IF_POSITION@
                visible = { handle, v ->
                    (v.session == null || v.session == handle.token()) &&
                        handle.visible(v.revision, v.start.toUInt(), v.end.toUInt())
                },
@ELSE_POSITION@
                visible = { handle, v -> handle.visible(v.revision, v.start.toUInt(), v.end.toUInt()) },
@END_POSITION@
                read = { handle, last ->
                    handle.snapshot(last?.revision)?.let { s ->
                        val rows = s.updated
                        val cached = last?.takeIf { it.revision == s.revision }
                        PageSlice(
                            s.revision,
                            rows?.items?.reuseRows(last?.items, itemKey) ?: cached?.items.orEmpty(),
                            s.loading, s.error,
                            rows?.hasBefore ?: cached?.hasBefore ?: false,
                            rows?.hasAfter ?: cached?.hasAfter ?: false,
                            if (rows != null) rows.anchorIndex?.toInt() else cached?.anchorIndex,
                            s.previous, s.readerPanicked, rows?.anchorExact ?: cached?.anchorExact ?: false,
@IF_POSITION@
                            initialPosition, handle.token(),
@ELSE_POSITION@
@END_POSITION@
                        )
                    }
                },
@IF_POSITION@
                release = {
                    positionAccess?.detach(it.token())
                    try { it.unsubscribe() } finally { it.close() }
                },
@ELSE_POSITION@
                release = { try { it.unsubscribe() } finally { it.close() } },
@END_POSITION@
            ).map { page ->
                QueryResult(page.revision, page.items.takeIf { page.revision != null },
                    page.loading, page.previous, page.error,
@IF_POSITION@
                    WindowInfo(page.anchorIndex, page.hasBefore, page.hasAfter, page.anchorExact, page.initialPosition, page.session), readerPanicked = page.readerPanicked)
@ELSE_POSITION@
                    WindowInfo(page.anchorIndex, page.hasBefore, page.hasAfter, page.anchorExact), readerPanicked = page.readerPanicked)
@END_POSITION@
            }
            var preview = placeholder.takeIf { original == initial }
            if (preview != null) emit(QueryResult(null, preview, true, false, null, isPlaceholderData = true))
            stream.collect { result ->
                if (filters.value != initial || result.revision != null) preview = null
                emit(if (preview == null) result else result.copy(data = preview, isPlaceholderData = true))
            }
        }
    }
}
