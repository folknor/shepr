use super::{Command, Master, State};
use shepr_api::schema::master::ProcessReport;

impl Master {
    pub(crate) fn new_session(&mut self) {
        if !self
            .chat
            .summary
            .as_ref()
            .map(|c| c.revision)
            .is_some_and(|revision| self.choose_session(revision, true))
        {
            self.chat.warning = "Finish the current turn before starting a new session.".into();
        }
    }
    pub(crate) fn choose_session(&mut self, revision: usize, new: bool) -> bool {
        let t = &mut self.chat;
        if t.state() != State::Idle
            || t.submitted.is_some()
            || !self.error.is_empty()
            || t.summary.as_ref().is_none_or(|c| c.revision != revision)
            || (!new && !self.runtime.expired)
        {
            return false;
        }
        t.pending = self
            .tx
            .send(Command::Session {
                accounts: vec![],
                id: t.id.clone(),
                revision,
                new,
            })
            .is_ok();
        t.pending
    }
}

pub(super) fn choice(text: &str) -> Option<bool> {
    match text
        .trim()
        .trim_end_matches(['.', '!', '?'])
        .to_lowercase()
        .as_str()
    {
        "continue" | "fortsett" => Some(false),
        "new session" | "ny økt" | "ny sesjon" => Some(true),
        _ => None,
    }
}

pub(super) fn context(p: &ProcessReport) -> (String, String) {
    let number = |v: Option<u64>| v.map_or_else(|| "unknown".into(), |v| v.to_string());
    let size = match p.window {
        Some(1_000_000) => "1M".into(),
        Some(n) if n.is_multiple_of(1000) => format!("{}k", n / 1000),
        _ => number(p.window),
    };
    let label = match (p.used, p.window) {
        (Some(used), Some(window)) if window > 0 => {
            format!("{}% of {size}", used.saturating_mul(100) / window)
        }
        (_, Some(_)) => format!("Context ? of {size}"),
        _ => "Context ?".into(),
    };
    let left = match (p.auto_compact, p.used, p.compact_at) {
        (Some(false), _, _) => "Automatic compaction off".into(),
        (_, Some(used), Some(limit)) if limit > 0 => {
            let left = limit.saturating_sub(used);
            format!(
                "About {left} tokens ({}%) left before automatic compaction at {limit}",
                left.saturating_mul(100) / limit
            )
        }
        _ => "Automatic compaction threshold unknown".into(),
    };
    (
        label,
        format!(
            "{} input tokens used of {}. {left}.",
            number(p.used),
            number(p.window)
        ),
    )
}
