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
- `Delivery::checkpoint` saves progress and related local changes atomically.
  Checkpoint versions are independent of payload and schema versions.
- `with_format` configures a decoder for known JSON versions. A newer
  version stays pending. Undecodable known data moves to `sync_quarantine`
  with the raw bytes. Use `Push::quarantined` to flag the affected target.
  Retain a recovery path for these rows.

## Driving a session

Call `start` on startup and when work is available. Concurrent starts
request another pass. `notify` only signals an active run. The host schedules
idle work, retries and further runs after budget exhaustion or interruption.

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
| `sync.run` | Lifetime of the owning run. Reports sent, failed, parked and unsupported totals. |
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
