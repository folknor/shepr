//! The launcher enables only Claude Code's user setting source. Read it
//! on the background poll when the process report changes.
use serde_json::Value;
use shepr_api::schema::master::ProcessReport;
use shepr_core::env::ConfigRoot;

#[derive(Default)]
struct Settings {
    environment: Option<String>,
    user: Value,
}

pub(super) fn fallback(
    pid: u32,
    _directory: &str,
    report: &ProcessReport,
    flag: Option<&str>,
) -> Option<(String, String)> {
    let process = shepr_platform::ProcessInstance::current(shepr_platform::Pid::new(pid)?).ok()?;
    let [config, home] = ConfigRoot::Claude.names();
    let mut values = shepr_platform::read_allowlisted_environ(
        process,
        &[b"CLAUDE_CODE_EFFORT_LEVEL", config, home],
    )
    .ok()?
    .into_iter();
    let environment = values
        .next()?
        .filter(|v| !v.is_empty())
        .map(String::from_utf8)
        .transpose()
        .ok()?;
    let user = user_settings(values.next()?.as_deref(), values.next()?.as_deref())?;
    Settings { environment, user }.resolve(report, flag)
}

fn user_settings(value: Option<&[u8]>, home: Option<&[u8]>) -> Option<Value> {
    let config = ConfigRoot::Claude.resolve(value, home).ok()??;
    Some(
        std::fs::read(config.join("settings.json"))
            .ok()
            .and_then(|bytes| serde_json::from_slice(&bytes).ok())
            .unwrap_or(Value::Null),
    )
}

pub(super) fn name(model: &str) -> String {
    if let Some((family, version)) = model
        .strip_prefix("claude-")
        .and_then(|v| v.split_once('-'))
        && let Some((major, minor)) = version.split_once('-')
        && major.bytes().all(|b| b.is_ascii_digit())
    {
        return format!(
            "{family} {major}.{}",
            minor.split('-').next().unwrap_or(minor)
        );
    }
    model.to_owned()
}

impl Settings {
    fn resolve(&self, report: &ProcessReport, flag: Option<&str>) -> Option<(String, String)> {
        if let Some(level) = &report.effort {
            return Some((level.clone(), "Reported by Claude Code".into()));
        }
        let model = report.model.as_deref().unwrap_or_default();
        let base = model.split('[').next()?;
        let canonical = base
            .rsplit_once('-')
            .filter(|(_, date)| date.len() == 8 && date.bytes().all(|c| c.is_ascii_digit()))
            .map_or(base, |(base, _)| base);
        let models = &self.user["modelSettings"];
        let entry = models.get(model).unwrap_or(&models[canonical]);
        let env = self
            .environment
            .as_deref()
            .or_else(|| self.user["env"]["CLAUDE_CODE_EFFORT_LEVEL"].as_str())
            .filter(|v| !v.is_empty());
        let modern = canonical
            .strip_prefix("claude-")
            .and_then(|name| name.split_once('-'))
            .is_some_and(|(family, version)| {
                matches!(family, "opus" | "sonnet" | "haiku" | "fable") && version.starts_with("5-")
            });
        let (level, source) = if let Some(v) = env {
            (v, "CLAUDE_CODE_EFFORT_LEVEL")
        } else if let Some(v) = flag {
            (v, "Master effort in server.toml")
        } else if let Some(v) = entry["effortLevel"].as_str() {
            (v, "Claude Code settings.json, modelSettings")
        } else if !modern && let Some(v) = self.user["effortLevel"].as_str() {
            (v, "Claude Code settings.json, effortLevel")
        } else {
            return None;
        };
        let levels = ["low", "medium", "high", "xhigh", "max"];
        let rank = |value: &str| levels.iter().position(|&v| v == value);
        // A launch request is evidence even when we cannot order it
        // against a cap. Never infer an effective rank for ultracode.
        if let Some(maximum) = entry["maxEffortLevel"]
            .as_str()
            .or_else(|| self.user["maxEffortLevel"].as_str())
            && let (Some(cap), Some(index)) = (rank(maximum), rank(level))
            && cap < index
        {
            return Some((
                maximum.into(),
                "Claude Code settings.json, maxEffortLevel".into(),
            ));
        }
        (rank(level).is_some() || flag == Some(level)).then(|| (level.into(), source.into()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn settings_follow_the_process_root_without_a_working_directory() {
        use std::ffi::OsStr;
        use std::os::unix::ffi::OsStrExt;

        let scratch = shepr_test_support::ScratchDir::new("effort-root");
        let home = Some(scratch.path().as_os_str().as_bytes());
        for value in [b"".as_slice(), b"relative", b"/padded "] {
            assert!(user_settings(Some(value), home).is_none());
        }
        let root = scratch.path().join(OsStr::from_bytes(b"alt\xff"));
        std::fs::create_dir(&root).expect("directory");
        std::fs::write(root.join("settings.json"), r#"{"effortLevel":"low"}"#).expect("settings");
        let user = user_settings(Some(b"~/alt\xff"), home).expect("resolved");
        assert_eq!(user["effortLevel"], "low");
    }

    #[test]
    fn requests_survive_unknown_cap_ordering() {
        let settings = Settings {
            environment: Some(String::new()),
            user: serde_json::json!({"maxEffortLevel":"low"}),
        };
        let report = ProcessReport::default();
        for level in ["low", "medium", "high", "xhigh", "max", "ultracode"] {
            let request = Settings::default().resolve(&report, Some(level));
            assert_eq!(request.as_ref().map(|v| v.0.as_str()), Some(level));
        }
        let capped = |level| settings.resolve(&report, Some(level)).expect("request").0;
        assert_eq!(capped("ultracode"), "ultracode");
        assert_eq!(capped("high"), "low");
    }

    #[test]
    fn effort_precedence() {
        assert_eq!(name("claude-opus-5-6"), "opus 5.6");
        let mut settings = Settings {
            environment: None,
            user: serde_json::json!({"effortLevel":"high","modelSettings":{"claude-opus-5-6":{"effortLevel":"low"}}}),
        };
        let mut report = ProcessReport {
            model: Some("claude-opus-5-6[1m]".into()),
            ..Default::default()
        };
        assert_eq!(settings.resolve(&report, None).expect("saved").0, "low");
        assert_eq!(
            settings.resolve(&report, Some("medium")).expect("flag").0,
            "medium"
        );
        settings.environment = Some("xhigh".into());
        assert_eq!(
            settings.resolve(&report, Some("medium")).expect("env").0,
            "xhigh"
        );
        report.effort = Some("high".into());
        assert_eq!(settings.resolve(&report, None).expect("report").0, "high");
        assert!(
            Settings::default()
                .resolve(&ProcessReport::default(), None)
                .is_none()
        );
    }
}
