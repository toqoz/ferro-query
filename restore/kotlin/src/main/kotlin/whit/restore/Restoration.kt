package whit.restore

import androidx.compose.runtime.Composable
import androidx.compose.runtime.SideEffect
import androidx.compose.runtime.remember
import androidx.compose.runtime.rememberUpdatedState
import androidx.compose.runtime.saveable.SaveableStateHolder
import androidx.compose.runtime.saveable.listSaver
import androidx.compose.runtime.saveable.rememberSaveable
import androidx.compose.runtime.saveable.rememberSaveableStateHolder

/**
 * Isolate the entire subtree, including its saveable navigation stack, by account or session.
 * A changed owner starts fresh even when the parent registry is restoring a previous process.
 * Use a stable, non-secret identifier. Wait until the identity is known before entering this scope.
 */
@Composable
public fun RestorationScope(owner: String, content: @Composable () -> Unit) {
    rememberRestorationHolder(listOf(owner)).SaveableStateProvider(owner, content)
}

/**
 * Keep the saved state of all live visits, including hidden tabs. Pass a distinct stable String
 * per visit to [SaveableStateHolder.SaveableStateProvider]. Derive [liveVisitIds] from the
 * committed navigation state, including off-screen entries. Only render IDs in that collection.
 *
 * For Navigation 3, its standard saveable decorator already owns individual entry lifetimes.
 * Use this helper for custom containers without a pop callback.
 */
@Composable
public fun rememberRestorationHolder(liveVisitIds: Collection<String>): SaveableStateHolder {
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
                // Only validate on entry. An outgoing visit may still be animating after a pop.
                val id = remember(key) {
                    require(key is String && key in live.value) { "Unknown visit ID" }
                    key
                }
                holder.SaveableStateProvider(id, content)
            }
        }
    }
}

private val visitSaver = listSaver<MutableSet<String>, String>(
    save = { it.toList() },
    restore = { it.toMutableSet() },
)
