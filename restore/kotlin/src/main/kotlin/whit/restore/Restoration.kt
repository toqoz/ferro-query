package whit.restore

import androidx.compose.runtime.Composable
import androidx.compose.runtime.CompositionLocalProvider
import androidx.compose.runtime.DisposableEffect
import androidx.compose.runtime.SideEffect
import androidx.compose.runtime.remember
import androidx.compose.runtime.rememberUpdatedState
import androidx.compose.runtime.saveable.LocalSaveableStateRegistry
import androidx.compose.runtime.saveable.SaveableStateHolder
import androidx.compose.runtime.saveable.SaveableStateRegistry
import androidx.compose.runtime.saveable.listSaver
import androidx.compose.runtime.saveable.rememberSaveable
import androidx.compose.runtime.saveable.rememberSaveableStateHolder
import java.util.logging.Level
import java.util.logging.Logger

private val restoreLog = Logger.getLogger("WhitRestore")

private inline fun <T> traceVisits(operation: String, size: Int, block: () -> T): T {
    if (!restoreLog.isLoggable(Level.FINE)) return block()
    val start = System.nanoTime()
    var outcome = "failed"
    try {
        val result = block()
        outcome = "ok"
        return result
    } finally {
        val elapsed = System.nanoTime() - start
        restoreLog.fine("restore.$operation outcome=$outcome visits=$size elapsed_ns=$elapsed")
    }
}

/**
 * Isolate the entire subtree, including its saveable navigation stack, by account or session.
 * A changed owner starts fresh even when the parent registry is restoring a previous process.
 * Use a stable, non-secret identifier. Wait until the identity is known before entering this scope.
 */
@Composable
public fun RestorationHost(owner: String, content: @Composable () -> Unit) {
    rememberVisitStateHolder(listOf(owner)).SaveableStateProvider(owner, content)
}

/**
 * Keep the saved state of all live visits, including hidden tabs. Pass a distinct stable String
 * per visit to [SaveableStateHolder.SaveableStateProvider]. Derive [liveVisitIds] from the
 * committed navigation state, including off-screen entries. A provider entered before
 * registration keeps its fields in memory and promotes them on registration. A retired
 * provider never saves again; use a fresh ID for a new visit.
 *
 * For Navigation 3, its standard saveable decorator already owns individual entry lifetimes.
 * Use this helper for custom containers without a pop callback.
 */
@Composable
public fun rememberVisitStateHolder(liveVisitIds: Collection<String>): SaveableStateHolder {
    val holder = rememberSaveableStateHolder()
    val current = liveVisitIds.toSet()
    require(current.size == liveVisitIds.size) { "Each live visit must have its own ID" }
    require(current.none(String::isBlank)) { "Visit IDs must not be blank" }

    // Restoring the last committed IDs lets us retire entries removed while the process was gone.
    val previous = rememberSaveable(saver = visitSaver) { mutableSetOf<String>() }
    SideEffect {
        // An abandoned recomposition must never discard an editor.
        if (previous != current) {
            for (id in previous) if (id !in current) holder.removeState(id)
            previous.clear()
            previous.addAll(current)
        }
    }
    val live = rememberUpdatedState(current)
    return remember(holder) {
        object : SaveableStateHolder by holder {
            @Composable
            override fun SaveableStateProvider(key: Any, content: @Composable () -> Unit) {
                require(key is String && key.isNotBlank()) { "Visit ID must be a nonblank String" }
                val registered = key in live.value
                holder.SaveableStateProvider(key) {
                    val registry = checkNotNull(LocalSaveableStateRegistry.current)
                    val gate = remember(registry) {
                        VisitRegistry(registry, registered, key in previous && !registered)
                    }
                    SideEffect { gate.commit(registered) }
                    DisposableEffect(gate) {
                        onDispose {
                            if (!gate.wasRegistered) holder.removeState(key)
                        }
                    }
                    CompositionLocalProvider(LocalSaveableStateRegistry provides gate, content = content)
                }
            }
        }
    }
}

private val visitSaver = listSaver<MutableSet<String>, String>(
    save = { traceVisits("save", it.size) { it.toList() } },
    restore = { traceVisits("load", it.size) { it.toMutableSet() } },
)

/**
 * The real holder still owns save/restore and hidden visits. This registry only
 * gates providers, not their values, so promotion never remounts content.
 */
private class VisitRegistry(
    private val delegate: SaveableStateRegistry,
    private val restoreOnEntry: Boolean,
    retiredOnEntry: Boolean,
) : SaveableStateRegistry {
    private enum class Phase { Pending, Active, Retired }
    private var phase = if (retiredOnEntry) Phase.Retired else Phase.Pending
    private var warned = false
    private val entries = mutableListOf<Registration>()
    val wasRegistered: Boolean get() = phase != Phase.Pending

    private inner class Registration(
        val key: String,
        val provider: () -> Any?,
    ) : SaveableStateRegistry.Entry {
        var entry: SaveableStateRegistry.Entry? = null
        override fun unregister() {
            entry?.unregister()
            entry = null
            entries.remove(this)
        }
    }

    override fun consumeRestored(key: String): Any? =
        if (phase == Phase.Active || (phase == Phase.Pending && restoreOnEntry))
            delegate.consumeRestored(key) else null

    override fun canBeSaved(value: Any): Boolean = delegate.canBeSaved(value)

    override fun registerProvider(key: String, valueProvider: () -> Any?): SaveableStateRegistry.Entry {
        val registration = Registration(key, valueProvider)
        entries.add(registration)
        if (phase == Phase.Active) registration.entry = delegate.registerProvider(key, valueProvider)
        return registration
    }

    override fun performSave(): Map<String, List<Any?>> =
        if (phase == Phase.Active) delegate.performSave() else emptyMap()

    fun commit(registered: Boolean) {
        when {
            phase == Phase.Pending && registered -> {
                phase = Phase.Active
                for (item in entries) item.entry = delegate.registerProvider(item.key, item.provider)
            }
            phase == Phase.Active && !registered -> {
                phase = Phase.Retired
                for (item in entries) {
                    item.entry?.unregister()
                    item.entry = null
                }
            }
            phase == Phase.Pending && !warned -> {
                warned = true
                restoreLog.warning(
                    "Rendering an unregistered visit; its fields remain in memory until registration."
                )
            }
        }
    }
}
