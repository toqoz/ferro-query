import Foundation

func checkWorkers() async {
    let started = DispatchSemaphore(value: 0)
    let release = DispatchSemaphore(value: 0)
    let overlapped = DispatchSemaphore(value: 0)
    let lock = NSLock()
    final class Count: @unchecked Sendable { var remaining = 2 }
    let jobs = Count()
    let driver = QueryDriver(runOne: {
        let n = lock.withLock {
            let n = jobs.remaining
            jobs.remaining -= 1
            return n
        }
        if n == 2 {
            started.signal()
            precondition(release.wait(timeout: .now() + 5) == .success)
        } else if n == 1 {
            precondition(started.wait(timeout: .now() + 5) == .success)
            overlapped.signal()
        }
        return n > 0
    }, wakeAfterMs: { lock.withLock { jobs.remaining > 0 ? 0 : nil } }, takeChanged: { [] })
    driver.wake()
    precondition(overlapped.wait(timeout: .now() + 5) == .success)
    release.signal()
    let sent = DispatchSemaphore(value: 0)
    let report = driver.viewport { _, _ in
        precondition(!Thread.isMainThread)
        sent.signal()
        return false
    }
    report(1, 0..<1)
    precondition(sent.wait(timeout: .now() + 5) == .success)
    print("Swift concurrent reads and viewport delivery passed")
}
