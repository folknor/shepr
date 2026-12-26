//! OpenSSH invokes this executable once per question. Its stdout belongs
//! solely to ssh. Secrets never enter the display cache, argv or a pane.
use crate::{Desktop, session::Display};
use gpui::{Context, Div, div, prelude::*, px, rgb};
use shepr_client::{ClientEndpointId, MachineAction, WindowAction};
use std::io::{self, Read as _, Write as _};
use std::sync::{Arc, Mutex};
use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};
use tokio::sync::{oneshot, watch};

pub(super) fn helper() -> Option<io::Result<()>> {
    use shepr_core::env::{EnvVar, read_os};
    let path = read_os(EnvVar::SheprAskpass).ok()??;
    Some((|| {
        let mut link = std::os::unix::net::UnixStream::connect(path)?;
        let prompt = std::env::args_os()
            .nth(1)
            .ok_or(io::ErrorKind::InvalidInput)?;
        link.write_all(prompt.as_encoded_bytes())?;
        link.shutdown(std::net::Shutdown::Write)?;
        let mut answer = Vec::new();
        link.read_to_end(&mut answer)?;
        if !answer.ends_with(b"\n") {
            return Err(io::ErrorKind::Interrupted.into());
        }
        // stdout-handoff-ok: the askpass reply pipe to OpenSSH.
        io::stdout().lock().write_all(&answer)
    })())
}

#[derive(Clone, Copy, PartialEq)]
enum Kind {
    Waiting,
    Secret,
    Trust,
    Restart,
    Error,
}

pub(super) struct Dialog {
    title: String,
    message: String,
    kind: Kind,
    reply: Mutex<Option<oneshot::Sender<Option<String>>>>,
}

type Updates = watch::Sender<Display>;

fn ask(
    updates: &Updates,
    title: &str,
    message: String,
    kind: Kind,
) -> oneshot::Receiver<Option<String>> {
    let (tx, rx) = oneshot::channel();
    updates.send_modify(|d| {
        d.dialog = Some(Arc::new(Dialog {
            title: title.to_owned(),
            message,
            kind,
            reply: Mutex::new(Some(tx)),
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
        MachineAction::Restart => ask(updates, &format!("Restart shepr on {label}?"),
            "This server runs another build. Restarting stops its panes and their processes, then starts the installed build.".into(),
            Kind::Restart).await.ok().flatten().is_some(),
        MachineAction::Retry => {
            let title = format!("SSH login to {label} ({})",machine.ssh.as_str());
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
        let _result = std::fs::remove_file(&self.0);
    }
}

fn question(prompt: &str) -> Kind {
    if prompt.contains("(yes/no") {
        Kind::Trust
    } else {
        Kind::Secret
    }
}

async fn authenticate(
    paths: &shepr_paths::AppPaths,
    target: &shepr_remote::SshTarget,
    title: &str,
    updates: &Updates,
) -> io::Result<bool> {
    let login =
        shepr_remote::window_authentication_command(paths, target, &std::env::current_exe()?)?;
    let path = login.prompt_socket();
    let listener = tokio::net::UnixListener::bind(&path)?;
    let _socket = Socket(path);
    let mut child = tokio::process::Command::from(login.command)
        .kill_on_drop(true)
        .spawn()?;
    loop {
        let cancel = ask(
            updates,
            title,
            "Waiting for SSH. Touch your security key if needed.".into(),
            Kind::Waiting,
        );
        let (mut link, _) = tokio::select! {
            _ = cancel => return Ok(false),
            result = child.wait() => return if result?.success() {Ok(true)} else {Err(io::Error::other("SSH login failed."))},
            accepted = listener.accept() => accepted?,
        };
        let mut prompt = Vec::new();
        link.read_to_end(&mut prompt).await?;
        let prompt = String::from_utf8_lossy(&prompt);
        let kind = question(&prompt);
        let answer = ask(updates, title, prompt.into_owned(), kind);
        let result = tokio::select! {
            _ = child.wait() => return Err(io::Error::other("SSH login ended.")),
            reply = answer => reply.ok().flatten(),
        };
        let Some(answer) = result else {
            return Ok(false);
        };
        link.write_all(answer.as_bytes()).await?;
        link.write_all(b"\n").await?;
    }
}

impl Desktop {
    fn answer(&mut self, dialog: &Arc<Dialog>, accept: bool) {
        if !self
            .display
            .dialog
            .as_ref()
            .is_some_and(|d| Arc::ptr_eq(dialog, d))
        {
            return;
        }
        let text = std::mem::take(&mut self.secret);
        if let Ok(mut reply) = dialog.reply.lock()
            && let Some(tx) = reply.take()
        {
            let _result = tx.send(accept.then(|| {
                if dialog.kind == Kind::Secret {
                    text
                } else {
                    "yes".to_owned()
                }
            }));
        }
    }

    pub(super) fn dialog(&self, dialog: &Arc<Dialog>, cx: &Context<'_, Self>) -> Div {
        let secret = dialog.kind == Kind::Secret;
        let prompt = Arc::clone(dialog);
        let root = div()
            .size_full()
            .bg(rgb(crate::terminal::BACKGROUND))
            .font_family(crate::terminal::FAMILY)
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
                match k.key.as_str() {
                    "escape" => this.answer(&prompt, false),
                    "enter" | "return" if secret && !e.is_held => this.answer(&prompt, true),
                    "backspace" if secret => {
                        this.secret.pop();
                    }
                    _ if secret => {
                        let text = if k.key == "v" && k.modifiers.control {
                            cx.read_from_clipboard().and_then(|i| i.text())
                        } else {
                            k.key_char.clone()
                        };
                        if let Some(text) = text
                            && !text.contains(char::is_control)
                        {
                            this.secret.push_str(&text);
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
            .child(dialog.title.clone())
            .child(
                div()
                    .flex_none()
                    .text_size(px(14.))
                    .child(dialog.message.clone()),
            );
        if secret {
            card = card.child(div().p_2().bg(rgb(0x304353)).child(format!(
                "{}|",
                "*".repeat(self.secret.chars().count().min(40))
            )));
        }
        let accept = match dialog.kind {
            Kind::Trust => Some("Trust key"),
            Kind::Secret => Some("Submit"),
            Kind::Restart => Some("Restart"),
            _ => None,
        };
        let mut row = div().flex().gap_3();
        for (label, yes) in [
            (
                Some(if dialog.kind == Kind::Error {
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

    #[test]
    fn key_acceptance_requires_confirmation_and_passwords_stay_masked() {
        assert!(
            question("Are you sure you want to continue connecting (yes/no/[fingerprint])? ")
                == Kind::Trust
        );
        assert!(question("Enter passphrase for key: ") == Kind::Secret);
        assert!(question("Password: ") == Kind::Secret);
    }

    #[test]
    fn unanswered_dialog_has_no_approval() {
        let (tx, rx) = watch::channel(Display::default());
        let approval = ask(&tx, "SSH", String::new(), Kind::Trust);
        drop(rx);
        drop(tx);
        assert!(approval.blocking_recv().is_err());
    }
}
