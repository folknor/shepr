//! The layout command runs before GPUI and waits for the requested
//! revision from each live window. A saved file alone proves no acceptance.
use super::{DEFAULT, Files, limits, read, revision};
use std::{
    io::{self, Write},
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
            Ok(files.change(Some(source))?)
        }
        (Some("undo"), []) => Ok(files.change(None)?),
        (Some("reset"), []) => {
            files.reset()?;
            Ok(None)
        }
        (Some("status"), []) => files.read(),
        _ => return Err(io::Error::other(usage)),
    };
    let requested = revision(&source);
    let deadline = std::time::Instant::now() + limits::LAYOUT_ACK;
    loop {
        let windows = files.windows()?;
        if windows.is_empty() {
            return if cmd == "status" {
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
    let result = if first == "layout" {
        command(&args.collect::<Vec<_>>())
    } else {
        Err(io::Error::other("expected shepr-gui layout"))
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
