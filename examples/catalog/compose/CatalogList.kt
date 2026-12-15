import androidx.compose.foundation.lazy.*
import androidx.compose.runtime.*
import uniffi.ferro_catalog.*

@Composable
fun CatalogList(queries: FeedQueries, row: @Composable (UInt) -> Unit) {
    val listState = rememberLazyListState()
    val feed = queries.rememberQuery(10_000u, listState, itemKey = { it.toLong() })
    LazyColumn(state = listState) {
        items(feed.data.orEmpty(), key = { it.toLong() }) { row(it) }
    }
}

@Composable
fun CatalogSearch(queries: SearchQueries, text: String, render: @Composable (List<String>, Boolean) -> Unit) {
    val results = queries.rememberQuery(text, debounceMs = 30u, keepPrevious = true, itemKey = { it })
    render(results.data.orEmpty(), results.showLoading)
}
