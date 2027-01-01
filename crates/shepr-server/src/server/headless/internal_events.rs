use super::*;

impl HeadlessServer {
    /// The only dispatch for fresh events. Clipboard and death cannot reach
    /// the app update reducer, and only a prepared death can wait for replay.
    pub(super) fn handle_internal_event_with_forwarding(&mut self, ev: AppEvent) -> bool {
        match self.app.admit_event(ev) {
            None => false,
            Some(app::Admitted::Update(update)) => self.app.handle_admitted_event(update),
            Some(app::Admitted::Death(death)) => self.handle_admitted_pane_death(death),
            Some(app::Admitted::Clipboard { pane_id, content }) => {
                // A hidden pane has no viewers. Deliver its write to the
                // foreground client so a background copy is still usable.
                let message = ServerMessage::Clipboard { data: content };
                let viewers = self.pane_viewers(pane_id);
                if viewers.is_empty() {
                    self.send_to_foreground_client(&message);
                } else {
                    for client_id in viewers {
                        self.send_to_client(client_id, &message);
                    }
                }
                false
            }
        }
    }

    fn handle_admitted_pane_death(&mut self, death: app::PaneDeath) -> bool {
        // After a termination signal, the panes are most likely dying from the
        // same teardown. Removing them would save a session with panes missing.
        // The checkpoint taken before a signal-killed pane is removed does not
        // help with shells that catch the signal and exit with a status code.
        // Leave the layout as it is for the final save; the process is about
        // to exit anyway.
        if self.lifecycle.signal_quit_requested() {
            return false;
        }
        // Publishing the process exit can change what the sidebar shows
        // (the agent goes idle) even when the pane itself stays, held for
        // its checkpoint or not removed at all.
        let app::PaneExitPrepared {
            prepared,
            projection_changed,
        } = self.app.prepare_pane_exit(death);
        match prepared.into_ready() {
            Ok(ready) => self.finish_pane_exit(&ready) || projection_changed,
            Err(held) => {
                self.pending_checkpointed_pane_exits.push_back(held);
                projection_changed
            }
        }
    }

    pub(super) fn replay_pane_exit(&mut self, held: app::HeldPaneExit) -> bool {
        if self.lifecycle.signal_quit_requested() {
            return false;
        }
        // The host shutdown check after selecting this exit can thaw saves.
        if !self
            .app
            .pane_exit_checkpoint_generation_settled(held.generation())
        {
            self.pending_checkpointed_pane_exits.push_back(held);
            return false;
        }
        self.finish_pane_exit(&held.into_prepared())
    }

    fn finish_pane_exit(&mut self, prepared: &app::PreparedPaneExit) -> bool {
        if !self.app.handle_prepared_pane_exit(prepared) {
            return false;
        }
        self.immediate_pty_sources_dirty = true;
        self.host_input_modes_dirty = true;
        self.reconcile_client_shell_locations();
        self.sync_pane_focus();
        self.reapply_controlled_shell_workspace_geometry();

        true
    }

    /// Drains internal events, forwarding clipboard writes to connected
    /// clients instead of processing them locally.
    ///
    /// The server has no host terminal, so we forward `ClipboardWrite` as
    /// `ServerMessage::Clipboard` to the clients viewing the writing pane.
    pub(super) fn drain_internal_events_with_forwarding(&mut self) -> bool {
        self.drain_internal_events_with_forwarding_up_to(crate::limits::APP_EVENT_DRAIN_LIMIT)
    }

    pub(super) fn drain_all_internal_events_with_forwarding(&mut self) -> bool {
        // Drain the events already queued on entry: before an API request
        // reads pane state, and before shutdown so the final save carries
        // them. Producers may keep adding events while we process them, but
        // those belong to the next loop turn (or, at shutdown, to no save), so
        // they cannot starve the caller.
        let queued_on_entry = self.outputs.queued_events();
        self.drain_internal_events_with_forwarding_up_to(queued_on_entry)
    }

    pub(super) fn drain_internal_events_with_forwarding_up_to(&mut self, limit: usize) -> bool {
        // Check once per batch before applying any event in it. The monitor
        // wakes the loop when this flag changes, so a later batch observes it.
        self.lifecycle.sync_host_shutdown_freeze(&mut self.app);
        let mut changed = false;
        for _ in 0..limit {
            let Some(ev) = self.outputs.try_next_event() else {
                break;
            };
            changed |= self.handle_internal_event_with_forwarding(ev);
        }
        changed
    }
}
