//! Mobile client. Only the authenticated, same-origin socket carries private data.
mod audio;
mod deploy;
mod fleet;
mod limits;
mod master;
mod usage;

use anyhow::{Context, Result, bail};
use axum::extract::ws::{Message, WebSocket};
use axum::{
    Router,
    extract::{State, WebSocketUpgrade},
    http::{HeaderMap, StatusCode, header},
    response::{IntoResponse, Response},
    routing::get,
};
use deploy::Declaration;
use serde_json::{Value, json};
use shepr_config::ValidatedClientConfig;
use std::sync::Arc;
use tokio::sync::mpsc;

fn parse_command(mut args: impl Iterator<Item = std::ffi::OsString>) -> Result<&'static str> {
    let first = args.next();
    match (
        first.as_deref().and_then(std::ffi::OsStr::to_str),
        args.next(),
    ) {
        (Some(command), None) => ["serve", "deploy", "--version"]
            .into_iter()
            .find(|name| *name == command),
        _ => None,
    }
    .context("usage: shepr-web serve | deploy | --version")
}

#[tokio::main(flavor = "current_thread")]
async fn main() -> Result<()> {
    let command = parse_command(std::env::args_os().skip(1))?;
    if command == "--version" {
        use std::io::Write as _;
        writeln!(
            std::io::stdout(),
            "shepr-web {}",
            shepr_protocol::build_version()
        )?;
        return Ok(());
    }
    let path = shepr_core::pathutil::home_dir()?.join(".config/shepr-web/deploy.toml");
    let Some(d) = Declaration::read(&path).with_context(|| path.display().to_string())? else {
        if command == "deploy" {
            return Ok(());
        }
        bail!("missing {}", path.display());
    };
    if command == "deploy" {
        return d.deploy().await;
    }
    let paths = shepr_paths::AppPaths::resolve_with_config()?;
    let config = shepr_config::load_client_validated(&paths).map_err(|e| {
        anyhow::anyhow!(
            "{}",
            e.iter()
                .map(ToString::to_string)
                .collect::<Vec<_>>()
                .join("\n")
        )
    })?;
    let listener = tokio::net::TcpListener::bind(d.listen)
        .await
        .with_context(|| format!("bind shepr-web at {}", d.listen))?;
    let state = Arc::new(App {
        d,
        models: Arc::default(),
        config: Arc::new(config),
    });
    let app = Router::new()
        .route("/health", get(|| async { shepr_protocol::BUILD_ID }))
        .route("/ws", get(upgrade))
        .fallback(get(asset))
        .with_state(state);
    axum::serve(listener, app).await?;
    Ok(())
}
struct App {
    d: Declaration,
    models: Arc<audio::Models>,
    config: Arc<ValidatedClientConfig>,
}

fn matches_build(uri: &axum::http::Uri) -> bool {
    uri.query()
        .is_some_and(|page| shepr_protocol::builds_match(shepr_protocol::BUILD_ID, page))
}

async fn asset(State(app): State<Arc<App>>, headers: HeaderMap, uri: axum::http::Uri) -> Response {
    if !app.d.accepts_asset(&headers) {
        return StatusCode::FORBIDDEN.into_response();
    }
    if (uri.path().ends_with(".js") || uri.path().ends_with(".css")) && !matches_build(&uri) {
        return StatusCode::CONFLICT.into_response();
    }
    let (mime, body) = match uri.path() {
        "/" => ("text/html", include_str!("assets/index.html")),
        "/app.webmanifest" => (
            "application/manifest+json",
            include_str!("assets/app.webmanifest"),
        ),
        "/icon.svg" => ("image/svg+xml", include_str!("assets/icon.svg")),
        "/style.css" => ("text/css", include_str!("assets/style.css")),
        "/fleet.js" => ("text/javascript", include_str!("assets/fleet.js")),
        "/fleet.css" => ("text/css", include_str!("assets/fleet.css")),
        "/audio.js" => ("text/javascript", include_str!("assets/audio.js")),
        "/pcm.js" => ("text/javascript", include_str!("assets/pcm.js")),
        "/chat.js" => ("text/javascript", include_str!("assets/chat.js")),
        "/app.js" => ("text/javascript", include_str!("assets/app.js")),
        _ => return StatusCode::NOT_FOUND.into_response(),
    };
    (
        [
            (header::CONTENT_TYPE, mime),
            (header::CACHE_CONTROL, "no-store"),
            (
                header::CONTENT_SECURITY_POLICY,
                "default-src 'self'; frame-ancestors 'none'; object-src 'none'; base-uri 'none'",
            ),
            (header::X_CONTENT_TYPE_OPTIONS, "nosniff"),
        ],
        body.replace("__BUILD__", shepr_protocol::BUILD_ID)
            .replace("__MASTER_HOST__", shepr_api::schema::master::HOST)
            .replace(
                "__PCM_SETTINGS__",
                &json!({
                    "rate": shepr_voice::SAMPLE_RATE,
                    "budget": shepr_voice::MAX_SAMPLES,
                    "packet": limits::PCM_SAMPLES,
                })
                .to_string(),
            )
            .replace("__INPUT_LIMIT__", &limits::PANE_INPUTS.to_string())
            .replace(
                "__NAMED_KEYS__",
                &json!(
                    fleet::NAMED_KEYS
                        .iter()
                        .map(|(name, _)| name)
                        .collect::<Vec<_>>()
                )
                .to_string(),
            ),
    )
        .into_response()
}
async fn upgrade(
    State(app): State<Arc<App>>,
    headers: HeaderMap,
    uri: axum::http::Uri,
    ws: WebSocketUpgrade,
) -> Response {
    if !app.d.accepts_upgrade(&headers) {
        return StatusCode::FORBIDDEN.into_response();
    }
    if !matches_build(&uri) {
        return ws.on_upgrade(|mut socket| async move {
            let close = Message::Close(Some(axum::extract::ws::CloseFrame {
                code: 4001,
                reason: "Reload shepr".into(),
            }));
            // Finish the close handshake even if the page already sent a poll.
            let _closed = tokio::time::timeout(limits::WRITE, async {
                socket.send(close).await?;
                while let Some(frame) = socket.recv().await {
                    if matches!(frame?, Message::Close(_)) {
                        break;
                    }
                }
                Ok::<_, axum::Error>(())
            })
            .await;
        });
    }
    ws.max_message_size(limits::MESSAGE)
        .max_frame_size(limits::MESSAGE)
        .on_upgrade(move |socket| connection(socket, app))
}

async fn connection(mut socket: WebSocket, app: Arc<App>) {
    use tokio::time::{Instant, sleep_until, timeout};
    let (tx, mut output) = mpsc::channel::<Value>(limits::OUTBOX);
    let (commands, mut inputs) = mpsc::channel::<Value>(limits::MASTER_REQUESTS);
    let api = shepr_api::client::ApiClient::local(app.config.paths());
    let replies = tx.clone();
    let (readings, accounts) = tokio::sync::watch::channel(Vec::new());
    let mut follow = master::Follow::default();
    let ticket = Arc::clone(&follow.ticket);
    let mut master = tokio::spawn(async move {
        let api = Arc::new(api);
        while let Some(input) = inputs.recv().await {
            if replies.is_closed() {
                break;
            }
            let instance = Arc::clone(&api);
            let snapshot = if matches!(input["op"].as_str(), Some("say" | "session"))
                && accounts.has_changed().is_ok()
            {
                accounts.borrow().clone()
            } else {
                Vec::new()
            };
            let Ok((result, next)) = tokio::task::spawn_blocking(move || {
                let reply = master::handle(&mut follow, &instance, input, snapshot);
                (reply, follow)
            })
            .await
            else {
                break;
            };
            follow = next;
            if replies.send(result).await.is_err() {
                break;
            }
        }
    });
    let (actions, requests) = mpsc::channel(limits::FLEET_REQUESTS);
    let mut fleet = tokio::spawn(fleet::run(
        requests,
        tx.clone(),
        Arc::clone(&app.config),
        readings,
        ticket,
    ));
    let mut browser = Browser {
        commands,
        actions,
        tx,
        recording: None,
        interrupted: None,
        models: Arc::clone(&app.models),
    };
    let mut deadline = Instant::now() + limits::IDLE;
    loop {
        tokio::select! {
            _ = sleep_until(deadline) => break,
            // The page locks its editor until a request settles. A worker
            // that failed has one it will never answer, so end the socket:
            // the page then reports that delivery as unknown and reconnects.
            _ = &mut master => break,
            // Reconnect with a fresh observer even when its outbox is full.
            result = &mut fleet => {
                let reason = match result {
                    Ok(Err(_)) => "Fleet unavailable",
                    _ => "Fleet observer stopped",
                };
                let close = Message::Close(Some(axum::extract::ws::CloseFrame {
                    code: 1011,
                    reason: reason.into(),
                }));
                let _closed = timeout(limits::WRITE, socket.send(close)).await;
                break;
            }
            Some(value) = output.recv() => {
                let frame = Message::Text(value.to_string().into());
                if !matches!(timeout(limits::WRITE, socket.send(frame)).await, Ok(Ok(()))) {
                    break;
                }
            }
            incoming = socket.recv() => {
                let Some(Ok(frame)) = incoming else { break };
                if browser.receive(frame).is_err() { break; }
                deadline = Instant::now() + limits::IDLE;
            }
        }
    }
}

struct Browser {
    commands: mpsc::Sender<Value>,
    actions: mpsc::Sender<Value>,
    tx: mpsc::Sender<Value>,
    recording: Option<audio::Recording>,
    interrupted: Option<u32>,
    models: Arc<audio::Models>,
}

impl Browser {
    fn interrupt_audio(&mut self, error: audio::Failure) -> Result<()> {
        let id = self.recording.take().context("no recording")?.id();
        self.interrupted = Some(id);
        self.tx.try_send(error.message(id))?;
        Ok(())
    }

    // Nothing waits on a full queue. An interrupted audio stream must
    // never produce a final transcript or block an unrelated client.
    fn receive(&mut self, frame: Message) -> Result<()> {
        let raw = match frame {
            Message::Text(raw) => raw,
            Message::Binary(data) => {
                if self.interrupted.is_some() {
                    return Ok(());
                }
                let recording = self.recording.as_mut().context("no recording")?;
                if let Err(error) = recording.push(&data) {
                    self.interrupt_audio(error)?;
                }
                return Ok(());
            }
            Message::Ping(_) | Message::Pong(_) => return Ok(()),
            Message::Close(_) => bail!("closed"),
        };
        let mut msg: Value = serde_json::from_str(&raw)?;
        match msg["type"].as_str() {
            Some("master") => {
                msg.as_object_mut()
                    .context("expected command")?
                    .remove("type");
                if let Err(error) = self.commands.try_send(msg) {
                    let mpsc::error::TrySendError::Full(request) = error else {
                        bail!("Master stopped");
                    };
                    self.tx.try_send(json!({
                        "type":"busy","serial":request["serial"],"op":request["op"]
                    }))?;
                }
            }
            Some("fleet") => {
                let reserve = match msg["op"].as_str() {
                    Some("names") => limits::FLEET_REQUESTS - 2,
                    Some("input") => limits::CONTROL_RESERVE,
                    _ => 0,
                };
                if self.actions.is_closed() {
                    bail!("Fleet observer stopped");
                }
                if self.actions.capacity() > reserve {
                    self.actions.try_send(msg)?;
                } else {
                    let view = &msg["view"];
                    let reply = match msg["op"].as_str() {
                        Some("names") => fleet::miss(&msg),
                        Some("input") => json!({
                            "type":"fleet","op":"input","view":view,"id":msg["id"],
                            "error":"Input queue full. Input not sent."
                        }),
                        _ => {
                            json!({"type":"fleet","op":"error","view":view,"error":"Fleet unavailable."})
                        }
                    };
                    self.tx.try_send(reply)?;
                }
            }
            Some("record" | "stop" | "cancel") => {
                let id = u32::try_from(msg["id"].as_u64().context("missing recording id")?)?;
                if msg["type"] == "record" {
                    self.interrupted = None;
                    self.recording = None;
                    match audio::Recording::start(
                        id,
                        msg["language"] == "en",
                        Arc::clone(&self.models),
                        self.tx.clone(),
                    ) {
                        Ok(recording) => self.recording = Some(recording),
                        Err(error) => {
                            self.interrupted = Some(id);
                            self.tx.try_send(error.message(id))?;
                        }
                    }
                } else if self.interrupted == Some(id) {
                    return Ok(());
                } else if msg["type"] == "stop" {
                    let count = msg["count"]
                        .as_u64()
                        .and_then(|n| u32::try_from(n).ok())
                        .context("invalid packet count")?;
                    let recording = self.recording.as_mut().context("no recording")?;
                    if let Err(error) = recording.stop(id, count) {
                        self.interrupt_audio(error)?;
                    }
                } else if self.recording.as_ref().is_some_and(|r| r.matches(id)) {
                    self.recording = None;
                }
            }
            Some("ping") => self.tx.try_send(json!({"type":"pong"}))?,
            _ => bail!("unknown message"),
        }
        Ok(())
    }
}

#[cfg(test)]
mod admission {
    use super::*;

    #[test]
    fn command_requires_one_known_argument() {
        use std::ffi::OsString;
        use std::os::unix::ffi::OsStringExt;

        for name in ["serve", "deploy", "--version"] {
            assert_eq!(
                parse_command([OsString::from(name)].into_iter()).expect("command"),
                name
            );
        }
        for args in [
            vec![],
            vec![OsString::from_vec(vec![0xff])],
            vec!["serve".into(), "deploy".into()],
            vec!["unknown".into()],
        ] {
            let error = parse_command(args.into_iter()).expect_err("usage");
            assert!(error.to_string().starts_with("usage:"));
        }
    }

    #[test]
    fn busy_requests_leave_room_for_release() -> Result<()> {
        let (actions, _requests) = mpsc::channel(limits::FLEET_REQUESTS);
        let (commands, _inputs) = mpsc::channel(limits::MASTER_REQUESTS);
        let (tx, mut replies) = mpsc::channel(4);
        let mut browser = Browser {
            actions,
            commands,
            tx,
            recording: None,
            interrupted: None,
            models: Arc::default(),
        };
        let mut submit = |msg: Value| browser.receive(Message::Text(msg.to_string().into()));
        for _ in 0..2 {
            submit(json!({"type":"master","op":"poll","serial":7}))?;
        }
        assert_eq!(replies.try_recv()?["serial"], 7);
        for _ in 0..3 {
            submit(json!({"type":"fleet","op":"names","view":4,"id":5}))?;
        }
        let miss = replies.try_recv()?;
        assert_eq!(miss["op"], "pane-names");
        assert!(miss["text"].is_null());
        for _ in 0..=limits::PANE_INPUTS {
            submit(json!({"type":"fleet","op":"input","view":4,"id":6}))?;
        }
        assert_eq!(replies.try_recv()?["id"], 6);
        submit(json!({"type":"fleet","op":"take","on":false,"view":4}))?;
        assert!(replies.try_recv().is_err());
        assert_eq!(browser.actions.capacity(), limits::CONTROL_RESERVE - 1);
        Ok(())
    }
}
