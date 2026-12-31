//! Pointer, wheel, selection, find and link handling for terminal panes.

use retty_net::links::{self, Target};
use rune::{Drag, Phase, PointerEvent, TextEdit, Tx, WheelEvent};

use crate::app::{AppState, Search, SelectUnit, Selection};
use crate::terminal::KeyModes;
use crate::terminal::{
    CellText, MouseKind, cells_text, encode_key, encode_mouse, grapheme_bounds, row_cells,
};

pub const SEARCH_FIELD: &str = "search-field";

fn is_word_char(text: &str, extra: &str) -> bool {
    text.chars()
        .all(|ch| ch.is_alphanumeric() || extra.contains(ch))
}

/// Column range of the word around `col` in a row's cells.
fn word_bounds(cells: &[CellText], col: u16, extra: &str) -> (u16, u16) {
    let Some(index) = cells.iter().rposition(|(c, _)| *c <= col) else {
        return (col, col);
    };
    if !is_word_char(&cells[index].1, extra) || cells[index].1 == " " {
        return (cells[index].0, cells[index].0);
    }
    let mut start = index;
    while start > 0 && is_word_char(&cells[start - 1].1, extra) && cells[start - 1].1 != " " {
        start -= 1;
    }
    let mut end = index;
    while end + 1 < cells.len() && is_word_char(&cells[end + 1].1, extra) && cells[end + 1].1 != " "
    {
        end += 1;
    }
    (cells[start].0, cells[end].0)
}

pub(crate) struct LinkHover {
    pub id: usize,
    pub row: u16,
    pub cols: std::ops::Range<u16>,
    pub flash_until: Option<f64>,
    /// Normalized HTTP(S) authority or resolved file path for the status bar.
    pub preview: Option<String>,
    /// File links require the shortcut modifier (`⌘`/`Ctrl`) to stay highlighted.
    pub is_file: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum LinkTarget {
    Url(String),
    File(crate::file_links::FileLink),
}

impl LinkHover {
    fn new(id: usize, row: u16, hit: &LinkHit, file_preview: Option<String>) -> Self {
        let is_file = matches!(hit.target, LinkTarget::File(_));
        let preview = match &hit.target {
            LinkTarget::Url(url) => http_host_preview(url),
            LinkTarget::File(file) => file_preview.or_else(|| Some(file.path.clone())),
        };
        Self {
            id,
            row,
            cols: hit.cols.clone(),
            flash_until: None,
            preview,
            is_file,
        }
    }
}

struct LinkHit {
    target: LinkTarget,
    cols: std::ops::Range<u16>,
}

/// A deliberately lossy preview: no user info, path, query, fragment or full URL.
/// Returning `None` for malformed or unreasonable authorities is safer than guessing.
fn http_host_preview(url: &str) -> Option<String> {
    let (scheme, rest) = url.split_once("://")?;
    let default_port = if scheme.eq_ignore_ascii_case("http") {
        80
    } else if scheme.eq_ignore_ascii_case("https") {
        443
    } else {
        return None;
    };
    let authority = rest.split(['/', '?', '#']).next()?;
    if authority.contains(links::is_terminator) {
        return None;
    }
    let host_port = authority
        .rsplit_once('@')
        .map_or(authority, |(_, host)| host);
    let (host, port, brackets) = if let Some(bracketed) = host_port.strip_prefix('[') {
        let close = bracketed.find(']')?;
        let host = &bracketed[..close];
        host.parse::<std::net::Ipv6Addr>().ok()?;
        let tail = &bracketed[close + 1..];
        let port = match tail {
            "" => None,
            _ => Some(tail.strip_prefix(':')?),
        };
        (host, port, true)
    } else {
        if host_port.matches(':').count() > 1 {
            return None;
        }
        match host_port.rsplit_once(':') {
            Some((host, port)) => (host, Some(port), false),
            None => (host_port, None, false),
        }
    };
    let host = host.trim_end_matches('.').to_lowercase();
    if host.is_empty()
        || host.len() > 253
        || (!brackets
            && !host
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'-' | b'_')))
    {
        return None;
    }
    let port = match port {
        None | Some("") => None,
        Some(port) if port.bytes().all(|b| b.is_ascii_digit()) => match port.parse::<u16>() {
            Ok(0) | Err(_) => return None,
            Ok(port) if port == default_port => None,
            Ok(port) => Some(port),
        },
        Some(_) => return None,
    };
    let host = if brackets { format!("[{host}]") } else { host };
    Some(match port {
        Some(port) => format!("{host}:{port}"),
        None => host,
    })
}

fn shortcut(mods: rune::Mods) -> bool {
    mods.cmd || (!cfg!(target_os = "macos") && mods.ctrl)
}

fn wheel_line_delta(event: &WheelEvent, line_height: f32, scroll_lines: u32) -> f32 {
    let lines_per_notch = scroll_lines.clamp(
        crate::config::MIN_SCROLL_LINES,
        crate::config::MAX_SCROLL_LINES,
    ) as f32;
    if !event.page
        && let Some(ticks) = event.ticks
    {
        ticks * lines_per_notch
    } else {
        let scale = if event.page {
            1.0
        } else {
            lines_per_notch / crate::config::DEFAULT_SCROLL_LINES as f32
        };
        (event.dy / line_height.max(1.0)) * scale
    }
}

/// Holding either `Shift` or plain `Alt`/`Option` bypasses TUI mouse reporting so users can
/// always drag-select text natively in full-screen apps (matching iTerm2/Ghostty/WezTerm),
/// while keeping `Ctrl+Alt` chords available to TUIs.
fn mouse_bypass(mods: rune::Mods) -> bool {
    mods.shift || (mods.alt && !mods.ctrl && !mods.cmd)
}

/// Follow soft wraps only. Notebook URLs commonly split across three or more
/// visual rows. A hard line break must never become part of the token.
fn link_at_cell(screen: &retty_vt::Screen, row: u16, col: u16) -> Option<LinkHit> {
    let (rows, cols) = screen.size();
    let col = if screen.cell(row, col)?.is_wide_continuation() {
        col.checked_sub(1)?
    } else {
        col
    };
    if !screen.cell(row, col)?.has_contents() {
        return None;
    }
    let mut first = row;
    while first > 0 && screen.row_wrapped(first - 1) {
        first -= 1;
    }
    let mut line = String::new();
    let mut positions = Vec::new();
    let mut index = 0;
    let mut wraps = false;
    for r in first..rows.get() {
        // Bound work on both hover and click, even for unbroken terminal output.
        if usize::from(r - first + 1) * usize::from(cols.get()) > 16384 {
            return None;
        }
        for c in 0..cols.get() {
            let cell = screen.cell(r, c)?;
            if cell.is_wide_continuation()
                || (c + 1 == cols.get()
                    && !cell.has_contents()
                    && screen.row_wrapped(r)
                    && screen.cell(r + 1, 0).is_some_and(|next| next.is_wide()))
            {
                continue;
            }
            let value = if cell.has_contents() {
                cell.contents()
            } else {
                " "
            };
            if (r, c) < (row, col) {
                index += value.chars().count();
            }
            if r == row {
                positions.push((c, line.len(), line.len() + value.len()));
            }
            line.push_str(value);
        }
        wraps = screen.row_wrapped(r);
        if !wraps {
            break;
        }
    }
    // Discard the incomplete token before punctuation trimming could turn
    // e.g. a clipped "http://localhost:" into a link to the wrong port.
    if wraps {
        line.truncate(line.rfind(links::is_terminator)?);
    }
    let link = links::link_at(&line, index)?;
    let (scheme, _) = link.url.split_once(':')?;
    if !["http", "https", "mailto"]
        .iter()
        .any(|s| scheme.eq_ignore_ascii_case(s))
    {
        return None;
    }
    let mut cells = positions
        .into_iter()
        .filter(|(_, start, end)| *start < link.end && *end > link.start);
    let start = cells.next()?.0;
    let last = cells.next_back().map_or(start, |c| c.0);
    let end = last
        + if screen.cell(row, last)?.is_wide() {
            2
        } else {
            1
        };
    Some(LinkHit {
        target: LinkTarget::Url(link.url),
        cols: start..end,
    })
}

fn osc8_label(screen: &retty_vt::Screen, row: u16, cols: &std::ops::Range<u16>) -> String {
    let mut text = String::new();
    for c in cols.clone() {
        if let Some(cell) = screen.cell(row, c)
            && !cell.is_wide_continuation()
        {
            text.push_str(cell.contents());
        }
    }
    text.trim().to_owned()
}

#[cfg(unix)]
fn queue_local_file(socket: &std::path::Path, path: &str, name: &str) -> Result<(), String> {
    use std::fs::OpenOptions;
    use std::os::unix::fs::OpenOptionsExt;

    retty_daemon::Transfer::check_name(name).map_err(|e| e.to_string())?;
    let mut file = OpenOptions::new()
        .read(true)
        .custom_flags(nix::libc::O_NOFOLLOW | nix::libc::O_NONBLOCK)
        .open(path)
        .map_err(|e| e.to_string())?;
    let meta = file.metadata().map_err(|e| e.to_string())?;
    if !meta.is_file() || meta.len() > retty_daemon::MAX_FILE_SIZE {
        return Err(tr!("upload.invalidFile").into());
    }
    retty_daemon::Client::send_file(socket, name.to_owned(), &mut file)
        .map(|_| ())
        .map_err(|e| e.to_string())
}

/// Explicit OSC 8 destinations survive hard-wrapped TUI labels. Never infer a
/// target by joining separate lines when the program did not supply one.
/// File links (both OSC 8 `file://` and highlighted deliverable artifacts) are
/// only exposed when `allow_files` (`⌘`/`Ctrl`) is held so passive pointer
/// motion never flashes status-bar previews or accidentally triggers downloads.
fn link_hit(
    session: &crate::terminal::TerminalSession,
    row: u16,
    col: u16,
    allow_urls: bool,
    allow_files: bool,
) -> Option<LinkHit> {
    if let Some((url, cols)) = session.hyperlink(row, col) {
        if url
            .get(..7)
            .is_some_and(|prefix| prefix.eq_ignore_ascii_case("file://"))
        {
            if !allow_files {
                return None;
            }
            let label = osc8_label(session.screen(), row, &cols);
            return crate::file_links::parse_file_url(url, &label).map(|file| LinkHit {
                target: LinkTarget::File(file),
                cols,
            });
        }
        if !allow_urls {
            return None;
        }
        return Some(LinkHit {
            target: LinkTarget::Url(url.to_owned()),
            cols,
        });
    }
    allow_urls
        .then(|| link_at_cell(session.screen(), row, col))
        .flatten()
        .or_else(|| {
            allow_files
                .then(|| crate::file_links::styled_file_at_cell(session.screen(), row, col))
                .flatten()
                .map(|(file, cols)| LinkHit {
                    target: LinkTarget::File(file),
                    cols,
                })
        })
}

impl AppState {
    fn pane_terminal(&self, slot: usize) -> Option<usize> {
        self.visible_ids().get(slot).copied()
    }

    /// Redacted destination for the status bar, never for logs or persistence.
    pub(crate) fn link_preview(&self) -> Option<&str> {
        let hover = self.link_hover.as_ref()?;
        if !self.visible_ids().contains(&hover.id) {
            return None;
        }
        hover.preview.as_deref()
    }

    /// Hidden tabs must not retain a cell hit or a pressed destination.
    /// Called when a pane mounts or changes geometry, including after tab switches.
    pub(crate) fn prune_link_cache(&mut self) {
        let hover_hidden = self
            .link_hover
            .as_ref()
            .is_some_and(|h| !self.visible_ids().contains(&h.id));
        if hover_hidden {
            self.link_hover = None;
        }
        let miss_hidden = self
            .link_miss
            .is_some_and(|(id, _, _, _)| !self.visible_ids().contains(&id));
        if miss_hidden {
            self.link_miss = None;
        }
        let pointer_hidden = self
            .pointer_cell
            .is_some_and(|(id, _, _)| !self.visible_ids().contains(&id));
        if pointer_hidden {
            self.pointer_cell = None;
        }
        let press_hidden = self
            .pressed_link
            .as_ref()
            .is_some_and(|(id, _)| !self.visible_ids().contains(id));
        if press_hidden {
            self.pressed_link = None;
        }
    }

    /// The cell under a point in a pane's own coordinates.
    fn cell_at(&self, slot: usize, x: f32, y: f32) -> (u16, u16) {
        let (rows, cols) = self.grid.get(slot).copied().unwrap_or(self.grid[0]);
        let col = (x / self.cell_width)
            .floor()
            .clamp(0.0, f32::from(cols.saturating_sub(1)));
        let row = (y / self.line_height())
            .floor()
            .clamp(0.0, f32::from(rows.saturating_sub(1)));
        (row as u16, col as u16)
    }

    fn update_link_hover(&mut self, id: usize, row: u16, col: u16, mods: rune::Mods) {
        if mouse_bypass(mods) {
            self.link_hover = None;
            self.link_miss = None;
            return;
        }
        let Some(session) = self.session(id) else {
            return;
        };
        let allow_files = shortcut(mods);
        let allow_urls = !self.config.link_open_with_modifier || allow_files;
        let active = allow_files
            || (!self.config.link_open_with_modifier
                && mods == rune::Mods::NONE
                && session.screen().mouse_protocol_mode() == retty_vt::MouseProtocolMode::None);
        let key = (id, row, col, allow_files);
        if !active {
            self.link_hover = None;
            self.link_miss = None;
            return;
        }
        let keep_existing = self.link_hover.as_ref().is_some_and(|h| {
            h.id == id && h.row == row && h.cols.contains(&col) && (!h.is_file || allow_files)
        });
        if !keep_existing && self.link_miss != Some(key) {
            self.link_hover = self
                .link_hover_at(id, row, col, allow_urls, allow_files)
                .map(|(hover, _)| hover);
            self.link_miss = self.link_hover.is_none().then_some(key);
        }
    }

    /// Re-evaluates link hover when modifier keys (`⌘` / `Ctrl` / `Shift`) change while the
    /// pointer rests inside a pane, so file-link previews appear only while the modifier is held.
    pub fn pane_modifiers(&mut self, mods: rune::Mods) {
        if let Some((id, row, col)) = self.pointer_cell {
            self.update_link_hover(id, row, col, mods);
        } else if !shortcut(mods)
            && self
                .link_hover
                .as_ref()
                .is_some_and(|h| h.is_file || self.config.link_open_with_modifier)
        {
            self.link_hover = None;
            self.link_miss = None;
        }
    }

    /// Only highlight a link when a click would actually open it.
    pub fn pane_hover(&mut self, slot: usize, event: &PointerEvent, mods: rune::Mods) {
        // Shift retains terminal selection, and held buttons are handled by pane_drag.
        if event.pressing {
            return;
        }
        if event.touch() {
            self.pointer_cell = None;
            self.link_hover = None;
            self.link_miss = None;
            return;
        }
        let Some(id) = self.pane_terminal(slot) else {
            return;
        };
        let (row, col) = self.cell_at(slot, event.x, event.y);
        self.pointer_cell = Some((id, row, col));
        if mouse_bypass(mods) {
            self.link_hover = None;
            self.link_miss = None;
            return;
        }
        self.update_link_hover(id, row, col, mods);
        if self.mouse_hover == Some((id, row, col)) {
            return;
        }
        let Some(session) = self.session(id) else {
            return;
        };
        if let Some(bytes) = encode_mouse(session.screen(), MouseKind::Motion, row, col, mods) {
            session.send(bytes);
            self.mouse_hover = Some((id, row, col));
        }
    }

    /// A later entry into the same cell is a new hover, not a duplicate pixel move.
    pub fn pane_hover_leave(&mut self, slot: usize) {
        let id = self.pane_terminal(slot);
        self.link_miss = None;
        if id.is_none()
            || self
                .pointer_cell
                .is_some_and(|(hover_id, _, _)| Some(hover_id) == id)
        {
            self.pointer_cell = None;
        }
        if self.link_hover.as_ref().is_some_and(|h| Some(h.id) == id) {
            self.link_hover = None;
        }
        if self
            .pressed_link
            .as_ref()
            .is_some_and(|(pressed, _)| Some(*pressed) == id)
        {
            self.pressed_link = None;
        }
        if id.is_none()
            || self
                .mouse_hover
                .is_some_and(|(hover_id, _, _)| Some(hover_id) == id)
        {
            self.mouse_hover = None;
        }
    }

    /// Mouse presses and drags in a pane: focus, links, mouse reporting, selection.
    pub fn pane_drag(&mut self, slot: usize, drag: &Drag, tx: &mut Tx) {
        let Some(id) = self.pane_terminal(slot) else {
            return;
        };
        let (row, col) = self.cell_at(slot, drag.x, drag.y);
        let mods = drag.press_mods();
        let shortcut = shortcut(mods);
        if self.pressed_link.is_some()
            && (drag.cancelled()
                || drag.dx.hypot(drag.dy) > 4.0
                || self.cell_at(slot, drag.start_x, drag.start_y) != (row, col))
        {
            self.pressed_link = None;
            self.link_hover = None;
        }
        match drag.phase {
            Phase::Down => {
                self.selection_scroll = None;
                self.pressed_link = None;
                self.link_hover = None;
                self.focus_slot(slot);
                tx.focus(crate::app::pane_name(slot), false);
                if let Some(session) = self.session(id)
                    && !shortcut
                    && !mouse_bypass(mods)
                    && let Some(bytes) =
                        encode_mouse(session.screen(), MouseKind::Press(0), row, col, mods)
                {
                    session.send(bytes);
                    self.mouse_hover = Some((id, row, col));
                    self.mouse_report = Some((slot, 0));
                    return;
                }
                let allow_files = shortcut && !mouse_bypass(mods);
                let allow_urls =
                    (!self.config.link_open_with_modifier || shortcut) && !mouse_bypass(mods);
                let click_matches = if self.config.link_open_with_modifier {
                    shortcut
                } else {
                    mods == rune::Mods::NONE || shortcut
                };
                if drag.clicks == 1
                    && !mouse_bypass(mods)
                    && click_matches
                    && let Some((hover, target)) =
                        self.link_hover_at(id, row, col, allow_urls, allow_files)
                {
                    self.pressed_link = Some((id, target));
                    self.link_hover = Some(hover);
                }
                if !shortcut {
                    self.start_selection(id, row, col, drag.clicks);
                }
            }
            Phase::Move => {
                if let Some((report_slot, button)) = self.mouse_report {
                    if report_slot == slot
                        && self.mouse_hover != Some((id, row, col))
                        && let Some(session) = self.session(id)
                        && let Some(bytes) =
                            encode_mouse(session.screen(), MouseKind::Drag(button), row, col, mods)
                    {
                        session.send(bytes);
                        self.mouse_hover = Some((id, row, col));
                    }
                    return;
                }
                if !shortcut {
                    self.selection_auto_scroll(slot, id, drag, tx);
                    self.extend_selection(id, row, col);
                }
            }
            Phase::Up => {
                self.selection_scroll = None;
                if let Some((report_slot, button)) = self.mouse_report.take() {
                    self.mouse_hover = None;
                    if report_slot == slot
                        && let Some(session) = self.session(id)
                        && let Some(bytes) = encode_mouse(
                            session.screen(),
                            MouseKind::Release(button),
                            row,
                            col,
                            mods,
                        )
                    {
                        session.send(bytes);
                    }
                    return;
                }
                if self.selections.get(&id).is_some_and(Selection::is_empty) {
                    self.selections.remove(&id);
                }
                let was_link = self.pressed_link.is_some();
                // Output can scroll or change between press and release.
                if let Some((pressed_id, target)) = self.pressed_link.take()
                    && pressed_id == id
                    && let Some((mut hover, current)) = self.link_hover_at(
                        id,
                        row,
                        col,
                        matches!(target, LinkTarget::Url(_)),
                        matches!(target, LinkTarget::File(_)),
                    )
                    && current == target
                {
                    hover.flash_until = Some(tx.clock() + 0.32);
                    self.link_hover = Some(hover);
                    self.activate_link(id, target, tx);
                } else if !was_link
                    && !drag.cancelled()
                    && self.config.copy_on_select
                    && self.has_selection(id)
                {
                    self.copy_selection_of(id, tx);
                }
            }
        }
    }

    fn start_selection(&mut self, id: usize, row: u16, col: u16, clicks: u32) {
        let Some(session) = self.session(id) else {
            return;
        };
        let line = session.top_line() + usize::from(row);
        let cols = session.size().1;
        let unit = match clicks {
            2 => SelectUnit::Word,
            n if n >= 3 => SelectUnit::Line,
            _ => SelectUnit::Cell,
        };
        let (start, end) = match unit {
            SelectUnit::Cell => grapheme_bounds(session.screen(), row, col),
            SelectUnit::Word => {
                let (start, end) = word_bounds(
                    &row_cells(session.screen(), row),
                    col,
                    &self.config.word_chars,
                );
                (
                    grapheme_bounds(session.screen(), row, start).0,
                    grapheme_bounds(session.screen(), row, end).1,
                )
            }
            SelectUnit::Line => (0, cols.saturating_sub(1)),
        };
        self.selections.insert(
            id,
            Selection {
                anchor: (line, start),
                head: (line, if unit == SelectUnit::Cell { start } else { end }),
                anchor_end: (line, end),
                unit,
            },
        );
    }

    /// Scrolls smoothly while a selection drag is held above or below a pane.
    fn selection_auto_scroll(&mut self, slot: usize, id: usize, drag: &Drag, tx: &mut Tx) {
        if !self.selections.contains_key(&id) {
            self.selection_scroll = None;
            return;
        }
        let Some(session) = self.session(id) else {
            self.selection_scroll = None;
            return;
        };
        if session.screen().alternate_screen() {
            self.selection_scroll = None;
            return;
        }
        let rows = self.grid.get(slot).copied().unwrap_or(self.grid[0]).0;
        let line_height = self.line_height().max(1.0);
        let grid_bottom = f32::from(rows) * line_height;
        let bottom = if drag.h > 0.0 {
            grid_bottom.min(drag.h)
        } else {
            grid_bottom
        };
        let (dir, past): (i8, f32) = if drag.y < 0.0 {
            (1, -drag.y)
        } else if drag.y >= bottom {
            (-1, drag.y - bottom)
        } else {
            self.selection_scroll = None;
            return;
        };
        let can_scroll = if dir > 0 {
            session.scroll_offset() < session.history_len()
        } else {
            session.scroll_offset() > 0
        };
        if !can_scroll {
            self.selection_scroll = None;
            return;
        }
        let points_per_sec = (10.0 * past.max(8.0)).min(4000.0);
        let lines_per_sec = points_per_sec / line_height;
        let now = tx.clock();
        let steps = match &mut self.selection_scroll {
            Some(state) if state.slot == slot && state.id == id && state.dir == dir => {
                let dt = (now - state.last_clock).clamp(0.0, 0.05) as f32;
                state.last_clock = now;
                state.accum += lines_per_sec * dt;
                let steps = state.accum.trunc() as isize;
                if steps > 0 {
                    state.accum -= steps as f32;
                }
                steps
            }
            slot_state => {
                *slot_state = Some(crate::app::SelectionAutoScroll {
                    slot,
                    id,
                    dir,
                    last_clock: now,
                    accum: 0.0,
                });
                0
            }
        };
        if steps > 0
            && let Some(session) = self.session_mut(id)
        {
            session.scroll_by(isize::from(dir) * steps);
        }
        let still_can_scroll = self.session(id).is_some_and(|session| {
            if dir > 0 {
                session.scroll_offset() < session.history_len()
            } else {
                session.scroll_offset() > 0
            }
        });
        if still_can_scroll {
            tx.drag_repeat_next_frame();
        } else {
            self.selection_scroll = None;
        }
    }

    fn extend_selection(&mut self, id: usize, row: u16, col: u16) {
        let Some(session) = self.session(id) else {
            return;
        };
        let line = session.top_line() + usize::from(row);
        let cols = session.size().1;
        let cells = row_cells(session.screen(), row);
        let cell_bounds = grapheme_bounds(session.screen(), row, col);
        let (word_start, word_end) = word_bounds(&cells, col, &self.config.word_chars);
        let word_bounds = (
            grapheme_bounds(session.screen(), row, word_start).0,
            grapheme_bounds(session.screen(), row, word_end).1,
        );
        let Some(selection) = self.selections.get_mut(&id) else {
            return;
        };
        let before = (line, col) < selection.anchor;
        selection.head = match selection.unit {
            SelectUnit::Cell => {
                let (start, end) = cell_bounds;
                (line, if before { start } else { end })
            }
            SelectUnit::Word => {
                let (start, end) = word_bounds;
                (line, if before { start } else { end })
            }
            SelectUnit::Line => (line, if before { 0 } else { cols.saturating_sub(1) }),
        };
    }

    /// The selection of terminal `id` in that terminal's viewport coordinates.
    pub fn selection_in_view(&self, id: usize) -> Option<((i32, u16), (i32, u16))> {
        let selection = self.selections.get(&id).filter(|s| !s.is_empty())?;
        let top = self.session(id)?.top_line() as i64;
        let ((l0, c0), (l1, c1)) = selection.range();
        let row = |line: usize| (line as i64 - top).clamp(i32::MIN as i64, i32::MAX as i64) as i32;
        Some(((row(l0), c0), (row(l1), c1)))
    }

    /// Text of the current selection, lines joined with newlines.
    pub fn selected_text(&mut self) -> Option<String> {
        let id = self.focused_id()?;
        let selection = self.selections.get(&id).filter(|s| !s.is_empty())?;
        let ((l0, c0), (l1, c1)) = selection.range();
        let session = self.session_mut(id)?;
        // Direct terminals own their history. A daemon snapshot begins at
        // the viewport's top; offscreen selections use the history RPC.
        let base = session
            .top_line()
            .saturating_sub(session.screen().scrollback_len() - session.screen().scrollback());
        let range = ((l0.checked_sub(base)?, c0), (l1.checked_sub(base)?, c1));
        let lines = session.screen().history_text(Some(range), true);
        (!lines.is_empty()).then(|| lines.join("\n"))
    }

    /// Selects the whole visible screen of the focused terminal.
    pub fn select_all(&mut self) {
        let Some(id) = self.focused_id() else { return };
        let Some(session) = self.session(id) else {
            return;
        };
        let top = session.top_line();
        let (rows, cols) = session.size();
        self.selections.insert(
            id,
            Selection {
                anchor: (top, 0),
                head: (top + usize::from(rows) - 1, cols - 1),
                anchor_end: (top, 0),
                unit: SelectUnit::Cell,
            },
        );
        self.inform(tr!("terminal.selectedAll"));
    }

    /// The last `count` non-empty lines of the focused terminal, history included.
    pub fn recent_output(&mut self, count: usize) -> Option<String> {
        let id = self.focused_id()?;
        let mut text = self.session(id)?.screen().history_text(None, true);
        while text.last().is_some_and(String::is_empty) {
            text.pop();
        }
        let start = text.len().saturating_sub(count);
        Some(text[start..].join("\n"))
    }

    /// ⌘K: forget history and redraw the prompt.
    pub fn clear_history(&mut self) {
        if let Some(id) = self.focused_id()
            && let Some(session) = self.session_mut(id)
        {
            session.clear_history();
            session.send(vec![0x0c]);
            self.selections.remove(&id);
            self.command_selection.remove(&id);
            self.command_flash = self.command_flash.filter(|flash| flash.id != id);
            self.acknowledge(tr!("terminal.cleared"));
        }
    }

    /// Wheel over a pane: program mouse reports, arrow keys in full-screen programs, or history.
    pub fn pane_wheel(&mut self, slot: usize, event: &WheelEvent) -> bool {
        self.link_hover = None;
        self.link_miss = None;
        self.pressed_link = None;
        let Some(id) = self.pane_terminal(slot) else {
            return false;
        };
        let line_delta = wheel_line_delta(event, self.line_height(), self.config.scroll_lines);
        if !line_delta.is_finite() || line_delta == 0.0 {
            return true;
        }
        if self.wheel_slot != Some(slot) || self.wheel_accum * line_delta < 0.0 {
            self.wheel_accum = 0.0;
            self.wheel_slot = Some(slot);
        }
        self.wheel_accum += line_delta;
        let lines = self.wheel_accum.trunc().clamp(-1_000_000.0, 1_000_000.0) as i32;
        if lines == 0 {
            return true;
        }
        self.wheel_accum = (self.wheel_accum - lines as f32).clamp(-1.0, 1.0);
        let (row, col) = self.cell_at(slot, event.x, event.y);
        let Some(session) = self.session_mut(id) else {
            return false;
        };
        let up = lines > 0;
        let kind = if up {
            MouseKind::WheelUp
        } else {
            MouseKind::WheelDown
        };
        // Cap synthetic PTY key/mouse emissions per wheel event so extreme deltas cannot flood TUIs,
        // while normal O(1) scrollback still honors large wheel jumps (e.g. jump to bottom).
        let pty_steps = lines.unsigned_abs().min(200);
        if !mouse_bypass(event.mods)
            && let Some(bytes) = encode_mouse(session.screen(), kind, row, col, event.mods)
        {
            for _ in 0..pty_steps {
                session.send(bytes.clone());
            }
        } else if session.screen().alternate_screen() {
            if !session.screen().alternate_scroll() {
                return true;
            }
            let key = rune::KeyEvent::from(if up { rune::Key::Up } else { rune::Key::Down });
            if let Some(bytes) = encode_key(&key, KeyModes::of(session.screen())) {
                for _ in 0..pty_steps {
                    session.send(bytes.clone());
                }
            }
        } else {
            session.scroll_by(lines as isize);
        }
        true
    }

    // ---- links ---------------------------------------------------------------------------

    fn link_hover_at(
        &self,
        id: usize,
        row: u16,
        col: u16,
        allow_urls: bool,
        allow_files: bool,
    ) -> Option<(LinkHover, LinkTarget)> {
        let session = self.session(id)?;
        let hit = link_hit(session, row, col, allow_urls, allow_files)?;
        let file_preview = match &hit.target {
            LinkTarget::Url(_) => None,
            LinkTarget::File(file) => {
                let (resolved, _) = self.resolve_session_file(id, &file.path)?;
                Some(resolved)
            }
        };
        let hover = LinkHover::new(id, row, &hit, file_preview);
        Some((hover, hit.target))
    }

    /// Resolves a clicked file path relative to session `id`'s working directory and host home.
    pub(crate) fn resolve_session_file(&self, id: usize, raw: &str) -> Option<(String, String)> {
        let session = self.session(id)?;
        let page = self.config.page(&session.page_id);
        let home = if session.is_remote() {
            #[cfg(unix)]
            {
                let machine = page.and_then(|p| self.config.machine(&p.machine_id));
                machine.and_then(|m| self.hosts.home(&m.id))
            }
            #[cfg(not(unix))]
            {
                None
            }
        } else {
            std::env::var_os("HOME").map(std::path::PathBuf::from)
        };
        let cwd = session
            .current_cwd()
            .filter(|dir| !dir.as_os_str().is_empty() && dir.as_os_str() != ".")
            .or_else(|| {
                let display = session.display_cwd();
                (!display.as_os_str().is_empty() && display.as_os_str() != ".")
                    .then(|| display.to_path_buf())
            })
            .or_else(|| {
                page.map(|p| p.cwd.clone())
                    .filter(|dir| !dir.as_os_str().is_empty() && dir.as_os_str() != ".")
            });
        crate::file_links::resolve_file_path(raw, cwd.as_deref(), home.as_deref())
    }

    fn activate_link(&mut self, id: usize, target: LinkTarget, tx: &mut Tx) {
        match target {
            LinkTarget::Url(url) => self.open_link(id, &url, tx),
            LinkTarget::File(file) => self.request_file_send(id, file),
        }
    }

    /// Ask the user to confirm sending a clicked file through Retty before any
    /// filesystem read or remote command runs.
    pub(crate) fn request_file_send(&mut self, id: usize, file: crate::file_links::FileLink) {
        let Some((path, file_name)) = self.resolve_session_file(id, &file.path) else {
            self.warn(tr!("links.fileBadPath"));
            return;
        };
        let Some(session) = self.session(id) else {
            self.warn(tr!("terminal.missing"));
            return;
        };
        let remote = session.is_remote();
        let Some(page) = self.config.page(&session.page_id) else {
            self.warn(tr!("workspace.missing"));
            return;
        };
        let Some(machine) = self.config.machine(&page.machine_id).cloned() else {
            self.warn(tr!("machine.missing"));
            return;
        };
        #[cfg(not(unix))]
        {
            let _ = (remote, path, file_name, machine);
            self.warn(tr!("links.fileUnsupported"));
        }
        #[cfg(unix)]
        {
            if remote {
                if !machine.remote_daemon {
                    self.warn(tr!("links.fileNeedsDaemon"));
                    return;
                }
                if self.hosts.control(&machine.id).is_none() {
                    self.warn(tr!("upload.disconnected"));
                    return;
                }
            } else if self.local_daemon_socket().is_none() {
                self.warn(tr!("links.fileNeedsLocalDaemon"));
                return;
            }
            let _ = file.location;
            if let Err(err) = self.spawn_file_send(&machine, path, file_name.clone(), &file_name) {
                self.warn(err);
            }
        }
    }

    #[cfg(unix)]
    fn spawn_file_send(
        &mut self,
        machine: &crate::config::Machine,
        path: String,
        file_name: String,
        label_on_err: &str,
    ) -> Result<(), String> {
        let machine_name = machine
            .display_name(self.appearance().language.messages())
            .to_owned();
        let tx = self.file_send_tx.clone();
        let waker = self.wake.clone();
        let task_file_name = file_name.clone();
        let task: Box<dyn FnOnce() -> Result<(), String> + Send> = if !machine.is_local() {
            if !machine.remote_daemon {
                return Err(tr!("links.fileNeedsDaemon").to_owned());
            }
            let target = crate::upload::Target::with_socket(
                machine,
                self.hosts.control(&machine.id),
                self.hosts.socket(&machine.id),
            )?;
            Box::new(move || target.queue_remote_file(&path).map(|_| ()))
        } else {
            let Some(identity) = self.local_daemon_identity() else {
                return Err(tr!("links.fileNeedsLocalDaemon").to_owned());
            };
            let socket = identity.socket.clone();
            self.apply_host_lifecycle(crate::core::host_lifecycle::HostEvent::Attach {
                host: machine.id.clone(),
                machine_name: machine_name.clone(),
                identity,
            });
            Box::new(move || queue_local_file(&socket, &path, &task_file_name))
        };
        let pull_id = self.inbox.begin_staging_pull(&machine_name, &file_name);
        let ack_name = file_name.clone();
        self.show_status(
            crate::app::ToastCue::Sending,
            tr!("links.fileSending", name = ack_name),
        );
        std::thread::Builder::new()
            .name("retty-file-send".into())
            .spawn(move || {
                let result = task();
                let _ = tx.send(crate::app::FileSendOutcome {
                    pull_id: Some(pull_id),
                    name: file_name,
                    machine: machine_name,
                    result,
                });
                crate::terminal::wake(&waker);
            })
            .map(|_| ())
            .map_err(|err| {
                self.inbox.finish_staging_pull(pull_id);
                tr!("links.fileSendFailed", name = label_on_err, error = err)
            })
    }

    #[cfg(unix)]
    pub fn browse_remote_dir(&mut self, host: &str, path: Option<std::path::PathBuf>) {
        let Some(machine) = self.config.machine(host).cloned() else {
            return;
        };
        self.inbox.fetch_host = Some(host.to_owned());
        self.inbox.fetch_error = None;
        let initial = path.clone().unwrap_or_else(|| {
            self.focused_id()
                .filter(|&sid| {
                    self.session(sid)
                        .and_then(|s| self.config.page(&s.page_id))
                        .is_some_and(|p| p.machine_id == machine.id)
                })
                .and_then(|sid| {
                    self.session(sid)
                        .map(|s| s.display_cwd().to_path_buf())
                        .filter(|p| p.is_absolute())
                })
                .or_else(|| {
                    if machine.is_local() {
                        std::env::var_os("HOME").map(std::path::PathBuf::from)
                    } else {
                        self.hosts.home(&machine.id)
                    }
                })
                .unwrap_or_else(|| std::path::PathBuf::from("/"))
        });
        let source = if machine.is_local() {
            self.local_daemon_identity()
                .map_or(crate::inbox::DirSource::Local, |id| {
                    crate::inbox::DirSource::Daemon(id.socket)
                })
        } else if !machine.remote_daemon {
            self.inbox.begin_browse(&machine.id, initial);
            if let Some(browser) = self.inbox.browser.as_mut() {
                browser.loading = false;
                browser.error = Some(tr!("links.fileNeedsDaemon").to_owned());
            }
            return;
        } else if let Some(sock) = self.hosts.socket(&machine.id) {
            crate::inbox::DirSource::Daemon(sock)
        } else {
            self.inbox.begin_browse(&machine.id, initial);
            if let Some(browser) = self.inbox.browser.as_mut() {
                browser.loading = false;
                browser.error = Some(tr!("upload.disconnected").to_owned());
            }
            return;
        };
        let request_id = self.inbox.begin_browse(&machine.id, initial.clone());
        self.inbox
            .spawn_dir_list(request_id, machine.id, source, Some(initial));
    }

    #[cfg(unix)]
    pub fn pull_selected_remote_files(&mut self) -> usize {
        let Some((host, paths)) = self.inbox.browser.as_mut().map(|b| {
            let mut paths: Vec<std::path::PathBuf> = b.selected.drain().collect();
            paths.sort();
            (b.host.clone(), paths)
        }) else {
            return 0;
        };
        if paths.is_empty() {
            return 0;
        }
        self.pull_browser_paths(&host, paths)
    }

    #[cfg(unix)]
    pub fn pull_browser_paths(&mut self, host: &str, paths: Vec<std::path::PathBuf>) -> usize {
        if !self.inbox.fetch_open || self.inbox.browser.as_ref().is_none_or(|b| b.host != host) {
            return 0;
        }
        let Some(machine) = self.config.machine(host).cloned() else {
            self.warn(tr!("machine.missing"));
            return 0;
        };
        self.inbox.fetch_error = None;
        let mut queued = 0usize;
        for full in paths {
            let Some(name) = full.file_name().and_then(|s| s.to_str()).map(str::to_owned) else {
                continue;
            };
            let raw = full.to_string_lossy().into_owned();
            match self.spawn_file_send(&machine, raw.clone(), name, &raw) {
                Ok(()) => queued += 1,
                Err(err) => {
                    self.inbox.fetch_error = Some(err);
                    break;
                }
            }
        }
        if queued > 0 && self.inbox.fetch_error.is_none() {
            self.inbox.fetch_open = false;
            self.inbox.select(crate::inbox::Filter::All);
        }
        queued
    }

    /// Pulls remote or local file(s) by path (supporting newline-separated batch paste)
    /// directly from the Inbox drawer into Retty's outbox/inbox pipeline.
    #[cfg(unix)]
    pub fn submit_inbox_fetch(&mut self) -> bool {
        self.inbox.fetch_error = None;
        let raw_text = self.inbox.fetch_path.text.trim().to_owned();
        if raw_text.is_empty() {
            self.inbox.fetch_error = Some(tr!("inbox.fetchEmpty").to_owned());
            return false;
        }
        let target_host = self
            .inbox
            .fetch_host
            .clone()
            .filter(|id| {
                self.config
                    .machine(id)
                    .is_some_and(|m| m.is_local() || (m.remote_daemon && self.hosts.connected(id)))
            })
            .or_else(|| {
                let cur = &self.config.active_page().machine_id;
                self.config
                    .machine(cur)
                    .filter(|m| !m.is_local() && m.remote_daemon && self.hosts.connected(&m.id))
                    .or_else(|| {
                        self.config.machines.iter().find(|m| {
                            !m.is_local() && m.remote_daemon && self.hosts.connected(&m.id)
                        })
                    })
                    .map(|m| m.id.clone())
            })
            .unwrap_or_else(|| self.config.active_page().machine_id.clone());
        let Some(machine) = self.config.machine(&target_host).cloned() else {
            self.inbox.fetch_error = Some(tr!("machine.missing").to_owned());
            return false;
        };
        let remote = !machine.is_local();
        let lines: Vec<&str> = raw_text
            .lines()
            .map(str::trim)
            .filter(|l| !l.is_empty())
            .collect();
        let mut any_ok = false;
        for raw in lines {
            let resolved = self
                .focused_id()
                .filter(|&sid| {
                    self.session(sid)
                        .and_then(|s| self.config.page(&s.page_id))
                        .is_some_and(|p| p.machine_id == machine.id)
                })
                .and_then(|sid| self.resolve_session_file(sid, raw))
                .or_else(|| {
                    let home = if remote {
                        self.hosts.home(&machine.id)
                    } else {
                        std::env::var_os("HOME").map(std::path::PathBuf::from)
                    };
                    crate::file_links::resolve_file_path(raw, home.as_deref(), home.as_deref())
                });
            let Some((path, file_name)) = resolved else {
                self.inbox.fetch_error = Some(tr!("links.fileBadPath").to_owned());
                continue;
            };
            match self.spawn_file_send(&machine, path, file_name, raw) {
                Ok(()) => any_ok = true,
                Err(err) => {
                    if err == tr!("links.fileNeedsDaemon")
                        || err == tr!("upload.disconnected")
                        || err == tr!("links.fileNeedsLocalDaemon")
                    {
                        self.inbox.fetch_error = Some(err);
                    } else {
                        self.warn(err);
                    }
                    break;
                }
            }
        }
        if any_ok && self.inbox.fetch_error.is_none() {
            self.inbox.fetch_path = TextEdit::new("");
            self.inbox.fetch_open = false;
            self.inbox.select(crate::inbox::Filter::All);
        }
        any_ok
    }

    /// Forward remote loopback services only after a completed click.
    fn open_link(&mut self, id: usize, url: &str, tx: &mut Tx) {
        match self.resolve_link(id, url) {
            Ok(url) => {
                if let Err(error) = tx.open_url_redacted_then(&url, |s: &mut Self, result, _| {
                    if let Err(error) = result {
                        s.warn(tr!("links.open", error = error));
                    }
                }) {
                    self.warn(tr!("links.open", error = error));
                }
            }
            Err(error) => self.warn(error),
        }
    }

    /// The URL to open for a link printed in terminal `id`: remote loopback services get a
    /// local forward (reused when it exists) and the URL is rewritten to it.
    pub fn resolve_link(&mut self, id: usize, url: &str) -> Result<String, String> {
        let session = self.session(id).ok_or(tr!("terminal.missing"))?;
        let target = links::classify(url);
        let Target::Loopback { port, .. } = target else {
            return Ok(url.to_owned());
        };
        if !session.is_remote() {
            return Ok(url.to_owned());
        }
        let page = self
            .config
            .page(&session.page_id)
            .ok_or(tr!("workspace.missing"))?;
        let machine = self
            .config
            .machine(&page.machine_id)
            .ok_or(tr!("machine.missing"))?
            .clone();
        let connector = self.connector_for(&machine, session.hosted_remote)?;
        let host = target.connect_host().unwrap_or("127.0.0.1").to_owned();
        let mapping = self
            .forwards
            .ensure(&machine.id, connector, &host, port)
            .map_err(|error| tr!("links.forwardError", error = error))?;
        let local = links::rewrite(&target, mapping.local_port).ok_or(tr!("links.rewrite"))?;
        self.forward_urls.insert(mapping.id, local.clone());
        self.acknowledge(tr!(
            "links.forwarded",
            name = machine.name,
            host = host,
            port = port,
            local = mapping.local_port
        ));
        Ok(local)
    }

    // ---- find ----------------------------------------------------------------------------

    /// ⌘F: show the find bar for the focused terminal.
    pub fn open_search(&mut self, tx: &mut Tx) {
        let Some(id) = self.focused_id() else { return };
        let text = self
            .search
            .as_ref()
            .map(|search| search.edit.text.clone())
            .or_else(|| self.selected_text().filter(|text| !text.contains('\n')))
            .unwrap_or_default();
        let mut edit = TextEdit::new(text.clone());
        edit.anchor = 0;
        edit.focus = text.len();
        self.focus_requested = false;
        self.search = Some(Search {
            terminal: id,
            last_live_query: text,
            edit,
            indexed: None,
            matches: Vec::new(),
            current: None,
        });
        tx.focus(SEARCH_FIELD, false);
    }

    pub fn close_search(&mut self) {
        self.search = None;
        self.focus_requested = true;
    }

    /// Updates live search matches immediately on input change (for local/in-memory screens).
    pub fn search_changed(&mut self) {
        let Some((id, query)) = self
            .search
            .as_ref()
            .map(|s| (s.terminal, s.edit.text.to_lowercase()))
        else {
            return;
        };
        if query.is_empty() {
            if let Some(search) = self.search.as_mut() {
                search.indexed = None;
                search.matches.clear();
                search.current = None;
            }
            return;
        }
        #[cfg(unix)]
        if self.session(id).is_some_and(|s| s.daemon().is_some()) {
            // Remote daemon history search stays explicit on Enter/Step or runs directly;
            // still clear stale match markers while the query changes.
            if let Some(search) = self.search.as_mut() {
                search.indexed = None;
                search.matches.clear();
                search.current = None;
            }
            return;
        }
        let Some(session) = self.session_mut(id) else {
            return;
        };
        let lines = session.all_lines();
        let matches: Vec<usize> = lines
            .iter()
            .enumerate()
            .filter(|(_, cells)| {
                cells_text(cells, 0, u16::MAX)
                    .to_lowercase()
                    .contains(&query)
            })
            .map(|(index, _)| index)
            .collect();
        let first_hit = matches.last().copied();
        if let Some(search) = self.search.as_mut() {
            search.indexed = Some(query);
            search.matches = matches;
            search.current = first_hit.map(|_| search.matches.len() - 1);
        }
        if let Some(line) = first_hit
            && let Some(session) = self.session_mut(id)
        {
            session.reveal_line(line);
        }
    }

    /// Moves to the previous (older) or next match and scrolls it into view.
    pub fn search_step(&mut self, older: bool) {
        let Some(search) = self.search.as_ref() else {
            return;
        };
        let id = search.terminal;
        let query = search.edit.text.to_lowercase();
        if query.is_empty() {
            return;
        }
        if search.indexed.as_deref() != Some(query.as_str()) {
            #[cfg(unix)]
            if self.request_text(id, crate::history::Action::Find(query.clone(), older)) {
                return;
            }
            let Some(session) = self.session_mut(id) else {
                return;
            };
            let lines = session.all_lines();
            let matches: Vec<usize> = lines
                .iter()
                .enumerate()
                .filter(|(_, cells)| {
                    cells_text(cells, 0, u16::MAX)
                        .to_lowercase()
                        .contains(&query)
                })
                .map(|(index, _)| index)
                .collect();
            if let Some(search) = self.search.as_mut() {
                search.indexed = Some(query);
                search.matches = matches;
                // Start below the newest line so the first step finds the newest match.
                search.current = None;
            }
        }
        let Some(search) = self.search.as_mut() else {
            return;
        };
        if search.matches.is_empty() {
            return;
        }
        let last = search.matches.len() - 1;
        let next = match (search.current, older) {
            (None, _) => last,
            (Some(0), true) => last,
            (Some(i), true) => i - 1,
            (Some(i), false) if i >= last => 0,
            (Some(i), false) => i + 1,
        };
        search.current = Some(next);
        let line = search.matches[next];
        if let Some(session) = self.session_mut(id) {
            session.reveal_line(line);
        }
    }

    /// The query to highlight in terminal `id`, if the find bar is open for it.
    pub fn search_query(&self, id: usize) -> &str {
        match &self.search {
            Some(search) if search.terminal == id => search.edit.text.as_str(),
            _ => "",
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn words_extend_over_paths_and_stop_at_spaces() {
        let cells: Vec<CellText> = "ls /tmp/a.txt now"
            .chars()
            .enumerate()
            .map(|(i, c)| (i as u16, c.to_string()))
            .collect();
        assert_eq!(
            word_bounds(&cells, 5, crate::config::DEFAULT_WORD_CHARS),
            (3, 12)
        );
        assert_eq!(
            word_bounds(&cells, 0, crate::config::DEFAULT_WORD_CHARS),
            (0, 1)
        );
        assert_eq!(
            word_bounds(&cells, 2, crate::config::DEFAULT_WORD_CHARS),
            (2, 2)
        );
    }

    #[test]
    fn wrapped_link_preserves_token_and_obeys_real_newlines() {
        let mut p = retty_vt::Parser::new(8.try_into().unwrap(), 22.try_into().unwrap(), 50);
        let url = "https://localhost:9999/lab/tree?token=abcdef123456#section";
        p.process(format!("地址 {url}\r\nnext").as_bytes());
        for (row, col) in [(0, 5), (1, 12), (2, 3)] {
            assert_eq!(
                link_at_cell(p.screen(), row, col).unwrap().target,
                LinkTarget::Url(url.to_owned())
            );
        }
        assert!(link_at_cell(p.screen(), 3, 1).is_none());
        let mut restored = retty_vt::Parser::new(8.try_into().unwrap(), 22.try_into().unwrap(), 0);
        restored.process(p.screen().state_formatted().as_bytes());
        assert_eq!(
            link_at_cell(restored.screen(), 1, 12).unwrap().target,
            LinkTarget::Url(url.to_owned())
        );
    }

    #[test]
    fn link_hit_testing_respects_wide_cells_and_grid_bounds() {
        let mut p = retty_vt::Parser::new(6.try_into().unwrap(), 40.try_into().unwrap(), 0);
        let url = "https://example.org/文";
        p.process(
            format!("中{url}。\r\n>\r\n)\r\nfile:///tmp/x\r\nmailto:a@example.org").as_bytes(),
        );
        let last = 2 + "https://example.org/".len() as u16;
        for col in [2, last, last + 1] {
            assert_eq!(
                link_at_cell(p.screen(), 0, col).unwrap().target,
                LinkTarget::Url(url.to_owned())
            );
        }
        for (row, col) in [
            (0, 1),
            (0, last + 2),
            (1, 0),
            (2, 0),
            (3, 0),
            (6, 0),
            (0, 40),
        ] {
            assert!(link_at_cell(p.screen(), row, col).is_none());
        }
        assert_eq!(
            link_at_cell(p.screen(), 4, 0).unwrap().target,
            LinkTarget::Url("mailto:a@example.org".to_owned())
        );
    }

    #[test]
    fn http_preview_contains_only_a_normalized_host_and_needed_port() {
        let secret = "https://user:secret@ExAmPle.Org.:443/private?token=abc#fragment";
        assert_eq!(http_host_preview(secret).as_deref(), Some("example.org"));
        for leaked in ["user", "secret", "private", "token", "abc", "fragment"] {
            assert!(!http_host_preview(secret).unwrap().contains(leaked));
        }
        assert_eq!(
            http_host_preview("http://name:password@LOCALHOST:8080/lab").as_deref(),
            Some("localhost:8080")
        );
        assert_eq!(
            http_host_preview("http://example.org:080").as_deref(),
            Some("example.org")
        );
        assert_eq!(
            http_host_preview("http://[::1]:80").as_deref(),
            Some("[::1]")
        );
        assert_eq!(
            http_host_preview("https://[::1]:8443").as_deref(),
            Some("[::1]:8443")
        );
        for url in [
            "mailto:user@example.org",
            "https://user:secret@example.org:bad/path",
            "https://user:secret@example.org:0/path",
            "https://user:secret@/path",
            r"https://real.example\@misleading.example",
            "https://[malformed]/",
            "https://abc%40hidden.example",
            "file:///tmp/private",
        ] {
            assert_eq!(http_host_preview(url), None, "{url}");
        }
        assert_eq!(
            http_host_preview(&format!("https://{}.example", "a".repeat(254))),
            None
        );
    }

    #[test]
    fn clipped_wrap_does_not_open_a_truncated_url() {
        for cols in [16u16, 17] {
            let mut p = retty_vt::Parser::new(2.try_into().unwrap(), cols.try_into().unwrap(), 10);
            p.process(b"first\r\nhttp://localhost:8888/lab");
            assert!(link_at_cell(p.screen(), 0, 0).is_some());
            p.screen_mut().set_scrollback(1);
            assert!(link_at_cell(p.screen(), 1, 0).is_none());
        }
    }
}
