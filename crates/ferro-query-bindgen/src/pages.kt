
private class @NAME@DriverWake(driver: QueryDriver) : @NAME@Wake {
    private val target = java.lang.ref.WeakReference(driver)
    override fun wake() { target.get()?.wake() }
}

class @NAME@Queries(scope: CoroutineScope, private val store: @NAME@Store, parallelism: Int = 2) {
    private val driver = QueryDriver(scope, store::runOne, store::wakeAfterMs, store::takeChanged, parallelism = parallelism)
    init { store.setWaker(@NAME@DriverWake(driver)) }
    fun wake() = driver.wake()
    fun refresh() { store.refresh(); wake() }
    fun setPaused(paused: Boolean) { store.setPaused(paused); wake() }
    suspend fun stop() { store.clearWaker(); driver.stop() }

    fun observe(
        filter: @KEY@,
        ranges: Flow<Viewport>,
        anchor: @ANCHOR@ = null,
        itemKey: (@VALUE@) -> Any,
    ): Flow<QueryResult<List<@VALUE@>, @ERROR@>> =
        driver.pages<@NAME@, @VALUE@, @ERROR@>(
            ranges = ranges,
            open = { store.observeAt(filter, anchor) },
            token = { it.token() },
            visible = { handle, v -> handle.visible(v.revision, v.start.toUInt(), v.end.toUInt()) },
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
                        s.previous,
                    )
                }
            },
            release = { try { it.unsubscribe() } finally { it.close() } },
        ).map { page ->
            QueryResult(page.revision, page.items.takeIf { page.revision != null },
                page.loading, page.previous, page.error,
                WindowInfo(page.anchorIndex, page.hasBefore, page.hasAfter))
        }
}
