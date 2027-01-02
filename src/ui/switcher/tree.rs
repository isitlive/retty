//! Static 1:1 centered horizontal tree renderer for Control Mode → Overview:
//! `Active machines -> Workspaces (including empty) -> Terminals`, with minimalist
//! read-only machine cards, natural tree-direction `+` growth handles, Column 1
//! connect & offline drawer, continuous native Rune `VectorPlayer` flow strokes,
//! Work Mode focus-chain reverse highlighting, and narrow single-column fallback.

use super::OverviewTarget;
use super::*;
use crate::terminal::SessionStatus;
use crate::ui::graph_canvas::{self, CurveEdge, LayoutParams, TreeSpec};
use crate::ui::tabs::SignalBadge;
use std::hash::{Hash as _, Hasher as _};
use std::path::Path;

const LOCAL_MACHINE_H: f32 = 52.;
const REMOTE_COMPACT_H: f32 = 54.;
const REMOTE_TWO_LINE_H: f32 = 72.;
const PAGE_H: f32 = 60.;
const TERMINAL_TWO_LINE_H: f32 = 58.;
const TERMINAL_ONE_LINE_H: f32 = 46.;
const ROW_GAP: f32 = 8.;
const TREE_GAP: f32 = 20.;
const PAD_Y: f32 = 10.;
const MAX_FLOW_EDGES: usize = 24;

const EDGE_REVEAL: &[rune::Beat] = &[
    rune::Beat::new(0.0).opacity(0.25),
    rune::Beat::new(0.20)
        .opacity(1.0)
        .easing(rune::Easing::EASE_OUT),
];

/// Very narrow graph panes switch to a clean centered vertical list; wider viewports
/// always render the crisp 1:1 statically centered 3-column forest.
pub(super) const LIST_FALLBACK_WIDTH: f32 = 560.;

/// Machines displayed as primary nodes on the Overview graph.
/// Includes local machine and every online, connecting, detached, explicitly opened,
/// shared, forwarded, or inspected remote machine — even when it has 0 terminals.
pub(super) fn machine_shown_on_graph(
    ui: &Ui,
    state: &AppState,
    m: &crate::config::Machine,
) -> bool {
    m.is_local()
        || state.opened_machines.contains(&m.id)
        || state.machine_home.as_ref() == Some(&m.id)
        || state.host_phase(&m.id) != crate::core::host_lifecycle::HostPhase::Idle
        || state.shared_port(&m.id).is_some()
        || ui.mappings.iter().any(|row| row.machine_id == m.id)
        || state.inspected_machine() == Some(m.id.as_str())
}

// Keyboard navigation groups related events. Keep their actual states for icons
// and counts so a bell never reads as a request for input, or an exit as an error.
#[derive(Default, Clone, Copy)]
struct StatusCounts([usize; TerminalState::PRIORITY.len()]);

impl StatusCounts {
    fn record(&mut self, state: TerminalState) {
        let slot = TerminalState::PRIORITY
            .iter()
            .position(|&s| s == state)
            .expect("every terminal state has a priority");
        self.0[slot] += 1;
    }

    fn merge(&mut self, other: Self) {
        for (count, add) in self.0.iter_mut().zip(other.0) {
            *count += add;
        }
    }

    fn present(&self) -> impl Iterator<Item = (TerminalState, usize)> + '_ {
        TerminalState::PRIORITY
            .into_iter()
            .zip(self.0)
            .filter(|&(_, n)| n > 0)
    }

    fn has_working(&self) -> bool {
        self.present().any(|(state, _)| state.is_working())
    }

    fn needs_attention(&self) -> bool {
        self.present().any(|(state, _)| state.needs_attention())
    }

    fn summary_tooltip(&self, ui: &Ui) -> String {
        self.present()
            .map(|(state, count)| format!("{} {count}", state.label(ui)))
            .collect::<Vec<_>>()
            .join(" · ")
    }
}

#[derive(Clone, Copy)]
pub(super) struct NavMoves {
    pub prev: Option<usize>,
    pub next: Option<usize>,
    pub first_same_level: Option<usize>,
    pub last_same_level: Option<usize>,
    pub parent: Option<usize>,
    pub first_child: Option<usize>,
    pub preferred_child: Option<usize>,
}

pub(super) struct NavNode {
    pub target: OverviewTarget,
    pub parent: Option<usize>,
    pub first_child: Option<usize>,
    pub preferred_child: Option<usize>,
    pub prev_same_level: Option<usize>,
    pub next_same_level: Option<usize>,
    pub first_same_level: Option<usize>,
    pub last_same_level: Option<usize>,
}

impl NavNode {
    pub(super) fn moves(&self) -> NavMoves {
        NavMoves {
            prev: self.prev_same_level,
            next: self.next_same_level,
            first_same_level: self.first_same_level,
            last_same_level: self.last_same_level,
            parent: self.parent,
            first_child: self.first_child,
            preferred_child: self.preferred_child,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum TerminalState {
    Signal(SignalBadge),
    Connecting,
    Stopped,
    Idle,
}

impl TerminalState {
    const PRIORITY: [Self; 8] = [
        Self::Signal(SignalBadge::Blocked),
        Self::Signal(SignalBadge::Error),
        Self::Signal(SignalBadge::Done),
        Self::Signal(SignalBadge::Bell),
        Self::Signal(SignalBadge::Working),
        Self::Connecting,
        Self::Stopped,
        Self::Idle,
    ];

    fn label(self, ui: &Ui) -> &'static str {
        match self {
            Self::Signal(badge) => tabs::signal_visuals(ui, badge).2,
            Self::Idle => tr!(ui, "switch.treeIdle"),
            Self::Connecting => tr!(ui, "switch.treeConnecting"),
            Self::Stopped => tr!(ui, "switch.treeExited"),
        }
    }

    fn icon(self, ui: &Ui, key: String) -> El {
        let size = icon_size::LEAD;
        let mark = match self {
            Self::Idle => tabs::idle_icon_sized(ui, key, size),
            Self::Stopped => symbol(&UNPLUG, size, ui.muted).key(key),
            Self::Connecting => symbol(&PLUG, size, ui.accent).key(key),
            Self::Signal(badge) => tabs::signal_icon_sized(ui, badge, key, size),
        };
        mark.label(self.label(ui))
            .help(self.label(ui))
            .shrink_by(0.)
    }

    pub(super) fn needs_attention(self) -> bool {
        matches!(
            self,
            Self::Signal(SignalBadge::Blocked | SignalBadge::Error)
        )
    }

    pub(super) fn is_working(self) -> bool {
        self == Self::Signal(SignalBadge::Working)
    }
}

struct TerminalLeaf {
    nav_idx: usize,
    session_id: usize,
    page_id: String,
    pinned: bool,
    title: String,
    subtitle: Option<String>,
    /// Populated only for terminals inside a Blackboard-enabled workspace that have an agent handle.
    agent_avatar_handle: Option<String>,
    state_kind: TerminalState,
    tooltip: String,
    focused: bool,
    in_focus_chain: bool,
}

struct PageBranch {
    nav_idx: usize,
    id: String,
    machine_id: String,
    is_root: bool,
    title: String,
    cwd: String,
    inspected: bool,
    in_focus_chain: bool,
    blackboard_enabled: bool,
    board_unread: usize,
    counts: StatusCounts,
    terminals: Vec<TerminalLeaf>,
}

struct MachineBranch {
    nav_idx: usize,
    id: String,
    is_local: bool,
    name: String,
    online: bool,
    connecting: bool,
    detached: bool,
    net_summary: Option<ProxyIcon>,
    forward_count: usize,
    inspected: bool,
    in_focus_chain: bool,
    tooltip: String,
    counts: StatusCounts,
    pages: Vec<PageBranch>,
}

impl MachineBranch {
    fn has_meta_row(&self) -> bool {
        !self.is_local && (self.net_summary.is_some() || self.forward_count > 0)
    }

    fn card_height(&self) -> f32 {
        if self.is_local {
            LOCAL_MACHINE_H
        } else if self.has_meta_row() {
            REMOTE_TWO_LINE_H
        } else {
            REMOTE_COMPACT_H
        }
    }
}

pub(super) struct TreeModel {
    branches: Vec<MachineBranch>,
    pub nav: Vec<NavNode>,
    pub default_selected: usize,
}

impl TreeModel {
    pub(super) fn states(&self) -> impl Iterator<Item = (usize, TerminalState)> + '_ {
        self.branches
            .iter()
            .flat_map(|host| &host.pages)
            .flat_map(|page| &page.terminals)
            .map(|leaf| (leaf.nav_idx, leaf.state_kind))
    }

    pub(super) fn find_hint(&self, hint: &crate::app::OverviewFocusHint) -> Option<usize> {
        use crate::app::OverviewFocusHint;
        self.nav.iter().position(|node| match (&node.target, hint) {
            (OverviewTarget::Machine(a), OverviewFocusHint::Machine(b)) => a == b,
            (OverviewTarget::Page(a), OverviewFocusHint::Page(b)) => a == b,
            (OverviewTarget::Session { session_id: a, .. }, OverviewFocusHint::Session(b)) => {
                a == b
            }
            _ => false,
        })
    }

    pub(super) fn preferred_session_for_page(&self, page_id: &str) -> Option<usize> {
        let page = self
            .branches
            .iter()
            .flat_map(|host| &host.pages)
            .find(|page| page.id == page_id)?;
        let preferred = self
            .nav
            .get(page.nav_idx)
            .and_then(|n| n.preferred_child.or(n.first_child))?;
        match self.nav.get(preferred)?.target {
            OverviewTarget::Session { session_id, .. } => Some(session_id),
            _ => None,
        }
    }
}

pub(super) struct BuiltCanvas {
    pub el: El,
    pub content_h: f32,
}

fn item_key(state: &AppState, nav_idx: usize) -> String {
    if state.control_modal.is_some() {
        format!("overview-bg-item-{nav_idx}")
    } else {
        format!("switch-item-{nav_idx}")
    }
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

fn terminal_program_context(
    session: &crate::terminal::TerminalSession,
    machine: &crate::config::Machine,
    title: &str,
    has_custom_title: bool,
    local_home: &Path,
) -> Option<String> {
    let raw = tabs::dedup_remote_program(session.program_title(), Some(machine))?;
    let cleaned = crate::tab_title::strip_decorative_prefix(raw)
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ");
    if cleaned.is_empty()
        || crate::tab_title::looks_like_context(&cleaned, session.display_cwd(), local_home)
    {
        return None;
    }
    let shell_base = Path::new(
        session
            .shell_name
            .split_whitespace()
            .next()
            .unwrap_or(&session.shell_name),
    )
    .file_name()
    .and_then(|n| n.to_str())
    .unwrap_or(&session.shell_name);
    if cleaned.eq_ignore_ascii_case(title) || cleaned.eq_ignore_ascii_case(shell_base) {
        return None;
    }
    // Custom-named terminals always surface a distinct running program title on line 2.
    // Auto-named terminals surface line 2 only when the OSC title carries richer detail
    // than the first-word tab title (e.g. `cargo test --workspace` or task summary).
    if has_custom_title || cleaned.split_whitespace().count() > 1 {
        Some(cleaned)
    } else {
        None
    }
}

fn link_siblings(nav: &mut [NavNode], indices: &[usize]) {
    let first = indices.first().copied();
    let last = indices.last().copied();
    for (pos, &idx) in indices.iter().enumerate() {
        nav[idx].first_same_level = first;
        nav[idx].last_same_level = last;
        if pos > 0 {
            nav[idx].prev_same_level = Some(indices[pos - 1]);
        }
        if pos + 1 < indices.len() {
            nav[idx].next_same_level = Some(indices[pos + 1]);
        }
    }
}

fn remote_net_summary(state: &AppState, machine: &crate::config::Machine) -> Option<ProxyIcon> {
    if machine.is_local() {
        return None;
    }
    let summary = state.host_network_summary(&machine.id);
    if summary.stale_upstream > 0 {
        return Some(ProxyIcon::Stale);
    }
    if summary.env_degraded > 0 {
        return Some(ProxyIcon::Failed);
    }
    let sharing = machine.share_network || state.shared_port(&machine.id).is_some();
    match (summary.not_shared, summary.env_working) {
        (_, 0) if !sharing => None,
        (0, 0) if summary.unknown == 0 => Some(ProxyIcon::preference(machine)),
        (_, 0) | (0, _) if summary.unknown > 0 => Some(ProxyIcon::Unknown),
        (_, 0) => Some(ProxyIcon::Direct),
        (0, _) => Some(ProxyIcon::Env),
        _ => Some(ProxyIcon::Mixed),
    }
}

pub(super) fn build(ui: &Ui, state: &AppState) -> TreeModel {
    let home = crate::config::home_dir();
    let active_page_id = &state.config.active_page_id;
    let active_machine_id = state
        .config
        .page(active_page_id)
        .map(|p| p.machine_id.as_str());
    let focused_sid = state.focused_id();

    let mut branches = Vec::new();
    let mut nav = Vec::new();
    let mut machine_nav_indices = Vec::new();
    let mut page_nav_indices = Vec::new();
    let mut leaf_nav_indices = Vec::new();
    let mut default_selected = None;
    let mut active_page_nav = None;

    for machine in &state.config.machines {
        if !machine_shown_on_graph(ui, state, machine) {
            continue;
        }

        let presence = state.machine_presence(&machine.id);
        let online = machine.is_local() || presence.connected;
        let connecting = !machine.is_local() && presence.connecting;
        let detached = !machine.is_local()
            && state.host_phase(&machine.id) == crate::core::host_lifecycle::HostPhase::Detached;
        let forward_count = ui
            .mappings
            .iter()
            .filter(|m| m.machine_id == machine.id)
            .count();
        let inspected = state.inspected_machine() == Some(machine.id.as_str());
        let in_focus_chain = active_machine_id == Some(machine.id.as_str());
        let net_summary = remote_net_summary(state, machine);

        let all_pages: Vec<&crate::config::WorkPage> = state.config.pages_of(&machine.id).collect();
        let mut visible_pages = Vec::new();
        for page in all_pages {
            let view = state.pages.get(&page.id);
            let sids: Vec<usize> = view
                .map(|v| {
                    v.tabs
                        .iter()
                        .copied()
                        .filter(|&sid| {
                            state
                                .session(sid)
                                .is_some_and(|s| !matches!(s.status(), SessionStatus::Dormant))
                        })
                        .collect()
                })
                .unwrap_or_default();
            visible_pages.push((page, sids));
        }

        let m_nav_idx = nav.len();
        nav.push(NavNode {
            target: OverviewTarget::Machine(machine.id.clone()),
            parent: None,
            first_child: None,
            preferred_child: None,
            prev_same_level: None,
            next_same_level: None,
            first_same_level: None,
            last_same_level: None,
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
        let mut preferred_page_nav = None;
        let mut first_attn_page_nav = None;

        for (page, sids) in visible_pages {
            let p_nav_idx = nav.len();
            nav.push(NavNode {
                target: OverviewTarget::Page(page.id.clone()),
                parent: Some(m_nav_idx),
                first_child: None,
                preferred_child: None,
                prev_same_level: None,
                next_same_level: None,
                first_same_level: None,
                last_same_level: None,
            });
            first_child_nav.get_or_insert(p_nav_idx);
            page_nav_indices.push(p_nav_idx);
            let is_current = &page.id == active_page_id;
            if is_current {
                active_page_nav = Some(p_nav_idx);
                preferred_page_nav = Some(p_nav_idx);
            }
            let page_active_sid = state.pages.get(&page.id).and_then(|v| v.active);

            let short_titles = tabs::page_titles(state, &page.id);
            let mut terminals = Vec::new();
            let mut page_counts = StatusCounts::default();
            let mut first_leaf_nav = None;
            let mut preferred_leaf_nav = None;
            let mut first_attn_leaf_nav = None;
            for sid in sids {
                let Some(session) = state.session(sid) else {
                    continue;
                };
                let title = short_titles
                    .get(&sid)
                    .cloned()
                    .unwrap_or_else(|| session.shell_name.clone());
                let state_kind = if let Some(badge) = SignalBadge::for_session(state, session) {
                    TerminalState::Signal(badge)
                } else {
                    match session.status() {
                        SessionStatus::Connecting(_) => TerminalState::Connecting,
                        SessionStatus::Lost(_)
                        | SessionStatus::Exited(_)
                        | SessionStatus::Missing => TerminalState::Stopped,
                        SessionStatus::Running | SessionStatus::Dormant => TerminalState::Idle,
                    }
                };
                let state_label = state_kind.label(ui);
                page_counts.record(state_kind);
                let has_custom = state.custom_tab_title(sid).is_some() || session.agent_active();
                let dir_sub =
                    terminal_subtitle(session.display_cwd(), &page.cwd, &home, machine.is_local())
                        .filter(|sub| sub != &title);
                let prog_sub =
                    terminal_program_context(session, machine, &title, has_custom, &home);
                let subtitle = match (prog_sub.as_deref(), dir_sub.as_deref()) {
                    (Some(prog), Some(dir)) if prog != dir => Some(format!("{prog} · {dir}")),
                    (Some(prog), _) => Some(prog.to_owned()),
                    (None, Some(dir)) => Some(dir.to_owned()),
                    (None, None) => None,
                };
                let full_cwd =
                    shorten_display_cwd(session.display_cwd(), &home, machine.is_local());
                let tip = match prog_sub.as_deref() {
                    Some(prog) => format!("{title}\n{prog}\n{full_cwd}\n{state_label}"),
                    None => format!("{title}\n{full_cwd}\n{state_label}"),
                };
                let focused = is_current && focused_sid == Some(sid);
                let t_nav_idx = nav.len();
                nav.push(NavNode {
                    target: OverviewTarget::Session {
                        page_id: page.id.clone(),
                        session_id: sid,
                    },
                    parent: Some(p_nav_idx),
                    first_child: None,
                    preferred_child: None,
                    prev_same_level: None,
                    next_same_level: None,
                    first_same_level: None,
                    last_same_level: None,
                });
                first_leaf_nav.get_or_insert(t_nav_idx);
                if page_active_sid == Some(sid) {
                    preferred_leaf_nav = Some(t_nav_idx);
                }
                if state_kind.needs_attention() {
                    first_attn_leaf_nav.get_or_insert(t_nav_idx);
                }
                leaf_nav_indices.push(t_nav_idx);
                if focused {
                    default_selected = Some(t_nav_idx);
                }
                let board_enabled_for_page = state.workspace_blackboard_enabled(&page.id);
                let agent_avatar_handle = if board_enabled_for_page && session.agent_active() {
                    session.daemon_handle().map(str::to_owned).or_else(|| {
                        state
                            .pages
                            .get(&page.id)
                            .and_then(|v| v.tab_meta.get(&sid))
                            .and_then(|m| m.handle.clone())
                    })
                } else {
                    None
                };
                terminals.push(TerminalLeaf {
                    nav_idx: t_nav_idx,
                    session_id: sid,
                    page_id: page.id.clone(),
                    pinned: state.tab_pinned(sid),
                    title,
                    subtitle,
                    agent_avatar_handle,
                    state_kind,
                    tooltip: tip,
                    focused,
                    in_focus_chain: focused,
                });
            }

            machine_counts.merge(page_counts);
            if page_counts.needs_attention() {
                first_attn_page_nav.get_or_insert(p_nav_idx);
            }
            nav[p_nav_idx].first_child = first_leaf_nav;
            nav[p_nav_idx].preferred_child = preferred_leaf_nav
                .or(first_attn_leaf_nav)
                .or(first_leaf_nav);
            let blackboard_enabled = state.workspace_blackboard_enabled(&page.id);
            #[cfg(unix)]
            let board_unread = if blackboard_enabled {
                state.board_unread_for_page(&page.id)
            } else {
                0
            };
            #[cfg(not(unix))]
            let board_unread = 0;
            page_branches.push(PageBranch {
                nav_idx: p_nav_idx,
                id: page.id.clone(),
                machine_id: machine.id.clone(),
                is_root: page.is_root(),
                title: page.display_name(ui.messages).to_owned(),
                cwd: shorten_display_cwd(&page.cwd, &home, machine.is_local()),
                inspected: state.inspected_page() == Some(page.id.as_str()),
                in_focus_chain: is_current,
                blackboard_enabled,
                board_unread,
                counts: page_counts,
                terminals,
            });
        }

        nav[m_nav_idx].first_child = first_child_nav;
        nav[m_nav_idx].preferred_child = preferred_page_nav
            .or(first_attn_page_nav)
            .or(first_child_nav);
        branches.push(MachineBranch {
            nav_idx: m_nav_idx,
            id: machine.id.clone(),
            is_local: machine.is_local(),
            name,
            online,
            connecting,
            detached,
            net_summary,
            forward_count,
            inspected,
            in_focus_chain,
            tooltip,
            counts: machine_counts,
            pages: page_branches,
        });
    }

    link_siblings(&mut nav, &machine_nav_indices);
    link_siblings(&mut nav, &page_nav_indices);
    link_siblings(&mut nav, &leaf_nav_indices);

    let default_selected = default_selected.or(active_page_nav).unwrap_or(0);
    TreeModel {
        branches,
        nav,
        default_selected,
    }
}

#[derive(Clone, Copy)]
struct NodeSurfaceStyle {
    fill: rune::Color,
    border: rune::Color,
    border_width: f32,
    hover_border: rune::Color,
    glow: Option<rune::Shadow>,
}

/// Visual focus hierarchy for Overview graph cards (consistent with Work Mode tabs):
/// 1. Keyboard/cursor selection (`selected`) is an unmistakable theme-accent focal point
///    (subtle accent wash, 1.5px accent border, soft focal shadow, inset left accent bar;
///    no redundant Enter keycap).
/// 2. Open right-side inspector (`inspected`) keeps a softer secondary accent outline.
/// 3. Active Work Mode origin (`in_focus_chain`) stays calmly recognizable as an anchor
///    without competing against the live cursor.
fn node_surface(
    ui: &Ui,
    in_focus_chain: bool,
    selected: bool,
    inspected: bool,
) -> NodeSurfaceStyle {
    if selected {
        return NodeSurfaceStyle {
            fill: ui.accent.alpha(if inspected { 0.17 } else { 0.14 }),
            border: ui.accent.alpha(0.72),
            border_width: 1.5,
            hover_border: ui.accent.alpha(0.88),
            glow: Some(rune::Shadow {
                y: 2.0,
                blur: 12.0,
                color: ui.accent.alpha(0.22),
                ..Default::default()
            }),
        };
    }
    if inspected {
        return NodeSurfaceStyle {
            fill: ui.accent.alpha(0.075),
            border: ui.accent.alpha(0.42),
            border_width: 1.25,
            hover_border: ui.accent.alpha(0.58),
            glow: None,
        };
    }
    if in_focus_chain {
        return NodeSurfaceStyle {
            fill: ui.raised.alpha(0.80),
            border: ui.accent.alpha(0.26),
            border_width: 1.0,
            hover_border: ui.accent.alpha(0.42),
            glow: None,
        };
    }
    NodeSurfaceStyle {
        fill: ui.raised.alpha(0.48),
        border: ui.foreground.alpha(0.075),
        border_width: 1.0,
        hover_border: ui.foreground.alpha(0.18),
        glow: None,
    }
}

fn selected_rail(ui: &Ui, key: String) -> El {
    col()
        .key(key)
        .inert()
        .absolute(3., 0.)
        .h_full()
        .py(10.)
        .justify_center()
        .child(el().w(3.).h_full().radius(1.5).fill(ui.accent))
}

#[derive(Clone)]
struct CanvasDragMetrics {
    card_y: f32,
    card_h: f32,
    group_top_y: f32,
    slot_gap: f32,
    slot_spans: Vec<f32>,
    self_slot: usize,
    min_y: f32,
    max_y: f32,
}

fn drag_is_active(state: &AppState, item: &crate::app::OverviewDragItem) -> bool {
    state
        .overview_drag
        .as_ref()
        .is_some_and(|d| d.active && &d.item == item)
}

fn apply_drag_lift(ui: &Ui, card: El) -> El {
    card.fill(ui.raised)
        .border(1.25, ui.foreground.alpha(if ui.dark { 0.24 } else { 0.20 }))
        .box_shadow(rune::Shadow {
            y: 10.0,
            blur: 24.0,
            color: c(0x000000).alpha(if ui.dark { 0.38 } else { 0.16 }),
            ..Default::default()
        })
        .motion(Spring::NONE)
}

#[allow(clippy::too_many_arguments)]
fn attach_overview_interaction(
    area: El,
    item: crate::app::OverviewDragItem,
    can_drag: bool,
    metrics: Option<CanvasDragMetrics>,
    nav_idx: usize,
    target: OverviewTarget,
    focus_hint: crate::app::OverviewFocusHint,
    select_on_click: bool,
    reorder: impl Fn(&mut AppState, isize) -> bool + 'static,
) -> El {
    if !can_drag {
        return area.on_press(move |s: &mut AppState, _: &mut Tx| {
            if s.renaming.is_none() && s.tab_renaming.is_none() {
                if select_on_click {
                    s.overview_select_hint = None;
                    if let Panel::Overview { selected, .. } = &mut s.panel {
                        *selected = Some(nav_idx);
                    }
                }
                target.open(s);
            }
        });
    }
    area.on_drag(move |s: &mut AppState, drag: &mut Drag, tx: &mut Tx| {
        const LIST_REORDER_STEP: f32 = 38.0;
        const DRAG_DEADZONE: f32 = 4.0;
        const MIDPOINT_HYSTERESIS: f32 = 6.0;
        if s.renaming.is_some() || s.tab_renaming.is_some() {
            if matches!(drag.phase, Phase::Up) {
                s.overview_drag = None;
            }
            return;
        }
        let [_, window_y] = drag.window_point();
        match drag.phase {
            Phase::Down => {
                let (
                    start_card_y,
                    card_h,
                    min_y,
                    max_y,
                    group_top_y,
                    slot_gap,
                    slot_spans,
                    current_slot,
                ) = match &metrics {
                    Some(m) => (
                        m.card_y,
                        m.card_h,
                        m.min_y,
                        m.max_y,
                        m.group_top_y,
                        m.slot_gap,
                        m.slot_spans.clone(),
                        m.self_slot,
                    ),
                    None => (0.0, 0.0, 0.0, 0.0, 0.0, ROW_GAP, Vec::new(), 0),
                };
                s.overview_drag = Some(crate::app::OverviewDrag {
                    item: item.clone(),
                    start_window_y: window_y,
                    current_window_y: window_y,
                    start_card_y,
                    card_h,
                    min_y,
                    max_y,
                    group_top_y,
                    slot_gap,
                    slot_spans,
                    current_slot,
                    anchor_y: window_y,
                    active: false,
                    reordered: false,
                });
            }
            Phase::Move => {
                let mut steps: Vec<isize> = Vec::new();
                if let Some(d) = s.overview_drag.as_mut()
                    && d.item == item
                {
                    d.current_window_y = window_y;
                    if !d.active && (window_y - d.start_window_y).abs() >= DRAG_DEADZONE {
                        d.active = true;
                    }
                    if d.active {
                        if !d.slot_spans.is_empty() {
                            let live_y = (d.start_card_y + (window_y - d.start_window_y))
                                .clamp(d.min_y, d.max_y);
                            let live_center = live_y + d.card_h * 0.5;
                            while d.current_slot > 0 {
                                let mid = (d.slot_center(d.current_slot - 1)
                                    + d.slot_center(d.current_slot))
                                    * 0.5;
                                if live_center < mid - MIDPOINT_HYSTERESIS {
                                    d.swap_slot(-1);
                                    steps.push(-1);
                                } else {
                                    break;
                                }
                            }
                            while d.current_slot + 1 < d.slot_spans.len() {
                                let mid = (d.slot_center(d.current_slot)
                                    + d.slot_center(d.current_slot + 1))
                                    * 0.5;
                                if live_center > mid + MIDPOINT_HYSTERESIS {
                                    d.swap_slot(1);
                                    steps.push(1);
                                } else {
                                    break;
                                }
                            }
                        } else {
                            let dy = window_y - d.anchor_y;
                            if dy >= LIST_REORDER_STEP {
                                steps.push(1);
                                d.anchor_y = window_y;
                            } else if dy <= -LIST_REORDER_STEP {
                                steps.push(-1);
                                d.anchor_y = window_y;
                            }
                        }
                    }
                }
                let mut moved = false;
                for step in steps {
                    if reorder(s, step) {
                        moved = true;
                    }
                }
                if moved {
                    tx.animated();
                    s.set_overview_focus_hint(focus_hint.clone());
                    if let Some(d) = s.overview_drag.as_mut()
                        && d.item == item
                    {
                        d.reordered = true;
                    }
                }
            }
            Phase::Up => {
                let dropped = s.overview_drag.take();
                if drag.cancelled() {
                    return;
                }
                let was_active = dropped.as_ref().is_some_and(|d| d.active);
                let was_reordered = dropped.as_ref().is_some_and(|d| d.reordered);
                if was_active {
                    tx.animated();
                    if was_reordered {
                        s.save();
                    }
                } else if drag.dx.abs() < DRAG_DEADZONE && drag.dy.abs() < DRAG_DEADZONE {
                    if select_on_click {
                        s.overview_select_hint = None;
                        if let Panel::Overview { selected, .. } = &mut s.panel {
                            *selected = Some(nav_idx);
                        }
                    }
                    target.open(s);
                }
            }
        }
    })
}

fn apply_card_surface(node: El, style: NodeSurfaceStyle, hover_fill: rune::Color) -> El {
    let mut node = node
        .fill(style.fill)
        .border(style.border_width, style.border)
        .hover(hover_fill)
        .hover_border(style.hover_border);
    if let Some(glow) = style.glow {
        node = node.box_shadow(glow);
    }
    node
}

/// Unified single-source read-only latency readout for a remote machine card.
fn readonly_machine_latency(
    ui: &Ui,
    state: &AppState,
    machine: &crate::config::Machine,
) -> Option<El> {
    use crate::latency::Reading;
    if machine.is_local() {
        return None;
    }
    let endpoint = state.connection_endpoint(machine)?;
    let snapshot = state.probes.snapshot(&endpoint);
    let (label, color) = match snapshot.as_ref().map(|s| s.reading) {
        Some(Reading::Timed(d)) => (latency_duration(d), terminal_latency_color(ui, d)),
        Some(Reading::TimedOut) => (tr!(ui, "latency.timeout").to_owned(), ui.danger),
        Some(Reading::Unreachable) => (tr!(ui, "latency.unreachable").to_owned(), ui.danger),
        Some(Reading::Pending) | None => ("…".to_owned(), ui.faint),
        Some(Reading::Unknown) => (tr!(ui, "latency.unknown").to_owned(), ui.faint),
    };
    let mut tip = vec![format!("{}: {label}", tr!(ui, "latency.title"))];
    if let Some(snap) = snapshot {
        if let Some(jitter) = snap.statistics.jitter {
            tip.push(format!(
                "{}: {}",
                tr!(ui, "latency.jitter"),
                latency_duration(jitter)
            ));
        }
        if snap.statistics.sample_count > 0 {
            let rate = snap
                .statistics
                .timeout_rate
                .map_or(0., |r| (r * 100.).round());
            tip.push(format!(
                "{}: {}% ({}/{})",
                tr!(ui, "latency.timeoutRate"),
                rate,
                snap.statistics.timeout_count,
                snap.statistics.sample_count
            ));
        }
    }
    Some(
        text(label)
            .key(format!("overview-machine-latency-{}", machine.id))
            .help(tip.join("\n"))
            .font(label_font(12., 520.).mono())
            .color(color)
            .nowrap()
            .shrink_by(0.),
    )
}

fn machine_meta_row(ui: &Ui, branch: &MachineBranch) -> Option<El> {
    if !branch.has_meta_row() {
        return None;
    }
    let mut meta = row()
        .key(format!("overview-machine-meta-{}", branch.id))
        .w_full()
        .h(18.)
        .center_y()
        .gap(5.)
        .min_w(0.);
    if let Some(proxy) = branch.net_summary {
        meta = meta
            .child(
                proxy
                    .render(ui, icon_size::INLINE)
                    .key(format!("overview-network-{}", branch.id))
                    .label(proxy.label(ui))
                    .help(tooltip::proxy(ui, proxy, None, None))
                    .shrink_by(0.),
            )
            .child(
                text(proxy.label(ui))
                    .font(label_font(12., 520.))
                    .color(if proxy.is_error() { ui.danger } else { ui.body })
                    .min_w(0.)
                    .shrink()
                    .truncate_fade(),
            );
    }

    if branch.forward_count > 0 {
        if branch.net_summary.is_some() {
            meta = meta.child(text("·").font(label_font(12., 500.)).color(ui.faint));
        }
        meta = meta
            .child(
                symbol(&PORT_FORWARD, icon_size::INLINE, ui.accent)
                    .label(tr!(ui, "tools.forwards"))
                    .help(tr!(
                        ui,
                        "control.forwardsCount",
                        count = branch.forward_count
                    ))
                    .shrink_by(0.),
            )
            .child(
                text(branch.forward_count.to_string())
                    .font(label_font(12., 560.).mono())
                    .color(ui.body)
                    .nowrap(),
            );
    }

    Some(meta)
}

fn card_add_button(
    ui: &Ui,
    key: String,
    tooltip: &'static str,
    on_press: impl Fn(&mut AppState) + 'static,
) -> El {
    button(ui, row())
        .key(key)
        .role("button")
        .label(tooltip)
        .help(tooltip)
        .size(24., 24.)
        .radius(6.)
        .center()
        .shrink_by(0.)
        .fill(rune::Color::TRANSPARENT)
        .hover(ui.accent.alpha(0.14))
        .on_press(on_press)
        .child(symbol(&PLUS, 13., ui.muted))
}

#[allow(clippy::too_many_arguments)]
fn machine_card(
    ui: &Ui,
    state: &AppState,
    branch: &MachineBranch,
    visible_machines: &[String],
    width: f32,
    selected: bool,
    target: OverviewTarget,
    drag_metrics: Option<CanvasDragMetrics>,
) -> El {
    let counts = branch.counts;
    let machine = state.config.machine(&branch.id);
    // The connection dot has a single meaning, even when a program fails.
    let dot_color = if branch.detached {
        ui.accent
    } else if branch.connecting {
        ui.warning
    } else if branch.online {
        ui.online
    } else {
        ui.faint.alpha(0.65)
    };
    let mut dot = el()
        .key(format!("overview-machine-connection-{}", branch.id))
        .size(8., 8.)
        .radius(4.)
        .fill(dot_color)
        .shrink_by(0.);
    if branch.connecting && !ui.reduce_motion {
        dot = dot.cycle(BREATHE_CYCLE);
    }
    let indicator = row().size(16., 16.).center().shrink_by(0.).child(dot);

    let add_page_id = branch.id.clone();
    let tip = tooltip::lines([branch.tooltip.as_str(), counts.summary_tooltip(ui).as_str()]);
    let mut header = row()
        .key(format!("overview-machine-header-{}", branch.id))
        .w_full()
        .h(24.)
        .center_y()
        .gap(6.)
        .child(
            text(branch.name.clone())
                .min_w(0.)
                .grow(1.)
                .truncate_fade()
                .font(label_font(14., 640.))
                .color(ui.foreground),
        );
    // At narrow graph widths reserve space for the machine name and latency.
    // The full breakdown stays in the machine's accessible label and tooltip.
    let spare = width - if branch.is_local { 135. } else { 200. };
    let slots = if spare >= 82. {
        2
    } else if spare >= 42. {
        1
    } else {
        0
    };
    for (status, count) in counts
        .present()
        .filter(|(status, _)| status.needs_attention())
        .take(slots)
    {
        let TerminalState::Signal(badge) = status else {
            continue;
        };
        let (icon, tone, label) = tabs::signal_visuals(ui, badge);
        header = header.child(
            row()
                .key(format!("overview-machine-{}-{badge:?}", branch.id))
                .center_y()
                .gap(3.)
                .shrink_by(0.)
                .label(format!("{label} {count}"))
                .child(symbol(icon, icon_size::INLINE, tone))
                .child(
                    text(count.to_string())
                        .font(label_font(12., 570.).mono())
                        .color(ui.body),
                ),
        );
    }
    if let Some(m) = machine
        && let Some(lat) = readonly_machine_latency(ui, state, m)
    {
        header = header.child(lat);
    }

    let style = node_surface(ui, branch.in_focus_chain, selected, branch.inspected);
    let nav_idx = branch.nav_idx;
    let can_drag = visible_machines.len() > 1;
    let drag_item = crate::app::OverviewDragItem::Machine(branch.id.clone());
    let is_dragging = drag_is_active(state, &drag_item);
    let full_tip = tooltip::lines([
        tip.as_str(),
        if can_drag {
            tr!(ui, "machine.dragReorderHint")
        } else {
            ""
        },
    ]);
    let drag_machine_id = branch.id.clone();
    let drag_visible: std::collections::HashSet<String> =
        visible_machines.iter().cloned().collect();
    let open_area = attach_overview_interaction(
        row()
            .key(item_key(state, branch.nav_idx))
            .role("button")
            .checked(branch.inspected)
            .label(tip)
            .help(full_tip)
            .min_w(0.)
            .grow(1.)
            .h_full()
            .gap(8.)
            .center_y()
            .preserve_focus_on_press(true)
            .cursor(if is_dragging {
                rune::Cursor::Grabbing
            } else if can_drag {
                rune::Cursor::Grab
            } else {
                rune::Cursor::Pointer
            }),
        drag_item,
        can_drag,
        drag_metrics,
        nav_idx,
        target,
        crate::app::OverviewFocusHint::Machine(branch.id.clone()),
        true,
        move |s, step| {
            s.config
                .move_machine_among(&drag_machine_id, &drag_visible, step)
        },
    )
    .child(indicator)
    .child(
        col()
            .min_w(0.)
            .grow(1.)
            .gap(4.)
            .center_y()
            .child(header)
            .children(machine_meta_row(ui, branch)),
    );

    let mut card = row()
        .key(format!("overview-machine-card-{}", branch.id))
        .w_full()
        .h_full()
        .pl(12.)
        .pr(7.)
        .gap(4.)
        .center_y()
        .radius(10.)
        .clip_rounded(10.);
    card = apply_card_surface(card, style, ui.foreground.alpha(0.035));
    if selected && !is_dragging {
        card = card.child(selected_rail(
            ui,
            format!("overview-selected-rail-machine-{}", branch.id),
        ));
    }
    if is_dragging {
        card = apply_drag_lift(ui, card);
    }
    card.child(open_area).child(card_add_button(
        ui,
        format!("overview-machine-add-page-{}", branch.id),
        tr!(ui, "home.newWorkspace"),
        move |s| s.create_workspace_on(&add_page_id),
    ))
}

fn page_status_signal(ui: &Ui, page: &PageBranch) -> El {
    let key = format!("overview-signal-{}", page.id);
    if let Some((state, _)) = page.counts.present().next() {
        state.icon(ui, key).help(page.counts.summary_tooltip(ui))
    } else {
        tabs::idle_icon_sized(ui, key, icon_size::LEAD).shrink_by(0.)
    }
}

fn page_card(
    ui: &Ui,
    state: &AppState,
    page: &PageBranch,
    selected: bool,
    target: OverviewTarget,
    drag_metrics: Option<CanvasDragMetrics>,
) -> El {
    let renaming = state
        .renaming
        .as_ref()
        .filter(|(id, _)| *id == page.id)
        .map(|(_, field)| field);
    let info = if let Some(field) = renaming {
        col().min_w(0.).grow(1.).center_y().child(
            text_input(field, field_font())
                .key(RENAME_FIELD)
                .label(tr!(ui, "workspace.rename"))
                .single_line()
                .w_full()
                .h(28.)
                .px(6.)
                .py(3.)
                .radius(5.)
                .fill(ui.field_bg)
                .border(1., ui.accent)
                .color(ui.foreground)
                .on_edit(|s: &mut AppState| s.rename_field())
                .on_submit(|s: &mut AppState, _: &mut Tx| s.commit_rename())
                .on_escape(|s: &mut AppState, _: &mut Tx| s.cancel_rename()),
        )
    } else {
        col()
            .min_w(0.)
            .grow(1.)
            .gap(2.)
            .child(
                text(page.title.clone())
                    .key(format!("overview-title-{}", page.id))
                    .w_full()
                    .min_w(0.)
                    .truncate_fade()
                    .font(label_font(
                        13.5,
                        if page.in_focus_chain || page.inspected {
                            650.
                        } else {
                            600.
                        },
                    ))
                    .color(ui.foreground),
            )
            .child(
                text(page.cwd.clone())
                    .w_full()
                    .min_w(0.)
                    .truncate_fade()
                    .font(label_font(12., 450.).mono())
                    .color(ui.muted),
            )
    };

    let style = node_surface(ui, page.in_focus_chain, selected, page.inspected);
    let nav_idx = page.nav_idx;
    let add_term_id = page.id.clone();
    let can_drag = !page.is_root
        && state
            .config
            .pages_of(&page.machine_id)
            .filter(|s| !s.is_root())
            .count()
            > 1;
    let drag_item = crate::app::OverviewDragItem::Page {
        machine_id: page.machine_id.clone(),
        page_id: page.id.clone(),
    };
    let is_dragging = drag_is_active(state, &drag_item);
    let page_tip = tooltip::lines([
        page.title.as_str(),
        page.cwd.as_str(),
        page.counts.summary_tooltip(ui).as_str(),
        if can_drag {
            tr!(ui, "workspace.dragReorderHint")
        } else {
            ""
        },
    ]);
    let drag_page_id = page.id.clone();
    let open_area = attach_overview_interaction(
        row()
            .key(item_key(state, page.nav_idx))
            .role("button")
            .checked(page.inspected)
            .label(format!("{} {}", page.title, page.cwd))
            .help(page_tip)
            .min_w(0.)
            .grow(1.)
            .h_full()
            .gap(8.)
            .center_y()
            .preserve_focus_on_press(true)
            .cursor(if is_dragging {
                rune::Cursor::Grabbing
            } else if can_drag {
                rune::Cursor::Grab
            } else {
                rune::Cursor::Pointer
            }),
        drag_item,
        can_drag,
        drag_metrics,
        nav_idx,
        target,
        crate::app::OverviewFocusHint::Page(page.id.clone()),
        true,
        move |s, step| s.config.move_page(&drag_page_id, step),
    )
    .child(page_status_signal(ui, page))
    .child(info);
    let mut card = row()
        .key(format!("overview-page-card-{}", page.id))
        .w_full()
        .h_full()
        .pl(12.)
        .pr(7.)
        .center_y()
        .gap(4.)
        .radius(9.)
        .clip_rounded(9.);
    card = apply_card_surface(card, style, ui.foreground.alpha(0.04));
    if selected && !is_dragging {
        card = card.child(selected_rail(
            ui,
            format!("overview-selected-rail-page-{}", page.id),
        ));
    }
    if is_dragging {
        card = apply_drag_lift(ui, card);
    }
    card = card.child(open_area);
    // Opt-in Blackboard entry: only visible when this workspace has Blackboard enabled.
    if page.blackboard_enabled {
        let board_page_id = page.id.clone();
        let unread = page.board_unread;
        let mut pill = button(ui, row())
            .key(format!("overview-page-board-{}", page.id))
            .role("button")
            .label(tr!(ui, "board.tabTitle"))
            .help(tr!(ui, "board.openFromOverview"))
            .h(24.)
            .radius(6.)
            .center()
            .shrink_by(0.)
            .fill(if unread > 0 {
                ui.foreground.alpha(if ui.dark { 0.09 } else { 0.08 })
            } else {
                ui.foreground.alpha(if ui.dark { 0.04 } else { 0.035 })
            })
            .hover(ui.foreground.alpha(if ui.dark { 0.12 } else { 0.10 }))
            .on_press(move |s: &mut AppState| s.open_workspace_blackboard(&board_page_id))
            .child(symbol(
                &MESSAGE_SQUARE,
                12.5,
                if unread > 0 { ui.foreground } else { ui.muted },
            ));
        if unread > 0 {
            pill = pill
                .px(6.)
                .gap(4.)
                .child(dot(ui.accent).shrink_by(0.))
                .child(
                    text(super::chrome::badge_count_text(unread))
                        .font(label_font(11., 640.).mono())
                        .color(ui.foreground)
                        .nowrap(),
                );
        } else {
            pill = pill.w(24.);
        }
        card = card.child(pill);
    }
    card.child(card_add_button(
        ui,
        format!("overview-page-add-term-{}", page.id),
        tr!(ui, "terminal.add"),
        move |s| s.add_terminal_in_page(&add_term_id),
    ))
}

fn terminal_card(
    ui: &Ui,
    state: &AppState,
    leaf: &TerminalLeaf,
    sibling_terms: &[usize],
    selected: bool,
    target: OverviewTarget,
    drag_metrics: Option<CanvasDragMetrics>,
) -> El {
    let sid = leaf.session_id;
    let nav_idx = leaf.nav_idx;
    let state_key = format!("overview-term-signal-{sid}");
    let is_attention = leaf.state_kind.needs_attention();

    let status_el = match &leaf.agent_avatar_handle {
        Some(handle) => super::avatar::pixel_avatar(ui, handle, 22., 6.),
        None => leaf.state_kind.icon(ui, state_key),
    };
    let renaming_field = state
        .tab_renaming
        .as_ref()
        .filter(|(id, _)| *id == sid)
        .map(|(_, field)| field);

    let info = if let Some(field) = renaming_field {
        col().min_w(0.).grow(1.).center_y().child(
            text_input(field, field_font())
                .key(RENAME_FIELD)
                .label(tr!(ui, "terminal.rename"))
                .single_line()
                .w_full()
                .h(26.)
                .px(6.)
                .py(2.)
                .radius(5.)
                .fill(ui.field_bg)
                .border(1., ui.accent)
                .color(ui.foreground)
                .on_edit(|s: &mut AppState| s.tab_rename_field())
                .on_submit(|s: &mut AppState, _: &mut Tx| {
                    s.commit_tab_rename();
                })
                .on_escape(|s: &mut AppState, _: &mut Tx| s.cancel_tab_rename()),
        )
    } else {
        let mut info = col().min_w(0.).grow(1.).gap(2.).child(
            text(leaf.title.clone())
                .key(format!("overview-terminal-title-{sid}"))
                .w_full()
                .min_w(0.)
                .truncate_fade()
                .font(label_font(
                    13.5,
                    if selected {
                        650.
                    } else if leaf.in_focus_chain || is_attention {
                        600.
                    } else {
                        520.
                    },
                ))
                .color(
                    if selected
                        || leaf.in_focus_chain
                        || is_attention
                        || leaf.state_kind.is_working()
                    {
                        ui.foreground
                    } else {
                        ui.body
                    },
                ),
        );
        if let Some(sub) = &leaf.subtitle {
            info = info.child(
                text(sub.clone())
                    .key(format!("overview-terminal-sub-{sid}"))
                    .w_full()
                    .min_w(0.)
                    .truncate_fade()
                    .font(label_font(12., 450.).mono())
                    .color(if selected { ui.body } else { ui.muted }),
            );
        }
        info
    };

    let style = node_surface(ui, leaf.in_focus_chain, selected, false);
    let can_drag = sibling_terms.len() > 1 && renaming_field.is_none();
    let drag_item = crate::app::OverviewDragItem::Terminal {
        page_id: leaf.page_id.clone(),
        session_id: sid,
    };
    let is_dragging = drag_is_active(state, &drag_item);
    let term_tip = tooltip::lines([
        leaf.tooltip.as_str(),
        if can_drag {
            tr!(ui, "terminal.dragReorderHint")
        } else {
            ""
        },
    ]);
    let drag_page_id = leaf.page_id.clone();
    let open_area = attach_overview_interaction(
        row()
            .key(item_key(state, leaf.nav_idx))
            .role("button")
            .checked(leaf.focused)
            .label(match &leaf.subtitle {
                Some(sub) => format!("{} {sub}", leaf.title),
                None => leaf.title.clone(),
            })
            .help(term_tip)
            .min_w(0.)
            .grow(1.)
            .h_full()
            .gap(8.)
            .center_y()
            .preserve_focus_on_press(true)
            .cursor(if is_dragging {
                rune::Cursor::Grabbing
            } else if can_drag {
                rune::Cursor::Grab
            } else {
                rune::Cursor::Pointer
            }),
        drag_item,
        can_drag,
        drag_metrics,
        nav_idx,
        target,
        crate::app::OverviewFocusHint::Session(sid),
        false,
        move |s, step| s.move_terminal_in_page(&drag_page_id, sid, step),
    )
    .on_secondary_press(move |s: &mut AppState, _, tx: &mut Tx| {
        s.overview_select_hint = None;
        if let Panel::Overview { selected, .. } = &mut s.panel {
            *selected = Some(nav_idx);
        }
        s.start_terminal_rename(sid, tx);
    })
    .child(status_el)
    .child(info);

    let mut trailing = row().size(22., 22.).shrink_by(0.).center().child(
        glyph_button(
            ui,
            format!("overview-term-close-{sid}"),
            tr!(ui, "terminal.close"),
            &CLOSE,
            move |s, _| s.request_close_from_overview(sid),
        )
        .size(22., 22.)
        .shrink_by(0.)
        .group_opacity(0., 1.),
    );
    if renaming_field.is_none() && !selected && !is_dragging && leaf.focused {
        trailing = trailing.child(
            row()
                .key(format!("overview-term-origin-{sid}"))
                .inert()
                .absolute(0., 0.)
                .size(22., 22.)
                .center()
                .group_opacity(1., 0.)
                .child(dot(ui.accent.alpha(0.76))),
        );
    }

    let mut card = row()
        .key(format!("overview-terminal-card-{sid}"))
        .w_full()
        .h_full()
        .pl(12.)
        .pr(7.)
        .center_y()
        .gap(4.)
        .radius(8.5)
        .clip_rounded(8.5)
        .hover_group();
    card = apply_card_surface(card, style, ui.foreground.alpha(0.04));
    if selected && !is_dragging {
        card = card.child(selected_rail(
            ui,
            format!("overview-selected-rail-term-{sid}"),
        ));
    }
    if is_dragging {
        card = apply_drag_lift(ui, card);
    }
    card.child(open_area).child(trailing)
}

fn column1_footer(
    ui: &Ui,
    state: &AppState,
    offline: &[&crate::config::Machine],
    width: f32,
) -> (El, f32) {
    let connect_label = tr!(ui, "control.connectMachineCard");
    let connect_help = format!(
        "{}  {}",
        tr!(ui, "sidebar.connectMachine"),
        state.shortcut_label(crate::shortcuts::ShortcutAction::ConnectMachine)
    );
    let connect_card = button(ui, row())
        .key("overview-connect-machine")
        .role("button")
        .label(tr!(ui, "sidebar.connectMachine"))
        .help(connect_help)
        .w_full()
        .h(40.)
        .px(12.)
        .gap(7.)
        .center()
        .radius(9.)
        .fill(rune::Color::TRANSPARENT)
        .border(1., ui.foreground.alpha(if ui.dark { 0.14 } else { 0.17 }))
        .border_dash(5., 4.)
        .hover(ui.accent.alpha(0.06))
        .hover_border(ui.accent.alpha(0.45))
        .on_press(|s: &mut AppState| s.open_connection_picker())
        .child(symbol(&PLUS, 13.5, ui.muted).shrink_by(0.))
        .child(
            text(connect_label)
                .font(label_font(12.5, 550.))
                .color(ui.muted)
                .nowrap(),
        );

    let mut total_h = 40.;
    let mut stack = col()
        .key("overview-col1-footer")
        .w(width)
        .shrink_by(0.)
        .gap(10.)
        .child(connect_card);

    if !offline.is_empty() {
        let expanded = state.saved_machines_open;
        let label = tr!(ui, "sidebar.savedOffline", count = offline.len());
        let rows_h = if expanded {
            ((offline.len() as f32) * 32. + 6.).min(168.)
        } else {
            0.
        };
        let mut shelf = col()
            .key("saved-machines")
            .w_full()
            .shrink_by(0.)
            .gap(4.)
            .child(
                button(ui, row())
                    .key("saved-machines-toggle")
                    .role("button")
                    .checked(expanded)
                    .label(label.clone())
                    .w_full()
                    .h(28.)
                    .px(6.)
                    .gap(6.)
                    .center_y()
                    .radius(6.)
                    .on_press(|s: &mut AppState| {
                        s.saved_machines_open = !s.saved_machines_open;
                    })
                    .child(symbol(&RIGHT, 11.5, ui.muted).icon_rotation(if expanded {
                        std::f32::consts::FRAC_PI_2
                    } else {
                        0.0
                    }))
                    .child(
                        text(label)
                            .font(label_font(12., 580.))
                            .color(ui.muted)
                            .nowrap(),
                    ),
            );
        if expanded {
            let ids: std::rc::Rc<[String]> = offline.iter().map(|m| m.id.clone()).collect();
            let keys = ids.clone();
            let ui_clone = ui.clone();
            let scroller = col()
                .key("offline-rows")
                .w_full()
                .h(rows_h)
                .py(2.)
                .scroll(rune::ScrollSpec::default())
                .scroll_fade(rune::ScrollFade::feather(8.))
                .child(
                    col()
                        .key("offline-virtual-list")
                        .w_full()
                        .gap(2.)
                        .virtual_rows(
                            ids.len(),
                            30.,
                            move |_: &AppState, i| format!("saved-machine-{}", keys[i]).into(),
                            move |s: &AppState, i| {
                                let Some(m) = s.config.machine(&ids[i]) else {
                                    return el();
                                };
                                let id = m.id.clone();
                                let name = m.display_name(ui_clone.messages).to_owned();
                                let dest = m.destination().unwrap_or_default();
                                let help = if dest.is_empty() {
                                    name.clone()
                                } else {
                                    format!("{name}\n{dest}")
                                };
                                button(&ui_clone, row())
                                    .key(format!("saved-machine-{id}"))
                                    .role("button")
                                    .label(name.clone())
                                    .help(help)
                                    .w_full()
                                    .h(30.)
                                    .px(8.)
                                    .gap(7.)
                                    .center_y()
                                    .radius(7.)
                                    .on_press(move |s: &mut AppState| {
                                        s.connect_offline_machine(&id)
                                    })
                                    .child(dot(ui_clone.faint).shrink_by(0.))
                                    .child(
                                        text(name)
                                            .font(label_font(12.5, 530.))
                                            .color(ui_clone.body)
                                            .min_w(0.)
                                            .grow(1.)
                                            .truncate_fade(),
                                    )
                            },
                        ),
                );
            shelf = shelf.child(scroller);
        }
        total_h += 10. + 28. + if expanded { 4. + rows_h } else { 0. };
        stack = stack.child(shelf);
    }

    (stack, total_h)
}

enum PlacedNode<'a> {
    Machine(&'a MachineBranch),
    Page(&'a PageBranch),
    Terminal(&'a TerminalLeaf),
}

/// Narrow fallback centered single-column list preserving all actions and status cues.
pub(super) fn list(
    ui: &Ui,
    state: &AppState,
    model: &TreeModel,
    offline: &[&crate::config::Machine],
    active: usize,
    viewport_w: f32,
) -> El {
    let target = |index: usize| model.nav[index].target.clone();
    let max_w = (viewport_w - 24.).clamp(200., 520.);
    let mut stack = col()
        .key("overview-list")
        .w(max_w)
        .shrink_by(0.)
        .py(14.)
        .gap(8.)
        .on_mount(move |_: &mut AppState, tx| {
            tx.scroll_into_view(format!("switch-item-{active}"));
        });
    let visible_machines: Vec<String> = model.branches.iter().map(|b| b.id.clone()).collect();
    for branch in &model.branches {
        let i = branch.nav_idx;
        stack = stack.child(
            row()
                .key(format!("overview-machine-{}", branch.id))
                .w_full()
                .h(branch.card_height())
                .shrink_by(0.)
                .child(machine_card(
                    ui,
                    state,
                    branch,
                    &visible_machines,
                    max_w,
                    active == i,
                    target(i),
                    None,
                )),
        );
        for page in &branch.pages {
            let i = page.nav_idx;
            let mut group = col()
                .w_full()
                .shrink_by(0.)
                .pl(12.)
                .gap(5.)
                .key(format!("overview-page-{}", page.id))
                .child(row().w_full().h(PAGE_H).shrink_by(0.).child(page_card(
                    ui,
                    state,
                    page,
                    active == i,
                    target(i),
                    None,
                )));
            for leaf in &page.terminals {
                let i = leaf.nav_idx;
                let h = if leaf.subtitle.is_some() {
                    TERMINAL_TWO_LINE_H
                } else {
                    TERMINAL_ONE_LINE_H
                };
                let sibling_terms: Vec<usize> = page
                    .terminals
                    .iter()
                    .filter(|other| other.pinned == leaf.pinned)
                    .map(|other| other.session_id)
                    .collect();
                group = group.child(
                    row()
                        .key(format!("overview-terminal-{}", leaf.session_id))
                        .w_full()
                        .pl(12.)
                        .h(h)
                        .shrink_by(0.)
                        .child(terminal_card(
                            ui,
                            state,
                            leaf,
                            &sibling_terms,
                            active == i,
                            target(i),
                            None,
                        )),
                );
            }
            stack = stack.child(group);
        }
    }
    let (footer_el, _) = column1_footer(ui, state, offline, max_w);
    stack.child(el().h(6.)).child(footer_el)
}

fn edge_svg_path(from: [f32; 2], to: [f32; 2]) -> String {
    let [x1, y1] = from;
    let [x2, y2] = to;
    if (y2 - y1).abs() < 0.25 {
        format!("M {x1:.2} {y1:.2} L {x2:.2} {y2:.2}")
    } else {
        let dx = ((x2 - x1).abs() * 0.52).max(16.0);
        format!(
            "M {x1:.2} {y1:.2} C {:.2} {y1:.2} {:.2} {y2:.2} {x2:.2} {y2:.2}",
            x1 + dx,
            x2 - dx
        )
    }
}

/// Builds a smooth native Rune `VectorScene` whose travelling light comets sweep
/// continuously along active working bezier curves using `VectorStroke::trim`.
fn build_flow_scene(
    width: f32,
    height: f32,
    color: rune::Color,
    edges: &[([f32; 2], [f32; 2], bool)],
) -> rune::VectorScene {
    use rune::{Easing, Track, VectorScene, VectorShape, VectorStroke};
    const PERIOD: f32 = 2.0;
    let mut scene = VectorScene::new(width.max(1.0), height.max(1.0))
        .duration_secs(PERIOD)
        .indefinite(true);
    let glow_color = color.alpha(0.28);
    let core_color = color.alpha(0.95);

    for &(from, to, is_mw) in edges {
        let d = edge_svg_path(from, to);
        let (t0, t_tail_start, t_head_end, t_end) = if is_mw {
            (0.05_f32, 0.22_f32, 0.85_f32, 0.96_f32)
        } else {
            (0.82_f32, 0.99_f32, 1.62_f32, 1.74_f32)
        };
        let t_fade_in = t0 + 0.12;
        let t_fade_out = t_end - 0.14;

        let trim_start = Track::at(0.0, 0.0)
            .to(t_tail_start, 0.0, Easing::LINEAR)
            .to(t_end, 1.0, Easing::EASE_IN_OUT)
            .to(PERIOD, 1.0, Easing::LINEAR);
        let trim_end = Track::at(0.0, 0.0)
            .to(t0, 0.0, Easing::LINEAR)
            .to(t_head_end, 1.0, Easing::EASE_IN_OUT)
            .to(PERIOD, 1.0, Easing::LINEAR);
        let opacity = Track::at(0.0, 0.0)
            .to(t0, 0.0, Easing::LINEAR)
            .to(t_fade_in, 1.0, Easing::EASE_OUT)
            .to(t_fade_out, 1.0, Easing::LINEAR)
            .to(t_end, 0.0, Easing::EASE_IN)
            .to(PERIOD, 0.0, Easing::LINEAR);

        scene = scene
            .shape(
                VectorShape::svg(&d).stroke(
                    VectorStroke::new(glow_color, 4.5)
                        .round()
                        .trim(trim_start.clone(), trim_end.clone())
                        .opacity(opacity.clone()),
                ),
            )
            .shape(
                VectorShape::svg(&d).stroke(
                    VectorStroke::new(core_color, 1.9)
                        .round()
                        .trim(trim_start, trim_end)
                        .opacity(opacity),
                ),
            );
    }
    scene
}

fn sync_flow_runtime(
    state: &AppState,
    width: f32,
    height: f32,
    color: rune::Color,
    reduce_motion: bool,
    flow_edges: &[([f32; 2], [f32; 2], bool)],
) -> Option<rune::LiveShape> {
    let mut flow = state.overview_flow.borrow_mut();
    if flow_edges.is_empty() || reduce_motion || !state.window_focused {
        flow.active = false;
        flow.player = None;
        flow.signature = 0;
        return None;
    }

    let mut hasher = std::collections::hash_map::DefaultHasher::new();
    width.to_bits().hash(&mut hasher);
    height.to_bits().hash(&mut hasher);
    color.r.to_bits().hash(&mut hasher);
    color.g.to_bits().hash(&mut hasher);
    color.b.to_bits().hash(&mut hasher);
    color.a.to_bits().hash(&mut hasher);
    for &(from, to, is_mw) in flow_edges {
        from[0].to_bits().hash(&mut hasher);
        from[1].to_bits().hash(&mut hasher);
        to[0].to_bits().hash(&mut hasher);
        to[1].to_bits().hash(&mut hasher);
        is_mw.hash(&mut hasher);
    }
    let sig = hasher.finish();

    if flow.signature != sig || flow.player.is_none() {
        let scene = build_flow_scene(width, height, color, flow_edges);
        if let Some(player) = flow.player.as_mut() {
            player.set_scene(scene);
        } else {
            flow.player = Some(
                rune::VectorPlayer::new(scene)
                    .with_playback(rune::AnimPlayback::play().looping())
                    .with_fps(60.0),
            );
        }
        flow.signature = sig;
        let live = flow.live.clone();
        if let Some(player) = flow.player.as_mut() {
            let _ = player.step_and_sync(state.last_clock, false, true, &live);
        }
    }
    flow.active = true;
    Some(flow.live.clone())
}

pub(super) fn canvas(
    ui: &Ui,
    state: &AppState,
    model: &TreeModel,
    offline: &[&crate::config::Machine],
    active: usize,
    viewport_w: f32,
    _viewport_h: f32,
) -> BuiltCanvas {
    // Dynamic 1:1 balanced column widths fitting cleanly inside `viewport_w` with zero overflow.
    let pad_x = if viewport_w >= 760. {
        26.
    } else if viewport_w >= 640. {
        20.
    } else {
        14.
    };
    let col_gap = if viewport_w >= 960. {
        54.
    } else if viewport_w >= 760. {
        44.
    } else if viewport_w >= 640. {
        34.
    } else {
        26.
    };
    let usable = (viewport_w - pad_x * 2. - col_gap * 2.).max(300.);
    let budget = usable.min(900.);
    let min_col = (budget * 0.28).clamp(96., 140.);
    let machine_w = (budget * 0.30).clamp(min_col, 256.);
    let page_w = (budget * 0.32).clamp(min_col, 268.);
    let terminal_w = (budget - machine_w - page_w).clamp(min_col, 340.);

    // Ancestor chain of the currently keyboard-selected node (`Machine -> Workspace -> Selected`),
    // so the glowing accent curve dynamically traces the keyboard cursor across the forest.
    let mut selected_chain = std::collections::HashSet::new();
    let mut cursor = Some(active);
    while let Some(idx) = cursor {
        selected_chain.insert(idx);
        cursor = model.nav.get(idx).and_then(|n| n.parent);
    }

    let mut specs = Vec::new();
    let mut placed = Vec::new();
    let mut roots = Vec::new();
    // (parent_idx, child_idx, is_mw, is_running, is_selected_edge, is_origin_edge)
    let mut edges_meta = Vec::new();

    for branch in &model.branches {
        let m_idx = specs.len();
        roots.push(m_idx);
        specs.push(TreeSpec {
            width: machine_w,
            height: branch.card_height(),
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

            let mp_selected =
                selected_chain.contains(&branch.nav_idx) && selected_chain.contains(&page.nav_idx);
            let mp_origin = branch.in_focus_chain && page.in_focus_chain;
            edges_meta.push((
                m_idx,
                p_idx,
                true,
                page.counts.has_working(),
                mp_selected,
                mp_origin,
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

                let pt_selected = selected_chain.contains(&page.nav_idx)
                    && selected_chain.contains(&leaf.nav_idx);
                let pt_origin = page.in_focus_chain && leaf.in_focus_chain;
                edges_meta.push((
                    p_idx,
                    t_idx,
                    false,
                    leaf.state_kind.is_working(),
                    pt_selected,
                    pt_origin,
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

    // Compute each node's exact vertical subtree bounds `(top, bottom)` for smooth
    // variable-height drag metrics and cohesive branch tracking during drag gestures.
    let mut subtree_bounds: Vec<(f32, f32)> =
        layout.boxes.iter().map(|b| (b.y, b.y + b.h)).collect();
    for idx in (0..specs.len()).rev() {
        let mut top = subtree_bounds[idx].0;
        let mut bot = subtree_bounds[idx].1;
        for &c in &specs[idx].children {
            top = top.min(subtree_bounds[c].0);
            bot = bot.max(subtree_bounds[c].1);
        }
        subtree_bounds[idx] = (top, bot);
    }

    // Determine if a node is actively being dragged so its whole branch (card + child terminals)
    // and live Bezier curves track the pointer seamlessly without detaching or snapping.
    let active_drag_idx = state
        .overview_drag
        .as_ref()
        .filter(|d| d.active)
        .and_then(|drag| {
            placed.iter().position(|node| match (node, &drag.item) {
                (PlacedNode::Machine(b), crate::app::OverviewDragItem::Machine(id)) => &b.id == id,
                (
                    PlacedNode::Page(p),
                    crate::app::OverviewDragItem::Page {
                        machine_id,
                        page_id,
                    },
                ) => &p.machine_id == machine_id && &p.id == page_id,
                (
                    PlacedNode::Terminal(t),
                    crate::app::OverviewDragItem::Terminal {
                        page_id,
                        session_id,
                    },
                ) => &t.page_id == page_id && t.session_id == *session_id,
                _ => false,
            })
        });

    let mut visual_boxes = layout.boxes.clone();
    let mut dragged_subtree = std::collections::HashSet::new();
    if let (Some(d_idx), Some(drag)) = (active_drag_idx, state.overview_drag.as_ref()) {
        let live_y = (drag.start_card_y + (drag.current_window_y - drag.start_window_y))
            .clamp(drag.min_y, drag.max_y);
        let dy = live_y - layout.boxes[d_idx].y;
        let mut stack = vec![d_idx];
        while let Some(cur) = stack.pop() {
            if dragged_subtree.insert(cur) {
                for &child in &specs[cur].children {
                    stack.push(child);
                }
            }
        }
        visual_boxes[d_idx].y = live_y;
        for &cur in &dragged_subtree {
            if cur != d_idx {
                let max_child_y = (layout.height - visual_boxes[cur].h).max(0.0);
                visual_boxes[cur].y = (layout.boxes[cur].y + dy).clamp(0.0, max_child_y);
            }
        }
    }

    let is_dragging_any = active_drag_idx.is_some();
    let base_color = ui.foreground.alpha(0.095);
    let origin_color = ui.accent.alpha(0.30);
    let mut base_edges = Vec::with_capacity(edges_meta.len());
    let mut focus_edges = Vec::new();
    let mut flow_edges: Vec<([f32; 2], [f32; 2], bool)> = Vec::new();

    for (p_idx, c_idx, is_mw, is_running, is_selected, is_origin) in edges_meta {
        let from = visual_boxes[p_idx].right_port();
        let to = visual_boxes[c_idx].left_port();
        let involves_drag = dragged_subtree.contains(&p_idx) || dragged_subtree.contains(&c_idx);
        base_edges.push(CurveEdge {
            from,
            to,
            color: if involves_drag {
                ui.foreground.alpha(if ui.dark { 0.24 } else { 0.22 })
            } else if is_origin && !is_selected {
                origin_color
            } else if is_dragging_any {
                ui.foreground.alpha(0.06)
            } else {
                base_color
            },
            width: if involves_drag {
                1.55
            } else if is_origin && !is_selected {
                1.35
            } else {
                1.2
            },
            draw_ports: involves_drag,
        });
        if is_selected && !is_dragging_any {
            focus_edges.push(CurveEdge {
                from,
                to,
                color: ui.accent.alpha(0.84),
                width: 1.85,
                draw_ports: true,
            });
        }
        if is_running && !is_dragging_any && !ui.reduce_motion && flow_edges.len() < MAX_FLOW_EDGES
        {
            flow_edges.push((from, to, is_mw));
        }
    }

    let base_scene = graph_canvas::build_edge_scene(layout.width, layout.height, &base_edges);
    let focus_scene = graph_canvas::build_edge_scene(layout.width, layout.height, &focus_edges);
    let mut focus_layer = graph_canvas::edge_layer(&focus_scene, layout.width, layout.height)
        .key("overview-focus-chain-edges");
    if !ui.reduce_motion
        && !focus_edges.is_empty()
        && state.control_tab_dir == 0
        && !is_dragging_any
    {
        focus_layer = focus_layer.sequence(rune::Sequence::new(EDGE_REVEAL));
    }

    let flow_live = sync_flow_runtime(
        state,
        layout.width,
        layout.height,
        working_color(ui),
        ui.reduce_motion,
        &flow_edges,
    );

    let has_pages = model.branches.iter().any(|b| !b.pages.is_empty());
    let has_col3 = model
        .branches
        .iter()
        .flat_map(|b| &b.pages)
        .any(|p| !p.terminals.is_empty());
    let mut headers_w = pad_x * 2. + machine_w;
    if has_pages {
        headers_w += col_gap + page_w;
    }
    if has_col3 {
        headers_w += col_gap + terminal_w;
    }
    let header_h = 28.;
    let header_gap = 6.;
    let footer_gap = 12.;
    let content_w = layout.width.max(headers_w).min(viewport_w.max(headers_w));

    let mut graph = el()
        .key("overview-tree-graph")
        // The page already has an entrance. Keep all columns legible together.
        .mount_whole()
        .on_mount(move |_: &mut AppState, tx| {
            tx.scroll_into_view(format!("switch-item-{active}"));
        })
        .size(layout.width, layout.height)
        .shrink_by(0.)
        .child(graph_canvas::edge_layer(
            &base_scene,
            layout.width,
            layout.height,
        ))
        .child(focus_layer);

    if let Some(live) = flow_live {
        graph = graph.child(
            rune::canvas_live(&live)
                .key("overview-flow-live")
                .inert()
                .absolute(0., 0.)
                .size(layout.width, layout.height),
        );
    }

    let visible_machines: Vec<String> = model.branches.iter().map(|b| b.id.clone()).collect();
    let mut drag_metrics: Vec<Option<CanvasDragMetrics>> = vec![None; placed.len()];
    let mut term_siblings: std::collections::HashMap<(String, bool), Vec<usize>> =
        std::collections::HashMap::new();
    {
        let mut machine_slots: Vec<usize> = Vec::new();
        let mut page_slots: std::collections::HashMap<&str, Vec<usize>> =
            std::collections::HashMap::new();
        let mut term_slots: std::collections::HashMap<(&str, bool), Vec<usize>> =
            std::collections::HashMap::new();
        for (idx, node) in placed.iter().enumerate() {
            match node {
                PlacedNode::Machine(_) => machine_slots.push(idx),
                PlacedNode::Page(page) if !page.is_root => {
                    page_slots
                        .entry(page.machine_id.as_str())
                        .or_default()
                        .push(idx);
                }
                PlacedNode::Page(_) => {}
                PlacedNode::Terminal(leaf) => {
                    term_slots
                        .entry((leaf.page_id.as_str(), leaf.pinned))
                        .or_default()
                        .push(idx);
                    term_siblings
                        .entry((leaf.page_id.clone(), leaf.pinned))
                        .or_default()
                        .push(leaf.session_id);
                }
            }
        }
        let assign_group =
            |indices: &[usize], slot_gap: f32, out: &mut [Option<CanvasDragMetrics>]| {
                if indices.len() <= 1 {
                    return;
                }
                let group_top_y = subtree_bounds[indices[0]].0;
                let group_bottom_y = subtree_bounds[*indices.last().unwrap()].1;
                let slot_spans: Vec<f32> = indices
                    .iter()
                    .map(|&idx| {
                        let (top, bot) = subtree_bounds[idx];
                        (bot - top).max(layout.boxes[idx].h)
                    })
                    .collect();
                for (pos, &idx) in indices.iter().enumerate() {
                    let b = layout.boxes[idx];
                    let min_y = (group_top_y - 6.0).max(0.0);
                    let max_y = (group_bottom_y - b.h + 6.0)
                        .max(min_y)
                        .min((layout.height - b.h).max(0.0));
                    out[idx] = Some(CanvasDragMetrics {
                        card_y: b.y,
                        card_h: b.h,
                        group_top_y,
                        slot_gap,
                        slot_spans: slot_spans.clone(),
                        self_slot: pos,
                        min_y,
                        max_y,
                    });
                }
            };
        assign_group(&machine_slots, TREE_GAP, &mut drag_metrics);
        for slots in page_slots.values() {
            assign_group(slots, ROW_GAP, &mut drag_metrics);
        }
        for slots in term_slots.values() {
            assign_group(slots, ROW_GAP, &mut drag_metrics);
        }
    }

    let reorder_spring = if ui.reduce_motion {
        Spring::NONE
    } else {
        Spring::snappy(0.24, 0.04)
    };
    let mut floating_drag_els: Vec<El> = Vec::new();
    for (idx, node) in placed.into_iter().enumerate() {
        let b = layout.boxes[idx];
        let vb = visual_boxes[idx];
        let metrics = drag_metrics[idx].clone();
        let (key, item, radius, card_el) = match node {
            PlacedNode::Machine(branch) => {
                let selected = active == branch.nav_idx;
                let target = model.nav[branch.nav_idx].target.clone();
                (
                    format!("overview-machine-{}", branch.id),
                    crate::app::OverviewDragItem::Machine(branch.id.clone()),
                    10.0,
                    machine_card(
                        ui,
                        state,
                        branch,
                        &visible_machines,
                        b.w,
                        selected,
                        target,
                        metrics.clone(),
                    ),
                )
            }
            PlacedNode::Page(page) => {
                let selected = active == page.nav_idx;
                let target = model.nav[page.nav_idx].target.clone();
                (
                    format!("overview-page-{}", page.id),
                    crate::app::OverviewDragItem::Page {
                        machine_id: page.machine_id.clone(),
                        page_id: page.id.clone(),
                    },
                    9.0,
                    page_card(ui, state, page, selected, target, metrics.clone()),
                )
            }
            PlacedNode::Terminal(leaf) => {
                let selected = active == leaf.nav_idx;
                let target = model.nav[leaf.nav_idx].target.clone();
                let siblings = term_siblings
                    .get(&(leaf.page_id.clone(), leaf.pinned))
                    .map(Vec::as_slice)
                    .unwrap_or(&[]);
                (
                    format!("overview-terminal-{}", leaf.session_id),
                    crate::app::OverviewDragItem::Terminal {
                        page_id: leaf.page_id.clone(),
                        session_id: leaf.session_id,
                    },
                    8.5,
                    terminal_card(ui, state, leaf, siblings, selected, target, metrics.clone()),
                )
            }
        };
        if active_drag_idx == Some(idx) {
            let _ = item;
            graph = graph.child(
                el().key("overview-drag-ghost")
                    .inert()
                    .absolute(b.x, b.y)
                    .size(b.w, b.h)
                    .radius(radius)
                    .fill(ui.foreground.alpha(0.035))
                    .border(1., ui.foreground.alpha(0.18))
                    .motion(reorder_spring),
            );
            floating_drag_els.push(
                row()
                    .key(key)
                    .absolute(vb.x, vb.y)
                    .size(vb.w, vb.h)
                    .motion(Spring::NONE)
                    .child(card_el),
            );
        } else if dragged_subtree.contains(&idx) {
            floating_drag_els.push(
                row()
                    .key(key)
                    .absolute(vb.x, vb.y)
                    .size(vb.w, vb.h)
                    .motion(Spring::NONE)
                    .child(card_el),
            );
        } else {
            graph = graph.child(
                row()
                    .key(key)
                    .absolute(b.x, b.y)
                    .size(b.w, b.h)
                    .motion(reorder_spring)
                    .child(card_el),
            );
        }
    }
    for floating in floating_drag_els {
        graph = graph.child(floating);
    }

    let column_title = |width, icon, title| {
        row()
            .w(width)
            .shrink_by(0.)
            .center_y()
            .px(2.)
            .gap(7.)
            .child(symbol(icon, icon_size::CONTROL, ui.accent).shrink_by(0.))
            .child(
                text(title)
                    .font(label_font(13., 600.))
                    .color(ui.body)
                    .min_w(0.)
                    .truncate_fade(),
            )
    };
    let mut headers = row()
        .key("overview-tree-headers")
        .w(content_w)
        .h(header_h)
        .px(pad_x)
        .center_y()
        .child(column_title(
            machine_w,
            &SERVER,
            tr!(ui, "switch.treeMachine"),
        ));
    if has_pages {
        headers = headers
            .child(el().w(col_gap).shrink_by(0.))
            .child(column_title(
                page_w,
                &FOLDER_OPEN,
                tr!(ui, "switch.treeConfig"),
            ));
    }
    if has_col3 {
        headers = headers
            .child(el().w(col_gap).shrink_by(0.))
            .child(column_title(
                terminal_w,
                &PROMPT,
                tr!(ui, "switch.treeTerminal"),
            ));
    }

    let (col1_footer_el, footer_h) = column1_footer(ui, state, offline, machine_w);
    let footer_row = row()
        .w(content_w)
        .px(pad_x)
        .shrink_by(0.)
        .child(col1_footer_el);

    let content_h = header_h + header_gap + layout.height + footer_gap + footer_h;
    let canvas_el = col()
        .key("overview-tree-canvas")
        .w(content_w)
        .shrink_by(0.)
        .gap(header_gap)
        .child(headers)
        .child(graph)
        .child(el().h((footer_gap - header_gap).max(0.)))
        .child(footer_row);

    BuiltCanvas {
        el: canvas_el,
        content_h,
    }
}
