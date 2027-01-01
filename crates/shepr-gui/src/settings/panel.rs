//! Shape visible samples only. Probe terminal advances in bounded batches.
use super::*;
use crate::chrome::{self, Icon};
use gpui::{Div, Keystroke, Window, div, prelude::*, rgb};

use crate::limits::{FONT_PROBES, FONT_QUERY};

impl Settings {
    pub(crate) fn group(&self, title: &'static str) -> Div {
        div()
            .mt_3()
            .pb_1()
            .text_size(self.ui(12.))
            .line_height(self.ui(18.))
            .font_weight(gpui::FontWeight::MEDIUM)
            .text_color(rgb(0x9baec2))
            .child(title)
    }
    pub(crate) fn hint(&self) -> Div {
        div()
            .text_size(self.ui(12.))
            .line_height(self.ui(17.))
            .text_color(rgb(0x97acc3))
    }
    pub(crate) fn setting(&self, label: impl Into<SharedString>) -> Div {
        div()
            .flex()
            .items_center()
            .justify_between()
            .gap_2()
            .min_h(self.ui(36.))
            .py(px(3.))
            .child(
                div()
                    .min_w_0()
                    .text_color(rgb(0xdce5ef))
                    .child(label.into()),
            )
    }
    pub(crate) fn field(&self, focused: bool) -> Div {
        div()
            .min_w_0()
            .px_2()
            .py_1()
            .rounded_md()
            .cursor_pointer()
            .border_1()
            .border_color(rgb(if focused { 0x73b4ef } else { 0x344252 }))
            .bg(rgb(0x222d39))
            .hover(|d| d.bg(rgb(0x334253)))
    }
    pub(crate) fn choice(&self, label: String) -> Div {
        div()
            .flex()
            .items_center()
            .justify_between()
            .gap_2()
            .child(div().min_w_0().truncate().child(label))
            .child(Icon::Down.draw(self.ui(14.), 0x9baec2))
    }

    fn search(&mut self, cx: &App) {
        self.find_current = self.query.is_empty();
        self.scroll = gpui::UniformListScrollHandle::new();
        self.scanned = 0;
        self.selected = 0;
        self.choices.clear();
        self.scan(cx);
    }

    fn row_height(&self) -> Pixels {
        self.ui(30.)
    }

    #[expect(
        clippy::cast_possible_truncation,
        clippy::cast_sign_loss,
        reason = "count complete visible rows in the list viewport"
    )]
    fn page(&self) -> usize {
        ((self.scroll.0.borrow().base_handle.bounds().size.height / self.row_height()).floor()
            as usize)
            .max(1)
    }

    fn select(&mut self, index: usize) {
        self.find_current = false;
        self.selected = index.min(self.choices.len().saturating_sub(1));
        self.scroll
            .scroll_to_item(self.selected, gpui::ScrollStrategy::Nearest);
    }

    fn scanning(&self) -> bool {
        self.picker.is_some() && self.scanned < self.names.len()
    }

    fn scan(&mut self, cx: &App) {
        let query = self.query.to_lowercase();
        let mut probes = 0;
        while self.scanning() && probes < FONT_PROBES {
            let name = &self.names[self.scanned];
            self.scanned += 1;
            if !name.to_lowercase().contains(&query) {
                continue;
            }
            if self.picker == Some(Terminal) {
                probes += 1;
                if !fixed(cx.text_system(), name) {
                    continue;
                }
            }
            self.choices.push(name.clone());
            if self.find_current
                && self
                    .picker
                    .is_some_and(|role| self.faces[role as usize].family.as_ref() == name)
            {
                self.select(self.choices.len() - 1);
            }
        }
    }
}

impl Desktop {
    pub(crate) fn open_settings(&mut self, cx: &mut Context<'_, Self>) {
        self.voice.interrupted();
        self.master.interrupt_jump();
        self.menus = Default::default();
        self.pressed = None;
        self.prefix = false;
        self.marked.clear();
        self.settings.open = true;
        cx.notify();
    }

    fn back(&mut self, cx: &mut Context<'_, Self>) {
        self.marked.clear();
        if self.voice.picking() {
            self.microphones(cx);
        } else if !self.speech_back() && self.settings.picker.take().is_none() {
            self.settings.open = false;
        }
        cx.notify();
    }

    /// Leaves Settings from any of its pages. Settings takes every key while it
    /// is open, so whatever the sidebar beside it opens has to call this first.
    pub(crate) fn close_settings(&mut self, cx: &mut Context<'_, Self>) {
        if !self.settings.open {
            return;
        }
        self.marked.clear();
        if self.voice.picking() {
            self.microphones(cx);
        }
        while self.speech_back() {}
        self.settings.picker = None;
        self.settings.open = false;
        cx.notify();
    }

    fn pick(&mut self, role: Role, cx: &mut Context<'_, Self>) {
        let s = &mut self.settings;
        s.active = Some(role);
        s.picker = Some(role);
        s.query.clear();
        s.search(cx);
        cx.notify();
    }

    pub(crate) fn filter_fonts(&mut self, text: &str, cx: &mut Context<'_, Self>) {
        if self.speech_page() {
            self.speech_text(text, cx);
            return;
        }
        let s = &mut self.settings;
        if s.picker.is_some() {
            s.query.extend(
                text.chars()
                    .filter(|c| !c.is_control())
                    .take(FONT_QUERY.saturating_sub(s.query.chars().count())),
            );
            s.search(cx);
        }
    }

    fn step_size(&mut self, role: Role, delta: i16, cx: &mut Context<'_, Self>) {
        let size = self.settings.faces[role as usize]
            .size
            .saturating_add_signed(delta);
        self.set_font(role, Change::Size(size), cx);
    }

    fn step_scale(&mut self, delta: i16, window: &mut Window, cx: &mut Context<'_, Self>) {
        let scale = self.settings.scale.saturating_add_signed(delta);
        self.set_scale(scale, window, cx);
    }

    fn settings_key(
        &mut self,
        k: &Keystroke,
        held: bool,
        w: &mut Window,
        cx: &mut Context<'_, Self>,
    ) {
        if self.window_binding(shepr_config::WindowKey::Meters, k) {
            if !held {
                self.toggle_meters(cx);
            }
            return;
        }
        if self.window_binding(shepr_config::WindowKey::ResetLayout, k) {
            if !held {
                self.local_command(shepr_config::WindowKey::ResetLayout, w, cx);
            }
            return;
        }
        if k.key == "escape" || self.window_binding(shepr_config::WindowKey::Settings, k) {
            if !held {
                self.back(cx);
            }
            return;
        }
        if self.voice.picking() {
            return;
        }
        if self.speech_page() {
            self.speech_keys(k, held, cx);
            return;
        }
        let s = &mut self.settings;
        if let Some(role) = s.picker {
            match k.key.as_str() {
                "up" => s.select(s.selected.saturating_sub(1)),
                "down" => s.select(s.selected + 1),
                "pagedown" => s.select(s.selected + s.page()),
                "pageup" => s.select(s.selected.saturating_sub(s.page())),
                "backspace" => {
                    s.query.pop();
                    s.search(cx);
                }
                "enter" | "return" if !held => {
                    if let Some(name) = s.choices.get(s.selected).cloned() {
                        self.set_font(role, Change::Family(name), cx);
                    }
                }
                _ if crate::input::paste_shortcut(k, true) => {
                    if let Some(text) = cx
                        .read_clipboard(gpui::ClipboardKind::Standard)
                        .and_then(|i| i.text())
                    {
                        self.filter_fonts(&text, cx);
                    }
                }
                _ if !k.modifiers.control && !k.modifiers.platform && !k.modifiers.alt => {
                    if let Some(text) = &k.key_char {
                        self.filter_fonts(text, cx);
                    }
                }
                _ => {}
            }
        } else {
            let active = s.active;
            match k.key.as_str() {
                "d" => self.speech_panel(cx),
                "up" | "down" | "tab" => {
                    let reverse = k.key == "up" || k.modifiers.shift;
                    let index = active.map_or(0, |role| role as usize + 1);
                    let next = (index + if reverse { 3 } else { 1 }) % 4;
                    s.active = [None, Some(Title), Some(Body), Some(Terminal)][next];
                    // The Fonts heading sits between the scale and the fonts.
                    s.page_scroll
                        .scroll_to_item(s.problems.len() + next + usize::from(next > 0));
                }
                key => match (active, key) {
                    (None, "left" | "-") => self.step_scale(-SCALE_STEP, w, cx),
                    (None, "right" | "+" | "=") => self.step_scale(SCALE_STEP, w, cx),
                    (None, "0") => self.set_scale(SCALE_DEFAULT, w, cx),
                    (Some(role), "left" | "-") => self.step_size(role, -1, cx),
                    (Some(role), "right" | "+" | "=") => self.step_size(role, 1, cx),
                    (Some(role), "0") => {
                        self.set_font(role, Change::Size(role.default_size()), cx);
                    }
                    (Some(role), "enter" | "return") if !held => self.pick(role, cx),
                    _ => {}
                },
            }
        }
        cx.notify();
    }

    fn control(
        &self,
        name: String,
        label: String,
        cx: &Context<'_, Self>,
        action: impl Fn(&mut Self, &mut Context<'_, Self>) + 'static,
    ) -> impl IntoElement {
        self.window_control(name, label, cx, move |d, _, cx| action(d, cx))
    }

    /// A control whose action changes the window itself.
    fn window_control(
        &self,
        name: String,
        label: String,
        cx: &Context<'_, Self>,
        action: impl Fn(&mut Self, &mut Window, &mut Context<'_, Self>) + 'static,
    ) -> impl IntoElement {
        let list = matches!(name.as_str(), "Title font" | "Body font" | "Terminal font");
        self.settings
            .field(false)
            .id(name.clone())
            .role(gpui::Role::Button)
            .aria_label(name)
            .when(list, |d| d.aria_value(label.clone()))
            .cursor_pointer()
            .child(if list {
                self.settings.choice(label)
            } else {
                let step = if label == "-" {
                    Icon::Minus
                } else {
                    Icon::Plus
                };
                div()
                    .py(px(3.))
                    .child(step.draw(self.settings.ui(12.), self.layout.style.text))
            })
            .on_click(cx.listener(move |d, _, w, cx| action(d, w, cx)))
    }

    fn switch(
        &self,
        label: &'static str,
        on: bool,
        cx: &Context<'_, Self>,
        action: fn(&mut Self, &mut Context<'_, Self>),
    ) -> Div {
        let value = if on { "On" } else { "Off" };
        self.settings.setting(label).child(
            chrome::toggle(&self.settings, on)
                .id(label)
                .cursor_pointer()
                .role(gpui::Role::Button)
                .aria_label(format!("Toggle {label}"))
                .aria_value(value)
                .aria_selected(on)
                .on_click(cx.listener(move |d, _, _, cx| action(d, cx))),
        )
    }

    /// Restores a default. It keeps its place in the row while there is
    /// nothing to restore, so the columns hold still.
    fn reset(&self, name: String, changed: bool) -> gpui::Stateful<Div> {
        let s = &self.settings;
        let hint = name.clone();
        div()
            .id(name.clone())
            .role(gpui::Role::Button)
            .aria_label(name)
            .aria_disabled(!changed)
            .flex_none()
            .p_1()
            .rounded_md()
            .cursor_pointer()
            .hover(|d| d.bg(rgb(0x334253)))
            .tooltip(move |_, cx| cx.new(|_| crate::sidebar::Hint(hint.clone())).into())
            .when(!changed, Styled::invisible)
            .child(Icon::Reset.draw(s.ui(14.), 0x9baec2))
    }

    /// A row the arrow keys change, marked while they do.
    fn keyed(&self, active: bool) -> Div {
        div()
            .rounded_md()
            .px(px(chrome::PAD - 1.))
            .border_1()
            .border_color(gpui::rgba(if active { 0x73b4efff } else { 0 }))
    }

    fn scale_row(&self, cx: &Context<'_, Self>) -> Div {
        let s = &self.settings;
        let value = format!("{}%", s.scale);
        let controls = div()
            .flex()
            .items_center()
            .justify_end()
            .gap_1()
            .flex_none()
            .child(
                self.reset("Reset scale".into(), s.scale != SCALE_DEFAULT)
                    .on_click(cx.listener(|d, _, w, cx| d.set_scale(SCALE_DEFAULT, w, cx))),
            )
            .child(
                self.window_control("Decrease scale".into(), "-".into(), cx, |d, w, cx| {
                    d.step_scale(-SCALE_STEP, w, cx);
                }),
            )
            .child(
                div()
                    .id("scale")
                    .role(gpui::Role::Label)
                    .aria_label("Scale")
                    .aria_value(value.clone())
                    .text_center()
                    .w(s.ui(50.))
                    .child(value),
            )
            .child(
                self.window_control("Increase scale".into(), "+".into(), cx, |d, w, cx| {
                    d.step_scale(SCALE_STEP, w, cx);
                }),
            );
        self.keyed(s.active.is_none())
            .child(s.setting("Scale").child(controls))
    }

    fn font_rows(
        &self,
        mut rows: gpui::Stateful<Div>,
        cx: &Context<'_, Self>,
    ) -> gpui::Stateful<Div> {
        let s = &self.settings;
        rows = rows
            .child(self.scale_row(cx))
            .child(self.keyed(false).child(s.group("Fonts (px)")));
        for role in [Title, Body, Terminal] {
            let name = role.name();
            let face = &s.faces[role as usize];

            let size = div()
                .flex()
                .items_center()
                .gap_1()
                .flex_none()
                .child(self.control(
                    format!("Decrease {name} size"),
                    "-".into(),
                    cx,
                    move |d, cx| d.step_size(role, -1, cx),
                ))
                .child(
                    chrome::figures(div())
                        .id(format!("{name}-size"))
                        .role(gpui::Role::Label)
                        .aria_label(format!("{name} size"))
                        .aria_value(format!("{} px", face.size))
                        .text_center()
                        .w(s.ui(24.))
                        .child(face.size.to_string()),
                )
                .child(self.control(
                    format!("Increase {name} size"),
                    "+".into(),
                    cx,
                    move |d, cx| d.step_size(role, 1, cx),
                ));
            let family = s.default_family(role);
            let changed = face.requested != family || face.size != role.default_size();
            let controls = div()
                .flex()
                .items_center()
                .gap_1()
                .flex_1()
                .min_w_0()
                .child(div().flex_1().min_w_0().child(self.control(
                    format!("{name} font"),
                    face.requested.clone(),
                    cx,
                    move |d, cx| d.pick(role, cx),
                )))
                .child(
                    self.reset(format!("Reset {name}"), changed)
                        .on_click(cx.listener(move |d, _, _, cx| {
                            let family = d.settings.default_family(role).to_owned();
                            d.set_font(role, Change::Family(family), cx);
                            d.set_font(role, Change::Size(role.default_size()), cx);
                        })),
                )
                .child(size);
            let row = self
                .keyed(s.active == Some(role))
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap_1()
                        .min_h(s.ui(38.))
                        .child(div().flex_none().w(s.ui(70.)).child(role.label()))
                        .child(controls),
                )
                .when(face.family.as_ref() != face.requested, |r| {
                    r.child(
                        s.hint()
                            .text_color(rgb(0xffbf83))
                            .child(format!("Unavailable. Using {FAMILY}.")),
                    )
                });
            rows = rows.child(row);
        }
        let style = self.layout.style;
        for (active, key, n) in [
            (style.explicit_font, "font", style.font),
            (style.explicit_small, "small", style.small),
        ] {
            if active {
                rows = rows.child(
                    s.hint()
                        .child(format!("Lua overrides chrome {key} ({n} px).")),
                );
            }
        }
        rows.child(self.keyed(false).child(self.switch(
            "Vector text",
            s.vector,
            cx,
            Self::toggle_vector,
        )))
        .child(self.keyed(false).child(s.group("Dictation")))
        .child(
            self.keyed(false)
                .id("speech")
                .role(gpui::Role::Button)
                .aria_label("Speech and phrases")
                .cursor_pointer()
                .hover(|d| d.bg(rgb(0x334253)))
                .tooltip(|_, cx| {
                    cx.new(|_| crate::sidebar::Hint("Speech and phrases  d".into()))
                        .into()
                })
                .on_click(cx.listener(|d, _, _, cx| d.speech_panel(cx)))
                .child(
                    s.setting("Speech and phrases")
                        // Its ink ends short of its box.
                        .child(Icon::Forward.draw(s.ui(14.), 0x9baec2).mr(px(-4.))),
                ),
        )
        .child(self.keyed(false).child(s.group("Debug")))
        .child(self.keyed(false).child(self.switch(
            "Performance meters",
            self.meters.is_some(),
            cx,
            Self::toggle_meters,
        )))
    }

    fn samples(&self, role: Role, cx: &Context<'_, Self>) -> Div {
        let s = &self.settings;

        let mut rows = div().flex_1().min_h_0().flex().flex_col().gap_1().child(
            div()
                .id("font-filter")
                .role(gpui::Role::TextInput)
                .aria_label("Filter fonts")
                .aria_value(s.query.clone())
                .p_2()
                .bg(rgb(0x101822))
                .child(if s.query.is_empty() {
                    "Type to filter".to_owned()
                } else {
                    format!("{}|", s.query)
                }),
        );
        if s.scanning() {
            rows = rows.child("Checking fonts...");
        } else if s.choices.is_empty() {
            rows = rows.child("No matching fonts");
        }
        rows.child(
            gpui::uniform_list(
                "families",
                s.choices.len(),
                cx.processor(move |d, range: std::ops::Range<usize>, _, cx| {
                    let s = &d.settings;
                    range
                        .map(|i| {
                            let name = s.choices[i].clone();
                            let choice = name.clone();
                            div()
                                .id(("family", i))
                                .role(gpui::Role::ListBoxOption)
                                .aria_label(name.clone())
                                .aria_selected(i == s.selected)
                                .h(s.row_height())
                                .w_full()
                                .flex()
                                .items_center()
                                .px_2()
                                .gap_2()
                                .rounded_md()
                                .cursor_pointer()
                                .when(i == s.selected, |d| d.bg(rgb(0x30547b)))
                                .hover(|d| d.bg(rgb(0x394961)))
                                .child(div().flex_1().min_w_0().truncate().child(name.clone()))
                                .child(
                                    div()
                                        .font_family(name)
                                        .text_color(rgb(0xc1d7eb))
                                        .child("Aa 012"),
                                )
                                .on_click(cx.listener(move |d, _, _, cx| {
                                    d.set_font(role, Change::Family(choice.clone()), cx);
                                }))
                        })
                        .collect()
                }),
            )
            .track_scroll(&s.scroll)
            .flex_1()
            .min_h_0()
            .w_full(),
        )
    }

    pub(crate) fn with_settings(
        &self,
        root: Div,
        window: &mut Window,
        cx: &Context<'_, Self>,
    ) -> Div {
        let s = &self.settings;
        if !s.open {
            return root;
        }
        if s.scanning() {
            cx.on_next_frame(window, |d, _, cx| {
                if d.settings.scanning() {
                    d.settings.scan(cx);
                    cx.notify();
                }
            });
        }
        let style = self.layout.style;
        let page = if self.speech_page() {
            Some("Speech and phrases".to_owned())
        } else {
            s.picker.map(|role| format!("{} font", role.label()))
        };
        let back = page.is_some().then(|| {
            chrome::icon_button(s, style, Icon::Back, "Back settings", "Esc", false)
                .on_click(cx.listener(|d, _, _, cx| d.back(cx)))
        });
        let close = chrome::icon_button(
            s,
            style,
            Icon::Close,
            "Done settings",
            &self.shortcut_label(shepr_config::WindowKey::Settings),
            false,
        )
        .on_click(cx.listener(|d, _, _, cx| d.close_settings(cx)));
        let mut card = div()
            .w(s.panel_width())
            .occlude()
            .max_w_full()
            .h_full()
            .flex()
            .flex_col()
            .pb(px(12.) + self.indicator_height())
            .bg(rgb(style.chrome))
            .border_l_1()
            .border_color(rgb(chrome::EDGE))
            .shadow_lg()
            .text_color(rgb(style.text))
            .font_family(s.body())
            .text_size(s.ui(14.))
            .line_height(s.ui(20.))
            .child(chrome::header(
                s,
                page.unwrap_or_else(|| "Settings".into()),
                back,
                close,
            ));
        if self.speech_page() {
            card = card.child(self.speech_controls(cx).px(px(chrome::INSET + chrome::PAD)));
        } else if let Some(role) = s.picker {
            card = card.child(self.samples(role, cx).px(px(chrome::INSET + chrome::PAD)));
        } else {
            let mut content = div()
                .id("settings-page")
                .track_scroll(&s.page_scroll)
                .px(px(chrome::INSET))
                .flex_1()
                .min_h_0()
                .overflow_y_scroll();
            for (_, problem) in &s.problems {
                content = content.child(div().text_color(rgb(0xffbf83)).child(problem.clone()));
            }
            card = card.child(self.font_rows(content, cx));
        }
        // Beside the panel the sidebar keeps working. No key or click reaches
        // a pane while Settings is open (`Desktop::pane_input`).
        let overlay = div()
            .absolute()
            .inset_0()
            .when(self.voice.picking(), gpui::InteractiveElement::occlude)
            .flex()
            .justify_end()
            .child(card)
            .when(self.voice.picking(), |d| d.child(self.microphone_menu(cx)));
        div()
            .relative()
            .size_full()
            .child(root)
            .child(gpui::deferred(overlay).with_priority(5))
            .capture_key_down(cx.listener(|d, e: &gpui::KeyDownEvent, w, cx| {
                d.consumed_keys.insert(e.keystroke.key.clone(), false);
                d.settings_key(&e.keystroke, e.is_held, w, cx);
                cx.stop_propagation();
            }))
            .capture_key_up(cx.listener(|d, e: &gpui::KeyUpEvent, _, cx| {
                d.consumed_keys.remove(&e.keystroke.key);
                cx.stop_propagation();
            }))
    }
}
