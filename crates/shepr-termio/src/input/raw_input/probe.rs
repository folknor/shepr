//! Synchronous host probes. DA1 ends collection, but a host may answer out of
//! order or omit replies. Finish the current read so the client keeps typed
//! input and strips late keyboard replies without trusting their flags.

use std::fs::File;
use std::io::{self, Write};
use std::os::fd::{AsRawFd, RawFd};
use std::time::{Duration, Instant};

use shepr_term::host::TerminalTheme;

use super::{
    BRACKETED_PASTE_END, BRACKETED_PASTE_START, ControlStringFamily, ESC,
    HostKeyboardProbeResponse, HostKeyboardProbeResponses, control_string_family,
    control_string_terminator_for_family, parse_default_color_response,
    parse_host_keyboard_probe_response, parse_palette_color_response,
};
use crate::limits::PROBE_READ_BYTES;

#[derive(Default)]
enum Frame {
    #[default]
    Text,
    Escape,
    Csi(usize),
    String(usize, ControlStringFamily),
    Paste,
}

/// The input buffer doubles as storage for the current incomplete frame.
/// Only a confirmed keyboard or DA1 reply is removed from it.
#[derive(Default)]
pub struct Probe {
    frame: Frame,
    input: Vec<u8>,
    pub responses: HostKeyboardProbeResponses,
}

#[derive(Debug, PartialEq, Eq)]
pub enum End {
    DeviceAttributes,
    Timeout,
    InputLimit,
}

impl Probe {
    pub fn into_input(self) -> Vec<u8> {
        self.input
    }

    pub fn push(&mut self, bytes: &[u8], mut osc: impl FnMut(&str)) {
        for &byte in bytes {
            self.input.push(byte);
            let end = self.input.len();
            self.frame = match self.frame {
                Frame::Paste if self.input.ends_with(BRACKETED_PASTE_END) => Frame::Text,
                Frame::Paste => Frame::Paste,
                Frame::String(start, family) => {
                    // Only the last two bytes can contain a newly finished BEL or ST.
                    let tail = &self.input[end - 2..];
                    if control_string_terminator_for_family(tail, family).is_none() {
                        continue;
                    }
                    if family == ControlStringFamily::Osc
                        && !self.responses.primary_device_attributes
                        && let Ok(sequence) = std::str::from_utf8(&self.input[start..])
                    {
                        osc(sequence);
                    }
                    Frame::Text
                }
                _ if byte == ESC => Frame::Escape,
                Frame::Escape if byte == b'[' => Frame::Csi(end - 2),
                Frame::Escape => match control_string_family(&self.input[end - 2..]) {
                    Some(family) => Frame::String(end - 2, family),
                    None => Frame::Text,
                },
                Frame::Csi(start) if (0x40..=0x7e).contains(&byte) => self.finish_csi(start),
                Frame::Csi(start) => Frame::Csi(start),
                Frame::Text => Frame::Text,
            };
        }
    }

    fn finish_csi(&mut self, start: usize) -> Frame {
        let sequence = &self.input[start..];
        if sequence == BRACKETED_PASTE_START {
            return Frame::Paste;
        }
        let Some(reply) = parse_host_keyboard_probe_response(sequence) else {
            return Frame::Text;
        };
        self.input.truncate(start);
        if !self.responses.primary_device_attributes {
            match reply {
                HostKeyboardProbeResponse::Flags(flags) => self.responses.flags = Some(flags),
                HostKeyboardProbeResponse::PrimaryDeviceAttributes => {
                    self.responses.primary_device_attributes = true;
                }
            }
        }
        Frame::Text
    }

    /// Bypass StdinLock's shared buffer so poll and read see the same bytes.
    pub fn read_keyboard(&mut self, timeout: Duration, limit: usize) -> io::Result<End> {
        let fd = io::stdin().as_raw_fd();
        self.read(
            Instant::now() + timeout,
            limit,
            Instant::now,
            reader(fd),
            |_| {},
        )
    }

    fn read(
        &mut self,
        deadline: Instant,
        mut left: usize,
        now: impl Fn() -> Instant,
        mut receive: impl FnMut(Duration, &mut [u8]) -> io::Result<usize>,
        mut osc: impl FnMut(&str),
    ) -> io::Result<End> {
        let mut scratch = [0; PROBE_READ_BYTES];
        while left != 0 {
            let Some(wait) = shepr_platform::remaining_until(deadline, now()) else {
                return Ok(End::Timeout);
            };
            let len = left.min(scratch.len());
            match receive(wait, &mut scratch[..len]) {
                Ok(0) => return Err(io::ErrorKind::UnexpectedEof.into()),
                Ok(n) => {
                    left -= n;
                    self.push(&scratch[..n], &mut osc);
                    if self.responses.primary_device_attributes {
                        return Ok(End::DeviceAttributes);
                    }
                }
                Err(error) if retry(&error) => continue,
                Err(error) => return Err(error),
            }
        }
        Ok(End::InputLimit)
    }
}

fn retry(error: &io::Error) -> bool {
    matches!(
        error.kind(),
        io::ErrorKind::Interrupted | io::ErrorKind::WouldBlock
    )
}

fn reader(fd: RawFd) -> impl FnMut(Duration, &mut [u8]) -> io::Result<usize> {
    move |wait, buffer| {
        if !shepr_platform::poll_fd_readable(fd, wait)? {
            // poll rounds to milliseconds. Check the deadline again.
            return Err(io::ErrorKind::WouldBlock.into());
        }
        shepr_platform::read_fd(fd, buffer)
    }
}

/// Use a private open file description so nonblocking mode cannot leak to
/// the invoking shell. File writes are unbuffered.
pub fn query_theme(
    mut terminal: File,
    timeout: Duration,
    limit: usize,
) -> io::Result<(TerminalTheme, End)> {
    let fd = terminal.as_raw_fd();
    shepr_platform::set_nonblocking(fd)?;
    let deadline = Instant::now() + timeout;
    let mut query = crate::host_term::theme::host_terminal_theme_query_sequence().into_bytes();
    query.extend_from_slice(shepr_term::seq::PRIMARY_DEVICE_ATTRIBUTES_QUERY);
    send(&query, deadline, Instant::now, |wait, bytes| {
        if !shepr_platform::poll_fd_writable(fd, wait)? {
            return Err(io::ErrorKind::WouldBlock.into());
        }
        terminal.write(bytes)
    })?;
    let result = collect_theme(deadline, limit, Instant::now, reader(fd));
    drop(terminal);
    result
}

fn send(
    mut bytes: &[u8],
    deadline: Instant,
    now: impl Fn() -> Instant,
    mut write: impl FnMut(Duration, &[u8]) -> io::Result<usize>,
) -> io::Result<()> {
    while !bytes.is_empty() {
        let wait = shepr_platform::remaining_until(deadline, now()).ok_or_else(|| {
            io::Error::new(io::ErrorKind::TimedOut, "terminal query write timed out")
        })?;
        match write(wait, bytes) {
            Ok(0) => return Err(io::ErrorKind::WriteZero.into()),
            Ok(n) => bytes = &bytes[n..],
            Err(error) if retry(&error) => continue,
            Err(error) => return Err(error),
        }
    }
    Ok(())
}

fn collect_theme(
    deadline: Instant,
    limit: usize,
    now: impl Fn() -> Instant,
    receive: impl FnMut(Duration, &mut [u8]) -> io::Result<usize>,
) -> io::Result<(TerminalTheme, End)> {
    let mut theme = TerminalTheme::default();
    let end = Probe::default().read(deadline, limit, now, receive, |sequence| {
        if let Some((kind, color)) = parse_default_color_response(sequence) {
            theme = theme.with_color(kind, color);
        } else if let Some((index, color)) = parse_palette_color_response(sequence) {
            theme = theme.with_palette_color(index, color);
        }
    })?;
    Ok((theme, end))
}

#[cfg(test)]
mod tests {
    use std::cell::Cell;

    use super::*;
    use shepr_term::RgbColor;

    #[test]
    fn fragmented_colours_ignore_paste_strings_empty_da_and_late_replies() {
        let opaque = b"\x1b[200~\x1b]11;#ffffff\x07\x1b[?1c\x1b[201~\
            \x1bP\x1b]10;#ffffff\x07\x1b[?2c\x1b\\\
            \x1b_\x1b[?3c\x1b\\\x1b^\x1b[?4c\x1b\\\x1bX\x1b[?5c\x1b\\\
            \x1b]0;\x1b[?6c\x07\x1b[?c\x1b[?1:2c";
        let replies = b"\x1b]11;rgb:1e1e/1e1e/2e2e\x1b\\\x1b]10;#cdd6f4\x07\
            \x1b]4;2;rgb:a6a6/e3e3/a1a1\x1b\\\x1b[?62;22c";
        let late = b"\x1b]11;#ffffff\x07";
        let stream = [opaque.as_slice(), replies, late].concat();
        let now = Instant::now();
        for size in 1..=stream.len() {
            let mut chunks = stream.chunks(size);
            let (theme, end) = collect_theme(
                now + Duration::from_secs(1),
                stream.len(),
                || now,
                |_, buf| {
                    let chunk = chunks.next().expect("DA1 in stream");
                    buf[..chunk.len()].copy_from_slice(chunk);
                    Ok(chunk.len())
                },
            )
            .expect("replies");
            assert_eq!(end, End::DeviceAttributes);
            assert_eq!(
                theme.background,
                Some(RgbColor {
                    r: 30,
                    g: 30,
                    b: 46
                })
            );
            assert_eq!(
                theme.foreground,
                Some(RgbColor {
                    r: 205,
                    g: 214,
                    b: 244
                })
            );
            assert_eq!(
                theme.palette[2],
                Some(RgbColor {
                    r: 166,
                    g: 227,
                    b: 161
                })
            );
        }
        let mut probe = Probe::default();
        for byte in opaque.chunks(1) {
            probe.push(byte, |osc| {
                assert!(parse_default_color_response(osc).is_none());
            });
        }
        assert!(!probe.responses.primary_device_attributes);
        assert_eq!(probe.into_input(), opaque);
    }

    #[test]
    fn deadline_keeps_only_complete_colours_without_da() {
        let start = Instant::now();
        let deadline = start + Duration::from_secs(1);
        let now = Cell::new(start);
        let (theme, end) = collect_theme(
            deadline,
            PROBE_READ_BYTES,
            || now.get(),
            |_, buf| {
                let bytes = b"\x1b]11;#123456\x07\x1b]10;rgb:1e1e/1e";
                buf[..bytes.len()].copy_from_slice(bytes);
                now.set(deadline);
                Ok(bytes.len())
            },
        )
        .expect("partial theme");
        assert_eq!(end, End::Timeout);
        assert!(theme.background.is_some());
        assert_eq!(theme.foreground, None);
    }

    #[test]
    fn endless_consumed_replies_still_use_the_entire_input_budget() {
        let flags = b"\x1b[?7u";
        let now = Instant::now();
        let mut probe = Probe::default();
        let mut total = 0;
        let end = probe
            .read(
                now + Duration::from_secs(1),
                flags.len() * 10 + 1,
                || now,
                |_, buf| {
                    let n = flags.len().min(buf.len());
                    buf[..n].copy_from_slice(&flags[..n]);
                    total += n;
                    Ok(n)
                },
                |_| {},
            )
            .expect("bounded");
        assert_eq!(end, End::InputLimit);
        assert_eq!(total, flags.len() * 10 + 1);
        assert_eq!(probe.into_input(), b"\x1b");
    }

    #[test]
    fn eof_and_io_failures_are_errors() {
        let now = Instant::now();
        let deadline = now + Duration::from_secs(1);
        for (result, expected) in [
            (Ok(0), io::ErrorKind::UnexpectedEof),
            (Err(io::ErrorKind::BrokenPipe), io::ErrorKind::BrokenPipe),
        ] {
            let error = collect_theme(deadline, 8, || now, |_, _| result.map_err(Into::into))
                .expect_err("read failed");
            assert_eq!(error.kind(), expected);
        }
        let error = send(
            b"query",
            deadline,
            || now,
            |_, _| Err(io::ErrorKind::BrokenPipe.into()),
        )
        .expect_err("write failed");
        assert_eq!(error.kind(), io::ErrorKind::BrokenPipe);
    }

    #[test]
    fn a_stalled_partial_write_keeps_the_original_deadline() {
        let start = Instant::now();
        let deadline = start + Duration::from_secs(1);
        let now = Cell::new(start);
        let error = send(
            b"query",
            deadline,
            || now.get(),
            |_, bytes| {
                if bytes == b"query" {
                    return Ok(2);
                }
                assert_eq!(bytes, b"ery");
                now.set(deadline);
                Err(io::ErrorKind::WouldBlock.into())
            },
        )
        .expect_err("timeout");
        assert_eq!(error.kind(), io::ErrorKind::TimedOut);
    }
}
