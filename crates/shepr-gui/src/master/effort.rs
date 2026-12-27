//! The launcher enables only Claude Code's user setting source. Read it
//! on the background poll when the process report changes.
use serde_json::Value;
use shepr_api::schema::master::ProcessReport;
use std::{ffi::OsString, os::unix::ffi::OsStringExt, path::PathBuf};

#[derive(Default)]
struct Settings {
    environment: Option<String>,
    user: Value,
}

pub(super) fn fallback(
    pid: u32,
    directory: &str,
    report: &ProcessReport,
    flag: Option<&str>,
) -> Option<(String, String)> {
    let process = shepr_platform::ProcessInstance::current(shepr_platform::Pid::new(pid)?).ok()?;
    let mut values = shepr_platform::read_allowlisted_environ(
        process,
        &[b"CLAUDE_CODE_EFFORT_LEVEL", b"CLAUDE_CONFIG_DIR", b"HOME"],
    )
    .ok()?
    .into_iter();
    let environment = values.next()?.map(String::from_utf8).transpose().ok()?;
    let config = values
        .next()?
        .filter(|v| !v.is_empty())
        .map(|v| PathBuf::from(OsString::from_vec(v)))
        .or_else(|| Some(PathBuf::from(OsString::from_vec(values.next()??)).join(".claude")))?;
    let user = std::fs::read(PathBuf::from(directory).join(config).join("settings.json"))
        .ok()
        .and_then(|bytes| serde_json::from_slice(&bytes).ok())
        .unwrap_or(Value::Null);
    Settings { environment, user }.resolve(report, flag)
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
            .or_else(|| self.user["env"]["CLAUDE_CODE_EFFORT_LEVEL"].as_str());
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
        let index = rank(level)?;
        if let Some(maximum) = entry["maxEffortLevel"]
            .as_str()
            .or_else(|| self.user["maxEffortLevel"].as_str())
            && rank(maximum)? < index
        {
            return Some((
                maximum.into(),
                "Claude Code settings.json, maxEffortLevel".into(),
            ));
        }
        Some((level.into(), source.into()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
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
