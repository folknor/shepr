//! hrafnar's runs on this host, and one of their conversations at a time in
//! place of the panes. Reading only: nothing here starts, answers or stops a
//! run, so closing the window never touches one.
mod feed;
mod summary;
mod view;

use std::cell::RefCell;
use std::collections::{HashMap, HashSet};

use gpui::{Context, FollowMode, Keystroke, ListAlignment, ListOffset, ListState, Task, px};
use serde_json::Value;

use crate::{
    Desktop,
    limits::{RUN_FOLD_CALLS, RUN_RETRY},
    master::markdown::Answer,
};
use feed::Update;
use summary::Summary;

#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Run {
    /// Its launch, which stays the same when hrafnar moves it to a new session.
    launch: String,
    /// None until the harness has named one.
    session: Option<String>,
    harness: String,
    project: String,
    detail: String,
    working: bool,
}

impl Run {
    fn heading(&self) -> String {
        [self.project.as_str(), self.harness.as_str()]
            .into_iter()
            .filter(|part| !part.is_empty())
            .collect::<Vec<_>>()
            .join(" · ")
    }
}

fn text(value: &Value) -> String {
    value.as_str().unwrap_or_default().to_owned()
}

/// `[profiles.NAME.HARNESS]` as NAME.
fn profile(table: &str) -> &str {
    table
        .strip_prefix("[profiles.")
        .and_then(|rest| rest.rsplit_once('.'))
        .map_or("", |(name, _)| name)
}

fn run(launch: &Value, run: &Value, id: &Value) -> Option<Run> {
    let either = |key: &str| {
        let own = text(&launch[key]);
        if own.is_empty() { text(&run[key]) } else { own }
    };
    let project = either("project");
    let mut detail = vec![profile(launch["profile"]["table"].as_str().unwrap_or_default()).into()];
    if let Some(labels) = launch["labels"].as_object() {
        detail.extend(labels.iter().map(|(k, v)| format!("{k}={}", text(v))));
    }
    detail.retain(|part: &String| !part.is_empty());
    Some(Run {
        launch: id.as_str()?.to_owned(),
        session: run["session"]
            .as_str()
            .or(launch["target"].as_str())
            .map(str::to_owned),
        harness: either("harness"),
        project: project.rsplit('/').next().unwrap_or_default().to_owned(),
        detail: detail.join("  "),
        working: either("state") == "in_flight",
    })
}

/// One snapshot of `hrafnar ps --json --watch`. It replaces the previous one.
fn snapshot(line: &[u8]) -> Option<Vec<Run>> {
    let value: Value = serde_json::from_slice(line).ok()?;
    let mut runs: Vec<_> = value["launches"]
        .as_array()?
        .iter()
        .filter_map(|launch| run(launch, &launch["runs"][0], &launch["launch"]))
        .collect();
    if let Some(alone) = value["runs_without_launch"].as_array() {
        runs.extend(
            alone
                .iter()
                .filter_map(|r| run(&Value::Null, r, &r["run_id"])),
        );
    }
    Some(runs)
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum Kind {
    User,
    /// A user message that hrafnar cannot yet tell from an injected one.
    Unconfirmed,
    Context,
    Assistant,
    Reasoning,
    Call,
    Result,
}

#[derive(Debug, PartialEq)]
struct Entry {
    kind: Kind,
    /// The message, or a call's arguments, or a result's content.
    text: String,
    /// The one line of an entry that is folded.
    summary: Summary,
    call: Option<String>,
    /// How an entry went wrong, when it did.
    problem: String,
}

impl Entry {
    /// Codex records that it reasoned, but not what.
    fn silent(&self) -> bool {
        matches!(self.kind, Kind::Context | Kind::Reasoning) && self.text.trim().is_empty()
    }
}

#[derive(Debug)]
struct Page {
    entries: Vec<(usize, Entry)>,
    total: usize,
    continuation: String,
}

/// What a harness recorded, as text: a string as it is, the text parts of a
/// list, and anything else as JSON.
fn readable(value: &Value) -> String {
    match value {
        Value::Null => String::new(),
        Value::String(text) => text.clone(),
        Value::Array(parts) if parts.iter().all(|p| p["text"].is_string()) => parts
            .iter()
            .map(|p| text(&p["text"]))
            .collect::<Vec<_>>()
            .join("\n"),
        other => format!("{other:#}"),
    }
}

fn entry(value: &Value) -> Option<(usize, Entry)> {
    let kind = match value["kind"].as_str()? {
        "user" => Kind::User,
        "context" => Kind::Context,
        "assistant" => Kind::Assistant,
        "reasoning" => Kind::Reasoning,
        "tool_call" => Kind::Call,
        "tool_result" => Kind::Result,
        // Also a kind this build does not know: shown, but claimed by nobody.
        _ => Kind::Unconfirmed,
    };
    let body = match kind {
        Kind::Call => &value["arguments"],
        Kind::Result => &value["content"],
        _ => &value["text"],
    };
    let body = readable(body);
    let (label, detail) = match kind {
        Kind::Context => ("Context", String::new()),
        Kind::Result => ("Result", summary::flat(&body)),
        _ => ("Reasoning", String::new()),
    };
    let summary = if kind == Kind::Call {
        summary::call(value["name"].as_str().unwrap_or("Tool"), &body)
    } else {
        Summary {
            label: label.into(),
            detail,
        }
    };
    let problem = [text(&value["status"]), text(&value["error"])]
        .into_iter()
        .filter(|part| !part.is_empty())
        .collect::<Vec<_>>()
        .join(": ");
    Some((
        usize::try_from(value["n"].as_u64()?).ok()?,
        Entry {
            kind,
            text: body,
            summary,
            call: value["call_id"].as_str().map(str::to_owned),
            problem,
        },
    ))
}

/// One line of `hrafnar transcript SESSION --json --watch`.
fn page(line: &[u8]) -> Option<Page> {
    let value: Value = serde_json::from_slice(line).ok()?;
    Some(Page {
        entries: value["entries"]
            .as_array()?
            .iter()
            .map(entry)
            .collect::<Option<_>>()?,
        total: usize::try_from(value["total"].as_u64()?).ok()?,
        continuation: value["continuation"].as_str()?.to_owned(),
    })
}

/// A long stretch of calls with nothing said between them, shown as one row.
#[derive(Clone, Copy, Debug, PartialEq)]
struct Fold {
    /// Its first call, whose row stands for them all.
    first: usize,
    last: usize,
    calls: usize,
    /// Nothing was said since, so its last call shows what goes on now.
    latest: bool,
}

/// The copy of a transcript, kept by the rules of `hrafnar man transcript`.
#[derive(Default)]
struct Transcript {
    entries: Vec<Option<Entry>>,
    calls: HashMap<String, usize>,
    results: HashMap<String, usize>,
    folds: Vec<Fold>,
}

impl Transcript {
    /// Returns the rows that now look different, apart from added ones.
    fn apply(&mut self, page: Page) -> Vec<usize> {
        let before = self.entries.len();
        self.entries.resize_with(page.total, || None);
        let mut changed = Vec::new();
        for (n, entry) in page.entries {
            if let Some(slot) = self.entries.get_mut(n) {
                *slot = Some(entry);
                changed.push(n);
            }
        }
        self.calls.clear();
        self.results.clear();
        for (n, entry) in self.entries.iter().enumerate() {
            if let Some(entry) = entry
                && let Some(call) = &entry.call
            {
                match entry.kind {
                    Kind::Call => self.calls.insert(call.clone(), n),
                    Kind::Result => self.results.insert(call.clone(), n),
                    _ => None,
                };
            }
        }
        // A result shows in the row of its call.
        let calls: Vec<_> = changed.iter().filter_map(|&n| self.call_of(n)).collect();
        changed.extend(calls);
        let folds = self.stretches();
        let differs = |a: &[Fold], b: &[Fold]| {
            a.iter()
                .filter(|fold| !b.contains(fold))
                .flat_map(|fold| fold.first..=fold.last)
                .collect::<Vec<_>>()
        };
        changed.extend(differs(&self.folds, &folds));
        changed.extend(differs(&folds, &self.folds));
        self.folds = folds;
        changed.sort_unstable();
        changed.dedup();
        changed.retain(|&n| n < before.min(page.total));
        changed
    }

    fn stretches(&self) -> Vec<Fold> {
        let mut folds = Vec::new();
        let mut open: Option<Fold> = None;
        for n in 0..self.entries.len() {
            let Some(entry) = self.get(n) else { continue };
            if entry.kind == Kind::Call {
                let fold = open.get_or_insert(Fold {
                    first: n,
                    last: n,
                    calls: 0,
                    latest: false,
                });
                fold.last = n;
                fold.calls += 1;
            } else if !entry.silent() && self.call_of(n).is_none() {
                folds.extend(open.take());
            }
        }
        folds.extend(open.map(|fold| Fold {
            latest: true,
            ..fold
        }));
        folds.retain(|fold| fold.calls >= RUN_FOLD_CALLS);
        folds
    }

    fn fold_of(&self, n: usize) -> Option<Fold> {
        let next = self.folds.partition_point(|fold| fold.first <= n);
        let fold = *self.folds.get(next.checked_sub(1)?)?;
        (n <= fold.last).then_some(fold)
    }

    fn get(&self, n: usize) -> Option<&Entry> {
        self.entries.get(n)?.as_ref()
    }

    /// The call that shows the result in row `n`.
    fn call_of(&self, n: usize) -> Option<usize> {
        let entry = self.get(n).filter(|e| e.kind == Kind::Result)?;
        self.calls.get(entry.call.as_ref()?).copied()
    }

    fn result_of(&self, entry: &Entry) -> Option<&Entry> {
        self.get(*self.results.get(entry.call.as_ref()?)?)
    }
}

/// The conversation on screen.
struct Open {
    run: Run,
    /// False once hrafnar no longer lists it. Its conversation stays.
    listed: bool,
    transcript: Transcript,
    loaded: bool,
    notice: String,
    error: String,
    expanded: HashSet<usize>,
    /// The first rows of the folds that are opened.
    unfolded: HashSet<usize>,
    answers: RefCell<HashMap<usize, Answer>>,
    list: ListState,
    follow: Option<Task<()>>,
}

impl Open {
    fn new(run: Run) -> Self {
        let list = ListState::new(0, ListAlignment::Top, px(160.));
        list.set_follow_mode(FollowMode::Tail);
        Self {
            run,
            listed: true,
            transcript: Transcript::default(),
            loaded: false,
            notice: String::new(),
            error: String::new(),
            expanded: HashSet::new(),
            unfolded: HashSet::new(),
            answers: RefCell::default(),
            list,
            follow: None,
        }
    }

    fn clear(&mut self) {
        self.list.splice(0..self.transcript.entries.len(), 0);
        self.list.set_follow_mode(FollowMode::Tail);
        self.transcript = Transcript::default();
        self.loaded = false;
        self.expanded.clear();
        self.unfolded.clear();
        self.answers.get_mut().clear();
    }

    fn apply(&mut self, page: Page) {
        self.loaded = true;
        self.error.clear();
        let before = self.transcript.entries.len();
        let changed = self.transcript.apply(page);
        let after = self.transcript.entries.len();
        if after < before {
            self.list.splice(after..before, 0);
            self.expanded.retain(|n| *n < after);
            self.unfolded.retain(|n| *n < after);
        } else if after > before {
            self.list.splice(before..before, after - before);
        }
        let answers = self.answers.get_mut();
        answers.retain(|n, _| *n < after && !changed.contains(n));
        for n in changed {
            self.list.remeasure_items(n..n + 1);
        }
    }

    fn toggle(&mut self, n: usize) {
        if !self.expanded.remove(&n) {
            self.expanded.insert(n);
        }
        self.list.remeasure_items(n..n + 1);
    }

    fn toggle_fold(&mut self, fold: Fold) {
        if !self.unfolded.remove(&fold.first) {
            self.unfolded.insert(fold.first);
        }
        self.list.remeasure_items(fold.first..fold.last + 1);
    }

    /// Takes over what hrafnar says of the run now. Returns whether it goes on
    /// in another session, whose transcript then has to be followed instead.
    fn sync(&mut self, runs: &[Run]) -> bool {
        let Some(run) = runs.iter().find(|r| r.launch == self.run.launch) else {
            self.listed = false;
            self.run.working = false;
            return false;
        };
        self.listed = true;
        let previous = self.run.session.clone();
        self.run = run.clone();
        // Between its runs a launch can name no session. Keep the last one.
        if self.run.session.is_none() {
            self.run.session = previous;
            return false;
        }
        if self.run.session == previous {
            return false;
        }
        self.clear();
        if previous.is_some() {
            self.notice = "hrafnar moved this run to a new session.".into();
        }
        true
    }
}

pub(crate) struct Runs {
    list: Vec<Run>,
    open: Option<Open>,
    _watch: Option<Task<()>>,
}

impl Runs {
    pub(crate) fn new(cx: &Context<'_, Desktop>) -> Self {
        let watch = cx.spawn(async move |this, cx| {
            loop {
                let args = ["ps", "--json", "--watch"].map(str::to_owned).to_vec();
                let (feed, mut updates) = feed::start(args, snapshot);
                while let Some(update) = updates.recv().await {
                    // Without hrafnar to ask, nothing is known to be running.
                    let runs = match update {
                        Update::Line(runs) => runs,
                        Update::Missing | Update::Ended(_) => Vec::new(),
                    };
                    if this.update(cx, |d, cx| d.runs_changed(runs, cx)).is_err() {
                        return;
                    }
                }
                drop(feed);
                cx.background_executor().timer(RUN_RETRY).await;
            }
        });
        Self {
            list: Vec::new(),
            open: None,
            _watch: Some(watch),
        }
    }

    pub(crate) fn is_open(&self) -> bool {
        self.open.is_some()
    }

    pub(crate) fn close(&mut self) {
        self.open = None;
    }
}

impl Desktop {
    /// Whether Master or a run stands where the panes are, so that nothing may
    /// be typed, spoken or done to a pane the owner cannot see.
    pub(crate) fn panes_covered(&self) -> bool {
        self.master.open || self.runs.is_open()
    }

    fn runs_changed(&mut self, runs: Vec<Run>, cx: &mut Context<'_, Self>) {
        if self.runs.list == runs {
            return;
        }
        if let Some(open) = &mut self.runs.open
            && open.sync(&runs)
        {
            open.follow = follow(&open.run, cx);
        }
        self.runs.list = runs;
        cx.notify();
    }

    fn open_run(&mut self, run: Run, cx: &mut Context<'_, Self>) {
        if self
            .runs
            .open
            .as_ref()
            .is_some_and(|o| o.run.launch == run.launch)
        {
            return;
        }
        self.show_master(false, cx);
        self.voice.leave_pane();
        let mut open = Open::new(run);
        open.follow = follow(&open.run, cx);
        self.runs.open = Some(open);
        cx.notify();
    }

    pub(crate) fn run_key(&mut self, k: &Keystroke, cx: &mut Context<'_, Self>) {
        if k.key == "escape" {
            self.show_master(false, cx);
            return;
        }
        let Some(open) = &self.runs.open else {
            return;
        };
        let list = &open.list;
        let page = list.viewport_bounds().size.height * 0.8;
        match k.key.as_str() {
            "up" => list.scroll_by(px(-40.)),
            "down" => list.scroll_by(px(40.)),
            "pageup" => list.scroll_by(-page),
            "pagedown" => list.scroll_by(page),
            "home" => list.scroll_to(ListOffset::default()),
            "end" => list.set_follow_mode(FollowMode::Tail),
            _ => return,
        }
        cx.notify();
    }
}

/// Follows the run's transcript until the task is dropped. After a loss it
/// picks up from the last line, or from the start if that was rewritten.
fn follow(run: &Run, cx: &Context<'_, Desktop>) -> Option<Task<()>> {
    let session = run.session.clone()?;
    Some(cx.spawn(async move |this, cx| {
        let mut token: Option<String> = None;
        loop {
            let mut args = ["transcript", &session, "--json", "--watch"]
                .map(str::to_owned)
                .to_vec();
            let resumed = token.is_some();
            args.extend(
                token
                    .iter()
                    .flat_map(|token| ["--expect".into(), token.clone()]),
            );
            let (feed, mut updates) = feed::start(args, page);
            let mut lines = 0_usize;
            while let Some(update) = updates.recv().await {
                let shown = this.update(cx, |d, cx| {
                    let Some(open) = &mut d.runs.open else {
                        return;
                    };
                    match update {
                        Update::Line(page) => {
                            if lines == 0 && !resumed {
                                open.clear();
                            }
                            lines += 1;
                            token = Some(page.continuation.clone());
                            open.apply(page);
                        }
                        Update::Missing => open.error = "hrafnar is not installed here.".into(),
                        // A refused token only means reading from the start.
                        Update::Ended(_) if resumed && lines == 0 => {}
                        Update::Ended(problem) => open.error = problem,
                    }
                    cx.notify();
                });
                if shown.is_err() {
                    return;
                }
            }
            drop(feed);
            if resumed && lines == 0 {
                token = None;
            } else {
                cx.background_executor().timer(RUN_RETRY).await;
            }
        }
    }))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn line(value: &Value) -> Vec<u8> {
        serde_json::to_vec(value).expect("JSON")
    }

    fn said(n: usize, kind: &str, text: &str) -> Value {
        json!({"n":n,"kind":kind,"text":text})
    }

    fn update(entries: &[Value], total: usize) -> Page {
        page(&line(
            &json!({"entries":entries,"total":total,"continuation":"t"}),
        ))
        .expect("page")
    }

    fn listed(launch: &str, session: Option<&str>) -> Run {
        let runs: Vec<_> = session
            .iter()
            .map(|s| json!({"session":s,"state":"in_flight"}))
            .collect();
        snapshot(&line(&json!({"launches":[{"launch":launch,"runs":runs,
            "project":"/work/fern","harness":"codex","state":"in_flight",
            "labels":{"wave":"4"},"profile":{"table":"[profiles.write-l4.codex]"}}]})))
        .expect("snapshot")
        .remove(0)
    }

    #[test]
    fn a_snapshot_names_the_project_profile_and_labels() {
        let run = listed("a", Some("s1"));
        assert_eq!(run.heading(), "fern · codex");
        assert_eq!(run.detail, "write-l4  wave=4");
        assert_eq!(run.session.as_deref(), Some("s1"));
        assert!(run.working);
        let alone = snapshot(&line(&json!({"launches":[],"runs_without_launch":[
            {"run_id":"r","session":"s","harness":"claude","project":"/x/fern","state":"cleanup_pending"}]})))
        .expect("snapshot");
        assert_eq!(
            (alone[0].heading(), alone[0].working),
            ("fern · claude".into(), false)
        );
        assert!(snapshot(b"{}\n").is_none());
    }

    #[test]
    fn a_later_line_corrects_adds_and_drops_entries() {
        let mut open = Open::new(listed("a", Some("s1")));
        open.apply(update(
            &[
                said(0, "unconfirmed", "hello"),
                said(1, "assistant", "one"),
                said(2, "assistant", "two"),
            ],
            3,
        ));
        assert_eq!(open.list.item_count(), 3);
        assert_eq!(
            open.transcript
                .apply(update(&[said(0, "user", "hello")], 3)),
            [0]
        );
        assert_eq!(open.transcript.get(0).map(|e| e.kind), Some(Kind::User));
        open.expanded.insert(2);
        open.apply(update(&[], 1));
        assert_eq!((open.list.item_count(), open.expanded.len()), (1, 0));
        assert!(open.transcript.get(1).is_none());
    }

    #[test]
    fn a_result_belongs_to_the_row_of_its_call() {
        let mut t = Transcript::default();
        let call =
            json!({"n":0,"kind":"tool_call","name":"exec","call_id":"c","arguments":{"cmd":"ls"}});
        assert!(t.apply(update(&[call], 1)).is_empty());
        let result = json!({"n":1,"kind":"tool_result","call_id":"c","content":[{"type":"text","text":"ok"}]});
        assert_eq!(t.apply(update(&[result], 2)), [0]);
        assert_eq!(t.call_of(1), Some(0));
        let call = t.get(0).expect("call");
        assert_eq!(t.result_of(call).map(|r| r.text.as_str()), Some("ok"));
    }

    #[test]
    fn only_a_long_stretch_of_calls_folds_and_words_end_it() {
        let call = |n: usize| json!({"n":n,"kind":"tool_call","name":"exec","call_id":n.to_string(),"arguments":""});
        let result = |n: usize| json!({"n":n,"kind":"tool_result","call_id":(n - 1).to_string(),"content":""});
        let mut t = Transcript::default();
        let mut rows = vec![said(0, "assistant", "go")];
        for i in 0..RUN_FOLD_CALLS - 1 {
            let n = 1 + i * 3;
            rows.extend([call(n), result(n + 1), said(n + 2, "reasoning", "")]);
        }
        let end = rows.len();
        t.apply(update(&rows, end));
        assert!(t.folds.is_empty());
        // One more call folds the earlier ones, which have to be drawn anew.
        let changed = t.apply(update(&[call(end)], end + 1));
        assert_eq!(changed, (1..end).collect::<Vec<_>>());
        let fold = t.fold_of(4).expect("fold");
        assert_eq!((fold.first, fold.last, fold.latest), (1, end, true));
        assert_eq!(fold.calls, RUN_FOLD_CALLS);
        assert!(t.fold_of(0).is_none());
        t.apply(update(&[said(end + 1, "assistant", "done")], end + 2));
        assert_eq!(t.fold_of(4).map(|f| f.latest), Some(false));
        assert!(t.fold_of(end + 1).is_none());
    }

    #[test]
    fn the_conversation_follows_its_launch_to_another_session() {
        let mut open = Open::new(listed("a", None));
        assert!(open.sync(&[listed("a", Some("s1"))]));
        assert!(open.notice.is_empty());
        open.apply(update(&[said(0, "assistant", "failed")], 1));
        assert!(!open.sync(&[listed("a", None)]));
        assert_eq!(open.run.session.as_deref(), Some("s1"));
        assert!(open.sync(&[listed("b", Some("x")), listed("a", Some("s2"))]));
        assert_eq!(open.run.session.as_deref(), Some("s2"));
        assert!(!open.notice.is_empty() && open.transcript.entries.is_empty());
        assert!(!open.sync(&[]));
        assert!(!open.listed && !open.run.working);
    }
}
