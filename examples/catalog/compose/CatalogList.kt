import androidx.compose.foundation.lazy.*
import androidx.compose.runtime.*
import ferro.query.*
import kotlinx.coroutines.flow.Flow
import uniffi.ferro_catalog.FeedStore

@Composable
fun CatalogList(store: FeedStore, driver: QueryDriver, row: @Composable (UInt) -> Unit) {
    val listState = rememberLazyListState()
    val result = collectAsLazyItems(store to driver, listState, { id: UInt -> id.toLong() }) {
        store.pagesFor(driver, 10_000u, it)
    }
    LazyColumn(state = listState) {
        items(result?.value?.items.orEmpty(), key = { it.toLong() }) { row(it) }
    }
}

@Composable
fun CatalogSearch(results: Flow<ViewState>, render: @Composable (ViewState?, Boolean) -> Unit) {
    val state by results.collectAsQueryState { it.phase == uniffi.ferro_catalog.SearchPhase.FETCHING ||
        it.phase == uniffi.ferro_catalog.SearchPhase.QUEUED }
    render(state?.value, state?.showLoading == true)
}
