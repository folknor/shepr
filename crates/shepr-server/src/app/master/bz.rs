//! Run only the requested tracker operation, independent of the working repo.
use std::{io, process::Stdio};

use serde_json::json;
use shepr_api::schema::master::{BzTool, Event, IssueState};
use tokio::io::AsyncReadExt;

use super::{Location, process::child};
use crate::limits::MASTER_OUTPUT;

fn args(tool: &BzTool) -> io::Result<Vec<String>> {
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
    Ok(match tool {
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
        BzTool::New {
            project,
            title,
            body,
        } => {
            if body == "-" || title.contains(char::is_control) {
                return Err(io::Error::other("Invalid bz title or body"));
            }
            vec![
                "new".into(),
                scoped(Some(project))?,
                "--no-commit".into(),
                format!("--body={body}"),
                "--".into(),
                title.clone(),
            ]
        }
        BzTool::Comment {
            project,
            issue,
            text,
        } => {
            if text == "-" {
                return Err(io::Error::other("bz comment requires literal text"));
            }
            vec![
                "comment".into(),
                scoped(Some(project))?,
                "--no-commit".into(),
                "--".into(),
                issue.to_string(),
                text.clone(),
            ]
        }
        BzTool::Close { project, issue } | BzTool::Reopen { project, issue } => {
            let op = if matches!(tool, BzTool::Close { .. }) {
                "close"
            } else {
                "reopen"
            };
            vec![
                op.into(),
                scoped(Some(project))?,
                "--no-commit".into(),
                issue.to_string(),
            ]
        }
    })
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

pub(super) async fn execute(location: &Location, tool: &BzTool) -> io::Result<Event> {
    let mut task = child(location, "bz")
        .args(args(tool)?)
        .stderr(Stdio::piped())
        .spawn()?;
    let stdout = task
        .stdout
        .take()
        .ok_or_else(|| io::Error::other("missing bz output"))?;
    let stderr = task
        .stderr
        .take()
        .ok_or_else(|| io::Error::other("missing bz diagnostics"))?;
    let (status, out, err) = tokio::try_join!(task.wait(), read(stdout), read(stderr))?;
    let outcome = if status.success() {
        "ok"
    } else if tool.writes() {
        "unknown"
    } else {
        "failed"
    };
    Ok(Event::Report {
        output: json!({"bz":out,"diagnostics":err,"outcome":outcome}),
        started: None,
    })
}
