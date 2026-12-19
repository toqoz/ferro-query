#![doc = include_str!("../README.md")]
#![forbid(unsafe_code)]

/// Install once as an application migration, before the first sync.
pub const SCHEMA: &str = include_str!("../schema.sql");

#[cfg(feature = "tracing")]
mod diagnostics;
mod driver;
mod pull;
mod worker;
use driver::{Alarm, Failures, NotBefore};
pub use driver::{
    Backoff, Clock, Driver, Event, Failure, Job, Next, PushReport, Report, StepFailure, SystemClock,
};
pub use pull::Pull;
pub use worker::{Engine, Handle, Options, Worker};

use serde::{Serialize, de::DeserializeOwned};
use std::{
    collections::{HashMap, HashSet},
    marker::PhantomData,
    sync::{
        Arc, Mutex,
        atomic::{AtomicU8, Ordering},
    },
    time::Instant,
};
use whit_sqlite::{
    Error, Result as SqlResult, Session,
    rusqlite::{
        params,
        types::{FromSql, ToSql},
    },
};

/// The host provides the same transaction boundary used by its ordinary commands.
pub trait Store {
    type Error: From<Error>;
    fn read<T>(&self, f: impl FnOnce(&Session<'_>) -> SqlResult<T>) -> Result<T, Self::Error>;
    fn write<T>(
        &self,
        f: impl FnOnce(&Session<'_>) -> Result<T, Self::Error>,
    ) -> Result<T, Self::Error>;
}

impl Store for whit_sqlite::Database {
    type Error = Error;
    fn read<T>(&self, f: impl FnOnce(&Session<'_>) -> SqlResult<T>) -> SqlResult<T> {
        self.read(f)
    }
    fn write<T>(&self, f: impl FnOnce(&Session<'_>) -> SqlResult<T>) -> SqlResult<T> {
        self.write(|tx| f(tx))
    }
}

/// Signalled by every successful [`Outbox::schedule`] and [`Outbox::enqueue`],
/// including calls from `Push::apply`. Preparing, checkpointing and settling
/// deliveries do not signal. Register a handler with
/// [`Database::on_signal`](whit_sqlite::Database::on_signal) to start a push
/// after the write commits.
pub struct OutboxScheduled;

fn encode<R: Serialize>(value: &R) -> SqlResult<String> {
    serde_json::to_string(value).map_err(|_| Error::Invalid("cannot encode operation"))
}

/// K must have a stable, lossless SQLite representation. R is a persisted wire
/// format. Version numbers are local to the queue, independent of SQLite schema versions.
pub struct Outbox<K, R> {
    name: &'static str,
    version: i64,
    decode: fn(i64, &[u8]) -> Option<R>,
    marker: PhantomData<fn(K) -> R>,
}

impl<K: ToSql + FromSql, R: Serialize + DeserializeOwned> Outbox<K, R> {
    pub const fn new(name: &'static str) -> Self {
        Self {
            name,
            version: 1,
            decode: |version, bytes| match version {
                1 => serde_json::from_slice(bytes).ok(),
                _ => None,
            },
            marker: PhantomData,
        }
    }

    /// New writes use the current JSON representation. Decode old versions
    /// from the frozen bytes alone. None means corrupt *known* data.
    /// A newer version is never passed to the decoder, rewritten or parked.
    pub const fn with_format(self, version: i64, decode: fn(i64, &[u8]) -> Option<R>) -> Self {
        assert!(version > 0);
        Self {
            version,
            decode,
            ..self
        }
    }

    /// Coalesce unfinished changes. Never replace a request already on the wire.
    pub fn schedule(&self, tx: &Session<'_>, key: K, owner: &str) -> SqlResult<()> {
        #[cfg(feature = "tracing")]
        let _span = tracing::debug_span!(target: "whit_sync", "sync.schedule").entered();
        let changed = tx.execute(
            "INSERT INTO sync_outbox(queue,target,owner) VALUES(?1,?2,?3)
            ON CONFLICT(queue,target) DO UPDATE SET revision=revision+1
            WHERE immutable=0 AND owner=excluded.owner",
            params![self.name, key, owner],
        )?;
        if changed == 0 {
            return Err(Error::Invalid("immutable operation or owner mismatch"));
        }
        tx.signal::<OutboxScheduled>();
        Ok(())
    }

    /// Run a local write and schedule the key it returns in the same
    /// transaction. The closure returns its result and the key to sync.
    pub fn schedule_with<S: Store, T>(
        &self,
        store: &S,
        owner: &str,
        write: impl FnOnce(&Session<'_>) -> Result<(T, K), S::Error>,
    ) -> Result<T, S::Error> {
        store.write(|tx| {
            let (value, key) = write(tx)?;
            self.schedule(tx, key, owner)?;
            Ok(value)
        })
    }

    /// Capture a command now. Duplicate operation IDs fail instead of overwriting work.
    pub fn enqueue(&self, tx: &Session<'_>, key: K, owner: &str, request: &R) -> SqlResult<()> {
        #[cfg(feature = "tracing")]
        let _span = tracing::debug_span!(target: "whit_sync", "sync.enqueue").entered();
        let payload = encode(request)?;
        tx.execute(
            "INSERT INTO sync_outbox(queue,target,owner,frozen,payload,immutable,payload_version)
            VALUES(?1,?2,?3,1,?4,1,?5)",
            params![self.name, key, owner, payload, self.version],
        )?;
        tx.signal::<OutboxScheduled>();
        Ok(())
    }

    /// Run a local write and enqueue the request it returns under
    /// `operation` in the same transaction. The closure must produce a
    /// request, so a command cannot commit without its delivery.
    pub fn enqueue_with<S: Store, T>(
        &self,
        store: &S,
        owner: &str,
        operation: K,
        write: impl FnOnce(&Session<'_>) -> Result<(T, R), S::Error>,
    ) -> Result<T, S::Error> {
        store.write(|tx| {
            let (value, request) = write(tx)?;
            self.enqueue(tx, operation, owner, &request)?;
            Ok(value)
        })
    }

    /// Cancellation is safe only while no remote effect is possible.
    pub fn cancel_pending(&self, tx: &Session<'_>, key: K) -> SqlResult<bool> {
        #[cfg(feature = "tracing")]
        let _span = tracing::debug_span!(target: "whit_sync", "sync.cancel_pending").entered();
        Ok(tx.execute(
            "DELETE FROM sync_outbox WHERE queue=?1 AND target=?2 AND frozen IS NULL",
            params![self.name, key],
        )? == 1)
    }

    #[cfg(test)]
    pub fn keys(&self, tx: &Session<'_>) -> SqlResult<Vec<K>> {
        tx.query(
            "SELECT target FROM sync_outbox WHERE queue=?1 ORDER BY seq",
            params![self.name],
            |r| r.get(0),
        )
    }

    fn reserve<P: Push<K, R>>(
        &self,
        tx: &Session<'_>,
        key: &K,
        push: &P,
    ) -> Result<Reservation<R>, P::Error> {
        let row = tx.optional(
            "SELECT seq, revision, frozen, owner, CAST(payload AS BLOB),
                    CASE WHEN typeof(payload_version)='integer' THEN payload_version ELSE 0 END
             FROM sync_outbox WHERE queue=?1 AND target=?2",
            params![self.name, key],
            |r| {
                Ok((
                    r.get::<_, i64>(0)?,
                    r.get::<_, i64>(1)?,
                    r.get::<_, Option<i64>>(2)?,
                    r.get::<_, Option<String>>(3)?,
                    r.get::<_, Option<Vec<u8>>>(4)?,
                    r.get::<_, i64>(5)?,
                ))
            },
        )?;
        let Some((seq, revision, frozen, owner, payload, version)) = row else {
            return Ok(Reservation::Skipped);
        };
        if owner.as_deref() != Some(push.owner()) {
            return Err(Error::Invalid("operation belongs to a different owner").into());
        }
        if let (Some(revision), Some(bytes)) = (frozen, payload) {
            if version > self.version {
                return Ok(Reservation::Unsupported(seq, revision));
            }
            let Some(request) = (self.decode)(version, &bytes) else {
                // Ownership and transaction errors still fail closed. Only an
                // individual wire-format error can move to quarantine.
                tx.execute(
                    "INSERT INTO sync_quarantine
                    (seq,queue,target,owner,revision,frozen,payload,immutable,payload_version,checkpoint,checkpoint_version)
                    SELECT seq,queue,target,owner,revision,frozen,CAST(payload AS BLOB),immutable,payload_version,checkpoint,checkpoint_version
                    FROM sync_outbox WHERE seq=?1",
                    [seq],
                )?;
                tx.execute("DELETE FROM sync_outbox WHERE seq=?1", [seq])?;
                push.quarantined(tx, key)?;
                return Ok(Reservation::Quarantined);
            };
            return Ok(Reservation::Ready(Attempt {
                seq,
                revision,
                request,
            }));
        }
        let Some(request) = push.prepare(tx, key)? else {
            tx.execute(
                "DELETE FROM sync_outbox WHERE seq=?1 AND frozen IS NULL",
                params![seq],
            )?;
            return Ok(Reservation::Skipped);
        };
        tx.execute(
            "UPDATE sync_outbox SET frozen=revision, owner=?2, payload=?3, payload_version=?4 WHERE seq=?1",
            params![seq, push.owner(), encode(&request)?, self.version],
        )?;
        Ok(Reservation::Ready(Attempt {
            seq,
            revision,
            request,
        }))
    }

    fn settle<P: Push<K, R>>(
        &self,
        tx: &Session<'_>,
        key: &K,
        attempt: &Attempt<R>,
        reply: P::Reply,
        push: &P,
    ) -> Result<Decision<P::Error>, P::Error> {
        let (revision, immutable) = tx.one(
            "SELECT revision=frozen, immutable FROM sync_outbox WHERE seq=?1 AND frozen=?2",
            params![attempt.seq, attempt.revision],
            |r| {
                Ok((
                    if r.get::<_, bool>(0)? {
                        Revision::Current
                    } else {
                        Revision::Superseded
                    },
                    r.get::<_, bool>(1)?,
                ))
            },
        )?;
        let decision = push.apply(tx, key, &attempt.request, reply, revision)?;
        match decision {
            Decision::Retry | Decision::Stop(_) => {}
            Decision::Done | Decision::Rejected if !immutable => {
                // An apply callback can itself schedule more work in this transaction.
                if tx.execute(
                    "DELETE FROM sync_outbox WHERE seq=?1 AND revision=frozen",
                    params![attempt.seq],
                )? == 1
                {
                    return Ok(decision);
                }
                tx.execute(
                    "UPDATE sync_outbox SET frozen=NULL,payload=NULL,checkpoint=NULL,checkpoint_version=NULL WHERE seq=?1",
                    params![attempt.seq],
                )?;
            }
            _ => {
                tx.execute("DELETE FROM sync_outbox WHERE seq=?1", params![attempt.seq])?;
            }
        }
        Ok(decision)
    }

    /// No transaction or storage session escapes next() or settle().
    /// The caller chooses how to send each request, including awaiting I/O.
    pub fn deliveries<'a, S: Store, P: Push<K, R, Error = S::Error>>(
        &'a self,
        store: &'a S,
        push: &'a P,
        batch: &'a mut Batch,
    ) -> Deliveries<'a, K, R, S, P> {
        Deliveries {
            queue: self,
            store,
            push,
            batch,
            work: Vec::new().into_iter(),
            after: 0,
            through: 0,
            rescan: false,
            seen: HashSet::new(),
        }
    }
}

/// Scan once per round so one busy key cannot starve the other keys.
/// A new round picks up edits scheduled during the previous round.
pub struct Deliveries<'a, K, R, S, P> {
    queue: &'a Outbox<K, R>,
    store: &'a S,
    push: &'a P,
    batch: &'a mut Batch,
    work: std::vec::IntoIter<(i64, K, i64)>,
    after: i64,
    through: i64,
    rescan: bool,
    /// Every row this scan round read, to forget retries of removed rows.
    seen: HashSet<(i64, i64)>,
}

impl<K: ToSql + FromSql, R: Serialize + DeserializeOwned, S: Store, P: Push<K, R, Error = S::Error>>
    Deliveries<'_, K, R, S, P>
{
    /// Forget the retries of rows that are gone, for example removed by a
    /// pull, so a long-lived runner does not accumulate them.
    fn forget_removed(&mut self) -> Result<(), S::Error> {
        let seen = std::mem::take(&mut self.seen);
        for id in self.batch.unseen(self.queue.name, &seen) {
            let exists = self.store.read(|tx| {
                tx.one(
                    "SELECT EXISTS(SELECT 1 FROM sync_outbox
                     WHERE seq=?1 AND coalesce(frozen,revision)=?2)",
                    params![id.0, id.1],
                    |r| r.get::<_, bool>(0),
                )
            })?;
            if !exists {
                self.batch.forget(id);
            }
        }
        Ok(())
    }

    /// The returned delivery borrows this scan until settled or dropped.
    #[expect(
        clippy::should_implement_trait,
        reason = "Iterator cannot lend its mutable borrow to each delivery"
    )]
    pub fn next(&mut self) -> Result<Option<Delivery<'_, Self, K, R>>, S::Error> {
        #[cfg(feature = "tracing")]
        let _phase = self.batch.span().entered();
        loop {
            for (seq, key, revision) in self.work.by_ref() {
                if self.batch.blocked.contains(&(seq, revision))
                    || self.batch.deferred(seq, revision)
                {
                    continue;
                }
                let attempt = match self
                    .store
                    .write(|tx| self.queue.reserve(tx, &key, self.push))?
                {
                    Reservation::Ready(a) => a,
                    Reservation::Skipped => {
                        self.batch.forget((seq, revision));
                        continue;
                    }
                    Reservation::Unsupported(seq, revision) => {
                        #[cfg(feature = "tracing")]
                        tracing::warn!(target: "whit_sync", "sync.unsupported");
                        self.batch.blocked.insert((seq, revision));
                        self.batch.unsupported += 1;
                        continue;
                    }
                    Reservation::Quarantined => {
                        self.batch.forget((seq, revision));
                        #[cfg(feature = "tracing")]
                        tracing::warn!(target: "whit_sync", "sync.quarantined");
                        self.batch.quarantined += 1;
                        continue;
                    }
                };
                self.rescan = true;
                // An abandoned delivery must not spin in the same run.
                self.batch.blocked.insert((attempt.seq, attempt.revision));
                // This attempt is what the delivery's alarm was for.
                self.batch.take_alarm((attempt.seq, attempt.revision));
                return Ok(Some(Delivery {
                    #[cfg(feature = "tracing")]
                    trace: diagnostics::Attempt::new(),
                    pending: self,
                    key,
                    attempt,
                }));
            }
            // Freeze the scan boundary too: a busy producer can keep adding
            // new keys while the transport is suspended.
            if self.after == 0 {
                if !self.batch.begin_scan(self.queue.name) {
                    return Ok(None);
                }
                self.through = self.store.read(|tx| {
                    tx.one(
                        "SELECT coalesce(max(seq),0) FROM sync_outbox WHERE queue=?1",
                        [self.queue.name],
                        |r| r.get(0),
                    )
                })?;
            }
            // Keyset pagination also bounds the memory used by a cold-start backlog.
            let rows = self.store.read(|tx| {
                tx.query(
                    "SELECT seq,target,coalesce(frozen,revision) FROM sync_outbox
                     WHERE queue=?1 AND seq>?2 AND seq<=?3 ORDER BY seq LIMIT 64",
                    params![self.queue.name, self.after, self.through],
                    |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
                )
            })?;
            if let Some((last, _, _)) = rows.last() {
                self.after = *last;
                self.seen
                    .extend(rows.iter().map(|(seq, _, revision)| (*seq, *revision)));
                self.work = rows.into_iter();
                continue;
            }
            self.forget_removed()?;
            if self.rescan {
                self.after = 0;
                self.rescan = false;
            } else {
                return Ok(None);
            }
        }
    }
}

/// A receipt is tied to the frozen request and its original store. Borrowing
/// the batch exclusively prevents the next delivery until this one is done.
/// Cancellation leaves the frozen payload in SQLite for the next run.
#[must_use = "settle the reply or leave the request frozen for replay"]
pub struct Delivery<'a, D, K, R> {
    #[cfg(feature = "tracing")]
    trace: diagnostics::Attempt,
    pending: &'a mut D,
    key: K,
    attempt: Attempt<R>,
}

impl<K: ToSql + FromSql, R: Serialize + DeserializeOwned, S: Store, P: Push<K, R, Error = S::Error>>
    Delivery<'_, Deliveries<'_, K, R, S, P>, K, R>
{
    /// Parent a synchronous transport with in_scope or an async one with Instrument.
    #[cfg(feature = "tracing")]
    pub fn span(&self) -> tracing::Span {
        self.trace.span.clone()
    }

    /// The key can identify an immutable command. A coalesced target
    /// needs its own per-operation identity in the request.
    pub fn request(&self) -> (&K, &R) {
        (&self.key, &self.attempt.request)
    }

    /// Resume an app-defined, versioned checkpoint for this exact frozen
    /// request. An unknown or malformed checkpoint is an error, never a
    /// reason to restart the operation as if it had no remote effects.
    pub fn load_checkpoint<T: DeserializeOwned>(
        &self,
        version: i64,
    ) -> Result<Option<T>, S::Error> {
        #[cfg(feature = "tracing")]
        let _span = tracing::debug_span!(target: "whit_sync", parent: &self.trace.span, "sync.load_checkpoint").entered();
        let (format, bytes) = self.pending.store.read(|tx| {
            tx.one(
                "SELECT checkpoint_version, CAST(checkpoint AS BLOB) FROM sync_outbox WHERE seq=?1 AND frozen=?2 AND owner=?3",
                params![self.attempt.seq, self.attempt.revision, self.pending.push.owner()],
                |r| Ok((r.get::<_, Option<i64>>(0)?, r.get::<_, Option<Vec<u8>>>(1)?)),
            )
        })?;
        match (format, bytes) {
            (None, None) => Ok(None),
            (Some(actual), Some(bytes)) if actual == version && version > 0 => {
                serde_json::from_slice(&bytes)
                    .map(Some)
                    .map_err(|_| Error::Invalid("invalid delivery checkpoint").into())
            }
            _ => Err(Error::Invalid("unsupported delivery checkpoint").into()),
        }
    }

    /// Persist progress and any associated domain receipt atomically.
    /// No transaction is held across transport. A newer scheduled revision
    /// does not replace the checkpoint until this delivery is settled.
    pub fn checkpoint<T: Serialize>(
        &self,
        version: i64,
        value: &T,
        apply: impl FnOnce(&Session<'_>) -> Result<(), S::Error>,
    ) -> Result<(), S::Error> {
        #[cfg(feature = "tracing")]
        let _span =
            tracing::debug_span!(target: "whit_sync", parent: &self.trace.span, "sync.checkpoint")
                .entered();
        if version <= 0 {
            return Err(Error::Invalid("invalid checkpoint version").into());
        }
        let bytes =
            serde_json::to_vec(value).map_err(|_| Error::Invalid("cannot encode checkpoint"))?;
        self.pending.store.write(|tx| {
            let changed = tx.execute(
                "UPDATE sync_outbox SET checkpoint=?1,checkpoint_version=?2
                 WHERE seq=?3 AND frozen=?4 AND owner=?5
                 AND (checkpoint_version IS NULL OR checkpoint_version=?2)",
                params![
                    bytes,
                    version,
                    self.attempt.seq,
                    self.attempt.revision,
                    self.pending.push.owner()
                ],
            )?;
            if changed != 1 {
                return Err(Error::Invalid("stale or unsupported checkpoint").into());
            }
            apply(tx)
        })
    }

    pub fn settle(self, reply: P::Reply) -> Result<(), S::Error> {
        #[cfg(feature = "tracing")]
        let mut trace = self.trace;
        #[cfg(feature = "tracing")]
        let _entered = trace.span.clone().entered();
        let pending = self.pending;
        let decision = pending.store.write(|tx| {
            pending
                .queue
                .settle(tx, &self.key, &self.attempt, reply, pending.push)
        });
        #[cfg(feature = "tracing")]
        trace.settled(&decision);
        let decision = decision?;
        let batch = &mut pending.batch;
        let id = (self.attempt.seq, self.attempt.revision);
        match decision {
            Decision::Retry => batch.back_off(pending.queue.name, id),
            // A session-wide failure. The host classifies it as a
            // `Failure`, which decides when the job runs again. The
            // delivery itself keeps its count and gets no deadline here.
            Decision::Stop(_) => {}
            _ => {
                batch.blocked.remove(&id);
                batch.forget(id);
            }
        }
        match decision {
            Decision::Done => batch.sent += 1,
            Decision::Park => batch.parked += 1,
            Decision::Retry => batch.retried += 1,
            Decision::Rejected => batch.rejected += 1,
            Decision::Stop(e) => return Err(e),
        }
        Ok(())
    }
}

enum Reservation<R> {
    Ready(Attempt<R>),
    Skipped,
    Quarantined,
    Unsupported(i64, i64),
}

struct Attempt<R> {
    seq: i64,
    revision: i64,
    request: R,
}

#[derive(Default)]
pub struct Batch {
    #[cfg(feature = "tracing")]
    phase: Option<tracing::Span>,
    blocked: HashSet<(i64, i64)>,
    pub sent: u32,
    /// Unknown outcomes kept for a later run ([`Decision::Retry`]).
    pub retried: u32,
    /// Definite rejections that consumed their revision ([`Decision::Rejected`]).
    pub rejected: u32,
    pub parked: u32,
    /// Undecodable requests moved to `sync_quarantine`.
    pub quarantined: u32,
    /// Frozen requests that need a newer decoder. They remain in the queue.
    pub unsupported: u32,
    scan_limit: Option<u32>,
    scans: HashMap<&'static str, u32>,
    exhausted: bool,
    clock: Option<Deadlines>,
}

/// Retry state that outlives a run, keyed by `(seq, frozen revision)`.
#[derive(Clone, Default)]
struct Retries(Arc<Mutex<HashMap<(i64, i64), Retry>>>);

/// Three separate things with separate lifetimes. `failures` lasts until
/// the delivery succeeds. `not_before` holds attempts back until the
/// backoff ends. `alarm` asks for one job and is gone once a job takes it.
struct Retry {
    queue: &'static str,
    failures: Failures,
    not_before: NotBefore,
    alarm: Alarm,
}

struct Deadlines {
    time: Arc<dyn Clock>,
    backoff: Backoff,
    retries: Retries,
}

impl Batch {
    /// A scan or concurrent wake was deferred by the budget. Schedule a
    /// fresh run after the driver finishes. This does not guarantee backlog.
    pub fn exhausted(&self) -> bool {
        self.exhausted
    }

    /// The earliest alarm the runner holds for a failed delivery,
    /// including deliveries this run did not reach. An alarm belongs to
    /// one job: a push pass takes every alarm that is due when it starts,
    /// and an attempt takes its delivery's alarm. So this is in the past
    /// only for a delivery that became due after the job started. Only
    /// batches from a [`Runner`] track deadlines.
    pub fn next_retry(&self) -> Option<Instant> {
        let clock = self.clock.as_ref()?;
        let retries = clock.retries.0.lock().unwrap();
        retries.values().filter_map(|retry| retry.alarm.at()).min()
    }

    /// A delivery that failed earlier waits for its own backoff, so new
    /// work does not resend it.
    fn deferred(&mut self, seq: i64, revision: i64) -> bool {
        let Some(clock) = &self.clock else {
            return false;
        };
        let now = clock.time.now();
        matches!(
            clock.retries.0.lock().unwrap().get(&(seq, revision)),
            Some(retry) if !retry.not_before.allows(now)
        )
    }

    fn back_off(&mut self, queue: &'static str, id: (i64, i64)) {
        let Some(clock) = &self.clock else {
            return;
        };
        // Count from the settlement, not from the start of the run: an
        // earlier delivery in the same run can take a long time.
        let now = clock.time.now();
        let mut retries = clock.retries.0.lock().unwrap();
        let retry = retries.entry(id).or_insert_with(|| Retry {
            queue,
            failures: Failures::default(),
            not_before: NotBefore::now(now),
            alarm: Alarm::default(),
        });
        retry.not_before = retry.failures.record(&clock.backoff, now);
        retry.alarm = retry.not_before.alarm();
    }

    fn forget(&mut self, id: (i64, i64)) {
        if let Some(clock) = &self.clock {
            clock.retries.0.lock().unwrap().remove(&id);
        }
    }

    fn take_alarm(&mut self, id: (i64, i64)) {
        if let Some(clock) = &self.clock
            && let Some(retry) = clock.retries.0.lock().unwrap().get_mut(&id)
        {
            retry.alarm.take();
        }
    }

    /// A push pass starts now. It scans every delivery whose backoff has
    /// ended, or ends early and the job's report asks for another job.
    /// Either way the alarms that are due have done their part, except
    /// for deliveries this run already attempted: it will not attempt
    /// them again, so their alarms are left for the next job.
    fn take_due_alarms(&mut self) {
        if let Some(clock) = &self.clock {
            let now = clock.time.now();
            for (id, retry) in clock.retries.0.lock().unwrap().iter_mut() {
                if !self.blocked.contains(id) {
                    retry.alarm.take_due(now);
                }
            }
        }
    }

    /// Retries of `queue` for rows this scan round did not read.
    fn unseen(&self, queue: &'static str, seen: &HashSet<(i64, i64)>) -> Vec<(i64, i64)> {
        let Some(clock) = &self.clock else {
            return Vec::new();
        };
        let retries = clock.retries.0.lock().unwrap();
        retries
            .iter()
            .filter(|(id, retry)| retry.queue == queue && !seen.contains(id))
            .map(|(id, _)| *id)
            .collect()
    }

    fn begin_scan(&mut self, queue: &'static str) -> bool {
        let Some(limit) = self.scan_limit else {
            return true;
        };
        let used = self.scans.entry(queue).or_default();
        if *used >= limit {
            self.exhausted = true;
            return false;
        }
        *used += 1;
        true
    }

    fn all_spent(&self) -> bool {
        self.scan_limit.is_some_and(|limit| {
            limit == 0 || (!self.scans.is_empty() && self.scans.values().all(|used| *used >= limit))
        })
    }
}

pub enum Decision<E> {
    Done,
    /// The app stored a conflict or otherwise took ownership of the latest intent.
    Park,
    /// Definite rejection. Persist failure in apply, consume just that
    /// revision and allow a newer scheduled edit to proceed.
    Rejected,
    /// Unknown outcome. Keep the exact request for a future run.
    Retry,
    /// Persist failure state before propagating a session-wide failure.
    /// The runner does not back off this delivery: the host classifies
    /// the error, for example as a [`Failure`], and that decides when the
    /// job runs again.
    Stop(E),
}

/// Whether a local change followed the snapshot being acknowledged.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Revision {
    Current,
    Superseded,
}

/// prepare and apply run inside write transactions. Both must be local.
/// The transport belongs to the caller and may repeat after interruption.
pub trait Push<K, R> {
    type Error: From<Error>;
    type Reply;
    fn owner(&self) -> &str;
    /// Runs atomically with moving an unreadable frozen request out of the active queue.
    fn quarantined(&self, _tx: &Session<'_>, _key: &K) -> Result<(), Self::Error> {
        Ok(())
    }
    /// None consumes a target with no remaining work.
    fn prepare(&self, tx: &Session<'_>, key: &K) -> Result<Option<R>, Self::Error>;
    /// For Superseded, preserve newer edits while advancing remote metadata.
    fn apply(
        &self,
        tx: &Session<'_>,
        key: &K,
        request: &R,
        reply: Self::Reply,
        revision: Revision,
    ) -> Result<Decision<Self::Error>, Self::Error>;
}

/// One per account. Besides coalescing runs, it remembers when each
/// delivery that returned [`Decision::Retry`] may be attempted again.
/// The deadlines live in memory: a new process retries at once.
pub struct Runner {
    state: AtomicU8,
    backoff: Backoff,
    retries: Retries,
    clock: Arc<dyn Clock>,
}

impl Default for Runner {
    fn default() -> Self {
        Self::new(Backoff::default())
    }
}

/// Coalesce concurrent wakes, including those arriving during the pull phase.
impl Runner {
    /// Space out retries of each failing delivery with `backoff`.
    pub fn new(backoff: Backoff) -> Self {
        Self::with_clock(backoff, Arc::new(SystemClock))
    }

    /// Read retry deadlines from `clock`, for example a simulated one in tests.
    pub fn with_clock(backoff: Backoff, clock: Arc<dyn Clock>) -> Self {
        Self {
            state: AtomicU8::new(IDLE),
            backoff,
            retries: Retries::default(),
            clock,
        }
    }

    /// Make every failing delivery due now, for example when the app
    /// returns to the foreground or regains connectivity. The failure
    /// counts start again.
    pub fn retry_now(&self) {
        self.retries.0.lock().unwrap().clear();
    }

    /// A committed edit during pull needs another push, even without a UI wake.
    pub fn notify(&self) {
        let _ =
            self.state
                .compare_exchange(RUNNING, REQUESTED, Ordering::AcqRel, Ordering::Acquire);
    }

    /// A concurrent start only requests another pass. The runner's clock
    /// decides which failed deliveries are due.
    pub fn start(&self) -> Run<'_> {
        // Retry if the owner finished between observing it and requesting
        // another pass. In that case this caller can acquire the idle runner.
        let mut state = self.state.load(Ordering::Acquire);
        let acquired = loop {
            let next = if state == IDLE { RUNNING } else { REQUESTED };
            match self
                .state
                .compare_exchange_weak(state, next, Ordering::AcqRel, Ordering::Acquire)
            {
                Ok(previous) => break previous == IDLE,
                Err(observed) => state = observed,
            }
        };
        let mut batch = Batch {
            clock: Some(Deadlines {
                time: self.clock.clone(),
                backoff: self.backoff,
                retries: self.retries.clone(),
            }),
            ..Batch::default()
        };
        if acquired {
            // Even if the job fails before its first pass.
            batch.take_due_alarms();
        }
        Run {
            #[cfg(feature = "tracing")]
            root: diagnostics::start(acquired),
            owner: acquired.then_some(&self.state),
            phase: Phase::Start,
            batch,
        }
    }
}
const IDLE: u8 = 0;
const RUNNING: u8 = 1;
const REQUESTED: u8 = 2;

/// Lives across the whole pass including any await points and optional pull.
/// A concurrent start only requests another pass and gets an empty run.
pub struct Run<'a> {
    #[cfg(feature = "tracing")]
    root: Option<tracing::Span>,
    owner: Option<&'a AtomicU8>,
    phase: Phase,
    pub batch: Batch,
}

enum Phase {
    Start,
    Pull,
    Drain,
}

/// One full sync pushes, pulls once, then drains wakes received in either phase.
pub enum Step<'a> {
    Push(&'a mut Batch),
    /// The pushes so far, for example to hold back a pull while a
    /// request in an unsupported format is still queued.
    Pull(&'a Batch),
}

impl Run<'_> {
    /// This run owns the account's sync (a concurrent start does not).
    pub fn owns(&self) -> bool {
        self.owner.is_some()
    }

    /// Bound scans per queue across this entire run, including wake-driven passes.
    /// Set before the first pass. Check Batch::exhausted after draining.
    pub fn limit_scans(&mut self, limit: u32) {
        self.batch.scan_limit = Some(limit);
    }

    /// A recoverable pull error can be returned after draining the remaining steps.
    pub fn next_step(&mut self) -> Option<Step<'_>> {
        if matches!(self.phase, Phase::Pull) {
            self.phase = Phase::Drain;
            #[cfg(feature = "tracing")]
            {
                self.batch.phase = Some(
                    tracing::info_span!(target: "whit_sync", parent: self.root.as_ref().and_then(tracing::Span::id), "sync.pull"),
                );
            }
            return Some(Step::Pull(&self.batch));
        }
        self.next_push().map(Step::Push)
    }

    /// Push-only clients can drive the same wake protocol without a pull.
    pub fn next_push(&mut self) -> Option<&mut Batch> {
        let owner = self.owner?;
        #[cfg(feature = "tracing")]
        let initial = matches!(self.phase, Phase::Start);
        if matches!(self.phase, Phase::Start) {
            self.phase = Phase::Pull;
        } else {
            self.phase = Phase::Drain;
            if self.batch.all_spent() {
                // A racing start either requests this run before the swap
                // or acquires the idle runner afterwards.
                if owner.swap(IDLE, Ordering::AcqRel) == REQUESTED {
                    self.batch.exhausted = true;
                }
                self.owner = None;
                #[cfg(feature = "tracing")]
                self.finish_trace();
                return None;
            }
            // A concurrent wake either acquires IDLE or requests this pass.
            if owner
                .compare_exchange(RUNNING, IDLE, Ordering::AcqRel, Ordering::Acquire)
                .is_ok()
            {
                self.owner = None;
                #[cfg(feature = "tracing")]
                self.finish_trace();
                return None;
            }
            owner.store(RUNNING, Ordering::Release);
        }
        #[cfg(feature = "tracing")]
        {
            self.batch.phase = Some(
                tracing::info_span!(target: "whit_sync", parent: self.root.as_ref().and_then(tracing::Span::id),
                "sync.push", trigger = if initial { "start" } else { "wake" }),
            );
        }
        self.batch.take_due_alarms();
        Some(&mut self.batch)
    }
}

impl Drop for Run<'_> {
    fn drop(&mut self) {
        if let Some(owner) = self.owner {
            owner.store(IDLE, Ordering::Release);
            #[cfg(feature = "tracing")]
            self.close_trace("interrupted");
        }
    }
}

#[cfg(test)]
mod tests;
