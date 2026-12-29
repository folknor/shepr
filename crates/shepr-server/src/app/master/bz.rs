//! Run only the requested tracker operation, independent of the working repo.
use std::{io, process::Stdio};

use serde_json::json;
use shepr_api::schema::master::{BzTool, Event, IssueState};
use tokio::io::{AsyncReadExt, AsyncWriteExt};

use super::{Location, process::child};
use crate::limits::{BZ_ARGUMENT_BYTES, BZ_REASON_CHARS, BZ_REASON_WORD, MASTER_OUTPUT};

/// The text of a new issue or comment. It goes over stdin, so it stays out of
/// the process list and has no argument limit.
fn body(tool: &BzTool) -> Option<&str> {
    match tool {
        BzTool::New { body: text, .. } | BzTool::Comment { text, .. } => Some(text),
        BzTool::Projects {}
        | BzTool::List { .. }
        | BzTool::Search { .. }
        | BzTool::Show { .. }
        | BzTool::Close { .. }
        | BzTool::Reopen { .. } => None,
    }
}

pub(super) fn args(tool: &BzTool) -> io::Result<Vec<String>> {
    let scoped = |project: Option<&String>| -> io::Result<String> {
        match project {
            None => Ok("-A".into()),
            Some(name)
                if !name.is_empty()
                    && !name.contains(['#', '@'])
                    && !name.contains(char::is_whitespace)
                    && !name.contains(char::is_control) =>
            {
                Ok(format!("--project={name}"))
            }
            _ => Err(io::Error::other("Invalid bz project")),
        }
    };
    let mut args = match tool {
        BzTool::Projects {} => vec!["projects".into()],
        BzTool::List { project, state } => {
            let mut args = vec!["ls".into(), scoped(project.as_ref())?];
            match state {
                IssueState::Open => args.push("--all".into()),
                IssueState::Blocked => args.push("--blocked".into()),
                IssueState::Closed => args.push("--closed".into()),
                IssueState::Ready => {}
            }
            args
        }
        BzTool::Search { project, text } => vec![
            "search".into(),
            scoped(project.as_ref())?,
            "--closed".into(),
            "--".into(),
            text.clone(),
        ],
        BzTool::Show { project, issue } => {
            vec!["show".into(), scoped(Some(project))?, issue.to_string()]
        }
        BzTool::New { project, title, .. } => {
            if title.contains(char::is_control) {
                return Err(io::Error::other("Invalid bz title"));
            }
            vec![
                "new".into(),
                scoped(Some(project))?,
                "--body=-".into(),
                "--".into(),
                title.clone(),
            ]
        }
        BzTool::Comment { project, issue, .. } => vec![
            "comment".into(),
            scoped(Some(project))?,
            "--".into(),
            issue.to_string(),
            "-".into(),
        ],
        BzTool::Close { project, issue } | BzTool::Reopen { project, issue } => {
            let op = if matches!(tool, BzTool::Close { .. }) {
                "close"
            } else {
                "reopen"
            };
            vec![op.into(), scoped(Some(project))?, issue.to_string()]
        }
    };
    if tool.writes() {
        args.insert(2, "--no-commit".into());
    }
    if args
        .iter()
        .any(|arg| arg.contains('\0') || arg.len() > BZ_ARGUMENT_BYTES)
        || body(tool).is_some_and(|text| text.contains('\0'))
    {
        return Err(io::Error::other("Invalid or oversized bz text"));
    }
    Ok(args)
}

async fn read(pipe: impl tokio::io::AsyncRead + Unpin) -> io::Result<String> {
    let mut bytes = Vec::new();
    pipe.take(MASTER_OUTPUT as u64 + 1)
        .read_to_end(&mut bytes)
        .await?;
    if bytes.len() > MASTER_OUTPUT {
        return Err(io::Error::other("bz output too large"));
    }
    Ok(String::from_utf8_lossy(&bytes).into_owned())
}

async fn write(pipe: Option<tokio::process::ChildStdin>, text: Option<&str>) -> io::Result<()> {
    if let (Some(mut pipe), Some(text)) = (pipe, text) {
        // bz removes one final newline, so add the one it takes. It can also
        // refuse the call without reading. Its exit status tells that better
        // than a broken pipe.
        let _unread = pipe.write_all(format!("{text}\n").as_bytes()).await;
    }
    Ok(())
}

/// Why bz failed, from the first line of its diagnostics. It goes into chat
/// and to the model, so addresses and words long enough to be a token are left
/// out and the rest is cut.
fn reason(diagnostics: &str) -> Option<String> {
    let line = diagnostics.lines().find(|line| !line.trim().is_empty())?;
    let words = line
        .split(|c: char| c.is_whitespace() || c.is_control())
        .filter(|word| !word.is_empty())
        .map(|word| {
            if word.contains("://") || word.chars().count() > BZ_REASON_WORD {
                "[omitted]"
            } else {
                word
            }
        })
        .collect::<Vec<_>>()
        .join(" ");
    Some(words.chars().take(BZ_REASON_CHARS).collect())
}

pub(super) async fn execute(location: &Location, tool: &BzTool) -> io::Result<Event> {
    let text = body(tool);
    let mut command = child(location, "bz");
    command.args(args(tool)?).stderr(Stdio::piped());
    if text.is_some() {
        command.stdin(Stdio::piped());
    }
    let mut task = command.spawn()?;
    let stdin = task.stdin.take();
    let stdout = task
        .stdout
        .take()
        .ok_or_else(|| io::Error::other("missing bz output"))?;
    let stderr = task
        .stderr
        .take()
        .ok_or_else(|| io::Error::other("missing bz diagnostics"))?;
    let (status, out, diagnostics, ()) =
        tokio::try_join!(task.wait(), read(stdout), read(stderr), write(stdin, text))?;
    let mut output = json!({"bz":out,"outcome":"ok"});
    if !status.success() {
        output["outcome"] = json!(if tool.writes() { "unknown" } else { "failed" });
        if let Some(reason) = reason(&diagnostics) {
            output["error"] = json!(reason);
        }
    }
    Ok(Event::Report {
        output,
        started: None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_reason_is_one_short_line_without_addresses_or_tokens() {
        let token = "a".repeat(BZ_REASON_WORD + 1);
        assert_eq!(
            reason(&format!(
                "\n error: shepr#9\x1b at https://host/x refused {token}\nprivate"
            ))
            .as_deref(),
            Some("error: shepr#9 at [omitted] refused [omitted]")
        );
        assert_eq!(reason(" \n"), None);
        let long = reason(&"word ".repeat(BZ_REASON_CHARS)).expect("reason");
        assert_eq!(long.chars().count(), BZ_REASON_CHARS);
    }
}
