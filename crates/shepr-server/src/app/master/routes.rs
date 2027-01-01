//! Each order pins its own drive destinations. Parse TOML for syntax but
//! deserialize only routing fields. A presentation edit cannot invalidate
//! a receipt wait. The sibling receives only the pin, never the live file.
use std::collections::HashSet;
use std::io::{self, Read};
use std::path::{Path, PathBuf};

use serde::Deserialize;
use serde_json::{Value, json};
use shepr_api::schema::master::Action;
use shepr_config::{MachineLabel, SshTarget};

use super::failure;

#[derive(Clone)]
pub(super) struct Routes {
    path: PathBuf,
    mapping: Mapping,
    refused: HashSet<String>,
}

#[derive(Clone, PartialEq)]
struct Mapping {
    local: MachineLabel,
    machines: Vec<Machine>,
}

#[derive(Clone, PartialEq, Deserialize)]
struct Machine {
    label: MachineLabel,
    ssh: SshTarget,
}

#[derive(Default, Deserialize)]
#[serde(default)]
struct Projection {
    local: shepr_config::LocalConfig,
    fleet_clients: Option<Vec<MachineLabel>>,
    machines: Vec<Machine>,
}

fn read(path: &Path) -> io::Result<String> {
    let file = match shepr_platform::open_regular_file(path) {
        Ok(file) => file.map_err(io::Error::other)?,
        Err(e) if e.kind() == io::ErrorKind::NotFound
            && path.symlink_metadata().is_err_and(|e| e.kind() == io::ErrorKind::NotFound) =>
        {
            return Ok(String::new());
        }
        Err(e) => return Err(e),
    };
    let mut text = String::new();
    file.take(shepr_config::MAX_CONFIG_BYTES + 1)
        .read_to_string(&mut text)?;
    if text.len() as u64 > shepr_config::MAX_CONFIG_BYTES {
        return Err(io::ErrorKind::InvalidData.into());
    }
    Ok(text)
}

impl Mapping {
    fn load(path: &Path) -> io::Result<Self> {
        let text = read(path).map_err(|_| failure("Cannot read client.toml for machine routes"))?;
        let text = text.strip_prefix('\u{feff}').unwrap_or(&text);
        let Projection {
            local,
            fleet_clients,
            mut machines,
        } = toml::from_str(text).map_err(|error: toml::de::Error| {
            // TOML diagnostics can quote private values. Only expose coordinates.
            let Some(span) = error.span() else {
                return failure("Invalid client.toml machine routes");
            };
            let (line, column) = shepr_core::text_position::line_column(text, span.start);
            io::Error::other(super::CallFailure(format!(
                "Invalid client.toml at line {line}, column {column}"
            )))
        })?;
        // Same origin, self-entry and uniqueness rules as validate_client.
        let local = local
            .label
            .or_else(|| MachineLabel::parse(shepr_platform::host_names()?.short()).ok())
            .ok_or_else(|| failure("Cannot resolve client.toml local.label"))?;
        let mut seen = HashSet::new();
        if machines
            .iter()
            .any(|m| !seen.insert(m.label.as_str().to_ascii_lowercase()))
        {
            return Err(failure("Duplicate client.toml machines.label"));
        }
        if fleet_clients.is_some_and(|clients| !clients.iter().any(|l| l.same_name(&local))) {
            machines.clear();
        } else {
            machines.retain(|m| !m.label.same_name(&local));
        }
        Ok(Self { local, machines })
    }
}

impl Routes {
    pub(super) fn load(path: &Path) -> io::Result<Self> {
        Ok(Self {
            mapping: Mapping::load(path)?,
            path: path.to_owned(),
            refused: HashSet::new(),
        })
    }

    fn target(&self, label: &str) -> Option<&str> {
        self.mapping
            .machines
            .iter()
            .find(|m| m.label.as_str() == label)
            .map(|m| m.ssh.as_str())
    }

    pub(super) fn observe(&mut self, output: &Value) {
        for row in output["machines"]
            .as_array()
            .map_or(std::slice::from_ref(output), Vec::as_slice)
        {
            if row["login_refused"] == true
                && let Some(label) = row["machine"].as_str()
                && let Some(target) = self.target(label).map(str::to_owned)
            {
                self.refused.insert(target);
            }
        }
    }

    pub(super) fn missing(&self, action: &Action) -> Option<String> {
        let name = action.machine()?;
        if name == self.mapping.local.as_str() || self.target(name).is_some() {
            return None;
        }
        Some(format!(
            "{name} is not configured. The available machines are {}.",
            self.available().collect::<Vec<_>>().join(", ")
        ))
    }

    pub(super) fn refused(&self, label: &str) -> bool {
        self.target(label)
            .is_some_and(|ssh| self.refused.contains(ssh))
    }

    // A cowbell preview contacts its own fleet, outside the pinned routes.
    pub(super) fn can_preview(&self) -> bool {
        self.refused.is_empty()
    }

    fn available(&self) -> impl Iterator<Item = &str> {
        std::iter::once(self.mapping.local.as_str()).chain(
            self.mapping
                .machines
                .iter()
                .filter(|m| !self.refused.contains(m.ssh.as_str()))
                .map(|m| m.label.as_str()),
        )
    }

    pub(super) fn labels(&self) -> Value {
        json!(self.available().collect::<Vec<_>>())
    }

    pub(super) fn refused_labels(&self) -> Vec<&str> {
        self.mapping
            .machines
            .iter()
            .filter(|m| self.refused.contains(m.ssh.as_str()))
            .map(|m| m.label.as_str())
            .collect()
    }

    // Compare immediately before every drive dispatch, including automatic
    // waits. SSH can resolve different strings to one host or retarget an
    // unchanged alias. Only identical target strings can be grouped here.
    pub(super) fn pin(&self, action: &Action) -> io::Result<Value> {
        if Mapping::load(&self.path)? != self.mapping {
            return Err(failure(
                "machine mapping changed, give a new order to check the destination",
            ));
        }
        if self.missing(action).is_some() {
            return Err(failure("Drive destination outside the pinned machine routes"));
        }
        let requested = action.machine();
        if requested.is_some_and(|name| self.refused(name)) {
            return Err(failure("SSH already refused this target in this turn"));
        }
        let mut seen = HashSet::new();
        let machines: Vec<_> = self
            .mapping
            .machines
            .iter()
            .filter(|m| !self.refused.contains(m.ssh.as_str()))
            .filter(|m| match requested {
                Some(name) => m.label.as_str() == name,
                None => seen.insert(m.ssh.as_str()),
            })
            .map(|m| json!({"label":m.label.as_str(),"ssh":m.ssh.as_str(),"palette":"blue"}))
            .collect();
        Ok(json!({"local_label":self.mapping.local.as_str(),"machines":machines}))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use shepr_test_support::ScratchDir;

    const CONFIG: &str = "fleet_clients=['LOCAL']
[local]
label='local'
[[machines]]
label='away'
ssh='one'
palette='blue'
[[machines]]
label='alias'
ssh='one'
palette='blue'
[[machines]]
label='desk'
ssh='two'
palette='blue'
";

    fn list(name: Option<&str>) -> Action {
        Action::List {
            machine: name.map(str::to_owned),
            show: false,
        }
    }

    #[test]
    fn receipt_checks_routes_only_and_never_quotes_bad_values() {
        let dir = ScratchDir::new("master-routes");
        let path = dir.join("client.toml");
        let write = |text: &str| std::fs::write(&path, text).expect("config");
        write(CONFIG);
        let routes = Routes::load(&path).expect("pin");
        let send = super::super::tests::start();
        let wait = Action::Wait {
            machine: "desk".into(),
            pane_id: "w2:p1".parse().expect("pane"),
            submission: "exact".into(),
        };
        assert_eq!(routes.pin(&send).expect("send")["machines"][0]["ssh"], "two");
        write(&format!("{CONFIG}\n[keys]\nprefix=12\n"));
        assert!(routes.pin(&wait).is_ok());
        for bad in ["[private-marker", "[local]\nlabel=12 # private-marker"] {
            write(bad);
            let error = routes.pin(&wait).expect_err("invalid");
            let reason = super::super::safe_reason(&error).expect("safe location");
            assert!(reason.contains("line") && !reason.contains("private-marker"));
        }
        for changed in [CONFIG.replace("two", "three"), CONFIG.replace("LOCAL", "other")] {
            write(&changed);
            let error = routes.pin(&wait).expect_err("remapped");
            assert!(error.to_string().contains("mapping changed"));
            assert_eq!(routes.labels(), json!(["local", "away", "alias", "desk"]));
        }
        assert_eq!(Routes::load(&path).expect("new order").labels(), json!(["local"]));
        std::fs::remove_file(&path).expect("remove");
        std::fs::create_dir(&path).expect("unreadable");
        assert!(routes.pin(&wait).expect_err("directory").to_string().contains("Cannot read"));
    }

    #[test]
    fn list_once_per_target_and_refuse_every_alias() {
        let dir = ScratchDir::new("master-fleet");
        let path = dir.join("client.toml");
        std::fs::write(&path, CONFIG).expect("config");
        let mut routes = Routes::load(&path).expect("pin");
        let all = list(None);
        let first = routes.pin(&all).expect("fleet");
        assert_eq!(first["machines"].as_array().expect("machines").len(), 2);
        assert_eq!(first["machines"][0]["label"], "away");
        let alias = routes.pin(&list(Some("alias"))).expect("explicit");
        assert_eq!(alias["machines"][0]["label"], "alias");
        routes.observe(&json!({"machines":[
            {"machine":"away","login_refused":true},
            {"machine":"desk","error":"Permission denied","outcome":"failed"}
        ]}));
        assert_eq!(routes.refused_labels(), ["away", "alias"]);
        assert_eq!(routes.labels(), json!(["local", "desk"]));
        for name in ["away", "alias"] {
            let explicit = list(Some(name));
            assert!(routes.missing(&explicit).is_none());
            assert!(routes.pin(&explicit).is_err());
        }
        assert_eq!(
            routes.missing(&list(Some("bygg"))).as_deref(),
            Some("bygg is not configured. The available machines are local, desk.")
        );
        let snapshot = routes.pin(&all).expect("second list");
        assert_eq!(snapshot["machines"].as_array().expect("machines").len(), 1);
        assert_eq!(snapshot["machines"][0]["label"], "desk");
    }
}
