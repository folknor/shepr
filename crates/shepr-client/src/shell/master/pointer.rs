//! The sidebar beside an open Master. It takes completed clicks only: the Master button
//! closes the chat, and a machine, workspace or agent closes it and goes there. Resizing,
//! scrolling, sorting, reordering and menus wait until the chat is closed, so nothing can
//! cover a proposal under review or take keys meant for the draft.
use super::*;
use crate::limits::MOUSE_WHEEL_SCROLL_LINES;
use crate::shell::{
    ClientShellInput,
    input::hit_test::contains,
    navigation::location::{Location, LocationTarget, PinnedLocation},
};
use crossterm::event::{MouseButton, MouseEvent, MouseEventKind};

pub(in crate::shell) type Connection = (
    crate::endpoint::ClientEndpointId,
    shepr_protocol::BootId,
    shepr_protocol::ConnectionGeneration,
);

/// What a press landed on. A location is pinned to its connection, so a row replaced or
/// reconnected before the release is another target.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(in crate::shell) enum Press {
    Close,
    Go(PinnedLocation),
}

impl ClientShellState {
    /// Whether an event belongs to a gesture Master started. A new press never does: it
    /// means the earlier release was lost.
    pub(in crate::shell) fn master_owns_gesture(&mut self, kind: MouseEventKind) -> bool {
        if matches!(kind, MouseEventKind::Down(_)) {
            self.pointer.master_gesture = false;
        }
        self.pointer.master_gesture
            && matches!(
                kind,
                MouseEventKind::Drag(MouseButton::Left) | MouseEventKind::Up(MouseButton::Left)
            )
    }

    pub(in crate::shell) fn master_mouse(
        &mut self,
        mouse: MouseEvent,
        outcome: &mut ClientShellInput,
    ) {
        let point = (mouse.column, mouse.row);
        match mouse.kind {
            MouseEventKind::Down(MouseButton::Left) => {
                self.pointer.master_gesture = true;
                self.pointer.master_press = self.master_target_at(point);
            }
            MouseEventKind::Drag(MouseButton::Left) => {
                if self.pointer.master_press != self.master_target_at(point) {
                    self.pointer.master_press = None;
                }
            }
            MouseEventKind::Up(MouseButton::Left) => {
                self.pointer.master_gesture = false;
                if let Some(press) = self.pointer.master_press.take()
                    && self.master_open()
                    && self.master_target_at(point).as_ref() == Some(&press)
                {
                    self.finish_master_press(press, outcome);
                }
            }
            MouseEventKind::ScrollUp | MouseEventKind::ScrollDown => {
                if contains(self.presentation.shown().sidebar_area(), point) {
                    return;
                }
                if let Some(chat) = self.chat.as_mut() {
                    chat.scroll(
                        mouse.kind == MouseEventKind::ScrollUp,
                        usize::from(MOUSE_WHEEL_SCROLL_LINES),
                    );
                    outcome.repaint = true;
                }
            }
            _ => {}
        }
    }

    fn finish_master_press(&mut self, press: Press, outcome: &mut ClientShellInput) {
        if let Some(chat) = self.chat.as_mut() {
            chat.leave();
        }
        outcome.repaint = true;
        let Press::Go(pinned) = press else {
            return;
        };
        let location = pinned.location;
        if location.target == LocationTarget::Machine {
            self.activate_endpoint(location.endpoint, outcome);
        } else {
            self.focus_or_activate(location, outcome);
        }
    }

    /// The target drawn at `point`, while it can still be reached.
    fn master_target_at(&self, point: (u16, u16)) -> Option<Press> {
        let view = self.presentation.shown();
        if contains(view.master_button(), point) {
            return Some(Press::Close);
        }
        let machine = view
            .machines()
            .find(|hit| contains(hit.rect, point) && !contains(hit.status_badge, point))
            .map(|hit| &hit.location);
        let workspace = view
            .workspaces()
            .find(|hit| contains(hit.rect, point))
            .map(|hit| &hit.location);
        let agent = view
            .agents()
            .find(|hit| contains(hit.rect, point))
            .map(|hit| &hit.location);
        let location = machine.or(workspace).or(agent)?;
        self.pin_reachable(location).map(Press::Go)
    }

    fn pin_reachable(&self, location: &Location) -> Option<PinnedLocation> {
        // The connection the drawn row came from, which may no longer be the live one.
        let (_, boot, generation) = self
            .presentation
            .shown()
            .connections()
            .iter()
            .find(|(id, ..)| *id == location.endpoint)?;
        let pinned = PinnedLocation::new(location.clone(), boot.clone(), *generation);
        let reachable = if location.target == LocationTarget::Machine {
            self.target_snapshot(&location.endpoint, boot, *generation)
                .is_some()
                && self.machine_entry_action(&location.endpoint).is_none()
        } else {
            self.navigation_target_valid(&pinned)
        };
        reachable.then_some(pinned)
    }

    /// The connections a frame drawn now shows rows of.
    pub(in crate::shell) fn drawn_connections(&self) -> Vec<Connection> {
        self.endpoints
            .iter()
            .filter_map(|e| {
                Some((
                    e.endpoint_id.clone(),
                    e.snapshot()?.boot_id.clone(),
                    e.snapshot_generation()?,
                ))
            })
            .collect()
    }
}
