//! Store each choice separately so a language change in another window
//! cannot restore an old microphone selection.
use super::devices::Device;
use shepr_platform::publish_file::{PublishTarget, publish_private};
use std::{fs, io, path::PathBuf};

fn path(name: &str) -> io::Result<PathBuf> {
    let dir = shepr_paths::AppPaths::resolve()
        .map_err(io::Error::other)?
        .gui_directory();
    fs::create_dir_all(&dir)?;
    Ok(dir.join(name))
}

fn read(name: &str) -> Option<Vec<u8>> {
    match path(name).and_then(fs::read) {
        Ok(data) => Some(data),
        Err(e) => {
            if e.kind() != io::ErrorKind::NotFound {
                super::worker::failure("preferences", name, &e.to_string());
            }
            None
        }
    }
}

pub(super) fn load() -> (Device, bool) {
    let mic = read("microphone.json")
        .and_then(|bytes| {
            let (source, label) = serde_json::from_slice::<(String, String)>(&bytes).ok()?;
            Some(Device { source, label })
        })
        .unwrap_or_default();
    (
        mic,
        read("dictation-language").as_deref() == Some(b"English"),
    )
}

pub(super) fn save(device: Option<&Device>, language: &str) -> io::Result<()> {
    let (name, data) = match device {
        Some(d) => (
            "microphone.json",
            serde_json::to_vec(&(&d.source, &d.label))?,
        ),
        None => ("dictation-language", language.as_bytes().to_vec()),
    };
    publish_private(
        &path(name)?,
        &mut data.as_slice(),
        0o600,
        PublishTarget::ReplaceExisting,
    )?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn language_and_microphone_survive_independent_changes() -> io::Result<()> {
        let env = shepr_test_support::IsolatedEnv::new();
        env.set("XDG_STATE_HOME", env.path().join("state"));
        let (mic, english) = load();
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
        let (mic, english) = load();
        assert_eq!(mic.source, "desk");
        assert!(english);
        save(Some(&Device::default()), "Norwegian")?;
        let (mic, english) = load();
        assert_eq!(mic.source, "default");
        assert!(english);
        Ok(())
    }
}
