use super::{Command, Master, State};
use shepr_api::schema::master::ProcessReport;

impl Master {
    pub(crate) fn session_target(&self) -> Option<(String, usize)> {
        let c = self.chat.summary.as_ref()?;
        Some((c.id.clone(), c.revision))
    }

    pub(crate) fn new_session(&mut self, target: Option<(String, usize)>) {
        // Commands never shows a waiting order. Opening chat lets the owner
        // inspect it and make a separate choice, even after a status poll.
        if self.runtime.held.is_some() {
            return;
        }
        let Some((id, revision)) = target else {
            return;
        };
        if !self.start_session(&id, revision, true) {
            self.chat.warning = "Session changed or busy. Check Master and try again.".into();
        }
    }

    // A waiting order can be longer than its scroll area, and a choice does not
    // wait for its end to be scrolled into view. The owner wrote or spoke that
    // order, so painting it is a reminder. An approval pages to its end because
    // the model wrote it and the owner has not read it before.
    pub(super) fn choose_session(&mut self, id: &str, revision: usize, new: bool) -> bool {
        self.open
            && self.runtime.expired
            && self.chat.latest()
            && self.chat.painted_session.get() == Some(revision)
            && self.start_session(id, revision, new)
    }

    fn start_session(&mut self, id: &str, revision: usize, new: bool) -> bool {
        let t = &mut self.chat;
        if t.id != id
            || t.state() != State::Idle
            || t.submitted.is_some()
            || !self.error.is_empty()
            || t.summary.as_ref().is_none_or(|c| c.revision != revision)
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::master::tests::master;
    use tokio::sync::mpsc;

    #[test]
    fn commands_opened_before_or_after_a_waiting_order_requires_review() {
        for already_waiting in [true, false] {
            let mut m = master();
            let (tx, mut rx) = mpsc::unbounded_channel();
            m.tx = tx;
            let before = m.session_target();
            m.runtime.expired = true;
            m.runtime.held = Some("phone order".into());
            m.chat.summary.as_mut().expect("summary").revision = 1;
            m.chat.end = 1;
            let target = if already_waiting {
                m.session_target()
            } else {
                before
            };
            m.new_session(target);
            assert!(!m.choose_session("chat", 1, true));
            m.chat.painted_session.set(Some(1));
            assert!(!m.choose_session("other", 1, true));
            assert!(rx.try_recv().is_err());
            assert!(m.choose_session("chat", 1, false));
            assert!(matches!(
                rx.try_recv(),
                Ok(Command::Session { new: false, .. })
            ));
        }
    }

    #[test]
    fn commands_cannot_follow_a_replacement_conversation_or_revision() {
        let mut m = master();
        let (tx, mut rx) = mpsc::unbounded_channel();
        m.tx = tx;
        m.new_session(Some(("other".into(), 0)));
        m.new_session(Some(("chat".into(), 1)));
        assert!(rx.try_recv().is_err());
        m.new_session(m.session_target());
        assert!(matches!(
            rx.try_recv(),
            Ok(Command::Session { new: true, .. })
        ));
    }
}
