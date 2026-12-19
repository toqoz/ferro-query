
private class WhitTraceElement(val span: WhitTrace) :
    kotlin.coroutines.AbstractCoroutineContextElement(Key) {
    companion object Key : kotlin.coroutines.CoroutineContext.Key<WhitTraceElement>
}

suspend fun <T> withWhitSpan(name: String, work: suspend CoroutineScope.() -> T): T {
    val parent = currentCoroutineContext()[WhitTraceElement]?.span
    return WhitTrace(name, parent).use { span ->
        withContext(WhitTraceElement(span), work)
    }
}

/** The innermost span, for custom exports that accept `parent: WhitTrace?`. */
suspend fun currentWhitTrace(): WhitTrace? = currentCoroutineContext()[WhitTraceElement]?.span

suspend fun whitEvent(name: String) {
    currentCoroutineContext()[WhitTraceElement]?.span?.event(name)
}
