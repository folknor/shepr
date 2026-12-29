use super::device::{Listed, parse_devices};
use super::discover::{COOKIE_LENGTH, Server};
use super::fake::*;
use super::wire::{Command, SampleSpec, Sequence, UNSET, Writer};
use super::*;
use std::time::Duration;

use anyhow::Result;
use std::path::Path;
use std::time::Instant;

/// Why recording does not start.
fn refused(source: Option<&'static str>, actual: Option<&'static str>) -> Result<String> {
    let (connection, server) =
        connected(move |mut fake| fake.answer_record(&[MIC, MONITOR], actual, None))?;
    let error = connection
        .record(&source.map_or(Target::Default, named))
        .map_or_else(|e| format!("{e:#}"), |d| format!("recorded {d:?}"));
    finish(server)?;
    Ok(error)
}

/// The two lists are whole answers to `GET_SOURCE_INFO_LIST` at protocol version
/// 14, recorded by us from a local PulseAudio 17 and PipeWire 1.6.12 server.
/// They were not taken from any project.
#[test]
fn real_servers_lists_are_understood() -> Result<()> {
    let mic = Device {
        name: DeviceName("alsa_input.usb-MXL_990-00.analog-stereo".into()),
        description: "MXL_990_Analog_Stereo".into(),
    };
    for (list, name, description) in [
        (
            &std::fs::read(
                Path::new(env!("CARGO_MANIFEST_DIR")).join("src/pulse/sources-pulseaudio.bin"),
            )?[..],
            "speaker.monitor",
            "Monitor of Speaker",
        ),
        (
            &std::fs::read(
                Path::new(env!("CARGO_MANIFEST_DIR")).join("src/pulse/sources-pipewire.bin"),
            )?[..],
            "auto_null.monitor",
            "Monitor of Dummy Output",
        ),
    ] {
        let monitor = Device {
            name: DeviceName(name.into()),
            description: description.into(),
        };
        assert_eq!(
            parse_devices(list)?,
            [Listed::Monitor(monitor), Listed::Usable(mic.clone())]
        );
    }
    Ok(())
}

#[test]
fn only_microphones_are_selectable_and_reported() -> Result<()> {
    let (mut connection, server) =
        connected(|mut fake| fake.answer_devices(Command::GetSourceInfoList, &[MONITOR, MIC]))?;
    let devices = connection.devices()?;
    assert_eq!(devices.len(), 1);
    assert_eq!(devices[0].name.as_str(), MIC.0);
    finish(server)
}

#[test]
fn recording_passes_on_audio_and_reports_gaps() -> Result<()> {
    let wait = || Instant::now() + SERVER_LIMIT;
    let error = |c: &mut Recording| {
        c.next(wait())
            .map_or_else(|e| format!("{e:#}"), |a| format!("{a:?}"))
    };
    for (event, expected) in [
        (Some(Event::Killed), "ended the recording"),
        (Some(Event::Suspended(true)), "suspended"),
        (Some(Event::Moved), "moved the recording to speaker.monitor"),
        (None, "closed the connection"),
    ] {
        let (mut connection, mut server) = recording()?;
        server.tell(Event::Suspended(false))?;
        server.send_audio(&[0.5])?;
        match event {
            Some(event) => server.tell(event)?,
            None => drop(server),
        }
        assert_eq!(connection.next(wait())?, Some(vec![0.5]));
        let error = error(&mut connection);
        assert!(error.contains(expected), "{error:#}");
    }
    Ok(())
}

#[test]
fn the_wrong_device_is_never_recorded() -> Result<()> {
    let monitor = refused(None, Some(MONITOR.0))?;
    assert!(monitor.contains("not a microphone"), "{monitor}");
    let other = refused(Some(MIC.0), Some(MONITOR.0))?;
    assert!(other.contains("instead of"), "{other}");
    let none = refused(None, None)?;
    assert!(none.contains("no device"), "{none}");
    Ok(())
}

#[test]
fn only_named_streams_are_pinned_and_capture_asks_for_one_frame() -> Result<()> {
    for source in [Target::Default, named(MIC.0)] {
        let (connection, server) = connected(|mut fake| {
            let body = fake.answer_record(&[MIC], Some(MIC.0), None)?;
            fake.expect(Command::CorkRecordStream, |w| w)?;
            Ok(body)
        })?;
        connection.record(&source)?;
        let body = finish(server)?;
        let mut values = Reader(&body);
        values.expect_format(SampleSpec::mono_float(u32::try_from(
            roest::audio::SAMPLE_RATE,
        )?))?;
        assert_eq!(values.index()?, None);
        assert_eq!(
            values.string()?.as_deref(),
            source.name().map(DeviceName::as_str)
        );
        assert_eq!(values.index()?, None);
        assert!(values.bool()?);
        assert_eq!(
            values.u32()? as usize,
            crate::limits::BLOCK * wire::SAMPLE_BYTES
        );
        for _ in 0..5 {
            assert!(!values.bool()?);
        }
        assert_eq!(values.bool()?, matches!(source, Target::Named(_)));
    }
    Ok(())
}

/// A stream can move between the look at its device and the start.
#[test]
fn an_event_while_the_stream_is_set_up_is_not_missed() -> Result<()> {
    let (connection, server) = connected(|mut fake| {
        fake.answer_record(&[MIC], Some(MIC.0), Some(Event::Moved))?;
        fake.expect(Command::CorkRecordStream, |w| w)?;
        Ok(fake)
    })?;
    let error = connection
        .record(&Target::Default)
        .expect_err("move before ready");
    assert!(error.to_string().contains("moved the recording"));
    finish(server)?;
    Ok(())
}

#[test]
fn a_server_that_hangs_is_given_up() -> Result<()> {
    let (mut connection, server) = connected(Ok)?;
    let fake = finish(server)?;
    let deadline = connection.setup_deadline;
    let command = Command::GetSourceInfoList;

    let sequence = connection.send_command(deadline, command, Ok)?;
    let deadline = Instant::now();
    let error = connection
        .wait_reply(deadline, dispatch::Phase::Setup(command, sequence))
        .expect_err("silent server");
    assert!(
        format!("{error:#}").contains("does not answer"),
        "{error:#}"
    );
    drop(fake);
    Ok(())
}

/// All three end the same way, so the causes have to tell them apart.
#[test]
fn a_failed_handshake_says_where_and_why() -> Result<()> {
    type Answer = fn(Sequence) -> Writer;
    let refused = Refusal::AccessDenied;
    let cases: [(Option<Answer>, &str, Option<Refusal>); 3] = [
        (None, "does not answer", None),
        (
            Some(|seq| Writer::new(Command::Reply, seq).u32(wire::VERSION - 1)),
            "too old",
            None,
        ),
        (
            Some(|seq| Writer::new(Command::Error, seq).u32(Refusal::AccessDenied.details().0)),
            "access denied",
            Some(refused),
        ),
    ];
    for (answer, why, cause) in cases {
        let (ours, mut fake) = unauthenticated()?;
        // A silent peer must outlive login even if the client expires before
        // sending Auth. Only servers with a reply need a worker. Option::map
        // would move the silent peer into its closure and drop it.
        #[expect(clippy::manual_map, reason = "keep silent peer alive")]
        let thread = if let Some(reply) = answer {
            Some(std::thread::spawn(move || {
                let (sequence, _) = fake.read_command(Command::Auth)?;
                fake.send(reply(sequence))?;
                fake.read().map(drop)
            }))
        } else {
            None
        };
        let server = Server {
            paths: Vec::new(),
            cookie: vec![0; COOKIE_LENGTH],
            cookie_paths: vec!["/first/cookie".into(), "/second/cookie".into()],
        };
        let limit = if thread.is_some() {
            SERVER_LIMIT
        } else {
            Duration::from_millis(50)
        };
        let path = Path::new("/run/pulse/native");
        let error = Connection::login(ours, path, &server, Instant::now() + limit)
            .expect_err("no server lets us in");
        assert_eq!(error.downcast_ref::<Refusal>().copied(), cause);
        let outer = error.to_string();
        for part in [
            "handshake",
            "/run/pulse/native",
            "/first/cookie, /second/cookie",
        ] {
            assert!(outer.contains(part), "{outer}");
        }
        let whole = format!("{error:#}");
        assert!(whole.contains(why), "{whole}");
        if let Some(thread) = thread {
            finish(thread)?;
        }
    }
    Ok(())
}

#[test]
fn a_refusal_says_why() -> Result<()> {
    let (connection, server) = connected(|mut fake| {
        let (sequence, _) = fake.read_command(Command::CreateRecordStream)?;
        fake.send(Writer::new(Command::Error, sequence).u32(Refusal::NoSuchEntity.details().0))
    })?;
    let error = connection
        .record(&named("gone"))
        .expect_err("the selected device disappeared");
    assert_eq!(
        error.downcast_ref::<Refusal>().copied(),
        Some(Refusal::NoSuchEntity)
    );
    assert!(format!("{error:#}").contains("no such device"), "{error:#}");
    finish(server)
}

#[test]
fn only_audio_after_uncorking_is_delivered() -> Result<()> {
    let (connection, server) = connected(|mut fake| {
        fake.send_audio(&[-1.0])?;
        fake.answer_record(&[MIC], Some(MIC.0), None)?;
        let (seq, _) = fake.read_command(Command::CorkRecordStream)?;
        fake.send_audio(&[0.75])?;
        fake.send(Writer::new(Command::Reply, seq))
    })?;
    let (mut recording, _) = connection.record(&Target::Default)?;
    assert_eq!(
        recording.next(Instant::now() + SERVER_LIMIT)?,
        Some(vec![0.75])
    );
    finish(server)
}

#[test]
fn a_gap_cannot_complete_a_sample_even_during_uncork() -> Result<()> {
    for (byte, value, expected) in [(15, 4, "offset"), (19, 1, "flags"), (16, 128, "flags")] {
        let mut frame = wire::audio_frame(CHANNEL, &[0; 2])?;
        frame[byte] = value;
        let (mut stream, mut fake) = recording()?;
        fake.send_bytes(&[0; 2])?;
        fake.send_frame(&frame)?;
        let error = stream.next(Instant::now() + SERVER_LIMIT).expect_err("gap");
        assert!(format!("{error:#}").contains(expected), "{error:#}");

        let (connection, server) = connected(move |mut fake| {
            fake.answer_record(&[MIC], Some(MIC.0), None)?;
            fake.read_command(Command::CorkRecordStream)?;
            fake.send_bytes(&[0; 2])?;
            fake.send_frame(&frame)
        })?;
        let error = connection.record(&Target::Default).expect_err("early gap");
        assert!(format!("{error:#}").contains(expected), "{error:#}");
        finish(server)?;
    }
    Ok(())
}

#[test]
fn foreign_notifications_and_repeated_replies_leave_capture_alone() -> Result<()> {
    let (connection, server) = recording_server(|fake| {
        for command in [
            Command::RecordStreamKilled,
            Command::RecordStreamMoved,
            Command::RecordStreamSuspended,
        ] {
            fake.send(Writer::new(command, Sequence(UNSET)).channel(wire::Channel(1)))?;
        }
        fake.send_audio(&[0.25])
    })?;
    let (mut stream, _) = connection.record(&Target::Default)?;
    let mut fake = finish(server)?;
    fake.send(Writer::new(Command::Reply, Sequence(0)))?;
    fake.send(Writer::new(Command::Error, Sequence(0)))?;
    fake.send_audio(&[0.5])?;
    for sample in [0.25, 0.5] {
        assert_eq!(
            stream.next(Instant::now() + SERVER_LIMIT)?,
            Some(vec![sample])
        );
    }
    fake.send(Writer::new(Command::RecordStreamSuspended, Sequence(UNSET)).channel(CHANNEL))?;
    assert!(stream.next(Instant::now() + SERVER_LIMIT).is_err());
    Ok(())
}

#[test]
fn a_notification_before_creation_cannot_kill_a_future_stream() -> Result<()> {
    let (mut connection, server) = connected(|mut fake| {
        fake.tell(Event::Killed)?;
        fake.answer_devices(Command::GetSourceInfoList, &[MIC])?;
        fake.answer_record(&[MIC], Some(MIC.0), None)?;
        fake.expect(Command::CorkRecordStream, |w| w)?;
        fake.send_audio(&[0.25])
    })?;
    connection.devices()?;
    let (mut stream, _) = connection.record(&Target::Default)?;
    assert_eq!(
        stream.next(Instant::now() + SERVER_LIMIT)?,
        Some(vec![0.25])
    );
    finish(server)
}

#[test]
fn device_queries_and_stream_creation_share_the_login_deadline() -> Result<()> {
    let (mut connection, server) = connected(|mut fake| {
        fake.answer_devices(Command::GetSourceInfoList, &[MIC])?;

        // No stream request can be sent once the budget is spent.
        assert!(fake.read()?.is_none());
        Ok(())
    })?;
    connection.devices()?;
    connection.setup_deadline = Instant::now();
    assert!(connection.devices().is_err());
    assert!(connection.record(&Target::Default).is_err());
    finish(server)
}

#[test]
fn queued_audio_cannot_beat_an_expired_deadline() -> Result<()> {
    let (connection, server) = recording_server(|fake| fake.send_audio(&[0.5]))?;
    let (mut recording, _) = connection.record(&Target::Default)?;
    let _fake = finish(server)?;
    assert_eq!(recording.next(Instant::now())?, None);
    assert_eq!(
        recording.next(Instant::now() + SERVER_LIMIT)?,
        Some(vec![0.5])
    );
    Ok(())
}

fn listener(env: &shepr_test_support::IsolatedEnv) -> Result<std::os::unix::net::UnixListener> {
    let path = env.socket_root().join("native");
    env.set(
        shepr_core::env::EnvVar::PulseServer,
        format!("unix:{}", path.display()),
    );
    Ok(std::os::unix::net::UnixListener::bind(path)?)
}

#[test]
fn release_interrupts_uncork_after_missing_choice_falls_back() -> Result<()> {
    let env = shepr_test_support::IsolatedEnv::new();
    let listener = listener(&env)?;
    let control = std::sync::Arc::new(crate::Control::default());
    let stop = std::sync::Arc::clone(&control);
    let server = std::thread::spawn(move || {
        let mut fake = FakeServer::accept(&listener)?;
        fake.answer_devices(Command::GetSourceInfoList, &[MIC, MONITOR])?;
        let body = fake.answer_record(&[MIC], Some(MIC.0), None)?;
        let mut values = Reader(&body);
        values.skip_format()?;
        values.index()?;
        assert_eq!(values.string()?, None);
        fake.read_command(Command::CorkRecordStream)?;
        stop.finish();
        assert!(fake.read()?.is_none());
        Ok(())
    });
    let error = crate::microphone::open("absent", &control).expect_err("released");
    assert_eq!(
        error.downcast_ref::<crate::MicrophoneStep>(),
        Some(&crate::MicrophoneStep::Open)
    );
    assert!(format!("{error:#}").contains("closed the connection"));
    finish(server)
}

#[test]
#[ignore = "timing probe with the local parliament recording"]
fn open_to_first_samples() -> Result<()> {
    let env = shepr_test_support::IsolatedEnv::new();
    let listener = listener(&env)?;
    let clip = roest::wav::read(
        &Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../research/rost/brokkr.d/speech/npsc-short.wav"),
    )?;
    let first = &clip[..crate::limits::BLOCK];
    let packet = first
        .iter()
        .flat_map(|s| s.to_le_bytes())
        .collect::<Vec<_>>();
    let server = std::thread::spawn(move || {
        for _ in 0..21 {
            let mut fake = FakeServer::accept(&listener)?;
            fake.answer_record(&[MIC], Some(MIC.0), None)?;
            fake.expect(Command::CorkRecordStream, |w| w)?;
            fake.send_bytes(&packet)?;
        }
        Ok(())
    });
    let mut times = Vec::new();
    for _ in 0..21 {
        let control = crate::Control::default();
        let start = Instant::now();
        let (mut stream, fallback) = crate::microphone::open("default", &control)?;
        let samples = stream.next(start + SERVER_LIMIT)?;
        times.push(start.elapsed());
        assert!(!fallback);
        assert_eq!(samples.as_deref(), Some(first));
    }
    finish(server)?;
    let cold = times.remove(0);
    times.sort();
    eprintln!(
        "open to 320 samples: first {cold:?}, warm median {:?}, max {:?}",
        times[10], times[19]
    );
    Ok(())
}

#[test]
fn overflow_and_incomplete_samples_cannot_end_a_clean_press() -> Result<()> {
    let (mut stream, mut fake) = recording()?;
    fake.send_bytes(&[0; 6])?;
    assert_eq!(stream.next(Instant::now() + SERVER_LIMIT)?, Some(vec![0.]));
    assert!(stream.check_tail().is_err());
    fake.send_bytes(&[0; 2])?;
    assert_eq!(stream.next(Instant::now() + SERVER_LIMIT)?, Some(vec![0.]));
    stream.check_tail()?;
    fake.send(Writer::new(Command::Overflow, Sequence(UNSET)).channel(CHANNEL))?;
    let error = stream
        .next(Instant::now() + SERVER_LIMIT)
        .expect_err("overflow");
    assert!(error.to_string().contains("audio lost"));
    Ok(())
}

#[test]
fn setup_checks_overflow_behind_early_audio() -> Result<()> {
    let (connection, server) = connected(|mut fake| {
        fake.answer_record(&[MIC], Some(MIC.0), None)?;
        let (seq, _) = fake.read_command(Command::CorkRecordStream)?;
        fake.send_audio(&[0.25])?;
        fake.send_audio(&[0.5])?;
        fake.send(Writer::new(Command::Overflow, Sequence(UNSET)).channel(CHANNEL))?;
        fake.send(Writer::new(Command::Reply, seq))
    })?;
    let error = connection
        .record(&Target::Default)
        .expect_err("early overflow");
    assert!(error.to_string().contains("audio lost"));
    finish(server)
}
