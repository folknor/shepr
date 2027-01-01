//! The JSON API connection service: one request line per connection, answered
//! on the connection thread for socket controls (`ping`, the stops and the
//! check of an observed server) and by the app loop for everything else. The listener classifies a connection and
//! hands it here with its admission slot; this module owns the request
//! semantics, including the protocol-correct refusal of a connection over the
//! limit.

use std::io::{self, Write};
use std::time::Instant;

use tracing::debug;

use super::client_protocol::{ClientGate, ConnectionAdmission, ConnectionSlot};
use crate::limits::{
    FINAL_SAVE_ANSWER_TIMEOUT, INITIAL_REQUEST_READ_CHUNK_BYTES, MAX_INITIAL_REQUEST_BYTES,
    MAX_RESPONSE_BYTES, ORDINARY_REQUEST_TIMEOUT, STREAM_WRITE_TIMEOUT,
};
use crate::logging::{request_label, request_worker};
use crate::schema::{
    AppRequest, ErrorResponse, MethodRoute, MethodTraits, Request, ResponseResult, SocketMethod,
    SuccessResponse,
};
use crate::{ApiRequestMessage, ApiRequestSender};
use shepr_platform::ipc::{
    LocalStream, LocalStreamDeadlineReader, StreamFailure, classify_stream_error,
};

const ORDINARY_REQUEST_TIMEOUT_MESSAGE: &str =
    "timed out waiting for app response; the request may still run, so its outcome is unknown";

/// Reads the bounded initial request line so server errors can preserve its ID.
fn request_id_from_line(line: &str) -> Option<String> {
    #[derive(serde::Deserialize)]
    struct RequestId {
        id: String,
    }

    if line.starts_with('{') {
        serde_json::from_str::<RequestId>(line)
            .ok()
            .map(|request| request.id)
    } else {
        None
    }
}

/// Refuses an API connection over the limit, echoing the caller's request ID
/// when its request line arrives within a short bound. Runs on the refuser
/// thread, or inline on a classification thread that found the limit full.
pub(super) fn reject_busy_connection(
    mut stream: LocalStream,
    admission: &ConnectionAdmission,
    deadline: Instant,
) {
    let request_id = match read_request_line_until(&mut stream, deadline) {
        Ok(Some(line)) => request_id_from_line(line.trim()),
        Ok(None) => None,
        Err(error) => {
            debug!(%error, "could not read api request id for connection limit refusal");
            None
        }
    };
    let body = busy_refusal(request_id.as_deref(), admission);
    if let Err(err) = write_text_line_allow_disconnect(&mut stream, &body) {
        debug!(error = %err, "failed to send API connection limit refusal");
    }
}

/// Last resort on the accept thread. A short write or a full socket ends the
/// attempt. Only a complete line can confirm the refusal to the caller.
pub(super) fn try_send_busy_refusal(mut stream: LocalStream, admission: &ConnectionAdmission) {
    if stream.set_nonblocking(true).is_ok() {
        let mut body = busy_refusal(None, admission);
        body.push('\n');
        let sent = stream.write(body.as_bytes());
        if !matches!(sent, Ok(n) if n == body.len()) {
            debug!("API connection limit refusal was not sent whole");
        }
    }
}

fn busy_refusal(request_id: Option<&str>, admission: &ConnectionAdmission) -> String {
    let response = ErrorResponse {
        id: request_id.map(str::to_owned),
        error: crate::error::ApiError::new(
            crate::error::ApiErrorCode::EndpointBusy,
            format!(
                "API server is at its limit of {} connections reading requests",
                admission.limit().max()
            ),
        )
        .into_body(),
    };
    crate::serialize_response_or_error(request_id.unwrap_or_default(), &response)
}

/// Only the connection service can supply the peer. The app supplies the
/// runtime after lookup. Neither queueing nor retries renew the budget.
pub struct ReportProbe {
    pub pane: shepr_protocol::PublicPaneId,
    peer: Option<shepr_platform::ProcessHandle>,
    session: bool,
    deadline: Instant,
}

impl ReportProbe {
    fn capture(request: &AppRequest, stream: &LocalStream, accepted: Instant) -> Option<Self> {
        use crate::schema::AppMethod;
        let (pane, session) = match &request.method {
            AppMethod::PaneClaudeLimits(p) => (&p.pane_id, false),
            AppMethod::PaneReportAgent(p) => (&p.pane_id, false),
            AppMethod::PaneReportAgentSession(p) => (&p.pane_id, true),
            AppMethod::DriveObserve(p) => (&p.pane_id, false),
            _ => return None,
        };
        Some(Self {
            pane: pane.parse().ok()?,
            peer: shepr_platform::ipc::peer_process(stream),
            session,
            deadline: accepted + crate::limits::REPORT_PROBE_TIMEOUT,
        })
    }

    pub async fn run<T, F: Future<Output = Option<T>>>(
        self,
        probe: impl FnOnce(Option<shepr_platform::ProcessHandle>, bool, Instant) -> F,
    ) -> Option<T> {
        // clock-io-ok: do not even poll a probe already expired in the queue.
        if Instant::now() >= self.deadline {
            return None;
        }
        tokio::time::timeout_at(
            self.deadline.into(),
            probe(self.peer, self.session, self.deadline),
        )
        .await
        .ok()
        .flatten()
    }
}

/// Serves one API connection. Both deadlines run from accept.
///
/// Admission is in two parts, so app admission saturation does not prevent
/// control admission. `ingress` covers reading and parsing the request and
/// writing any answer given without the app: `ping`, both stops, parse errors
/// and refusals. A request for the app takes an app slot while still holding
/// `ingress`, then gives `ingress` up and holds the app slot through the app's
/// answer and its write, so every worker that can block is counted by one of
/// the two. A stalled app loop therefore fills only app slots, and a stop
/// still gets through. Its answer waits for the final save result.
pub(super) fn handle_connection(
    mut stream: LocalStream,
    accepted: Instant,
    ingress: ConnectionSlot,
    app_requests: &ConnectionAdmission,
    api_tx: &ApiRequestSender,
    server_stop: &crate::ServerStopSignal,
    boot_id: &shepr_protocol::BootId,
    gate: &ClientGate,
) -> std::io::Result<()> {
    let Some(line) = read_request_line_until(
        &mut stream,
        accepted + crate::limits::INITIAL_REQUEST_TIMEOUT,
    )?
    else {
        return Ok(());
    };

    let line = line.trim();
    if line.is_empty() {
        return Ok(());
    }

    let request = match serde_json::from_str::<Request>(line) {
        Ok(request) => request,
        Err(request_error) => {
            // Recover correlation without relaxing typed request validation or accepting
            // ambiguous duplicate IDs. Invalid JSON and non-string IDs stay uncorrelated.
            let id = request_id_from_line(line);
            shepr_platform::structured_log!(
                WARN, event = api.request, outcome = Invalid,
                worker = ?request_worker(),
                error_category = ?request_error.classify(),
                line = request_error.line(),
                column = request_error.column(),
                "invalid API request"
            );
            let response = ErrorResponse {
                id,
                error: crate::error::ApiError::new(
                    crate::error::ApiErrorCode::InvalidRequest,
                    // Deserializer diagnostics can quote request fields.
                    format!(
                        "invalid request: {:?} at line {} column {}",
                        request_error.classify(),
                        request_error.line(),
                        request_error.column()
                    ),
                )
                .refused()
                .into_body(),
            };
            write_api_json_line_allow_disconnect(
                &mut stream,
                response.id.as_deref().unwrap_or_default(),
                &response,
            )?;
            return Ok(());
        }
    };

    let request_id = request.id.clone();
    // The log names the operation, not the guard around it.
    let method_traits = match &request.method {
        crate::schema::Method::Observed(guarded) => guarded.operation.traits(),
        method => method.traits(),
    };
    crate::logging::api_request_started(&request_id, method_traits);

    let peer = || shepr_platform::ipc::peer_description(&stream);
    let response = match route_request(request, server_stop, boot_id, gate, &peer) {
        Route::Immediate(response) => response,
        Route::StopAnswer(response, _answer) => {
            return finish_api_response(&mut stream, &request_id, method_traits, &response);
        }
        Route::App(request) => {
            let Ok(app_slot) = app_requests.try_acquire() else {
                let busy = refusal_response_json(
                    &request_id,
                    crate::error::ApiErrorCode::EndpointBusy,
                    APP_REQUEST_BUSY_MESSAGE.to_owned(),
                );
                return finish_api_response(&mut stream, &request_id, method_traits, &busy);
            };
            drop(ingress);
            let probe = ReportProbe::capture(&request, &stream, accepted);
            let dispatch = dispatch_to_app(request, api_tx, probe);
            let written =
                finish_api_response(&mut stream, &request_id, method_traits, &dispatch.response);
            // A timeout response ends the socket request, but the app request
            // can still be queued or executing. Keep its admission slot until
            // the app replies so abandoned work remains included in the bound.
            drop(stream);
            if let Some(late_completion) = dispatch.late_completion {
                // A value and a dropped sender both mean the app is done with it.
                match late_completion.recv() {
                    Ok(_) | Err(_) => {}
                }
            }
            drop(app_slot);
            return written;
        }
    };
    finish_api_response(&mut stream, &request_id, method_traits, &response)
}

fn finish_api_response(
    stream: &mut LocalStream,
    request_id: &str,
    method: MethodTraits,
    response: &crate::error::EncodedApiResponse,
) -> std::io::Result<()> {
    let refusal = oversized_answer(request_id, response.body.len(), MAX_RESPONSE_BYTES);
    let response = refusal.as_ref().unwrap_or(response);
    // A client that hung up before its answer is not a server failure, but
    // the log must not claim the response's outcome for an answer nobody got.
    let outcome = match write_text_line(stream, &response.body) {
        Ok(()) => response.outcome,
        Err(err) if matches!(classify_stream_error(err.kind()), StreamFailure::PeerGone) => {
            crate::error::ApiLogOutcome::ClientDisconnected
        }
        Err(err) => {
            crate::logging::api_request_failed(request_id, method.name, &err.to_string());
            return Err(err);
        }
    };
    crate::logging::api_request_completed(request_id, method, outcome);
    Ok(())
}

/// What a caller gets instead of an answer over the limit. Closing the connection
/// would leave it guessing whether the server failed.
fn oversized_answer(
    request_id: &str,
    size: usize,
    limit: usize,
) -> Option<crate::error::EncodedApiResponse> {
    (size > limit).then(|| {
        error_response_json(
            request_id,
            crate::error::ApiErrorCode::SerializationError,
            format!("the request ran, but its {size} byte answer is over the limit of {limit}"),
        )
    })
}

/// Where a parsed request is answered.
enum Route<'a> {
    /// By the connection thread, without the app loop.
    Immediate(crate::error::EncodedApiResponse),
    /// Keep the reply registered through the socket write.
    StopAnswer(
        crate::error::EncodedApiResponse,
        crate::stop::StopAnswer<'a>,
    ),
    /// By the app loop.
    App(AppRequest),
}

/// Answers socket-routed controls on the connection thread, including while
/// App is restoring or stalled. The schema generates the route split and the
/// app method subset; this function performs each socket method's action.
fn route_request<'a>(
    request: Request,
    server_stop: &'a crate::ServerStopSignal,
    boot_id: &shepr_protocol::BootId,
    gate: &ClientGate,
    peer: &dyn Fn() -> Option<String>,
) -> Route<'a> {
    let Request { id, method } = request;
    let method = match method.into_route() {
        MethodRoute::Socket(SocketMethod::Ping(_)) => {
            let response = SuccessResponse {
                id: id.clone(),
                result: ResponseResult::Pong {
                    // Preserve the executable's display version; build_id is
                    // the separate machine-comparison field in this response.
                    version: shepr_protocol::build_version(),
                    build_id: shepr_protocol::BuildIdentity::for_this_build(),
                    boot_id: boot_id.clone(),
                    stopping: server_stop.is_requested(),
                    starting: !gate.is_open(),
                },
            };
            return Route::Immediate(crate::serialize_response_or_error_with_outcome(
                &id, &response,
            ));
        }
        MethodRoute::Socket(SocketMethod::ServerStop(_)) => {
            return stop_server(&id, None, boot_id, server_stop, peer);
        }
        MethodRoute::Socket(SocketMethod::ServerStopIfBoot(params)) => {
            return stop_server(
                &id,
                Some(&params.expected_boot_id),
                boot_id,
                server_stop,
                peer,
            );
        }
        MethodRoute::Socket(SocketMethod::Observed(expected)) => {
            if expected.boot_id != *boot_id || !expected.build_id.is_this_build() {
                return Route::Immediate(refusal_response_json(
                    &id,
                    crate::error::ApiErrorCode::InvalidRequest,
                    "server changed".to_owned(),
                ));
            }
            let MethodRoute::App(operation) = expected.operation.into_route() else {
                return Route::Immediate(refusal_response_json(
                    &id,
                    crate::error::ApiErrorCode::InvalidRequest,
                    "expected an app operation".to_owned(),
                ));
            };
            operation
        }
        MethodRoute::App(method) => method,
    };

    if server_stop.is_requested() {
        return Route::Immediate(refusal_response_json(
            &id,
            crate::error::ApiErrorCode::ServerUnavailable,
            shepr_protocol::ShutdownReason::Stopping.to_string(),
        ));
    }

    // The listener binds before restore, but nothing drains the app queue
    // until afterwards. A socket timeout cannot retract a queued launch.
    // Refuse every app method here, including raw hooks and observed calls,
    // before taking an app slot or capturing a report probe. Queueing a hook
    // would gain nothing. Its probe expires long before a slow restore ends,
    // a restored agent starts only once the operator resumes it, and a
    // survivor of the previous server owns no pane here.
    if !gate.is_open() {
        return Route::Immediate(refusal_response_json(
            &id,
            crate::error::ApiErrorCode::ServerUnavailable,
            "server is starting".to_owned(),
        ));
    }

    Route::App(AppRequest { id, method })
}

fn stop_server<'a>(
    id: &str,
    expected_boot_id: Option<&shepr_protocol::BootId>,
    actual: &shepr_protocol::BootId,
    server_stop: &'a crate::ServerStopSignal,
    peer: &dyn Fn() -> Option<String>,
) -> Route<'a> {
    // The conditional operation has its own method name because this request
    // crosses builds. A server that predates it rejects the method instead of
    // ignoring a guard and treating the request as an unconditional stop. A
    // guard sent anywhere but that method's params (for example beside
    // `server.stop`) never reaches this function: `Request` refuses unknown
    // top-level keys and repeated keys inside params, and `ServerStopIfBootParams`
    // refuses unknown params, so a stop is conditional only when its one
    // guard is where this method reads it.
    if let Some(expected) = expected_boot_id {
        // A stop aimed at one boot must not stop another: the caller observed
        // that instance, and the occupant may have been replaced since.
        if actual != expected {
            return Route::Immediate(error_response_json(
                id,
                crate::error::ApiErrorCode::ServerBootMismatch,
                format!(
                    "refusing to stop: this server is boot {actual}, not the expected boot {expected}"
                ),
            ));
        }
    }
    shepr_platform::structured_log!(
        INFO, event = server.stop, outcome = Accepted,
        request_label = request_label(id),
        worker = ?request_worker(),
        boot_id = %actual,
        expected_boot_id = ?expected_boot_id,
        "server stop accepted"
    );
    let answer = server_stop.reserve_answer();
    server_stop.request(crate::StopReason::ApiStop { caller: peer() });
    // The answer waits for the final save so it can carry its result. The
    // server keeps its socket through that save, so the client would wait
    // that long for the socket to go anyway; its stop deadline covers both.
    let Some(final_save_error) = answer.wait(FINAL_SAVE_ANSWER_TIMEOUT) else {
        // The result never came, so no save outcome is claimed either way: an
        // error answer ends the stop request, and the server's own log says
        // what became of the save.
        return Route::Immediate(error_response_json(
            id,
            crate::error::ApiErrorCode::ServerUnavailable,
            format!(
                "the server did not report its final session save within {}s; it may still be saving",
                FINAL_SAVE_ANSWER_TIMEOUT.as_secs()
            ),
        ));
    };
    let response = SuccessResponse {
        id: id.to_owned(),
        result: ResponseResult::ServerStopCompleted { final_save_error },
    };
    Route::StopAnswer(
        crate::serialize_response_or_error_with_outcome(id, &response),
        answer,
    )
}

/// Reads the connection's one request line with blocking reads bounded by an
/// overall deadline.
///
/// Blocking reads wake as soon as the client's bytes arrive, so a client that
/// writes just after connecting pays no poll interval, and a large request
/// costs one syscall per chunk rather than per byte. Reading in chunks can
/// consume bytes past the newline, which are dropped. The protocol is one
/// request per connection and no method reads a payload after its line.
fn read_request_line_until(
    stream: &mut LocalStream,
    deadline: Instant,
) -> std::io::Result<Option<String>> {
    stream.set_nonblocking(false)?;
    let result = read_request_line_blocking(stream, deadline);
    // Later phases arm their own modes; don't leave a stale receive timeout.
    // A read error takes precedence over a failure to clear it.
    let reset = stream.set_read_timeout(None);
    let line = result?;
    reset?;
    Ok(line)
}

fn read_request_line_blocking(
    stream: &mut LocalStream,
    deadline: Instant,
) -> std::io::Result<Option<String>> {
    let reader = LocalStreamDeadlineReader::new(stream, deadline);
    let reader = io::BufReader::with_capacity(INITIAL_REQUEST_READ_CHUNK_BYTES, reader);
    crate::line::read(reader, MAX_INITIAL_REQUEST_BYTES)?
        .map(String::from_utf8)
        .transpose()
        .map_err(|err| io::Error::new(io::ErrorKind::InvalidData, err))
}

fn write_text_line(stream: &mut LocalStream, value: &str) -> std::io::Result<()> {
    // clock-io-ok: one write window includes the terminator and all retries.
    let deadline = Instant::now() + STREAM_WRITE_TIMEOUT;
    crate::line::write(stream, value, MAX_RESPONSE_BYTES, deadline)
}

fn write_text_line_allow_disconnect(stream: &mut LocalStream, value: &str) -> std::io::Result<()> {
    match write_text_line(stream, value) {
        Err(err) if matches!(classify_stream_error(err.kind()), StreamFailure::PeerGone) => Ok(()),
        result => result,
    }
}

fn write_api_json_line<T: serde::Serialize>(
    stream: &mut LocalStream,
    request_id: &str,
    value: &T,
) -> std::io::Result<()> {
    let encoded = crate::serialize_response_or_error(request_id, value);
    write_text_line(stream, &encoded)
}

fn write_api_json_line_allow_disconnect<T: serde::Serialize>(
    stream: &mut LocalStream,
    request_id: &str,
    value: &T,
) -> std::io::Result<()> {
    match write_api_json_line(stream, request_id, value) {
        Err(err) if matches!(classify_stream_error(err.kind()), StreamFailure::PeerGone) => Ok(()),
        result => result,
    }
}

fn dispatch_to_app(
    request: AppRequest,
    api_tx: &ApiRequestSender,
    probe: Option<ReportProbe>,
) -> AppDispatchOutcome {
    let request_id = request.id.clone();
    let (result, late_completion) =
        dispatch_to_app_result(request, api_tx, probe, ORDINARY_REQUEST_TIMEOUT);
    AppDispatchOutcome {
        response: crate::error::encode_result_with_outcome(request_id, result),
        late_completion,
    }
}

struct AppDispatchOutcome {
    response: crate::error::EncodedApiResponse,
    /// Kept alive after a timeout so the connection worker can retain its app
    /// admission slot until the queued or executing request is resolved.
    late_completion: Option<std::sync::mpsc::Receiver<crate::error::ApiResult>>,
}

fn dispatch_to_app_result(
    request: AppRequest,
    api_tx: &ApiRequestSender,
    probe: Option<ReportProbe>,
    timeout: std::time::Duration,
) -> (
    crate::error::ApiResult,
    Option<std::sync::mpsc::Receiver<crate::error::ApiResult>>,
) {
    let (respond_to, response_rx) = std::sync::mpsc::channel();
    let label = request_label(&request.id);
    if let Err(err) = api_tx.try_send(ApiRequestMessage {
        request,
        probe,
        respond_to,
    }) {
        // A full queue is app-loop saturation too; keep its retry category in
        // step with the app-slot admission refusal above.
        let (code, message) = match err {
            tokio::sync::mpsc::error::TrySendError::Full(_) => (
                crate::error::ApiErrorCode::EndpointBusy,
                APP_REQUEST_BUSY_MESSAGE,
            ),
            tokio::sync::mpsc::error::TrySendError::Closed(_) => (
                crate::error::ApiErrorCode::ServerUnavailable,
                "API request handler is unavailable",
            ),
        };
        tracing::debug!(
            request_label = label,
            worker = ?request_worker(),
            %message,
            "API request was not queued"
        );
        return (
            Err(crate::error::ApiError::new(code, message).refused()),
            None,
        );
    }

    // A timeout alone cannot retire queued work. Either a result or the loss
    // of the last reply handle releases the slot.
    match response_rx.recv_timeout(timeout) {
        Ok(response) => (response, None),
        Err(std::sync::mpsc::RecvTimeoutError::Timeout) => (
            Err(crate::error::ApiError::new(
                crate::error::ApiErrorCode::Timeout,
                ORDINARY_REQUEST_TIMEOUT_MESSAGE,
            )),
            Some(response_rx),
        ),
        Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => (
            Err(crate::error::ApiError::new(
                crate::error::ApiErrorCode::ServerUnavailable,
                "request handling failed: app response channel closed",
            )),
            None,
        ),
    }
}

const APP_REQUEST_BUSY_MESSAGE: &str = "server is busy handling API requests; retry later";

fn refusal_response_json(
    id: &str,
    code: crate::error::ApiErrorCode,
    message: String,
) -> crate::error::EncodedApiResponse {
    crate::error::encode_result_with_outcome(
        id.to_owned(),
        Err(crate::error::ApiError::new(code, message).refused()),
    )
}

fn error_response_json(
    id: &str,
    code: crate::error::ApiErrorCode,
    message: String,
) -> crate::error::EncodedApiResponse {
    crate::error::encode_result_with_outcome(
        id.to_owned(),
        Err(crate::error::ApiError::new(code, message)),
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::schema::{AppMethod, Method};
    use shepr_test_support::ScratchDir;
    use std::io::{BufRead, BufReader, Read, Write};
    use std::path::PathBuf;
    use std::sync::Arc;
    use std::sync::atomic::AtomicUsize;
    use std::time::Duration;
    use tokio::sync::mpsc;

    #[test]
    fn an_oversized_answer_becomes_an_explicit_error_for_its_request() {
        assert!(oversized_answer("list", 10, 10).is_none());
        let refusal = oversized_answer("list", 11, 10).expect("over the limit");
        assert_eq!(refusal.outcome, crate::error::ApiLogOutcome::Error);
        let answer: ErrorResponse = serde_json::from_str(&refusal.body).expect("error answer");
        assert_eq!(answer.id.as_deref(), Some("list"));
        assert!(answer.error.message.contains("11 byte"));
    }

    fn running() -> crate::ServerStopSignal {
        crate::ServerStopSignal::default()
    }

    struct Ready;

    impl super::super::client_protocol::ClientProtocolHandler for Ready {
        fn serve(&self, _: LocalStream, _: ConnectionSlot, _: Instant) {
            unreachable!()
        }
    }

    fn open_gate() -> ClientGate {
        let gate = ClientGate::default();
        gate.open(Arc::new(Ready));
        gate
    }

    /// The boot of the server these tests stand in for.
    fn this_boot() -> shepr_protocol::BootId {
        shepr_protocol::BootId::from_process_clock(1, Ok(Duration::ZERO))
    }

    /// Routes a request as a connection does, dispatching an app-bound one.
    fn handle_request(
        request: Request,
        api_tx: &ApiRequestSender,
        server_stop: &crate::ServerStopSignal,
        gate: &ClientGate,
    ) -> crate::error::EncodedApiResponse {
        match route_request(request, server_stop, &this_boot(), gate, &|| None) {
            Route::Immediate(response) => response,
            Route::StopAnswer(response, _answer) => response,
            Route::App(request) => dispatch_to_app(request, api_tx, None).response,
        }
    }

    /// Serves one connection with free admission and a running server.
    fn serve_connection(
        server: LocalStream,
        api_tx: &ApiRequestSender,
        app_requests: &ConnectionAdmission,
    ) -> io::Result<()> {
        serve_connection_with_stop(server, api_tx, app_requests, &running())
    }

    /// As [`serve_connection`], under a caller's stop signal.
    fn serve_connection_with_stop(
        server: LocalStream,
        api_tx: &ApiRequestSender,
        app_requests: &ConnectionAdmission,
        server_stop: &crate::ServerStopSignal,
    ) -> io::Result<()> {
        let ingress_count = Arc::new(AtomicUsize::new(0));
        let ingress_admission = ConnectionAdmission::new(
            ingress_count,
            shepr_protocol::Limit::new(shepr_protocol::LimitKind::ConnectionCount, 1),
        );
        let ingress = ingress_admission
            .try_acquire()
            .map_err(|exceeded| io::Error::other(exceeded.to_string()))?;
        handle_connection(
            server,
            Instant::now(),
            ingress,
            app_requests,
            api_tx,
            server_stop,
            &this_boot(),
            &open_gate(),
        )
    }

    fn app_admission(active: Arc<AtomicUsize>) -> ConnectionAdmission {
        ConnectionAdmission::new(
            active,
            shepr_protocol::Limit::new(
                shepr_protocol::LimitKind::ConnectionCount,
                crate::limits::MAX_APP_REQUESTS_IN_FLIGHT,
            ),
        )
    }

    fn detect_capture(id: &str) -> Request {
        Request {
            id: id.into(),
            method: Method::DetectCapture(crate::schema::PaneTarget {
                pane_id: "w1:p1".into(),
            }),
        }
    }

    /// A fresh path in its own scratch directory.
    fn unique_test_path(name: &str) -> PathBuf {
        ScratchDir::new(name).socket_root().join("s")
    }

    fn read_line(stream: &mut LocalStream) -> String {
        let mut reader = BufReader::new(stream);
        let mut line = String::new();
        reader.read_line(&mut line).expect("test precondition");
        line
    }

    fn local_stream_pair(name: &str) -> (LocalStream, LocalStream) {
        let path = unique_test_path(name);
        let listener = shepr_platform::ipc::bind_local_listener(&path).expect("test precondition");
        let client = shepr_platform::ipc::connect_local_stream(&path).expect("test precondition");
        let server = listener.accept().expect("test precondition").0;
        (client, server)
    }

    fn read_initial_request_line(stream: &mut LocalStream) -> io::Result<Option<String>> {
        read_request_line_until(
            stream,
            Instant::now() + crate::limits::INITIAL_REQUEST_TIMEOUT,
        )
    }

    #[test]
    fn an_excess_api_connection_is_refused_with_its_request_id() {
        let (mut client, server) = local_stream_pair("connection-limit-refusal");
        client
            .write_all(br#"{"id":"busy-request","method":"ping","params":{}}"#)
            .expect("write busy request");
        client
            .write_all(b"\n")
            .expect("terminate busy request line");
        let admission = ConnectionAdmission::new(
            Arc::new(AtomicUsize::new(0)),
            shepr_protocol::Limit::new(
                shepr_protocol::LimitKind::ConnectionCount,
                crate::limits::MAX_API_INGRESS_CONNECTIONS,
            ),
        );
        reject_busy_connection(
            server,
            &admission,
            Instant::now() + crate::limits::BUSY_REQUEST_ID_TIMEOUT,
        );

        let response: ErrorResponse =
            serde_json::from_str(&read_line(&mut client)).expect("valid refusal response");
        assert_eq!(response.id.as_deref(), Some("busy-request"));
        assert_eq!(
            response.error.code,
            crate::error::ApiErrorCode::EndpointBusy
        );
        assert!(
            response.error.message.contains(&format!(
                "{} connections",
                crate::limits::MAX_API_INGRESS_CONNECTIONS
            )),
            "{}",
            response.error.message
        );
    }

    #[test]
    fn request_line_arriving_after_connect_is_read_completely() {
        let (mut client, mut server) = local_stream_pair("request-line-latency");
        let (ready_tx, ready_rx) = std::sync::mpsc::sync_channel(0);
        let reader = std::thread::spawn(move || {
            ready_tx.send(()).expect("reader ready");
            read_initial_request_line(&mut server)
        });
        ready_rx.recv().expect("reader ready");
        client
            .write_all(br#"{"id":"late","method":"ping","#)
            .expect("test precondition");
        client.flush().expect("test precondition");
        client
            .write_all(b"\"params\":{}}\n")
            .expect("test precondition");
        client.flush().expect("test precondition");
        let line = reader
            .join()
            .expect("reader thread")
            .expect("test precondition")
            .expect("request line");
        assert_eq!(line, "{\"id\":\"late\",\"method\":\"ping\",\"params\":{}}");
    }

    #[test]
    fn request_line_read_honours_its_deadline_and_size_limit() {
        let (_client, mut server) = local_stream_pair("request-line-deadline");
        // The platform's reader clock seam is private to it, so this test
        // cannot inject a fake clock; a deadline that has already passed makes
        // the same silent-client read fail at once, on no real wait.
        let error = read_request_line_until(&mut server, Instant::now())
            .expect_err("silent client must time out");
        assert_eq!(error.kind(), io::ErrorKind::TimedOut);

        let (mut client, mut server) = local_stream_pair("request-line-oversize");
        let writer = std::thread::spawn(move || {
            // The server stops reading at the limit, so the tail of this write
            // may fail once it closes; only the server's verdict matters.
            drop(client.write_all(&vec![b'x'; MAX_INITIAL_REQUEST_BYTES + 1]));
        });
        let error = read_request_line_until(&mut server, Instant::now() + Duration::from_secs(5))
            .expect_err("oversized line must be rejected");
        assert_eq!(error.kind(), io::ErrorKind::InvalidData);
        drop(server);
        writer.join().expect("test precondition");

        let (client, mut server) = local_stream_pair("request-line-eof");
        drop(client);
        assert!(
            read_request_line_until(&mut server, Instant::now() + Duration::from_secs(5))
                .expect("test precondition")
                .is_none()
        );
    }

    #[test]
    fn api_response_logging_outcome_comes_from_the_typed_result() {
        let success =
            crate::error::encode_result_with_outcome("req".into(), Ok(ResponseResult::Ok {}));
        assert_eq!(success.outcome.outcome(), shepr_platform::Outcome::Ok);

        let timeout = crate::error::encode_result_with_outcome(
            "req".into(),
            Err(crate::error::ApiError::new(
                crate::error::ApiErrorCode::Timeout,
                "timed out waiting for agent status",
            )),
        );
        assert_eq!(timeout.outcome.outcome(), shepr_platform::Outcome::Timeout);

        let generic_error = crate::error::encode_result_with_outcome(
            "req".into(),
            Err(crate::error::ApiError::new(
                crate::error::ApiErrorCode::ServerUnavailable,
                "boom",
            )),
        );
        assert_eq!(
            generic_error.outcome.outcome(),
            shepr_platform::Outcome::Error
        );
    }

    #[test]
    fn unknown_method_returns_invalid_request_response() {
        let (mut client, server) = local_stream_pair("unknown-api-request");
        let (api_tx, mut api_rx) = mpsc::channel::<ApiRequestMessage>(1);
        client
            .write_all(b"{\"id\":\"unknown\",\"method\":\"nope\",\"params\":{}}\n")
            .expect("test precondition");
        client.flush().expect("test precondition");

        serve_connection(server, &api_tx, &app_admission(Arc::default()))
            .expect("test precondition");

        let response = read_line(&mut client);
        let response: serde_json::Value =
            serde_json::from_str(&response).expect("test precondition");
        assert_eq!(response["id"], "unknown");
        assert_eq!(response["error"]["code"], "invalid_request");
        assert!(api_rx.try_recv().is_err());
    }

    #[tokio::test]
    async fn report_deadline_abandons_a_stalled_worker() {
        let (_client, stream) = LocalStream::pair().expect("pair");
        let probe = ReportProbe {
            peer: shepr_platform::ipc::peer_process(&stream),
            pane: "w1:p1".parse().expect("pane"),
            session: false,
            deadline: Instant::now() + Duration::from_millis(20),
        };
        let result = probe
            .run(|_, _, _| std::future::pending::<Option<()>>())
            .await;
        assert!(result.is_none());
    }

    #[tokio::test]
    async fn report_probes_pin_the_peer_after_ingress_and_share_the_accept_deadline() {
        for (method, params) in [
            ("pane.report_agent", serde_json::json!({"state":"working"})),
            ("pane.claude_limits", serde_json::json!({})),
            ("pane.report_agent_session", serde_json::json!({})),
            (
                "drive.observe",
                serde_json::json!({"session":"s","offer":"o","seq":1}),
            ),
        ] {
            let mut params = params;
            params["pane_id"] = "w1:p1".into();
            params["source"] = "shepr:claude".into();
            let (mut peer, stream) = LocalStream::pair().expect("pair");
            writeln!(
                peer,
                "{}",
                serde_json::json!({"id":"hook","method":method,"params":params})
            )
            .expect("request");
            let (tx, mut rx) = mpsc::channel(1);
            let ingress = app_admission(Arc::default());
            let app = app_admission(Arc::default());
            let slot = ingress.try_acquire().expect("ingress");
            let requests = app.clone();
            let accepted = Instant::now() - Duration::from_millis(400);
            let worker = std::thread::spawn(move || {
                handle_connection(
                    stream,
                    accepted,
                    slot,
                    &requests,
                    &tx,
                    &running(),
                    &this_boot(),
                    &open_gate(),
                )
            });
            let msg = rx.recv().await.expect("app request");
            let probe = msg.probe.expect("pinned report");
            assert_eq!(ingress.active_count(), 0);
            assert_eq!(app.active_count(), 1);
            assert_eq!(
                probe.peer.as_ref().expect("peer").process_id().get(),
                std::process::id()
            );
            assert_eq!(probe.session, method == "pane.report_agent_session");
            assert_eq!(probe.deadline, accepted + Duration::from_millis(300));
            assert_eq!(
                probe
                    .run(|_, _, _| async {
                        panic!("expired probe ran");
                    })
                    .await,
                None::<()>
            );
            msg.respond_to
                .send(Ok(ResponseResult::Ok {}))
                .expect("response");
            worker.join().expect("worker").expect("write");
            assert_eq!(app.active_count(), 0);
        }
    }

    #[test]
    fn ordinary_api_request_still_uses_normal_connection_path() {
        let (mut client, server) = local_stream_pair("ordinary-api-request");
        let (api_tx, _api_rx) = mpsc::channel::<ApiRequestMessage>(1);
        client
            .write_all(b"{\"id\":\"ordinary\",\"method\":\"ping\",\"params\":{}}\n")
            .expect("test precondition");
        client.flush().expect("test precondition");

        serve_connection(server, &api_tx, &app_admission(Arc::default()))
            .expect("test precondition");

        let response = read_line(&mut client);
        let response: serde_json::Value =
            serde_json::from_str(&response).expect("test precondition");
        assert_eq!(response["id"], "ordinary");
        assert_eq!(response["result"]["type"], "pong");
    }

    /// A stalled app loop holds every app slot; a stop is still read and
    /// answered, and another app request is refused at once.
    #[test]
    fn full_app_admission_still_admits_control_requests() {
        let app_requests = app_admission(Arc::new(AtomicUsize::new(0)));
        let _held = (0..crate::limits::MAX_APP_REQUESTS_IN_FLIGHT)
            .map(|_| app_requests.try_acquire().expect("app slot"))
            .collect::<Vec<_>>();
        let (api_tx, mut api_rx) = mpsc::channel::<ApiRequestMessage>(1);

        let (mut client, server) = local_stream_pair("full-app-admission-stop");
        writeln!(
            client,
            r#"{{"id":"stop","method":"server.stop","params":{{}}}}"#
        )
        .expect("test precondition");
        // The stop's answer waits for the final save result.
        let stop = running();
        stop.complete_final_save(None);
        serve_connection_with_stop(server, &api_tx, &app_requests, &stop).expect("stop served");
        let stopped: serde_json::Value =
            serde_json::from_str(&read_line(&mut client)).expect("json");
        assert_eq!(stopped["result"]["type"], "server_stop_completed");

        let (mut client, server) = local_stream_pair("full-app-admission-report");
        writeln!(
            client,
            r#"{{"id":"capture","method":"detect.capture","params":{{"pane_id":"w1:p1"}}}}"#
        )
        .expect("test precondition");
        serve_connection(server, &api_tx, &app_requests).expect("refusal served");
        let refused: serde_json::Value =
            serde_json::from_str(&read_line(&mut client)).expect("json");
        assert_eq!(refused["id"], "capture");
        assert_eq!(refused["error"]["code"], "endpoint_busy");
        assert_eq!(refused["error"]["stage"], "refused");
        assert!(api_rx.try_recv().is_err(), "nothing reached the app");
        assert_eq!(
            app_requests.active_count(),
            crate::limits::MAX_APP_REQUESTS_IN_FLIGHT
        );
    }

    #[test]
    fn restore_leaves_no_start_or_hook_queued_when_the_gate_opens() {
        let gate = ClientGate::default();
        let stop = running();
        // Hold restore open with no app consumer for the entire exchange.
        let (tx, mut rx) = mpsc::channel(3);
        let mut requests = vec![
            serde_json::from_str::<Request>(
                r#"{"id":"start","method":"drive.start","params":{"project":"p","text":"hello"}}"#,
            )
            .expect("start"),
            serde_json::from_str::<Request>(
                r#"{"id":"hook","method":"pane.report_agent","params":{"pane_id":"w1:p1","state":"working","source":"shepr:claude"}}"#,
            )
            .expect("hook"),
        ];
        if shepr_protocol::BuildIdentity::for_this_build().is_this_build() {
            requests.push(detect_capture("detect").observed(this_boot()));
        }
        for request in &requests {
            let answer = handle_request(request.clone(), &tx, &stop, &gate);
            let refusal: ErrorResponse = serde_json::from_str(&answer.body).expect("refusal");
            assert_eq!(refusal.id.as_ref(), Some(&request.id));
            assert_eq!(
                refusal.error.code,
                crate::error::ApiErrorCode::ServerUnavailable
            );
            assert_eq!(refusal.error.stage, crate::error::FailureStage::Refused);
        }

        gate.open(Arc::new(Ready));
        assert!(matches!(
            rx.try_recv(),
            Err(mpsc::error::TryRecvError::Empty)
        ));
        for request in requests {
            assert!(matches!(
                route_request(request, &stop, &this_boot(), &gate, &|| None),
                Route::App(_)
            ));
        }
    }

    #[test]
    fn replacement_rejects_observed_operation_before_dispatch() {
        let wire = serde_json::to_string(&Request::server_summary().observed(this_boot()))
            .expect("serialize guarded summary");
        let mut request: Request = serde_json::from_str(&wire).expect("decode guarded summary");
        let replacement = shepr_protocol::BootId::from_process_clock(
            this_boot().process_id().wrapping_add(1),
            Ok(Duration::ZERO),
        );
        let stop = running();
        let gate = open_gate();
        let route = |request| route_request(request, &stop, &replacement, &gate, &|| None);
        assert!(matches!(route(request.clone()), Route::Immediate(_)));
        let Method::Observed(params) = &mut request.method else {
            panic!("expected observed request");
        };
        params.boot_id = replacement.clone();
        if params.build_id.is_this_build() {
            assert!(matches!(route(request.clone()), Route::App(_)));
        }
        let Method::Observed(params) = &mut request.method else {
            panic!("expected observed request");
        };
        params.build_id = shepr_protocol::BuildIdentity::Unidentifiable;
        assert!(matches!(route(request), Route::Immediate(_)));
    }

    #[test]
    fn ping_request_returns_pong() {
        let (tx, _rx) = mpsc::channel(1);
        let response = handle_request(
            Request {
                id: "req_1".into(),
                method: Method::Ping(crate::schema::PingParams::default()),
            },
            &tx,
            &running(),
            &ClientGate::default(),
        );

        let parsed: SuccessResponse =
            serde_json::from_str(&response.body).expect("test precondition");
        assert_eq!(parsed.id, "req_1");
        assert!(matches!(
            parsed.result,
            ResponseResult::Pong {
                stopping: false,
                ..
            }
        ));
    }

    #[test]
    fn ping_still_answers_after_a_stop_and_says_so() {
        // A stopping server keeps its socket until the final save is on disk;
        // the pong is how a launcher tells it apart from one it can attach to.
        let (tx, _rx) = mpsc::channel(1);
        let stop = running();
        stop.request(crate::StopReason::EventLoopExit);
        let response = handle_request(
            Request {
                id: "req_1".into(),
                method: Method::Ping(crate::schema::PingParams::default()),
            },
            &tx,
            &stop,
            &ClientGate::default(),
        );

        let parsed: SuccessResponse =
            serde_json::from_str(&response.body).expect("test precondition");
        assert!(matches!(
            parsed.result,
            ResponseResult::Pong { stopping: true, .. }
        ));
    }

    #[test]
    fn server_stop_control_bypasses_app_channel() {
        let (tx, mut rx) = mpsc::channel(1);
        let stop = running();
        stop.complete_final_save(Some("data directory is read-only".to_owned()));
        let response = handle_request(
            Request {
                id: "priority_stop".into(),
                method: Method::ServerStop(crate::schema::ServerStopParams::default()),
            },
            &tx,
            &stop,
            &ClientGate::default(),
        );

        let response: serde_json::Value =
            serde_json::from_str(&response.body).expect("test precondition");
        assert_eq!(response["id"], "priority_stop");
        assert_eq!(response["result"]["type"], "server_stop_completed");
        assert_eq!(
            response["result"]["final_save_error"],
            "data directory is read-only"
        );
        assert!(stop.is_requested());

        let rejected = handle_request(
            detect_capture("after_stop"),
            &tx,
            &stop,
            &ClientGate::default(),
        );
        let rejected: serde_json::Value =
            serde_json::from_str(&rejected.body).expect("test precondition");
        assert_eq!(rejected["error"]["code"], "server_unavailable");
        assert!(rx.try_recv().is_err());
    }

    #[test]
    fn ping_reports_the_boot_id_a_conditional_stop_must_match() {
        let (tx, _rx) = mpsc::channel(1);
        let ping = handle_request(
            Request {
                id: "ping".into(),
                method: Method::Ping(crate::schema::PingParams::default()),
            },
            &tx,
            &running(),
            &ClientGate::default(),
        );
        let ping: SuccessResponse = serde_json::from_str(&ping.body).expect("test precondition");
        let ResponseResult::Pong { boot_id, .. } = ping.result else {
            panic!("ping did not answer with a pong");
        };
        assert_eq!(boot_id, this_boot(), "ping reports the boot it was given");
        let stop_with = |expected_boot_id: Option<shepr_protocol::BootId>,
                         stop: &crate::ServerStopSignal| {
            stop.complete_final_save(None);
            let method = match expected_boot_id {
                Some(expected_boot_id) => {
                    Method::ServerStopIfBoot(crate::schema::ServerStopIfBootParams {
                        expected_boot_id,
                    })
                }
                None => Method::ServerStop(crate::schema::ServerStopParams::default()),
            };
            let response = handle_request(
                Request {
                    id: "stop".into(),
                    method,
                },
                &tx,
                stop,
                &ClientGate::default(),
            );
            serde_json::from_str::<serde_json::Value>(&response.body).expect("test precondition")
        };

        let other_boot = running();
        let refused = stop_with(
            Some(shepr_protocol::BootId::from_process_clock(
                boot_id.process_id().wrapping_add(1),
                Ok(Duration::ZERO),
            )),
            &other_boot,
        );
        assert_eq!(refused["error"]["code"], "server_boot_mismatch");
        assert!(!other_boot.is_requested());

        let this_boot = running();
        let stopped = stop_with(Some(boot_id), &this_boot);
        assert_eq!(stopped["result"]["type"], "server_stop_completed");
        assert!(this_boot.is_requested());
    }

    #[test]
    fn a_full_api_request_queue_refuses_without_waiting_or_dropping_queued_work() {
        let (tx, mut rx) = mpsc::channel(1);
        let (respond_to, _response_rx) = std::sync::mpsc::channel();
        assert!(
            tx.try_send(ApiRequestMessage {
                probe: None,
                request: AppRequest {
                    id: "already-queued".into(),
                    method: AppMethod::DetectCapture(crate::schema::PaneTarget {
                        pane_id: "w1:p1".into(),
                    }),
                },
                respond_to,
            })
            .is_ok()
        );

        let response = dispatch_to_app(
            AppRequest {
                id: "overflow".into(),
                method: AppMethod::DetectCapture(crate::schema::PaneTarget {
                    pane_id: "w1:p2".into(),
                }),
            },
            &tx,
            None,
        );
        let response: serde_json::Value =
            serde_json::from_str(&response.response.body).expect("test precondition");

        assert_eq!(response["id"], "overflow");
        assert_eq!(response["error"]["stage"], "refused");
        assert_eq!(response["error"]["code"], "endpoint_busy");
        assert_eq!(
            response["error"]["message"],
            "server is busy handling API requests; retry later"
        );
        assert_eq!(
            rx.try_recv()
                .expect("the queued request remains available")
                .request
                .id,
            "already-queued"
        );
    }

    #[test]
    fn closed_queue_and_lost_reply_have_different_stages() {
        use crate::error::{ApiErrorCode, FailureStage};
        for admitted in [false, true] {
            let (tx, mut rx) = mpsc::channel::<ApiRequestMessage>(1);
            let worker = if admitted {
                Some(std::thread::spawn(move || drop(rx.blocking_recv())))
            } else {
                drop(rx);
                None
            };
            let request = AppRequest {
                id: "test".into(),
                method: AppMethod::DriveRead(crate::schema::PaneTarget {
                    pane_id: "w1:p1".into(),
                }),
            };
            let (result, _) = dispatch_to_app_result(request, &tx, None, Duration::from_secs(5));
            if let Some(worker) = worker {
                worker.join().expect("app");
            }
            let error = result.expect_err("no answer").into_body();
            assert_eq!(error.code, ApiErrorCode::ServerUnavailable);
            let expected = if admitted {
                FailureStage::Unconfirmed
            } else {
                FailureStage::Refused
            };
            assert_eq!(error.stage, expected);
        }
    }

    #[test]
    fn timed_out_work_finishes_on_reply_or_last_sender_drop() {
        for reply in [true, false] {
            let (tx, mut rx) = mpsc::channel(1);
            let request = AppRequest {
                id: "late".into(),
                method: AppMethod::DetectCapture(crate::schema::PaneTarget {
                    pane_id: "w1:p1".into(),
                }),
            };
            let (result, late) = dispatch_to_app_result(request, &tx, None, Duration::ZERO);
            assert!(result.is_err());
            let late = late.expect("still admitted");
            let msg = rx.try_recv().expect("queued");
            let retained = msg.respond_to.clone();
            drop(msg);
            assert!(matches!(
                late.try_recv(),
                Err(std::sync::mpsc::TryRecvError::Empty)
            ));
            if reply {
                retained
                    .send(Ok(ResponseResult::Ok {}))
                    .expect("late answer");
                assert!(matches!(late.try_recv(), Ok(Ok(ResponseResult::Ok {}))));
            } else {
                drop(retained);
                assert!(matches!(
                    late.try_recv(),
                    Err(std::sync::mpsc::TryRecvError::Disconnected)
                ));
            }
        }
    }

    #[test]
    fn request_dispatches_to_app_channel() {
        let (tx, mut rx) = mpsc::channel(1);
        let thread = std::thread::spawn(move || {
            handle_request(detect_capture("req_2"), &tx, &running(), &open_gate())
        });

        let msg = rx.blocking_recv().expect("test precondition");
        assert_eq!(msg.request.id, "req_2");
        assert_eq!(
            msg.request.method,
            AppMethod::DetectCapture(crate::schema::PaneTarget {
                pane_id: "w1:p1".into(),
            })
        );
        msg.respond_to
            .send(Ok(ResponseResult::Ok {}))
            .expect("test precondition");

        let response = thread.join().expect("test precondition");
        let parsed: SuccessResponse =
            serde_json::from_str(&response.body).expect("test precondition");
        assert_eq!(parsed.id, "req_2");
    }

    #[test]
    fn request_logs_exclude_private_ids_even_on_parse_failure_and_stop() {
        use tracing::span::{Attributes, Id, Record};

        struct Capture(Arc<std::sync::Mutex<String>>);

        impl tracing::Subscriber for Capture {
            fn enabled(&self, _: &tracing::Metadata<'_>) -> bool {
                true
            }

            fn new_span(&self, _: &Attributes<'_>) -> Id {
                Id::from_u64(1)
            }

            fn record(&self, _: &Id, _: &Record<'_>) {}
            fn record_follows_from(&self, _: &Id, _: &Id) {}
            fn enter(&self, _: &Id) {}
            fn exit(&self, _: &Id) {}

            fn event(&self, event: &tracing::Event<'_>) {
                let mut log = self.0.lock().expect("capture");
                event.record(
                    &mut |field: &tracing::field::Field, value: &dyn std::fmt::Debug| {
                        log.push_str(&format!(" {}={value:?}", field.name()));
                    },
                );
            }
        }

        let log = Arc::default();
        let _capture = tracing::subscriber::set_default(Capture(Arc::clone(&log)));
        let (tx, rx) = mpsc::channel(1);
        drop(rx);
        let id = "private-marker".repeat(1024);
        assert_eq!(
            request_label(&"x".repeat(MAX_INITIAL_REQUEST_BYTES)),
            "other"
        );
        for known in [
            crate::schema::RequestId::OperatorStop,
            crate::schema::RequestId::StartupRestart,
        ] {
            assert_eq!(request_label(known.as_str()), known.as_str());
        }
        for method in ["unknown", "ping", "detect.capture", "server.stop"] {
            let stop = running();
            stop.complete_final_save(None);
            let (mut client, server) = LocalStream::pair().expect("pair");
            let params = if method == "detect.capture" {
                serde_json::json!({"pane_id":"w1:p1"})
            } else {
                serde_json::json!({})
            };
            let line = serde_json::json!({"id":id,"method":method,"params":params});
            writeln!(client, "{line}").expect("request");
            serve_connection_with_stop(server, &tx, &app_admission(Arc::default()), &stop)
                .expect("serve");
            let answer: serde_json::Value =
                serde_json::from_str(&read_line(&mut client)).expect("answer");
            assert_eq!(answer["id"], id);
        }
        let log = log.lock().expect("capture");
        for expected in [
            "invalid API request",
            "server stop accepted",
            "api request completed",
            "worker=",
            "other",
        ] {
            assert!(log.contains(expected), "missing {expected}");
        }
        assert!(!log.contains("private-marker"));
    }

    #[test]
    fn invalid_requests_preserve_only_unambiguous_string_ids() {
        let cases = [
            (
                r#"{"id":"mine","method":"pane.report_agent","params":{"pane_id":"w1:p1","status":"working","source":"x"}}"#,
                Some("mine"),
            ),
            (
                r#"{"id":"escaped\"id","method":"unknown"}"#,
                Some("escaped\"id"),
            ),
            (r#"{"method":"unknown","params":{"id":"nested"}}"#, None),
            (r#"{"id":123,"method":"unknown"}"#, None),
            (
                r#"{"id":"first","id":"second","method":"ping","params":{}}"#,
                None,
            ),
            (
                concat!(
                    r#"{"id":"bad-boot","method":"server.stop_if_boot","params":{"#,
                    r#""expected_boot_id":"old-boot"}}"#
                ),
                Some("bad-boot"),
            ),
            (r#"{"id":"truncated","method":"ping""#, None),
            (
                r#"{"id":"bad","method":"drive.start","params":{"agent":"private"}}"#,
                Some("bad"),
            ),
            (r#"["not-an-object"]"#, None),
            (r#"{"id":"","method":"unknown"}"#, Some("")),
        ];
        for (request, expected_id) in cases {
            let (api_tx, mut api_rx) = mpsc::channel(1);
            let (mut client, server) = local_stream_pair("invalid-request-id");
            writeln!(client, "{request}").expect("test precondition");
            serve_connection(server, &api_tx, &app_admission(Arc::default()))
                .expect("test precondition");

            let mut response = String::new();
            BufReader::new(client)
                .read_to_string(&mut response)
                .expect("test precondition");
            let response: ErrorResponse =
                serde_json::from_str(&response).expect("test precondition");
            assert_eq!(response.id.as_deref(), expected_id, "{request}");
            assert_eq!(
                response.error.code,
                crate::error::ApiErrorCode::InvalidRequest
            );
            assert!(response.error.message.starts_with("invalid request: "));
            assert!(!response.error.message.contains("private"));
            assert_eq!(response.error.stage, crate::error::FailureStage::Refused);
            assert!(
                api_rx.try_recv().is_err(),
                "invalid requests must not dispatch"
            );
        }
    }
}
