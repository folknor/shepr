//! Machine and launch identity from a Master report. A report is a
//! candidate for navigation. Each client must also check the live agent.
use shepr_api::schema::master::{Action, Event};
use shepr_protocol::{
    PublicPaneId,
    command::{FollowEvidence, ObserverAction, ObserverRequest},
};

#[derive(Clone)]
pub struct MasterPane {
    pub machine: String,
    pub pane_id: PublicPaneId,
    evidence: FollowEvidence,
}

impl MasterPane {
    pub(crate) fn probe(&self, boot: &str, id: u64) -> Option<ObserverRequest> {
        Some(ObserverRequest {
            id,
            pane_id: self.pane_id,
            runtime: None,
            action: self.evidence.action(boot)?,
        })
    }

    pub fn report(action: &Action, event: &Event) -> Option<Self> {
        let Event::Report { output, started } = event else {
            return None;
        };
        if output.get("error").is_some() || output["outcome"] == "failed" {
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
                        boot: output["boot_id"].as_str()?.into(),
                        agent: serde_json::from_value(output["agent"].clone()).ok()?,
                        origin: serde_json::from_value(output["origin"].clone()).ok()?,
                    },
                })
            }
            _ => None,
        }
    }

    pub fn matches(&self, boot: &str, row: &serde_json::Value) -> bool {
        let Some(ObserverAction::Follow { origin, agent }) = self.evidence.action(boot) else {
            return false;
        };
        !boot.is_empty()
            && row["boot_id"] == boot
            && row["machine"] == self.machine
            && row["pane_id"] == self.pane_id.to_string()
            && row["origin"].as_str() == origin.as_deref()
            && agent.is_none_or(|agent| row["agent"] == agent.label())
            && row["outcome"] != "failed"
            && row.get("error").is_none()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn replaced_or_removed_agents_are_historical() {
        let link = MasterPane {
            machine: "desk".into(),
            pane_id: "w2:p1".parse().expect("pane"),
            evidence: FollowEvidence::start("original").expect("submission"),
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
}
