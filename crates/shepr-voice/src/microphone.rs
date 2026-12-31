use std::time::{Duration, Instant};

use anyhow::{Context, Result, ensure};

use super::pulse::{Connection, Recording, Target};
use super::{Control, Progress, Session, limits};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MicrophoneStep {
    Connect,
    List,
    Open,
    Read,
    Stalled,
    Invalid,
}

impl std::error::Error for MicrophoneStep {}

impl std::fmt::Display for MicrophoneStep {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            Self::Connect => "connect to sound server",
            Self::List => "list microphones",
            Self::Open => "open microphone",
            Self::Read => "read microphone",
            Self::Stalled => "microphone stalled",
            Self::Invalid => "invalid microphone samples",
        })
    }
}

/// Enumerate microphone names and labels without opening a stream.
pub fn capture_devices() -> Result<Vec<(String, String)>> {
    Ok(Connection::open()?
        .devices()?
        .into_iter()
        .map(|device| (device.name.as_str().to_owned(), device.description))
        .collect())
}

pub(crate) fn open(device: &str, control: &Control) -> Result<(Recording, bool)> {
    let mut connection = Connection::open_with(|socket| control.setup.register(socket))
        .context(MicrophoneStep::Connect)?;
    // Resolve a remembered source on this connection. A missing choice
    // falls back only before creation, never in the middle of a press.
    // Voice::record and Listening::run both take a string. A named
    // source called "default" collides here until those entry points and
    // the saved choice can carry the same typed target.
    let source = if device == "default" {
        Target::Default
    } else {
        connection
            .devices()
            .context(MicrophoneStep::List)?
            .into_iter()
            .find(|d| d.name.as_str() == device)
            .map_or(Target::Default, |d| Target::Named(d.name))
    };
    let fallback = device != "default" && matches!(source, Target::Default);
    let (recording, _) = connection.record(&source).context(MicrophoneStep::Open)?;
    Ok((recording, fallback))
}

pub(super) fn capture(
    device: &str,
    control: &Control,
    session: &mut Session,
    publish: &mut impl FnMut(Progress),
) -> Result<()> {
    let opened = open(device, control);
    control.setup.finish();
    if !control.active() {
        return Ok(());
    }
    let (mut recording, fallback) = opened?;
    publish(Progress::Recording { fallback });
    receive(&mut recording, control, limits::STALL, |samples| {
        if samples.is_empty() {
            return Ok(Packet::Continue);
        }
        publish(Progress::Level(level(samples)));
        session
            .push(samples, publish)
            .context("process microphone input")?;
        Ok(Packet::Continue)
    })
}

pub(super) enum Packet {
    Continue,
    DiscardRest,
}

// Poll after setup so release never looks like a server disconnect. Packet
// boundaries are independent of both samples and the 20 ms waveform cadence.
pub(super) fn receive(
    recording: &mut Recording,
    control: &Control,
    stall: Duration,
    mut push: impl FnMut(&[f32]) -> Result<Packet>,
) -> Result<()> {
    let mut audio = Vec::new();
    let mut deadline = Instant::now() + stall;
    while control.active() {
        let until = deadline.min(Instant::now() + Duration::from_millis(limits::POLL_MS.into()));
        let received = recording
            .append(until, &mut audio)
            .context(MicrophoneStep::Read)?;
        ensure!(Instant::now() < deadline, MicrophoneStep::Stalled);
        ensure!(audio.iter().all(|s| s.is_finite()), MicrophoneStep::Invalid);
        // A poll timeout services listener commands without manufacturing
        // silence, consuming the partial block or extending the stall deadline.
        if !received && control.active() && matches!(push(&[])?, Packet::DiscardRest) {
            audio.clear();
        }
        let (blocks, tail) = audio.as_chunks::<{ limits::BLOCK }>();
        let mut consumed = audio.len() - tail.len();
        for block in blocks {
            if !control.active() {
                // A large packet can span many callbacks. Discard its unplayed
                // suffix but still check for loss behind the packet.
                consumed = audio.len();
                break;
            }
            if matches!(push(block)?, Packet::DiscardRest) {
                consumed = audio.len();
                break;
            }
        }
        if consumed > 0 {
            audio.drain(..consumed);
            deadline = Instant::now() + stall;
        }
    }
    if !control.cancelled.load(std::sync::atomic::Ordering::Relaxed) {
        recording.check_tail().context(MicrophoneStep::Read)?;
        if !audio.is_empty() {
            let _tail = push(&audio)?;
        }
    }
    Ok(())
}

pub(super) fn level(samples: &[f32]) -> f32 {
    let sum = samples.iter().map(|s| s * s).sum::<f32>();
    (sum / f32::from(u16::try_from(samples.len()).unwrap_or(u16::MAX).max(1))).sqrt()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::pulse::fake;

    #[test]
    fn level_tracks_signal_even_on_short_reads() {
        assert_eq!(level(&[0.; limits::BLOCK]), 0.);
        assert!((level(&[-0.5, 0.5]) - 0.5).abs() < f32::EPSILON);
    }

    #[test]
    fn silent_stream_services_commands_before_stall() -> Result<()> {
        let (mut stream, _server) = fake::recording()?;
        let control = Control::default();
        receive(&mut stream, &control, limits::STALL, |block| {
            assert!(block.is_empty());
            control.finish();
            Ok(Packet::Continue)
        })
    }

    #[test]
    fn stalled_microphone_is_a_capture_error() -> Result<()> {
        let (mut stream, mut server) = fake::recording()?;
        server.send_audio(&[0.5])?;
        let error = receive(
            &mut stream,
            &Control::default(),
            Duration::from_millis(50),
            |_| Ok(Packet::Continue),
        )
        .expect_err("no complete block");
        assert_eq!(
            error.downcast_ref::<MicrophoneStep>(),
            Some(&MicrophoneStep::Stalled)
        );
        Ok(())
    }

    #[test]
    fn resume_discards_the_buffered_suffix_and_partial_block() -> Result<()> {
        let (mut stream, mut server) = fake::recording()?;
        server.send_audio(&[0.5; limits::BLOCK * 3 + 1])?;
        server.send_audio(&[0.25; limits::BLOCK])?;
        let control = Control::default();
        let mut resumed = false;
        receive(&mut stream, &control, limits::STALL, |block| {
            if !resumed {
                resumed = true;
                return Ok(Packet::DiscardRest);
            }
            assert_eq!(block, &[0.25; limits::BLOCK]);
            control.finish();
            Ok(Packet::Continue)
        })
    }

    #[test]
    fn release_stops_callbacks_inside_a_large_packet() -> Result<()> {
        let (mut stream, mut server) = fake::recording()?;
        server.send_audio(&[0.5; limits::BLOCK * 4])?;
        let control = Control::default();
        let mut calls = 0;
        receive(&mut stream, &control, limits::STALL, |_| {
            calls += 1;
            control.finish();
            Ok(Packet::Continue)
        })?;
        assert_eq!(calls, 1);
        Ok(())
    }

    #[test]
    fn release_on_silent_socket_preserves_short_tail_and_level_pace() -> Result<()> {
        let (mut stream, mut server) = fake::recording()?;
        server.send_audio(&[0.5; 1])?;
        server.send_audio(&[0.5; limits::BLOCK * 2])?;
        let control = Control::default();
        let mut lengths = Vec::new();
        std::thread::scope(|scope| {
            let (tx, rx) = std::sync::mpsc::channel();
            let stop = &control;
            scope.spawn(move || {
                if rx.recv().is_ok() {
                    std::thread::sleep(Duration::from_millis(30));
                    stop.finish();
                }
            });
            receive(&mut stream, &control, limits::STALL, |block| {
                if block.is_empty() {
                    return Ok(Packet::Continue);
                }
                lengths.push(block.len());
                if lengths.len() == 2 {
                    tx.send(())?;
                }
                Ok(Packet::Continue)
            })
        })?;
        assert_eq!(lengths, [limits::BLOCK, limits::BLOCK, 1]);
        Ok(())
    }
}
