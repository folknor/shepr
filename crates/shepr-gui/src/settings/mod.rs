//! Window typography and its host-local choices. Keep the requested face
//! even when this installation can only show the bundled fallback.
mod panel;

use crate::{
    Desktop,
    limits::{SCALE, SCALE_DEFAULT, SCALE_STEP},
    preferences::{Key, Problems, Role, Store, Writer},
    terminal::FAMILY,
};
use gpui::{App, Context, Pixels, SharedString, TextSystem, font, px};
use shepr_layout::Style;

use Role::{Body, Terminal, Title};

impl Role {
    fn name(self) -> &'static str {
        match self {
            Title => "Title",
            Body => "Body",
            Terminal => "Terminal",
        }
    }
    /// What the page calls it.
    fn label(self) -> &'static str {
        match self {
            Title => "Titles",
            Body => "Interface",
            Terminal => "Terminal",
        }
    }
    fn default_size(self) -> u16 {
        match self {
            Title => 16,
            Body => 14,
            Terminal => 15,
        }
    }
    fn range(self) -> std::ops::RangeInclusive<u16> {
        match self {
            Title => 11..=26,
            Body => 10..=22,
            Terminal => 9..=36,
        }
    }
}

fn parse_scale(bytes: &[u8]) -> Option<u16> {
    std::str::from_utf8(bytes)
        .ok()?
        .parse()
        .ok()
        .filter(|n| SCALE.contains(n))
}

pub(crate) struct Initial {
    faces: [(Role, Option<String>, u16); 3],
    scale: u16,
    vector: bool,
    pub meters: bool,
    pub builds: bool,
}

impl Initial {
    pub fn read(store: &mut Store) -> Self {
        let faces = [Title, Body, Terminal].map(|role| {
            let requested = store.read(Key::Font(role), |bytes| {
                let name = std::str::from_utf8(bytes).ok()?;
                (!name.trim().is_empty() && !name.contains(char::is_control))
                    .then(|| name.to_owned())
            });
            let size = store.read(Key::Size(role), |b| parse_size(role, b))
                .unwrap_or_else(|| role.default_size());
            (role, requested, size)
        });
        let scale = store.read(Key::Scale, parse_scale).unwrap_or(SCALE_DEFAULT);
        let mut flag = |key| {
            store.read(key, |b| match b {
                b"true" => Some(true),
                b"false" => Some(false),
                _ => None,
            }).unwrap_or_default()
        };
        Self {
            faces,
            scale,
            vector: flag(Key::Vector),
            meters: flag(Key::Meters),
            builds: flag(Key::Builds),
        }
    }

    pub fn zoom(&self) -> f32 {
        f32::from(self.scale) / 100.
    }
}

pub(crate) struct Face {
    requested: String,
    pub family: SharedString,
    pub size: u16,
}

fn fixed(ts: &TextSystem, name: &str) -> bool {
    let id = ts.resolve_font(&font(name.to_owned()));
    let width = |c| ts.advance(id, px(32.), c).ok().map(|s| s.width);
    width('M').is_some_and(|m| {
        m > px(0.)
            && ['i', 'W', '0', ' ', '.']
                .into_iter()
                .all(|c| width(c) == Some(m))
    })
}

fn parse_size(role: Role, bytes: &[u8]) -> Option<u16> {
    std::str::from_utf8(bytes)
        .ok()?
        .parse()
        .ok()
        .filter(|n| role.range().contains(n))
}

/// Labels and buttons are easier to read in a proportional face. None is
/// bundled, so take the first the desktop has. Names that are missing here
/// leave the terminal face.
const INTERFACE: [&str; 4] = ["Adwaita Sans", "Inter", "Cantarell", "Noto Sans"];

fn interface(names: &[String]) -> String {
    INTERFACE
        .into_iter()
        .find(|family| names.iter().any(|name| name == family))
        .unwrap_or(FAMILY)
        .to_owned()
}

impl Face {
    fn resolve(
        role: Role,
        names: &[String],
        cx: &App,
        requested: Option<String>,
        size: u16,
    ) -> Self {
        let requested = requested.unwrap_or_else(|| {
            if role == Terminal {
                FAMILY.into()
            } else {
                interface(names)
            }
        });
        let family = if names.contains(&requested)
            && (role != Terminal || fixed(cx.text_system(), &requested))
        {
            requested.clone().into()
        } else {
            FAMILY.into()
        };
        Self {
            requested,
            family,
            size,
        }
    }
}

pub(crate) struct Settings {
    pub open: bool,
    vector: bool,
    problems: Problems,
    pub writer: Writer,
    scale: u16,
    faces: [Face; 3],
    /// The default of everything but the terminal.
    interface: String,
    names: Vec<String>,
    picker: Option<Role>,
    query: String,
    selected: usize,
    choices: Vec<String>,
    scanned: usize,
    find_current: bool,
    scroll: gpui::UniformListScrollHandle,
    /// The row the arrow keys change. None is the scale.
    active: Option<Role>,
    page_scroll: gpui::ScrollHandle,
}

impl Settings {
    pub(crate) fn load(cx: &App, initial: Initial, writer: Writer, problems: Problems) -> Self {
        let mut names = cx.text_system().all_font_names();
        names.retain(|n| n != "shepr Emoji Set" && n != FAMILY);
        names.insert(0, FAMILY.into());
        let faces = initial.faces.map(|(role, requested, size)| {
            Face::resolve(role, &names, cx, requested, size)
        });
        let mut settings = Self::new(names, faces, writer, problems);
        settings.vector = initial.vector;
        settings.scale = initial.scale;
        settings
    }
    fn new(names: Vec<String>, faces: [Face; 3], writer: Writer, problems: Problems) -> Self {
        Self {
            open: false,
            vector: false,
            problems,
            writer,
            scale: SCALE_DEFAULT,
            faces,
            interface: interface(&names),
            names,
            picker: None,
            query: String::new(),
            selected: 0,
            choices: vec![],
            scanned: 0,
            find_current: false,
            scroll: gpui::UniformListScrollHandle::new(),
            active: Some(Body),
            page_scroll: Default::default(),
        }
    }
    // The meters and build panels still pass their command names. Only
    // these two names can reach the store through this entry point.
    pub(super) fn save_flag(&self, name: &str, value: bool) {
        let key = [Key::Meters, Key::Builds].into_iter()
            .find(|key| key.name() == name)
            .expect("known window flag");
        self.writer.save(key, value.to_string());
    }

    pub(super) fn saved(&mut self, key: Key, result: std::io::Result<()>) {
        self.problems.retain(|(k, _)| *k != key);
        if let Err(error) = result {
            self.problems.push((key, format!("Cannot save {}: {error}", key.name())));
        }
    }

    pub(super) fn apply_text(&self, cx: &mut App) {
        cx.set_glyph_rendering(if self.vector {
            gpui::GlyphRendering::Vector
        } else {
            gpui::GlyphRendering::Sprites
        });
    }
    // GPUI draws sprites where the adapter cannot do outlines, and has no
    // public way to ask. Name the request, not the result.
    pub(super) fn mode(&self) -> &'static str {
        if self.vector {
            "Vector requested"
        } else {
            "Sprites"
        }
    }
    fn default_family(&self, role: Role) -> &str {
        if role == Terminal {
            FAMILY
        } else {
            &self.interface
        }
    }
    /// What the panel takes from a window `available` wide. Where the panes
    /// would get too little it takes nothing and covers them instead.
    pub(crate) fn width(&self, available: Pixels) -> Pixels {
        let panel = self.panel_width();
        if self.open && available >= panel + px(460.) {
            panel
        } else {
            px(0.)
        }
    }
    fn panel_width(&self) -> Pixels {
        self.ui(384.).floor()
    }
    pub(crate) fn terminal(&self) -> &Face {
        &self.faces[Terminal as usize]
    }
    pub(crate) fn body(&self) -> SharedString {
        self.faces[Body as usize].family.clone()
    }
    pub(crate) fn title(&self) -> SharedString {
        self.faces[Title as usize].family.clone()
    }
    pub(crate) fn heading(&self, default: f32) -> Pixels {
        px(default * f32::from(self.faces[Title as usize].size) / 16.)
    }
    pub(crate) fn ui(&self, default: f32) -> Pixels {
        px(default * f32::from(self.faces[Body as usize].size) / 14.)
    }
    pub(crate) fn chrome_title(&self, style: Style, default: f32) -> Pixels {
        if style.explicit_font {
            px(f32::from(style.font) + default - 14.)
        } else {
            self.heading(default)
        }
    }
    pub(crate) fn apply(&self, style: &mut Style) {
        let size = self.faces[Body as usize].size;
        if !style.explicit_font {
            style.font = size;
        }
        if !style.explicit_small {
            style.small = size - 2;
        }
    }
}

enum Change {
    Family(String),
    Size(u16),
}

impl Desktop {
    pub(super) fn toggle_vector(&mut self, cx: &mut Context<'_, Self>) {
        let s = &mut self.settings;
        s.vector = !s.vector;
        s.apply_text(cx);
        s.writer.save(Key::Vector, s.vector.to_string());
        cx.notify();
    }
    fn set_scale(&mut self, value: u16, window: &mut gpui::Window, cx: &mut Context<'_, Self>) {
        let s = &mut self.settings;
        s.scale = value.clamp(*SCALE.start(), *SCALE.end());
        s.active = None;
        s.writer.save(Key::Scale, s.scale.to_string());
        window.set_zoom(f32::from(s.scale) / 100., cx);
        // As after a resize, the active tab can be scrolled out of view.
        self.strip = Default::default();
        cx.notify();
    }
    fn set_font(&mut self, role: Role, change: Change, cx: &mut Context<'_, Self>) {
        self.marked.clear();
        let face = &mut self.settings.faces[role as usize];
        let (file, data) = match change {
            Change::Family(name) => {
                face.family = name.clone().into();
                face.requested = name.clone();
                (Key::Font(role), name)
            }
            Change::Size(value) => {
                face.size = value.clamp(*role.range().start(), *role.range().end());
                (Key::Size(role), face.size.to_string())
            }
        };
        self.settings.writer.save(file, data);
        self.settings.active = Some(role);
        self.settings.picker = None;
        self.settings.apply(&mut self.layout.style);
        if role == Body {
            // Changing tab widths can scroll the active workspace out of view.
            self.strip = Default::default();
        }
        if role != Terminal {
            self.master.reflow();
            for (&widget, handle) in &self.scrolls {
                if let Some(index) = self.display.nav.reveal(widget) {
                    crate::chrome::reveal(handle, index);
                }
            }
        }
        cx.notify();
    }
}
impl Settings {
    pub(crate) fn measure(&self, window: &gpui::Window, text: &str, size: f32) -> Pixels {
        let run = gpui::TextRun {
            len: text.len(),
            font: font(self.body()),
            color: gpui::rgb(0).into(),
            background_color: None,
            underline: None,
            strikethrough: None,
        };
        window
            .text_system()
            .layout_line(text, self.ui(size), &[run], None)
            .width
    }
}

#[cfg(test)]
impl Settings {
    pub(crate) fn test_new() -> Self {
        Self::new(
            vec![],
            [Title, Body, Terminal].map(|r| Face {
                requested: FAMILY.into(),
                family: FAMILY.into(),
                size: r.default_size(),
            }),
            Writer::disconnected(),
            vec![],
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn invalid_values_and_reports_stay_with_their_keys() -> std::io::Result<()> {
        let scratch = shepr_test_support::ScratchDir::new("settings");
        let mut store = Store::new(scratch.path().to_owned());
        store.write(Key::Scale, b"101")?;
        store.write(Key::Size(Body), b"0")?;
        store.write(Key::Size(Title), b"20")?;
        store.write(Key::Meters, b"yes")?;
        let initial = Initial::read(&mut store);
        assert_eq!(initial.scale, 101);
        assert_eq!(initial.faces[Body as usize].2, Body.default_size());
        assert_eq!(initial.faces[Title as usize].2, 20);
        assert!(!initial.meters);
        let mut s = Settings::test_new();
        s.problems = store.problems;
        assert_eq!(s.problems.len(), 2);
        s.problems.push((Key::Names, "Ignored the saved trigger scale".into()));
        s.saved(Key::Scale, Ok(()));
        s.saved(Key::Meters, Ok(()));
        assert_eq!(s.problems.len(), 2);
        assert_eq!(s.problems[0].0, Key::Size(Body));
        assert_eq!(s.problems[1].0, Key::Names);
        Ok(())
    }

    #[test]
    fn chrome_respects_each_override_independently() {
        let mut s = Settings::test_new();
        let mut style = Style::default();
        s.apply(&mut style);
        assert_eq!((style.font, style.small), (14, 12));
        assert_eq!(s.heading(22.), px(22.));
        assert_eq!(s.ui(15.), px(15.));
        style.explicit_font = true;
        s.faces[Body as usize].size = 20;
        s.faces[Title as usize].size = 25;
        s.apply(&mut style);
        assert_eq!((style.font, style.small), (14, 18));
        assert_eq!(s.chrome_title(style, 16.), px(16.));
        style.explicit_font = false;
        style.explicit_small = true;
        style.small = 12;
        s.apply(&mut style);
        assert_eq!((style.font, style.small), (20, 12));
        assert_eq!(s.chrome_title(style, 16.), px(25.));
    }
    #[test]
    fn scale_accepts_only_its_range() {
        for (value, scale) in [("50", 50), ("125", 125), ("200", 200)] {
            assert_eq!(parse_scale(value.as_bytes()), Some(scale));
        }
        for value in ["49", "201", "0", "-100", "", "100%", "1.5"] {
            assert_eq!(parse_scale(value.as_bytes()), None);
        }
    }
    #[test]
    fn sizes_reject_invalid_files() {
        assert_eq!(parse_size(Terminal, b"36"), Some(36));
        for value in [b"0".as_slice(), b"37", b"-1", b"", b"15px", b"999999"] {
            assert_eq!(parse_size(Terminal, value), None);
        }
        assert_eq!(parse_size(Body, b"36"), None);
    }
}
