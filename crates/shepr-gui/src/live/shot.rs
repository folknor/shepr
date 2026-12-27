//! Window-local request. Only a path and the write result cross the socket.
//! Wait for one readback to finish before allocating the next texture.
use super::Files;
use crate::{Desktop, limits};
use gpui::{Context, Div, FrameReadback, Keystroke, Window, div, prelude::*, px, rgb};
use std::{
    ffi::OsString,
    hash::{DefaultHasher, Hash, Hasher},
    io::{self, Read, Write},
    net::Shutdown,
    os::{
        linux::net::SocketAddrExt,
        unix::{
            ffi::{OsStrExt, OsStringExt},
            net::{SocketAddr, UnixListener, UnixStream},
        },
    },
    path::{Path, PathBuf},
};

fn select(windows: &[(String, String)], pid: Option<&str>) -> io::Result<String> {
    if windows.is_empty() {
        return Err(io::Error::other("no live window"));
    }
    if let Some((id, _)) = windows
        .iter()
        .find(|(id, _)| pid.map_or(windows.len() == 1, |p| p == id))
    {
        return Ok(id.clone());
    }
    let mut message = String::from("select a live window with --window PID");
    for (id, status) in windows {
        message.push_str(&format!("\nwindow {id} {status}"));
    }
    Err(io::Error::other(message))
}

pub(super) fn command(args: &[OsString]) -> io::Result<String> {
    let usage = "shepr-gui shot [--window PID] [--output FILE]";
    let (mut pid, mut output) = (None, None);
    for pair in args.chunks(2) {
        match pair {
            [flag, id] if flag == "--window" && pid.is_none() => {
                pid = Some(id.to_str().ok_or_else(|| io::Error::other(usage))?);
            }
            [flag, path] if flag == "--output" && output.is_none() => {
                output = Some(std::path::absolute(path)?);
            }
            _ => return Err(io::Error::other(usage)),
        }
    }
    let files = Files::local().map_err(io::Error::other)?;
    let id = select(&files.windows()?, pid)?;
    files.request(&id, output)
}

impl Files {
    // Abstract sockets disappear on exit and work with deep XDG paths.
    fn address(&self, id: &str) -> io::Result<SocketAddr> {
        let mut hash = DefaultHasher::new();
        self.0.hash(&mut hash);
        SocketAddr::from_abstract_name(format!("shepr-shot-{:x}-{id}", hash.finish()))
    }

    fn default_path(&self, id: &str) -> io::Result<PathBuf> {
        let dir = self.0.join("shots");
        std::fs::create_dir_all(&dir)?;
        Ok(dir.join(format!(
            "{id}-{}.png",
            shepr_platform::unpredictable_token()?
        )))
    }

    fn request(&self, id: &str, output: Option<PathBuf>) -> io::Result<String> {
        let path = match output {
            Some(path) => path,
            None => self.default_path(id)?,
        };
        let mut stream = UnixStream::connect_addr(&self.address(id)?)
            .map_err(|e| io::Error::other(format!("window {id} cannot take a picture: {e}")))?;
        stream.set_read_timeout(Some(limits::SHOT_TIMEOUT))?;
        stream.set_write_timeout(Some(limits::SHOT_TIMEOUT))?;
        stream.write_all(path.as_os_str().as_bytes())?;
        stream.shutdown(Shutdown::Write)?;
        let mut reply = String::new();
        stream
            .read_to_string(&mut reply)
            .map_err(|e| io::Error::other(format!("window {id} did not confirm capture: {e}")))?;
        match reply.as_str() {
            "ok" => Ok(path.display().to_string()),
            "" => Err(io::Error::other("window closed during capture")),
            _ => Err(io::Error::other(format!("{}: {reply}", path.display()))),
        }
    }
}

fn save(path: &Path, readback: FrameReadback) -> io::Result<()> {
    let (width, height, pixels) = readback().map_err(io::Error::other)?;
    let file = shepr_platform::create_private_file(path)?;
    let result = (|| -> io::Result<()> {
        let mut encoder = png::Encoder::new(file, width, height);
        encoder.set_color(png::ColorType::Rgba);
        encoder.set_compression(png::Compression::Fast);
        let mut writer = encoder.write_header()?;
        writer.write_image_data(&pixels)?;
        writer.finish()?;
        Ok(())
    })();
    if result.is_err() {
        let _cleanup = std::fs::remove_file(path);
    }
    result
}

fn respond(mut stream: UnixStream, frame: io::Result<FrameReadback>) -> io::Result<()> {
    stream.set_read_timeout(Some(limits::SHOT_TIMEOUT))?;
    stream.set_write_timeout(Some(limits::SHOT_TIMEOUT))?;
    let mut bytes = Vec::new();
    (&stream)
        .take(limits::SHOT_PATH_BYTES + 1)
        .read_to_end(&mut bytes)?;
    let path = PathBuf::from(OsString::from_vec(bytes));
    let result = if path.is_absolute() && path.as_os_str().len() as u64 <= limits::SHOT_PATH_BYTES {
        frame.and_then(|readback| save(&path, readback))
    } else {
        Err(io::Error::other("invalid output path"))
    };
    match result {
        Ok(()) => stream.write_all(b"ok"),
        Err(e) => stream.write_all(e.to_string().as_bytes()),
    }
}

fn capture(cx: &mut gpui::AsyncWindowContext) -> io::Result<FrameReadback> {
    cx.update(Window::readback)
        .and_then(|frame| frame)
        .map_err(io::Error::other)
}

// Running repeated readbacks across the GPUI pool lets each worker's
// allocator keep a full frame. Use a short-lived thread only on demand.
async fn worker<T: Send + 'static>(
    work: impl FnOnce() -> io::Result<T> + Send + 'static,
) -> io::Result<T> {
    let (send, done) = tokio::sync::oneshot::channel();
    std::thread::Builder::new()
        .name("window-shot".into())
        .spawn(move || {
            let _sent = send.send(work());
        })?;
    done.await.map_err(io::Error::other)?
}

pub(crate) fn listen(window: &Window, cx: &Context<'_, Desktop>) {
    window
        .spawn(cx, async move |cx| {
            let Ok(files) = Files::local() else { return };
            let listener = files
                .address(&std::process::id().to_string())
                .and_then(|address| UnixListener::bind_addr(&address))
                .and_then(async_io::Async::new);
            let Ok(listener) = listener else { return };
            while let Ok((stream, _)) = listener.read_with(UnixListener::accept).await {
                let frame = capture(cx);
                let _sent = worker(move || respond(stream, frame)).await;
            }
        })
        .detach();
}

fn shortcut(d: &Desktop, k: &Keystroke) -> bool {
    k.key == "s"
        && k.modifiers == gpui::Modifiers::control_shift()
        && !d.configured(k, shepr_protocol::ClientKeyKind::Press)
}

impl Desktop {
    pub(crate) fn with_shot(&self, root: Div, cx: &Context<'_, Self>) -> Div {
        root.capture_key_down(cx.listener(|d, e: &gpui::KeyDownEvent, window, cx| {
            if !shortcut(d, &e.keystroke) {
                return;
            }
            cx.stop_propagation();
            if e.is_held || d.live.saving {
                return;
            }
            d.live.saving = true;
            cx.spawn_in(window, async move |this, cx| {
                let frame = capture(cx);
                let result = worker(move || {
                    let path = Files::local()
                        .map_err(io::Error::other)?
                        .default_path(&std::process::id().to_string())?;
                    save(&path, frame?)?;
                    Ok::<_, io::Error>(path.display().to_string())
                })
                .await;
                let message = match result {
                    Ok(path) => format!("Saved {path}"),
                    Err(e) => format!("Cannot save picture: {e}"),
                };
                let _shown = this.update(cx, |d, cx| {
                    d.live.saving = false;
                    d.live.shot = Some(message.clone());
                    cx.notify();
                });
                cx.background_executor().timer(limits::SHOT_NOTICE).await;
                let _hidden = this.update(cx, |d, cx| {
                    if d.live.shot.as_ref() == Some(&message) {
                        d.live.shot = None;
                        cx.notify();
                    }
                });
            })
            .detach();
        }))
        .capture_key_up(cx.listener(|d, e: &gpui::KeyUpEvent, _, cx| {
            if shortcut(d, &e.keystroke) {
                cx.stop_propagation();
            }
        }))
        .when_some(self.live.shot.clone(), |root, text| {
            root.child(
                gpui::deferred(
                    div()
                        .absolute()
                        .bottom_0()
                        .right_0()
                        .p_2()
                        .bg(rgb(0x203c43))
                        .text_color(rgb(0xffffff))
                        .text_size(px(13.))
                        .child(text),
                )
                .with_priority(2),
            )
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn requires_explicit_selection_among_live_windows() {
        let windows = [
            ("12".into(), "800 600".into()),
            ("24".into(), "900 800".into()),
        ];
        assert!(select(&[], None).is_err());
        assert_eq!(select(&windows[..1], None).expect("only"), "12");
        let message = select(&windows, None).expect_err("ambiguous").to_string();
        assert!(message.contains("window 12") && message.contains("window 24"));
        assert_eq!(select(&windows, Some("24")).expect("selected"), "24");
        assert!(select(&windows[..1], Some("24")).is_err());
    }

    #[test]
    fn private_png_never_replaces_a_file() {
        use std::os::unix::fs::PermissionsExt;
        let dir = shepr_test_support::ScratchDir::new("window-shot");
        let path = dir.join("frame.png");
        let frame = || -> FrameReadback { Box::new(|| Ok((1, 1, vec![1, 2, 3, 255]))) };
        save(&path, frame()).expect("write PNG");
        assert_eq!(
            path.metadata().expect("mode").permissions().mode() & 0o777,
            0o600
        );
        assert!(save(&path, frame()).is_err());
        assert!(std::fs::read(path).expect("read").starts_with(b"\x89PNG"));
    }
}
