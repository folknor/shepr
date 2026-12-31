//! The unsynced declaration selects the serving host. Restart only the web client.
use crate::limits;
use anyhow::{Context, Result, ensure};
use axum::http::HeaderMap;
use serde::Deserialize;
use std::{io, net::SocketAddr, path::Path};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::TcpStream,
    time::{sleep, timeout},
};

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Declaration {
    pub(crate) listen: SocketAddr,
    origin: String,
    owner: Option<String>,
}

impl Declaration {
    fn parse(data: &str) -> Result<Self> {
        // TOML errors include source excerpts and values even in their causes.
        let d: Self = toml::from_str(data).map_err(|error| {
            // A missing field has no line of its own. Its span is the whole file.
            if let Some(name) = ["listen", "origin"]
                .into_iter()
                .find(|name| error.message() == format!("missing field `{name}`"))
            {
                return anyhow::anyhow!("missing field {name}");
            }
            let offset = error.span().map_or(0, |span| span.start);
            let (line, column) = shepr_core::text_position::line_column(data, offset);
            let source = data.lines().nth(line - 1).unwrap_or_default();
            let field = ["listen", "origin", "owner"]
                .into_iter()
                .find(|name| {
                    source
                        .split_once('=')
                        .is_some_and(|(key, _)| key.trim() == *name)
                })
                .unwrap_or("declaration");
            anyhow::anyhow!("invalid TOML syntax or field type for {field} at {line}:{column}")
        })?;
        ensure!(
            d.listen.ip().is_loopback() && d.listen.port() != 0,
            "listen must be a fixed loopback address"
        );
        let local = format!("http://{}", d.listen);
        // Browsers leave the scheme's default port out.
        let local = local.strip_suffix(":80").unwrap_or(&local);
        if d.origin == local {
            ensure!(
                d.owner.is_none(),
                "local development origin takes no proxy identity"
            );
        } else {
            ensure!(
                d.origin
                    .strip_prefix("https://")
                    .is_some_and(canonical_authority),
                "expected the exact HTTPS origin a browser sends: a lowercase \
                 host name, no path and no default port"
            );
            ensure!(
                d.owner.as_deref().is_some_and(|s| {
                    !s.is_empty()
                        && s.trim() == s
                        && s.bytes().all(|b| b.is_ascii_graphic() || b == b' ')
                }),
                "set owner to the Serve login"
            );
        }
        Ok(d)
    }

    pub(crate) fn read(path: &Path) -> Result<Option<Self>> {
        match std::fs::symlink_metadata(path) {
            Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(None),
            result => ensure!(result?.is_file(), "expected a regular declaration file"),
        }
        // Checks the opened file too, and never blocks on one swapped in since.
        Self::from_reader(shepr_platform::open_regular_file(path)??).map(Some)
    }

    fn from_reader(reader: impl io::Read) -> Result<Self> {
        use std::io::Read as _;
        let mut data = String::new();
        reader
            .take(limits::DECLARATION_BYTES + 1)
            .read_to_string(&mut data)?;
        ensure!(
            data.len() as u64 <= limits::DECLARATION_BYTES,
            "declaration exceeds 16 KiB"
        );
        Self::parse(&data)
    }

    pub(crate) fn accepts(&self, headers: &HeaderMap, socket: bool) -> bool {
        let value = |key: &str| headers.get(key).and_then(|v| v.to_str().ok());
        let authority = self.origin.split_once("://").map(|(_, a)| a);
        value("host") == authority
            && (!socket || value("origin") == Some(self.origin.as_str()))
            && self
                .owner
                .as_ref()
                .is_none_or(|owner| value("tailscale-user-login") == Some(owner.as_str()))
    }

    pub(crate) async fn deploy(&self) -> Result<()> {
        timeout(limits::DEPLOY, async {
            let mut restart = tokio::process::Command::from(shepr_platform::child_command(
                "systemctl",
                Path::new("/"),
            ));
            let status = restart
                // The cowbell hook can run without a login environment.
                .env(
                    shepr_core::env::EnvVar::XdgRuntimeDir,
                    format!("/run/user/{}", shepr_platform::effective_uid()),
                )
                .kill_on_drop(true)
                .args(["--user", "restart", "shepr-web.service"])
                .status()
                .await?;
            ensure!(status.success(), "web restart failed with {status}");
            loop {
                if matches!(
                    timeout(limits::PROBE, probe(self.listen)).await,
                    Ok(Ok(true))
                ) {
                    return Ok(());
                }
                sleep(limits::RETRY).await;
            }
        })
        .await
        .context("web deployment deadline passed without a matching build")?
    }
}

/// Whether `authority` is spelled the way a browser sends it. The owner writes
/// one DNS name by hand, so only that form is known here and no URL parser is
/// needed: an address or an internationalized name is refused, never compared.
fn canonical_authority(authority: &str) -> bool {
    let (host, port) = match authority.split_once(':') {
        Some((host, port)) => (host, Some(port)),
        None => (authority, None),
    };
    host.split('.').all(|label| {
        !label.is_empty()
            && label
                .bytes()
                .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
    }) && host
        // A numeric last label makes a browser read an IPv4 address.
        .rsplit('.')
        .next()
        .is_some_and(|label| label.starts_with(|c: char| c.is_ascii_lowercase()))
        && port.is_none_or(|port| {
            port.parse::<u16>()
                .is_ok_and(|n| n != 0 && n != 443 && n.to_string() == port)
        })
}

async fn probe(address: SocketAddr) -> Result<bool> {
    let mut stream = TcpStream::connect(address).await?;
    stream
        .write_all(
            format!("GET /health HTTP/1.1\r\nHost: {address}\r\nConnection: close\r\n\r\n")
                .as_bytes(),
        )
        .await?;
    let mut reply = String::new();
    stream
        .take(limits::REPLY)
        .read_to_string(&mut reply)
        .await?;
    Ok(matching(&reply))
}
fn matching(reply: &str) -> bool {
    reply.starts_with("HTTP/1.1 200 ")
        && reply
            .split_once("\r\n\r\n")
            .is_some_and(|(_, id)| shepr_protocol::builds_match(id, shepr_protocol::BUILD_ID))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn declaration_matches_browser_serialization() {
        let local = "listen='127.0.0.1:80'\norigin='http://127.0.0.1'";
        assert!(Declaration::parse(local).is_ok());
        assert!(Declaration::parse(&local.replace("1'", "1:80'")).is_err());
        for host in [
            "Box.test",
            "box.test:443",
            "box.test:08443",
            "box.test:",
            "box.test/",
            "user@box.test",
            "box..test",
            "127.1",
            "b\u{f8}x.test",
            "",
        ] {
            let config = format!("listen='[::1]:80'\norigin='https://{host}'\nowner='login'");
            assert!(Declaration::parse(&config).is_err());
        }
        let config = "listen='[::1]:80'\norigin='https://box.test:8443'\nowner='login'";
        assert!(Declaration::parse(config).is_ok());
        assert!(Declaration::parse(&config.replace("login", "a\tb")).is_err());
    }

    #[test]
    fn only_a_missing_declaration_skips_deployment() {
        let root = shepr_test_support::ScratchDir::new("web-declaration");
        let file = root.path().join("deploy.toml");
        assert!(Declaration::read(&file).expect("missing").is_none());
        std::fs::write(&file, "invalid").expect("fixture");
        assert!(Declaration::read(&file).is_err());
        assert!(Declaration::read(root.path()).is_err());
        std::fs::write(
            &file,
            "listen='127.0.0.1:9060'\norigin='http://127.0.0.1:9060'",
        )
        .expect("fixture");
        assert!(Declaration::read(&file).expect("valid").is_some());
    }

    #[test]
    fn declaration_limits_and_read_errors() -> Result<()> {
        let root = shepr_test_support::ScratchDir::new("web-limit");
        let file = root.path().join("deploy.toml");
        let link = root.path().join("link");
        let mut data = String::from("listen='[::1]:80'\norigin='http://[::1]'\n#");
        let cap = usize::try_from(limits::DECLARATION_BYTES)?;
        data.push_str(&" ".repeat(cap - data.len()));
        std::fs::write(&file, &data)?;
        assert!(Declaration::read(&file)?.is_some());
        std::os::unix::fs::symlink(&file, &link)?;
        assert!(Declaration::read(&link).is_err());
        data.push(' ');
        std::fs::write(&file, data)?;
        assert!(Declaration::read(&file).is_err());
        struct Denied;
        impl io::Read for Denied {
            fn read(&mut self, _: &mut [u8]) -> io::Result<usize> {
                Err(io::ErrorKind::PermissionDenied.into())
            }
        }
        let Err(error) = Declaration::from_reader(Denied) else {
            panic!("expected a read failure");
        };
        assert_eq!(
            error.downcast_ref::<io::Error>().map(io::Error::kind),
            Some(io::ErrorKind::PermissionDenied)
        );
        Ok(())
    }

    #[test]
    fn declaration_errors_hide_source() {
        for value in ["'sentinel-login", "['sentinel-login']"] {
            let data = format!("listen='[::1]:80'\norigin='https://box.test'\nowner={value}");
            let error = Declaration::parse(&data)
                .err()
                .expect("invalid owner")
                .context("deploy.toml");
            let chain = format!("{error:#}");
            assert!(chain.contains("owner at 3:"));
            assert!(!chain.contains("sentinel-login"));
            assert!(!format!("{error:?}").contains("box.test"));
        }
        let error = Declaration::parse("listen='[::1]:80'")
            .err()
            .expect("missing origin");
        assert_eq!(error.to_string(), "missing field origin");
    }

    #[test]
    fn declaration_and_browser_scope() {
        let d =
            Declaration::parse("listen='127.0.0.1:8888'\norigin='https://box.test'\nowner='owner'")
                .expect("valid");
        let mut h = HeaderMap::new();
        h.insert("host", "box.test".parse().expect("host"));
        h.insert("origin", "https://box.test".parse().expect("origin"));
        assert!(!d.accepts(&h, true));
        h.insert("tailscale-user-login", "owner".parse().expect("owner"));
        assert!(d.accepts(&h, true));
        h.insert("origin", "https://other.test".parse().expect("other"));
        assert!(!d.accepts(&h, true));
        assert!(Declaration::parse("listen='0.0.0.0:8888'\norigin='http://0.0.0.0:8888'").is_err());
        assert!(Declaration::parse("listen='127.0.0.1:8888'\norigin='https://box.test'").is_err());
    }

    #[test]
    fn probe_requires_success_and_exact_build() {
        let reply = format!("HTTP/1.1 200 OK\r\n\r\n{}", shepr_protocol::BUILD_ID);
        assert!(matching(&reply));
        assert!(!matching(&reply.replace("200", "503")));
        assert!(!matching("HTTP/1.1 200 OK\r\n\r\nstale"));
    }
}
