import androidx.compose.runtime.*
import androidx.compose.runtime.saveable.SaverScope
import androidx.compose.runtime.saveable.SaveableStateRegistry
import androidx.compose.runtime.snapshots.Snapshot
import androidx.compose.runtime.snapshots.SnapshotStateObserver
import androidx.lifecycle.*
import whit.query.*
import kotlinx.coroutines.*
import uniffi.whit_catalog.*

private class Owner : LifecycleOwner {
    override val lifecycle = LifecycleRegistry.createUnsafe(this)
}

private class EmptyTree : AbstractApplier<Unit>(Unit) {
    override fun insertTopDown(index: Int, instance: Unit) {}
    override fun insertBottomUp(index: Int, instance: Unit) {}
    override fun remove(index: Int, count: Int) {}
    override fun move(from: Int, to: Int, count: Int) {}
    override fun onClear() {}
}

private fun checkGranularity() {
    val state = QueryState<List<String>, String>()
    val initial = QueryResult<List<String>, String>(1uL, listOf("Rust"), false, false, null)
    state.apply(initial, false)
    val first = state.data
    Snapshot.sendApplyNotifications()
    val observer = SnapshotStateObserver { it() }
    observer.start()
    try {
        var changes = 0
        var statusChanges = 0
        observer.observeReads("rows", { changes++ }) { state.data }
        observer.observeReads("status", { statusChanges++ }) { state.isFetching }
        state.apply(initial.copy(data = listOf("Rust"), isFetching = true, error = "offline"), true)
        Snapshot.sendApplyNotifications()
        check(state.data === first && changes == 0 && statusChanges == 1)
        state.apply(initial.copy(revision = 2uL, data = listOf("Ruby")), false)
        Snapshot.sendApplyNotifications()
        check(changes == 1)
    } finally {
        observer.stop()
    }
}

private fun checkPositionSaver() {
    val original = FeedPosition("example-token", 12, "1:1")
    val scope = SaverScope { it is String || it is Int || it is ArrayList<*> }
    val registry = SaveableStateRegistry(null, scope::canBeSaved)
    val encoded = with(FeedPositionSaver) { scope.save(original) }!!
    registry.registerProvider("feed") { encoded }
    val restored = SaveableStateRegistry(registry.performSave(), scope::canBeSaved)
    check(FeedPositionSaver.restore(restored.consumeRestored("feed")!!) == original)
    check(restored.consumeRestored("feed") == null)
    println("Compose position Saver passed")
}

fun main() {
    checkGranularity()
    checkPositionSaver()
    runBlocking(Dispatchers.Main + BroadcastFrameClock()) {
        withTimeout(10_000) {
            val owner = Owner()
            val recomposer = Recomposer(coroutineContext)
            val job = launch { recomposer.runRecomposeAndApplyChanges() }
            val composition = Composition(EmptyTree(), recomposer)
            val session = CatalogSession()
            val store = session.searches()
            val command = session.add()
            lateinit var add: AddProductAction
            val queries = SearchQueries(this, store)
            lateinit var result: QueryState<List<String>, SearchFailure>
            suspend fun until(done: () -> Boolean) {
                while (!done()) delay(5)
            }
            try {
                owner.lifecycle.currentState = Lifecycle.State.CREATED
                composition.setContent {
                    add = command.rememberAction()
                    result = queries.rememberQuery("Ru", lifecycle = owner.lifecycle)
                }
                yield()
                check(store.observerCount() == 0uL)
                owner.lifecycle.currentState = Lifecycle.State.STARTED
                until { result.data == emptyList<String>() }
                check(add("Ruby") == AddProductOutcome.Success("Ruby"))
                until { result.data == listOf("Ruby") }
                check(store.observerCount() == 1uL)
                owner.lifecycle.currentState = Lifecycle.State.CREATED
                until { store.observerCount() == 0uL }
                check(add("Rust") == AddProductOutcome.Success("Rust"))
                owner.lifecycle.currentState = Lifecycle.State.STARTED
                until { store.observerCount() == 1uL && result.data == listOf("Ruby", "Rust") }
                composition.dispose()
                until { store.observerCount() == 0uL }
            } finally {
                owner.lifecycle.currentState = Lifecycle.State.DESTROYED
                composition.dispose()
                recomposer.cancel()
                job.join()
                queries.stop()
                store.close()
                command.close()
                session.close()
            }
        }
    }
    println("Compose observation and lifecycle passed")
}
