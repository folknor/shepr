use std::fmt;
use std::time::Instant;

use anyhow::{Context, Result};

use super::Connection;
use super::dispatch::Phase;
use super::wire::{Command, Reader};

/// Stable internal name returned by the server.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct DeviceName(pub(super) String);

impl DeviceName {
    pub(crate) fn as_str(&self) -> &str {
        &self.0
    }
}

impl fmt::Display for DeviceName {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

#[derive(Debug, Clone, Default)]
pub(crate) enum Target {
    #[default]
    Default,
    Named(DeviceName),
}

impl Target {
    pub(crate) fn name(&self) -> Option<&DeviceName> {
        match self {
            Self::Default => None,
            Self::Named(name) => Some(name),
        }
    }

    pub(super) fn pinned(&self) -> bool {
        matches!(self, Self::Named(_))
    }
}

impl fmt::Display for Target {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Default => f.write_str("server default"),
            Self::Named(name) => name.fmt(f),
        }
    }
}

/// A source, as the server knows it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Device {
    /// Unique, and stable over a restart, but not meant for people.
    pub(crate) name: DeviceName,
    pub(crate) description: String,
}

// Only the server's actual route can require a monitor diagnostic. The
// selectable list, shared by listing and matching, never exposes monitors.
#[derive(Debug, PartialEq, Eq)]
pub(super) enum Listed {
    Usable(Device),
    Monitor(Device),
}

impl Connection {
    pub(crate) fn devices(&mut self) -> Result<Vec<Device>> {
        let command = Command::GetSourceInfoList;
        let reply = self.request(self.setup_deadline, command, Ok)?;
        Ok(parse_devices(&reply)?
            .into_iter()
            .filter_map(|entry| match entry {
                Listed::Usable(device) => Some(device),
                Listed::Monitor(_) => None,
            })
            .collect())
    }

    /// Check the route even for a default chosen by the server. A monitor
    /// would feed the computer's own output to the recogniser.
    pub(super) fn microphone(
        &mut self,
        deadline: Instant,
        source: &Target,
        actual: Option<String>,
    ) -> Result<Device> {
        let name = DeviceName(actual.context("The sound server has no device to use")?);
        let seq = self.send_command(deadline, Command::GetSourceInfoList, Ok)?;
        let reply = self.wait_reply(deadline, Phase::Verify(seq))?;
        let devices = parse_devices(&reply)?;
        if let Target::Named(requested) = source
            && requested != &name
        {
            return Err(anyhow::anyhow!(
                "The sound server recorded from {name} instead of {source}"
            ));
        }
        for entry in devices {
            match entry {
                Listed::Usable(device) if device.name == name => return Ok(device),
                Listed::Monitor(device) if device.name == name => {
                    return Err(anyhow::anyhow!(
                        "The sound server's default is not a microphone but \"{}\", which records what the \
                             computer plays. Connect a microphone, or select one under Mic",
                        device.description
                    ));
                }
                _ => {}
            }
        }
        Err(anyhow::anyhow!(
            "{name} disappeared while it was being opened"
        ))
    }
}

pub(super) fn parse_devices(reply: &[u8]) -> Result<Vec<Listed>> {
    let mut values = Reader(reply);
    let mut devices = Vec::new();
    while !values.is_empty() {
        values.u32()?; // index
        let name = values.lossy_string()?;
        // Only shown and searched in. Drivers cut long ones off, even inside a character.
        let description = values.lossy_string()?;
        values.skip_format()?;
        values.u32()?; // module
        values.skip_volume()?;
        values.bool()?; // muted
        // A microphone names the speaker it monitors, if any. A speaker names
        // its own monitor here.
        let related = values.index()?;
        values.skip_string()?;
        values.skip_time()?;
        values.skip_string()?; // driver
        values.u32()?; // flags
        values.skip_properties()?;
        values.skip_time()?;
        // Names are compared and sent back, so a damaged one could stand for
        // two devices. One odd device must not hide the others.
        let Some(name) =
            name.filter(|name| !name.is_empty() && !name.contains(char::REPLACEMENT_CHARACTER))
        else {
            continue;
        };
        let device = Device {
            description: description
                .filter(|text| !text.trim().is_empty())
                .unwrap_or_else(|| name.clone()),
            name: DeviceName(name),
        };
        devices.push(if related.is_some() {
            Listed::Monitor(device)
        } else {
            Listed::Usable(device)
        });
    }
    Ok(devices)
}
