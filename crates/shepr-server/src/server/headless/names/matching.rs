//! Pure token matching. Offsets always refer to the untouched input.
use super::{Entry, Index};
use crate::limits::NAME_DISTANCE_BYTES;
use shepr_protocol::names::*;
use std::{
    collections::{BTreeSet, HashMap},
    path::Path,
};

/// A candidate's rank (edit distance, then not current, not full and not
/// changed), whether the match is strong, and its entry.
type Winner<'a> = ((usize, bool, bool, bool), bool, &'a Entry);

fn spoken(s: &str) -> String {
    let w = fold(s);
    match w.as_str() {
        "dot" | "punktum" | "slash" | "skraastrek" => "",
        "rust" => "rs",
        "markdown" => "md",
        "python" => "py",
        "javascript" => "js",
        "typescript" => "ts",
        "tekst" | "text" => "txt",
        "zero" | "null" => "0",
        "one" | "first" | "en" | "ett" | "foerste" => "1",
        "two" | "second" | "to" | "andre" => "2",
        "three" | "third" | "tre" | "tredje" => "3",
        "four" | "fourth" | "fire" | "fjerde" => "4",
        "five" | "fifth" | "fem" | "femte" => "5",
        "six" | "sixth" | "seks" | "sjette" => "6",
        "seven" | "seventh" | "sju" | "syv" | "sjuende" => "7",
        "eight" | "eighth" | "aatte" | "aattende" => "8",
        "nine" | "ninth" | "ni" | "niende" => "9",
        "ten" | "tenth" | "ti" | "tiende" => "10",
        "eleven" | "eleventh" | "elleve" | "ellevte" => "11",
        "twelve" | "twelfth" | "tolv" | "tolvte" => "12",
        "ell" | "el" => "l",
        "em" | "emm" => "m",
        "eff" | "ef" => "f",
        "ess" | "es" => "s",
        "dee" | "de" => "d",
        "bee" | "be" => "b",
        "kay" | "kaa" => "k",
        "eks" | "ex" => "x",
        _ => return w,
    }
    .into()
}

// FrequencyWords. See the accompanying licence notice for the input lists,
// technical supplement and prefix coding. Decode once on a lookup worker.
fn visit_words(mut visit: impl FnMut(&str)) {
    let mut word = String::new();
    let mut bytes = super::common::WORDS;
    while let Some((&prefix, rest)) = bytes.split_first() {
        let end = rest.iter().position(|b| *b < 32).unwrap_or(rest.len());
        let shared = usize::from(prefix);
        assert!(word.is_char_boundary(shared), "invalid embedded prefix");
        word.truncate(shared);
        word.push_str(std::str::from_utf8(&rest[..end]).expect("embedded word"));
        visit(&word);
        bytes = &rest[end..];
    }
}

fn common(key: &str) -> bool {
    static WORDS: std::sync::OnceLock<std::collections::HashSet<String>> =
        std::sync::OnceLock::new();
    WORDS
        .get_or_init(|| {
            let mut words = std::collections::HashSet::new();
            visit_words(|word| {
                words.insert(word.to_owned());
            });
            words
        })
        .contains(key)
}

pub(super) fn distinctive(name: &str) -> bool {
    let key = fold(name);
    !key.is_empty() && !common(&key)
}

pub(super) fn vocabulary(entries: &[Entry], project: Option<&str>, limit: usize) -> String {
    let mut words = BTreeSet::new();
    for e in entries {
        let rank = match e.kind {
            Kind::Project if Some(e.name.as_str()) == project => 0,
            Kind::Machine => 1,
            Kind::Profile | Kind::Program | Kind::Project if distinctive(&e.name) => 2,
            _ => continue,
        };
        words.insert((rank, &e.name));
    }
    let mut out = String::new();
    let mut seen = BTreeSet::new();
    for (_, word) in words {
        if !seen.insert(word) || out.len() + word.len() + if out.is_empty() { 0 } else { 2 } > limit
        {
            continue;
        }
        if !out.is_empty() {
            out.push_str(", ");
        }
        out.push_str(word);
    }
    out
}

fn strong_match(edits: usize, len: usize, triggered: bool) -> bool {
    edits == 0 || len >= if triggered { 5 } else { 6 }
}

fn edit_budget(len: usize, triggered: bool) -> usize {
    match len {
        0..=3 => 0,
        8.. if triggered => 2,
        _ => 1,
    }
}

// Bounded Levenshtein distance over folded ASCII spellings. Exact Unicode
// matches have already been accepted.
// Spends `work` on every row it fills.
fn distance(a: &str, b: &str, max: usize, work: &mut usize) -> Option<usize> {
    if a == b {
        return Some(0);
    }
    if a.len().abs_diff(b.len()) > max
        || !a.is_ascii()
        || !b.is_ascii()
        || b.len() > NAME_DISTANCE_BYTES
    {
        return None;
    }
    let mut row = [0usize; NAME_DISTANCE_BYTES + 1];
    for (i, v) in row.iter_mut().enumerate().take(b.len() + 1) {
        *v = i;
    }
    for (i, x) in a.bytes().enumerate() {
        *work = work.saturating_sub(b.len());
        let mut diag = row[0];
        row[0] = i + 1;
        let mut best = row[0];
        for (j, y) in b.bytes().enumerate() {
            let old = row[j + 1];
            row[j + 1] = (old + 1).min(row[j] + 1).min(diag + usize::from(x != y));
            diag = old;
            best = best.min(row[j + 1]);
        }
        if best > max {
            return None;
        }
    }
    (row[b.len()] <= max).then_some(row[b.len()])
}

pub(super) struct Alias {
    entry: usize,
    key: String,
    clues: bool,
    distinct: bool,
    full: bool,
}
pub(super) type Aliases = HashMap<usize, Vec<Alias>>;
/// The spellings of `entries`, and whether every one fitted the limits. The
/// entries after the first that did not have none.
pub(super) fn aliases(entries: &[Entry]) -> (Aliases, bool) {
    let mut remaining = crate::limits::NAME_ALIASES;
    let mut bytes = crate::limits::NAME_ALIAS_BYTES;
    let mut map = HashMap::<usize, Vec<_>>::new();
    for (entry, e) in entries.iter().enumerate() {
        // One plain word is not enough to name a path. Rare words such as
        // watchdog are ordinary speech about code, and still file names.
        let is_path = matches!(e.kind, Kind::File | Kind::Folder);
        let mut add = |s: &str, clues, full| {
            remaining = remaining.checked_sub(1)?;
            bytes = bytes.checked_sub(s.len())?;
            let key = fold(s);
            if !key.is_empty() {
                map.entry(key.len()).or_default().push(Alias {
                    entry,
                    distinct: !common(&key) && !(is_path && s.chars().all(char::is_alphabetic)),
                    key,
                    clues,
                    full,
                });
            }
            Some(())
        };
        if !matches!(e.kind, Kind::File | Kind::Folder) {
            if add(&e.name, false, true).is_none() {
                return (map, false);
            }
            continue;
        }
        let path = Path::new(&e.name);
        let name = path
            .file_name()
            .and_then(|s| s.to_str())
            .unwrap_or_default();
        let stem = path.file_stem().and_then(|s| s.to_str()).unwrap_or(name);
        let ext = e.kind == Kind::File && name != stem;
        for start in std::iter::once(0).chain(e.name.match_indices('/').map(|(i, _)| i + 1)) {
            let suffix = &e.name[start..];
            let folder = suffix.contains('/');
            let plain = &suffix[..suffix.len() - name.len() + stem.len()];
            if add(suffix, folder || ext, true).is_none()
                || ext && add(plain, folder, false).is_none()
            {
                return (map, false);
            }
        }
    }
    (map, true)
}

pub(super) fn resolve(
    index: &Index,
    original: String,
    triggers: &[(String, Kind)],
    exists: impl Fn(&Entry) -> bool,
) -> ResultData {
    resolve_within(index, original, triggers, exists, crate::limits::NAME_WORK)
}

fn resolve_within(
    index: &Index,
    original: String,
    triggers: &[(String, Kind)],
    exists: impl Fn(&Entry) -> bool,
    mut work: usize,
) -> ResultData {
    let project = index.project.as_deref();
    let Ok(triggers) = TriggerSet::new(triggers) else {
        return ResultData::Unavailable;
    };
    if original.len() > MATCH_BYTES {
        return ResultData::Unavailable;
    }
    let words = tokens(&original)
        .map(|s| {
            let i = s.as_ptr() as usize - original.as_ptr() as usize;
            (i, i + s.len(), fold(s), spoken(s))
        })
        .collect::<Vec<_>>();
    if words.len() > MATCH_TOKENS {
        return ResultData::Unavailable;
    }
    let mut spans = Vec::new();
    let mut text = String::new();
    let (mut i, mut copied) = (0, 0);
    while i < words.len() {
        let trigger = |j: usize| triggers.get(&words[j].2);
        let kind = trigger(i);
        let from = i + usize::from(kind.is_some());
        let mut raw = String::new();
        let mut key = String::new();
        let mut chosen = None;
        // A literal path is one unit. Do not consume a matching prefix of
        // a missing file or silently change a named extension.
        let linked = |j: usize| {
            j + 1 < words.len()
                && original[words[j].1..words[j + 1].0]
                    .chars()
                    .all(|c| matches!(c, '.' | '/'))
        };
        if i > 0 && linked(i - 1) {
            i += 1;
            continue;
        }
        if from >= words.len() || kind.is_some() && linked(i) {
            i += 1;
            continue;
        }
        let prefix = &original[..words[from].0];
        let start = prefix.trim_end_matches(['.', '/']).len();
        for j in from..words.len().min(from + crate::limits::NAME_WORDS) {
            if j > from
                && (trigger(j).is_some() && !linked(j - 1)
                    || original[words[j - 1].1..words[j].0]
                        .contains([',', '!', '?', '\n', ':', ';']))
            {
                break;
            }
            raw.push_str(&words[j].2);
            key.push_str(&words[j].3);
            if words[j].3.is_empty() || linked(j) {
                continue;
            }
            let phrase = &original[start..words[j].1];
            let literal = phrase.contains(['.', '/']);
            let mut winner: Option<Winner<'_>> = None;
            let mut tied = false;
            let mut profile = false;
            let common_input = kind.is_none() && common(&raw);
            for query in std::iter::once(&raw).chain((key != raw).then_some(&key)) {
                let max = if literal {
                    0
                } else {
                    edit_budget(query.len(), kind.is_some())
                };
                for len in query.len().saturating_sub(max)..=query.len() + max {
                    for a in index.aliases.get(&len).into_iter().flatten() {
                        let e = &index.entries[a.entry];
                        // Charge rejected aliases too, but only for the steps
                        // taken. Assuming a full comparison for each would
                        // refuse ordinary sentences in ordinary checkouts.
                        if work == 0 {
                            return ResultData::Unavailable;
                        }
                        work -= 1;
                        if kind.is_some_and(|k| k != e.kind)
                            || kind.is_none() && !a.distinct && (!a.clues || j == from)
                        {
                            continue;
                        }
                        if max == 1 && edit_budget(a.key.len(), false) > 0 {
                            let mid = query.len() / 2;
                            let (left, right) = query.as_bytes().split_at(mid);
                            let bytes = a.key.as_bytes();
                            if !bytes.starts_with(left) && !bytes.ends_with(right) {
                                continue;
                            }
                        }
                        let Some(d) = distance(query, &a.key, max, &mut work) else {
                            continue;
                        };
                        if d > 0 && (common_input || literal || j > from && chosen.is_some()) {
                            continue;
                        }
                        if literal
                            && (!matches!(e.kind, Kind::File | Kind::Folder)
                                || !a.full
                                || !e.name.strip_suffix(phrase).is_some_and(|parent| {
                                    parent.is_empty() || parent.ends_with('/')
                                }))
                        {
                            continue;
                        }
                        let current = project.is_some() && e.project.as_deref() == project;
                        let changed = e.changed;
                        let strong = strong_match(d, query.len(), kind.is_some());
                        let rank = (d, !current, !a.full, !changed);
                        profile |= e.kind == Kind::Profile;
                        match winner {
                            Some((score, _, _)) if rank > score => {}
                            Some((score, _, best)) if rank == score => {
                                // Several suffixes can identify the same spelling.
                                tied |= e.name != best.name || e.project != best.project;
                            }
                            _ => {
                                winner = Some((rank, strong, e));
                                tied = false;
                            }
                        }
                    }
                }
            }
            if let Some((_, strong, best)) = winner {
                let replacement = (strong && !tied && exists(best)).then(|| best.name.clone());
                chosen = Some((
                    j,
                    Span {
                        start: u32::try_from(words[i].0.min(start)).expect("bounded input"),
                        end: u32::try_from(words[j].1).expect("bounded input"),
                        replacement,
                        profile,
                    },
                ));
            }
        }
        if let Some((end, span)) = chosen {
            if let Some(value) = &span.replacement {
                text.push_str(&original[copied..span.start as usize]);
                text.push_str(value);
                copied = span.end as usize;
            }
            spans.push(span);
            i = end + 1;
        } else {
            i += 1;
        }
    }
    text.push_str(&original[copied..]);
    ResultData::Match {
        original,
        text,
        spans,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn embedded_words_are_sorted_normalized_and_complete() {
        let mut previous = String::new();
        let mut count = 0;
        visit_words(|word| {
            assert!(previous.as_str() < word);
            assert_eq!(fold(word), word);
            word.clone_into(&mut previous);
            count += 1;
        });
        assert_eq!(count, 35_186);
        // FNV-1a pins the encoded records, including prefix choices.
        let mut digest = 0xcbf2_9ce4_8422_2325_u64;
        for &byte in super::super::common::WORDS {
            digest = (digest ^ u64::from(byte)).wrapping_mul(0x0100_0000_01b3);
        }
        assert_eq!(digest, 0x5e35_56fb_896c_e3e2);
    }

    fn fixture(entries: &[Entry]) -> Index {
        Index {
            entries: entries.to_vec(),
            aliases: aliases(entries).0,
            project: None,
            root: None,
            paths_incomplete: false,
        }
    }

    #[test]
    fn dense_collisions_refuse_the_whole_match_only_past_the_work_limit() {
        let entries = (0..5000)
            .map(|i| entry(&format!("{i}/collision.rs"), Kind::File))
            .collect::<Vec<_>>();
        let index = fixture(&entries);
        let heard = "please look at the writer again and fil collision rs then run the tests";
        let run = |work| resolve_within(&index, heard.into(), &triggers(), |_| true, work);
        assert!(matches!(run(100_000), ResultData::Unavailable));
        assert!(matches!(
            run(crate::limits::NAME_WORK / 10),
            ResultData::Match { .. }
        ));
    }

    #[test]
    fn aliases_past_the_limit_keep_the_names_before_them() {
        let long = format!("{}.rs", "a/".repeat(60) + &"b".repeat(4000));
        let mut entries = vec![entry("cowbell", Kind::Program)];
        entries.extend((0..100).map(|i| entry(&format!("{i}/{long}"), Kind::File)));
        let (map, complete) = aliases(&entries);
        assert!(!complete);
        assert!(map[&"cowbell".len()].iter().any(|a| a.key == "cowbell"));
    }

    fn entry(name: &str, kind: Kind) -> Entry {
        Entry {
            name: name.into(),
            kind,
            project: None,
            changed: false,
        }
    }
    fn run(e: &[Entry], s: &str) -> (String, Vec<Span>) {
        let ResultData::Match {
            original,
            text,
            spans,
        } = resolve(&fixture(e), s.into(), &triggers(), |_| true)
        else {
            panic!("match")
        };
        assert_eq!(s, original);
        (text, spans)
    }
    #[test]
    fn literal_components() {
        for (name, input) in [
            ("foo.rs", "file f.oo.rs"),
            ("foo.rs", "file foo.r.s"),
            ("a/bc.rs", "file ab/c.rs"),
            (".xyz987654", ".xyz987654"),
            ("foo.rs", "./foo.rs"),
        ] {
            assert_eq!(run(&[entry(name, Kind::File)], input).0, input);
        }
        let e = [entry("src/.xyz987654", Kind::File)];
        assert_eq!(run(&e, ".xyz987654").0, "src/.xyz987654");
        assert_eq!(run(&e, "file .xyz987654").0, "src/.xyz987654");
    }

    #[test]
    fn matching_limits() {
        for (len, plain, triggered) in [(3, 0, 0), (4, 1, 1), (7, 1, 1), (8, 1, 2)] {
            assert_eq!(edit_budget(len, false), plain);
            assert_eq!(edit_budget(len, true), triggered);
        }
        for (len, plain, triggered) in [(4, false, false), (5, false, true), (6, true, true)] {
            assert!(strong_match(0, len, false));
            assert_eq!(strong_match(1, len, false), plain);
            assert_eq!(strong_match(1, len, true), triggered);
        }
        let allowed = |s: String| {
            matches!(
                resolve(&fixture(&[]), s, &triggers(), |_| true),
                ResultData::Match { .. }
            )
        };
        assert!(allowed("a".repeat(MATCH_BYTES)));
        assert!(!allowed("a".repeat(MATCH_BYTES + 1)));
        assert!(allowed("a ".repeat(MATCH_TOKENS)));
        assert!(!allowed("a ".repeat(MATCH_TOKENS + 1)));
    }

    #[test]
    fn names_rules() {
        let e = [
            entry("paper/todo.md", Kind::File),
            entry("src/main.rs", Kind::File),
            entry("write-l4", Kind::Profile),
            entry("cowbell", Kind::Program),
            entry("hrafnar", Kind::Project),
        ];
        for (i, forms) in [
            (
                0,
                &[
                    "fil paper skråstrek todo punktum md",
                    "file todo markdown",
                    "paper todo",
                    "todo dot md",
                ][..],
            ),
            (1, &["main rust", "main rs"]),
            (
                2,
                &[
                    "write l4",
                    "write L 4",
                    "write-l fire",
                    "profil write l fourth",
                ],
            ),
            (3, &["cow bell", "cowbel"]),
            (4, &["Hrafnar"]),
        ] {
            for s in forms {
                assert_eq!(run(&e, s).0, e[i].name, "{s}");
            }
        }
        for name in [
            "web", "todo", "setup", "config", "review", "freedom", "scratch", "deploy",
        ] {
            assert!(run(&[entry(name, Kind::Project)], name).1.is_empty());
        }
        let path = [entry("src/watchdog.rs", Kind::File)];
        assert!(run(&path, "watchdog").1.is_empty());
        assert_eq!(run(&path, "fil watchdog").0, "src/watchdog.rs");
        assert_eq!(vocabulary(&e, Some("hrafnar"), 7), "hrafnar");
        assert_eq!(fold("Æ_ø-Å"), fold("ae oe aa"));
        assert_eq!(run(&e, "paper/todo.rs").0, "paper/todo.rs");
    }
    #[test]
    fn names_frequency_and_profile_evidence() {
        for name in [
            "straumr", "brokkr", "kvakk", "fylgja", "mogwai", "hrafnar", "cowbell",
        ] {
            assert!(distinctive(name), "{name}");
        }
        for name in [
            "settings",
            "message",
            "session",
            "command",
            "address",
            "config",
            "setup",
            "repo",
            "commit",
            "branch",
            "refactor",
            "innstillinger",
            "beskjed",
        ] {
            assert!(!distinctive(name), "{name}");
        }
        let e = [entry("messagx", Kind::Program)];
        assert_eq!(run(&e, "message").0, "message");
        assert_eq!(run(&e, "program message").0, "messagx");
        use super::super::named_profile;
        let names = ["write-l4".to_owned(), "write_l4".to_owned()];
        for form in ["write l4", "write L 4", "write-l fire"] {
            assert!(named_profile(form, "write-l4", names[..1].iter()));
            assert!(!named_profile(form, "write-l4", names.iter()));
        }
    }
    #[test]
    fn names_ties_and_context() {
        let mut e = [
            entry("a/main.rs", Kind::File),
            entry("b/main.rs", Kind::File),
        ];
        let (text, spans) = run(&e, "fil main rs");
        assert_eq!(text, "fil main rs");
        assert!(spans[0].replacement.is_none());
        e[1].changed = true;
        assert_eq!(run(&e, "fil main rs").0, "b/main.rs");
        assert_eq!(run(&e, "fil a main rs").0, "a/main.rs");
    }
}
