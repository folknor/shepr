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
    let result = state.host.host_modes.sync_shell_keyboard_report_all(
        &mut state.host.output_writer,
        state.shell.host_keyboard_report_all_requested(),
    );
    state.record_host_mode_write("keyboard report-all", result)
}

/// Drops host terminal effects requested by a lost or retired endpoint. Every step runs even
/// after one fails, so a failed mouse reset still clears report-all. Each result passes
/// through the shared policy: a transient failure queues a retry, while a permanent
/// stateful-mode failure ends the client after all resets have been attempted. The window
/// title is the client's own, not an endpoint's, so it stays.
fn clear_endpoint_host_effects(state: &mut ClientState) -> Result<(), LoopExit> {
    state.host.host_modes.clear_mouse_endpoint_request();
    let mouse = state.host.host_modes.apply_mouse(
        &mut state.host.output_writer,
        state.reported_geometry.cell(),
    );
    let shell_requests_report_all = state.shell.host_keyboard_report_all_requested();
    state.host.host_modes.set_pane_keyboard_report_all(false);
    let report_all = state
        .host
        .host_modes
        .sync_shell_keyboard_report_all(&mut state.host.output_writer, shell_requests_report_all);
    let mouse = state.record_host_mode_write("mouse capture reset", mouse);
    let report_all = state.record_host_mode_write("keyboard report-all reset", report_all);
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
        if self.host.retry_host_modes {
            self.host.retry_host_modes = false;
            let mouse = self
                .host
                .host_modes
                .reassert_mouse(&mut self.host.output_writer, self.reported_geometry.cell());
            self.record_host_mode_write("mouse mode retry", mouse)?;
            sync_client_shell_keyboard_report_all(self)?;
        }
        Ok(())
    }
    fn before_dispatch(&mut self, outcome: &shell::ClientShellInput) -> Result<(), LoopExit> {
        if outcome.query_host_appearance {
            query_host_terminal_appearance(&mut self.host.output_writer)
                .map_err(LoopExit::HostTerminal)?;
        }
        if outcome.query_host_theme {
            query_host_terminal_theme(&mut self.host.output_writer)
                .map_err(LoopExit::HostTerminal)?;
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
                match crate::clipboard_forwarding::forward_clipboard(
                    &bytes,
                    route,
                    &mut self.host.output_writer,
                ) {
                    Ok(carrier) => {
                        if let Some(package) =
                            crate::clipboard_forwarding::unassisted_package(route, carrier)
                            && self.shell.copy_unassisted(package)
                        {
                            self.mark_chrome_dirty();
                        }
                    }
                    Err(error) => shepr_platform::structured_log!(
                        WARN, event = clipboard.copy, outcome = Error,
                        bytes = bytes.len(),
                        %error,
                        "clipboard copy did not reach the host clipboard"
                    ),
                }
            }
            HostEffect::Resize => {
                let mouse = self
                    .host
                    .host_modes
                    .apply_mouse(&mut self.host.output_writer, self.reported_geometry.cell());
                self.record_host_mode_write("mouse mode resize", mouse)?;
            }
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
                let result = self
                    .host
                    .host_modes
                    .apply_mouse(&mut self.host.output_writer, self.reported_geometry.cell());
                self.record_host_mode_write("endpoint mouse capture", result)?;
            }
            HostEffect::Keyboard(enabled) => {
                let shell_requests_report_all = self.shell.host_keyboard_report_all_requested();
                self.host.host_modes.set_pane_keyboard_report_all(enabled);
                let result = self.host.host_modes.sync_shell_keyboard_report_all(
                    &mut self.host.output_writer,
                    shell_requests_report_all,
                );
                self.record_host_mode_write("keyboard report-all request", result)?;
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
        ) && let Err(error) = self
            .host
            .host_modes
            .reassert_mouse(&mut self.host.output_writer, self.reported_geometry.cell())
        {
            // Reassertion repeats a mode the host already accepted after a host event that
            // may have reset it; a failure here is logged and never ends the session.
            shepr_platform::structured_log!(WARN, event = host_terminal.mouse_capture, outcome = Error, %error, "failed to re-assert host mouse capture");
        }
        let shell = &mut self.shell;
        shell.handle_host_input(inputs, now)
    }
}
