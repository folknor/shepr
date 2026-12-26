//! Only the latest presentation crosses to GPUI. The worker owns the socket,
//! drives timers even when the window is idle and never waits for paint.
use shepr_client::WindowSession;
use shepr_core::geometry::HostGeometry;
use shepr_launch::{guidance, restart::RestartDecision};
use shepr_protocol::PaneSurfaceFrame;
use std::sync::Arc;
use std::time::Instant;
use tokio::sync::{mpsc, watch};

pub(super) enum Action {
    Resize(HostGeometry),
    Decide(String, RestartDecision),
    Drawn(String),
    Close,
}

#[derive(Clone, Default)]
pub(super) struct Display {
    pub surface: Option<Arc<PaneSurfaceFrame>>,
    pub status: String,
    pub startup: String,
    pub question: Option<String>,
    pub notice: Option<String>,
}

pub(super) type Sender = mpsc::UnboundedSender<Action>;

pub(super) fn start(
    grid: HostGeometry,
) -> (
    Sender,
    watch::Receiver<Display>,
    std::thread::JoinHandle<()>,
) {
    let (tx, rx) = mpsc::unbounded_channel();
    let (updates, display) = watch::channel(Display {
        status: "Connecting to the local server".into(),
        ..Default::default()
    });
    let worker = std::thread::spawn(move || {
        let result = connect(grid, rx, &updates);
        updates.send_modify(|d| {
            d.surface = None;
            d.question = None;
            d.notice = None;
            d.status = match result {
                Ok(()) => "Detached".into(),
                Err(error) => error.to_string(),
            };
        });
    });
    (tx, display, worker)
}

fn connect(
    mut grid: HostGeometry,
    mut actions: mpsc::UnboundedReceiver<Action>,
    updates: &watch::Sender<Display>,
) -> Result<(), Box<dyn std::error::Error>> {
    let paths = shepr_paths::AppPaths::resolve_for_client()?
        .ok_or("Cannot attach from a pane of the same profile")?;
    let config = shepr_config::load_client_validated(&paths).map_err(|errors| {
        errors
            .iter()
            .map(ToString::to_string)
            .collect::<Vec<_>>()
            .join("\n")
    })?;
    let mut closed = false;
    let restart = shepr_client::offer_local_restart(
        config.paths(),
        false,
        |message| updates.send_modify(|d| d.status = message.to_owned()),
        Some(&mut |server| {
            let question = guidance::local_offer(server)
                .trim_end_matches("[y/N] ")
                .to_owned();
            updates.send_modify(|d| {
                d.question = Some(question.clone());
                d.status = "Local server".into();
            });
            loop {
                match actions.blocking_recv() {
                    Some(Action::Decide(prompt, decision)) if prompt == question => {
                        return decision;
                    }
                    Some(Action::Resize(size)) => grid = size,
                    Some(Action::Close) | None => {
                        closed = true;
                        return RestartDecision::Keep;
                    }
                    Some(_) => {}
                }
            }
        }),
    );
    if closed {
        return Ok(());
    }
    updates.send_modify(|d| {
        d.question = None;
        d.status = "Attaching".into();
        d.startup = guidance::local_notice(&restart).unwrap_or_default();
    });
    if let Some(message) = shepr_client::ensure_local(config.paths(), &[])? {
        updates.send_modify(|d| d.startup.push_str(&format!("\n{message}")));
    }
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .enable_all()
        .build()?;
    let _guard = runtime.enter();
    let mut session = WindowSession::local(&config, grid)?;
    let result = runtime.block_on(drive(&mut session, actions, updates));
    session.detach();
    Ok(result?)
}

fn notice(session: &WindowSession) -> Option<String> {
    session
        .view()
        .notice
        .map(|(title, body)| format!("{title}\n{body}"))
}

async fn drive(
    session: &mut WindowSession,
    mut actions: mpsc::UnboundedReceiver<Action>,
    updates: &watch::Sender<Display>,
) -> Result<(), shepr_client::LoopExit> {
    loop {
        tokio::select! {
            action = actions.recv() => match action {
                Some(Action::Resize(grid)) => session.resize(grid, Instant::now())?,
                Some(Action::Drawn(text)) if notice(session).as_ref() == Some(&text) => session.drawn(Instant::now()),
                Some(Action::Close) | None => return Ok(()),
                Some(_) => {}
            },
            update = session.next_update() => {
                let Some(update) = update? else { return Ok(()); };
                if !update.redraw { continue; }
                let view = session.view();
                // Do the cell copy outside the watch lock. A notice-only
                // update or a gap in pairing keeps the previous Arc.
                let mut display = updates.borrow().clone();
                display.notice = notice(session);
                display.status = view.error.unwrap_or_default().into();
                if let Some((_, surface)) = view.paired
                    && display.surface.as_ref().is_none_or(|last| {
                        last.boot_id != surface.boot_id || last.surface_revision != surface.surface_revision
                    }) {
                    display.surface = Some(Arc::new(surface.clone()));
                }
                updates.send_replace(display);
            }
        }
    }
}
