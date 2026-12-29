use anyhow::{Context, Result, ensure};
use roest::listen::{WakeWords, Words};
use roest::wake::{ENCODER_FILE, FrontEnd, MEL_FILE, Word};
pub use roest::{Probability, wake::ThresholdSource};
use std::fs;
use std::path::{Path, PathBuf};

pub(super) fn check_stt(path: &Path) -> Result<()> {
    let len = fs::metadata(path)
        .with_context(|| format!("inspect {}", path.display()))?
        .len();
    // NbAiLab q5_0 pins from rost models.tsv. Names are immaterial.
    let digest = match len {
        175_209_680 => "2a9025afb6e825fc4ae6a46671e0cb2f43e62f1dec87270deea6fe61b5285a20",
        539_212_484 => "18733de634af639a43b0f8c5f5a2ea0920de4c5b32a5570ec130981581c0e5e7",
        1_081_140_203 => "feb5951ae694a62cfeb81fb501f6cfa8cc50d96bcddb1e4e8215f7006bac23a2",
        _ => anyhow::bail!(
            "unsupported or damaged {} (expected nb-whisper small, medium or large q5_0)",
            path.display()
        ),
    };
    super::verify(path, len, digest)
}

pub fn stt_files(models: &Path) -> Result<Vec<PathBuf>> {
    list(&models.join("stt"), "bin")
}
pub fn wake_files(models: &Path) -> Result<Vec<PathBuf>> {
    list(&models.join("wake_word"), "onnx")
}

fn list(dir: &Path, extension: &str) -> Result<Vec<PathBuf>> {
    let entries = match fs::read_dir(dir) {
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
        result => result.with_context(|| format!("list {}", dir.display()))?,
    };
    let mut files = Vec::new();
    for entry in entries {
        let path = entry?.path();
        if path.extension().is_some_and(|ext| ext == extension)
            && !matches!(
                path.file_name().and_then(|s| s.to_str()),
                Some(MEL_FILE | ENCODER_FILE)
            )
            && fs::metadata(&path)
                .with_context(|| format!("inspect {}", path.display()))?
                .is_file()
        {
            files.push(path);
        }
    }
    files.sort();
    Ok(files)
}

pub struct Wake {
    pub threshold: ThresholdSource,
    pub(super) words: WakeWords,
}

impl Wake {
    /// The window supplies its JSON parser for a top-level probability_cutoff.
    pub fn load<E: std::error::Error + Send + Sync + 'static>(
        path: &Path,
        configured: Option<Probability>,
        parse: impl FnOnce(&[u8]) -> Result<Option<Probability>, E>,
    ) -> Result<Self> {
        let (threshold, _) = ThresholdSource::load(path, configured, parse)?;
        ensure!(
            threshold.value().get() > 0.,
            "zero wake threshold for {}",
            path.display()
        );
        let word = classifier(path, threshold.value())?;
        // The shared v0.5.1 exports have stable pins in rost models.tsv.
        let dir = path.parent().context("missing wake directory")?;
        super::verify(
            &dir.join(MEL_FILE),
            1_087_958,
            "ba2b0e0f8b7b875369a2c89cb13360ff53bac436f2895cced9f479fa65eb176f",
        )?;
        super::verify(
            &dir.join(ENCODER_FILE),
            1_326_578,
            "70d164290c1d095d1d4ee149bc5e00543250a7316b59f31d056cff7bd3075c1f",
        )?;
        let front = FrontEnd::load(dir)?;
        Ok(Self {
            threshold,
            words: WakeWords::new(front, Words::wake_only(word)),
        })
    }
}

fn classifier(path: &Path, threshold: Probability) -> Result<Word> {
    let load = || -> Result<_> {
        let meta = fs::metadata(path)?;
        ensure!(
            meta.is_file() && meta.len() <= 16 << 20,
            "invalid classifier file"
        );
        Ok(Word::from_bytes("wake", &fs::read(path)?, threshold)?)
    };
    load().with_context(|| format!("load {}", path.display()))
}

#[test]
#[ignore = "owner's local rost model collection"]
fn survey_models() -> Result<()> {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../../røst/models");
    let files = wake_files(&root)?;
    assert!(!files.is_empty());
    for file in &files {
        classifier(file, ThresholdSource::Default.value())?;
    }
    for path in stt_files(&root)? {
        super::Voice::load_paths(&path, &root.join("vad/silero_vad.onnx"))?;
    }
    Ok(())
}

#[test]
fn candidates_and_failures() -> Result<()> {
    let scratch = shepr_test_support::ScratchDir::new("voice-models");
    let root = scratch.path();
    assert!(wake_files(root)?.is_empty());
    let dir = root.join("wake_word");
    fs::create_dir(&dir)?;
    for name in [MEL_FILE, ENCODER_FILE, "broken.onnx", "ignored.json"] {
        fs::write(dir.join(name), b"broken")?;
    }
    let path = dir.join("broken.onnx");
    assert_eq!(wake_files(root)?, std::slice::from_ref(&path));
    let result = Wake::load(&path, None, |_| Ok::<_, std::io::Error>(None));
    assert!(result.is_err_and(|e| e.to_string().contains("broken.onnx")));
    fs::write(path.with_extension("json"), b"bad")?;
    let result = Wake::load(&path, None, |_| Err(std::io::Error::other("bad cutoff")));
    assert!(result.is_err_and(|e| e.to_string().contains("broken.json")));
    assert!(check_stt(&path).is_err_and(|e| e.to_string().contains("broken.onnx")));
    Ok(())
}
