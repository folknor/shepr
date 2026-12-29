//! Read-only project paths. Call only from a disposable filesystem worker.
use crate::discovery::{Discovery, discover, is_absence};
use std::{
    collections::{BTreeMap, HashSet},
    fs,
    path::Path,
};

use crate::limits::WALK_ENTRIES;

const SKIP_DIRS: &[&str] = &[".git", "target", "node_modules"];

#[derive(Default)]
pub struct Listing {
    /// Project-relative regular files and explicit directories (trailing slash).
    /// Only a complete status stream can give a file a ranking boost.
    pub paths: BTreeMap<String, bool>,
    pub changes_unknown: bool,
    pub paths_incomplete: bool,
}

pub fn listing(root: &Path) -> Option<Listing> {
    match discover(root) {
        Discovery::Unreadable(_) => None,
        Discovery::Outside => walk(root, WALK_ENTRIES),
        Discovery::Checkout(info) => {
            let project = fs::canonicalize(root).ok()?;
            let prefix = project.strip_prefix(&info.repo_root).ok()?;
            let run = |args: &[&str]| {
                let output = crate::run_git(root, args).ok()?;
                output.status.success().then_some(output.stdout)
            };
            // Keep Git's cwd scope and ignore rules. Porcelain -z always
            // names paths from the checkout, even with a "." pathspec.
            let files = run(&[
                "ls-files",
                "--full-name",
                "--cached",
                "--others",
                "--exclude-standard",
                "-z",
            ])?;
            let status = run(&[
                "status",
                "--porcelain=v1",
                "--no-renames",
                "--untracked-files=all",
                "--ignore-submodules=all",
                "-z",
                "--",
                ".",
            ]);
            Some(git_paths(root, prefix, &files, status.as_deref()))
        }
    }
}

fn git_paths(root: &Path, prefix: &Path, files: &[u8], status: Option<&[u8]>) -> Listing {
    use std::os::unix::ffi::OsStrExt;

    let changed = status.and_then(|bytes| {
        let mut changed = HashSet::new();
        for record in bytes.split_inclusive(|b| *b == 0) {
            let [_, _, b' ', name @ .., 0] = record else {
                return None;
            };
            changed.insert(name);
        }
        Some(changed)
    });
    let mut list = Listing {
        changes_unknown: changed.is_none(),
        ..Listing::default()
    };
    for record in files.split_inclusive(|b| *b == 0) {
        let Some(raw) = record.strip_suffix(&[0]) else {
            list.paths_incomplete = true;
            continue;
        };
        let path = Path::new(std::ffi::OsStr::from_bytes(raw));
        let Ok(relative) = path.strip_prefix(prefix) else {
            list.paths_incomplete = true;
            continue;
        };
        let Some(name) = display_name(relative) else {
            list.paths_incomplete = true;
            continue;
        };
        match fs::symlink_metadata(root.join(relative)) {
            Ok(meta) if meta.is_file() => {
                let modified = changed.as_ref().is_some_and(|set| set.contains(raw));
                list.paths.insert(name, modified);
            }
            Ok(_) => {}
            // Deleted, or its folder became a file.
            Err(error) if is_absence(&error) => {}
            Err(_) => list.paths_incomplete = true,
        }
    }
    list
}

fn display_name(path: &Path) -> Option<String> {
    let name = path.to_str()?;
    (!name.is_empty() && !name.contains(char::is_control)).then(|| name.to_owned())
}

// Outside Git include empty directories too. Neither source follows links.
fn walk(root: &Path, mut budget: usize) -> Option<Listing> {
    let mut pending = vec![root.to_owned()];
    let mut list = Listing::default();
    while let Some(dir) = pending.pop() {
        let entries = match fs::read_dir(&dir) {
            Ok(entries) => entries,
            Err(_) if dir == root => return None,
            Err(_) => {
                list.paths_incomplete = true;
                continue;
            }
        };
        for entry in entries {
            if budget == 0 {
                list.paths_incomplete = true;
                return Some(list);
            }
            budget -= 1;
            let Ok((path, ty)) = entry.and_then(|e| e.file_type().map(|ty| (e.path(), ty))) else {
                list.paths_incomplete = true;
                continue;
            };
            if !ty.is_file() && !ty.is_dir() {
                continue;
            }
            let Some(mut name) = path.strip_prefix(root).ok().and_then(display_name) else {
                list.paths_incomplete = true;
                continue;
            };
            if ty.is_dir() {
                if path
                    .file_name()
                    .and_then(|n| n.to_str())
                    .is_some_and(|n| SKIP_DIRS.contains(&n))
                {
                    continue;
                }
                pending.push(path);
                name.push('/');
            }
            list.paths.insert(name, false);
        }
    }
    Some(list)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_support::git_written_fixture as git;
    #[test]
    fn names_git_and_walk() {
        let env = shepr_test_support::IsolatedEnv::new();
        let root = env.path().join("orchard");
        fs::create_dir_all(root.join("one/two/three/four/five")).expect("nested");
        let file = "one/two/three/four/five/a.rs";
        for name in [file, "tracked", "hidden"] {
            fs::write(root.join(name), "").expect("file");
        }
        assert!(listing(&root).expect("walk").paths.contains_key(file));
        git(&root, &["init", "-q"]);
        git(&root, &["add", "tracked"]);
        fs::write(root.join(".gitignore"), "hidden\ntracked\n").expect("ignore");
        let list = listing(&root).expect("git");
        assert!(list.paths[file]);
        assert!(list.paths["tracked"]);
        assert!(!list.paths.contains_key("hidden"));
        fs::remove_file(root.join("tracked")).expect("remove");
        assert!(!listing(&root).expect("git").paths.contains_key("tracked"));
    }

    #[test]
    fn nested_project_keeps_valid_siblings_and_checkout_relative_changes() {
        use std::os::unix::{ffi::OsStrExt, fs::symlink};
        let env = shepr_test_support::IsolatedEnv::new();
        let root = env.path().join("orchard");
        let sub = root.join("sub");
        fs::create_dir_all(&sub).expect("nested");
        for name in ["a", "sub/a", "sub/b"] {
            fs::write(root.join(name), "").expect("file");
        }
        symlink("a", sub.join("link")).expect("link");
        let bad = sub.join(std::ffi::OsStr::from_bytes(b"bad\xff"));
        fs::write(bad, "").expect("raw name");
        let plain = listing(&sub).expect("walk");
        assert!(plain.paths_incomplete);
        assert_eq!(plain.paths.len(), 2);
        let limited = walk(&sub, 3).expect("limited");
        assert!(limited.paths_incomplete);
        assert!(!limited.paths.is_empty());
        git(&root, &["init", "-q"]);
        git(&root, &["add", "a", "sub/a", "sub/b"]);
        git(
            &root,
            &[
                "-c",
                "user.name=Test",
                "-c",
                "user.email=t@example.org",
                "commit",
                "-qm",
                "base",
            ],
        );
        fs::write(sub.join("a"), "changed").expect("edit");
        fs::write(sub.join("new"), "").expect("new");
        let list = listing(&sub).expect("git");
        assert!(list.paths_incomplete);
        assert!(!list.changes_unknown);
        assert_eq!(list.paths.len(), 3);
        assert!(list.paths["a"]);
        assert!(list.paths["new"]);
        assert!(!list.paths["b"]);
        let unknown = git_paths(&sub, Path::new("sub"), b"sub/a\0", None);
        assert!(unknown.changes_unknown);
        assert!(!unknown.paths["a"]);
        // A tracked path below what is a file now is deleted, not unlisted.
        let replaced = git_paths(&sub, Path::new("sub"), b"sub/a/old\0", Some(b""));
        assert!(replaced.paths.is_empty());
        assert!(!replaced.paths_incomplete);
    }
}
