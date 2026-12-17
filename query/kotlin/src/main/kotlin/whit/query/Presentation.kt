package whit.query

import kotlinx.coroutines.*
import kotlinx.coroutines.flow.*
import kotlin.time.TimeMark
import kotlin.time.TimeSource

/** Delay only the indicator. Data and errors always reach the view immediately. */
data class Presentation<T>(val value: T, val showLoading: Boolean)

@OptIn(ExperimentalCoroutinesApi::class)
fun <T : Any> Flow<T>.presented(
    delayMillis: Long = 150,
    loading: (T) -> Boolean,
): Flow<Presentation<T>> = flow {
    require(delayMillis >= 0)
    var start: TimeMark? = null
    emitAll(this@presented.transformLatest { value ->
        if (!loading(value)) {
            start = null
            emit(Presentation(value, false))
        } else {
            val since = start ?: TimeSource.Monotonic.markNow().also { start = it }
            val remaining = delayMillis - since.elapsedNow().inWholeMilliseconds
            if (remaining > 0) {
                emit(Presentation(value, false))
                delay(remaining)
            }
            emit(Presentation(value, true))
        }
    })
}.conflate()

/** Indices are valid only for the supplied revision. End is exclusive. */
data class Viewport(val revision: ULong, val start: Int, val end: Int, val session: ULong? = null)

data class PageSlice<T, E>(
    val revision: ULong?,
    val items: List<T>,
    val loading: Boolean,
    val error: E?,
    val hasBefore: Boolean,
    val hasAfter: Boolean,
    val anchorIndex: Int?,
    val previous: Boolean = false,
    val readerPanicked: Boolean = false,
    val anchorExact: Boolean = false,
    val initialPosition: QueryPosition? = null,
    val session: ULong? = null,
)

/** Each collection owns one handle. Terminate range delivery before closing it. */
fun <H, T, E> QueryDriver.pages(
    ranges: Flow<Viewport>,
    open: () -> H,
    token: (H) -> ULong,
    visible: (H, Viewport) -> Boolean,
    read: (H, PageSlice<T, E>?) -> PageSlice<T, E>?,
    release: (H) -> Unit,
    edits: suspend (H) -> Unit = {},
): Flow<PageSlice<T, E>> = channelFlow {
    val handle = open()
    val changes = launch { edits(handle) }
    val positions = launch {
        ranges.conflate().collect { range ->
            if (range.start >= 0 && range.end > range.start && visible(handle, range)) wake()
        }
    }
    try {
        observe({ handle }, token, read, {}).collect { send(it) }
    } finally {
        withContext(NonCancellable) { changes.cancelAndJoin(); positions.cancelAndJoin() }
        release(handle)
        wake()
    }
}.flowOn(Dispatchers.IO).conflate()
