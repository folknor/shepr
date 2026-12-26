//! Freeze only validated routes, never key bindings or other client settings.
//! The sibling validates this private projection independently. It cannot
//! reopen a changed user file between comparison and dispatch.
use shepr_core::env::EnvVar;
use std::{
    io::{self, Write},
    path::PathBuf,
    sync::OnceLock,
};
use tokio::process::Command;

#[derive(Default)]
pub(super) struct Routes(OnceLock<String>);

fn current() -> io::Result<(String, serde_json::Value)> {
    let paths = shepr_paths::AppPaths::resolve_with_config().map_err(io::Error::other)?;
    let config = shepr_config::load_client_validated(&paths)
        .map_err(|_| io::Error::other("invalid client configuration"))?;
    let mut text = format!(
        "[local]\nlabel={}\n",
        serde_json::json!(config.local_label().as_str())
    );
    for m in config.machines() {
        text.push_str(&format!(
            "[[machines]]\nlabel={}\nssh={}\npalette=\"blue\"\n",
            serde_json::json!(m.label.as_str()),
            serde_json::json!(m.ssh.as_str())
        ));
    }
    let labels = std::iter::once(config.local_label().as_str())
        .chain(config.machines().iter().map(|m| m.label.as_str()))
        .collect::<Vec<_>>();
    Ok((text, serde_json::json!(labels)))
}

pub(super) struct Snapshot(PathBuf);
impl Drop for Snapshot {
    fn drop(&mut self) {
        let _cleanup = std::fs::remove_dir_all(&self.0);
    }
}

impl Routes {
    pub(super) fn labels(&self) -> io::Result<serde_json::Value> {
        let (text, labels) = current()?;
        self.check(&text)?;
        Ok(labels)
    }
    fn check(&self, text: &str) -> io::Result<()> {
        if self.0.get_or_init(|| text.to_owned()) != text {
            return Err(io::Error::other(
                "machine mapping changed, give a new order to check the destination",
            ));
        }
        Ok(())
    }
    pub(super) fn pin(&self, command: &mut Command) -> io::Result<Snapshot> {
        let (text, _) = current()?;
        self.check(&text)?;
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
        assert_eq!(
            current().expect("pinned").0,
            *routes.0.get().expect("snapshot")
        );
    }
}
