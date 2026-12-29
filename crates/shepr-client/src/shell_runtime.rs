use crate::errors::LoopExit;
use crate::host::{Host, HostEffect};
use crate::state::ClientState;
use crate::{endpoint, shell};
use shepr_protocol::ClientMessage;

/// The geometry every endpoint is asked to render: the host size under the client's own layout.
/// Shell chrome belongs to the client, so all endpoints lay out the same surface. Handshakes
/// and resize messages use this producer so they cannot disagree about pixel bounding.
pub(super) fn view_geometry(
    host: shepr_core::geometry::HostGeometry,
    size: shepr_protocol::ClientSurfaceSize,
) -> shepr_protocol::TerminalGeometry {
    shepr_protocol::TerminalGeometry::from_host(
        shepr_core::geometry::GridSize::clamped(size.cols, size.rows),
        host.cell(),
    )
}

/// Sends the current geometry to every viewed connection through the hub.
pub(super) fn resize_views<H>(state: &mut ClientState<H>, hub: &mut endpoint::EndpointHub)
where
    ClientState<H>: Host,
{
    let geometry = view_geometry(
        state.reported_geometry,
        ClientState::<H>::surface_size(&state.shell, state.reported_geometry),
    );
    hub.resize_views(&mut state.shell, geometry);
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum ShellInputDisposition {
    Continue,
    Detach,
}

pub(super) fn finish_client_shell_input<H>(
    state: &mut ClientState<H>,
    mut outcome: shell::ClientShellInput,
    hub: &mut endpoint::EndpointHub,
    now: std::time::Instant,
) -> Result<ShellInputDisposition, LoopExit>
where
    ClientState<H>: Host,
{
    // Detach cancels the entire unsubmitted read. Never wait for a lane on exit.
    if outcome.detach {
        hub.detach(&state.shell);
        return Ok(ShellInputDisposition::Detach);
    }
    state.shell.route_restore_choices(&mut outcome);
    let repaint = outcome.repaint;
    if outcome.resize {
        resize_views(state, hub);
    }
    if outcome.full_redraw {
        // Discard the blit baseline so the pending frame is written in full; the
        // host may have lost or garbled what we last drew while unfocused.
        state.request_repaint();
    }
    state.before_dispatch(&outcome)?;
    let mut dirty = repaint;
    for (run, request) in outcome.take_runs() {
        let dispatched = hub.dispatch(&mut state.shell, run, now);
        dirty |= dispatched.repaint.is_needed();
        for bytes in dispatched.clipboard {
            state.effect(HostEffect::Copy(bytes))?;
        }
        let Some(request) = request else { break };
        match request {
            shell::ClientShellRequest::HostTheme(update) => {
                state.record_host_theme_update(&update);
                hub.send_viewed(&ClientMessage::ClientShellHostTheme { update });
            }
            shell::ClientShellRequest::Shown(request) => {
                hub.send_shown(&state.shell, request);
            }
        }
    }
    if dirty {
        state.mark_pane_dirty();
    }
    Ok(ShellInputDisposition::Continue)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io;

    #[test]
    fn transport_failures_map_to_fixed_disconnect_notices() {
        assert_eq!(
            shepr_launch::EndpointFailure::from_error(&io::Error::from(
                io::ErrorKind::UnexpectedEof
            ))
            .disconnect_notice(),
            "connection was lost; reconnecting"
        );
        assert_eq!(
            shepr_launch::EndpointFailure::from_error(&io::Error::from(io::ErrorKind::TimedOut))
                .disconnect_notice(),
            "connection timed out; reconnecting"
        );
        assert_eq!(
            shepr_launch::EndpointFailure::incompatible("bad frame").disconnect_notice(),
            "connection failed; needs attention"
        );
    }

    #[test]
    fn window_title_reset_only_undoes_a_title_this_client_wrote() {
        let state = ClientState::test_new();
        let mut output = Vec::new();
        state
            .host
            .host_modes
            .reset_window_title(&mut output)
            .expect("write to a Vec");
        assert!(output.is_empty(), "an untouched host title must stay");

        state
            .host
            .host_modes
            .write_window_title(&mut output, Some("agent"))
            .expect("write to a Vec");
        output.clear();
        state
            .host
            .host_modes
            .reset_window_title(&mut output)
            .expect("write to a Vec");
        assert_eq!(output, b"\x1b]0;shepr\x07");

        output.clear();
        state
            .host
            .host_modes
            .reset_window_title(&mut output)
            .expect("write to a Vec");
        assert!(output.is_empty(), "one reset per written title");
    }
}
