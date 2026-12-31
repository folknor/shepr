//! Read-only queries. Request ids belong to the caller and are echoed.
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, PartialOrd, Ord)]
pub enum Kind {
    File,
    Folder,
    Project,
    Program,
    Machine,
    Profile,
    Deployment,
}
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Query {
    pub id: u64,
    pub context: Context,
    pub operation: Operation,
}
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum Context {
    Pane(crate::PublicPaneId),
    Host,
}
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum Operation {
    Vocabulary {
        vocabulary_bytes: u32,
    },
    Match {
        text: String,
        triggers: Vec<(String, Kind)>,
    },
}
pub use crate::limits::{MATCH_BYTES, MATCH_TOKENS, MAX_TRIGGERS};

pub const TRIGGER_KINDS: [Kind; 6] = [
    Kind::File,
    Kind::Folder,
    Kind::Project,
    Kind::Program,
    Kind::Machine,
    Kind::Profile,
];

pub fn tokens(text: &str) -> impl Iterator<Item = &str> {
    text.split(|c: char| !c.is_alphanumeric() && c != '-' && c != '_')
        .filter(|s| !s.is_empty())
}

pub fn fold(s: &str) -> String {
    s.to_lowercase()
        .replace('æ', "ae")
        .replace('ø', "oe")
        .replace('å', "aa")
        .chars()
        .filter(|c| c.is_alphanumeric())
        .collect()
}

#[derive(Default)]
pub struct TriggerSet(std::collections::BTreeMap<String, Kind>);

impl TriggerSet {
    pub fn new(words: &[(String, Kind)]) -> Result<Self, String> {
        let mut set = Self::default();
        for (word, kind) in words {
            set.insert(word, *kind)?;
        }
        Ok(set)
    }

    /// A refused word leaves the set as it was, so a saved list can keep the
    /// rest.
    pub fn insert(&mut self, word: &str, kind: Kind) -> Result<(), String> {
        let key = fold(word);
        if !TRIGGER_KINDS.contains(&kind) || tokens(word).next() != Some(word) || key.is_empty() {
            return Err("Each trigger needs one word with a letter or number.".into());
        }
        if self.0.contains_key(&key) {
            return Err("Each trigger spelling must be unique across all kinds.".into());
        }
        if self.0.len() >= MAX_TRIGGERS {
            return Err(format!(
                "Use at most {MAX_TRIGGERS} triggers across all kinds."
            ));
        }
        self.0.insert(key, kind);
        Ok(())
    }

    pub fn get(&self, folded: &str) -> Option<Kind> {
        self.0.get(folded).copied()
    }
}

#[test]
fn trigger_identity() {
    assert!(TriggerSet::new(&triggers()).is_ok());
    for word in ["---", "a b", "a.b", "-"] {
        assert!(TriggerSet::new(&[(word.into(), Kind::File)]).is_err());
    }
    assert!(TriggerSet::new(&[("deploy".into(), Kind::Deployment)]).is_err());
    for (a, b) in [("fi-le", "File"), ("å", "aa"), ("foo_bar", "foobar")] {
        for kind in [Kind::File, Kind::Folder] {
            assert!(TriggerSet::new(&[(a.into(), Kind::File), (b.into(), kind)]).is_err());
        }
    }
    let mut words: Vec<_> = (0..MAX_TRIGGERS)
        .map(|i| (i.to_string(), Kind::File))
        .collect();
    assert!(TriggerSet::new(&words).is_ok());
    words.push(("extra".into(), Kind::File));
    assert!(TriggerSet::new(&words).is_err());
}

pub fn triggers() -> Vec<(String, Kind)> {
    use Kind::*;
    [
        ("fil", File),
        ("file", File),
        ("folder", Folder),
        ("mappe", Folder),
        ("project", Project),
        ("prosjekt", Project),
        ("program", Program),
        ("machine", Machine),
        ("maskin", Machine),
        ("profil", Profile),
        ("profile", Profile),
    ]
    .map(|(s, k)| (s.into(), k))
    .into()
}
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Answer {
    pub id: u64,
    pub result: ResultData,
}
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum ResultData {
    Vocabulary {
        vocabulary: String,
    },
    Match {
        original: String,
        text: String,
        spans: Vec<Span>,
    },
    Unavailable,
}

/// Paste must never encode Enter, escape sequences or another terminal key.
pub fn single_line(text: &str) -> String {
    text.split(|c: char| c.is_control() || c.is_whitespace())
        .filter(|s| !s.is_empty())
        .collect::<Vec<_>>()
        .join(" ")
}

/// The corrected words and each change, rebuilt from the spans of a match.
/// `None` when the answer is about other words or does not explain its text,
/// so an ambiguous span can never change anything.
///
/// Words for Master keep every profile as spoken (`keep_profiles`). It takes
/// the submitted order as evidence that the owner named a profile, under
/// stricter rules than a correction follows.
pub fn corrected(
    heard: &str,
    answer: ResultData,
    keep_profiles: bool,
) -> Option<(String, Vec<(String, String)>)> {
    let ResultData::Match {
        original,
        text,
        spans,
    } = answer
    else {
        return None;
    };
    if original != heard || text.is_empty() {
        return None;
    }
    let mut copied = 0;
    let mut rebuilt = String::new();
    let mut delivered = String::new();
    let mut changes = vec![];
    for span in spans {
        let (start, end) = (span.start as usize, span.end as usize);
        let (before, from) = (heard.get(copied..start)?, heard.get(start..end)?);
        let name = span.replacement.as_deref().unwrap_or(from);
        if from.is_empty() || name.is_empty() {
            return None;
        }
        rebuilt.push_str(before);
        rebuilt.push_str(name);
        delivered.push_str(before);
        if name == from || keep_profiles && span.profile {
            delivered.push_str(from);
        } else {
            delivered.push_str(name);
            changes.push((from.to_owned(), name.to_owned()));
        }
        copied = end;
    }
    rebuilt.push_str(&heard[copied..]);
    delivered.push_str(&heard[copied..]);
    // Check the words that will actually be delivered after preserving profiles.
    (rebuilt == text && single_line(&delivered) == delivered).then_some((delivered, changes))
}

#[test]
fn corrections_require_whole_source_characters_and_canonical_output() {
    let heard = "a \u{f8} b";
    let edit = |start, end, name: &str| Span {
        start,
        end,
        replacement: Some(name.into()),
        profile: false,
    };
    for (text, spans) in [
        ("a x\u{f8} b", vec![edit(2, 2, "x")]),
        ("a x b", vec![edit(2, 3, "x")]),
        ("a x b", vec![edit(2, 8, "x")]),
        ("a xy b", vec![edit(2, 4, "x"), edit(2, 4, "y")]),
        ("a x b", vec![edit(2, 4, "y")]),
        ("a b", vec![edit(2, 5, "")]),
        ("a x  y b", vec![edit(2, 4, "x  y")]),
        ("a x\ny b", vec![edit(2, 4, "x\ny")]),
    ] {
        for master in [false, true] {
            let answer = ResultData::Match {
                original: heard.into(),
                text: text.into(),
                spans: spans.clone(),
            };
            assert!(corrected(heard, answer, master).is_none());
        }
    }
}

#[test]
fn words_for_master_keep_a_profile_as_spoken() {
    let heard = "open file lib with write to";
    let span = |start: usize, end: usize, kind, name: &str| Span {
        start: u32::try_from(start).expect("short"),
        end: u32::try_from(end).expect("short"),
        replacement: Some(name.into()),
        profile: kind == Kind::Profile,
    };
    let answer = ResultData::Match {
        original: heard.into(),
        text: "open lib.rs with write-2".into(),
        spans: vec![
            span(5, 13, Kind::File, "lib.rs"),
            span(19, heard.len(), Kind::Profile, "write-2"),
        ],
    };
    let text = |keep| corrected(heard, answer.clone(), keep).map(|(text, _)| text);
    assert_eq!(text(false).as_deref(), Some("open lib.rs with write-2"));
    assert_eq!(text(true).as_deref(), Some("open lib.rs with write to"));
    assert!(corrected("other words", answer, true).is_none());
}

#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Span {
    /// Nonempty, ordered, disjoint UTF-8 byte ranges in the original, end exclusive.
    pub start: u32,
    pub end: u32,
    pub replacement: Option<String>,
    /// Master must preserve a possible profile reference as spoken.
    pub profile: bool,
}
impl std::fmt::Debug for Query {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_tuple("Query").field(&self.id).finish()
    }
}
impl std::fmt::Debug for Answer {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_tuple("Answer").field(&self.id).finish()
    }
}

#[test]
fn vocabulary_reply_only_pays_for_words_and_framing() {
    let answer = Answer {
        id: 1,
        result: ResultData::Vocabulary {
            vocabulary: "x".repeat(160),
        },
    };
    assert!(crate::codec::encoded_len(&answer).expect("answer") <= 180);
}
