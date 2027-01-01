//! Evidence for Master starts. Correction aliases and edit distance have no
//! authority here. In particular, "to" in an English order is a preposition.
use crate::limits::NAME_WORDS;
use shepr_protocol::names::tokens;
use std::collections::BTreeSet;

fn spelling(word: &str) -> &str {
    match word {
        "zero" => "0",
        "one" => "1",
        "two" => "2",
        "three" | "tre" => "3",
        "four" | "fire" | "fourth" | "fjerde" => "4",
        "five" | "fem" => "5",
        "six" | "seks" => "6",
        "seven" | "sju" | "syv" => "7",
        "eight" | "åtte" => "8",
        "nine" | "ni" => "9",
        "ten" | "ti" => "10",
        "eleven" | "elleve" => "11",
        "twelve" | "tolv" => "12",
        "ell" => "l",
        "em" => "m",
        "eff" => "f",
        "ess" => "s",
        "dee" => "d",
        "bee" => "b",
        "kay" => "k",
        "eks" => "x",
        _ => word,
    }
}

// Preserve word boundaries. Only a letter followed by digits may be
// spoken as two parts of one component (L4 or L 4).
fn parts(word: &str) -> impl Iterator<Item = &str> {
    word.split(['-', '_']).flat_map(|part| {
        let split = part.starts_with(|c: char| c.is_ascii_alphabetic())
            && part.len() > 1
            && part.as_bytes()[1..].iter().all(u8::is_ascii_digit);
        let (head, tail) = part.split_at(if split { 1 } else { part.len() });
        std::iter::once(head).chain(split.then_some(tail))
    })
}

pub(super) fn named_profile<'a>(
    order: &str,
    requested: &str,
    names: impl Iterator<Item = &'a String>,
) -> bool {
    let keys: Vec<_> = names
        .map(|n| (n, parts(n).map(str::to_lowercase).collect::<Vec<_>>()))
        .collect();
    let words: Vec<_> = tokens(order)
        .map(|word| {
            let start = word.as_ptr() as usize - order.as_ptr() as usize;
            (start, start + word.len(), word.to_lowercase())
        })
        .collect();
    let mut found = BTreeSet::new();
    let mut i = 0;
    while i < words.len() {
        let mut raw = Vec::new();
        let mut spoken = Vec::new();
        let mut best = None;
        for (j, (start, _, word)) in words.iter().enumerate().skip(i).take(NAME_WORDS) {
            if j > i
                && !order[words[j - 1].1..*start]
                    .chars()
                    .all(|c| matches!(c, ' ' | '\t'))
            {
                break;
            }
            if word.split(['-', '_']).any(str::is_empty) {
                break;
            }
            raw.extend(parts(word));
            spoken.extend(parts(word).map(spelling));
            let mut matches = keys.iter().filter(|(_, key)| {
                key.iter().map(String::as_str).eq(raw.iter().copied())
                    || key.iter().map(String::as_str).eq(spoken.iter().copied())
            });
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

#[test]
fn profile_evidence_is_one_phrase() {
    for (name, order) in [
        ("read-only", "Check the read. Only report failures."),
        ("read-only", "read, only"),
        ("read-only", "read\nonly"),
        ("read-only", "rea donly"),
        ("write-2", "write to disk"),
        ("write-2", "write slash two"),
        ("write-rs", "write rust"),
        ("write-l4", "write l 5"),
    ] {
        assert!(
            !named_profile(order, name, [name.to_owned()].iter()),
            "{order}"
        );
    }
    let names = ["write-l4".to_owned(), "read-only".to_owned()];
    assert!(named_profile(
        "use write ell four.",
        "write-l4",
        names.iter()
    ));
    assert!(!named_profile(
        "read only or write L 4",
        "write-l4",
        names.iter()
    ));
}

#[test]
fn spoken_profile_must_be_unique() {
    let names = ["write-l4".to_owned(), "write_l4".to_owned()];
    for form in ["write l4", "write L 4", "write-l fire"] {
        assert!(named_profile(form, "write-l4", names[..1].iter()));
        assert!(!named_profile(form, "write-l4", names.iter()));
    }
}
