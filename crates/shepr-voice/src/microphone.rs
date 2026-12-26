use std::ffi::CString;
use std::io::ErrorKind;
use std::time::Instant;

use alsa::pcm::{Access, Format, HwParams, PCM};
use alsa::{Direction, ValueOr};
use anyhow::{Context, Result, ensure};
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
                return Err(error).context("microphone overrun, audio lost");
            }
            Err(error) => return Err(error.into()),
        };
        if count == 0 {
            ensure!(last.elapsed() < limits::STALL, "microphone stalled");
            pcm.wait(Some(limits::POLL_MS))?;
            continue;
        }
        last = Instant::now();
        let samples = buffer.map(from_pcm16);
        publish(Progress::Level(level(&samples[..count])));
        session
            .push(&samples[..count], publish)
            .context("process microphone input")?;
    }
    Ok(())
}

fn level(samples: &[f32]) -> f32 {
    let sum = samples.iter().map(|s| s * s).sum::<f32>();
    (sum / f32::from(u16::try_from(samples.len()).unwrap_or(u16::MAX).max(1))).sqrt()
}

/// Retain the exact ALSA operation even when capture adds context.
pub fn microphone_error(error: &anyhow::Error) -> Option<(&'static str, ErrorKind)> {
    let alsa = error.downcast_ref::<alsa::Error>()?;
    Some((
        alsa.func(),
        std::io::Error::from_raw_os_error(alsa.errno()).kind(),
    ))
}

/// Enumerate configured capture PCMs without opening any of them.
/// PipeWire sources are named separately by the desktop.
pub fn capture_devices() -> Result<Vec<String>> {
    let mut names = alsa::device_name::HintIter::new(None, c"pcm")?
        .filter(|hint| hint.direction != Some(Direction::Playback))
        .filter_map(|hint| hint.name)
        .filter(|name| card_input(name))
        .collect::<Vec<_>>();
    names.sort();
    names.dedup();
    Ok(names)
}

// Only card-backed PCMs with format conversion. Direct hw, channel
// layouts and generic plugin hints need not accept mono 16 kHz.
fn card_input(name: &str) -> bool {
    name.strip_prefix("plughw:CARD=")
        .or_else(|| name.strip_prefix("sysdefault:CARD="))
        .is_some_and(|card| !card.is_empty() && !card.starts_with(','))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn level_tracks_signal_even_on_short_reads() {
        assert_eq!(level(&[0.; limits::BLOCK]), 0.);
        assert!((level(&[-0.5, 0.5]) - 0.5).abs() < f32::EPSILON);
    }

    #[test]
    fn picker_keeps_only_converting_card_inputs() {
        for name in ["plughw:CARD=AC44,DEV=0", "sysdefault:CARD=AC44"] {
            assert!(card_input(name));
        }
        for name in [
            "hw:CARD=AC44",
            "dsnoop:CARD=AC44",
            "front:CARD=AC44",
            "plughw:CARD=",
            "upmix",
            "jack",
            "oss",
            "samplerate",
            "null",
            "default",
        ] {
            assert!(!card_input(name), "{name}");
        }
    }

    #[test]
    fn missing_input_keeps_the_failing_call() {
        let error = anyhow::Error::new(alsa::Error::new("snd_pcm_hw_params", 2)).context("capture");
        assert_eq!(
            microphone_error(&error),
            Some(("snd_pcm_hw_params", ErrorKind::NotFound))
        );
        assert!(format!("{error:#}").contains("snd_pcm_hw_params"));
    }
}
