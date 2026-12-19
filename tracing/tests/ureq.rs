#![cfg(feature = "ureq")]
use std::io::{BufRead, BufReader, Write};
use std::net::TcpListener;
use std::sync::{Arc, Mutex};
use whit_tracing::http::{Failure, Method, Request, ureq};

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

fn serve(responses: &'static [&'static str]) -> String {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let url = format!("http://{}/", listener.local_addr().unwrap());
    std::thread::spawn(move || {
        for response in responses {
            let (mut socket, _) = listener.accept().unwrap();
            let mut reader = BufReader::new(socket.try_clone().unwrap());
            let mut line = String::new();
            while reader.read_line(&mut line).unwrap() > 2 {
                line.clear();
            }
            socket.write_all(response.as_bytes()).unwrap();
        }
    });
    url
}

#[test]
fn ureq_statuses_and_failures_are_classified() {
    let url = serve(&[
        "HTTP/1.1 503 Service Unavailable\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
        "HTTP/1.1 200 OK\r\nContent-Length: 5\r\nConnection: close\r\n\r\nhello",
    ]);
    let agent: ::ureq::Agent = ::ureq::Agent::config_builder().proxy(None).build().into();
    let output = Capture::default();
    let writer = output.clone();
    let subscriber = whit_tracing::subscriber(move || writer.clone());
    tracing::subscriber::with_default(subscriber, || {
        let unavailable =
            Request::new(Method::Get, "notes.busy").send(|| agent.get(&url).call(), ureq::response);
        assert!(matches!(unavailable, Err(::ureq::Error::StatusCode(503))));

        let mut attempt = Request::new(Method::Get, "notes.read").start();
        let response = attempt.in_scope(|| agent.get(&url).call());
        match response {
            Ok(response) => {
                attempt.received(response.status().as_u16());
                let body = attempt.in_scope(|| response.into_body().read_to_vec());
                match body {
                    Ok(body) => attempt.finish(Some(body.len() as u64)),
                    Err(error) => attempt.complete(ureq::failure(&error)),
                }
            }
            Err(error) => attempt.complete(ureq::failure(&error)),
        }
    });
    let text = String::from_utf8(output.0.lock().unwrap().clone()).unwrap();
    let find = |name: &str| text.lines().find(|l| l.contains(name)).unwrap().to_owned();
    let busy = find("notes.busy");
    assert!(busy.contains("http.response.status_code=503"), "{busy}");
    assert!(busy.contains("error.type=503"), "{busy}");
    let read = find("notes.read");
    assert!(read.contains("http.response.body.size=5"), "{read}");
    assert!(read.contains("outcome=\"ok\""), "{read}");
}

#[test]
fn connection_setup_failures_are_connect() {
    use std::io::{Error, ErrorKind};
    use whit_tracing::http::Response;
    let connect =
        |error: ::ureq::Error| matches!(ureq::failure(&error), Response::Failed(Failure::Connect));
    assert!(connect(::ureq::Error::HostNotFound));
    assert!(connect(::ureq::Error::ConnectionFailed));
    // ureq 3 returns the last of these after trying every resolved address.
    for kind in [
        ErrorKind::ConnectionRefused,
        ErrorKind::NetworkUnreachable,
        ErrorKind::HostUnreachable,
        ErrorKind::NetworkDown,
        ErrorKind::AddrNotAvailable,
    ] {
        assert!(connect(::ureq::Error::Io(Error::from(kind))), "{kind:?}");
    }
    assert!(matches!(
        ureq::failure(&::ureq::Error::Io(Error::from(ErrorKind::TimedOut))),
        Response::Failed(Failure::Timeout)
    ));
    assert!(matches!(
        ureq::failure(&::ureq::Error::Io(Error::from(ErrorKind::ConnectionReset))),
        Response::Failed(Failure::Transport)
    ));
}

#[test]
fn losing_the_network_after_headers_is_transport() {
    struct Down;
    impl std::io::Read for Down {
        fn read(&mut self, _: &mut [u8]) -> std::io::Result<usize> {
            Err(std::io::ErrorKind::NetworkDown.into())
        }
    }
    let output = Capture::default();
    let writer = output.clone();
    let subscriber = whit_tracing::subscriber(move || writer.clone());
    tracing::subscriber::with_default(subscriber, || {
        let mut attempt = Request::new(Method::Get, "notes.body").start();
        attempt.received(200);
        let body = ::ureq::Body::builder().reader(Down).read_to_vec();
        let error = body.unwrap_err();
        // The same error before a response means the network is unreachable.
        assert!(matches!(
            ureq::failure(&error),
            whit_tracing::http::Response::Failed(Failure::Connect)
        ));
        attempt.complete(ureq::failure(&error));
    });
    let text = String::from_utf8(output.0.lock().unwrap().clone()).unwrap();
    let line = text.lines().find(|l| l.contains("notes.body")).unwrap();
    assert!(line.contains("http.response.status_code=200"), "{line}");
    assert!(line.contains("error.type=\"transport\""), "{line}");
}
