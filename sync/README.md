# Whit Sync

Commit a local edit and its outgoing work together. Send the request after
the transaction ends. Commit the reply and acknowledgement together.
The application supplies its transport, retry policy and conflict rules.

## A durable command

Install `SCHEMA` once in the application's migration history. Use one
database per account and share one `Runner` across its workers. Queue and
stream names are persistent identifiers. The owner is a consistency check.
Mixing accounts in one database is unsupported. An owner mismatch aborts
the scan before sending the request. Reopening the same queue will encounter
the same row until the host selects the correct database or repairs its data.
Choose a stable SQLite key encoding.

```rust
use whit_sqlite::{Config, Database, Error, Session};
use whit_sync::{Decision, Outbox, Push, Revision, Runner, SCHEMA};

const SUBMIT: Outbox<String, String> = Outbox::new("submit");

struct Client;

impl Push<String, String> for Client {
    type Reply = bool;
    type Error = Error;

    fn owner(&self) -> &str { "account" }

    fn prepare(&self, _: &Session<'_>, _: &String) -> Result<Option<String>, Error> {
        // Immutable commands already contain a request.
        unreachable!()
    }

    fn apply(&self, tx: &Session<'_>, key: &String, _: &String, accepted: bool,
             _: Revision) -> Result<Decision<Error>, Error> {
        if !accepted { return Ok(Decision::Retry); }
        tx.execute("UPDATE jobs SET sent=1 WHERE id=?1", [key])?;
        Ok(Decision::Done)
    }
}

// Replace this stub with your transport.
fn send(_id: &str, _body: &str) -> bool { true }
# fn main() -> Result<(), Box<dyn std::error::Error>> {
let dir = tempfile::tempdir()?;
let db = Database::open(dir.path().join("jobs.db"), Config::default(), &[
    SCHEMA, "CREATE TABLE jobs(id TEXT PRIMARY KEY, sent INTEGER DEFAULT 0)",
])?;
let runner = Runner::default();
// The job and its delivery commit together, or not at all.
SUBMIT.enqueue_with(&db, "account", "job-1".into(), |tx| {
    tx.execute("INSERT INTO jobs(id) VALUES(?1)", ["job-1"])?;
    Ok(((), "print".to_string()))
})?;
let mut run = runner.start();
run.limit_scans(8);
while let Some(batch) = run.next_push() {
    let mut pending = SUBMIT.deliveries(&db, &Client, batch);
    while let Some(delivery) = pending.next()? {
        let (id, body) = delivery.request();
        let reply = send(id, body);
        delivery.settle(reply)?;
    }
}
if run.batch.exhausted() {
    // Schedule another run with a fresh budget.
}
assert_eq!(run.batch.sent, 1);
# Ok(())
# }
```

Replace the sample transport with a synchronous or asynchronous call.
An interrupted request can reach the server more than once. Use an
idempotent operation or a stable server-side deduplication key.

## State updates and recovery

- `schedule_with` and `enqueue_with` run a local write and register its
  delivery in one transaction. The closure returns its result together
  with the key to schedule or the request to enqueue. Use `schedule`,
  `enqueue` and `cancel_pending` directly inside `Database::write` when
  one operation needs several of them or a condition between them.
  Funnel every write to a synced table through these paths, since no
  trigger schedules a missed write.
- Use `schedule` for mutable state. Repeated edits coalesce until
  `Push::prepare` freezes a request. A later edit survives acknowledgement
  of that request. Check `Revision::Superseded` before applying remote data.
- Use `enqueue` for independent commands with unique IDs. Never store
  credentials in the request. Payloads and checkpoints persist in SQLite.
- `Retry` preserves the frozen request. `Rejected` consumes the attempted
  revision. `Park` transfers responsibility for the entire target to the
  application. `Stop` commits local failure handling and propagates an error.
  The runner gives that delivery no backoff of its own: the `Failure` the
  host maps the error to decides when the job, and with it the delivery,
  runs again.
- `Delivery::checkpoint` saves progress and related local changes atomically.
  Checkpoint versions are independent of payload and schema versions.
- `with_format` configures a decoder for known JSON versions. A newer
  version stays pending. Undecodable known data moves to `sync_quarantine`
  with the raw bytes. Use `Push::quarantined` to flag the affected target.
  Retain a recovery path for these rows.

## Driving a session

Call `start` on startup and when work is available. Concurrent starts
request another pass. `notify` only signals an active run. Idle work,
retries and further runs after budget exhaustion or interruption are
scheduled by the host, usually through `Driver` (below).

`limit_scans(n)` gives **each named queue** up to n scans per run. Drain
every queue in each push step, even when an earlier queue used its budget.
A scan includes all pages through its initial high-water mark. Reopening
a queue or receiving a wake does not reset its allowance.

Check `run.batch.exhausted()` after the driver finishes. It is true if a
scan was denied or the budget prevented servicing a pending wake. Schedule
a fresh run in that case. A deferred rescan can turn out to be empty.
Simply using the final scan does not by itself set the flag. A zero limit
prevents all scans, so avoid automatically retrying with a zero budget.

Use `next_step` for push, one pull and any requested follow-up pushes.
Fetch from `Pull::position` outside the transaction. Pass the starting and
ending positions to `Pull::commit` with the import closure. A stale start
or backwards range fails before import. A committed empty range at zero
is distinguishable with `completed`.

Custom `Store` implementations must roll back all writes on closure failure.
Keep transport outside `prepare`, `apply` and all transaction callbacks.

## Starting a push after commit

Every successful `schedule` and `enqueue` raises the `OutboxScheduled`
signal of [whit-sqlite](../sqlite), including calls from `Push::apply`.
Preparing, checkpointing and acknowledging deliveries also write to
`sync_outbox` but do not signal, and neither does `cancel_pending`. The
handler runs once per committed transaction, after the writer is released.
A rollback signals nothing.

```rust
# use whit_sqlite::{Config, Database};
# fn main() -> whit_sqlite::Result<()> {
# let dir = tempfile::tempdir().unwrap();
let db = Database::open(dir.path().join("app.db"), Config::default(), &[whit_sync::SCHEMA])?
    .on_signal::<whit_sync::OutboxScheduled>(|| {
        // Wake the sync worker, for example by sending it an event.
    });
# Ok(())
# }
```

Writes from other processes do not reach this handler. Rescan on launch
and foreground, and from the platform's own cross-process notification.

## Running sync on a thread

`Engine` is the standard way to run an account's sync. It owns the
`Runner` and the `Driver`, starts jobs, builds their reports, keeps the
backoffs and the scan budget, and runs everything on one thread. The
application writes only the push and pull steps, plus its transport,
error classification and conflict rules. Nothing else can start the
engine's runner. A refresh requests both steps even when a push is running.

Create the engine before the database, so commit signals reach it from
the first write. The first job pushes to recover work left by an earlier
process. When credentials arrive later, set `Options::start_paused` to
`true`. Queue a refresh before `resume()` to recover and pull in one job.

```rust
use std::sync::Arc;
use whit_sqlite::{Config, Database, Error, Session};
use whit_sync::{
    Batch, Decision, Engine, Failure, Handler, JobKind, Outbox, OutboxScheduled,
    PullOutcome, Push, Report, Revision, SCHEMA,
};

const NOTES: Outbox<String, String> = Outbox::new("notes");
# struct Client;
# impl Push<String, String> for Client {
#     type Reply = bool;
#     type Error = Error;
#     fn owner(&self) -> &str { "account" }
#     fn prepare(&self, _: &Session<'_>, key: &String) -> Result<Option<String>, Error> { Ok(Some(key.clone())) }
#     fn apply(&self, _: &Session<'_>, _: &String, _: &String, ok: bool, _: Revision) -> Result<Decision<Error>, Error> {
#         Ok(if ok { Decision::Done } else { Decision::Retry })
#     }
# }
# fn send(_: &str, _: &str) -> bool { true }

# fn main() -> Result<(), Box<dyn std::error::Error>> {
# let dir = tempfile::tempdir()?;
let engine = Engine::default();
let db = Arc::new(
    Database::open(dir.path().join("app.db"), Config::default(), &[SCHEMA])?
        .on_signal::<OutboxScheduled>(engine.waker()),
);
struct Notes(Arc<Database>);
impl Handler for Notes {
    fn started(&mut self, kind: JobKind) {
        // Publish progress for this job.
    }

    fn push(&mut self, batch: &mut Batch) -> Result<(), Failure> {
        let mut pending = NOTES.deliveries(&*self.0, &Client, batch);
        while let Some(delivery) = pending.next().map_err(|_| Failure::Transient)? {
            let (key, body) = delivery.request();
            let reply = send(key, body);
            delivery.settle(reply).map_err(|_| Failure::Transient)?;
        }
        Ok(())
    }

    fn pull(&mut self, batch: &Batch) -> Result<PullOutcome, Failure> {
        if batch.unsupported > 0 {
            return Ok(PullOutcome::Deferred);
        }
        // Fetch outside the transaction, then import with Pull::commit.
        Ok(PullOutcome::Committed)
    }

    fn finished(&mut self, report: Report, batch: &Batch) {
        // Publish the result, including batch.sent and report.failure.
    }
}
let worker = engine.spawn(Notes(db.clone()))?;

db.write(|tx| NOTES.schedule(tx, "note-1".into(), "account"))?; // pushes by itself
worker.refresh();    // pull-to-refresh
worker.pause();      // background restrictions
worker.resume();     // foreground or reconnect: retry failures now
worker.authorized(); // after replacing credentials
worker.stop();       // sign-out: before closing the database
# Ok(())
# }
```

The optional `started` and `finished` hooks bracket **one job**. They run
on the worker thread outside the engine lock, so a hook can call the
handle. The handler can keep a download count or a session token across
steps without sharing it with other threads. `finished` sees the final
batch after the driver records the result, including errors. A deferred
pull reports `pulled == false` and waits for another refresh.

Refreshes received before a job starts share that sync. Refreshes during
it request one follow-up sync. For a pull-to-refresh control, call
`worker.refresh_and_wait()` off the UI thread. It waits through the
applicable `finished` hook, including a failed attempt. It returns
without waiting for a pause, outage or credential block to clear.
Subsequent retries have their own start and finish.

Return a `Failure` from a step to end the job early. The engine records
which phase failed, so a failed pull does not hold back pushes: a
`Transient` pull is retried by a later sync while new work still pushes.
`Outage` holds back all work, `Unauthorized` waits for `authorized`. A
failed delivery returns `Decision::Retry` from `apply` instead, and only
that delivery waits. The error of a `Decision::Stop` comes back from
`settle`: map it to the `Failure` that fits, such as `Unauthorized` for
refused credentials, because that alone decides when the delivery is
sent again. A panicking step counts as `Transient` for its
phase, and the pushes before it still count. `Options` sets the backoff,
the scan budget (`Option<NonZeroU32>`, 8 by default) and the clock.

`Handle` (from `engine.handle()` or `worker.handle()`) offers `wake`,
`refresh` and `authorized` to other threads. Each call only records the
request and never waits for a running job. Call `wake` from a
cross-process notification when another process writes the database.

`stop`, including by drop, waits for the running step to return and runs
no further step, so a refresh that was pushing does not go on to pull. Whit does not interrupt the transport, so cancel it from the
application when stopping must be quick. A delivery that was not settled
stays frozen and is replayed later. Stop the worker before closing its
database. Dropping the worker from inside a step, for example by
releasing the last reference to an account on the sync thread, stops it
after that step without waiting for itself.

Applications with their own async runtime can drive `Driver` and
`Runner` directly, as in the next section. Then that code is the
only owner of the runner: do not also start it elsewhere.

## Driving sync yourself

For a custom runtime, `Driver` decides when to push, when to sync and
how long to wait. It is a deterministic state machine: give it events
and the current time, then
ask `poll` for the next job. It never spawns threads, sleeps, reads the
clock or touches the network. The host's executor owns all of that, so
progress can be tested with a simulated clock, as in
[the driver tests](tests/driver.rs).

| Event | Effect |
| --- | --- |
| `Scheduled` | Push now. A push already running is followed by another. |
| `Wake` | Same as `Scheduled`, for writes from another process. Call it from the platform's own notification. Whit does not poll. |
| `Resumed` | Launch, foreground or regained connectivity. Push now and clear job and outage backoffs. Also call `Runner::retry_now`. |
| `Refresh` | Push, pull once, then push anything scheduled meanwhile. |
| `Completed(job, report)` | Ends that job. Reports for any other job are ignored. |
| `Authorized` | New credentials. Resumes after `Failure::Unauthorized`. |

New work and earlier failures are tracked separately, so new work never
waits behind a failure and never resends one early.

| Failure | Retry | New work |
| --- | --- | --- |
| `Decision::Retry` for one delivery | That delivery, after its own backoff in the `Runner`, counted from the reply. | Pushes at once and skips it. |
| `Decision::Stop` | As the `Failure` the host maps its error to. The delivery gets no backoff of its own. | As that `Failure`. |
| `Failure::Transient` for a push or sync | That job kind, after its backoff. A failed pull is retried by a sync only. | Pushes at once. |
| `Failure::Outage` | Everything, after the backoff or `Resumed`. A request sent before the last `Resumed` retries once at once instead. | Waits too. |
| `Failure::Unauthorized` | After `Authorized`. A job that started with older credentials does not stop the driver. | Waits too. |
| `Failure::Interrupted` | At once, without a penalty. | Pushes at once. |

A report keeps the push and pull outcomes apart. The push outcome
(`PushReport`) decides whether to continue, whatever the pull did, and
`StepFailure` names the phase that ended the job.

The `Runner` keeps three things for each failed delivery, with separate
lifetimes: the count of consecutive failures, which lasts until the
delivery succeeds; the earliest time it may be sent again, which holds
attempts back until its backoff ends; and an alarm, which starts one job
and is then gone. Only a delivery the run can still attempt uses up its
alarm: a push pass takes every due alarm when it starts, except those of
deliveries this run already attempted, and an attempt takes the alarm of
its delivery. So a deadline that has passed cannot start job after job
when its delivery was removed by a pull, its acknowledgement rolled back,
or its job failed before the scan, and a delivery that failed earlier in
the same run keeps its alarm for the next job. A full scan of a queue
forgets the retries of rows that are gone, so a long-lived runner does
not accumulate them.
`Batch::next_retry` reports the earliest alarm still held, including one
that came due during a slow pull, and the driver replaces its copy with
that value.

A sync job that reports neither `pulled` nor a failure skipped its pull
on purpose, for example with `Step::Pull(batch) if batch.unsupported > 0`
while a request in a newer format is queued. The driver does not rerun
it, and drops any earlier pull retry with its failure count: the pull
waits for the next `Refresh`. New work still pushes.

A budget-limited run that made progress continues at once. Spending the
budget without progress backs off. `Rejected`, `Park` and quarantine are
final. `Backoff::new` rejects a zero initial delay and limits above a day.

```rust
use std::sync::mpsc::{Receiver, RecvTimeoutError};
use std::time::Instant;
use whit_sync::{Driver, Event, Next, Report, Runner};

# fn push(_: &Runner, _: Instant) -> Report { Report::default() }
# fn sync(_: &Runner, _: Instant) -> Report { Report::default() }
// `push` drains the outboxes with `runner.start()` and `next_push`,
// `sync` uses `next_step` to push, pull and drain, as above. Both return
// `Report::from_batch(&run.batch)`, marked `.pulled()` after a pull and
// `.failed(StepFailure::Push(..))` or `StepFailure::Pull(..)` if a phase
// ended early.
fn work(runner: &Runner, events: Receiver<Event>) {
    let mut driver = Driver::default();
    let mut deliver = |driver: &mut Driver, event: Event| {
        if event == Event::Resumed {
            runner.retry_now();
        }
        driver.on_event(event, Instant::now());
    };
    deliver(&mut driver, Event::Resumed);
    loop {
        // Events that arrived during the last job come first.
        while let Ok(event) = events.try_recv() {
            deliver(&mut driver, event);
        }
        let now = Instant::now();
        let event = match driver.poll(now) {
            Next::Push(job) => Event::Completed(job, push(runner, now)),
            Next::Sync(job) => Event::Completed(job, sync(runner, now)),
            // Wake for the deadline or for a new event, whichever is first.
            Next::WaitUntil(at) => match events.recv_timeout(at - now) {
                Ok(event) => event,
                Err(RecvTimeoutError::Timeout) => continue,
                Err(RecvTimeoutError::Disconnected) => return,
            },
            Next::Idle => match events.recv() {
                Ok(event) => event,
                Err(_) => return,
            },
        };
        deliver(&mut driver, event);
    }
}
# let (tx, rx) = std::sync::mpsc::channel();
# drop(tx);
# work(&Runner::default(), rx);
```

Always report completion, including on cancellation: the driver treats
the job as running until then. `is_syncing` exposes that memory-only
state to the UI. Pending deliveries and conflicts belong in the database.
Per-delivery deadlines also live in memory, so a new process retries at once.
`Runner::with_clock` replaces the time source for those deadlines, for
example with simulated time in tests.

`Run::next_step` passes the batch so far to `Step::Pull`, so a pull can
wait while a request in an unsupported format is still queued.

## Trace a sync run

Enable the `tracing` feature on `whit-sync`. Install [Whit Tracing](../tracing)
once or enable the `whit_sync` target on your subscriber. The crate has no
runtime dependency on a subscriber or exporter.

`Run::span()`, `Batch::span()` and `Delivery::span()` exist only with
`whit-sync/tracing` enabled. If your application supports both builds,
forward the feature in its Cargo.toml and gate the instrumentation at
the call site, as in the async example below.

```toml
[features]
tracing = ["whit-sync/tracing", "dep:tracing"]
```

| Signal | Meaning |
| --- | --- |
| `sync.run` | Lifetime of the owning run. Reports sent, retried, rejected, parked, quarantined and unsupported totals. |
| `sync.coalesced` | Another caller requested work while a run was active. |
| `sync.push` | Initial pass or wake-driven pass. |
| `sync.delivery` | Time from reservation to settlement or abandonment, including transport wait. |
| `sync.pull` | Time between yielding the pull step and advancing the driver. |
| `sync.pull.commit` | Cursor validation, application import and cursor update in one transaction. |
| `sync.unsupported`, `sync.quarantined` | A newer format remains queued or an unreadable request moved to quarantine. |

A run ends with `drained`, `scan_limit` or `interrupted`. `scan_limit` matches
`Batch::exhausted()` on normal completion. These describe the driver,
not remote success. For example, a drained run can have
failed requests awaiting a future retry. Delivery outcomes distinguish
`sent`, `retry`, `parked`, `rejected`, `stopped`, `abandoned`,
`failed` and `panicked`. DEBUG also shows scheduling, enqueue,
cancellation and checkpoint calls. A surrounding transaction can roll back.

### Attach application I/O

Whit holds span handles across suspension points. No thread-local guard
is kept while the caller owns a delivery. Enter its span for a synchronous
call or use Rust tracing's `Instrument` for a future.

```rust
# async fn send<S, P>(db: &S, push: &P, batch: &mut whit_sync::Batch) -> Result<(), S::Error>
# where S: whit_sync::Store, P: whit_sync::Push<String, String, Error = S::Error, Reply = bool> {
# async fn transmit(_key: &str, _body: &str) -> bool { true }
#[cfg(feature = "tracing")]
use tracing::Instrument;

let queue = whit_sync::Outbox::<String, String>::new("submit");
let mut work = queue.deliveries(db, push, batch);
while let Some(delivery) = work.next()? {
    let (key, request) = delivery.request();
    let call = transmit(key, request);
    #[cfg(feature = "tracing")]
    let call = call.instrument(delivery.span());
    let reply = call.await;
    delivery.settle(reply)?;
}
# Ok(())
# }
```

For synchronous I/O use `delivery.span().in_scope(|| client.send(key, request))`.
During `Step::Pull`, wrap the fetch and `Pull::commit` with `run.span()`.
This puts [HTTP attempts](../tracing/inspection.md) under the correct
delivery or pull. A standalone cursor commit inherits its caller's span.
The [integration test](tests/telemetry.rs) exercises a retry, interruption
and replay with a local subscriber.

Queue names, streams, account identifiers, keys, requests, checkpoints
and replies are excluded. No tracing identifiers are persisted. A later
run that replays a request starts its own trace.
