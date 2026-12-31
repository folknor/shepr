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
    pub host: Option<String>,
    pub machines: Vec<String>,
    pub fleet: BTreeMap<String, Distribution>,
    pub profiles: Profiles,
    pub entries: BTreeMap<String, Project>,
    pub unknown: Vec<String>,
}

#[derive(Serialize, Deserialize, Default)]
pub struct Project {
    pub programs: Option<BTreeMap<String, Observation>>,
    pub profiles: Option<Profiles>,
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

#[derive(Serialize, Deserialize, Default)]
pub struct Distribution {
    pub checkouts: Vec<String>,
    pub builds: Vec<String>,
    pub after: bool,
}
#[derive(Serialize, Deserialize)]
pub enum Observation {
    Seen,
    Missing,
    Unknown,
}

pub type Profiles = BTreeMap<String, Profile>;
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Eq)]
pub struct Settings {
    pub model: Option<String>,
    pub effort: Option<String>,
    pub sandbox: Option<String>,
}

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Eq)]
pub struct Profile {
    pub comment: Option<String>,
    pub codex: Option<Settings>,
    pub claude: Option<Settings>,
    pub grok: Option<Settings>,
    pub maki: Option<Settings>,
    pub agy: Option<Settings>,
}
#[derive(Deserialize, Default)]
struct Layer {
    #[serde(default)]
    profiles: Profiles,
}
#[derive(Deserialize)]
struct Registry {
    #[serde(default)]
    profiles: Profiles,
    #[serde(default)]
    _hosts: BTreeMap<String, Host>,
}
#[derive(Deserialize)]
struct Host {
    #[serde(default)]
    projects: BTreeMap<String, String>,
}

#[derive(Deserialize)]
struct Build {
    builder: Option<String>,
    #[serde(default)]
    install: Vec<String>,
}
#[derive(Deserialize)]
struct Cowbell {
    build: Option<Build>,
    #[serde(default)]
    after: BTreeMap<String, serde::de::IgnoredAny>,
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
    toml::from_str(&crate::io::read_registry(file)?).ok()
}

type Deployments = Result<BTreeMap<String, Deployment>, &'static str>;

fn deployments(home: &Path) -> Deployments {
    let source = crate::io::read_registry(&home.join("Programs/deploy/deploy.toml"))
        .ok_or("Local deploy manifest missing or unreadable")?;
    let mut config: Deploy =
        toml::from_str(&source).map_err(|_| "Malformed local deploy manifest")?;
    let default = config.defaults.and_then(|d| d.host);
    for entry in config.projects.values_mut() {
        if entry.host.is_none() {
            entry.host.clone_from(&default);
        }
    }
    Ok(config.projects)
}

/// Whether `name` can name one project: a single path component without
/// control characters. Every registry, the CLI and Master use this rule.
pub fn valid_project_name(name: &str) -> bool {
    valid(name)
}

/// The same rule for the other names the registries hold (machines, programs,
/// parts of a path pattern).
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
        Self::sources(home).0
    }

    /// Keep private deployment details out of the serializable catalog. Select
    /// from the very map that contributed the checkout path to this catalog.
    pub fn deployment(home: &Path, name: &str) -> Result<(Deployment, PathBuf), &'static str> {
        let (catalog, projects) = Self::sources(home);
        let entry = projects?
            .remove(name)
            .ok_or("Project missing from local deploy checkout")?;
        let path = catalog
            .resolve(home, name)
            .ok_or("Conflicting or invalid local deployment path")?;
        Ok((entry, path))
    }

    fn sources(home: &Path) -> (Self, Deployments) {
        let config = env::xdg_config_home_with(|key| match key {
            env::EnvVar::Home => Ok(Some(home.to_owned())),
            _ => env::read_path(key).map_err(Into::into),
        })
        .ok();
        let host = shepr_platform::host_names();
        Self::load(
            home,
            config.as_deref(),
            host.as_ref().map(shepr_platform::HostNames::short),
        )
    }

    /// Enrichment is opt-in. Plain project resolution and deploy checks
    /// never scan workspace members or project configuration.
    pub fn inventory(home: &Path) -> Self {
        let mut catalog = Self::local(home);
        catalog.enrich(home);
        catalog
    }

    /// The inventory with one project's entry, for a caller that asks about
    /// that project. No other project's files are read. `resolve` answers for
    /// this name as the whole catalog does.
    pub fn project_inventory(home: &Path, name: &str) -> Self {
        let mut catalog = Self::local(home);
        catalog.entries.retain(|entry, _| entry == name);
        catalog.enrich(home);
        catalog
    }

    fn enrich(&mut self, home: &Path) {
        let known = !self.unknown.iter().any(|s| s == "hrafnar");
        for p in self.entries.values_mut() {
            if let Some(path) = p.path.as_ref().filter(|_| p.present == Some(true)) {
                if known {
                    p.profiles = local_profiles(path)
                        .and_then(|local| additions(&self.profiles, local));
                }
                p.programs = programs(path, home);
            }
        }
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

    fn load(home: &Path, config: Option<&Path>, host: Option<&str>) -> (Self, Deployments) {
        let mut catalog = Self {
            host: host.map(str::to_owned),
            ..Self::default()
        };
        let root = home.join("Programs");
        if let Ok(entries) = fs::read_dir(&root) {
            let mut incomplete = false;
            for entry in entries {
                let Ok(entry) = entry else {
                    incomplete = true;
                    continue;
                };
                match fs::metadata(entry.path()) {
                    Ok(m) if !m.is_dir() => continue,
                    Err(e) if e.kind() == std::io::ErrorKind::NotFound => continue,
                    Err(_) => incomplete = true,
                    Ok(_) => {}
                }
                if let Ok(name) = entry.file_name().into_string() {
                    catalog.add(name, Some(entry.path()), "Programs");
                } else {
                    incomplete = true;
                }
            }
            if incomplete {
                catalog.unknown.push("Programs".into());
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
        let deployments = deployments(home);
        if let Ok(projects) = &deployments {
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
        (catalog, deployments)
    }

    fn hrafnar(&mut self, home: &Path, config: Option<&Path>, host: Option<&str>) -> Option<()> {
        let registry: Registry = read(&config?.join("hrafnar/config.toml"))?;
        let host = host?;
        self.profiles = registry.profiles;
        self.machines
            .extend(registry._hosts.keys().filter(|h| valid(h)).cloned());
        let rows = registry._hosts.into_iter().filter(|(name, _)| {
            name.split('.')
                .next()
                .is_some_and(|s| s.eq_ignore_ascii_case(host))
        });
        let mut matches = 0;
        for (_, row) in rows {
            matches += 1;
            for (name, path) in row.projects {
                self.add(name, registered(home, &path), "hrafnar");
            }
        }
        (matches <= 1).then_some(())
    }

    fn cowbell(&mut self, programs: &Path, host: Option<&str>) -> Option<()> {
        let manifest: Cowbell = read(&programs.join("cowbell/cowbell.toml"))?;
        let host = host?;
        if manifest.repos.iter().any(|repo| !valid(repo))
            || manifest.hosts.iter().any(|machine| {
                !valid(machine)
                    || (manifest.only.contains_key(machine) && manifest.skip.contains_key(machine))
            })
            || !manifest.root.is_absolute()
        {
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
        for machine in &manifest.hosts {
            self.machines.push(machine.clone());
            for repo in &manifest.repos {
                let d = self.fleet.entry(repo.clone()).or_default();
                d.after = manifest.after.contains_key(repo);
                if manifest
                    .only
                    .get(machine)
                    .is_some_and(|v| !v.contains(repo))
                    || manifest.skip.get(machine).is_some_and(|v| v.contains(repo))
                {
                    continue;
                }
                d.checkouts.push(machine.clone());
                if manifest
                    .build
                    .as_ref()
                    .is_some_and(|b| b.builder.as_ref() == Some(repo) || b.install.contains(repo))
                {
                    d.builds.push(machine.clone());
                }
            }
        }
        self.machines.sort();
        self.machines.dedup();
        if !manifest.hosts.iter().any(|h| h == host) {
            return Some(());
        }
        let only = manifest.only.get(host);
        let skip = manifest.skip.get(host);
        for name in manifest.repos {
            if only.is_none_or(|v| v.contains(&name)) && !skip.is_some_and(|v| v.contains(&name)) {
                self.add(name.clone(), Some(root.join(name)), "cowbell checkout");
            }
        }
        Some(())
    }
}

fn local_profiles(path: &Path) -> Option<Profiles> {
    let file = path.join(".hrafnar.toml");
    let layer: Layer = match fs::symlink_metadata(&file) {
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Layer::default(),
        Ok(_) => read(&file)?,
        Err(_) => return None,
    };
    Some(layer.profiles)
}

// Inventory keeps the layers separate. Recheck the same constraint when
// consuming a listing, even if the producer already checked its local file.
fn additions(global: &Profiles, local: Profiles) -> Option<Profiles> {
    (!local.keys().any(|n| global.contains_key(n))).then_some(local)
}

pub fn merge_profiles(mut global: Profiles, local: Profiles) -> Option<Profiles> {
    let local = additions(&global, local)?;
    global.extend(local);
    Some(global)
}

#[derive(Deserialize, Default)]
#[serde(default)]
struct Selection {
    install_enabled: Option<bool>,
    install: Vec<String>,
    install_paths: Vec<String>,
    install_except: Vec<String>,
}
#[derive(Deserialize)]
struct InstallStep {
    copy: Option<CopyStep>,
}
#[derive(Deserialize)]
struct CopyStep {
    from: PathBuf,
    to: PathBuf,
}
#[derive(Deserialize)]
struct Policy {
    #[serde(default)]
    install: Vec<InstallStep>,
    #[serde(default)]
    bin: Selection,
    include: Option<serde::de::IgnoredAny>,
}
#[derive(Deserialize)]
struct Manifest {
    package: Option<Package>,
    workspace: Option<Workspace>,
    #[serde(default)]
    bin: Vec<Bin>,
}
#[derive(Deserialize, Default)]
#[serde(default)]
struct Workspace {
    members: Vec<String>,
    exclude: Vec<String>,
}
#[derive(Deserialize)]
struct Package {
    name: String,
    autobins: Option<bool>,
}
#[derive(Deserialize)]
struct Bin {
    name: String,
    path: Option<String>,
}

// Expand workspace-relative directory patterns only. Unsupported patterns
// invalidate the prediction instead of silently dropping possible packages.
fn expand(root: &Path, pattern: &str) -> Option<Vec<PathBuf>> {
    let mut dirs = vec![root.to_owned()];
    for part in pattern.split('/') {
        if part == "." {
            continue;
        }
        if !valid(part) || part.contains(['?', '[', ']']) || part.matches('*').count() > 1 {
            return None;
        }
        let mut next = Vec::new();
        for dir in dirs {
            if let Some((a, b)) = part.split_once('*') {
                for entry in fs::read_dir(dir).ok()? {
                    let entry = entry.ok()?;
                    let n = entry.file_name();
                    let n = n.to_str()?;
                    if n.strip_prefix(a).is_some_and(|rest| rest.ends_with(b))
                        && entry.path().metadata().ok()?.is_dir()
                    {
                        next.push(entry.path());
                    }
                }
            } else {
                next.push(dir.join(part));
            }
        }
        dirs = next;
    }
    Some(dirs)
}

fn bins(path: &Path, m: Manifest) -> Option<(String, Vec<String>)> {
    let pkg = m.package?;
    let mut names: Vec<_> = m.bin.iter().map(|b| b.name.clone()).collect();
    if pkg.autobins != Some(false) {
        if path.join("src/main.rs").try_exists().ok()?
            && !m
                .bin
                .iter()
                .any(|b| b.path.as_deref() == Some("src/main.rs"))
        {
            names.push(pkg.name.clone());
        }
        let dir = path.join("src/bin");
        if dir.try_exists().ok()? {
            for entry in fs::read_dir(dir).ok()? {
                let file = entry.ok()?.path();
                let directory = file.metadata().ok()?.is_dir();
                let target = if directory {
                    file.join("main.rs")
                } else {
                    file.clone()
                };
                if target.extension().is_none_or(|ext| ext != "rs")
                    || !target.try_exists().ok()?
                    || !target.metadata().ok()?.is_file()
                    || m.bin
                        .iter()
                        .any(|b| b.path.as_ref().is_some_and(|p| path.join(p) == target))
                {
                    continue;
                }
                let name = if directory {
                    file.file_name()?
                } else {
                    file.file_stem()?
                };
                names.push(name.to_str()?.to_owned());
            }
        }
    }
    names.iter().all(|n| valid(n)).then_some((pkg.name, names))
}

fn programs(root: &Path, home: &Path) -> Option<BTreeMap<String, Observation>> {
    use std::collections::BTreeSet;
    let policy: Policy = read(&root.join("brokkr.toml"))?;
    if policy.include.is_some() {
        return None;
    }
    let sel = policy.bin;
    if sel.install_enabled == Some(false) {
        return copies(root, home, policy.install, BTreeMap::new());
    }
    let mut manifest: Manifest = read(&root.join("Cargo.toml"))?;
    let ws = manifest.workspace.take().unwrap_or_default();
    let mut paths = BTreeSet::new();
    for pat in ws.members {
        paths.extend(expand(root, &pat)?);
    }
    for pat in ws.exclude {
        for p in expand(root, &pat)? {
            paths.remove(&p);
        }
    }
    paths.remove(root);
    let mut packages = BTreeMap::new();
    if manifest.package.is_some() {
        let (name, targets) = bins(root, manifest)?;
        packages.insert(root.to_owned(), (name, targets));
    }
    for dir in paths {
        packages.insert(dir.clone(), bins(&dir, read(&dir.join("Cargo.toml"))?)?);
    }
    packages.retain(|_, (_, v)| !v.is_empty());
    let mut selected: BTreeSet<_> = sel.install.into_iter().collect();
    for pat in sel.install_paths {
        let old = expand(root, &pat)?
            .into_iter()
            .filter_map(|p| packages.get(&p).map(|(n, _)| n.clone()))
            .collect::<Vec<_>>();
        if old.is_empty() {
            return None;
        }
        selected.extend(old);
    }
    if selected.is_empty() && packages.len() == 1 {
        selected.insert(packages.values().next()?.0.clone());
    }
    for n in sel.install_except {
        if !selected.remove(&n) {
            return None;
        }
    }
    if selected.is_empty() {
        return None;
    }
    let mut out = BTreeMap::new();
    for n in selected {
        for bin in &packages.values().find(|(name, _)| name == &n)?.1 {
            out.insert(bin.clone(), observe(&home.join(".cargo/bin").join(bin)));
        }
    }
    copies(root, home, policy.install, out)
}

fn copies(
    root: &Path,
    home: &Path,
    steps: Vec<InstallStep>,
    mut out: BTreeMap<String, Observation>,
) -> Option<BTreeMap<String, Observation>> {
    // A copy into a user bin directory can declare an additional executable.
    // Command steps are opaque. Never inspect or run their command strings.
    for copy in steps.into_iter().filter_map(|s| s.copy) {
        let Some(to) = copy.to.to_str().and_then(|v| registered(home, v)) else {
            continue;
        };
        if ![
            home.join(".local/bin"),
            home.join(".cargo/bin"),
            home.join("bin"),
        ]
        .iter()
        .any(|d| Some(d.as_path()) == to.parent())
        {
            continue;
        }
        if copy.from.components().any(|c| {
            !matches!(
                c,
                std::path::Component::Normal(_) | std::path::Component::CurDir
            )
        }) {
            continue;
        }
        match observe(&root.join(copy.from)) {
            Observation::Seen => {
                out.insert(to.file_name()?.to_str()?.into(), observe(&to));
            }
            Observation::Unknown => return None,
            Observation::Missing => {}
        }
    }
    Some(out)
}

impl Catalog {
    pub fn effective_profiles(&self, path: &Path) -> Option<Profiles> {
        if self.unknown.iter().any(|s| s == "hrafnar")
            || !self
                .entries
                .values()
                .any(|p| p.present == Some(true) && p.path.as_deref() == Some(path))
        {
            return None;
        }
        merge_profiles(self.profiles.clone(), local_profiles(path)?)
    }
}

fn observe(path: &Path) -> Observation {
    use std::os::unix::fs::PermissionsExt;
    match fs::metadata(path) {
        Ok(m) if m.is_file() && m.permissions().mode() & 0o111 != 0 => Observation::Seen,
        Ok(_) => Observation::Missing,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Observation::Missing,
        Err(_) => Observation::Unknown,
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn deployment_uses_one_manifest_and_checks_the_catalog_path() {
        let env = shepr_test_support::IsolatedEnv::new();
        let home = env.home();
        let manifest = home.join("Programs/deploy/deploy.toml");
        fs::create_dir_all(&manifest).expect("non-file registry");
        let lookup = || Catalog::deployment(&home, "fern");
        assert_eq!(
            lookup().err(),
            Some("Local deploy manifest missing or unreadable")
        );
        fs::remove_dir(&manifest).expect("remove directory");
        fs::write(&manifest, "[private").expect("malformed");
        assert_eq!(lookup().err(), Some("Malformed local deploy manifest"));
        fs::write(&manifest, "[projects]").expect("empty");
        assert_eq!(
            lookup().err(),
            Some("Project missing from local deploy checkout")
        );

        let write = |host| {
            fs::write(
                &manifest,
                format!("[defaults]\nhost='{host}'\n[projects.fern]\ntype='rust'"),
            )
            .expect("manifest");
        };
        write("green");
        let (before, path) = lookup().expect("first survey");
        write("blue");
        let (after, _) = lookup().expect("fresh survey");
        assert_eq!(before.destination().as_deref(), Some("green"));
        assert_eq!(after.destination().as_deref(), Some("blue"));
        assert_eq!(path, home.join("Programs/fern"));

        let config = home.join(".config/hrafnar");
        fs::create_dir_all(&config).expect("registry");
        let host = shepr_platform::host_names().expect("local host");
        fs::write(
            config.join("config.toml"),
            format!("[_hosts.'{}'.projects]\nfern='~/garden'", host.short()),
        )
        .expect("conflicting path");
        assert_eq!(
            lookup().err(),
            Some("Conflicting or invalid local deployment path")
        );
    }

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
        let load = || Catalog::load(home, Some(home), Some("desk")).0;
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
        fs::write(
            &file,
            "[_hosts.desk.projects]\nfern='~/garden'\n[_hosts.\"desk.example\".projects]\nfern='~/garden'",
        )
        .expect("registry");
        assert_eq!(load().resolve(home, "fern"), None);
        fs::write(file, "[").expect("broken");
        assert_eq!(load().unknown, ["hrafnar"]);
        fs::write(
            home.join("Programs/cowbell/cowbell.toml"),
            "root='/garden'\nuser='x'\nhosts=['desk','..']\nrepos=['fern']",
        )
        .expect("manifest");
        std::os::unix::fs::symlink("loop", home.join("Programs/loop")).expect("loop");
        let c = load();
        assert!(c.fleet.is_empty());
        assert!(c.machines.is_empty());
        assert_eq!(c.entries["loop"].present, None);
        assert!(c.unknown.iter().any(|source| source == "Programs"));
    }
}

#[cfg(test)]
mod inventory_tests {
    use super::*;
    #[test]
    fn wildcard_literals_are_disjoint_and_follow_directory_links() {
        let scratch = shepr_test_support::ScratchDir::new("patterns");
        let root = scratch.path();
        fs::create_dir(root.join("abc")).expect("directory");
        std::os::unix::fs::symlink("abc", root.join("abbc")).expect("alias");
        assert_eq!(expand(root, "ab*bc"), Some(vec![root.join("abbc")]));
    }

    #[test]
    fn one_project_is_enriched_alone_and_resolves_as_in_the_whole_catalog() {
        let env = shepr_test_support::IsolatedEnv::new();
        let home = env.home();
        for name in ["fern", "oak"] {
            let project = home.join("Programs").join(name);
            fs::create_dir_all(&project).expect("project");
            fs::write(project.join("brokkr.toml"), "[bin]\ninstall_enabled=false").expect("policy");
        }
        let whole = Catalog::inventory(&home);
        assert!(whole.entries["fern"].programs.is_some());
        assert!(whole.entries["oak"].programs.is_some());
        let one = Catalog::project_inventory(&home, "fern");
        assert_eq!(one.entries.keys().collect::<Vec<_>>(), ["fern"]);
        assert!(one.entries["fern"].programs.is_some());
        for name in ["fern", "new", "a/b"] {
            assert_eq!(
                Catalog::project_inventory(&home, name).resolve(&home, name),
                whole.resolve(&home, name)
            );
        }
    }

    #[test]
    fn names_packages_and_layers() {
        let scratch = shepr_test_support::ScratchDir::new("names");
        let root = scratch.path();
        for dir in [
            "bins/oak/src",
            "bins/elm/src",
            "hrafnar",
            "Programs/cowbell",
        ] {
            fs::create_dir_all(root.join(dir)).expect("fixture");
        }
        let write = |path: &str, body: &str| fs::write(root.join(path), body).expect("write");
        write("Cargo.toml", "[workspace]\nmembers=['bins/*']");
        write(
            "bins/oak/Cargo.toml",
            "[package]\nname='oak-daemon'\n[[bin]]\nname='oak-server'\npath='src/main.rs'",
        );
        write("bins/elm/Cargo.toml", "[package]\nname='elm'");
        write("bins/oak/src/main.rs", "");
        write("bins/elm/src/main.rs", "");
        write(
            "brokkr.toml",
            "[bin]\ninstall_paths=['bins/*']\ninstall_except=['elm']\n[[install]]\ncommand='private'",
        );
        let names = programs(root, root).expect("programs");
        assert_eq!(names.len(), 1);
        assert!(matches!(names["oak-server"], Observation::Missing));
        write("brokkr.toml", "[bin]\ninstall_enabled=false");
        assert!(programs(root, root).expect("disabled").is_empty());
        write(
            "brokkr.toml",
            "[bin]\ninstall_enabled=false\n[[install]]\ncopy={from='tool',to='~/bin/tool'}",
        );
        std::os::unix::fs::symlink("tool", root.join("tool")).expect("loop");
        assert!(programs(root, root).is_none());
        write(
            "hrafnar/config.toml",
            "[profiles.a.codex]\nmodel='m'\nsecret='private'",
        );
        write(
            "Programs/cowbell/cowbell.toml",
            "root='/garden'\nuser='x'\nhosts=['desk','lab']\nrepos=['oak']\n[skip]\nlab=['oak']\n[build]\ninstall=['oak']\n[after]\noak=['private']",
        );
        let c = Catalog::load(root, Some(root), Some("desk")).0;
        assert_eq!(c.fleet["oak"].builds, ["desk"]);
        assert!(c.fleet["oak"].after);
        write(".hrafnar.toml", "[profiles.b.agy]\nmodel='m'");
        assert!(
            local_profiles(root)
                .and_then(|local| additions(&c.profiles, local))
                .expect("additional")
                .contains_key("b")
        );
        write(".hrafnar.toml", "[profiles.a.claude]");
        assert!(
            local_profiles(root)
                .and_then(|local| additions(&c.profiles, local))
                .is_none()
        );
        write(".hrafnar.toml", "private=[");
        assert!(
            local_profiles(root)
                .and_then(|local| additions(&c.profiles, local))
                .is_none()
        );
    }
}
