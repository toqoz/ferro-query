use crate::{Error, Result};

pub(crate) struct Operation {
    span: tracing::span::EnteredSpan,
    outcome: &'static str,
}

impl Operation {
    pub(crate) fn enter(span: tracing::Span) -> Self {
        Self {
            span: span.entered(),
            outcome: "panicked",
        }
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
    }
}
