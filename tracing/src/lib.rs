//! Diagnostics for Whit operations, native task scopes and HTTP attempts.
#![forbid(unsafe_code)]
pub mod http;
#[cfg(feature = "inspect")]
pub mod inspect;
pub mod native;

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
    local(writer, false)
}

/// Include individual SQLite calls and available row counts at DEBUG.
/// This never enables SQL text, parameter or payload capture.
pub fn detailed_subscriber<W>(writer: W) -> impl Subscriber + Send + Sync
where
    W: for<'a> MakeWriter<'a> + Send + Sync + 'static,
{
    local(writer, true)
}

fn local<W>(writer: W, detailed: bool) -> impl Subscriber + Send + Sync
where
    W: for<'a> MakeWriter<'a> + Send + Sync + 'static,
{
    local_with(writer, detailed, Targets::new())
}

fn local_with<W>(writer: W, detailed: bool, extra: Targets) -> impl Subscriber + Send + Sync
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
            targets(detailed)
                .with_target("whit_inspect", Level::INFO)
                .with_targets(extra),
        )
}

/// Attach this filter to a custom subscriber layer such as OpenTelemetry.
/// Local preview identifiers are intentionally excluded from this filter.
pub fn targets(detailed: bool) -> Targets {
    let level = if detailed { Level::DEBUG } else { Level::INFO };
    Targets::new()
        .with_target("whit_query", level)
        .with_target("whit_sync", level)
        .with_target("whit_sqlite", level)
        .with_target("whit_native", Level::INFO)
        .with_target("whit_http", Level::INFO)
}
