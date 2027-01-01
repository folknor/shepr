//! Query the same terminal the preview will draw on. The synchronous probe
//! closes its handle before leaving raw mode.

use std::fs::File;
use std::io::{self, IsTerminal};
use std::os::fd::AsFd;
use std::os::unix::fs::MetadataExt;

use shepr_term::host::TerminalTheme;
use shepr_termio::raw_input::probe::{End, query_theme};

use crate::limits::{QUERY_INPUT_BYTES, QUERY_TIMEOUT};

pub(crate) fn query_terminal_theme() -> io::Result<(TerminalTheme, &'static str)> {
    let terminal = open_terminal()?;
    crossterm::terminal::enable_raw_mode()?;
    let raw = RawMode(Some(crossterm::terminal::disable_raw_mode));
    let result = query_theme(terminal, QUERY_TIMEOUT, QUERY_INPUT_BYTES);
    let (theme, end) = raw.finish(result)?;
    let source = match end {
        End::DeviceAttributes => "reported by this terminal before DA1",
        End::Timeout => "partial terminal theme, query timed out",
        End::InputLimit => "partial terminal theme, input limit reached",
    };
    Ok((theme, source))
}

fn open_terminal() -> io::Result<File> {
    let stdin = File::from(io::stdin().as_fd().try_clone_to_owned()?);
    let stdout = File::from(io::stdout().as_fd().try_clone_to_owned()?);
    let identity = |file: &File| -> io::Result<_> {
        if !file.is_terminal() {
            return Err(io::Error::other(
                "stdin and stdout must be terminals; pass --background to preview a theme instead",
            ));
        }
        let stat = file.metadata()?;
        Ok((stat.dev(), stat.ino(), stat.rdev()))
    };
    // Crossterm uses stdin when it is a tty. Require the same device node
    // for output, conservatively rejecting aliases and separate devpts mounts.
    let input = identity(&stdin)?;
    require_same_terminal(input, identity(&stdout)?)?;
    // A dup shares O_NONBLOCK with the parent. Open the device afresh.
    let terminal = File::options().read(true).write(true).open("/dev/stdin")?;
    require_same_terminal(input, identity(&terminal)?)?;
    Ok(terminal)
}

fn require_same_terminal(input: (u64, u64, u64), output: (u64, u64, u64)) -> io::Result<()> {
    if input != output {
        return Err(io::Error::other(
            "terminal mismatch; pass --background to preview a theme instead",
        ));
    }
    Ok(())
}

struct RawMode(Option<fn() -> io::Result<()>>);

impl RawMode {
    fn finish<T>(mut self, result: io::Result<T>) -> io::Result<T> {
        if let Some(restore) = self.0 {
            if let Err(error) = restore() {
                let message = format!("failed to restore terminal: {error}");
                return Err(io::Error::other(match result {
                    Ok(_) => message,
                    Err(query) => format!("{query}; {message}"),
                }));
            }
            self.0 = None;
        }
        result
    }
}

impl Drop for RawMode {
    fn drop(&mut self) {
        // Retry a failed restore, and cover unwinding during the query.
        if let Some(restore) = self.0 {
            restore().ok();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn requires_the_same_terminal_node() {
        let input = (1, 2, 3);
        assert!(require_same_terminal(input, input).is_ok());
        for other in [(4, 2, 3), (1, 4, 3), (1, 2, 4)] {
            assert!(require_same_terminal(input, other).is_err());
        }
    }

    #[test]
    fn restore_failure_surfaces_even_when_the_query_failed() {
        for result in [Ok(()), Err(io::Error::other("query failed"))] {
            let failed = result.is_err();
            let raw = RawMode(Some(|| Err(io::Error::other("restore failed"))));
            let error = raw.finish(result).expect_err("restore failure").to_string();
            assert!(error.contains("restore failed"));
            assert_eq!(error.contains("query failed"), failed);
        }
    }
}
