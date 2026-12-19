use std::sync::{Arc, Mutex};
use whit_tracing::http::{Failure, Method, Request};

#[derive(Clone, Default)]
struct Capture(Arc<Mutex<Vec<u8>>>);
impl std::io::Write for Capture {
    fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
        self.0.lock().unwrap().extend_from_slice(bytes);
        Ok(bytes.len())
    }
    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

fn traced(f: impl FnOnce()) -> Vec<String> {
    let output = Capture::default();
    let writer = output.clone();
    let subscriber = whit_tracing::subscriber(move || writer.clone());
    tracing::subscriber::with_default(subscriber, f);
    let text = String::from_utf8(output.0.lock().unwrap().clone()).unwrap();
    text.lines().map(str::to_owned).collect()
}

fn line<'a>(lines: &'a [String], operation: &str) -> &'a str {
    lines
        .iter()
        .find(|l| l.contains(operation) && l.contains("close"))
        .unwrap_or_else(|| panic!("missing {operation} in {lines:?}"))
}

#[test]
fn the_attempt_stays_open_while_the_body_is_read() {
    let lines = traced(|| {
        let mut ok = Request::new(Method::Get, "notes.list").start();
        ok.received(200);
        ok.in_scope(|| tracing::info!(target: "whit_http", "body"));
        ok.finish(Some(10));

        let mut decode = Request::new(Method::Get, "notes.broken").start();
        decode.received(500);
        decode.fail(Failure::Decode);

        let mut bad = Request::new(Method::Get, "notes.missing").start();
        bad.received(404);
        bad.finish(None);

        let mut dropped = Request::new(Method::Get, "notes.dropped").start();
        dropped.received(200);
        drop(dropped);

        let mut lost = Request::new(Method::Get, "notes.lost").start();
        lost.received(200);
        lost.fail(Failure::Connect);

        Request::new(Method::Get, "notes.stopped")
            .start()
            .fail(Failure::Cancelled);
    });
    let body = lines.iter().find(|l| l.ends_with("body")).unwrap();
    assert!(
        body.contains("http.client{operation=\"notes.list\""),
        "{body}"
    );
    let ok = line(&lines, "notes.list");
    for field in [
        "http.response.status_code=200",
        "http.response.body.size=10",
        "outcome=\"ok\"",
    ] {
        assert!(ok.contains(field), "{ok}");
    }
    assert!(!ok.contains("error.type"), "{ok}");

    // A body failure after an error status replaces the status error type.
    let decode = line(&lines, "notes.broken");
    for field in [
        "http.response.status_code=500",
        "error.type=\"decode\"",
        "outcome=\"failed\"",
    ] {
        assert!(decode.contains(field), "{decode}");
    }
    assert!(!decode.contains("error.type=500"), "{decode}");

    let bad = line(&lines, "notes.missing");
    assert!(
        bad.contains("error.type=404") && bad.contains("outcome=\"failed\""),
        "{bad}"
    );
    // Once headers arrive, the connection was established.
    let lost = line(&lines, "notes.lost");
    assert!(lost.contains("error.type=\"transport\""), "{lost}");
    let dropped = line(&lines, "notes.dropped");
    assert!(dropped.contains("outcome=\"cancelled\""), "{dropped}");
    let stopped = line(&lines, "notes.stopped");
    assert!(stopped.contains("outcome=\"cancelled\"") && !stopped.contains("error.type"));
}
