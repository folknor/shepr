//! Store each choice separately so a language change in another window
//! cannot restore an old microphone selection.
use super::devices::Device;
use shepr_platform::publish_file::{PublishTarget, publish_private};
use std::{
    fs, io,
    path::PathBuf,
    sync::{Mutex, PoisonError},
};

// A failed rescue in one window must also stop saves from its siblings.
static UNSAVED: Mutex<Vec<PathBuf>> = Mutex::new(Vec::new());

fn preserve(name: &str, data: &[u8]) -> io::Result<String> {
    for number in 1_u64.. {
        let copy = format!("{name}.damaged-{number}");
        let target = path(&copy)?;
        match publish_private(&target, &mut &data[..], 0o600, PublishTarget::CreateOnly) {
            Ok(_) => return Ok(copy),
            Err(e) if e.kind() == io::ErrorKind::AlreadyExists => {
                if fs::read(&target).is_ok_and(|bytes| bytes == data) {
                    return Ok(copy);
                }
            }
            Err(e) => return Err(e),
        }
    }
    unreachable!()
}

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
    let file = match path(name) {
        Ok(file) => file,
        Err(e) => {
            problems.push(format!("Cannot locate {name}. Using default. {e}"));
            return None;
        }
    };
    let mut blocked = UNSAVED.lock().unwrap_or_else(PoisonError::into_inner);
    blocked.retain(|p| p != &file);
    match fs::read(&file) {
        Ok(data) => {
            if let Some(value) = parse(&data) {
                return Some(value);
            }
            match preserve(name, &data) {
                Ok(copy) => {
                    problems.push(format!(
                        "Cannot read {name}. Using default. Saved as {copy}."
                    ));
                    return None;
                }
                Err(e) => problems.push(format!("Cannot back up {name}. {e}")),
            }
        }
        Err(e) if e.kind() == io::ErrorKind::NotFound => return None,
        Err(e) => super::worker::failure("preferences", name, &e.to_string()),
    }
    blocked.push(file);
    problems.push(format!(
        "Cannot read {name}. Using default. Saving disabled."
    ));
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
    let file = path(name)?;
    let blocked = UNSAVED.lock().unwrap_or_else(PoisonError::into_inner);
    if blocked.contains(&file) {
        return Err(io::Error::other("Unreadable preference has no backup"));
    }
    publish_private(&file, &mut data, 0o600, PublishTarget::ReplaceExisting)?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn saving_defaults_preserves_each_distinct_damaged_list() -> io::Result<()> {
        let env = shepr_test_support::IsolatedEnv::new();
        env.set("XDG_STATE_HOME", env.path().join("state"));
        for (index, bytes) in [(1, b"{"), (2, b"[")] {
            write("names.json", bytes)?;
            for _ in 0..2 {
                let mut problems = Vec::new();
                let value = read(
                    "names.json",
                    |b| serde_json::from_slice::<serde_json::Value>(b).ok(),
                    &mut problems,
                );
                assert!(value.is_none());
                assert_eq!(problems.len(), 1);
            }
            write("names.json", b"[true,[]]")?;
            assert_eq!(
                fs::read(path(&format!("names.json.damaged-{index}"))?)?,
                bytes
            );
        }
        assert_eq!(fs::read(path("names.json.damaged-1")?)?, b"{");
        assert!(!path("names.json.damaged-3")?.try_exists()?);
        Ok(())
    }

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
