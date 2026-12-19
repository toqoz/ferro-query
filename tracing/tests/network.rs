use std::{
    future::pending,
    sync::mpsc,
    task::{Context, Poll, Waker},
    time::Duration,
};
use whit_tracing::{
    http::{Failure, Method, Request, Response},
    native::{self, NativeSpan},
};

#[test]
fn native_parent_survives_dispatch_and_never_leaks_into_the_next_task() {
    let (tx, rx) = mpsc::channel();
    assert!(native::install(true, &[], move |line| {
        let _ = tx.send(line);
    }));
    assert!(!native::install(false, &[], |_| {}));
    let parent = NativeSpan::new(None, "screen.save");
    std::thread::spawn(move || {
        parent.in_scope(|| {
            let body = Request::new(Method::Post, "notes.send").attempt(2).send(
                || "private-response",
                |_| Response::Received {
                    status: 503,
                    bytes: Some(16),
                },
            );
            assert_eq!(body, "private-response");
        });
        let mut cx = Context::from_waker(Waker::noop());
        {
            let mut request = std::pin::pin!(
                Request::new(Method::Get, "notes.wait")
                    .send_async(pending::<()>, |_| unreachable!())
            );
            assert!(request.as_mut().poll(&mut cx).is_pending());
            assert!(tracing::Span::current().id().is_none());
        }
        let mut request = std::pin::pin!(
            Request::new(Method::Get, "notes.fetch")
                .send_async(|| async { 200 }, |status| Response::status(*status))
        );
        assert_eq!(request.as_mut().poll(&mut cx), Poll::Ready(200));
        Request::new(Method::Get, "notes.retry")
            .send(|| (), |_| Response::Failed(Failure::Timeout));
    })
    .join()
    .unwrap();
    let lines: Vec<_> = (0..5)
        .map(|_| rx.recv_timeout(Duration::from_secs(3)).unwrap())
        .collect();
    for line in &lines {
        assert!(!line.contains("private"));
    }
    let find = |name: &str| lines.iter().find(|s| s.contains(name)).unwrap();
    let sent = find("notes.send");
    for field in [
        "screen.save",
        "attempt=2",
        "http.response.status_code=503",
        "http.response.body.size=16",
        "error.type=503",
    ] {
        assert!(sent.contains(field), "{sent}");
    }
    assert!(find("notes.wait").contains("cancelled"));
    assert!(!find("notes.wait").contains("error.type"));
    assert!(!find("notes.fetch").contains("screen.save"));
    assert!(find("notes.retry").contains("timeout"));
}
