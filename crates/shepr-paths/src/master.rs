//! A durable Running event owns one stem across server replacements.
//! The detached supervisor receives the pending and exit paths explicitly.
//! The next server, the window and stop must still find the same files.
use std::io::{self, Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};

const RUNNING: &str = "running";

#[derive(Clone)]
pub struct MasterPaths(PathBuf);

impl MasterPaths {
    pub fn new(data_dir: &Path) -> Self {
        Self(data_dir.join("master"))
    }

    pub fn root(&self) -> &Path {
        &self.0
    }

    pub fn conversation(&self) -> PathBuf {
        self.0.join("conversation.jsonl")
    }

    pub fn attempt(&self, chat: &str, revision: usize) -> DeployPaths {
        DeployPaths(self.0.join(format!("deploy-{chat}-{revision}")))
    }

    /// Stop has no conversation open. A held lease takes precedence over
    /// an unreadable entry, and an unreadable entry over a clean negative.
    pub fn running_deploy(&self) -> io::Result<bool> {
        let files = match std::fs::read_dir(self.root()) {
            Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(false),
            result => result?,
        };
        let mut result = Ok(false);
        for entry in files {
            match entry {
                Ok(file) if file.path().extension().is_some_and(|ext| ext == RUNNING) => {
                    match deploy_running(&file.path()) {
                        Ok(true) => return Ok(true),
                        Ok(false) => {}
                        Err(error) => result = Err(error),
                    }
                }
                Err(error) => result = Err(error),
                Ok(_) => {}
            }
        }
        result
    }
}

pub struct DeployPaths(PathBuf);

impl DeployPaths {
    pub fn stem(&self) -> &Path {
        &self.0
    }

    pub fn running(&self) -> PathBuf {
        self.0.with_extension(RUNNING)
    }

    pub fn pending(&self) -> PathBuf {
        self.0.with_extension("pending")
    }

    pub fn exit(&self) -> PathBuf {
        self.0.with_extension("exit")
    }

    pub fn output(&self) -> PathBuf {
        self.0.with_extension("out")
    }

    /// Bound reads even when a build has written a very large log.
    pub fn tail(&self, limit: usize) -> io::Result<String> {
        let mut file = std::fs::File::open(self.output())?;
        let start = file.metadata()?.len().saturating_sub(limit as u64);
        file.seek(SeekFrom::Start(start))?;
        let mut bytes = Vec::new();
        file.take(limit as u64).read_to_end(&mut bytes)?;
        Ok(String::from_utf8_lossy(&bytes).into_owned())
    }
}

/// The supervisor inherits the exclusive lock. Process numbers in stale
/// files are never evidence, and the observer never takes an exclusive lock.
pub fn deploy_running(lock: &Path) -> io::Result<bool> {
    use std::fs::{File, TryLockError};
    let file = File::open(lock)?;
    match file.try_lock_shared() {
        Ok(()) => Ok(false),
        Err(TryLockError::WouldBlock) => Ok(true),
        Err(TryLockError::Error(e)) => Err(e),
    }
}
