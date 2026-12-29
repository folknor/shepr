//! Freeze only validated routes, never key bindings or other client settings.
//! The sibling validates this private projection independently. It cannot
//! reopen a changed user file between comparison and dispatch.
use std::{collections::HashSet, io, sync::OnceLock};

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

    // Send only routes over stdin. Local project discovery needs the host's
    // XDG_CONFIG_HOME for the registry and profile namespace.
    pub(super) fn pin(&self) -> io::Result<serde_json::Value> {
        let mapping = self.checked()?;
        let machines: Vec<_> = mapping
            .machines
            .into_iter()
            .filter(|(label, _)| !self.refused(label))
            .map(|(label, ssh)| serde_json::json!({"label":label,"ssh":ssh,"palette":"blue"}))
            .collect();
        Ok(serde_json::json!({"local_label":mapping.local,"machines":machines}))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn unchanged_label_cannot_be_reassigned() {
        let _env = shepr_test_support::IsolatedEnv::new();
        let paths = shepr_paths::AppPaths::resolve_with_config().expect("paths");
        shepr_platform::create_private_directory_all(paths.config_dir().expect("directory"))
            .expect("config");
        let path = paths.client_config_file().expect("client");
        let configure = |target: &str| {
            std::fs::write(&path, format!("[local]\nlabel=\"local\"\n[[machines]]\nlabel=\"desk\"\nssh=\"{target}\"\npalette=\"blue\"\n")).expect("config");
        };
        configure("one");
        let routes = Routes::default();
        let preview = routes.pin().expect("preview");
        configure("two");
        assert!(routes.pin().is_err());
        assert_eq!(preview["machines"][0]["ssh"], "one");
        assert_eq!(preview["local_label"], "local");
    }

    #[test]
    fn repeated_fleet_discovery_omits_refused_targets_only() {
        let _env = shepr_test_support::IsolatedEnv::new();
        let paths = shepr_paths::AppPaths::resolve_with_config().expect("paths");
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
        let snapshot = routes.pin().expect("pin");
        assert_eq!(snapshot["machines"].as_array().expect("machines").len(), 1);
        assert_eq!(snapshot["machines"][0]["label"], "desk");
    }
}
