use crate::{Error, Result};

pub(crate) struct Operation {
    span: tracing::span::EnteredSpan,
    wait: Option<std::time::Duration>,
    outcome: &'static str,
}

impl Operation {
    pub(crate) fn enter(span: tracing::Span) -> Self {
        Self {
            span: span.entered(),
            wait: None,
            outcome: "panicked",
        }
    }

    pub(crate) fn waited(&mut self, wait: std::time::Duration) {
        self.wait = Some(wait);
    }

    pub(crate) fn finish<T>(&mut self, result: &Result<T>) {
        self.outcome = match result {
            Ok(_) => "ok",
            Err(Error::Cancelled) => "cancelled",
            Err(_) => "failed",
        };
    }

    pub(crate) fn count(&self, field: &'static str, count: usize) {
        self.span.record(field, count);
    }
}

impl Drop for Operation {
    fn drop(&mut self) {
        self.span.record("outcome", self.outcome);
        if let Some(wait) = self.wait {
            self.span
                .record("wait_us", wait.as_micros().min(u64::MAX as u128) as u64);
        }
        if matches!(self.outcome, "failed" | "panicked") {
            self.span.record("otel.status_code", "ERROR");
        }
    }
}
