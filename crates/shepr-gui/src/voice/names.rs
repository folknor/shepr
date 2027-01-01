//! No speech waits for an index. Only a final waits for a match, with the
//! same deadline even if the session worker is temporarily unavailable.
use super::*;
use shepr_protocol::names::{self, Kind, Operation, Query, ResultData};
use std::{collections::VecDeque, time::Instant};
use tokio::sync::oneshot;
pub(super) type Route = (shepr_client::WindowTarget, names::Context);
use crate::limits::{NAME_WAIT, PROMPTS, VOCABULARY_BYTES, VOICE_REPLY_WAIT};
pub(super) use names::TRIGGER_KINDS as KINDS;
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
    pub(super) fn load(store: &mut Store) -> Self {
        // One bad row must not cost the owner the rest of the list. Name it,
        // since the next save writes the list without it.
        let mut ignored = Vec::new();
        let (enabled, words) = store
            .read(Key::Names, |b| {
                let (enabled, rows): (bool, Vec<serde_json::Value>) =
                    serde_json::from_slice(b).ok()?;
                let mut set = names::TriggerSet::default();
                let mut words = Words::new();
                for row in rows {
                    let checked = serde_json::from_value::<(String, Kind)>(row.clone())
                        .map_err(|_| "It needs a word and a known kind.".to_owned())
                        .and_then(|(word, kind)| {
                            set.insert(&word, kind)?;
                            Ok((word, kind))
                        });
                    match checked {
                        Ok(word) => words.push(word),
                        Err(why) => {
                            ignored.push(format!("Ignored the saved trigger {row}. {why}"));
                        }
                    }
                }
                Some((enabled, words))
            })
            .unwrap_or_else(|| (true, names::triggers()));
        store
            .problems
            .extend(ignored.into_iter().map(|e| (Key::Names, e)));
        Self {
            enabled,
            words,

            cache: Default::default(),
            wake: None,
            pending: Default::default(),
        }
    }
    pub(super) fn save(&mut self, writer: &Writer) {
        if !self.enabled {
            self.cache.clear();
        }
        let value = (self.enabled, self.words.clone());
        writer.submit(Key::Names, None, move |store| {
            store.write(Key::Names, &serde_json::to_vec(&value)?)
        });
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
            self.speech_target(self.voice.choices.destination())
                .and_then(|t| self.route(&t))
        } else {
            None
        };
        if self.voice.names.wake != route {
            self.voice.names.wake = route.clone();
            let prompt = self.refresh(route.as_ref(), cx);
            self.voice.listener.wake_prompt(prompt);
        }
    }
    pub(super) fn refresh(&mut self, route: Option<&Route>, cx: &mut Context<'_, Self>) -> String {
        let Some(route) = route else {
            return String::new();
        };
        let prompt = self.voice.names.prompt(route);
        self.query(
            route.clone(),
            Operation::Vocabulary {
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
        let index = matches!(operation, Operation::Vocabulary { .. });
        let (tx, rx) = oneshot::channel();
        let until = Instant::now() + if index { VOICE_REPLY_WAIT } else { NAME_WAIT };
        let _result = self.actions.send(Action::Names(
            route.0.clone(),
            Query {
                id,
                context: route.1.clone(),
                operation,
            },
            tx,
        ));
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
                        && let Some(ResultData::Vocabulary { vocabulary }) = answer
                        && vocabulary.len() <= VOCABULARY_BYTES as usize
                        && !n.cache.iter().any(|r| r.0 == route && r.1 > id)
                    {
                        if n.wake.as_ref() == Some(&route) {
                            d.voice.listener.wake_prompt(vocabulary.clone());
                        }
                        n.cache.retain(|r| r.0 != route);
                        n.cache.push_front((route, id, vocabulary));
                        n.cache.truncate(PROMPTS);
                    }
                } else {
                    let answer = answer.filter(|_| live).unwrap_or(ResultData::Unavailable);
                    if let Some(p) = n.pending.iter_mut().find(|p| p.id == id) {
                        p.answer = Some(answer);
                        d.drain_matches(cx);
                    } else if d.voice.panel.matched(id, answer) {
                        cx.notify();
                    }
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
            let master = matches!(p.recording.target, Target::Master(_));
            let (text, changes) = correction(&p.original, answer, master);
            let draft = std::mem::replace(&mut self.voice.text, text);
            let corrected = self.voice.text != p.original;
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

// The words to deliver, which are those heard unless the answer explains
// every change and stays on one line.
fn correction(heard: &str, answer: Option<ResultData>, master: bool) -> (String, Vec<String>) {
    answer
        .and_then(|answer| names::corrected(heard, answer, master))
        .map_or_else(
            || (heard.to_owned(), vec![]),
            |(text, changes)| {
                let changes = changes.into_iter();
                (
                    text,
                    changes
                        .map(|(from, to)| format!("{from} -> {to}"))
                        .collect(),
                )
            },
        )
}

/// What a name trial shows, under the rules of a dictation to Master.
pub(super) fn report(heard: &str, answer: ResultData) -> String {
    let ResultData::Match { spans, .. } = &answer else {
        return format!(
            "Heard: {heard}\nNames could not be checked in time. Master would get the words as heard."
        );
    };
    let profile = spans.iter().any(|s| s.profile && s.replacement.is_some());
    let (text, changes) = correction(heard, Some(answer), true);
    let mut lines = vec![
        format!("Heard: {heard}"),
        format!("Master would get: {text}"),
    ];
    if changes.is_empty() {
        lines.push("No names changed.".into());
    }
    lines.extend(changes);
    if profile {
        lines.push("Profile names stay as spoken. Master checks them itself.".into());
    }
    lines.join("\n")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn escape_stops_overlapping_dictations_newest_first() {
        let _env = shepr_test_support::IsolatedEnv::new();
        let mut voice = Dictation::test_new();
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
    fn a_bad_saved_trigger_costs_only_itself() -> std::io::Result<()> {
        let env = shepr_test_support::IsolatedEnv::new();
        env.set("XDG_STATE_HOME", env.path().join("state"));
        let rows = serde_json::json!([
            false,
            [
                ["fila", Kind::File],
                ["Fi-la", Kind::Folder],
                ["two words", Kind::File],
                ["mappa", "unheard of"],
                ["mappa", Kind::Folder],
            ]
        ]);
        let mut store = Store::new(env.path().join("gui"));
        store.write(Key::Names, rows.to_string().as_bytes())?;
        let names = Names::load(&mut store);
        let problems = store.problems;
        assert!(!names.enabled);
        assert_eq!(
            names.words,
            [
                ("fila".to_owned(), Kind::File),
                ("mappa".to_owned(), Kind::Folder)
            ]
        );
        assert_eq!(problems.len(), 3, "{problems:?}");
        assert!(problems[0].1.contains("Fi-la"), "{problems:?}");
        Ok(())
    }

    #[test]
    fn master_keeps_profile_evidence() {
        let heard = "use profile write to";
        let answer = ResultData::Match {
            original: heard.into(),
            text: "use write-2".into(),
            spans: vec![names::Span {
                start: 4,
                end: 20,
                replacement: Some("write-2".into()),
                profile: true,
            }],
        };
        assert_eq!(
            correction(heard, Some(answer.clone()), false).0,
            "use write-2"
        );
        assert_eq!(correction(heard, Some(answer), true).0, heard);
    }

    #[test]
    fn a_trial_reports_what_master_would_get() {
        let heard = "open file lib";
        let answer = |profile, replacement: Option<&str>| ResultData::Match {
            original: heard.into(),
            text: replacement.map_or(heard, |_| "open lib.rs").into(),
            spans: vec![names::Span {
                start: 5,
                end: 13,
                replacement: replacement.map(str::to_owned),
                profile,
            }],
        };
        assert_eq!(
            report(heard, answer(false, Some("lib.rs"))),
            "Heard: open file lib\nMaster would get: open lib.rs\nfile lib -> lib.rs"
        );
        let tied = report(heard, answer(false, None));
        assert!(
            tied.ends_with("get: open file lib\nNo names changed."),
            "{tied}"
        );
        let kept = report(heard, answer(true, Some("lib.rs")));
        assert!(kept.contains("get: open file lib\n"), "{kept}");
        assert!(kept.contains("Profile names stay as spoken"), "{kept}");
        assert!(report(heard, ResultData::Unavailable).contains("as heard"));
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
                    profile: false,
                }],
            })
        };
        let heard = "open file lib";
        assert_eq!(
            correction(heard, reply(Some("lib.rs")), false),
            ("open lib.rs".into(), vec!["file lib -> lib.rs".into()])
        );
        for answer in [
            None,
            Some(ResultData::Unavailable),
            reply(None),
            reply(Some("other")),
        ] {
            assert_eq!(correction(heard, answer, false).0, heard);
        }
        assert_eq!(correction("other", reply(Some("lib.rs")), false).0, "other");
    }
}
