//! Long-lived spans are handles only. Enter them for synchronous work, never
//! across caller-controlled network I/O or suspension points.
use super::{Batch, Decision, Run};
use tracing::{Span, field::Empty};

pub(crate) fn start(acquired: bool) -> Option<Span> {
    if !acquired {
        tracing::info!(target: "whit_sync", "sync.coalesced");
        return None;
    }
    Some(tracing::info_span!(target: "whit_sync", "sync.run",
        end = Empty, sent = Empty, retried = Empty, rejected = Empty, parked = Empty,
        quarantined = Empty, unsupported = Empty))
}

impl Run<'_> {
    /// Clone the current phase span to parent transport calls or a pull import.
    pub fn span(&self) -> Span {
        self.batch
            .phase
            .as_ref()
            .or(self.root.as_ref())
            .cloned()
            .unwrap_or_else(Span::none)
    }

    pub(crate) fn finish_trace(&mut self) {
        self.close_trace(if self.batch.exhausted() {
            "scan_limit"
        } else {
            "drained"
        });
    }

    pub(crate) fn close_trace(&mut self, end: &'static str) {
        self.batch.phase = None;
        if let Some(span) = self.root.take() {
            span.record("end", end)
                .record("sent", self.batch.sent)
                .record("retried", self.batch.retried)
                .record("rejected", self.batch.rejected)
                .record("parked", self.batch.parked)
                .record("quarantined", self.batch.quarantined)
                .record("unsupported", self.batch.unsupported);
        }
    }
}

impl Batch {
    /// The active push phase, or the caller's current span for standalone scans.
    pub fn span(&self) -> Span {
        self.phase.clone().unwrap_or_else(Span::current)
    }
}

pub(crate) struct Attempt {
    pub span: Span,
    outcome: &'static str,
}

impl Attempt {
    pub fn new() -> Self {
        Self {
            span: tracing::info_span!(target: "whit_sync", "sync.delivery",
                outcome = Empty, otel.status_code = Empty),
            outcome: "abandoned",
        }
    }

    pub fn settled<E>(&mut self, result: &Result<Decision<E>, E>) {
        self.outcome = match result {
            Ok(Decision::Done) => "sent",
            Ok(Decision::Retry) => "retry",
            Ok(Decision::Park) => "parked",
            Ok(Decision::Rejected) => "rejected",
            Ok(Decision::Stop(_)) => "stopped",
            Err(_) => "failed",
        };
    }
}

impl Drop for Attempt {
    fn drop(&mut self) {
        let outcome = if std::thread::panicking() {
            "panicked"
        } else {
            self.outcome
        };
        self.span.record("outcome", outcome);
        if matches!(
            outcome,
            "failed" | "panicked" | "rejected" | "stopped" | "retry"
        ) {
            self.span.record("otel.status_code", "ERROR");
        }
    }
}
