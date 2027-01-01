//! A live Say in this window owns one opportunity to follow a result.
//! Never arm from transcript text, a session choice, or an approval.
use super::{Chat, Desktop, Master, State};
use gpui::Context;
pub(super) use shepr_client::MasterPane as Link;

#[derive(Clone, Copy)]
pub(super) enum Follow {
    Sending,
    Order(usize),
    Opening(usize, usize),
}

impl Chat {
    pub(super) fn interrupt_jump(&mut self) {
        if self.follow.take().is_some() {
            self.probe = None;
            self.navigation += 1;
        }
    }

    fn candidate(&self, order: usize) -> Result<Option<(usize, Link)>, &'static str> {
        if !self.latest() || self.nav.turns.last() != Some(&order) {
            return Err("The order is no longer current.");
        }
        Link::candidate(order, self.end - self.events.len(), &self.events)
    }

    pub(super) fn recheck_jump(&mut self) {
        if let Some(Follow::Opening(order, report)) = self.follow
            && !matches!(self.candidate(order), Ok(Some((index, _))) if index == report)
        {
            self.interrupt_jump();
        }
    }

    fn requested(&mut self) -> Option<(usize, usize, Link)> {
        let Some(Follow::Order(order)) = self.follow else {
            return None;
        };
        if self.latest() && self.end <= order {
            return None;
        }
        match self.candidate(order) {
            Ok(None) if self.state() != State::Idle => return None,
            Ok(Some((report, link))) if self.nav.following() => {
                self.follow = None;
                return Some((order, report, link));
            }
            Err(reason) => self.warning = reason.into(),
            _ => {}
        }
        self.follow = None;
        None
    }
}

impl Master {
    pub(crate) fn interrupt_jump(&mut self) {
        self.chat.interrupt_jump();
    }

    // Allow the current decision (including typing yes and Enter) or
    // session choice. Once submitted even those controls cannot keep a
    // check or a pending frame alive across further input.
    pub(crate) fn owner_input(&mut self) {
        if self.open
            && matches!(self.chat.follow, Some(Follow::Order(_)))
            && !self.chat.pending
            && (self.chat.state() == State::Blocked || self.runtime.held.is_some())
        {
            return;
        }
        self.interrupt_jump();
    }

    pub(crate) fn speaking(&mut self) {
        if !self.open || self.chat.painted_approval.get() != Some(self.chat.end) {
            self.interrupt_jump();
        }
    }
}

impl Desktop {
    pub(crate) fn check_jump_connection(&mut self, next: &crate::session::Display) {
        // Either prompt replaces chat entirely, skipping its paint reset.
        if (next.dialog.is_some() && self.display.dialog.is_none())
            || (next.question.is_some() && self.display.question.is_none())
        {
            self.master.chat.invalidate_choices();
        }
        if self.master.chat.follow.is_none() {
            return;
        }
        let old = &self.display;
        if next.dialog.is_some()
            || next.question.is_some()
            || next.detached
            || (!self.master.open && old.destination() != next.destination())
            || !old
                .nav
                .machines
                .iter()
                .map(|m| (&m.label, &m.target))
                .eq(next.nav.machines.iter().map(|m| (&m.label, &m.target)))
        {
            self.master.interrupt_jump();
        }
    }

    fn jump_obstructed(&self) -> bool {
        self.jump_interrupted() || self.voice.busy_for_jump()
    }

    pub(super) fn follow_order(&mut self, cx: &mut Context<'_, Self>) {
        if self.master.chat.follow.is_none() {
            return;
        }
        if !self.master.chat.draft.is_empty() && self.master.chat.state() != State::Blocked {
            self.master.interrupt_jump();
            return;
        }
        if let Some((order, report, link)) = self.master.chat.requested() {
            if self.jump_obstructed() {
                return;
            }
            self.visit(link, Some((order, report)), cx);
        }
    }

    pub(super) fn visit(
        &mut self,
        link: Link,
        automatic: Option<(usize, usize)>,
        cx: &mut Context<'_, Self>,
    ) {
        let navigation = self.master.navigate();
        cx.notify();
        let Some(target) = self
            .display
            .nav
            .machines
            .iter()
            .find(|m| m.label.eq_ignore_ascii_case(&link.machine))
            .and_then(|m| m.target.clone())
        else {
            self.master.chat.warning = format!("I can't reach {}.", link.machine);
            return;
        };
        let Some(proof) = link.probe(target.boot_id(), 0) else {
            self.master.chat.warning = "The original agent is no longer available.".into();
            return;
        };
        self.master.chat.follow = automatic.map(|(order, report)| Follow::Opening(order, report));
        let deadline = std::time::Instant::now() + crate::limits::OPEN_PANE_TIMEOUT;
        let (tx, rx) = tokio::sync::oneshot::channel();
        let machine = link.machine.clone();
        let pane = link.pane_id;
        let _sent = self
            .actions
            .send(crate::Action::Verify(target.clone(), link, tx));
        self.master.chat.probe = Some(cx.spawn(async move |this, cx| {
            let remaining = deadline.saturating_duration_since(std::time::Instant::now());
            let valid = tokio::select! {
                answer = rx => matches!(answer, Ok(crate::session::Verification::Live)),
                () = cx.background_executor().timer(remaining) => false,
            };
            let _result = this.update(cx, |this, cx| {
                if this.master.chat.navigation != navigation {
                    return;
                }
                if let Some((order, report)) = automatic
                    && (this.jump_obstructed()
                        || !matches!(this.master.chat.candidate(order), Ok(Some((index, current)))
                            if index == report && current.confirms(&machine, target.boot_id(), &proof)))
                {
                    this.master.interrupt_jump();
                    return;
                }
                let current = this.display.nav.machines.iter()
                    .find(|m| m.label.eq_ignore_ascii_case(&machine))
                    .and_then(|m| m.target.as_ref());
                if valid && current == Some(&target) && std::time::Instant::now() < deadline {
                    // A spoken order leaves the original pane accepting input
                    // until its probe succeeds.
                    if !this.master.open {
                        this.show_master(true, cx);
                        this.master.chat.follow = automatic.map(|(o, r)| Follow::Opening(o, r));
                    }
                    this.open_chat_pane(this.master.chat.navigation, target, pane, deadline, cx);
                    return;
                }
                this.master.interrupt_jump();
                this.master.chat.warning = format!(
                    "I couldn't reach the original agent on {machine}. The pane or connection may have changed."
                );
                cx.notify();
            });
        }));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    use super::super::{Conversation, Page, Poll, tests::master};
    use serde_json::json;
    use shepr_api::schema::master::{Action, Event};

    fn page(events: Vec<Event>) -> Poll {
        let end = events.len();
        let summary = Conversation {
            id: "chat".into(),
            revision: end,
            state: events.last().expect("event").state(),
        };
        Poll {
            turns: events
                .iter()
                .enumerate()
                .filter_map(|(i, e)| matches!(e, Event::Owner { .. }).then_some(i))
                .collect(),
            summary: Some(summary.clone()),
            page: Some((
                end,
                Page {
                    conversation: summary,
                    events,
                    times: vec![None; end],
                    draft: String::new(),
                },
            )),
            ..Default::default()
        }
    }
    fn existing() -> Vec<Event> {
        vec![
            Event::Owner {
                text: "Take me there".into(),
            },
            Event::Running {
                action: Action::Show {
                    machine: "bygg".into(),
                    pane_id: "w3:p1".parse().expect("pane"),
                },
            },
            Event::Report {
                started: None,
                output: json!({"machine":"bygg","boot_id":"remote","pane_id":"w3:p1","agent":"claude","origin":null,"outcome":"unknown"}),
            },
        ]
    }

    fn issued() -> Master {
        let mut m = master();
        let (tx, _rx) = tokio::sync::mpsc::channel(4);
        m.tx = tx;
        m.commit("Take me there");
        m.send();
        assert!(matches!(m.chat.follow, Some(Follow::Sending)));
        m
    }

    #[test]
    fn only_the_successful_sender_follows_once_even_with_identical_orders() {
        let mut sender = issued();
        let mut other = issued();
        let mut read = page(existing());
        read.sent = true;
        read.order = Some(0);
        sender.update(Some("chat"), read);
        other.update(Some("chat"), page(existing()));
        let mut observer = master();
        observer.update(None, page(existing()));
        for mut window in [other, observer] {
            assert!(window.chat.requested().is_none());
        }
        let (_, _, link) = sender.chat.requested().expect("live link");
        assert!(link.probe("remote", 1).is_some());
        assert!(link.probe("local", 1).is_none());
        assert!(sender.chat.requested().is_none());
    }

    #[test]
    fn a_report_between_status_and_recent_waits_for_a_consistent_page() {
        for interrupted in [false, true] {
            let mut sender = issued();
            let mut events = existing();
            let report = events.pop().expect("report");
            let mut read = page(events.clone());
            read.sent = true;
            read.order = Some(0);
            read.page.as_mut().expect("page").1.conversation.revision += 1;
            assert!(sender.update(Some("chat"), read).read_again);
            assert!(sender.chat.submitted.is_none());
            assert!(sender.chat.nav.turns.is_empty());
            if interrupted {
                sender.owner_input();
            }
            events.push(report);
            assert!(!sender.update(None, page(events)).read_again);
            assert_eq!(sender.chat.requested().is_some(), !interrupted);
            assert!(sender.chat.requested().is_none());
        }
    }

    #[test]
    fn typing_speech_reload_and_later_orders_cannot_steal_focus() {
        for stop in 0..6 {
            let mut m = issued();
            let mut events = existing();
            match stop {
                0 => {
                    m.commit("x");
                    m.chat.edit("backspace", false, false);
                }
                1 => m.speaking(),
                2 => m.refresh(),
                3 => m.interrupt_jump(),
                4 => events.insert(
                    0,
                    Event::Owner {
                        text: "earlier".into(),
                    },
                ),
                _ => {
                    m.update(
                        None,
                        Poll {
                            error: "offline".into(),
                            ..Poll::default()
                        },
                    );
                }
            }
            let mut read = page(events);
            read.sent = true;
            read.order = Some(0);
            m.update(Some("chat"), read);
            assert!(m.chat.requested().is_none());
        }
        let mut m = master();
        let navigation = m.navigate();
        m.chat.follow = Some(Follow::Opening(0, 2));
        m.paste("new draft");
        assert!(!m.current_navigation(navigation));
    }

    #[test]
    fn spoken_decision_preserves_the_held_order() {
        let mut m = issued();
        let (tx, _rx) = tokio::sync::mpsc::channel(4);
        m.tx = tx;
        let mut turn = existing();
        let mut events = vec![
            Event::Held {
                text: "Take me there".into(),
            },
            Event::Continued,
            turn.remove(0),
        ];
        let Event::Running { action } = turn[0].clone() else {
            panic!("action")
        };
        events.push(Event::Approval { action });
        let mut read = page(events.clone());
        read.sent = true;
        read.order = Some(2);
        m.update(Some("chat"), read);
        m.chat.painted_approval.set(Some(4));
        m.speaking();
        assert!(m.speech("chat", Some(4), "ja"));
        events.extend(turn);
        let mut read = page(events);
        read.sent = true;
        m.update(Some("chat"), read);
        assert!(m.chat.requested().is_some());
    }

    #[test]
    fn returning_to_the_latest_page_cannot_revive_a_jump() {
        for behind in [true, false] {
            let mut m = issued();
            let mut read = page(existing());
            read.sent = true;
            read.order = Some(0);
            m.update(Some("chat"), read);
            let end = m.chat.end;
            if behind {
                m.chat.end = 0;
            } else {
                m.chat.nav.resize(100);
                m.chat.nav.jump(1);
            }
            assert!(m.chat.requested().is_none());
            m.chat.end = end;
            m.chat.nav.latest();
            assert!(m.chat.requested().is_none());
        }
    }

    #[test]
    fn a_session_boundary_retires_an_opening_even_without_a_new_owner() {
        for boundary in [
            Event::NewSession,
            Event::Held {
                text: "later".into(),
            },
        ] {
            let mut m = issued();
            let mut read = page(existing());
            read.sent = true;
            read.order = Some(0);
            m.update(Some("chat"), read);
            let (order, report, _) = m.chat.requested().expect("candidate");
            let navigation = m.navigate();
            m.chat.follow = Some(Follow::Opening(order, report));
            let mut events = existing();
            events.push(boundary);
            m.update(None, page(events));
            assert!(m.chat.follow.is_none());
            assert_ne!(m.chat.navigation, navigation);
        }
    }

    #[test]
    fn a_page_behind_the_summary_leaves_an_opening_to_the_next_one() {
        let mut m = issued();
        let mut read = page(existing());
        read.sent = true;
        read.order = Some(0);
        m.update(Some("chat"), read);
        let (order, report, _) = m.chat.requested().expect("candidate");
        m.chat.follow = Some(Follow::Opening(order, report));
        let mut events = existing();
        events.push(Event::Answer {
            text: "Done".into(),
        });
        let mut behind = page(events.clone());
        behind.page.as_mut().expect("page").1.conversation.revision += 1;
        assert!(m.update(None, behind).read_again);
        assert!(m.chat.follow.is_some());
        m.update(None, page(events));
        assert!(m.chat.follow.is_some());
    }

    #[test]
    fn pane_input_cancels_even_during_verification_and_frame_wait() {
        for open in [false, true] {
            let mut m = issued();
            m.open = open;
            m.owner_input();
            assert!(m.chat.follow.is_none());
            let nav = m.navigate();
            m.chat.follow = Some(Follow::Opening(0, 2));
            m.owner_input();
            assert_ne!(m.chat.navigation, nav);
        }
    }
}
