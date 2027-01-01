use super::*;
use gpui::{div, rgb};
use listener::{Row, Rows, SpokenAction, actions};
use shepr_protocol::names::{Operation, ResultData};
use shepr_voice::{Command, PhraseId, Scope, stt_files, wake_files};

#[derive(Clone, Copy, Default, PartialEq)]
enum Page {
    #[default]
    Main,
    Models,
    Words,
    Action(usize),
    When(usize),
    Edit(usize),
    Trial(usize),
    Devices,
    Names,
    TryNames,
    Triggers(shepr_protocol::names::Kind),
}
#[derive(Clone)]
enum Item {
    Go(Page),
    Model(String),
    Word(String),
    Action(SpokenAction),
    When(Scope),
    Listen,
    Correct,
    Restore,
    SaveWords,
    Destination,
    Threshold(i8),
    Stopp,
    Save,
    Remove(usize),
    Try,
    Language,
    Device(Device),
}
#[derive(Default)]
pub(super) struct Panel {
    pub open: bool,
    page: Page,
    index: usize,
    scroll: gpui::ScrollHandle,
    query: String,
    files: Files,
    scan_id: u64,
    trial: Option<Arc<Control>>,
    heard: String,
    /// The heard words of a name trial while their match is out.
    matching: Option<(u64, String)>,
    pub(super) devices: devices::Picker,
}
#[derive(Default)]
struct Files {
    models: Vec<(String, u64)>,
    words: Vec<String>,
    missing: String,
}
impl Panel {
    pub(super) fn cancel_trial(&mut self) {
        if let Some(t) = self.trial.take() {
            t.cancel();
        }
        self.matching = None;
        self.heard.clear();
    }
    /// Whether this was the match a name trial still waits for.
    pub(super) fn matched(&mut self, id: u64, answer: ResultData) -> bool {
        let Some((_, heard)) = self.matching.take_if(|m| m.0 == id) else {
            return false;
        };
        self.heard = names::report(&heard, answer);
        true
    }
    fn go(&mut self, page: Page) {
        self.cancel_trial();
        if self.page == Page::Devices {
            self.devices = Default::default();
        }
        self.page = page;
        self.index = 0;
        self.query.clear();
        self.scroll = Default::default();
    }
    fn typing(&self) -> bool {
        matches!(self.page, Page::Words | Page::Edit(_) | Page::Triggers(_))
    }
}
impl Files {
    fn scan() -> Result<Self, String> {
        let root = worker::root()?;
        let models = stt_files(&root)
            .map_err(|e| e.to_string())?
            .iter()
            .filter_map(|p| {
                Some((
                    p.file_name()?.to_str()?.to_owned(),
                    p.metadata().ok()?.len(),
                ))
            })
            .collect();
        let words: Vec<String> = wake_files(&root)
            .map_err(|e| e.to_string())?
            .iter()
            .filter_map(|p| Some(p.file_name()?.to_str()?.to_owned()))
            .collect();
        let missing = ["melspectrogram.onnx", "embedding_model.onnx"]
            .into_iter()
            .filter(|n| {
                !root
                    .join("wake_word")
                    .join(n)
                    .metadata()
                    .is_ok_and(|m| m.is_file())
            })
            .collect::<Vec<_>>();
        let missing = if missing.is_empty() && !words.is_empty() {
            String::new()
        } else {
            format!(
                "Missing {}. Run python3 reference/voice/install.py mel embedding wake",
                if missing.is_empty() {
                    "wake word".into()
                } else {
                    missing.join(", ")
                }
            )
        };
        Ok(Self {
            models,
            words,
            missing,
        })
    }
}
fn readable(name: &str) -> String {
    if name.is_empty() {
        return "None (phrases only)".into();
    }
    let stem = name.trim_end_matches(".onnx");
    let base = stem
        .rsplit_once("_v")
        .filter(|(_, v)| !v.is_empty() && v.chars().all(|c| c.is_ascii_digit() || c == '.'))
        .map_or(stem, |(base, _)| base);
    base.split('_')
        .filter_map(|w| {
            let mut chars = w.chars();
            Some(format!(
                "{}{}",
                chars.next()?.to_uppercase(),
                chars.as_str()
            ))
        })
        .collect::<Vec<_>>()
        .join(" ")
}
fn model(name: &str, size: Option<u64>) -> String {
    let title = match name {
        "nb-whisper-small-q5_0.bin" => "Small",
        "nb-whisper-medium-q5_0.bin" => "Medium",
        "nb-whisper-large-q5_0.bin" => "Large",
        other => other,
    };
    size.map_or_else(
        || title.to_owned(),
        |n| format!("{title}  ({} MB)", n.div_ceil(1_000_000)),
    )
}
impl Item {
    fn edit(&self, rows: &Rows, page: Page, query: &str) -> Result<Rows, String> {
        let mut entries = rows.to_vec();
        match (self, page) {
            (Self::Remove(i), _) => {
                entries.remove(*i);
            }
            (Self::When(scope), Page::When(i)) => entries[i].scope = *scope,
            (Self::Action(action), Page::Action(i)) => entries[i].action = *action,
            // Only the dedicated button opts into interrupting work.
            (Self::Stopp, _) if entries.is_empty() => entries.push(Row {
                id: PhraseId(1),
                text: "stopp".into(),
                scope: Scope::Busy,
                action: SpokenAction::Local(WindowKey::Interrupt),
            }),
            (Self::Save, Page::Edit(i)) => {
                let text = query.trim().to_owned();
                if let Some(row) = entries.get_mut(i) {
                    row.text = text;
                } else {
                    let last = entries.iter().map(|r| r.id.0).max().unwrap_or_default();
                    entries.push(Row {
                        id: PhraseId(last.saturating_add(1)),
                        text,
                        scope: Scope::Dictating,
                        action: SpokenAction::Cancel,
                    });
                }
            }
            _ => return Err("Choose a phrase first.".into()),
        }
        Rows::new(entries)
    }

    fn chosen(&self, c: &listener::Choices, page: Page) -> Option<bool> {
        match (self, page) {
            (Self::When(scope), Page::When(i)) => Some(c.rows[i].scope == *scope),
            (Self::Action(key), Page::Action(i)) => Some(c.rows[i].action == *key),
            (Self::Model(name), _) => Some(c.model == *name),
            (Self::Word(word), _) => Some(c.word == *word),
            (Self::Device(device), _) => Some(c.device.source == device.source),
            _ => None,
        }
    }
}
#[derive(Clone)]
struct Button(String, String, Item);
// A stepper and each phrase have multiple keyboard stops in one scroll row.
fn line(buttons: &[Button], index: usize) -> usize {
    buttons
        .iter()
        .take(index + 1)
        .filter(|b| {
            !matches!(
                b.2,
                Item::Threshold(5)
                    | Item::Go(Page::When(_) | Page::Action(_) | Page::Trial(_))
                    | Item::Remove(_)
            )
        })
        .count()
        .saturating_sub(1)
}
impl Dictation {
    fn listen_error(&self) -> Option<&str> {
        let listener = &self.listener;
        (listener.enabled && !listener.open()).then_some(listener.error.as_str())
    }

    fn buttons(&self) -> Vec<Button> {
        let p = &self.panel;
        let c = &self.choices;
        let mut rows = vec![];
        let mut add = |name: &str, label: String, item| rows.push(Button(name.into(), label, item));
        match p.page {
            Page::Main | Page::Action(_) | Page::When(_) => {
                add(
                    "Choose input",
                    self.device.label.clone(),
                    Item::Go(Page::Devices),
                );
                add("Change language", self.language().into(), Item::Language);
                add(
                    "Speech model",
                    model(
                        &c.model,
                        p.files.models.iter().find(|m| m.0 == c.model).map(|m| m.1),
                    ),
                    Item::Go(Page::Models),
                );
                add(
                    "Names",
                    if self.names.enabled { "On" } else { "Off" }.into(),
                    Item::Go(Page::Names),
                );
                add(
                    "Listen all the time",
                    if self.listener.enabled { "On" } else { "Off" }.into(),
                    Item::Listen,
                );
                add("Wake word", readable(&c.word), Item::Go(Page::Words));
                if !c.word.is_empty() {
                    if self.listener.override_value.is_none() {
                        add("Lower threshold", "-".into(), Item::Threshold(-5));
                        add("Raise threshold", "+".into(), Item::Threshold(5));
                    }
                    add(
                        "Wake destination",
                        if c.pane { "Focused pane" } else { "Master" }.into(),
                        Item::Destination,
                    );
                }
                if c.rows.is_empty() {
                    add("Add stopp", "Add".into(), Item::Stopp);
                }
                add(
                    "Add phrase",
                    "Add".into(),
                    Item::Go(Page::Edit(c.rows.len())),
                );
                for (i, row) in c.rows.iter().enumerate() {
                    let text = &row.text;
                    add(
                        &format!("Phrase {text}"),
                        text.clone(),
                        Item::Go(Page::Edit(i)),
                    );
                    add(
                        &format!("When {text}"),
                        if p.page == Page::When(i) {
                            "Choose".into()
                        } else {
                            match row.scope {
                                Scope::Always => "Always",
                                Scope::Busy => "When busy",
                                Scope::Dictating => "Dictating",
                            }
                            .into()
                        },
                        Item::Go(Page::When(i)),
                    );
                    if let Some((_, label)) = actions().find(|a| a.0 == row.action) {
                        add(
                            &format!("Action {text}"),
                            if p.page == Page::Action(i) {
                                "Choose".into()
                            } else {
                                label.into()
                            },
                            Item::Go(Page::Action(i)),
                        );
                    }
                    add(
                        &format!("Try {text}"),
                        "Try".into(),
                        Item::Go(Page::Trial(i)),
                    );
                    add(&format!("Remove {text}"), "Remove".into(), Item::Remove(i));
                    if p.page == Page::When(i) {
                        for (scope, name) in [
                            (Scope::Always, "Always"),
                            (Scope::Busy, "While something can be stopped"),
                            (Scope::Dictating, "While dictating"),
                        ] {
                            add(name, name.into(), Item::When(scope));
                        }
                    }
                    if p.page == Page::Action(i) {
                        for (key, label) in actions() {
                            add(label, label.into(), Item::Action(key));
                        }
                    }
                }
            }
            Page::Names => {
                add(
                    "Correct names",
                    if self.names.enabled { "On" } else { "Off" }.into(),
                    Item::Correct,
                );
                for kind in names::KINDS {
                    add(
                        &format!("{kind:?} triggers"),
                        self.names.triggers(kind),
                        Item::Go(Page::Triggers(kind)),
                    );
                }
                add("Try names", "Try names".into(), Item::Go(Page::TryNames));
                add(
                    "Restore default triggers",
                    "Restore default triggers".into(),
                    Item::Restore,
                );
            }
            Page::Triggers(_) => add("Save triggers", "Save triggers".into(), Item::SaveWords),
            Page::Devices => {
                for d in &p.devices.choices {
                    add(&d.source, p.devices.label(d), Item::Device(d.clone()));
                }
            }
            Page::Models => {
                for (name, size) in &p.files.models {
                    add(name, model(name, Some(*size)), Item::Model(name.clone()));
                }
            }
            Page::Words => {
                let q = p.query.to_lowercase();
                let mut seen = std::collections::BTreeSet::new();
                for word in std::iter::once("").chain(p.files.words.iter().map(String::as_str)) {
                    let label = readable(word);
                    let name = if word.is_empty() {
                        label.clone()
                    } else {
                        word.trim_end_matches(".onnx").replace('_', " ")
                    };
                    let shown = if seen.insert(label.clone()) {
                        label
                    } else {
                        let version = word
                            .trim_end_matches(".onnx")
                            .rsplit('_')
                            .next()
                            .unwrap_or_default();
                        format!("{label} ({version})")
                    };
                    if name.to_lowercase().contains(&q)
                        || shown.to_lowercase().contains(&q)
                        || word.to_lowercase().contains(&q)
                    {
                        add(&name, shown, Item::Word(word.into()));
                    }
                }
            }
            Page::Edit(_) => add("Save phrase", "Save phrase".into(), Item::Save),
            Page::Trial(_) | Page::TryNames => add(
                "Record trial",
                if p.trial.is_some() {
                    "Finish trial"
                } else {
                    "Start trial"
                }
                .into(),
                Item::Try,
            ),
        }
        rows
    }
}
impl Desktop {
    pub(crate) fn speech_panel(&mut self, cx: &mut Context<'_, Self>) {
        let v = &mut self.voice;
        v.panel.go(Page::Main);
        v.panel.open = true;
        v.panel.scan_id += 1;
        let id = v.panel.scan_id;
        cx.spawn(async move |this, cx| {
            let result = cx
                .background_executor()
                .spawn(async { Files::scan() })
                .await;
            drop(this.update(cx, |d, cx| {
                let panel = &mut d.voice.panel;
                if !panel.open || panel.scan_id != id {
                    return;
                }
                match result {
                    Ok(files) => panel.files = files,
                    Err(error) => d.voice.listener.error = error,
                }
                cx.notify();
            }));
        })
        .detach();
        cx.notify();
    }
    pub(crate) fn speech_back(&mut self) -> bool {
        let p = &mut self.voice.panel;
        if !p.open {
            return false;
        }
        if matches!(p.page, Page::Triggers(_) | Page::TryNames) {
            p.go(Page::Names);
            return true;
        }
        p.open = p.page != Page::Main;
        p.go(Page::Main);
        true
    }
    pub(crate) fn speech_page(&self) -> bool {
        self.voice.panel.open
    }
    pub(crate) fn speech_text(&mut self, text: &str, cx: &mut Context<'_, Self>) {
        let p = &mut self.voice.panel;
        if p.typing() {
            p.query.extend(
                text.chars()
                    .filter(|c| !c.is_control())
                    .take(crate::limits::FONT_QUERY.saturating_sub(p.query.chars().count())),
            );
            p.index = 0;
            p.scroll = Default::default();
            cx.notify();
        }
    }
    pub(crate) fn speech_keys(&mut self, k: &Keystroke, held: bool, cx: &mut Context<'_, Self>) {
        let rows = self.voice.buttons();
        let p = &mut self.voice.panel;
        match k.key.as_str() {
            "down" | "tab" if !k.modifiers.shift => p.index = (p.index + 1) % rows.len().max(1),
            "up" | "tab" => {
                p.index = p
                    .index
                    .checked_sub(1)
                    .unwrap_or(rows.len().saturating_sub(1));
            }
            "pageup" => p.index = p.index.saturating_sub(6),
            "pagedown" => p.index = (p.index + 6).min(rows.len().saturating_sub(1)),
            "enter" | "return" if !held => {
                if let Some(Button(_, _, item)) = rows.get(p.index) {
                    self.speech_item(item.clone(), cx);
                }
                return;
            }
            "backspace" => {
                p.query.pop();
                p.index = 0;
            }
            _ => {
                if let Some(s) = &k.key_char {
                    self.speech_text(s, cx);
                }
                return;
            }
        }
        if p.index + 1 == rows.len() {
            p.scroll.scroll_to_bottom();
        } else {
            p.scroll.scroll_to_item(line(&rows, p.index));
        }
        cx.notify();
    }
    fn speech_item(&mut self, item: Item, cx: &mut Context<'_, Self>) {
        cx.notify();
        let v = &mut self.voice;
        let active = v.listener.active();
        if matches!(item, Item::Listen) && v.listener.enabled {
            self.off(cx);
            return;
        }
        if v.listener.loading() {
            return;
        }
        if !v.listener.enabled || active {
            v.listener.error.clear();
        }
        let mut c = v.choices.clone();
        let p = &mut v.panel;
        match item {
            Item::Go(page) => {
                if matches!(page, Page::When(_) | Page::Action(_)) {
                    let close = p.page == page;
                    p.page = if close { Page::Main } else { page };
                    let rows = v.buttons();
                    let header = rows
                        .iter()
                        .position(|b| matches!(b.2,Item::Go(g) if g==page))
                        .unwrap_or_default();
                    let p = &mut v.panel;
                    p.index = if close {
                        header
                    } else {
                        rows.iter()
                            .position(|b| b.2.chosen(&c, page) == Some(true))
                            .unwrap_or(header)
                    };
                    p.scroll.scroll_to_top_of_item(line(&rows, header));
                    if p.index > header + 4 {
                        p.scroll.scroll_to_item(line(&rows, p.index));
                    }
                    return;
                }
                p.go(page);
                if let Page::Triggers(k) = page {
                    p.query = v.names.triggers(k);
                }
                p.index = match page {
                    Page::Words => p
                        .files
                        .words
                        .iter()
                        .position(|word| word == &c.word)
                        .map_or(0, |i| i + 1),
                    Page::Models => p
                        .files
                        .models
                        .iter()
                        .position(|m| m.0 == c.model)
                        .unwrap_or_default(),
                    _ => 0,
                };
                p.scroll.scroll_to_item(p.index);
                if let Page::Edit(i) = page
                    && let Some(row) = c.rows.get(i)
                {
                    p.query.clone_from(&row.text);
                }
                if page == Page::Devices {
                    self.scan_inputs(true, cx);
                }
                if page == Page::TryNames {
                    // Have the vocabulary ready before the first press.
                    let route = self.route(&Target::Master(Default::default()));
                    self.refresh(route.as_ref(), cx);
                }
                return;
            }
            Item::SaveWords | Item::Restore | Item::Correct => {
                if matches!(item, Item::Correct) {
                    v.names.enabled = !v.names.enabled;
                } else if matches!(item, Item::Restore) {
                    v.names.words = shepr_protocol::names::triggers();
                } else if let Page::Triggers(kind) = p.page {
                    let mut words = v.names.words.clone();
                    words.retain(|(_, k)| *k != kind);
                    words.extend(
                        p.query
                            .split(|ch: char| ch == ',' || ch.is_whitespace())
                            .filter(|w| !w.is_empty())
                            .map(|w| (w.to_owned(), kind)),
                    );
                    if let Err(error) = shepr_protocol::names::TriggerSet::new(&words) {
                        v.listener.error = error;
                        return;
                    }
                    v.names.words = words;
                    p.go(Page::Names);
                }
                v.names.save(&self.settings.writer);
                return;
            }
            Item::Listen => {
                if c.word.is_empty() && c.rows.is_empty() {
                    v.listener.error = "Choose a wake word or add a phrase first.".into();
                    return;
                }
                self.configure(c, true, cx);
                self.voice.listener.remember(true, &self.settings.writer);
                return;
            }
            Item::Try => {
                self.record_trial(cx);
                return;
            }
            Item::Language => {
                self.switch_language(cx);
                return;
            }
            Item::Device(device) => {
                p.go(Page::Main);
                self.choose_device(device, cx);
                return;
            }
            Item::Model(name) => {
                c.model = name;
                p.go(Page::Main);
                self.configure(c, active, cx);
                return;
            }
            Item::Word(word) => c.word = word,
            Item::Destination => c.pane = !c.pane,
            Item::Threshold(delta) => {
                c.cutoff = c.cutoff.saturating_add_signed(delta).clamp(1, 100);
            }
            Item::Remove(_) | Item::When(_) | Item::Action(_) | Item::Stopp | Item::Save => {
                match item.edit(&c.rows, p.page, &p.query) {
                    Ok(rows) => c.rows = rows,
                    Err(error) => {
                        v.listener.error = error;
                        return;
                    }
                }
            }
        }
        if p.page != Page::Main {
            p.go(Page::Main);
        }
        if v.listener.enabled && c.rows.is_empty() && c.word.is_empty() {
            self.off(cx);
        }
        if self.voice.listener.active() {
            self.configure(c, true, cx);
        } else {
            let previous = std::mem::replace(&mut self.voice.choices, c);
            self.voice.save_choices(previous, &self.settings.writer);
        }
    }

    // A phrase trial is judged here. A name trial asks the owning server for
    // corrections. Neither has a target, so nothing can be delivered.
    fn record_trial(&mut self, cx: &mut Context<'_, Self>) {
        if let Some(control) = &self.voice.panel.trial {
            control.finish();
            self.voice.panel.heard = "Checking...".into();
            return;
        }
        let (phrase, control) = match self.voice.panel.page {
            Page::Trial(i) => {
                let rows = &self.voice.choices.rows;
                (Some((rows[i].id, rows.detector())), Control::default())
            }
            Page::TryNames => {
                self.voice.panel.matching = None;
                let Some(route) = self.route(&Target::Master(Default::default())) else {
                    self.voice.panel.heard = if self.voice.names.enabled {
                        "Master is not connected, so names cannot be checked."
                    } else {
                        "Turn on Correct names first."
                    }
                    .into();
                    return;
                };
                // Recognition hears names as it would for Master.
                let prompt = self.refresh(Some(&route), cx);
                (None, Control::with_prompt(prompt))
            }
            _ => return,
        };
        let v = &mut self.voice;
        let control = Arc::new(control);
        v.panel.trial = Some(Arc::clone(&control));
        v.panel.heard = "Listening privately. Press again to finish.".into();
        let (tx, rx) = std::sync::mpsc::channel();
        if v.listener.active() {
            // A refused press drops the reply sender, which ends the trial below.
            v.listener.press(Command::Try(Arc::clone(&control), tx));
        } else {
            let lease = match v.listener.microphone() {
                Ok(lease) => lease,
                Err(error) => {
                    v.panel.trial = None;
                    v.panel.heard = error;
                    return;
                }
            };
            let voice = v.worker.prepare(v.choices.model.clone());
            let device = v.device.source.clone();
            let language = v.choices.language();
            let trial = Arc::clone(&control);
            std::thread::spawn(move || {
                let _lease = lease;
                let mut engine = match voice.recv_timeout(crate::limits::SPEECH_SETUP) {
                    Ok(Ok(engine)) => engine,
                    Ok(Err(error)) => {
                        worker::failure(&device, "load trial models", &error.cause);
                        return;
                    }
                    Err(error) => {
                        worker::failure(&device, "prepare trial", &error.to_string());
                        return;
                    }
                };
                if trial.cancelled() {
                    return;
                }
                match engine.record(&device, language, &trial, |_| {}) {
                    Ok(outcome) => drop(tx.send(outcome)),
                    Err(error) => worker::failure(&device, "record trial", &error.to_string()),
                }
            });
        }
        cx.spawn(async move |this, cx| {
            let reply = cx
                .background_executor()
                .spawn(async move { rx.recv() })
                .await;
            drop(this.update(cx, |d, cx| {
                let p = &mut d.voice.panel;
                if p.trial.as_ref().is_some_and(|t| Arc::ptr_eq(t, &control)) {
                    p.trial = None;
                    p.heard = match reply {
                        Ok(Outcome::Text(text)) => {
                            let words = single_line(&text);
                            if let Some((id, list)) = &phrase {
                                let matched = list.matches(*id, &text);
                                let verdict = if matched { "Match" } else { "No match" };
                                format!("{verdict}. Heard {words}")
                            } else if words.is_empty() {
                                "No speech".into()
                            } else {
                                d.try_names(words, cx);
                                cx.notify();
                                return;
                            }
                        }
                        Ok(Outcome::Refused) => "Trial could not start. Try again.".into(),
                        Ok(Outcome::NoSpeech) => "No speech".into(),
                        _ => "Trial stopped. Check microphone and model.".into(),
                    };
                    cx.notify();
                }
            }));
        })
        .detach();
    }

    fn try_names(&mut self, heard: String, cx: &mut Context<'_, Self>) {
        let Some(route) = self.route(&Target::Master(Default::default())) else {
            self.voice.panel.heard = names::report(&heard, ResultData::Unavailable);
            return;
        };
        let operation = Operation::Match {
            text: heard.clone(),
            triggers: self.voice.names.words.clone(),
        };
        let id = self.query(route, operation, cx);
        self.voice.panel.matching = Some((id, heard));
    }

    fn speech_button(
        &self,
        i: usize,
        Button(name, label, item): Button,
        title: Option<String>,
        cx: &Context<'_, Self>,
    ) -> gpui::Stateful<Div> {
        let s = &self.settings;
        let p = &self.voice.panel;
        let selected = item.chosen(&self.voice.choices, p.page);
        let list = matches!(item, Item::Go(Page::Words | Page::Models | Page::Devices));
        let state = matches!(item, Item::Listen | Item::Correct).then(|| label.clone());
        let value = if matches!(item, Item::Listen | Item::Correct) {
            crate::chrome::toggle(s, label == "On")
        } else if matches!(item, Item::Language) {
            // Both are in view, and a click anywhere takes the other one.
            div().flex().children(["English", "Norwegian"].map(|name| {
                div()
                    .px(gpui::px(10.))
                    .py(gpui::px(1.))
                    .rounded_sm()
                    .when(name == label, |d| d.bg(rgb(0x3a4a5c)))
                    .when(name != label, |d| d.text_color(rgb(0x9baec2)))
                    .child(name)
            }))
        } else if matches!(item, Item::Go(Page::Names)) {
            div()
                .flex()
                .items_center()
                .gap_2()
                .text_color(rgb(0x9baec2))
                .child(label)
                // Its ink ends short of its box.
                .child(
                    crate::chrome::Icon::Forward
                        .draw(s.ui(14.), 0x9baec2)
                        .mr(gpui::px(-4.)),
                )
        } else if matches!(item, Item::Stopp) || name == "Add phrase" {
            div()
                .flex()
                .items_center()
                .gap(gpui::px(6.))
                .child(crate::chrome::Icon::Plus.draw(s.ui(12.), 0xdce5ef))
                .child(label)
        } else if matches!(item, Item::Go(Page::Action(_) | Page::When(_))) {
            div()
                .flex()
                .items_center()
                .justify_between()
                .gap_1()
                .child(div().min_w_0().child(label))
                .child(crate::chrome::Icon::Down.draw(s.ui(14.), 0x9baec2))
        } else if list {
            s.choice(label)
        } else {
            div().min_w_0().child(if label.is_empty() {
                "None".into()
            } else {
                label
            })
        };
        let bare = matches!(item, Item::Listen | Item::Correct | Item::Go(Page::Names));
        let field = if bare {
            // A switch, or a row that opens a page. The keys frame its whole row.
            div()
        } else {
            s.field(i == p.index)
                .when(matches!(item, Item::Language), |d| d.p(gpui::px(3.)))
        };
        let field = field
            .when(selected == Some(true), |r| r.text_color(rgb(0x92e4cd)))
            .when(matches!(item, Item::Remove(_)), |r| {
                r.text_color(rgb(0xffbcab))
            })
            .child(value)
            .when_some(
                match &item {
                    Item::Model(file) => Some(file.clone()),
                    _ => None,
                },
                |r, file| r.child(s.hint().child(file)),
            )
            .when(selected == Some(true), |r| {
                r.child(s.hint().child("Selected"))
            });
        let row = if let Some(title) = title {
            s.setting(title)
                .child(field.max_w(gpui::relative(0.62)))
                .when(bare, |row| {
                    let frame = if i == p.index { 0x73b4efff } else { 0 };
                    row.mx(gpui::px(-crate::chrome::PAD))
                        .px(gpui::px(crate::chrome::PAD - 1.))
                        .rounded_md()
                        .border_1()
                        .border_color(gpui::rgba(frame))
                })
        } else {
            field
        };
        row.cursor_pointer()
            .id(name.clone())
            .role(if selected.is_some() {
                gpui::Role::ListBoxOption
            } else {
                gpui::Role::Button
            })
            .when_some(selected, gpui::StatefulInteractiveElement::aria_selected)
            .aria_label(name)
            // The switch has no word, so say it here.
            .when_some(state, gpui::StatefulInteractiveElement::aria_value)
            .when(matches!(item, Item::Go(Page::Models)), |row| {
                let file = self.voice.choices.model.clone();
                row.tooltip(move |_, cx| cx.new(|_| crate::sidebar::Hint(file.clone())).into())
            })
            .on_click(cx.listener(move |d, _, _, cx| d.speech_item(item.clone(), cx)))
    }
    fn phrase_row(
        &self,
        cells: Vec<(usize, Button)>,
        first: bool,
        narrow: bool,
        cx: &Context<'_, Self>,
    ) -> Div {
        let s = &self.settings;
        let mut row = div()
            .flex()
            .gap_1()
            .py_1()
            .border_t_1()
            .border_color(rgb(0x304257))
            .text_size(s.ui(12.))
            .line_height(s.ui(17.))
            .when(narrow, Div::flex_col);
        let mut tools = div()
            .flex()
            .items_start()
            .gap_1()
            .flex_none()
            .when(first && !narrow, |d| d.pt(s.ui(17.) + gpui::px(4.)));
        for (column, (i, button)) in cells.into_iter().enumerate() {
            let field = self.speech_button(i, button, None, cx);
            if let Some(&title) = ["Phrase", "When", "Action"].get(column) {
                if narrow {
                    row = row.child(
                        s.setting(title)
                            .child(div().max_w(gpui::relative(0.7)).child(field)),
                    );
                } else {
                    row = row.child(
                        div()
                            .min_w_0()
                            .flex_1()
                            .when(column == 2, |d| d.flex_grow(1.6))
                            .when(first, |d| d.child(s.hint().pb_1().child(title)))
                            .child(field),
                    );
                }
            } else {
                tools = tools.child(field);
            }
        }
        row.child(tools.justify_end())
    }

    pub(crate) fn speech_controls(&self, cx: &Context<'_, Self>) -> Div {
        let v = &self.voice;
        let p = &v.panel;
        let s = &self.settings;
        let mut page = div().flex_1().min_h_0().flex().flex_col().gap_2();
        let title = match p.page {
            Page::Main | Page::When(_) | Page::Action(_) => "",
            Page::Models => "Speech model",
            Page::Words => "Filter wake words",
            Page::Edit(_) => "Spoken phrase",
            Page::Trial(_) => "Private trial",
            Page::Devices => "Microphone",
            Page::Names => "Name correction",
            Page::TryNames => "Try names",
            Page::Triggers(_) => "Trigger words",
        };
        if !title.is_empty() {
            page = page.child(s.group(title));
        }
        if p.page == Page::Devices
            && let Some(message) = p.devices.message
        {
            page = page.child(s.hint().child(message));
        }
        if p.page == Page::Words && !p.files.missing.is_empty() {
            page = page.child(
                s.hint()
                    .text_color(rgb(0xffbc83))
                    .child(p.files.missing.clone()),
            );
        }
        if v.listener.loading() {
            page = page.child("Loading...");
        }
        for message in v.listener.save_errors.values() {
            page = page.child(div().text_color(rgb(0xffbc83)).child(message.clone()));
        }
        if !v.listener.error.is_empty() {
            page = page.child(
                div()
                    .text_color(rgb(0xffbc83))
                    .child(v.listener.error.clone()),
            );
        }
        if p.typing() {
            page = page.child(
                div()
                    .id("spoken-query")
                    .role(gpui::Role::TextInput)
                    .aria_label(if p.page == Page::Words {
                        "Word filter"
                    } else if matches!(p.page, Page::Triggers(_)) {
                        "Trigger words"
                    } else {
                        "Phrase text"
                    })
                    .aria_value(p.query.clone())
                    .bg(rgb(0x101822))
                    .p_2()
                    .child(format!("{}|", p.query)),
            );
        }
        if matches!(p.page, Page::Triggers(_)) {
            page = page.child(s.hint().child("Separate words with commas."));
        }
        let subject = match p.page {
            Page::Trial(i) => Some(div().child(v.choices.rows[i].text.clone())),
            Page::TryNames => Some(
                s.hint()
                    .child("Speak as you would to Master. Nothing is sent to Master or a pane."),
            ),
            _ => None,
        };
        if let Some(subject) = subject {
            page = page.child(subject).child(
                div()
                    .id("private-result")
                    .max_h(s.ui(120.))
                    .overflow_y_scroll()
                    .child(p.heard.clone()),
            );
        }
        let mut list = div()
            .id("voice-options")
            // Room for the outline of a control at the edge.
            .mx(gpui::px(-crate::chrome::PAD))
            .px(gpui::px(crate::chrome::PAD))
            .pb_3()
            .flex_1()
            .min_h_0()
            .overflow_y_scroll()
            .track_scroll(&p.scroll);
        let buttons = v.buttons();
        if buttons.is_empty() {
            list = list.child("No matches");
        }
        let narrow = self.live.viewport.width < s.ui(427.);
        let mut iter = buttons.into_iter().enumerate();
        while let Some((i, button)) = iter.next() {
            let mut block = div();
            let mut hint = None;
            let mut problem = false;
            let label = match &button.2 {
                Item::Go(Page::Devices) => {
                    block = block.child(s.group("Dictation"));
                    "Microphone".to_string()
                }
                Item::Language => "Language".into(),
                Item::Go(Page::Models) => "Speech model".into(),
                Item::Go(Page::Names) => "Name correction".into(),
                Item::Correct => "Correct names".into(),
                Item::Go(Page::Triggers(k)) => format!("{k:?} triggers"),
                Item::Listen => {
                    block = block.child(s.group("Listening"));
                    hint = Some("At most one window can listen at a time.".into());
                    "Listen all the time".into()
                }
                Item::Go(Page::Words) => {
                    if !p.files.missing.is_empty() && !v.choices.word.is_empty() {
                        hint = Some(p.files.missing.clone());
                        problem = true;
                    }
                    "Wake word".into()
                }
                Item::Destination => "Send speech to".into(),
                Item::When(Scope::Always) => {
                    hint = Some("Background speech can trigger this action.".into());
                    String::new()
                }
                _ => String::new(),
            };
            let row = match &button.2 {
                Item::Threshold(-5) => {
                    let Some((j, plus)) = iter.next() else { break };
                    hint = Some("Higher values give fewer false starts.".into());
                    s.setting("Sensitivity").child(
                        div()
                            .flex()
                            .items_center()
                            .gap_2()
                            .child(self.speech_button(i, button, None, cx))
                            .child(format!("{:.2}", f32::from(v.choices.cutoff) / 100.))
                            .child(self.speech_button(j, plus, None, cx)),
                    )
                }
                Item::Stopp => {
                    block = block.child(s.group("Phrases"));
                    s.setting("Interrupt with \"stopp\"")
                        .child(self.speech_button(i, button, None, cx))
                }
                Item::Go(Page::Edit(index)) if *index == v.choices.rows.len() => {
                    if !v.choices.rows.is_empty() {
                        block = block.child(s.group("Phrases"));
                    }
                    s.setting(if v.choices.rows.is_empty() {
                        "Your own phrase"
                    } else {
                        "Another phrase"
                    })
                    .child(self.speech_button(i, button, None, cx))
                }
                Item::Go(Page::Edit(index)) => {
                    let mut cells = vec![(i, button.clone())];
                    cells.extend(iter.by_ref().take(4));
                    self.phrase_row(cells, *index == 0, narrow, cx)
                }
                Item::Go(Page::Words)
                    if v.listener.override_value.is_some() && !v.choices.word.is_empty() =>
                {
                    let value = v.listener.override_value.unwrap_or_default();
                    div()
                        .child(self.speech_button(i, button, Some(label), cx))
                        .child(
                            s.setting("Sensitivity")
                                .child(s.hint().child(format!("{value:?} from wake file"))),
                        )
                }
                _ if !label.is_empty() => {
                    div().child(self.speech_button(i, button, Some(label), cx))
                }
                _ => div().py_1().child(self.speech_button(i, button, None, cx)),
            };
            block = block.child(row);
            if let Some(text) = hint {
                block = block.child(
                    s.hint()
                        .mt(gpui::px(-5.))
                        .pb_2()
                        .when(problem, |r| r.text_color(rgb(0xffbc83)))
                        .child(text),
                );
            }
            list = list.child(block);
        }
        page.child(list)
    }
    pub(crate) fn indicator_height(&self) -> gpui::Pixels {
        if self.voice.listener.enabled || self.voice.panel.trial.is_some() {
            // The unavailable message adds a line even with no popup.
            self.settings.ui(if self.voice.listen_error().is_some() {
                34.
            } else {
                17.
            })
        } else {
            gpui::px(0.)
        }
    }
    pub(crate) fn listen_indicator(&self, root: Div, cx: &Context<'_, Self>) -> Div {
        let v = &self.voice;
        if !v.listener.enabled && v.panel.trial.is_none() {
            return root;
        }
        let label = if v.panel.trial.is_some() {
            "Private trial / Stop"
        } else if !v.listener.open() {
            "Listening unavailable / Turn off"
        } else if v.missing {
            "Default mic / Off"
        } else if v.listener.active() {
            "Listening / Turn off"
        } else {
            "Opening mic / Off"
        };
        let obscured = self.input_owner().covers();
        let detail = if let Some(error) = self.voice.listen_error() {
            Some(error.to_owned())
        } else if obscured {
            v.recording
                .as_ref()
                .filter(|r| r.wake && !r.control.cancelled())
                .map(|r| self.intent(r))
                .or_else(|| v.notice.as_ref().map(|n| n.0.clone()))
        } else {
            None
        };
        root.child(
            gpui::deferred(
                div()
                    .absolute()
                    .left_0()
                    .bottom_0()
                    .id("mic-off")
                    .role(gpui::Role::Button)
                    .aria_label("Stop listening")
                    .occlude()
                    .cursor_pointer()
                    .font_family(self.settings.body())
                    .text_size(self.settings.ui(12.))
                    .line_height(self.settings.ui(17.))
                    .bg(rgb(0x214840))
                    .text_color(rgb(0xd2fff1))
                    .px_2()
                    .max_w_full()
                    .child(div().truncate().child(label))
                    .when_some(detail, |d, message| {
                        d.child(div().truncate().child(message.replace(['\r', '\n'], " ")))
                    })
                    .on_click(cx.listener(|d, _, _, cx| {
                        if d.voice.panel.trial.is_some() {
                            d.voice.panel.cancel_trial();
                            cx.notify();
                        } else {
                            d.off(cx);
                        }
                    })),
            )
            .with_priority(8),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_add_stopp_defaults_to_interrupt() -> Result<(), String> {
        let empty = Rows::default();
        let preset = Item::Stopp.edit(&empty, Page::Main, "")?;
        assert_eq!(preset[0].scope, Scope::Busy);
        assert_eq!(preset[0].action, SpokenAction::Local(WindowKey::Interrupt));
        let typed = Item::Save.edit(&empty, Page::Edit(0), "stopp")?;
        assert_eq!(typed[0].scope, Scope::Dictating);
        assert_eq!(typed[0].action, SpokenAction::Cancel);
        assert!(
            Item::Save
                .edit(&typed, Page::Edit(1), "Stopp, stopp!")
                .is_err()
        );
        let renamed = Item::Save.edit(&preset, Page::Edit(0), "hold")?;
        assert_eq!(renamed[0].id, preset[0].id);
        assert_eq!(renamed[0].action, preset[0].action);
        assert!(renamed.detector().matches(preset[0].id, "hold"));
        Ok(())
    }

    #[test]
    fn unavailable_listener_needs_a_detail_line_only_while_enabled() {
        let _env = shepr_test_support::IsolatedEnv::new();
        let mut voice = Dictation::test_new();
        voice.listener.error = "No microphone".into();
        voice.listener.enabled = true;
        assert_eq!(voice.listen_error(), Some("No microphone"));
        voice.listener.enabled = false;
        assert_eq!(voice.listen_error(), None);
    }

    #[test]
    fn display_names_keep_case_and_hide_model_versions() {
        assert_eq!(readable("hey_jarvis_v0.1.onnx"), "Hey Jarvis");
        assert_eq!(readable("Hey_McQueen.onnx"), "Hey McQueen");
        assert_eq!(readable("Hey_CJ.onnx"), "Hey CJ");
        assert_eq!(
            model("nb-whisper-medium-q5_0.bin", Some(2_500_000)),
            "Medium  (3 MB)"
        );
        assert_eq!(model("other.bin", None), "other.bin");
    }
}
