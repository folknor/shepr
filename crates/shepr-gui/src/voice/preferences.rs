//! Store each choice separately so a language change in another window
//! cannot restore an old microphone selection.
use super::devices::Device;
use shepr_platform::publish_file::{PublishTarget, publish_private};
use std::{fs, io, path::PathBuf};

pub(super) fn path(name: &str) -> io::Result<PathBuf> {
    let dir = shepr_paths::AppPaths::resolve()
        .map_err(io::Error::other)?
        .gui_directory();
    fs::create_dir_all(&dir)?;
    Ok(dir.join(name))
}

pub(crate) fn read<T>(
    name: &str,
    parse: impl FnOnce(&[u8]) -> Option<T>,
    problems: &mut Vec<String>,
) -> Option<T> {
    match path(name).and_then(fs::read) {
        Ok(data) => {
            if let Some(value) = parse(&data) {
                return Some(value);
            }
        }
        Err(e) if e.kind() == io::ErrorKind::NotFound => return None,
        Err(e) => super::worker::failure("preferences", name, &e.to_string()),
    }
    problems.push(format!("Cannot read {name}. Using default."));
    None
}

pub(super) fn load(problems: &mut Vec<String>) -> (Device, bool) {
    let mic = read(
        "microphone.json",
        |bytes| {
            let (source, label) = serde_json::from_slice::<(String, String)>(bytes).ok()?;
            (!source.is_empty() && !label.is_empty()).then_some(Device { source, label })
        },
        problems,
    )
    .unwrap_or_default();
    let english = read(
        "dictation-language",
        |bytes| match bytes {
            b"English" => Some(true),
            b"Norwegian" => Some(false),
            _ => None,
        },
        problems,
    )
    .unwrap_or_default();
    (mic, english)
}

pub(super) fn save(device: Option<&Device>, language: &str) -> io::Result<()> {
    let (name, data) = match device {
        Some(d) => (
            "microphone.json",
            serde_json::to_vec(&(&d.source, &d.label))?,
        ),
        None => ("dictation-language", language.as_bytes().to_vec()),
    };
    write(name, &data)
}

pub(crate) fn write(name: &str, mut data: &[u8]) -> io::Result<()> {
    publish_private(
        &path(name)?,
        &mut data,
        0o600,
        PublishTarget::ReplaceExisting,
    )?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn damage_is_local_and_missing_files_are_quiet() -> io::Result<()> {
        let env = shepr_test_support::IsolatedEnv::new();
        env.set("XDG_STATE_HOME", env.path().join("state"));
        let mut problems = Vec::new();
        let _initial = load(&mut problems);
        assert!(problems.is_empty());
        write("microphone.json", b"{")?;
        save(None, "English")?;
        let (mic, english) = load(&mut problems);
        assert!(english);
        assert_eq!(mic.source, "default");
        assert_eq!(problems.len(), 1);
        write("dictation-language", b"invalid")?;
        assert!(!load(&mut problems).1);
        assert_eq!(problems.len(), 3);
        Ok(())
    }

    #[test]
    fn language_and_microphone_survive_independent_changes() -> io::Result<()> {
        let env = shepr_test_support::IsolatedEnv::new();
        env.set("XDG_STATE_HOME", env.path().join("state"));
        let (mic, english) = load(&mut Vec::new());
        assert_eq!(mic.source, "default");
        assert!(!english);
        save(
            Some(&Device {
                source: "desk".into(),
                label: "Desk".into(),
            }),
            "Norwegian",
        )?;
        save(None, "English")?;
        let (mic, english) = load(&mut Vec::new());
        assert_eq!(mic.source, "desk");
        assert!(english);
        save(Some(&Device::default()), "Norwegian")?;
        let (mic, english) = load(&mut Vec::new());
        assert_eq!(mic.source, "default");
        assert!(english);
        Ok(())
    }
}
