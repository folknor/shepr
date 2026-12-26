//! A projection of this workstation's registries. Never serialize the
//! source tables or TOML diagnostics (which can include source lines).
use serde::{Deserialize, Serialize};
use shepr_core::env;
use std::{
    collections::BTreeMap,
    fs,
    path::{Path, PathBuf},
};

#[derive(Serialize, Deserialize, Default)]
pub struct Catalog {
    pub entries: BTreeMap<String, Project>,
    pub unknown: Vec<String>,
}

#[derive(Serialize, Deserialize, Default)]
pub struct Project {
    pub path: Option<PathBuf>,
    pub present: Option<bool>,
    pub sources: Vec<String>,
    pub deploy: Option<Target>,
}

#[derive(Serialize, Deserialize, Clone, PartialEq, Eq, Debug)]
pub struct Target {
    pub kind: String,
    pub destination: String,
}

#[derive(Deserialize)]
struct Registry {
    #[serde(default)]
    _hosts: BTreeMap<String, Host>,
}
#[derive(Deserialize)]
struct Host {
    #[serde(default)]
    projects: BTreeMap<String, String>,
}

#[derive(Deserialize)]
struct Cowbell {
    root: PathBuf,
    user: String,
    hosts: Vec<String>,
    repos: Vec<String>,
    #[serde(default)]
    users: BTreeMap<String, String>,
    #[serde(default)]
    only: BTreeMap<String, Vec<String>>,
    #[serde(default)]
    skip: BTreeMap<String, Vec<String>>,
}

#[derive(Deserialize)]
struct Deploy {
    defaults: Option<Defaults>,
    projects: BTreeMap<String, Deployment>,
}
#[derive(Deserialize)]
struct Defaults {
    host: Option<String>,
}

#[derive(Deserialize)]
pub struct Deployment {
    #[serde(rename = "type")]
    pub kind: String,
    host: Option<String>,
    pub repo: Option<String>,
    pub branch: Option<String>,
}

impl Deployment {
    /// For comparing local tool output only. Never put this in a report.
    pub fn destination(&self) -> Option<String> {
        self.host.as_deref().map(str::to_ascii_lowercase)
    }

    pub fn target(&self) -> Option<Target> {
        let host = self.destination()?;
        if host.is_empty()
            || !host
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b"._-".contains(&b))
            || !matches!(self.kind.as_str(), "static" | "node" | "rust" | "release")
        {
            return None;
        }
        // Only SSH aliases go into chat. Keep literal addresses and DNS names private.
        let destination = if host.contains('.') {
            use std::hash::{DefaultHasher, Hash, Hasher};
            let mut h = DefaultHasher::new();
            host.hash(&mut h);
            format!("private-{:016x}", h.finish())
        } else {
            host
        };
        Some(Target {
            kind: self.kind.clone(),
            destination,
        })
    }
}

fn read<T: serde::de::DeserializeOwned>(file: &Path) -> Option<T> {
    toml::from_str(&fs::read_to_string(file).ok()?).ok()
}

pub fn deployments(home: &Path) -> Option<BTreeMap<String, Deployment>> {
    let mut config: Deploy = read(&home.join("Programs/deploy/deploy.toml"))?;
    let default = config.defaults.and_then(|d| d.host);
    for entry in config.projects.values_mut() {
        if entry.host.is_none() {
            entry.host.clone_from(&default);
        }
    }
    Some(config.projects)
}

fn valid(name: &str) -> bool {
    !matches!(name, "" | "." | "..") && !name.contains('/') && !name.contains(char::is_control)
}

fn registered(home: &Path, value: &str) -> Option<PathBuf> {
    for prefix in ["~", "$HOME", "${HOME}"] {
        if value == prefix {
            return Some(home.to_owned());
        }
        if let Some(path) = value.strip_prefix(prefix).and_then(|s| s.strip_prefix('/')) {
            return Some(home.join(path.trim_start_matches('/')));
        }
    }
    let path = Path::new(value);
    (path.is_absolute() && !value.contains('$')).then(|| path.to_owned())
}

impl Catalog {
    pub fn local(home: &Path) -> Self {
        let config = env::xdg_config_home_with(|key| env::read_path(key).map_err(Into::into)).ok();
        let host = shepr_platform::host_names();
        Self::load(
            home,
            config.as_deref(),
            host.as_ref().map(shepr_platform::HostNames::short),
        )
    }

    pub fn resolve(&self, home: &Path, name: &str) -> Option<PathBuf> {
        if !valid(name) {
            return None;
        }
        match self.entries.get(name) {
            Some(entry) => entry.path.clone(),
            None => Some(home.join("Programs").join(name)),
        }
    }

    fn add(&mut self, name: String, path: Option<PathBuf>, source: &str) -> Option<&mut Project> {
        if !valid(&name) {
            self.unknown.push(source.into());
            return None;
        }
        let entry = self.entries.entry(name).or_default();
        let path = path.filter(|p| p.to_str().is_some_and(|s| !s.contains(char::is_control)));
        if entry.sources.is_empty() {
            entry.path = path;
        } else if entry.path != path
            && !entry
                .path
                .as_ref()
                .zip(path.as_ref())
                .is_some_and(|(a, b)| {
                    a.canonicalize()
                        .ok()
                        .is_some_and(|a| Some(a) == b.canonicalize().ok())
                })
        {
            entry.path = None;
        }
        entry.sources.push(source.into());
        Some(entry)
    }

    fn load(home: &Path, config: Option<&Path>, host: Option<&str>) -> Self {
        let mut catalog = Self::default();
        let root = home.join("Programs");
        if let Ok(entries) = fs::read_dir(&root) {
            for entry in entries
                .flatten()
                .filter(|e| fs::metadata(e.path()).is_ok_and(|m| m.is_dir()))
            {
                if let Ok(name) = entry.file_name().into_string() {
                    catalog.add(name, Some(entry.path()), "Programs");
                }
            }
        } else {
            catalog.unknown.push("Programs".into());
        }
        if catalog.hrafnar(home, config, host).is_none() {
            catalog.unknown.push("hrafnar".into());
        }
        if catalog.cowbell(&root, host).is_none() {
            catalog.unknown.push("cowbell checkout".into());
        }
        if let Some(projects) = deployments(home) {
            for (name, project) in projects {
                let target = project.target();
                if target.is_none() {
                    catalog.unknown.push("deploy target".into());
                }
                if let Some(entry) =
                    catalog.add(name.clone(), Some(root.join(name)), "deploy checkout")
                {
                    entry.deploy = target;
                }
            }
        } else {
            catalog.unknown.push("deploy checkout".into());
        }
        for entry in catalog.entries.values_mut() {
            entry.present = entry.path.as_ref().and_then(|p| match fs::metadata(p) {
                Ok(m) => Some(m.is_dir()),
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => Some(false),
                Err(_) => None,
            });
        }
        catalog
    }

    fn hrafnar(&mut self, home: &Path, config: Option<&Path>, host: Option<&str>) -> Option<()> {
        let registry: Registry = read(&config?.join("hrafnar/config.toml"))?;
        let host = host?;
        let mut rows = registry._hosts.into_iter().filter(|(name, _)| {
            name.split('.')
                .next()
                .is_some_and(|s| s.eq_ignore_ascii_case(host))
        });
        if let Some((_, row)) = rows.next() {
            if rows.next().is_some() {
                return None;
            }
            for (name, path) in row.projects {
                self.add(name, registered(home, &path), "hrafnar");
            }
        }
        Some(())
    }

    fn cowbell(&mut self, programs: &Path, host: Option<&str>) -> Option<()> {
        let manifest: Cowbell = read(&programs.join("cowbell/cowbell.toml"))?;
        let host = host?;
        if !manifest.hosts.iter().any(|h| h == host) {
            return Some(());
        }
        let only = manifest.only.get(host);
        let skip = manifest.skip.get(host);
        if only.is_some() && skip.is_some() || !manifest.root.is_absolute() {
            return None;
        }
        let root = if let Some(user) = manifest.users.get(host) {
            Path::new("/home").join(user).join(
                manifest
                    .root
                    .strip_prefix(Path::new("/home").join(manifest.user))
                    .ok()?,
            )
        } else {
            manifest.root
        };
        for name in manifest.repos {
            if only.is_none_or(|v| v.contains(&name)) && !skip.is_some_and(|v| v.contains(&name)) {
                self.add(name.clone(), Some(root.join(name)), "cowbell checkout");
            }
        }
        Some(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn host_membership_conflicts_and_missing_sources() {
        let scratch = shepr_test_support::ScratchDir::new("catalog");
        let home = scratch.path();
        for dir in [
            "Programs/cowbell",
            "Programs/deploy",
            "Programs/fern",
            "hrafnar",
            "garden",
        ] {
            fs::create_dir_all(home.join(dir)).expect("directory");
        }
        let load = || Catalog::load(home, Some(home), Some("desk"));
        assert_eq!(load().unknown.len(), 3);
        fs::write(home.join("Programs/cowbell/cowbell.toml"),format!("root='{}'\nuser='sage'\nhosts=['desk']\nrepos=['fern','oak']\n[only]\ndesk=['fern']",home.join("Programs").display())).expect("manifest");
        fs::write(home.join("Programs/deploy/deploy.toml"),"[defaults]\nhost='Green'\n[projects.fern]\ntype='rust'\n[projects.elm]\ntype='static'\nhost='blue'").expect("deploy");
        let file = home.join("hrafnar/config.toml");
        fs::write(&file,"[_hosts.DESK.projects]\nfern='~/garden'\nmint='$HOME/garden'\n[_hosts.other.projects]\noak='~/garden'").expect("registry");
        let c = load();
        assert!(c.unknown.is_empty());
        assert!(!c.entries.contains_key("oak"));
        assert_eq!(c.entries["fern"].sources.len(), 4);
        assert_eq!(c.resolve(home, "fern"), None);
        assert_eq!(c.resolve(home, "mint"), Some(home.join("garden")));
        assert_eq!(c.resolve(home, "new"), Some(home.join("Programs/new")));
        assert_eq!(
            c.entries["fern"]
                .deploy
                .as_ref()
                .expect("target")
                .destination,
            "green"
        );
        assert_eq!(c.entries["elm"].present, Some(false));
        std::os::unix::fs::symlink(home.join("Programs/fern"), home.join("link")).expect("link");
        fs::write(&file, "[_hosts.desk.projects]\nfern='~/link'").expect("registry");
        assert_eq!(load().entries["fern"].present, Some(true));
        fs::write(file, "[").expect("broken");
        assert_eq!(load().unknown, ["hrafnar"]);
    }
}
