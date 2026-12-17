package whit.restore

import androidx.compose.runtime.*
import androidx.compose.runtime.saveable.LocalSaveableStateRegistry
import androidx.compose.runtime.saveable.SaveableStateRegistry
import androidx.compose.runtime.saveable.rememberSaveable
import androidx.navigation3.runtime.NavEntry
import androidx.navigation3.runtime.rememberDecoratedNavEntries
import androidx.navigation3.runtime.rememberSaveableStateHolderNavEntryDecorator
import kotlin.coroutines.CoroutineContext
import kotlinx.coroutines.runBlocking
import org.junit.Test
import org.junit.Assert.assertThrows

private class EmptyTree : AbstractApplier<Unit>(Unit) {
    override fun insertTopDown(index: Int, instance: Unit) {}
    override fun insertBottomUp(index: Int, instance: Unit) {}
    override fun remove(index: Int, count: Int) {}
    override fun move(from: Int, to: Int, count: Int) {}
    override fun onClear() {}
}

private typealias RegistryState = Map<String, List<Any?>>

// Dispose the entire composition between launches. Only the parent registry survives.
private class Window(context: CoroutineContext, saved: RegistryState? = null) {
    private val parent = SaveableStateRegistry(saved) { true }
    private val recomposer = Recomposer(context)
    private val composition = Composition(EmptyTree(), recomposer)
    lateinit var text: MutableState<String>
    lateinit var preview: MutableState<Boolean>
    lateinit var history: List<String>

    @Composable
    private fun Editor() {
        val name = rememberSaveable { mutableStateOf("") }
        val toggle = remember { mutableStateOf(false) }
        SideEffect {
            text = name
            preview = toggle
        }
    }

    fun render(
        owner: String,
        visits: List<String>? = null,
        active: String? = null,
        navigation3: Boolean = false,
    ) {
        composition.setContent {
            CompositionLocalProvider(LocalSaveableStateRegistry provides parent) {
                RestorationHost(owner) {
                    // The host saves its own navigation state, inside the account boundary.
                    val stack = rememberSaveable { mutableStateOf(arrayListOf("home")) }
                    val current = visits ?: stack.value
                    SideEffect {
                        history = current
                        if (visits != null) stack.value = ArrayList(visits)
                    }
                    if (navigation3) {
                        val entries = rememberDecoratedNavEntries(
                            backStack = current,
                            entryDecorators = listOf(rememberSaveableStateHolderNavEntryDecorator()),
                        ) { key -> NavEntry(key, contentKey = key) { Editor() } }
                        entries.last().Content()
                    } else {
                        val holder = rememberVisitStateHolder(current)
                        holder.SaveableStateProvider(active ?: current.last()) { Editor() }
                    }
                }
            }
        }
    }

    fun close(): RegistryState {
        val snapshot = parent.performSave()
        composition.dispose()
        recomposer.cancel()
        return snapshot
    }
}

private fun roundTrip(context: CoroutineContext, navigation3: Boolean) {
    val a = "edit-42-first"
    val b = "edit-42-second"
    val first = Window(context)
    first.render("account", listOf(a), navigation3 = navigation3)
    first.text.value = "parent"
    first.render("account", listOf(a, b), navigation3 = navigation3)
    check(first.text.value.isEmpty())
    first.text.value = "child"
    first.preview.value = true

    val restored = Window(context, first.close())
    restored.render("account", navigation3 = navigation3)
    check(restored.history == listOf(a, b))
    check(restored.text.value == "child" && !restored.preview.value)
    val late = restored.text
    restored.render("account", listOf(a), navigation3 = navigation3)
    check(restored.text.value == "parent")
    late.value = "stale callback"
    restored.render("account", listOf(a, b), navigation3 = navigation3)
    check(restored.text.value.isEmpty())
    restored.close()
}

private fun replacePost(context: CoroutineContext, navigation3: Boolean) {
    val first = "new-post-Aa"
    val next = "new-post-BB"
    check(first.hashCode() == next.hashCode())
    val window = Window(context)
    window.render("account", listOf(first), navigation3 = navigation3)
    window.text.value = "unsent"

    val resumed = Window(context, window.close())
    resumed.render("account", navigation3 = navigation3)
    check(resumed.history == listOf(first) && resumed.text.value == "unsent")
    val outgoing = resumed.text
    resumed.preview.value = true
    // Send and start another post in one composition, with no intermediate dismissal.
    resumed.render("account", listOf(next), navigation3 = navigation3)
    check(resumed.text !== outgoing && resumed.text.value.isEmpty() && !resumed.preview.value)
    resumed.text.value = "second draft"
    outgoing.value = "late edit"
    check(resumed.text.value == "second draft")

    val reopened = Window(context, resumed.close())
    reopened.render("account", navigation3 = navigation3)
    check(reopened.history == listOf(next) && reopened.text.value == "second draft")
    // Probe the retired key after process recreation. Its old text must be gone.
    reopened.render("account", listOf(first), navigation3 = navigation3)
    check(reopened.text.value.isEmpty())
    reopened.close()
}

private fun accounts(context: CoroutineContext) {
    // The strings have identical hash codes. Matching by owner must use the actual value.
    val page = listOf("same-visit")
    val first = Window(context)
    first.render("Aa", page)
    first.text.value = "private"
    val second = Window(context, first.close())
    second.render("BB")
    check(second.history == listOf("home"))
    second.render("BB", page)
    check(second.text.value.isEmpty())
    second.text.value = "other"
    second.render("Aa", page)
    check(second.text.value.isEmpty())
    second.render("BB", page)
    check(second.text.value.isEmpty())
    second.close()
}

private fun hiddenTabs(context: CoroutineContext) {
    val tabs = listOf("inbox", "search")
    val first = Window(context)
    first.render("account", tabs, "search")
    first.text.value = "find"
    first.render("account", tabs, "inbox")
    first.text.value = "mail"
    first.render("account", tabs, "search")
    check(first.text.value == "find")
    val resumed = Window(context, first.close())
    // The app removed a previously hidden tab before rendering the restored tree.
    resumed.render("account", listOf("search"))
    check(resumed.text.value == "find")
    resumed.render("account", tabs, "inbox")
    check(resumed.text.value.isEmpty())
    resumed.close()
}

class RestorationCheck {
    @Test fun customStack() = runBlocking { roundTrip(coroutineContext, navigation3 = false) }
    @Test fun navigation3() = runBlocking { roundTrip(coroutineContext, navigation3 = true) }
    @Test fun replacePostInPlace() = runBlocking { replacePost(coroutineContext, navigation3 = false) }
    @Test fun replacePostInNavigation3() = runBlocking { replacePost(coroutineContext, navigation3 = true) }
    @Test fun tabs() = runBlocking { hiddenTabs(coroutineContext) }
    @Test fun accountChange() = runBlocking { accounts(coroutineContext) }

    @Test fun outgoingVisit() = runBlocking<Unit> {
        val window = Window(coroutineContext)
        window.render("account", listOf("root", "child"))
        window.text.value = "old"
        // The child remains composed while the outgoing transition runs.
        window.render("account", listOf("root"), active = "child")
        window.text.value = "later"
        window.render("account", listOf("root"))
        window.render("account", listOf("root", "child"))
        check(window.text.value.isEmpty())
        window.close()
    }

    @Test fun retiredProviderCannotResumeSavingWhileStillComposed() = runBlocking<Unit> {
        val window = Window(coroutineContext)
        window.render("account", listOf("root", "child"))
        val outgoing = window.text
        outgoing.value = "old"
        window.render("account", listOf("root"), active = "child")
        window.render("account", listOf("root", "child"), active = "child")
        check(window.text === outgoing)
        outgoing.value = "late"
        val reopened = Window(coroutineContext, window.close())
        reopened.render("account")
        check(reopened.text.value.isEmpty())
        reopened.close()
    }

    @Test fun pendingVisitPromotesWithoutRemounting() = runBlocking<Unit> {
        val window = Window(coroutineContext)
        window.render("account", listOf("root"), active = "child")
        val field = window.text
        field.value = "before"
        window.preview.value = true
        window.render("account", listOf("root", "child"), active = "child")
        check(window.text === field && window.text.value == "before" && window.preview.value)
        window.text.value = "after"
        val restored = Window(coroutineContext, window.close())
        restored.render("account")
        check(restored.history == listOf("root", "child"))
        check(restored.text.value == "after" && !restored.preview.value)
        restored.close()
    }

    @Test fun pendingVisitIsNotSavedOrRetainedAfterDismissal() = runBlocking<Unit> {
        val window = Window(coroutineContext)
        window.render("account", listOf("root"), active = "child")
        window.text.value = "abandoned"
        window.render("account", listOf("root"))
        window.render("account", listOf("root", "child"))
        check(window.text.value.isEmpty())
        window.close()

        val pending = Window(coroutineContext)
        pending.render("account", listOf("root"), active = "child")
        pending.text.value = "not registered"
        val restored = Window(coroutineContext, pending.close())
        restored.render("account", listOf("root", "child"))
        check(restored.text.value.isEmpty())
        restored.close()
    }

    @Test fun invalidIdentities() = runBlocking {
        for (visits in listOf(listOf(""), listOf("a", "a"))) {
            val window = Window(coroutineContext)
            try {
                assertThrows(IllegalArgumentException::class.java) { window.render("account", visits) }
            } finally {
                window.close()
            }
        }
    }
}
