use opentelemetry::trace::TracerProvider;
use opentelemetry_otlp::{SpanExporter, WithExportConfig, WithHttpConfig};
use opentelemetry_sdk::trace::SdkTracerProvider;
use tracing_subscriber::{Layer, layer::SubscriberExt};
use whit_tracing::{
    http::{Method, Request, Response},
    native::NativeSpan,
};

fn main() -> Result<(), Box<dyn std::error::Error>> {
    export("http://127.0.0.1:4318/v1/traces")
}

fn export(endpoint: &str) -> Result<(), Box<dyn std::error::Error>> {
    let exporter = SpanExporter::builder()
        .with_http()
        .with_http_client(reqwest::blocking::Client::builder().no_proxy().build()?)
        .with_endpoint(endpoint)
        .build()?;
    let provider = SdkTracerProvider::builder()
        .with_sampler(opentelemetry_sdk::trace::Sampler::AlwaysOn)
        .with_resource(
            opentelemetry_sdk::Resource::builder_empty()
                .with_service_name("whit-demo")
                .build(),
        )
        .with_batch_exporter(exporter)
        .build();
    let layer = tracing_opentelemetry::layer()
        .with_tracer(provider.tracer("whit-example"))
        .with_filter(whit_tracing::targets(false));
    tracing::subscriber::set_global_default(tracing_subscriber::registry().with(layer))?;

    // Synthetic transport. Only the local OTLP collector receives a request.
    NativeSpan::new(None, "demo.refresh").in_scope(|| {
        Request::new(Method::Get, "catalog.list").send(|| 200, |code| Response::status(*code))
    });
    provider.shutdown()?;
    Ok(())
}

#[test]
fn sends_one_trace_to_a_loopback_collector() {
    use opentelemetry_proto::tonic::collector::trace::v1::ExportTraceServiceRequest;
    use prost::Message;
    use std::io::{BufRead, BufReader, Read, Write};
    use std::net::TcpListener;
    use std::time::Duration;

    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let endpoint = format!("http://{}/v1/traces", listener.local_addr().unwrap());
    let (tx, rx) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let (mut socket, _) = listener.accept().unwrap();
        let mut reader = BufReader::new(&socket);
        let mut headers = (&mut reader).lines().map(Result::unwrap);
        assert!(headers.next().unwrap().starts_with("POST /v1/traces "));
        let length = headers
            .take_while(|line| !line.is_empty())
            .collect::<Vec<_>>()
            .into_iter()
            .find_map(|line| {
                line.to_lowercase()
                    .strip_prefix("content-length: ")?
                    .parse::<usize>()
                    .ok()
            })
            .unwrap();
        let mut body = vec![0; length];
        reader.read_exact(&mut body).unwrap();
        socket.write_all(b"HTTP/1.1 200 OK\r\nContent-Type: application/x-protobuf\r\nContent-Length: 0\r\n\r\n").unwrap();
        tx.send(body).unwrap();
    });
    export(&endpoint).unwrap();
    let bytes = rx.recv_timeout(Duration::from_secs(5)).unwrap();
    let payload = ExportTraceServiceRequest::decode(bytes.as_slice()).unwrap();
    let spans: Vec<_> = payload
        .resource_spans
        .iter()
        .flat_map(|r| &r.scope_spans)
        .flat_map(|s| &s.spans)
        .collect();
    // otel.name carries the native operation, not the fixed span name.
    let parent = spans.iter().find(|s| s.name == "demo.refresh").unwrap();
    let child = spans.iter().find(|s| s.name == "http.client").unwrap();
    assert_eq!(child.trace_id, parent.trace_id);
    assert_eq!(child.parent_span_id, parent.span_id);
    assert_eq!(
        child.kind(),
        opentelemetry_proto::tonic::trace::v1::span::SpanKind::Client
    );
}
