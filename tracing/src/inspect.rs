//! Explicit, short-lived projections. No payload is held by the subscriber.
use std::fmt::{self, Write};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant};

static NEXT: AtomicU64 = AtomicU64::new(1);

/// Borrowed only for the duration of the local viewer callback.
pub struct Preview<'a> {
    pub id: u64,
    pub operation: &'static str,
    pub text: &'a str,
    pub truncated: bool,
}

pub struct Inspector<F> {
    allow: &'static [&'static str],
    expires: Instant,
    limit: usize,
    viewer: F,
}

impl<F: Fn(Preview<'_>)> Inspector<F> {
    /// A session lasts at most ten minutes with at most 16 KiB per preview.
    pub fn new(allow: &'static [&'static str], ttl: Duration, bytes: usize, viewer: F) -> Self {
        Self {
            allow,
            expires: Instant::now() + ttl.min(Duration::from_secs(600)),
            limit: bytes.min(16384),
            viewer,
        }
    }

    /// Write only reviewed fields. The projection is responsible for redaction.
    /// Use write! directly to avoid first building an unbounded string.
    pub fn show(
        &self,
        operation: &'static str,
        project: impl FnOnce(&mut dyn Write) -> fmt::Result,
    ) {
        if self.limit == 0 || Instant::now() >= self.expires || !self.allow.contains(&operation) {
            return;
        }
        let mut out = Buffer {
            text: String::new(),
            left: self.limit,
            truncated: false,
        };
        if project(&mut out).is_err() && !out.truncated {
            return;
        }
        if Instant::now() >= self.expires {
            return;
        }
        let id = NEXT.fetch_add(1, Ordering::Relaxed);
        tracing::info!(target: "whit_inspect", preview_id = id);
        (self.viewer)(Preview {
            id,
            operation,
            text: &out.text,
            truncated: out.truncated,
        });
    }
}

struct Buffer {
    text: String,
    left: usize,
    truncated: bool,
}

impl Write for Buffer {
    fn write_str(&mut self, s: &str) -> fmt::Result {
        if self.truncated {
            return Err(fmt::Error);
        }
        let mut n = self.left.min(s.len());
        while !s.is_char_boundary(n) {
            n -= 1;
        }
        self.text.push_str(&s[..n]);
        self.left -= n;
        if n < s.len() {
            self.truncated = true;
            return Err(fmt::Error);
        }
        Ok(())
    }
}
