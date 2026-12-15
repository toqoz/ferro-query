import dev.ferro.catalog.ManualDirectory
import ferro.query.Viewport
import kotlinx.coroutines.*
import kotlinx.coroutines.flow.*
import uniffi.ferro_catalog.*

fun checkDirectory() {
    CatalogSession.demo().use { session ->
        session.directory().use { store ->
            val count = if (System.getenv("FERRO_BENCH") == "1") 120 else 4
            val samples = listOf(mutableListOf<Long>(), mutableListOf<Long>())
            repeat(count) { i ->
                val anchor = (100500 + i * 67).toUInt()
                val result = arrayOfNulls<List<ProductRow>>(2)
                for (path in listOf(i % 2, 1 - i % 2)) {
                    val start = System.nanoTime()
                    result[path] = if (path == 0) session.manualWindow("", anchor).items
                    else store.observeAt("", anchor).use { view ->
                        check(store.runOne())
                        val rows = view.snapshot(null)!!.updated!!.items
                        view.unsubscribe()
                        rows
                    }
                    samples[path].add(System.nanoTime() - start)
                }
                check(result[0] == result[1] && result[0]!!.size == 250)
            }
            check(session.sourceReads() == (count * 2).toULong())
            if (count == 120) listOf("manual", "generated").forEachIndexed { index, path ->
                val t = samples[index].drop(20).sorted().map { it / 1000 }
                println("Kotlin $path p50/p95/p99 us: ${t[49]}/${t[94]}/${t[98]}")
            }
            store.observeAt("", 100500u).use { view ->
                check(store.runOne())
                val initial = view.snapshot(null)!!
                val index = initial.updated!!.anchorIndex!!
                view.visible(initial.revision!!, index, index + 10u)
                session.prepend().use { check(it.runCommand(10u) == PrependOutcome.Success) }
                check(store.runOne())
                val after = view.snapshot(null)!!.updated!!
                check(after.items[after.anchorIndex!!.toInt()].id == 100500u)
                check(view.snapshot(after.revision)!!.updated == null)
                view.setFilter("New ")
                val pending = view.snapshot(after.revision)!!
                check(pending.previous && pending.updated == null)
                Thread.sleep(store.wakeAfterMs()!!.toLong())
                check(store.runOne() && view.snapshot(null)!!.updated!!.items.size == 10)
                view.unsubscribe()
            }
        }
    }
    println("Kotlin directory comparison passed")
}

fun checkManualModel() = runBlocking {
    withTimeout(5000) {
        CatalogSession.demo().use { session ->
            coroutineScope {
                val manual = ManualDirectory(session)
                val ranges = MutableSharedFlow<Viewport>(replay = 1)
                val result = manual.observe("", ranges).stateIn(this)
                val first = result.value
                check(first.data!![first.window!!.anchorIndex!!].id == 100500u)
                ranges.emit(Viewport(first.revision!!, 230, 240))
                val second = result.first { it.revision != first.revision }
                check(second.data!!.first().id > first.data!!.first().id)
                manual.refresh()
                result.first { it.revision != second.revision }
                coroutineContext.cancelChildren()
            }
        }
    }
    println("Kotlin manual list passed")
}
