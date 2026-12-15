
private class @NAME@DriverWake(driver: QueryDriver) : @NAME@Wake {
    private val target = java.lang.ref.WeakReference(driver)
    override fun wake() { target.get()?.wake() }
}

class @NAME@Queries(scope: CoroutineScope, private val store: @NAME@Store, parallelism: Int = 2) {
    private val driver = QueryDriver(scope, store::runOne, store::wakeAfterMs, store::takeChanged, parallelism = parallelism)
    init { store.setWaker(@NAME@DriverWake(driver)) }
    fun wake() = driver.wake()
    fun refresh() { store.refresh(); wake() }
    fun invalidate(key: @KEY@) { store.invalidate(key); wake() }
    fun prefetch(key: @KEY@) { if (store.prefetch(key)) wake() }
    fun setPaused(paused: Boolean) { store.setPaused(paused); wake() }
    suspend fun stop() { store.clearWaker(); driver.stop() }

    fun observe(
        keys: StateFlow<@KEY@>,
        debounceMs: UInt = 0u,
        keepPrevious: Boolean = false,
        @ITEM_KEY@
        placeholder: @PLACEHOLDER@ = null,
    ): Flow<QueryResult<@VALUE@, @ERROR@>> = channelFlow {
        val initial = keys.value
        var preview = placeholder
        if (preview != null) send(QueryResult<@VALUE@, @ERROR@>(null, preview, true, false, null, isPlaceholderData = true))
        val handle = store.observe(initial, debounceMs, keepPrevious)
        val edits = launch {
            keys.collect { key -> handle.setKey(key); wake() }
        }
        try {
            driver.observe<@NAME@, QueryResult<@VALUE@, @ERROR@>>(
                open = { handle },
                token = { it.token() },
                read = { h, old ->
                    h.snapshot(old?.revision)?.let { next ->
                        val value = when (val payload = next.payload) {
                            @NAME@Payload.Missing -> null
                            @NAME@Payload.Unchanged -> checkNotNull(old).data
                            is @NAME@Payload.Updated -> @UPDATED@
                        }
                        QueryResult(next.revision, value,
                            next.phase == @NAME@Phase.QUEUED || next.phase == @NAME@Phase.FETCHING,
                            next.previous, next.error)
                    }
                },
                release = {},
            ).collect {
                if (keys.value != initial || it.revision != null || it.error != null) preview = null
                send(if (preview != null) it.copy(data = preview, isPlaceholderData = true) else it)
            }
        } finally {
            withContext(NonCancellable) { edits.cancelAndJoin() }
            try { handle.unsubscribe() } finally { handle.close() }
            wake()
        }
    }.flowOn(Dispatchers.IO).conflate()
}
