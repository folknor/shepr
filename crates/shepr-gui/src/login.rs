//! OpenSSH invokes this executable once per question. Its stdout belongs
//! solely to ssh. Secrets never enter the display cache, argv or a pane.
use crate::{Desktop, session::Display};
use gpui::{Context, Div, div, prelude::*, px, rgb};
use shepr_client::{ClientEndpointId, MachineAction, WindowAction};
use shepr_launch::restart::RestartDecision;
use std::io::{self, Read as _, Write as _};
use std::sync::{Arc, Mutex};
use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};
use tokio::sync::{oneshot, watch};

use crate::limits::{SSH_PROMPT_BYTES as MESSAGE, SSH_PROMPT_TRANSFER as TRANSFER};

fn check_size(size: usize) -> io::Result<()> {
    if size > MESSAGE {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            format!("SSH message exceeds {MESSAGE} bytes"),
        ));
    }
    Ok(())
}

pub(super) fn helper() -> Option<io::Result<()>> {
    use shepr_core::env::{EnvVar, read_os};
    let path = read_os(EnvVar::SheprAskpass).ok()??;
    Some((|| {
        let mut link = std::os::unix::net::UnixStream::connect(path)?;
        let prompt = std::env::args_os()
            .nth(1)
            .ok_or(io::ErrorKind::InvalidInput)?;
        check_size(prompt.as_encoded_bytes().len())?;
        link.set_write_timeout(Some(TRANSFER))?;
        link.write_all(prompt.as_encoded_bytes())?;
        link.shutdown(std::net::Shutdown::Write)?;
        // Waiting for the first byte includes the operator's think time.
        let mut answer = vec![0_u8];
        link.read_exact(&mut answer)?;
        link.set_read_timeout(Some(TRANSFER))?;
        link.take(MESSAGE as u64 + 1).read_to_end(&mut answer)?;
        check_size(answer.len() - 1)?;
        if !answer.ends_with(b"\n") {
            return Err(io::ErrorKind::Interrupted.into());
        }
        // stdout-handoff-ok: the askpass reply pipe to OpenSSH.
        io::stdout().lock().write_all(&answer)
    })())
}

type Reply<T> = Mutex<Option<oneshot::Sender<T>>>;

enum Kind {
    Waiting(Reply<()>),
    Secret(Reply<Option<String>>),
    Trust(Reply<bool>),
    Restart(Reply<RestartDecision>),
    Error(Reply<()>),
}

fn respond<T>(reply: &Reply<T>, answer: impl FnOnce() -> T) {
    let sender = reply
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .take();
    if let Some(sender) = sender {
        let _result = sender.send(answer());
    }
}

pub(super) struct Dialog {
    title: String,
    message: String,
    kind: Kind,
}

type Updates = watch::Sender<Display>;

fn ask<T>(
    updates: &Updates,
    title: &str,
    message: String,
    kind: fn(Reply<T>) -> Kind,
) -> oneshot::Receiver<T> {
    let (tx, rx) = oneshot::channel();
    updates.send_modify(|d| {
        d.dialog = Some(Arc::new(Dialog {
            title: title.to_owned(),
            message,
            kind: kind(Mutex::new(Some(tx))),
        }));
    });
    rx
}

pub(super) async fn request(
    id: ClientEndpointId,
    action: MachineAction,
    config: &shepr_config::ValidatedClientConfig,
    updates: &Updates,
) -> Option<WindowAction> {
    let ClientEndpointId::Ssh(label) = &id else {
        return None;
    };
    let machine = config.machines().iter().find(|m| m.label == *label)?;
    let approved = match action {
        MachineAction::Restart(_) => {
            // Keep the captured action, including its expected boot, through consent.
            ask(
                updates,
                &format!("Restart shepr on {label}?"),
                shepr_launch::guidance::remote_question(),
                Kind::Restart,
            )
            .await
            .ok()
                == Some(RestartDecision::Restart)
        }
        MachineAction::Retry => {
            let title = format!("SSH login to {label} ({})", machine.ssh.as_str());
            match authenticate(config.paths(), &machine.ssh, &title, updates).await {
                Ok(success) => success,
                Err(error) => {
                    let _answer = ask(updates, &title, format!("{error}\nCheck your credentials and known hosts. A changed key must be resolved outside shepr."), Kind::Error).await;
                    false
                }
            }
        }
        MachineAction::Connect => true,
    };
    updates.send_modify(|d| d.dialog = None);
    approved.then_some(WindowAction::Machine(id, action))
}

struct Socket(std::path::PathBuf);
impl Drop for Socket {
    fn drop(&mut self) {
        if let Err(error) = std::fs::remove_file(&self.0)
            && error.kind() != io::ErrorKind::NotFound
        {
            shepr_platform::structured_log!(
                WARN, event = remote.prompt_socket, outcome = Error, error_kind = ?error.kind(),
                "could not remove the SSH prompt socket"
            );
        }
    }
}

// Only the askpass boundary translates explicit trust to OpenSSH's "yes".
async fn ssh_answer(updates: &Updates, title: &str, prompt: String) -> Option<String> {
    if prompt.contains("(yes/no") {
        ask(updates, title, prompt, Kind::Trust)
            .await
            .ok()?
            .then(|| "yes".to_owned())
    } else {
        ask(updates, title, prompt, Kind::Secret).await.ok()?
    }
}

async fn authenticate(
    paths: &shepr_paths::AppPaths,
    target: &shepr_remote::SshTarget,
    title: &str,
    updates: &Updates,
) -> io::Result<bool> {
    let paths = paths.clone();
    let target = target.clone();
    run_login(title, updates, move || {
        shepr_remote::window_authentication_command(
            &paths,
            &target,
            &shepr_platform::launch_executable()?,
        )
    })
    .await
}

type Prompt = (String, oneshot::Sender<String>);

async fn run_login(
    title: &str,
    updates: &Updates,
    prepare: impl FnOnce() -> io::Result<shepr_remote::SshAuthenticationCommand> + Send + 'static,
) -> io::Result<bool> {
    // Only this future writes Display. Dropping it closes the prompt channel,
    // including while setup is blocked or askpass is waiting for an answer.
    let (questions, mut prompts) = tokio::sync::mpsc::unbounded_channel::<Prompt>();
    let mut owner = tokio::task::spawn_blocking(move || {
        if questions.is_closed() {
            return Ok(false);
        }
        let login = prepare()?;
        if questions.is_closed() {
            return Ok(false);
        }
        tokio::runtime::Builder::new_current_thread()
            .enable_time()
            .enable_io()
            .build()?
            .block_on(serve_login(login, questions))
    });
    loop {
        let cancel = ask(
            updates,
            title,
            "Waiting for SSH. Touch your security key if needed.".into(),
            Kind::Waiting,
        );
        let (prompt, reply) = tokio::select! {
            _ = cancel => return Ok(false),
            result = &mut owner => return result?,
            prompt = prompts.recv() => match prompt {
                Some(prompt) => prompt,
                None => return owner.await?,
            },
        };
        let answer = ssh_answer(updates, title, prompt);
        tokio::select! {
            result = &mut owner => return result?,
            answer = answer => match answer {
                Some(text) => {let _result = reply.send(text);}
                None => return Ok(false),
            },
        }
    }
}

async fn serve_login(
    login: shepr_remote::SshAuthenticationCommand,
    questions: tokio::sync::mpsc::UnboundedSender<Prompt>,
) -> io::Result<bool> {
    let path = login.prompt_socket();
    let listener =
        shepr_platform::ipc::bind_private_local_listener(&path).map_err(io::Error::other)?;
    let _socket = Socket(path);
    listener.set_nonblocking(true)?;
    let listener = tokio::net::UnixListener::from_std(listener)?;
    if questions.is_closed() {
        return Ok(false);
    }
    let mut child = tokio::process::Command::from(login.command)
        .kill_on_drop(true)
        .spawn()?;
    let result = tokio::select! {
        _ = questions.closed() => Ok(false),
        result = child.wait() => {
            return if result?.success() {
                Ok(true)
            } else {
                Err(io::Error::other("SSH login failed."))
            };
        }
        result = forward_questions(listener, &questions) => result,
    };
    // Reap before releasing the managed config and the prompt socket.
    if let Err(error) = child.kill().await {
        shepr_platform::structured_log!(
            WARN, event = remote.login, outcome = Error, error_kind = ?error.kind(),
            "could not terminate the SSH login"
        );
    }
    result
}

async fn read_prompt(
    link: &mut (impl tokio::io::AsyncRead + Unpin),
    prompt: &mut Vec<u8>,
) -> io::Result<()> {
    tokio::time::timeout(TRANSFER, link.take(MESSAGE as u64 + 1).read_to_end(prompt)).await??;
    check_size(prompt.len())
}

async fn forward_questions(
    listener: tokio::net::UnixListener,
    questions: &tokio::sync::mpsc::UnboundedSender<Prompt>,
) -> io::Result<bool> {
    loop {
        let (mut link, _) = listener.accept().await?;
        let mut prompt = Vec::new();
        read_prompt(&mut link, &mut prompt).await?;
        let (reply, answer) = oneshot::channel();
        if questions
            .send((String::from_utf8_lossy(&prompt).into_owned(), reply))
            .is_err()
        {
            return Ok(false);
        }
        let Ok(answer) = answer.await else {
            return Ok(false);
        };
        check_size(answer.len())?;
        tokio::time::timeout(TRANSFER, async {
            link.write_all(answer.as_bytes()).await?;
            link.write_all(b"\n").await
        })
        .await??;
    }
}

impl Dialog {
    fn key(&self, key: &str, held: bool) -> Option<bool> {
        match key {
            "escape" if !held => Some(false),
            "enter" | "return" if matches!(self.kind, Kind::Secret(_)) && !held => Some(true),
            _ => None,
        }
    }

    // One Escape both refuses the login and stops every live dictation. The
    // prompt is what the owner sees, so Escape has to answer it. It closes
    // with this press, so a second one could not reach words still on their
    // way to Master. Log in can be chosen again, sent words cannot return.
    fn key_with(&self, key: &str, held: bool, voice: &mut crate::voice::Dictation) -> Option<bool> {
        let accept = self.key(key, held)?;
        if key == "escape" {
            voice.interrupted();
        }
        Some(accept)
    }

    fn masked(&self, secret: &str) -> String {
        format!("{}|", "*".repeat(secret.chars().count().min(40)))
    }

    fn answer(&self, current: Option<&Arc<Self>>, secret: &mut String, accept: bool) {
        if !current.is_some_and(|d| std::ptr::eq(self, d.as_ref())) {
            return;
        }
        match &self.kind {
            Kind::Secret(reply) => respond(reply, || accept.then_some(std::mem::take(secret))),
            Kind::Trust(reply) => respond(reply, || accept),
            Kind::Restart(reply) => respond(reply, || {
                if accept {
                    RestartDecision::Restart
                } else {
                    RestartDecision::Keep
                }
            }),
            Kind::Waiting(reply) | Kind::Error(reply) => respond(reply, || ()),
        }
    }
}

impl Desktop {
    fn answer(&mut self, dialog: &Arc<Dialog>, accept: bool) {
        dialog.answer(self.display.dialog.as_ref(), &mut self.secret, accept);
    }

    pub(super) fn dialog(&self, dialog: &Arc<Dialog>, cx: &Context<'_, Self>) -> Div {
        let secret = matches!(dialog.kind, Kind::Secret(_));
        let prompt = Arc::clone(dialog);
        let root = div()
            .size_full()
            .bg(rgb(crate::terminal::BACKGROUND))
            .font_family(self.settings.body())
            .text_size(self.settings.ui(16.))
            .text_color(rgb(crate::terminal::FOREGROUND))
            .flex()
            .flex_col()
            .items_center()
            .justify_center()
            .p_4()
            .track_focus(&self.focus)
            .on_key_down(cx.listener(move |this, e: &gpui::KeyDownEvent, _, cx| {
                cx.stop_propagation();
                let k = &e.keystroke;
                if let Some(accept) = prompt.key_with(&k.key, e.is_held, &mut this.voice) {
                    this.answer(&prompt, accept);
                    cx.notify();
                    return;
                }
                match k.key.as_str() {
                    "backspace" if secret => {
                        this.secret.pop();
                    }
                    _ if secret => {
                        let text = if crate::input::paste_shortcut(k, true) {
                            cx.read_clipboard(gpui::ClipboardKind::Standard)
                                .and_then(|i| i.text())
                        } else {
                            k.key_char.clone()
                        };
                        if let Some(text) = text
                            && !text.contains(char::is_control)
                        {
                            if check_size(this.secret.len().saturating_add(text.len())).is_err() {
                                this.answer(&prompt, false);
                            } else {
                                this.secret.push_str(&text);
                            }
                        }
                    }
                    _ => {}
                }
                cx.notify();
            }));
        let mut card = div()
            .id("ssh-dialog")
            .overflow_y_scroll()
            .w_full()
            .max_w(px(680.))
            .max_h_full()
            .p_4()
            .rounded_lg()
            .bg(rgb(0x19212b))
            .flex()
            .flex_col()
            .gap_3()
            .child(
                div()
                    .font_family(self.settings.title())
                    .text_size(self.settings.heading(16.))
                    .child(dialog.title.clone()),
            )
            .child(
                div()
                    .flex_none()
                    .text_size(self.settings.ui(14.))
                    .child(dialog.message.clone()),
            );
        if secret {
            card = card.child(
                div()
                    .p_2()
                    .bg(rgb(0x304353))
                    .child(dialog.masked(&self.secret)),
            );
        }
        let accept = match dialog.kind {
            Kind::Trust(_) => Some("Trust key"),
            Kind::Secret(_) => Some("Submit"),
            Kind::Restart(_) => Some("Restart"),
            Kind::Waiting(_) | Kind::Error(_) => None,
        };
        let mut row = div().flex().gap_3();
        for (label, yes) in [
            (
                Some(if matches!(dialog.kind, Kind::Error(_)) {
                    "Dismiss"
                } else {
                    "Cancel"
                }),
                false,
            ),
            (accept, true),
        ] {
            if let Some(label) = label {
                let dialog = Arc::clone(dialog);
                row = row.child(
                    div()
                        .id(label)
                        .role(gpui::Role::Button)
                        .aria_label(label)
                        .p_2()
                        .cursor_pointer()
                        .rounded_md()
                        .bg(rgb(if yes { 0x375878 } else { 0x304353 }))
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.answer(&dialog, yes);
                            cx.notify();
                        }))
                        .child(label),
                );
            }
        }
        root.child(card.child(row))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn partial_prompt_can_be_cancelled_before_eof() {
        let (mut writer, mut reader) = tokio::io::duplex(8);
        writer.write_all(b"part").await.expect("prefix");
        let mut bytes = Vec::new();
        tokio::select! {
            biased;
            result = read_prompt(&mut reader, &mut bytes) => panic!("early result: {result:?}"),
            () = std::future::ready(()) => {}
        }
        assert_eq!(bytes, b"part");
        drop(reader);
        assert!(writer.write_all(b"more").await.is_err());
    }

    #[tokio::test]
    async fn prompt_reads_stop_at_the_first_excess_byte() {
        for size in [1, MESSAGE, MESSAGE + 10] {
            let input = vec![b'x'; size];
            let mut prompt = Vec::new();
            let result = read_prompt(&mut input.as_slice(), &mut prompt).await;
            assert_eq!(result.is_ok(), size <= MESSAGE);
            assert_eq!(prompt.len(), size.min(MESSAGE + 1));
        }
    }

    #[tokio::test]
    async fn only_ssh_trust_translates_acceptance_to_yes() {
        let (tx, _rx) = watch::channel(Display::default());
        for (message, expected) in [
            ("Continue (yes/no/[fingerprint])?", "yes"),
            ("Password: ", "fiction"),
        ] {
            let (answer, ()) = tokio::join!(
                biased;
                ssh_answer(&tx, "SSH", message.into()),
                async {
                    let prompt = tx.borrow().dialog.clone().expect("prompt");
                    prompt.answer(Some(&prompt), &mut "fiction".into(), true);
                }
            );
            assert_eq!(answer.as_deref(), Some(expected));
        }
    }

    #[test]
    fn restart_consent_belongs_to_one_dialog_even_when_text_repeats() {
        let (tx, _rx) = watch::channel(Display::default());
        let mut old = ask(&tx, "Restart?", String::new(), Kind::Restart);
        let first = tx.borrow().dialog.clone().expect("first");
        let mut answer = ask(&tx, "Restart?", String::new(), Kind::Restart);
        let current = tx.borrow().dialog.clone().expect("current");
        let mut secret = String::new();
        first.answer(Some(&current), &mut secret, true);
        assert!(old.try_recv().is_err());
        assert!(answer.try_recv().is_err());
        current.answer(Some(&current), &mut secret, false);
        current.answer(Some(&current), &mut secret, true);
        assert_eq!(answer.try_recv().expect("decision"), RestartDecision::Keep);
    }

    #[test]
    fn only_the_current_prompt_can_take_one_answer() {
        let (tx, _rx) = watch::channel(Display::default());
        let mut secret = String::from("fiction");
        let mut approval = ask(&tx, "SSH", String::new(), Kind::Trust);
        let trust = tx.borrow().dialog.clone().expect("trust");
        assert_eq!(trust.key("enter", false), None);
        assert_eq!(trust.key("return", true), None);
        let mut password = ask(&tx, "SSH", String::new(), Kind::Secret);
        let prompt = tx.borrow().dialog.clone().expect("password");
        trust.answer(Some(&prompt), &mut secret, true);
        assert!(approval.try_recv().is_err());
        assert_eq!(prompt.masked(&secret), "*******|");
        assert_eq!(prompt.key("enter", true), None);
        let submit = prompt.key("return", false).expect("submit");
        prompt.answer(Some(&prompt), &mut secret, submit);
        assert!(secret.is_empty());
        prompt.answer(Some(&prompt), &mut secret, false);
        assert_eq!(
            password.try_recv().expect("answer").as_deref(),
            Some("fiction")
        );
        let cancel = trust.key("escape", false).expect("cancel");
        trust.answer(Some(&trust), &mut secret, cancel);
        assert!(!approval.try_recv().expect("cancelled"));
    }

    #[test]
    fn escape_refuses_the_login_and_stops_every_dictation() {
        let _env = shepr_test_support::IsolatedEnv::new();
        let (tx, _rx) = watch::channel(Display::default());
        let mut answer = ask(&tx, "SSH", String::new(), Kind::Secret);
        let prompt = tx.borrow().dialog.clone().expect("prompt");
        let mut voice = crate::voice::Dictation::test_new();
        let live = [voice.test_wake(), voice.test_wake()];
        assert_eq!(prompt.key_with("a", false, &mut voice), None);
        // The repeat of an Escape pressed before the prompt appeared.
        assert_eq!(prompt.key_with("escape", true, &mut voice), None);
        assert!(live.iter().all(|control| !control.cancelled()));
        let accept = prompt
            .key_with("escape", false, &mut voice)
            .expect("refusal");
        assert!(live.iter().all(|control| control.cancelled()));
        prompt.answer(Some(&prompt), &mut "partial".into(), accept);
        assert_eq!(answer.try_recv().expect("answered"), None);
    }

    #[tokio::test]
    async fn delayed_setup_leaves_the_loop_free_and_close_discards_the_result() {
        let (tx, _rx) = watch::channel(Display::default());
        let (started, ready) = oneshot::channel();
        let (release, blocked) = std::sync::mpsc::channel();
        let (finished, done) = oneshot::channel();
        {
            let mut login = Box::pin(run_login("SSH", &tx, move || {
                started.send(()).expect("started");
                blocked
                    .recv_timeout(std::time::Duration::from_secs(5))
                    .expect("loop progressed");
                finished.send(()).expect("finished");
                Err(io::ErrorKind::Interrupted.into())
            }));
            tokio::select! {
                result = &mut login => panic!("unexpected completion: {result:?}"),
                result = ready => result.expect("owner started"),
            }
            tx.send_modify(|display| display.status = "local update".into());
        }
        release.send(()).expect("release setup");
        done.await.expect("owner finished");
        assert_eq!(tx.borrow().status, "local update");
    }
}
