//! One line for a tool call. Harnesses record a call as JSON fields, as a bare
//! patch, or, for the `exec` tool of codex, as JavaScript that calls other
//! tools. `scripts/codex_calls.py` surveys which forms stored runs hold.
use serde_json::Value;

use crate::limits::RUN_SUMMARY_CHARS;

/// What the line of a call says: what kind it is, and what it acts on.
#[derive(Debug, PartialEq)]
pub(super) struct Summary {
    pub label: String,
    pub detail: String,
}

fn line(label: &str, detail: &str) -> Summary {
    Summary {
        label: label.to_owned(),
        detail: flat(detail),
    }
}

pub(super) fn flat(text: &str) -> String {
    let mut out = String::new();
    let mut count = 0;
    for word in text.split_whitespace() {
        if count > 0 {
            out.push(' ');
        }
        out.push_str(word);
        count += word.chars().count() + 1;
        if count > RUN_SUMMARY_CHARS {
            break;
        }
    }
    out.chars().take(RUN_SUMMARY_CHARS).collect()
}

pub(super) fn call(name: &str, arguments: &str) -> Summary {
    if let Ok(value @ Value::Object(_)) = serde_json::from_str(arguments) {
        return fields(name, &value);
    }
    match name {
        "exec" => script(name, arguments),
        "apply_patch" => patch(arguments),
        _ => line(name, arguments),
    }
}

fn fields(name: &str, value: &Value) -> Summary {
    let word = |v: &Value| match v {
        Value::String(text) => Some(text.clone()),
        Value::Array(words) => words
            .iter()
            .map(Value::as_str)
            .collect::<Option<Vec<_>>>()
            .filter(|words| !words.is_empty())
            .map(|words| words.join(" ")),
        _ => None,
    };
    if name == "write_stdin" {
        return input(value["chars"].as_str());
    }
    let label = if name == "exec_command" {
        "command"
    } else {
        name
    };
    let found = ["command", "cmd", "file_path", "path", "pattern"]
        .iter()
        .find_map(|key| word(&value[*key]))
        .or_else(|| value.as_object()?.values().find_map(word));
    line(label, &found.unwrap_or_default())
}

/// Text for a program that already runs. Without any, codex only waits.
fn input(text: Option<&str>) -> Summary {
    match text {
        Some(text) if !text.trim().is_empty() => line("input", text),
        _ => line("input", "none, waiting for output"),
    }
}

fn patch(text: &str) -> Summary {
    let files: Vec<_> = text
        .lines()
        .filter_map(|line| {
            ["Update", "Add", "Delete"].iter().find_map(|verb| {
                line.trim()
                    .strip_prefix("*** ")?
                    .strip_prefix(verb)?
                    .strip_prefix(" File: ")
            })
        })
        .collect();
    line("patch", &files.join(", "))
}

struct Quoted {
    start: usize,
    text: String,
}

/// The quoted texts of a script, and the rest of it with each one left out.
fn quoted(code: &str) -> (Vec<Quoted>, String) {
    let mut found = Vec::new();
    let mut rest = String::new();
    let mut chars = code.char_indices().peekable();
    while let Some((start, c)) = chars.next() {
        let next = chars.peek().map(|(_, c)| *c);
        if c == '/' && next == Some('/') {
            // An apostrophe in a comment opens nothing.
            while chars.next_if(|(_, c)| *c != '\n').is_some() {}
            continue;
        }
        if !matches!(c, '"' | '\'' | '`') {
            rest.push(c);
            continue;
        }
        let mut text = String::new();
        while let Some((_, inner)) = chars.next() {
            if inner == c {
                break;
            }
            if inner != '\\' {
                text.push(inner);
                continue;
            }
            match chars.next() {
                Some((_, 'n')) => text.push('\n'),
                Some((_, 't')) => text.push('\t'),
                Some((_, other)) => text.push(other),
                None => break,
            }
        }
        rest.push(' ');
        found.push(Quoted { start, text });
    }
    (found, rest)
}

/// Whether what stands before a quoted text names it as a command.
fn names_command(before: &str) -> bool {
    let Some(key) = before.trim_end().strip_suffix(':') else {
        return false;
    };
    let key = key.trim_end().trim_end_matches(['"', '\'']);
    ["cmd", "command"].iter().any(|name| {
        key.strip_suffix(name).is_some_and(|rest| {
            !rest.ends_with(|c: char| c.is_alphanumeric() || matches!(c, '_' | '$' | '.'))
        })
    })
}

fn script(name: &str, code: &str) -> Summary {
    let (texts, rest) = quoted(code);
    let commands: Vec<_> = texts
        .iter()
        .filter(|q| names_command(&code[..q.start]))
        .collect();
    if let Some(first) = commands.first() {
        let mut summary = line("command", &first.text);
        if commands.len() > 1 {
            // Ahead of the command, whose end can be cut off.
            summary.label = format!("command, +{} more", commands.len() - 1);
        }
        return summary;
    }
    let longest = || {
        texts
            .iter()
            .max_by_key(|q| q.text.len())
            .map(|q| q.text.as_str())
            .filter(|text| !text.trim().is_empty())
    };
    let tool = rest.split_once("tools.").map(|(_, after)| {
        after
            .split(|c: char| !c.is_alphanumeric() && c != '_')
            .next()
            .unwrap_or_default()
    });
    match tool {
        Some("apply_patch") => patch(longest().unwrap_or_default()),
        Some("write_stdin") => input(longest().filter(|text| *text != "chars")),
        Some(tool) if !tool.is_empty() => line(tool, longest().unwrap_or_default()),
        // A saved helper hides what it runs. Its longest text is a guess.
        _ => line(name, longest().unwrap_or(code)),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_call_is_summed_up_by_what_it_acts_on() {
        for (name, arguments, label, detail) in [
            (
                "Bash",
                r#"{"timeout":5,"command":"ls\n  -l"}"#,
                "Bash",
                "ls -l",
            ),
            (
                "exec_command",
                r#"{"workdir":"/x","cmd":"git log"}"#,
                "command",
                "git log",
            ),
            ("Grep", r#"{"limit":2,"query":"fern"}"#, "Grep", "fern"),
            ("wait", r#"{"limit":2}"#, "wait", ""),
            (
                "write_stdin",
                r#"{"session_id":4,"chars":""}"#,
                "input",
                "none, waiting for output",
            ),
            (
                "apply_patch",
                "*** Begin Patch\n*** Update File: a.rs\n+x\n*** Add File: b.rs\n",
                "patch",
                "a.rs, b.rs",
            ),
        ] {
            assert_eq!(call(name, arguments), line(label, detail), "{arguments}");
        }
    }

    #[test]
    fn a_script_shows_its_command_patch_or_input() {
        for (code, label, detail) in [
            (
                r#"const r = await tools.exec_command({cmd:"rg \"a b\" src",workdir:"/a/much/longer/path/than/it"});"#,
                "command",
                r#"rg "a b" src"#,
            ),
            (
                r#"await tools.exec_command({"workdir": "/x", "cmd": 'ls'})"#,
                "command",
                "ls",
            ),
            (
                "// don't stop\nawait Promise.all([tools.exec_command({cmd:`one`}), tools.exec_command({cmd:`two`})])",
                "command, +1 more",
                "one",
            ),
            (
                r#"const patch = "*** Begin Patch\n*** Update File: a.rs\n"; text(await tools.apply_patch(patch));"#,
                "patch",
                "a.rs",
            ),
            (
                r#"text(await tools.write_stdin({session_id:4,chars:"yes\n"}))"#,
                "input",
                "yes",
            ),
            (
                r#"text(await tools.write_stdin({session_id:4,"chars":""}))"#,
                "input",
                "none, waiting for output",
            ),
            (
                r#"await eval(load("run"))("cargo tree", 5400)"#,
                "exec",
                "cargo tree",
            ),
            ("text(1 + 1)", "exec", "text(1 + 1)"),
        ] {
            assert_eq!(call("exec", code), line(label, detail), "{code}");
        }
        assert!(!names_command("{my_cmd:") && !names_command("cmd"));
        // Cut off inside a text, as a record can be.
        assert_eq!(call("exec", "tools.exec_command({cmd:\"ls \\").detail, "ls");
    }

    #[test]
    fn a_summary_is_one_short_line() {
        let long = flat(&"blå ".repeat(RUN_SUMMARY_CHARS));
        assert_eq!(long.chars().count(), RUN_SUMMARY_CHARS);
        assert_eq!(flat(&"å".repeat(999)).chars().count(), RUN_SUMMARY_CHARS);
    }
}
