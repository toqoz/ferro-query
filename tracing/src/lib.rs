//! Local timing diagnostics for synchronous Whit operations.
#![forbid(unsafe_code)]

use tracing::{Level, Subscriber, subscriber::SetGlobalDefaultError};
use tracing_subscriber::{
    filter::Targets,
    fmt::{MakeWriter, format::FmtSpan},
    layer::SubscriberExt,
};

/// Install local diagnostics once at application startup. Never replaces an
/// existing subscriber. Enable the tracing feature on the components in use.
pub fn init() -> Result<(), SetGlobalDefaultError> {
    tracing::subscriber::set_global_default(subscriber(std::io::stderr))
}

/// Emit completed spans, including their active ancestry and busy/idle times.
/// A writer runs synchronously. It must not block or call back into Whit.
/// Apps with an existing subscriber can consume the same spans directly.
pub fn subscriber<W>(writer: W) -> impl Subscriber + Send + Sync
where
    W: for<'a> MakeWriter<'a> + Send + Sync + 'static,
{
    local(writer, Level::INFO)
}

/// Include individual SQLite calls and available row counts at DEBUG.
/// This never enables SQL text, parameter or payload capture.
pub fn detailed_subscriber<W>(writer: W) -> impl Subscriber + Send + Sync
where
    W: for<'a> MakeWriter<'a> + Send + Sync + 'static,
{
    local(writer, Level::DEBUG)
}

fn local<W>(writer: W, sqlite: Level) -> impl Subscriber + Send + Sync
where
    W: for<'a> MakeWriter<'a> + Send + Sync + 'static,
{
    tracing_subscriber::registry()
        .with(
            tracing_subscriber::fmt::layer()
                .with_writer(writer)
                .with_span_events(FmtSpan::CLOSE)
                .with_target(true),
        )
        .with(
            Targets::new()
                .with_target("whit_query", Level::INFO)
                .with_target("whit_sqlite", sqlite),
        )
}
