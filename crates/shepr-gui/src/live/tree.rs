//! On-demand observation. No action dispatch, renderer readback or polling.
use super::{Desktop, Files, limits};
use gpui::Context;
use serde_json::{Value, json};
use std::{
    hash::{DefaultHasher, Hash, Hasher},
    io::{self, Read, Write},
    os::{
        linux::net::SocketAddrExt,
        unix::net::{SocketAddr, UnixListener, UnixStream},
    },
};

fn address(files: &Files, id: &str) -> io::Result<SocketAddr> {
    let mut hash = DefaultHasher::new();
    files.0.hash(&mut hash);
    SocketAddr::from_abstract_name(format!("shepr-tree-{:x}-{id}", hash.finish()))
}

pub(super) fn command(args: &[std::ffi::OsString]) -> io::Result<String> {
    let files = Files::local().map_err(io::Error::other)?;
    let windows = files.windows()?;
    let id = match (args, windows.as_slice()) {
        ([], [(id, _)]) => id,
        ([flag, pid], _) if flag == "--window" => {
            &windows
                .iter()
                .find(|(id, _)| pid.to_str() == Some(id.as_str()))
                .ok_or_else(|| io::Error::other("no such window"))?
                .0
        }
        _ => {
            return Err(io::Error::other(
                "select one live window with shepr-gui tree --window PID",
            ));
        }
    };
    let mut stream = UnixStream::connect_addr(&address(&files, id)?)?;
    stream.set_read_timeout(Some(limits::SHOT_TIMEOUT))?;
    let mut tree = String::new();
    stream.read_to_string(&mut tree)?;
    serde_json::from_str::<Value>(&tree)?;
    Ok(tree)
}

fn snapshot(cx: &mut gpui::AsyncApp, this: &gpui::WeakEntity<Desktop>) -> io::Result<String> {
    let handle = cx
        .update(|app| app.windows().into_iter().next())
        .ok_or_else(|| io::Error::other("no window"))?;
    handle
        .update(cx, |_, window, app| {
            let mut tree = window
                .inspect_accessibility(app)
                .map_err(io::Error::other)?;
            let root = this.upgrade().ok_or_else(|| io::Error::other("no desktop"))?;
            let desktop = root.read(app);
            tree["meters"]=json!(desktop.figures());
            tree["startup"] = json!(desktop.display.startup);
            tree["layout_report_error"] = json!(desktop.live.report_error);
            tree["layout_error"] = json!(desktop.live.error);
            tree["status"] = json!(desktop.display.status);
            // Only the composited grid that made it through paint. Never fetch a
            // detection snapshot, scrollback, or a frame hidden behind Master.
            if !desktop.master.open
                && desktop.display.surface.is_some()
                && let Some(surface) = desktop.painted.borrow().as_ref()
            {
                let frame = &surface.frame;
                let mut text = String::new();
                for y in 0..frame.height() {
                    for x in 0..frame.width() {
                        if let Some(cell) = frame.cell(x, y) {
                            text.push_str(&cell.symbol);
                        }
                    }
                    text.push('\n');
                }
                let grid = crate::terminal::Grid::new(window,desktop.settings.terminal()).geometry(window.viewport_size());
                let origin = desktop.origin.get();
                let x = f64::from(f32::from(origin.x) * window.scale_factor());
                let y = f64::from(f32::from(origin.y) * window.scale_factor());
                let bounds = grid.cell().cell().map(|cell| [x,y,
                    x + f64::from(frame.width()) * f64::from(cell.width().get()),
                    y + f64::from(frame.height()) * f64::from(cell.height().get())]);
                tree["nodes"]["terminal"] =
                    json!({"bounds":bounds,"aria":{"role":"Terminal","label":"Terminal","value":text}});
            }
            Ok(tree.to_string())
        })
        .map_err(io::Error::other)?
}

pub(super) fn listen(cx: &Context<'_, Desktop>) {
    cx.spawn(async move |this, cx| {
        let Ok(files) = Files::local() else { return };
        let listener = address(&files, &std::process::id().to_string())
            .and_then(|address| UnixListener::bind_addr(&address))
            .and_then(async_io::Async::new);
        let Ok(listener) = listener else { return };
        while let Ok((mut stream, _)) = listener.read_with(UnixListener::accept).await {
            let result =
                snapshot(cx, &this).unwrap_or_else(|e| json!({"error":e.to_string()}).to_string());
            let _sent = cx
                .background_executor()
                .spawn(async move {
                    stream.set_write_timeout(Some(limits::SHOT_TIMEOUT))?;
                    stream.write_all(result.as_bytes())
                })
                .await;
        }
    })
    .detach();
}
