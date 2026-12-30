//! A split page is a pure, reversible view of a set of named terminals within a Workspace.
//!
//! Internally every split page is represented as a recursive binary space-partitioning
//! tree ([`SplitNode`]). Each internal node splits its region either horizontally
//! (`Left | Right`) or vertically (`Top / Bottom`) at an integer permille `ratio`
//! (`150..=850`, default `500`). This single composable rule naturally generalizes from
//! 2 panes to 3 (`LeftMain`, `RightMain`, `TopMain`, `BottomMain`, `Columns`), 4 (`Grid`),
//! and arbitrary nested layouts while keeping terminal ownership strictly on the Workspace.

use std::ops::Range;

use serde::{Deserialize, Serialize};

pub const MIN_WIDTH: f32 = 208.;
pub const MIN_HEIGHT: f32 = 118.;
const UNIT: u32 = 1000;
pub const RATIO_HALF: u16 = 500;
pub const RATIO_MIN: u16 = 180;
pub const RATIO_MAX: u16 = 820;

/// Legacy layout enum retained for backwards-compatible persistence and simple constructors.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Layout {
    Columns,
    Rows,
    #[default]
    #[serde(other)]
    Grid,
}

impl Layout {
    pub fn columns(self, count: usize) -> usize {
        match self {
            Self::Columns => count,
            Self::Rows => usize::from(count != 0),
            Self::Grid => (count as f64).sqrt().ceil() as usize,
        }
    }

    /// Column-major order. Three tabs place the first on the left with two on its right.
    pub fn ranges(self, count: usize) -> impl ExactSizeIterator<Item = Range<usize>> {
        let cols = self.columns(count);
        (0..cols).map(move |c| c * count / cols..(c + 1) * count / cols)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SplitAxis {
    /// Side-by-side (`first | second`).
    Horizontal,
    /// Stacked (`first / second`).
    Vertical,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DropEdge {
    Left,
    Right,
    Top,
    Bottom,
    Center,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SplitPreset {
    Columns,
    Rows,
    LeftMain,
    RightMain,
    TopMain,
    BottomMain,
    Grid,
}

impl SplitPreset {
    /// Graphical layout presets tailored to the active split page's terminal count.
    pub fn for_count(count: usize) -> &'static [Self] {
        match count {
            0..=2 => &[Self::Columns, Self::Rows],
            3 => &[
                Self::LeftMain,
                Self::RightMain,
                Self::BottomMain,
                Self::TopMain,
                Self::Columns,
            ],
            _ => &[Self::Grid, Self::LeftMain, Self::RightMain, Self::Columns],
        }
    }
}

/// Recursive binary split tree. Every internal node divides its rectangle along `axis`
/// with `first` receiving `ratio / 1000` of the available span.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum SplitNode<Id> {
    Leaf {
        id: Id,
    },
    Split {
        axis: SplitAxis,
        ratio: u16,
        first: Box<SplitNode<Id>>,
        second: Box<SplitNode<Id>>,
    },
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct PaneRect<Id> {
    pub id: Id,
    pub rect: [f32; 4],
}

/// Path to an internal split divider: `0` descends into `first`, `1` into `second`.
pub type DividerPath = Vec<u8>;

pub fn divider_key(path: &[u8]) -> String {
    if path.is_empty() {
        "divider".into()
    } else {
        let suffix: String = path
            .iter()
            .map(|b| if *b == 0 { '0' } else { '1' })
            .collect();
        format!("divider-p{suffix}")
    }
}

/// Provably collision-free divider key that preserves historical keys (`"divider"`,
/// `"divider-0-row-0"`, `"divider-1-row-0"`) for standard 2- and 3-pane arrangements.
pub fn divider_key_in_tree(root_axis: SplitAxis, path: &[u8], axis: SplitAxis) -> String {
    match (root_axis, path, axis) {
        (SplitAxis::Horizontal, [], SplitAxis::Horizontal) => "divider".into(),
        (SplitAxis::Vertical, [], SplitAxis::Vertical) => "divider-0-row-0".into(),
        (SplitAxis::Horizontal, [0], SplitAxis::Vertical) => "divider-0-row-0".into(),
        (SplitAxis::Horizontal, [1], SplitAxis::Vertical) => "divider-1-row-0".into(),
        _ => divider_key(path),
    }
}

impl<Id: Copy + Eq> SplitNode<Id> {
    pub fn leaf(id: Id) -> Self {
        Self::Leaf { id }
    }

    pub fn split(axis: SplitAxis, ratio: u16, first: Self, second: Self) -> Self {
        Self::Split {
            axis,
            ratio: ratio.clamp(RATIO_MIN, RATIO_MAX),
            first: Box::new(first),
            second: Box::new(second),
        }
    }

    /// Builds an equal-proportion chain along `axis` (e.g. 3 columns = `333 | (500 | 500)`).
    pub fn chain(axis: SplitAxis, items: &[Id]) -> Option<Self> {
        let (&first, rest) = items.split_first()?;
        if rest.is_empty() {
            return Some(Self::leaf(first));
        }
        let ratio = ((1000u32 / items.len() as u32) as u16).clamp(RATIO_MIN, RATIO_MAX);
        Some(Self::split(
            axis,
            ratio,
            Self::leaf(first),
            Self::chain(axis, rest)?,
        ))
    }

    /// Builds a canonical BSP tree for a visual preset over `items`.
    pub fn from_preset(items: &[Id], preset: SplitPreset) -> Option<Self> {
        if items.is_empty() {
            return None;
        }
        if items.len() == 1 {
            return Some(Self::leaf(items[0]));
        }
        match preset {
            SplitPreset::Columns => Self::chain(SplitAxis::Horizontal, items),
            SplitPreset::Rows => Self::chain(SplitAxis::Vertical, items),
            SplitPreset::LeftMain => {
                let first = Self::leaf(items[0]);
                let rest = Self::chain(SplitAxis::Vertical, &items[1..])?;
                Some(Self::split(SplitAxis::Horizontal, RATIO_HALF, first, rest))
            }
            SplitPreset::RightMain => {
                let last = *items.last()?;
                let left = Self::chain(SplitAxis::Vertical, &items[..items.len() - 1])?;
                Some(Self::split(
                    SplitAxis::Horizontal,
                    RATIO_HALF,
                    left,
                    Self::leaf(last),
                ))
            }
            SplitPreset::TopMain => {
                let first = Self::leaf(items[0]);
                let bottom = Self::chain(SplitAxis::Horizontal, &items[1..])?;
                Some(Self::split(SplitAxis::Vertical, RATIO_HALF, first, bottom))
            }
            SplitPreset::BottomMain => {
                let last = *items.last()?;
                let top = Self::chain(SplitAxis::Horizontal, &items[..items.len() - 1])?;
                Some(Self::split(
                    SplitAxis::Vertical,
                    RATIO_HALF,
                    top,
                    Self::leaf(last),
                ))
            }
            SplitPreset::Grid => Self::from_legacy(items, Layout::Grid, &Sizes::default()),
        }
    }

    /// Converts legacy `(members, layout, sizes)` into an exact equivalent BSP tree.
    pub fn from_legacy(members: &[Id], layout: Layout, sizes: &Sizes) -> Option<Self> {
        if members.is_empty() {
            return None;
        }
        if members.len() == 1 {
            return Some(Self::leaf(members[0]));
        }
        let cols: Vec<Self> = layout
            .ranges(members.len())
            .enumerate()
            .filter_map(|(c, range)| {
                let slice = &members[range];
                Self::weighted_chain(SplitAxis::Vertical, slice, |j| {
                    sizes.weight(Axis::Rows(c), j)
                })
            })
            .collect();
        Self::weighted_nodes(SplitAxis::Horizontal, &cols, |i| {
            sizes.weight(Axis::Columns, i)
        })
    }

    fn weighted_chain(
        axis: SplitAxis,
        items: &[Id],
        weight: impl Fn(usize) -> u32,
    ) -> Option<Self> {
        let nodes: Vec<Self> = items.iter().copied().map(Self::leaf).collect();
        Self::weighted_nodes(axis, &nodes, weight)
    }

    fn weighted_nodes(
        axis: SplitAxis,
        nodes: &[Self],
        weight: impl Fn(usize) -> u32,
    ) -> Option<Self> {
        if nodes.is_empty() {
            return None;
        }
        if nodes.len() == 1 {
            return Some(nodes[0].clone());
        }
        fn rec<Id: Clone>(
            axis: SplitAxis,
            nodes: &[SplitNode<Id>],
            weights: &[u32],
        ) -> SplitNode<Id> {
            if nodes.len() == 1 {
                return nodes[0].clone();
            }
            let total: u64 = weights.iter().map(|&w| u64::from(w)).sum::<u64>().max(1);
            let ratio = ((u64::from(weights[0]) * 1000 + total / 2) / total) as u16;
            SplitNode::Split {
                axis,
                ratio: ratio.clamp(RATIO_MIN, RATIO_MAX),
                first: Box::new(nodes[0].clone()),
                second: Box::new(rec(axis, &nodes[1..], &weights[1..])),
            }
        }
        let weights: Vec<u32> = (0..nodes.len()).map(&weight).collect();
        Some(rec(axis, nodes, &weights))
    }

    pub fn leaves(&self) -> Vec<Id> {
        let mut out = Vec::new();
        self.collect_leaves(&mut out);
        out
    }

    fn collect_leaves(&self, out: &mut Vec<Id>) {
        match self {
            Self::Leaf { id } => out.push(*id),
            Self::Split { first, second, .. } => {
                first.collect_leaves(out);
                second.collect_leaves(out);
            }
        }
    }

    pub fn contains(&self, target: Id) -> bool {
        match self {
            Self::Leaf { id } => *id == target,
            Self::Split { first, second, .. } => first.contains(target) || second.contains(target),
        }
    }

    /// Removes `target` and automatically promotes its surviving sibling.
    pub fn remove(&self, target: Id) -> Option<Self> {
        match self {
            Self::Leaf { id } => (*id != target).then_some(Self::Leaf { id: *id }),
            Self::Split {
                axis,
                ratio,
                first,
                second,
            } => match (first.remove(target), second.remove(target)) {
                (Some(a), Some(b)) => Some(Self::split(*axis, *ratio, a, b)),
                (Some(a), None) => Some(a),
                (None, Some(b)) => Some(b),
                (None, None) => None,
            },
        }
    }

    /// Splits the leaf `target` along `edge`, inserting `new_id` beside it.
    pub fn insert_at(&self, target: Id, edge: DropEdge, new_id: Id) -> Self {
        match self {
            Self::Leaf { id } if *id == target => match edge {
                DropEdge::Left => Self::split(
                    SplitAxis::Horizontal,
                    RATIO_HALF,
                    Self::leaf(new_id),
                    Self::leaf(*id),
                ),
                DropEdge::Right | DropEdge::Center => Self::split(
                    SplitAxis::Horizontal,
                    RATIO_HALF,
                    Self::leaf(*id),
                    Self::leaf(new_id),
                ),
                DropEdge::Top => Self::split(
                    SplitAxis::Vertical,
                    RATIO_HALF,
                    Self::leaf(new_id),
                    Self::leaf(*id),
                ),
                DropEdge::Bottom => Self::split(
                    SplitAxis::Vertical,
                    RATIO_HALF,
                    Self::leaf(*id),
                    Self::leaf(new_id),
                ),
            },
            Self::Leaf { id } => Self::Leaf { id: *id },
            Self::Split {
                axis,
                ratio,
                first,
                second,
            } => Self::split(
                *axis,
                *ratio,
                first.insert_at(target, edge, new_id),
                second.insert_at(target, edge, new_id),
            ),
        }
    }

    /// Slices the entire tree along its outer edge, placing `new_id` across the full span.
    pub fn insert_root(self, edge: DropEdge, new_id: Id) -> Self {
        match edge {
            DropEdge::Left => {
                Self::split(SplitAxis::Horizontal, RATIO_HALF, Self::leaf(new_id), self)
            }
            DropEdge::Right | DropEdge::Center => {
                Self::split(SplitAxis::Horizontal, RATIO_HALF, self, Self::leaf(new_id))
            }
            DropEdge::Top => Self::split(SplitAxis::Vertical, RATIO_HALF, Self::leaf(new_id), self),
            DropEdge::Bottom => {
                Self::split(SplitAxis::Vertical, RATIO_HALF, self, Self::leaf(new_id))
            }
        }
    }

    /// Swaps two leaf IDs in place without modifying any split axis or ratio.
    pub fn swap(&mut self, a: Id, b: Id) {
        match self {
            Self::Leaf { id } => {
                if *id == a {
                    *id = b;
                } else if *id == b {
                    *id = a;
                }
            }
            Self::Split { first, second, .. } => {
                first.swap(a, b);
                second.swap(a, b);
            }
        }
    }

    pub fn reset_ratios(&mut self) {
        if let Self::Split {
            axis,
            ratio,
            first,
            second,
        } = self
        {
            first.reset_ratios();
            second.reset_ratios();
            // Keep equal-chain proportions (e.g. 3 columns = 333 / 500) balanced!
            let left_span = first.chain_len(*axis);
            let right_span = second.chain_len(*axis);
            *ratio = (((left_span * 1000) / (left_span + right_span).max(1)) as u16)
                .clamp(RATIO_MIN, RATIO_MAX);
        }
    }

    fn chain_len(&self, axis: SplitAxis) -> usize {
        match self {
            Self::Split {
                axis: child_axis,
                first,
                second,
                ..
            } if *child_axis == axis => first.chain_len(axis) + second.chain_len(axis),
            _ => 1,
        }
    }

    pub fn node_at(&self, path: &[u8]) -> Option<&Self> {
        let (&step, rest) = match path.split_first() {
            Some(pair) => pair,
            None => return Some(self),
        };
        match self {
            Self::Split { first, second, .. } => {
                if step == 0 {
                    first.node_at(rest)
                } else {
                    second.node_at(rest)
                }
            }
            Self::Leaf { .. } => None,
        }
    }

    pub fn node_at_mut(&mut self, path: &[u8]) -> Option<&mut Self> {
        let (&step, rest) = match path.split_first() {
            Some(pair) => pair,
            None => return Some(self),
        };
        match self {
            Self::Split { first, second, .. } => {
                if step == 0 {
                    first.node_at_mut(rest)
                } else {
                    second.node_at_mut(rest)
                }
            }
            Self::Leaf { .. } => None,
        }
    }

    /// Computes exact pixel rectangles for every leaf inside `bounds = [x, y, w, h]`.
    pub fn compute_rects(&self, bounds: [f32; 4], gap: f32, out: &mut Vec<PaneRect<Id>>) {
        let [x, y, w, h] = bounds;
        match self {
            Self::Leaf { id } => out.push(PaneRect {
                id: *id,
                rect: bounds,
            }),
            Self::Split {
                axis,
                ratio,
                first,
                second,
            } => {
                let frac = f32::from(*ratio) / 1000.0;
                match axis {
                    SplitAxis::Horizontal => {
                        let avail = (w - gap).max(0.);
                        let w1 = avail * frac;
                        let w2 = (avail - w1).max(0.);
                        first.compute_rects([x, y, w1, h], gap, out);
                        second.compute_rects([x + w1 + gap, y, w2, h], gap, out);
                    }
                    SplitAxis::Vertical => {
                        let avail = (h - gap).max(0.);
                        let h1 = avail * frac;
                        let h2 = (avail - h1).max(0.);
                        first.compute_rects([x, y, w, h1], gap, out);
                        second.compute_rects([x, y + h1 + gap, w, h2], gap, out);
                    }
                }
            }
        }
    }

    /// Minimum `(width, height)` required to display every leaf above `MIN_WIDTH` / `MIN_HEIGHT`.
    pub fn min_size(&self, gap: f32) -> (f32, f32) {
        match self {
            Self::Leaf { .. } => (MIN_WIDTH, MIN_HEIGHT),
            Self::Split {
                axis,
                first,
                second,
                ..
            } => {
                let (w1, h1) = first.min_size(gap);
                let (w2, h2) = second.min_size(gap);
                match axis {
                    SplitAxis::Horizontal => (w1 + w2 + gap, h1.max(h2)),
                    SplitAxis::Vertical => (w1.max(w2), h1 + h2 + gap),
                }
            }
        }
    }

    /// Returns the matching visual preset if this tree matches one of the canonical shapes.
    pub fn matching_preset(&self) -> Option<SplitPreset> {
        let count = self.leaves().len();
        if count < 2 {
            return None;
        }
        match self {
            Self::Split {
                axis,
                first,
                second,
                ..
            } => {
                if self.all_axis(*axis) {
                    return Some(match axis {
                        SplitAxis::Horizontal => SplitPreset::Columns,
                        SplitAxis::Vertical => SplitPreset::Rows,
                    });
                }
                match (axis, first.as_ref(), second.as_ref()) {
                    (SplitAxis::Horizontal, Self::Leaf { .. }, s)
                        if s.all_axis(SplitAxis::Vertical) =>
                    {
                        Some(SplitPreset::LeftMain)
                    }
                    (SplitAxis::Horizontal, f, Self::Leaf { .. })
                        if f.all_axis(SplitAxis::Vertical) =>
                    {
                        Some(SplitPreset::RightMain)
                    }
                    (SplitAxis::Vertical, Self::Leaf { .. }, s)
                        if s.all_axis(SplitAxis::Horizontal) =>
                    {
                        Some(SplitPreset::TopMain)
                    }
                    (SplitAxis::Vertical, f, Self::Leaf { .. })
                        if f.all_axis(SplitAxis::Horizontal) =>
                    {
                        Some(SplitPreset::BottomMain)
                    }
                    (SplitAxis::Horizontal, f, s)
                        if count >= 4
                            && f.all_axis(SplitAxis::Vertical)
                            && s.all_axis(SplitAxis::Vertical) =>
                    {
                        Some(SplitPreset::Grid)
                    }
                    _ => None,
                }
            }
            Self::Leaf { .. } => None,
        }
    }

    fn all_axis(&self, target: SplitAxis) -> bool {
        match self {
            Self::Leaf { .. } => true,
            Self::Split {
                axis,
                first,
                second,
                ..
            } => *axis == target && first.all_axis(target) && second.all_axis(target),
        }
    }
}

impl<Id: Eq> SplitNode<Id> {
    pub fn translate<Other: Eq + Clone>(
        &self,
        seen: &mut Vec<Other>,
        map: &mut impl FnMut(&Id) -> Option<Other>,
    ) -> Option<SplitNode<Other>> {
        match self {
            Self::Leaf { id } => {
                let mapped = map(id)?;
                if seen.contains(&mapped) {
                    return None;
                }
                seen.push(mapped.clone());
                Some(SplitNode::Leaf { id: mapped })
            }
            Self::Split {
                axis,
                ratio,
                first,
                second,
            } => match (first.translate(seen, map), second.translate(seen, map)) {
                (Some(a), Some(b)) => Some(SplitNode::Split {
                    axis: *axis,
                    ratio: (*ratio).clamp(RATIO_MIN, RATIO_MAX),
                    first: Box::new(a),
                    second: Box::new(b),
                }),
                (Some(a), None) => Some(a),
                (None, Some(b)) => Some(b),
                (None, None) => None,
            },
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Axis {
    Columns,
    Rows(usize),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Divider {
    pub axis: Axis,
    pub index: usize,
}
impl Divider {
    #[allow(dead_code)]
    pub fn key(self) -> String {
        match self.axis {
            Axis::Columns if self.index == 0 => "divider".into(),
            Axis::Columns => format!("divider-{}", self.index),
            Axis::Rows(c) => format!("divider-{c}-row-{}", self.index),
        }
    }
    pub fn vertical(self) -> bool {
        self.axis == Axis::Columns
    }
}

/// Legacy relative weights retained for backwards-compatible deserialization.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(transparent)]
pub struct Sizes(Vec<Vec<u32>>);

impl Sizes {
    fn index(axis: Axis) -> usize {
        match axis {
            Axis::Columns => 0,
            Axis::Rows(i) => i + 1,
        }
    }
    pub fn weight(&self, axis: Axis, slot: usize) -> u32 {
        self.0
            .get(Self::index(axis))
            .and_then(|v| v.get(slot))
            .copied()
            .unwrap_or(UNIT)
    }
    fn get(&self, divider: Divider) -> [u32; 2] {
        [
            self.weight(divider.axis, divider.index),
            self.weight(divider.axis, divider.index + 1),
        ]
    }
    fn set(&mut self, divider: Divider, pair: [u32; 2]) {
        let slot = Self::index(divider.axis);
        if slot >= self.0.len() {
            self.0.resize(slot + 1, vec![])
        }
        let values = &mut self.0[slot];
        let end = divider.index + 2;
        if end > values.len() {
            values.resize(end, UNIT)
        }
        values[divider.index..end].copy_from_slice(&pair);
        if self.0.iter().flatten().all(|n| *n == UNIT) {
            self.0.clear()
        }
    }
    fn valid(&self, layout: Layout, len: usize) -> bool {
        let expected =
            std::iter::once(layout.columns(len)).chain(layout.ranges(len).map(|r| r.len()));
        self.0.len() <= layout.columns(len) + 1
            && self.0.iter().zip(expected).all(|(row, n)| {
                row.len() <= n
                    && row.iter().all(|&x| x >= UNIT / 4)
                    && row.iter().map(|&x| u64::from(x)).sum::<u64>()
                        == row.len() as u64 * u64::from(UNIT)
            })
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Group<Id> {
    pub members: Vec<Id>,
    pub focus: Id,
    #[serde(default)]
    pub layout: Layout,
    #[serde(default)]
    pub sizes: Sizes,
    #[serde(default)]
    pub zoomed: bool,
    /// Recursive binary split tree. When `None` (legacy persisted state), synthesized
    /// losslessly on demand from `(members, layout, sizes)`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tree: Option<SplitNode<Id>>,
}

impl<Id: Copy + Eq> Group<Id> {
    pub fn new(members: Vec<Id>, preferred: Id, layout: Layout) -> Self {
        debug_assert!(members.len() >= 2);
        let focus = if members.contains(&preferred) {
            preferred
        } else {
            members[0]
        };
        let tree = SplitNode::from_legacy(&members, layout, &Sizes::default());
        Self {
            members,
            focus,
            layout,
            sizes: Sizes::default(),
            zoomed: false,
            tree,
        }
    }

    pub fn from_preset(members: Vec<Id>, preferred: Id, preset: SplitPreset) -> Self {
        debug_assert!(members.len() >= 2);
        let focus = if members.contains(&preferred) {
            preferred
        } else {
            members[0]
        };
        let tree = SplitNode::from_preset(&members, preset);
        let layout = match preset {
            SplitPreset::Columns => Layout::Columns,
            SplitPreset::Rows => Layout::Rows,
            _ => Layout::Grid,
        };
        Self {
            members,
            focus,
            layout,
            sizes: Sizes::default(),
            zoomed: false,
            tree,
        }
    }

    /// Always returns the authoritative BSP tree for this group.
    pub fn resolved_tree(&self) -> Option<SplitNode<Id>> {
        if let Some(tree) = &self.tree {
            return Some(tree.clone());
        }
        SplitNode::from_legacy(&self.members, self.layout, &self.sizes)
    }

    /// Replaces the tree and keeps `members` & `focus` in exact leaf order.
    pub fn set_tree(&mut self, tree: SplitNode<Id>) {
        let leaves = tree.leaves();
        if !leaves.contains(&self.focus)
            && let Some(&first) = leaves.first()
        {
            self.focus = first;
        }
        self.members = leaves;
        self.tree = Some(tree);
        self.sync_sizes_from_tree();
    }

    pub fn apply_preset(&mut self, preset: SplitPreset) {
        if let Some(tree) = SplitNode::from_preset(&self.members, preset) {
            self.layout = match preset {
                SplitPreset::Columns => Layout::Columns,
                SplitPreset::Rows => Layout::Rows,
                _ => Layout::Grid,
            };
            self.zoomed = false;
            self.set_tree(tree);
        }
    }

    pub fn remove(&mut self, id: Id) {
        let Some(index) = self.members.iter().position(|m| *m == id) else {
            return;
        };
        if let Some(tree) = self.resolved_tree().and_then(|t| t.remove(id)) {
            let leaves = tree.leaves();
            self.members = leaves;
            self.tree = Some(tree);
        } else {
            self.members.remove(index);
            self.tree = None;
        }
        if self.focus == id && !self.members.is_empty() {
            self.focus = self.members[index.min(self.members.len() - 1)];
        }
        self.sizes = Sizes::default();
    }

    pub fn equalize(&mut self) {
        if let Some(mut tree) = self.resolved_tree() {
            tree.reset_ratios();
            self.set_tree(tree);
        }
        self.sizes = Sizes::default();
        self.zoomed = false;
    }

    pub fn fits(&self, width: f32, height: f32) -> bool {
        if self.zoomed {
            return false;
        }
        if let Some(tree) = self.resolved_tree() {
            let (min_w, min_h) = tree.min_size(1.0);
            width >= min_w && height >= min_h
        } else {
            let cols = self.layout.columns(self.members.len());
            let rows = self.members.len().div_ceil(cols.max(1));
            (cols == 1 || width >= cols as f32 * MIN_WIDTH + (cols - 1) as f32)
                && (rows == 1 || height >= rows as f32 * MIN_HEIGHT + (rows - 1) as f32)
        }
    }

    pub fn resize_tree_start(&self, path: Vec<u8>, span_px: f32) -> Option<TreeDragStart> {
        let tree = self.resolved_tree()?;
        let SplitNode::Split {
            axis,
            ratio,
            first,
            second,
        } = tree.node_at(&path)?
        else {
            return None;
        };
        let span = span_px.max(1.0);
        let (min_first, min_second) = match axis {
            SplitAxis::Horizontal => (first.min_size(8.0).0, second.min_size(8.0).0),
            SplitAxis::Vertical => (first.min_size(8.0).1, second.min_size(8.0).1),
        };
        let both_leaves = matches!(
            (first.as_ref(), second.as_ref()),
            (SplitNode::Leaf { .. }, SplitNode::Leaf { .. })
        );
        let floor_pct: u16 = if both_leaves { 300 } else { RATIO_MIN };
        let low = (((min_first / span) * 1000.0).ceil() as u16)
            .max(floor_pct)
            .min(500)
            .min(*ratio);
        let high = 1000u16
            .saturating_sub((((min_second / span) * 1000.0).ceil() as u16).max(floor_pct))
            .max(500)
            .max(*ratio);
        Some(TreeDragStart {
            path,
            axis: *axis,
            start_ratio: *ratio,
            span_px: span,
            min_ratio: low,
            max_ratio: high,
        })
    }
}

impl<Id> Group<Id> {
    /// Mirrors top-level BSP split ratios back into legacy `sizes` for compatibility.
    pub fn sync_sizes_from_tree(&mut self) {
        self.sizes = Sizes::default();
        let Some(tree) = &self.tree else {
            return;
        };
        let to_pair = |ratio: u16| -> [u32; 2] {
            let a = u32::from(ratio).saturating_mul(2).clamp(250, 1750);
            [a, 2 * UNIT - a]
        };
        match tree {
            SplitNode::Split {
                axis: SplitAxis::Horizontal,
                ratio,
                first,
                second,
            } => {
                self.sizes.set(
                    Divider {
                        axis: Axis::Columns,
                        index: 0,
                    },
                    to_pair(*ratio),
                );
                if let SplitNode::Split {
                    axis: SplitAxis::Vertical,
                    ratio: r0,
                    ..
                } = first.as_ref()
                {
                    self.sizes.set(
                        Divider {
                            axis: Axis::Rows(0),
                            index: 0,
                        },
                        to_pair(*r0),
                    );
                }
                if let SplitNode::Split {
                    axis: SplitAxis::Vertical,
                    ratio: r1,
                    ..
                } = second.as_ref()
                {
                    self.sizes.set(
                        Divider {
                            axis: Axis::Rows(1),
                            index: 0,
                        },
                        to_pair(*r1),
                    );
                }
            }
            SplitNode::Split {
                axis: SplitAxis::Vertical,
                ratio,
                ..
            } => {
                self.sizes.set(
                    Divider {
                        axis: Axis::Rows(0),
                        index: 0,
                    },
                    to_pair(*ratio),
                );
            }
            SplitNode::Leaf { .. } => {}
        }
    }
}

impl<Id: Eq> Group<Id> {
    /// Persist daemon IDs or recover local IDs. A missing session does not dissolve
    /// the remaining group. Never let a malformed state mount the same PTY twice.
    pub fn translate<Other: Eq + Clone>(
        &self,
        mut map: impl FnMut(&Id) -> Option<Other>,
    ) -> Option<Group<Other>> {
        if let Some(tree) = &self.tree {
            let mut seen = Vec::new();
            let translated_tree = tree.translate(&mut seen, &mut map)?;
            if seen.len() < 2 {
                return None;
            }
            let focus = map(&self.focus)
                .filter(|f| seen.contains(f))
                .unwrap_or_else(|| seen[0].clone());
            let mut translated = Group {
                members: seen,
                focus,
                layout: self.layout,
                sizes: Sizes::default(),
                zoomed: self.zoomed,
                tree: Some(translated_tree),
            };
            translated.sync_sizes_from_tree();
            return Some(translated);
        }
        let mut members = Vec::new();
        let mut focus = None;
        for id in &self.members {
            let Some(mapped) = map(id) else { continue };
            if members.contains(&mapped) {
                continue;
            }
            if *id == self.focus {
                focus = Some(mapped.clone())
            }
            members.push(mapped);
        }
        if members.len() < 2 {
            return None;
        }
        let sizes = if members.len() == self.members.len()
            && self.sizes.valid(self.layout, members.len())
        {
            self.sizes.clone()
        } else {
            Sizes::default()
        };
        Some(Group {
            focus: focus.unwrap_or_else(|| members[0].clone()),
            members,
            layout: self.layout,
            sizes,
            zoomed: self.zoomed,
            tree: None,
        })
    }

    pub fn count_on(&self, axis: Axis) -> usize {
        match axis {
            Axis::Columns => self.layout.columns(self.members.len()),
            Axis::Rows(c) => self
                .layout
                .ranges(self.members.len())
                .nth(c)
                .map_or(0, |r| r.len()),
        }
    }

    pub fn resize_start(&self, divider: Divider, extent: f32) -> DragStart {
        let n = self.count_on(divider.axis);
        let pair = self.sizes.get(divider);
        let total = (0..n)
            .map(|i| self.sizes.weight(divider.axis, i) as f32)
            .sum::<f32>();
        let per_point = total / (extent - n.saturating_sub(1) as f32).max(1.);
        let minimum = if divider.vertical() {
            MIN_WIDTH
        } else {
            MIN_HEIGHT
        };
        DragStart {
            divider,
            pair,
            per_point,
            minimum: (minimum * per_point).ceil() as u32,
        }
    }

    #[cfg_attr(not(unix), allow(dead_code))]
    pub fn restore_pair(&mut self, percent: u8) {
        let pct = u16::from(percent.clamp(30, 70)) * 10;
        if let Some(SplitNode::Split { ratio, .. }) = self.tree.as_mut() {
            *ratio = pct;
        }
        let n = u32::from(percent.clamp(30, 70)) * 20;
        self.sizes.set(
            Divider {
                axis: Axis::Columns,
                index: 0,
            },
            [n, 2 * UNIT - n],
        );
    }
}

#[derive(Clone, Debug)]
pub struct TreeDragStart {
    pub path: DividerPath,
    pub axis: SplitAxis,
    pub start_ratio: u16,
    pub span_px: f32,
    pub min_ratio: u16,
    pub max_ratio: u16,
}

impl TreeDragStart {
    pub fn apply<Id: Copy + Eq>(&self, group: &mut Group<Id>, delta_px: f32) {
        let Some(mut tree) = group.resolved_tree() else {
            return;
        };
        if let Some(SplitNode::Split { ratio, .. }) = tree.node_at_mut(&self.path) {
            let delta_permille = (delta_px / self.span_px) * 1000.0;
            let next = (f32::from(self.start_ratio) + delta_permille)
                .round()
                .clamp(f32::from(self.min_ratio), f32::from(self.max_ratio))
                as u16;
            *ratio = next;
        }
        group.tree = Some(tree);
        group.sync_sizes_from_tree();
    }

    pub fn reset<Id: Copy + Eq>(&self, group: &mut Group<Id>) {
        let Some(mut tree) = group.resolved_tree() else {
            return;
        };
        if let Some(SplitNode::Split { ratio, .. }) = tree.node_at_mut(&self.path) {
            *ratio = RATIO_HALF;
        }
        group.tree = Some(tree);
        group.sync_sizes_from_tree();
    }

    pub fn restore<Id: Copy + Eq>(&self, group: &mut Group<Id>) {
        let Some(mut tree) = group.resolved_tree() else {
            return;
        };
        if let Some(SplitNode::Split { ratio, .. }) = tree.node_at_mut(&self.path) {
            *ratio = self.start_ratio;
        }
        group.tree = Some(tree);
        group.sync_sizes_from_tree();
    }
}

#[derive(Clone, Copy, Debug)]
pub struct DragStart {
    pub divider: Divider,
    pair: [u32; 2],
    per_point: f32,
    minimum: u32,
}
impl DragStart {
    pub fn apply(self, sizes: &mut Sizes, offset: f32) {
        let sum = self.pair[0] + self.pair[1];
        let limit = (sum / 10 * 3).max(UNIT / 4).max(self.minimum).min(sum / 2);
        let low = limit.min(self.pair[0]);
        let high = (sum - limit).max(self.pair[0]);
        let left = (self.pair[0] as f32 + offset * self.per_point)
            .round()
            .clamp(low as f32, high as f32) as u32;
        sizes.set(self.divider, [left, sum - left]);
    }
    pub fn reset(self, sizes: &mut Sizes) {
        let sum = self.pair[0] + self.pair[1];
        sizes.set(self.divider, [sum / 2, sum - sum / 2]);
    }
    pub fn restore(self, sizes: &mut Sizes) {
        sizes.set(self.divider, self.pair)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn previews_and_layouts_cover_every_selected_tab_exactly_once() {
        for n in 0..=48 {
            for layout in [Layout::Grid, Layout::Columns, Layout::Rows] {
                let ranges: Vec<_> = layout.ranges(n).collect();
                assert_eq!(ranges.len(), layout.columns(n));
                assert!(ranges.iter().all(|r| !r.is_empty()));
                assert_eq!(
                    ranges.into_iter().flatten().collect::<Vec<_>>(),
                    (0..n).collect::<Vec<_>>()
                );
            }
        }
        assert_eq!(Layout::Grid.ranges(3).collect::<Vec<_>>(), [0..1, 1..3]);
    }

    #[test]
    fn bsp_presets_cover_all_four_three_pane_arrangements_and_drag_rearrangement() {
        let bounds = [0.0, 0.0, 1200.0, 800.0];
        let gap = 8.0;
        let ids = [1usize, 2, 3];

        for preset in [
            SplitPreset::LeftMain,
            SplitPreset::RightMain,
            SplitPreset::TopMain,
            SplitPreset::BottomMain,
            SplitPreset::Columns,
        ] {
            let tree = SplitNode::from_preset(&ids, preset).unwrap();
            assert_eq!(tree.leaves(), vec![1, 2, 3]);
            assert_eq!(tree.matching_preset(), Some(preset));
            let mut rects = Vec::new();
            tree.compute_rects(bounds, gap, &mut rects);
            assert_eq!(rects.len(), 3);
            match preset {
                SplitPreset::LeftMain => {
                    assert!(rects[0].rect[3] > rects[1].rect[3] * 1.5);
                    assert_eq!(rects[1].rect[0], rects[2].rect[0]);
                }
                SplitPreset::RightMain => {
                    assert!(rects[2].rect[3] > rects[0].rect[3] * 1.5);
                    assert_eq!(rects[0].rect[0], rects[1].rect[0]);
                }
                SplitPreset::TopMain => {
                    assert!(rects[0].rect[2] > rects[1].rect[2] * 1.5);
                    assert_eq!(rects[1].rect[1], rects[2].rect[1]);
                }
                SplitPreset::BottomMain => {
                    assert!(rects[2].rect[2] > rects[0].rect[2] * 1.5);
                    assert_eq!(rects[0].rect[1], rects[1].rect[1]);
                }
                SplitPreset::Columns => {
                    assert!((rects[0].rect[2] - rects[1].rect[2]).abs() < 4.0);
                    assert!((rects[1].rect[2] - rects[2].rect[2]).abs() < 4.0);
                }
                _ => {}
            }
        }

        // Moving pane 1 from LeftMain to Outer Top transforms cleanly into TopMain.
        let left_main = SplitNode::from_preset(&ids, SplitPreset::LeftMain).unwrap();
        let without_1 = left_main.remove(1).unwrap();
        assert_eq!(without_1.leaves(), vec![2, 3]);
        let top_main = without_1.insert_root(DropEdge::Top, 1);
        assert_eq!(top_main.leaves(), vec![1, 2, 3]);
        // Swapping pane 2 and pane 3 preserves exact split topology.
        let mut swapped = top_main.clone();
        swapped.swap(2, 3);
        assert_eq!(swapped.leaves(), vec![1, 3, 2]);
    }

    #[test]
    fn invalid_proportions_duplicate_ids_and_lost_terminals_recover_safely() {
        let mut group = Group::new(vec![3, 1, 2], 1, Layout::Columns);
        group.tree = None;
        group.sizes = Sizes(vec![vec![2800, 2000]]);
        let recovered = group.translate(|id| Some(*id)).unwrap();
        assert_eq!(recovered.sizes, Sizes::default());
        group.sizes = Sizes(vec![vec![1300, 700]]);
        let complete = group.translate(|id| Some(id.to_string())).unwrap();
        assert_eq!(complete.focus, "1");
        assert_eq!(complete.sizes, group.sizes);
        let partial = group.translate(|&id| (id != 1).then_some(id)).unwrap();
        assert_eq!(partial.members, [3, 2]);
        assert_eq!(partial.focus, 3);
        assert_eq!(partial.sizes, Sizes::default());
        group.members.push(3);
        assert_eq!(group.translate(|id| Some(*id)).unwrap().members, [3, 1, 2]);
        assert!(group.translate(|_| Some(1)).is_none());
    }

    #[test]
    fn moving_multiple_dividers_preserves_totals_and_starts_without_a_jump() {
        let mut group = Group::new(vec![4, 6, 7], 4, Layout::Columns);
        let handle = |index| Divider {
            axis: Axis::Columns,
            index,
        };
        assert!(!group.fits(625., 500.));
        assert!(group.fits(626., 500.));
        for i in [1, 0, 1, 0, 1] {
            let before = group.sizes.clone();
            let drag = group.resize_start(handle(i), 2600.);
            drag.apply(&mut group.sizes, 0.);
            for col in 0..3 {
                assert_eq!(
                    before.weight(Axis::Columns, col),
                    group.sizes.weight(Axis::Columns, col)
                );
            }
            drag.apply(&mut group.sizes, -800.);
            assert!(group.sizes.valid(group.layout, 3));
        }
        let mut narrow = Group::new(vec![1, 2], 2, Layout::Columns);
        let drag = narrow.resize_start(handle(0), 430.);
        drag.apply(&mut narrow.sizes, -90.);
        assert!(narrow.sizes.weight(Axis::Columns, 0) >= 969);
        drag.restore(&mut narrow.sizes);
        assert_eq!(narrow.sizes, Sizes::default());
    }
}
