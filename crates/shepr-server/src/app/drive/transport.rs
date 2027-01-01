//! One worker per offer. Before handoff there is no submission to annotate,
//! so handshake failures only retire the offer and leave a diagnostic.
use std::process::Stdio;

use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::UnixStream;
use tokio::time::timeout;

use super::record::Offer;
use super::*;
use crate::limits::DRIVE_IO;

pub(super) fn open(agent: Agent, session: &str, id: String, pane: String) -> Offer {
    let (tx, rx) = oneshot::channel::<String>();
    let ready = Arc::new(AtomicBool::new(agent == Agent::Codex));
    let transport = Arc::new(OnceLock::new());
    let slot = Arc::clone(&transport);
    let listening = Arc::clone(&ready);
    let target = if agent == Agent::Codex {
        session.to_owned()
    } else {
        format!("{}{id}", shepr_integration::DRIVE_ADDRESS)
    };
    tokio::spawn(async move {
        let (stage, result) = if agent == Agent::Codex {
            let Ok(message) = rx.await else { return };
            ("queue", queue_codex(&target, &message).await)
        } else {
            let mut stream = match connect(target).await {
                Ok(stream) => stream,
                Err(result) => {
                    shepr_platform::structured_log!(WARN, event = agent.drive_transport, outcome = Error, %pane, stage = "handshake", error = ?result, "drive transport");
                    return;
                }
            };
            listening.store(true, Ordering::Release);
            let Some(result) = deliver(&mut stream, rx).await else {
                return;
            };
            ("feedback", result)
        };
        slot.get_or_init(|| result);
        if matches!(
            result,
            DriveTransport::Written | DriveTransport::QueueSucceeded | DriveTransport::HookClosed
        ) {
            tracing::debug!(%pane, stage, ?result, "drive transport");
        } else {
            shepr_platform::structured_log!(WARN, event = agent.drive_transport, outcome = Error, %pane, stage, error = ?result, "drive transport");
        }
    });
    Offer {
        id,
        ready,
        tx,
        transport,
    }
}

// Queue insertion can succeed before the TUI picks it up, even if it
// exits. Never resume a thread, infer acceptance from exit or retry.
async fn queue_codex(thread: &str, message: &str) -> DriveTransport {
    let mut command = shepr_platform::child_command("codex", std::path::Path::new("/"));
    command.args(["queue", "--thread", thread, "--message", message]);
    run_queue(command).await
}

async fn run_queue(command: std::process::Command) -> DriveTransport {
    // Even stderr can echo the message. Keep only the stage and exit code.
    let mut child = match tokio::process::Command::from(command)
        .kill_on_drop(true)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
    {
        Ok(child) => child,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            return DriveTransport::SpawnMissing;
        }
        Err(_) => return DriveTransport::SpawnFailed,
    };
    match timeout(DRIVE_IO, child.wait()).await {
        Err(_) => DriveTransport::QueueTimeout,
        Ok(Err(_)) => DriveTransport::WaitFailed,
        Ok(Ok(status)) if status.success() => DriveTransport::QueueSucceeded,
        Ok(Ok(status)) => DriveTransport::QueueExit {
            code: status.code(),
        },
    }
}

#[derive(Debug)]
enum HandshakeFailure {
    ConnectTimeout,
    Connect,
    Credentials,
    WrongUid,
    ReadTimeout,
    Read,
    Closed,
    UnexpectedByte,
}

// The hook binds before reporting and accepts only after drive.observe
// has been acknowledged. Connect once and check the peer before reading.
async fn connect(address: String) -> Result<UnixStream, HandshakeFailure> {
    use HandshakeFailure as Failure;
    let mut stream = timeout(DRIVE_IO, UnixStream::connect(address))
        .await
        .map_err(|_| Failure::ConnectTimeout)?
        .map_err(|_| Failure::Connect)?;
    let cred = stream.peer_cred().map_err(|_| Failure::Credentials)?;
    if cred.uid() != shepr_platform::effective_uid() {
        return Err(Failure::WrongUid);
    }
    match timeout(DRIVE_IO, stream.read_u8()).await {
        Err(_) => Err(Failure::ReadTimeout),
        Ok(Err(e)) if e.kind() == std::io::ErrorKind::UnexpectedEof => Err(Failure::Closed),
        Ok(Err(_)) => Err(Failure::Read),
        Ok(Ok(b'R')) => Ok(stream),
        Ok(Ok(_)) => Err(Failure::UnexpectedByte),
    }
}

async fn deliver(stream: &mut UnixStream, rx: oneshot::Receiver<String>) -> Option<DriveTransport> {
    // EOF can race a successful handoff. Publish the outcome in the same
    // slot even if the worker never took the message out of the channel.
    let text = tokio::select! {
        biased;
        result = stream.read_u8() => return Some(match result {
            Err(e) if e.kind() == std::io::ErrorKind::UnexpectedEof => DriveTransport::HookClosed,
            _ => DriveTransport::HookReadFailed,
        }),
        result = rx => result.ok()?,
    };
    let mut line = serde_json::Value::String(text).to_string();
    line.push('\n');
    Some(
        match timeout(DRIVE_IO, stream.write_all(line.as_bytes())).await {
            Err(_) => DriveTransport::WriteTimeout,
            Ok(Err(_)) => DriveTransport::WriteFailed,
            Ok(Ok(())) => DriveTransport::Written,
        },
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use shepr_test_support::{ScratchDir, fixture};

    #[tokio::test]
    async fn queue_distinguishes_missing_program_from_nonzero_exit() {
        let dir = ScratchDir::new("missing-queue");
        let missing = shepr_platform::child_command(dir.path().join("missing"), dir.path());
        assert_eq!(run_queue(missing).await, DriveTransport::SpawnMissing);
        let failure = fixture::command(&[fixture::Step::Exit(7)]);
        assert_eq!(
            run_queue(failure).await,
            DriveTransport::QueueExit { code: Some(7) }
        );
    }

    #[tokio::test]
    async fn early_eof_can_win_even_after_handoff() {
        let (mut stream, hook) = UnixStream::pair().expect("pair");
        let (tx, rx) = oneshot::channel::<String>();
        tx.send("message".into()).expect("handoff");
        drop(hook);
        stream.readable().await.expect("EOF ready");
        assert_eq!(
            deliver(&mut stream, rx).await,
            Some(DriveTransport::HookClosed)
        );
    }
}
