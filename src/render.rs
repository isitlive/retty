//! Turns a parsed VT screen into styled text for Rune.
//!
//! Each terminal row becomes one line of a single monospace text element. Colors, bold, italic,
//! underline, inverse video and the cursor are expressed as byte-range [`Span`]s over that text.

mod preedit;

use preedit::Mark;
use rune::{Color, DecorationStyle, GridRow, Span, TextDecoration, TextStyle};

/// Colors the renderer needs from the surrounding theme.
#[derive(Clone, Copy, Debug)]
pub struct Palette {
    pub foreground: u32,
    pub background: u32,
    pub cursor: u32,
    pub preedit: u32,
    pub selection: u32,
    pub search: u32,
    pub ansi: &'static [u32; 16],
}

impl Default for Palette {
    fn default() -> Self {
        Self::theme(true, false, 0xb5a2ff)
    }
}

impl Palette {
    pub fn from_appearance(
        appearance: &crate::appearance::Appearance,
        system_dark: bool,
    ) -> (bool, Self) {
        use crate::appearance::Theme;
        let dark = match appearance.theme {
            Theme::System => system_dark,
            Theme::Light => false,
            Theme::Dark | Theme::Forest => true,
        };
        (
            dark,
            Self::theme(
                dark,
                appearance.theme == Theme::Forest,
                appearance.accent.color(dark),
            ),
        )
    }

    pub fn colors(self) -> crate::queries::Colors {
        let mut output = [0; 19];
        output[..3].copy_from_slice(&[self.foreground, self.background, self.cursor]);
        output[3..].copy_from_slice(self.ansi);
        output
    }

    pub fn theme(dark: bool, forest: bool, cursor: u32) -> Self {
        let color = |night, day, pine| {
            if forest {
                pine
            } else if dark {
                night
            } else {
                day
            }
        };
        Self {
            foreground: color(0xdce0ea, 0x222535, 0xdde3d8),
            background: color(0x1b1e26, 0xfafafc, 0x1f2621),
            cursor,
            preedit: color(0x89b4ec, 0x20559d, 0x88b4c4),
            selection: color(0x363b52, 0xdad7f9, 0x35483e),
            search: color(0x6e5428, 0xffdf91, 0x6f582a),
            ansi: if forest {
                &FOREST_ANSI
            } else if dark {
                &ANSI
            } else {
                &LIGHT_ANSI
            },
        }
    }
}

/// The 16 ANSI colors, tuned for Retty's slate-charcoal dark background (`#1b1e26`).
const ANSI: [u32; 16] = [
    0x2d3242, 0xe57b88, 0x78be8c, 0xdfc07c, 0x7aa8ea, 0xb49ae8, 0x6ec0c8, 0xc6cbd9, //
    0x737c96, 0xf08e9a, 0x8fd0a1, 0xedd08e, 0x92bbf4, 0xc5aff2, 0x85d2d8, 0xe6e9f2,
];

/// Harmonious warm-pine ANSI palette tuned for the Forest theme (`#1f2621`).
const FOREST_ANSI: [u32; 16] = [
    0x333e37, 0xe28082, 0x83be8b, 0xdfc280, 0x7daec9, 0xc49ec4, 0x73b9a8, 0xc7cfc4, //
    0x7a8b80, 0xec9395, 0x99cf9f, 0xecd293, 0x93c1da, 0xd4b1d4, 0x88cab9, 0xe3e8df,
];

const LIGHT_ANSI: [u32; 16] = [
    0x1a1d24, 0xb42a37, 0x18723e, 0x885800, 0x245cb0, 0x853ba0, 0x08727d, 0x616775, 0x686e7d,
    0xc7343a, 0x278348, 0x986007, 0x2e66cf, 0x924bbd, 0x127888, 0x333a48,
];

use crate::queries::indexed;

fn resolve(color: retty_vt::Color, palette: &Palette) -> Option<u32> {
    match color {
        retty_vt::Color::Default => None,
        retty_vt::Color::Idx(index) => Some(indexed(index, palette.ansi)),
        retty_vt::Color::Rgb(r, g, b) => {
            Some((u32::from(r) << 16) | (u32::from(g) << 8) | u32::from(b))
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
struct Style {
    fg: Option<u32>,
    bg: Option<u32>,
    bold: bool,
    italic: bool,
    underline: u8,
    strikethrough: bool,
    concealed: bool,
}

impl Style {
    fn has_decoration(&self) -> bool {
        !self.concealed && (self.underline != 0 || self.strikethrough)
    }
}

impl Style {
    fn span(&self, start: usize, end: usize, palette: &Palette) -> Option<Span> {
        let solid_underline = self.underline == 1 && !self.concealed;
        if self.fg.is_none() && !self.bold && !self.italic && !solid_underline && !self.concealed {
            return None;
        }

        let mut span = Span::new(start, end);
        if let Some(fg) = self.fg {
            span = span.color(Color::srgb(fg));
        }
        if self.bold {
            span = span.bold();
        }
        if self.italic {
            span = span.italic();
        }
        if solid_underline {
            span = span.underline(Color::srgb(self.fg.unwrap_or(palette.foreground)));
        }
        if self.concealed {
            // Preserve glyph advances and copyable text without painting ink.
            span = span.color(Color::srgba(0));
        }
        Some(span)
    }

    fn write_decorations(
        &self,
        start: usize,
        end: usize,
        palette: &Palette,
        decorations: &mut Vec<TextDecoration>,
    ) {
        if self.concealed {
            return;
        }
        let color = Color::srgb(self.fg.unwrap_or(palette.foreground));
        let underline = match self.underline {
            0 | 1 => None,
            2 => Some(DecorationStyle::Double),
            3 => Some(DecorationStyle::Wavy),
            4 => Some(DecorationStyle::Dotted),
            5 => Some(DecorationStyle::Dashed),
            _ => None,
        };
        if let Some(style) = underline {
            decorations.push(
                TextDecoration::underline(start..end)
                    .style(style)
                    .color(color),
            );
        }
        if self.strikethrough {
            decorations.push(TextDecoration::strikethrough(start..end).color(color));
        }
    }
}

/// A horizontal run of terminal cells sharing one resolved background color.
///
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CursorShape {
    Block,
    Underline,
    Bar,
}

pub fn resolve_cursor_style(
    vt_style: retty_vt::CursorStyle,
    default_shape: crate::config::TerminalCursorShape,
    default_blink: bool,
) -> retty_vt::CursorStyle {
    use crate::config::TerminalCursorShape;
    use retty_vt::CursorStyle as Style;
    if vt_style != Style::Default {
        return vt_style;
    }
    match (default_shape, default_blink) {
        (TerminalCursorShape::Block, true) => Style::BlinkBlock,
        (TerminalCursorShape::Block, false) => Style::SteadyBlock,
        (TerminalCursorShape::Underline, true) => Style::BlinkUnderline,
        (TerminalCursorShape::Underline, false) => Style::SteadyUnderline,
        (TerminalCursorShape::Bar, true) => Style::BlinkVerticalBar,
        (TerminalCursorShape::Bar, false) => Style::SteadyVerticalBar,
    }
}

pub fn cursor_shape(style: retty_vt::CursorStyle) -> CursorShape {
    use retty_vt::CursorStyle as Style;
    match style {
        Style::Default | Style::BlinkBlock | Style::SteadyBlock => CursorShape::Block,
        Style::BlinkUnderline | Style::SteadyUnderline => CursorShape::Underline,
        Style::BlinkVerticalBar | Style::SteadyVerticalBar => CursorShape::Bar,
    }
}

pub fn cursor_blinks(style: retty_vt::CursorStyle) -> bool {
    use retty_vt::CursorStyle as Style;
    matches!(
        style,
        Style::Default | Style::BlinkBlock | Style::BlinkUnderline | Style::BlinkVerticalBar
    )
}

/// The visible terminal cursor's cell geometry and requested DECSCUSR style.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Cursor {
    pub row: u16,
    pub col: u16,
    /// Width in terminal cells (two for a wide character).
    pub cells: u16,
    pub style: retty_vt::CursorStyle,
}

impl Cursor {
    pub fn shape(self) -> CursorShape {
        cursor_shape(self.style)
    }

    /// Rectangle in Rune points for a non-block cursor overlay.
    pub fn rect(self, cell_width: f32, line_height: f32) -> [f32; 4] {
        let x = f32::from(self.col) * cell_width;
        let y = f32::from(self.row) * line_height;
        let width = f32::from(self.cells) * cell_width;
        match self.shape() {
            CursorShape::Block => [x, y, width, line_height],
            CursorShape::Underline => [x, y + line_height - 2.0, width, 2.0],
            CursorShape::Bar => [x, y, 2.0, line_height],
        }
    }
}

/// A cell position in the viewport. Rows may lie outside it for selections that scroll away.
pub type Point = (i32, u16);

/// What to draw besides the screen itself.
#[derive(Clone, Copy, Debug, Default)]
pub struct Overlay<'a> {
    /// Draw the terminal cursor at the screen's cursor position.
    pub cursor: bool,
    /// When true, the block cursor fill is rendered by Rune's animated cursor layer
    /// instead of a static grid cell background.
    pub cursor_layer: bool,
    /// Invert foreground ink on the block cursor cell while the animated cursor is bright.
    pub cursor_invert: bool,
    /// DECSCUSR style requested by the program.
    pub cursor_style: retty_vt::CursorStyle,
    /// Uncommitted input-method text, drawn at the cursor.
    pub preedit: &'a str,
    pub preedit_cursor: Option<usize>,
    /// Selected cells from start to end inclusive, in reading order.
    pub selection: Option<(Point, Point)>,
    /// A transient OSC 133 command-block location, without changing the real selection.
    pub command: Option<(Point, Point)>,
    /// Highlight every case-insensitive occurrence of this text.
    pub search: &'a str,
}

/// A lowercase character can span multiple bytes or originate in a wide
/// cell. Track its column while matching and reuse scratch space across rows.
fn match_columns(
    screen: &retty_vt::Screen,
    row: u16,
    needle: &[char],
    chars: &mut Vec<(u16, char)>,
    highlighted: &mut [bool],
) {
    chars.clear();
    highlighted.fill(false);
    for col in 0..screen.size().1.get() {
        let Some(cell) = screen.cell(row, col) else {
            continue;
        };
        if cell.is_wide_continuation() {
            continue;
        }
        let text = if cell.has_contents() {
            cell.contents()
        } else {
            " "
        };
        chars.extend(text.chars().flat_map(char::to_lowercase).map(|c| (col, c)));
    }
    let mut i = 0;
    while i + needle.len() <= chars.len() {
        let slice = &chars[i..i + needle.len()];
        if slice.iter().map(|(_, ch)| *ch).eq(needle.iter().copied()) {
            for &(col, _) in slice {
                highlighted[usize::from(col)] = true;
            }
            i += needle.len();
        } else {
            i += 1;
        }
    }
}

/// Cursor cell shared by cursor painting and the IME candidate anchor.
/// A pending wrap stays in the last cell, and a cursor on the second half of a
/// wide grapheme is painted at its base cell.
pub fn cursor_cell(screen: &retty_vt::Screen) -> (u16, u16) {
    let (cursor_row, cursor_col) = screen.cursor_position();
    let cursor_col = cursor_col.min(screen.size().1.get() - 1);
    let cursor_col = if screen
        .cell(cursor_row, cursor_col)
        .is_some_and(|cell| cell.is_wide_continuation())
    {
        cursor_col.saturating_sub(1)
    } else {
        cursor_col
    };
    (cursor_row, cursor_col)
}

enum RenderCell<'a> {
    Cell(retty_vt::Cell),
    Literal(&'a str),
}

impl RenderCell<'_> {
    fn as_str(&self) -> &str {
        match self {
            Self::Cell(cell) if cell.has_contents() => cell.contents(),
            Self::Cell(_) => " ",
            Self::Literal(text) => text,
        }
    }
}

/// Per-pane memoized `rune::GridRow` cache so unchanged rows and 1-line scrolls reuse
/// the same `Rc<GridRow>` (keeping Rune's shaped layout and GPU draw instances intact).
#[derive(Default)]
pub struct GridRenderCache {
    style_sig: [u64; 9],
    rows: Vec<(u64, std::rc::Rc<GridRow>)>,
}

/// Output of [`render_grid`] ready to mount in `rune::grid`.
pub struct RenderedGrid {
    pub rows: Vec<std::rc::Rc<GridRow>>,
    pub cursor: Option<Cursor>,
    pub preedit_caret: Option<(u16, u16)>,
    pub row_shift: u16,
    pub blank: bool,
}

#[inline]
fn hash_u64(h: &mut u64, v: u64) {
    *h ^= v;
    *h = h.wrapping_mul(0x0000_0100_0000_01b3);
}

#[inline]
fn hash_str(h: &mut u64, s: &str) {
    for &b in s.as_bytes() {
        hash_u64(h, u64::from(b));
    }
    hash_u64(h, 0xff);
}

fn is_pinned_special_width(text: &str) -> bool {
    let mut chars = text.chars();
    let Some(ch) = chars.next() else {
        return false;
    };
    let has_vs16 = chars.any(|c| c == '\u{FE0F}');
    !has_vs16 && matches!(ch, '\u{26A1}' | '\u{FE62}' | '\u{FF5B}' | '\u{FF5D}')
}

fn write_cell_style_decorations(
    style: &Style,
    start: usize,
    end: usize,
    palette: &Palette,
    decorations: &mut Vec<TextDecoration>,
) {
    style.write_decorations(start, end, palette, decorations);
}

fn pinned_text_style(base: TextStyle, style: &Style) -> TextStyle {
    let mut out = base;
    if style.bold {
        out.weight = 700.0;
    }
    if style.italic {
        out = out.italic();
    }
    out
}

fn push_pinned_cell(
    grid_row: GridRow,
    col: u16,
    width: u16,
    text: &str,
    style: &Style,
    base_font: TextStyle,
    palette: &Palette,
) -> GridRow {
    let fg = if style.concealed {
        Color::srgba(0)
    } else {
        Color::srgb(style.fg.unwrap_or(palette.foreground))
    };
    let mut row = grid_row.cell(col, width, text, pinned_text_style(base_font, style), fg);
    if !style.concealed {
        let len = text.len();
        let color = Color::srgb(style.fg.unwrap_or(palette.foreground));
        let underline = match style.underline {
            1 => Some(DecorationStyle::Solid),
            2 => Some(DecorationStyle::Double),
            3 => Some(DecorationStyle::Wavy),
            4 => Some(DecorationStyle::Dotted),
            5 => Some(DecorationStyle::Dashed),
            _ => None,
        };
        if let Some(ds) = underline {
            row = row.cell_decoration(
                col,
                TextDecoration::underline(0..len).style(ds).color(color),
            );
        }
        if style.strikethrough {
            row = row.cell_decoration(col, TextDecoration::strikethrough(0..len).color(color));
        }
    }
    row
}

fn selection_cols_for_row(
    selection: Option<(Point, Point)>,
    row: i32,
    cols: u16,
) -> Option<(u16, u16)> {
    let (start, end) = selection?;
    if row < start.0 || row > end.0 {
        return None;
    }
    let from = if row == start.0 { start.1 } else { 0 };
    let to = if row == end.0 {
        end.1.min(cols.saturating_sub(1))
    } else {
        cols.saturating_sub(1)
    };
    (from <= to).then_some((from, to))
}

/// Renders the visible viewport of `screen` as memoized `rune::GridRow` entries.
pub fn render_grid(
    screen: &retty_vt::Screen,
    palette: &Palette,
    font: TextStyle,
    overlay: Overlay<'_>,
    cache: &mut GridRenderCache,
) -> RenderedGrid {
    let (rows, cols) = screen.size();
    let (rows, cols) = (rows.get(), cols.get());
    let style_sig = [
        u64::from(palette.foreground),
        u64::from(palette.background),
        u64::from(palette.cursor),
        u64::from(palette.preedit),
        u64::from(palette.selection),
        u64::from(palette.search),
        palette.ansi.as_ptr() as u64,
        (u64::from(font.size.to_bits()) << 32) | u64::from(font.line_height.to_bits()),
        u64::from(cols),
    ];
    if cache.style_sig != style_sig {
        cache.style_sig = style_sig;
        cache.rows.clear();
    }
    let (cursor_row, cursor_col) = cursor_cell(screen);
    let layout = preedit::Layout::new(screen, overlay.preedit, overlay.preedit_cursor);
    let show_cursor = overlay.cursor
        && layout.caret.is_none()
        && !screen.hide_cursor()
        && screen.scrollback() == 0;
    let shape = cursor_shape(overlay.cursor_style);
    let active_selection = overlay.selection.or(overlay.command);
    let needle: Vec<_> = overlay
        .search
        .chars()
        .flat_map(char::to_lowercase)
        .collect();
    let mut chars = Vec::new();
    let mut matches = vec![
        false;
        if needle.is_empty() {
            0
        } else {
            usize::from(cols)
        }
    ];
    let mut cells: Vec<(RenderCell<'_>, Style, u16, u16)> = Vec::with_capacity(cols as usize);
    let mut cursor = None;
    let mut blank = true;
    let prev_rows = std::mem::take(&mut cache.rows);
    let mut next_rows = Vec::with_capacity(usize::from(rows));
    let mut out_rows = Vec::with_capacity(usize::from(rows));

    for row in 0..rows {
        let source = row.saturating_add(layout.shift);
        let marks = layout.line(row);
        let has_preedit = marks.iter().any(|m| !matches!(m, Mark::Unmarked));
        let sel_span = selection_cols_for_row(active_selection, i32::from(source), cols);
        let cursor_on_row = show_cursor && row == cursor_row;

        if cursor_on_row {
            let cells_wide = if screen
                .cell(source, cursor_col)
                .is_some_and(|c| c.is_wide() && cursor_col + 1 < cols)
            {
                2
            } else {
                1
            };
            cursor = Some(Cursor {
                row,
                col: cursor_col,
                cells: cells_wide,
                style: overlay.cursor_style,
            });
        }

        let mut key = 0xcbf2_9ce4_8422_2325_u64;
        let row_hash = if source < rows {
            screen.visible_row_hash(source)
        } else {
            0
        };
        hash_u64(&mut key, row_hash);
        if cursor_on_row {
            hash_u64(&mut key, 0x01);
            hash_u64(&mut key, u64::from(cursor_col));
            hash_u64(&mut key, shape as u64);
            hash_u64(
                &mut key,
                u64::from(overlay.cursor_layer) | (u64::from(overlay.cursor_invert) << 1),
            );
        }
        if let Some((from, to)) = sel_span {
            hash_u64(&mut key, 0x02);
            hash_u64(&mut key, (u64::from(from) << 16) | u64::from(to));
        }
        if has_preedit {
            hash_u64(&mut key, 0x03);
            hash_str(&mut key, overlay.preedit);
            hash_u64(
                &mut key,
                overlay.preedit_cursor.unwrap_or(usize::MAX) as u64,
            );
            hash_u64(&mut key, u64::from(row));
        }
        if !needle.is_empty() && source < rows {
            hash_u64(&mut key, 0x04);
            hash_str(&mut key, overlay.search);
        }

        let cached = prev_rows
            .get(usize::from(row))
            .filter(|(k, _)| *k == key)
            .or_else(|| {
                prev_rows
                    .get(usize::from(row) + 1)
                    .filter(|(k, _)| *k == key)
            })
            .or_else(|| prev_rows.iter().find(|(k, _)| *k == key));

        if let Some((_, rc)) = cached {
            if blank && (!rc.text().trim().is_empty() || rc.cell_count() > 0 || rc.fill_count() > 0)
            {
                blank = false;
            }
            next_rows.push((key, std::rc::Rc::clone(rc)));
            out_rows.push(std::rc::Rc::clone(rc));
            continue;
        }

        cells.clear();
        if !needle.is_empty() && source < rows {
            match_columns(screen, source, &needle, &mut chars, &mut matches);
        }
        let mut cursor_index = None;
        let mut fills: Vec<(u16, u16, u32)> = Vec::new();
        for col in 0..cols {
            match marks.get(usize::from(col)) {
                Some(Mark::Text(text, width)) => {
                    cells.push((
                        RenderCell::Literal(text),
                        Style {
                            fg: Some(palette.preedit),
                            underline: 1,
                            ..Style::default()
                        },
                        col,
                        *width,
                    ));
                    continue;
                }
                Some(Mark::Continuation) => continue,
                Some(Mark::Blank) => {
                    cells.push((RenderCell::Literal(" "), Style::default(), col, 1));
                    continue;
                }
                Some(Mark::Unmarked) | None => {}
            }
            let Some(cell) = screen.cell(source, col) else {
                continue;
            };
            if cell.is_wide_continuation() {
                if usize::from(col) == marks.len()
                    && matches!(marks.last(), Some(Mark::Text(..) | Mark::Continuation))
                {
                    cells.push((RenderCell::Literal(" "), Style::default(), col, 1));
                }
                continue;
            }
            let mut fg = resolve(cell.fgcolor(), palette);
            let mut bg = resolve(cell.bgcolor(), palette);
            if cell.bold()
                && let retty_vt::Color::Idx(index @ 0..=7) = cell.fgcolor()
            {
                fg = Some(indexed(index + 8, palette.ansi));
            }
            if cell.dim() && fg.is_none() {
                fg = Some(palette.ansi[8]);
            }
            if cell.inverse() {
                let (f, b) = (
                    fg.unwrap_or(palette.foreground),
                    bg.unwrap_or(palette.background),
                );
                fg = Some(b);
                bg = Some(f);
            }
            if !matches.is_empty() && matches[usize::from(col)] {
                bg = Some(palette.search);
                fg = Some(palette.foreground);
            }
            if sel_span.is_some_and(|(from, to)| col >= from && col <= to) {
                bg = Some(palette.selection);
            }
            let mut style = Style {
                fg,
                bg,
                bold: cell.bold(),
                italic: cell.italic(),
                underline: cell.underline_style(),
                strikethrough: cell.strikethrough(),
                concealed: cell.concealed(),
            };
            let width = if cell.is_wide() && col + 1 < cols {
                2
            } else {
                1
            };
            let at_cursor = cursor_on_row && col == cursor_col;
            if at_cursor {
                cursor_index = Some(cells.len());
                if shape == CursorShape::Block {
                    if !overlay.cursor_layer {
                        style.fg = Some(palette.background);
                        style.bg = Some(palette.cursor);
                    } else {
                        // Let the animated cursor element below `rune::grid` show through.
                        style.bg = None;
                        if overlay.cursor_invert {
                            style.fg = Some(palette.background);
                        }
                    }
                }
            }
            if let Some(bg) = style.bg {
                if let Some(last) = fills.last_mut()
                    && last.1 == col
                    && last.2 == bg
                {
                    last.1 = col + width;
                } else {
                    fills.push((col, col + width, bg));
                }
            }
            cells.push((RenderCell::Cell(cell), style, col, width));
        }

        let keep = cells
            .iter()
            .rposition(|(text, style, _, _)| {
                text.as_str() != " " || style.bg.is_some() || style.has_decoration()
            })
            .map_or(0, |index| index + 1)
            .max(cursor_index.map_or(0, |index| index + 1));

        let mut line_text = String::with_capacity(usize::from(cols));
        let mut spans = Vec::new();
        let mut decorations = Vec::new();
        let mut pinned: Vec<(u16, u16, &str, Style)> = Vec::new();
        let mut run: Option<(usize, Style)> = None;

        for (cell_ref, style, col, width) in &cells[..keep] {
            let text = cell_ref.as_str();
            let pin = *width == 2 || !text.is_ascii() || is_pinned_special_width(text);
            if pin {
                if let Some((start, current)) = run.take() {
                    if let Some(span) = current.span(start, line_text.len(), palette) {
                        spans.push(span);
                    }
                    write_cell_style_decorations(
                        &current,
                        start,
                        line_text.len(),
                        palette,
                        &mut decorations,
                    );
                }
                for _ in 0..*width {
                    line_text.push(' ');
                }
                pinned.push((*col, *width, text, *style));
            } else {
                match run {
                    Some((_, current)) if current == *style => {}
                    _ => {
                        if let Some((start, current)) = run.take() {
                            if let Some(span) = current.span(start, line_text.len(), palette) {
                                spans.push(span);
                            }
                            write_cell_style_decorations(
                                &current,
                                start,
                                line_text.len(),
                                palette,
                                &mut decorations,
                            );
                        }
                        run = Some((line_text.len(), *style));
                    }
                }
                line_text.push_str(text);
            }
        }
        if let Some((start, current)) = run {
            if let Some(span) = current.span(start, line_text.len(), palette) {
                spans.push(span);
            }
            write_cell_style_decorations(
                &current,
                start,
                line_text.len(),
                palette,
                &mut decorations,
            );
        }

        let wraps = source < rows && screen.row_wrapped(source);
        let mut grid_row = GridRow::new(line_text, spans, font)
            .color(Color::srgb(palette.foreground))
            .byte_order(true)
            .wraps(wraps);
        if !decorations.is_empty() {
            grid_row = grid_row.text_decorations(decorations);
        }
        for (start, end, bg) in fills {
            grid_row = grid_row.fill(start, end, Color::srgb(bg));
        }
        for (col, width, text, style) in pinned {
            grid_row = push_pinned_cell(grid_row, col, width, text, &style, font, palette);
        }
        if blank
            && (!grid_row.text().trim().is_empty()
                || grid_row.cell_count() > 0
                || grid_row.fill_count() > 0)
        {
            blank = false;
        }
        let rc = std::rc::Rc::new(grid_row);
        next_rows.push((key, std::rc::Rc::clone(&rc)));
        out_rows.push(rc);
    }

    cache.rows = next_rows;
    RenderedGrid {
        rows: out_rows,
        cursor,
        preedit_caret: layout.caret,
        row_shift: layout.shift,
        blank,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn screen(bytes: &[u8]) -> retty_vt::Parser {
        let mut parser = retty_vt::Parser::new(4.try_into().unwrap(), 20.try_into().unwrap(), 10);
        parser.process(bytes);
        parser
    }

    fn render_screen(
        screen: &retty_vt::Screen,
        palette: &Palette,
        overlay: Overlay<'_>,
    ) -> RenderedGrid {
        let font = TextStyle::new(13.0, 400.0).mono().lh(20.0);
        let mut cache = GridRenderCache::default();
        render_grid(screen, palette, font, overlay, &mut cache)
    }

    fn row_text(row: &GridRow) -> String {
        row.reading().0.to_string()
    }

    #[test]
    fn plain_text_has_no_spans_and_trims_trailing_blanks() {
        let parser = screen(b"hello\r\nworld");
        let rendered = render_screen(parser.screen(), &Palette::default(), Overlay::default());
        assert_eq!(row_text(&rendered.rows[0]), "hello");
        assert_eq!(row_text(&rendered.rows[1]), "world");
        assert_eq!(row_text(&rendered.rows[2]), "");
        assert!(rendered.rows[0].fills.is_empty());
        assert_eq!(rendered.rows[0].cell_count(), 0);
    }

    #[test]
    fn colors_become_spans_over_the_right_bytes() {
        let parser = screen(b"a\x1b[31mred\x1b[0m b");
        let rendered = render_screen(parser.screen(), &Palette::default(), Overlay::default());
        assert_eq!(row_text(&rendered.rows[0]), "ared b");
        assert_eq!(rendered.rows[0].spans().len(), 1);
        assert_eq!(
            (
                rendered.rows[0].spans()[0].start,
                rendered.rows[0].spans()[0].end
            ),
            (1, 4)
        );
        assert_eq!(
            rendered.rows[0].spans()[0].color,
            Some(Color::srgb(ANSI[1]))
        );
    }

    #[test]
    fn ansi_backgrounds_are_full_cell_runs_not_text_span_backgrounds() {
        let parser = screen(
            b"\x1b[48;2;49;49;58m                    \r\n> input             \r\n                    \x1b[0m",
        );
        let rendered = render_screen(parser.screen(), &Palette::default(), Overlay::default());
        for row in rendered.rows.iter().take(3) {
            assert!(row.spans().is_empty());
            assert_eq!(row.fill_count(), 1);
            let fill = row.fills[0];
            assert_eq!((fill.start, fill.end), (0, 20));
            assert_eq!(fill.color, Color::srgb(0x31313a));
        }
    }

    #[test]
    fn background_runs_cover_wide_characters_and_trailing_spaces() {
        let parser = screen("\x1b[41m你\x1b[42m  ".as_bytes());
        let rendered = render_screen(parser.screen(), &Palette::default(), Overlay::default());
        assert_eq!(rendered.rows[0].text(), "    ");
        assert_eq!(row_text(&rendered.rows[0]), "你");
        assert_eq!(rendered.rows[0].cell_count(), 1);
        assert!(rendered.rows[0].spans().is_empty());
        assert_eq!(rendered.rows[0].fill_count(), 2);
        let fills = &rendered.rows[0].fills;
        assert_eq!(
            (fills[0].start, fills[0].end, fills[0].color),
            (0, 2, Color::srgb(ANSI[1]))
        );
        assert_eq!(
            (fills[1].start, fills[1].end, fills[1].color),
            (2, 4, Color::srgb(ANSI[2]))
        );
    }

    #[test]
    fn inverse_video_is_a_cell_background() {
        let parser = screen(b"\x1b[7m \x1b[0m");
        let palette = Palette::default();
        let rendered = render_screen(parser.screen(), &palette, Overlay::default());
        assert_eq!(rendered.rows[0].fill_count(), 1);
        let fill = rendered.rows[0].fills[0];
        assert_eq!(
            (fill.start, fill.end, fill.color),
            (0, 1, Color::srgb(palette.foreground))
        );
        assert_eq!(
            rendered.rows[0].spans()[0].color,
            Some(Color::srgb(palette.background))
        );
        assert!(
            rendered.rows[0]
                .spans()
                .iter()
                .all(|span| span.bg.is_none())
        );
    }

    #[test]
    fn strike_and_conceal_render_and_clear_independently() {
        let parser = screen(b"a\x1b[9mb\x1b[8;4:3mc\x1b[29;28;24md");
        let rendered = render_screen(parser.screen(), &Palette::default(), Overlay::default());
        assert_eq!(row_text(&rendered.rows[0]), "abcd");

        let decorations = rendered.rows[0].decorations();
        assert_eq!(decorations.len(), 1);
        let strike = decorations[0];
        assert_eq!(strike.range(), 1..2);
        assert_eq!(
            strike.decoration_line(),
            rune::DecorationLine::Strikethrough
        );
        assert_eq!(strike.decoration_style(), DecorationStyle::Solid);

        assert_eq!(rendered.rows[0].spans().len(), 1);
        let concealed = &rendered.rows[0].spans()[0];
        assert_eq!((concealed.start, concealed.end), (2, 3));
        assert_eq!(concealed.color, Some(Color::srgba(0)));
        assert!(concealed.underline.is_none());
    }

    #[test]
    fn underline_variants_render_with_their_exact_styles() {
        let parser = screen(b"\x1b[4mx");
        let rendered = render_screen(parser.screen(), &Palette::default(), Overlay::default());
        assert_eq!(rendered.rows[0].spans().len(), 1);
        assert!(rendered.rows[0].spans()[0].underline.is_some());
        assert!(rendered.rows[0].decorations().is_empty());

        for (params, expected) in [
            ("4:2", DecorationStyle::Double),
            ("4:3", DecorationStyle::Wavy),
            ("4:4", DecorationStyle::Dotted),
            ("4:5", DecorationStyle::Dashed),
        ] {
            let parser = screen(format!("\x1b[{params}mx").as_bytes());
            let rendered = render_screen(parser.screen(), &Palette::default(), Overlay::default());
            assert!(rendered.rows[0].spans().is_empty(), "SGR {params}");
            assert_eq!(rendered.rows[0].decorations().len(), 1, "SGR {params}");
            let underline = rendered.rows[0].decorations()[0];
            assert_eq!(underline.range(), 0..1, "SGR {params}");
            assert_eq!(underline.decoration_line(), rune::DecorationLine::Underline);
            assert_eq!(underline.decoration_style(), expected, "SGR {params}");
        }
    }

    #[test]
    fn decorated_trailing_blanks_are_retained() {
        let parser = screen(b"x\x1b[4:5m ");
        let rendered = render_screen(parser.screen(), &Palette::default(), Overlay::default());
        assert_eq!(rendered.rows[0].text(), "x ");
        assert_eq!(rendered.rows[0].decorations().len(), 1);
        assert_eq!(rendered.rows[0].decorations()[0].range(), 1..2);
    }

    #[test]
    fn cursor_is_drawn_after_the_prompt() {
        let parser = screen(b"$ ");
        let overlay = Overlay {
            cursor: true,
            ..Overlay::default()
        };
        let rendered = render_screen(parser.screen(), &Palette::default(), overlay);
        assert_eq!(rendered.rows[0].text(), "$  ");
        let span = &rendered.rows[0].spans()[0];
        assert_eq!((span.start, span.end), (2, 3));
        assert_eq!(span.bg, None);
        assert_eq!(span.color, Some(Color::srgb(Palette::default().background)));
        let fill = rendered.rows[0].fills[0];
        assert_eq!(
            (fill.start, fill.end, fill.color),
            (2, 3, Color::srgb(Palette::default().cursor))
        );
    }

    #[test]
    fn decscusr_styles_select_shape_and_blinking() {
        use retty_vt::CursorStyle as Style;
        let cases = [
            (0, Style::Default, CursorShape::Block, true),
            (1, Style::BlinkBlock, CursorShape::Block, true),
            (2, Style::SteadyBlock, CursorShape::Block, false),
            (3, Style::BlinkUnderline, CursorShape::Underline, true),
            (4, Style::SteadyUnderline, CursorShape::Underline, false),
            (5, Style::BlinkVerticalBar, CursorShape::Bar, true),
            (6, Style::SteadyVerticalBar, CursorShape::Bar, false),
        ];
        for (parameter, style, shape, blinking) in cases {
            let parser = screen(format!("\x1b[{parameter} q").as_bytes());
            assert_eq!(parser.screen().cursor_style(), style);
            assert_eq!(cursor_shape(style), shape);
            assert_eq!(cursor_blinks(style), blinking);
        }
    }

    #[test]
    fn beam_and_underline_have_rune_geometry_without_block_inversion() {
        let parser = screen(b"x\x1b[4 q");
        let rendered = render_screen(
            parser.screen(),
            &Palette::default(),
            Overlay {
                cursor: true,
                cursor_style: parser.screen().cursor_style(),
                ..Overlay::default()
            },
        );
        assert!(rendered.rows[0].spans().is_empty());
        let cursor = rendered.cursor.unwrap();
        assert_eq!(cursor.shape(), CursorShape::Underline);
        assert_eq!(cursor.rect(10.0, 20.0), [10.0, 18.0, 10.0, 2.0]);

        let parser = screen(b"x\x1b[6 q");
        let rendered = render_screen(
            parser.screen(),
            &Palette::default(),
            Overlay {
                cursor: true,
                cursor_style: parser.screen().cursor_style(),
                ..Overlay::default()
            },
        );
        assert!(rendered.rows[0].spans().is_empty());
        assert_eq!(
            rendered.cursor.unwrap().rect(10.0, 20.0),
            [10.0, 0.0, 2.0, 20.0]
        );
    }

    #[test]
    fn underline_covers_a_wide_character_and_stays_inside_the_right_edge() {
        let parser = screen("你\x1b[H\x1b[4 q".as_bytes());
        let rendered = render_screen(
            parser.screen(),
            &Palette::default(),
            Overlay {
                cursor: true,
                cursor_style: parser.screen().cursor_style(),
                ..Overlay::default()
            },
        );
        let cursor = rendered.cursor.unwrap();
        assert_eq!(cursor.cells, 2);
        assert_eq!(cursor.rect(10.0, 20.0), [0.0, 18.0, 20.0, 2.0]);

        let parser = screen(b"                    \x1b[6 q");
        let rendered = render_screen(
            parser.screen(),
            &Palette::default(),
            Overlay {
                cursor: true,
                cursor_style: parser.screen().cursor_style(),
                ..Overlay::default()
            },
        );
        assert_eq!(rendered.cursor.unwrap().col, 19);
    }

    #[test]
    fn preedit_is_inserted_at_the_cursor() {
        let parser = screen(b"$ ");
        let overlay = Overlay {
            cursor: true,
            preedit: "中文",
            ..Overlay::default()
        };
        let rendered = render_screen(parser.screen(), &Palette::default(), overlay);
        assert_eq!(row_text(&rendered.rows[0]), "$ 中文");
        assert_eq!(rendered.rows[0].cell_count(), 2);
        assert!(rendered.cursor.is_none());
    }

    #[test]
    fn preedit_is_independent_of_cursor_blink_and_visibility() {
        let parser = screen(b"$ \x1b[?25l");
        let rendered = render_screen(
            parser.screen(),
            &Palette::default(),
            Overlay {
                cursor: false,
                preedit: "e\u{301}👩\u{200d}💻",
                ..Overlay::default()
            },
        );
        assert_eq!(row_text(&rendered.rows[0]), "$ e\u{301}👩\u{200d}💻");
        assert_eq!(rendered.rows[0].cell_count(), 2);
        assert!(rendered.cursor.is_none());
    }

    #[test]
    fn cursor_cell_shares_wide_continuation_and_right_edge_rules() {
        let parser = screen("你\x1b[H\x1b[C".as_bytes());
        assert_eq!(parser.screen().cursor_position(), (0, 1));
        assert_eq!(cursor_cell(parser.screen()), (0, 0));

        let parser = screen(b"                    ");
        assert_eq!(cursor_cell(parser.screen()), (0, 19));
    }

    #[test]
    fn selection_and_search_are_highlighted() {
        let parser = screen(b"find me here\r\nand me");
        let palette = Palette::default();
        let overlay = Overlay {
            selection: Some(((0, 5), (0, 6))),
            ..Overlay::default()
        };
        let rendered = render_screen(parser.screen(), &palette, overlay);
        assert!(rendered.rows[0].spans().is_empty());
        let fill = rendered.rows[0].fills[0];
        assert_eq!(
            (fill.start, fill.end, fill.color),
            (5, 7, Color::srgb(palette.selection))
        );

        let overlay = Overlay {
            search: "ME",
            ..Overlay::default()
        };
        let rendered = render_screen(parser.screen(), &palette, overlay);
        let fill0 = rendered.rows[0].fills[0];
        let fill1 = rendered.rows[1].fills[0];
        assert_eq!(
            (fill0.start, fill0.end, fill0.color),
            (5, 7, Color::srgb(palette.search))
        );
        assert_eq!(
            (fill1.start, fill1.end, fill1.color),
            (4, 6, Color::srgb(palette.search))
        );
        assert!(
            rendered.rows[0]
                .spans()
                .iter()
                .all(|span| span.bg.is_none())
        );
    }

    #[test]
    fn search_matches_wide_characters_by_cell() {
        let parser = screen("你好x".as_bytes());
        let mut highlighted = [false; 20];
        match_columns(
            parser.screen(),
            0,
            &['好', 'x'],
            &mut Vec::new(),
            &mut highlighted,
        );
        assert_eq!(&highlighted[..5], &[false, false, true, false, true]);
    }

    #[test]
    fn indexed_palette_covers_cube_and_grays() {
        assert_eq!(indexed(16, &ANSI), 0x000000);
        assert_eq!(indexed(231, &ANSI), 0xffffff);
        assert_eq!(indexed(232, &ANSI), 0x080808);
    }

    fn compose(parser: &retty_vt::Parser, text: &str, cursor: Option<usize>) -> RenderedGrid {
        render_screen(
            parser.screen(),
            &Palette::default(),
            Overlay {
                cursor: true,
                preedit: text,
                preedit_cursor: cursor,
                ..Overlay::default()
            },
        )
    }

    fn grid_text(rendered: &RenderedGrid) -> String {
        rendered
            .rows
            .iter()
            .map(|r| row_text(r))
            .collect::<Vec<_>>()
            .join("\n")
    }

    #[test]
    fn preedit_wraps_whole_graphemes_and_tracks_byte_offsets() {
        let parser = screen(b"\x1b[1;19H");
        let text = "e\u{301}中👩\u{200d}💻🇨🇳";
        let preview = compose(&parser, text, None);
        assert_eq!(
            grid_text(&preview),
            format!("{}e\u{301}\n中👩\u{200d}💻🇨🇳\n\n", " ".repeat(18))
        );
        assert_eq!(preview.preedit_caret, Some((1, 6)));
        for (index, position) in [
            (0, (0, 18)),
            (1, (0, 18)),
            (3, (1, 0)),
            (6, (1, 2)),
            (usize::MAX, (1, 6)),
        ] {
            assert_eq!(
                compose(&parser, text, Some(index)).preedit_caret,
                Some(position)
            );
        }
        assert_eq!(parser.screen().cursor_position(), (0, 18));
    }

    #[test]
    fn preedit_hard_breaks_do_not_double_wrap_and_pending_wrap_keeps_last_glyph() {
        let parser = screen(b"12345678901234567890");
        assert_eq!(parser.screen().cursor_position(), (0, 20));
        let preview = compose(&parser, "中", None);
        assert_eq!(grid_text(&preview), "12345678901234567890\n中\n\n");
        assert_eq!(preview.preedit_caret, Some((1, 2)));
        let parser = screen(b"123456789012345678");
        for br in ["\r", "\n", "\r\n"] {
            let text = format!("中{br}次{br}{br}尾");
            let preview = compose(&parser, &text, None);
            assert_eq!(grid_text(&preview), "123456789012345678中\n次\n\n尾");
            assert_eq!(preview.preedit_caret, Some((3, 2)));
            assert_eq!(preview.row_shift, 0);
        }
        assert_eq!(compose(&parser, "中", None).preedit_caret, Some((0, 20)));
        assert_eq!(compose(&parser, "中\n", None).preedit_caret, Some((1, 0)));
    }

    #[test]
    fn preedit_scrolls_only_the_view_and_restores_cells_on_shrink_or_cancel() {
        let parser = screen(b"top\r\n\x1b[41mred\x1b[0m\r\nmiddle\r\n> ");
        let before = compose(&parser, "", None);
        let preview = compose(&parser, "第一段\r\n第二段", None);
        assert_eq!(grid_text(&preview), "red\nmiddle\n> 第一段\n第二段");
        assert_eq!(preview.row_shift, 1);
        assert_eq!(preview.preedit_caret, Some((3, 6)));
        assert_eq!(preview.rows[0].fill_count(), 1);
        let short = compose(&parser, "a", None);
        assert_eq!(grid_text(&short), "top\nred\nmiddle\n> a");
        assert_eq!(short.row_shift, 0);
        assert_eq!(short.rows[1].fill_count(), 1);
        let after = compose(&parser, "", None);
        assert_eq!(grid_text(&before), grid_text(&after));
        assert_eq!(after.preedit_caret, None);
        assert_eq!(parser.screen().cursor_position(), (3, 2));
        assert_eq!(parser.screen().scrollback(), 0);
    }

    #[test]
    fn preedit_reflows_after_resize_without_changing_history() {
        let mut parser = screen(b"prompt> ");
        let text = "test中文";
        assert_eq!(compose(&parser, text, None).preedit_caret, Some((0, 16)));
        parser.set_size(4.try_into().unwrap(), 13.try_into().unwrap());
        let narrow = compose(&parser, text, None);
        assert_eq!(grid_text(&narrow), "prompt> test\n中文\n\n");
        assert_eq!(narrow.preedit_caret, Some((1, 4)));
        parser.set_size(4.try_into().unwrap(), 20.try_into().unwrap());
        assert_eq!(
            grid_text(&compose(&parser, text, None)),
            "prompt> test中文\n\n\n"
        );
        parser.process(b"\r\n1\r\n2\r\n3\r\n4");
        let count = parser.screen().scrollback_len();
        parser.screen_mut().set_scrollback(1);
        let scrolled = compose(&parser, text, None);
        assert_eq!(scrolled.preedit_caret, None);
        assert!(!grid_text(&scrolled).contains(text));
        assert_eq!(parser.screen().scrollback_len(), count);
        assert_eq!(parser.screen().scrollback(), 1);
    }

    #[test]
    fn preedit_longer_than_viewport_keeps_insertion_point_visible() {
        let parser = screen(b"\x1b[4;1H");
        let text = format!("a\nb\nc\nd\ne\n{}尾", "x\n".repeat(10_000));
        let preview = compose(&parser, &text, None);
        assert_eq!(grid_text(&preview), "x\nx\nx\n尾");
        assert_eq!(preview.preedit_caret, Some((3, 2)));
        let earlier = compose(&parser, &text, Some(2));
        assert_eq!(grid_text(&earlier), "b\nc\nd\ne");
        assert_eq!(earlier.preedit_caret, Some((0, 0)));
        assert_eq!(compose(&parser, "", None).rows[3].text(), " ");
    }

    #[test]
    fn preedit_covers_cells_without_moving_following_text_or_leaving_half_a_glyph() {
        let parser = screen("a中bc\x1b[1;2H".as_bytes());
        assert_eq!(grid_text(&compose(&parser, "x", None)), "ax bc\n\n\n");
        assert_eq!(grid_text(&compose(&parser, "宽", None)), "a宽bc\n\n\n");
        assert_eq!(grid_text(&compose(&parser, "yz", None)), "ayzbc\n\n\n");
        assert_eq!(grid_text(&compose(&parser, "", None)), "a中bc\n\n\n");
    }

    #[test]
    fn render_grid_reuses_unchanged_rows_and_pins_wide_cells() {
        let mut parser = retty_vt::Parser::new(4.try_into().unwrap(), 20.try_into().unwrap(), 10);
        parser.process("hello\r\n\x1b[41;32m你\x1b[0m end\r\nrow3\r\nrow4".as_bytes());
        let palette = Palette::default();
        let font = TextStyle::new(13.0, 400.0).mono().lh(20.0);
        let mut cache = GridRenderCache::default();

        let first = render_grid(
            parser.screen(),
            &palette,
            font,
            Overlay::default(),
            &mut cache,
        );
        assert_eq!(first.rows.len(), 4);
        assert!(!first.blank);
        assert_eq!(first.rows[0].reading().0, "hello");
        assert_eq!(first.rows[1].cell_count(), 1);
        assert_eq!(first.rows[1].fill_count(), 1);
        assert_eq!(first.rows[1].reading().0, "你 end");

        // Re-rendering without changes hits every cached Rc<GridRow>.
        let second = render_grid(
            parser.screen(),
            &palette,
            font,
            Overlay::default(),
            &mut cache,
        );
        for (a, b) in first.rows.iter().zip(second.rows.iter()) {
            assert!(std::rc::Rc::ptr_eq(a, b), "unchanged row must reuse Rc");
        }

        // Scrolling by 1 line reuses rows 1..4 verbatim and only rebuilds the new bottom row.
        parser.process(b"\r\nrow5");
        let scrolled = render_grid(
            parser.screen(),
            &palette,
            font,
            Overlay::default(),
            &mut cache,
        );
        assert!(std::rc::Rc::ptr_eq(&second.rows[1], &scrolled.rows[0]));
        assert!(std::rc::Rc::ptr_eq(&second.rows[2], &scrolled.rows[1]));
        assert!(std::rc::Rc::ptr_eq(&second.rows[3], &scrolled.rows[2]));
        assert!(!std::rc::Rc::ptr_eq(&second.rows[3], &scrolled.rows[3]));
        assert_eq!(scrolled.rows[3].reading().0, "row5");

        // Selection and search overlays invalidate only affected rows cleanly.
        let sel = Overlay {
            selection: Some(((2, 0), (2, 3))),
            ..Overlay::default()
        };
        let with_sel = render_grid(parser.screen(), &palette, font, sel, &mut cache);
        assert!(std::rc::Rc::ptr_eq(&scrolled.rows[0], &with_sel.rows[0]));
        assert!(!std::rc::Rc::ptr_eq(&scrolled.rows[2], &with_sel.rows[2]));
        assert_eq!(with_sel.rows[2].fill_count(), 1);

        let search = Overlay {
            search: "row5",
            ..Overlay::default()
        };
        let with_search = render_grid(parser.screen(), &palette, font, search, &mut cache);
        assert_eq!(with_search.rows[3].fill_count(), 1);
    }

    #[test]
    #[ignore]
    fn perf_render_grid_incremental() {
        let mut parser = retty_vt::Parser::new(40.try_into().unwrap(), 120.try_into().unwrap(), 0);
        for row in 0..40 {
            let line = format!(
                "\x1b[38;5;{}m行{:02} hello world 你好世界 {:03} \x1b[0m",
                (row % 200) + 16,
                row,
                row
            );
            parser.process(line.as_bytes());
            if row < 39 {
                parser.process(b"\r\n");
            }
        }
        let palette = Palette::default();
        let font = TextStyle::new(13.0, 400.0).mono().lh(20.0);
        let mut cache = GridRenderCache::default();
        let _ = render_grid(
            parser.screen(),
            &palette,
            font,
            Overlay::default(),
            &mut cache,
        );

        let mut samples = Vec::with_capacity(500);
        for i in 0..500 {
            parser.process(format!("\x1b[40;1H\x1b[32m{:06}\x1b[0m", i).as_bytes());
            let started = std::time::Instant::now();
            let _ = render_grid(
                parser.screen(),
                &palette,
                font,
                Overlay::default(),
                &mut cache,
            );
            samples.push(started.elapsed());
        }
        samples.sort_unstable();
        eprintln!(
            "perf_render_grid_incremental (120x40, 1 row dirty): p50={:?} p95={:?} max={:?}",
            samples[250], samples[475], samples[499]
        );
    }

    #[test]
    fn resolve_cursor_style_uses_config_defaults_unless_program_overrides() {
        use crate::config::TerminalCursorShape;
        use retty_vt::CursorStyle as Style;

        assert_eq!(
            resolve_cursor_style(Style::Default, TerminalCursorShape::Bar, true),
            Style::BlinkVerticalBar
        );
        assert_eq!(
            resolve_cursor_style(Style::Default, TerminalCursorShape::Bar, false),
            Style::SteadyVerticalBar
        );
        assert_eq!(
            resolve_cursor_style(Style::Default, TerminalCursorShape::Underline, true),
            Style::BlinkUnderline
        );
        assert_eq!(
            resolve_cursor_style(Style::Default, TerminalCursorShape::Block, false),
            Style::SteadyBlock
        );
        // Program-explicit DECSCUSR stays preserved.
        assert_eq!(
            resolve_cursor_style(Style::SteadyUnderline, TerminalCursorShape::Bar, true),
            Style::SteadyUnderline
        );
    }
}
