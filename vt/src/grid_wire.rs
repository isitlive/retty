//! Compact binary dirty-row viewport codec for Protocol 20.
//!
//! Directly snapshots and applies `alacritty_terminal` grid rows and terminal modes,
//! eliminating ANSI escape re-synthesis (`format.rs`), 6× JSON `\u001b` inflation,
//! and desktop-side VT re-parsing on the live streaming hot path.

use std::num::NonZeroU16;

use alacritty_terminal::index::{Column, Line};
use alacritty_terminal::term::cell::{Cell as AlacCell, Flags};
use alacritty_terminal::vte::ansi::{
    Color as AlacColor, Handler as _, NamedColor, NamedPrivateMode, PrivateMode, Rgb,
};

use crate::cell::{Attrs, CONTENT_BYTES, Color};
use crate::screen::{CursorStyle, MouseProtocolEncoding, MouseProtocolMode, Screen, row_wrapped};

const MAGIC: u8 = 0x56; // 'V'
const WIRE_VERSION: u8 = 1;
const WIRE_VERSION_V2: u8 = 2;
const HEADER_LEN: usize = 19;

const MAX_ROWS: u16 = 512;
const MAX_COLS: u16 = 1024;
const MAX_SCROLL_OPS: usize = 16;

const ROW_FLAG_WRAPPED: u8 = 1 << 0;
const ROW_FLAG_BLANK: u8 = 1 << 1;

const OP_SET_ATTRS: u8 = 0x01;
const OP_ASCII_RUN: u8 = 0x02;
const OP_BLANK_RUN: u8 = 0x03;
const OP_CELL: u8 = 0x04;
const OP_SCROLL: u8 = 0x05;

const CELL_FLAG_WIDE: u8 = 1 << 0;
const CELL_FLAG_WIDE_SPACER: u8 = 1 << 1;
const CELL_FLAG_LEADING_WIDE_SPACER: u8 = 1 << 2;

const COLOR_DEFAULT: u8 = 0;
const COLOR_IDX: u8 = 1;
const COLOR_RGB: u8 = 2;

const ATTR_BOLD: u16 = 1 << 0;
const ATTR_DIM: u16 = 1 << 1;
const ATTR_ITALIC: u16 = 1 << 2;
const ATTR_CONCEALED: u16 = 1 << 3;
const ATTR_STRIKETHROUGH: u16 = 1 << 4;
const ATTR_INVERSE: u16 = 1 << 5;
const ATTR_UNDERLINE_SHIFT: u16 = 6;
const ATTR_UNDERLINE_MASK: u16 = 0b111 << ATTR_UNDERLINE_SHIFT;

/// Per-stream row generation state enabling O(rows) incremental dirty-row and scroll viewport patches.
#[derive(Clone, Debug, Default)]
pub struct GridWireState {
    screen_id: u64,
    rows: u16,
    cols: u16,
    alt: bool,
    scroll_seq: u64,
    row_gens: Vec<u64>,
}

impl GridWireState {
    pub fn reset(&mut self) {
        self.screen_id = 0;
        self.rows = 0;
        self.cols = 0;
        self.alt = false;
        self.scroll_seq = 0;
        self.row_gens.clear();
    }
}

fn color_to_wire(out: &mut Vec<u8>, color: Color) {
    match color {
        Color::Default => out.push(COLOR_DEFAULT),
        Color::Idx(idx) => {
            out.push(COLOR_IDX);
            out.push(idx);
        }
        Color::Rgb(r, g, b) => {
            out.push(COLOR_RGB);
            out.extend_from_slice(&[r, g, b]);
        }
    }
}

fn color_from_wire(reader: &mut Reader<'_>, is_bg: bool) -> Result<AlacColor, &'static str> {
    match reader.read_u8()? {
        COLOR_DEFAULT => Ok(AlacColor::Named(if is_bg {
            NamedColor::Background
        } else {
            NamedColor::Foreground
        })),
        COLOR_IDX => {
            let idx = reader.read_u8()?;
            Ok(match idx {
                0 => AlacColor::Named(NamedColor::Black),
                1 => AlacColor::Named(NamedColor::Red),
                2 => AlacColor::Named(NamedColor::Green),
                3 => AlacColor::Named(NamedColor::Yellow),
                4 => AlacColor::Named(NamedColor::Blue),
                5 => AlacColor::Named(NamedColor::Magenta),
                6 => AlacColor::Named(NamedColor::Cyan),
                7 => AlacColor::Named(NamedColor::White),
                8 => AlacColor::Named(NamedColor::BrightBlack),
                9 => AlacColor::Named(NamedColor::BrightRed),
                10 => AlacColor::Named(NamedColor::BrightGreen),
                11 => AlacColor::Named(NamedColor::BrightYellow),
                12 => AlacColor::Named(NamedColor::BrightBlue),
                13 => AlacColor::Named(NamedColor::BrightMagenta),
                14 => AlacColor::Named(NamedColor::BrightCyan),
                15 => AlacColor::Named(NamedColor::BrightWhite),
                other => AlacColor::Indexed(other),
            })
        }
        COLOR_RGB => {
            let bytes = reader.read_slice(3)?;
            Ok(AlacColor::Spec(Rgb {
                r: bytes[0],
                g: bytes[1],
                b: bytes[2],
            }))
        }
        _ => Err("invalid color tag"),
    }
}

#[derive(Clone, Copy, Debug)]
struct DecodedAttrs {
    fg: AlacColor,
    bg: AlacColor,
    flags: Flags,
}

impl Default for DecodedAttrs {
    fn default() -> Self {
        Self {
            fg: AlacColor::Named(NamedColor::Foreground),
            bg: AlacColor::Named(NamedColor::Background),
            flags: Flags::empty(),
        }
    }
}

fn attrs_to_wire(out: &mut Vec<u8>, attrs: Attrs) {
    let mut bits = 0u16;
    if attrs.bold {
        bits |= ATTR_BOLD;
    }
    if attrs.dim {
        bits |= ATTR_DIM;
    }
    if attrs.italic {
        bits |= ATTR_ITALIC;
    }
    if attrs.concealed {
        bits |= ATTR_CONCEALED;
    }
    if attrs.strikethrough {
        bits |= ATTR_STRIKETHROUGH;
    }
    if attrs.inverse {
        bits |= ATTR_INVERSE;
    }
    bits |= u16::from(attrs.underline_style.min(5)) << ATTR_UNDERLINE_SHIFT;
    out.push(OP_SET_ATTRS);
    out.extend_from_slice(&bits.to_be_bytes());
    color_to_wire(out, attrs.fgcolor);
    color_to_wire(out, attrs.bgcolor);
}

fn attrs_from_wire(reader: &mut Reader<'_>) -> Result<DecodedAttrs, &'static str> {
    let bits = reader.read_u16()?;
    let underline = (bits & ATTR_UNDERLINE_MASK) >> ATTR_UNDERLINE_SHIFT;
    if underline > 5 {
        return Err("invalid underline style");
    }
    let mut flags = Flags::empty();
    if bits & ATTR_BOLD != 0 {
        flags.insert(Flags::BOLD);
    }
    if bits & ATTR_DIM != 0 {
        flags.insert(Flags::DIM);
    }
    if bits & ATTR_ITALIC != 0 {
        flags.insert(Flags::ITALIC);
    }
    if bits & ATTR_CONCEALED != 0 {
        flags.insert(Flags::HIDDEN);
    }
    if bits & ATTR_STRIKETHROUGH != 0 {
        flags.insert(Flags::STRIKEOUT);
    }
    if bits & ATTR_INVERSE != 0 {
        flags.insert(Flags::INVERSE);
    }
    match underline {
        1 => flags.insert(Flags::UNDERLINE),
        2 => flags.insert(Flags::DOUBLE_UNDERLINE),
        3 => flags.insert(Flags::UNDERCURL),
        4 => flags.insert(Flags::DOTTED_UNDERLINE),
        5 => flags.insert(Flags::DASHED_UNDERLINE),
        _ => {}
    }
    let fg = color_from_wire(reader, false)?;
    let bg = color_from_wire(reader, true)?;
    Ok(DecodedAttrs { fg, bg, flags })
}

#[inline]
fn is_default_blank(cell: &AlacCell) -> bool {
    cell.c == ' '
        && cell.fg == AlacColor::Named(NamedColor::Foreground)
        && cell.bg == AlacColor::Named(NamedColor::Background)
        && (cell.flags - Flags::WRAPLINE).is_empty()
        && cell.zerowidth().is_none_or(<[_]>::is_empty)
}

#[inline]
fn is_plain_ascii(cell: &AlacCell) -> bool {
    cell.c.is_ascii()
        && (0x20..=0x7e).contains(&(cell.c as u8))
        && cell.zerowidth().is_none_or(<[_]>::is_empty)
        && !cell.flags.intersects(
            Flags::WIDE_CHAR | Flags::WIDE_CHAR_SPACER | Flags::LEADING_WIDE_CHAR_SPACER,
        )
}

fn cursor_style_to_u8(style: CursorStyle) -> u8 {
    match style {
        CursorStyle::Default => 0,
        CursorStyle::BlinkBlock => 1,
        CursorStyle::SteadyBlock => 2,
        CursorStyle::BlinkUnderline => 3,
        CursorStyle::SteadyUnderline => 4,
        CursorStyle::BlinkVerticalBar => 5,
        CursorStyle::SteadyVerticalBar => 6,
    }
}

fn cursor_style_from_u8(v: u8) -> Result<CursorStyle, &'static str> {
    Ok(match v {
        0 => CursorStyle::Default,
        1 => CursorStyle::BlinkBlock,
        2 => CursorStyle::SteadyBlock,
        3 => CursorStyle::BlinkUnderline,
        4 => CursorStyle::SteadyUnderline,
        5 => CursorStyle::BlinkVerticalBar,
        6 => CursorStyle::SteadyVerticalBar,
        _ => return Err("invalid cursor style"),
    })
}

fn mouse_mode_to_u8(mode: MouseProtocolMode) -> u8 {
    match mode {
        MouseProtocolMode::None => 0,
        MouseProtocolMode::Press => 1,
        MouseProtocolMode::PressRelease => 2,
        MouseProtocolMode::ButtonMotion => 3,
        MouseProtocolMode::AnyMotion => 4,
    }
}

fn mouse_mode_from_u8(v: u8) -> Result<MouseProtocolMode, &'static str> {
    Ok(match v {
        0 => MouseProtocolMode::None,
        1 => MouseProtocolMode::Press,
        2 => MouseProtocolMode::PressRelease,
        3 => MouseProtocolMode::ButtonMotion,
        4 => MouseProtocolMode::AnyMotion,
        _ => return Err("invalid mouse mode"),
    })
}

fn mouse_enc_to_u8(enc: MouseProtocolEncoding) -> u8 {
    match enc {
        MouseProtocolEncoding::Default => 0,
        MouseProtocolEncoding::Utf8 => 1,
        MouseProtocolEncoding::Sgr => 2,
    }
}

fn mouse_enc_from_u8(v: u8) -> Result<MouseProtocolEncoding, &'static str> {
    Ok(match v {
        0 => MouseProtocolEncoding::Default,
        1 => MouseProtocolEncoding::Utf8,
        2 => MouseProtocolEncoding::Sgr,
        _ => return Err("invalid mouse encoding"),
    })
}

struct Reader<'a> {
    data: &'a [u8],
    pos: usize,
}

impl<'a> Reader<'a> {
    fn read_u8(&mut self) -> Result<u8, &'static str> {
        let b = *self.data.get(self.pos).ok_or("truncated viewport patch")?;
        self.pos += 1;
        Ok(b)
    }

    fn read_u16(&mut self) -> Result<u16, &'static str> {
        let bytes = self.read_slice(2)?;
        Ok(u16::from_be_bytes([bytes[0], bytes[1]]))
    }

    fn read_i16(&mut self) -> Result<i16, &'static str> {
        let bytes = self.read_slice(2)?;
        Ok(i16::from_be_bytes([bytes[0], bytes[1]]))
    }

    fn read_slice(&mut self, len: usize) -> Result<&'a [u8], &'static str> {
        let end = self
            .pos
            .checked_add(len)
            .ok_or("viewport patch length overflow")?;
        let slice = self
            .data
            .get(self.pos..end)
            .ok_or("truncated viewport patch")?;
        self.pos = end;
        Ok(slice)
    }

    fn is_eof(&self) -> bool {
        self.pos == self.data.len()
    }
}

fn encode_row(out: &mut Vec<u8>, row: &alacritty_terminal::grid::Row<AlacCell>, row_idx: u16) {
    let slice = &row[..];
    let wrapped = row_wrapped(row);
    let mut used = slice.len();
    while used > 0 && is_default_blank(&slice[used - 1]) {
        used -= 1;
    }
    let mut row_flags = 0u8;
    if wrapped {
        row_flags |= ROW_FLAG_WRAPPED;
    }
    if used == 0 {
        row_flags |= ROW_FLAG_BLANK;
        out.extend_from_slice(&row_idx.to_be_bytes());
        out.push(row_flags);
        return;
    }
    out.extend_from_slice(&row_idx.to_be_bytes());
    out.push(row_flags);
    out.extend_from_slice(&(used as u16).to_be_bytes());

    let mut cur_attrs = Attrs::default();
    let mut c = 0usize;
    let mut text_buf = [0u8; CONTENT_BYTES];
    while c < used {
        let cell = &slice[c];
        let attrs = Attrs::from_alac(cell);
        if attrs != cur_attrs {
            attrs_to_wire(out, attrs);
            cur_attrs = attrs;
        }
        // Coalesce >= 3 spaces sharing current attrs into OP_BLANK_RUN.
        if is_plain_ascii(cell) && cell.c == ' ' {
            let mut end = c + 1;
            while end < used
                && is_plain_ascii(&slice[end])
                && slice[end].c == ' '
                && Attrs::from_alac(&slice[end]) == cur_attrs
            {
                end += 1;
            }
            if end - c >= 3 {
                out.push(OP_BLANK_RUN);
                out.extend_from_slice(&((end - c) as u16).to_be_bytes());
                c = end;
                continue;
            }
        }
        // Coalesce printable ASCII runs sharing current attrs into OP_ASCII_RUN.
        if is_plain_ascii(cell) {
            let mut end = c + 1;
            while end < used
                && is_plain_ascii(&slice[end])
                && Attrs::from_alac(&slice[end]) == cur_attrs
            {
                end += 1;
            }
            out.push(OP_ASCII_RUN);
            out.extend_from_slice(&((end - c) as u16).to_be_bytes());
            for cell in &slice[c..end] {
                out.push(cell.c as u8);
            }
            c = end;
            continue;
        }
        let mut cell_flags = 0u8;
        if cell.flags.contains(Flags::WIDE_CHAR) {
            cell_flags |= CELL_FLAG_WIDE;
        }
        if cell.flags.contains(Flags::WIDE_CHAR_SPACER) {
            cell_flags |= CELL_FLAG_WIDE_SPACER;
        }
        if cell.flags.contains(Flags::LEADING_WIDE_CHAR_SPACER) {
            cell_flags |= CELL_FLAG_LEADING_WIDE_SPACER;
        }
        let mut len = 0usize;
        let base_len = cell.c.len_utf8();
        if base_len <= CONTENT_BYTES {
            cell.c.encode_utf8(&mut text_buf[..]);
            len = base_len;
        }
        if let Some(extra) = cell.zerowidth() {
            for &ch in extra {
                let n = ch.len_utf8();
                if len + n > CONTENT_BYTES {
                    break;
                }
                ch.encode_utf8(&mut text_buf[len..]);
                len += n;
            }
        }
        out.push(OP_CELL);
        out.push(cell_flags);
        out.push(len as u8);
        out.extend_from_slice(&text_buf[..len]);
        c += 1;
    }
}

fn is_row_default_blank(row: &alacritty_terminal::grid::Row<AlacCell>) -> bool {
    if row_wrapped(row) {
        return false;
    }
    row[..].iter().all(is_default_blank)
}

/// Detects a single vertical scroll shift `(top, bottom, delta)` in O(rows) by comparing
/// per-row monotonic generation tokens before and after mutations.
///
/// `delta > 0` means scroll up (rows move upward; `cur[r] == prev[r + delta]`).
/// `delta < 0` means scroll down (rows move downward; `cur[r] == prev[r - |delta|]`).
fn detect_scroll_op(prev_gens: &[u64], cur_gens: &[u64]) -> Option<(u16, u16, i16)> {
    let rows = prev_gens.len();
    if rows != cur_gens.len() || rows < 3 {
        return None;
    }
    let first_diff = (0..rows).find(|&r| prev_gens[r] != cur_gens[r])?;
    let last_diff = (0..rows).rev().find(|&r| prev_gens[r] != cur_gens[r])?;
    if last_diff.saturating_sub(first_diff) < 2 {
        return None;
    }

    let mid = (first_diff + last_diff) / 2;
    let probes = [first_diff, first_diff + 1, mid, last_diff - 1, last_diff];
    let mut tested_deltas = [0isize; 5];
    let mut tested_len = 0usize;

    let mut best_matches = 1usize; // Must beat encoding at least 2 rows to justify OP_SCROLL.
    let mut best: Option<(usize, usize, isize)> = None;

    for &probe in &probes {
        let g = cur_gens[probe];
        if g == 0 {
            continue;
        }
        let Some(pos) = (first_diff..=last_diff).find(|&p| prev_gens[p] == g) else {
            continue;
        };
        let delta = pos as isize - probe as isize;
        if delta == 0 || tested_deltas[..tested_len].contains(&delta) {
            continue;
        }
        tested_deltas[tested_len] = delta;
        tested_len += 1;

        let mut matches = 0usize;
        let mut first_match = usize::MAX;
        let mut last_match = 0usize;
        for (r, &cg) in cur_gens
            .iter()
            .enumerate()
            .take(last_diff + 1)
            .skip(first_diff)
        {
            let src = r as isize + delta;
            if src >= first_diff as isize
                && src <= last_diff as isize
                && cg == prev_gens[src as usize]
            {
                matches += 1;
                if first_match == usize::MAX {
                    first_match = r;
                }
                last_match = r;
            }
        }
        if matches > best_matches {
            best_matches = matches;
            best = Some((first_match, last_match, delta));
        }
    }

    let (first_match, last_match, delta) = best?;
    let abs_delta = delta.unsigned_abs();
    let (top, bottom) = if delta > 0 {
        (first_match, (last_match + abs_delta).min(last_diff))
    } else {
        (
            first_match.saturating_sub(abs_delta).max(first_diff),
            last_match,
        )
    };
    let height = bottom.saturating_sub(top) + 1;
    if top >= bottom || abs_delta >= height {
        return None;
    }
    let delta_i16 = i16::try_from(delta).ok()?;
    Some((top as u16, bottom as u16, delta_i16))
}

impl Screen {
    /// Encodes the visible viewport (or only dirty rows when `state` matches) into compact
    /// Protocol 23 v1 binary (strictly compatible with v1 decoders, using O(rows) `row_gen`
    /// tracking to skip unchanged rows without hashing).
    #[must_use]
    pub fn encode_viewport_patch(&self, state: Option<&mut GridWireState>) -> (Vec<u8>, bool) {
        self.encode_viewport_patch_with_options(state, false)
    }

    /// Encodes the visible viewport using v2 framing with `OP_SCROLL` support when a vertical
    /// scroll shift is detected, falling back to v1 framing when no scroll shift is emitted.
    #[must_use]
    pub fn encode_viewport_patch_v2(&self, state: Option<&mut GridWireState>) -> (Vec<u8>, bool) {
        self.encode_viewport_patch_with_options(state, true)
    }

    /// Encodes the visible viewport with explicit control over whether `OP_SCROLL` (v2) may be emitted.
    #[must_use]
    pub fn encode_viewport_patch_with_options(
        &self,
        mut state: Option<&mut GridWireState>,
        allow_scroll: bool,
    ) -> (Vec<u8>, bool) {
        let (rows_nz, cols_nz) = self.size();
        let (rows, cols) = (rows_nz.get(), cols_nz.get());
        let rows_usize = usize::from(rows);
        let alt = self.alternate_screen();
        let live = self.scrollback() == 0;
        let can_inc = live
            && state.as_ref().is_some_and(|st| {
                st.screen_id == self.screen_id
                    && st.rows == rows
                    && st.cols == cols
                    && st.alt == alt
                    && st.row_gens.len() == rows_usize
            });

        let cur_gens = self.row_generations();
        let grid = self.term.grid();
        let scroll_op = if can_inc
            && allow_scroll
            && let Some(st) = state.as_deref_mut()
            && st.scroll_seq != self.scroll_seq
        {
            if let Some((top, bottom, delta)) = detect_scroll_op(&st.row_gens, cur_gens) {
                let t = usize::from(top);
                let b = usize::from(bottom);
                let k = usize::from(delta.unsigned_abs());
                if delta > 0 {
                    st.row_gens[t..=b].rotate_left(k);
                    for slot in &mut st.row_gens[(b + 1 - k)..=b] {
                        *slot = 0;
                    }
                } else {
                    st.row_gens[t..=b].rotate_right(k);
                    for slot in &mut st.row_gens[t..(t + k)] {
                        *slot = 0;
                    }
                }
                Some((top, bottom, delta))
            } else {
                None
            }
        } else {
            None
        };

        let (cursor_row, cursor_col) = self.cursor_position();
        let kb = &self.keyboard[usize::from(alt)];
        let mut flags1 = 0u8;
        if can_inc {
            flags1 |= 1 << 0;
        }
        if alt {
            flags1 |= 1 << 1;
        }
        if self.hide_cursor() {
            flags1 |= 1 << 2;
        }
        if self.application_cursor() {
            flags1 |= 1 << 3;
        }
        if self.bracketed_paste() {
            flags1 |= 1 << 4;
        }
        if self.report_focus() {
            flags1 |= 1 << 5;
        }
        if self.report_color_scheme() {
            flags1 |= 1 << 6;
        }
        if self.alternate_scroll() {
            flags1 |= 1 << 7;
        }
        let mut flags2 = 0u8;
        if self.autowrap() {
            flags2 |= 1 << 0;
        }
        if self.grapheme_cluster_mode() {
            flags2 |= 1 << 1;
        }
        flags2 |= (cursor_style_to_u8(self.cursor_style()) & 0b111) << 2;
        flags2 |= (mouse_mode_to_u8(self.mouse_protocol_mode()) & 0b111) << 5;
        let mut flags3 = mouse_enc_to_u8(self.mouse_protocol_encoding()) & 0b11;
        if self.application_keypad() {
            flags3 |= 1 << 2;
        }

        let version = if scroll_op.is_some() {
            WIRE_VERSION_V2
        } else {
            WIRE_VERSION
        };
        let extra_scroll = if scroll_op.is_some() { 8 } else { 0 };
        let initial_cap = if can_inc {
            HEADER_LEN + extra_scroll + 256
        } else {
            HEADER_LEN + rows_usize * 64
        };
        let mut out = Vec::with_capacity(initial_cap);
        out.push(MAGIC);
        out.push(version);
        out.push(flags1);
        out.push(flags2);
        out.push(flags3);
        out.extend_from_slice(&rows.to_be_bytes());
        out.extend_from_slice(&cols.to_be_bytes());
        out.extend_from_slice(&cursor_row.to_be_bytes());
        out.extend_from_slice(&cursor_col.to_be_bytes());
        out.extend_from_slice(&kb.flags.to_be_bytes());
        out.extend_from_slice(&kb.modify.to_be_bytes());
        let dirty_count_pos = out.len();
        out.extend_from_slice(&0u16.to_be_bytes());

        if let Some((top, bottom, delta)) = scroll_op {
            out.push(1);
            out.push(OP_SCROLL);
            out.extend_from_slice(&top.to_be_bytes());
            out.extend_from_slice(&bottom.to_be_bytes());
            out.extend_from_slice(&delta.to_be_bytes());
        }

        let mut dirty_count = 0u16;
        if let Some(st) = state {
            if can_inc {
                for (r, pg_slot) in st.row_gens.iter_mut().enumerate().take(rows_usize) {
                    let cg = cur_gens.get(r).copied().unwrap_or(0);
                    let pg = *pg_slot;
                    if pg == cg && cg != 0 {
                        continue;
                    }
                    let row_idx = r as u16;
                    let line = Line(i32::from(row_idx));
                    // Rows freshly cleared to blank by OP_SCROLL do not need re-encoding
                    // if the current row is still default blank and unwrapped.
                    if pg == 0 && is_row_default_blank(&grid[line]) {
                        *pg_slot = cg;
                        continue;
                    }
                    encode_row(&mut out, &grid[line], row_idx);
                    dirty_count += 1;
                    *pg_slot = cg;
                }
                st.scroll_seq = self.scroll_seq;
            } else {
                for r in 0..rows {
                    if let Some(line) = self.visible_line(r) {
                        encode_row(&mut out, &grid[line], r);
                        dirty_count += 1;
                    }
                }
                if live {
                    st.screen_id = self.screen_id;
                    st.rows = rows;
                    st.cols = cols;
                    st.alt = alt;
                    st.scroll_seq = self.scroll_seq;
                    st.row_gens.clear();
                    st.row_gens.extend_from_slice(cur_gens);
                } else {
                    st.reset();
                }
            }
        } else {
            for r in 0..rows {
                if let Some(line) = self.visible_line(r) {
                    encode_row(&mut out, &grid[line], r);
                    dirty_count += 1;
                }
            }
        }
        out[dirty_count_pos..dirty_count_pos + 2].copy_from_slice(&dirty_count.to_be_bytes());
        (out, can_inc)
    }

    /// Applies a binary viewport patch (v1 or v2 with `OP_SCROLL`) directly into this screen's
    /// grid and modes. Returns `Ok(incremental)` on success, or `Err` on malformed bytes or
    /// mismatched base state without mutating the screen on decode errors.
    pub fn apply_viewport_patch(&mut self, data: &[u8]) -> Result<bool, &'static str> {
        let mut reader = Reader { data, pos: 0 };
        if reader.read_u8()? != MAGIC {
            return Err("invalid viewport patch header");
        }
        let version = reader.read_u8()?;
        if version != WIRE_VERSION && version != WIRE_VERSION_V2 {
            return Err("invalid viewport patch header");
        }
        let flags1 = reader.read_u8()?;
        let flags2 = reader.read_u8()?;
        let flags3 = reader.read_u8()?;
        let incremental = flags1 & (1 << 0) != 0;
        let alt = flags1 & (1 << 1) != 0;
        let hide_cursor = flags1 & (1 << 2) != 0;
        let app_cursor = flags1 & (1 << 3) != 0;
        let bracketed_paste = flags1 & (1 << 4) != 0;
        let report_focus = flags1 & (1 << 5) != 0;
        let report_color_scheme = flags1 & (1 << 6) != 0;
        let alternate_scroll = flags1 & (1 << 7) != 0;
        let autowrap = flags2 & (1 << 0) != 0;
        let grapheme_cluster = flags2 & (1 << 1) != 0;
        let cursor_style = cursor_style_from_u8((flags2 >> 2) & 0b111)?;
        let mouse_mode = mouse_mode_from_u8((flags2 >> 5) & 0b111)?;
        let mouse_enc = mouse_enc_from_u8(flags3 & 0b11)?;
        let app_keypad = flags3 & (1 << 2) != 0;

        let rows = reader.read_u16()?;
        let cols = reader.read_u16()?;
        if rows == 0 || rows > MAX_ROWS || cols == 0 || cols > MAX_COLS {
            return Err("viewport dimensions out of range");
        }
        let cursor_row = reader.read_u16()?;
        let cursor_col = reader.read_u16()?;
        let kb_flags = reader.read_u16()?;
        let kb_modify = reader.read_u16()?;
        let dirty_count = reader.read_u16()?;
        if dirty_count > rows {
            return Err("dirty row count exceeds viewport height");
        }

        let rows_nz = NonZeroU16::new(rows).unwrap();
        let cols_nz = NonZeroU16::new(cols).unwrap();

        if incremental && (self.size() != (rows_nz, cols_nz) || self.alternate_screen() != alt) {
            return Err("incremental state mismatch");
        }

        let mut scroll_ops: Vec<(u16, u16, i16)> = Vec::new();
        if version == WIRE_VERSION_V2 {
            let scroll_count = usize::from(reader.read_u8()?);
            if scroll_count > MAX_SCROLL_OPS {
                return Err("scroll op count out of range");
            }
            if !incremental && scroll_count > 0 {
                return Err("scroll ops require incremental patch");
            }
            scroll_ops.reserve(scroll_count);
            for _ in 0..scroll_count {
                if reader.read_u8()? != OP_SCROLL {
                    return Err("unknown viewport scroll opcode");
                }
                let top = reader.read_u16()?;
                let bottom = reader.read_u16()?;
                let delta = reader.read_i16()?;
                if top >= bottom || bottom >= rows || delta == 0 {
                    return Err("scroll op range out of bounds");
                }
                let height = usize::from(bottom - top) + 1;
                if usize::from(delta.unsigned_abs()) >= height {
                    return Err("scroll op delta out of bounds");
                }
                scroll_ops.push((top, bottom, delta));
            }
        }

        // Decode all dirty rows first into temporary storage so a truncated/bad frame
        // never leaves the visible screen half-mutated.
        let mut decoded_rows: Vec<(u16, bool, Option<Vec<AlacCell>>)> =
            Vec::with_capacity(usize::from(dirty_count));
        let mut saw_wide = false;
        for _ in 0..dirty_count {
            let row_idx = reader.read_u16()?;
            if row_idx >= rows {
                return Err("row index out of range");
            }
            let row_flags = reader.read_u8()?;
            let wrapped = row_flags & ROW_FLAG_WRAPPED != 0;
            let blank = row_flags & ROW_FLAG_BLANK != 0;
            if blank {
                decoded_rows.push((row_idx, wrapped, None));
                continue;
            }
            let mut cells = vec![AlacCell::default(); usize::from(cols)];
            let used = reader.read_u16()?;
            if used > cols {
                return Err("used_cols exceeds viewport width");
            }
            let mut cur_attrs = DecodedAttrs::default();
            let mut c = 0usize;
            let limit = usize::from(used);
            while c < limit {
                match reader.read_u8()? {
                    OP_SET_ATTRS => {
                        cur_attrs = attrs_from_wire(&mut reader)?;
                    }
                    OP_ASCII_RUN => {
                        let len = usize::from(reader.read_u16()?);
                        if len == 0 || c + len > limit {
                            return Err("ascii run out of bounds");
                        }
                        let bytes = reader.read_slice(len)?;
                        for &b in bytes {
                            if !(0x20..=0x7e).contains(&b) {
                                return Err("invalid ascii run byte");
                            }
                            let cell = &mut cells[c];
                            cell.c = char::from(b);
                            cell.fg = cur_attrs.fg;
                            cell.bg = cur_attrs.bg;
                            cell.flags = cur_attrs.flags;
                            c += 1;
                        }
                    }
                    OP_BLANK_RUN => {
                        let count = usize::from(reader.read_u16()?);
                        if count == 0 || c + count > limit {
                            return Err("blank run out of bounds");
                        }
                        for _ in 0..count {
                            let cell = &mut cells[c];
                            cell.c = ' ';
                            cell.fg = cur_attrs.fg;
                            cell.bg = cur_attrs.bg;
                            cell.flags = cur_attrs.flags;
                            c += 1;
                        }
                    }
                    OP_CELL => {
                        let cell_flags = reader.read_u8()?;
                        let text_len = usize::from(reader.read_u8()?);
                        if text_len > CONTENT_BYTES {
                            return Err("cell text exceeds bound");
                        }
                        let text_bytes = reader.read_slice(text_len)?;
                        let text =
                            std::str::from_utf8(text_bytes).map_err(|_| "invalid cell utf-8")?;
                        let mut chars = text.chars();
                        let cell = &mut cells[c];
                        cell.c = chars.next().unwrap_or(' ');
                        cell.fg = cur_attrs.fg;
                        cell.bg = cur_attrs.bg;
                        cell.flags = cur_attrs.flags;
                        if cell_flags & CELL_FLAG_WIDE != 0 {
                            cell.flags.insert(Flags::WIDE_CHAR);
                            saw_wide = true;
                        }
                        if cell_flags & CELL_FLAG_WIDE_SPACER != 0 {
                            cell.flags.insert(Flags::WIDE_CHAR_SPACER);
                            saw_wide = true;
                        }
                        if cell_flags & CELL_FLAG_LEADING_WIDE_SPACER != 0 {
                            cell.flags.insert(Flags::LEADING_WIDE_CHAR_SPACER);
                            saw_wide = true;
                        }
                        for ch in chars {
                            cell.push_zerowidth(ch);
                        }
                        c += 1;
                    }
                    _ => return Err("unknown viewport row opcode"),
                }
            }
            decoded_rows.push((row_idx, wrapped, Some(cells)));
        }
        if !reader.is_eof() {
            return Err("trailing bytes in viewport patch");
        }

        if !incremental {
            self.set_size(rows_nz, cols_nz);
            self.term.grid_mut().clear_history();
            if self.alternate_screen() != alt {
                self.term.swap_alt();
            }
            self.term.grid_mut().clear_history();
            if dirty_count < rows {
                self.term.grid_mut().reset_region(..);
            }
            self.last_scroll = None;
            self.invalidate_all_rows();
        }

        if !scroll_ops.is_empty() && self.scrollback() != 0 {
            self.set_scrollback(0);
        }
        for (top, bottom, delta) in scroll_ops {
            let region = Line(i32::from(top))..Line(i32::from(bottom) + 1);
            let k = usize::from(delta.unsigned_abs());
            let saved_template = std::mem::take(&mut self.term.grid_mut().cursor.template);
            if delta > 0 {
                self.term.grid_mut().scroll_up(&region, k);
                self.term.grid_mut().cursor.template = saved_template;
                self.record_scroll_up(top, bottom, k);
            } else {
                self.term.grid_mut().scroll_down(&region, k);
                self.term.grid_mut().cursor.template = saved_template;
                self.record_scroll_down(top, bottom, k);
            }
        }

        let default_cell = AlacCell::default();
        for (row_idx, wrapped, cells) in decoded_rows {
            {
                let grid = self.term.grid_mut();
                let line = &mut grid[Line(i32::from(row_idx))];
                match cells {
                    Some(cells) => {
                        for (c, cell) in cells.into_iter().enumerate() {
                            line[Column(c)] = cell;
                        }
                    }
                    None => {
                        line.reset(&default_cell);
                    }
                }
                let last = &mut line[Column(usize::from(cols) - 1)];
                if wrapped {
                    last.flags.insert(Flags::WRAPLINE);
                } else {
                    last.flags.remove(Flags::WRAPLINE);
                }
            }
            self.mark_row_dirty(usize::from(row_idx));
        }

        if saw_wide {
            self.has_wide_chars = true;
        }

        let sync_private =
            |term: &mut alacritty_terminal::term::Term<alacritty_terminal::event::VoidListener>,
             mode: NamedPrivateMode,
             enabled: bool| {
                if enabled {
                    term.set_private_mode(PrivateMode::Named(mode));
                } else {
                    term.unset_private_mode(PrivateMode::Named(mode));
                }
            };
        sync_private(&mut self.term, NamedPrivateMode::ShowCursor, !hide_cursor);
        sync_private(&mut self.term, NamedPrivateMode::CursorKeys, app_cursor);
        sync_private(
            &mut self.term,
            NamedPrivateMode::BracketedPaste,
            bracketed_paste,
        );
        sync_private(&mut self.term, NamedPrivateMode::LineWrap, autowrap);
        sync_private(
            &mut self.term,
            NamedPrivateMode::AlternateScroll,
            alternate_scroll,
        );
        sync_private(
            &mut self.term,
            NamedPrivateMode::ReportFocusInOut,
            report_focus,
        );
        if app_keypad {
            self.term.set_keypad_application_mode();
        } else {
            self.term.unset_keypad_application_mode();
        }
        // Reset mouse mode/encoding before applying the exact new state.
        self.mouse_press_mode = false;
        self.term
            .unset_private_mode(PrivateMode::Named(NamedPrivateMode::ReportMouseClicks));
        self.term
            .unset_private_mode(PrivateMode::Named(NamedPrivateMode::ReportCellMouseMotion));
        self.term
            .unset_private_mode(PrivateMode::Named(NamedPrivateMode::ReportAllMouseMotion));
        match mouse_mode {
            MouseProtocolMode::None => {}
            MouseProtocolMode::Press => self.mouse_press_mode = true,
            MouseProtocolMode::PressRelease => self
                .term
                .set_private_mode(PrivateMode::Named(NamedPrivateMode::ReportMouseClicks)),
            MouseProtocolMode::ButtonMotion => self
                .term
                .set_private_mode(PrivateMode::Named(NamedPrivateMode::ReportCellMouseMotion)),
            MouseProtocolMode::AnyMotion => self
                .term
                .set_private_mode(PrivateMode::Named(NamedPrivateMode::ReportAllMouseMotion)),
        }
        self.term
            .unset_private_mode(PrivateMode::Named(NamedPrivateMode::Utf8Mouse));
        self.term
            .unset_private_mode(PrivateMode::Named(NamedPrivateMode::SgrMouse));
        match mouse_enc {
            MouseProtocolEncoding::Default => {}
            MouseProtocolEncoding::Utf8 => self
                .term
                .set_private_mode(PrivateMode::Named(NamedPrivateMode::Utf8Mouse)),
            MouseProtocolEncoding::Sgr => self
                .term
                .set_private_mode(PrivateMode::Named(NamedPrivateMode::SgrMouse)),
        }

        self.grapheme_cluster = grapheme_cluster;
        self.report_color_scheme = report_color_scheme;
        self.keyboard[usize::from(alt)].flags = kb_flags;
        self.keyboard[usize::from(alt)].modify = kb_modify;
        self.set_alac_cursor_style(cursor_style);

        let grid = self.term.grid_mut();
        grid.cursor.point.line = Line(i32::from(cursor_row.min(rows - 1)));
        grid.cursor.point.column = Column(usize::from(cursor_col.min(cols - 1)));
        grid.cursor.input_needs_wrap = cursor_col >= cols && autowrap;
        Ok(incremental)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Parser;

    #[test]
    fn viewport_patch_round_trips_styles_wide_graphemes_wrap_and_modes() {
        let mut src = Parser::new(
            NonZeroU16::new(8).unwrap(),
            NonZeroU16::new(20).unwrap(),
            100,
        );
        src.process(
            b"\x1b[?2027h\x1b[?2004h\x1b[?1h\x1b[?1006h\x1b[?1003h\x1b[?25l\x1b[6 q\x1b[>1u\x1b[>4;2m\
\x1b[1;3;4:3;9;38;2;10;20;30;48;5;200mHi\x1b[m   \xE4\xB8\xAD\xE6\x96\x87\r\n\
\x1b[7;8;2mwrap0123456789abcdefXYZ\x1b[m",
        );
        let mut wire_state = GridWireState::default();
        let (full, inc) = src.screen().encode_viewport_patch(Some(&mut wire_state));
        assert!(!inc);

        let mut dst = Parser::new(NonZeroU16::new(4).unwrap(), NonZeroU16::new(10).unwrap(), 0);
        assert_eq!(dst.screen_mut().apply_viewport_patch(&full), Ok(false));

        let s = src.screen();
        let d = dst.screen();
        assert_eq!(d.size(), s.size());
        assert_eq!(d.cursor_position(), s.cursor_position());
        assert_eq!(d.hide_cursor(), s.hide_cursor());
        assert_eq!(d.application_cursor(), s.application_cursor());
        assert_eq!(d.bracketed_paste(), s.bracketed_paste());
        assert_eq!(d.grapheme_cluster_mode(), s.grapheme_cluster_mode());
        assert_eq!(d.mouse_protocol_mode(), s.mouse_protocol_mode());
        assert_eq!(d.mouse_protocol_encoding(), s.mouse_protocol_encoding());
        assert_eq!(d.cursor_style(), s.cursor_style());
        assert_eq!(d.keyboard_flags(), s.keyboard_flags());
        assert_eq!(d.modify_other_keys(), s.modify_other_keys());
        for r in 0..8u16 {
            assert_eq!(d.row_wrapped(r), s.row_wrapped(r), "wrap row {r}");
            for c in 0..20u16 {
                assert_eq!(d.cell(r, c), s.cell(r, c), "cell ({r},{c})");
            }
        }

        // Single-row incremental update emits only 1 dirty row (< 80 bytes).
        src.process(b"\x1b[5;1H\x1b[mOK");
        let (patch, inc2) = src.screen().encode_viewport_patch(Some(&mut wire_state));
        assert!(inc2);
        assert!(patch.len() < 80, "expected tiny patch, got {}", patch.len());
        assert_eq!(dst.screen_mut().apply_viewport_patch(&patch), Ok(true));
        for r in 0..8u16 {
            for c in 0..20u16 {
                assert_eq!(
                    dst.screen().cell(r, c),
                    src.screen().cell(r, c),
                    "inc ({r},{c})"
                );
            }
        }
    }

    #[test]
    fn viewport_patch_rejects_malformed_and_truncated_bytes_without_panic() {
        let mut dst = Parser::new(NonZeroU16::new(6).unwrap(), NonZeroU16::new(12).unwrap(), 0);
        let (valid, _) = dst.screen().encode_viewport_patch(None);
        for len in 0..valid.len() {
            assert!(
                dst.screen_mut()
                    .apply_viewport_patch(&valid[..len])
                    .is_err()
            );
        }
        let mut trailing = valid.clone();
        trailing.push(0);
        assert!(dst.screen_mut().apply_viewport_patch(&trailing).is_err());

        // Incremental mismatch when dimensions differ.
        let mut other = Parser::new(
            NonZeroU16::new(10).unwrap(),
            NonZeroU16::new(20).unwrap(),
            0,
        );
        let mut st = GridWireState::default();
        let _ = other.screen().encode_viewport_patch(Some(&mut st));
        other.process(b"X");
        let (inc, is_inc) = other.screen().encode_viewport_patch(Some(&mut st));
        assert!(is_inc);
        assert!(dst.screen_mut().apply_viewport_patch(&inc).is_err());
    }
}
