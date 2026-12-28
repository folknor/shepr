//! A live Say in this window owns one opportunity to follow a result.
//! Never arm from transcript text, a session choice, or an approval.
use super::{Chat, Desktop, Event, Master, State};
use gpui::Context;
use shepr_api::schema::master::Action;
use shepr_protocol::PublicPaneId;

#[derive(Clone)]
pub(super) struct Link {
    pub machine: String,
    pub pane_id: PublicPaneId,
    origin: Option<String>,
    existing: Option<(String, String)>,
}

impl Link {
    pub(super) fn report(action: &Action, event: &Event) -> Option<Self> {
        let Event::Report { output, started } = event else {
            return None;
        };
        if output.get("error").is_some() || output["outcome"] == "failed" {
            return None;
        }
        match action {
            Action::Start { machine, .. } => {
                let link = started.as_ref()?;
                (link.machine == *machine && !link.submission.is_empty()).then(|| Self {
                    machine: machine.clone(),
                    pane_id: link.pane_id,
                    origin: Some(link.submission.clone()),
                    existing: None,
                })
            }
            Action::Show { machine, pane_id }
                if output["machine"] == *machine && output["pane_id"] == pane_id.to_string() =>
            {
                Some(Self {
                    machine: machine.clone(),
                    pane_id: *pane_id,
                    origin: output["origin"].as_str().map(str::to_owned),
                    existing: Some((
                        output["boot_id"].as_str()?.into(),
                        output["agent"].as_str()?.into(),
                    )),
                })
            }
            _ => None,
        }
    }

    pub(super) fn matches(&self, boot: &str, row: &serde_json::Value) -> bool {
        !boot.is_empty()
            && row["boot_id"] == boot
            && row["machine"] == self.machine
            && row["pane_id"] == self.pane_id.to_string()
            && row["origin"].as_str() == self.origin.as_deref()
            && self
                .existing
                .as_ref()
                .is_none_or(|(original, agent)| original == boot && row["agent"] == *agent)
            && row["outcome"] != "failed"
            && row.get("error").is_none()
    }
}

#[derive(Clone, Copy)]
pub(super) enum Follow {
    Sending,
    Order(usize),
    Opening,
}

impl Chat {
    pub(super) fn interrupt_jump(&mut self) {
        if self.follow.take().is_some() {
            self.navigation += 1;
        }
    }

    fn requested(&mut self) -> Option<Link> {
        let Some(Follow::Order(index)) = self.follow else {
            return None;
        };
        if !self.latest() {
            self.follow = None;
            return None;
        }
        if self.end <= index {
            return None;
        }
        // The turn index covers even an order pushed out of the recent
        // page by a large listing. Never follow an earlier turn on the page.
        if self.nav.turns.last() != Some(&index) {
            self.follow = None;
            return None;
        }
        let start = self.end - self.events.len();
        let rest = &self.events[(index + 1).saturating_sub(start)..];
        for pair in rest.windows(2) {
            if let [
                Event::Running {
                    action: action @ (Action::Show { .. } | Action::Start { show: true, .. }),
                },
                report @ Event::Report { .. },
            ] = pair
            {
                self.follow = None;
                if !self.nav.following() {
                    return None;
                }
                let link = Link::report(action, report);
                if link.is_none() {
                    self.warning = "I couldn't find that agent's pane. It may have closed or the machine may be offline.".into();
                }
                return link;
            }
        }
        if self.state() == State::Idle {
            self.follow = None;
        }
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
        self.settings.open
            || self.menus.open()
            || self.popup_open()
            || self.usage_detail.is_some()
            || self.display.dialog.is_some()
            || self.display.question.is_some()
            || self.voice.busy_for_jump()
            || !self.marked.is_empty()
    }

    pub(super) fn follow_order(&mut self, cx: &mut Context<'_, Self>) {
        if self.master.chat.follow.is_none() {
            return;
        }
        if !self.master.chat.draft.is_empty() && self.master.chat.state() != State::Blocked {
            self.master.interrupt_jump();
            return;
        }
        if let Some(link) = self.master.chat.requested() {
            if self.jump_obstructed() {
                return;
            }
            self.visit(link, true, cx);
        }
    }

    pub(super) fn visit(&mut self, link: Link, automatic: bool, cx: &mut Context<'_, Self>) {
        let navigation = self.master.navigate();
        cx.notify();
        let Some(target) = self
            .display
            .nav
            .machines
            .iter()
            .find(|m| m.label == link.machine)
            .and_then(|m| m.target.clone())
        else {
            self.master.chat.warning = format!("I can't reach {}.", link.machine);
            return;
        };
        if automatic {
            self.master.chat.follow = Some(Follow::Opening);
        }
        let boot = target.boot_id().to_owned();
        let machine = link.machine.clone();
        let pane = link.pane_id;
        cx.spawn(async move |this, cx| {
            let valid = cx.background_executor()
                .spawn(async move { live_link(&link, &boot) }).await;
            let _result = this.update(cx, |this, cx| {
                if this.master.chat.navigation != navigation {
                    return;
                }
                if automatic && this.jump_obstructed() {
                    this.master.interrupt_jump();
                    return;
                }
                let current = this.display.nav.machines.iter()
                    .find(|m| m.label == machine)
                    .and_then(|m| m.target.as_ref());
                if valid && current == Some(&target) {
                    // While drive read runs, a spoken order leaves the
                    // original pane painted and accepting input.
                    if !this.master.open {
                        this.show_master(true, cx);
                        this.master.chat.follow = Some(Follow::Opening);
                    }
                    this.open_chat_pane(this.master.chat.navigation, target, pane, cx);
                    return;
                }
                this.master.interrupt_jump();
                this.master.chat.warning = format!(
                    "I couldn't reach the original agent on {machine}. The pane or connection may have changed."
                );
                cx.notify();
            });
        }).detach();
    }
}

fn live_link(link: &Link, boot: &str) -> bool {
    let Ok(executable) = shepr_platform::launch_executable() else {
        return false;
    };
    let Some(parent) = executable.parent() else {
        return false;
    };
    let Ok(output) = shepr_platform::child_command(parent.join("shepr"), parent)
        .args([
            "drive",
            "read",
            "--",
            &link.machine,
            &link.pane_id.to_string(),
        ])
        .output()
    else {
        return false;
    };
    output.status.success()
        && serde_json::from_slice(&output.stdout).is_ok_and(|row| link.matches(boot, &row))
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn replaced_or_removed_agents_are_historical() {
        let link = Link {
            machine: "desk".into(),
            pane_id: "w2:p1".parse().expect("pane"),
            origin: Some("original".into()),
            existing: None,
        };
        for (origin, valid) in [
            (Some("original"), true),
            (Some("other"), false),
            (None, false),
        ] {
            let row = serde_json::json!({"machine":"desk","pane_id":"w2:p1","origin":origin,"boot_id":"first"});
            assert_eq!(link.matches("first", &row), valid);
            assert!(!link.matches("second", &row));
        }
        assert!(!link.matches("first", &serde_json::json!({"error":"no pane"})));
    }

    use super::super::{Conversation, Page, Poll, tests::master};
    use serde_json::json;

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
        let (tx, _rx) = tokio::sync::mpsc::unbounded_channel();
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
        let link = sender.chat.requested().expect("live link");
        let row = json!({"machine":"bygg","boot_id":"remote","pane_id":"w3:p1","agent":"claude"});
        assert!(link.matches("remote", &row));
        assert!(!link.matches("local", &row));
        for field in ["agent", "machine", "pane_id", "origin", "boot_id"] {
            let mut stale = row.clone();
            stale[field] = json!("different");
            assert!(!link.matches("remote", &stale));
        }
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
        m.chat.follow = Some(Follow::Opening);
        m.paste("new draft");
        assert!(!m.current_navigation(navigation));
    }

    #[test]
    fn spoken_decision_preserves_the_held_order() {
        let mut m = issued();
        let (tx, _rx) = tokio::sync::mpsc::unbounded_channel();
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
    fn pane_input_cancels_even_during_verification_and_frame_wait() {
        for open in [false, true] {
            let mut m = issued();
            m.open = open;
            m.owner_input();
            assert!(m.chat.follow.is_none());
            let nav = m.navigate();
            m.chat.follow = Some(Follow::Opening);
            m.owner_input();
            assert_ne!(m.chat.navigation, nav);
        }
    }
}
