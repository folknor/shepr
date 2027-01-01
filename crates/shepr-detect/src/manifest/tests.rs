use super::*;
use shepr_vt::{Progress, ProgressState};

fn explain_loaded_manifest(
    agent: Agent,
    input: DetectionInput<'_>,
    loaded: &CompiledManifest,
) -> DetectionExplain {
    explain_with_manifest(agent, input, Some(loaded))
}

// Synthetic manifests use the Codex label; behavior tests supply their own rules.
fn local_manifest(state: &str, contains: &str) -> String {
    format!(
        r#"
id = "codex"
fallback = "unknown"

[[rules]]
id = "test"
state = "{state}"
contains = ["{contains}"]
"#
    )
}

fn rules_manifest(rules: &str) -> String {
    format!(
        r#"
id = "codex"

{rules}
"#
    )
}

/// A synthetic manifest compiled in memory and evaluated directly, so rule
/// behaviour tests never read or change the process-wide bundled set that
/// other tests in the same process see.
struct TestManifests {
    loaded: CompiledManifest,
}

impl TestManifests {
    fn new(content: &str) -> Self {
        Self {
            loaded: parse_manifest(content).expect("test precondition"),
        }
    }

    fn explain(&self, agent: Agent, screen: &str) -> DetectionExplain {
        self.explain_input(agent, screen_input(screen))
    }

    fn explain_input(&self, agent: Agent, input: DetectionInput<'_>) -> DetectionExplain {
        explain_with_manifest(agent, input, Some(&self.loaded))
    }

    fn detect(&self, screen: &str) -> AgentDetection {
        self.detect_input(screen_input(screen))
    }

    fn detect_input(&self, input: DetectionInput<'_>) -> AgentDetection {
        detect_with_manifest(input, Some(&self.loaded))
    }
}

fn screen_input(screen: &str) -> DetectionInput<'_> {
    DetectionInput {
        screen,
        osc_title: None,
        osc_progress: None,
    }
}

fn synthetic_loaded(rules: &str) -> CompiledManifest {
    parse_manifest(&rules_manifest(rules)).expect("test precondition")
}

fn compiled_rule<'a>(manifest: &'a CompiledManifest, id: &str) -> &'a CompiledRule {
    manifest
        .rules
        .iter()
        .find(|rule| rule.id == id)
        .expect("test rule exists")
}

fn compiled_rule_matches_screen(
    manifest: &CompiledManifest,
    rule_id: &str,
    input: DetectionInput<'_>,
) -> bool {
    let rule = compiled_rule(manifest, rule_id);
    let mut texts = RegionTexts::new(input);
    compiled_rule_matches(rule, &manifest.regions, &mut texts)
}

fn compiled_gate_matches_screen(
    manifest: &CompiledManifest,
    gate: &CompiledGate,
    input: DetectionInput<'_>,
) -> bool {
    fn collect_regions(gate: &CompiledGate, regions: &mut Vec<usize>) {
        if !regions.contains(&gate.region) {
            regions.push(gate.region);
        }
        for nested in gate.all.iter().chain(&gate.any).chain(&gate.not_gate) {
            collect_regions(nested, regions);
        }
    }

    let mut indices = Vec::new();
    collect_regions(gate, &mut indices);
    let mut texts = RegionTexts::new(input);
    texts.prepare(&manifest.regions, &indices);
    compiled_gate_matches(gate, &texts)
}

fn literal_gate_manifest(region: &str, matcher_fields: &str) -> CompiledManifest {
    synthetic_loaded(&format!(
        r#"
[[rules]]
id = "legacy"
state = "working"
region = "{region}"
{matcher_fields}
"#
    ))
}

fn assert_gate_equivalent(
    actual_manifest: &CompiledManifest,
    actual: &CompiledGate,
    legacy_manifest: &CompiledManifest,
    inputs: &[&str],
) {
    let legacy = &compiled_rule(legacy_manifest, "legacy").gate;
    for screen in inputs {
        let input = screen_input(screen);
        assert_eq!(
            compiled_gate_matches_screen(actual_manifest, actual, input),
            compiled_gate_matches_screen(legacy_manifest, legacy, input),
            "screen={screen:?}"
        );
    }
}

#[test]
fn priority_ordered_detection_agrees_with_full_explain() {
    let manifests = TestManifests::new(&rules_manifest(
        r#"
[[rules]]
id = "first_tie"
state = "idle"
priority = 5
contains = ["shared"]

[[rules]]
id = "second_tie"
state = "working"
priority = 5
contains = ["shared"]

[[rules]]
id = "high"
state = "blocked"
priority = 50
region = "bottom_non_empty_lines(1)"
contains = ["HIGH"]

[[rules]]
id = "low"
state = "working"
priority = -3
regex = ['low']
"#,
    ));
    for screen in [
        "shared",
        "shared\nhigh",
        "high\nshared",
        "low",
        "nothing",
        "",
        "low shared",
    ] {
        let input = screen_input(screen);
        let detected = manifests.detect_input(input);
        let explained = manifests.explain_input(Agent::Codex, input);
        assert_eq!(detected, explained.verdict, "screen={screen:?}");
    }
    let tied = manifests.explain(Agent::Codex, "shared");
    assert_eq!(
        tied.matched_rule.map(|rule| rule.id).as_deref(),
        Some("first_tie"),
        "manifest order breaks equal-priority ties"
    );
    let higher_priority_input = screen_input("shared\nhigh");
    let higher_priority = manifests.explain_input(Agent::Codex, higher_priority_input);
    assert_eq!(
        higher_priority
            .matched_rule
            .as_ref()
            .map(|rule| rule.id.as_str()),
        Some("high")
    );
    assert_eq!(
        manifests.detect_input(higher_priority_input),
        AgentDetection::State(Detection::Blocked { visible: false }),
        "production detection must honor priority order"
    );
    assert_eq!(
        higher_priority.evaluated_rules[2].evidence.contains,
        vec!["HIGH".to_string()]
    );
}

#[test]
fn distinct_regions_are_interned_and_contains_needles_are_prepared_at_load() {
    let loaded = synthetic_loaded(
        r#"
[[rules]]
id = "a"
state = "idle"
region = "bottom_non_empty_lines(2)"
regex = ['x']

[[rules]]
id = "b"
state = "working"
region = "bottom_non_empty_lines(2)"
contains = ["y"]

[[rules]]
id = "c"
state = "blocked"
regex = ['z']
"#,
    );
    assert_eq!(loaded.regions.len(), 2);
    assert_eq!(loaded.rules[0].region_index, loaded.rules[1].region_index);
    let bottom = &loaded.regions[loaded.rules[0].region_index];
    let whole = &loaded.regions[loaded.rules[2].region_index];
    assert_eq!(bottom.spec, RegionSpec::BottomNonEmptyLines(2));
    assert_eq!(whole.spec, RegionSpec::WholeRecent);
    let contains = &loaded.rules[1].gate.contains[0];
    assert!(contains.matches("Y"));
    assert!(!contains.matches("x"));
}

#[test]
fn contains_matches_keep_unicode_lowercase_semantics() {
    for (text, needle) in [
        ("İstanbul", "İSTANBUL"),
        ("STRAẞE", "straße"),
        ("ΟΣ", "ος"),
        ("Kelvin", "kelvin"),
        ("\u{039F}\u{03A3}", "\u{03BF}\u{03C3}"),
        ("\u{03A3}\u{0391}", "\u{03C3}\u{03B1}"),
        ("\u{03A3}\u{0391}", "\u{03C2}\u{03B1}"),
        ("\u{0391} \u{03A3}", "\u{03C3}"),
        ("\u{0391}\u{03A3}'.", "\u{03C2}'"),
        ("\u{0391}\u{03A3}'\u{0392}", "\u{03C3}'\u{03B2}"),
        ("\u{212A}elvin", "kelvin"),
        ("Esc TO\nInterrupt", "to\ninterrupt"),
        ("Esc TO\r\nInterrupt", "to\ninterrupt"),
        ("aaab", "aab"),
        ("ABABAC", "abac"),
        ("anything", ""),
    ] {
        let expected = text.to_lowercase().contains(&needle.to_lowercase());
        let compiled = CompiledContains::new(needle).expect("Unicode property regexes compile");
        assert_eq!(
            compiled.matches(text),
            expected,
            "{text:?} contains {needle:?}"
        );
    }
}

#[test]
fn gate_region_reads_a_different_input_than_its_rule() {
    let manifests = TestManifests::new(&rules_manifest(
        r#"
[[rules]]
id = "title_working"
state = "working"
priority = 10
region = "osc_title"
regex = ['^spin ']
not = [
  { region = "bottom_non_empty_lines(2)", contains = ["esc to cancel"], any = [
    { contains = ["do you want to proceed?"] },
  ] },
]
"#,
    ));
    let working = DetectionInput {
        screen: "output\nesc to interrupt",
        osc_title: Some("spin task"),
        osc_progress: None,
    };
    assert_eq!(
        manifests.detect_input(working),
        AgentDetection::State(Detection::Working)
    );
    let dialog = DetectionInput {
        screen: "Do you want to proceed?\nEsc to cancel",
        osc_title: Some("spin task"),
        osc_progress: None,
    };
    // The gate excludes the rule, so nothing matches and the manifest's
    // fallback verdict stands.
    let gated = manifests.explain_input(Agent::Codex, dialog);
    assert!(gated.matched_rule.is_none());
    assert_eq!(manifests.detect_input(dialog), gated.verdict);
    assert_ne!(
        manifests.detect_input(dialog),
        AgentDetection::State(Detection::Working)
    );
    let stale_dialog = DetectionInput {
        screen: "Do you want to proceed?\nEsc to cancel\nlater output\nmore output",
        osc_title: Some("spin task"),
        osc_progress: None,
    };
    assert_eq!(
        manifests.detect_input(stale_dialog),
        AgentDetection::State(Detection::Working)
    );
    assert!(
        parse_manifest(&rules_manifest(
            r#"
[[rules]]
id = "bad_gate_region"
state = "working"
contains = ["x"]
all = [{ region = "bottom_lines", contains = ["y"] }]
"#
        ))
        .is_err()
    );
}

fn bundled_loaded(agent: Agent) -> CompiledManifest {
    bundled_manifest(agent).expect("test precondition")
}

fn named_class_matches(matcher: &str, class: &str, text: &str) -> bool {
    let source = format!(
        "id = \"codex\"\n\n[[rules]]\nid = \"named_class\"\nstate = \"working\"\n{matcher} = ['^{class}$']\n"
    );
    TestManifests::new(&source).detect(text).state() == AgentState::Working
}

#[test]
fn named_manifest_regex_classes_preserve_their_intended_glyph_sets() {
    for matcher in ["regex", "line_regex"] {
        assert!(named_class_matches(matcher, "{spinner}", "\u{2801}"));
        assert!(named_class_matches(matcher, "{spinner}", "\u{28FF}"));
        assert!(!named_class_matches(matcher, "{spinner}", "\u{2800}"));
        assert!(named_class_matches(
            matcher,
            "{spinner_run}",
            "\u{2800}\u{2801}"
        ));
        assert!(named_class_matches(matcher, "{spinner_run}", "\u{28FF}"));
        assert!(!named_class_matches(
            matcher,
            "{spinner_run}",
            "\u{2800}\u{2800}"
        ));
    }
    for frame in "⠋⠙⠹⠸⠼⠴⠦⠧⠇⠏".chars() {
        assert!(named_class_matches(
            "regex",
            "{dots_spinner}",
            &frame.to_string()
        ));
    }
    assert!(!named_class_matches("regex", "{dots_spinner}", "\u{2801}"));

    assert!(named_class_matches(
        "regex",
        "{claude_live_glyph}",
        "\u{2733}"
    ));
    assert!(named_class_matches("regex", "{claude_live_glyph}", "*"));
    assert!(!named_class_matches("regex", "{claude_live_glyph}", "◐"));
    assert!(named_class_matches(
        "regex",
        "{claude_background_glyph}",
        "*"
    ));
    assert!(!named_class_matches(
        "regex",
        "{claude_background_glyph}",
        "\u{2733}"
    ));
}

#[test]
fn bundled_manifests_do_not_spell_braille_ranges_directly() {
    // One Braille codepoint in any spelling a manifest pattern can carry: a
    // regex `\x{28..}`, `\u{28..}` or `\u28..` escape, or the literal glyph.
    let braille = r"(?:\\x\{28[0-9A-Fa-f]{2}\}|\\u\{28[0-9A-Fa-f]{2}\}|\\u28[0-9A-Fa-f]{2}|[\x{2800}-\x{28FF}])";
    let raw_braille_range =
        Regex::new(&format!(r"{braille}\s*-\s*{braille}")).expect("lint expression compiles");
    for spelling in [
        r"[\x{2800}-\x{28FF}]",
        r"[\x{2801}-\x{28ff}]",
        concat!("[", "\\", "u2800-", "\\", "u28FF]"),
        r"[\u{2800}-\u{28FF}]",
        "[\u{2801}-\u{28FF}]",
    ] {
        assert!(raw_braille_range.is_match(spelling), "{spelling}");
    }

    for agent in Agent::all() {
        let Some(source) = bundled_manifest_source(agent) else {
            continue;
        };
        assert!(
            !raw_braille_range.is_match(source),
            "{} manifest contains a raw Braille range",
            agent.label()
        );
    }
}

fn collect_osc_progress_regexes<'a>(
    gate: &'a CompiledGate,
    regions: &[CompiledRegion],
    patterns: &mut Vec<(&'a str, &'a Regex)>,
) {
    if regions[gate.region].spec == RegionSpec::OscProgress {
        patterns.extend(gate.regex.iter().map(|regex| ("regex", regex)));
        patterns.extend(gate.line_regex.iter().map(|regex| ("line_regex", regex)));
    }
    for nested in gate.all.iter().chain(&gate.any).chain(&gate.not_gate) {
        collect_osc_progress_regexes(nested, regions, patterns);
    }
}

#[test]
fn bundled_osc_progress_regexes_match_progress_display_output() {
    let mut progress_spellings = Vec::new();
    for state in [
        ProgressState::Remove,
        ProgressState::Normal,
        ProgressState::Error,
        ProgressState::Indeterminate,
        ProgressState::Paused,
    ] {
        for percent in [None, Some(0)] {
            progress_spellings.push(Progress { state, percent }.to_string());
        }
    }

    let mut checked = 0;
    for agent in Agent::all() {
        let Some(source) = bundled_manifest_source(agent) else {
            continue;
        };
        let manifest = parse_bundled_manifest(agent.label(), source)
            .unwrap_or_else(|error| panic!("bundled {} manifest: {error}", agent.label()));
        for rule in &manifest.rules {
            let mut patterns = Vec::new();
            collect_osc_progress_regexes(&rule.gate, &manifest.regions, &mut patterns);
            for (kind, regex) in patterns {
                checked += 1;
                assert!(
                    progress_spellings
                        .iter()
                        .any(|spelling| regex.is_match(spelling)),
                    "{} rule {} {kind} {:?} matches no shepr-vt Progress display output",
                    agent.label(),
                    rule.id,
                    regex.as_str()
                );
            }
        }
    }
    assert!(checked > 0, "bundled OSC progress matchers are present");
}

#[test]
fn claude_title_spinner_stands_down_while_a_permission_dialog_is_live() {
    let claude = bundled_loaded(Agent::Claude);
    let spinner = DetectionInput {
        screen: "some output\n* Thinking\u{2026} (3s · esc to interrupt)\n",
        osc_title: Some("\u{2810} Claude Code"),
        osc_progress: None,
    };
    let working = explain_loaded_manifest(Agent::Claude, spinner, &claude);
    assert_eq!(working.verdict.state(), AgentState::Working);
    assert_eq!(
        working.matched_rule.map(|rule| rule.id).as_deref(),
        Some("osc_title_working")
    );

    let dialog = DetectionInput {
        screen: "Bash command\n  rm -rf build\nDo you want to proceed?\n 1. Yes\n  2. No\nEsc to cancel\n",
        osc_title: Some("\u{2810} Claude Code"),
        osc_progress: None,
    };
    let blocked = explain_loaded_manifest(Agent::Claude, dialog, &claude);
    assert_eq!(blocked.verdict.state(), AgentState::Blocked, "{blocked:?}");
}

#[test]
fn codex_title_idle_needs_a_title_without_spinner_or_action_required() {
    let codex = bundled_loaded(Agent::Codex);
    for (title, state, rule) in [
        ("shepr", AgentState::Idle, Some("osc_title_idle")),
        (
            "\u{280b} shepr",
            AgentState::Working,
            Some("osc_title_working"),
        ),
        (
            "Action Required",
            AgentState::Blocked,
            Some("osc_title_blocked"),
        ),
    ] {
        let input = DetectionInput {
            screen: "ordinary prompt text\n",
            osc_title: Some(title),
            osc_progress: None,
        };
        let result = explain_loaded_manifest(Agent::Codex, input, &codex);
        assert_eq!(result.verdict.state(), state, "{title}: {result:?}");
        assert_eq!(
            result.matched_rule.map(|matched| matched.id).as_deref(),
            rule,
            "{title}"
        );
    }
    let no_title = explain_loaded_manifest(Agent::Codex, screen_input("ordinary\n"), &codex);
    assert!(no_title.matched_rule.is_none(), "{no_title:?}");
}

#[test]
fn codex_trust_dialog_matches_old_and_new_wording() {
    let codex = bundled_loaded(Agent::Codex);
    for screen in [
        "> You are in /home/me/project\n\n  Do you trust the contents of this directory?\n",
        "Folder access\n\nTrust this folder?\nCodex can read, edit, and run files here\n\n  Trust and continue\n",
        "Folder access\n\nTrust this folder?\nCodex can read, edit, and run files here\n\n  enter continue\n",
    ] {
        let result = explain_loaded_manifest(Agent::Codex, screen_input(screen), &codex);
        assert_eq!(result.verdict.state(), AgentState::Blocked, "{screen}");
        assert_eq!(
            result.matched_rule.map(|matched| matched.id).as_deref(),
            Some("trust_directory"),
            "{screen}"
        );
    }
    let missing_controls = explain_loaded_manifest(
        Agent::Codex,
        screen_input(
            "Folder access\n\nTrust this folder?\nCodex can read, edit, and run files here\n",
        ),
        &codex,
    );
    assert_ne!(missing_controls.verdict.state(), AgentState::Blocked);
}

#[test]
fn codex_update_prompt_matches_legacy_dialog_and_shared_picker() {
    let codex = bundled_loaded(Agent::Codex);
    for screen in [
        "  Update available! 0.150.0 -> 0.151.0\n\n  1. Update now\n  2. Skip\n  3. Skip until next version\n\n  Press enter to continue\n",
        "  Update available · 0.158.0 -> 0.159.0\n\n  › Update now\n    Skip\n\n  enter continue · esc skip\n",
        // The choices scrolled out of a short viewport; both gates remain.
        "  Update available · 0.158.0 -> 0.159.0\n  enter continue · esc skip\n",
    ] {
        let result = explain_loaded_manifest(Agent::Codex, screen_input(screen), &codex);
        assert_eq!(result.verdict.state(), AgentState::Blocked, "{screen}");
        assert_eq!(
            result.matched_rule.map(|matched| matched.id).as_deref(),
            Some("startup_update"),
            "{screen}"
        );
    }
    for screen in [
        // A gate of one form with the other form's footer.
        "  Update available! 0.150.0 -> 0.151.0\n  Update now\n  enter continue · esc skip\n",
        // The picker's footer alone, its heading alone, or newer output below.
        "  enter continue · esc skip\n",
        "  Update available · 0.158.0 -> 0.159.0\n",
        "  Update available · 0.158.0 -> 0.159.0\n  enter continue · esc skip\n  newer output\n",
    ] {
        let result = explain_loaded_manifest(Agent::Codex, screen_input(screen), &codex);
        assert_ne!(
            result.matched_rule.map(|matched| matched.id).as_deref(),
            Some("startup_update"),
            "{screen}"
        );
    }
}

#[test]
fn claude_blocked_form_above_a_named_session_divider_is_blocked() {
    let claude = bundled_loaded(Agent::Claude);
    let form = "Which approach?\n  1. Rewrite\n  2. Patch\n\nEnter to select · ↑/↓ to navigate · Esc to cancel\n";
    for tail in [
        "──────── my-session ──\n",
        "──────── my-session ──\n  3 tasks (1 done, 1 in progress, 1 open)\n  ◼ Port rules\n  ◻ Write tests\n  \u{2714} Read diff\n",
        "──────── my-session ──\n  5 tasks (1 done, 4 open)\n  ◻ One\n  \u{2714} Two\n  \u{2026} +3 pending\n",
    ] {
        let screen = format!("older output\n{form}{tail}");
        let result = explain_loaded_manifest(Agent::Claude, screen_input(&screen), &claude);
        assert_eq!(result.verdict.state(), AgentState::Blocked, "{screen}");
        assert_eq!(
            result.matched_rule.map(|matched| matched.id).as_deref(),
            Some("live_blocked_form_named_session"),
            "{screen}"
        );
    }
    for later in [
        "──────── my-session ──\nnewer output\n",
        "──────── my-session ──\n  3 tasks (1 done, 1 in progress, 1 open)\n  ◼ Port rules\n  working on it\u{2026}\n",
        "──────── my-session ──\n  \u{2026} +2 pending\n",
    ] {
        let screen = format!("older output\n{form}{later}");
        let result = explain_loaded_manifest(Agent::Claude, screen_input(&screen), &claude);
        assert_ne!(
            result.matched_rule.map(|matched| matched.id).as_deref(),
            Some("live_blocked_form_named_session"),
            "{screen}"
        );
    }
}

// The bottom of a live Claude pane whose main turn has ended while one
// background subagent runs, as captured; the transcript line above the prompt
// box is the history of launching it.
const CLAUDE_BACKGROUND_AGENT_RUNNING: &str = "\
● Agent(Scout the flaky tests) Sonnet 5.5
  ⎿  Backgrounded agent (↓ to manage · ctrl+o to expand)

● The SHEPR_PANE_ID for this session is w3:pY.

──────────────────────────────────────────────────────────────────────────────────────────
\u{276f}
──────────────────────────────────────────────────────────────────────────────────────────
  ⏵⏵ don't ask on · 1 shell · ↓ to manage

  ● main
  ◯ general-purpose  Scout the flaky tests                      34s · ↓ 70.4k tokens
";

// The same pane once the subagent finished, with an unsent draft in the
// prompt box; the background shell is still counted in the footer.
const CLAUDE_BACKGROUND_AGENT_DONE: &str = "\
● Agent \"Scout the flaky tests\" finished · 5m 26s

● The scout for the flaky tests has finished.

──────────────────────────────────────────────────────────────────────────────────────────
\u{276f} oh we're still far away from 21:30. You can resume work now, I am done: go.
──────────────────────────────────────────────────────────────────────────────────────────
  ⏵⏵ don't ask on · 1 shell
";

#[test]
fn dictation_locates_the_composer_even_with_a_background_agent_list() {
    for screen in [
        CLAUDE_BACKGROUND_AGENT_RUNNING,
        CLAUDE_BACKGROUND_AGENT_DONE,
    ] {
        assert_eq!(escape_hint_row(Agent::Claude, screen, 12), None);
        let row = agent_prompt_row(Agent::Claude, screen, None).expect("composer");
        assert!(
            screen
                .lines()
                .nth(row)
                .expect("line")
                .starts_with('\u{276f}')
        );
    }
}

#[test]
fn claude_background_agent_list_keeps_the_pane_working_without_a_title_spinner() {
    let claude = bundled_loaded(Agent::Claude);
    // The spinner shows while the subagent generates and wins on its own.
    for (title, rule) in [
        ("\u{25d1} Open bz tickets review", "osc_title_working"),
        (
            "\u{2733} Open bz tickets review",
            "background_footer_working",
        ),
    ] {
        let input = DetectionInput {
            screen: CLAUDE_BACKGROUND_AGENT_RUNNING,
            osc_title: Some(title),
            osc_progress: None,
        };
        let result = explain_loaded_manifest(Agent::Claude, input, &claude);
        assert_eq!(result.verdict.state(), AgentState::Working, "{title}");
        assert_eq!(
            result.matched_rule.map(|matched| matched.id).as_deref(),
            Some(rule),
            "{title}"
        );
    }

    // A newer Claude draws the main row as a record glyph; the subagent row
    // still decides.
    let record_main = CLAUDE_BACKGROUND_AGENT_RUNNING
        .replace(" · 1 shell", "")
        .replace("  ● main", "  \u{23fa} main");
    let result = explain_loaded_manifest(Agent::Claude, screen_input(&record_main), &claude);
    assert_eq!(result.verdict.state(), AgentState::Working, "{result:?}");

    // A subagent row above the prompt box is transcript, not the live list.
    let transcript_row = "  ◯ general-purpose  Scout the flaky tests\n\
        ────────────────────\n\u{276f}\n────────────────────\n  ⏵⏵ don't ask on\n";
    let result = explain_loaded_manifest(Agent::Claude, screen_input(transcript_row), &claude);
    assert_eq!(result.verdict.state(), AgentState::Idle, "{result:?}");

    // A permission dialog drawn with the list stays blocked.
    let dialog = "────────────────────\n Bash command\n  rm -rf build\n\
        Do you want to proceed?\n \u{276f} 1. Yes\n   2. No\n\n Esc to cancel\n\n\
          ● main\n  ◯ general-purpose  Scout the flaky tests   34s\n";
    let result = explain_loaded_manifest(Agent::Claude, screen_input(dialog), &claude);
    assert_eq!(result.verdict.state(), AgentState::Blocked, "{result:?}");
}

#[test]
fn claude_background_shell_count_keeps_an_idle_prompt_working_until_the_last_exit() {
    let claude = bundled_loaded(Agent::Claude);
    let check = |screen: &str, state, rule: &str| {
        let input = DetectionInput {
            screen,
            osc_title: Some("\u{2733} Open bz tickets review"),
            osc_progress: None,
        };
        let result = explain_loaded_manifest(Agent::Claude, input, &claude);
        assert_eq!(result.verdict.state(), state, "{screen}");
        assert_eq!(
            result.matched_rule.map(|matched| matched.id).as_deref(),
            Some(rule),
            "{screen}"
        );
    };

    // Captured after the main turn returned to an empty prompt.
    let prompt = "────────────────────\n\u{276f}\n────────────────────\n";
    let footer = "  ⏵⏵ auto mode on · 3 shells · ↓ to manage";
    check(
        &format!("{prompt}{footer}"),
        AgentState::Working,
        "background_footer_working",
    );
    check(
        CLAUDE_BACKGROUND_AGENT_DONE,
        AgentState::Working,
        "background_footer_working",
    );

    // Old footer text and an unsent draft cannot keep a finished shell busy.
    let done = prompt.replace("\u{276f}", "\u{276f} 1 shell");
    check(
        &format!("{footer}\n{done}"),
        AgentState::Idle,
        "live_prompt_box",
    );
    for text in ["0 shells", "1 shell script", "reported · 2 shells"] {
        check(
            &format!("{prompt}  {text}"),
            AgentState::Idle,
            "live_prompt_box",
        );
    }
    let no_prompt = format!("────────────────────\nOutput\n────────────────────\n{footer}");
    let result = explain_loaded_manifest(Agent::Claude, screen_input(&no_prompt), &claude);
    assert_ne!(result.verdict.state(), AgentState::Working);
    let dialog = format!("{prompt}Enter to confirm · Esc to cancel\n{footer}");
    check(&dialog, AgentState::Blocked, "live_blocked_form");
}

#[test]
fn pi_spinner_only_working_line_is_working() {
    let pi = bundled_loaded(Agent::Pi);
    for screen in [
        "output\n\u{280b} Working\n",
        "output\n\u{280b} Working\n> \n",
        "Working...\n",
    ] {
        let result = explain_loaded_manifest(Agent::Pi, screen_input(screen), &pi);
        assert_eq!(result.verdict.state(), AgentState::Working, "{screen}");
    }
    let plain = explain_loaded_manifest(Agent::Pi, screen_input("output\nWorking\n"), &pi);
    assert_ne!(plain.verdict.state(), AgentState::Working);
}

#[test]
fn opencode_permission_header_needs_live_dialog_controls() {
    for agent in [Agent::OpenCode, Agent::Kilo] {
        let loaded = bundled_loaded(agent);
        let stale = explain_loaded_manifest(
            agent,
            screen_input("△ Permission required\nearlier text only\n"),
            &loaded,
        );
        assert_ne!(stale.verdict.state(), AgentState::Blocked);
        let live = explain_loaded_manifest(
            agent,
            screen_input(
                "△ Permission required\n$ rm -rf build\nAllow once   Allow always   Reject\n",
            ),
            &loaded,
        );
        assert_eq!(live.verdict.state(), AgentState::Blocked);
    }
}

/// "Reject" and "Allow always" lead to follow-up screens of the same pending
/// request that drop the "Permission required" header; each blocks only with
/// its own controls live.
#[test]
fn opencode_permission_follow_up_screens_need_their_own_controls() {
    // Each agent's own wording of the dialog bodies, which the gates do not read.
    for (agent, rule, name, always_until) in [
        (
            Agent::OpenCode,
            "permission_required",
            "OpenCode",
            "until OpenCode is restarted",
        ),
        (Agent::Kilo, "opencode_permission", "Kilo", "permanently"),
    ] {
        let loaded = bundled_loaded(agent);
        for live in [
            format!(
                "△ Reject permission\nTell {name} what to do differently\n\
                 \n  enter confirm  esc cancel\n"
            ),
            format!(
                "△ Always allow\nThis will allow bash {always_until}.\n\
                 \n  Confirm   Cancel                    ⇆ select  enter confirm\n"
            ),
        ] {
            let blocked = explain_loaded_manifest(agent, screen_input(&live), &loaded);
            assert_eq!(
                blocked.verdict.state(),
                AgentState::Blocked,
                "{agent:?} {live:?}"
            );
            assert_eq!(
                blocked.matched_rule.map(|matched| matched.id).as_deref(),
                Some(rule)
            );
        }
        for stale in [
            "△ Reject permission\nearlier text only\n",
            "△ Reject permission\nlater output\n  enter confirm\n",
            "△ Always allow\nearlier text only\n",
            "△ Always allow\nConfirm\nCancel\n",
            "△ Always allow\nlater output\n  enter confirm\n",
        ] {
            let explain = explain_loaded_manifest(agent, screen_input(stale), &loaded);
            assert_ne!(
                explain.verdict.state(),
                AgentState::Blocked,
                "{agent:?} {stale:?}"
            );
        }
    }
}

#[test]
fn kilo_permission_rule_reference_matches_the_opencode_gate_body() {
    let kilo = bundled_loaded(Agent::Kilo);
    let opencode = bundled_loaded(Agent::OpenCode);
    let screens = [
        "△ Permission required",
        "△ Permission required\nallow once",
        "△ Permission required\nallow always",
        "△ Permission required\nreject",
        "△ Permission required\nenter confirm",
        "△ Reject permission\nenter confirm\nesc cancel",
        "△ Reject permission\nenter confirm",
        "△ Always allow\nConfirm    Cancel\nenter confirm",
        "△ Always allow\nConfirm\nenter confirm",
        "esc dismiss\nenter confirm\n↑↓ select",
        "esc dismiss\nenter confirm\n⇆ tab",
        "esc dismiss\nenter confirm",
    ];
    for screen in screens {
        assert_eq!(
            compiled_rule_matches_screen(&kilo, "opencode_permission", screen_input(screen)),
            compiled_rule_matches_screen(&opencode, "permission_required", screen_input(screen)),
            "screen={screen:?}"
        );
    }
}

#[test]
fn letta_named_status_matchers_keep_their_original_line_patterns() {
    let letta = bundled_loaded(Agent::Letta);
    let composer = compiled_rule(&letta, "composer_idle");
    let active = literal_gate_manifest(
        "bottom_non_empty_lines(8)",
        r#"line_regex = ['^\s*(?:\S+\s+)+is(?: \S+)*\u{2026} \((?:esc to interrupt(?: · .*)?|interrupting)\)\s*$']"#,
    );
    let running = literal_gate_manifest(
        "bottom_non_empty_lines(8)",
        r#"line_regex = ['^\s*(?:└\s*)?Running\.\.\.\s*(?:\(.*\))?$']"#,
    );
    let screens = [
        "Claude is thinking\u{2026} (esc to interrupt)",
        "Claude is thinking\u{2026} (interrupting)",
        "Claude is thinking\u{2026} (esc to interrupt · ctrl+c)",
        "Claude is thinking\u{2026}",
        "Running...",
        "└ Running... (tool)",
        "Running",
        "not running...",
    ];
    assert_gate_equivalent(&letta, &composer.gate.not_gate[0], &active, &screens);
    assert_gate_equivalent(&letta, &composer.gate.not_gate[1], &running, &screens);
}

#[test]
fn muse_named_picker_matchers_keep_both_control_requirements() {
    let muse = bundled_loaded(Agent::Muse);
    let screens = [
        "Enter to select",
        "Tab for an optional note",
        "Enter to select\nTab for an optional note",
        "Enter to toggle",
        "Esc to interrupt",
        "Enter to toggle\nEsc to interrupt",
        "unrelated transcript text",
    ];
    for (rule, index, region) in [
        ("pick_request_blocked", 0, "bottom_non_empty_lines(8)"),
        ("working_esc_interrupt", 0, "bottom_non_empty_lines(8)"),
        ("idle_prompt", 1, "bottom_non_empty_lines(5)"),
    ] {
        let compiled = compiled_rule(&muse, rule);
        let actual = if rule == "pick_request_blocked" {
            &compiled.gate.any[index]
        } else {
            &compiled.gate.not_gate[index]
        };
        let legacy = literal_gate_manifest(
            region,
            r#"contains = ["Enter to select", "Tab for an optional note"]"#,
        );
        assert_gate_equivalent(&muse, actual, &legacy, &screens);
    }
    for (rule, index, region) in [
        ("pick_request_blocked", 1, "bottom_non_empty_lines(8)"),
        ("working_esc_interrupt", 1, "bottom_non_empty_lines(8)"),
        ("idle_prompt", 2, "bottom_non_empty_lines(5)"),
    ] {
        let compiled = compiled_rule(&muse, rule);
        let actual = if rule == "pick_request_blocked" {
            &compiled.gate.any[index]
        } else {
            &compiled.gate.not_gate[index]
        };
        let legacy = literal_gate_manifest(
            region,
            r#"contains = ["Enter to toggle", "Esc to interrupt"]"#,
        );
        assert_gate_equivalent(&muse, actual, &legacy, &screens);
    }
}

#[test]
fn devin_named_permission_matcher_keeps_both_control_requirements() {
    let devin = bundled_loaded(Agent::Devin);
    let screens = [
        "approve once",
        "esc cancel",
        "approve once\nesc cancel",
        "Approve once\nESC CANCEL",
        "approval required",
    ];
    for (rule_id, region) in [
        ("running_tools_footer", "bottom_non_empty_lines(8)"),
        ("guide_while_working", "bottom_non_empty_lines(6)"),
        ("tool_reading_timeout", "bottom_non_empty_lines(8)"),
        ("welcome_prompt_footer", "bottom_non_empty_lines(8)"),
        ("live_prompt_footer", "bottom_non_empty_lines(6)"),
    ] {
        let permission =
            literal_gate_manifest(region, r#"contains = ["approve once", "esc cancel"]"#);
        let compiled = compiled_rule(&devin, rule_id);
        assert_gate_equivalent(&devin, &compiled.gate.not_gate[0], &permission, &screens);
    }
}

#[test]
fn manifest_matcher_references_reject_cycles_and_inline_overrides() {
    assert!(
        parse_manifest(
            r#"
id = "codex"

[matchers.a]
matcher = "b"

[matchers.b]
matcher = "a"

[[rules]]
id = "cycle"
state = "working"
contains = ["root"]
not = [{ matcher = "a" }]
"#
        )
        .is_err()
    );

    assert!(
        parse_manifest(
            r#"
id = "codex"

[matchers.a]
contains = ["shared"]

[[rules]]
id = "override"
state = "working"
contains = ["root"]
not = [{ matcher = "a", contains = ["extra"] }]
"#
        )
        .is_err()
    );
}

#[test]
fn rule_reference_rejects_explicit_default_region_but_accepts_omission() {
    let source = r#"
id = "codex"

[[rules]]
id = "source"
state = "working"
contains = ["source"]

[[rules]]
id = "reference"
rule = "codex.source"
region = "whole_recent"
"#;
    let error = parse_manifest(source).expect_err("an explicit region is inline input");
    assert!(
        error.contains("rule reference with inline matchers or a region"),
        "{error}"
    );

    let source = r#"
id = "codex"

[[rules]]
id = "source"
state = "working"
contains = ["source"]

[[rules]]
id = "reference"
rule = "codex.source"
"#;
    parse_manifest(source).expect("an omitted region leaves the reference intact");
}

#[test]
fn codex_no_match_uses_manifest_unknown_fallback() {
    let manifests = TestManifests::new(&local_manifest("working", "active-marker"));
    let explain = manifests.explain(Agent::Codex, "unmatched-marker");

    assert_eq!(explain.verdict.state(), AgentState::Unknown);
    assert!(!explain.verdict.visible_idle());
    assert_eq!(
        explain.fallback_reason,
        Some(FallbackReason::ManifestUnknownFallback)
    );
}

#[test]
fn agents_without_a_screen_manifest_are_unknown_not_idle() {
    for agent in [Agent::Omp, Agent::Mastracode] {
        assert!(bundled_manifest_source(agent).is_none());
        assert!(screen_unknown_is_stable(agent));
        let detection = detect_with_osc(agent, screen_input(" \n"));
        assert_eq!(detection.state(), AgentState::Unknown);
        assert!(!detection.visible_idle());
        let explain = explain_with_input(agent, screen_input(" \n"));
        assert_eq!(explain.verdict.state(), AgentState::Unknown);
        assert_eq!(
            explain.fallback_reason,
            Some(FallbackReason::NoScreenManifest)
        );
    }
    assert!(screen_unknown_is_stable(Agent::Codex));
    assert!(screen_unknown_is_stable(Agent::Letta));
    assert!(!screen_unknown_is_stable(Agent::Gemini));
    // Claude has Unknown-shaped skip rules, but never publishes Unknown.
    assert!(!screen_unknown_is_stable(Agent::Claude));
}

#[test]
fn explain_for_label_evaluates_the_bundled_manifest_and_names_an_unknown_label() {
    let screen =
        "Bash command\n  rm -rf build\nDo you want to proceed?\n 1. Yes\n  2. No\nEsc to cancel\n";
    let by_label = explain_for_label("claude", screen_input(screen));
    assert_eq!(by_label.agent, ExplainedAgent::Known(Agent::Claude));
    assert_eq!(by_label.verdict.state(), AgentState::Blocked);
    assert_eq!(
        by_label.matched_rule.map(|rule| rule.id).as_deref(),
        Some("bash_permission_prompt")
    );

    let unknown = explain_for_label("no-such-agent", screen_input(screen));
    assert_eq!(unknown.verdict.state(), AgentState::Unknown);
    assert_eq!(unknown.fallback_reason, Some(FallbackReason::UnknownAgent));
}

#[test]
fn rule_semantics_apply_gates_priority_and_line_regex() {
    {
        let manifests = TestManifests::new(&rules_manifest(
            r#"
[[rules]]
id = "low_contains"
state = "idle"
priority = 1
contains = ["match"]

[[rules]]
id = "high_nested_gates"
state = "working"
priority = 10
contains = ["match"]
all = [
  { any = [{ regex = ["w[io]n"] }, { contains = ["fallback"] }] },
]
not = [
  { contains = ["blocked"] },
]

[[rules]]
id = "line_regex"
state = "blocked"
priority = 20
line_regex = ["^exact line$", "^before$"]
"#,
        ));

        let high = manifests.explain(Agent::Codex, "match win");
        assert_eq!(high.verdict.state(), AgentState::Working);
        assert_eq!(
            high.matched_rule.as_ref().map(|rule| rule.id.as_str()),
            Some("high_nested_gates")
        );

        let not_gate = manifests.explain(Agent::Codex, "match win blocked");
        assert_eq!(not_gate.verdict.state(), AgentState::Idle);
        assert_eq!(
            not_gate.matched_rule.as_ref().map(|rule| rule.id.as_str()),
            Some("low_contains")
        );

        let line = manifests.explain(Agent::Codex, "before\nexact line\nafter");
        assert_eq!(line.verdict.state(), AgentState::Blocked);
        assert_eq!(
            line.matched_rule.as_ref().map(|rule| rule.id.as_str()),
            Some("line_regex")
        );
    }
}

#[test]
fn bundled_manifests_compile_once_and_are_shared_across_threads() {
    let first = loaded(Agent::Claude).expect("claude has a bundled manifest");
    assert!(!first.rules.is_empty());
    std::thread::scope(|scope| {
        for _ in 0..4 {
            scope.spawn(move || {
                let again = loaded(Agent::Claude).expect("claude has a bundled manifest");
                assert_eq!(
                    first.rules.as_ptr(),
                    again.rules.as_ptr(),
                    "every caller must share one compiled rule set and its regex search caches"
                );
            });
        }
    });
}

#[test]
fn osc_regions_use_separate_inputs_and_share_rule_priority() {
    {
        let manifests = TestManifests::new(&rules_manifest(
            r#"
[[rules]]
id = "screen"
state = "idle"
priority = 10
region = "whole_recent"
visible_idle = true
contains = ["screen-marker"]

[[rules]]
id = "title"
state = "working"
priority = 20
region = "osc_title"
regex = ['^title-marker$']

[[rules]]
id = "progress"
state = "blocked"
priority = 30
region = "osc_progress"
visible_blocker = true
regex = ['^progress-marker$']
"#,
        ));
        for (screen, title, progress, state, rule) in [
            ("screen-marker", None, None, AgentState::Idle, "screen"),
            (
                "screen-marker",
                Some("title-marker"),
                None,
                AgentState::Working,
                "title",
            ),
            (
                "screen-marker",
                Some("title-marker"),
                Some("progress-marker"),
                AgentState::Blocked,
                "progress",
            ),
            (
                "screen-marker title-marker progress-marker",
                None,
                None,
                AgentState::Idle,
                "screen",
            ),
        ] {
            let input = DetectionInput {
                screen,
                osc_title: title,
                osc_progress: progress,
            };
            let result = manifests.explain_input(Agent::Codex, input);
            assert_eq!(result.verdict.state(), state);
            assert_eq!(
                result
                    .matched_rule
                    .as_ref()
                    .map(|matched| matched.id.as_str()),
                Some(rule)
            );
            let detection = manifests.detect_input(input);
            assert_eq!(detection.state(), state);
            assert_eq!(detection.visible_idle(), state == AgentState::Idle);
            assert_eq!(detection.visible_blocker(), state == AgentState::Blocked);
        }
        let swapped = manifests.explain_input(
            Agent::Codex,
            DetectionInput {
                screen: "",
                osc_title: Some("progress-marker"),
                osc_progress: Some("title-marker"),
            },
        );
        assert!(swapped.matched_rule.is_none());
    }
}

#[test]
fn skip_rule_suppresses_state_update_without_visible_state_evidence() {
    {
        let manifests = TestManifests::new(&rules_manifest(
            r#"
[[rules]]
id = "activity"
state = "working"
priority = 10
contains = ["activity-marker"]

[[rules]]
id = "overlay"
state = "unknown"
priority = 20
skip_state_update = true
contains = ["overlay-marker"]
"#,
        ));
        let screen = "activity-marker overlay-marker";
        let result = manifests.explain(Agent::Codex, screen);
        assert_eq!(result.verdict.state(), AgentState::Unknown);
        assert!(result.verdict.skip_state_update());
        assert_eq!(
            result.skipped_update_reason,
            Some(SkippedUpdateReason::MatchedRule {
                rule_id: "overlay".into()
            })
        );
        assert_eq!(result.fallback_reason, None);
        assert_eq!(result.evaluated_rules[0].id, "activity");
        assert_eq!(result.evaluated_rules[1].id, "overlay");
        assert!(result.evaluated_rules.iter().all(|rule| rule.matched));
        assert!(!result.verdict.visible_idle());
        assert!(!result.verdict.visible_blocker());
        assert!(manifests.detect(screen).skip_state_update());
    }
}

#[test]
fn screen_regions_extract_structure_without_classifying_agent_state() {
    for (screen, spec, expected) in [
        (
            "before\n› input\nafter\n",
            "codex_after_last_prompt_marker",
            "after\n",
        ),
        (
            "before\n› input\nafter\n",
            "codex_before_current_prompt_marker",
            "before\n",
        ),
        (
            "before\n› input\nafter\n",
            "codex_whole_recent_without_current_prompt_marker",
            "",
        ),
        (
            "no marker\n",
            "codex_whole_recent_without_current_prompt_marker",
            "no marker\n",
        ),
        (
            "above\n\n───\nbody\n───\nfooter\n",
            "claude_last_non_empty_above_prompt_box",
            "above",
        ),
        (
            "above\n───\nbody\n───\nfooter\n",
            "claude_prompt_box_body",
            "body\n",
        ),
        (
            "above\n───\nbody\n───\nfooter\n",
            "after_last_horizontal_rule",
            "footer\n",
        ),
    ] {
        assert_eq!(
            region(
                DetectionInput {
                    screen,
                    osc_title: None,
                    osc_progress: None
                },
                spec
            ),
            expected,
            "region={spec}"
        );
    }
}

// Enforcement: every bundled manifest parses and compiles.
#[test]
fn all_bundled_manifests_parse_validate_and_compile() {
    // These agents deliberately have no screen rules. Every other known agent
    // must have a bundled manifest, so adding a manifestless agent requires an
    // explicit policy decision here.
    let manifestless_agents = [Agent::Omp, Agent::Mastracode];
    for agent in Agent::all() {
        let Some(content) = bundled_manifest_source(agent) else {
            assert!(
                manifestless_agents.contains(&agent),
                "{} unexpectedly has no screen manifest",
                agent.label()
            );
            continue;
        };
        assert!(
            !manifestless_agents.contains(&agent),
            "{} is expected to have no screen manifest",
            agent.label()
        );
        assert!(
            bundled_manifest(agent).is_some(),
            "missing compiled manifest for {}",
            agent.label()
        );
        let manifest = parse_bundled_manifest(agent.label(), content)
            .unwrap_or_else(|error| panic!("bundled {} manifest: {error}", agent.label()));
        assert!(
            !manifest.rules.is_empty(),
            "bundled {} has no rules",
            agent.label()
        );
    }
    assert!(parse_bundled_manifest("claude", &local_manifest("idle", "x")).is_err());
}

#[test]
fn manifest_validation_rejects_unknown_fields_empty_rules_invalid_regions_and_regexes() {
    assert!(
        parse_manifest(
            r#"
id = "codex"

[[rules]]
id = "typo"
state = "working"
contain = ["Working"]
"#
        )
        .is_err()
    );
    assert!(
        parse_manifest(
            r#"
id = "codex"

[[rules]]
id = "empty"
state = "working"
"#
        )
        .is_err()
    );
    assert!(
        parse_manifest(
            r#"
id = "codex"

[[rules]]
id = "bad_region"
state = "working"
region = "after_last_promt_marker"
contains = ["Working"]
"#
        )
        .is_err()
    );
    assert!(
        parse_manifest(
            r#"
id = "codex"

[[rules]]
id = "bad_regex"
state = "working"
regex = ["["]
"#
        )
        .is_err()
    );
    assert!(
        parse_manifest(
            r#"
id = "codex"

[[rules]]
id = "bad_nested_regex"
state = "working"
any = [{ line_regex = ["["] }]
"#
        )
        .is_err()
    );
}

#[test]
fn manifest_validation_keeps_skip_rules_neutral() {
    assert!(
        parse_manifest(
            r#"
id = "codex"

[[rules]]
id = "bad_skip_state"
state = "idle"
skip_state_update = true
contains = ["menu"]
"#
        )
        .is_err()
    );
    assert!(
        parse_manifest(
            r#"
id = "codex"

[[rules]]
id = "bad_skip_visible"
state = "unknown"
skip_state_update = true
visible_blocker = true
contains = ["menu"]
"#
        )
        .is_err()
    );
}

#[test]
fn manifest_validation_rejects_excessive_rule_count() {
    let mut manifest = String::from(
        r#"
id = "codex"
"#,
    );
    for index in 0..=MAX_RULES_PER_MANIFEST {
        manifest.push_str(&format!(
            r#"
[[rules]]
id = "rule_{index}"
state = "idle"
contains = ["ready"]
"#
        ));
    }
    assert!(parse_manifest(&manifest).is_err());
}

#[test]
fn manifest_validation_caps_gate_depth_at_eight_levels() {
    fn manifest_with_nested_gates(operator: &str, nested_levels: usize) -> String {
        let mut nested = r#"{ contains = ["leaf"] }"#.to_string();
        for _ in 1..nested_levels {
            nested = format!(r#"{{ contains = ["nested"], {operator} = [{nested}] }}"#);
        }
        format!(
            r#"
id = "codex"

[[rules]]
id = "deep"
state = "idle"
contains = ["ready"]
{operator} = [{nested}]
"#
        )
    }

    for operator in ["all", "not"] {
        let at_limit = manifest_with_nested_gates(operator, MAX_GATE_DEPTH - 1);
        assert!(parse_manifest(&at_limit).is_ok(), "operator={operator}");

        let over_limit = manifest_with_nested_gates(operator, MAX_GATE_DEPTH);
        assert!(parse_manifest(&over_limit).is_err(), "operator={operator}");
    }
}

#[test]
fn manifest_validation_rejects_excessive_matchers() {
    let matchers = (0..=MAX_MATCHERS_PER_GATE)
        .map(|index| format!(r#""m{index}""#))
        .collect::<Vec<_>>()
        .join(", ");
    let manifest = format!(
        r#"
id = "codex"

[[rules]]
id = "many"
state = "idle"
contains = [{matchers}]
"#
    );
    assert!(parse_manifest(&manifest).is_err());
}

#[test]
fn bottom_non_empty_lines_uses_bottom_occurrence_for_repeated_text() {
    let content = "marker\nold\n\nmiddle\nmarker\nnew\n";
    assert_eq!(
        region(
            DetectionInput {
                screen: content,
                osc_title: None,
                osc_progress: None
            },
            "bottom_non_empty_lines(2)"
        ),
        "marker\nnew\n"
    );
}

#[test]
fn top_non_empty_lines_uses_top_occurrence_for_repeated_text() {
    let content = "\nmarker\nold\n\nmiddle\nmarker\nnew\n";
    assert_eq!(
        region(
            DetectionInput {
                screen: content,
                osc_title: None,
                osc_progress: None
            },
            "top_non_empty_lines(2)"
        ),
        "\nmarker\nold\n"
    );
}

#[test]
fn manifest_validation_rejects_invalid_counted_line_regions() {
    for name in ["bottom_non_empty_lines", "top_non_empty_lines"] {
        assert!(RegionSpec::parse(&format!("{name}(1)")).is_some());
        assert!(RegionSpec::parse(&format!("{name}({})", u16::MAX)).is_some());
        for count in ["0", "00", "01", "+1", "65536", "999999999999999999999999"] {
            assert!(
                RegionSpec::parse(&format!("{name}({count})")).is_none(),
                "{name} accepted invalid count {count}"
            );
        }
    }
}

#[test]
fn explained_regions_use_the_parsed_canonical_spelling() {
    let mut source = local_manifest("working", "active-marker");
    source.push_str("\nregion = \"  whole_recent  \"\n");
    let manifests = TestManifests::new(&source);
    let explain = manifests.explain(Agent::Codex, "active-marker");
    assert_eq!(
        explain
            .matched_rule
            .expect("matched rule")
            .region
            .to_string(),
        "whole_recent"
    );
    assert!(
        explain
            .evaluated_rules
            .iter()
            .all(|rule| rule.region.to_string() == "whole_recent")
    );
}

#[test]
fn every_region_spelling_round_trips() {
    for region in RegionSpec::spelling_examples() {
        assert_eq!(RegionSpec::parse(&region.to_string()), Some(region));
    }
}

#[test]
fn fallback_reason_spellings_round_trip() {
    for value in FallbackReason::ALL {
        let spelling = value.to_string();
        assert_eq!(
            toml::Value::try_from(value).expect("serialize enum"),
            toml::Value::String(spelling.clone())
        );
        assert_eq!(
            toml::Value::String(spelling)
                .try_into::<FallbackReason>()
                .expect("deserialize enum"),
            *value
        );
    }
}

#[test]
fn dictation_requires_the_current_prompt_geometry() {
    let rule = "\u{2500}".repeat(28);
    for body in ["\u{276f}\n  second line", "1. Yes", "\u{276f}x"] {
        assert_eq!(
            agent_prompt_row(Agent::Claude, &format!("{rule}\n{body}\n{rule}"), None),
            None
        );
    }
    assert_eq!(
        agent_prompt_row(
            Agent::Claude,
            &format!("{rule}\n\u{276f}\u{a0}hint\n{rule}"),
            None
        ),
        Some(1)
    );
    let footer = "\u{203a} old\n\n\u{203a} hint\n\n  model";
    for (screen, fill_end) in [
        ("\u{203a} old\n\n\u{203a} hint\n\n", None),
        (footer, Some(4)),
        (footer, Some(3)),
    ] {
        assert_eq!(agent_prompt_row(Agent::Codex, screen, fill_end), Some(2));
    }
    // The filled block still holds the text, or the hint is missing.
    for (screen, fill_end) in [
        (footer, Some(5)),
        ("\u{203a} \n\n  keep this draft", Some(2)),
    ] {
        assert_eq!(agent_prompt_row(Agent::Codex, screen, fill_end), None);
    }
    for body in [
        "$ ",
        "\u{203a} \n\n  keep this draft\n\n  model",
        "\u{203a} old\n\n\u{203a} hint\n\n  model",
        "\u{203a}\n  second line",
        "\u{203a}\n\n\u{2022} response",
    ] {
        assert_eq!(agent_prompt_row(Agent::Codex, body, None), None);
    }
}

#[test]
fn input_requires_a_live_control_even_with_a_working_title() {
    let status = "Working (1s \u{2022} esc to interrupt)";
    let prompt = "\u{203a} ";
    let screen = format!("above\n{status}\n{prompt}");
    assert_eq!(escape_hint_row(Agent::Codex, &screen, 12), Some(1));
    assert_eq!(escape_hint_row(Agent::Codex, &screen, 1), None);
    for tail in [
        "Working (2s \u{2022} ctrl+c to interrupt)",
        "Working (2s)",
        "press esc to interrupt",
        "Messages (press esc to interrupt and send immediately)",
        "\u{2022} Response finished",
    ] {
        let screen = format!("{status}\n{tail}\n{prompt}");
        assert_eq!(escape_hint_row(Agent::Codex, &screen, 12), None, "{tail}");
    }
    assert_eq!(
        escape_hint_row(Agent::Claude, "say esc to interrupt", 12),
        None
    );
    assert_eq!(
        escape_hint_row(
            Agent::Claude,
            "\u{23f5}\u{23f5} mode \u{b7} esc to interrupt",
            12
        ),
        Some(0)
    );
    let viewer = "\u{203a} \n\u{2191}/\u{2193} to scroll pgup/pgdn to home/end to jump q to quit esc to edit prev";
    let input = DetectionInput {
        osc_title: Some("\u{280b} Working"),
        ..screen_input(viewer)
    };
    assert_eq!(
        detect_with_osc(Agent::Codex, input).state(),
        AgentState::Working
    );
    assert_eq!(input_detection(Agent::Codex, input), AgentDetection::Skip);
}

#[test]
fn prompt_position_checks_the_ink_at_the_composer_column() {
    let screen = "above\n\u{203a} hint";
    let position = empty_prompt(Agent::Codex, screen, |column| {
        assert_eq!(column, 2);
        Some((1, None))
    });
    assert_eq!(position, Some(PromptPosition { row: 1, column: 2 }));
    assert_eq!(empty_prompt(Agent::Codex, screen, |_| None), None);
    assert_eq!(
        empty_prompt(Agent::Codex, screen, |_| Some((0, None))),
        None
    );
}
