//! Pure token matching. Offsets always refer to the untouched input.
use shepr_protocol::names::*;
use std::{
    collections::{BTreeSet, HashMap},
    path::Path,
};

fn fold(s: &str) -> String {
    s.to_lowercase()
        .replace('æ', "ae")
        .replace('ø', "oe")
        .replace('å', "aa")
        .chars()
        .filter(|c| c.is_alphanumeric())
        .collect()
}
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
fn common(key: &str) -> bool {
    static WORDS: std::sync::OnceLock<std::collections::HashSet<String>> =
        std::sync::OnceLock::new();
    WORDS
        .get_or_init(|| {
            let mut words = std::collections::HashSet::new();
            let mut word = String::new();
            let mut bytes = super::common::WORDS;
            while let Some((&prefix, rest)) = bytes.split_first() {
                let end = rest.iter().position(|b| *b < 32).unwrap_or(rest.len());
                word.truncate(usize::from(prefix));
                word.push_str(std::str::from_utf8(&rest[..end]).expect("embedded word"));
                words.insert(word.clone());
                bytes = &rest[end..];
            }
            words
        })
        .contains(key)
}

pub(super) fn distinctive(name: &str) -> bool {
    let key = fold(name);
    !key.is_empty() && !common(&key)
}

// Authorization uses exact speech equivalents only. Count collisions across
// all harnesses before considering which one the proposed start requested.
pub(crate) fn named_profile<'a>(
    order: &str,
    requested: &str,
    names: impl Iterator<Item = &'a String>,
) -> bool {
    let keys: Vec<_> = names.map(|n| (n, fold(n))).collect();
    let words: Vec<_> = order
        .split(|c: char| !c.is_alphanumeric() && c != '-' && c != '_')
        .filter(|s| !s.is_empty())
        .map(|s| (fold(s), spoken(s)))
        .collect();
    let mut found = BTreeSet::new();
    let mut i = 0;
    while i < words.len() {
        let mut raw = String::new();
        let mut key = String::new();
        let mut best = None;
        for (j, (a, b)) in words
            .iter()
            .enumerate()
            .skip(i)
            .take(crate::limits::NAME_WORDS)
        {
            raw.push_str(a);
            key.push_str(b);
            let mut matches = keys.iter().filter(|(_, k)| *k == raw || *k == key);
            if let Some((name, _)) = matches.next() {
                best = Some((j, name, matches.next().is_none()));
            }
        }
        if let Some((end, name, unique)) = best {
            if !unique {
                return false;
            }
            found.insert(name.as_str());
            i = end + 1;
        } else {
            i += 1;
        }
    }
    found.len() == 1 && found.contains(requested)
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

// Bounded Levenshtein distance over folded ASCII spellings. Exact Unicode
// matches have already been accepted.
fn distance(a: &str, b: &str, max: usize) -> Option<usize> {
    if a == b {
        return Some(0);
    }
    if a.len().abs_diff(b.len()) > max || !a.is_ascii() || !b.is_ascii() || b.len() > 64 {
        return None;
    }
    let mut row = [0usize; 65];
    for (i, v) in row.iter_mut().enumerate().take(b.len() + 1) {
        *v = i;
    }
    for (i, x) in a.bytes().enumerate() {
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
pub(super) fn aliases(entries: &[Entry]) -> Aliases {
    let mut map = HashMap::<usize, Vec<_>>::new();
    for (entry, e) in entries.iter().enumerate() {
        // Deployments describe projects. They supply no additional spelling.
        if e.kind == Kind::Deployment {
            continue;
        }
        // One plain word is not enough to name a path. Rare words such as
        // watchdog are ordinary speech about code, and still file names.
        let is_path = matches!(e.kind, Kind::File | Kind::Folder);
        let mut add = |s: &str, clues, full| {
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
        };
        if !matches!(e.kind, Kind::File | Kind::Folder) {
            add(&e.name, false, true);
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
            add(suffix, folder || ext, true);
            if ext {
                add(
                    &suffix[..suffix.len() - name.len() + stem.len()],
                    folder,
                    false,
                );
            }
        }
    }
    map
}

pub(super) fn resolve(
    entries: &[Entry],
    aliases: &Aliases,
    project: Option<&str>,
    original: String,
    triggers: &[(String, Kind)],
    exists: impl Fn(&Entry) -> bool,
) -> ResultData {
    if original.len() > 8192 || triggers.len() > 64 {
        return ResultData::Unavailable;
    }
    let words = original
        .split(|c: char| !c.is_alphanumeric() && c != '-' && c != '_')
        .filter(|s| !s.is_empty())
        .map(|s| {
            let i = s.as_ptr() as usize - original.as_ptr() as usize;
            (i, i + s.len(), fold(s), spoken(s))
        })
        .collect::<Vec<_>>();
    if words.len() > 256 {
        return ResultData::Unavailable;
    }
    let triggers = triggers
        .iter()
        .map(|(word, k)| (fold(word), *k))
        .collect::<Vec<_>>();
    let mut spans = Vec::new();
    let mut text = String::new();
    let (mut i, mut copied) = (0, 0);
    while i < words.len() {
        let trigger = |j: usize| {
            triggers
                .iter()
                .find(|(t, _)| *t == words[j].2)
                .map(|(_, k)| *k)
        };
        let kind = trigger(i);
        let from = i + usize::from(kind.is_some());
        let mut raw = String::new();
        let mut key = String::new();
        let mut chosen = None;
        // A literal path is one unit. Do not consume a matching prefix of
        // a missing file or silently change a named extension.
        let linked = |j: usize| {
            j + 1 < words.len() && matches!(&original[words[j].1..words[j + 1].0], "." | "/")
        };
        if i > 0 && linked(i - 1) {
            i += 1;
            continue;
        }
        for j in from..words.len().min(from + crate::limits::NAME_WORDS) {
            if j > from
                && (trigger(j).is_some()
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
            let literal = original[words[from].0..words[j].1].contains(['.', '/']);
            let mut hits = Vec::new();
            let common_input = kind.is_none() && common(&raw);
            for query in std::iter::once(&raw).chain((key != raw).then_some(&key)) {
                let max = if query.len() >= 8 && kind.is_some() {
                    2
                } else {
                    usize::from(query.len() >= 4)
                };
                for len in query.len().saturating_sub(max)..=query.len() + max {
                    for a in aliases.get(&len).into_iter().flatten() {
                        let e = &entries[a.entry];
                        if kind.is_some_and(|k| k != e.kind)
                            || kind.is_none() && !a.distinct && (!a.clues || j == from)
                        {
                            continue;
                        }
                        if max <= 1 && query.len() >= 4 && a.key.len() >= 4 {
                            let mid = query.len() / 2;
                            let (left, right) = query.as_bytes().split_at(mid);
                            let bytes = a.key.as_bytes();
                            if !bytes.starts_with(left) && !bytes.ends_with(right) {
                                continue;
                            }
                        }
                        let Some(d) = distance(query, &a.key, max) else {
                            continue;
                        };
                        if d > 0 && (common_input || literal || j > from && chosen.is_some()) {
                            continue;
                        }
                        if literal && (!matches!(e.kind, Kind::File | Kind::Folder) || !a.full) {
                            continue;
                        }
                        let current = project.is_some() && e.project.as_deref() == project;
                        let changed = matches!(e.details, Details::Path { changed: true });
                        let strong = d == 0 || query.len() >= if kind.is_some() { 5 } else { 6 };
                        let rank = (d, !current, !a.full, !changed);
                        let clue = if a.clues {
                            "path or type"
                        } else if kind.is_some() {
                            "trigger"
                        } else {
                            "distinctive spelling"
                        };
                        hits.push((
                            rank,
                            strong,
                            e,
                            format!(
                                "{clue}, {d} edits{}{}",
                                if current { ", current project" } else { "" },
                                if changed { ", changed" } else { "" }
                            ),
                        ));
                    }
                }
            }
            hits.sort_by_key(|(score, _, e, _)| (*score, &e.name, &e.project));
            let mut seen = BTreeSet::new();
            hits.retain(|(_, _, e, _)| seen.insert((&e.name, &e.project)));
            if let Some((score, strong, best, _)) = hits.first() {
                let unique = hits.get(1).is_none_or(|h| h.0 != *score);
                let replacement = (*strong && unique && exists(best)).then(|| best.name.clone());
                let candidates = hits
                    .into_iter()
                    .take(crate::limits::NAME_CANDIDATES)
                    .map(|(_, _, e, reason)| Candidate {
                        name: e.name.clone(),
                        kind: e.kind,
                        project: e.project.clone(),
                        reason,
                    })
                    .collect();
                chosen = Some((
                    j,
                    Span {
                        start: u32::try_from(words[i].0).expect("bounded input"),
                        end: u32::try_from(words[j].1).expect("bounded input"),
                        replacement,
                        candidates,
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
    fn entry(name: &str, kind: Kind) -> Entry {
        Entry {
            name: name.into(),
            kind,
            project: None,
            details: Details::Path { changed: false },
        }
    }
    fn run(e: &[Entry], s: &str) -> (String, Vec<Span>) {
        let ResultData::Match {
            original,
            text,
            spans,
        } = resolve(e, &aliases(e), None, s.into(), &triggers(), |_| true)
        else {
            panic!("match")
        };
        assert_eq!(s, original);
        (text, spans)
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
        assert_eq!(spans[0].candidates.len(), 2);
        assert!(spans[0].replacement.is_none());
        e[1].details = Details::Path { changed: true };
        assert_eq!(run(&e, "fil main rs").0, "b/main.rs");
        assert_eq!(run(&e, "fil a main rs").0, "a/main.rs");
    }
}
