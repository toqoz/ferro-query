//! Classify ureq 3 results. Enable the `ureq` feature on whit-tracing.
use super::{Failure, Response};
use ::ureq::{Error, http};

/// Classify the result of `call()` or `send()`. With ureq's default
/// `http_status_as_error`, a 4xx or 5xx status arrives as an error and is
/// still reported as a received response.
pub fn response<B>(result: &Result<http::Response<B>, Error>) -> Response {
    match result {
        Ok(response) => Response::status(response.status().as_u16()),
        Err(error) => failure(error),
    }
}

/// Classify a ureq error from sending or from reading the body. The error
/// alone does not say when it happened. Pass the result to the `Attempt`,
/// which records connection failures after `received` as transport.
/// Decode errors behind optional ureq features, such as JSON and
/// decompression, are reported as transport. Call
/// `Attempt::fail(Failure::Decode)` for those and for the application's own
/// decoding.
pub fn failure(error: &Error) -> Response {
    Response::Failed(match error {
        Error::StatusCode(status) => return Response::status(*status),
        Error::Timeout(_) => Failure::Timeout,
        Error::HostNotFound | Error::ConnectionFailed | Error::ConnectProxyFailed(_) => {
            Failure::Connect
        }
        Error::Io(e) if e.kind() == std::io::ErrorKind::TimedOut => Failure::Timeout,
        Error::Io(e)
            if matches!(
                e.kind(),
                // ureq 3 reports these when no resolved address can be reached,
                // such as when a phone has no network.
                std::io::ErrorKind::ConnectionRefused
                    | std::io::ErrorKind::NetworkUnreachable
                    | std::io::ErrorKind::HostUnreachable
                    | std::io::ErrorKind::NetworkDown
                    | std::io::ErrorKind::AddrNotAvailable
                    | std::io::ErrorKind::NotFound
            ) =>
        {
            Failure::Connect
        }
        _ => Failure::Transport,
    })
}
