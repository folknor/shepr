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

#[derive(Default)]
pub(super) struct Picker {
    pub choices: Vec<Device>,
    pub message: Option<&'static str>,
    pending: Option<(std::sync::Arc<()>, gpui::Task<()>)>,
}

impl Picker {
    fn loaded(inputs: Option<Vec<(String, String)>>) -> Self {
        let message = match &inputs {
            None => Some("Could not list microphones."),
            Some(list) if list.is_empty() => Some("No other microphones found."),
            Some(_) => None,
        };
        let mut choices = vec![Device::default()];
        choices.extend(
            inputs
                .into_iter()
                .flatten()
                .map(|(source, label)| Device { source, label }),
        );
        Self {
            choices,
            message,
            pending: None,
        }
    }

    pub(super) fn label(&self, device: &Device) -> String {
        if self
            .choices
            .iter()
            .any(|other| other.label == device.label && other.source != device.source)
        {
            format!("{} ({})", device.label, device.source)
        } else {
            device.label.clone()
        }
    }
}

impl super::Desktop {
    // Each surface owns its waiter. Replacing the picker drops the waiter
    // even when the background Pulse query is still running.
    pub(super) fn scan_inputs(&mut self, panel: bool, cx: &mut gpui::Context<'_, Self>) {
        let selected = self.voice.device.source.clone();
        let generation = std::sync::Arc::new(());
        let request = std::sync::Arc::clone(&generation);
        let task = cx.spawn(async move |this, cx| {
            let inputs = cx
                .background_executor()
                .spawn(async move {
                    shepr_voice::capture_devices()
                        .map_err(|error| {
                            super::worker::failure(
                                &selected,
                                "list microphones",
                                &format!("{error:#}"),
                            );
                        })
                        .ok()
                })
                .await;
            let _result = this.update(cx, |d, cx| {
                let picker = if panel {
                    Some(&mut d.voice.panel.devices)
                } else {
                    d.voice.picker.as_mut()
                };
                if let Some(picker) = picker
                    && let Some((current, _)) = &picker.pending
                    && std::sync::Arc::ptr_eq(current, &request)
                {
                    *picker = Picker::loaded(inputs);
                    cx.notify();
                }
            });
        });
        let picker = Picker {
            choices: Vec::new(),
            message: Some("Looking for microphones..."),
            pending: Some((generation, task)),
        };
        if panel {
            self.voice.panel.devices = picker;
        } else {
            self.voice.picker = Some(picker);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn listing_failure_and_empty_success_keep_default_available() {
        let failed = Picker::loaded(None);
        let empty = Picker::loaded(Some(vec![]));
        assert_ne!(failed.message, empty.message);
        for picker in [failed, empty] {
            assert_eq!(picker.choices.len(), 1);
            assert_eq!(picker.choices[0].source, "default");
        }
    }

    #[test]
    fn duplicate_descriptions_show_sources_without_changing_saved_labels() {
        let picker = Picker::loaded(Some(vec![
            ("a".into(), "USB".into()),
            ("b".into(), "USB".into()),
        ]));
        assert_eq!(picker.label(&picker.choices[1]), "USB (a)");
        assert_eq!(picker.label(&picker.choices[2]), "USB (b)");
        assert_eq!(picker.choices[1].label, "USB");
    }
}
