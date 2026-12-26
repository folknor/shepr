use std::ffi::CString;
use std::io::ErrorKind;
use std::time::Instant;

use alsa::pcm::{Access, Format, HwParams, PCM};
use alsa::{Direction, ValueOr};
use anyhow::{Result, ensure};
use roest::audio::from_pcm16;

use super::{Control, Progress, Session, limits};

fn open(device: &str) -> Result<PCM> {
    let pcm = PCM::open(&CString::new(device)?, Direction::Capture, true)?;
    let params = HwParams::any(&pcm)?;
    params.set_access(Access::RWInterleaved)?;
    params.set_format(Format::s16())?;
    params.set_channels(1)?;
    params.set_rate(16_000, ValueOr::Nearest)?;
    params.set_period_time_near(limits::PERIOD_US, ValueOr::Nearest)?;
    params.set_buffer_time_near(limits::BUFFER_US, ValueOr::Nearest)?;
    pcm.hw_params(&params)?;
    drop(params);
    Ok(pcm)
}

// Keep reads nonblocking so even a silent or disconnected device cannot
// strand key release. Any overrun invalidates the whole utterance.
pub(super) fn capture(
    device: &str,
    control: &Control,
    session: &mut Session,
    publish: &mut impl FnMut(Progress),
) -> Result<()> {
    let pcm = open(device)?;
    let input = pcm.io_i16()?;
    if !control.active() {
        return Ok(());
    }
    pcm.start()?;
    publish(Progress::Recording);
    let mut buffer = [0_i16; limits::BLOCK];
    let mut last = Instant::now();
    while control.active() {
        let count = match input.readi(&mut buffer) {
            Ok(count) => count,
            Err(error)
                if std::io::Error::from_raw_os_error(error.errno()).kind()
                    == ErrorKind::WouldBlock =>
            {
                0
            }
            Err(error)
                if std::io::Error::from_raw_os_error(error.errno()).kind()
                    == ErrorKind::BrokenPipe =>
            {
                anyhow::bail!("microphone overrun, audio lost")
            }
            Err(error) => return Err(error.into()),
        };
        if count == 0 {
            ensure!(last.elapsed() < limits::STALL, "microphone stalled");
            pcm.wait(Some(limits::POLL_MS))?;
            continue;
        }
        last = Instant::now();
        session.push(&buffer.map(from_pcm16)[..count], publish)?;
    }
    Ok(())
}

/// ALSA reports a missing device at open or, for PipeWire, during setup.
pub fn microphone_missing(error: &anyhow::Error) -> bool {
    error
        .downcast_ref::<alsa::Error>()
        .is_some_and(|e| std::io::Error::from_raw_os_error(e.errno()).kind() == ErrorKind::NotFound)
}

/// Enumerate configured capture PCMs without opening any of them.
/// PipeWire sources are named separately by the desktop.
pub fn capture_devices() -> Result<Vec<String>> {
    let mut names = alsa::device_name::HintIter::new(None, c"pcm")?
        .filter(|hint| hint.direction != Some(Direction::Playback))
        .filter_map(|hint| hint.name)
        .filter(|name| {
            !matches!(name.as_str(), "default" | "null" | "pipewire" | "pulse")
                && !name.starts_with("hw:")
        })
        .collect::<Vec<_>>();
    names.sort();
    names.dedup();
    Ok(names)
}
