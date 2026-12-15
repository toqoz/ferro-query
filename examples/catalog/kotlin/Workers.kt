import ferro.query.QueryDriver
import kotlinx.coroutines.*
import java.util.concurrent.CountDownLatch
import java.util.concurrent.TimeUnit
import java.util.concurrent.atomic.AtomicInteger

fun checkWorkers() = runBlocking {
    val jobs = AtomicInteger(2)
    val barrier = CountDownLatch(2)
    val done = CompletableDeferred<Unit>()
    val driver = QueryDriver(this, {
        barrier.countDown()
        jobs.decrementAndGet()
        check(barrier.await(5, TimeUnit.SECONDS))
        done.complete(Unit)
        true
    }, { if (jobs.get() > 0) 0uL else null }, { emptyList() })
    driver.wake()
    try {
        withTimeout(6_000) { done.await() }
    } finally {
        driver.stop()
    }
    println("Kotlin concurrent reads passed")
}
