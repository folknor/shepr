//! The unsynced declaration selects the serving host. Restart only the web client.
use crate::limits;
use anyhow::{Context, Result, ensure};
use axum::http::{HeaderMap, Uri};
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
        let d: Self = toml::from_str(data)?;
        ensure!(
            d.listen.ip().is_loopback() && d.listen.port() != 0,
            "listen must be a fixed loopback address"
        );
        let origin: Uri = d.origin.parse()?;
        if d.origin == format!("http://{}", d.listen) {
            ensure!(
                d.owner.is_none(),
                "local development origin takes no proxy identity"
            );
        } else {
            ensure!(
                origin.scheme_str() == Some("https")
                    && origin.authority().is_some_and(
                        |a| !a.as_str().contains('@') && d.origin == format!("https://{a}")
                    ),
                "expected an HTTPS origin without path"
            );
            ensure!(
                d.owner
                    .as_deref()
                    .is_some_and(|s| !s.is_empty() && s.trim() == s && s.is_ascii()),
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
        Self::parse(&std::fs::read_to_string(path)?).map(Some)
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
