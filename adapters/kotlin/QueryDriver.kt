package ferro.query

import kotlinx.coroutines.*
import kotlinx.coroutines.channels.Channel
import kotlinx.coroutines.flow.*
import java.util.concurrent.ConcurrentHashMap

/** One driver per store. Keep the store alive until all collectors and the driver stop. */
class QueryDriver(
    scope: CoroutineScope,
    private val runOne: () -> Boolean,
    private val wakeAfterMs: () -> ULong?,
    private val takeChanged: () -> List<ULong>,
    private val dispatcher: CoroutineDispatcher = Dispatchers.IO,
    parallelism: Int = 2,
) {
    init { require(parallelism > 0) }
    private val active = java.util.concurrent.atomic.AtomicInteger()
    private val signals = Channel<Unit>(Channel.CONFLATED)
    private val readers = ConcurrentHashMap<ULong, () -> Unit>()
    private val worker = scope.launch(dispatcher) {
        while (isActive) {
            takeChanged().forEach { readers[it]?.invoke() }
            if (active.get() >= parallelism) {
                signals.receive()
                continue
            }
            // A signal arriving between the deadline check and receive is buffered.
            val wait = wakeAfterMs()
            when (wait) {
                null -> signals.receive()
                0uL -> {
                    repeat(parallelism - active.get()) {
                        active.incrementAndGet()
                        launch {
                            try { runOne() } finally {
                                active.decrementAndGet()
                                wake()
                            }
                        }
                    }
                    signals.receive()
                }
                else -> withTimeoutOrNull(wait.toLong()) { signals.receive() }
            }
        }
    }

    fun wake() { signals.trySend(Unit) }

    /** A cold flow owns one native handle per collector. Bind it with stateIn
     * when several consumers need the same observer. */
    fun <H, V : Any> observe(
        open: () -> H,
        token: (H) -> ULong,
        read: (H, V?) -> V?,
        release: (H) -> Unit,
    ): Flow<V> = flow {
        val handle = open()
        val changes = Channel<Unit>(Channel.CONFLATED)
        val notify = { changes.trySend(Unit); Unit }
        val id = token(handle)
        val stopped = worker.invokeOnCompletion { changes.close() }
        try {
            check(readers.putIfAbsent(id, notify) == null) { "Observer already registered" }
            // A concurrent drain may have consumed the initial notification.
            notify()
            wake()
            var previous: V? = null
            for (signal in changes) {
                val value = read(handle, previous) ?: break
                previous = value
                emit(value)
            }
        } finally {
            readers.remove(id, notify)
            stopped.dispose()
            release(handle)
            wake()
        }
    }.flowOn(dispatcher).conflate()

    suspend fun stop() { worker.cancelAndJoin() }
}
