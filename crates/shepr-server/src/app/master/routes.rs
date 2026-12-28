//! Freeze only validated routes, never key bindings or other client settings.
//! The sibling validates this private projection independently. It cannot
//! reopen a changed user file between comparison and dispatch.
use shepr_core::env::EnvVar;
use std::{
    collections::HashSet,
    io::{self, Write},
    path::PathBuf,
    sync::OnceLock,
};
use tokio::process::Command;

#[derive(Clone, Default)]
pub(super) struct Routes {
    mapping: OnceLock<Mapping>,
    refused: HashSet<String>,
}

#[derive(Clone, PartialEq)]
struct Mapping {
    local: String,
    machines: Vec<(String, String)>,
}

fn current() -> io::Result<Mapping> {
    let paths = shepr_paths::AppPaths::resolve_with_config().map_err(io::Error::other)?;
    let config = shepr_config::load_client_validated(&paths)
        .map_err(|_| io::Error::other("invalid client configuration"))?;
    Ok(Mapping {
        local: config.local_label().as_str().into(),
        machines: config
            .machines()
            .iter()
            .map(|m| (m.label.as_str().into(), m.ssh.as_str().into()))
            .collect(),
    })
}

pub(super) struct Snapshot(PathBuf);
impl Drop for Snapshot {
    fn drop(&mut self) {
        let _cleanup = std::fs::remove_dir_all(&self.0);
    }
}

impl Routes {
    pub(super) fn observe(&mut self, output: &serde_json::Value) {
        for row in output["machines"]
            .as_array()
            .map_or(std::slice::from_ref(output), Vec::as_slice)
        {
            if row["login_refused"] == true
                && let Some(label) = row["machine"].as_str()
            {
                self.refused.insert(label.to_owned());
                if let Some(mapping) = self.mapping.get()
                    && let Some((_, target)) =
                        mapping.machines.iter().find(|(name, _)| name == label)
                {
                    self.refused.extend(
                        mapping
                            .machines
                            .iter()
                            .filter(|(_, ssh)| ssh == target)
                            .map(|(name, _)| name.clone()),
                    );
                }
            }
        }
    }

    // A model call pins the complete mapping before seeing any labels.
    // Refused logins remain configured and have their own explanation.
    pub(super) fn missing(&self, action: &shepr_api::schema::master::Action) -> Option<String> {
        use shepr_api::schema::master::Action;
        let name = match action {
            Action::List {
                machine: Some(name),
                ..
            }
            | Action::Show { machine: name, .. }
            | Action::Read { machine: name, .. }
            | Action::Wait { machine: name, .. }
            | Action::Project { machine: name, .. }
            | Action::Start { machine: name, .. }
            | Action::Prompt { machine: name, .. } => name,
            Action::Bz { .. }
            | Action::Deployment { .. }
            | Action::Publish { .. }
            | Action::List { machine: None, .. }
            | Action::Layout { .. } => return None,
        };
        let mapping = self.mapping.get()?;
        let labels = std::iter::once(mapping.local.as_str())
            .chain(mapping.machines.iter().map(|(label, _)| label.as_str()))
            .collect::<Vec<_>>();
        (!labels.contains(&name.as_str())).then(|| {
            format!(
                "{name} is not configured. The configured machines are {}.",
                labels.join(", ")
            )
        })
    }

    pub(super) fn refused(&self, label: &str) -> bool {
        self.refused.contains(label)
    }

    // A cowbell preview contacts its own fleet, outside the pinned routes.
    pub(super) fn can_preview(&self) -> bool {
        self.refused.is_empty()
    }

    pub(super) fn labels(&self) -> io::Result<serde_json::Value> {
        let mapping = self.checked()?;
        let labels = std::iter::once(&mapping.local)
            .chain(
                mapping
                    .machines
                    .iter()
                    .map(|(label, _)| label)
                    .filter(|label| !self.refused(label)),
            )
            .collect::<Vec<_>>();
        Ok(serde_json::json!(labels))
    }

    fn checked(&self) -> io::Result<Mapping> {
        let mapping = current()?;
        if self.mapping.get_or_init(|| mapping.clone()) != &mapping {
            return Err(io::Error::other(
                "machine mapping changed, give a new order to check the destination",
            ));
        }
        Ok(mapping)
    }

    pub(super) fn pin(&self, command: &mut Command) -> io::Result<Snapshot> {
        let mapping = self.checked()?;
        let mut text = format!("[local]\nlabel={}\n", serde_json::json!(mapping.local));
        for (label, ssh) in mapping.machines {
            if !self.refused(&label) {
                text.push_str(&format!(
                    "[[machines]]\nlabel={}\nssh={}\npalette=\"blue\"\n",
                    serde_json::json!(label),
                    serde_json::json!(ssh)
                ));
            }
        }
        let paths = shepr_paths::AppPaths::resolve_with_config().map_err(io::Error::other)?;
        let root = paths.runtime_dir().join(format!(
            "routes-{:016x}",
            shepr_platform::unpredictable_token()?
        ));
        std::fs::create_dir(&root)?;
        let snapshot = Snapshot(root);
        let client = paths
            .client_config_file()
            .ok_or_else(|| io::Error::other("no config path"))?;
        let dir = snapshot.0.join(
            client
                .parent()
                .and_then(|p| p.file_name())
                .ok_or_else(|| io::Error::other("no config directory"))?,
        );
        shepr_platform::create_private_directory_all(&dir)?;
        shepr_platform::create_private_file(
            &dir.join(
                client
                    .file_name()
                    .ok_or_else(|| io::Error::other("no config name"))?,
            ),
        )?
        .write_all(text.as_bytes())?;
        command.env(EnvVar::XdgConfigHome, &snapshot.0);
        Ok(snapshot)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn unchanged_label_cannot_be_reassigned() {
        let env = shepr_test_support::IsolatedEnv::new();
        let paths = shepr_paths::AppPaths::resolve_with_config().expect("paths");
        shepr_platform::create_private_directory_all(paths.runtime_dir()).expect("runtime");
        shepr_platform::create_private_directory_all(paths.config_dir().expect("directory"))
            .expect("config");
        let path = paths.client_config_file().expect("client");
        let configure = |target: &str| {
            std::fs::write(&path, format!("[local]\nlabel=\"local\"\n[[machines]]\nlabel=\"desk\"\nssh=\"{target}\"\npalette=\"blue\"\n")).expect("config");
        };
        configure("one");
        let routes = Routes::default();
        let mut command = Command::new("shepr");
        let preview = routes.pin(&mut command).expect("preview");
        configure("two");
        assert!(routes.pin(&mut command).is_err());
        env.set(EnvVar::XdgConfigHome, &preview.0);
        assert!(routes.checked().is_ok());
    }

    #[test]
    fn repeated_fleet_discovery_omits_refused_targets_only() {
        let env = shepr_test_support::IsolatedEnv::new();
        let paths = shepr_paths::AppPaths::resolve_with_config().expect("paths");
        shepr_platform::create_private_directory_all(paths.runtime_dir()).expect("runtime");
        shepr_platform::create_private_directory_all(paths.config_dir().expect("directory"))
            .expect("config");
        let mut config = String::from("[local]\nlabel=\"local\"\n");
        for (label, target) in [("away", "one"), ("alias", "one"), ("desk", "two")] {
            config.push_str(&format!(
                "[[machines]]\nlabel=\"{label}\"\nssh=\"{target}\"\npalette=\"blue\"\n"
            ));
        }
        std::fs::write(paths.client_config_file().expect("client"), config).expect("config");
        let mut routes = Routes::default();
        routes.labels().expect("freeze");
        let list = |name: &str| shepr_api::schema::master::Action::List {
            show: false,
            machine: Some(name.into()),
        };
        assert_eq!(
            routes.missing(&list("bygg")).as_deref(),
            Some("bygg is not configured. The configured machines are local, away, alias, desk.")
        );
        assert_eq!(routes.missing(&list("desk")), None);
        routes.observe(&serde_json::json!({"machines":[
            {"machine":"away","login_refused":true},
            {"machine":"desk","error":"Permission denied","outcome":"failed"}
        ]}));
        let expected = serde_json::json!(["local", "desk"]);
        assert_eq!(routes.labels().expect("labels"), expected);
        let snapshot = routes.pin(&mut Command::new("shepr")).expect("pin");
        env.set(EnvVar::XdgConfigHome, &snapshot.0);
        assert_eq!(Routes::default().labels().expect("drive sees"), expected);
    }
}
