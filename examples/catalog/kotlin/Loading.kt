import ferro.query.presented
import kotlinx.coroutines.*
import kotlinx.coroutines.flow.*

fun checkLoading() = runBlocking {
    withTimeout(5_000) {
        val fast = flowOf(true, false).presented(1_000) { it }.toList()
        check(fast.none { it.showLoading })
        val input = MutableStateFlow(true)
        val visible = input.presented(20) { it }.stateIn(this)
        check(!visible.value.showLoading)
        visible.first { it.showLoading }
        input.value = false
        visible.first { !it.value && !it.showLoading }
        coroutineContext.cancelChildren()
    }
    println("Kotlin indicator passed")
}
