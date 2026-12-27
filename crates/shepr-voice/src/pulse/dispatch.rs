//! One stream per connection. Only a reply to the outstanding request
//! can complete it. Stream notifications have their own channel number.

use anyhow::{Result, bail, ensure};

use super::refusal;
use super::wire::{Channel, Command, Message, Reader, Sequence};

#[derive(Clone, Copy)]
pub(super) enum Phase {
    Setup(Command, Sequence),
    Verify(Sequence),
    Uncork(Channel, Sequence),
    Record(Channel),
}

pub(super) enum Event {
    Reply(Vec<u8>),
    Audio(Vec<u8>),
}

impl Phase {
    pub(super) fn setting_up(self) -> bool {
        matches!(self, Self::Setup(..) | Self::Verify(_) | Self::Uncork(..))
    }

    fn expected(self) -> Option<Sequence> {
        match self {
            Self::Setup(_, seq) | Self::Verify(seq) | Self::Uncork(_, seq) => Some(seq),
            Self::Record(_) => None,
        }
    }

    /// Defer events until we know the stream channel and have verified
    /// the route. Only audio following the uncork request can be ours.
    pub(super) fn defer(self, message: &Message) -> bool {
        match message {
            Message::Audio { channel, .. } => {
                matches!(self, Self::Uncork(expected, _) if expected == *channel)
            }
            Message::Command { command, .. } => match self {
                Self::Setup(Command::CreateRecordStream, _)
                | Self::Verify(_)
                | Self::Uncork(..) => matches!(
                    command,
                    Command::Overflow
                        | Command::RecordStreamKilled
                        | Command::RecordStreamMoved
                        | Command::RecordStreamSuspended
                ),
                _ => false,
            },
        }
    }

    pub(super) fn dispatch(self, message: Message) -> Result<Option<Event>> {
        match message {
            Message::Audio { channel, bytes } => match self {
                Self::Record(expected) if expected == channel => {
                    return Ok(Some(Event::Audio(bytes)));
                }
                Self::Record(_) | Self::Uncork(..) => {
                    return Err(anyhow::anyhow!("Audio for the wrong recording channel"));
                }
                _ => {}
            },
            Message::Command {
                command,
                sequence,
                body,
            } => match command {
                Command::Reply if Some(sequence) == self.expected() => {
                    return Ok(Some(Event::Reply(body)));
                }
                Command::Error if Some(sequence) == self.expected() => {
                    return Err(refusal(&body));
                }
                _ => return self.notification(command, Reader(&body)),
            },
        }
        Ok(None)
    }

    fn notification(self, command: Command, mut values: Reader<'_>) -> Result<Option<Event>> {
        match (self, command) {
            (Self::Record(channel), Command::Overflow) if values.channel()? == channel => {
                bail!("Microphone overrun, audio lost");
            }
            (Self::Record(channel), Command::RecordStreamKilled)
                if values.channel()? == channel =>
            {
                values.finish()?;
                bail!("The sound server ended the recording");
            }
            (Self::Record(channel), Command::RecordStreamMoved) if values.channel()? == channel => {
                values.index()?;
                let name = values
                    .lossy_string()?
                    .unwrap_or_else(|| "another device".to_owned());
                values.bool()?;
                values.u32()?;
                values.u32()?;
                values.skip_time()?;
                values.finish()?;
                bail!("The sound server moved the recording to {name}");
            }
            (Self::Record(channel), Command::RecordStreamSuspended)
                if values.channel()? == channel =>
            {
                let suspended = values.bool()?;
                values.finish()?;
                ensure!(!suspended, "The sound server suspended the microphone");
            }
            _ => {}
        }
        Ok(None)
    }
}
