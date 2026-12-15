package ferro.query

/** A complete result, safe to conflate even if the consumer skipped a revision. */
data class QueryResult<T, E>(
    val revision: ULong?,
    val data: T?,
    val isFetching: Boolean,
    val isPreviousData: Boolean,
    val error: E?,
    val window: WindowInfo? = null,
    val isPlaceholderData: Boolean = false,
)

data class WindowInfo(
    val anchorIndex: Int?,
    val hasBefore: Boolean,
    val hasAfter: Boolean,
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
