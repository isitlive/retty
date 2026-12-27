//! Side-by-side docked `Terminal + Scratchpad` interaction state and text-summary helpers.

use rune::{Drag, Phase};

pub(crate) const DEFAULT_DOCK_RATIO: f32 = 0.46;
const MIN_DOCK_RATIO: f32 = 0.28;
const MAX_DOCK_RATIO: f32 = 0.68;

/// Ephemeral interaction state for the side-by-side docked Scratchpad divider and focus.
#[derive(Default)]
pub(crate) struct DockState {
    /// Whether keyboard focus & clipboard paste belong to the docked Scratchpad Composer
    /// rather than the live Terminal PTY on the left.
    pub editor_focused: bool,
    pub container_width: f32,
    pub tab_strip_width: f32,
    drag_start: Option<(usize, f32)>,
}

impl DockState {
    pub fn clamp_ratio(ratio: f32) -> f32 {
        ratio.clamp(MIN_DOCK_RATIO, MAX_DOCK_RATIO)
    }

    pub fn remove_session(&mut self, id: usize) {
        if self.drag_start.is_some_and(|(sid, _)| sid == id) {
            self.drag_start = None;
        }
    }

    pub fn resize_divider(&mut self, id: usize, current_ratio: f32, drag: &Drag) -> Option<f32> {
        match drag.phase {
            Phase::Down => {
                self.drag_start = Some((id, Self::clamp_ratio(current_ratio)));
                None
            }
            Phase::Move => {
                let (sid, start_ratio) = self.drag_start?;
                if sid != id || self.container_width <= 1.0 {
                    return None;
                }
                // Dragging the divider right shrinks the right-hand Scratchpad pane.
                Some(Self::clamp_ratio(
                    start_ratio - drag.dx / self.container_width,
                ))
            }
            Phase::Up => {
                let start = self.drag_start.take();
                if let Some((sid, start_ratio)) = start
                    && sid == id
                {
                    if drag.cancelled() {
                        return Some(start_ratio);
                    } else if drag.clicks >= 2 && drag.dx.abs() < 4.0 {
                        return Some(DEFAULT_DOCK_RATIO);
                    }
                }
                None
            }
        }
    }
}

pub(super) fn clean_heading_line(line: &str) -> String {
    let mut s = line.trim();
    loop {
        if let Some(rest) = s.strip_prefix('#') {
            s = rest.trim_start();
        } else if let Some(rest) = s.strip_prefix('>') {
            s = rest.trim_start();
        } else if let Some(rest) = s.strip_prefix("- [ ] ") {
            s = rest.trim_start();
        } else if let Some(rest) = s.strip_prefix("- [x] ") {
            s = rest.trim_start();
        } else if let Some(rest) = s.strip_prefix("- [X] ") {
            s = rest.trim_start();
        } else if let Some(rest) = s.strip_prefix("- ") {
            s = rest.trim_start();
        } else if let Some(rest) = s.strip_prefix("* ") {
            s = rest.trim_start();
        } else {
            break;
        }
    }
    s.trim().to_owned()
}

pub(super) fn summarize_text(text: &str, limit: usize) -> String {
    if let Some(first) = text
        .lines()
        .map(clean_heading_line)
        .find(|line| !line.is_empty())
    {
        return truncate_chars(&first, limit);
    }
    String::new()
}

pub(super) fn truncate_chars(s: &str, limit: usize) -> String {
    let mut chars = s.chars();
    let head: String = chars.by_ref().take(limit).collect();
    if chars.next().is_some() {
        format!("{head}…")
    } else {
        head
    }
}
