//! The target inspects only its directory. Only the original caller can
//! initiate a cowbell preview, after fleet admission and SSH discovery.
//!
//! The preview is advice. It never holds back a start in a listed directory,
//! and only the owner may ask for the sync it describes.
use std::path::Path;
use std::process::Command;
use std::time::Instant;

use serde_json::{Value, json};
use shepr_launch::limits::{DRIVE_PROJECT_BYTES, DRIVE_PROJECT_TIMEOUT};
use shepr_platform::supervised::{
    ChildBudget, ChildEnd, ChildStream, Overflow, PreparedChild, StreamSpec, SupervisedRun,
    run_supervised,
};

use super::Report;

pub(super) fn directory(path: &Path) -> Report {
    let Some(names) = shepr_platform::host_names() else {
        return Report::failed("cannot identify target hostname");
    };
    let present = match path.metadata() {
        Ok(metadata) if metadata.is_dir() => true,
        // A file blocks checkout creation. Reporting missing would suggest
        // that cowbell could populate this path.
        Ok(_) => return Report::failed("project path is not a directory"),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => false,
        Err(error) => return Report::failed(error.to_string()),
    };
    Report::Directory {
        host: names.short().to_owned(),
        inventory: Value::Null,
        present,
    }
}

fn command(name: &str) -> Command {
    let mut cmd = shepr_platform::child_command("cowbell", Path::new("/"));
    cmd.arg("--json").arg(format!("--project={name}"));
    cmd
}

fn dry_run(name: &str) -> Result<Value, String> {
    static BUDGET: ChildBudget = ChildBudget::new("cowbell", 1);
    let cmd = command(name);
    let run = run_supervised(
        SupervisedRun {
            budget: &BUDGET,
            extra_pipes: 0,
            streams: vec![StreamSpec {
                stream: ChildStream::Stdout,
                cap: DRIVE_PROJECT_BYTES,
                overflow: Overflow::Terminate,
            }],
            deadline: Instant::now() + DRIVE_PROJECT_TIMEOUT,
        },
        move |_| PreparedChild {
            command: cmd,
            stdin: None,
        },
    );
    let ChildEnd::Exited(status) = run.end else {
        return Err(format!("cowbell preview failed: {:?}", run.end));
    };
    let doc: Value = serde_json::from_slice(&run.streams[0].bytes)
        .map_err(|e| format!("invalid cowbell report: {e}"))?;
    if doc["schema"] != 2
        || doc["mode"] != "dry"
        || status.code().is_none()
        || doc["exit"] != json!(status.code())
    {
        return Err("unexpected cowbell schema, mode or exit status".into());
    }
    Ok(doc)
}

pub(super) fn preview(label: &str, name: &str, host: &str, present: bool) -> (Value, bool) {
    let mut row = json!({"machine": label, "local": false, "host": host,
        "project": name, "present": present, "outcome": "unknown"});
    let doc = match dry_run(name) {
        Ok(doc) => doc,
        Err(error) => {
            row["error"] = json!(error);
            return (row, true);
        }
    };
    let outcome = assess(&doc, name, host, present).unwrap_or("unknown");
    row["outcome"] = json!(outcome);
    if let Some(added) = doc["selection"]["added"].as_array() {
        row["sync_also_includes"] = json!(added);
    }
    row["cowbell"] = doc;
    (row, outcome != "quiet")
}

// A completed run can propose updates even at exit 0. Clean checkouts
// produce no row at all, as do hosts outside the manifest.
fn assess(doc: &Value, name: &str, host: &str, present: bool) -> Option<&'static str> {
    if doc["outcome"] != "completed"
        || doc["selection"]["named"] != json!([name])
        || doc.get("error").is_some()
    {
        return None;
    }
    for added in doc["selection"]["added"].as_array()? {
        added.as_str()?;
    }
    // Every notice and severity cowbell emits is named here. One it adds later
    // is unknown until somebody decides what it says about the target.
    let mut attention = false;
    for notice in doc["notices"].as_array()? {
        match notice["code"].as_str()? {
            // The scope of the selection. Nested checkouts left out of it are
            // other projects.
            "selection-added" | "selection-left-out" => {}
            "host-unfit-skipped" if notice["host"].as_str()? != host => {}
            // The host was surveyed all the same. Without its root the
            // project is simply missing.
            "root-creatable" | "deadlines-missing" => {
                attention |= notice["host"].as_str()? == host && present;
            }
            "hosts-offline-skipped" => {
                let hosts = notice["hosts"].as_array()?;
                if hosts.is_empty() {
                    return None;
                }
                for skipped in hosts {
                    if skipped.as_str()? == host {
                        return None;
                    }
                }
            }
            _ => return None,
        }
    }
    let report = &doc["report"];
    // Cowbell exits 1 for any fault in the fleet. Every fault has a
    // subject, even when there is no group for the affected checkout.
    let mut fault = false;
    for note in report["needs_you"].as_array()? {
        match note["severity"].as_str()? {
            "fault" => fault = true,
            // Hold is worth reading first but never fails the run, such as a
            // host whose login shell writes to stderr.
            "hold" | "idle" => {}
            _ => return None,
        }
        let who = &note["who"];
        attention |= match who["kind"].as_str()? {
            "host" => who["host"].as_str()? == host,
            "upstream" => who["name"].as_str()? == name,
            "repo" | "pin" | "sync" | "toolchain" => {
                (who["host"].as_str()?, who["path"].as_str()?) == (host, name)
            }
            _ => return None,
        };
    }
    if doc["exit"] != u8::from(fault) {
        return None;
    }
    let target =
        |cell: &Value| Some((cell["host"].as_str()?, cell["path"].as_str()?) == (host, name));
    let mut changes = false;
    for group in report["groups"].as_array()? {
        for action in group["actions"].as_array()? {
            changes |= target(action)?;
        }
        for standing in group["standings"].as_array()? {
            attention |= target(standing)?;
        }
        let about = group["about"].as_array()?;
        if group["kind"].as_str()? == "upstream" {
            attention |= group["name"].as_str()? == name && !about.is_empty();
        } else if !about.is_empty() {
            return None;
        }
    }
    Some(if attention {
        "attention"
    } else if !present {
        "missing"
    } else if changes {
        "changes"
    } else {
        "quiet"
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn directory_probe_distinguishes_missing_and_non_directory() {
        let _env = shepr_test_support::IsolatedEnv::new();
        let scratch = shepr_test_support::ScratchDir::new("drive-project");
        let path = scratch.join("project");
        assert!(matches!(
            directory(&path),
            Report::Directory { present: false, .. }
        ));
        std::fs::write(&path, "").expect("file");
        assert!(matches!(directory(&path), Report::Error { .. }));
        assert!(matches!(
            directory(&scratch),
            Report::Directory { present: true, .. }
        ));
    }

    #[test]
    fn project_names_cannot_enable_apply() {
        let _env = shepr_test_support::IsolatedEnv::new();
        let cmd = command("--apply");
        assert_eq!(
            cmd.get_args().collect::<Vec<_>>(),
            ["--json", "--project=--apply"]
        );
    }

    fn fixture(exit: u8) -> Value {
        let path = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join(format!("tests/fixtures/cowbell-{exit}.json"));
        serde_json::from_slice(&std::fs::read(path).expect("read fixture")).expect("report")
    }

    #[test]
    fn completed_preview_is_scoped_to_the_target() {
        let doc = fixture(0);
        assert_eq!(assess(&doc, "shepr", "target", true), Some("changes"));
        assert_eq!(assess(&doc, "shepr", "source", true), Some("attention"));
        assert_eq!(assess(&doc, "shepr", "target", false), Some("missing"));
        assert_eq!(assess(&doc, "shepr", "other", true), Some("quiet"));
        assert_eq!(assess(&doc, "shepr", "offline", true), None);
        assert_eq!(assess(&doc, "brokkr", "target", true), None);
    }

    #[test]
    fn incomplete_evidence_cannot_establish_quiet() {
        for path in [
            "/selection/added",
            "/notices/0/hosts",
            "/report/needs_you/0/severity",
            "/report/groups/0/actions/0/host",
            "/report/groups/0/actions/0/path",
            "/report/groups/1/standings/0/host",
            "/report/groups/1/standings/0/path",
        ] {
            let mut doc = fixture(0);
            *doc.pointer_mut(path).expect("fixture field") = Value::Null;
            assert_eq!(assess(&doc, "shepr", "other", true), None, "{path}");
        }
    }

    #[test]
    fn every_notice_and_severity_cowbell_emits_is_understood() {
        let clean = || {
            let mut doc = fixture(0);
            doc["report"] = json!({"groups": [], "needs_you": []});
            doc
        };
        for (notice, target, missing) in [
            (json!({"code": "selection-added"}), "quiet", "missing"),
            (json!({"code": "selection-left-out"}), "quiet", "missing"),
            (
                json!({"code": "hosts-offline-skipped", "hosts": ["other"]}),
                "quiet",
                "missing",
            ),
            (
                json!({"code": "host-unfit-skipped", "host": "other", "reasons": []}),
                "quiet",
                "missing",
            ),
            (
                json!({"code": "root-creatable", "host": "other"}),
                "quiet",
                "missing",
            ),
            (
                json!({"code": "root-creatable", "host": "target"}),
                "attention",
                "missing",
            ),
            (
                json!({"code": "deadlines-missing", "host": "target", "detail": null}),
                "attention",
                "missing",
            ),
        ] {
            let mut doc = clean();
            doc["notices"] = json!([notice]);
            assert_eq!(assess(&doc, "shepr", "target", true), Some(target), "{doc}");
            assert_eq!(assess(&doc, "shepr", "target", false), Some(missing));
        }
        for (host, expected) in [("target", "attention"), ("other", "quiet")] {
            let mut doc = clean();
            doc["report"]["needs_you"] =
                json!([{"severity": "hold", "who": {"kind": "host", "host": host}}]);
            assert_eq!(assess(&doc, "shepr", "target", true), Some(expected));
        }
        let mut doc = clean();
        doc["notices"] = json!([{"code": "future"}]);
        assert_eq!(assess(&doc, "shepr", "target", true), None);
    }

    #[test]
    fn faults_without_groups_still_have_subjects() {
        let mut doc = fixture(1);
        let outcome = |d: &Value| assess(d, "shepr", "target", true);
        let report = &mut doc["report"];
        report["groups"] = json!([]);
        for (who, expected) in [
            (
                json!({"kind":"repo","path":"shepr","host":"source"}),
                "quiet",
            ),
            (
                json!({"kind":"repo","path":"shepr","host":"target"}),
                "attention",
            ),
            (json!({"kind":"host","host":"target"}), "attention"),
            (json!({"kind":"upstream","name":"shepr"}), "attention"),
            (json!({"kind":"upstream","name":"brokkr"}), "quiet"),
        ] {
            doc["report"]["needs_you"][0]["who"] = who;
            assert_eq!(outcome(&doc), Some(expected));
        }
        doc["report"]["needs_you"] = json!([]);
        assert_eq!(outcome(&doc), None);
        doc["exit"] = json!(0);
        assert_eq!(outcome(&doc), Some("quiet"));
        doc["notices"] = json!([{"code":"host-unfit-skipped","host":"target"}]);
        assert_eq!(outcome(&doc), None);
        doc["notices"] = json!([]);
        for state in ["panicked", "refused"] {
            doc["outcome"] = json!(state);
            assert_eq!(outcome(&doc), None);
        }
    }
}
