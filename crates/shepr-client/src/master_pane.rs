//! Machine and launch identity from a Master report. A report is a
//! candidate for navigation. Each client must also check the live agent.
use shepr_api::schema::master::{Action, Event, Page};
use shepr_protocol::{
    PublicPaneId,
    command::{FollowEvidence, ObserverRequest},
};

#[derive(Clone)]
pub struct MasterPane {
    pub machine: String,
    pub pane_id: PublicPaneId,
    evidence: FollowEvidence,
}

impl MasterPane {
    /// Only the response to this view's Say can issue an order. Held is
    /// followed by the session choice and then the actual Owner.
    pub fn acknowledged(id: &str, revision: usize, text: &str, page: &Page) -> Option<usize> {
        if page.conversation.id != id || page.conversation.revision <= revision {
            return None;
        }
        match page.events.first()? {
            Event::Owner { text: sent } if sent == text => Some(revision),
            Event::Held { text: sent } if sent == text => revision.checked_add(2),
            _ => None,
        }
    }

    pub fn probe(&self, boot: &str, id: u64) -> Option<ObserverRequest> {
        if boot.is_empty() {
            return None;
        }
        Some(ObserverRequest {
            id,
            pane_id: self.pane_id,
            runtime: None,
            action: self.evidence.action(boot)?,
        })
    }

    /// A completed probe belongs to exactly one report on this endpoint.
    /// Receipt updates may slide the page while the answer is in flight.
    pub fn confirms(&self, machine: &str, boot: &str, request: &ObserverRequest) -> bool {
        self.machine.eq_ignore_ascii_case(machine)
            && self.probe(boot, request.id).as_ref() == Some(request)
    }

    pub fn boundary(event: &Event) -> bool {
        matches!(
            event,
            Event::Owner { .. } | Event::Held { .. } | Event::NewSession
        )
    }

    /// The first explicit open consumes the opportunity even if it failed.
    /// A manual visit can also use a Start without show.
    pub fn pair(action: &Action, event: &Event) -> Result<Option<Self>, &'static str> {
        if !matches!(
            action,
            Action::Show { .. } | Action::Start { show: true, .. }
        ) || !matches!(event, Event::Report { .. })
        {
            return Ok(None);
        }
        Self::report(action, event)
            .map(Some)
            .ok_or("Cannot verify the requested pane.")
    }

    /// Callers check the turn index if the Owner has slid off the page.
    /// Keep the absolute report index as well as its proof across a probe.
    pub fn candidate(
        order: usize,
        start: usize,
        events: &[Event],
    ) -> Result<Option<(usize, Self)>, &'static str> {
        let offset = if let Some(i) = order.checked_sub(start) {
            match events.get(i) {
                None => return Ok(None),
                Some(Event::Owner { .. }) => i + 1,
                _ => return Err("The order changed."),
            }
        } else {
            0
        };
        let rest = &events[offset..];
        if rest.iter().any(Self::boundary) {
            return Err("The turn ended.");
        }
        for (i, pair) in rest.windows(2).enumerate() {
            if let Event::Running { action } = &pair[0]
                && let Some(link) = Self::pair(action, &pair[1])?
            {
                return Ok(Some((start + offset + i + 1, link)));
            }
        }
        Ok(None)
    }

    pub fn report(action: &Action, event: &Event) -> Option<Self> {
        let Event::Report { output, started } = event else {
            return None;
        };
        if !output.is_object() || output.get("error").is_some() || output["outcome"] == "failed" {
            return None;
        }
        match action {
            Action::Start { machine, .. } => {
                let link = started.as_ref()?;
                if link.machine != *machine {
                    return None;
                }
                Some(Self {
                    machine: machine.clone(),
                    pane_id: link.pane_id,
                    evidence: FollowEvidence::start(&link.submission)?,
                })
            }
            Action::Show { machine, pane_id }
                if output["machine"] == *machine && output["pane_id"] == pane_id.to_string() =>
            {
                Some(Self {
                    machine: machine.clone(),
                    pane_id: *pane_id,
                    evidence: FollowEvidence::Existing {
                        boot: output["boot_id"].as_str().filter(|s| !s.is_empty())?.into(),
                        agent: serde_json::from_value(output["agent"].clone()).ok()?,
                        origin: serde_json::from_value(output["origin"].clone()).ok()?,
                    },
                })
            }
            _ => None,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use shepr_api::schema::master::{AgentLink, Conversation, State};

    #[test]
    fn only_a_matching_advanced_say_identifies_the_owner() {
        let mut page = Page {
            conversation: Conversation {
                id: "chat".into(),
                revision: 5,
                state: State::Idle,
            },
            events: vec![Event::Held {
                text: "show".into(),
            }],
            times: vec![None],
            draft: String::new(),
        };
        assert_eq!(MasterPane::acknowledged("chat", 4, "show", &page), Some(6));
        assert_eq!(MasterPane::acknowledged("chat", 5, "show", &page), None);
        assert_eq!(MasterPane::acknowledged("other", 4, "show", &page), None);
        assert_eq!(MasterPane::acknowledged("chat", 4, "another", &page), None);
        page.events[0] = Event::Owner {
            text: "show".into(),
        };
        assert_eq!(MasterPane::acknowledged("chat", 4, "show", &page), Some(4));
    }

    #[test]
    fn only_the_action_selects_the_proof() {
        let pane_id = "w2:p1".parse().expect("pane");
        let show = Action::Show {
            machine: "desk".into(),
            pane_id,
        };
        let start = Action::Start {
            machine: "desk".into(),
            show: true,
            profile: None,
            resolved: None,
            agent: Default::default(),
            project: "project".into(),
            text: "go".into(),
        };
        let report = |output, submission: &str| Event::Report {
            output,
            started: Some(AgentLink {
                machine: "desk".into(),
                pane_id,
                submission: submission.into(),
            }),
        };
        for output in [
            json!({"error":false}),
            json!({"error":null}),
            json!({"outcome":"failed"}),
            json!(null),
        ] {
            let failed = report(output, "launch");
            assert!(MasterPane::pair(&start, &failed).is_err());
            assert!(MasterPane::pair(&show, &failed).is_err());
        }
        assert!(MasterPane::pair(&start, &report(json!({}), "")).is_err());
        let valid = report(
            json!({"machine":"desk","pane_id":"w2:p1","agent":"claude","boot_id":"first"}),
            "launch",
        );
        let shown = MasterPane::report(&show, &valid).expect("shown");
        let proof = shown.probe("first", 1).expect("current boot");
        assert!(shown.confirms("DESK", "first", &proof));
        assert!(!shown.confirms("other", "first", &proof));
        assert!(shown.probe("second", 1).is_none());
        let started = MasterPane::report(&start, &valid).expect("start");
        let query = started.probe("second", 1).expect("launch");
        assert!(matches!(
            query.action,
            shepr_protocol::command::ObserverAction::Follow { origin: Some(id), agent: None }
                if id == "launch"
        ));
        let missing = report(
            json!({"machine":"desk","pane_id":"w2:p1","agent":"claude","submission":"launch"}),
            "launch",
        );
        assert!(MasterPane::pair(&show, &missing).is_err());
    }
}
