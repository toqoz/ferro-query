package whit.query
import kotlinx.coroutines.*
import kotlinx.coroutines.flow.*
import kotlinx.coroutines.sync.withLock

/** A complete result, safe to conflate even if the consumer skipped a revision. */
data class QueryResult<T, E>(
    val revision: ULong?,
    val data: T?,
    val isFetching: Boolean,
    val isPreviousData: Boolean,
    val error: E?,
    val window: WindowInfo? = null,
    val isPlaceholderData: Boolean = false,
    val readerPanicked: Boolean = false,
    val startupError: Throwable? = null,
)

data class WindowInfo(
    val anchorIndex: Int?,
    val hasBefore: Boolean,
    val hasAfter: Boolean,
    val anchorExact: Boolean = false,
    val initialPosition: QueryPosition? = null,
    val session: ULong? = null,
)

/** Match across moves, never by list index. Rows and keys must be immutable. */
fun <T> List<T>.reuseRows(previous: List<T>?, keyOf: (T) -> Any): List<T> {
    if (previous === this) return this
    val byKey = previous?.associateBy(keyOf).orEmpty()
    val keys = HashSet<Any>(size)
    return map { row ->
        val key = keyOf(row)
        require(keys.add(key)) { "Duplicate row key: $key" }
        val old = byKey[key]
        if (old != null && old == row) old else row
    }
}

/** Create one flow per account and filter. Collecting starts both sources.
 * A late disk read cannot overwrite a live revision. */
fun <T,E> deferredQuery(
    placeholder: T? = null,
    restore: (suspend () -> T?)? = null,
    connect: suspend () -> Flow<QueryResult<T,E>>,
): Flow<QueryResult<T,E>> = channelFlow {
    val gate = kotlinx.coroutines.sync.Mutex()
    var preview = placeholder
    var frame = QueryResult<T,E>(null, placeholder, true, false, null, isPlaceholderData = placeholder != null)
    send(frame)
    val disk = launch(Dispatchers.IO) {
        val value = try { restore?.invoke() } catch (e: CancellationException) {
            throw e
        } catch (_: Exception) { null }
        gate.withLock {
            if (value != null && frame.revision == null) {
                preview = value
                frame = frame.copy(data = value, isPlaceholderData = true)
                send(frame)
            }
        }
    }
    val live = try { withContext(Dispatchers.IO) { connect() } }
    catch (e: CancellationException) { throw e }
    catch (e: Exception) {
        gate.withLock {
            frame = frame.copy(isFetching = false, startupError = e)
            send(frame)
        }
        return@channelFlow
    }
    try {
        live.collect { next ->
            gate.withLock {
                if (next.revision != null) { disk.cancel(); preview = null }
                frame = if (preview == null) next else next.copy(data = preview, isPlaceholderData = true)
                send(frame)
            }
        }
    } finally { disk.cancel() }
}.conflate()
