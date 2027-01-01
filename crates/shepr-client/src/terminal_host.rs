//! The terminal side of the shared event loop.
use crate::errors::LoopExit;
use crate::events::ParsedHostInput;
use crate::host::{Host, HostEffect};
use crate::shell;
use crate::state::ClientState;
use crate::terminal_geometry::{
    query_host_terminal_appearance, query_host_terminal_theme, reported_cell_size_from_events,
    store_reported_cell_size,
};
use std::time::Instant;

fn sync_client_shell_keyboard_report_all(state: &mut ClientState) -> Result<(), LoopExit> {
    let requested = state.shell.host_keyboard_report_all_requested();
    let host = &mut state.host;
    host.keyboard_write.sync(
        state.shell.now,
        "keyboard report-all",
        host.output_writer.as_mut(),
        |writer, _| {
            host.host_modes
                .sync_shell_keyboard_report_all(writer, requested)
        },
    )
}

fn sync_mouse(state: &mut ClientState) -> Result<(), LoopExit> {
    let cell = state.reported_geometry.cell();
    let host = &mut state.host;
    host.mouse_write.sync(
        state.shell.now,
        "mouse capture",
        host.output_writer.as_mut(),
        |writer, refresh| {
            if refresh {
                host.host_modes.reassert_mouse(writer, cell)
            } else {
                host.host_modes.apply_mouse(writer, cell)
            }
        },
    )
}

/// Drops host terminal effects requested by a lost or retired endpoint. Every step runs even
/// after one fails, so a failed mouse reset still clears report-all. Each result passes
/// through the shared policy: a transient failure queues a retry, while a permanent
/// stateful-mode failure ends the client after all resets have been attempted. The window
/// title is the client's own, not an endpoint's, so it stays.
fn clear_endpoint_host_effects(state: &mut ClientState) -> Result<(), LoopExit> {
    state.host.host_modes.clear_mouse_endpoint_request();
    state.host.host_modes.set_pane_keyboard_report_all(false);
    let mouse = sync_mouse(state);
    let report_all = sync_client_shell_keyboard_report_all(state);
    mouse.and(report_all)
}

impl Host for ClientState {
    fn surface_size(
        shell: &shell::ClientShellState,
        geometry: shepr_core::geometry::HostGeometry,
    ) -> shepr_protocol::ClientSurfaceSize {
        shell.surface_size(geometry.cols(), geometry.rows())
    }
    fn mouse_capture(&self) -> bool {
        self.host.host_modes.mouse_shell_preference()
    }
    fn present(&mut self) {
        self.present_pending();
    }
    fn retry_deadline(&self) -> Option<Instant> {
        self.refused_output_retry_deadline()
    }
    fn retry(&mut self, now: Instant) {
        self.retry_refused_output(now);
    }
    fn after_event(&mut self) -> Result<(), LoopExit> {
        if self.host.mouse_write.due(self.shell.now) {
            sync_mouse(self)?;
        }
        if self.host.keyboard_write.due(self.shell.now) {
            sync_client_shell_keyboard_report_all(self)?;
        }
        Ok(())
    }
    fn before_dispatch(&mut self, outcome: &shell::ClientShellInput) -> Result<(), LoopExit> {
        if outcome.query_host_appearance {
            query_host_terminal_appearance(&mut self.host.output_writer);
        }
        if outcome.query_host_theme {
            query_host_terminal_theme(&mut self.host.output_writer);
        }
        sync_client_shell_keyboard_report_all(self)?;
        Ok(())
    }
    fn effect(&mut self, effect: HostEffect) -> Result<(), LoopExit> {
        match effect {
            HostEffect::Clear => return clear_endpoint_host_effects(self),
            HostEffect::Copy(bytes) => {
                if let Some(worker) = &self.host.clipboard_write_worker {
                    worker.copy(bytes);
                    return Ok(());
                }
                let route = self.host.settings.clipboard_route();
                // Only worker startup failure leaves manual copies synchronous.
                // This loop owns terminal restore, so it always grants the write.
                match shepr_termio::host_term::title::write_clipboard_bytes(
                    &bytes,
                    route,
                    &mut self.host.output_writer,
                    || Some(()),
                ) {
                    Ok(Some(carrier)) => {
                        if let Some(package) =
                            crate::clipboard_forwarding::unassisted_package(route, carrier)
                            && self.shell.copy_unassisted(package)
                        {
                            self.mark_chrome_dirty();
                        }
                    }
                    Ok(None) => {}
                    Err(error) => shepr_platform::structured_log!(
                        WARN, event = clipboard.copy, outcome = Error,
                        bytes = bytes.len(),
                        error_kind = ?error.kind(),
                        "clipboard copy did not reach the host clipboard"
                    ),
                }
            }
            HostEffect::Resize => sync_mouse(self)?,
            HostEffect::Clipboard(data) => {
                // Pane programs can issue OSC 52 repeatedly. Keep helper waits
                // and terminal output off this shared event loop; a newer
                // pending copy replaces the older one in the worker.
                if let Some(worker) = &self.host.clipboard_write_worker {
                    worker.submit(data);
                }
            }
            HostEffect::Mouse(mode) => {
                self.host.host_modes.set_mouse_endpoint_request(mode);
                sync_mouse(self)?;
            }
            HostEffect::Keyboard(enabled) => {
                self.host.host_modes.set_pane_keyboard_report_all(enabled);
                sync_client_shell_keyboard_report_all(self)?;
            }
        }
        Ok(())
    }
    fn stdin(&mut self, inputs: Vec<ParsedHostInput>, now: Instant) -> shell::ClientShellInput {
        let raw_events = inputs.iter().map(|input| &input.event);
        if self.host.cell_query == crate::input::ProbeAvailability::Armed
            && let Some(reported) = reported_cell_size_from_events(raw_events)
        {
            store_reported_cell_size(&self.host.reported_cell_size, reported);
        }
        if shepr_termio::input::raw_input::events_require_host_mode_refresh(
            inputs.iter().map(|input| &input.event),
        ) {
            // Run through after_event so a permanent mode failure can propagate.
            // Another focus event cannot move an outstanding retry forward.
            self.host.mouse_write.request_refresh(now);
        }
        let shell = &mut self.shell;
        shell.handle_host_input(inputs, now)
    }
}
