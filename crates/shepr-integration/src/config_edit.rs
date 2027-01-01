use crate::types::{InstallError, InstallResult};
use std::path::Path;
use std::time::Duration;

use serde_json::{Map, Value, json};
use toml_edit::{DocumentMut, Item, Table, Value as TomlValue};

use crate::limits::TOML_BASIC_STRING_DELIMITER_BYTES;
use shepr_agent::IntegrationTarget as Target;

use super::command::{hook_command, is_own_command};
use super::{KIMI_CONFIG_BLOCK_BEGIN, KIMI_CONFIG_BLOCK_END};

pub(crate) fn ensure_command_hook(
    hooks: &mut Map<String, Value>,
    event: &str,
    command: &str,
    timeout: u64,
    matcher: Option<&str>,
) -> InstallResult<()> {
    let entries = hooks
        .entry(event.to_string())
        .or_insert_with(|| Value::Array(Vec::new()))
        .as_array_mut()
        .ok_or_else(|| {
            InstallError::config_shape(format!("hook entries for {event} must be an array"))
        })?;

    // Identical registrations collapse, while a distinct matcher gets its own
    // group even when it calls the same command for the same event.
    // The matcher sits on the group (see `command_hook_group`), the command on
    // the group's hook entries.
    let already_installed = entries.iter().any(|entry| {
        entry.get("matcher").and_then(Value::as_str) == matcher
            && entry
                .get("hooks")
                .and_then(Value::as_array)
                .is_some_and(|hook_entries| {
                    hook_entries.iter().any(|hook| {
                        hook.get("type").and_then(Value::as_str) == Some("command")
                            && hook.get("command").and_then(Value::as_str) == Some(command)
                    })
                })
    });
    if already_installed {
        return Ok(());
    }

    entries.push(command_hook_group(command, timeout, matcher));
    Ok(())
}

pub(super) fn command_hook_group(command: &str, timeout: u64, matcher: Option<&str>) -> Value {
    let mut entry = Map::new();
    if let Some(matcher) = matcher {
        entry.insert("matcher".to_string(), Value::String(matcher.to_string()));
    }
    entry.insert(
        "hooks".to_string(),
        json!([{
            "type": "command",
            "command": command,
            "timeout": timeout,
        }]),
    );
    Value::Object(entry)
}

/// The description MastraCode's flat hook entries carry; status matches it.
pub(crate) const MASTRACODE_HOOK_DESCRIPTION: &str = "Report MastraCode agent state to shepr";

// These helpers build the canonical entries of one agent's hook shape, which
// install merges into the user's file through `json_edit` and status matches.
// Claude and Codex use nested hook groups:
//   { "matcher": "...", "hooks": [{ "type": "command", ... }] }
// MastraCode uses flat hook entries with a command field and description.
// Copilot uses the direct-command settings shape:
//   { "type": "command", "matcher": "...", "bash": "...", ... }
pub(crate) fn ensure_flat_command_hook(
    hooks: &mut Map<String, Value>,
    event: &str,
    command: &str,
    timeout_ms: u64,
) -> InstallResult<()> {
    let entries = hooks
        .entry(event.to_string())
        .or_insert_with(|| Value::Array(Vec::new()))
        .as_array_mut()
        .ok_or_else(|| {
            InstallError::config_shape(format!("hook entries for {event} must be an array"))
        })?;

    entries.push(json!({
        "type": "command",
        "command": command,
        "timeout": timeout_ms,
        "description": MASTRACODE_HOOK_DESCRIPTION,
    }));
    Ok(())
}

pub(crate) fn ensure_direct_command_hook(
    hooks: &mut Map<String, Value>,
    event: &str,
    command: String,
    timeout_sec: u64,
    matcher: Option<&str>,
) -> InstallResult<()> {
    let entries = hooks
        .entry(event.to_string())
        .or_insert_with(|| Value::Array(Vec::new()))
        .as_array_mut()
        .ok_or_else(|| {
            InstallError::config_shape(format!("hook entries for {event} must be an array"))
        })?;

    let mut entry = Map::new();
    entry.insert("type".to_string(), Value::String("command".to_string()));
    if let Some(matcher) = matcher {
        entry.insert("matcher".to_string(), Value::String(matcher.to_string()));
    }
    // Copilot's direct-command registration is built in a fresh map for each
    // target install. Existing entries are removed by the shared CST editor.
    entry.insert("bash".to_string(), Value::String(command));
    entry.insert("timeoutSec".to_string(), Value::Number(timeout_sec.into()));
    entries.push(Value::Object(entry));
    Ok(())
}

pub(super) const HOOK_COMMAND_FIELDS: &[&str] = &["command", "bash", "powershell"];

// Cursor hooks.json uses the minimal shape `{ "command": "..." }` documented at
// https://cursor.com/docs/hooks.
pub(crate) fn ensure_simple_command_hook(
    hooks: &mut Map<String, Value>,
    event: &str,
    command: &str,
) -> InstallResult<()> {
    let entries = hooks
        .entry(event.to_string())
        .or_insert_with(|| Value::Array(Vec::new()))
        .as_array_mut()
        .ok_or_else(|| {
            InstallError::config_shape(format!("hook entries for {event} must be an array"))
        })?;

    entries.push(json!({ "command": command }));
    Ok(())
}

// Parser diagnostics include source excerpts and sometimes the offending value.
pub(super) fn toml_failure(
    path: &Path,
    content: &str,
    span: Option<std::ops::Range<usize>>,
) -> InstallError {
    let location = span.map_or_else(String::new, |span| {
        let (line, column) = shepr_core::text_position::line_column(content, span.start);
        format!(" at line {line}, column {column}")
    });
    InstallError::config_unparseable(format!(
        "cannot parse {}: invalid TOML{location}",
        path.display()
    ))
}

/// Enable `features.hooks` in a Codex `config.toml`, preserving source layout
/// when `features` is a table or root-level dotted table. An explicit false is
/// the user's global opt-out, so installation must leave it alone.
pub(crate) fn build_codex_config_with_hooks(content: &str) -> InstallResult<String> {
    let mut document = content
        .parse::<DocumentMut>()
        .map_err(|error| toml_failure(Path::new("Codex config.toml"), content, error.span()))?;

    let Some(features) = document.as_table_mut().get_mut("features") else {
        let mut features = Table::new();
        features.insert("hooks", Item::Value(TomlValue::from(true)));
        document
            .as_table_mut()
            .insert("features", Item::Table(features));
        return Ok(document.to_string());
    };

    if let Some(features) = features.as_table_mut() {
        if features.get("hooks").and_then(Item::as_bool) == Some(false) {
            return Err(InstallError::managed_block_conflict(
                "codex config.toml disables hooks with `features.hooks = false`; leaving the user's setting unchanged",
            ));
        }
        features.insert("hooks", Item::Value(TomlValue::from(true)));
    } else {
        return Err(InstallError::config_shape(
            "codex config.toml declares `features` as an inline table or non-table value; move it \
             to a [features] table (or `features.<key> = ...` lines) and retry",
        ));
    }

    Ok(document.to_string())
}

pub(super) fn build_kimi_config_with_timeout(
    content: &str,
    timeout: Duration,
) -> InstallResult<String> {
    let (unmarked_content, range) = remove_kimi_config_block(content)?;
    let separator = kimi_line_ending(content);
    let block = kimi_integration_block(timeout).replace('\n', separator);
    let expected = parse_kimi(&block)?;
    let own = |command: &str| is_own_command(Target::Kimi, command);
    // No build registers outside its block, so somebody moved this one. Only
    // the marked block is safe to rewrite without reformatting user TOML.
    if kimi_commands(&parse_kimi(&unmarked_content)?).any(own) {
        return Err(InstallError::managed_block_conflict(
            "kimi config.toml registers the shepr hook outside its managed block; remove that hook and retry",
        ));
    }
    if let Some(range) = &range {
        let previous = parse_kimi(&content[range.clone()])?;
        // A marker in the middle of a user hook can leave its command
        // at the root when the marked text is parsed on its own.
        if previous.get("command").is_some()
            || kimi_commands(&previous).any(|command| !own(command))
        {
            return Err(InstallError::managed_block_conflict(
                "unrecognised command inside the shepr Kimi block",
            ));
        }
    }
    let result = if let Some(std::ops::Range { start, end }) = range {
        let block = if content[start..end].ends_with('\n') {
            block
        } else {
            block.trim_end_matches(['\r', '\n']).to_string()
        };
        format!("{}{}{}", &content[..start], block, &content[end..])
    } else {
        let mut result = unmarked_content;
        if !result.is_empty() {
            if !result.ends_with('\n') {
                result.push_str(separator);
            }
            if trailing_line_feed_count(&result) < 2 {
                result.push_str(separator);
            }
        }
        result.push_str(&block);
        result
    };
    let config = parse_kimi(&result)?;
    let hooks = config.get("hooks").and_then(toml::Value::as_array);
    let managed = expected.get("hooks").and_then(toml::Value::as_array);
    if !hooks
        .zip(managed)
        .is_some_and(|(hooks, managed)| managed.iter().all(|hook| hooks.contains(hook)))
    {
        return Err(InstallError::managed_block_conflict(
            "Kimi managed hooks did not decode as hook tables",
        ));
    }
    Ok(result)
}

pub(super) fn kimi_config_block_with_timeout_is_current(
    content: &str,
    timeout: Duration,
) -> InstallResult<bool> {
    let updated = build_kimi_config_with_timeout(content, timeout)?;
    Ok(updated == content)
}

fn parse_kimi(content: &str) -> InstallResult<toml::Value> {
    toml::from_str(content)
        .map_err(|error| toml_failure(Path::new("Kimi config.toml"), content, error.span()))
}

fn kimi_commands(config: &toml::Value) -> impl Iterator<Item = &str> {
    config
        .get("hooks")
        .and_then(toml::Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(|hook| hook.get("command")?.as_str())
}

fn kimi_integration_block(timeout: Duration) -> String {
    let events = crate::events::hook_events(Target::Kimi);
    let mut block = String::from(KIMI_CONFIG_BLOCK_BEGIN);
    block.push('\n');
    for hook in events {
        let Some(action) = hook.action else {
            continue;
        };
        block.push_str(&kimi_hook_table(
            hook.event,
            hook.matcher,
            action.as_str(),
            timeout,
        ));
    }
    block.push_str(KIMI_CONFIG_BLOCK_END);
    block.push('\n');
    block
}

pub(crate) fn kimi_hook_table(
    event: &str,
    matcher: Option<&str>,
    action: &str,
    timeout: Duration,
) -> String {
    let command = hook_command(Target::Kimi, Some(action));
    let matcher =
        matcher.map_or_default(|matcher| format!("matcher = {}\n", toml_basic_string(matcher)));
    format!(
        "[[hooks]]\nevent = {}\n{matcher}command = {}\ntimeout = {}\n\n",
        toml_basic_string(event),
        toml_basic_string(&command),
        timeout.as_secs()
    )
}

pub(crate) fn remove_kimi_config_block(
    content: &str,
) -> InstallResult<(String, Option<std::ops::Range<usize>>)> {
    let range = kimi_block_range(content)?;
    let mut remaining = content.to_owned();
    if let Some(block) = range.clone() {
        remaining.replace_range(block, "");
    }
    Ok((remaining, range))
}

// A multiline string (including one inside an array or inline table) can
// contain entire marker lines. Its enclosing value spans all those lines.
// Without spans we cannot prove where a block starts or which commands
// it contains, so an invalid document must stay untouched.
fn kimi_block_range(content: &str) -> InstallResult<Option<std::ops::Range<usize>>> {
    let document = toml_edit::Document::parse(content)
        .map_err(|error| toml_failure(Path::new("Kimi config.toml"), content, error.span()))?;
    let mut spans = Vec::new();
    let mut tables: Vec<_> = vec![document.as_table()];
    while let Some(table) = tables.pop() {
        for (_, item) in table {
            match item {
                Item::Table(child) => tables.push(child),
                Item::ArrayOfTables(children) => tables.extend(children.iter()),
                Item::Value(value) => spans.extend(value.span()),
                Item::None => {}
            }
        }
    }
    spans.sort_unstable_by_key(|span| span.start);
    let mut start = None;
    let mut block = None;
    let mut offset = 0;
    for line in content.split_inclusive('\n') {
        let position = offset;
        offset += line.len();
        let marker = line.trim();
        if marker != KIMI_CONFIG_BLOCK_BEGIN && marker != KIMI_CONFIG_BLOCK_END {
            continue;
        }
        let index = spans.partition_point(|span| span.end <= position);
        if spans
            .get(index)
            .is_some_and(|span| span.contains(&position))
        {
            continue;
        }
        if marker == KIMI_CONFIG_BLOCK_BEGIN {
            if start.is_some() || block.is_some() {
                return Err(InstallError::managed_block_conflict(
                    "kimi config.toml contains multiple managed blocks",
                ));
            }
            start = Some(position);
        } else if let Some(begin) = start.take() {
            block = Some(begin..offset);
        }
    }
    if start.is_some() {
        return Err(unterminated_kimi_block_error());
    }
    Ok(block)
}

fn kimi_line_ending(content: &str) -> &'static str {
    content.rfind('\n').map_or("\n", |index| {
        if index > 0 && content.as_bytes()[index - 1] == b'\r' {
            "\r\n"
        } else {
            "\n"
        }
    })
}

fn trailing_line_feed_count(content: &str) -> usize {
    content
        .as_bytes()
        .iter()
        .rev()
        .take_while(|byte| matches!(**byte, b'\r' | b'\n'))
        .filter(|byte| **byte == b'\n')
        .count()
}

fn unterminated_kimi_block_error() -> super::types::InstallError {
    InstallError::managed_block_conflict(format!(
        "kimi config.toml has a `{KIMI_CONFIG_BLOCK_BEGIN}` line without a matching \
             `{KIMI_CONFIG_BLOCK_END}` line; remove the damaged shepr block by hand and retry"
    ))
}

pub(crate) fn toml_basic_string(value: &str) -> String {
    let mut result = String::with_capacity(value.len() + TOML_BASIC_STRING_DELIMITER_BYTES);
    result.push('"');
    for ch in value.chars() {
        match ch {
            '"' => result.push_str("\\\""),
            '\\' => result.push_str("\\\\"),
            '\u{08}' => result.push_str("\\b"),
            '\t' => result.push_str("\\t"),
            '\n' => result.push_str("\\n"),
            '\u{0c}' => result.push_str("\\f"),
            '\r' => result.push_str("\\r"),
            ch if ch <= '\u{1f}' || ch == '\u{7f}' => {
                result.push_str(&format!("\\u{:04X}", ch as u32));
            }
            ch => result.push(ch),
        }
    }
    result.push('"');
    result
}

#[cfg(test)]
pub(crate) fn build_kimi_config_with_hooks(content: &str) -> InstallResult<String> {
    build_kimi_config_with_timeout(content, super::HOOK_TIMEOUT)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn kimi_preserves_literal_markers_and_accepts_eof_without_newline() {
        let timeout = super::super::HOOK_TIMEOUT;
        let prose =
            format!("text = '''\n{KIMI_CONFIG_BLOCK_BEGIN}\nstory\n{KIMI_CONFIG_BLOCK_END}\n'''\n");
        let install = |text: &str| build_kimi_config_with_timeout(text, timeout);
        let config = install(&prose).expect("install");
        assert!(config.starts_with(&prose));
        let eof = config.trim_end_matches('\n');
        assert!(kimi_config_block_with_timeout_is_current(eof, timeout).expect("status"));
        assert_eq!(install(eof).expect("repeat"), eof);
    }

    #[test]
    fn removing_kimi_block_preserves_crlf_and_trailing_blank_lines() {
        let content = format!(
            "user = true\r\n\r\n{KIMI_CONFIG_BLOCK_BEGIN}\r\n\
             managed = true\r\n{KIMI_CONFIG_BLOCK_END}\r\n\r\n"
        );

        let range = kimi_block_range(&content).expect("parse").expect("block");
        let mut remaining = content;
        remaining.replace_range(range, "");
        // The blank line before the block and the one after it both stay.
        assert_eq!(remaining, "user = true\r\n\r\n\r\n");
    }

    #[test]
    fn kimi_status_accepts_crlf_managed_block() {
        let config = build_kimi_config_with_timeout("user = true\n\n", super::super::HOOK_TIMEOUT)
            .expect("build config");
        // The whole file as a CRLF editor would save it.
        let crlf = config.replace('\n', "\r\n");

        assert!(
            kimi_config_block_with_timeout_is_current(&crlf, super::super::HOOK_TIMEOUT)
                .expect("read status")
        );
    }

    #[test]
    fn kimi_update_preserves_crlf_user_text_and_blank_suffix() {
        let original = format!(
            "user = true\r\n\r\n{KIMI_CONFIG_BLOCK_BEGIN}\r\nmanaged = true\r\n\
             {KIMI_CONFIG_BLOCK_END}\r\n\r\n\r\n"
        );

        let updated = build_kimi_config_with_timeout(&original, super::super::HOOK_TIMEOUT)
            .expect("update Kimi config");

        assert!(updated.starts_with(&format!("user = true\r\n\r\n{KIMI_CONFIG_BLOCK_BEGIN}\r\n")));
        assert!(updated.ends_with(&format!("{KIMI_CONFIG_BLOCK_END}\r\n\r\n\r\n")));
        assert!(!updated.replace("\r\n", "").contains('\n'));
        assert_eq!(
            build_kimi_config_with_timeout(&updated, super::super::HOOK_TIMEOUT)
                .expect("repeat update"),
            updated
        );
    }

    #[test]
    fn kimi_block_of_an_older_build_is_replaced() {
        let older = format!(
            "user = true\n\n{KIMI_CONFIG_BLOCK_BEGIN}\n[[hooks]]\nevent = \"Stop\"\ncommand = \"sh '/home/me/.kimi-code/hooks/shepr-agent-state.sh' idle\"\n{KIMI_CONFIG_BLOCK_END}\n"
        );
        let updated = build_kimi_config_with_hooks(&older).expect("replace the block");
        assert_eq!(
            updated,
            build_kimi_config_with_hooks("user = true\n").expect("fresh install")
        );
    }

    #[test]
    fn kimi_markers_do_not_authorise_removing_user_commands() {
        let config = format!(
            "{KIMI_CONFIG_BLOCK_BEGIN}\n[[hooks]]\ncommand = 'keep'\n{KIMI_CONFIG_BLOCK_END}\n"
        );
        let error = build_kimi_config_with_hooks(&config).expect_err("unknown command");
        assert_eq!(
            error.kind(),
            crate::types::InstallErrorKind::ManagedBlockConflict
        );
    }

    #[test]
    fn kimi_status_explains_an_unterminated_block() {
        let input = format!("{KIMI_CONFIG_BLOCK_BEGIN}\nuser = true\n");
        let error = kimi_config_block_with_timeout_is_current(&input, super::super::HOOK_TIMEOUT)
            .expect_err("valid TOML with a damaged marker");
        assert_eq!(
            error.kind(),
            crate::types::InstallErrorKind::ManagedBlockConflict
        );
    }

    #[test]
    fn toml_failures_omit_source_lines() {
        let input = "ok = true\nprivate_sentinel = ?\n";
        for error in [
            build_codex_config_with_hooks(input).expect_err("invalid Codex config"),
            parse_kimi(input).expect_err("invalid Kimi config"),
        ] {
            let message = error.to_string();
            assert!(message.contains("line 2, column"));
            assert!(!message.contains("private_sentinel"));
        }
    }

    #[test]
    fn codex_explicitly_disabled_hooks_are_refused() {
        let content = "model = \"x\"\n[features]\nhooks = false\ncodex_hooks = true\n";

        let error = build_codex_config_with_hooks(content).expect_err("false is an opt-out");

        assert!(error.to_string().contains("features.hooks = false"));
    }

    #[test]
    fn codex_config_edit_does_not_remove_old_feature_keys() {
        let content = "[features]\ncodex_hooks = true\n";

        let updated = build_codex_config_with_hooks(content).expect("enable Codex hooks");

        assert!(updated.contains("codex_hooks = true"));
        assert!(updated.contains("hooks = true"));
    }

    #[test]
    fn same_event_and_command_keep_distinct_matchers() {
        let mut hooks = Map::<String, Value>::new();
        let command = "sh '/hooks/shepr-agent-state.sh'";
        for matcher in [Some("Bash"), Some("Edit"), Some("Bash"), None, None] {
            ensure_command_hook(&mut hooks, "PreToolUse", command, 10, matcher)
                .expect("register the hook");
        }

        let entries = hooks["PreToolUse"].as_array().expect("event groups");
        assert_eq!(entries.len(), 3, "{entries:?}");
        assert_eq!(entries[0]["matcher"], "Bash");
        assert_eq!(entries[1]["matcher"], "Edit");
        assert!(entries[2].get("matcher").is_none());
    }
}
