//! Turns a parsed VT screen into styled text for Rune.
//!
//! Each terminal row becomes one line of a single monospace text element. Colors, bold, italic,
//! underline, inverse video and the cursor are expressed as byte-range [`Span`]s over that text.

mod preedit;

use preedit::Mark;
use rune::shape::{LineCap, Shape};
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
        Self::dark(0xb5a2ff)
    }
}

impl Palette {
    pub fn from_appearance(
        appearance: &crate::appearance::Appearance,
        _system_dark: bool,
    ) -> (bool, Self) {
        (true, Self::dark(appearance.accent.color(true)))
    }

    pub fn colors(self) -> crate::queries::Colors {
        let mut output = [0; 19];
        output[..3].copy_from_slice(&[self.foreground, self.background, self.cursor]);
        output[3..].copy_from_slice(self.ansi);
        output
    }

    pub fn dark(cursor: u32) -> Self {
        Self {
            foreground: 0xdce0ea,
            background: 0x1b1e26,
            cursor,
            preedit: 0x89b4ec,
            selection: 0x363b52,
            search: 0x6e5428,
            ansi: &ANSI,
        }
    }
}

/// The 16 ANSI colors, tuned for Retty's slate-charcoal dark background (`#1b1e26`).
const ANSI: [u32; 16] = [
    0x2d3242, 0xe57b88, 0x78be8c, 0xdfc07c, 0x7aa8ea, 0xb49ae8, 0x6ec0c8, 0xc6cbd9, //
    0x737c96, 0xf08e9a, 0x8fd0a1, 0xedd08e, 0x92bbf4, 0xc5aff2, 0x85d2d8, 0xe6e9f2,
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
    let Some(row_cells) = screen.visible_row_cells(row) else {
        return;
    };
    let mut buf = [0u8; 22];
    for (col_idx, cell) in row_cells.enumerate() {
        if cell.is_wide_continuation() {
            continue;
        }
        let col = col_idx as u16;
        if !cell.has_contents() {
            chars.push((col, ' '));
        } else if cell.zerowidth().is_none() {
            let ch = cell.base_char();
            if ch.is_ascii() {
                chars.push((col, ch.to_ascii_lowercase()));
            } else {
                chars.extend(ch.to_lowercase().map(|c| (col, c)));
            }
        } else {
            let text = cell.encode_contents(&mut buf);
            chars.extend(text.chars().flat_map(char::to_lowercase).map(|c| (col, c)));
        }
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
        .cell_ref(cursor_row, cursor_col)
        .is_some_and(|cell| cell.is_wide_continuation())
    {
        cursor_col.saturating_sub(1)
    } else {
        cursor_col
    };
    (cursor_row, cursor_col)
}

#[derive(Clone, Copy)]
enum CellSource<'a> {
    Vt(retty_vt::CellRef<'a>),
    Literal(&'a str),
}

/// Per-pane memoized `rune::GridRow` cache so unchanged panes return in O(1) via
/// `Screen::viewport_generation()` and incremental updates/scrolls reuse unchanged
/// `Rc<GridRow>` entries in O(rows) via `Screen::row_generations()`.
#[derive(Default)]
pub struct GridRenderCache {
    style_sig: [u64; 10],
    cell_width: Option<f32>,
    last_screen_ptr: usize,
    last_viewport_gen: u64,
    last_scrollback: usize,
    last_alt: bool,
    last_hide_cursor: bool,
    last_cursor_pos: (u16, u16),
    last_overlay_flags: u64,
    last_selection: Option<(Point, Point)>,
    last_command: Option<(Point, Point)>,
    last_preedit_cursor: Option<usize>,
    last_preedit: String,
    last_search: String,
    last_cursor: Option<Cursor>,
    last_preedit_caret: Option<(u16, u16)>,
    last_row_shift: u16,
    last_blank: bool,
    rows: Vec<(u64, std::rc::Rc<GridRow>)>,
    // Reusable scratch buffers for dirty rows.
    search_chars: Vec<(u16, char)>,
    search_matches: Vec<bool>,
    fills_scratch: Vec<(u16, u16, u32)>,
    rects_scratch: Vec<([f32; 4], Color)>,
    strokes_scratch: Vec<(Vec<[f32; 2]>, f32, Color)>,
    segments_scratch: Vec<([f32; 2], [f32; 2], f32, Color)>,
}

impl GridRenderCache {
    /// Updates the measured monospace cell advance (in points) used for pixel-aligned
    /// vector box-drawing and block-element overlays.
    pub fn set_cell_width(&mut self, width: f32) {
        if width.is_finite() && width > 1.0 {
            self.cell_width = Some(width);
        }
    }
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

#[inline]
fn cursor_style_tag(style: retty_vt::CursorStyle) -> u8 {
    use retty_vt::CursorStyle as S;
    match style {
        S::Default => 0,
        S::BlinkBlock => 1,
        S::SteadyBlock => 2,
        S::BlinkUnderline => 3,
        S::SteadyUnderline => 4,
        S::BlinkVerticalBar => 5,
        S::SteadyVerticalBar => 6,
    }
}

#[inline]
fn is_pinned_special_width(text: &str) -> bool {
    let mut chars = text.chars();
    let Some(ch) = chars.next() else {
        return false;
    };
    let has_vs16 = chars.any(|c| c == '\u{FE0F}');
    !has_vs16 && matches!(ch, '\u{26A1}' | '\u{FE62}' | '\u{FF5B}' | '\u{FF5D}')
}

#[inline]
fn is_vectorizable_char(ch: char) -> bool {
    matches!(ch, '\u{2500}'..='\u{259F}')
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Arm {
    None,
    Light,
    Heavy,
    Double,
}

#[inline]
fn arm_width(arm: Arm, t_l: f32, t_h: f32) -> f32 {
    match arm {
        Arm::None => 0.0,
        Arm::Light | Arm::Double => t_l,
        Arm::Heavy => t_h,
    }
}

/// Maps all orthogonal box-drawing characters in `U+2500..=U+257F` to `(left, right, up, down)`.
fn box_arms(ch: char) -> Option<(Arm, Arm, Arm, Arm)> {
    use Arm::{Double as D, Heavy as H, Light as L, None as N};
    Some(match ch {
        '\u{2500}' => (L, L, N, N), // ─
        '\u{2501}' => (H, H, N, N), // ━
        '\u{2502}' => (N, N, L, L), // │
        '\u{2503}' => (N, N, H, H), // ┃
        '\u{250C}' => (N, L, N, L), // ┌
        '\u{250D}' => (N, H, N, L), // ┍
        '\u{250E}' => (N, L, N, H), // ┎
        '\u{250F}' => (N, H, N, H), // ┏
        '\u{2510}' => (L, N, N, L), // ┐
        '\u{2511}' => (H, N, N, L), // ┑
        '\u{2512}' => (L, N, N, H), // ┒
        '\u{2513}' => (H, N, N, H), // ┓
        '\u{2514}' => (N, L, L, N), // └
        '\u{2515}' => (N, H, L, N), // ┕
        '\u{2516}' => (N, L, H, N), // ┖
        '\u{2517}' => (N, H, H, N), // ┗
        '\u{2518}' => (L, N, L, N), // ┘
        '\u{2519}' => (H, N, L, N), // ┙
        '\u{251A}' => (L, N, H, N), // ┚
        '\u{251B}' => (H, N, H, N), // ┛
        '\u{251C}' => (N, L, L, L), // ├
        '\u{251D}' => (N, H, L, L), // ┝
        '\u{251E}' => (N, L, H, L), // ┞
        '\u{251F}' => (N, L, L, H), // ┟
        '\u{2520}' => (N, L, H, H), // ┠
        '\u{2521}' => (N, H, H, L), // ┡
        '\u{2522}' => (N, H, L, H), // ┢
        '\u{2523}' => (N, H, H, H), // ┣
        '\u{2524}' => (L, N, L, L), // ┤
        '\u{2525}' => (H, N, L, L), // ┥
        '\u{2526}' => (L, N, H, L), // ┦
        '\u{2527}' => (L, N, L, H), // ┧
        '\u{2528}' => (L, N, H, H), // ┨
        '\u{2529}' => (H, N, H, L), // ┩
        '\u{252A}' => (H, N, L, H), // ┪
        '\u{252B}' => (H, N, H, H), // ┫
        '\u{252C}' => (L, L, N, L), // ┬
        '\u{252D}' => (H, L, N, L), // ┭
        '\u{252E}' => (L, H, N, L), // ┮
        '\u{252F}' => (H, H, N, L), // ┯
        '\u{2530}' => (L, L, N, H), // ┰
        '\u{2531}' => (H, L, N, H), // ┱
        '\u{2532}' => (L, H, N, H), // ┲
        '\u{2533}' => (H, H, N, H), // ┳
        '\u{2534}' => (L, L, L, N), // ┴
        '\u{2535}' => (H, L, L, N), // ┵
        '\u{2536}' => (L, H, L, N), // ┶
        '\u{2537}' => (H, H, L, N), // ┷
        '\u{2538}' => (L, L, H, N), // ┸
        '\u{2539}' => (H, L, H, N), // ┹
        '\u{253A}' => (L, H, H, N), // ┺
        '\u{253B}' => (H, H, H, N), // ┻
        '\u{253C}' => (L, L, L, L), // ┼
        '\u{253D}' => (H, L, L, L), // ┽
        '\u{253E}' => (L, H, L, L), // ┾
        '\u{253F}' => (H, H, L, L), // ┿
        '\u{2540}' => (L, L, H, L), // ╀
        '\u{2541}' => (L, L, L, H), // ╁
        '\u{2542}' => (L, L, H, H), // ╂
        '\u{2543}' => (H, L, H, L), // ╃
        '\u{2544}' => (L, H, H, L), // ╄
        '\u{2545}' => (H, L, L, H), // ╅
        '\u{2546}' => (L, H, L, H), // ╆
        '\u{2547}' => (H, H, H, L), // ╇
        '\u{2548}' => (H, H, L, H), // ╈
        '\u{2549}' => (H, L, H, H), // ╉
        '\u{254A}' => (L, H, H, H), // ╊
        '\u{254B}' => (H, H, H, H), // ╋
        '\u{2550}' => (D, D, N, N), // ═
        '\u{2551}' => (N, N, D, D), // ║
        '\u{2552}' => (N, D, N, L), // ╒
        '\u{2553}' => (N, L, N, D), // ╓
        '\u{2554}' => (N, D, N, D), // ╔
        '\u{2555}' => (D, N, N, L), // ╕
        '\u{2556}' => (L, N, N, D), // ╖
        '\u{2557}' => (D, N, N, D), // ╗
        '\u{2558}' => (N, D, L, N), // ╘
        '\u{2559}' => (N, L, D, N), // ╙
        '\u{255A}' => (N, D, D, N), // ╚
        '\u{255B}' => (D, N, L, N), // ╛
        '\u{255C}' => (L, N, D, N), // ╜
        '\u{255D}' => (D, N, D, N), // ╝
        '\u{255E}' => (N, D, L, L), // ╞
        '\u{255F}' => (N, L, D, D), // ╟
        '\u{2560}' => (N, D, D, D), // ╠
        '\u{2561}' => (D, N, L, L), // ╡
        '\u{2562}' => (L, N, D, D), // ╢
        '\u{2563}' => (D, N, D, D), // ╣
        '\u{2564}' => (D, D, N, L), // ╤
        '\u{2565}' => (L, L, N, D), // ╥
        '\u{2566}' => (D, D, N, D), // ╦
        '\u{2567}' => (D, D, L, N), // ╧
        '\u{2568}' => (L, L, D, N), // ╨
        '\u{2569}' => (D, D, D, N), // ╩
        '\u{256A}' => (D, D, L, L), // ╪
        '\u{256B}' => (L, L, D, D), // ╫
        '\u{256C}' => (D, D, D, D), // ╬
        '\u{2574}' => (L, N, N, N), // ╴
        '\u{2575}' => (N, N, L, N), // ╵
        '\u{2576}' => (N, L, N, N), // ╶
        '\u{2577}' => (N, N, N, L), // ╷
        '\u{2578}' => (H, N, N, N), // ╸
        '\u{2579}' => (N, N, H, N), // ╹
        '\u{257A}' => (N, H, N, N), // ╺
        '\u{257B}' => (N, N, N, H), // ╻
        '\u{257C}' => (L, H, N, N), // ╼
        '\u{257D}' => (N, N, L, H), // ╽
        '\u{257E}' => (H, L, N, N), // ╾
        '\u{257F}' => (N, N, H, L), // ╿
        _ => return None,
    })
}

/// Appends an axis-aligned rectangle, coalescing horizontally adjacent rects that share the
/// exact same color, `y`, and `h` (checking up to the last 4 entries so mixed double/single
/// runs like `╞═════╡` coalesce their top and bottom bars across vertical arms too).
#[inline]
fn push_coalesced_rect(rects: &mut Vec<([f32; 4], Color)>, rect: [f32; 4], color: Color) {
    if rect[2] <= 0.0 || rect[3] <= 0.0 {
        return;
    }
    let check = rects.len().min(4);
    let len = rects.len();
    for (prev, prev_color) in &mut rects[(len - check)..] {
        if *prev_color == color
            && (prev[1] - rect[1]).abs() < 1e-4
            && (prev[3] - rect[3]).abs() < 1e-4
            && ((prev[0] + prev[2]) - rect[0]).abs() < 1e-3
        {
            prev[2] = (rect[0] + rect[2]) - prev[0];
            return;
        }
    }
    rects.push((rect, color));
}

#[allow(clippy::too_many_arguments)]
fn emit_vector_glyph(
    ch: char,
    col: u16,
    cell_w: f32,
    cell_h: f32,
    color: Color,
    rects: &mut Vec<([f32; 4], Color)>,
    strokes: &mut Vec<(Vec<[f32; 2]>, f32, Color)>,
    segments: &mut Vec<([f32; 2], [f32; 2], f32, Color)>,
) {
    let x0 = f32::from(col) * cell_w;
    let x1 = f32::from(col + 1) * cell_w;
    let cx = x0 + cell_w * 0.5;
    let cy = cell_h * 0.5;
    let t_l = (cell_w / 8.0).clamp(1.0, 2.0).round();
    let t_h = (t_l * 2.0).min(cell_w * 0.45);
    let dbl_gap = t_l.max((cell_w * 0.18).round().max(1.0));
    let dbl_d = (t_l + dbl_gap) * 0.5;

    // 1. Block Elements (U+2580..=U+259F)
    match ch {
        '\u{2580}' => {
            // ▀ Upper half block
            push_coalesced_rect(rects, [x0, 0.0, cell_w, cell_h * 0.5], color);
            return;
        }
        '\u{2581}'..='\u{2588}' => {
            // ▁▂▃▄▅▆▇█ Lower 1/8 .. 8/8 blocks
            let eighths = (ch as u32 - 0x2580) as f32;
            let h = cell_h * (eighths / 8.0);
            push_coalesced_rect(rects, [x0, cell_h - h, cell_w, h], color);
            return;
        }
        '\u{2589}'..='\u{258F}' => {
            // ▉▊▋▌▍▎▏ Left 7/8 .. 1/8 blocks
            let eighths = (0x2590 - ch as u32) as f32;
            let w = cell_w * (eighths / 8.0);
            push_coalesced_rect(rects, [x0, 0.0, w, cell_h], color);
            return;
        }
        '\u{2590}' => {
            // ▐ Right half block
            push_coalesced_rect(rects, [cx, 0.0, x1 - cx, cell_h], color);
            return;
        }
        '\u{2591}' => {
            // ░ Light shade (25%)
            push_coalesced_rect(rects, [x0, 0.0, cell_w, cell_h], color.alpha(0.25));
            return;
        }
        '\u{2592}' => {
            // ▒ Medium shade (50%)
            push_coalesced_rect(rects, [x0, 0.0, cell_w, cell_h], color.alpha(0.50));
            return;
        }
        '\u{2593}' => {
            // ▓ Dark shade (75%)
            push_coalesced_rect(rects, [x0, 0.0, cell_w, cell_h], color.alpha(0.75));
            return;
        }
        '\u{2594}' => {
            // ▔ Upper 1/8 block
            push_coalesced_rect(rects, [x0, 0.0, cell_w, cell_h * 0.125], color);
            return;
        }
        '\u{2595}' => {
            // ▕ Right 1/8 block
            let w = cell_w * 0.125;
            push_coalesced_rect(rects, [x1 - w, 0.0, w, cell_h], color);
            return;
        }
        '\u{2596}'..='\u{259F}' => {
            // Quadrants: bit 0 = UL, bit 1 = UR, bit 2 = LL, bit 3 = LR
            let mask: u8 = match ch {
                '\u{2596}' => 0b0100, // ▖
                '\u{2597}' => 0b1000, // ▗
                '\u{2598}' => 0b0001, // ▘
                '\u{2599}' => 0b1101, // ▙
                '\u{259A}' => 0b1001, // ▚
                '\u{259B}' => 0b0111, // ▛
                '\u{259C}' => 0b1011, // ▜
                '\u{259D}' => 0b0010, // ▝
                '\u{259E}' => 0b0110, // ▞
                '\u{259F}' => 0b1110, // ▟
                _ => 0,
            };
            let hw = cell_w * 0.5;
            let hh = cell_h * 0.5;
            if (mask & 0b0011) == 0b0011 {
                push_coalesced_rect(rects, [x0, 0.0, cell_w, hh], color);
            } else {
                if mask & 0b0001 != 0 {
                    push_coalesced_rect(rects, [x0, 0.0, hw, hh], color);
                }
                if mask & 0b0010 != 0 {
                    push_coalesced_rect(rects, [cx, 0.0, x1 - cx, hh], color);
                }
            }
            if (mask & 0b1100) == 0b1100 {
                push_coalesced_rect(rects, [x0, hh, cell_w, cell_h - hh], color);
            } else {
                if mask & 0b0100 != 0 {
                    push_coalesced_rect(rects, [x0, hh, hw, cell_h - hh], color);
                }
                if mask & 0b1000 != 0 {
                    push_coalesced_rect(rects, [cx, hh, x1 - cx, cell_h - hh], color);
                }
            }
            return;
        }
        _ => {}
    }

    // 2. Rounded corners (U+256D..=U+2570: ╭ ╮ ╯ ╰)
    if matches!(ch, '\u{256D}'..='\u{2570}') {
        let r = (cell_w * 0.5).min(cell_h * 0.35);
        let (start, center, a0, a1, end) = match ch {
            '\u{256D}' => (
                [x1, cy],
                [cx + r, cy + r],
                -std::f32::consts::FRAC_PI_2,
                -std::f32::consts::PI,
                [cx, cell_h],
            ), // ╭ right -> down
            '\u{256E}' => (
                [x0, cy],
                [cx - r, cy + r],
                -std::f32::consts::FRAC_PI_2,
                0.0,
                [cx, cell_h],
            ), // ╮ left -> down
            '\u{256F}' => (
                [x0, cy],
                [cx - r, cy - r],
                std::f32::consts::FRAC_PI_2,
                0.0,
                [cx, 0.0],
            ), // ╯ left -> up
            _ => (
                [x1, cy],
                [cx + r, cy - r],
                std::f32::consts::FRAC_PI_2,
                std::f32::consts::PI,
                [cx, 0.0],
            ), // ╰ right -> up
        };
        const STEPS: usize = 6;
        let mut pts = Vec::with_capacity(STEPS + 3);
        pts.push(start);
        for i in 0..=STEPS {
            let t = i as f32 / STEPS as f32;
            let a = a0 + (a1 - a0) * t;
            pts.push([center[0] + r * a.cos(), center[1] + r * a.sin()]);
        }
        pts.push(end);
        strokes.push((pts, t_l, color));
        return;
    }

    // 3. Diagonals (U+2571..=U+2573: ╱ ╲ ╳)
    match ch {
        '\u{2571}' => {
            segments.push(([x0, cell_h], [x1, 0.0], t_l, color));
            return;
        }
        '\u{2572}' => {
            segments.push(([x0, 0.0], [x1, cell_h], t_l, color));
            return;
        }
        '\u{2573}' => {
            segments.push(([x0, cell_h], [x1, 0.0], t_l, color));
            segments.push(([x0, 0.0], [x1, cell_h], t_l, color));
            return;
        }
        _ => {}
    }

    // 4. Dashed box lines (U+2504..=U+250B, U+254C..=U+254F)
    match ch {
        '\u{2504}' | '\u{2505}' | '\u{2508}' | '\u{2509}' | '\u{254C}' | '\u{254D}' => {
            let (dashes, thick) = match ch {
                '\u{2504}' => (3u32, t_l),
                '\u{2505}' => (3u32, t_h),
                '\u{2508}' => (4u32, t_l),
                '\u{2509}' => (4u32, t_h),
                '\u{254C}' => (2u32, t_l),
                _ => (2u32, t_h),
            };
            let stride = cell_w / dashes as f32;
            let dash_w = (stride * 0.55).max(1.0);
            let y = cy - thick * 0.5;
            for i in 0..dashes {
                let dx = x0 + i as f32 * stride;
                push_coalesced_rect(rects, [dx, y, dash_w.min(x1 - dx), thick], color);
            }
            return;
        }
        '\u{2506}' | '\u{2507}' | '\u{250A}' | '\u{250B}' | '\u{254E}' | '\u{254F}' => {
            let (dashes, thick) = match ch {
                '\u{2506}' => (3u32, t_l),
                '\u{2507}' => (3u32, t_h),
                '\u{250A}' => (4u32, t_l),
                '\u{250B}' => (4u32, t_h),
                '\u{254E}' => (2u32, t_l),
                _ => (2u32, t_h),
            };
            let stride = cell_h / dashes as f32;
            let dash_h = (stride * 0.55).max(1.0);
            let x = cx - thick * 0.5;
            for i in 0..dashes {
                let dy = i as f32 * stride;
                push_coalesced_rect(rects, [x, dy, thick, dash_h.min(cell_h - dy)], color);
            }
            return;
        }
        _ => {}
    }

    // 5. Orthogonal light/heavy/double lines, corners, tees, crosses, half-lines
    let Some((left, right, up, down)) = box_arms(ch) else {
        return;
    };
    let has_double = matches!(left, Arm::Double)
        || matches!(right, Arm::Double)
        || matches!(up, Arm::Double)
        || matches!(down, Arm::Double);

    if !has_double {
        let lw = arm_width(left, t_l, t_h);
        let rw = arm_width(right, t_l, t_h);
        let uw = arm_width(up, t_l, t_h);
        let dw = arm_width(down, t_l, t_h);
        let v_half = uw.max(dw) * 0.5;
        let h_half = lw.max(rw) * 0.5;

        if left != Arm::None && left == right {
            push_coalesced_rect(rects, [x0, cy - lw * 0.5, cell_w, lw], color);
        } else {
            if left != Arm::None {
                let end = cx + v_half;
                push_coalesced_rect(rects, [x0, cy - lw * 0.5, end - x0, lw], color);
            }
            if right != Arm::None {
                let start = cx - v_half;
                push_coalesced_rect(rects, [start, cy - rw * 0.5, x1 - start, rw], color);
            }
        }
        if up != Arm::None && up == down {
            push_coalesced_rect(rects, [cx - uw * 0.5, 0.0, uw, cell_h], color);
        } else {
            if up != Arm::None {
                let end = cy + h_half;
                push_coalesced_rect(rects, [cx - uw * 0.5, 0.0, uw, end], color);
            }
            if down != Arm::None {
                let start = cy - h_half;
                push_coalesced_rect(rects, [cx - dw * 0.5, start, dw, cell_h - start], color);
            }
        }
        return;
    }

    // Double / mixed single-double orthogonal geometry.
    let top_y = cy - dbl_d - t_l * 0.5;
    let bot_y = cy + dbl_d - t_l * 0.5;
    let left_x = cx - dbl_d - t_l * 0.5;
    let right_x = cx + dbl_d - t_l * 0.5;
    let half_l = t_l * 0.5;
    let v_outer_half = if up == Arm::Double || down == Arm::Double {
        dbl_d + half_l
    } else if up != Arm::None || down != Arm::None {
        half_l
    } else {
        0.0
    };
    let h_outer_half = if left == Arm::Double || right == Arm::Double {
        dbl_d + half_l
    } else if left != Arm::None || right != Arm::None {
        half_l
    } else {
        0.0
    };

    // Horizontal arms
    if left == Arm::Double && right == Arm::Double && up != Arm::Double && down != Arm::Double {
        push_coalesced_rect(rects, [x0, top_y, cell_w, t_l], color);
        push_coalesced_rect(rects, [x0, bot_y, cell_w, t_l], color);
    } else if left == Arm::Light && right == Arm::Light && up == Arm::Double && down == Arm::Double
    {
        // ╫
        push_coalesced_rect(rects, [x0, cy - half_l, cell_w, t_l], color);
    } else {
        if left == Arm::Double {
            let top_end = match up {
                Arm::Double => left_x + t_l,
                Arm::Light => cx + half_l,
                _ => cx + v_outer_half,
            };
            let bot_end = match down {
                Arm::Double => left_x + t_l,
                Arm::Light => cx + half_l,
                _ => cx + v_outer_half,
            };
            push_coalesced_rect(rects, [x0, top_y, top_end - x0, t_l], color);
            push_coalesced_rect(rects, [x0, bot_y, bot_end - x0, t_l], color);
        } else if left == Arm::Light {
            let end = cx + v_outer_half;
            push_coalesced_rect(rects, [x0, cy - half_l, end - x0, t_l], color);
        }
        if right == Arm::Double {
            let top_start = match up {
                Arm::Double => right_x,
                Arm::Light => cx - half_l,
                _ => cx - v_outer_half,
            };
            let bot_start = match down {
                Arm::Double => right_x,
                Arm::Light => cx - half_l,
                _ => cx - v_outer_half,
            };
            push_coalesced_rect(rects, [top_start, top_y, x1 - top_start, t_l], color);
            push_coalesced_rect(rects, [bot_start, bot_y, x1 - bot_start, t_l], color);
        } else if right == Arm::Light {
            let start = cx - v_outer_half;
            push_coalesced_rect(rects, [start, cy - half_l, x1 - start, t_l], color);
        }
    }

    // Vertical arms
    if up == Arm::Double && down == Arm::Double && left != Arm::Double && right != Arm::Double {
        push_coalesced_rect(rects, [left_x, 0.0, t_l, cell_h], color);
        push_coalesced_rect(rects, [right_x, 0.0, t_l, cell_h], color);
    } else if up == Arm::Light && down == Arm::Light && left == Arm::Double && right == Arm::Double
    {
        // ╪
        push_coalesced_rect(rects, [cx - half_l, 0.0, t_l, cell_h], color);
    } else {
        if up == Arm::Double {
            let l_end = match left {
                Arm::Double => top_y + t_l,
                Arm::Light => cy + half_l,
                _ => cy + h_outer_half,
            };
            let r_end = match right {
                Arm::Double => top_y + t_l,
                Arm::Light => cy + half_l,
                _ => cy + h_outer_half,
            };
            push_coalesced_rect(rects, [left_x, 0.0, t_l, l_end], color);
            push_coalesced_rect(rects, [right_x, 0.0, t_l, r_end], color);
        } else if up == Arm::Light {
            let end = cy + h_outer_half;
            push_coalesced_rect(rects, [cx - half_l, 0.0, t_l, end], color);
        }
        if down == Arm::Double {
            let l_start = match left {
                Arm::Double => bot_y,
                Arm::Light => cy - half_l,
                _ => cy - h_outer_half,
            };
            let r_start = match right {
                Arm::Double => bot_y,
                Arm::Light => cy - half_l,
                _ => cy - h_outer_half,
            };
            push_coalesced_rect(rects, [left_x, l_start, t_l, cell_h - l_start], color);
            push_coalesced_rect(rects, [right_x, r_start, t_l, cell_h - r_start], color);
        } else if down == Arm::Light {
            let start = cy - h_outer_half;
            push_coalesced_rect(rects, [cx - half_l, start, t_l, cell_h - start], color);
        }
    }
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

#[inline]
fn flush_ascii_run(
    run: &mut Option<(usize, Style)>,
    end: usize,
    palette: &Palette,
    spans: &mut Vec<Span>,
    decorations: &mut Vec<TextDecoration>,
) {
    if let Some((start, current)) = run.take() {
        if let Some(span) = current.span(start, end, palette) {
            spans.push(span);
        }
        write_cell_style_decorations(&current, start, end, palette, decorations);
    }
}

#[inline]
fn is_trimmable_blank_cell(
    cell: retty_vt::CellRef<'_>,
    col: u16,
    sel_span: Option<(u16, u16)>,
    matches: &[bool],
    cursor_on_row: bool,
    cursor_col: u16,
) -> bool {
    if cell.is_wide_continuation() {
        return true;
    }
    if cursor_on_row && col == cursor_col {
        return false;
    }
    if sel_span.is_some_and(|(from, to)| col >= from && col <= to) {
        return false;
    }
    if !matches.is_empty() && matches[usize::from(col)] {
        return false;
    }
    !cell.has_contents()
        && cell.bgcolor() == retty_vt::Color::Default
        && !cell.inverse()
        && (cell.concealed() || (cell.underline_style() == 0 && !cell.strikethrough()))
}

#[inline]
#[allow(clippy::too_many_arguments)]
fn cell_ref_style(
    cell: retty_vt::CellRef<'_>,
    col: u16,
    palette: &Palette,
    sel_span: Option<(u16, u16)>,
    matches: &[bool],
    at_cursor: bool,
    shape: CursorShape,
    overlay: Overlay<'_>,
) -> Style {
    let fg_raw = cell.fgcolor();
    let mut fg = resolve(fg_raw, palette);
    let mut bg = resolve(cell.bgcolor(), palette);
    let bold = cell.bold();
    if bold && let retty_vt::Color::Idx(index @ 0..=7) = fg_raw {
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
        bold,
        italic: cell.italic(),
        underline: cell.underline_style(),
        strikethrough: cell.strikethrough(),
        concealed: cell.concealed(),
    };
    if at_cursor && shape == CursorShape::Block {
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
    style
}

#[inline]
fn row_has_visible_content(row: &GridRow) -> bool {
    !row.text().trim().is_empty()
        || row.cell_count() > 0
        || row.fill_count() > 0
        || row.overlay_shape().is_some()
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
    let cell_w = cache
        .cell_width
        .unwrap_or_else(|| (font.size * 0.6).max(1.0));
    let cell_h = if font.line_height.is_finite() && font.line_height > 0.0 {
        font.line_height
    } else {
        (font.size * 1.4).max(1.0)
    };
    let mut ansi_hash = palette.ansi.as_ptr() as u64;
    for &c in palette.ansi {
        hash_u64(&mut ansi_hash, u64::from(c));
    }
    let style_sig = [
        u64::from(palette.foreground),
        u64::from(palette.background),
        u64::from(palette.cursor),
        u64::from(palette.preedit),
        u64::from(palette.selection),
        u64::from(palette.search),
        ansi_hash,
        (u64::from(font.size.to_bits()) << 32) | u64::from(font.line_height.to_bits()),
        (u64::from(font.weight.to_bits()) << 32) | u64::from(cell_w.to_bits()),
        (u64::from(rows) << 16) | u64::from(cols),
    ];

    let screen_ptr = std::ptr::from_ref(screen) as usize;
    let viewport_gen = screen.viewport_generation();
    let scrollback = screen.scrollback();
    let alt = screen.alternate_screen();
    let hide_cursor = screen.hide_cursor();
    let cursor_pos = screen.cursor_position();
    let overlay_flags = u64::from(overlay.cursor)
        | (u64::from(overlay.cursor_layer) << 1)
        | (u64::from(overlay.cursor_invert) << 2)
        | (u64::from(cursor_style_tag(overlay.cursor_style)) << 3);

    let screen_valid = cache.style_sig == style_sig
        && cache.last_screen_ptr == screen_ptr
        && cache.last_scrollback == scrollback
        && cache.last_alt == alt
        && viewport_gen >= cache.last_viewport_gen
        && cache.rows.len() == usize::from(rows);

    // Level 1: O(1) whole-pane cache hit when neither viewport nor overlays changed.
    if screen_valid
        && cache.last_viewport_gen == viewport_gen
        && cache.last_hide_cursor == hide_cursor
        && cache.last_cursor_pos == cursor_pos
        && cache.last_overlay_flags == overlay_flags
        && cache.last_selection == overlay.selection
        && cache.last_command == overlay.command
        && cache.last_preedit_cursor == overlay.preedit_cursor
        && cache.last_preedit == overlay.preedit
        && cache.last_search == overlay.search
    {
        return RenderedGrid {
            rows: cache
                .rows
                .iter()
                .map(|(_, rc)| std::rc::Rc::clone(rc))
                .collect(),
            cursor: cache.last_cursor,
            preedit_caret: cache.last_preedit_caret,
            row_shift: cache.last_row_shift,
            blank: cache.last_blank,
        };
    }

    if !screen_valid {
        cache.style_sig = style_sig;
        cache.rows.clear();
    }

    let (cursor_row, cursor_col) = cursor_cell(screen);
    let layout = preedit::Layout::new(screen, overlay.preedit, overlay.preedit_cursor);
    let show_cursor = overlay.cursor && layout.caret.is_none() && !hide_cursor && scrollback == 0;
    let shape = cursor_shape(overlay.cursor_style);
    let active_selection = overlay.selection.or(overlay.command);
    let needle: Vec<_> = overlay
        .search
        .chars()
        .flat_map(char::to_lowercase)
        .collect();
    let row_gens = screen.row_generations();
    let mut cursor = None;
    let mut blank = true;
    let prev_rows = std::mem::take(&mut cache.rows);
    let mut next_rows = Vec::with_capacity(usize::from(rows));
    let mut out_rows = Vec::with_capacity(usize::from(rows));
    let mut preedit_cells: Vec<(CellSource<'_>, Style, u16, u16)> = Vec::new();
    let mut cell_buf = [0u8; 22];

    if needle.is_empty() {
        cache.search_matches.clear();
    } else {
        cache.search_matches.resize(usize::from(cols), false);
    }

    for row in 0..rows {
        let source = row.saturating_add(layout.shift);
        let marks = layout.line(row);
        let has_preedit = marks.iter().any(|m| !matches!(m, Mark::Unmarked));
        let sel_span = selection_cols_for_row(active_selection, i32::from(source), cols);
        let cursor_on_row = show_cursor && row == cursor_row;

        if cursor_on_row {
            let cells_wide = if screen
                .cell_ref(source, cursor_col)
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

        // Level 2: O(1) per-row cache key from Wave 1 monotonic `row_generations()`.
        let mut key = 0xcbf2_9ce4_8422_2325_u64;
        let row_gen = if source < rows {
            row_gens.get(usize::from(source)).copied().unwrap_or(0)
        } else {
            0xdead_0000_0000_0000
        };
        hash_u64(&mut key, row_gen);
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
            .or_else(|| {
                row.checked_sub(1)
                    .and_then(|r| prev_rows.get(usize::from(r)))
                    .filter(|(k, _)| *k == key)
            })
            .or_else(|| prev_rows.iter().find(|(k, _)| *k == key));

        if let Some((_, rc)) = cached {
            if blank && row_has_visible_content(rc) {
                blank = false;
            }
            next_rows.push((key, std::rc::Rc::clone(rc)));
            out_rows.push(std::rc::Rc::clone(rc));
            continue;
        }

        if !needle.is_empty() && source < rows {
            match_columns(
                screen,
                source,
                &needle,
                &mut cache.search_chars,
                &mut cache.search_matches,
            );
        }

        let fills = &mut cache.fills_scratch;
        fills.clear();
        let rects = &mut cache.rects_scratch;
        rects.clear();
        let strokes = &mut cache.strokes_scratch;
        strokes.clear();
        let segments = &mut cache.segments_scratch;
        segments.clear();

        let mut line_text = String::new();
        let mut reading_text: Option<String> = None;
        let mut spans = Vec::new();
        let mut decorations = Vec::new();
        let mut pinned: Vec<(u16, u16, String, Style)> = Vec::new();
        let mut run: Option<(usize, Style)> = None;

        if !has_preedit {
            // Fast single-pass zero-copy projection over `Screen::visible_row_cells()`.
            if let Some(row_cells) = screen.visible_row_cells(source) {
                let mut keep_cols = row_cells.len().min(usize::from(cols));
                while keep_cols > 0 {
                    let idx = keep_cols - 1;
                    let Some(cell) = row_cells.get(idx) else {
                        break;
                    };
                    if is_trimmable_blank_cell(
                        cell,
                        idx as u16,
                        sel_span,
                        &cache.search_matches,
                        cursor_on_row,
                        cursor_col,
                    ) {
                        keep_cols -= 1;
                    } else {
                        break;
                    }
                }
                if keep_cols > 0 {
                    line_text.reserve(keep_cols);
                }

                for col_idx in 0..keep_cols {
                    let Some(cell) = row_cells.get(col_idx) else {
                        continue;
                    };
                    if cell.is_wide_continuation() {
                        continue;
                    }
                    let col = col_idx as u16;
                    let width = if cell.is_wide() && col + 1 < cols {
                        2
                    } else {
                        1
                    };
                    let at_cursor = cursor_on_row && col == cursor_col;
                    let style = cell_ref_style(
                        cell,
                        col,
                        palette,
                        sel_span,
                        &cache.search_matches,
                        at_cursor,
                        shape,
                        overlay,
                    );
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

                    // Fast ASCII path (no UTF-8 encoding or heap allocation).
                    if width == 1 && cell.zerowidth().is_none() {
                        let ch = cell.base_char();
                        if ch.is_ascii() {
                            match run {
                                Some((_, current)) if current == style => {}
                                _ => {
                                    flush_ascii_run(
                                        &mut run,
                                        line_text.len(),
                                        palette,
                                        &mut spans,
                                        &mut decorations,
                                    );
                                    run = Some((line_text.len(), style));
                                }
                            }
                            line_text.push(ch);
                            if let Some(rt) = &mut reading_text {
                                rt.push(ch);
                            }
                            continue;
                        }
                        // Vectorized box-drawing & block elements into `GridRow::over`.
                        if is_vectorizable_char(ch) && !style.has_decoration() {
                            flush_ascii_run(
                                &mut run,
                                line_text.len(),
                                palette,
                                &mut spans,
                                &mut decorations,
                            );
                            let rt = reading_text.get_or_insert_with(|| {
                                let mut s = String::with_capacity(keep_cols * 3);
                                s.push_str(&line_text);
                                s
                            });
                            line_text.push(' ');
                            rt.push(ch);
                            if !style.concealed {
                                let fg = Color::srgb(style.fg.unwrap_or(palette.foreground));
                                emit_vector_glyph(
                                    ch, col, cell_w, cell_h, fg, rects, strokes, segments,
                                );
                            }
                            continue;
                        }
                    }

                    // Pinned wide / non-ASCII / combining / decorated-box cell.
                    flush_ascii_run(
                        &mut run,
                        line_text.len(),
                        palette,
                        &mut spans,
                        &mut decorations,
                    );
                    let text = if cell.has_contents() {
                        cell.encode_contents(&mut cell_buf)
                    } else {
                        " "
                    };
                    for _ in 0..width {
                        line_text.push(' ');
                        if let Some(rt) = &mut reading_text {
                            rt.push(' ');
                        }
                    }
                    pinned.push((col, width, text.to_owned(), style));
                }
            }
        } else {
            // Preedit-overlaid row (rare: active IME composition on a single row).
            preedit_cells.clear();
            let row_cells = screen.visible_row_cells(source);
            let mut cursor_index = None;
            for col in 0..cols {
                match marks.get(usize::from(col)) {
                    Some(Mark::Text(text, width)) => {
                        preedit_cells.push((
                            CellSource::Literal(text),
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
                        preedit_cells.push((CellSource::Literal(" "), Style::default(), col, 1));
                        continue;
                    }
                    Some(Mark::Unmarked) | None => {}
                }
                let Some(cell) = row_cells.as_ref().and_then(|rc| rc.get(usize::from(col))) else {
                    continue;
                };
                if cell.is_wide_continuation() {
                    if usize::from(col) == marks.len()
                        && matches!(marks.last(), Some(Mark::Text(..) | Mark::Continuation))
                    {
                        preedit_cells.push((CellSource::Literal(" "), Style::default(), col, 1));
                    }
                    continue;
                }
                let width = if cell.is_wide() && col + 1 < cols {
                    2
                } else {
                    1
                };
                let at_cursor = cursor_on_row && col == cursor_col;
                if at_cursor {
                    cursor_index = Some(preedit_cells.len());
                }
                let style = cell_ref_style(
                    cell,
                    col,
                    palette,
                    sel_span,
                    &cache.search_matches,
                    at_cursor,
                    shape,
                    overlay,
                );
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
                preedit_cells.push((CellSource::Vt(cell), style, col, width));
            }

            let keep = preedit_cells
                .iter()
                .rposition(|(src, style, _, _)| {
                    let non_blank = match src {
                        CellSource::Vt(cell) => cell.has_contents(),
                        CellSource::Literal(text) => *text != " ",
                    };
                    non_blank || style.bg.is_some() || style.has_decoration()
                })
                .map_or(0, |index| index + 1)
                .max(cursor_index.map_or(0, |index| index + 1));

            line_text.reserve(keep);
            for (src, style, col, width) in &preedit_cells[..keep] {
                let text = match src {
                    CellSource::Vt(cell) => {
                        if *width == 1 && cell.zerowidth().is_none() {
                            let ch = cell.base_char();
                            if is_vectorizable_char(ch) && !style.has_decoration() {
                                flush_ascii_run(
                                    &mut run,
                                    line_text.len(),
                                    palette,
                                    &mut spans,
                                    &mut decorations,
                                );
                                let rt = reading_text.get_or_insert_with(|| {
                                    let mut s = String::with_capacity(keep * 3);
                                    s.push_str(&line_text);
                                    s
                                });
                                line_text.push(' ');
                                rt.push(ch);
                                if !style.concealed {
                                    let fg = Color::srgb(style.fg.unwrap_or(palette.foreground));
                                    emit_vector_glyph(
                                        ch, *col, cell_w, cell_h, fg, rects, strokes, segments,
                                    );
                                }
                                continue;
                            }
                        }
                        if cell.has_contents() {
                            cell.encode_contents(&mut cell_buf)
                        } else {
                            " "
                        }
                    }
                    CellSource::Literal(t) => *t,
                };
                let pin = *width == 2 || !text.is_ascii() || is_pinned_special_width(text);
                if pin {
                    flush_ascii_run(
                        &mut run,
                        line_text.len(),
                        palette,
                        &mut spans,
                        &mut decorations,
                    );
                    for _ in 0..*width {
                        line_text.push(' ');
                        if let Some(rt) = &mut reading_text {
                            rt.push(' ');
                        }
                    }
                    pinned.push((*col, *width, text.to_owned(), *style));
                } else {
                    match run {
                        Some((_, current)) if current == *style => {}
                        _ => {
                            flush_ascii_run(
                                &mut run,
                                line_text.len(),
                                palette,
                                &mut spans,
                                &mut decorations,
                            );
                            run = Some((line_text.len(), *style));
                        }
                    }
                    line_text.push_str(text);
                    if let Some(rt) = &mut reading_text {
                        rt.push_str(text);
                    }
                }
            }
        }

        flush_ascii_run(
            &mut run,
            line_text.len(),
            palette,
            &mut spans,
            &mut decorations,
        );

        let wraps = source < rows && screen.row_wrapped(source);
        let mut grid_row = GridRow::new(line_text, spans, font)
            .color(Color::srgb(palette.foreground))
            .byte_order(true)
            .wraps(wraps);
        if let Some(rt) = reading_text {
            grid_row = grid_row.reading_line(rt);
        }
        if !decorations.is_empty() {
            grid_row = grid_row.text_decorations(decorations);
        }
        for &(start, end, bg) in fills.iter() {
            grid_row = grid_row.fill(start, end, Color::srgb(bg));
        }
        for (col, width, text, style) in pinned {
            grid_row = push_pinned_cell(grid_row, col, width, &text, &style, font, palette);
        }
        if !rects.is_empty() || !strokes.is_empty() || !segments.is_empty() {
            let mut over = Shape::with_capacity(rects.len() + strokes.len() + segments.len());
            for &(rect, color) in rects.iter() {
                over = over.rect(rect, color);
            }
            for (pts, width, color) in strokes.drain(..) {
                over = over.stroke_with(pts, false, width, LineCap::Butt, color);
            }
            for &(a, b, width, color) in segments.iter() {
                over = over.segment(a, b, width, LineCap::Butt, color);
            }
            grid_row = grid_row.shape(over);
        }
        if blank && row_has_visible_content(&grid_row) {
            blank = false;
        }
        let rc = std::rc::Rc::new(grid_row);
        next_rows.push((key, std::rc::Rc::clone(&rc)));
        out_rows.push(rc);
    }

    cache.rows = next_rows;
    cache.last_screen_ptr = screen_ptr;
    cache.last_viewport_gen = viewport_gen;
    cache.last_scrollback = scrollback;
    cache.last_alt = alt;
    cache.last_hide_cursor = hide_cursor;
    cache.last_cursor_pos = cursor_pos;
    cache.last_overlay_flags = overlay_flags;
    cache.last_selection = overlay.selection;
    cache.last_command = overlay.command;
    cache.last_preedit_cursor = overlay.preedit_cursor;
    cache.last_preedit.clear();
    cache.last_preedit.push_str(overlay.preedit);
    cache.last_search.clear();
    cache.last_search.push_str(overlay.search);
    cache.last_cursor = cursor;
    cache.last_preedit_caret = layout.caret;
    cache.last_row_shift = layout.shift;
    cache.last_blank = blank;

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
    #[ignore]
    fn perf_render_grid_240x80_and_box_tui() {
        let mut parser = retty_vt::Parser::new(80.try_into().unwrap(), 240.try_into().unwrap(), 0);
        for row in 0..80 {
            let line = format!(
                "\x1b[38;5;{}mRow {:02} [INFO] status=ok latency=1.2ms throughput=482MB/s {:0>170}\x1b[0m",
                (row % 200) + 16,
                row,
                row
            );
            parser.process(line.as_bytes());
            if row < 79 {
                parser.process(b"\r\n");
            }
        }
        let palette = Palette::default();
        let font = TextStyle::new(13.0, 400.0).mono().lh(20.0);

        // (a1) 240x80 full redraw
        let mut full_samples = Vec::with_capacity(200);
        for _ in 0..200 {
            let mut cache = GridRenderCache::default();
            let started = std::time::Instant::now();
            let _ = render_grid(
                parser.screen(),
                &palette,
                font,
                Overlay::default(),
                &mut cache,
            );
            full_samples.push(started.elapsed());
        }
        full_samples.sort_unstable();

        // (a2) 240x80 unchanged pane
        let mut cache = GridRenderCache::default();
        let _ = render_grid(
            parser.screen(),
            &palette,
            font,
            Overlay::default(),
            &mut cache,
        );
        let mut idle_samples = Vec::with_capacity(500);
        for _ in 0..500 {
            let started = std::time::Instant::now();
            let _ = render_grid(
                parser.screen(),
                &palette,
                font,
                Overlay::default(),
                &mut cache,
            );
            idle_samples.push(started.elapsed());
        }
        idle_samples.sort_unstable();

        // (b) 240x80 box-drawing + block-element TUI (btop-style)
        let mut tui = retty_vt::Parser::new(80.try_into().unwrap(), 240.try_into().unwrap(), 0);
        let top = format!("╭{}╮\r\n", "─".repeat(238));
        let mid_bar = format!(
            "│ CPU 42% {}{} │ MEM 68% {}{} │\r\n",
            "█".repeat(60),
            "░".repeat(48),
            "▓".repeat(70),
            "▒".repeat(38)
        );
        let sep = format!("├{}┬{}┤\r\n", "─".repeat(118), "─".repeat(119));
        let spark = format!("│ {} │\r\n", "▁▂▃▄▅▆▇█".repeat(29));
        let bot = format!("╰{}╯", "─".repeat(238));
        tui.process(top.as_bytes());
        for row in 1..79 {
            let s = match row % 3 {
                0 => &sep,
                1 => &mid_bar,
                _ => &spark,
            };
            tui.process(s.as_bytes());
        }
        tui.process(bot.as_bytes());
        let mut tui_cache = GridRenderCache::default();
        let tui_started = std::time::Instant::now();
        let tui_rendered = render_grid(
            tui.screen(),
            &palette,
            font,
            Overlay::default(),
            &mut tui_cache,
        );
        let tui_elapsed = tui_started.elapsed();
        let total_cells: usize = tui_rendered.rows.iter().map(|r| r.cell_count()).sum();
        let rows_with_over: usize = tui_rendered
            .rows
            .iter()
            .filter(|r| r.overlay_shape().is_some())
            .count();

        eprintln!(
            "perf_240x80: full_p50={:?} full_p95={:?} | unchanged_p50={:?} unchanged_p95={:?} | tui_cells={} tui_over_rows={} tui_full={:?}",
            full_samples[100],
            full_samples[190],
            idle_samples[250],
            idle_samples[475],
            total_cells,
            rows_with_over,
            tui_elapsed,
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

    #[test]
    fn render_grid_dirty_gen_cache_hit_and_invalidation() {
        let mut parser = retty_vt::Parser::new(6.try_into().unwrap(), 24.try_into().unwrap(), 20);
        parser.process(b"line0\r\nline1\r\nline2\r\nline3\r\nline4\r\nline5");
        let palette = Palette::default();
        let font = TextStyle::new(13.0, 400.0).mono().lh(20.0);
        let mut cache = GridRenderCache::default();
        cache.set_cell_width(8.0);

        let overlay_cursor = Overlay {
            cursor: true,
            ..Overlay::default()
        };
        let r0 = render_grid(parser.screen(), &palette, font, overlay_cursor, &mut cache);
        // 1. O(1) whole-pane cache hit reuses every Rc<GridRow>.
        let r1 = render_grid(parser.screen(), &palette, font, overlay_cursor, &mut cache);
        for (a, b) in r0.rows.iter().zip(r1.rows.iter()) {
            assert!(std::rc::Rc::ptr_eq(a, b));
        }

        // 2. Cursor move invalidates ONLY the old and new cursor rows.
        parser.process(b"\x1b[2;3H");
        let r2 = render_grid(parser.screen(), &palette, font, overlay_cursor, &mut cache);
        assert!(std::rc::Rc::ptr_eq(&r1.rows[0], &r2.rows[0]));
        assert!(!std::rc::Rc::ptr_eq(&r1.rows[1], &r2.rows[1])); // new cursor row
        assert!(std::rc::Rc::ptr_eq(&r1.rows[2], &r2.rows[2]));
        assert!(!std::rc::Rc::ptr_eq(&r1.rows[5], &r2.rows[5])); // old cursor row
        assert_eq!(r2.cursor.unwrap().row, 1);
        assert_eq!(r2.cursor.unwrap().col, 2);

        // 3. Selection change invalidates ONLY selected rows.
        let sel = Overlay {
            cursor: true,
            selection: Some(((3, 0), (3, 4))),
            ..Overlay::default()
        };
        let r3 = render_grid(parser.screen(), &palette, font, sel, &mut cache);
        assert!(std::rc::Rc::ptr_eq(&r2.rows[0], &r3.rows[0]));
        assert!(!std::rc::Rc::ptr_eq(&r2.rows[3], &r3.rows[3]));
        assert_eq!(r3.rows[3].fill_count(), 1);

        // 4. Palette change invalidates ALL rows cleanly.
        let alt_palette = Palette::dark(0x55cc88);
        let r4 = render_grid(
            parser.screen(),
            &alt_palette,
            font,
            overlay_cursor,
            &mut cache,
        );
        for (a, b) in r3.rows.iter().zip(r4.rows.iter()) {
            assert!(!std::rc::Rc::ptr_eq(a, b));
        }

        // 5. Scrollback shift invalidates cleanly and restores when scrolling back to 0.
        parser.process(b"\x1b[6;1H\r\nline6\r\nline7");
        let r_live = render_grid(
            parser.screen(),
            &alt_palette,
            font,
            Overlay::default(),
            &mut cache,
        );
        assert_eq!(row_text(&r_live.rows[5]), "line7");
        parser.screen_mut().set_scrollback(2);
        let r_hist = render_grid(
            parser.screen(),
            &alt_palette,
            font,
            Overlay::default(),
            &mut cache,
        );
        assert_eq!(row_text(&r_hist.rows[0]), "line0");
        parser.screen_mut().set_scrollback(0);
        let r_back = render_grid(
            parser.screen(),
            &alt_palette,
            font,
            Overlay::default(),
            &mut cache,
        );
        assert_eq!(row_text(&r_back.rows[5]), "line7");

        // 6. cell_width change invalidates cached vector geometry cleanly.
        cache.set_cell_width(9.5);
        let r_cw = render_grid(
            parser.screen(),
            &alt_palette,
            font,
            Overlay::default(),
            &mut cache,
        );
        assert!(!std::rc::Rc::ptr_eq(&r_back.rows[0], &r_cw.rows[0]));
    }

    #[test]
    fn box_drawing_and_block_elements_vectorize_into_over_and_coalesce() {
        let mut parser = retty_vt::Parser::new(8.try_into().unwrap(), 32.try_into().unwrap(), 0);
        parser.process(
            concat!(
                "╭────────╮\r\n",
                "│hi你好  │\r\n",
                "╞════════╡\r\n",
                "│████████│\r\n",
                "│░░░░▒▒▓▓│\r\n",
                "│▁▂▃▄▅▆▇▀│\r\n",
                "│▖▗▘▙▚▛▜▝│\r\n",
                "╰──╱╲╳───╯"
            )
            .as_bytes(),
        );
        let palette = Palette::default();
        let font = TextStyle::new(13.0, 400.0).mono().lh(20.0);
        let mut cache = GridRenderCache::default();
        cache.set_cell_width(8.0);
        let rendered = render_grid(
            parser.screen(),
            &palette,
            font,
            Overlay::default(),
            &mut cache,
        );
        assert!(!rendered.blank);

        // Row 0: "╭────────╮" -> 0 pinned cells, coalesced horizontal run = 1 Rect + 2 arc strokes!
        assert_eq!(rendered.rows[0].cell_count(), 0);
        assert_eq!(row_text(&rendered.rows[0]), "╭────────╮");
        let over0 = rendered.rows[0]
            .overlay_shape()
            .expect("row 0 vector shape");
        let rect_count0 = over0
            .ops
            .iter()
            .filter(|op| matches!(op, rune::shape::Op::Rect { .. }))
            .count();
        assert_eq!(rect_count0, 1, "8 contiguous '─' must coalesce into 1 rect");

        // Row 1: "│hi你好  │" -> ONLY '你' and '好' are pinned (2 cells), borders vectorized!
        assert_eq!(rendered.rows[1].cell_count(), 2);
        assert_eq!(row_text(&rendered.rows[1]), "│hi你好  │");
        assert!(rendered.rows[1].overlay_shape().is_some());

        // Row 2: "╞════════╡" -> 0 pinned cells, double horizontal coalesces cleanly.
        assert_eq!(rendered.rows[2].cell_count(), 0);
        assert_eq!(row_text(&rendered.rows[2]), "╞════════╡");
        let over2 = rendered.rows[2]
            .overlay_shape()
            .expect("row 2 vector shape");
        assert!(
            over2.ops.len() <= 6,
            "double horizontal run should coalesce (got {} ops)",
            over2.ops.len()
        );

        // Row 3: "│████████│" -> 0 pinned cells; 8 '█' coalesce into 1 full-height rect.
        assert_eq!(rendered.rows[3].cell_count(), 0);
        let over3 = rendered.rows[3]
            .overlay_shape()
            .expect("row 3 vector shape");
        let full_blocks: Vec<[f32; 4]> = over3
            .ops
            .iter()
            .filter_map(|op| match op {
                rune::shape::Op::Rect { rect, .. }
                    if (rect[2] - 64.0).abs() < 1e-3 && (rect[3] - 20.0).abs() < 1e-3 =>
                {
                    Some(*rect)
                }
                _ => None,
            })
            .collect();
        assert_eq!(
            full_blocks.len(),
            1,
            "8 contiguous '█' must coalesce to 64x20"
        );

        // Rows 4..8: shades, eighths, quadrants, diagonals -> 0 pinned cells across all!
        for (r, row) in rendered.rows.iter().enumerate().take(8).skip(4) {
            assert_eq!(row.cell_count(), 0, "row {r} should have 0 pinned cells");
            assert!(row.overlay_shape().is_some());
        }

        // Pure box-drawing screen is NOT blank.
        let box_only = screen("┌──┐\r\n│  │\r\n└──┘".as_bytes());
        let box_rendered = render_screen(box_only.screen(), &palette, Overlay::default());
        assert!(!box_rendered.blank);
        assert_eq!(
            box_rendered
                .rows
                .iter()
                .map(|r| r.cell_count())
                .sum::<usize>(),
            0
        );

        // 240x80 btop-style TUI frame drops GridRow::cell_count() by >= 90% (18,498 -> 0).
        let mut tui = retty_vt::Parser::new(80.try_into().unwrap(), 240.try_into().unwrap(), 0);
        let top = format!("╭{}╮\r\n", "─".repeat(238));
        let bar = format!(
            "│ CPU {}{} │ MEM {}{} │\r\n",
            "█".repeat(60),
            "░".repeat(52),
            "▓".repeat(70),
            "▒".repeat(42)
        );
        let bot = format!("╰{}╯", "─".repeat(238));
        tui.process(top.as_bytes());
        for _ in 1..79 {
            tui.process(bar.as_bytes());
        }
        tui.process(bot.as_bytes());
        let mut tui_cache = GridRenderCache::default();
        let tui_rendered = render_grid(
            tui.screen(),
            &palette,
            font,
            Overlay::default(),
            &mut tui_cache,
        );
        let total_cells: usize = tui_rendered.rows.iter().map(|r| r.cell_count()).sum();
        assert_eq!(
            total_cells, 0,
            "TUI box/block frame should drop cell_count by >= 90%"
        );
    }
}
