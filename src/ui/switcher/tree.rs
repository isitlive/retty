//! Horizontal forest renderer for Workspace Overview (connected nodes only):
//! `Online machines -> Workspace -> Terminal`, with bottom-up multi-state rollup,
//! orthogonal high-contrast `↑↓←→` selection framing, subtree spotlight, and
//! borderless infinite pan/zoom auto-fit support.

use super::Target;
use super::*;
use crate::core::notify::SessionActivity;
use crate::terminal::SessionStatus;
use crate::ui::graph_canvas::{self, CurveEdge, LayoutParams, NodeBox, TreeSpec};
use std::path::Path;

const MACHINE_H: f32 = 62.;
const PAGE_H: f32 = 56.;
const TERMINAL_TWO_LINE_H: f32 = 56.;
const TERMINAL_ONE_LINE_H: f32 = 44.;
const ROW_GAP: f32 = 10.;
const TREE_GAP: f32 = 32.;
const PAD_Y: f32 = 18.;
const MAX_FLOW_EDGES: usize = 24;

const ATTN_RIPPLE: &[rune::Beat] = &[
    rune::Beat::new(0.0).opacity(0.72).scale(1.0),
    rune::Beat::new(1.5)
        .opacity(0.0)
        .scale(2.15)
        .easing(rune::Easing::EASE_OUT),
    rune::Beat::new(2.2)
        .opacity(0.0)
        .scale(2.15)
        .easing(rune::Easing::LINEAR),
];

const EDGE_REVEAL: &[rune::Beat] = &[
    rune::Beat::new(0.0).opacity(0.25),
    rune::Beat::new(0.20)
        .opacity(1.0)
        .easing(rune::Easing::EASE_OUT),
];

const ENTER_REVEAL: &[rune::Beat] = &[
    rune::Beat::new(0.0).opacity(0.0).translate(-8.0, 0.0),
    rune::Beat::new(0.18)
        .opacity(1.0)
        .translate(0.0, 0.0)
        .easing(rune::Easing::EASE_OUT),
];

const FLOW_STOPS: &[(f32, f32)] = &[(0.0, 0.0), (0.07, 0.88), (0.16, 0.0), (1.0, 0.0)];
const FLOW_TS: [f32; 6] = [0.12, 0.27, 0.42, 0.58, 0.73, 0.88];

const fn flow_cycle(phase: f32) -> rune::Cycle {
    rune::Cycle {
        period: 2.4,
        phase,
        stops: FLOW_STOPS,
        still: 0.0,
        fps: 30.0,
    }
}

const FLOW_MW_CYCLES: [rune::Cycle; 6] = [
    flow_cycle(0.00),
    flow_cycle(0.08),
    flow_cycle(0.16),
    flow_cycle(0.24),
    flow_cycle(0.32),
    flow_cycle(0.40),
];

const FLOW_WT_CYCLES: [rune::Cycle; 6] = [
    flow_cycle(0.46),
    flow_cycle(0.54),
    flow_cycle(0.62),
    flow_cycle(0.70),
    flow_cycle(0.78),
    flow_cycle(0.86),
];

/// Ultra-narrow fallback switches to vertical list; wider viewports render the
/// auto-fit infinite pan/zoom forest with zero scrollbars.
pub(super) const LIST_FALLBACK_WIDTH: f32 = 580.;

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
enum StatusBucket {
    Idle,
    Done,
    Working,
    Error,
    Blocked,
}

#[derive(Default, Clone, Copy)]
struct StatusCounts {
    blocked: usize,
    error: usize,
    working: usize,
    done: usize,
    idle: usize,
}

impl StatusCounts {
    fn record(&mut self, state: TerminalState) {
        match state {
            TerminalState::Blocked | TerminalState::Bell => self.blocked += 1,
            TerminalState::Error | TerminalState::Stopped => self.error += 1,
            TerminalState::Working | TerminalState::Connecting => self.working += 1,
            TerminalState::Done => self.done += 1,
            TerminalState::Idle => self.idle += 1,
        }
    }

    fn merge(&mut self, other: Self) {
        self.blocked += other.blocked;
        self.error += other.error;
        self.working += other.working;
        self.done += other.done;
        self.idle += other.idle;
    }

    fn total(&self) -> usize {
        self.blocked + self.error + self.working + self.done + self.idle
    }

    fn attention(&self) -> usize {
        self.blocked + self.error
    }

    fn summary_tooltip(&self) -> String {
        let mut parts = Vec::new();
        if self.blocked > 0 {
            parts.push(format!("{} blocked", self.blocked));
        }
        if self.error > 0 {
            parts.push(format!("{} error", self.error));
        }
        if self.working > 0 {
            parts.push(format!("{} working", self.working));
        }
        if self.done > 0 {
            parts.push(format!("{} done", self.done));
        }
        if self.idle > 0 {
            parts.push(format!("{} idle", self.idle));
        }
        parts.join(" · ")
    }
}

fn bucket_is_attention(bucket: StatusBucket) -> bool {
    matches!(bucket, StatusBucket::Blocked | StatusBucket::Error)
}

fn attention_color(ui: &Ui, counts: StatusCounts) -> rune::Color {
    if counts.error > 0 {
        ui.danger
    } else {
        ui.warning
    }
}

#[derive(Default, Clone, Copy)]
pub(super) struct OverviewStats {
    pub machines: usize,
    pub total: usize,
    pub working: usize,
    pub attention: usize,
    pub idle: usize,
}

#[derive(Clone, Copy)]
pub(super) struct NavMoves {
    pub prev: Option<usize>,
    pub next: Option<usize>,
    pub parent: Option<usize>,
    pub first_child: Option<usize>,
}

pub(super) struct NavNode {
    pub target: Target,
    pub parent: Option<usize>,
    pub first_child: Option<usize>,
    pub prev_same_level: Option<usize>,
    pub next_same_level: Option<usize>,
}

impl NavNode {
    pub(super) fn moves(&self) -> NavMoves {
        NavMoves {
            prev: self.prev_same_level,
            next: self.next_same_level,
            parent: self.parent,
            first_child: self.first_child,
        }
    }
}

#[derive(Clone, Copy)]
enum TerminalState {
    Working,
    Blocked,
    Error,
    Done,
    Connecting,
    Stopped,
    Bell,
    Idle,
}

impl TerminalState {
    fn bucket(self) -> StatusBucket {
        match self {
            Self::Blocked | Self::Bell => StatusBucket::Blocked,
            Self::Error | Self::Stopped => StatusBucket::Error,
            Self::Working | Self::Connecting => StatusBucket::Working,
            Self::Done => StatusBucket::Done,
            Self::Idle => StatusBucket::Idle,
        }
    }
}

struct TerminalLeaf {
    nav_idx: usize,
    session_id: usize,
    title: String,
    subtitle: Option<String>,
    state_kind: TerminalState,
    state_label: &'static str,
    tooltip: String,
    focused: bool,
}

struct PageBranch {
    nav_idx: usize,
    id: String,
    title: String,
    cwd: String,
    is_current: bool,
    counts: StatusCounts,
    terminals: Vec<TerminalLeaf>,
}

struct MachineBranch {
    nav_idx: usize,
    id: String,
    name: String,
    connecting: bool,
    tooltip: String,
    counts: StatusCounts,
    pages: Vec<PageBranch>,
}

pub(super) struct TreeModel {
    branches: Vec<MachineBranch>,
    pub nav: Vec<NavNode>,
    pub attention_nodes: Vec<usize>,
    pub working_nodes: Vec<usize>,
    pub default_selected: usize,
    pub stats: OverviewStats,
}

pub(super) struct BuiltCanvas {
    pub el: El,
    pub content_w: f32,
    pub content_h: f32,
    /// Bounding box of each `nav` node in content space (for keyboard auto-pan).
    pub boxes: Vec<NodeBox>,
}

/// Shortens local paths against `local_home` and remote Unix home prefixes
/// (`/home/<user>` or `/Users/<user>`) so long remote paths stay readable.
fn shorten_display_cwd(path: &Path, local_home: &Path, is_local: bool) -> String {
    if path == Path::new("~") || (is_local && path == local_home) {
        return "~".to_owned();
    }
    if is_local && let Ok(rel) = path.strip_prefix(local_home) {
        let s = rel.to_string_lossy();
        return if s.is_empty() {
            "~".to_owned()
        } else {
            format!("~/{s}")
        };
    }
    let raw = path.to_string_lossy();
    if !is_local {
        for prefix in ["/home/", "/Users/"] {
            if let Some(rest) = raw.strip_prefix(prefix) {
                return match rest.split_once('/') {
                    Some((user, tail)) if !user.is_empty() && !tail.is_empty() => {
                        format!("~/{tail}")
                    }
                    Some((user, _)) if !user.is_empty() => "~".to_owned(),
                    None if !rest.is_empty() => "~".to_owned(),
                    _ => raw.into_owned(),
                };
            }
        }
    }
    raw.into_owned()
}

fn terminal_subtitle(
    term_cwd: &Path,
    page_cwd: &Path,
    local_home: &Path,
    is_local: bool,
) -> Option<String> {
    if term_cwd == page_cwd {
        return None;
    }
    if let Ok(rel) = term_cwd.strip_prefix(page_cwd) {
        let s = rel.to_string_lossy();
        if !s.is_empty() {
            return Some(format!("./{s}"));
        }
        return None;
    }
    let short = shorten_display_cwd(term_cwd, local_home, is_local);
    let page_short = shorten_display_cwd(page_cwd, local_home, is_local);
    (short != page_short).then_some(short)
}

fn link_siblings(nav: &mut [NavNode], indices: &[usize]) {
    for (pos, &idx) in indices.iter().enumerate() {
        if pos > 0 {
            nav[idx].prev_same_level = Some(indices[pos - 1]);
        }
        if pos + 1 < indices.len() {
            nav[idx].next_same_level = Some(indices[pos + 1]);
        }
    }
}

fn compute_spotlight(nav: &[NavNode], active: usize) -> Vec<bool> {
    let mut lit = vec![false; nav.len()];
    if active >= nav.len() {
        return lit;
    }
    lit[active] = true;
    // Walk up ancestors.
    let mut cur = nav[active].parent;
    while let Some(p) = cur {
        lit[p] = true;
        cur = nav[p].parent;
    }
    // Walk down descendants (any node whose ancestor chain hits `active`).
    for idx in 0..nav.len() {
        let mut p = nav[idx].parent;
        while let Some(anc) = p {
            if anc == active {
                lit[idx] = true;
                break;
            }
            p = nav[anc].parent;
        }
    }
    lit
}

pub(super) fn build(ui: &Ui, state: &AppState) -> TreeModel {
    let home = crate::config::home_dir();
    let active_page_id = &state.config.active_page_id;
    let focused_sid = state.focused_id();

    let mut branches = Vec::new();
    let mut nav = Vec::new();
    let mut machine_nav_indices = Vec::new();
    let mut page_nav_indices = Vec::new();
    let mut leaf_nav_indices = Vec::new();
    let mut attention_nodes = Vec::new();
    let mut working_nodes = Vec::new();
    let mut default_selected = None;
    let mut active_page_nav = None;
    let mut stats = OverviewStats::default();

    for machine in &state.config.machines {
        let mut active_pages = Vec::new();
        let mut total_terminals = 0usize;
        for page in state.config.pages_of(&machine.id) {
            let Some(view) = state.pages.get(&page.id) else {
                continue;
            };
            let sids: Vec<usize> = view
                .tabs
                .iter()
                .copied()
                .filter(|&sid| {
                    state
                        .session(sid)
                        .is_some_and(|s| !matches!(s.status(), SessionStatus::Dormant))
                })
                .collect();
            if sids.is_empty() {
                continue;
            }
            total_terminals += sids.len();
            active_pages.push((page, view, sids));
        }

        // Show only machines with active terminals; remote hosts must also be connected.
        if total_terminals == 0 || (!machine.is_local() && !state.machine_active(&machine.id)) {
            continue;
        }

        let connecting = !machine.is_local()
            && state.sessions.iter().any(|s| {
                matches!(s.status(), SessionStatus::Connecting(_))
                    && state
                        .config
                        .page(&s.page_id)
                        .is_some_and(|p| p.machine_id == machine.id)
            });

        let machine_target = active_pages
            .iter()
            .find(|(page, _, _)| page.is_root())
            .or_else(|| active_pages.first())
            .map(|(page, _, _)| Target::Page(page.id.clone()))
            .expect("machine has active pages");

        let m_nav_idx = nav.len();
        nav.push(NavNode {
            target: machine_target,
            parent: None,
            first_child: None,
            prev_same_level: None,
            next_same_level: None,
        });
        machine_nav_indices.push(m_nav_idx);

        let name = machine.display_name(ui.messages).to_owned();
        let tooltip = match machine.destination() {
            Some(addr) if !machine.is_local() && addr != name => format!("{name}\n{addr}"),
            _ => name.clone(),
        };

        let mut page_branches = Vec::new();
        let mut machine_counts = StatusCounts::default();
        let mut first_child_nav = None;

        for (page, view, sids) in active_pages {
            let p_nav_idx = nav.len();
            nav.push(NavNode {
                target: Target::Page(page.id.clone()),
                parent: Some(m_nav_idx),
                first_child: None,
                prev_same_level: None,
                next_same_level: None,
            });
            first_child_nav.get_or_insert(p_nav_idx);
            page_nav_indices.push(p_nav_idx);
            let is_current = &page.id == active_page_id;
            if is_current {
                active_page_nav = Some(p_nav_idx);
            }

            let entries: Vec<_> = sids
                .iter()
                .filter_map(|&sid| {
                    let session = state.session(sid)?;
                    let custom = view.tab_meta.get(&sid).and_then(|m| m.title.as_deref());
                    Some(crate::tab_title::entry(
                        sid,
                        crate::tab_title::TitleInput {
                            shell: &session.shell_name,
                            program: session.program_title(),
                            cwd: session.display_cwd(),
                            home: &home,
                        },
                        custom,
                    ))
                })
                .collect();
            let short_titles = crate::tab_title::titles(&entries);

            let mut terminals = Vec::new();
            let mut page_counts = StatusCounts::default();
            let mut first_leaf_nav = None;
            for sid in sids {
                let Some(session) = state.session(sid) else {
                    continue;
                };
                let title = short_titles
                    .get(&sid)
                    .cloned()
                    .unwrap_or_else(|| session.shell_name.clone());
                let status = session.status();
                let has_bell = state.tab_has_bell(sid);
                let (state_kind, state_label) = match (state.session_activity(sid), status) {
                    (SessionActivity::Working, _) => {
                        (TerminalState::Working, tr!(ui, "program.working"))
                    }
                    (SessionActivity::Blocked, _) => {
                        (TerminalState::Blocked, tr!(ui, "program.blocked"))
                    }
                    (SessionActivity::Error, _) => (TerminalState::Error, tr!(ui, "program.error")),
                    (SessionActivity::Done, _) => (TerminalState::Done, tr!(ui, "program.done")),
                    (SessionActivity::Idle, SessionStatus::Connecting(_)) => {
                        (TerminalState::Connecting, tr!(ui, "switch.treeConnecting"))
                    }
                    (
                        SessionActivity::Idle,
                        SessionStatus::Lost(_) | SessionStatus::Exited(_) | SessionStatus::Missing,
                    ) => (TerminalState::Stopped, tr!(ui, "switch.treeExited")),
                    (SessionActivity::Idle, SessionStatus::Running | SessionStatus::Dormant)
                        if has_bell =>
                    {
                        (TerminalState::Bell, tr!(ui, "notify.bell"))
                    }
                    (SessionActivity::Idle, SessionStatus::Running | SessionStatus::Dormant) => {
                        (TerminalState::Idle, tr!(ui, "switch.treeIdle"))
                    }
                };
                page_counts.record(state_kind);
                let subtitle =
                    terminal_subtitle(session.display_cwd(), &page.cwd, &home, machine.is_local())
                        .filter(|sub| sub != &title);
                let full_cwd =
                    shorten_display_cwd(session.display_cwd(), &home, machine.is_local());
                let tip = format!("{title}\n{full_cwd}\n{state_label}");
                let focused = is_current && focused_sid == Some(sid);
                let t_nav_idx = nav.len();
                nav.push(NavNode {
                    target: Target::Session {
                        page_id: page.id.clone(),
                        session_id: sid,
                    },
                    parent: Some(p_nav_idx),
                    first_child: None,
                    prev_same_level: None,
                    next_same_level: None,
                });
                first_leaf_nav.get_or_insert(t_nav_idx);
                leaf_nav_indices.push(t_nav_idx);
                match state_kind {
                    TerminalState::Blocked
                    | TerminalState::Bell
                    | TerminalState::Error
                    | TerminalState::Stopped => attention_nodes.push(t_nav_idx),
                    TerminalState::Working | TerminalState::Connecting => {
                        working_nodes.push(t_nav_idx)
                    }
                    TerminalState::Done | TerminalState::Idle => {}
                }
                if focused {
                    default_selected = Some(t_nav_idx);
                }
                terminals.push(TerminalLeaf {
                    nav_idx: t_nav_idx,
                    session_id: sid,
                    title,
                    subtitle,
                    state_kind,
                    state_label,
                    tooltip: tip,
                    focused,
                });
            }

            machine_counts.merge(page_counts);
            nav[p_nav_idx].first_child = first_leaf_nav;
            page_branches.push(PageBranch {
                nav_idx: p_nav_idx,
                id: page.id.clone(),
                title: page.display_name(ui.messages).to_owned(),
                cwd: shorten_display_cwd(&page.cwd, &home, machine.is_local()),
                is_current,
                counts: page_counts,
                terminals,
            });
        }

        nav[m_nav_idx].first_child = first_child_nav;
        stats.total += machine_counts.total();
        stats.working += machine_counts.working;
        stats.attention += machine_counts.attention();
        stats.idle += machine_counts.done + machine_counts.idle;

        branches.push(MachineBranch {
            nav_idx: m_nav_idx,
            id: machine.id.clone(),
            name,
            connecting,
            tooltip,
            counts: machine_counts,
            pages: page_branches,
        });
    }

    link_siblings(&mut nav, &machine_nav_indices);
    link_siblings(&mut nav, &page_nav_indices);
    link_siblings(&mut nav, &leaf_nav_indices);

    stats.machines = branches.len();
    let default_selected = default_selected.or(active_page_nav).unwrap_or(0);
    TreeModel {
        branches,
        nav,
        attention_nodes,
        working_nodes,
        default_selected,
        stats,
    }
}

fn attn_signal_dot(ui: &Ui, color: rune::Color, ripple: bool) -> El {
    let mut wrap = row()
        .size(14., 14.)
        .center()
        .shrink_by(0.)
        .child(el().size(6., 6.).radius(3.).fill(color));
    if ripple && !ui.reduce_motion {
        wrap = wrap.child(
            el().inert()
                .absolute(4., 4.)
                .size(6., 6.)
                .radius(3.)
                .border(1., color)
                .sequence(rune::Sequence::new(ATTN_RIPPLE).repeating().fps(30.0)),
        );
    }
    wrap
}

fn node_surface_colors(ui: &Ui, selected: bool) -> (rune::Color, rune::Color) {
    let fill = if selected {
        ui.raised
    } else {
        ui.raised.alpha(if ui.dark { 0.72 } else { 0.96 })
    };
    let border = if selected {
        rune::Color::TRANSPARENT
    } else {
        ui.foreground.alpha(if ui.dark { 0.065 } else { 0.08 })
    };
    (fill, border)
}

fn page_status_signal(ui: &Ui, page: &PageBranch) -> El {
    let key = format!("overview-signal-{}", page.id);
    let indicator = if page.counts.attention() > 0 {
        el().size(5., 5.)
            .radius(2.5)
            .fill(attention_color(ui, page.counts))
    } else if page.counts.working > 0 {
        spinner(ui, 11., ui.foreground)
    } else {
        el().size(5., 5.).radius(2.5).fill(ui.faint.alpha(0.35))
    };
    row()
        .key(key)
        .shrink_by(0.)
        .size(14., 14.)
        .center()
        .help(page.counts.summary_tooltip())
        .child(indicator)
}

fn machine_card(
    ui: &Ui,
    branch: &MachineBranch,
    selected: bool,
    dimmed: bool,
    target: Target,
) -> El {
    let counts = branch.counts;
    let summary = tr!(
        ui,
        "switch.treeSummary",
        pages = branch.pages.len(),
        terminals = counts.total()
    );
    let indicator = if counts.attention() > 0 {
        attn_signal_dot(ui, attention_color(ui, counts), true)
    } else {
        let mut d = el()
            .size(5., 5.)
            .radius(2.5)
            .fill(if branch.connecting {
                ui.warning
            } else {
                ui.faint.alpha(0.55)
            })
            .shrink_by(0.);
        if branch.connecting && !ui.reduce_motion {
            d = d.cycle(BREATHE_CYCLE);
        }
        row().size(14., 14.).center().shrink_by(0.).child(d)
    };
    let header = row().w_full().center_y().gap(6.).child(indicator).child(
        text(branch.name.clone())
            .min_w(0.)
            .grow(1.)
            .truncate_fade()
            .font(label_font(15.5, 600.))
            .color(ui.foreground),
    );

    let mut meta = row().w_full().center_y().gap(7.).child(
        text(summary.clone())
            .min_w(0.)
            .shrink()
            .truncate_fade()
            .font(label_font(11., 400.).mono())
            .color(ui.muted),
    );
    if counts.attention() > 0 {
        meta = meta.child(
            text(tr!(
                ui,
                "switch.treeStatAttention",
                count = counts.attention()
            ))
            .font(label_font(11., 600.).mono())
            .color(attention_color(ui, counts))
            .nowrap(),
        );
    } else if counts.working > 0 {
        meta = meta.child(
            text(tr!(ui, "switch.treeStatWorking", count = counts.working))
                .font(label_font(11., 400.).mono())
                .color(ui.foreground)
                .nowrap(),
        );
    }

    let (fill, border) = node_surface_colors(ui, selected);
    button(ui, col())
        .key(format!("switch-item-{}", branch.nav_idx))
        .role("button")
        .label(format!("{} {}", branch.name, summary))
        .help(format!("{}\n{}", branch.tooltip, counts.summary_tooltip()))
        .w_full()
        .h_full()
        .px(16.)
        .center_y()
        .gap(3.)
        .radius(8.)
        .clip_rounded(8.)
        .fill(fill)
        .border(1.0, border)
        .opacity(if dimmed { 0.44 } else { 1.0 })
        .hover_border(ui.foreground.alpha(if ui.dark { 0.14 } else { 0.16 }))
        .on_press(move |s: &mut AppState, _: &mut Tx| target.open(s))
        .child(header)
        .child(meta)
}

fn page_card(ui: &Ui, page: &PageBranch, selected: bool, dimmed: bool, target: Target) -> El {
    let header = row()
        .w_full()
        .center_y()
        .gap(8.)
        .child(
            text(page.title.clone())
                .key(format!("overview-title-{}", page.id))
                .min_w(0.)
                .grow(1.)
                .truncate_fade()
                .font(label_font(13.5, 600.))
                .color(ui.foreground)
                .help(page.title.clone()),
        )
        .child(page_status_signal(ui, page));

    let (fill, border) = node_surface_colors(ui, selected);
    button(ui, col())
        .key(format!("switch-item-{}", page.nav_idx))
        .role("button")
        .checked(page.is_current)
        .label(format!("{} {}", page.title, page.cwd))
        .w_full()
        .h_full()
        .px(16.)
        .center_y()
        .gap(2.)
        .radius(8.)
        .clip_rounded(8.)
        .fill(fill)
        .border(1.0, border)
        .opacity(if dimmed { 0.44 } else { 1.0 })
        .hover_border(ui.foreground.alpha(if ui.dark { 0.14 } else { 0.16 }))
        .on_press(move |s: &mut AppState, _: &mut Tx| target.open(s))
        .child(header)
        .child(
            text(page.cwd.clone())
                .w_full()
                .min_w(0.)
                .truncate_fade()
                .font(label_font(11., 400.).mono())
                .color(ui.faint)
                .help(format!("{}\n{}", page.cwd, page.counts.summary_tooltip())),
        )
}

fn terminal_card(ui: &Ui, leaf: &TerminalLeaf, selected: bool, dimmed: bool, target: Target) -> El {
    let state_key = format!("overview-term-signal-{}", leaf.session_id);
    let label = leaf.state_label;
    let bucket = leaf.state_kind.bucket();
    let is_attention = bucket_is_attention(bucket);

    let status_el = match leaf.state_kind {
        TerminalState::Blocked | TerminalState::Bell => row()
            .key(state_key)
            .role("text")
            .label(label)
            .help(label)
            .shrink_by(0.)
            .center_y()
            .gap(6.)
            .child(attn_signal_dot(ui, ui.warning, true))
            .child(
                text(label)
                    .font(label_font(11.5, 600.).mono())
                    .color(ui.warning)
                    .nowrap(),
            ),
        TerminalState::Error | TerminalState::Stopped => row()
            .key(state_key)
            .role("text")
            .label(label)
            .help(label)
            .shrink_by(0.)
            .center_y()
            .gap(6.)
            .child(attn_signal_dot(ui, ui.danger, false))
            .child(
                text(label)
                    .font(label_font(11.5, 600.).mono())
                    .color(ui.danger)
                    .nowrap(),
            ),
        TerminalState::Working | TerminalState::Connecting => row()
            .key(state_key)
            .role("text")
            .label(label)
            .help(label)
            .shrink_by(0.)
            .center_y()
            .gap(6.)
            .child(spinner(ui, 12., ui.foreground))
            .child(
                text(label)
                    .font(label_font(11.5, 400.).mono())
                    .color(ui.foreground)
                    .nowrap(),
            ),
        TerminalState::Done | TerminalState::Idle => row()
            .key(state_key)
            .role("text")
            .label(label)
            .help(label)
            .shrink_by(0.)
            .center_y()
            .child(
                text(label)
                    .font(label_font(11.5, 400.).mono())
                    .color(ui.faint)
                    .nowrap(),
            ),
    };

    let header = row()
        .w_full()
        .center_y()
        .gap(12.)
        .child(
            text(leaf.title.clone())
                .key(format!("overview-terminal-title-{}", leaf.session_id))
                .min_w(0.)
                .grow(1.)
                .truncate_fade()
                .font(label_font(
                    13.5,
                    if selected || is_attention { 600. } else { 400. },
                ))
                .color(
                    if selected || is_attention || bucket == StatusBucket::Working {
                        ui.foreground
                    } else {
                        ui.body
                    },
                ),
        )
        .child(status_el);

    let (fill, border) = node_surface_colors(ui, selected);
    let mut card = button(ui, col())
        .key(format!("switch-item-{}", leaf.nav_idx))
        .role("button")
        .checked(leaf.focused)
        .label(match &leaf.subtitle {
            Some(sub) => format!("{} {sub}", leaf.title),
            None => leaf.title.clone(),
        })
        .help(leaf.tooltip.clone())
        .w_full()
        .h_full()
        .px(16.)
        .center_y()
        .gap(2.)
        .radius(8.)
        .clip_rounded(8.)
        .fill(fill)
        .border(1.0, border)
        .opacity(if dimmed { 0.44 } else { 1.0 })
        .hover_border(ui.foreground.alpha(if ui.dark { 0.14 } else { 0.16 }))
        .on_press(move |s: &mut AppState, _: &mut Tx| target.open(s))
        .child(header);
    if let Some(sub) = &leaf.subtitle {
        card = card.child(
            text(sub.clone())
                .w_full()
                .min_w(0.)
                .truncate_fade()
                .font(label_font(11., 400.).mono())
                .color(ui.faint),
        );
    }
    card
}

enum PlacedNode<'a> {
    Machine(&'a MachineBranch),
    Page(&'a PageBranch),
    Terminal(&'a TerminalLeaf),
}

/// Narrow fallback list preserving the exact target keys and status aggregation.
pub(super) fn list(ui: &Ui, _state: &AppState, model: &TreeModel, active: usize) -> El {
    let target = |index: usize| model.nav[index].target.clone();
    let mut stack = col()
        .key("overview-list")
        .w_full()
        .shrink_by(0.)
        .px(14.)
        .py(12.)
        .gap(6.)
        .on_mount(move |_: &mut AppState, tx| {
            tx.scroll_into_view(format!("switch-item-{active}"));
        });
    for branch in &model.branches {
        let i = branch.nav_idx;
        stack = stack.child(
            machine_card(ui, branch, active == i, false, target(i))
                .h(MACHINE_H)
                .shrink_by(0.),
        );
        for page in &branch.pages {
            let i = page.nav_idx;
            let mut group = col()
                .w_full()
                .shrink_by(0.)
                .pl(12.)
                .gap(5.)
                .key(format!("overview-page-{}", page.id))
                .child(
                    page_card(ui, page, active == i, false, target(i))
                        .h(PAGE_H)
                        .shrink_by(0.),
                );
            for leaf in &page.terminals {
                let i = leaf.nav_idx;
                let h = if leaf.subtitle.is_some() {
                    TERMINAL_TWO_LINE_H
                } else {
                    TERMINAL_ONE_LINE_H
                };
                group = group.child(
                    row()
                        .key(format!("overview-terminal-{}", leaf.session_id))
                        .w_full()
                        .pl(12.)
                        .h(h)
                        .shrink_by(0.)
                        .child(terminal_card(ui, leaf, active == i, false, target(i))),
                );
            }
            stack = stack.child(group);
        }
    }
    stack
}

/// Pans `zoom` only when the selected card box moves outside the padded viewport.
pub(super) fn ensure_box_visible(
    zoom: &mut rune_kit_core::ZoomPan,
    node: NodeBox,
    viewport: [f32; 2],
    tx: &mut Tx,
) {
    if zoom.scale() <= 0.01 {
        return;
    }
    let [sx, sy] = zoom.to_viewport([node.x, node.y]);
    let [ex, ey] = zoom.to_viewport([node.x + node.w, node.y + node.h]);
    let pad = 36.0;
    let mut dx = 0.0;
    let mut dy = 0.0;
    if sx < pad {
        dx = pad - sx;
    } else if ex > viewport[0] - pad {
        dx = (viewport[0] - pad) - ex;
    }
    if sy < pad {
        dy = pad - sy;
    } else if ey > viewport[1] - pad {
        dy = (viewport[1] - pad) - ey;
    }
    if dx.abs() > 0.5 || dy.abs() > 0.5 {
        zoom.pan_by([dx, dy], tx);
    }
}

pub(super) fn canvas(
    ui: &Ui,
    _state: &AppState,
    model: &TreeModel,
    active: usize,
    _viewport_w: f32,
    _viewport_h: f32,
) -> BuiltCanvas {
    let wide = ui.panel.width >= 960.;
    let pad_x = if wide { 36. } else { 20. };
    let col_gap = if wide { 64. } else { 44. };
    let machine_w = if wide { 220. } else { 196. };
    let page_w = if wide { 272. } else { 228. };
    let terminal_w = (ui.panel.width - pad_x * 2. - machine_w - page_w - col_gap * 2.).clamp(
        if wide { 300. } else { 260. },
        if wide { 420. } else { 360. },
    );

    let spotlight = compute_spotlight(&model.nav, active);

    let mut specs = Vec::new();
    let mut placed = Vec::new();
    let mut roots = Vec::new();
    // (parent_idx, child_idx, is_mw, is_running, is_attention, is_lit)
    let mut edges_meta: Vec<(usize, usize, bool, bool, bool, bool)> = Vec::new();

    for branch in &model.branches {
        let m_idx = specs.len();
        roots.push(m_idx);
        specs.push(TreeSpec {
            width: machine_w,
            height: MACHINE_H,
            children: Vec::new(),
        });
        placed.push(PlacedNode::Machine(branch));

        for page in &branch.pages {
            let p_idx = specs.len();
            specs.push(TreeSpec {
                width: page_w,
                height: PAGE_H,
                children: Vec::new(),
            });
            placed.push(PlacedNode::Page(page));
            specs[m_idx].children.push(p_idx);

            let mp_lit = spotlight.get(branch.nav_idx).copied().unwrap_or(false)
                && spotlight.get(page.nav_idx).copied().unwrap_or(false);
            edges_meta.push((
                m_idx,
                p_idx,
                true,
                page.counts.working > 0,
                page.counts.attention() > 0,
                mp_lit,
            ));

            for leaf in &page.terminals {
                let t_idx = specs.len();
                let h = if leaf.subtitle.is_some() {
                    TERMINAL_TWO_LINE_H
                } else {
                    TERMINAL_ONE_LINE_H
                };
                specs.push(TreeSpec {
                    width: terminal_w,
                    height: h,
                    children: Vec::new(),
                });
                placed.push(PlacedNode::Terminal(leaf));
                specs[p_idx].children.push(t_idx);

                let pt_lit = spotlight.get(page.nav_idx).copied().unwrap_or(false)
                    && spotlight.get(leaf.nav_idx).copied().unwrap_or(false);
                let bucket = leaf.state_kind.bucket();
                edges_meta.push((
                    p_idx,
                    t_idx,
                    false,
                    bucket == StatusBucket::Working,
                    bucket_is_attention(bucket),
                    pt_lit,
                ));
            }
        }
    }

    let layout = graph_canvas::layout_forest(
        &specs,
        &roots,
        LayoutParams {
            col_gap,
            row_gap: ROW_GAP,
            tree_gap: TREE_GAP,
            pad_x,
            pad_y: PAD_Y,
        },
    );

    let base_color = ui.foreground.alpha(if ui.dark { 0.095 } else { 0.12 });
    let mut base_edges = Vec::with_capacity(edges_meta.len());
    let mut active_edges = Vec::new();
    let mut flow_edges: Vec<([f32; 2], [f32; 2], bool)> = Vec::new();

    for (p_idx, c_idx, is_mw, is_running, is_attn, lit) in edges_meta {
        let from = layout.boxes[p_idx].right_port();
        let to = layout.boxes[c_idx].left_port();
        base_edges.push(CurveEdge {
            from,
            to,
            color: base_color,
            width: 1.2,
            draw_ports: false,
        });
        if lit {
            active_edges.push(CurveEdge {
                from,
                to,
                color: if is_attn {
                    ui.warning.alpha(0.78)
                } else {
                    ui.foreground.alpha(0.72)
                },
                width: 1.75,
                draw_ports: true,
            });
        }
        if is_running && !ui.reduce_motion && flow_edges.len() < MAX_FLOW_EDGES {
            flow_edges.push((from, to, is_mw));
        }
    }

    let base_scene = graph_canvas::build_edge_scene(layout.width, layout.height, &base_edges);
    let active_scene = graph_canvas::build_edge_scene(layout.width, layout.height, &active_edges);
    let mut active_layer = graph_canvas::edge_layer(&active_scene, layout.width, layout.height)
        .key(format!("overview-active-edges-{active}"));
    if !ui.reduce_motion && !active_edges.is_empty() {
        active_layer = active_layer.sequence(rune::Sequence::new(EDGE_REVEAL));
    }

    let header_h = 26.;
    let content_w = layout.width;
    let content_h = header_h + 6. + layout.height + 12.;
    let mut nav_boxes = vec![NodeBox::default(); model.nav.len()];
    let mut active_box: Option<(NodeBox, bool)> = None;
    let mut graph = el()
        .size(layout.width, layout.height)
        .shrink_by(0.)
        .child(graph_canvas::edge_layer(
            &base_scene,
            layout.width,
            layout.height,
        ))
        .child(active_layer);

    if !flow_edges.is_empty() {
        let dot_color = ui.foreground.alpha(0.90);
        let mut flow_layer = el()
            .key("overview-flow-packets")
            .inert()
            .absolute(0., 0.)
            .size(layout.width, layout.height);
        for (edge_idx, (from, to, is_mw)) in flow_edges.into_iter().enumerate() {
            let cycles = if is_mw {
                &FLOW_MW_CYCLES
            } else {
                &FLOW_WT_CYCLES
            };
            for (k, &t) in FLOW_TS.iter().enumerate() {
                let [px, py] = graph_canvas::sample_cubic_bezier(from, to, t);
                flow_layer = flow_layer.child(
                    el().key(format!("overview-flow-{edge_idx}-{k}"))
                        .inert()
                        .absolute(px - 1.5, py - 1.5)
                        .size(3.0, 3.0)
                        .radius(1.5)
                        .fill(dot_color)
                        .cycle(cycles[k]),
                );
            }
        }
        graph = graph.child(flow_layer);
    }

    for (idx, node) in placed.into_iter().enumerate() {
        let b = layout.boxes[idx];
        let offset_box = NodeBox {
            y: b.y + header_h + 6.,
            ..b
        };
        let (node_el, delay) = match node {
            PlacedNode::Machine(branch) => {
                nav_boxes[branch.nav_idx] = offset_box;
                let selected = active == branch.nav_idx;
                if selected {
                    active_box = Some((b, branch.counts.attention() > 0));
                }
                let dimmed = !spotlight.get(branch.nav_idx).copied().unwrap_or(true);
                let target = model.nav[branch.nav_idx].target.clone();
                (
                    row()
                        .key(format!("overview-machine-{}", branch.id))
                        .absolute(b.x, b.y)
                        .size(b.w, b.h)
                        .child(machine_card(ui, branch, selected, dimmed, target)),
                    0.0,
                )
            }
            PlacedNode::Page(page) => {
                nav_boxes[page.nav_idx] = offset_box;
                let selected = active == page.nav_idx;
                if selected {
                    active_box = Some((b, page.counts.attention() > 0));
                }
                let dimmed = !spotlight.get(page.nav_idx).copied().unwrap_or(true);
                let target = model.nav[page.nav_idx].target.clone();
                (
                    row()
                        .key(format!("overview-page-{}", page.id))
                        .absolute(b.x, b.y)
                        .size(b.w, b.h)
                        .child(page_card(ui, page, selected, dimmed, target)),
                    0.035,
                )
            }
            PlacedNode::Terminal(leaf) => {
                nav_boxes[leaf.nav_idx] = offset_box;
                let selected = active == leaf.nav_idx;
                if selected {
                    active_box = Some((b, bucket_is_attention(leaf.state_kind.bucket())));
                }
                let dimmed = !spotlight.get(leaf.nav_idx).copied().unwrap_or(true);
                let target = model.nav[leaf.nav_idx].target.clone();
                (
                    row()
                        .key(format!("overview-terminal-{}", leaf.session_id))
                        .absolute(b.x, b.y)
                        .size(b.w, b.h)
                        .child(terminal_card(ui, leaf, selected, dimmed, target)),
                    0.070,
                )
            }
        };
        let node_el = if ui.reduce_motion {
            node_el
        } else {
            node_el.sequence(rune::Sequence::new(ENTER_REVEAL).delay(delay))
        };
        graph = graph.child(node_el);
    }

    if let Some((b, is_attn)) = active_box {
        let mut focus_ring = el()
            .key(format!("overview-focus-{active}"))
            .inert()
            .absolute(b.x, b.y)
            .size(b.w, b.h)
            .radius(8.)
            .fill(ui.foreground.alpha(if ui.dark { 0.05 } else { 0.04 }))
            .border(
                1.,
                if is_attn {
                    ui.warning.alpha(0.62)
                } else {
                    ui.foreground.alpha(if ui.dark { 0.24 } else { 0.30 })
                },
            );
        if ui.dark {
            focus_ring = focus_ring.child(
                el().inert()
                    .absolute(8., 0.)
                    .w((b.w - 16.).max(0.))
                    .h(1.)
                    .fill(ui.foreground.alpha(0.09)),
            );
        }
        if !ui.reduce_motion {
            focus_ring = focus_ring
                .matched("overview-focus-ring")
                .matched_in_place()
                .matched_motion(Spring::snappy(0.22, 0.04));
        }
        graph = graph.child(focus_ring);
    }

    let canvas_el = col()
        .key("overview-tree-canvas")
        .w(content_w)
        .h(content_h)
        .shrink_by(0.)
        .gap(6.)
        .pb(12.)
        .child(
            row()
                .key("overview-tree-headers")
                .w(content_w)
                .h(header_h)
                .px(pad_x)
                .pt(8.)
                .center_y()
                .child(
                    text(tr!(ui, "switch.treeMachine"))
                        .w(machine_w)
                        .shrink_by(0.)
                        .px(2.)
                        .truncate_fade()
                        .font(label_font(11., 400.).mono())
                        .color(ui.faint),
                )
                .child(el().w(col_gap).shrink_by(0.))
                .child(
                    text(tr!(ui, "switch.treeConfig"))
                        .w(page_w)
                        .shrink_by(0.)
                        .px(2.)
                        .truncate_fade()
                        .font(label_font(11., 400.).mono())
                        .color(ui.faint),
                )
                .child(el().w(col_gap).shrink_by(0.))
                .child(
                    text(tr!(ui, "switch.treeTerminal"))
                        .w(terminal_w)
                        .shrink_by(0.)
                        .px(2.)
                        .truncate_fade()
                        .font(label_font(11., 400.).mono())
                        .color(ui.faint),
                ),
        )
        .child(graph);

    BuiltCanvas {
        el: canvas_el,
        content_w,
        content_h,
        boxes: nav_boxes,
    }
}
