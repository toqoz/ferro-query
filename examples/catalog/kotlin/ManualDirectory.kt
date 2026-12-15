package dev.ferro.catalog

import ferro.query.*
import kotlinx.coroutines.*
import kotlinx.coroutines.flow.*
import uniffi.ferro_catalog.*

class ManualDirectory(private val session: CatalogSession) {
    private val refreshes = MutableStateFlow(0L)
    fun refresh() { refreshes.update { it + 1 } }

    fun observe(filter: String, ranges: Flow<Viewport>): Flow<QueryResult<List<ProductRow>, DirectoryPageError>> = flow<QueryResult<List<ProductRow>, DirectoryPageError>> {
        var top = if (filter.isEmpty()) 100500u else null
        var page: DirectoryRows? = null
        var generation = -1L
        combine(refreshes, ranges.map<Viewport, Viewport?> { it }.onStart { emit(null) }) { n, v -> n to v }
            .collect { (n, range) ->
                val prior = page
                val anchor = if (generation != n) {
                    generation = n
                    top
                } else {
                    if (prior == null || range == null || range.revision != prior.revision ||
                        range.start !in prior.items.indices || range.end !in (range.start + 1)..prior.items.size) return@collect
                    top = if (range.start == 0 && !prior.hasBefore) null else prior.items[range.start].id
                    if (!(prior.hasBefore && range.start <= 15) &&
                        !(prior.hasAfter && prior.items.size - range.end <= 15)) return@collect
                    prior.items[range.start + (range.end - range.start) / 2].id
                }
                val rows = session.manualWindow(filter, anchor)
                page = rows
                emit(QueryResult(rows.revision, rows.items.reuseRows(prior?.items) { it.id }, false, false, null,
                    WindowInfo(rows.anchorIndex?.toInt(), rows.hasBefore, rows.hasAfter)))
            }
    }.flowOn(Dispatchers.IO)
}
