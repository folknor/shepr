//! Run the real CLI at both ends of a local SSH stand-in.
use std::fs;
use std::io::Read;
use std::os::fd::AsRawFd;
use std::os::unix::fs::DirBuilderExt;
use std::path::Path;

use serde_json::{Value, json};
use shepr_test_support::fixture::{self, Step};
use shepr_test_support::{IsolatedEnv, ScratchDir};

#[test]
fn drive_project_discovers_once_and_previews_only_on_caller() {
    let env = IsolatedEnv::new();
    let config = env.home().join(".config/shepr");
    fs::create_dir_all(&config).expect("config");
    fs::write(
        config.join("client.toml"),
        r#"
[local]
label = "caller"
[[machines]]
label = "desk"
ssh = "receiver"
palette = "green"
"#,
    )
    .expect("machines");
    for (code, expected) in [(0, "changes"), (1, "quiet")] {
        check_preview(&env.home(), code, expected);
    }
}

fn check_preview(home: &Path, code: i32, expected: &str) {
    let root = ScratchDir::new("drive-project-cli");
    fs::DirBuilder::new()
        .mode(0o700)
        .create(root.join("r"))
        .expect("runtime");
    let receiver = root.join("receiver");
    fs::create_dir_all(receiver.join("Programs/shepr")).expect("remote checkout");
    let cli = env!("CARGO_BIN_EXE_shepr");
    let log = root.join("calls");
    let host = shepr_platform::host_names().expect("hostname");
    // Both processes run on this kernel. Map its name to the fixture target.
    let path =
        Path::new(env!("CARGO_MANIFEST_DIR")).join(format!("tests/fixtures/cowbell-{code}.json"));
    let report = fs::read_to_string(path)
        .expect("fixture")
        .replace("\"target\"", &json!(host.short()).to_string());
    let doc: Value = serde_json::from_str(&report).expect("mapped report");

    let _ssh = fixture::stand_in(
        &root,
        "ssh",
        &[Step::Exec(vec![
            // host-program-ok: run the generated discovery and receiver scripts as sshd does.
            "/bin/sh".into(),
            "-c".into(),
            r#"echo "$HOME ssh" >> "$LOG"
export HOME="$REMOTE" XDG_RUNTIME_DIR="$REMOTE_RUNTIME"
exec /bin/sh -s"#
                .into(),
        ])],
    );
    std::os::unix::fs::symlink(cli, root.join("shepr")).expect("remote CLI");
    // Step::To truncates regular files. A pipe retains every invocation.
    let (mut reads, writes) = std::io::pipe().expect("preview log");
    let pipe = format!("/proc/{}/fd/{}", std::process::id(), writes.as_raw_fd());
    let _cowbell = fixture::stand_in(
        &root,
        "cowbell",
        &[
            Step::When {
                operands: vec!["--json".into(), "--project=shepr".into()],
                steps: vec![
                    Step::Print(report),
                    Step::To(pipe.into()),
                    Step::PrintEnv("HOME".into()),
                    Step::Exit(code),
                ],
            },
            Step::Exit(42),
        ],
    );
    let output = shepr_platform::child_command(cli, root.path())
        .args(["drive", "project", "desk", "shepr"])
        // Keep the SSH control socket under the Unix path limit.
        .env("XDG_RUNTIME_DIR", "/proc/self/cwd/r")
        .env("PATH", root.path())
        .env("LOG", &log)
        .env("REMOTE", &receiver)
        .env("REMOTE_RUNTIME", root.socket_root().join("receiver"))
        .output()
        .expect("drive project");
    let row: Value =
        serde_json::from_slice(&output.stdout).unwrap_or_else(|e| panic!("{e}: {output:?}"));
    assert_eq!(row["outcome"], expected, "{row}");
    assert_eq!(output.status.code(), Some(i32::from(expected != "quiet")));
    assert_eq!(row["present"], true);
    assert_eq!(row["host"], host.short());
    assert_eq!(row["sync_also_includes"], doc["selection"]["added"]);
    assert_eq!(row["cowbell"], doc);
    drop(writes);
    let mut previews = String::new();
    reads.read_to_string(&mut previews).expect("previews");
    assert_eq!(previews, format!("{}\n", home.display()));
    assert_eq!(
        fs::read_to_string(&log).expect("discovery and receive"),
        format!("{} ssh\n", home.display()).repeat(4)
    );
}
