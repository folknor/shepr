//! A server can outlive the bus it inherited. Open the current user bus on
//! each probe. Only agy speaks to Secret Service about items or credentials.
use super::{Probe, Problem};
use crate::limits::{AGY_BUS_BYTES, AGY_BUS_TIMEOUT, AGY_CHILD_SLOTS};
use shepr_platform::supervised::{
    ChildBudget, ChildEnd, ChildStream, Overflow, PreparedChild, StreamSpec, SupervisedRun,
    run_supervised,
};
use std::io::{self, Read};
use std::os::fd::OwnedFd;
use std::os::unix::net::UnixStream;
use std::path::Path;
use std::process::{Child, Command, Stdio};
use std::time::Instant;

/// The proxy's socket in the disposable home.
pub(super) const SOCKET: &str = "bus";

pub(super) struct Proxy {
    child: Child,
    ready: UnixStream,
}

impl Proxy {
    pub(super) fn running(&mut self) -> bool {
        matches!(self.child.try_wait(), Ok(None))
    }
}

impl Drop for Proxy {
    fn drop(&mut self) {
        let _killed = self.child.kill();
        let _reaped = self.child.wait();
    }
}

fn bus() -> String {
    format!(
        "unix:path=/run/user/{}/bus",
        shepr_platform::effective_uid()
    )
}

impl Probe {
    pub(super) fn unlocked(&self, deadline: Instant) -> Result<(), Problem> {
        static BUDGET: ChildBudget = ChildBudget::new("agy-lock-state", AGY_CHILD_SLOTS);
        let mut command = shepr_platform::child_command("busctl", &self.runtime);
        command.env_clear().env("PATH", &self.path).args([
            "--address",
            &bus(),
            "--auto-start=no",
            "get-property",
            "org.freedesktop.secrets",
            "/org/freedesktop/secrets/aliases/default",
            "org.freedesktop.Secret.Collection",
            "Locked",
        ]);
        let report = run_supervised(
            SupervisedRun {
                budget: &BUDGET,
                extra_pipes: 0,
                deadline: deadline.min(Instant::now() + AGY_BUS_TIMEOUT),
                streams: vec![StreamSpec {
                    stream: ChildStream::Stdout,
                    cap: AGY_BUS_BYTES,
                    overflow: Overflow::Terminate,
                }],
            },
            move |_| PreparedChild {
                command,
                stdin: None,
            },
        );
        if matches!(report.end, ChildEnd::Exited(status) if status.success()) {
            match report.streams[0].bytes.as_slice() {
                b"b false\n" => return Ok(()),
                b"b true\n" => return Err(Problem::Locked),
                _ => {}
            }
        }
        Err(Problem::Unreachable)
    }

    pub(super) fn desktop(
        &self,
        root: &Path,
        command: &mut Command,
        deadline: Instant,
    ) -> Result<Proxy, Problem> {
        self.unlocked(deadline)?;
        let socket = root.join(SOCKET);
        let proxy = self
            .proxy(&socket, deadline)
            .map_err(|_| Problem::Unreachable)?;
        command
            .env("HOME", &self.home)
            .env(
                "XDG_RUNTIME_DIR",
                format!("/run/user/{}", shepr_platform::effective_uid()),
            )
            .env(
                "DBUS_SESSION_BUS_ADDRESS",
                format!("unix:path={}", socket.display()),
            )
            .env("BROWSER", "/bin/false");
        Ok(proxy)
    }

    // Checking Locked alone races a relock. Secret Service returns a prompt
    // object for interactive operations. Never allow Prompt.Prompt or portals
    // through, even during a renewal. Closing the ready fd also stops the
    // proxy if the server exits mid-query.
    fn proxy(&self, socket: &Path, deadline: Instant) -> io::Result<Proxy> {
        let (ready, notify) = UnixStream::pair()?;
        let mut command = shepr_platform::child_command("xdg-dbus-proxy", &self.runtime);
        command
            .env_clear()
            .env("PATH", &self.path)
            .args(["--fd=1", &bus()])
            .arg(socket)
            .arg("--filter")
            .stdin(Stdio::null())
            .stdout(OwnedFd::from(notify))
            .stderr(Stdio::null());
        for method in [
            "Secret.Service.OpenSession",
            "Secret.Service.SearchItems",
            "Secret.Service.GetSecrets",
            "Secret.Service.ReadAlias",
            "Secret.Service.Unlock",
            "Secret.Collection.SearchItems",
            "Secret.Collection.CreateItem",
            "Secret.Item.GetSecret",
            "Secret.Item.SetSecret",
            "Secret.Session.Close",
            "DBus.Properties.Get",
            "DBus.Properties.GetAll",
        ] {
            command.arg(format!(
                "--call=org.freedesktop.secrets=org.freedesktop.{method}"
            ));
        }
        let mut proxy = Proxy {
            child: command.spawn()?,
            ready,
        };
        drop(command);
        let remaining = deadline.saturating_duration_since(Instant::now());
        proxy
            .ready
            .set_read_timeout(Some(remaining.min(AGY_BUS_TIMEOUT)))?;
        proxy.ready.read_exact(&mut [0])?;
        Ok(proxy)
    }
}
