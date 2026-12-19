use std::sync::mpsc::{Receiver, channel};
use std::sync::{Arc, Mutex};
use std::task::{Context, Poll, Waker};
use std::time::Duration;

uniffi::setup_scaffolding!();
whit_tracing::export!();

fn block_on<F: Future>(future: F) -> F::Output {
    let mut future = std::pin::pin!(future);
    let mut cx = Context::from_waker(Waker::noop());
    loop {
        if let Poll::Ready(value) = future.as_mut().poll(&mut cx) {
            return value;
        }
    }
}

fn lines(rx: &Receiver<String>, until: &str) -> Vec<String> {
    let mut seen = Vec::new();
    while let Ok(line) = rx.recv_timeout(Duration::from_secs(5)) {
        let done = line.contains(until);
        seen.push(line);
        if done {
            return seen;
        }
    }
    panic!("missing {until} in {seen:?}");
}

// One process-wide subscriber, so every assertion lives in one test.
#[test]
fn custom_exports_follow_the_native_parent() {
    for reserved in ["", "w", "whit", "whit_query", "whit_inspect", "app core"] {
        assert!(!whit_tracing::native::install(false, &[reserved], |_| ()));
    }
    let (tx, rx) = channel();
    let tx = Mutex::new(tx);
    assert!(whit_tracing::native::install(
        false,
        &["app_core"],
        move |line| tx.lock().unwrap().send(line).unwrap()
    ));

    let parent = WhitTrace::new("draft.save".into(), None);
    let held: Option<Arc<WhitTrace>> = Some(parent.clone());
    WhitTrace::scope(held.as_deref(), || {
        tracing::info_span!(target: "app_core", "draft.write").in_scope(|| ());
        tracing::info!(target: "other_crate", "ignored");
    });
    let seen = lines(&rx, "draft.write");
    let line = seen.last().unwrap();
    assert!(
        line.contains("native.task{operation=\"draft.save\""),
        "{line}"
    );
    assert!(seen.iter().all(|l| !l.contains("ignored")));

    let value = block_on(WhitTrace::instrument(held.as_deref(), async {
        tracing::info_span!(target: "app_core", "draft.sync").in_scope(|| 7)
    }));
    assert_eq!(value, 7);
    let line = lines(&rx, "draft.sync").pop().unwrap();
    assert!(
        line.contains("native.task{operation=\"draft.save\""),
        "{line}"
    );

    WhitTrace::scope(None, || {
        tracing::info_span!(target: "app_core", "detached").in_scope(|| ());
    });
    let line = lines(&rx, "detached").pop().unwrap();
    assert!(!line.contains("native.task"), "{line}");

    drop((held, parent));
    let line = lines(&rx, "native.task").pop().unwrap();
    assert!(line.contains("otel.name=\"draft.save\""), "{line}");
}
