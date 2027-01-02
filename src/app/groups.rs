//! Grouping changes only the view. Parked terminals live outside the visible tab order.
use super::*;
use crate::split::{
    Divider, DropEdge, Group, Layout, PaneRect, RATIO_MAX, RATIO_MIN, SplitAxis, SplitNode,
    SplitPreset,
};

impl PageView {
    pub fn group_of(&self, id: usize) -> Option<&Group<usize>> {
        self.groups.iter().find(|g| g.members.contains(&id))
    }

    pub fn active_group(&self) -> Option<&Group<usize>> {
        self.group_of(self.active?)
    }

    fn group_mut(&mut self) -> Option<&mut Group<usize>> {
        let id = self.active?;
        self.groups.iter_mut().find(|g| g.members.contains(&id))
    }

    /// A group occupies the first member's original tab position and remembers focus.
    pub fn units(&self) -> Vec<usize> {
        let mut result = Vec::with_capacity(self.tabs.len());
        for &tab in &self.tabs {
            match self.group_of(tab) {
                Some(g) if !result.contains(&g.focus) => result.push(g.focus),
                None => result.push(tab),
                _ => {}
            }
        }
        result
    }

    pub(super) fn visible_ids(&self, width: f32, height: f32) -> &[usize] {
        match self.active_group() {
            Some(g) if g.fits(width, height) => &g.members,
            _ => self.active.as_slice(),
        }
    }

    pub(super) fn focus(&mut self, id: usize) {
        self.active = Some(id);
        if let Some(group) = self.group_mut() {
            group.focus = id;
        }
    }

    pub(crate) fn remove_terminal(&mut self, id: usize) {
        let Some(index) = self.tabs.iter().position(|&tab| tab == id) else {
            return;
        };
        self.tabs.remove(index);
        let mut next = None;
        if let Some(group) = self.groups.iter_mut().find(|g| g.members.contains(&id)) {
            group.remove(id);
            next = group.members.first().map(|_| group.focus);
            self.groups.retain(|g| g.members.len() >= 2);
        }
        if self.active == Some(id) {
            self.active = next.or_else(|| {
                let tab = *self.tabs.get(index.saturating_sub(1))?;
                Some(self.group_of(tab).map_or(tab, |g| g.focus))
            });
        }
    }
}

impl AppState {
    pub fn visible_ids_for(&self, width: f32, height: f32) -> &[usize] {
        self.current_view()
            .map_or(&[], |v| v.visible_ids(width, height))
    }

    pub fn visible_ids(&self) -> &[usize] {
        self.visible_ids_for(self.main_width, self.main_height)
    }

    pub fn focused_slot(&self) -> usize {
        self.visible_ids()
            .iter()
            .position(|id| Some(*id) == self.focused_id())
            .unwrap_or(0)
    }

    pub fn active_group(&self) -> Option<&Group<usize>> {
        self.current_view()?.active_group()
    }

    pub fn activate_terminal(&mut self, id: usize) {
        let (activate, had_previous, was_viewing_board) = {
            let Some(view) = self.pages.get(&self.config.active_page_id) else {
                return;
            };
            if !view.tabs.contains(&id) {
                return;
            }
            (
                view.active != Some(id),
                view.active.is_some(),
                view.viewing_board,
            )
        };
        if activate || was_viewing_board {
            self.cancel_ime();
            self.mouse_report = None;
            self.wheel_accum = 0.;
            if let Some(view) = self.pages.get_mut(&self.config.active_page_id) {
                view.viewing_board = false;
                if activate {
                    view.focus(id);
                }
            }
            if activate && had_previous {
                self.trigger_switch_flash(id);
            }
            if activate {
                self.save();
            }
        }
        self.focus_requested = true;
    }

    pub fn focus_slot(&mut self, slot: usize) {
        if let Some(&id) = self.visible_ids().get(slot)
            && Some(id) != self.focused_id()
        {
            self.activate_terminal(id);
        }
    }

    pub fn cycle_terminal(&mut self, step: isize) {
        let board_enabled = self.workspace_blackboard_enabled(&self.config.active_page_id);
        let viewing_board = self.viewing_board();
        let Some(view) = self.current_view() else {
            if board_enabled {
                self.open_board_tab();
            }
            return;
        };
        let units = view.units();
        if board_enabled {
            let total = units.len() + 1;
            let cur = if viewing_board {
                0
            } else {
                units
                    .iter()
                    .position(|&tab| Some(tab) == view.active)
                    .map_or(0, |i| i + 1)
            };
            let next = (cur as isize + step).rem_euclid(total as isize) as usize;
            if next == 0 {
                self.open_board_tab();
            } else {
                self.activate_terminal(units[next - 1]);
            }
            return;
        }
        let Some(i) = units.iter().position(|&tab| Some(tab) == view.active) else {
            return;
        };
        self.activate_terminal(
            units[(i as isize + step).rem_euclid(units.len() as isize) as usize],
        );
    }

    pub fn activate_index(&mut self, index: usize) {
        if self.workspace_blackboard_enabled(&self.config.active_page_id) {
            if index == 0 {
                self.open_board_tab();
                return;
            }
            if let Some(id) = self
                .current_view()
                .and_then(|v| v.units().get(index - 1).copied())
            {
                self.activate_terminal(id);
            }
            return;
        }
        if let Some(id) = self
            .current_view()
            .and_then(|v| v.units().get(index).copied())
        {
            self.activate_terminal(id);
        }
    }

    pub fn dissolve(&mut self, id: usize) {
        if let Some(view) = self.pages.get_mut(&self.config.active_page_id)
            && let Some(index) = view.groups.iter().position(|g| g.members.contains(&id))
        {
            view.groups.remove(index);
            self.close_panel();
            self.save();
        }
    }

    /// Removes only `id` from its split group, returning it to a standalone tab without closing its PTY.
    /// Dissolves the group if fewer than two members remain.
    pub fn remove_from_split(&mut self, id: usize) {
        let Some(view) = self.pages.get_mut(&self.config.active_page_id) else {
            return;
        };
        let Some(index) = view.groups.iter().position(|g| g.members.contains(&id)) else {
            return;
        };
        if view.groups[index].members.len() <= 2 {
            view.groups.remove(index);
        } else {
            view.groups[index].remove(id);
            if view.active == Some(id) {
                view.active = Some(view.groups[index].focus);
            }
        }
        self.close_panel();
        self.save();
    }

    /// 1-key direct horizontal split (spawns a new terminal side-by-side to the right).
    pub fn split_right(&mut self) {
        self.split_direct(false);
    }

    /// 1-key direct vertical split (spawns a new terminal stacked below).
    pub fn split_down(&mut self) {
        self.split_direct(true);
    }

    fn split_direct(&mut self, down: bool) {
        if !matches!(self.panel, Panel::None) {
            self.close_panel();
        }
        if let Some(view) = self.pages.get_mut(&self.config.active_page_id) {
            view.viewing_board = false;
        }
        let Some(focused) = self.current_view().and_then(|v| v.active) else {
            self.add_terminal();
            return;
        };
        let page = self.active_page_id();
        let size = self
            .grid
            .first()
            .copied()
            .unwrap_or((INITIAL_ROWS, INITIAL_COLS));
        let new_id = match self.spawn_terminal(&page, size, StartDirectory::Current) {
            Ok(id) => id,
            Err(error) => {
                self.warn(error);
                return;
            }
        };
        let Some(view) = self.pages.get_mut(&page) else {
            return;
        };
        let insert_tab_at = view
            .tabs
            .iter()
            .position(|&t| t == focused)
            .map_or(view.tabs.len(), |i| i + 1);
        view.tabs.insert(insert_tab_at, new_id);
        if let Some(group) = view
            .groups
            .iter_mut()
            .find(|g| g.members.contains(&focused))
        {
            let edge = if down {
                DropEdge::Bottom
            } else {
                DropEdge::Right
            };
            if let Some(tree) = group.resolved_tree() {
                let next = tree.insert_at(focused, edge, new_id);
                if (group.layout == Layout::Rows && !down)
                    || (group.layout == Layout::Columns && down)
                {
                    group.layout = Layout::Grid;
                }
                group.zoomed = false;
                group.focus = new_id;
                group.set_tree(next);
            } else {
                let pos = group
                    .members
                    .iter()
                    .position(|&m| m == focused)
                    .map_or(group.members.len(), |i| i + 1);
                group.members.insert(pos, new_id);
                if (group.layout == Layout::Rows && !down)
                    || (group.layout == Layout::Columns && down)
                {
                    group.layout = Layout::Grid;
                }
                group.sizes = crate::split::Sizes::default();
                group.zoomed = false;
                group.focus = new_id;
            }
        } else {
            let layout = if down { Layout::Rows } else { Layout::Columns };
            view.groups
                .push(Group::new(vec![focused, new_id], new_id, layout));
        }
        self.activate_terminal(new_id);
    }

    pub fn toggle_zoom(&mut self, id: usize) {
        let zoomed = if let Some(view) = self.pages.get_mut(&self.config.active_page_id)
            && let Some(group) = view.group_mut().filter(|g| g.members.contains(&id))
        {
            group.zoomed = !group.zoomed;
            let z = group.zoomed;
            view.focus(id);
            Some(z)
        } else {
            None
        };
        if let Some(zoomed) = zoomed {
            self.cancel_ime();
            self.focus_requested = true;
            self.trigger_switch_flash(id);
            self.inform(if zoomed {
                tr!("split.zoomed")
            } else {
                tr!("split.restored")
            });
            self.save();
        }
    }

    /// Moves a tab (or its entire split group) one visible tab slot left (`-1`) or right (`+1`),
    /// respecting the pinned/unpinned boundary.
    pub fn move_tab_unit(&mut self, id: usize, dir: isize) -> bool {
        if dir == 0 {
            return false;
        }
        let Some(view) = self.pages.get(&self.config.active_page_id) else {
            return false;
        };
        let unit_id = view.group_of(id).map_or(id, |g| g.focus);
        let units = view.units();
        let Some(pos) = units.iter().position(|&u| u == unit_id) else {
            return false;
        };
        let Some(next_pos) = pos.checked_add_signed(dir) else {
            return false;
        };
        if next_pos >= units.len() {
            return false;
        }
        if self.tab_group_pinned(units[pos]) != self.tab_group_pinned(units[next_pos]) {
            return false;
        }
        let Some(view) = self.pages.get_mut(&self.config.active_page_id) else {
            return false;
        };
        let mut blocks: Vec<Vec<usize>> = units
            .iter()
            .map(|&u| {
                if let Some(group) = view.group_of(u) {
                    view.tabs
                        .iter()
                        .copied()
                        .filter(|t| group.members.contains(t))
                        .collect()
                } else {
                    vec![u]
                }
            })
            .collect();
        blocks.swap(pos, next_pos);
        view.tabs = blocks.into_iter().flatten().collect();
        true
    }

    /// Reorders a terminal up (`-1`) or down (`+1`) among its visible non-dormant siblings inside
    /// `page_id`, reading live order from `view.tabs` and preserving the pinned/unpinned partition.
    pub fn move_terminal_in_page(&mut self, page_id: &str, id: usize, dir: isize) -> bool {
        if dir == 0 {
            return false;
        }
        let is_visible = |sid: usize| {
            self.session(sid)
                .is_some_and(|s| !matches!(s.status(), SessionStatus::Dormant))
        };
        let pin_self = self
            .pages
            .get(page_id)
            .is_some_and(|view| view.tab_meta.get(&id).is_some_and(|meta| meta.pinned));
        let visible_indices: Vec<usize> = self
            .pages
            .get(page_id)
            .map(|view| {
                view.tabs
                    .iter()
                    .enumerate()
                    .filter(|&(_, &sid)| {
                        is_visible(sid)
                            && view.tab_meta.get(&sid).is_some_and(|meta| meta.pinned) == pin_self
                    })
                    .map(|(i, _)| i)
                    .collect()
            })
            .unwrap_or_default();
        let Some(view) = self.pages.get_mut(page_id) else {
            return false;
        };
        let Some(pos) = visible_indices.iter().position(|&i| view.tabs[i] == id) else {
            return false;
        };
        let Some(target_pos) = pos.checked_add_signed(dir) else {
            return false;
        };
        let Some(&idx_b) = visible_indices.get(target_pos) else {
            return false;
        };
        let idx_a = visible_indices[pos];
        if idx_a == idx_b {
            return false;
        }
        view.tabs.swap(idx_a, idx_b);
        true
    }

    /// Computes the live split drop target and highlight rectangle `[x, y, w, h]` (in `panes`
    /// local coordinates) for either an active pane-header drag or a top-bar standalone tab drag.
    ///
    /// One predictable rule governs every layout size:
    /// - Outer perimeter edges (when >= 2 panes exist) slice across the entire page.
    /// - Target pane center swaps panes (when dragging an existing pane).
    /// - Target pane 4 edges split only that pane locally.
    pub(crate) fn active_split_drop_target(
        &self,
    ) -> Option<(usize, crate::app::SplitDropTarget, [f32; 4])> {
        if self.viewing_board() {
            return None;
        }
        let view = self.current_view()?;
        let (source_id, wx, wy, from_pane) = if let Some(p) = self.pane_drag.filter(|p| p.active) {
            if !view.tabs.contains(&p.source_id) {
                return None;
            }
            (p.source_id, p.window_x, p.window_y, true)
        } else {
            let d = self.tab_drag.as_ref()?;
            if d.reordered || d.split_pull() <= crate::ui::TAB_DROP_DISTANCE {
                return None;
            }
            if !view.tabs.contains(&d.terminal) || view.group_of(d.terminal).is_some() {
                return None;
            }
            let has_partner = view.active.is_some_and(|t| t != d.terminal) || view.tabs.len() == 2;
            if !has_partner {
                return None;
            }
            (d.terminal, d.window_x, d.window_y, false)
        };

        let main_w = self.main_width.max(1.);
        let main_h = self.main_height.max(1.);
        let (origin_x, origin_y) = if self.main_origin[0] > 0. || self.main_origin[1] > 0. {
            (self.main_origin[0], self.main_origin[1])
        } else {
            let main_left = (self.window_width - self.main_width).max(0.) * 0.5;
            let win_h = self
                .window_height
                .unwrap_or(self.main_height + crate::ui::TITLEBAR_HEIGHT);
            let main_top = (win_h - self.main_height).max(0.);
            (main_left, main_top)
        };
        let raw_x = wx - origin_x;
        let raw_y = wy - origin_y;
        if raw_y < -8.0 || raw_x < -20.0 || raw_x > main_w + 20.0 || raw_y > main_h + 20.0 {
            return None;
        }
        let x = raw_x.clamp(0., main_w);
        let y = raw_y.clamp(0., main_h);

        let mut rects: Vec<PaneRect<usize>> = Vec::new();
        if let Some(group) = view.active_group().filter(|g| g.fits(main_w, main_h)) {
            if let Some(tree) = group.resolved_tree() {
                tree.compute_rects([0., 0., main_w, main_h], crate::ui::SPLIT_GAP, &mut rects);
            }
        } else if !from_pane {
            let other = view.active.filter(|&t| t != source_id).or_else(|| {
                (view.tabs.len() == 2)
                    .then(|| view.tabs.iter().copied().find(|&t| t != source_id))
                    .flatten()
            })?;
            rects.push(PaneRect {
                id: other,
                rect: [0., 0., main_w, main_h],
            });
        }
        if rects.is_empty() {
            return None;
        }

        // Outer full-span edges when >= 2 panes are already visible.
        if rects.len() >= 2 {
            let outer_x = (main_w * 0.075).clamp(24., 46.);
            let outer_y = (main_h * 0.085).clamp(22., 42.);
            let mut candidates: Vec<(f32, DropEdge)> = Vec::new();
            if x < outer_x {
                candidates.push((x / outer_x, DropEdge::Left));
            }
            if main_w - x < outer_x {
                candidates.push(((main_w - x) / outer_x, DropEdge::Right));
            }
            if y < outer_y {
                candidates.push((y / outer_y, DropEdge::Top));
            }
            if main_h - y < outer_y {
                candidates.push(((main_h - y) / outer_y, DropEdge::Bottom));
            }
            if let Some((_, edge)) = candidates.into_iter().min_by(|a, b| a.0.total_cmp(&b.0)) {
                let inset = 6.0;
                let preview = match edge {
                    DropEdge::Left => [
                        inset,
                        inset,
                        (main_w * 0.36).max(80.),
                        (main_h - inset * 2.).max(40.),
                    ],
                    DropEdge::Right => {
                        let w = (main_w * 0.36).max(80.);
                        [
                            (main_w - w - inset).max(inset),
                            inset,
                            w,
                            (main_h - inset * 2.).max(40.),
                        ]
                    }
                    DropEdge::Top => [
                        inset,
                        inset,
                        (main_w - inset * 2.).max(40.),
                        (main_h * 0.36).max(70.),
                    ],
                    DropEdge::Bottom | DropEdge::Center => {
                        let h = (main_h * 0.36).max(70.);
                        [
                            inset,
                            (main_h - h - inset).max(inset),
                            (main_w - inset * 2.).max(40.),
                            h,
                        ]
                    }
                };
                return Some((
                    source_id,
                    crate::app::SplitDropTarget::Outer { edge },
                    preview,
                ));
            }
        }

        // Hit-test the specific pane under the pointer (falling back to closest pane across gaps).
        let target = rects
            .iter()
            .find(|p| {
                x >= p.rect[0]
                    && x <= p.rect[0] + p.rect[2]
                    && y >= p.rect[1]
                    && y <= p.rect[1] + p.rect[3]
            })
            .or_else(|| {
                rects.iter().min_by(|a, b| {
                    let dist = |r: [f32; 4]| {
                        let dx = (r[0] - x).max(0.).max(x - (r[0] + r[2]));
                        let dy = (r[1] - y).max(0.).max(y - (r[1] + r[3]));
                        dx * dx + dy * dy
                    };
                    dist(a.rect).total_cmp(&dist(b.rect))
                })
            })?;
        if target.id == source_id {
            return None;
        }
        let [rx, ry, rw, rh] = target.rect;
        let nx = ((x - rx) / rw.max(1.)).clamp(0., 1.);
        let ny = ((y - ry) / rh.max(1.)).clamp(0., 1.);

        if from_pane && (0.26..=0.74).contains(&nx) && (0.26..=0.74).contains(&ny) {
            let preview = [rx + 4., ry + 4., (rw - 8.).max(24.), (rh - 8.).max(24.)];
            return Some((
                source_id,
                crate::app::SplitDropTarget::Pane {
                    target_id: target.id,
                    edge: DropEdge::Center,
                },
                preview,
            ));
        }

        let edges = [
            (nx, DropEdge::Left),
            (1.0 - nx, DropEdge::Right),
            (ny, DropEdge::Top),
            (1.0 - ny, DropEdge::Bottom),
        ];
        let edge = edges
            .into_iter()
            .min_by(|a, b| a.0.total_cmp(&b.0))
            .map(|(_, e)| e)
            .unwrap_or(DropEdge::Right);
        let inset = 4.0;
        let preview = match edge {
            DropEdge::Left => [
                rx + inset,
                ry + inset,
                (rw * 0.5 - inset * 1.5).max(24.),
                (rh - inset * 2.).max(24.),
            ],
            DropEdge::Right | DropEdge::Center => [
                rx + rw * 0.5 + inset * 0.5,
                ry + inset,
                (rw * 0.5 - inset * 1.5).max(24.),
                (rh - inset * 2.).max(24.),
            ],
            DropEdge::Top => [
                rx + inset,
                ry + inset,
                (rw - inset * 2.).max(24.),
                (rh * 0.5 - inset * 1.5).max(24.),
            ],
            DropEdge::Bottom => [
                rx + inset,
                ry + rh * 0.5 + inset * 0.5,
                (rw - inset * 2.).max(24.),
                (rh * 0.5 - inset * 1.5).max(24.),
            ],
        };
        Some((
            source_id,
            crate::app::SplitDropTarget::Pane {
                target_id: target.id,
                edge,
            },
            preview,
        ))
    }

    /// Commits a direct drag-drop of either an in-page pane header or a top-bar standalone tab.
    pub fn apply_split_drop(&mut self, source_id: usize, target: crate::app::SplitDropTarget) {
        let Some(view) = self.pages.get_mut(&self.config.active_page_id) else {
            return;
        };
        if !view.tabs.contains(&source_id) {
            return;
        }
        if let Some(group) = view.group_mut() {
            let Some(tree) = group.resolved_tree() else {
                return;
            };
            if group.members.contains(&source_id) {
                match target {
                    crate::app::SplitDropTarget::Pane {
                        target_id,
                        edge: DropEdge::Center,
                    } => {
                        if target_id == source_id || !tree.contains(target_id) {
                            return;
                        }
                        let mut next = tree;
                        next.swap(source_id, target_id);
                        group.set_tree(next);
                    }
                    crate::app::SplitDropTarget::Pane { target_id, edge } => {
                        if target_id == source_id || !tree.contains(target_id) {
                            return;
                        }
                        let Some(stripped) = tree.remove(source_id) else {
                            return;
                        };
                        let next = stripped.insert_at(target_id, edge, source_id);
                        group.layout = Layout::Grid;
                        group.set_tree(next);
                    }
                    crate::app::SplitDropTarget::Outer { edge } => {
                        let Some(stripped) = tree.remove(source_id) else {
                            return;
                        };
                        let next = stripped.insert_root(edge, source_id);
                        group.layout = Layout::Grid;
                        group.set_tree(next);
                    }
                }
            } else {
                // Standalone tab dropped onto an active split group.
                let next = match target {
                    crate::app::SplitDropTarget::Pane { target_id, edge } => {
                        if tree.contains(target_id) {
                            tree.insert_at(target_id, edge, source_id)
                        } else {
                            tree.insert_root(edge, source_id)
                        }
                    }
                    crate::app::SplitDropTarget::Outer { edge } => {
                        tree.insert_root(edge, source_id)
                    }
                };
                group.layout = Layout::Grid;
                group.set_tree(next);
            }
            group.zoomed = false;
            group.focus = source_id;
            view.active = Some(source_id);
            self.focus_requested = true;
            self.save();
            return;
        }

        // Single standalone pane + dragged standalone tab -> create new split page.
        let (other, edge) = match target {
            crate::app::SplitDropTarget::Pane { target_id, edge } if target_id != source_id => {
                (target_id, edge)
            }
            crate::app::SplitDropTarget::Outer { edge }
            | crate::app::SplitDropTarget::Pane { edge, .. } => {
                let Some(other) = view.active.filter(|&t| t != source_id).or_else(|| {
                    (view.tabs.len() == 2)
                        .then(|| view.tabs.iter().copied().find(|&t| t != source_id))
                        .flatten()
                }) else {
                    return;
                };
                (other, edge)
            }
        };
        let tree = SplitNode::leaf(other).insert_at(other, edge, source_id);
        let layout = match edge {
            DropEdge::Top | DropEdge::Bottom => Layout::Rows,
            _ => Layout::Columns,
        };
        let mut group = Group::new(tree.leaves(), source_id, layout);
        group.set_tree(tree);
        view.groups.push(group);
        view.active = Some(source_id);
        self.focus_requested = true;
        self.save();
    }

    /// Toggles the anchored top-bar split composer popover.
    pub fn toggle_split_composer(&mut self) {
        if matches!(self.panel, Panel::SplitComposer) {
            self.close_panel();
        } else {
            self.open_split_composer();
        }
    }

    pub fn open_split_composer(&mut self) {
        if self.machine_home.is_some() {
            return;
        }
        self.cancel_ime();
        self.control_modal = None;
        self.panel = Panel::SplitComposer;
    }

    pub fn apply_split_preset(&mut self, preset: SplitPreset) {
        let Some(view) = self.pages.get_mut(&self.config.active_page_id) else {
            return;
        };
        view.viewing_board = false;
        let Some(group) = view.group_mut() else {
            return;
        };
        group.apply_preset(preset);
        self.save();
    }

    #[allow(dead_code)]
    pub fn set_split_layout(&mut self, layout: Layout) {
        let preset = match layout {
            Layout::Columns => SplitPreset::Columns,
            Layout::Rows => SplitPreset::Rows,
            Layout::Grid => SplitPreset::Grid,
        };
        self.apply_split_preset(preset);
    }

    /// Switches focus to split page `index` within the current Workspace while keeping
    /// the split composer open so the user can inspect or edit multiple split pages smoothly.
    pub fn focus_split_group(&mut self, index: usize) {
        let Some(target) = self
            .current_view()
            .and_then(|v| v.groups.get(index))
            .map(|g| g.focus)
        else {
            return;
        };
        self.activate_terminal(target);
    }

    /// Creates an additional split page inside the current Workspace without creating any
    /// nested sub-workspace: pairs two unassigned standalone terminals if available, or spawns
    /// the missing companion(s) directly inside this Workspace.
    pub fn create_split_page(&mut self) {
        let page = self.active_page_id();
        let unassigned: Vec<usize> = self
            .pages
            .get(&page)
            .map(|v| {
                v.tabs
                    .iter()
                    .copied()
                    .filter(|&id| v.group_of(id).is_none())
                    .collect()
            })
            .unwrap_or_default();
        let size = self
            .grid
            .first()
            .copied()
            .unwrap_or((INITIAL_ROWS, INITIAL_COLS));
        let pair = match unassigned.as_slice() {
            [a, b, ..] => (*a, *b),
            [a] => {
                let Ok(b) = self.spawn_terminal(&page, size, StartDirectory::Current) else {
                    return;
                };
                if let Some(view) = self.pages.get_mut(&page) {
                    view.tabs.push(b);
                }
                (*a, b)
            }
            [] => {
                let Ok(a) = self.spawn_terminal(&page, size, StartDirectory::Current) else {
                    return;
                };
                let Ok(b) = self.spawn_terminal(&page, size, StartDirectory::Current) else {
                    return;
                };
                if let Some(view) = self.pages.get_mut(&page) {
                    view.tabs.push(a);
                    view.tabs.push(b);
                }
                (a, b)
            }
        };
        if let Some(view) = self.pages.get_mut(&page) {
            view.viewing_board = false;
            view.groups.push(Group::from_preset(
                vec![pair.0, pair.1],
                pair.0,
                SplitPreset::Columns,
            ));
            view.active = Some(pair.0);
        }
        self.focus_requested = true;
        self.save();
    }

    /// Checks or unchecks a terminal in the active split group without closing its PTY.
    pub fn toggle_split_member(&mut self, id: usize) {
        let Some(view) = self.pages.get_mut(&self.config.active_page_id) else {
            return;
        };
        if !view.tabs.contains(&id) {
            return;
        }
        view.viewing_board = false;
        let active = view.active;
        let active_group_idx =
            active.and_then(|cur| view.groups.iter().position(|g| g.members.contains(&cur)));

        if let Some(g_idx) = active_group_idx {
            if view.groups[g_idx].members.contains(&id) {
                if view.groups[g_idx].members.len() <= 2 {
                    let keep = view.groups[g_idx]
                        .members
                        .iter()
                        .copied()
                        .find(|&m| m != id)
                        .unwrap_or(id);
                    view.groups.remove(g_idx);
                    view.active = Some(keep);
                } else {
                    view.groups[g_idx].remove(id);
                    view.groups[g_idx].zoomed = false;
                    if view.active == Some(id) {
                        view.active = Some(view.groups[g_idx].focus);
                    }
                }
            } else {
                // Detach from any other inactive group on this workspace before joining.
                for (idx, g) in view.groups.iter_mut().enumerate() {
                    if idx != g_idx && g.members.contains(&id) {
                        g.remove(id);
                    }
                }
                let focus_after = view.groups[g_idx].focus;
                if let Some(tree) = view.groups[g_idx].resolved_tree() {
                    let count = view.groups[g_idx].members.len();
                    let next = if count == 2 {
                        let anchor = *view.groups[g_idx].members.last().unwrap_or(&focus_after);
                        let edge = match tree {
                            SplitNode::Split {
                                axis: SplitAxis::Vertical,
                                ..
                            } => DropEdge::Right,
                            _ => DropEdge::Bottom,
                        };
                        tree.insert_at(anchor, edge, id)
                    } else {
                        tree.insert_at(focus_after, DropEdge::Right, id)
                    };
                    view.groups[g_idx].layout = Layout::Grid;
                    view.groups[g_idx].set_tree(next);
                } else {
                    view.groups[g_idx].members.push(id);
                    view.groups[g_idx].sizes = crate::split::Sizes::default();
                }
                view.groups[g_idx].zoomed = false;
                view.groups[g_idx].focus = focus_after;
                view.groups.retain(|g| g.members.len() >= 2);
            }
            self.save();
            return;
        }

        // Currently on a single standalone terminal: combine with `id`.
        let Some(focused) = active else {
            return;
        };
        if focused == id {
            return;
        }
        for g in &mut view.groups {
            if g.members.contains(&id) {
                g.remove(id);
            }
        }
        view.groups.retain(|g| g.members.len() >= 2);
        view.groups
            .push(Group::new(vec![focused, id], focused, Layout::Columns));
        view.active = Some(focused);
        self.save();
    }

    /// Reorders a member earlier (`-1`) or later (`+1`) inside the active split group
    /// by swapping leaf positions in place so the user's split structure stays intact.
    pub fn move_split_member(&mut self, id: usize, delta: isize) {
        if delta == 0 {
            return;
        }
        let Some(group) = self
            .pages
            .get_mut(&self.config.active_page_id)
            .and_then(PageView::group_mut)
        else {
            return;
        };
        let Some(pos) = group.members.iter().position(|&m| m == id) else {
            return;
        };
        let Some(next) = pos.checked_add_signed(delta) else {
            return;
        };
        if next >= group.members.len() {
            return;
        }
        let other = group.members[next];
        if let Some(mut tree) = group.resolved_tree() {
            tree.swap(id, other);
            group.set_tree(tree);
        } else {
            group.members.swap(pos, next);
            group.sizes = crate::split::Sizes::default();
        }
        self.save();
    }

    /// Resets divider weights evenly and exits zoom on the active split group.
    pub fn equalize_split(&mut self) {
        let Some(group) = self
            .pages
            .get_mut(&self.config.active_page_id)
            .and_then(PageView::group_mut)
        else {
            return;
        };
        group.equalize();
        self.save();
    }

    /// Used by deterministic screenshot scenes and session fixtures.
    pub fn open_right(&mut self) {
        self.split_right();
    }

    /// Drags or double-clicks any divider inside the active BSP split tree.
    pub fn resize_tree_split(&mut self, path: Vec<u8>, span_px: f32, drag: &rune::Drag) {
        let Some(group) = self
            .pages
            .get_mut(&self.config.active_page_id)
            .and_then(PageView::group_mut)
        else {
            return;
        };
        match drag.phase {
            rune::Phase::Down => {
                self.tree_divider_start = group.resize_tree_start(path, span_px);
            }
            rune::Phase::Move => {
                if let Some(start) = self.tree_divider_start.as_ref().filter(|s| s.path == path) {
                    let delta = match start.axis {
                        SplitAxis::Horizontal => drag.dx,
                        SplitAxis::Vertical => drag.dy,
                    };
                    start.apply(group, delta);
                }
            }
            rune::Phase::Up => {
                if let Some(start) = self.tree_divider_start.take().filter(|s| s.path == path) {
                    let delta = match start.axis {
                        SplitAxis::Horizontal => drag.dx,
                        SplitAxis::Vertical => drag.dy,
                    };
                    if drag.cancelled() {
                        start.restore(group);
                    } else if drag.clicks >= 2 && delta.abs() < 4. {
                        start.reset(group);
                    }
                }
                self.save();
            }
        }
    }

    #[allow(dead_code)]
    pub fn resize_split(&mut self, divider: Divider, drag: &rune::Drag) {
        let Some(group) = self
            .pages
            .get_mut(&self.config.active_page_id)
            .and_then(PageView::group_mut)
        else {
            return;
        };
        let (extent, delta) = if divider.vertical() {
            (self.main_width, drag.dx)
        } else {
            (self.main_height, drag.dy)
        };
        match drag.phase {
            rune::Phase::Down => self.divider_start = Some(group.resize_start(divider, extent)),
            rune::Phase::Move => {
                if let Some(start) = self.divider_start.filter(|s| s.divider == divider) {
                    start.apply(&mut group.sizes, delta)
                }
            }
            rune::Phase::Up => {
                if let Some(start) = self.divider_start.take().filter(|s| s.divider == divider) {
                    if drag.cancelled() {
                        start.restore(&mut group.sizes)
                    } else if drag.clicks >= 2 && delta.abs() < 4. {
                        start.reset(&mut group.sizes)
                    }
                }
                self.save();
            }
        }
    }

    /// Modified left/right/up/down navigate or resize panes directly on the BSP tree.
    /// Plain arrows always reach the running program.
    pub(super) fn pane_navigation(&mut self, event: &KeyEvent) -> bool {
        if !event.mods.cmd || !event.mods.shift {
            return false;
        }
        let (forward, vertical) = match event.key {
            Key::Left => (false, false),
            Key::Right => (true, false),
            Key::Up => (false, true),
            Key::Down => (true, true),
            _ => return false,
        };
        let Some(group) = self
            .pages
            .get_mut(&self.config.active_page_id)
            .and_then(PageView::group_mut)
        else {
            return false;
        };
        let Some(mut tree) = group.resolved_tree() else {
            return false;
        };
        let focused = group.focus;
        if event.mods.alt {
            let target_axis = if vertical {
                SplitAxis::Vertical
            } else {
                SplitAxis::Horizontal
            };
            fn find_ancestor_path(
                node: &SplitNode<usize>,
                target_id: usize,
                axis: SplitAxis,
                cur: &mut Vec<u8>,
            ) -> Option<Vec<u8>> {
                match node {
                    SplitNode::Leaf { .. } => None,
                    SplitNode::Split {
                        axis: node_axis,
                        first,
                        second,
                        ..
                    } => {
                        let in_first = first.contains(target_id);
                        let in_second = !in_first && second.contains(target_id);
                        if !in_first && !in_second {
                            return None;
                        }
                        let branch = if in_first { 0 } else { 1 };
                        cur.push(branch);
                        let deeper = find_ancestor_path(
                            if in_first { first } else { second },
                            target_id,
                            axis,
                            cur,
                        );
                        cur.pop();
                        deeper.or_else(|| (*node_axis == axis).then(|| cur.clone()))
                    }
                }
            }
            let mut scratch = Vec::new();
            let Some(path) = find_ancestor_path(&tree, focused, target_axis, &mut scratch) else {
                return false;
            };
            if let Some(SplitNode::Split { ratio, .. }) = tree.node_at_mut(&path) {
                let step = if forward { 50i32 } else { -50i32 };
                *ratio = (i32::from(*ratio) + step)
                    .clamp(i32::from(RATIO_MIN), i32::from(RATIO_MAX))
                    as u16;
                group.set_tree(tree);
                self.save();
                return true;
            }
            return false;
        }

        // Spatial neighbor selection (falls back to leaf reading order on Left/Right).
        let mut rects = Vec::new();
        tree.compute_rects(
            [
                0.,
                0.,
                self.main_width.max(400.),
                self.main_height.max(300.),
            ],
            crate::ui::SPLIT_GAP,
            &mut rects,
        );
        if let Some(cur) = rects.iter().find(|r| r.id == focused) {
            let cx = cur.rect[0] + cur.rect[2] * 0.5;
            let cy = cur.rect[1] + cur.rect[3] * 0.5;
            let best = rects
                .iter()
                .filter(|r| r.id != focused)
                .filter(|r| {
                    let rx = r.rect[0] + r.rect[2] * 0.5;
                    let ry = r.rect[1] + r.rect[3] * 0.5;
                    if vertical {
                        if forward { ry > cy + 4. } else { ry < cy - 4. }
                    } else if forward {
                        rx > cx + 4.
                    } else {
                        rx < cx - 4.
                    }
                })
                .min_by(|a, b| {
                    let score = |r: &PaneRect<usize>| {
                        let dx = (r.rect[0] + r.rect[2] * 0.5 - cx).abs();
                        let dy = (r.rect[1] + r.rect[3] * 0.5 - cy).abs();
                        if vertical {
                            dy + dx * 2.5
                        } else {
                            dx + dy * 2.5
                        }
                    };
                    score(a).total_cmp(&score(b))
                });
            if let Some(neighbor) = best {
                let id = neighbor.id;
                self.activate_terminal(id);
                return true;
            }
        }
        if !vertical
            && let Some(i) = group.members.iter().position(|&id| id == focused)
            && group.members.len() >= 2
        {
            let next = if forward {
                (i + 1).min(group.members.len() - 1)
            } else {
                i.saturating_sub(1)
            };
            let id = group.members[next];
            self.activate_terminal(id);
            return true;
        }
        false
    }
}
