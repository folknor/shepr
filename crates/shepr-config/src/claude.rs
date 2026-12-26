//! Only hrafnar's global file may select a login helper. Never consult the
//! project, the pane's working directory or a client machine label.
use shepr_core::env;
use std::io;

fn invalid() -> io::Error {
    io::Error::other("cannot read hrafnar Claude token command")
}

fn select(text: &str, host: &str) -> io::Result<Option<String>> {
    let config: toml::Table = toml::from_str(text).map_err(|_| invalid())?;
    let command = |table: &toml::Value| -> io::Result<Option<String>> {
        table
            .as_table()
            .ok_or_else(invalid)?
            .get("claude_token_command")
            .map(|v| v.as_str().map(str::to_owned).ok_or_else(invalid))
            .transpose()
    };
    if let Some(hosts) = config.get("_hosts") {
        let mut matches = hosts
            .as_table()
            .ok_or_else(invalid)?
            .iter()
            .filter(|(name, _)| {
                name.split('.').next().unwrap_or_default().to_lowercase() == host.to_lowercase()
            });
        if let Some((_, table)) = matches.next() {
            if matches.next().is_some() {
                return Err(invalid());
            }
            if let Some(value) = command(table)? {
                if value.is_empty() {
                    return Ok(None);
                }
                return checked(value).map(Some);
            }
        }
    }
    config
        .get("_defaults")
        .map(command)
        .transpose()?
        .flatten()
        .map(checked)
        .transpose()
}

fn checked(value: String) -> io::Result<String> {
    if value.trim().is_empty() {
        Err(invalid())
    } else {
        Ok(value)
    }
}

/// Read only on the host launching Claude, off the server event loop.
/// Syntax errors can include source lines, so never forward them.
pub fn token_command() -> io::Result<Option<String>> {
    let root = env::xdg_config_home_with(|key| env::read_path(key).map_err(Into::into))?;
    let file = root.join("hrafnar/config.toml");
    let text = match std::fs::read_to_string(file) {
        Ok(text) => text,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(_) => return Err(invalid()),
    };
    select(
        &text,
        shepr_platform::host_names().ok_or_else(invalid)?.short(),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn host_override_disable_and_default() {
        let text = r#"[_defaults]
claude_token_command = "default"
[_hosts."DESK.example"]
claude_token_command = "local"
[_hosts.off]
claude_token_command = ""
[_hosts.other]
profile = "something"
"#;
        assert_eq!(
            select(text, "desk").expect("local").as_deref(),
            Some("local")
        );
        assert_eq!(select(text, "off").expect("off"), None);
        assert_eq!(
            select(text, "other").expect("default").as_deref(),
            Some("default")
        );
        assert!(select("[_defaults]\nclaude_token_command = 42", "desk").is_err());
        assert!(
            !select("private broken source", "desk")
                .expect_err("invalid")
                .to_string()
                .contains("private")
        );
    }
}
