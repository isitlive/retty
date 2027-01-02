use alacritty_terminal::grid::{Dimensions as _, Grid};
use alacritty_terminal::index::{Column, Line, Point};
use alacritty_terminal::term::TermMode;
use alacritty_terminal::term::cell::{Cell as AlacCell, Flags};
use alacritty_terminal::vte::ansi::{
    Attr, CharsetIndex, ClearMode, Color as AlacColor, Handler as _, LineClearMode, Mode,
    NamedColor, NamedMode, NamedPrivateMode, PrivateMode, Rgb, StandardCharset,
    TabulationClearMode,
};
use alacritty_terminal::vte::{Params, ParamsIter, Perform};
use unicode_segmentation::UnicodeSegmentation as _;
use unicode_width::{UnicodeWidthChar as _, UnicodeWidthStr as _};

use crate::Callbacks;
use crate::cell::CONTENT_BYTES;
use crate::screen::{CursorStyle, Screen, sanitize_grid_wide_chars, sanitize_row_wide_chars};

const BASE64: &[u8] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/= \t\r\n";
const CLIPBOARD_SELECTOR: &[u8] = b"cpqs01234567";

pub(crate) struct WrappedScreen<CB: Callbacks> {
    pub(crate) screen: Screen,
    pub(crate) callbacks: CB,
}

impl<CB: Callbacks> WrappedScreen<CB> {
    pub(crate) fn set_size_with_cb(
        &mut self,
        rows: std::num::NonZeroU16,
        cols: std::num::NonZeroU16,
    ) {
        let (old_rows_nz, old_cols_nz) = self.screen.size();
        let old_rows = usize::from(old_rows_nz.get());
        let old_cols = usize::from(old_cols_nz.get());
        let new_rows = usize::from(rows.get());
        let new_cols = usize::from(cols.get());

        if old_rows == new_rows && old_cols == new_cols {
            return;
        }

        let alt = self.screen.alternate_screen();
        let evicted = self.count_resize_evictions(old_rows, old_cols, new_rows, new_cols);

        self.screen
            .resize_term_preserving_bottom_blanks(new_rows, new_cols);
        self.screen.scroll_regions = [(0, rows.get() - 1); 2];

        self.emit_evicted(evicted, alt);
    }

    fn count_resize_evictions(
        &self,
        old_rows: usize,
        old_cols: usize,
        new_rows: usize,
        new_cols: usize,
    ) -> usize {
        let grid = self.screen.term.grid();
        let history = grid.history_size();
        let cap = self.screen.scrollback_capacity();

        if new_cols == old_cols && new_rows < old_rows {
            let cursor_line = grid.cursor.point.line.0.max(0) as usize;
            let required_scroll = (cursor_line + 1).saturating_sub(new_rows);
            let evicted = (history + required_scroll).saturating_sub(cap);
            return evicted.min(grid.total_lines());
        }

        0
    }

    fn active_scroll_region(&self) -> (u16, u16) {
        self.screen.scroll_regions[usize::from(self.screen.alternate_screen())]
    }

    fn count_scroll_up_evictions(&self, lines: usize) -> usize {
        let (top, bottom) = self.active_scroll_region();
        if top != 0 || lines == 0 {
            return 0;
        }
        let region_height = usize::from(bottom - top) + 1;
        let actual = lines.min(region_height);
        let grid = self.screen.term.grid();
        let free = self
            .screen
            .scrollback_capacity()
            .saturating_sub(grid.history_size());
        actual.saturating_sub(free).min(grid.total_lines())
    }

    fn emit_evicted(&mut self, count: usize, alt: bool) {
        for _ in 0..count {
            self.callbacks.on_scroll(alt);
        }
    }

    pub(crate) fn do_linefeed(&mut self) {
        self.screen.last_char = None;
        let alt = self.screen.alternate_screen();
        let (top, bottom) = self.active_scroll_region();
        let screen_lines = self.screen.term.screen_lines();
        let cursor_line = {
            let grid = self.screen.term.grid_mut();
            grid.cursor.input_needs_wrap = false;
            grid.cursor.point.line.0.max(0) as u16
        };
        if cursor_line == bottom {
            let evicted = if top == 0 {
                self.count_scroll_up_evictions(1)
            } else {
                0
            };
            if self.screen.term.selection.is_none() {
                let region = Line(i32::from(top))..Line(i32::from(bottom) + 1);
                self.screen.term.grid_mut().scroll_up(&region, 1);
            } else {
                self.screen.term.linefeed();
            }
            self.screen.clamp_display_offset();
            self.screen.record_scroll_up(top, bottom, 1);
            self.emit_evicted(evicted, alt);
        } else if usize::from(cursor_line) + 1 < screen_lines {
            self.screen.term.grid_mut().cursor.point.line += 1;
        }
    }

    /// Batch-write a validated UTF-8 run containing no ESC (`0x1b`) or ASCII controls,
    /// fast-pathing contiguous wide CJK characters directly into the grid row and
    /// falling back to exact `Perform::print` semantics for all other scalars.
    pub(crate) fn write_utf8_run(&mut self, s: &str) {
        let mode = *self.screen.term.mode();
        let fast_eligible = mode.contains(TermMode::LINE_WRAP)
            && !mode.contains(TermMode::INSERT)
            && self.screen.active_hyperlink == 0
            && self.screen.term.grid().display_offset() == 0
            && self.screen.term.grid().cursor.template.extra.is_none()
            && self.screen.term.grid().cursor.charsets[self.screen.active_charset]
                == StandardCharset::Ascii;

        if !fast_eligible {
            for c in s.chars() {
                self.print(c);
            }
            return;
        }

        let cols = self.screen.term.columns();
        if cols < 2 {
            for c in s.chars() {
                self.print(c);
            }
            return;
        }

        let mut chars = s.chars().peekable();
        while let Some(&peek) = chars.peek() {
            if !is_fast_wide_cjk(peek) {
                let c = chars.next().unwrap();
                self.print(c);
                continue;
            }

            // Check whether DEC 2027 could prepend from the preceding cell onto the first CJK char.
            if self.screen.grapheme_cluster {
                let needs_fallback = {
                    let grid = self.screen.term.grid();
                    let cursor = &grid.cursor;
                    if cursor.point.column.0 > 0 || cursor.input_needs_wrap {
                        let mut base_col = if cursor.input_needs_wrap {
                            cursor.point.column.0
                        } else {
                            cursor.point.column.0 - 1
                        };
                        let line = cursor.point.line;
                        if grid[line][Column(base_col)]
                            .flags
                            .contains(Flags::WIDE_CHAR_SPACER)
                            && base_col > 0
                        {
                            base_col -= 1;
                        }
                        let base_cell = &grid[line][Column(base_col)];
                        let last_ch = base_cell
                            .zerowidth()
                            .and_then(|zw| zw.last().copied())
                            .unwrap_or(base_cell.c);
                        may_be_grapheme_prepend(last_ch)
                    } else {
                        false
                    }
                };
                if needs_fallback {
                    let c = chars.next().unwrap();
                    self.print(c);
                    continue;
                }
            }

            // If pending wrap or not enough room on current row for a 2-column glyph,
            // let `self.text` handle the wrap/scroll transition cleanly.
            let (cur_line, mut cur_col) = {
                let cursor = &self.screen.term.grid().cursor;
                if cursor.input_needs_wrap || cursor.point.column.0 + 2 > cols {
                    let c = chars.next().unwrap();
                    self.text(c);
                    continue;
                }
                (cursor.point.line, cursor.point.column.0)
            };

            self.screen.has_wide_chars = true;
            let mut last_written: Option<char> = None;
            let mut cleared_prev_leading = false;
            {
                let grid = self.screen.term.grid_mut();
                let fg = grid.cursor.template.fg;
                let bg = grid.cursor.template.bg;
                let flags = grid.cursor.template.flags;

                // Clean left boundary once if starting on a wide continuation cell.
                let start_flags = grid[cur_line][Column(cur_col)].flags;
                if start_flags.contains(Flags::WIDE_CHAR_SPACER) {
                    clean_wide_boundary(grid, cur_line, cur_col);
                }
                if cur_col <= 1
                    && (start_flags.intersects(Flags::WIDE_CHAR | Flags::WIDE_CHAR_SPACER)
                        || (cur_col == 0
                            && grid[cur_line][Column(1)]
                                .flags
                                .intersects(Flags::WIDE_CHAR | Flags::WIDE_CHAR_SPACER)))
                    && cur_line > grid.topmost_line()
                {
                    let prev_cell = &mut grid[Line(cur_line.0 - 1)][Column(cols - 1)];
                    if prev_cell.flags.contains(Flags::LEADING_WIDE_CHAR_SPACER) {
                        prev_cell.flags.remove(Flags::LEADING_WIDE_CHAR_SPACER);
                        cleared_prev_leading = true;
                    }
                }

                let row_slice = &mut grid[cur_line][Column(cur_col)..Column(cols)];
                let mut rel = 0usize;
                let max_rel = cols - cur_col;
                while rel + 2 <= max_rel {
                    let Some(&c) = chars.peek() else {
                        break;
                    };
                    if !is_fast_wide_cjk(c) {
                        break;
                    }
                    chars.next();
                    row_slice[rel].c = c;
                    row_slice[rel].fg = fg;
                    row_slice[rel].bg = bg;
                    row_slice[rel].flags = flags | Flags::WIDE_CHAR;
                    if row_slice[rel].extra.is_some() {
                        row_slice[rel].extra = None;
                    }
                    row_slice[rel + 1].c = ' ';
                    row_slice[rel + 1].fg = fg;
                    row_slice[rel + 1].bg = bg;
                    row_slice[rel + 1].flags = flags | Flags::WIDE_CHAR_SPACER;
                    if row_slice[rel + 1].extra.is_some() {
                        row_slice[rel + 1].extra = None;
                    }
                    rel += 2;
                    last_written = Some(c);
                }
                cur_col += rel;

                // Clean right boundary once if the last overwritten cell split an old wide char.
                if cur_col < cols
                    && grid[cur_line][Column(cur_col)]
                        .flags
                        .contains(Flags::WIDE_CHAR_SPACER)
                {
                    let next = &mut grid[cur_line][Column(cur_col)];
                    next.flags.remove(Flags::WIDE_CHAR_SPACER);
                    next.c = ' ';
                    next.set_hyperlink(None);
                }

                if cur_col < cols {
                    grid.cursor.point.column = Column(cur_col);
                    grid.cursor.input_needs_wrap = false;
                } else {
                    grid.cursor.point.column = Column(cols - 1);
                    grid.cursor.input_needs_wrap = true;
                }
            }
            if cleared_prev_leading && cur_line.0 > 0 {
                self.screen.mark_row_dirty((cur_line.0 - 1) as usize);
            }
            self.screen.mark_row_dirty(cur_line.0.max(0) as usize);
            if let Some(c) = last_written {
                self.screen.last_char = Some(c);
            }
        }
    }

    #[inline]
    pub(crate) fn fast_carriage_return(&mut self) {
        self.screen.last_char = None;
        let grid = self.screen.term.grid_mut();
        grid.cursor.point.column = Column(0);
        grid.cursor.input_needs_wrap = false;
    }

    #[inline]
    pub(crate) fn fast_linefeed(&mut self) {
        if self
            .screen
            .term
            .mode()
            .contains(TermMode::LINE_FEED_NEW_LINE)
        {
            self.do_linefeed();
            self.fast_carriage_return();
        } else {
            self.do_linefeed();
        }
    }

    /// Batch-write a slice of printable ASCII (`0x20..=0x7E`) directly into the grid
    /// when standard fast-path invariants hold, falling back to exact per-char `text()`
    /// semantics on any special mode or non-standard state.
    pub(crate) fn write_ascii_run(&mut self, mut bytes: &[u8]) {
        if bytes.is_empty() {
            return;
        }
        let mode = *self.screen.term.mode();
        let fast_eligible = mode.contains(TermMode::LINE_WRAP)
            && !mode.contains(TermMode::INSERT)
            && self.screen.active_hyperlink == 0
            && self.screen.term.grid().display_offset() == 0
            && self.screen.term.grid().cursor.template.extra.is_none()
            && self.screen.term.grid().cursor.charsets[self.screen.active_charset]
                == StandardCharset::Ascii;

        if !fast_eligible {
            for &b in bytes {
                self.text(char::from(b));
            }
            return;
        }

        // When DEC 2027 grapheme clustering is enabled, ensure the immediately preceding
        // cell cannot prepend onto our first ASCII byte (e.g. Arabic/Indic Prepend).
        if self.screen.grapheme_cluster {
            let grid = self.screen.term.grid();
            let cursor = &grid.cursor;
            if cursor.point.column.0 > 0 || cursor.input_needs_wrap {
                let mut base_col = if cursor.input_needs_wrap {
                    cursor.point.column.0
                } else {
                    cursor.point.column.0 - 1
                };
                let line = cursor.point.line;
                if grid[line][Column(base_col)]
                    .flags
                    .contains(Flags::WIDE_CHAR_SPACER)
                    && base_col > 0
                {
                    base_col -= 1;
                }
                let base_cell = &grid[line][Column(base_col)];
                let last_ch = base_cell
                    .zerowidth()
                    .and_then(|zw| zw.last().copied())
                    .unwrap_or(base_cell.c);
                if may_be_grapheme_prepend(last_ch) {
                    self.text(char::from(bytes[0]));
                    bytes = &bytes[1..];
                    if bytes.is_empty() {
                        return;
                    }
                }
            }
        }

        let cols = self.screen.term.columns();
        if cols == 0 {
            return;
        }
        let alt = self.screen.alternate_screen();
        let (top, bottom) = self.active_scroll_region();
        let screen_lines = self.screen.term.screen_lines();

        while !bytes.is_empty() {
            if self.screen.term.grid().cursor.input_needs_wrap {
                let cur_line = self.screen.term.grid().cursor.point.line;
                {
                    let grid = self.screen.term.grid_mut();
                    grid[cur_line][Column(cols - 1)]
                        .flags
                        .insert(Flags::WRAPLINE);
                }
                self.screen.mark_row_dirty(cur_line.0.max(0) as usize);

                let cur_u16 = cur_line.0.max(0) as u16;
                if cur_u16 == bottom {
                    let evicted = if top == 0 {
                        self.count_scroll_up_evictions(1)
                    } else {
                        0
                    };
                    if self.screen.term.selection.is_none() {
                        let region = Line(i32::from(top))..Line(i32::from(bottom) + 1);
                        self.screen.term.grid_mut().scroll_up(&region, 1);
                    } else {
                        self.screen.term.linefeed();
                    }
                    self.screen.record_scroll_up(top, bottom, 1);
                    self.emit_evicted(evicted, alt);
                } else if (cur_line.0 as usize) + 1 < screen_lines {
                    self.screen.term.grid_mut().cursor.point.line += 1;
                }
                let grid = self.screen.term.grid_mut();
                grid.cursor.point.column = Column(0);
                grid.cursor.input_needs_wrap = false;
            }

            let cur_line = self.screen.term.grid().cursor.point.line;
            let cur_col = self.screen.term.grid().cursor.point.column.0;
            let avail = cols - cur_col;
            let count = bytes.len().min(avail);
            let chunk = &bytes[..count];
            let mut cleared_prev_leading_spacer = false;

            {
                let grid = self.screen.term.grid_mut();
                let fg = grid.cursor.template.fg;
                let bg = grid.cursor.template.bg;
                let flags = grid.cursor.template.flags;

                // Clean wide-char partner cells only if either overwritten endpoint
                // intersects a wide character boundary (preserves exact `clean_wide_boundary`
                // and `Term::write_at_cursor` semantics including `line - 1` leading spacers).
                let row_ref = &grid[cur_line][..];
                let left_flags = row_ref[cur_col].flags;
                let right_flags = row_ref[cur_col + count - 1].flags;
                let touches_leading = cur_col <= 1
                    && (left_flags.intersects(Flags::WIDE_CHAR | Flags::WIDE_CHAR_SPACER)
                        || (cur_col == 0
                            && count >= 2
                            && row_ref[1]
                                .flags
                                .intersects(Flags::WIDE_CHAR | Flags::WIDE_CHAR_SPACER)));

                if left_flags.contains(Flags::WIDE_CHAR_SPACER) {
                    clean_wide_boundary(grid, cur_line, cur_col);
                }
                if right_flags.contains(Flags::WIDE_CHAR) {
                    clean_wide_boundary(grid, cur_line, cur_col + count - 1);
                }
                if touches_leading && cur_line > grid.topmost_line() {
                    let prev_cell = &mut grid[Line(cur_line.0 - 1)][Column(cols - 1)];
                    if prev_cell.flags.contains(Flags::LEADING_WIDE_CHAR_SPACER) {
                        prev_cell.flags.remove(Flags::LEADING_WIDE_CHAR_SPACER);
                        cleared_prev_leading_spacer = true;
                    }
                }

                let slice = &mut grid[cur_line][Column(cur_col)..Column(cur_col + count)];
                for (cell, &b) in slice.iter_mut().zip(chunk) {
                    cell.c = char::from(b);
                    cell.fg = fg;
                    cell.bg = bg;
                    cell.flags = flags;
                    if cell.extra.is_some() {
                        cell.extra = None;
                    }
                }

                if cur_col + count < cols {
                    grid.cursor.point.column = Column(cur_col + count);
                    grid.cursor.input_needs_wrap = false;
                } else {
                    grid.cursor.point.column = Column(cols - 1);
                    grid.cursor.input_needs_wrap = true;
                }
            }

            if cleared_prev_leading_spacer && cur_line.0 > 0 {
                self.screen.mark_row_dirty((cur_line.0 - 1) as usize);
            }
            self.screen.mark_row_dirty(cur_line.0.max(0) as usize);
            self.screen.last_char = Some(char::from(chunk[count - 1]));
            bytes = &bytes[count..];
        }
    }

    fn do_scroll_up(&mut self, lines: usize) {
        self.screen.last_char = None;
        self.screen.term.grid_mut().cursor.input_needs_wrap = false;
        let alt = self.screen.alternate_screen();
        let (top, bottom) = self.active_scroll_region();
        let evicted = self.count_scroll_up_evictions(lines);
        self.screen.term.scroll_up(lines);
        self.screen.clamp_display_offset();
        self.screen.record_scroll_up(top, bottom, lines);
        self.emit_evicted(evicted, alt);
    }

    fn do_delete_lines(&mut self, lines: usize) {
        self.screen.last_char = None;
        self.screen.term.grid_mut().cursor.input_needs_wrap = false;
        let alt = self.screen.alternate_screen();
        let cursor_line = self.screen.term.grid().cursor.point.line.0.max(0) as u16;
        let (top, bottom) = self.active_scroll_region();
        let in_region = cursor_line >= top && cursor_line <= bottom;
        let evicted = if top == 0 && cursor_line == 0 && cursor_line <= bottom {
            let max_lines = usize::from(bottom) + 1;
            self.count_scroll_up_evictions(lines.min(max_lines))
        } else {
            0
        };
        self.screen.term.delete_lines(lines);
        if in_region {
            // Per VT102/xterm/Ghostty/Kitty, DL moves the cursor to the left margin.
            self.screen.term.grid_mut().cursor.point.column = Column(0);
            if lines > 0 {
                self.screen.record_scroll_up(cursor_line, bottom, lines);
            }
        }
        self.screen.clamp_display_offset();
        self.emit_evicted(evicted, alt);
    }

    fn move_cursor_up(&mut self, lines: u16, carriage_return: bool) {
        self.screen.last_char = None;
        let (top, _) = self.active_scroll_region();
        let grid = self.screen.term.grid_mut();
        let cur = grid.cursor.point.line.0.max(0) as u16;
        let target = if cur >= top {
            cur.saturating_sub(lines).max(top)
        } else {
            cur.saturating_sub(lines)
        };
        grid.cursor.point.line = Line(i32::from(target));
        if carriage_return {
            grid.cursor.point.column = Column(0);
        }
        grid.cursor.input_needs_wrap = false;
    }

    fn move_cursor_down(&mut self, lines: u16, carriage_return: bool) {
        self.screen.last_char = None;
        let rows = self.screen.size().0.get();
        let (_, bottom) = self.active_scroll_region();
        let grid = self.screen.term.grid_mut();
        let cur = grid.cursor.point.line.0.max(0) as u16;
        let limit = if cur <= bottom { bottom } else { rows - 1 };
        let target = cur.saturating_add(lines).min(limit);
        grid.cursor.point.line = Line(i32::from(target));
        if carriage_return {
            grid.cursor.point.column = Column(0);
        }
        grid.cursor.input_needs_wrap = false;
    }

    fn move_cursor_col(&mut self, col: usize) {
        self.screen.last_char = None;
        let last_col = usize::from(self.screen.size().1.get()) - 1;
        let grid = self.screen.term.grid_mut();
        grid.cursor.point.column = Column(col.min(last_col));
        grid.cursor.input_needs_wrap = false;
    }

    fn do_clear_screen(&mut self, mode: ClearMode) {
        self.screen.last_char = None;
        self.screen.term.grid_mut().cursor.input_needs_wrap = false;
        let alt = self.screen.alternate_screen();
        let rows = self.screen.term.screen_lines();
        match mode {
            ClearMode::Below => {
                let point = self.screen.term.grid().cursor.point;
                clean_wide_boundary(self.screen.term.grid_mut(), point.line, point.column.0);
                self.screen.term.clear_screen(mode);
                self.screen
                    .mark_live_lines_dirty((point.line.0.max(0) as usize)..rows);
            }
            ClearMode::Above => {
                let point = self.screen.term.grid().cursor.point;
                clean_wide_boundary(self.screen.term.grid_mut(), point.line, point.column.0);
                self.screen.term.clear_screen(mode);
                // Work around alacritty_terminal #9096 (`cursor.line > 1` instead of `> 0`),
                // which skips erasing row 0 when CSI 1 J runs on row 1.
                if point.line == Line(1) {
                    self.screen.term.grid_mut().reset_region(..Line(1));
                }
                self.screen
                    .mark_live_lines_dirty(0..(point.line.0.max(0) as usize + 1).min(rows));
            }
            ClearMode::All => {
                let grid = self.screen.term.grid_mut();
                grid.reset_region(..);
                if grid.history_size() > 0 {
                    let cols = grid.columns();
                    if cols > 0 {
                        grid[Line(-1)][Column(cols - 1)]
                            .flags
                            .remove(Flags::WRAPLINE);
                    }
                }
                self.screen.term.selection = None;
                self.screen.invalidate_all_rows();
                self.callbacks.clear_display(alt);
            }
            ClearMode::Saved => {
                let had_offset = self.screen.term.grid().display_offset() != 0;
                self.screen.term.clear_screen(mode);
                if had_offset {
                    self.screen.invalidate_all_rows();
                }
            }
        }
    }

    fn dispatch_clear_screen(&mut self, params: &Params, intermediates: &[u8], c: char) {
        match param1(params, 0) {
            0 => self.do_clear_screen(ClearMode::Below),
            1 => self.do_clear_screen(ClearMode::Above),
            2 => self.do_clear_screen(ClearMode::All),
            3 => self.do_clear_screen(ClearMode::Saved),
            _ => {
                let collected: Vec<&[u16]> = params.iter().collect();
                self.callbacks.unhandled_csi(
                    &mut self.screen,
                    intermediates.first().copied(),
                    intermediates.get(1).copied(),
                    &collected,
                    c,
                );
            }
        }
    }

    fn dispatch_clear_line(&mut self, params: &Params, intermediates: &[u8], c: char) {
        let mode = match param1(params, 0) {
            0 => LineClearMode::Right,
            1 => LineClearMode::Left,
            2 => LineClearMode::All,
            _ => {
                let collected: Vec<&[u16]> = params.iter().collect();
                self.callbacks.unhandled_csi(
                    &mut self.screen,
                    intermediates.first().copied(),
                    intermediates.get(1).copied(),
                    &collected,
                    c,
                );
                return;
            }
        };
        self.screen.last_char = None;
        let cols = self.screen.term.columns();
        let grid = self.screen.term.grid_mut();
        grid.cursor.input_needs_wrap = false;
        let point = grid.cursor.point;
        match mode {
            LineClearMode::Right => clean_wide_boundary(grid, point.line, point.column.0),
            LineClearMode::Left => {
                clean_wide_boundary(grid, point.line, point.column.0.min(cols - 1));
            }
            LineClearMode::All => {}
        }
        self.screen.term.clear_line(mode);
        self.screen.mark_live_line_dirty(point.line);
    }

    fn do_reset_state(&mut self) {
        self.screen.reset_in_place();
        self.callbacks.clear_display(false);
        self.callbacks.clear_display(true);
    }

    fn do_soft_reset(&mut self) {
        // DECSTR (CSI ! p): reset input/mouse/cursor/SGR modes without clearing the screen,
        // scrollback history, or exiting the alternate screen buffer.
        self.screen.term.unset_mode(Mode::Named(NamedMode::Insert));
        for mode in [
            NamedPrivateMode::Origin,
            NamedPrivateMode::CursorKeys,
            NamedPrivateMode::BracketedPaste,
            NamedPrivateMode::ReportFocusInOut,
            NamedPrivateMode::ReportMouseClicks,
            NamedPrivateMode::ReportCellMouseMotion,
            NamedPrivateMode::ReportAllMouseMotion,
            NamedPrivateMode::Utf8Mouse,
            NamedPrivateMode::SgrMouse,
        ] {
            set_named_private(&mut self.screen, mode, false);
        }
        self.screen.term.unset_keypad_application_mode();
        for mode in [
            NamedPrivateMode::ShowCursor,
            NamedPrivateMode::LineWrap,
            NamedPrivateMode::AlternateScroll,
        ] {
            set_named_private(&mut self.screen, mode, true);
        }
        self.screen.mouse_press_mode = false;
        self.screen.report_color_scheme = false;
        self.screen.grapheme_cluster = false;
        self.screen.set_active_hyperlink(0);
        self.screen.set_alac_cursor_style(CursorStyle::Default);
        self.screen.last_char = None;
        let slot = usize::from(self.screen.alternate_screen());
        self.screen.keyboard[slot] = Default::default();
        self.screen.term.terminal_attribute(Attr::Reset);
        let (rows, _) = self.screen.size();
        self.screen.scroll_regions[slot] = (0, rows.get() - 1);
        self.screen.term.set_scrolling_region(1, None);
        let grid = self.screen.term.grid_mut();
        grid.cursor.input_needs_wrap = false;
        grid.saved_cursor = alacritty_terminal::grid::Cursor::default();
        self.screen.has_saved_cursor = false;
        self.screen
            .term
            .configure_charset(CharsetIndex::G0, StandardCharset::Ascii);
        self.screen.term.set_active_charset(CharsetIndex::G0);
        self.screen.active_charset = CharsetIndex::G0;
    }

    fn enter_alt_1049(&mut self) {
        self.screen.set_scrollback(0);
        self.screen.set_active_hyperlink(0);
        self.screen.last_char = None;
        self.screen.saved_primary_cursor = None;
        if !self.screen.alternate_screen() {
            self.screen.term.swap_alt();
        } else {
            self.screen.term.grid_mut().reset_region(..);
        }
        let (rows, _) = self.screen.size();
        self.screen.scroll_regions[1] = (0, rows.get() - 1);
        self.screen.term.set_scrolling_region(1, None);
        self.screen.last_scroll = None;
        self.screen.invalidate_all_rows();
        self.callbacks.clear_display(true);
    }

    fn restore_cursor_keeping_hyperlink(&mut self) {
        let active = self.screen.active_hyperlink;
        self.screen.term.restore_cursor_position();
        let (rows, cols) = self.screen.size();
        let autowrap = self.screen.autowrap();
        let grid = self.screen.term.grid_mut();
        grid.cursor.point.line = Line(grid.cursor.point.line.0.clamp(0, i32::from(rows.get()) - 1));
        grid.cursor.point.column =
            Column(grid.cursor.point.column.0.min(usize::from(cols.get()) - 1));
        if !autowrap {
            grid.cursor.input_needs_wrap = false;
        }
        self.screen.set_active_hyperlink(active);
    }

    fn exit_alt_1049(&mut self) {
        self.screen.set_active_hyperlink(0);
        self.screen.last_char = None;
        if self.screen.alternate_screen() {
            self.screen.term.swap_alt();
            self.restore_cursor_keeping_hyperlink();
            if let Some(mut saved) = self.screen.saved_primary_cursor.take() {
                let (rows, cols) = self.screen.size();
                saved.point.line = Line(saved.point.line.0.clamp(0, i32::from(rows.get()) - 1));
                saved.point.column = Column(saved.point.column.0.min(usize::from(cols.get()) - 1));
                self.screen.term.grid_mut().saved_cursor = saved;
            }
            self.screen.last_scroll = None;
            self.screen.invalidate_all_rows();
        }
    }

    fn enter_alt_1047(&mut self, clear_alt: bool) {
        self.screen.set_scrollback(0);
        self.screen.set_active_hyperlink(0);
        self.screen.last_char = None;
        if !self.screen.alternate_screen() {
            self.screen.saved_primary_cursor = Some(self.screen.term.grid().saved_cursor.clone());
            self.screen.term.swap_alt();
            if clear_alt {
                self.screen.term.grid_mut().reset_region(..);
                self.screen.term.grid_mut().cursor.point = Point::new(Line(0), Column(0));
                self.screen.term.grid_mut().cursor.input_needs_wrap = false;
            } else {
                let alt_cursor = self.screen.saved_alt_cursor.clone();
                let (rows, cols) = self.screen.size();
                let autowrap = self.screen.autowrap();
                let mut clamped = alt_cursor;
                clamped.point.line = Line(clamped.point.line.0.clamp(0, i32::from(rows.get()) - 1));
                clamped.point.column =
                    Column(clamped.point.column.0.min(usize::from(cols.get()) - 1));
                if !autowrap {
                    clamped.input_needs_wrap = false;
                }
                self.screen.term.grid_mut().cursor = clamped;
                if self.screen.has_wide_chars {
                    sanitize_grid_wide_chars(self.screen.term.grid_mut());
                }
            }
            self.screen.last_scroll = None;
            self.screen.invalidate_all_rows();
        }
    }

    fn exit_alt_1047(&mut self, clear_alt: bool) {
        self.screen.set_active_hyperlink(0);
        self.screen.last_char = None;
        if self.screen.alternate_screen() {
            self.screen.saved_alt_cursor = self.screen.term.grid().cursor.clone();
            if clear_alt {
                self.screen.term.grid_mut().reset_region(..);
                let (rows, _) = self.screen.size();
                self.screen.scroll_regions[1] = (0, rows.get() - 1);
                self.screen.saved_alt_cursor = alacritty_terminal::grid::Cursor::default();
                self.callbacks.clear_display(true);
            }
            self.screen.term.swap_alt();
            if !self.screen.autowrap() {
                self.screen.term.grid_mut().cursor.input_needs_wrap = false;
            }
            if let Some(mut saved) = self.screen.saved_primary_cursor.take() {
                let (rows, cols) = self.screen.size();
                saved.point.line = Line(saved.point.line.0.clamp(0, i32::from(rows.get()) - 1));
                saved.point.column = Column(saved.point.column.0.min(usize::from(cols.get()) - 1));
                self.screen.term.grid_mut().saved_cursor = saved;
            }
            self.screen.last_scroll = None;
            self.screen.invalidate_all_rows();
        }
    }

    fn try_extend_grapheme(&mut self, c: char) -> bool {
        let cols = self.screen.term.columns();
        let grid = self.screen.term.grid();
        let cursor = &grid.cursor;
        if cursor.point.column.0 == 0 && !cursor.input_needs_wrap {
            return false;
        }
        let line = cursor.point.line;
        let mut base_col = if cursor.input_needs_wrap {
            cursor.point.column.0
        } else {
            cursor.point.column.0 - 1
        };
        if grid[line][Column(base_col)]
            .flags
            .contains(Flags::WIDE_CHAR_SPACER)
        {
            if base_col == 0 {
                return false;
            }
            base_col -= 1;
        }
        let base_cell = &grid[line][Column(base_col)];
        let last_ch = base_cell
            .zerowidth()
            .and_then(|zw| zw.last().copied())
            .unwrap_or(base_cell.c);
        if is_fast_non_joining(c) {
            if !may_be_grapheme_prepend(last_ch) {
                return false;
            }
        } else if is_fast_standalone_emoji(c)
            && last_ch != '\u{200D}'
            && !may_be_grapheme_prepend(last_ch)
        {
            return false;
        }
        if !cell_has_visible_content(base_cell) {
            return false;
        }

        // Fast path for combining diacritical marks (U+0300..=U+036F), ZWJ (U+200D),
        // and GB11 ZWJ + Extended_Pictographic joins: avoids `encode_cell_utf8` and
        // `str::graphemes(true)` / `str::width` on the hottest DEC 2027 clusters.
        let fast_extend_no_widen = matches!(c, '\u{0300}'..='\u{036F}');
        let fast_zwj = c == '\u{200D}';
        let fast_zwj_emoji_join = last_ch == '\u{200D}'
            && is_fast_extended_pictographic(c)
            && is_fast_extended_pictographic(base_cell.c);
        if !fast_extend_no_widen
            && !fast_zwj
            && !fast_zwj_emoji_join
            && !cell_extends_grapheme(base_cell, c)
        {
            return false;
        }
        if !fast_extend_no_widen
            && !fast_zwj
            && cols < 2
            && cell_extended_grapheme_width(base_cell, c) > cols
        {
            // Never squeeze a 2-column grapheme cluster into a 1-column terminal:
            // drop zero-width widening selectors (e.g. VS16) and let printable chars
            // fall through to their own cell.
            return c.width().unwrap_or(1) == 0;
        }

        // Enforce the 22-byte per-cell grapheme cap without moving the cursor.
        let current_bytes = cell_utf8_len(base_cell);
        let was_wide = base_cell.flags.contains(Flags::WIDE_CHAR);
        let appended = current_bytes + c.len_utf8() <= CONTENT_BYTES;
        if appended {
            self.screen.term.grid_mut()[line][Column(base_col)].push_zerowidth(c);
        }
        self.screen.last_char = None;

        if !appended || fast_extend_no_widen || ((fast_zwj || fast_zwj_emoji_join) && was_wide) {
            if appended {
                self.screen.mark_live_line_dirty(line);
            }
            return true;
        }

        let new_width = cell_grapheme_width(&self.screen.term.grid()[line][Column(base_col)]);
        let is_wide = cols >= 2 && new_width > 1;
        if is_wide {
            self.screen.has_wide_chars = true;
        }

        if !was_wide && is_wide {
            if base_col + 1 >= cols {
                // Widening at the rightmost column: move the full grapheme onto the next row
                // and mark the vacated rightmost cell as LEADING_WIDE_CHAR_SPACER | WRAPLINE.
                let mut moved = self.screen.term.grid()[line][Column(base_col)].clone();
                let link = moved.hyperlink();
                {
                    let grid = self.screen.term.grid_mut();
                    let pad = &mut grid[line][Column(base_col)];
                    *pad = AlacCell {
                        c: ' ',
                        bg: moved.bg,
                        fg: moved.fg,
                        flags: Flags::LEADING_WIDE_CHAR_SPACER | Flags::WRAPLINE,
                        extra: None,
                    };
                }
                self.screen.mark_live_line_dirty(line);
                let alt = self.screen.alternate_screen();
                let cursor_line = line.0.max(0) as u16;
                let (top, bottom) = self.active_scroll_region();
                let scrolled = cursor_line == bottom;
                let evicted = if top == 0 && scrolled {
                    self.count_scroll_up_evictions(1)
                } else {
                    0
                };
                self.screen.term.linefeed();
                self.screen.clamp_display_offset();
                if scrolled {
                    self.screen.record_scroll_up(top, bottom, 1);
                }
                self.emit_evicted(evicted, alt);

                let new_line = self.screen.term.grid().cursor.point.line;
                let autowrap = self.screen.autowrap();
                {
                    let grid = self.screen.term.grid_mut();
                    clean_wide_boundary(grid, new_line, 0);
                    clean_wide_boundary(grid, new_line, 1);
                    moved.flags.insert(Flags::WIDE_CHAR);
                    grid[new_line][Column(0)] = moved;
                    let mut spacer = AlacCell {
                        c: ' ',
                        bg: grid[new_line][Column(0)].bg,
                        fg: grid[new_line][Column(0)].fg,
                        flags: Flags::WIDE_CHAR_SPACER,
                        extra: None,
                    };
                    spacer.set_hyperlink(link);
                    grid[new_line][Column(1)] = spacer;
                    if cols > 2 {
                        grid.cursor.point.column = Column(2);
                        grid.cursor.input_needs_wrap = false;
                    } else {
                        grid.cursor.point.column = Column(cols - 1);
                        grid.cursor.input_needs_wrap = autowrap;
                    }
                }
                self.screen.mark_live_line_dirty(new_line);
            } else {
                let autowrap = self.screen.autowrap();
                let grid = self.screen.term.grid_mut();
                clean_wide_boundary(grid, line, base_col + 1);
                let link = grid[line][Column(base_col)].hyperlink();
                let bg = grid[line][Column(base_col)].bg;
                let fg = grid[line][Column(base_col)].fg;
                grid[line][Column(base_col)].flags.insert(Flags::WIDE_CHAR);
                let mut spacer = AlacCell {
                    c: ' ',
                    bg,
                    fg,
                    flags: Flags::WIDE_CHAR_SPACER,
                    extra: None,
                };
                spacer.set_hyperlink(link);
                grid[line][Column(base_col + 1)] = spacer;
                if base_col + 2 < cols {
                    grid.cursor.point.column = Column(base_col + 2);
                    grid.cursor.input_needs_wrap = false;
                } else {
                    grid.cursor.point.column = Column(cols - 1);
                    grid.cursor.input_needs_wrap = autowrap;
                }
                self.screen.mark_live_line_dirty(line);
            }
        } else if was_wide && !is_wide {
            // Shrinking a wide grapheme (e.g. via U+FE0E) frees its continuation column and
            // pulls the cursor back by one cell.
            let grid = self.screen.term.grid_mut();
            let bg = grid.cursor.template.bg;
            grid[line][Column(base_col)].flags.remove(Flags::WIDE_CHAR);
            if base_col + 1 < cols {
                grid[line][Column(base_col + 1)] = bg.into();
            }
            grid.cursor.point.column = Column((base_col + 1).min(cols - 1));
            grid.cursor.input_needs_wrap = false;
            self.screen.mark_live_line_dirty(line);
        } else {
            self.screen.mark_live_line_dirty(line);
        }

        true
    }

    pub(crate) fn text(&mut self, c: char) {
        if self.screen.grapheme_cluster && self.try_extend_grapheme(c) {
            return;
        }

        let cols = self.screen.term.columns();
        let width_opt = c.width();
        if width_opt.is_none() && u32::from(c) < 256 {
            return;
        }
        let width = width_opt.unwrap_or(1).min(2);
        if width > cols {
            return;
        }

        if width == 0 {
            let grid = self.screen.term.grid();
            if grid.cursor.point.column.0 == 0 && !grid.cursor.input_needs_wrap {
                return;
            }
            let line = grid.cursor.point.line;
            let mut col = if grid.cursor.input_needs_wrap {
                grid.cursor.point.column.0
            } else {
                grid.cursor.point.column.0 - 1
            };
            if grid[line][Column(col)]
                .flags
                .contains(Flags::WIDE_CHAR_SPACER)
            {
                col = col.saturating_sub(1);
            }
            if cell_utf8_len(&grid[line][Column(col)]) + c.len_utf8() <= CONTENT_BYTES {
                self.screen.term.input(c);
                self.screen.mark_live_line_dirty(line);
            }
            self.screen.last_char = None;
            return;
        }

        if width == 2 {
            self.screen.has_wide_chars = true;
        }

        // Fast direct-write path for normal non-wrapping width-1 / width-2 characters
        // (avoids `#[inline(never)] Term::input`, redundant `c.width()`, and double
        // `write_at_cursor` overhead for CJK / UTF-8 / interactive ASCII).
        let mode = *self.screen.term.mode();
        let autowrap = mode.contains(TermMode::LINE_WRAP);
        let insert_mode = mode.contains(TermMode::INSERT);
        let (cur_line, cur_col, needs_wrap, fast_grid_ok) = {
            let grid = self.screen.term.grid();
            let cursor = &grid.cursor;
            let ok = !insert_mode
                && !cursor.input_needs_wrap
                && self.screen.active_hyperlink == 0
                && cursor.template.extra.is_none()
                && grid.display_offset() == 0
                && cursor.charsets[self.screen.active_charset] == StandardCharset::Ascii
                && cursor.point.column.0 + width <= cols;
            (
                cursor.point.line,
                cursor.point.column.0,
                cursor.input_needs_wrap,
                ok,
            )
        };

        if fast_grid_ok {
            let mut cleared_prev_leading_spacer = false;
            {
                let grid = self.screen.term.grid_mut();
                let fg = grid.cursor.template.fg;
                let bg = grid.cursor.template.bg;
                let flags = grid.cursor.template.flags;

                let left_flags = grid[cur_line][Column(cur_col)].flags;
                let right_flags = if width == 2 {
                    grid[cur_line][Column(cur_col + 1)].flags
                } else {
                    left_flags
                };
                if left_flags.intersects(Flags::WIDE_CHAR | Flags::WIDE_CHAR_SPACER) {
                    clean_wide_boundary(grid, cur_line, cur_col);
                }
                if width == 2 && right_flags.intersects(Flags::WIDE_CHAR | Flags::WIDE_CHAR_SPACER)
                {
                    clean_wide_boundary(grid, cur_line, cur_col + 1);
                }
                if cur_col <= 1
                    && (left_flags.intersects(Flags::WIDE_CHAR | Flags::WIDE_CHAR_SPACER)
                        || (width == 2
                            && cur_col == 0
                            && right_flags.intersects(Flags::WIDE_CHAR | Flags::WIDE_CHAR_SPACER)))
                    && cur_line > grid.topmost_line()
                {
                    let prev_cell = &mut grid[Line(cur_line.0 - 1)][Column(cols - 1)];
                    if prev_cell.flags.contains(Flags::LEADING_WIDE_CHAR_SPACER) {
                        prev_cell.flags.remove(Flags::LEADING_WIDE_CHAR_SPACER);
                        cleared_prev_leading_spacer = true;
                    }
                }

                if width == 1 {
                    let cell = &mut grid[cur_line][Column(cur_col)];
                    cell.c = c;
                    cell.fg = fg;
                    cell.bg = bg;
                    cell.flags = flags;
                    if cell.extra.is_some() {
                        cell.extra = None;
                    }
                } else {
                    let slice = &mut grid[cur_line][Column(cur_col)..Column(cur_col + 2)];
                    slice[0].c = c;
                    slice[0].fg = fg;
                    slice[0].bg = bg;
                    slice[0].flags = flags | Flags::WIDE_CHAR;
                    if slice[0].extra.is_some() {
                        slice[0].extra = None;
                    }
                    slice[1].c = ' ';
                    slice[1].fg = fg;
                    slice[1].bg = bg;
                    slice[1].flags = flags | Flags::WIDE_CHAR_SPACER;
                    if slice[1].extra.is_some() {
                        slice[1].extra = None;
                    }
                }

                if cur_col + width < cols {
                    grid.cursor.point.column = Column(cur_col + width);
                    grid.cursor.input_needs_wrap = false;
                } else {
                    grid.cursor.point.column = Column(cols - 1);
                    grid.cursor.input_needs_wrap = autowrap;
                }
            }
            if cleared_prev_leading_spacer && cur_line.0 > 0 {
                self.screen.mark_row_dirty((cur_line.0 - 1) as usize);
            }
            self.screen.mark_row_dirty(cur_line.0.max(0) as usize);
            self.screen.last_char = Some(c);
            return;
        }

        let alt = self.screen.alternate_screen();
        let (top, bottom) = self.active_scroll_region();

        let wide_wraps_from_last_col = width == 2 && !needs_wrap && cur_col + 1 >= cols && autowrap;
        let will_wrap = autowrap && (needs_wrap || wide_wraps_from_last_col);
        let will_scroll_region = will_wrap && (cur_line.0.max(0) as u16) == bottom;
        let evicted = if will_scroll_region && top == 0 {
            self.count_scroll_up_evictions(1)
        } else {
            0
        };

        let mut may_clear_prev_leading = false;
        // Clean wide-char partner cells (including hyperlinks) before overwriting.
        if !needs_wrap {
            let grid = self.screen.term.grid_mut();
            if cur_col <= 1
                && (grid[cur_line][Column(cur_col)]
                    .flags
                    .intersects(Flags::WIDE_CHAR | Flags::WIDE_CHAR_SPACER)
                    || (width == 2
                        && cur_col + 1 < cols
                        && grid[cur_line][Column(cur_col + 1)]
                            .flags
                            .intersects(Flags::WIDE_CHAR | Flags::WIDE_CHAR_SPACER)))
            {
                may_clear_prev_leading = true;
            }
            clean_wide_boundary(grid, cur_line, cur_col);
            if width == 2 && cur_col + 1 < cols {
                clean_wide_boundary(grid, cur_line, cur_col + 1);
            }
        } else if !autowrap {
            // When autowrap is disabled, Alacritty overwrites the rightmost cell.
            let grid = self.screen.term.grid_mut();
            if cur_col <= 1
                && grid[cur_line][Column(cur_col)]
                    .flags
                    .intersects(Flags::WIDE_CHAR | Flags::WIDE_CHAR_SPACER)
            {
                may_clear_prev_leading = true;
            }
            clean_wide_boundary(grid, cur_line, cur_col);
        }

        if will_wrap {
            self.screen.mark_live_line_dirty(cur_line);
        }

        self.screen.term.input(c);
        if insert_mode {
            let written_line = self.screen.term.grid().cursor.point.line;
            let grid = self.screen.term.grid_mut();
            sanitize_row_wide_chars(&mut grid[written_line]);
        }
        if !autowrap {
            self.screen.term.grid_mut().cursor.input_needs_wrap = false;
        }
        self.screen.clamp_display_offset();

        if will_scroll_region {
            self.screen.record_scroll_up(top, bottom, 1);
        }

        // Clear hyperlink on any LEADING_WIDE_CHAR_SPACER emitted during a wide wrap.
        if wide_wraps_from_last_col {
            let spacer_line = if will_scroll_region {
                Line(cur_line.0 - 1)
            } else {
                cur_line
            };
            let grid = self.screen.term.grid_mut();
            if spacer_line.0 >= -(grid.history_size() as i32) {
                grid[spacer_line][Column(cols - 1)].set_hyperlink(None);
            }
            if spacer_line.0 >= 0 {
                self.screen.mark_live_line_dirty(spacer_line);
            }
        }

        let written_line = self.screen.term.grid().cursor.point.line;
        if may_clear_prev_leading && written_line.0 > 0 {
            self.screen.mark_live_line_dirty(Line(written_line.0 - 1));
        }
        self.screen.mark_live_line_dirty(written_line);

        self.screen.last_char = Some(c);
        self.emit_evicted(evicted, alt);
    }

    fn apply_sgr(&mut self, params: &Params) {
        if params.is_empty() {
            self.screen.term.terminal_attribute(Attr::Reset);
            return;
        }
        let mut iter = params.iter();
        while let Some(param) = iter.next() {
            let attr = match param {
                [0] => Some(Attr::Reset),
                [1] => Some(Attr::Bold),
                [2] => Some(Attr::Dim),
                [3] => Some(Attr::Italic),
                [4, 0] => Some(Attr::CancelUnderline),
                [4, 2] => Some(Attr::DoubleUnderline),
                [4, 3] => Some(Attr::Undercurl),
                [4, 4] => Some(Attr::DottedUnderline),
                [4, 5] => Some(Attr::DashedUnderline),
                [4, ..] => Some(Attr::Underline),
                [5] => Some(Attr::BlinkSlow),
                [6] => Some(Attr::BlinkFast),
                [7] => Some(Attr::Reverse),
                [8] => Some(Attr::Hidden),
                [9] => Some(Attr::Strike),
                [21] => Some(Attr::CancelBold),
                [22] => Some(Attr::CancelBoldDim),
                [23] => Some(Attr::CancelItalic),
                [24] => Some(Attr::CancelUnderline),
                [25] => Some(Attr::CancelBlink),
                [27] => Some(Attr::CancelReverse),
                [28] => Some(Attr::CancelHidden),
                [29] => Some(Attr::CancelStrike),
                [30] => Some(Attr::Foreground(AlacColor::Named(NamedColor::Black))),
                [31] => Some(Attr::Foreground(AlacColor::Named(NamedColor::Red))),
                [32] => Some(Attr::Foreground(AlacColor::Named(NamedColor::Green))),
                [33] => Some(Attr::Foreground(AlacColor::Named(NamedColor::Yellow))),
                [34] => Some(Attr::Foreground(AlacColor::Named(NamedColor::Blue))),
                [35] => Some(Attr::Foreground(AlacColor::Named(NamedColor::Magenta))),
                [36] => Some(Attr::Foreground(AlacColor::Named(NamedColor::Cyan))),
                [37] => Some(Attr::Foreground(AlacColor::Named(NamedColor::White))),
                [38] => parse_sgr_color_iter(&mut iter).map(Attr::Foreground),
                [38, rest @ ..] => parse_colon_rgb(rest).map(Attr::Foreground),
                [39] => Some(Attr::Foreground(AlacColor::Named(NamedColor::Foreground))),
                [40] => Some(Attr::Background(AlacColor::Named(NamedColor::Black))),
                [41] => Some(Attr::Background(AlacColor::Named(NamedColor::Red))),
                [42] => Some(Attr::Background(AlacColor::Named(NamedColor::Green))),
                [43] => Some(Attr::Background(AlacColor::Named(NamedColor::Yellow))),
                [44] => Some(Attr::Background(AlacColor::Named(NamedColor::Blue))),
                [45] => Some(Attr::Background(AlacColor::Named(NamedColor::Magenta))),
                [46] => Some(Attr::Background(AlacColor::Named(NamedColor::Cyan))),
                [47] => Some(Attr::Background(AlacColor::Named(NamedColor::White))),
                [48] => parse_sgr_color_iter(&mut iter).map(Attr::Background),
                [48, rest @ ..] => parse_colon_rgb(rest).map(Attr::Background),
                [49] => Some(Attr::Background(AlacColor::Named(NamedColor::Background))),
                [58] => parse_sgr_color_iter(&mut iter).map(|c| Attr::UnderlineColor(Some(c))),
                [58, rest @ ..] => parse_colon_rgb(rest).map(|c| Attr::UnderlineColor(Some(c))),
                [59] => Some(Attr::UnderlineColor(None)),
                [90] => Some(Attr::Foreground(AlacColor::Named(NamedColor::BrightBlack))),
                [91] => Some(Attr::Foreground(AlacColor::Named(NamedColor::BrightRed))),
                [92] => Some(Attr::Foreground(AlacColor::Named(NamedColor::BrightGreen))),
                [93] => Some(Attr::Foreground(AlacColor::Named(NamedColor::BrightYellow))),
                [94] => Some(Attr::Foreground(AlacColor::Named(NamedColor::BrightBlue))),
                [95] => Some(Attr::Foreground(AlacColor::Named(
                    NamedColor::BrightMagenta,
                ))),
                [96] => Some(Attr::Foreground(AlacColor::Named(NamedColor::BrightCyan))),
                [97] => Some(Attr::Foreground(AlacColor::Named(NamedColor::BrightWhite))),
                [100] => Some(Attr::Background(AlacColor::Named(NamedColor::BrightBlack))),
                [101] => Some(Attr::Background(AlacColor::Named(NamedColor::BrightRed))),
                [102] => Some(Attr::Background(AlacColor::Named(NamedColor::BrightGreen))),
                [103] => Some(Attr::Background(AlacColor::Named(NamedColor::BrightYellow))),
                [104] => Some(Attr::Background(AlacColor::Named(NamedColor::BrightBlue))),
                [105] => Some(Attr::Background(AlacColor::Named(
                    NamedColor::BrightMagenta,
                ))),
                [106] => Some(Attr::Background(AlacColor::Named(NamedColor::BrightCyan))),
                [107] => Some(Attr::Background(AlacColor::Named(NamedColor::BrightWhite))),
                _ => None,
            };
            if let Some(attr) = attr {
                self.screen.term.terminal_attribute(attr);
            }
        }
    }

    fn reset_tabstops_every_8(&mut self) {
        let cols = self.screen.term.columns();
        let saved_col = self.screen.term.grid().cursor.point.column;
        let saved_wrap = self.screen.term.grid().cursor.input_needs_wrap;
        self.screen.term.clear_tabs(TabulationClearMode::All);
        for col in (0..cols).step_by(8) {
            self.screen.term.grid_mut().cursor.point.column = Column(col);
            self.screen.term.set_horizontal_tabstop();
        }
        let grid = self.screen.term.grid_mut();
        grid.cursor.point.column = saved_col;
        grid.cursor.input_needs_wrap = saved_wrap;
    }

    fn dispatch_decset(&mut self, params: &Params, enable: bool, intermediates: &[u8], op: char) {
        let mut had_unknown = false;
        for param in params {
            let &[code] = param else {
                had_unknown = true;
                continue;
            };
            match code {
                1 => set_named_private(&mut self.screen, NamedPrivateMode::CursorKeys, enable),
                3 => {
                    set_named_private(&mut self.screen, NamedPrivateMode::ColumnMode, enable);
                    // DECCOLM clears the entire screen and resets scroll margins.
                    let (rows, _) = self.screen.size();
                    let slot = usize::from(self.screen.alternate_screen());
                    self.screen.scroll_regions[slot] = (0, rows.get() - 1);
                    self.screen.invalidate_all_rows();
                }
                6 => set_named_private(&mut self.screen, NamedPrivateMode::Origin, enable),
                7 => {
                    set_named_private(&mut self.screen, NamedPrivateMode::LineWrap, enable);
                    if !enable {
                        self.screen.term.grid_mut().cursor.input_needs_wrap = false;
                    }
                }
                9 => {
                    if enable {
                        self.screen.term.unset_private_mode(PrivateMode::Named(
                            NamedPrivateMode::ReportMouseClicks,
                        ));
                        self.screen.term.unset_private_mode(PrivateMode::Named(
                            NamedPrivateMode::ReportCellMouseMotion,
                        ));
                        self.screen.term.unset_private_mode(PrivateMode::Named(
                            NamedPrivateMode::ReportAllMouseMotion,
                        ));
                        self.screen.mouse_press_mode = true;
                    } else {
                        self.screen.mouse_press_mode = false;
                    }
                }
                12 => {
                    set_named_private(&mut self.screen, NamedPrivateMode::BlinkingCursor, enable);
                }
                25 => set_named_private(&mut self.screen, NamedPrivateMode::ShowCursor, enable),
                47 => {
                    if enable {
                        self.enter_alt_1047(false);
                    } else {
                        self.exit_alt_1047(false);
                    }
                }
                66 => {
                    if enable {
                        self.screen.term.set_keypad_application_mode();
                    } else {
                        self.screen.term.unset_keypad_application_mode();
                    }
                }
                1000 => {
                    if enable {
                        self.screen.mouse_press_mode = false;
                    }
                    set_named_private(
                        &mut self.screen,
                        NamedPrivateMode::ReportMouseClicks,
                        enable,
                    );
                }
                1002 => {
                    if enable {
                        self.screen.mouse_press_mode = false;
                    }
                    set_named_private(
                        &mut self.screen,
                        NamedPrivateMode::ReportCellMouseMotion,
                        enable,
                    );
                }
                1003 => {
                    if enable {
                        self.screen.mouse_press_mode = false;
                    }
                    set_named_private(
                        &mut self.screen,
                        NamedPrivateMode::ReportAllMouseMotion,
                        enable,
                    );
                }
                1004 => {
                    set_named_private(&mut self.screen, NamedPrivateMode::ReportFocusInOut, enable);
                }
                1005 => set_named_private(&mut self.screen, NamedPrivateMode::Utf8Mouse, enable),
                1006 => set_named_private(&mut self.screen, NamedPrivateMode::SgrMouse, enable),
                1007 => {
                    set_named_private(&mut self.screen, NamedPrivateMode::AlternateScroll, enable);
                }
                1042 => {
                    set_named_private(&mut self.screen, NamedPrivateMode::UrgencyHints, enable);
                }
                1047 => {
                    if enable {
                        self.enter_alt_1047(true);
                    } else {
                        self.exit_alt_1047(true);
                    }
                }
                1048 => {
                    self.screen.last_char = None;
                    if enable {
                        self.screen.has_saved_cursor = true;
                        self.screen.term.save_cursor_position();
                    } else {
                        self.restore_cursor_keeping_hyperlink();
                    }
                }
                1049 => {
                    if enable {
                        self.enter_alt_1049();
                    } else {
                        self.exit_alt_1049();
                    }
                }
                2004 => {
                    set_named_private(&mut self.screen, NamedPrivateMode::BracketedPaste, enable);
                }
                2027 => self.screen.grapheme_cluster = enable,
                2031 => self.screen.report_color_scheme = enable,
                _ => {
                    had_unknown = true;
                }
            }
        }
        if had_unknown {
            let collected: Vec<&[u16]> = params.iter().collect();
            self.callbacks.unhandled_csi(
                &mut self.screen,
                intermediates.first().copied(),
                intermediates.get(1).copied(),
                &collected,
                op,
            );
        }
    }
}

impl<CB: Callbacks> Perform for WrappedScreen<CB> {
    fn print(&mut self, c: char) {
        if c == '\u{fffd}' || ('\u{80}'..'\u{a0}').contains(&c) {
            self.callbacks.unhandled_char(&mut self.screen, c);
        } else {
            self.text(c);
        }
    }

    fn execute(&mut self, byte: u8) {
        match byte {
            0x07 => self.callbacks.audible_bell(&mut self.screen),
            0x08 => {
                self.screen.last_char = None;
                self.screen.term.backspace();
            }
            0x09 => {
                self.screen.last_char = None;
                let line = self.screen.term.grid().cursor.point.line;
                let grid = self.screen.term.grid_mut();
                if grid.cursor.input_needs_wrap {
                    // Per VT100/xterm/Ghostty/Kitty, HT at the right margin never wraps or
                    // scrolls; alacritty_terminal's `put_tab` otherwise triggers `wrapline()`.
                    grid.cursor.input_needs_wrap = false;
                } else {
                    self.screen.term.put_tab(1);
                    self.screen.mark_live_line_dirty(line);
                }
            }
            0x0a..=0x0c => {
                if self
                    .screen
                    .term
                    .mode()
                    .contains(TermMode::LINE_FEED_NEW_LINE)
                {
                    self.do_linefeed();
                    self.screen.term.carriage_return();
                } else {
                    self.do_linefeed();
                }
            }
            0x0d => {
                self.screen.last_char = None;
                self.screen.term.carriage_return();
            }
            0x0e => {
                self.screen.term.set_active_charset(CharsetIndex::G1);
                self.screen.active_charset = CharsetIndex::G1;
            }
            0x0f => {
                self.screen.term.set_active_charset(CharsetIndex::G0);
                self.screen.active_charset = CharsetIndex::G0;
            }
            _ => self.callbacks.unhandled_control(&mut self.screen, byte),
        }
    }

    fn esc_dispatch(&mut self, intermediates: &[u8], _ignore: bool, byte: u8) {
        match (intermediates, byte) {
            ([b'('], b'B') => self
                .screen
                .term
                .configure_charset(CharsetIndex::G0, StandardCharset::Ascii),
            ([b')'], b'B') => self
                .screen
                .term
                .configure_charset(CharsetIndex::G1, StandardCharset::Ascii),
            ([b'*'], b'B') => self
                .screen
                .term
                .configure_charset(CharsetIndex::G2, StandardCharset::Ascii),
            ([b'+'], b'B') => self
                .screen
                .term
                .configure_charset(CharsetIndex::G3, StandardCharset::Ascii),
            ([b'('], b'0') => self.screen.term.configure_charset(
                CharsetIndex::G0,
                StandardCharset::SpecialCharacterAndLineDrawing,
            ),
            ([b')'], b'0') => self.screen.term.configure_charset(
                CharsetIndex::G1,
                StandardCharset::SpecialCharacterAndLineDrawing,
            ),
            ([b'*'], b'0') => self.screen.term.configure_charset(
                CharsetIndex::G2,
                StandardCharset::SpecialCharacterAndLineDrawing,
            ),
            ([b'+'], b'0') => self.screen.term.configure_charset(
                CharsetIndex::G3,
                StandardCharset::SpecialCharacterAndLineDrawing,
            ),
            ([b'#'], b'8') => {
                self.screen.last_char = None;
                self.screen.term.decaln();
                self.screen.invalidate_all_rows();
            }
            ([], b'7') => {
                self.screen.last_char = None;
                self.screen.has_saved_cursor = true;
                self.screen.term.save_cursor_position();
            }
            ([], b'8') => {
                self.screen.last_char = None;
                self.restore_cursor_keeping_hyperlink();
            }
            ([], b'=') => self.screen.term.set_keypad_application_mode(),
            ([], b'>') => self.screen.term.unset_keypad_application_mode(),
            ([], b'D') => self.do_linefeed(),
            ([], b'E') => {
                self.do_linefeed();
                self.screen.term.carriage_return();
            }
            ([], b'H') => self.screen.term.set_horizontal_tabstop(),
            ([], b'M') => {
                self.screen.last_char = None;
                self.screen.term.grid_mut().cursor.input_needs_wrap = false;
                let cursor_line = self.screen.term.grid().cursor.point.line.0.max(0) as u16;
                let (top, bottom) = self.active_scroll_region();
                self.screen.term.reverse_index();
                if cursor_line == top {
                    self.screen.record_scroll_down(top, bottom, 1);
                }
            }
            ([], b'c') => self.do_reset_state(),
            ([], b'g') => self.callbacks.visual_bell(&mut self.screen),
            ([], b'\\') => {}
            _ => self.callbacks.unhandled_escape(
                &mut self.screen,
                intermediates.first().copied(),
                intermediates.get(1).copied(),
                byte,
            ),
        }
    }

    fn csi_dispatch(&mut self, params: &Params, intermediates: &[u8], ignore: bool, c: char) {
        if ignore {
            return;
        }
        if let [prefix @ (b'>' | b'<' | b'=')] = intermediates {
            let slot = usize::from(self.screen.alternate_screen());
            if self.screen.keyboard[slot].set(*prefix, params, c) {
                return;
            }
        }

        let unhandled = |this: &mut Self| {
            let collected: Vec<&[u16]> = params.iter().collect();
            this.callbacks.unhandled_csi(
                &mut this.screen,
                intermediates.first().copied(),
                intermediates.get(1).copied(),
                &collected,
                c,
            );
        };

        match intermediates {
            [] => match c {
                '@' => {
                    self.screen.last_char = None;
                    let count = usize::from(param1(params, 1));
                    let cols = self.screen.term.columns();
                    let grid = self.screen.term.grid_mut();
                    grid.cursor.input_needs_wrap = false;
                    let point = grid.cursor.point;
                    if point.column.0 < cols
                        && grid[point.line][point.column]
                            .flags
                            .contains(Flags::WIDE_CHAR_SPACER)
                    {
                        clean_wide_boundary(grid, point.line, point.column.0);
                    }
                    self.screen.term.insert_blank(count);
                    let grid = self.screen.term.grid_mut();
                    if cols > 0
                        && grid[point.line][Column(cols - 1)]
                            .flags
                            .contains(Flags::WIDE_CHAR)
                    {
                        let bg = grid.cursor.template.bg;
                        grid[point.line][Column(cols - 1)] = bg.into();
                    }
                    sanitize_row_wide_chars(&mut grid[point.line]);
                    self.screen.mark_live_line_dirty(point.line);
                }
                'A' | 'k' => self.move_cursor_up(param1(params, 1), false),
                'B' | 'e' => self.move_cursor_down(param1(params, 1), false),
                'C' | 'a' => {
                    self.screen.last_char = None;
                    self.screen
                        .term
                        .move_forward(usize::from(param1(params, 1)));
                }
                'D' | 'j' => {
                    self.screen.last_char = None;
                    self.screen
                        .term
                        .move_backward(usize::from(param1(params, 1)));
                }
                'E' => self.move_cursor_down(param1(params, 1), true),
                'F' => self.move_cursor_up(param1(params, 1), true),
                'G' | '`' => {
                    let col = usize::from(param1(params, 1)) - 1;
                    self.move_cursor_col(col);
                }
                'H' | 'f' => {
                    self.screen.last_char = None;
                    let (row, col) = param2(params, 1, 1);
                    self.screen
                        .term
                        .goto(i32::from(row) - 1, usize::from(col) - 1);
                }
                'I' => {
                    self.screen.last_char = None;
                    self.screen.term.grid_mut().cursor.input_needs_wrap = false;
                    self.screen.term.move_forward_tabs(param1(params, 1));
                }
                'J' => self.dispatch_clear_screen(params, intermediates, c),
                'K' => self.dispatch_clear_line(params, intermediates, c),
                'L' => {
                    self.screen.last_char = None;
                    self.screen.term.grid_mut().cursor.input_needs_wrap = false;
                    let cursor_line = self.screen.term.grid().cursor.point.line.0.max(0) as u16;
                    let (top, bottom) = self.active_scroll_region();
                    let in_region = cursor_line >= top && cursor_line <= bottom;
                    let count = usize::from(param1(params, 1));
                    self.screen.term.insert_blank_lines(count);
                    if in_region {
                        // Per VT102/xterm/Ghostty/Kitty, IL moves the cursor to the left margin.
                        self.screen.term.grid_mut().cursor.point.column = Column(0);
                        if count > 0 {
                            self.screen.record_scroll_down(cursor_line, bottom, count);
                        }
                    }
                }
                'M' => self.do_delete_lines(usize::from(param1(params, 1))),
                'P' => {
                    self.screen.last_char = None;
                    let cols = self.screen.term.columns();
                    let grid = self.screen.term.grid_mut();
                    grid.cursor.input_needs_wrap = false;
                    let point = grid.cursor.point;
                    // Clamp count to remaining columns on the row: alacritty_terminal's
                    // `delete_chars` clamps only to `cols`, which would otherwise erase
                    // cells to the left of the cursor when `col + count > cols`.
                    let count =
                        usize::from(param1(params, 1)).min(cols.saturating_sub(point.column.0));
                    if count > 0 {
                        clean_wide_boundary(grid, point.line, point.column.0);
                        let end = point.column.0 + count;
                        if end < cols {
                            clean_wide_boundary(grid, point.line, end - 1);
                        }
                        self.screen.term.delete_chars(count);
                        let grid = self.screen.term.grid_mut();
                        sanitize_row_wide_chars(&mut grid[point.line]);
                        self.screen.mark_live_line_dirty(point.line);
                    }
                }
                'S' => self.do_scroll_up(usize::from(param1(params, 1))),
                'T' => {
                    self.screen.last_char = None;
                    self.screen.term.grid_mut().cursor.input_needs_wrap = false;
                    let count = usize::from(param1(params, 1));
                    let (top, bottom) = self.active_scroll_region();
                    self.screen.term.scroll_down(count);
                    self.screen.record_scroll_down(top, bottom, count);
                }
                'X' => {
                    self.screen.last_char = None;
                    let count = usize::from(param1(params, 1));
                    let cols = self.screen.term.columns();
                    let grid = self.screen.term.grid_mut();
                    grid.cursor.input_needs_wrap = false;
                    let point = grid.cursor.point;
                    clean_wide_boundary(grid, point.line, point.column.0);
                    let end = (point.column.0 + count).min(cols);
                    if end > point.column.0 {
                        clean_wide_boundary(grid, point.line, end - 1);
                    }
                    self.screen.term.erase_chars(count);
                    self.screen.mark_live_line_dirty(point.line);
                }
                'Z' => {
                    self.screen.last_char = None;
                    self.screen.term.grid_mut().cursor.input_needs_wrap = false;
                    self.screen.term.move_backward_tabs(param1(params, 1));
                }
                'b' => {
                    if let Some(ch) = self.screen.last_char {
                        let count = param1(params, 1);
                        for _ in 0..count {
                            self.text(ch);
                        }
                    }
                }
                'd' => {
                    self.screen.last_char = None;
                    let line = i32::from(param1(params, 1)) - 1;
                    self.screen.term.goto_line(line);
                }
                'g' => match param1(params, 0) {
                    0 => self.screen.term.clear_tabs(TabulationClearMode::Current),
                    3 => self.screen.term.clear_tabs(TabulationClearMode::All),
                    _ => unhandled(self),
                },
                'h' => {
                    let mut unknown = false;
                    for param in params {
                        match param {
                            [4] => self.screen.term.set_mode(Mode::Named(NamedMode::Insert)),
                            [20] => self
                                .screen
                                .term
                                .set_mode(Mode::Named(NamedMode::LineFeedNewLine)),
                            _ => unknown = true,
                        }
                    }
                    if unknown {
                        unhandled(self);
                    }
                }
                'l' => {
                    let mut unknown = false;
                    for param in params {
                        match param {
                            [4] => self.screen.term.unset_mode(Mode::Named(NamedMode::Insert)),
                            [20] => self
                                .screen
                                .term
                                .unset_mode(Mode::Named(NamedMode::LineFeedNewLine)),
                            _ => unknown = true,
                        }
                    }
                    if unknown {
                        unhandled(self);
                    }
                }
                'm' => self.apply_sgr(params),
                'r' => {
                    self.screen.last_char = None;
                    let rows = self.screen.size().0.get();
                    let (top, bottom) = param2(params, 1, rows);
                    let bottom_clamped = bottom.min(rows);
                    if top < bottom_clamped {
                        let slot = usize::from(self.screen.alternate_screen());
                        self.screen.scroll_regions[slot] = (top - 1, bottom_clamped - 1);
                        self.screen.term.set_scrolling_region(
                            usize::from(top),
                            Some(usize::from(bottom_clamped)),
                        );
                    }
                }
                's' if has_no_params(params) => {
                    self.screen.last_char = None;
                    self.screen.has_saved_cursor = true;
                    self.screen.term.save_cursor_position();
                }
                'u' if has_no_params(params) => {
                    self.screen.last_char = None;
                    self.restore_cursor_keeping_hyperlink();
                }
                't' => {
                    let mut iter = params.iter();
                    let op = iter.next().and_then(|x| x.first().copied());
                    if op == Some(8) {
                        let (screen_rows, screen_cols) = self.screen.size();
                        let rows = iter
                            .next()
                            .and_then(|p| p.first().copied())
                            .filter(|&v| v != 0)
                            .unwrap_or_else(|| screen_rows.get());
                        let cols = iter
                            .next()
                            .and_then(|p| p.first().copied())
                            .filter(|&v| v != 0)
                            .unwrap_or_else(|| screen_cols.get());
                        self.callbacks.resize(&mut self.screen, (rows, cols));
                    } else {
                        unhandled(self);
                    }
                }
                _ => unhandled(self),
            },
            [b' '] => match c {
                'q' => {
                    let style = match param1(params, 0) {
                        0 => CursorStyle::Default,
                        1 => CursorStyle::BlinkBlock,
                        2 => CursorStyle::SteadyBlock,
                        3 => CursorStyle::BlinkUnderline,
                        4 => CursorStyle::SteadyUnderline,
                        5 => CursorStyle::BlinkVerticalBar,
                        6 => CursorStyle::SteadyVerticalBar,
                        _ => {
                            unhandled(self);
                            return;
                        }
                    };
                    self.screen.set_alac_cursor_style(style);
                }
                _ => unhandled(self),
            },
            [b'!'] => match c {
                'p' => self.do_soft_reset(),
                _ => unhandled(self),
            },
            [b'?'] => match c {
                'J' => self.dispatch_clear_screen(params, intermediates, c),
                'K' => self.dispatch_clear_line(params, intermediates, c),
                'W' => {
                    let mut iter = params.iter();
                    if matches!((iter.next(), iter.next()), (Some(&[5]), None)) {
                        self.reset_tabstops_every_8();
                    } else {
                        unhandled(self);
                    }
                }
                'h' => self.dispatch_decset(params, true, intermediates, c),
                'l' => self.dispatch_decset(params, false, intermediates, c),
                _ => unhandled(self),
            },
            _ => unhandled(self),
        }
    }

    fn osc_dispatch(&mut self, params: &[&[u8]], _bel_terminated: bool) {
        match params {
            [b"0", rest @ ..] if !rest.is_empty() => {
                if rest.len() == 1 {
                    self.callbacks
                        .set_window_icon_name(&mut self.screen, rest[0]);
                    self.callbacks.set_window_title(&mut self.screen, rest[0]);
                } else {
                    let joined = rest.join(&b';');
                    self.callbacks
                        .set_window_icon_name(&mut self.screen, &joined);
                    self.callbacks.set_window_title(&mut self.screen, &joined);
                }
            }
            [b"1", rest @ ..] if !rest.is_empty() => {
                if rest.len() == 1 {
                    self.callbacks
                        .set_window_icon_name(&mut self.screen, rest[0]);
                } else {
                    let joined = rest.join(&b';');
                    self.callbacks
                        .set_window_icon_name(&mut self.screen, &joined);
                }
            }
            [b"2", rest @ ..] if !rest.is_empty() => {
                if rest.len() == 1 {
                    self.callbacks.set_window_title(&mut self.screen, rest[0]);
                } else {
                    let joined = rest.join(&b';');
                    self.callbacks.set_window_title(&mut self.screen, &joined);
                }
            }
            [b"52", ty, data] => match (ty.iter().all(|c| CLIPBOARD_SELECTOR.contains(c)), *data) {
                (true, b"?") => self.callbacks.paste_from_clipboard(&mut self.screen, ty),
                (true, data) if !data.is_empty() && data.iter().all(|c| BASE64.contains(c)) => {
                    self.callbacks.copy_to_clipboard(&mut self.screen, ty, data);
                }
                _ => self.callbacks.unhandled_osc(&mut self.screen, params),
            },
            _ => self.callbacks.unhandled_osc(&mut self.screen, params),
        }
    }
}

fn set_named_private(screen: &mut Screen, mode: NamedPrivateMode, enable: bool) {
    if enable {
        screen.term.set_private_mode(PrivateMode::Named(mode));
    } else {
        screen.term.unset_private_mode(PrivateMode::Named(mode));
    }
}

fn clean_wide_boundary(grid: &mut Grid<AlacCell>, line: Line, col: usize) {
    let cols = grid.columns();
    if col >= cols {
        return;
    }
    let flags = grid[line][Column(col)].flags;
    if flags.contains(Flags::WIDE_CHAR_SPACER) {
        if col > 0 {
            let prev = &mut grid[line][Column(col - 1)];
            prev.clear_wide();
            prev.set_hyperlink(None);
        }
        let cur = &mut grid[line][Column(col)];
        cur.flags.remove(Flags::WIDE_CHAR_SPACER);
        cur.c = ' ';
        cur.set_hyperlink(None);
    } else if flags.contains(Flags::WIDE_CHAR) && col + 1 < cols {
        let next = &mut grid[line][Column(col + 1)];
        next.flags.remove(Flags::WIDE_CHAR_SPACER);
        next.c = ' ';
        next.set_hyperlink(None);
    }
}

fn cell_has_visible_content(cell: &AlacCell) -> bool {
    !cell
        .flags
        .intersects(Flags::WIDE_CHAR_SPACER | Flags::LEADING_WIDE_CHAR_SPACER)
        && ((cell.c != ' ' && cell.c != '\t')
            || cell.zerowidth().is_some_and(|z| !z.is_empty())
            || cell.flags.contains(Flags::WIDE_CHAR))
}

fn cell_utf8_len(cell: &AlacCell) -> usize {
    let mut len = cell.c.len_utf8();
    if let Some(extra) = cell.zerowidth() {
        for &ch in extra {
            len += ch.len_utf8();
        }
    }
    len
}

fn encode_cell_utf8<'a>(
    cell: &AlacCell,
    extra: Option<char>,
    buf: &'a mut [u8],
) -> Option<&'a str> {
    let mut len = 0usize;
    let n = cell.c.len_utf8();
    if n > CONTENT_BYTES || n > buf.len() {
        return None;
    }
    cell.c.encode_utf8(&mut buf[..]);
    len += n;
    if let Some(zw) = cell.zerowidth() {
        for &ch in zw {
            let k = ch.len_utf8();
            if len + k > CONTENT_BYTES || len + k > buf.len() {
                break;
            }
            ch.encode_utf8(&mut buf[len..]);
            len += k;
        }
    }
    if let Some(ch) = extra {
        let k = ch.len_utf8();
        if len + k > buf.len() {
            return None;
        }
        ch.encode_utf8(&mut buf[len..]);
        len += k;
    }
    std::str::from_utf8(&buf[..len]).ok()
}

fn cell_grapheme_width(cell: &AlacCell) -> usize {
    let mut buf = [0u8; CONTENT_BYTES + 4];
    encode_cell_utf8(cell, None, &mut buf)
        .map(str::width)
        .unwrap_or(1)
}

fn cell_extended_grapheme_width(cell: &AlacCell, c: char) -> usize {
    let mut buf = [0u8; CONTENT_BYTES + 8];
    encode_cell_utf8(cell, Some(c), &mut buf)
        .map(str::width)
        .unwrap_or(1)
}

fn cell_extends_grapheme(cell: &AlacCell, c: char) -> bool {
    let mut buf = [0u8; CONTENT_BYTES + 8];
    let Some(candidate) = encode_cell_utf8(cell, Some(c), &mut buf) else {
        return false;
    };
    let mut graphemes = candidate.graphemes(true);
    graphemes.next().is_some() && graphemes.next().is_none()
}

/// Fast non-joining check for Unicode UAX #29 (`unicode-segmentation 1.14.0`):
/// every scalar matched here is strictly `Grapheme_Cluster_Break = Other`, not
/// `Extended_Pictographic`, and not `InCB = Consonant/Linker`, so it can never
/// join onto a previous cell unless that cell ended with a `Prepend` character.
#[inline]
fn is_fast_non_joining(c: char) -> bool {
    matches!(
        c,
        '\u{0020}'..='\u{007E}'
            | '\u{2500}'..='\u{259F}'
            | '\u{3000}'..='\u{3029}'
            | '\u{3041}'..='\u{3096}'
            | '\u{30A1}'..='\u{30FA}'
            | '\u{3400}'..='\u{4DBF}'
            | '\u{4E00}'..='\u{9FFF}'
            | '\u{F900}'..='\u{FAFF}'
            | '\u{FF01}'..='\u{FF60}'
    )
}

/// Conservative superset of Unicode `Grapheme_Cluster_Break = Prepend` scalars.
#[inline]
fn may_be_grapheme_prepend(c: char) -> bool {
    matches!(c, '\u{0600}'..='\u{0D4E}' | '\u{110BD}'..='\u{11F02}')
}

/// Non-extending emoji blocks (strictly `Extended_Pictographic` or `Other` in
/// `unicode-segmentation 1.14.0`, excluding skin-tone modifiers `U+1F3FB..=U+1F3FF`).
/// Used ONLY for fast non-joining rejection when the previous scalar is neither ZWJ
/// (`U+200D`) nor `Prepend`.
#[inline]
fn is_fast_standalone_emoji(c: char) -> bool {
    matches!(
        c,
        '\u{1F300}'..='\u{1F3FA}' | '\u{1F400}'..='\u{1F9FF}' | '\u{1FA70}'..='\u{1FAFF}'
    )
}

/// Strictly `Extended_Pictographic`-only ranges (exhaustively verified against
/// `unicode-segmentation` GB11 in `fast_table_tests`) safe for fast ZWJ joins.
#[inline]
fn is_fast_extended_pictographic(c: char) -> bool {
    matches!(
        c,
        '\u{1F400}'..='\u{1F4FD}'
            | '\u{1F5FA}'..='\u{1F64F}'
            | '\u{1F680}'..='\u{1F6C5}'
            | '\u{1F90C}'..='\u{1F93A}'
            | '\u{1F947}'..='\u{1F9FF}'
            | '\u{1FA70}'..='\u{1FAFF}'
    )
}

/// Subset of `is_fast_non_joining` guaranteed to have East Asian display width `2`
/// in `unicode-width 0.2.x` (CJK Unified Ideographs, Ext A, Hiragana, Katakana,
/// CJK Compatibility Ideographs, and Fullwidth ASCII/punctuation).
#[inline]
fn is_fast_wide_cjk(c: char) -> bool {
    matches!(
        c,
        '\u{3041}'..='\u{3096}'
            | '\u{30A1}'..='\u{30FA}'
            | '\u{3400}'..='\u{4DBF}'
            | '\u{4E00}'..='\u{9FFF}'
            | '\u{F900}'..='\u{FAFF}'
            | '\u{FF01}'..='\u{FF60}'
    )
}

fn has_no_params(params: &Params) -> bool {
    let mut iter = params.iter();
    matches!((iter.next(), iter.next()), (None, _) | (Some(&[0]), None))
}

fn param1(params: &Params, default: u16) -> u16 {
    let first = params.iter().next().map_or(0, |x| *x.first().unwrap_or(&0));
    if first == 0 { default } else { first }
}

fn param2(params: &Params, default1: u16, default2: u16) -> (u16, u16) {
    let mut iter = params.iter();
    let first = iter.next().map_or(0, |x| *x.first().unwrap_or(&0));
    let first = if first == 0 { default1 } else { first };
    let second = iter.next().map_or(0, |x| *x.first().unwrap_or(&0));
    let second = if second == 0 { default2 } else { second };
    (first, second)
}

fn parse_sgr_color_iter(params: &mut ParamsIter<'_>) -> Option<AlacColor> {
    let mut iter = params.map(|p| p[0]);
    parse_sgr_color(&mut iter)
}

fn parse_colon_rgb(params: &[u16]) -> Option<AlacColor> {
    let rgb_start = if params.len() > 4 { 2 } else { 1 };
    let rgb_iter = params.get(rgb_start..)?.iter().copied();
    let mut iter = std::iter::once(*params.first()?).chain(rgb_iter);
    parse_sgr_color(&mut iter)
}

fn parse_sgr_color(params: &mut dyn Iterator<Item = u16>) -> Option<AlacColor> {
    match params.next() {
        Some(2) => Some(AlacColor::Spec(Rgb {
            r: u8::try_from(params.next()?).ok()?,
            g: u8::try_from(params.next()?).ok()?,
            b: u8::try_from(params.next()?).ok()?,
        })),
        Some(5) => Some(AlacColor::Indexed(u8::try_from(params.next()?).ok()?)),
        _ => None,
    }
}

#[cfg(test)]
mod fast_table_tests {
    use super::*;

    #[test]
    fn fast_wide_cjk_matches_unicode_width_exhaustively() {
        for code in 0u32..=0x10_FFFF {
            let Some(c) = char::from_u32(code) else {
                continue;
            };
            if is_fast_wide_cjk(c) {
                assert_eq!(
                    c.width(),
                    Some(2),
                    "U+{code:04X} ({c:?}) in is_fast_wide_cjk must have width 2"
                );
                assert!(
                    is_fast_non_joining(c),
                    "U+{code:04X} in is_fast_wide_cjk must also be is_fast_non_joining"
                );
            }
        }
    }

    #[test]
    fn fast_non_joining_and_emoji_tables_match_unicode_segmentation() {
        let non_prepend_bases = [
            "a",
            "中",
            "e\u{0301}",
            "🚀",
            "👨\u{200D}",
            "🇺🇸",
            "\u{1100}",
            "\u{AC00}",
            "क\u{094D}",
        ];
        let mut buf = String::with_capacity(32);

        // Exhaustively verify every scalar in `is_fast_non_joining`.
        for code in 0u32..=0xFFFF {
            let Some(c) = char::from_u32(code) else {
                continue;
            };
            if !is_fast_non_joining(c) {
                continue;
            }
            for &base in &non_prepend_bases {
                buf.clear();
                buf.push_str(base);
                buf.push(c);
                assert_eq!(
                    buf.graphemes(true).count(),
                    2,
                    "U+{code:04X} unexpectedly joined base {base:?}"
                );
            }
        }

        // Exhaustively verify every scalar in `is_fast_standalone_emoji`.
        let non_zwj_bases = ["a", "中", "🚀", "👨", "👍🏽", "🇺🇸", "\u{1100}", "क\u{094D}"];
        for code in 0x1F300u32..=0x1FAFF {
            let Some(c) = char::from_u32(code) else {
                continue;
            };
            if !is_fast_standalone_emoji(c) {
                continue;
            }
            for &base in &non_zwj_bases {
                buf.clear();
                buf.push_str(base);
                buf.push(c);
                assert_eq!(
                    buf.graphemes(true).count(),
                    2,
                    "emoji U+{code:04X} unexpectedly joined non-ZWJ base {base:?}"
                );
            }
        }

        // Exhaustively verify every scalar in `is_fast_extended_pictographic` satisfies GB11
        // on both sides of ZWJ (`Extended_Pictographic ZWJ × Extended_Pictographic`).
        for code in 0x1F300u32..=0x1FAFF {
            let Some(c) = char::from_u32(code) else {
                continue;
            };
            if !is_fast_extended_pictographic(c) {
                continue;
            }
            buf.clear();
            buf.push('\u{1F600}');
            buf.push('\u{200D}');
            buf.push(c);
            assert_eq!(
                buf.graphemes(true).count(),
                1,
                "U+{code:04X} in is_fast_extended_pictographic failed GB11 RHS join"
            );
            buf.clear();
            buf.push(c);
            buf.push('\u{200D}');
            buf.push('\u{1F600}');
            assert_eq!(
                buf.graphemes(true).count(),
                1,
                "U+{code:04X} in is_fast_extended_pictographic failed GB11 LHS join"
            );
        }

        // Exhaustively verify combining diacritics U+0300..=U+036F always extend without widening.
        for code in 0x0300u32..=0x036F {
            let c = char::from_u32(code).unwrap();
            for &base in &["a", "e", "中", "🚀"] {
                buf.clear();
                buf.push_str(base);
                buf.push(c);
                assert_eq!(
                    buf.graphemes(true).count(),
                    1,
                    "U+{code:04X} failed to join {base:?}"
                );
                assert_eq!(
                    buf.as_str().width(),
                    base.width(),
                    "U+{code:04X} changed width of {base:?}"
                );
            }
        }
    }
}
