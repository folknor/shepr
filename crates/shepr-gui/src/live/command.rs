//! The layout command runs before GPUI and waits for the requested
//! revision from each live window. A saved file alone proves no acceptance.
use super::{Change, DEFAULT, Files, limits, read, revision};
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
        (Some("master"), []) => return master(&files, read_tool(io::stdin().lock())?),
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
            Ok(files.change(Change::Apply { source, base: None })?.0)
        }
        (Some("undo"), []) => {
            let (target, notice) = files.change(Change::Undo { evidence: None })?;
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

fn read_tool(input: impl Read) -> io::Result<LayoutTool> {
    let mut bytes = Vec::new();
    input
        .take(shepr_layout::limits::EDIT_BYTES + 1)
        .read_to_end(&mut bytes)?;
    if bytes.len() as u64 > shepr_layout::limits::EDIT_BYTES {
        return Err(io::Error::other("Layout request too large"));
    }
    Ok(serde_json::from_slice(&bytes)?)
}

fn dispatch(first: &std::ffi::OsStr, args: &[std::ffi::OsString]) -> io::Result<Vec<u8>> {
    if first == "layout" {
        if let [name] = args {
            if name == "default" {
                return Ok(DEFAULT.as_bytes().to_vec());
            }
            if name == "path" {
                let files = Files::local().map_err(io::Error::other)?;
                return Ok(path_line(files.path()));
            }
        }
        return command(args).map(String::into_bytes);
    }
    if first == "shot" {
        return super::shot::command(args).map(path_line);
    }
    let text = if first == "--version" {
        format!("shepr-gui {}", shepr_protocol::build_version())
    } else if first == "meters" {
        let tree = super::tree::command(args)?;
        serde_json::from_str::<serde_json::Value>(&tree)?["meters"]
            .as_str()
            .map(str::to_owned)
            .ok_or_else(|| io::Error::other("Enable performance meters and wait for a sample"))?
    } else if first == "tree" {
        super::tree::command(args)?
    } else {
        return Err(io::Error::other(
            "expected shepr-gui layout, shot, tree or meters",
        ));
    };
    Ok(text.into_bytes())
}

fn path_line(path: std::path::PathBuf) -> Vec<u8> {
    let mut bytes = path.into_os_string().into_encoded_bytes();
    bytes.push(b'\n');
    bytes
}

fn emit(
    result: io::Result<Vec<u8>>,
    master: bool,
    mut out: impl Write,
    mut err: impl Write,
) -> io::Result<()> {
    match result {
        Ok(bytes) => out.write_all(&bytes),
        Err(error) => {
            // Master reads the failure body from stdout even on a failed exit.
            if master {
                writeln!(out, "{error}")?;
            } else {
                writeln!(err, "{error}")?;
            }
            Err(error)
        }
    }
}

pub(crate) fn cli() -> Option<std::process::ExitCode> {
    let mut args = std::env::args_os().skip(1);
    let first = args.next()?;
    let args = args.collect::<Vec<_>>();
    let master = first == "layout" && matches!(args.as_slice(), [name] if name == "master");
    let mut result = dispatch(&first, &args);
    let raw = first == "layout" && matches!(args.as_slice(), [name] if name == "default");
    if !raw
        && let Ok(bytes) = &mut result
        && !bytes.ends_with(b"\n")
    {
        bytes.push(b'\n');
    }
    // stdout-handoff-ok: the standalone command owns stdout.
    // stderr-relay-ok: and stderr, for its own error, before any window runs.
    Some(
        if emit(result, master, io::stdout().lock(), io::stderr().lock()).is_ok() {
            std::process::ExitCode::SUCCESS
        } else {
            std::process::ExitCode::FAILURE
        },
    )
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
            let previous = target.map(|text| revision(&Ok(text.installed())));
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
            files
                .change(Change::Apply {
                    source: next,
                    base: Some(&current),
                })?
                .0
        }
        LayoutTool::Undo { revision, previous } => {
            checked(&revision)?;
            let (target, notice) = files.change(Change::Undo {
                evidence: Some((&current, &previous)),
            })?;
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
    fn master_input_checks_past_the_limit() {
        let mut input = serde_json::to_vec(&LayoutTool::Inspect).expect("request");
        let limit = usize::try_from(shepr_layout::limits::EDIT_BYTES).expect("limit");
        input.resize(limit, b' ');
        assert!(read_tool(input.as_slice()).is_ok());
        input.push(b'x');
        let error = read_tool(input.as_slice()).expect_err("overflow");
        assert_eq!(error.to_string(), "Layout request too large");
    }

    #[test]
    fn output_preserves_bytes_and_routes_failures() {
        use std::os::unix::ffi::OsStrExt;
        let path = Path::new(std::ffi::OsStr::from_bytes(b"frame\xff  "));
        assert_eq!(path_line(path.into()), b"frame\xff  \n");
        let mut source = Vec::new();
        emit(Ok(b"script  \n\n".to_vec()), false, &mut source, io::sink()).expect("source");
        assert_eq!(source, b"script  \n\n");
        for master in [false, true] {
            let (mut out, mut err) = (Vec::new(), Vec::new());
            assert!(emit(Err(io::Error::other("failed")), master, &mut out, &mut err).is_err());
            assert_eq!(out.is_empty(), !master);
            assert_eq!(err.is_empty(), master);
        }
    }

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
                .change(Change::Apply {
                    source: "new".into(),
                    base: Some("default")
                })
                .is_err()
        );
        assert!(files.reset(Some("default")).is_err());
        assert!(
            files
                .change(Change::Undo {
                    evidence: Some((&current, "different"))
                })
                .is_err()
        );
        assert_eq!(files.read(), Ok(Some("custom".into())));
    }
}
