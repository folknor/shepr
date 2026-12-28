//! Only a successful Say in this terminal can arm a single pane jump.
//! The terminal never opens a pane from a poll, approval or session choice alone.
use super::*;
use crate::{
    MasterPane,
    shell::{ClientShellInput, Location},
};
use shepr_api::schema::master::Action;
use shepr_protocol::command::{Observation, ObserverRequest};

pub(super) struct Follow {
    pub(super) id: String,
    pub(super) order: usize,
    targets: Vec<WindowTarget>,
    probe: Option<Probe>,
}

struct Probe {
    id: u64,
    location: Location,
    deadline: Instant,
    verified: Option<bool>,
}

impl Follow {
    pub(super) fn new(id: String, order: usize, targets: Vec<WindowTarget>) -> Self {
        Self {
            id,
            order,
            targets,
            probe: None,
        }
    }

    pub(super) fn deadline(&self) -> Option<Instant> {
        self.probe.as_ref().map(|p| p.deadline)
    }

    pub(super) fn held(&mut self) {
        // Held, choice, Owner. Only the sender owns the last event.
        self.order += 2;
    }

    fn candidate(&self, chat: &Chat) -> Option<Result<MasterPane, ()>> {
        let rest = if let Some(start) = self.order.checked_sub(chat.log.start) {
            let (Event::Owner { .. }, rest) = chat.log.events.get(start..)?.split_first()? else {
                return None;
            };
            rest
        } else {
            // recent() checked this page against the server's turn index.
            &chat.log.events[..]
        };
        if rest.iter().any(|event| {
            matches!(
                event,
                Event::Owner { .. } | Event::Held { .. } | Event::NewSession
            )
        }) {
            return None;
        }
        rest.windows(2).find_map(|pair| match pair {
            [
                Event::Running {
                    action: action @ (Action::Show { .. } | Action::Start { show: true, .. }),
                },
                report @ Event::Report { .. },
            ] => Some(MasterPane::report(action, report).ok_or(())),
            _ => None,
        })
    }
}

impl ClientShellState {
    pub(crate) fn follow_master(
        &mut self,
        now: Instant,
        send: impl FnOnce(&WindowTarget, ObserverRequest) -> bool,
    ) -> Option<ClientShellInput> {
        // WindowSession consumes its own observed replies.
        let chat = self.chat.as_mut()?;
        let replies = std::mem::take(&mut self.observed);
        let mut follow = chat.follow.take()?;
        if !chat.open
            || !chat.draft.is_empty()
            || !chat.newer.is_empty()
            || chat.summary.as_ref()?.id != follow.id
            || !self
                .window_endpoints()
                .filter_map(|e| e.target)
                .eq(follow.targets.iter().cloned())
        {
            return None;
        }
        let chat = self.chat.as_mut()?;
        let mut outcome = ClientShellInput {
            repaint: true,
            ..Default::default()
        };
        if let Some(mut probe) = follow.probe.take() {
            // An independent receipt can advance the transcript while the
            // live agent check is in flight. Wait for a consistent page.
            if let Some(r) = replies.iter().find(|r| r.id == probe.id) {
                probe.verified = Some(matches!(r.result, Ok(Observation::Text { .. })));
            }
            if now < probe.deadline && probe.verified != Some(false) {
                if probe.verified.is_none() || !chat.ready {
                    follow.probe = Some(probe);
                    chat.follow = Some(follow);
                    return None;
                }
                if matches!(follow.candidate(chat), Some(Ok(_))) {
                    chat.leave();
                    self.focus_or_activate(probe.location, &mut outcome);
                    return Some(outcome);
                }
            }
        } else if !chat.ready || chat.log.end <= follow.order {
            chat.follow = Some(follow);
            return None;
        } else if let Some(candidate) = follow.candidate(chat) {
            chat.serial += 1;
            if let Ok(link) = candidate
                && let Some(target) = follow.targets.iter().find(|t| {
                    t.endpoint
                        .display_label(&self.config.local_label)
                        .eq_ignore_ascii_case(&link.machine)
                })
                && let Some(query) = link.probe(target.boot_id(), chat.serial)
                && send(target, query)
            {
                follow.probe = Some(Probe {
                    id: chat.serial,
                    location: Location::pane(target.endpoint.clone(), link.pane_id),
                    deadline: now + MASTER_REPLY,
                    verified: None,
                });
                chat.follow = Some(follow);
                return None;
            }
        } else {
            if chat.summary.as_ref()?.state != State::Idle {
                chat.follow = Some(follow);
            }
            return None;
        }
        chat.warning = "Could not verify the requested agent pane.".into();
        Some(outcome)
    }
}
