use std::collections::VecDeque;
use std::io::{ErrorKind, Read, Write};

use std::os::unix::net::UnixStream;
use std::path::Path;
use std::time::{Duration, Instant};

use anyhow::{Context, Result, bail};

use super::SERVER_LIMIT;
use super::discover::Server;
use super::dispatch::{Event, Phase};
use super::wire::{self, Command, Message, Reader, Sequence, Writer};

use crate::limits::{MAX_FRAME, MAX_PENDING_MESSAGES, READ_BYTES};

/// A connection to the sound server, used for one stream at most.
pub(crate) struct Connection {
    // Discovery, login, enumeration and stream creation spend one budget.
    pub(super) setup_deadline: Instant,
    socket: UnixStream,
    sequence: Sequence,
    /// One read can contain several frames and part of the next.
    buffer: Vec<u8>,
    cursor: usize,
    /// Messages that came while a request waited for its answer.
    pending: VecDeque<Message>,
}

impl std::fmt::Debug for Connection {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Connection").finish_non_exhaustive()
    }
}

impl Connection {
    /// Connect and authenticate within the sound server setup budget.
    pub(crate) fn open() -> Result<Self> {
        Self::open_with(|_| Ok(()))
    }

    /// Expose the socket before authentication so a worker can be interrupted.
    pub(crate) fn open_with(on_connect: impl FnOnce(&UnixStream) -> Result<()>) -> Result<Self> {
        let deadline = Instant::now() + SERVER_LIMIT;
        let server = Server::discover()?;
        let mut failures = Vec::new();
        for path in &server.paths {
            if Instant::now() >= deadline {
                return Err(anyhow::anyhow!("Sound server discovery timed out"));
            }
            match shepr_platform::ipc::connect_pulse(path) {
                Ok(socket) => {
                    on_connect(&socket)?;
                    return Self::login(socket, path, &server, deadline);
                }
                Err(e) => failures.push(format!("{}: {e}", path.display())),
            }
        }
        Err(anyhow::anyhow!(
            "No PulseAudio or PipeWire (pipewire-pulse) server found. Tried {}",
            failures.join("; ")
        ))
    }

    /// Say where it failed and with which cookies. Why is in the causes: no
    /// answer in time, a protocol that is too old, or a refusal.
    pub(super) fn login(
        socket: UnixStream,
        path: &Path,
        server: &Server,
        deadline: Instant,
    ) -> Result<Self> {
        Self::handshake(socket, &server.cookie, deadline).map_err(|e| {
            let cookies: Vec<_> = server
                .cookie_paths
                .iter()
                .map(|cookie| cookie.display().to_string())
                .collect();
            let cookies = if cookies.is_empty() {
                "none".to_owned()
            } else {
                cookies.join(", ")
            };
            e.context(format!(
                "The handshake with the sound server at {} failed (cookie paths tried: {cookies})",
                path.display()
            ))
        })
    }

    pub(super) fn handshake(socket: UnixStream, cookie: &[u8], deadline: Instant) -> Result<Self> {
        let mut connection = Self {
            setup_deadline: deadline,
            socket,
            sequence: Sequence(0),
            buffer: Vec::new(),
            cursor: 0,
            pending: VecDeque::new(),
        };
        // The flags for shared memory stay off, so audio comes over the socket.
        let reply = connection.request(deadline, Command::Auth, |w| {
            w.u32(wire::VERSION).blob(cookie)
        })?;
        let version = Reader(&reply).only_u32()? & 0xffff;
        if version < wire::VERSION {
            return Err(anyhow::anyhow!(
                "The sound server is too old: its protocol version is {version}"
            ));
        }
        let pid = std::process::id().to_string();
        // Stable routing keys. Changing either can lose the server's saved
        // volume and route, even if the executable itself is renamed.
        let reply = connection.request(deadline, Command::SetClientName, |w| {
            w.properties(&[
                ("application.name", "shepr"),
                ("application.process.id", &pid),
                ("application.process.binary", "shepr-gui"),
            ])
        })?;
        Reader(&reply).only_u32()?; // client index
        Ok(connection)
    }

    pub(super) fn next(&mut self, deadline: Instant, phase: Phase) -> Result<Option<Event>> {
        loop {
            let message = if !phase.setting_up() && !self.pending.is_empty() {
                if self.time_left(deadline).is_none() {
                    return Ok(None);
                }
                self.pending.pop_front()
            } else {
                self.receive(deadline)?
            };
            let Some(message) = message else {
                return Ok(None);
            };
            if phase.defer(&message) {
                if self.pending.len() >= MAX_PENDING_MESSAGES
                    || message_bytes(&message)
                        + self.pending.iter().map(message_bytes).sum::<usize>()
                        > MAX_FRAME
                {
                    return Err(anyhow::anyhow!(
                        "Too many messages queued while waiting for the sound server"
                    ));
                }
                self.pending.push_back(message);
            } else if let Some(event) = phase.dispatch(message)? {
                return Ok(Some(event));
            }
        }
    }

    // At handover and release, inspect all complete frames already read,
    // without waiting for another byte. Keep early audio in wire order.
    pub(super) fn validate_buffered(&mut self, channel: wire::Channel) -> Result<()> {
        let phase = Phase::Record(channel);
        let mut audio = VecDeque::new();
        while let Some(message) = self.pending.pop_front() {
            if let Some(Event::Audio(bytes)) = phase.dispatch(message)? {
                audio.push_back(Message::Audio { channel, bytes });
            }
        }
        while let Some(message) = wire::read_frame(&self.buffer, &mut self.cursor)? {
            if let Some(Event::Audio(bytes)) = phase.dispatch(message)? {
                audio.push_back(Message::Audio { channel, bytes });
            }
        }
        self.pending = audio;
        Ok(())
    }

    fn time_left(&self, deadline: Instant) -> Option<Duration> {
        deadline
            .checked_duration_since(Instant::now())
            .filter(|left| !left.is_zero())
    }

    fn receive(&mut self, deadline: Instant) -> Result<Option<Message>> {
        loop {
            let Some(left) = self.time_left(deadline) else {
                return Ok(None);
            };
            if let Some(message) = wire::read_frame(&self.buffer, &mut self.cursor)? {
                return Ok(Some(message));
            }
            self.buffer.drain(..self.cursor);
            self.cursor = 0;
            self.socket.set_read_timeout(Some(left))?;
            let mut chunk = [0; READ_BYTES];
            match self.socket.read(&mut chunk) {
                Ok(0) => bail!("The sound server closed the connection"),
                Ok(n) => self.buffer.extend(&chunk[..n]),
                Err(e) if is_retry(&e) => {}
                Err(e) => return Err(e).context("Lost the connection to the sound server"),
            }
        }
    }

    pub(super) fn send(&mut self, deadline: Instant, mut bytes: &[u8]) -> Result<()> {
        while !bytes.is_empty() {
            let left = self
                .time_left(deadline)
                .context("The sound server takes no data")?;
            self.socket.set_write_timeout(Some(left))?;
            match self.socket.write(bytes) {
                Ok(n) => bytes = &bytes[n..],
                Err(e) if is_retry(&e) => {}
                Err(e) => return Err(e).context("Lost the connection to the sound server"),
            }
        }
        Ok(())
    }

    pub(super) fn send_command(
        &mut self,
        deadline: Instant,
        command: Command,
        values: impl FnOnce(Writer) -> Result<Writer>,
    ) -> Result<Sequence> {
        let sequence = self.sequence;
        self.sequence.0 += 1;
        self.send(
            deadline,
            &values(Writer::new(command, sequence))?.into_frame()?,
        )?;
        Ok(sequence)
    }

    /// Send a command and wait for its answer. Early stream events
    /// are kept for `next`, in order.
    pub(super) fn request(
        &mut self,
        deadline: Instant,
        command: Command,
        values: impl FnOnce(Writer) -> Result<Writer>,
    ) -> Result<Vec<u8>> {
        let expected = self.send_command(deadline, command, values)?;
        self.wait_reply(deadline, Phase::Setup(command, expected))
    }

    pub(super) fn wait_reply(&mut self, deadline: Instant, phase: Phase) -> Result<Vec<u8>> {
        match self.next(deadline, phase)? {
            Some(Event::Reply(body)) => Ok(body),
            _ => Err(anyhow::anyhow!("The sound server does not answer")),
        }
    }
}

fn message_bytes(message: &Message) -> usize {
    match message {
        Message::Audio { bytes, .. } | Message::Command { body: bytes, .. } => bytes.len(),
    }
}

/// Not a failure: the time may be up, which the caller finds out by itself.
fn is_retry(error: &std::io::Error) -> bool {
    matches!(
        error.kind(),
        ErrorKind::WouldBlock | ErrorKind::TimedOut | ErrorKind::Interrupted
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::pulse::fake::{CHANNEL, connected, finish};

    #[test]
    fn release_sees_overflow_after_the_last_consumed_packet() -> Result<()> {
        let (mut connection, server) = connected(Ok)?;
        let _server = finish(server)?;
        connection
            .buffer
            .extend(wire::audio_frame(CHANNEL, &[0; 4])?);
        connection
            .buffer
            .extend(wire::audio_frame(CHANNEL, &[0; 4])?);
        connection.buffer.extend(
            Writer::new(Command::Overflow, Sequence(wire::UNSET))
                .channel(CHANNEL)
                .into_frame()?,
        );
        assert!(matches!(
            connection.next(
                Instant::now() + Duration::from_secs(1),
                Phase::Record(CHANNEL)
            )?,
            Some(Event::Audio(_))
        ));
        let error = connection.validate_buffered(CHANNEL).expect_err("overflow");
        assert!(error.to_string().contains("audio lost"));
        Ok(())
    }

    #[test]
    fn even_a_complete_frame_in_the_read_buffer_expires() -> Result<()> {
        let (mut connection, server) = connected(Ok)?;
        let _server = finish(server)?;
        connection
            .buffer
            .extend(wire::audio_frame(CHANNEL, &[0; 4])?);
        let end = Instant::now();
        assert!(connection.receive(end)?.is_none());
        assert!(connection.receive(end + Duration::from_secs(1))?.is_some());
        Ok(())
    }
}
