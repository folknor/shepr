//! Machine and launch identity from a Master report. A report is a
//! candidate for navigation. Each client must also check the live agent.
use shepr_api::schema::master::{Action, Event};
use shepr_protocol::PublicPaneId;

#[derive(Clone)]
pub struct MasterPane {
    pub machine: String,
    pub pane_id: PublicPaneId,
    origin: Option<String>,
    existing: Option<(String, String)>,
}

impl MasterPane {
    pub(crate) fn probe(
        &self,
        boot: &str,
        id: u64,
    ) -> Option<shepr_protocol::command::ObserverRequest> {
        use shepr_protocol::command::{ObserverAction, ObserverRequest};
        let agent = match &self.existing {
            Some((original, name)) if original == boot => {
                Some(serde_json::from_value(serde_json::Value::String(name.clone())).ok()?)
            }
            Some(_) => return None,
            None => None,
        };
        Some(ObserverRequest {
            id,
            pane_id: self.pane_id,
            runtime: None,
            action: ObserverAction::Follow {
                origin: self.origin.clone(),
                agent,
            },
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

    pub fn matches(&self, boot: &str, row: &serde_json::Value) -> bool {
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

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn replaced_or_removed_agents_are_historical() {
        let link = MasterPane {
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
}
