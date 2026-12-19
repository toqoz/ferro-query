//! Wrap one HTTP client attempt without consuming its body.
use tracing::{Instrument, Span};

#[derive(Clone, Copy)]
pub enum Method {
    Get,
    Post,
    Put,
    Patch,
    Delete,
    Head,
    Options,
}

#[derive(Clone, Copy)]
pub enum Failure {
    Timeout,
    Connect,
    Transport,
    Decode,
    Cancelled,
}

/// Report transport errors separately from HTTP responses.
pub enum Response {
    Received { status: u16, bytes: Option<u64> },
    Failed(Failure),
}

impl Response {
    pub fn status(status: u16) -> Self {
        Self::Received {
            status,
            bytes: None,
        }
    }
}

/// Use a fixed operation label such as "notes.fetch", never a URL.
pub struct Request {
    method: Method,
    operation: &'static str,
    attempt: u32,
}

impl Request {
    pub fn new(method: Method, operation: &'static str) -> Self {
        Self {
            method,
            operation,
            attempt: 1,
        }
    }

    pub fn attempt(mut self, number: u32) -> Self {
        self.attempt = number;
        self
    }

    fn start(&self) -> Attempt {
        use Method::*;
        let method = match self.method {
            Get => "GET",
            Post => "POST",
            Put => "PUT",
            Patch => "PATCH",
            Delete => "DELETE",
            Head => "HEAD",
            Options => "OPTIONS",
        };
        let span = tracing::info_span!(target: "whit_http", "http.client",
            operation = self.operation, attempt = self.attempt,
            http.request.method = method,
            http.response.status_code = tracing::field::Empty,
            http.response.body.size = tracing::field::Empty,
            error.type = tracing::field::Empty,
            outcome = tracing::field::Empty,
            otel.kind = "client",
            otel.status_code = tracing::field::Empty
        );
        Attempt {
            span,
            finished: false,
        }
    }

    pub fn send<T>(self, send: impl FnOnce() -> T, classify: impl FnOnce(&T) -> Response) -> T {
        let mut attempt = self.start();
        let result = attempt.span.in_scope(send);
        attempt.finish(&result, classify);
        result
    }

    /// Create and poll the future under the span. No enter guard crosses await.
    pub async fn send_async<T, F: Future<Output = T>>(
        self,
        send: impl FnOnce() -> F,
        classify: impl FnOnce(&T) -> Response,
    ) -> T {
        let mut attempt = self.start();
        let result = attempt
            .span
            .in_scope(send)
            .instrument(attempt.span.clone())
            .await;
        attempt.finish(&result, classify);
        result
    }
}

struct Attempt {
    span: Span,
    finished: bool,
}

impl Attempt {
    fn finish<T>(&mut self, result: &T, classify: impl FnOnce(&T) -> Response) {
        if self.span.is_disabled() {
            return;
        }
        let outcome = match self.span.in_scope(|| classify(result)) {
            Response::Received { status, bytes } => {
                self.span.record("http.response.status_code", status);
                if let Some(size) = bytes {
                    self.span.record("http.response.body.size", size);
                }
                if status >= 400 {
                    self.span
                        .record("error.type", tracing::field::display(status));
                    "failed"
                } else {
                    "ok"
                }
            }
            Response::Failed(Failure::Cancelled) => "cancelled",
            Response::Failed(reason) => {
                let kind = match reason {
                    Failure::Timeout => "timeout",
                    Failure::Connect => "connect",
                    Failure::Decode => "decode",
                    Failure::Transport => "transport",
                    Failure::Cancelled => unreachable!(),
                };
                self.span.record("error.type", kind);
                "failed"
            }
        };
        if outcome == "failed" {
            self.span.record("otel.status_code", "ERROR");
        }
        self.span.record("outcome", outcome);
        self.finished = true;
    }
}

impl Drop for Attempt {
    fn drop(&mut self) {
        if !self.finished {
            if std::thread::panicking() {
                self.span.record("otel.status_code", "ERROR");
                self.span.record("error.type", "panic");
            }
            self.span.record(
                "outcome",
                if std::thread::panicking() {
                    "panicked"
                } else {
                    "cancelled"
                },
            );
        }
    }
}
