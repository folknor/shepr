use std::io::{self, BufRead, Write};
use std::time::Instant;

use shepr_platform::ipc::LocalStream;

/// Only a complete line can authorize dispatch or confirm a result.
pub(crate) fn read(reader: impl BufRead, limit: usize) -> io::Result<Option<Vec<u8>>> {
    let mut bytes = Vec::new();
    reader
        .take(limit as u64 + 1)
        .read_until(b'\n', &mut bytes)?;
    if bytes.is_empty() {
        return Ok(None);
    }
    if bytes.last() == Some(&b'\n') {
        bytes.pop();
        return Ok(Some(bytes));
    }
    if bytes.len() > limit {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "API line too large",
        ));
    }
    // The peer went away part way, which callers treat like any lost answer.
    Err(io::Error::new(
        io::ErrorKind::UnexpectedEof,
        "connection closed inside an API line",
    ))
}

pub(crate) fn write(
    stream: &mut LocalStream,
    line: &str,
    limit: usize,
    deadline: Instant,
) -> io::Result<()> {
    if line.len() > limit {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "API line too large",
        ));
    }
    write_until(line.as_bytes(), deadline, |bytes, timeout| {
        stream.set_write_timeout(Some(timeout))?;
        stream.write(bytes)
    })
}

fn write_until(
    line: &[u8],
    deadline: Instant,
    mut send: impl FnMut(&[u8], std::time::Duration) -> io::Result<usize>,
) -> io::Result<()> {
    for mut bytes in [line, b"\n".as_slice()] {
        while !bytes.is_empty() {
            // clock-io-ok: partial progress and interrupts share the socket deadline.
            let remaining = deadline.saturating_duration_since(Instant::now());
            if remaining.is_zero() {
                return Err(io::ErrorKind::TimedOut.into());
            }
            match send(bytes, remaining) {
                Ok(0) => return Err(io::ErrorKind::WriteZero.into()),
                Ok(count) => bytes = &bytes[count..],
                Err(err) if err.kind() == io::ErrorKind::Interrupted => continue,
                Err(err) => return Err(err),
            }
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    #[test]
    fn a_timeout_setup_failure_aborts_before_retry() {
        // clock-io-ok: exercise the socket option failure with a live budget.
        let deadline = Instant::now() + Duration::from_secs(1);
        let result = write_until(b"x", deadline, |_, _| {
            Err(io::ErrorKind::InvalidInput.into())
        });
        assert_eq!(
            result.expect_err("setup").kind(),
            io::ErrorKind::InvalidInput
        );
    }

    #[test]
    fn only_the_terminator_is_outside_the_budget() {
        assert_eq!(read(&b"abc\n"[..], 3).expect("line"), Some(b"abc".to_vec()));
        for (line, kind) in [
            (b"abc".as_slice(), io::ErrorKind::UnexpectedEof),
            (b"abcd\n", io::ErrorKind::InvalidData),
        ] {
            assert_eq!(read(line, 3).expect_err("invalid line").kind(), kind);
        }
    }

    #[test]
    fn partial_progress_cannot_renew_the_newline_budget() {
        let mut calls = 0;
        // clock-io-ok: simulate a slow socket write consuming the budget.
        let deadline = Instant::now() + Duration::from_millis(100);
        let result = write_until(b"ab", deadline, |_, remaining| {
            calls += 1;
            if calls == 2 {
                std::thread::sleep(remaining);
            }
            Ok(1)
        });
        assert_eq!(
            result.expect_err("deadline").kind(),
            io::ErrorKind::TimedOut
        );
        assert_eq!(calls, 2);
    }
}
