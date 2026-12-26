//! The target inspects only its directory. Only the original caller can
//! initiate a cowbell preview, after fleet admission and SSH discovery.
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
        Ok(_) => return Report::failed("project path is not a directory"),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => false,
        Err(error) => return Report::failed(error.to_string()),
    };
    Report::Directory {
        host: names.short().to_owned(),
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
    for notice in doc["notices"].as_array()? {
        if notice["host"] == host
            || notice["hosts"]
                .as_array()
                .is_some_and(|hosts| hosts.iter().any(|h| h == host))
        {
            return None;
        }
    }
    let report = &doc["report"];
    let mut changes = false;
    for group in report["groups"].as_array()? {
        if group["kind"] != "upstream" || group["name"] != name {
            continue;
        }
        for action in group["actions"].as_array()? {
            if action["host"] == host && action["path"] == name {
                changes = true;
            }
        }
        if group["standings"]
            .as_array()?
            .iter()
            .any(|s| s["host"] == host && s["path"] == name)
            || !group["about"].as_array()?.is_empty()
        {
            return Some("attention");
        }
    }
    if !present {
        return Some("missing");
    }
    if changes {
        return Some("changes");
    }
    if doc["exit"] != 0 || !report["needs_you"].as_array()?.is_empty() {
        return Some("attention");
    }
    Some("quiet")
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

    #[test]
    fn preview_distinguishes_silence_changes_and_incomplete_reports() {
        let mut doc = json!({
            "schema":2, "mode":"dry", "outcome":"completed", "exit":0,
            "selection":{"named":["shepr"],"added":["brokkr"],"left_out":[]},
            "notices":[], "report":{"groups":[
                {"name":"shepr","kind":"upstream","about":[],"standings":[],
                 "actions":[{"kind":"update","host":"bygg","path":"shepr","commits":1},
                            {"kind":"clone","host":"desk","path":"shepr","url":"example"}]}
            ],"needs_you":[]}
        });
        let outcome = |d: &Value| assess(d, "shepr", "bygg", true);
        assert_eq!(outcome(&doc), Some("changes"));
        assert_eq!(assess(&doc, "shepr", "desk", false), Some("missing"));
        assert_eq!(assess(&doc, "shepr", "other", true), Some("quiet"));
        assert_eq!(assess(&doc, "brokkr", "bygg", true), None);
        doc["report"]["groups"][0]["standings"] = json!([{
            "host":"bygg","path":"shepr","stand":"behind","activates":true,
            "row":{"kind":"standing","text":"dirty","atoms":[]}
        }]);
        assert_eq!(outcome(&doc), Some("attention"));
        doc["report"]["groups"] = json!([]);
        assert_eq!(outcome(&doc), Some("quiet"));
        doc["exit"] = json!(1);
        assert_eq!(outcome(&doc), Some("attention"));
        doc["notices"] = json!([{"code":"hosts-offline-skipped","hosts":["bygg"]}]);
        assert_eq!(outcome(&doc), None);
        doc["notices"] = json!([{"code":"host-unfit-skipped","host":"bygg"}]);
        assert_eq!(outcome(&doc), None);
        doc["notices"] = json!([]);
        doc["outcome"] = json!("panicked");
        assert_eq!(outcome(&doc), None);
        assert_eq!(
            outcome(&json!({"outcome":"refused","exit":3,
            "refusal":{"diagnostics":[{"code":"root-unwritable","host":"bygg"}]}})),
            None
        );
    }
}
