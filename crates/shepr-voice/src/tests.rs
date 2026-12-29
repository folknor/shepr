use roest::audio::SAMPLE_RATE;
use std::time::Instant;

use super::*;

#[test]
fn cancellation_wins_on_both_sides_of_release() {
    for cancel_first in [false, true] {
        let control = Control::default();
        assert!(control.active());
        if cancel_first {
            control.cancel();
        }
        control.finish();
        assert!(!control.active());
        if !cancel_first {
            assert!(empty(&control) == Outcome::NoSpeech);
            control.cancel();
        }
        assert!(empty(&control) == Outcome::Cancelled);
    }
}

#[test]
fn cancellation_during_join_discards_the_result() -> Result<()> {
    let control = Control::default();
    control.finish();
    let result = after_join(&control, || control.cancel(), &FinalText::default())?;
    assert!(result == Outcome::Cancelled);
    Ok(())
}

#[test]
fn failed_piece_invalidates_even_a_nonempty_result() -> Result<()> {
    use roest::roest_whisper::Error;
    use roest::transcribe::PieceText;

    let mut text = FinalText::default();
    assert!(final_text(&text)? == Outcome::NoSpeech);
    text.pieces.push(PieceText::Text("opaque-speech".into()));
    text.pieces.push(PieceText::Text("again".into()));
    assert!(final_text(&text)? == Outcome::Text("opaque-speech again".into()));
    text.pieces
        .push(PieceText::Failed(Arc::new(Error::UnknownLanguage(
            "opaque-backend".into(),
        ))));
    let Some(error) = final_text(&text).err() else {
        bail!("accepted an incomplete transcript");
    };
    assert_eq!(
        format!("{error:#}"),
        "transcription failed in piece 3: unknown language"
    );
    assert!(!format!("{error:?} {error:#?}").contains("opaque-"));
    Ok(())
}

#[test]
fn missing_models_name_the_file() {
    let result = Voice::load(Path::new("/nonexistent/voice"));
    assert!(result.is_err_and(|e| {
        matches!(e.downcast_ref::<ModelFile>(), Some(ModelFile::Vad(_)))
            && e.downcast_ref::<std::io::Error>()
                .is_some_and(|io| io.kind() == std::io::ErrorKind::NotFound)
            && e.to_string().contains("silero_vad.onnx")
    }));
}

#[test]
#[ignore = "requires local models and the rost benchmark WAV files"]
fn replay_speech() -> Result<()> {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let start = Instant::now();
    let voice = Voice::load(&root.join(".reports/voice"))?;
    eprintln!("model load {:?}", start.elapsed());
    {
        let name = "npsc-short";
        let language = Language::NORWEGIAN;
        let audio =
            roest::wav::read(&root.join(format!("research/rost/brokkr.d/speech/{name}.wav")))?;
        let mut session = voice.start(language, "")?;
        let mut first = None;
        let start = Instant::now();
        let mut publish = |event| {
            if let Progress::Preview {
                committed,
                tentative,
            } = event
                && !(committed.is_empty() && tentative.is_empty())
            {
                first.get_or_insert(start.elapsed());
            }
        };
        for chunk in audio.chunks(320) {
            let due = roest::audio::duration(session.samples + chunk.len());
            std::thread::sleep(due.saturating_sub(start.elapsed()));
            session.push(chunk, &mut publish)?;
        }
        let release = Instant::now();
        let Outcome::Text(text) = session.finish(&Control::default(), &mut publish)? else {
            bail!("no text from {name}");
        };
        eprintln!(
            "{name} {:?}, first {first:?}, release to final {:?}",
            roest::audio::duration(audio.len()),
            release.elapsed()
        );
        assert!(first.is_some());
        assert!(text.contains("arktiske"));
    }

    let mut session = voice.start(Language::NORWEGIAN, "")?;
    session.push(&[0.0; SAMPLE_RATE], &mut |_| {})?;
    assert!(session.finish(&Control::default(), &mut |_| {})? == Outcome::NoSpeech);
    let control = Control::default();
    let mut session = voice.start(Language::NORWEGIAN, "")?;
    session.push(&[0.0; SAMPLE_RATE], &mut |_| {})?;
    assert!(session.finish(&control, &mut |_| control.cancel())? == Outcome::Cancelled);
    Ok(())
}

#[test]
fn matching_size_is_not_enough_to_load_a_model() -> Result<()> {
    let file = Path::new(env!("CARGO_MANIFEST_DIR")).join("src/lib.rs");
    let size = file.metadata()?.len();
    let error = verify(&file, size, &"0".repeat(64)).expect_err("wrong digest");
    assert!(error.to_string().contains("SHA-256 mismatch"));
    Ok(())
}
