//! A wait for entries to appear in one directory, through inotify, alongside
//! one input descriptor whose readability or close also ends the wait.

use std::ffi::OsStr;
use std::io;
use std::os::fd::{AsRawFd as _, FromRawFd as _, OwnedFd, RawFd};
use std::os::unix::ffi::OsStrExt as _;
use std::path::Path;
use std::time::Instant;

use crate::child_io::{Wait, read_fd};

/// What ended a [`DirectoryWatch::wait`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DirectoryWake {
    /// A watched event occurred, or the inotify queue overflowed.
    Changed,
    /// The directory was removed, moved, or its watch was retired. Rebuild
    /// the watch on the pathname before waiting again.
    Invalidated,
    /// The input descriptor is readable or closed.
    Input,
    /// The wait ran out.
    TimedOut,
}

/// An inotify watch on one directory for entries created, moved in, or whose
/// attributes changed. A socket bound in the directory counts as created.
/// The bridge waits for socket appearance. Content writes, deletion and
/// moves out of the directory do not signal appearance.
/// The directory's own removal or move retires the watch, which a wait reports as
/// [`DirectoryWake::Invalidated`]; a retired watch never wakes again.
pub struct DirectoryWatch {
    fd: OwnedFd,
}

impl DirectoryWatch {
    /// Watches `dir`, which must exist.
    pub fn new(dir: &Path) -> io::Result<Self> {
        let path = std::ffi::CString::new(dir.as_os_str().as_bytes())
            .map_err(|error| io::Error::new(io::ErrorKind::InvalidInput, error))?;
        // SAFETY: inotify_init1 takes only flags and returns a new descriptor
        // or -1.
        let raw = unsafe { libc::inotify_init1(libc::IN_NONBLOCK | libc::IN_CLOEXEC) };
        if raw < 0 {
            return Err(io::Error::last_os_error());
        }
        // SAFETY: `raw` is a descriptor this call just opened and owns alone.
        let fd = unsafe { OwnedFd::from_raw_fd(raw) };
        // SAFETY: `path` is a NUL-terminated string that lives for the call.
        let watch = unsafe {
            libc::inotify_add_watch(
                fd.as_raw_fd(),
                path.as_ptr(),
                libc::IN_CREATE
                    | libc::IN_MOVED_TO
                    | libc::IN_ATTRIB
                    | libc::IN_ONLYDIR
                    | libc::IN_DELETE_SELF
                    | libc::IN_MOVE_SELF,
            )
        };
        if watch < 0 {
            return Err(io::Error::last_os_error());
        }
        Ok(Self { fd })
    }

    /// Waits for a watched event, readable or closed input, or timeout.
    /// Each poll consumes at most one batch. More events can remain queued.
    pub fn wait(&self, input: RawFd, wait: impl Into<Wait>) -> io::Result<DirectoryWake> {
        self.wait_inner(input, wait.into(), None)
    }

    /// Waits until `entry_name` appears or changes attributes, `input` is readable
    /// or closed, or `wait` passes. Events for other names are drained without
    /// ending the wait. An inotify queue overflow ends the wait because the
    /// named event may have been lost.
    pub fn wait_for_entry(
        &self,
        input: RawFd,
        entry_name: &OsStr,
        wait: impl Into<Wait>,
    ) -> io::Result<DirectoryWake> {
        self.wait_inner(input, wait.into(), Some(entry_name))
    }

    fn wait_inner(
        &self,
        input: RawFd,
        wait: Wait,
        entry_name: Option<&OsStr>,
    ) -> io::Result<DirectoryWake> {
        wait_with(wait, poll_clock, |remaining| {
            self.poll_once(input, entry_name, remaining)
        })
    }

    fn poll_once(
        &self,
        input: RawFd,
        entry_name: Option<&OsStr>,
        wait: Wait,
    ) -> io::Result<Option<DirectoryWake>> {
        let mut descriptors = [
            libc::pollfd {
                fd: self.fd.as_raw_fd(),
                events: libc::POLLIN,
                revents: 0,
            },
            libc::pollfd {
                fd: input,
                events: libc::POLLIN,
                revents: 0,
            },
        ];
        // SAFETY: both descriptors live on this stack frame for the call,
        // and the array has the two entries the count names.
        let ready = unsafe { libc::poll(descriptors.as_mut_ptr(), 2, wait.poll_millis()) };
        if ready < 0 {
            return Err(io::Error::last_os_error());
        }
        if ready == 0 {
            // poll_millis may have rounded down or capped a long timeout.
            return Ok(None);
        }
        if descriptors[1].revents != 0 {
            return Ok(Some(DirectoryWake::Input));
        }
        read_batch(entry_name, |buffer| read_fd(self.fd.as_raw_fd(), buffer))
    }
}

fn read_batch(
    entry_name: Option<&OsStr>,
    read: impl FnOnce(&mut [u8]) -> io::Result<usize>,
) -> io::Result<Option<DirectoryWake>> {
    let mut buffer = [0_u8; crate::limits::DIRECTORY_WATCH_READ_BYTES];
    let len = read(&mut buffer)?;
    if len == 0 {
        return Err(io::ErrorKind::UnexpectedEof.into());
    }
    let (changed, invalidated) = directory_events(&buffer[..len], entry_name)?;
    Ok(if invalidated {
        Some(DirectoryWake::Invalidated)
    } else if changed || entry_name.is_none() {
        Some(DirectoryWake::Changed)
    } else {
        None
    })
}

/// One poll and at most one nonblocking read per turn, even under constant
/// unrelated traffic. Retry both syscalls through poll so input gets priority.
fn wait_with(
    wait: Wait,
    now: impl Fn() -> Instant,
    mut poll_and_read: impl FnMut(Wait) -> io::Result<Option<DirectoryWake>>,
) -> io::Result<DirectoryWake> {
    let deadline = match wait {
        Wait::Forever => None,
        Wait::Now => Some(now()),
        Wait::After(duration) => Some(now().checked_add(duration).ok_or_else(|| {
            io::Error::new(
                io::ErrorKind::InvalidInput,
                "directory wait deadline overflow",
            )
        })?),
    };
    let mut remaining = wait;
    loop {
        match poll_and_read(remaining) {
            Ok(Some(wake)) => return Ok(wake),
            Ok(None) => {}
            Err(error)
                if matches!(
                    error.kind(),
                    io::ErrorKind::Interrupted | io::ErrorKind::WouldBlock
                ) => {}
            Err(error) => return Err(error),
        }
        if let Some(deadline) = deadline {
            let left = deadline.saturating_duration_since(now());
            if left.is_zero() {
                return Ok(DirectoryWake::TimedOut);
            }
            remaining = Wait::After(left);
        }
    }
}

/// The clock a [`DirectoryWatch`] wait measures its deadline on.
fn poll_clock() -> Instant {
    // clock-io-ok: the deadline bounds a real poll of inotify and the input.
    Instant::now()
}

/// The entry-change and watch-retirement flags of one inotify batch. An
/// overflow counts as a change; every record is examined so an earlier socket
/// event cannot hide a later retirement. Inotify returns whole records; the
/// byte parser still checks each bound before inspecting the variable-length
/// name so a malformed buffer cannot panic. The record layout is the kernel's
/// `struct inotify_event`, read through libc's definition of it.
fn directory_events(events: &[u8], entry_name: Option<&OsStr>) -> io::Result<(bool, bool)> {
    const HEADER_BYTES: usize = std::mem::size_of::<libc::inotify_event>();
    const MASK_OFFSET: usize = std::mem::offset_of!(libc::inotify_event, mask);
    const NAME_LENGTH_OFFSET: usize = std::mem::offset_of!(libc::inotify_event, len);
    const FIELD_BYTES: usize = std::mem::size_of::<u32>();
    let mut offset = 0;
    let wanted = entry_name.map(OsStr::as_bytes);
    let mut changed = false;
    let mut invalidated = false;
    while offset < events.len() {
        let header_end = offset.checked_add(HEADER_BYTES).ok_or_else(|| {
            io::Error::new(io::ErrorKind::InvalidData, "inotify event header overflow")
        })?;
        if header_end > events.len() {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "inotify event header is truncated",
            ));
        }
        let mask = u32::from_ne_bytes(
            events[offset + MASK_OFFSET..offset + MASK_OFFSET + FIELD_BYTES]
                .try_into()
                .map_err(|_| io::Error::new(io::ErrorKind::InvalidData, "invalid inotify mask"))?,
        );
        changed |= mask & libc::IN_Q_OVERFLOW != 0;
        invalidated |= mask & (libc::IN_IGNORED | libc::IN_DELETE_SELF | libc::IN_MOVE_SELF) != 0;
        let raw_name_length = u32::from_ne_bytes(
            events[offset + NAME_LENGTH_OFFSET..offset + NAME_LENGTH_OFFSET + FIELD_BYTES]
                .try_into()
                .map_err(|_| {
                    io::Error::new(io::ErrorKind::InvalidData, "invalid inotify name length")
                })?,
        );
        let name_length = usize::try_from(raw_name_length).map_err(|_| {
            io::Error::new(
                io::ErrorKind::InvalidData,
                "inotify name length is too large",
            )
        })?;
        let event_end = header_end.checked_add(name_length).ok_or_else(|| {
            io::Error::new(io::ErrorKind::InvalidData, "inotify event length overflow")
        })?;
        if event_end > events.len() {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "inotify event name is truncated",
            ));
        }
        if name_length > 0 {
            let name = &events[header_end..event_end];
            let name = &name[..name
                .iter()
                .position(|byte| *byte == 0)
                .unwrap_or(name.len())];
            changed |= wanted.is_none_or(|wanted| name == wanted);
        }
        offset = event_end;
    }
    Ok((changed, invalidated))
}

#[cfg(test)]
fn contains_entry_event(events: &[u8], entry_name: &OsStr) -> io::Result<bool> {
    directory_events(events, Some(entry_name)).map(|(changed, _)| changed)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::{Duration, Instant};

    fn raw(stream: &std::os::unix::net::UnixStream) -> RawFd {
        std::os::fd::AsRawFd::as_raw_fd(stream)
    }

    #[test]
    fn a_socket_bound_in_the_directory_wakes_the_watch() {
        let scratch = shepr_test_support::ScratchDir::new("dir-watch-socket");
        let watch = DirectoryWatch::new(scratch.path()).expect("watch the scratch directory");
        let (input, _input_peer) =
            std::os::unix::net::UnixStream::pair().expect("an input that stays open");
        let socket = scratch.socket_root().join("server.sock");
        let binder = std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(100));
            std::os::unix::net::UnixListener::bind(&socket).expect("bind the test socket")
        });
        let started = Instant::now();
        let wake = watch
            .wait(raw(&input), Duration::from_secs(30))
            .expect("the watch waits");
        let _listener = binder.join().expect("the binder finishes");
        assert_eq!(wake, DirectoryWake::Changed);
        assert!(started.elapsed() < Duration::from_secs(10));
    }

    fn inotify_event(mask: u32, name: &[u8]) -> Vec<u8> {
        const HEADER_BYTES: usize = 16;
        let name_length = if name.is_empty() {
            0
        } else {
            (name.len() + 1 + 3) & !3
        };
        let mut event = vec![0; HEADER_BYTES + name_length];
        event[4..8].copy_from_slice(&mask.to_ne_bytes());
        event[12..16].copy_from_slice(
            &u32::try_from(name_length)
                .expect("test name length fits")
                .to_ne_bytes(),
        );
        event[HEADER_BYTES..HEADER_BYTES + name.len()].copy_from_slice(name);
        event
    }

    #[test]
    fn named_event_parser_ignores_other_names_and_treats_overflow_as_a_change() {
        let unrelated = inotify_event(libc::IN_CREATE, b"unrelated");
        assert!(
            !contains_entry_event(&unrelated, OsStr::new("server.sock"))
                .expect("parse unrelated event")
        );
        let target = inotify_event(libc::IN_MOVED_TO, b"server.sock");
        assert!(
            contains_entry_event(&target, OsStr::new("server.sock")).expect("parse target event")
        );
        let overflow = inotify_event(libc::IN_Q_OVERFLOW, b"");
        assert!(
            contains_entry_event(&overflow, OsStr::new("server.sock"))
                .expect("parse overflow event")
        );
    }

    #[test]
    fn directory_retirement_is_reported_even_when_filtering_for_a_socket() {
        let scratch = shepr_test_support::ScratchDir::new("watch-retired");
        let dir = scratch.join("runtime");
        std::fs::create_dir(&dir).expect("directory");
        let watch = DirectoryWatch::new(&dir).expect("watch");
        let (input, _peer) = std::os::unix::net::UnixStream::pair().expect("open input");
        std::fs::remove_dir(&dir).expect("remove watched directory");
        assert_eq!(
            watch
                .wait_for_entry(
                    raw(&input),
                    OsStr::new("server.sock"),
                    Duration::from_secs(1)
                )
                .expect("retired watch wakes"),
            DirectoryWake::Invalidated
        );
        let mut events = inotify_event(libc::IN_CREATE, b"server.sock");
        events.extend(inotify_event(libc::IN_IGNORED, b""));
        assert_eq!(
            directory_events(&events, Some(OsStr::new("server.sock"))).expect("parse whole batch"),
            (true, true)
        );
    }

    #[test]
    fn deleting_an_entry_is_not_an_appearance() {
        let scratch = shepr_test_support::ScratchDir::new("watch-delete");
        let file = scratch.join("entry");
        std::fs::write(&file, b"").expect("create entry");
        let watch = DirectoryWatch::new(scratch.path()).expect("watch");
        let (input, _peer) = std::os::unix::net::UnixStream::pair().expect("open input");
        std::fs::remove_file(file).expect("delete entry");
        assert_eq!(
            watch.wait(raw(&input), Wait::Now).expect("poll"),
            DirectoryWake::TimedOut
        );
    }

    #[test]
    fn interrupts_and_unrelated_batches_share_one_deadline() {
        let start = Instant::now();
        let now = std::cell::Cell::new(start);
        let tick = Duration::from_secs(1);
        let unrelated = inotify_event(libc::IN_CREATE, b"other");
        let mut polls = Vec::new();
        let wake = wait_with(
            Wait::After(tick * 3),
            || now.get(),
            |remaining| {
                polls.push(remaining);
                now.set(now.get() + tick);
                if polls.len() == 1 {
                    return Err(io::ErrorKind::Interrupted.into());
                }
                assert!(polls.len() <= 3);
                read_batch(Some(OsStr::new("server.sock")), |buffer| {
                    buffer[..unrelated.len()].copy_from_slice(&unrelated);
                    Ok(unrelated.len())
                })
            },
        );
        assert_eq!(wake.expect("wait"), DirectoryWake::TimedOut);
        assert_eq!(polls, [3, 2, 1].map(|n| Wait::After(tick * n)));
        assert_eq!(
            wait_with(Wait::After(Duration::MAX), || start, |_| unreachable!())
                .expect_err("overflow")
                .kind(),
            io::ErrorKind::InvalidInput
        );
    }

    #[test]
    fn forever_repolls_for_input_after_interrupt_and_unrelated_batch() {
        let mut turns = [
            Err(io::ErrorKind::Interrupted.into()),
            read_batch(None, |_| Err(io::ErrorKind::Interrupted.into())),
            Ok(None),
            Ok(Some(DirectoryWake::Input)),
        ]
        .into_iter();
        let wake = wait_with(Wait::Forever, poll_clock, |wait| {
            assert_eq!(wait, Wait::Forever);
            turns.next().expect("no extra poll")
        });
        assert_eq!(wake.expect("wait"), DirectoryWake::Input);
    }

    #[test]
    fn a_closed_input_ends_the_wait() {
        let scratch = shepr_test_support::ScratchDir::new("dir-watch-input");
        let watch = DirectoryWatch::new(scratch.path()).expect("watch the scratch directory");
        let (input, peer) = std::os::unix::net::UnixStream::pair().expect("an input pair");
        drop(peer);
        let wake = watch
            .wait(raw(&input), Duration::from_secs(30))
            .expect("the watch waits");
        assert_eq!(wake, DirectoryWake::Input);
    }

    #[test]
    fn a_missing_directory_cannot_be_watched() {
        let scratch = shepr_test_support::ScratchDir::new("dir-watch-missing");
        assert!(DirectoryWatch::new(&scratch.join("absent")).is_err());
    }
}
