//! The pane shells shepr runs, and the validated path of one, shared by config
//! and the PTY.

use std::path::{Path, PathBuf};

/// The shells a pane may run. Agent resume types a command into the pane's
/// shell quoted as POSIX words (`crate::shell_quote`), which only the POSIX
/// family parses as written: nu has no `'\''` concatenation and csh expands
/// `!` inside single quotes. So [`ResolvedShell::new`] admits these alone.
pub const POSIX_SHELL_NAMES: &[&str] = &["sh", "bash", "dash", "zsh", "ksh", "mksh"];

/// Whether a program name names a shell a pane may run, from
/// [`POSIX_SHELL_NAMES`].
pub fn is_pane_shell_name(name: &str) -> bool {
    POSIX_SHELL_NAMES.contains(&name)
}

/// The absolute path of a shell named in [`POSIX_SHELL_NAMES`].
///
/// Keeping it here lets the PTY consume it without depending on config.
/// Whether the file can be executed is for the resolver that found it, which
/// reads the disk; this type holds only what the path itself says.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ResolvedShell(PathBuf);

impl ResolvedShell {
    /// The error reads on from the name of the setting the path came from.
    pub fn new(path: PathBuf) -> Result<Self, String> {
        if !path.is_absolute() {
            return Err(format!(
                "resolves to {}, which is not an absolute path",
                path.display()
            ));
        }
        if !path
            .file_name()
            .and_then(std::ffi::OsStr::to_str)
            .is_some_and(is_pane_shell_name)
        {
            return Err(format!(
                "resolves to {}, which is not a POSIX shell shepr can run panes in ({})",
                path.display(),
                POSIX_SHELL_NAMES.join(", ")
            ));
        }
        Ok(Self(path))
    }

    /// A stand-in program under any name, for the fixture crates only: a
    /// textlint rule refuses a call anywhere else.
    ///
    /// # Panics
    ///
    /// When `path` is not absolute.
    #[doc(hidden)]
    pub fn for_fixture(path: PathBuf) -> Self {
        assert!(path.is_absolute(), "fixture shell {}", path.display());
        Self(path)
    }

    pub fn path(&self) -> &Path {
        &self.0
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_relative_shell_is_never_minted() {
        let err = ResolvedShell::new("zsh".into()).expect_err("relative shell");
        assert!(err.contains("absolute"), "{err}");
    }

    #[test]
    fn only_the_shared_list_is_minted() {
        for name in POSIX_SHELL_NAMES {
            let path = Path::new("/nonexistent").join(name);
            let shell = ResolvedShell::new(path.clone()).expect("a listed shell");
            assert_eq!(shell.path(), path);
        }
        for name in ["fish", "nu", "BASH", "-bash", "sh.fixture"] {
            let err = ResolvedShell::new(Path::new("/nonexistent").join(name))
                .expect_err("an unlisted shell");
            assert!(err.contains("not a POSIX shell"), "{err}");
        }
    }
}
