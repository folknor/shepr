//! Read-only project paths. Call only from a disposable filesystem worker.
use crate::discovery::{Discovery, discover};
use std::{
    collections::{BTreeMap, HashSet},
    fs,
    path::Path,
};

#[derive(Default)]
pub struct Listing {
    pub paths: BTreeMap<String, bool>,
    pub changes_unknown: bool,
}

pub fn listing(root: &Path) -> Option<Listing> {
    match discover(root) {
        Discovery::Unreadable(_) => None,
        Discovery::Outside => walk(root),
        Discovery::Checkout(_) => {
            let run = |args: &[&str]| {
                let o = crate::run_git(root, args).ok()?;
                o.status
                    .success()
                    .then(|| String::from_utf8(o.stdout).ok())?
            };
            let files = run(&[
                "ls-files",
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
            let changed: HashSet<_> = status
                .as_deref()
                .unwrap_or_default()
                .split_terminator('\0')
                .filter_map(|s| s.get(3..))
                .collect();
            let mut paths = BTreeMap::new();
            for path in files.split_terminator('\0') {
                if !path.contains(char::is_control) && root.join(path).try_exists().ok()? {
                    paths.insert(path.into(), changed.contains(path));
                }
            }
            Some(Listing {
                paths,
                changes_unknown: status.is_none(),
            })
        }
    }
}

fn walk(root: &Path) -> Option<Listing> {
    let mut pending = vec![root.to_owned()];
    let mut paths = BTreeMap::new();
    let mut budget = 50000usize;
    while let Some(dir) = pending.pop() {
        for e in fs::read_dir(dir).ok()? {
            budget = budget.checked_sub(1)?;
            let e = e.ok()?;
            let path = e.path();
            let ty = e.file_type().ok()?;
            if ty.is_dir() {
                if matches!(
                    e.file_name().to_str(),
                    Some(".git" | "target" | "node_modules")
                ) {
                    continue;
                }
                pending.push(path.clone());
            }
            if ty.is_dir() || ty.is_file() {
                let mut name = path.strip_prefix(root).ok()?.to_str()?.to_owned();
                if name.contains(char::is_control) {
                    continue;
                }
                if ty.is_dir() {
                    name.push('/');
                }
                paths.insert(name, false);
            }
        }
    }
    Some(Listing {
        paths,
        changes_unknown: false,
    })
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
}
