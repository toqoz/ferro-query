package whit.query

import androidx.compose.foundation.interaction.DragInteraction
import androidx.compose.foundation.lazy.LazyListState
import androidx.compose.runtime.*
import androidx.compose.runtime.saveable.listSaver
import androidx.compose.ui.platform.LocalDensity
import androidx.lifecycle.Lifecycle
import androidx.lifecycle.LifecycleEventObserver
import kotlinx.coroutines.flow.*

/** Can be used with rememberSaveable(stateSaver = …) for a nullable position. */
val queryPositionSaver = listSaver<QueryPosition?, Any>(
    save = { p -> if (p == null) emptyList() else listOf(p.token, p.offset, p.layout) },
    restore = { values ->
        if (values.size != 3) null else {
            val token = values[0] as? String
            val offset = values[1] as? Int
            val layout = values[2] as? String
            if (token == null || offset == null || layout == null) null
            else QueryPosition(token, offset, layout)
        }
    },
)

@Composable
fun queryPositionLayout(): String = LocalDensity.current.let { "${it.density}:${it.fontScale}" }

private data class VisiblePosition(val session: ULong, val revision: ULong, val index: Int, val offset: Int)

@Composable
fun <T, E> rememberQueryPosition(
    state: QueryState<List<T>, E>,
    list: LazyListState,
    access: PositionAccess,
    checkpoint: MutableState<QueryPosition?>?,
    key: (T) -> Any,
    layout: String,
    lifecycle: Lifecycle,
    filter: Any?,
) {
    if (checkpoint == null) return
    // A condition change or lifecycle restart isn't a continuation of an old drag.
    val session = state.window?.session
    var userMoved by remember(state, list, session, filter) { mutableStateOf(false) }
    var dragStarted by remember(state, list, session, filter) { mutableStateOf(false) }
    val currentCheckpoint by rememberUpdatedState(checkpoint)
    val currentKey by rememberUpdatedState(key)
    val currentLayout by rememberUpdatedState(layout)

    fun visible(): VisiblePosition? {
        val session = state.window?.session ?: return null
        val revision = state.revision ?: return null
        if (state.isFetching || state.isPreviousData || state.isPlaceholderData) return null
        val index = list.firstVisibleItemIndex
        val row = state.data?.getOrNull(index) ?: return null
        val info = list.layoutInfo.visibleItemsInfo.firstOrNull { it.index == index } ?: return null
        if (info.key != currentKey(row)) return null
        return VisiblePosition(session, revision, index, list.firstVisibleItemScrollOffset)
    }

    fun save(p: VisiblePosition?) {
        val target = currentCheckpoint ?: return
        if (!userMoved || p == null) return
        val token = access.capture(p.session, p.revision, p.index) ?: return
        val saved = QueryPosition(token, p.offset, currentLayout)
        if (target.value != saved) target.value = saved
        userMoved = false
    }

    LaunchedEffect(state, list, session, filter) {
        // Do not save an automatic anchor restoration or requestScrollToItem.
        list.interactionSource.interactions.collect {
            when (it) {
                is DragInteraction.Start -> {
                    dragStarted = true
                    if (list.isScrollInProgress) userMoved = true
                }
                is DragInteraction.Stop, is DragInteraction.Cancel -> dragStarted = false
            }
        }
    }
    LaunchedEffect(state, list, session, filter) {
        snapshotFlow { Triple(list.isScrollInProgress, dragStarted, visible()) }.collect { (scrolling, drag, p) ->
            if (scrolling && drag) userMoved = true
            if (!scrolling && userMoved) {
                dragStarted = false
                save(p)
            }
        }
    }
    DisposableEffect(state, list, lifecycle, session, filter) {
        val observer = LifecycleEventObserver { _, event ->
            if (event == Lifecycle.Event.ON_PAUSE) save(visible())
        }
        lifecycle.addObserver(observer)
        onDispose { lifecycle.removeObserver(observer) }
    }
}
