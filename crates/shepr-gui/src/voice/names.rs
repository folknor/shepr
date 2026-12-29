//! No speech waits for an index. Only a final waits for a match, with the
//! same deadline even if the session worker is temporarily unavailable.
use super::*;
use shepr_protocol::names::{self, Kind, Operation, Query, ResultData};
use std::{collections::VecDeque, time::Instant};
use tokio::sync::oneshot;
pub(super) type Route = (shepr_client::WindowTarget, names::Context);
use crate::limits::{NAME_WAIT, PROMPTS, VOCABULARY_BYTES, VOICE_REPLY_WAIT};
pub(super) const KINDS: [Kind; 6] = [
    Kind::File,
    Kind::Folder,
    Kind::Project,
    Kind::Program,
    Kind::Machine,
    Kind::Profile,
];
type Words = Vec<(String, Kind)>;
pub(super) struct Names {
    pub enabled: bool,
    pub words: Words,

    cache: VecDeque<(Route, u64, String)>,
    pub wake: Option<Route>,
    pub pending: VecDeque<Pending>,
}
pub(super) struct Pending {
    pub recording: Recording,
    id: u64,
    original: String,
    answer: Option<ResultData>,
}
impl Names {
    pub(super) fn load(problems: &mut Vec<String>) -> Self {
        let (enabled, words) = preferences::read(
            "names.json",
            |b| {
                let (enabled, words): (bool, Words) = serde_json::from_slice(b).ok()?;
                (words.len() <= crate::limits::NAME_TRIGGERS
                    && words
                        .iter()
                        .all(|(w, k)| KINDS.contains(k) && !w.trim().is_empty()))
                .then_some((enabled, words))
            },
            problems,
        )
        .unwrap_or_else(|| (true, names::triggers()));
        Self {
            enabled,
            words,

            cache: Default::default(),
            wake: None,
            pending: Default::default(),
        }
    }
    pub(super) fn save(&mut self) -> std::io::Result<()> {
        if !self.enabled {
            self.cache.clear();
        }
        preferences::write(
            "names.json",
            &serde_json::to_vec(&(self.enabled, &self.words))?,
        )
    }
    pub(super) fn triggers(&self, k: Kind) -> String {
        self.words
            .iter()
            .filter(|(_, kind)| *kind == k)
            .map(|(w, _)| w.as_str())
            .collect::<Vec<_>>()
            .join(", ")
    }
    // Finals leave in capture order, each once its match is answered. One
    // cancelled while it waited is dropped here and never delivered.
    fn settled(&mut self) -> Option<Pending> {
        while let Some(p) = self.pending.pop_front_if(|p| p.answer.is_some()) {
            if !p.recording.control.cancelled() {
                return Some(p);
            }
        }
        None
    }
    fn prompt(&self, route: &Route) -> String {
        self.cache
            .iter()
            .find(|r| &r.0 == route)
            .map_or_else(String::new, |r| r.2.clone())
    }
}
impl Desktop {
    pub(super) fn route(&self, target: &Target) -> Option<Route> {
        if !self.voice.names.enabled {
            return None;
        }
        self.display.nav.name_route(match target {
            Target::Master(_) => None,
            Target::Pane(d, _) => Some(d.as_ref()?),
        })
    }
    pub(super) fn sync_prompt(&mut self, cx: &mut Context<'_, Self>) {
        let route = if self.voice.listener.active()
            && !self.voice.choices.word.is_empty()
            && (!self.voice.choices.pane || !self.master.open)
        {
            self.speech_destination(!self.voice.choices.pane)
                .and_then(|t| self.route(&t))
        } else {
            None
        };
        if self.voice.names.wake != route {
            self.voice.names.wake = route.clone();
            let prompt = self.refresh(route.as_ref(), cx);
            self.voice
                .listener
                .send(shepr_voice::Command::WakePrompt(prompt));
        }
    }
    pub(super) fn refresh(&mut self, route: Option<&Route>, cx: &mut Context<'_, Self>) -> String {
        let Some(route) = route else {
            return String::new();
        };
        let prompt = self.voice.names.prompt(route);
        self.query(
            route.clone(),
            Operation::Index {
                offset: 0,
                vocabulary_bytes: VOCABULARY_BYTES,
            },
            cx,
        );
        prompt
    }
    pub(super) fn query(
        &mut self,
        route: Route,
        operation: Operation,
        cx: &mut Context<'_, Self>,
    ) -> u64 {
        let id = self.voice.request_id();
        let index = matches!(operation, Operation::Index { .. });
        let (tx, rx) = oneshot::channel();
        let until = Instant::now() + if index { VOICE_REPLY_WAIT } else { NAME_WAIT };
        drop(self.actions.send(Action::Names(
            route.0.clone(),
            Query {
                id,
                context: route.1.clone(),
                operation,
            },
            tx,
        )));
        cx.spawn(async move |this, cx| {
            let timer = cx
                .background_executor()
                .timer(until.saturating_duration_since(Instant::now()));
            let answer = tokio::select! {
                r = rx => r.ok().filter(|a| a.id == id).map(|a| a.result),
                _ = timer => None,
            };
            let _updated = this.update(cx, |d, cx| {
                let n = &mut d.voice.names;
                let live = n.enabled
                    && Instant::now() <= until
                    && d.display
                        .nav
                        .machines
                        .iter()
                        .any(|m| m.target.as_ref() == Some(&route.0));
                if index {
                    if live
                        && let Some(ResultData::Index { vocabulary, .. }) = answer
                        && vocabulary.len() <= VOCABULARY_BYTES as usize
                        && !n.cache.iter().any(|r| r.0 == route && r.1 > id)
                    {
                        if n.wake.as_ref() == Some(&route) {
                            d.voice
                                .listener
                                .send(shepr_voice::Command::WakePrompt(vocabulary.clone()));
                        }
                        n.cache.retain(|r| r.0 != route);
                        n.cache.push_front((route, id, vocabulary));
                        n.cache.truncate(PROMPTS);
                    }
                } else if let Some(p) = n.pending.iter_mut().find(|p| p.id == id) {
                    p.answer = Some(answer.filter(|_| live).unwrap_or(ResultData::Unavailable));
                    d.drain_matches(cx);
                }
            });
        })
        .detach();
        id
    }

    pub(super) fn match_names(
        &mut self,
        recording: Recording,
        text: String,
        cx: &mut Context<'_, Self>,
    ) {
        let route = self
            .route(&recording.target)
            .filter(|r| Some(r) == recording.route.as_ref());
        let id = route.map(|r| {
            self.query(
                r,
                Operation::Match {
                    text: text.clone(),
                    triggers: self.voice.names.words.clone(),
                },
                cx,
            )
        });
        self.voice.names.pending.push_back(Pending {
            recording,
            id: id.unwrap_or_default(),
            original: text,
            answer: id.is_none().then_some(ResultData::Unavailable),
        });
        self.drain_matches(cx);
    }
    fn drain_matches(&mut self, cx: &mut Context<'_, Self>) {
        while let Some(p) = self.voice.names.settled() {
            let answer = p
                .answer
                .filter(|_| self.route(&p.recording.target) == p.recording.route);
            let (text, changes) = correction(&p.original, answer);
            let draft = std::mem::replace(&mut self.voice.text, text);
            let corrected = self.voice.text != p.original;
            let master = matches!(p.recording.target, Target::Master(_));
            self.deliver_voice(
                p.recording,
                None,
                Issue::Temporary,
                corrected.then_some(p.original.as_str()),
                cx,
            );
            self.voice.text = draft;
            if corrected {
                let hint = if master && self.master.has_draft() {
                    "Draft (Ctrl+Z for original) / "
                } else {
                    ""
                };
                self.voice
                    .notify_briefly(format!("{hint}{}", changes.join(", ")), cx);
            }
            cx.notify();
        }
    }
}

// A response must describe this exact utterance. Reconstruct the edit
// from the accepted spans so an ambiguous span can never change the text.
fn correction(heard: &str, answer: Option<ResultData>) -> (String, Vec<String>) {
    let unchanged = || (heard.to_owned(), vec![]);
    let Some(ResultData::Match {
        original,
        text,
        spans,
    }) = answer
    else {
        return unchanged();
    };
    if original != heard || text.is_empty() || single_line(&text) != text {
        return unchanged();
    }
    let mut copied = 0;
    let mut rebuilt = String::new();
    let mut changes = vec![];
    for span in spans {
        let start = span.start as usize;
        let end = span.end as usize;
        let (Some(before), Some(from)) = (heard.get(copied..start), heard.get(start..end)) else {
            return unchanged();
        };
        rebuilt.push_str(before);
        if let Some(name) = span.replacement {
            rebuilt.push_str(&name);
            if name != from {
                changes.push(format!("{from} -> {name}"));
            }
        } else {
            rebuilt.push_str(from);
        }
        copied = end;
    }
    rebuilt.push_str(&heard[copied..]);
    if rebuilt == text {
        (text, changes)
    } else {
        unchanged()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn escape_stops_overlapping_dictations_newest_first() {
        let _env = shepr_test_support::IsolatedEnv::new();
        let mut voice = Dictation::new(&mut Vec::new());
        let wait = |voice: &mut Dictation, id, text: &str| {
            let recording = voice.recording.take().expect("recording");
            voice.names.pending.push_back(Pending {
                recording,
                id,
                original: text.into(),
                answer: None,
            });
        };
        // The first waits for its names, the second decodes, the third speaks.
        let first = voice.test_wake();
        wait(&mut voice, 1, "first");
        let second = voice.test_wake();
        let third = voice.test_wake();
        assert_eq!(voice.finishing.len(), 1);
        for stopped in 1..=3 {
            voice.cancel();
            let live = [&third, &second, &first].map(|control| !control.cancelled());
            assert_eq!(live, [false, stopped < 2, stopped < 3]);
        }
        assert!(voice.idle());

        // A late answer cannot revive stopped words or hold back newer ones.
        voice.test_wake();
        wait(&mut voice, 2, "next");
        for p in &mut voice.names.pending {
            p.answer = Some(ResultData::Unavailable);
        }
        assert_eq!(voice.names.settled().expect("live").original, "next");
        assert!(voice.names.settled().is_none());
    }

    #[test]
    fn match_must_explain_every_change() {
        let reply = |replacement: Option<&str>| {
            Some(ResultData::Match {
                original: "open file lib".into(),
                text: "open lib.rs".into(),
                spans: vec![names::Span {
                    start: 5,
                    end: 13,
                    replacement: replacement.map(str::to_owned),
                    candidates: vec![],
                }],
            })
        };
        let heard = "open file lib";
        assert_eq!(
            correction(heard, reply(Some("lib.rs"))),
            ("open lib.rs".into(), vec!["file lib -> lib.rs".into()])
        );
        for answer in [
            None,
            Some(ResultData::Unavailable),
            reply(None),
            reply(Some("other")),
        ] {
            assert_eq!(correction(heard, answer).0, heard);
        }
        assert_eq!(correction("other", reply(Some("lib.rs"))).0, "other");
    }
}
