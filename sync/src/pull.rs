//! A stream's monotone position belongs to the same SQLite file as its data.
//! The adapter fetches and validates a complete range outside the writer.
use super::Store;
use whit_sqlite::{Error, Result, Session, rusqlite::params};

pub struct Pull(&'static str);

impl Pull {
    pub const fn new(stream: &'static str) -> Self {
        Self(stream)
    }

    fn current(&self, tx: &Session<'_>) -> Result<i64> {
        tx.one(
            "SELECT coalesce((SELECT position FROM sync_cursor WHERE stream=?1),0)",
            [self.0],
            |r| r.get(0),
        )
    }

    pub fn position<S: Store>(&self, store: &S) -> std::result::Result<i64, S::Error> {
        store.read(|tx| self.current(tx))
    }

    /// Whether a pull of this stream has ever been committed. Position 0
    /// can also be a finished pull of an empty library.
    pub fn completed<S: Store>(&self, store: &S) -> std::result::Result<bool, S::Error> {
        store.read(|tx| {
            tx.one(
                "SELECT EXISTS(SELECT 1 FROM sync_cursor WHERE stream=?1)",
                [self.0],
                |r| r.get(0),
            )
        })
    }

    /// Late responses must never apply writes to a different starting point.
    pub fn commit<S: Store, T>(
        &self,
        store: &S,
        from: i64,
        to: i64,
        apply: impl FnOnce(&Session<'_>) -> std::result::Result<T, S::Error>,
    ) -> std::result::Result<T, S::Error> {
        #[cfg(feature = "tracing")]
        let span = tracing::info_span!(target: "whit_sync", "sync.pull.commit",
            outcome = tracing::field::Empty, otel.status_code = tracing::field::Empty)
        .entered();
        let result = store.write(|tx| {
            if to < from || self.current(tx)? != from {
                return Err(Error::Invalid("stale pull range").into());
            }
            let result = apply(tx)?;
            tx.execute(
                "INSERT INTO sync_cursor(stream,position) VALUES(?1,?2)
                ON CONFLICT(stream) DO UPDATE SET position=excluded.position",
                params![self.0, to],
            )?;
            Ok(result)
        });
        #[cfg(feature = "tracing")]
        if result.is_ok() {
            span.record("outcome", "committed");
        } else {
            span.record("outcome", "failed")
                .record("otel.status_code", "ERROR");
        }
        result
    }
}
