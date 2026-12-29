//! Program lookup for the configured pane shell.

use std::ffi::OsStr;
use std::io;
use std::os::unix::ffi::OsStrExt;
use std::path::{Path, PathBuf};

use shepr_platform::ExecutableStatus;

/// Resolve a program path using the pane's `PATH` and working directory.
///
/// `classify` is the executability check: `shepr_platform::classify_executable`
/// in production, a table in tests.
pub(crate) fn resolve_executable(
    program: &OsStr,
    path: Option<&OsStr>,
    cwd: &Path,
    mut classify: impl FnMut(&Path) -> ExecutableStatus,
) -> io::Result<PathBuf> {
    let program_path = Path::new(program);
    if program_path.is_relative() {
        if program.as_bytes().contains(&b'/') {
            let candidate = cwd.join(program_path);
            return match classify(&candidate) {
                ExecutableStatus::Executable => Ok(candidate),
                status => Err(candidate_error(&candidate, status)),
            };
        }

        let mut count = 0;
        let mut first = None;
        if let Some(path) = path {
            for directory in std::env::split_paths(path) {
                count += 1;
                let candidate = cwd.join(directory).join(program_path);
                let status = classify(&candidate);
                match status {
                    ExecutableStatus::Executable => return Ok(candidate),
                    ExecutableStatus::Directory
                    | ExecutableStatus::NotExecutable
                    | ExecutableStatus::Uninspectable(_) => {
                        first.get_or_insert_with(|| candidate_problem(program_path, status));
                    }
                    ExecutableStatus::Missing => {}
                }
            }
        }
        let detail = match (path, first) {
            (None, _) => "PATH is not set".to_owned(),
            (_, Some(reason)) => format!("{reason} (searched {count} PATH entries)"),
            _ => format!(
                "{} missing from {count} PATH entries",
                program_path.display()
            ),
        };
        return Err(spawn_error(io::ErrorKind::NotFound, detail));
    }

    match classify(program_path) {
        ExecutableStatus::Executable => Ok(program_path.to_path_buf()),
        status => Err(candidate_error(program_path, status)),
    }
}

fn candidate_problem(path: &Path, status: ExecutableStatus) -> String {
    match status {
        ExecutableStatus::Directory => format!("{} exists but is a directory", path.display()),
        ExecutableStatus::NotExecutable => {
            format!("{} exists but is not executable", path.display())
        }
        ExecutableStatus::Uninspectable(kind) => {
            format!("{} cannot be inspected: {kind}", path.display())
        }
        ExecutableStatus::Executable | ExecutableStatus::Missing => String::new(),
    }
}

fn candidate_error(path: &Path, status: ExecutableStatus) -> io::Error {
    let (kind, detail) = match status {
        ExecutableStatus::Directory => (
            io::ErrorKind::InvalidInput,
            format!("{} is a directory", path.display()),
        ),
        ExecutableStatus::NotExecutable => (
            io::ErrorKind::PermissionDenied,
            format!("{} is not executable", path.display()),
        ),
        ExecutableStatus::Missing => (
            io::ErrorKind::NotFound,
            format!("{} does not exist", path.display()),
        ),
        ExecutableStatus::Uninspectable(kind) => (
            kind,
            format!("{} cannot be inspected: {kind}", path.display()),
        ),
        ExecutableStatus::Executable => (
            io::ErrorKind::InvalidInput,
            format!("{} unexpectedly classified as executable", path.display()),
        ),
    };
    spawn_error(kind, detail)
}

fn spawn_error(kind: io::ErrorKind, mut detail: String) -> io::Error {
    detail.insert_str(0, "unable to spawn ");
    io::Error::new(kind, detail)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn failed_search_omits_private_directories() {
        let path = "private:".repeat(1024);
        let error = resolve_executable(
            OsStr::new("bash"),
            Some(OsStr::new(&path)),
            Path::new("/work"),
            |_| ExecutableStatus::NotExecutable,
        )
        .expect_err("no executable");
        assert_eq!(
            error.to_string(),
            "unable to spawn bash exists but is not executable (searched 1025 PATH entries)"
        );
    }

    #[test]
    fn relative_program_with_slash_resolves_from_the_working_directory() {
        let cwd = Path::new("/work");
        let expected = cwd.join("bin/zsh");
        let resolved = resolve_executable(
            OsStr::new("bin/zsh"),
            Some(OsStr::new("/tools")),
            cwd,
            |candidate| {
                if candidate == expected {
                    ExecutableStatus::Executable
                } else {
                    ExecutableStatus::Missing
                }
            },
        )
        .expect("a slash-containing relative path is resolved from cwd");

        assert_eq!(resolved, expected);
    }

    #[test]
    fn bare_program_name_is_searched_on_path() {
        let cwd = Path::new("/work");
        let expected = cwd.join("tools/zsh");
        let resolved = resolve_executable(
            OsStr::new("zsh"),
            Some(OsStr::new("tools:/other")),
            cwd,
            |candidate| {
                if candidate == expected {
                    ExecutableStatus::Executable
                } else {
                    ExecutableStatus::Missing
                }
            },
        )
        .expect("a bare program name is searched on PATH");

        assert_eq!(resolved, expected);
    }
}
