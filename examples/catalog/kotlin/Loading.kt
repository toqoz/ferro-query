import ferro.query.reuseRows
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

private data class Row(val id: Int, val title: String)

fun checkRows() {
    val a = Row(1, "first")
    val b = Row(2, "second")
    val result = listOf(b.copy(), a.copy(title = "edited"), Row(3, "new"))
        .reuseRows(listOf(a, b)) { it.id }
    check(result[0] === b)
    check(result[1] !== a && result[1].title == "edited")
    check(runCatching { listOf(a, a).reuseRows(null) { it.id } }.isFailure)
    println("Kotlin row identity passed")
}
