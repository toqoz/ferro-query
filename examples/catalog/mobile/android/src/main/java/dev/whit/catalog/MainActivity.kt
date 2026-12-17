package dev.whit.catalog

import android.os.Bundle
import android.util.AtomicFile
import java.io.File
import java.util.UUID
import androidx.activity.ComponentActivity
import androidx.activity.compose.setContent
import androidx.compose.foundation.clickable
import androidx.compose.foundation.layout.*
import androidx.compose.foundation.lazy.*
import androidx.compose.material3.*
import androidx.compose.runtime.*
import androidx.compose.runtime.saveable.listSaver
import androidx.compose.runtime.saveable.rememberSaveable
import whit.restore.RestorationHost
import whit.restore.rememberVisitStateHolder
import androidx.compose.ui.Modifier
import androidx.compose.ui.unit.dp
import whit.query.*
import kotlinx.coroutines.*
import kotlinx.coroutines.flow.MutableSharedFlow
import uniffi.whit_catalog.*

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
                val file = remember { AtomicFile(File(cacheDir, "demo-directory-v1")) }
                val resume = intent.getBooleanExtra("restore", false)
                RestorationHost(if (resume) "catalog-demo" else "catalog-transient") {
                    DirectoryScreen(catalog, file, resume)
                }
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

// The preview cache stores only IDs. Form fields never go into this file.
private fun restore(file: AtomicFile): List<ProductRow>? = runCatching {
    val ids = file.openRead().bufferedReader().useLines { lines ->
        lines.take(40).map { it.toUInt() }.toList()
    }
    require(ids.first() == 100500u && ids.distinct().size == ids.size)
    ids.map { ProductRow(it, "Product $it") }
}.getOrNull()

private fun save(file: AtomicFile, rows: List<ProductRow>) {
    val start = rows.indexOfFirst { it.id == 100500u }
    if (start < 0) return
    val bytes = rows.drop(start).take(40).joinToString("\n") { it.id.toString() }.toByteArray()
    val output = try { file.startWrite() } catch (_: java.io.IOException) { return }
    try {
        output.write(bytes)
        file.finishWrite(output)
    } catch (_: java.io.IOException) { file.failWrite(output) }
}

private class Edit(val row: ProductRow, val visit: String = UUID.randomUUID().toString())

// Only the original demo rows exist again after process death. An empty page
// during startup cannot establish that a product has disappeared.
private val editSaver = listSaver<MutableState<Edit?>, String>(
    save = { state -> state.value?.let { listOf(it.visit, it.row.id.toString()) }.orEmpty() },
    restore = { saved ->
        val id = saved.getOrNull(1)?.toUIntOrNull()
        val edit = if (id != null && id in 100000u..109999u) {
            Edit(ProductRow(id, "Product $id"), saved.first())
        } else null
        mutableStateOf(edit)
    },
)

@Composable
private fun DirectoryScreen(catalog: Catalog?, file: AtomicFile, resume: Boolean) {
    var text by if (resume) rememberSaveable { mutableStateOf("") } else remember { mutableStateOf("") }
    var filter by remember { mutableStateOf(text) }
    val position = if (resume) {
        rememberSaveable(stateSaver = DirectoryPositionSaver) { mutableStateOf<DirectoryPosition?>(null) }
    } else remember { mutableStateOf<DirectoryPosition?>(null) }
    var selected by if (resume) {
        rememberSaveable(saver = editSaver) { mutableStateOf<Edit?>(null) }
    } else {
        remember { mutableStateOf<Edit?>(null) }
    }
    var postVisit by rememberSaveable { mutableStateOf<String?>(null) }
    // Keep visits alive while the Rust session connects. A new post has no
    // product ID. Its identity is created on opening and saved with the task.
    val editors = rememberVisitStateHolder(listOfNotNull(selected?.visit, postVisit))
    // A persisted index depends on the previous window. Restore its cursor instead.
    val list = if (resume) remember { LazyListState() } else rememberLazyListState()
    var cached by remember(file) { mutableStateOf<List<ProductRow>?>(null) }
    LaunchedEffect(file, catalog) {
        if (catalog == null) cached = withContext(Dispatchers.IO) { restore(file) }
    }
    if (catalog == null) {
        LazyColumn(state = list, modifier = Modifier.safeDrawingPadding().padding(16.dp)) {
            items(cached.orEmpty(), key = { it.id.toLong() }) { row ->
                ListItem(headlineContent = { Text(row.name) }, trailingContent = { Text(row.id.toString()) })
            }
        }
        return
    }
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
            anchor = 100500u, debounceMs = 0u, placeholder = cached.takeIf { filter.isEmpty() },
            restoring = position.takeIf { resume })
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
    LaunchedEffect(rows.revision) {
        if (filter.isEmpty() && rows.revision != null && !rows.isPreviousData) {
            val snapshot = rows.data.orEmpty()
            withContext(Dispatchers.IO) { save(file, snapshot) }
        }
    }
    Column(Modifier.safeDrawingPadding().padding(16.dp)) {
        Row {
            OutlinedTextField(text, { text = it }, Modifier.weight(1f), label = { Text("Search") })
            if (resume) {
                TextButton(onClick = { postVisit = UUID.randomUUID().toString() }) { Text("New post") }
            }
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
                    modifier = Modifier.clickable(enabled = !rows.isPlaceholderData) {
                        catalog.scope.launch { catalog.details.prefetch(row.id) }
                        selected = Edit(row)
                    },
                )
            }
        }
    }
    selected?.let { edit ->
        editors.SaveableStateProvider(edit.visit) {
            val row = edit.row
            val detail = catalog.details.rememberQuery(row.id, placeholder = row.name)
            val rename = catalog.rename.rememberAction()
            val saving by rename.isRunning.collectAsState()
            val error by rename.error.collectAsState()
            var name by if (resume) {
                rememberSaveable { mutableStateOf(row.name) }
            } else {
                remember { mutableStateOf(row.name) }
            }
            AlertDialog(
                onDismissRequest = { if (selected === edit) selected = null },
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
                                withContext(Dispatchers.Main) { if (selected === edit) selected = null }
                            }
                        }
                    }, enabled = !saving) { Text("Save") }
                },
            )
        }
    }
    postVisit?.let { visit ->
        editors.SaveableStateProvider(visit) {
            var body by rememberSaveable { mutableStateOf("") }
            val discard = { if (postVisit == visit) postVisit = null }
            AlertDialog(
                onDismissRequest = discard,
                title = { Text("New post") },
                text = {
                    OutlinedTextField(body, { body = it }, label = { Text("Message") },
                        supportingText = { Text("Demo only. Nothing is sent.") })
                },
                dismissButton = { TextButton(onClick = discard) { Text("Discard") } },
                confirmButton = {
                    TextButton(onClick = {
                        // Simulate success without unmounting the editor first.
                        // A late completion must never replace a newer post.
                        if (postVisit == visit) postVisit = UUID.randomUUID().toString()
                    }, enabled = body.isNotBlank()) { Text("Send & new") }
                },
            )
        }
    }
}
