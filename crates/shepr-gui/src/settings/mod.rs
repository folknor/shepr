//! Window typography and its host-local choices. Keep the requested face
//! even when this installation can only show the bundled fallback.
mod panel;

use crate::{
    Desktop,
    limits::{SCALE, SCALE_DEFAULT, SCALE_STEP},
    terminal::FAMILY,
    voice::preferences,
};
use gpui::{App, Context, Pixels, SharedString, TextSystem, font, px};
use shepr_layout::Style;

#[derive(Clone, Copy, PartialEq, Eq)]
enum Role {
    Title,
    Body,
    Terminal,
}
use Role::{Body, Terminal, Title};

impl Role {
    fn name(self) -> &'static str {
        match self {
            Title => "Title",
            Body => "Body",
            Terminal => "Terminal",
        }
    }
    /// What the page calls it. [`Self::name`] also names its files.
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
    fn file(self, size: bool) -> String {
        format!(
            "{}-{}",
            self.name().to_lowercase(),
            if size { "size" } else { "font" }
        )
    }
}

fn parse_scale(bytes: &[u8]) -> Option<u16> {
    std::str::from_utf8(bytes)
        .ok()?
        .parse()
        .ok()
        .filter(|n| SCALE.contains(n))
}

fn load_scale(problems: &mut Vec<String>) -> u16 {
    preferences::read("scale", parse_scale, problems).unwrap_or(SCALE_DEFAULT)
}

/// The remembered scale as a window zoom, for opening the window. The settings read it
/// again and report a damaged file.
pub(crate) fn opening_zoom() -> f32 {
    f32::from(load_scale(&mut Vec::new())) / 100.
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
    fn load(role: Role, names: &[String], cx: &App, problems: &mut Vec<String>) -> Self {
        let requested = preferences::read(
            &role.file(false),
            |b| {
                let name = std::str::from_utf8(b).ok()?;
                (!name.trim().is_empty() && !name.contains(char::is_control))
                    .then(|| name.to_owned())
            },
            problems,
        )
        .unwrap_or_else(|| {
            if role == Terminal {
                FAMILY.into()
            } else {
                interface(names)
            }
        });
        let size = preferences::read(&role.file(true), |b| parse_size(role, b), problems)
            .unwrap_or_else(|| role.default_size());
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
    pub problems: Vec<String>,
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
    pub(crate) fn load(cx: &App) -> Self {
        let mut names = cx.text_system().all_font_names();
        names.retain(|n| n != "shepr Emoji Set" && n != FAMILY);
        names.insert(0, FAMILY.into());
        let mut problems = Vec::new();
        let faces = [Title, Body, Terminal].map(|r| Face::load(r, &names, cx, &mut problems));
        let mut settings = Self::new(names, faces, problems);
        settings.vector = settings.flag("vector-text");
        settings.scale = load_scale(&mut settings.problems);
        settings
    }
    fn new(names: Vec<String>, faces: [Face; 3], problems: Vec<String>) -> Self {
        Self {
            open: false,
            vector: false,
            problems,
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
    pub(super) fn flag(&mut self, key: &str) -> bool {
        preferences::read(
            key,
            |b| match b {
                b"true" => Some(true),
                b"false" => Some(false),
                _ => None,
            },
            &mut self.problems,
        )
        .unwrap_or_default()
    }
    pub(super) fn save_flag(&mut self, key: &str, value: bool) {
        self.problems.retain(|e| !e.contains(key));
        if let Err(e) = preferences::write(key, value.to_string().as_bytes()) {
            self.problems.push(format!("Cannot save {key}: {e}"));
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
        s.save_flag("vector-text", s.vector);
        cx.notify();
    }
    fn set_scale(&mut self, value: u16, window: &mut gpui::Window, cx: &mut Context<'_, Self>) {
        let s = &mut self.settings;
        s.scale = value.clamp(*SCALE.start(), *SCALE.end());
        s.active = None;
        s.problems.retain(|e| !e.contains("scale"));
        if let Err(e) = preferences::write("scale", s.scale.to_string().as_bytes()) {
            s.problems.push(format!("Cannot save scale: {e}"));
        }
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
                (role.file(false), name)
            }
            Change::Size(value) => {
                face.size = value.clamp(*role.range().start(), *role.range().end());
                (role.file(true), face.size.to_string())
            }
        };
        self.settings
            .problems
            .retain(|error| !error.contains(&file));
        if let Err(e) = preferences::write(&file, data.as_bytes()) {
            self.settings
                .problems
                .push(format!("Cannot save {file}: {e}"));
        }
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
            vec![],
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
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
