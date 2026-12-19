//! A native task owns a span handle, never a thread-local enter guard.
use std::io::{self, Write};
use std::sync::mpsc::{SyncSender, sync_channel};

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
            tracing::info_span!(target: "whit_native", parent: parent.and_then(|p| p.0.id()), "native.task", operation = name),
        )
    }

    pub fn event(&self, name: &str) {
        self.in_scope(|| tracing::info!(target: "whit_native", event = label(name)));
    }

    pub fn in_scope<R>(&self, f: impl FnOnce() -> R) -> R {
        self.0.in_scope(f)
    }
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
pub fn install(detailed: bool, sink: impl Fn(String) + Send + 'static) -> bool {
    let (tx, rx) = sync_channel(256);
    let writer = move || Line {
        tx: tx.clone(),
        bytes: Vec::new(),
    };
    let subscriber = super::local(writer, detailed);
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

        #[::uniffi::export]
        pub fn install_whit_tracing(detailed: bool, sink: Box<dyn WhitLogSink>) -> bool {
            $crate::native::install(detailed, move |line| sink.write_line(line))
        }
    };
}
