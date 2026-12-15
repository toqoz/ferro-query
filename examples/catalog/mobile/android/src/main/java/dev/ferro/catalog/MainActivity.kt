package dev.ferro.catalog

import android.os.Bundle
import androidx.activity.ComponentActivity
import androidx.activity.compose.setContent
import androidx.compose.foundation.clickable
import androidx.compose.foundation.layout.*
import androidx.compose.foundation.lazy.*
import androidx.compose.material3.*
import androidx.compose.runtime.*
import androidx.compose.ui.Modifier
import androidx.compose.ui.unit.dp
import ferro.query.*
import kotlinx.coroutines.*
import kotlinx.coroutines.flow.MutableSharedFlow
import uniffi.ferro_catalog.*

class MainActivity : ComponentActivity() {
    override fun onCreate(savedInstanceState: Bundle?) {
        super.onCreate(savedInstanceState)
        setContent {
            MaterialTheme {
                var catalog by remember { mutableStateOf<Catalog?>(null) }
                LaunchedEffect(Unit) {
                    withContext(Dispatchers.IO) {
                        val instance = Catalog(this, intent.getBooleanExtra("manual", false))
                        try {
                            withContext(Dispatchers.Main) { catalog = instance }
                            awaitCancellation()
                        } finally {
                            withContext(NonCancellable) { instance.stop() }
                        }
                    }
                }
                catalog?.let { DirectoryScreen(it) }
            }
        }
    }
}

private class Catalog(val scope: CoroutineScope, direct: Boolean) {
    private val session = CatalogSession.demo()
    val manual = if (direct) ManualDirectory(session) else null
    private val directory = session.directory()
    private val items = session.details()
    val queries = DirectoryQueries(scope, directory)
    val details = DetailQueries(scope, items)
    val prepend = session.prepend()
    val rename = session.rename()

    suspend fun stop() {
        queries.stop()
        details.stop()
        scope.coroutineContext.job.children.toList().joinAll()
        prepend.close()
        rename.close()
        directory.close()
        items.close()
        session.close()
    }
}

@Composable
private fun DirectoryScreen(catalog: Catalog) {
    var text by remember { mutableStateOf("") }
    var filter by remember { mutableStateOf("") }
    var selected by remember { mutableStateOf<ProductRow?>(null) }
    val list = rememberLazyListState()
    val prepend = catalog.prepend.rememberAction()
    val running by prepend.isRunning.collectAsState()
    LaunchedEffect(text) {
        delay(80)
        if (filter != text) {
            list.requestScrollToItem(0)
            filter = text
        }
    }
    val direct = catalog.manual
    val rows = if (direct == null) {
        catalog.queries.rememberQuery(filter, list, { it.id.toLong() },
            anchor = if (filter.isEmpty()) 100500u else null)
    } else {
        val ranges = remember(filter) { MutableSharedFlow<Viewport>(replay = 1) }
        val flow = remember(filter) { direct.observe(filter, ranges) }
        val lifecycle = androidx.lifecycle.compose.LocalLifecycleOwner.current.lifecycle
        val state = flow.rememberQueryState(lifecycle, 150) { old, next ->
            restoreViewport(old, next, list) { it.id.toLong() }
        }
        rememberViewport(state, list, ranges) { it.id.toLong() }
        state
    }
    Column(Modifier.safeDrawingPadding().padding(16.dp)) {
        Row {
            OutlinedTextField(text, { text = it }, Modifier.weight(1f), label = { Text("Search") })
            TextButton(
                onClick = { catalog.scope.launch { if (prepend(10u) == PrependOutcome.Success) direct?.refresh() } },
                enabled = !running,
            ) { Text("Sync +10") }
        }
        LazyColumn(state = list) {
            items(rows.data.orEmpty(), key = { it.id.toLong() }) { row ->
                ListItem(
                    headlineContent = { Text(row.name) },
                    trailingContent = { Text(row.id.toString()) },
                    modifier = Modifier.clickable {
                        catalog.scope.launch { catalog.details.prefetch(row.id) }
                        selected = row
                    },
                )
            }
        }
    }
    selected?.let { row ->
        val detail = catalog.details.rememberQuery(row.id, placeholder = row.name)
        val rename = catalog.rename.rememberAction()
        val saving by rename.isRunning.collectAsState()
        val error by rename.error.collectAsState()
        var name by remember(row.id) { mutableStateOf(row.name) }
        AlertDialog(
            onDismissRequest = { selected = null },
            title = { Text(detail.data ?: row.name) },
            text = {
                OutlinedTextField(name, { name = it }, isError = error != null,
                    label = { Text("Unique name") })
            },
            confirmButton = {
                TextButton(onClick = {
                    catalog.scope.launch {
                        if (rename(Rename(row.id, name)) == RenameProductOutcome.Success) {
                            direct?.refresh()
                            withContext(Dispatchers.Main) { if (selected == row) selected = null }
                        }
                    }
                }, enabled = !saving) { Text("Save") }
            },
        )
    }
}
