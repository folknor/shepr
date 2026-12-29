//! The layout command runs before GPUI and waits for the requested
//! revision from each live window. A saved file alone proves no acceptance.
use super::{DEFAULT, Files, limits, read, revision};
use shepr_api::schema::master::{Edit, LayoutTool};
use std::{
    io::{self, Read, Write},
    path::Path,
};

fn command(args: &[std::ffi::OsString]) -> io::Result<String> {
    let files = Files::local().map_err(io::Error::other)?;
    let usage =
        "shepr-gui layout path | default | check [FILE] | apply FILE | undo | reset | status";
    let Some((cmd, rest)) = args.split_first() else {
        return Err(io::Error::other(usage));
    };
    let source = match (cmd.to_str(), rest) {
        (Some("master"), []) => {
            let input = io::stdin().lock().take(shepr_layout::limits::EDIT_BYTES);
            return master(&files, serde_json::from_reader(input)?);
        }
        (Some("path"), []) => return Ok(files.path().display().to_string()),
        (Some("default"), []) => return Ok(DEFAULT.into()),
        (Some("check"), [] | [_]) | (Some("apply"), [_]) => {
            let source = if let Some(input) = rest.first() {
                read(Path::new(input))
                    .map_err(io::Error::other)?
                    .ok_or_else(|| io::Error::other("layout file not found"))?
            } else {
                files
                    .read()
                    .map_err(io::Error::other)?
                    .unwrap_or_else(|| DEFAULT.into())
            };
            if cmd == "check" {
                files.check(&source)?;
                return Ok("ok".into());
            }
            Ok(files.change(Some(source), None)?.0)
        }
        (Some("undo"), []) => {
            let (target, notice) = files.change(None, None)?;
            return with_notice(notice, status(&files, &revision(&Ok(target)), false));
        }
        (Some("reset"), []) => {
            let notice = files.reset(None)?;
            return with_notice(notice, status(&files, &revision(&Ok(None)), false));
        }
        (Some("status"), []) => files.read(),
        _ => return Err(io::Error::other(usage)),
    };
    let requested = revision(&source);
    status(&files, &requested, cmd == "status")
}

// The windows can reject or time out after the reset happened. Say where the
// script went either way.
fn with_notice(notice: Option<String>, result: io::Result<String>) -> io::Result<String> {
    let Some(notice) = notice else { return result };
    match result {
        Ok(text) => Ok(format!("{notice}\n{text}")),
        Err(error) => Err(io::Error::other(format!("{notice}\n{error}"))),
    }
}

fn status(files: &Files, requested: &str, query: bool) -> io::Result<String> {
    let deadline = std::time::Instant::now() + limits::LAYOUT_ACK;
    loop {
        let windows = files.windows()?;
        if windows.is_empty() {
            return if query {
                Err(io::Error::other("no live window"))
            } else {
                Ok(format!("saved {requested}, no live window"))
            };
        }
        let mut message = String::new();
        let mut pending = false;
        let mut ok = true;
        for (id, status) in windows {
            let mut fields = status.split_whitespace().skip(2);
            pending |= fields.next() != Some(format!("requested={requested}").as_str());
            ok &= fields.next() == Some(format!("active={requested}").as_str())
                && fields.next() == Some("ok")
                && fields.next().is_none();
            message.push_str(&format!("window {id} {status}\n"));
        }
        if pending && std::time::Instant::now() < deadline {
            std::thread::sleep(limits::LAYOUT_RETRY);
            continue;
        }
        if pending {
            return Err(io::Error::other(format!(
                "waiting for {requested} timed out. {message}"
            )));
        }
        if !ok {
            return Err(io::Error::other(message));
        }
        return Ok(message);
    }
}

pub(crate) fn cli() -> Option<std::process::ExitCode> {
    let mut args = std::env::args_os().skip(1);
    let first = args.next()?;
    let result = if first == "--version" {
        Ok(format!("shepr-gui {}", shepr_protocol::build_version()))
    } else if first == "layout" {
        command(&args.collect::<Vec<_>>())
    } else if first == "meters" {
        super::tree::command(&args.collect::<Vec<_>>()).and_then(|tree| {
            serde_json::from_str::<serde_json::Value>(&tree)?["meters"]
                .as_str()
                .map(str::to_owned)
                .ok_or_else(|| io::Error::other("Enable performance meters and wait for a sample"))
        })
    } else if first == "tree" {
        super::tree::command(&args.collect::<Vec<_>>())
    } else if first == "shot" {
        super::shot::command(&args.collect::<Vec<_>>())
    } else {
        Err(io::Error::other("expected shepr-gui layout, shot or tree"))
    };
    let (text, code) = match result {
        Ok(text) => (text, std::process::ExitCode::SUCCESS),
        Err(e) => (e.to_string(), std::process::ExitCode::FAILURE),
    };
    // stdout-handoff-ok: the standalone layout command owns stdout.
    let mut out = io::stdout().lock();
    Some(if writeln!(out, "{}", text.trim_end()).is_ok() {
        code
    } else {
        std::process::ExitCode::FAILURE
    })
}
fn edit(source: &str, edits: Vec<Edit>) -> io::Result<String> {
    let mut next = source.to_owned();
    for e in edits {
        if e.find.is_empty() || next.matches(&e.find).count() != 1 {
            return Err(io::Error::other("Each layout edit must match exactly once"));
        }
        next = next.replacen(&e.find, &e.replace, 1);
        if next.len() > shepr_layout::limits::SOURCE_BYTES {
            return Err(io::Error::other("Layout exceeds the source limit"));
        }
    }
    Ok(next)
}

fn master(files: &Files, tool: LayoutTool) -> io::Result<String> {
    let source = files.read();
    if let LayoutTool::Status = &tool {
        return status(files, &revision(&source), true);
    }
    let source = source.map_err(io::Error::other)?;
    let current = revision(&Ok(source.clone()));
    let text = source.as_deref().unwrap_or(DEFAULT);
    let checked = |expected: &str| {
        if expected == current {
            Ok(())
        } else {
            Err(io::Error::other("Layout changed. Inspect again."))
        }
    };
    let changed = match tool {
        LayoutTool::Inspect => {
            let (target, skipped) = files
                .undo_target()
                .unwrap_or_else(|error| (None, vec![error.to_string()]));
            let previous = target.map(|text| revision(&Ok(Some(text))));
            let previous_error = (!skipped.is_empty()).then(|| skipped.join("\n"));
            return Ok(serde_json::json!({
                "source":text,"revision":current,"guide":crate::layout::GUIDE,
                "previous":previous,
                "previous_error":previous_error,
                "windows":files.windows()?,
            })
            .to_string());
        }
        LayoutTool::Reset { revision } => {
            checked(&revision)?;
            let notice = files.reset(Some(&current))?;
            return with_notice(notice, status(files, &super::revision(&Ok(None)), false));
        }
        LayoutTool::Status => return status(files, &current, true),
        LayoutTool::Check { revision, edits } => {
            checked(&revision)?;
            files.check(&edit(text, edits)?)?;
            return Ok("valid".into());
        }
        LayoutTool::Apply { revision, edits } => {
            checked(&revision)?;
            let next = edit(text, edits)?;
            files.change(Some(next), Some((&current, None)))?.0
        }
        LayoutTool::Undo { revision, previous } => {
            checked(&revision)?;
            let (target, notice) = files.change(None, Some((&current, Some(&previous))))?;
            return with_notice(notice, status(files, &super::revision(&Ok(target)), false));
        }
    };
    status(files, &revision(&Ok(changed)), false)
}

#[cfg(test)]
mod tests {
    use super::*;
    use shepr_test_support::ScratchDir;
    #[test]
    fn unreadable_backup_only_withholds_undo() {
        let dir = ScratchDir::new("layout-inspect");
        let files = Files(dir.path().to_owned());
        std::fs::write(files.path(), [0xff]).expect("bad override");
        assert_eq!(
            master(&files, LayoutTool::Status)
                .expect_err("closed")
                .to_string(),
            "no live window"
        );
        files.reset(None).expect("reset");
        let output = master(&files, LayoutTool::Inspect).expect("inspect");
        let data: serde_json::Value = serde_json::from_str(&output).expect("json");
        assert_eq!(data["revision"], "default");
        assert_eq!(data["source"], DEFAULT);
        assert!(data["previous"].is_null());
        assert!(data["previous_error"].is_string());
        assert_eq!(
            std::fs::read(dir.join("previous.lua")).expect("original"),
            [0xff]
        );
    }

    #[test]
    fn edits_preserve_surrounding_source_and_require_one_match() {
        let change = || {
            vec![Edit {
                find: "sidebar".into(),
                replace: "agents".into(),
            }]
        };
        assert_eq!(
            edit("-- custom\nsidebar,main", change()).expect("edit"),
            "-- custom\nagents,main"
        );
        assert!(edit("sidebar sidebar", change()).is_err());
        assert!(edit("main", change()).is_err());
    }
    #[test]
    fn stale_layout_and_replaced_backup_are_refused_under_lock() {
        let dir = ScratchDir::new("layout-orders");
        let files = Files(dir.path().to_owned());
        std::fs::write(files.path(), "custom").expect("write");
        std::fs::write(dir.join("previous.lua"), "prior").expect("write");
        let current = revision(&files.read());
        assert!(
            files
                .change(Some("new".into()), Some(("default", None)))
                .is_err()
        );
        assert!(files.reset(Some("default")).is_err());
        assert!(
            files
                .change(None, Some((&current, Some("different"))))
                .is_err()
        );
        assert_eq!(files.read(), Ok(Some("custom".into())));
    }
}
