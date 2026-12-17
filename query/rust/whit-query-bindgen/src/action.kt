
class @NAME@Action(private val command: @NAME@Command) {
    private val rejectsOverlap = command.rejectsOverlap()
    private val lock = Any()
    private var pending = 0
    private var generation = 0L
    private val running = MutableStateFlow(false)
    private val failure = MutableStateFlow<@ERROR@?>(null)
    val isRunning = running.asStateFlow()
    val error = failure.asStateFlow()

    suspend operator fun invoke(input: @INPUT@): @NAME@Outcome {
        currentCoroutineContext().ensureActive()
        val ticket = synchronized(lock) {
            if (rejectsOverlap && pending > 0) return @NAME@Outcome.Busy
            pending++
            val id = ++generation
            running.value = true
            if (generation == id) failure.value = null
            id
        }
        try {
            return withContext(Dispatchers.IO) {
                val result = command.runCommand(input)
                if (result is @NAME@Outcome.Failed) synchronized(lock) {
                    if (generation == ticket) failure.value = result.reason
                }
                result
            }
        } finally {
            synchronized(lock) {
                pending--
                running.value = pending > 0
            }
        }
    }
}
