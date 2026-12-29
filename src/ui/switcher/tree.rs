//! Mind-map horizontal forest renderer for Control Mode → Overview:
//! `Active machines -> Workspaces (including empty) -> Terminals`, with first-level
//! 3-state network mode control (`Off | Env | Auto`), inline multi-route pills,
//! read-only telemetry latency, docked details toggle, quick workspace/terminal creation,
//! 2D `↑↓←→` keyboard navigation, and narrow-viewport list fallback.

use super::Target;
use super::*;
use crate::app::OverviewMenu;
use crate::core::notify::SessionActivity;
#[cfg(unix)]
use crate::network_state::HelperDeployStatus;
use crate::terminal::SessionStatus;
use crate::ui::graph_canvas::{self, CurveEdge, LayoutParams, NodeBox, TreeSpec};
use std::path::Path;

pub(super) const CANVAS_PADDING: f32 = 16.;

const PAGE_H: f32 = 62.;
const TERMINAL_TWO_LINE_H: f32 = 60.;
const TERMINAL_ONE_LINE_H: f32 = 46.;
const ROW_GAP: f32 = 8.;
const TREE_GAP: f32 = 24.;
const PAD_Y: f32 = 10.;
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

/// Machines displayed as primary nodes on the Overview mind-map graph.
/// Includes local machine and every online, connecting, detached, shared, forwarded,
/// or inspected remote machine — even when it currently has 0 terminals.
pub(super) fn machine_shown_on_graph(
    ui: &Ui,
    state: &AppState,
    m: &crate::config::Machine,
) -> bool {
    m.is_local()
        || state.machine_home.as_ref() == Some(&m.id)
        || state.host_phase(&m.id) != crate::core::host_lifecycle::HostPhase::Idle
        || state.shared_port(&m.id).is_some()
        || ui.mappings.iter().any(|row| row.machine_id == m.id)
        || state.inspected_machine() == Some(m.id.as_str())
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub(super) enum StatusBucket {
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

    fn summary_tooltip(&self, ui: &Ui) -> String {
        [
            (StatusBucket::Blocked, self.blocked),
            (StatusBucket::Error, self.error),
            (StatusBucket::Working, self.working),
            (StatusBucket::Done, self.done),
            (StatusBucket::Idle, self.idle),
        ]
        .into_iter()
        .filter(|(_, count)| *count > 0)
        .map(|(bucket, count)| format!("{} {count}", bucket.label(ui)))
        .collect::<Vec<_>>()
        .join(" · ")
    }
}

impl StatusBucket {
    pub(super) fn label(self, ui: &Ui) -> &'static str {
        match self {
            Self::Idle => tr!(ui, "switch.treeIdle"),
            Self::Done => tr!(ui, "program.done"),
            Self::Working => tr!(ui, "program.working"),
            Self::Blocked => tr!(ui, "program.blocked"),
            Self::Error => tr!(ui, "program.error"),
        }
    }

    fn sized_icon(self, ui: &Ui, key: String, size: f32) -> El {
        use tabs::SignalBadge;
        let signal = match self {
            Self::Idle => return tabs::idle_icon_sized(ui, key, size),
            Self::Done => SignalBadge::Done,
            Self::Working => SignalBadge::Working,
            Self::Blocked => SignalBadge::Blocked,
            Self::Error => SignalBadge::Error,
        };
        tabs::signal_icon_sized(ui, signal, key, size)
    }

    pub(super) fn strip_icon(self, ui: &Ui, key: String) -> El {
        self.sized_icon(ui, key, 16.)
    }

    pub(super) fn card_icon(self, ui: &Ui, key: String) -> El {
        self.sized_icon(ui, key, 22.)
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
    online: bool,
    connecting: bool,
    detached: bool,
    forward_count: usize,
    inspected: bool,
    show_network_control: bool,
    show_helper_hint: bool,
    show_routes: bool,
    tooltip: String,
    counts: StatusCounts,
    pages: Vec<PageBranch>,
}

impl MachineBranch {
    fn card_height(&self) -> f32 {
        // Base: py(10*2) + row1(26) + row4(24) + row5(26) + 2*gap(14) + slack(4) = 114
        let mut h = 114.0;
        if self.show_network_control {
            h += 35.0;
        }
        if self.show_helper_hint {
            h += 33.0;
        }
        if self.show_routes {
            h += 33.0;
        }
        h
    }
}

pub(super) struct TreeModel {
    branches: Vec<MachineBranch>,
    pub nav: Vec<NavNode>,
    pub default_selected: usize,
}

impl TreeModel {
    pub(super) fn machine_count(&self) -> usize {
        self.branches.len()
    }

    pub(super) fn states(&self) -> impl Iterator<Item = (usize, StatusBucket)> + '_ {
        self.branches
            .iter()
            .flat_map(|host| &host.pages)
            .flat_map(|page| &page.terminals)
            .map(|leaf| (leaf.nav_idx, leaf.state_kind.bucket()))
    }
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
    let mut cur = nav[active].parent;
    while let Some(p) = cur {
        lit[p] = true;
        cur = nav[p].parent;
    }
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

fn helper_hint_visible(state: &AppState, machine: &crate::config::Machine, online: bool) -> bool {
    #[cfg(unix)]
    {
        if machine.is_local()
            || !online
            || !machine.remote_daemon
            || !machine.share_network
            || machine.network_share_mode != crate::config::NetworkShareMode::Auto
        {
            return false;
        }
        matches!(
            state.helper_status(&machine.id),
            HelperDeployStatus::Missing
                | HelperDeployStatus::Outdated { .. }
                | HelperDeployStatus::NewerIncompatible { .. }
                | HelperDeployStatus::Staging
                | HelperDeployStatus::AwaitingSudo { .. }
                | HelperDeployStatus::Verifying
                | HelperDeployStatus::Failed { .. }
        )
    }
    #[cfg(not(unix))]
    {
        let _ = (state, machine, online);
        false
    }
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
        let show_network_control = cfg!(unix) && !machine.is_local();
        let show_helper_hint = helper_hint_visible(state, machine, online);
        let show_routes = !machine.is_local() && machine.all_routes().len() > 1;

        let all_pages: Vec<&crate::config::WorkPage> = state.config.pages_of(&machine.id).collect();
        let has_named_pages = all_pages.iter().any(|p| !p.is_root());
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
            // Always show named workspaces (even when empty). Show the root workspace
            // if it has terminals, is the current workspace, or is the machine's only workspace.
            if !page.is_root() || !sids.is_empty() || !has_named_pages || &page.id == active_page_id
            {
                visible_pages.push((page, view, sids));
            }
        }

        let m_nav_idx = nav.len();
        nav.push(NavNode {
            target: Target::Machine(machine.id.clone()),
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

        for (page, view, sids) in visible_pages {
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
                    let custom = view
                        .and_then(|v| v.tab_meta.get(&sid))
                        .and_then(|m| m.title.as_deref());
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
        branches.push(MachineBranch {
            nav_idx: m_nav_idx,
            id: machine.id.clone(),
            name,
            online,
            connecting,
            detached,
            forward_count,
            inspected,
            show_network_control,
            show_helper_hint,
            show_routes,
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

fn attn_signal_dot(ui: &Ui, color: rune::Color, ripple: bool) -> El {
    let mut wrap = row()
        .size(16., 16.)
        .center()
        .shrink_by(0.)
        .child(el().size(8., 8.).radius(4.).fill(color));
    if ripple && !ui.reduce_motion {
        wrap = wrap.child(
            el().inert()
                .absolute(4., 4.)
                .size(8., 8.)
                .radius(4.)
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
        ui.raised.alpha(if ui.dark { 0.48 } else { 0.96 })
    };
    let border = if selected {
        rune::Color::TRANSPARENT
    } else {
        ui.foreground.alpha(if ui.dark { 0.08 } else { 0.10 })
    };
    (fill, border)
}

fn page_status_signal(ui: &Ui, page: &PageBranch) -> Option<El> {
    if page.counts.total() == 0 {
        return None;
    }
    let key = format!("overview-signal-{}", page.id);
    let indicator = if page.counts.attention() > 0 {
        el().size(10., 10.)
            .radius(5.)
            .fill(attention_color(ui, page.counts))
    } else if page.counts.working > 0 {
        working_indicator(ui, 20.)
    } else {
        el().size(8., 8.).radius(4.).fill(ui.faint.alpha(0.55))
    };
    Some(
        row()
            .key(key)
            .shrink_by(0.)
            .size(22., 22.)
            .center()
            .help(page.counts.summary_tooltip(ui))
            .child(indicator),
    )
}

/// Read-only, strictly non-clickable latency readout for a remote machine card.
fn readonly_machine_latency(
    ui: &Ui,
    state: &AppState,
    machine: &crate::config::Machine,
) -> Option<El> {
    use crate::latency::Reading;
    if machine.is_local() {
        return None;
    }
    let endpoint = state.machine_endpoint(machine)?;
    let snapshot = state.probes.snapshot(&endpoint);
    let (label, color) = match snapshot.as_ref().map(|s| s.reading) {
        Some(Reading::Timed(d)) => (
            latency_duration(d),
            if d.as_millis() >= 200 {
                ui.warning
            } else {
                ui.muted
            },
        ),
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

#[cfg(unix)]
fn compact_helper_hint(ui: &Ui, state: &AppState, machine: &crate::config::Machine) -> Option<El> {
    let host = machine.id.clone();
    let status = state.helper_status(&host);
    let (tone, msg, spinning, action): (rune::Color, String, bool, Option<(&'static str, bool)>) =
        match status {
            HelperDeployStatus::Missing => (
                ui.muted,
                tr!(ui, "control.helperMissingShort").to_owned(),
                false,
                Some((tr!(ui, "netHelper.installBtn"), true)),
            ),
            HelperDeployStatus::Outdated { .. } => (
                ui.warning,
                tr!(ui, "netHelper.outdated").to_owned(),
                false,
                Some((tr!(ui, "netHelper.installBtn"), true)),
            ),
            HelperDeployStatus::NewerIncompatible { .. } => (
                ui.warning,
                tr!(ui, "netHelper.newer").to_owned(),
                false,
                Some((tr!(ui, "netHelper.recheckBtn"), false)),
            ),
            HelperDeployStatus::Staging => (
                ui.accent,
                tr!(ui, "netHelper.staging").to_owned(),
                true,
                None,
            ),
            HelperDeployStatus::AwaitingSudo { .. } => (
                ui.accent,
                tr!(ui, "netHelper.awaitingSudo").to_owned(),
                true,
                None,
            ),
            HelperDeployStatus::Verifying => (
                ui.accent,
                tr!(ui, "netHelper.verifying").to_owned(),
                true,
                None,
            ),
            HelperDeployStatus::Failed { reason } => (
                ui.danger,
                reason,
                false,
                Some((tr!(ui, "netHelper.retryBtn"), true)),
            ),
            _ => return None,
        };
    let mut line = row()
        .key(format!("overview-helper-hint-{host}"))
        .w_full()
        .h(26.)
        .px(7.)
        .gap(5.)
        .center_y()
        .radius(6.)
        .fill(ui.field_bg)
        .border(1., tone.alpha(0.28))
        .child(if spinning {
            spinner(ui, 11., ui.accent).shrink_by(0.)
        } else {
            dot(tone).shrink_by(0.)
        })
        .child(
            text(msg.clone())
                .help(msg)
                .font(label_font(11.5, 500.))
                .color(tone)
                .min_w(0.)
                .grow(1.)
                .truncate_fade(),
        );
    if let Some((btn_label, is_install)) = action {
        let target = host.clone();
        line = line.child(
            button(ui, row())
                .key(format!("overview-helper-action-{host}"))
                .role("button")
                .label(btn_label)
                .h(20.)
                .px(7.)
                .center()
                .shrink_by(0.)
                .radius(4.)
                .fill(ui.accent.alpha(0.16))
                .on_press(move |s: &mut AppState| {
                    if is_install {
                        s.install_or_update_net_helper(&target);
                    } else {
                        s.probe_net_helper(&target);
                    }
                })
                .child(
                    text(btn_label)
                        .font(label_font(11., 620.))
                        .color(ui.accent)
                        .nowrap(),
                ),
        );
    }
    Some(line)
}

fn inline_route_pills(
    ui: &Ui,
    state: &AppState,
    machine: &crate::config::Machine,
    online: bool,
) -> Option<El> {
    let routes = machine.all_routes();
    if routes.len() <= 1 {
        return None;
    }
    #[cfg(unix)]
    let active_route = state.hosts.route_id(&machine.id);
    #[cfg(not(unix))]
    let active_route: Option<String> = None;

    let mut strip = row()
        .key(format!("overview-routes-{}", machine.id))
        .w_full()
        .h(26.)
        .gap(4.)
        .center_y()
        .scroll_x()
        .scroll_fade(rune::ScrollFade::feather(10.));
    for route in routes {
        let is_active = online && active_route.as_deref() == Some(route.id.as_str());
        let endpoint = crate::latency::Endpoint::route(&route);
        let rtt = endpoint.as_ref().and_then(|e| match state.probes.get(e) {
            Some(crate::latency::Reading::Timed(d)) => Some(latency_duration(d)),
            _ => None,
        });
        let route_label = route.display_label(ui.messages);
        let pill_text = match rtt {
            Some(ms) => format!("{route_label} {ms}"),
            None => route_label.clone(),
        };
        let tip = format!(
            "{}\n{}",
            tr!(ui, "route.switchTo", route = route_label),
            route.target_summary()
        );
        #[cfg_attr(not(unix), allow(unused_mut))]
        let mut pill = button(ui, row())
            .key(format!("overview-route-{}-{}", machine.id, route.id))
            .role("button")
            .checked(is_active)
            .label(pill_text.clone())
            .help(tip)
            .shrink_by(0.)
            .h(24.)
            .px(7.)
            .gap(4.)
            .center_y()
            .radius(6.)
            .fill(if is_active {
                ui.accent.alpha(if ui.dark { 0.18 } else { 0.12 })
            } else {
                ui.field_bg
            })
            .border(
                1.,
                if is_active {
                    ui.accent.alpha(0.45)
                } else {
                    ui.hairline
                },
            )
            .child(dot(if is_active { ui.online } else { ui.faint }).shrink_by(0.))
            .child(
                text(pill_text)
                    .font(label_font(11.5, if is_active { 620. } else { 500. }))
                    .color(if is_active { ui.foreground } else { ui.muted })
                    .nowrap(),
            );
        #[cfg(unix)]
        if !is_active && machine.remote_daemon {
            let host = machine.id.clone();
            let rid = route.id.clone();
            pill = pill.on_press(move |s: &mut AppState| s.switch_route(&host, &rid));
        }
        strip = strip.child(pill);
    }
    Some(strip)
}

fn machine_card(
    ui: &Ui,
    state: &AppState,
    branch: &MachineBranch,
    selected: bool,
    dimmed: bool,
    target: Target,
) -> El {
    let counts = branch.counts;
    let machine = state.config.machine(&branch.id);
    let summary = tr!(
        ui,
        "switch.treeSummary",
        pages = branch.pages.len(),
        terminals = counts.total()
    );
    let indicator = if counts.attention() > 0 {
        attn_signal_dot(ui, attention_color(ui, counts), true)
    } else {
        let dot_color = if branch.detached {
            ui.accent
        } else if branch.connecting {
            ui.warning
        } else if branch.online {
            ui.online
        } else {
            ui.faint.alpha(0.65)
        };
        let mut d = el().size(8., 8.).radius(4.).fill(dot_color).shrink_by(0.);
        if branch.connecting && !ui.reduce_motion {
            d = d.cycle(BREATHE_CYCLE);
        }
        row().size(16., 16.).center().shrink_by(0.).child(d)
    };

    let more_id = branch.id.clone();
    let title_btn = button(ui, row())
        .key(format!("switch-item-{}", branch.nav_idx))
        .role("button")
        .label(format!("{} {}", branch.name, summary))
        .help(format!(
            "{}\n{}",
            branch.tooltip,
            counts.summary_tooltip(ui)
        ))
        .min_w(0.)
        .grow(1.)
        .h(26.)
        .px(2.)
        .gap(6.)
        .center_y()
        .radius(6.)
        .on_press(move |s: &mut AppState, _: &mut Tx| target.open(s))
        .child(indicator)
        .child(
            text(branch.name.clone())
                .min_w(0.)
                .grow(1.)
                .truncate_fade()
                .font(label_font(14.5, 660.))
                .color(ui.foreground),
        );
    let mut header = row()
        .key(format!("overview-machine-header-{}", branch.id))
        .w_full()
        .h(26.)
        .center_y()
        .gap(6.)
        .child(title_btn);
    if let Some(m) = machine
        && let Some(lat) = readonly_machine_latency(ui, state, m)
    {
        header = header.child(lat);
    }
    header = header.child(
        glyph_button(
            ui,
            format!("overview-machine-more-{}", branch.id),
            tr!(ui, "machine.actions"),
            &MORE,
            move |s, _| s.open_overview_menu(OverviewMenu::Machine(more_id.clone())),
        )
        .size(24., 24.)
        .shrink_by(0.),
    );

    let details_id = branch.id.clone();
    let details_label = if branch.forward_count > 0 {
        tr!(ui, "control.forwardsCount", count = branch.forward_count)
    } else {
        tr!(ui, "control.forwardsDetails").to_owned()
    };
    let meta_row = row()
        .key(format!("overview-machine-meta-{}", branch.id))
        .w_full()
        .h(24.)
        .center_y()
        .gap(6.)
        .child(
            text(summary.clone())
                .min_w(0.)
                .grow(1.)
                .truncate_fade()
                .font(label_font(12., 480.))
                .color(ui.muted),
        )
        .child(
            button(ui, row())
                .key(format!("overview-machine-details-{}", branch.id))
                .role("button")
                .checked(branch.inspected)
                .label(details_label.clone())
                .help(tr!(ui, "tools.title"))
                .shrink_by(0.)
                .h(24.)
                .px(7.)
                .gap(4.)
                .center_y()
                .radius(6.)
                .fill(if branch.inspected {
                    ui.accent.alpha(if ui.dark { 0.22 } else { 0.14 })
                } else if branch.forward_count > 0 {
                    ui.accent.alpha(0.10)
                } else {
                    ui.field_bg
                })
                .border(
                    1.,
                    if branch.inspected || branch.forward_count > 0 {
                        ui.accent.alpha(0.42)
                    } else {
                        ui.hairline
                    },
                )
                .on_press(move |s: &mut AppState| s.toggle_inspect_machine(&details_id))
                .child(symbol(
                    &PORT_FORWARD,
                    12.5,
                    if branch.inspected || branch.forward_count > 0 {
                        ui.accent
                    } else {
                        ui.muted
                    },
                ))
                .child(
                    text(details_label)
                        .font(label_font(11.5, 580.))
                        .color(if branch.inspected || branch.forward_count > 0 {
                            ui.accent
                        } else {
                            ui.body
                        })
                        .nowrap(),
                ),
        );

    let add_page_id = branch.id.clone();
    let add_term_id = branch.id.clone();
    let mut actions = row()
        .key(format!("overview-machine-actions-{}", branch.id))
        .w_full()
        .h(26.)
        .center_y()
        .gap(6.)
        .child(
            button(ui, row())
                .key(format!("overview-machine-add-page-{}", branch.id))
                .role("button")
                .label(tr!(ui, "control.addWorkspace"))
                .help(tr!(ui, "home.newWorkspace"))
                .h(26.)
                .px(8.)
                .gap(4.)
                .center_y()
                .radius(6.)
                .fill(ui.field_bg)
                .border(1., ui.hairline)
                .min_w(0.)
                .shrink()
                .on_press(move |s: &mut AppState| s.create_workspace_on(&add_page_id))
                .child(symbol(&ADD_PAGE, 12.5, ui.muted).shrink_by(0.))
                .child(
                    text(tr!(ui, "control.addWorkspace"))
                        .font(label_font(11.5, 560.))
                        .color(ui.body)
                        .min_w(0.)
                        .shrink()
                        .truncate_fade(),
                ),
        )
        .child(
            button(ui, row())
                .key(format!("overview-machine-add-term-{}", branch.id))
                .role("button")
                .label(tr!(ui, "control.addTerminal"))
                .help(tr!(ui, "terminal.add"))
                .h(26.)
                .px(8.)
                .gap(4.)
                .center_y()
                .radius(6.)
                .fill(ui.field_bg)
                .border(1., ui.hairline)
                .min_w(0.)
                .shrink()
                .on_press(move |s: &mut AppState| s.add_terminal_on_machine(&add_term_id))
                .child(symbol(&PLUS, 12.5, ui.muted).shrink_by(0.))
                .child(
                    text(tr!(ui, "control.addTerminal"))
                        .font(label_font(11.5, 560.))
                        .color(ui.body)
                        .min_w(0.)
                        .shrink()
                        .truncate_fade(),
                ),
        );
    if branch.detached {
        let reattach_id = branch.id.clone();
        actions = actions.child(
            button(ui, row())
                .key(format!("overview-machine-reattach-{}", branch.id))
                .role("button")
                .label(tr!(ui, "host.reattach"))
                .h(26.)
                .px(8.)
                .center()
                .radius(6.)
                .fill(ui.accent.alpha(0.15))
                .shrink_by(0.)
                .on_press(move |s: &mut AppState| s.connect_machine(&reattach_id))
                .child(
                    text(tr!(ui, "host.reattach"))
                        .font(label_font(11.5, 600.))
                        .color(ui.accent)
                        .nowrap(),
                ),
        );
    }

    let (fill, border) = node_surface_colors(ui, selected);
    let menu_secondary_id = branch.id.clone();
    let mut card = col()
        .key(format!("overview-machine-card-{}", branch.id))
        .w_full()
        .h_full()
        .px(12.)
        .py(10.)
        .gap(7.)
        .radius(10.)
        .clip_rounded(10.)
        .fill(fill)
        .border(
            1.0,
            if branch.inspected {
                ui.accent.alpha(0.65)
            } else {
                border
            },
        )
        .opacity(if dimmed { 0.88 } else { 1.0 })
        .hover_border(ui.foreground.alpha(if ui.dark { 0.16 } else { 0.18 }))
        .on_secondary_press(move |s: &mut AppState, _, _| {
            s.open_overview_menu(OverviewMenu::Machine(menu_secondary_id.clone()));
        })
        .child(header);

    #[cfg(unix)]
    if branch.show_network_control
        && let Some(m) = machine
    {
        card = card.child(tools::network_mode_segmented(
            ui,
            m,
            &format!("overview-net-{}", m.id),
            true,
        ));
        if branch.show_helper_hint
            && let Some(hint) = compact_helper_hint(ui, state, m)
        {
            card = card.child(hint);
        }
    }

    if branch.show_routes
        && let Some(m) = machine
        && let Some(route_strip) = inline_route_pills(ui, state, m, branch.online)
    {
        card = card.child(route_strip);
    }

    card.child(meta_row).child(actions)
}

fn page_card(
    ui: &Ui,
    state: &AppState,
    page: &PageBranch,
    selected: bool,
    dimmed: bool,
    target: Target,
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
                    .font(label_font(14., 620.))
                    .color(ui.foreground)
                    .help(page.title.clone()),
            )
            .child(
                text(page.cwd.clone())
                    .w_full()
                    .min_w(0.)
                    .truncate_fade()
                    .font(label_font(12., 450.).mono())
                    .color(ui.muted)
                    .help(format!("{}\n{}", page.cwd, page.counts.summary_tooltip(ui))),
            )
    };

    let (fill, border) = node_surface_colors(ui, selected);
    let add_id = page.id.clone();
    let more_id = page.id.clone();
    let menu_secondary_id = page.id.clone();
    let open_area = row()
        .key(format!("switch-item-{}", page.nav_idx))
        .role("button")
        .checked(page.is_current)
        .label(format!("{} {}", page.title, page.cwd))
        .min_w(0.)
        .grow(1.)
        .h_full()
        .gap(8.)
        .center_y()
        .cursor(rune::Cursor::Pointer)
        .on_press(move |s: &mut AppState, _: &mut Tx| {
            if s.renaming.is_none() {
                target.open(s);
            }
        })
        .child(
            symbol(
                if page.is_current { &FOLDER_OPEN } else { &PAGE },
                16.,
                if page.is_current { ui.accent } else { ui.muted },
            )
            .shrink_by(0.),
        )
        .child(info);
    row()
        .w_full()
        .h_full()
        .px(12.)
        .center_y()
        .gap(6.)
        .radius(9.)
        .clip_rounded(9.)
        .fill(fill)
        .border(1.0, border)
        .opacity(if dimmed { 0.88 } else { 1.0 })
        .hover(ui.foreground.alpha(0.04))
        .hover_border(ui.foreground.alpha(if ui.dark { 0.14 } else { 0.16 }))
        .on_secondary_press(move |s: &mut AppState, _, _| {
            s.open_overview_menu(OverviewMenu::Page(menu_secondary_id.clone()));
        })
        .child(open_area)
        .children(page_status_signal(ui, page))
        .child(
            glyph_button(
                ui,
                format!("overview-page-add-term-{}", page.id),
                tr!(ui, "terminal.add"),
                &PLUS,
                move |s, _| s.add_terminal_in_page(&add_id),
            )
            .size(24., 24.)
            .shrink_by(0.),
        )
        .child(
            glyph_button(
                ui,
                format!("overview-page-more-{}", page.id),
                tr!(ui, "workspace.actions"),
                &MORE,
                move |s, _| s.open_overview_menu(OverviewMenu::Page(more_id.clone())),
            )
            .size(24., 24.)
            .shrink_by(0.),
        )
}

fn terminal_card(ui: &Ui, leaf: &TerminalLeaf, selected: bool, dimmed: bool, target: Target) -> El {
    let state_key = format!("overview-term-signal-{}", leaf.session_id);
    let label = leaf.state_label;
    let bucket = leaf.state_kind.bucket();
    let is_attention = bucket_is_attention(bucket);

    let status_el = bucket
        .card_icon(ui, state_key)
        .label(label)
        .help(label)
        .shrink_by(0.);

    let mut info = col().min_w(0.).grow(1.).gap(2.).child(
        text(leaf.title.clone())
            .key(format!("overview-terminal-title-{}", leaf.session_id))
            .w_full()
            .min_w(0.)
            .truncate_fade()
            .font(label_font(
                14.,
                if selected || is_attention { 600. } else { 500. },
            ))
            .color(
                if selected || is_attention || bucket == StatusBucket::Working {
                    ui.foreground
                } else {
                    ui.body
                },
            ),
    );
    if let Some(sub) = &leaf.subtitle {
        info = info.child(
            text(sub.clone())
                .w_full()
                .min_w(0.)
                .truncate_fade()
                .font(label_font(12., 450.).mono())
                .color(ui.muted),
        );
    }

    let (fill, border) = node_surface_colors(ui, selected);
    let sid = leaf.session_id;
    let open_area = row()
        .key(format!("switch-item-{}", leaf.nav_idx))
        .role("button")
        .checked(leaf.focused)
        .label(match &leaf.subtitle {
            Some(sub) => format!("{} {sub}", leaf.title),
            None => leaf.title.clone(),
        })
        .help(leaf.tooltip.clone())
        .min_w(0.)
        .grow(1.)
        .h_full()
        .gap(8.)
        .center_y()
        .cursor(rune::Cursor::Pointer)
        .on_press(move |s: &mut AppState, _: &mut Tx| target.open(s))
        .child(info)
        .child(status_el);
    row()
        .w_full()
        .h_full()
        .pl(12.)
        .pr(8.)
        .center_y()
        .gap(6.)
        .radius(8.)
        .clip_rounded(8.)
        .fill(fill)
        .border(1.0, border)
        .opacity(if dimmed { 0.88 } else { 1.0 })
        .hover_group()
        .hover(ui.foreground.alpha(0.04))
        .hover_border(ui.foreground.alpha(if ui.dark { 0.14 } else { 0.16 }))
        .child(open_area)
        .child(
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
        )
}

enum PlacedNode<'a> {
    Machine(&'a MachineBranch),
    Page(&'a PageBranch),
    Terminal(&'a TerminalLeaf),
}

/// Narrow fallback list preserving the exact target keys, controls, and status aggregation.
pub(super) fn list(ui: &Ui, state: &AppState, model: &TreeModel, active: usize) -> El {
    let target = |index: usize| model.nav[index].target.clone();
    let mut stack = col()
        .key("overview-list")
        .w_full()
        .shrink_by(0.)
        .px(14.)
        .py(12.)
        .gap(8.)
        .on_mount(move |_: &mut AppState, tx| {
            tx.scroll_into_view(format!("switch-item-{active}"));
        });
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
                    active == i,
                    false,
                    target(i),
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
                    false,
                    target(i),
                )));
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
    state: &AppState,
    model: &TreeModel,
    active: usize,
    viewport_w: f32,
    _viewport_h: f32,
) -> BuiltCanvas {
    let wide = viewport_w >= 960.;
    let avail_w = (viewport_w - CANVAS_PADDING * 2.).max(1.);
    let pad_x = if wide { 20. } else { 14. };
    let col_gap = if wide { 52. } else { 36. };
    let machine_w = if wide { 290. } else { 260. };
    let page_w = if wide { 268. } else { 232. };
    let terminal_w = (avail_w - pad_x * 2. - machine_w - page_w - col_gap * 2.).clamp(
        if wide { 280. } else { 228. },
        if wide { 400. } else { 320. },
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

    let has_pages = model.branches.iter().any(|b| !b.pages.is_empty());
    let has_terminals = model
        .branches
        .iter()
        .any(|b| b.pages.iter().any(|p| !p.terminals.is_empty()));
    let mut headers_w = pad_x * 2. + machine_w;
    if has_pages {
        headers_w += col_gap + page_w;
    }
    if has_terminals {
        headers_w += col_gap + terminal_w;
    }
    let header_h = 28.;
    let header_gap = 4.;
    let bottom_pad = 6.;
    let content_w = layout.width.max(headers_w);
    let content_h = header_h + header_gap + layout.height + bottom_pad;
    let mut nav_boxes = vec![NodeBox::default(); model.nav.len()];
    let mut active_box: Option<(NodeBox, bool)> = None;
    let mut graph = el()
        .key("overview-tree-graph")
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
            y: b.y + header_h + header_gap,
            ..b
        };
        let node_el = match node {
            PlacedNode::Machine(branch) => {
                nav_boxes[branch.nav_idx] = offset_box;
                let selected = active == branch.nav_idx;
                if selected {
                    active_box = Some((b, branch.counts.attention() > 0));
                }
                let dimmed = !spotlight.get(branch.nav_idx).copied().unwrap_or(true);
                let target = model.nav[branch.nav_idx].target.clone();
                row()
                    .key(format!("overview-machine-{}", branch.id))
                    .absolute(b.x, b.y)
                    .size(b.w, b.h)
                    .child(machine_card(ui, state, branch, selected, dimmed, target))
            }
            PlacedNode::Page(page) => {
                nav_boxes[page.nav_idx] = offset_box;
                let selected = active == page.nav_idx;
                if selected {
                    active_box = Some((b, page.counts.attention() > 0));
                }
                let dimmed = !spotlight.get(page.nav_idx).copied().unwrap_or(true);
                let target = model.nav[page.nav_idx].target.clone();
                row()
                    .key(format!("overview-page-{}", page.id))
                    .absolute(b.x, b.y)
                    .size(b.w, b.h)
                    .child(page_card(ui, state, page, selected, dimmed, target))
            }
            PlacedNode::Terminal(leaf) => {
                nav_boxes[leaf.nav_idx] = offset_box;
                let selected = active == leaf.nav_idx;
                if selected {
                    active_box = Some((b, bucket_is_attention(leaf.state_kind.bucket())));
                }
                let dimmed = !spotlight.get(leaf.nav_idx).copied().unwrap_or(true);
                let target = model.nav[leaf.nav_idx].target.clone();
                row()
                    .key(format!("overview-terminal-{}", leaf.session_id))
                    .absolute(b.x, b.y)
                    .size(b.w, b.h)
                    .child(terminal_card(ui, leaf, selected, dimmed, target))
            }
        };
        graph = graph.child(node_el);
    }

    if let Some((b, is_attn)) = active_box {
        let mut focus_ring = el()
            .key(format!("overview-focus-{active}"))
            .inert()
            .absolute(b.x, b.y)
            .size(b.w, b.h)
            .radius(10.)
            .fill(ui.accent.alpha(0.05))
            .border(
                1.2,
                if is_attn {
                    ui.warning.alpha(0.62)
                } else {
                    ui.accent.alpha(0.88)
                },
            );
        if !ui.reduce_motion {
            focus_ring = focus_ring
                .matched("overview-focus-ring")
                .matched_in_place()
                .matched_motion(Spring::snappy(0.22, 0.04));
        }
        graph = graph.child(focus_ring);
    }

    let column_title = |width, icon, title| {
        row()
            .w(width)
            .shrink_by(0.)
            .center_y()
            .px(2.)
            .gap(7.)
            .child(symbol(icon, 16., ui.accent))
            .child(
                text(title)
                    .font(label_font(13.5, 600.))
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
        .pt(4.)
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
    if has_terminals {
        headers = headers
            .child(el().w(col_gap).shrink_by(0.))
            .child(column_title(
                terminal_w,
                &PROMPT,
                tr!(ui, "switch.treeTerminal"),
            ));
    }
    let canvas_el = col()
        .key("overview-tree-canvas")
        .w(content_w)
        .h(content_h)
        .shrink_by(0.)
        .gap(header_gap)
        .pb(bottom_pad)
        .child(headers)
        .child(graph);

    BuiltCanvas {
        el: canvas_el,
        content_w,
        content_h,
        boxes: nav_boxes,
    }
}
