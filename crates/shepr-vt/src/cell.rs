use super::*;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CellColor {
    Palette(u8),
    Rgb(RgbColor),
}

/// The underline shape alacritty's cell flags select.
pub(super) fn underline_from_flags(flags: Flags) -> UnderlineStyle {
    if flags.contains(Flags::UNDERLINE) {
        UnderlineStyle::Single
    } else if flags.contains(Flags::DOUBLE_UNDERLINE) {
        UnderlineStyle::Double
    } else if flags.contains(Flags::UNDERCURL) {
        UnderlineStyle::Curly
    } else if flags.contains(Flags::DOTTED_UNDERLINE) {
        UnderlineStyle::Dotted
    } else if flags.contains(Flags::DASHED_UNDERLINE) {
        UnderlineStyle::Dashed
    } else {
        UnderlineStyle::None
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct CellStyle {
    pub fg_color: Option<CellColor>,
    pub bg_color: Option<CellColor>,
    pub underline_color: Option<CellColor>,
    pub bold: bool,
    pub italic: bool,
    pub faint: bool,
    pub inverse: bool,
    pub invisible: bool,
    pub strikethrough: bool,
    pub underline: UnderlineStyle,
}

/// The tier supplying a resolved default colour. Equal RGB values do not erase ownership.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ColorSource {
    Child,
    Host,
    Builtin,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RenderColors {
    pub background: RgbColor,
    pub foreground: RgbColor,
    pub palette: [RgbColor; shepr_core::limits::PALETTE_COLOR_COUNT],
    pub foreground_source: ColorSource,
    pub background_source: ColorSource,
    pub(super) child_palette: [Option<RgbColor>; shepr_core::limits::PALETTE_COLOR_COUNT],
}

impl RenderColors {
    /// Explicit child OSC 4 slots, including writes equal to the host palette.
    pub fn palette_overrides(
        &self,
    ) -> &[Option<RgbColor>; shepr_core::limits::PALETTE_COLOR_COUNT] {
        &self.child_palette
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CellWide {
    Narrow,
    Wide,
    SpacerTail,
    SpacerHead,
}

impl CellWide {
    /// Skip both the gap before a wrapped glyph and its second column in logical text.
    pub const fn is_spacer(self) -> bool {
        matches!(self, Self::SpacerHead | Self::SpacerTail)
    }

    /// Columns occupied by this cell's text; a wide tail contains no text.
    pub const fn columns(self) -> u16 {
        match self {
            Self::Wide => 2,
            Self::SpacerTail => 0,
            Self::Narrow | Self::SpacerHead => 1,
        }
    }

    /// Columns advanced by a grid slot, including a wide character's tail.
    pub const fn grid_width(self) -> u16 {
        match self {
            Self::Wide => 2,
            _ => 1,
        }
    }
}

/// How a row joins its neighbours.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct RowWrap {
    /// The row's text continues on the next row.
    pub soft_wrapped: bool,
    /// The row continues the previous row's text.
    pub wrap_continuation: bool,
}

pub(super) fn cell_wide(cell: &Cell) -> CellWide {
    if cell.flags.contains(Flags::WIDE_CHAR) {
        CellWide::Wide
    } else if cell.flags.contains(Flags::WIDE_CHAR_SPACER) {
        CellWide::SpacerTail
    } else if cell.flags.contains(Flags::LEADING_WIDE_CHAR_SPACER) {
        CellWide::SpacerHead
    } else {
        CellWide::Narrow
    }
}

fn cell_zerowidth(cell: &Cell) -> &[char] {
    cell.zerowidth().unwrap_or(&[])
}

/// Borrowed text with terminal blanks distinguished from Unicode whitespace.
#[derive(Debug, Clone, Copy)]
pub enum CellText<'a> {
    Empty,
    Grapheme { base: char, zerowidth: &'a [char] },
}

/// One classification for the text-facing cell adapters. Empty cells,
/// spacers and kitty graphics placeholders all represent a blank cell.
pub(super) fn cell_text(cell: &Cell) -> CellText<'_> {
    if cell
        .flags
        .intersects(Flags::WIDE_CHAR_SPACER | Flags::LEADING_WIDE_CHAR_SPACER)
        || u32::from(cell.c) == KITTY_UNICODE_PLACEHOLDER
    {
        return CellText::Empty;
    }
    let zerowidth = cell_zerowidth(cell);
    if (cell.c == ' ' || cell.c == '\t') && zerowidth.is_empty() {
        return CellText::Empty;
    }
    CellText::Grapheme {
        base: if cell.c == '\t' { ' ' } else { cell.c },
        zerowidth,
    }
}

impl CellText<'_> {
    /// Append one grid slot. Logical readers skip spacers before appending.
    pub fn append_to(self, out: &mut String) {
        match self {
            Self::Empty => out.push(' '),
            Self::Grapheme { base, zerowidth } => {
                out.push(base);
                out.extend(zerowidth.iter().copied());
            }
        }
    }
}

fn cell_color(color: Color) -> Option<CellColor> {
    match color {
        Color::Named(named) => {
            let index = named as usize;
            (index < shepr_term::NAMED_COLOR_COUNT)
                .then(|| CellColor::Palette(u8::try_from(index).unwrap_or(u8::MAX)))
        }
        Color::Indexed(index) => Some(CellColor::Palette(index)),
        Color::Spec(rgb) => Some(CellColor::Rgb(super::color::rgb_from_vte(rgb))),
    }
}

fn resolve_cell_color(color: CellColor, colors: &RenderColors) -> RgbColor {
    match color {
        CellColor::Palette(index) => colors.palette[usize::from(index)],
        CellColor::Rgb(rgb) => rgb,
    }
}

pub(super) fn cell_style(cell: &Cell) -> CellStyle {
    let flags = cell.flags;
    CellStyle {
        fg_color: cell_color(cell.fg),
        bg_color: cell_color(cell.bg),
        underline_color: cell.underline_color().and_then(cell_color),
        bold: flags.contains(Flags::BOLD),
        italic: flags.contains(Flags::ITALIC),
        faint: flags.contains(Flags::DIM),
        inverse: flags.contains(Flags::INVERSE),
        invisible: flags.contains(Flags::HIDDEN),
        strikethrough: flags.contains(Flags::STRIKEOUT),
        underline: underline_from_flags(flags),
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CellBasicData {
    pub wide: CellWide,
    pub has_hyperlink: bool,
    pub has_styling: bool,
    pub style: CellStyle,
}

impl Default for CellBasicData {
    fn default() -> Self {
        Self {
            wide: CellWide::Narrow,
            has_hyperlink: false,
            has_styling: false,
            style: CellStyle::default(),
        }
    }
}

#[derive(Clone, Copy)]
pub struct CellView<'a> {
    pub(super) cell: &'a Cell,
    pub(super) colors: &'a RenderColors,
}

impl CellView<'_> {
    pub fn basic_data(&self) -> CellBasicData {
        let cell = self.cell;
        let style = cell_style(cell);
        CellBasicData {
            wide: cell_wide(cell),
            has_hyperlink: cell.hyperlink().is_some(),
            has_styling: style != CellStyle::default(),
            style,
        }
    }

    pub fn wide(&self) -> CellWide {
        cell_wide(self.cell)
    }

    pub fn has_hyperlink(&self) -> bool {
        self.cell.hyperlink().is_some()
    }

    /// The cell's explicit foreground resolved to RGB; `None` for default.
    pub fn fg_color(&self) -> Option<RgbColor> {
        cell_color(self.cell.fg).map(|color| resolve_cell_color(color, self.colors))
    }

    /// The cell's explicit background resolved to RGB; `None` for default.
    pub fn bg_color(&self) -> Option<RgbColor> {
        cell_color(self.cell.bg).map(|color| resolve_cell_color(color, self.colors))
    }

    pub fn grapheme_text(&self) -> String {
        let mut text = String::new();
        self.grapheme_text_into(&mut text);
        text
    }

    /// Writes the cell's grapheme into `text` (empty for blank cells and spacers).
    pub fn grapheme_text_into(&self, text: &mut String) {
        text.clear();
        if let grapheme @ CellText::Grapheme { .. } = cell_text(self.cell) {
            grapheme.append_to(text);
        }
    }
}
