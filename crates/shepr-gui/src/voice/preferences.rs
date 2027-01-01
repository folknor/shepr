//! Microphone and language retain their independent on-disk formats.
use super::{Device, Key, Store};
use std::io;

pub(super) fn load(store: &mut Store) -> (Device, bool) {
    let mic = store
        .read(Key::Microphone, |bytes| {
            let (source, label) = serde_json::from_slice::<(String, String)>(bytes).ok()?;
            (!source.is_empty() && !label.is_empty()).then_some(Device { source, label })
        })
        .unwrap_or_default();
    let english = store
        .read(Key::Language, |bytes| match bytes {
            b"English" => Some(true),
            b"Norwegian" => Some(false),
            _ => None,
        })
        .unwrap_or_default();
    (mic, english)
}

pub(super) fn save_device(store: &Store, d: &Device) -> io::Result<()> {
    store.write(
        Key::Microphone,
        &serde_json::to_vec(&(&d.source, &d.label))?,
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn language_and_microphone_survive_independent_changes() -> io::Result<()> {
        let scratch = shepr_test_support::ScratchDir::new("microphone");
        let mut store = Store::new(scratch.path().to_owned());
        let (mic, english) = load(&mut store);
        assert_eq!(mic.source, "default");
        assert!(!english && store.problems.is_empty());
        store.write(Key::Microphone, b"{")?;
        store.write(Key::Language, b"English")?;
        let (mic, english) = load(&mut store);
        assert!(english);
        assert_eq!(mic.source, "default");
        assert_eq!(store.problems.len(), 1);
        save_device(
            &store,
            &Device {
                source: "desk".into(),
                label: "Desk".into(),
            },
        )?;
        let (mic, english) = load(&mut store);
        assert_eq!(mic.source, "desk");
        assert!(english);
        store.write(Key::Language, b"invalid")?;
        let (mic, english) = load(&mut store);
        assert_eq!(mic.source, "desk");
        assert!(!english);
        assert_eq!(store.problems.len(), 2);
        Ok(())
    }
}
