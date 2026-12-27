#[derive(Clone)]
pub(super) struct Device {
    pub source: String,
    pub label: String,
}

impl Default for Device {
    fn default() -> Self {
        Self {
            source: "default".into(),
            label: "System default".into(),
        }
    }
}

pub(super) fn list(selected: &str) -> Vec<Device> {
    let mut devices = vec![Device::default()];
    match shepr_voice::capture_devices() {
        Ok(inputs) => devices.extend(
            inputs
                .into_iter()
                .map(|(source, label)| Device { source, label }),
        ),
        Err(error) => super::worker::failure(selected, "list microphones", &format!("{error:#}")),
    }
    devices
}
