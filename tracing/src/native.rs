//! A native task owns a span handle, never a thread-local enter guard.
use std::io::{self, Write};
use std::sync::mpsc::{SyncSender, sync_channel};
use tracing::{Instrument, Level, Span, instrument::Instrumented};
use tracing_subscriber::filter::Targets;

fn label(name: &str) -> &str {
    if !name.is_empty()
        && name.len() <= 80
        && name
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"._-".contains(&b))
    {
        name
    } else {
        "native"
    }
}

pub struct NativeSpan(tracing::Span);

impl NativeSpan {
    pub fn new(parent: Option<&Self>, operation: &str) -> Self {
        let name = label(operation);
        Self(
            tracing::info_span!(target: "whit_native", parent: parent.and_then(|p| p.0.id()), "native.task", operation = name, otel.name = name),
        )
    }

    pub fn event(&self, name: &str) {
        self.in_scope(|| tracing::info!(target: "whit_native", event = label(name)));
    }

    pub fn in_scope<R>(&self, f: impl FnOnce() -> R) -> R {
        self.0.in_scope(f)
    }

    /// Run synchronous work under an optional parent passed through FFI.
    pub fn scope<R>(parent: Option<&Self>, f: impl FnOnce() -> R) -> R {
        match parent {
            Some(parent) => parent.in_scope(f),
            None => f(),
        }
    }

    /// Enter the optional parent on each poll. No guard survives an await.
    pub fn instrument<F: Future>(parent: Option<&Self>, future: F) -> Instrumented<F> {
        future.instrument(parent.map_or_else(Span::none, |p| p.0.clone()))
    }
}

/// Accept an application target unless it could match a Whit target.
fn app_target(target: &str) -> bool {
    !target.is_empty()
        && !target.starts_with("whit")
        && !"whit".starts_with(target)
        && target
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b':')
}

struct Line {
    tx: SyncSender<String>,
    bytes: Vec<u8>,
}
impl Write for Line {
    fn write(&mut self, data: &[u8]) -> io::Result<usize> {
        let len = data.len().min(4096 - self.bytes.len());
        self.bytes.extend_from_slice(&data[..len]);
        Ok(data.len())
    }
    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}
impl Drop for Line {
    fn drop(&mut self) {
        if !self.bytes.is_empty() {
            let _ = self
                .tx
                .try_send(String::from_utf8_lossy(&self.bytes).trim_end().to_owned());
        }
    }
}

/// Deliver on a dedicated thread. Never call a foreign logger with a DB lock held
/// on this thread. A full queue drops diagnostics instead of delaying the app.
///
/// `targets` adds the application's own targets, such as "app_core". Their
/// fields are printed as recorded, so keep them free of user data. Returns
/// false without installing if a target is empty or could match a Whit target.
pub fn install(detailed: bool, targets: &[&str], sink: impl Fn(String) + Send + 'static) -> bool {
    if !targets.iter().all(|t| app_target(t)) {
        return false;
    }
    let level = if detailed { Level::DEBUG } else { Level::INFO };
    let extra = Targets::new().with_targets(targets.iter().map(|t| (*t, level)));
    let (tx, rx) = sync_channel(256);
    let writer = move || Line {
        tx: tx.clone(),
        bytes: Vec::new(),
    };
    let subscriber = super::local_with(writer, detailed, extra);
    if std::thread::Builder::new()
        .name("whit-log".into())
        .spawn(move || {
            for line in rx {
                sink(line);
            }
        })
        .is_err()
    {
        return false;
    }
    tracing::subscriber::set_global_default(subscriber).is_ok()
}

/// Invoke once in the application's UniFFI component, next to setup_scaffolding!.
#[macro_export]
macro_rules! export {
    () => {
        #[derive(::uniffi::Object)]
        pub struct WhitTrace($crate::native::NativeSpan);

        impl WhitTrace {
            pub fn in_scope<R>(&self, f: impl FnOnce() -> R) -> R {
                self.0.in_scope(f)
            }

            /// Run synchronous work under the parent received from Swift or Kotlin.
            pub fn scope<R>(parent: Option<&Self>, f: impl FnOnce() -> R) -> R {
                $crate::native::NativeSpan::scope(parent.map(|p| &p.0), f)
            }

            /// Run an async export under the received parent.
            pub fn instrument<F: ::std::future::Future>(
                parent: Option<&Self>,
                future: F,
            ) -> impl ::std::future::Future<Output = F::Output> {
                $crate::native::NativeSpan::instrument(parent.map(|p| &p.0), future)
            }
        }

        #[::uniffi::export]
        impl WhitTrace {
            pub fn event(&self, name: String) {
                self.0.event(&name);
            }

            #[::uniffi::constructor]
            pub fn new(
                operation: String,
                parent: Option<::std::sync::Arc<Self>>,
            ) -> ::std::sync::Arc<Self> {
                ::std::sync::Arc::new(Self($crate::native::NativeSpan::new(
                    parent.as_ref().map(|p| &p.0),
                    &operation,
                )))
            }
        }

        #[::uniffi::export(callback_interface)]
        pub trait WhitLogSink: Send + Sync {
            fn write_line(&self, line: String);
        }

        /// `targets` adds the application's own Rust targets, such as "app_core".
        #[::uniffi::export]
        pub fn install_whit_tracing(
            detailed: bool,
            targets: Vec<String>,
            sink: Box<dyn WhitLogSink>,
        ) -> bool {
            let targets: Vec<&str> = targets.iter().map(String::as_str).collect();
            $crate::native::install(detailed, &targets, move |line| sink.write_line(line))
        }
    };
}
