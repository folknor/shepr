//! Fixed https endpoints, no redirects or proxy discovery. Keep errors
//! categorical so neither request data nor response text reaches logs.
use crate::limits::{MAX_RESPONSE_BODY_BYTES, REQUEST_BUDGET, RETRY_AFTER_MAX};
use crate::model::FailureClass;
use crate::secret::Secret;
use std::time::{Duration, SystemTime};
use straumr_http::{BlockingClient, Config, ErrorKind, SchemePolicy, WireBytes};

/// One request: a fixed URL and its headers. Header values come from the
/// caller's endpoint table and credentials and are validated before use.
pub(crate) struct Request {
    pub(crate) url: &'static str,
    pub(crate) bearer: Secret,
    pub(crate) headers: Vec<(&'static str, String)>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub(crate) enum Host {
    Anthropic,
    ChatGpt,
}

/// What a request produced. HTTP evidence survives a failed transfer: a
/// complete 429 header block is kept even when its body timed out.
#[derive(Clone, PartialEq)]
pub(crate) enum Outcome {
    /// A 200 with a complete, bounded body and a completed transfer.
    Success(serde_json::Value),
    /// A final response other than a usable 200.
    Status {
        status: u16,
        retry_after: RetryAfter,
    },
    /// No final response could be used.
    Failed(FailureClass),
    /// Received 200 but could not read its body.
    InvalidBody(FailureClass),
    /// The request was refused locally, before anything was sent.
    Refused(Refusal),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Refusal {
    /// A development endpoint is set and the token is not a synthetic one.
    NonFixtureCredential,
    /// A header value holds a control character or is not ASCII.
    InvalidHeaderValue,
}

/// A Retry-After hint, already validated.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(crate) enum RetryAfter {
    #[default]
    None,
    /// A positive delay, clamped to [`RETRY_AFTER_MAX`].
    Delay(Duration),
}

/// A header value safe to put on the wire: visible ASCII and spaces only, so
/// nothing can end the line early or inject another header.
fn valid_header_value(value: &[u8]) -> bool {
    !value.is_empty()
        && value
            .iter()
            .all(|&byte| byte == b' ' || byte.is_ascii_graphic())
}

pub(super) fn retry_after(value: Option<&str>, now: SystemTime) -> RetryAfter {
    let Some(value) = value else {
        return RetryAfter::None;
    };
    let delay = if !value.is_empty() && value.bytes().all(|byte| byte.is_ascii_digit()) {
        Some(Duration::from_secs(
            value.parse::<u64>().unwrap_or(u64::MAX),
        ))
    } else {
        crate::time::parse_http_date(value).and_then(|at| at.duration_since(now).ok())
    };
    match delay {
        Some(delay) if !delay.is_zero() => RetryAfter::Delay(delay.min(RETRY_AFTER_MAX)),
        // Zero, malformed or past: no hint, and never an immediate retry.
        _ => RetryAfter::None,
    }
}

fn failure(error: &straumr_http::Error) -> FailureClass {
    match error.kind() {
        _ if error.is_timeout() => FailureClass::Timeout,
        ErrorKind::Connect => FailureClass::Connect,
        ErrorKind::OriginCertificate | ErrorKind::OriginTls | ErrorKind::TlsSetup => {
            FailureClass::Tls
        }
        ErrorKind::Protocol | ErrorKind::Limit(_) => FailureClass::Response,
        _ => FailureClass::Transport,
    }
}

pub(super) const USER_AGENT: &str = concat!("shepr/", env!("CARGO_PKG_VERSION"));

pub(super) fn target(url: &str, port: Option<std::num::NonZeroU16>) -> (String, SchemePolicy) {
    match port {
        Some(port) => (
            format!("http://127.0.0.1:{port}/{url}"),
            SchemePolicy::HttpsOrLoopback,
        ),
        None => (url.to_owned(), SchemePolicy::HttpsOnly),
    }
}

pub(super) fn anonymous(url: &str) -> Result<straumr_http::Request, straumr_http::Error> {
    straumr_http::Request::get(url)?
        .header("User-Agent", USER_AGENT)?
        .header("Accept-Encoding", "identity")
}

pub(super) fn identity_encoded(response: &straumr_http::BlockingResponse) -> bool {
    response
        .headers
        .get_all("Content-Encoding")
        .iter()
        .all(|v| v.as_bytes().eq_ignore_ascii_case(b"identity"))
}

fn build(request: &Request, url: &str) -> Option<straumr_http::Request> {
    let token = request.bearer.expose();
    if !valid_header_value(token) {
        return None;
    }
    let mut get = anonymous(url)
        .ok()?
        .bearer(std::str::from_utf8(token).ok()?)
        .ok()?;
    for (name, value) in &request.headers {
        if !valid_header_value(value.as_bytes()) {
            return None;
        }
        get = get.header(name, value).ok()?;
    }
    Some(get)
}

/// Apply the same transport bounds to provider requests and public data.
/// Callers construct their own requests so public endpoints get no login.
pub(super) fn send(
    get: straumr_http::Request,
    scheme_policy: SchemePolicy,
) -> Result<straumr_http::BlockingResponse, straumr_http::Error> {
    let config = Config {
        scheme_policy,
        total_timeout: REQUEST_BUDGET,
        wire_limit: WireBytes(MAX_RESPONSE_BODY_BYTES),
        decoded_limit: straumr_http::DecodedBytes(MAX_RESPONSE_BODY_BYTES),
        decode: false,
        ..Config::default()
    };
    BlockingClient::try_new(config)?.send(get)
}

pub(crate) fn fetch(request: &Request, fixture_port: Option<std::num::NonZeroU16>) -> Outcome {
    if fixture_port.is_some() {
        // A stray development setting must never redirect a real login.
        let token = request.bearer.expose();
        if !token
            .strip_prefix(b"fixture-")
            .is_some_and(|id| !id.is_empty() && id.iter().all(u8::is_ascii_digit))
        {
            return Outcome::Refused(Refusal::NonFixtureCredential);
        }
    }
    let (url, scheme_policy) = target(request.url, fixture_port);
    let Some(get) = build(request, &url) else {
        return Outcome::Refused(Refusal::InvalidHeaderValue);
    };
    let response = match send(get, scheme_policy) {
        Ok(response) => response,
        Err(error) => return Outcome::Failed(failure(&error)),
    };
    let status = response.status.as_u16();
    if status != 200 {
        let hint = response
            .headers
            .get("Retry-After")
            .and_then(|v| v.to_str().ok());
        // clock-io-ok: HTTP dates refer to wall time at receipt.
        return Outcome::Status {
            status,
            retry_after: retry_after(hint, SystemTime::now()),
        };
    }
    if !identity_encoded(&response) {
        return Outcome::InvalidBody(FailureClass::Response);
    }
    match response.bytes() {
        Ok(bytes) => serde_json::from_slice(&bytes).map_or(
            Outcome::InvalidBody(FailureClass::Response),
            Outcome::Success,
        ),
        Err(error) => Outcome::InvalidBody(failure(&error)),
    }
}

private_debug!(Outcome);

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn retry_hints_are_bounded_and_zero_never_means_retry_now() {
        let now = SystemTime::UNIX_EPOCH;
        assert_eq!(retry_after(Some("0"), now), RetryAfter::None);
        assert_eq!(
            retry_after(Some("999999999999999999999999"), now),
            RetryAfter::Delay(RETRY_AFTER_MAX)
        );
        assert_eq!(
            retry_after(Some("Thu, 01 Jan 1970 00:01:00 GMT"), now),
            RetryAfter::Delay(Duration::from_secs(60))
        );
    }

    #[test]
    fn refuses_injected_headers_before_dialing() {
        let mut request = Request {
            url: crate::codex_api::USAGE_URL,
            bearer: Secret::new(b"token".to_vec()),
            headers: vec![],
        };
        assert!(build(&request, request.url).is_some());
        assert_eq!(
            fetch(&request, std::num::NonZeroU16::new(1)),
            Outcome::Refused(Refusal::NonFixtureCredential)
        );
        let outcome = Outcome::Success(serde_json::json!({"id": "private-sentinel"}));
        assert!(!format!("{outcome:?}").contains("private-sentinel"));
        request
            .headers
            .push(("ChatGPT-Account-Id", "a\r\nx: b".into()));
        assert!(build(&request, request.url).is_none());
    }
}
