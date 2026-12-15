@MainActor
func checkReactive() async throws {
    let catalog = SearchStore(idleLimit: 8)
    let queries = SearchQueries(catalog)
    let model = queries.observed("ru", debounceMs: 30, keepPrevious: true)
    precondition(!catalog.runOne())
    let task = Task { await model.run() }
    func expect(_ items: [String]) async throws {
        let end = ContinuousClock.now + .seconds(5)
        while model.data != items || model.isPreviousData == true {
            precondition(ContinuousClock.now < end, "Timed out waiting for search")
            try await Task.sleep(for: .milliseconds(5))
        }
    }
    try await expect(["Ruby", "Rust"])
    precondition(catalog.observerCount() == 1)
    model.key = "rus"
    model.key = "rust"
    try await expect(["Rust"])
    model.key = "ru"
    try await expect(["Ruby", "Rust"])
    task.cancel()
    await task.value
    catalog.refresh()
    precondition(!catalog.runOne())
    model.key = "py"
    precondition(model.data == nil && catalog.observerCount() == 0)
    let restarted = Task { await model.run() }
    try await expect(["Python"])
    restarted.cancel()
    await restarted.value
    print("Swift reactive search passed")
}

@MainActor
func checkLoading() async throws {
    let store = SearchStore(idleLimit: 1)
    store.setPaused(paused: true)
    let queries = SearchQueries(store)
    let model = queries.observed("ru", loadingDelay: .milliseconds(30))
    let task = Task { await model.run() }
    let end = ContinuousClock.now + .seconds(5)
    while !model.showLoading {
        precondition(ContinuousClock.now < end)
        try await Task.sleep(for: .milliseconds(2))
    }
    queries.setPaused(false)
    while model.data == nil {
        precondition(ContinuousClock.now < end)
        try await Task.sleep(for: .milliseconds(2))
    }
    precondition(!model.showLoading)
    task.cancel()
    await task.value
    print("Swift indicator passed")
}
