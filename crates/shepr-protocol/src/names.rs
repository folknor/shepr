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
    Index {
        offset: u32,
        vocabulary_bytes: u32,
    },
    Match {
        text: String,
        triggers: Vec<(String, Kind)>,
    },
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
    pub host: Option<String>,
    pub project: Option<String>,
    pub unknown: Vec<String>,
    pub result: ResultData,
}
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum ResultData {
    Index {
        entries: Vec<Entry>,
        next: Option<u32>,
        vocabulary: String,
    },
    Match {
        original: String,
        text: String,
        spans: Vec<Span>,
    },
    Unavailable,
}
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Entry {
    pub name: String,
    pub project: Option<String>,
    pub kind: Kind,
    pub details: Details,
}
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum Details {
    Project {
        path: Option<String>,
        present: Option<bool>,
        checkouts: Vec<String>,
    },
    Program {
        declared: Vec<String>,
        seen_here: Option<bool>,
    },
    Profile {
        local: bool,
        comment: Option<String>,
        harnesses: Vec<Harness>,
    },
    Deployment {
        kind: String,
        target: String,
    },
    Machine,
    Path {
        changed: bool,
    },
}
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Harness {
    pub name: String,
    pub model: Option<String>,
    pub effort: Option<String>,
    pub sandbox: Option<String>,
}
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Span {
    /// UTF-8 byte offsets in the original, end exclusive.
    pub start: u32,
    pub end: u32,
    pub replacement: Option<String>,
    pub candidates: Vec<Candidate>,
}
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Candidate {
    pub kind: Kind,
    pub name: String,
    pub project: Option<String>,
    pub reason: String,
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
