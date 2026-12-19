//! Wrap one HTTP client attempt without consuming its body.
#[cfg(feature = "ureq")]
pub mod ureq;
use tracing::{Instrument as _, Span, instrument::Instrumented};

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

    /// Open the attempt. Keep it until the body has been read so the span
    /// covers the whole exchange, then call `finish` or `fail`.
    pub fn start(self) -> Attempt {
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
            status: None,
            finished: false,
        }
    }

    /// Measure one call that returns the complete result.
    pub fn send<T>(self, send: impl FnOnce() -> T, classify: impl FnOnce(&T) -> Response) -> T {
        let attempt = self.start();
        let result = attempt.in_scope(send);
        attempt.classify(&result, classify);
        result
    }

    /// Create and poll the future under the span. No enter guard crosses await.
    pub async fn send_async<T, F: Future<Output = T>>(
        self,
        send: impl FnOnce() -> F,
        classify: impl FnOnce(&T) -> Response,
    ) -> T {
        let attempt = self.start();
        let result = attempt.instrumented(attempt.in_scope(send)).await;
        attempt.classify(&result, classify);
        result
    }
}

/// One transport attempt. Dropping it unfinished records cancellation.
pub struct Attempt {
    span: Span,
    status: Option<u16>,
    finished: bool,
}

impl Attempt {
    /// Run synchronous transport or body work under the attempt.
    pub fn in_scope<R>(&self, f: impl FnOnce() -> R) -> R {
        self.span.in_scope(f)
    }

    /// Poll a future under the attempt. No enter guard crosses await.
    pub fn instrumented<F: Future>(&self, future: F) -> Instrumented<F> {
        future.instrument(self.span.clone())
    }

    /// Record the response status when headers arrive. Statuses from 400
    /// upward mark the attempt failed when it finishes.
    pub fn received(&mut self, status: u16) {
        self.status = Some(status);
        self.span.record("http.response.status_code", status);
    }

    /// Close the attempt after the body was read. Pass the transferred size
    /// when known.
    pub fn finish(mut self, bytes: Option<u64>) {
        if let Some(size) = bytes {
            self.span.record("http.response.body.size", size);
        }
        match self.status.filter(|s| *s >= 400) {
            Some(status) => {
                self.span
                    .record("error.type", tracing::field::display(status));
                self.close("failed");
            }
            None => self.close("ok"),
        }
    }

    /// Close the attempt with a transport or body failure. Its type is
    /// recorded instead of the status, for example `decode` after a 500.
    /// After `received`, the connection was already established, so a
    /// `Connect` failure is recorded as `transport`.
    pub fn fail(mut self, failure: Failure) {
        let failure = match failure {
            Failure::Connect if self.status.is_some() => Failure::Transport,
            other => other,
        };
        let kind = match failure {
            Failure::Cancelled => return self.close("cancelled"),
            Failure::Timeout => "timeout",
            Failure::Connect => "connect",
            Failure::Decode => "decode",
            Failure::Transport => "transport",
        };
        self.span.record("error.type", kind);
        self.close("failed");
    }

    /// Close the attempt from a classified result.
    pub fn complete(mut self, response: Response) {
        match response {
            Response::Received { status, bytes } => {
                self.received(status);
                self.finish(bytes);
            }
            Response::Failed(failure) => self.fail(failure),
        }
    }

    fn classify<T>(mut self, result: &T, classify: impl FnOnce(&T) -> Response) {
        if self.span.is_disabled() {
            self.finished = true;
            return;
        }
        let response = self.span.in_scope(|| classify(result));
        self.complete(response);
    }

    fn close(&mut self, outcome: &'static str) {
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
