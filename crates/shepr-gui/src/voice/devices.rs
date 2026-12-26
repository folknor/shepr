//! The PipeWire ALSA plugin exposes one PCM for the graph. Resolve its
//! individual capture nodes on demand, without changing the desktop default.
use crate::limits;
use shepr_platform::supervised::{
    ChildBudget, ChildEnd, ChildStream, Overflow, PreparedChild, StreamSpec, SupervisedRun,
    run_supervised,
};
use std::{path::Path, time::Instant};

#[derive(Clone)]
pub(super) struct Device {
    pub pcm: String,
    pub label: String,
}

impl Default for Device {
    fn default() -> Self {
        Self {
            pcm: "default".into(),
            label: "System default".into(),
        }
    }
}

fn sources(bytes: &[u8]) -> serde_json::Result<Vec<Device>> {
    let nodes = serde_json::from_slice::<Vec<serde_json::Value>>(bytes)?;
    Ok(nodes
        .iter()
        .filter_map(|node| {
            let props = &node["info"]["props"];
            if props["media.class"] != "Audio/Source" {
                return None;
            }
            let name = props["node.name"].as_str()?;
            // Pass one literal NODE argument, never another ALSA option.
            if name.is_empty()
                || !name
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b"._-".contains(&b))
            {
                return None;
            }
            Some(Device {
                pcm: format!("pipewire:NODE={name}"),
                label: props["node.description"]
                    .as_str()
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .unwrap_or(name)
                    .into(),
            })
        })
        .collect())
}

pub(super) fn list(selected: &str) -> Vec<Device> {
    static BUDGET: ChildBudget = ChildBudget::new("microphones", 1);
    let mut devices = vec![Device::default()];
    let report = run_supervised(
        SupervisedRun {
            budget: &BUDGET,
            extra_pipes: 0,
            deadline: Instant::now() + limits::MIC_SCAN,
            streams: vec![
                StreamSpec {
                    stream: ChildStream::Stdout,
                    cap: limits::MIC_NODE_BYTES,
                    overflow: Overflow::Terminate,
                },
                StreamSpec {
                    stream: ChildStream::Stderr,
                    cap: 4096,
                    overflow: Overflow::Discard,
                },
            ],
        },
        |_| {
            let mut command = shepr_platform::child_command("pw-dump", Path::new("/"));
            command.arg("Node");
            PreparedChild {
                command,
                stdin: None,
            }
        },
    );
    if matches!(report.end, ChildEnd::Exited(status) if status.success()) {
        match sources(&report.streams[0].bytes) {
            Ok(inputs) => devices.extend(inputs),
            Err(error) => {
                super::worker::failure(selected, "parse pw-dump Node", &error.to_string());
            }
        }
    } else {
        let stderr = String::from_utf8_lossy(&report.streams[1].bytes);
        super::worker::failure(
            selected,
            "pw-dump Node",
            &format!("{:?} {}", report.end, stderr.trim()),
        );
    }
    match shepr_voice::capture_devices() {
        Ok(names) => devices.extend(names.into_iter().map(|pcm| Device {
            label: format!("ALSA   {pcm}"),
            pcm,
        })),
        Err(error) => super::worker::failure(selected, "list ALSA inputs", &format!("{error:#}")),
    }
    devices
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_named_audio_sources_become_pcm_arguments() {
        let inputs = sources(br#"[
          {"info":{"props":{"media.class":"Audio/Sink","node.name":"out"}}},
          {"info":{"props":{"media.class":"Audio/Source","node.name":"a,ROLE=x"}}},
          {"info":{"props":{"media.class":"Audio/Source","node.name":"mic-1.2","node.description":"Desk"}}}
        ]"#).expect("valid nodes");
        assert!(sources(b"invalid").is_err());
        assert_eq!(inputs.len(), 1);
        assert_eq!(inputs[0].label, "Desk");
        assert_eq!(inputs[0].pcm, "pipewire:NODE=mic-1.2");
    }
}
