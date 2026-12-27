use super::*;
use gpui::{div, rgb};
use listener::{WHEN, actions, phrases};
use shepr_voice::{Command, stt_files, wake_files};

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
    Triggers(shepr_protocol::names::Kind),
}
#[derive(Clone)]
enum Item {
    Go(Page),
    Model(String),
    Word(String),
    Action(String),
    When(usize),
    Listen,
    Correct,
    Restore,
    SaveWords,
    Destination,
    Threshold(i8),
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
    models: Vec<(String, u64)>,
    words: Vec<String>,
    missing: String,
    trial: Option<Arc<Control>>,
    heard: String,
    devices: Vec<Device>,
}
impl Panel {
    pub(super) fn cancel_trial(&mut self) {
        if let Some(t) = self.trial.take() {
            t.cancel();
        }
        self.heard.clear();
    }
    fn go(&mut self, page: Page) {
        self.cancel_trial();
        self.page = page;
        self.index = 0;
        self.query.clear();
        self.scroll = Default::default();
    }
    fn typing(&self) -> bool {
        matches!(self.page, Page::Words | Page::Edit(_) | Page::Triggers(_))
    }
    fn scan(&mut self) -> Result<(), String> {
        let root = worker::root()?;
        self.models = stt_files(&root)
            .map_err(|e| e.to_string())?
            .iter()
            .filter_map(|p| {
                Some((
                    p.file_name()?.to_str()?.to_owned(),
                    p.metadata().ok()?.len(),
                ))
            })
            .collect();
        self.words = wake_files(&root)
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
        self.missing = if missing.is_empty() && !self.words.is_empty() {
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
        Ok(())
    }
}
fn readable(name: &str) -> String {
    if name.is_empty() {
        "None (phrases only)".into()
    } else {
        name.trim_end_matches(".onnx").replace('_', " ")
    }
}
impl Item {
    fn chosen(&self, c: &listener::Choices, page: Page) -> Option<bool> {
        match (self, page) {
            (Self::When(scope), Page::When(i)) => Some(c.rows[i].2 == *scope),
            (Self::Action(key), Page::Action(i)) => Some(c.rows[i].3 == *key),
            (Self::Model(name), _) => Some(c.model == *name),
            (Self::Word(word), _) => Some(c.word == *word),
            (Self::Device(device), _) => Some(c.device.source == device.source),
            _ => None,
        }
    }
}
struct Button(String, String, Item);
impl Dictation {
    fn buttons(&self) -> Vec<Button> {
        let p = &self.panel;
        let c = &self.choices;
        let mut rows = vec![];
        let mut add = |name: &str, label: String, item| rows.push(Button(name.into(), label, item));
        match p.page {
            Page::Main | Page::Action(_) | Page::When(_) => {
                add(
                    "Speech model",
                    format!("Speech model   /   {}", c.model),
                    Item::Go(Page::Models),
                );
                add(
                    "Listen for a wake word",
                    format!(
                        "Listen for a wake word   /   {}",
                        if self.listener.enabled {
                            "On - turn off"
                        } else {
                            "Off"
                        }
                    ),
                    Item::Listen,
                );
                add(
                    "Wake word",
                    format!("Wake word   /   {}", readable(&c.word)),
                    Item::Go(Page::Words),
                );
                if self.listener.override_value.is_none() {
                    add(
                        "Lower threshold",
                        format!(
                            "Threshold   {:.2}    -   More sensitive",
                            f32::from(c.cutoff) / 100.
                        ),
                        Item::Threshold(-5),
                    );
                    add(
                        "Raise threshold",
                        "+   Higher threshold, fewer false starts".into(),
                        Item::Threshold(5),
                    );
                }
                add(
                    "Wake destination",
                    format!(
                        "After wake   /   {}",
                        if c.pane { "Focused pane" } else { "Master" }
                    ),
                    Item::Destination,
                );
                add(
                    "Choose input",
                    format!("Microphone   /   {}", self.device.label),
                    Item::Go(Page::Devices),
                );
                add(
                    "Change language",
                    format!("Language   /   {}", self.language()),
                    Item::Language,
                );
                add(
                    "Names",
                    format!(
                        "Names   /   {}",
                        if self.names.enabled {
                            "Correct names"
                        } else {
                            "Off"
                        }
                    ),
                    Item::Go(Page::Names),
                );
                add(
                    "Add phrase",
                    "Phrases   /   + Add phrase".into(),
                    Item::Go(Page::Edit(c.rows.len())),
                );
                for (i, (_, text, scope, action)) in c.rows.iter().enumerate() {
                    add(
                        &format!("Phrase {text}"),
                        text.clone(),
                        Item::Go(Page::Edit(i)),
                    );
                    add(
                        &format!("When {text}"),
                        format!("When   /   {}", WHEN[*scope]),
                        Item::Go(Page::When(i)),
                    );
                    if p.page == Page::When(i) {
                        for (j, name) in WHEN.iter().enumerate() {
                            add(name, (*name).into(), Item::When(j));
                        }
                    }
                    if let Some((_, label)) = actions().find(|a| a.0 == action) {
                        add(
                            &format!("Action {text}"),
                            format!("Action   /   {label}"),
                            Item::Go(Page::Action(i)),
                        );
                    }
                    if p.page == Page::Action(i) {
                        for (key, label) in actions() {
                            add(label, label.into(), Item::Action(key.into()));
                        }
                    }
                    add(
                        &format!("Try {text}"),
                        "Try it".into(),
                        Item::Go(Page::Trial(i)),
                    );
                    add(&format!("Remove {text}"), "Remove".into(), Item::Remove(i));
                }
            }
            Page::Names => {
                add(
                    "Correct names",
                    format!(
                        "Correct names   /   {}",
                        if self.names.enabled { "On" } else { "Off" }
                    ),
                    Item::Correct,
                );
                for kind in names::KINDS {
                    add(
                        &format!("{kind:?} triggers"),
                        format!("{kind:?}   /   {}", self.names.triggers(kind)),
                        Item::Go(Page::Triggers(kind)),
                    );
                }
                add(
                    "Restore default triggers",
                    "Restore default triggers".into(),
                    Item::Restore,
                );
            }
            Page::Triggers(_) => add("Save triggers", "Save triggers".into(), Item::SaveWords),
            Page::Devices => {
                for d in &p.devices {
                    add(&d.source, d.label.clone(), Item::Device(d.clone()));
                }
            }
            Page::Models => {
                for (name, size) in &p.models {
                    add(
                        name,
                        format!(
                            "{}{}   /   {} MB",
                            if name == &c.model { "Selected   " } else { "" },
                            name,
                            size.div_ceil(1_000_000)
                        ),
                        Item::Model(name.clone()),
                    );
                }
            }
            Page::Words => {
                let q = p.query.to_lowercase();
                for word in std::iter::once("").chain(p.words.iter().map(String::as_str)) {
                    let label = readable(word);
                    if label.to_lowercase().contains(&q) || word.to_lowercase().contains(&q) {
                        add(
                            &label,
                            format!(
                                "{}{}",
                                if word == c.word { "Selected   " } else { "" },
                                label
                            ),
                            Item::Word(word.into()),
                        );
                    }
                }
            }
            Page::Edit(_) => add("Save phrase", "Save phrase".into(), Item::Save),
            Page::Trial(_) => add(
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
        if let Err(e) = v.panel.scan() {
            v.listener.error = e;
        }
        cx.notify();
    }
    pub(crate) fn speech_back(&mut self) -> bool {
        let p = &mut self.voice.panel;
        if !p.open {
            return false;
        }
        if matches!(p.page, Page::Triggers(_)) {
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
        p.scroll.scroll_to_item(p.index);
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
                    p.scroll.scroll_to_top_of_item(header);
                    if p.index > header + 4 {
                        p.scroll.scroll_to_item(p.index);
                    }
                    return;
                }
                p.go(page);
                if let Page::Triggers(k) = page {
                    p.query = v.names.triggers(k);
                }
                p.index = match page {
                    Page::Words => p
                        .words
                        .iter()
                        .position(|word| word == &c.word)
                        .map_or(0, |i| i + 1),
                    Page::Models => p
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
                    p.query = row.1.clone();
                }
                if page == Page::Devices {
                    p.devices.clear();
                    let selected = v.device.source.clone();
                    cx.spawn(async move |this, cx| {
                        let inputs = cx
                            .background_executor()
                            .spawn(async move { devices::list(&selected) })
                            .await;
                        drop(this.update(cx, |d, cx| {
                            d.voice.panel.devices = inputs;
                            cx.notify();
                        }));
                    })
                    .detach();
                }
                return;
            }
            Item::SaveWords | Item::Restore | Item::Correct => {
                if matches!(item, Item::Correct) {
                    v.names.enabled = !v.names.enabled;
                } else if matches!(item, Item::Restore) {
                    v.names.words = shepr_protocol::names::triggers();
                } else if let Page::Triggers(kind) = p.page {
                    let words = p
                        .query
                        .split(|ch: char| ch == ',' || ch.is_whitespace())
                        .filter(|w| !w.is_empty())
                        .map(str::to_lowercase)
                        .collect::<std::collections::BTreeSet<_>>();
                    if v.names
                        .words
                        .iter()
                        .any(|(w, k)| *k != kind && words.contains(w))
                    {
                        v.listener.error = "A trigger already belongs to another kind.".into();
                        return;
                    }
                    if words.len() + v.names.words.iter().filter(|(_, k)| *k != kind).count()
                        > crate::limits::NAME_TRIGGERS
                    {
                        v.listener.error = "Use at most 64 triggers across all kinds.".into();
                        return;
                    }
                    v.names.words.retain(|(_, k)| *k != kind);
                    v.names.words.extend(words.into_iter().map(|w| (w, kind)));
                    p.go(Page::Names);
                }
                if let Err(e) = v.names.save() {
                    v.listener.error = format!("Cannot save names. {e}");
                }
                return;
            }
            Item::Listen => {
                if c.word.is_empty() && c.rows.is_empty() {
                    v.listener.error = "Choose a wake word or add a phrase first.".into();
                    return;
                }
                self.configure(c, true, cx);
                self.voice.listener.remember(true);
                return;
            }
            Item::Try => {
                self.try_phrase(cx);
                return;
            }
            Item::Language => {
                self.switch_language(cx);
                return;
            }
            Item::Device(device) => {
                p.go(Page::Main);
                c.device = device.clone();
                if active {
                    self.configure(c, true, cx);
                } else {
                    v.device = device;
                    v.choices = c;
                    v.missing = false;
                    self.remember_voice(true, cx);
                }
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
            Item::Remove(i) => {
                c.rows.remove(i);
                p.go(Page::Main);
            }
            Item::When(scope) => {
                if let Page::When(i) = p.page {
                    c.rows[i].2 = scope;
                }
            }
            Item::Action(action) => {
                if let Page::Action(i) = p.page {
                    c.rows[i].3 = action;
                }
            }
            Item::Save => {
                if let Page::Edit(i) = p.page {
                    let text = p.query.trim().to_owned();
                    if let Some(r) = c.rows.get_mut(i) {
                        r.1 = text;
                    } else {
                        let id = c
                            .rows
                            .iter()
                            .map(|r| r.0)
                            .max()
                            .unwrap_or_default()
                            .saturating_add(1);
                        if c.rows.is_empty() && text.eq_ignore_ascii_case("stopp") {
                            c.rows.push((id, text, 1, "interrupt".into()));
                        } else {
                            c.rows.push((id, text, 2, "cancel".into()));
                        }
                    }
                    if let Err(error) = phrases(&c.rows) {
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
            self.voice.choices = c;
            self.voice.save_choices();
        }
    }

    fn try_phrase(&mut self, cx: &mut Context<'_, Self>) {
        let v = &mut self.voice;
        let Page::Trial(i) = v.panel.page else { return };
        if let Some(control) = &v.panel.trial {
            control.finish();
            v.panel.heard = "Checking...".into();
            return;
        }
        let Ok(list) = phrases(&v.choices.rows) else {
            return;
        };
        let phrase = list[i].clone();
        let control = Arc::new(Control::default());
        v.panel.trial = Some(Arc::clone(&control));
        v.panel.heard = "Listening privately. Press again to finish.".into();
        let (tx, rx) = std::sync::mpsc::channel();
        if v.listener.active() {
            v.listener.send(Command::Try(Arc::clone(&control), tx));
        } else {
            let voice = v.worker.prepare(v.choices.model.clone());
            let device = v.device.source.clone();
            let language = v.choices.language();
            let trial = Arc::clone(&control);
            std::thread::spawn(move || {
                if let Ok(Ok(mut engine)) = voice.recv()
                    && let Ok(outcome) = engine.record(&device, language, &trial, |_| {})
                {
                    drop(tx.send(outcome));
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
                        Ok(Outcome::Text(text)) => format!(
                            "{} / Heard {}",
                            if phrase.matches(&text) {
                                "Match"
                            } else {
                                "No match"
                            },
                            single_line(&text)
                        ),
                        Ok(Outcome::NoSpeech) => "No speech".into(),
                        _ => "Trial stopped. Check microphone and model.".into(),
                    };
                    cx.notify();
                }
            }));
        })
        .detach();
    }

    pub(crate) fn speech_controls(&self, cx: &Context<'_, Self>) -> Div {
        let v = &self.voice;
        let p = &v.panel;
        let s = &self.settings;
        let mut page = div().flex_1().min_h_0().flex().flex_col().gap_2();
        let title = match p.page {
            Page::Main | Page::When(_) | Page::Action(_) => "Dictation",
            Page::Models => "Speech model",
            Page::Words => "Filter wake words",
            Page::Edit(_) => "Spoken phrase",

            Page::Trial(_) => "Private trial",
            Page::Devices => "Microphone",
            Page::Names => "Names / Trigger words",
            Page::Triggers(_) => "Trigger words (separate with commas)",
        };
        page = page.child(
            div()
                .font_family(s.title())
                .text_size(s.heading(16.))
                .child(title),
        );
        if v.listener.loading() {
            page = page.child("Loading...");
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
        if let Page::Trial(i) = p.page {
            page = page.child(v.choices.rows[i].1.clone()).child(
                div()
                    .id("private-result")
                    .max_h(s.ui(120.))
                    .overflow_y_scroll()
                    .child(p.heard.clone()),
            );
        }
        let mut list = div()
            .id("voice-options")
            .flex_1()
            .min_h_0()
            .overflow_y_scroll()
            .track_scroll(&p.scroll);
        let buttons = v.buttons();
        if buttons.is_empty() {
            list = list.child("No matches");
        }
        for (i, Button(name, label, item)) in buttons.into_iter().enumerate() {
            let selected = item.chosen(&v.choices, p.page);
            let dropdown = matches!(item, Item::When(_) | Item::Action(_));
            let mut row = div().mb_1().when(dropdown, |r| {
                r.ml_3().pl_2().border_l_2().border_color(rgb(0x80b8ff))
            });
            let hint = match &item {
                Item::Go(Page::Words) => p.missing.clone(),
                Item::Go(Page::Edit(_)) if v.choices.rows.is_empty() => {
                    "Try stopp to interrupt what is working. No phrases yet.".into()
                }
                Item::Destination => v.listener.override_value.map_or_else(String::new, |n| {
                    format!("Threshold {n:?} set by the word file.")
                }),
                Item::Listen => {
                    "Remembered at launch. One window listens, even in the background.".into()
                }
                Item::When(0) => "Background speech can trigger Always.".into(),
                _ => String::new(),
            };
            if !hint.is_empty() {
                row = row.child(
                    div()
                        .text_size(s.ui(12.))
                        .text_color(rgb(0xaec2d5))
                        .child(hint),
                );
            }
            if matches!(item, Item::Go(Page::Edit(_))) {
                row = row.mt_2().border_t_1().border_color(rgb(0x425264)).pt_2();
            }
            list = list.child(
                row.child(
                    div()
                        .id(name.clone())
                        .role(if selected.is_some() {
                            gpui::Role::ListBoxOption
                        } else {
                            gpui::Role::Button
                        })
                        .when_some(selected, gpui::StatefulInteractiveElement::aria_selected)
                        .aria_label(name)
                        .bg(rgb(if i == p.index { 0x30547b } else { 0x27394d }))
                        .cursor_pointer()
                        .hover(|d| d.bg(rgb(0x394961)))
                        .rounded_md()
                        .px_2()
                        .py_1()
                        .child(label)
                        .on_click(cx.listener(move |d, _, _, cx| d.speech_item(item.clone(), cx))),
                ),
            );
        }
        page.child(list)
    }
    pub(crate) fn indicator_height(&self) -> gpui::Pixels {
        if self.voice.listener.enabled || self.voice.panel.trial.is_some() {
            self.settings.ui(17.)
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
        let obscured = self.settings.open
            || self.display.dialog.is_some()
            || self.display.question.is_some()
            || self.menus.open()
            || self.popup_open()
            || self.usage_detail.is_some();
        let detail = if !v.listener.open() && v.listener.enabled {
            Some(v.listener.error.clone())
        } else if obscured {
            v.recording
                .as_ref()
                .filter(|r| r.wake && !r.cancelled)
                .map(|r| format!("Wake word / {}", r.target.label()))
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
                    .child(label)
                    .when_some(detail, |d, message| d.child(div().child(message)))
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
