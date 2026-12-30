//! Static 1:1 centered horizontal tree renderer for Control Mode → Overview:
//! `Active machines -> Workspaces (including empty) -> Terminals`, with minimalist
//! read-only machine cards, natural tree-direction `+` growth handles, Column 1
//! connect & offline drawer, continuous native Rune `VectorPlayer` flow strokes,
//! Work Mode focus-chain reverse highlighting, and narrow single-column fallback.

use super::OverviewTarget;
use super::*;
use crate::app::OverviewMenu;
use crate::core::notify::SessionActivity;
#[cfg(unix)]
use crate::network_state::HelperDeployStatus;
use crate::terminal::SessionStatus;
use crate::ui::graph_canvas::{self, CurveEdge, LayoutParams, TreeSpec};
use std::hash::{Hash as _, Hasher as _};
use std::path::Path;

const LOCAL_MACHINE_H: f32 = 52.;
const REMOTE_COMPACT_H: f32 = 54.;
const REMOTE_TWO_LINE_H: f32 = 72.;
const PAGE_H: f32 = 60.;
const TERMINAL_TWO_LINE_H: f32 = 58.;
const TERMINAL_ONE_LINE_H: f32 = 46.;
const GROWTH_BTN_SPACE: f32 = 24.;
const ROW_GAP: f32 = 8.;
const TREE_GAP: f32 = 20.;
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

    fn attention(&self) -> usize {
        self.blocked + self.error
    }

    fn highest_bucket(&self) -> Option<StatusBucket> {
        if self.blocked > 0 {
            Some(StatusBucket::Blocked)
        } else if self.error > 0 {
            Some(StatusBucket::Error)
        } else if self.working > 0 {
            Some(StatusBucket::Working)
        } else if self.done > 0 {
            Some(StatusBucket::Done)
        } else if self.idle > 0 {
            Some(StatusBucket::Idle)
        } else {
            None
        }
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

    fn workspace_icon(self, ui: &Ui, key: String) -> El {
        self.sized_icon(ui, key, 18.)
    }

    fn card_icon(self, ui: &Ui, key: String) -> El {
        self.sized_icon(ui, key, 19.)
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
    pub target: OverviewTarget,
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

#[derive(Clone, Copy, PartialEq, Eq)]
#[cfg_attr(not(unix), allow(dead_code))]
enum RemoteNetSummary {
    Off,
    Env,
    Transparent,
    Stale,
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
    in_focus_chain: bool,
}

struct PageBranch {
    nav_idx: usize,
    id: String,
    title: String,
    cwd: String,
    is_current: bool,
    in_focus_chain: bool,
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
    net_summary: RemoteNetSummary,
    active_route_label: Option<String>,
    forward_count: usize,
    inspected: bool,
    in_focus_chain: bool,
    tooltip: String,
    counts: StatusCounts,
    pages: Vec<PageBranch>,
}

impl MachineBranch {
    fn has_meta_row(&self) -> bool {
        !self.is_local
            && (self.net_summary != RemoteNetSummary::Off
                || self.active_route_label.is_some()
                || self.forward_count > 0)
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

fn remote_net_summary(state: &AppState, machine: &crate::config::Machine) -> RemoteNetSummary {
    if machine.is_local() {
        return RemoteNetSummary::Off;
    }
    #[cfg(unix)]
    {
        if state.host_network_summary(&machine.id).stale_upstream > 0 {
            return RemoteNetSummary::Stale;
        }
        if !machine.share_network && state.shared_port(&machine.id).is_none() {
            return RemoteNetSummary::Off;
        }
        match machine.network_share_mode {
            crate::config::NetworkShareMode::Env => RemoteNetSummary::Env,
            crate::config::NetworkShareMode::Auto | crate::config::NetworkShareMode::Tun => {
                if matches!(
                    state.helper_status(&machine.id),
                    HelperDeployStatus::Healthy { .. }
                ) {
                    RemoteNetSummary::Transparent
                } else {
                    RemoteNetSummary::Env
                }
            }
        }
    }
    #[cfg(not(unix))]
    {
        let _ = (state, machine);
        RemoteNetSummary::Off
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
        let inspected =
            !machine.is_local() && state.inspected_machine() == Some(machine.id.as_str());
        let in_focus_chain = active_machine_id == Some(machine.id.as_str());
        let net_summary = remote_net_summary(state, machine);
        let active_route_label = if !machine.is_local() && machine.all_routes().len() > 1 {
            #[cfg(unix)]
            {
                let route_id = state.hosts.route_id(&machine.id);
                machine
                    .all_routes()
                    .into_iter()
                    .find(|r| route_id.as_deref() == Some(r.id.as_str()))
                    .map(|r| r.display_label(ui.messages))
                    .filter(|l| !l.trim().is_empty())
            }
            #[cfg(not(unix))]
            {
                None
            }
        } else {
            None
        };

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
            if !page.is_root() || !sids.is_empty() || !has_named_pages || &page.id == active_page_id
            {
                visible_pages.push((page, sids));
            }
        }

        let m_nav_idx = nav.len();
        nav.push(NavNode {
            target: OverviewTarget::Machine(machine.id.clone()),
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

        for (page, sids) in visible_pages {
            let p_nav_idx = nav.len();
            nav.push(NavNode {
                target: OverviewTarget::Page(page.id.clone()),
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

            let short_titles = tabs::page_titles(state, &page.id);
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
                    target: OverviewTarget::Session {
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
                    in_focus_chain: focused,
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
                in_focus_chain: is_current,
                counts: page_counts,
                terminals,
            });
        }

        nav[m_nav_idx].first_child = first_child_nav;
        branches.push(MachineBranch {
            nav_idx: m_nav_idx,
            id: machine.id.clone(),
            is_local: machine.is_local(),
            name,
            online,
            connecting,
            detached,
            net_summary,
            active_route_label,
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

fn node_surface(
    ui: &Ui,
    in_focus_chain: bool,
    selected: bool,
    inspected: bool,
) -> (rune::Color, rune::Color) {
    if inspected {
        return (
            ui.accent.alpha(if ui.dark { 0.13 } else { 0.08 }),
            ui.accent.alpha(if ui.dark { 0.78 } else { 0.68 }),
        );
    }
    if in_focus_chain {
        return (
            ui.raised,
            ui.accent.alpha(if ui.dark { 0.44 } else { 0.48 }),
        );
    }
    if selected {
        return (
            ui.raised,
            ui.foreground.alpha(if ui.dark { 0.18 } else { 0.20 }),
        );
    }
    (
        ui.raised.alpha(if ui.dark { 0.48 } else { 0.94 }),
        ui.foreground.alpha(if ui.dark { 0.07 } else { 0.09 }),
    )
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
            .font(label_font(11.5, 520.).mono())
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
    let mut need_sep = false;

    match branch.net_summary {
        RemoteNetSummary::Off => {}
        RemoteNetSummary::Transparent => {
            meta = meta
                .child(symbol(&NET_PROXY_TRANSPARENT, 12., ui.online).shrink_by(0.))
                .child(
                    text(tr!(ui, "control.netModeAuto"))
                        .font(label_font(11.5, 520.))
                        .color(ui.muted)
                        .nowrap(),
                );
            need_sep = true;
        }
        RemoteNetSummary::Env => {
            meta = meta
                .child(symbol(&NET_PROXY_ENV, 12., ui.online).shrink_by(0.))
                .child(
                    text(tr!(ui, "control.netModeEnv"))
                        .font(label_font(11.5, 520.))
                        .color(ui.muted)
                        .nowrap(),
                );
            need_sep = true;
        }
        RemoteNetSummary::Stale => {
            meta = meta
                .child(symbol(&NET_PROXY_STALE, 12., ui.warning).shrink_by(0.))
                .child(
                    text(tr!(ui, "control.netModeStale"))
                        .font(label_font(11.5, 540.))
                        .color(ui.warning)
                        .nowrap(),
                );
            need_sep = true;
        }
    }

    if let Some(route_label) = &branch.active_route_label {
        if need_sep {
            meta = meta.child(text("·").font(label_font(11.5, 500.)).color(ui.faint));
        }
        meta = meta.child(
            text(route_label.clone())
                .font(label_font(11.5, 500.))
                .color(ui.muted)
                .min_w(0.)
                .shrink()
                .truncate_fade(),
        );
        need_sep = true;
    }

    if branch.forward_count > 0 {
        if need_sep {
            meta = meta.child(text("·").font(label_font(11.5, 500.)).color(ui.faint));
        }
        meta = meta
            .child(symbol(&PORT_FORWARD, 12., ui.accent).shrink_by(0.))
            .child(
                text(branch.forward_count.to_string())
                    .font(label_font(11.5, 560.).mono())
                    .color(ui.body)
                    .nowrap(),
            );
    }

    Some(meta)
}

fn machine_card(
    ui: &Ui,
    state: &AppState,
    branch: &MachineBranch,
    selected: bool,
    target: OverviewTarget,
) -> El {
    let counts = branch.counts;
    let machine = state.config.machine(&branch.id);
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
    let tip = {
        let stats = counts.summary_tooltip(ui);
        if stats.is_empty() {
            branch.tooltip.clone()
        } else {
            format!("{}\n{stats}", branch.tooltip)
        }
    };
    let mut header = row()
        .key(format!("overview-machine-header-{}", branch.id))
        .w_full()
        .h(24.)
        .center_y()
        .gap(6.)
        .child(indicator)
        .child(
            text(branch.name.clone())
                .min_w(0.)
                .grow(1.)
                .truncate_fade()
                .font(label_font(14., 640.))
                .color(ui.foreground),
        );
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
        .size(22., 22.)
        .shrink_by(0.),
    );

    let (fill, border) = node_surface(ui, branch.in_focus_chain, selected, branch.inspected);
    let menu_secondary_id = branch.id.clone();

    let mut content = col()
        .key(item_key(state, branch.nav_idx))
        .w_full()
        .h_full()
        .px(12.)
        .py(if branch.has_meta_row() { 10. } else { 12. })
        .gap(6.)
        .center_y()
        .help(tip)
        .child(header)
        .children(machine_meta_row(ui, branch));

    if !branch.is_local {
        // Remote machine card is directly clickable to open/switch the right-side control card.
        content = content
            .role("button")
            .checked(branch.inspected)
            .label(branch.name.clone())
            .cursor(rune::Cursor::Pointer)
            .on_press(move |s: &mut AppState, _: &mut Tx| target.open(s));
    }

    let mut card = col()
        .key(format!("overview-machine-card-{}", branch.id))
        .w_full()
        .h_full()
        .radius(10.)
        .clip_rounded(10.)
        .fill(fill)
        .border(if branch.inspected { 1.25 } else { 1.0 }, border)
        .on_secondary_press(move |s: &mut AppState, _, _| {
            s.open_overview_menu(OverviewMenu::Machine(menu_secondary_id.clone()));
        })
        .child(content);

    if !branch.is_local {
        card = card
            .hover(ui.foreground.alpha(0.035))
            .hover_border(if branch.inspected {
                ui.accent.alpha(0.88)
            } else {
                ui.foreground.alpha(if ui.dark { 0.16 } else { 0.18 })
            });
    }
    card
}

fn page_status_signal(ui: &Ui, page: &PageBranch) -> Option<El> {
    let bucket = page.counts.highest_bucket()?;
    Some(
        bucket
            .workspace_icon(ui, format!("overview-signal-{}", page.id))
            .help(page.counts.summary_tooltip(ui))
            .shrink_by(0.),
    )
}

fn page_card(
    ui: &Ui,
    state: &AppState,
    page: &PageBranch,
    selected: bool,
    target: OverviewTarget,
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
                        if page.in_focus_chain { 650. } else { 600. },
                    ))
                    .color(ui.foreground)
                    .help(page.title.clone()),
            )
            .child(
                text(page.cwd.clone())
                    .w_full()
                    .min_w(0.)
                    .truncate_fade()
                    .font(label_font(11.5, 450.).mono())
                    .color(ui.muted)
                    .help(format!("{}\n{}", page.cwd, page.counts.summary_tooltip(ui))),
            )
    };

    let (fill, border) = node_surface(ui, page.in_focus_chain, selected, false);
    let more_id = page.id.clone();
    let menu_secondary_id = page.id.clone();
    let open_area = row()
        .key(item_key(state, page.nav_idx))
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
                15.5,
                if page.is_current { ui.accent } else { ui.muted },
            )
            .shrink_by(0.),
        )
        .child(info);
    row()
        .w_full()
        .h_full()
        .pl(12.)
        .pr(8.)
        .center_y()
        .gap(6.)
        .radius(9.)
        .clip_rounded(9.)
        .fill(fill)
        .border(1.0, border)
        .hover(ui.foreground.alpha(0.04))
        .hover_border(ui.foreground.alpha(if ui.dark { 0.15 } else { 0.17 }))
        .on_secondary_press(move |s: &mut AppState, _, _| {
            s.open_overview_menu(OverviewMenu::Page(menu_secondary_id.clone()));
        })
        .child(open_area)
        .children(page_status_signal(ui, page))
        .child(
            glyph_button(
                ui,
                format!("overview-page-more-{}", page.id),
                tr!(ui, "workspace.actions"),
                &MORE,
                move |s, _| s.open_overview_menu(OverviewMenu::Page(more_id.clone())),
            )
            .size(22., 22.)
            .shrink_by(0.),
        )
}

fn terminal_card(
    ui: &Ui,
    state: &AppState,
    leaf: &TerminalLeaf,
    selected: bool,
    target: OverviewTarget,
) -> El {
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
                13.5,
                if leaf.in_focus_chain || selected || is_attention {
                    610.
                } else {
                    520.
                },
            ))
            .color(
                if leaf.in_focus_chain
                    || selected
                    || is_attention
                    || bucket == StatusBucket::Working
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
                .w_full()
                .min_w(0.)
                .truncate_fade()
                .font(label_font(11.5, 450.).mono())
                .color(ui.muted),
        );
    }

    let (fill, border) = node_surface(ui, leaf.in_focus_chain, selected, false);
    let sid = leaf.session_id;
    let open_area = row()
        .key(item_key(state, leaf.nav_idx))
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
        .pr(7.)
        .center_y()
        .gap(5.)
        .radius(8.5)
        .clip_rounded(8.5)
        .fill(fill)
        .border(1.0, border)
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

fn empty_terminal_guide(ui: &Ui, page_id: &str) -> El {
    let pid = page_id.to_owned();
    let label = tr!(ui, "control.newTerminalGuide");
    button(ui, row())
        .key(format!("overview-empty-add-term-{page_id}"))
        .role("button")
        .label(label)
        .help(tr!(ui, "terminal.add"))
        .w_full()
        .h_full()
        .px(12.)
        .gap(7.)
        .center()
        .radius(8.5)
        .fill(rune::Color::TRANSPARENT)
        .border(1., ui.foreground.alpha(if ui.dark { 0.13 } else { 0.16 }))
        .border_dash(5., 4.)
        .hover(ui.accent.alpha(0.06))
        .hover_border(ui.accent.alpha(0.45))
        .on_press(move |s: &mut AppState| s.add_terminal_in_page(&pid))
        .child(symbol(&PLUS, 13.5, ui.muted).shrink_by(0.))
        .child(
            text(label)
                .font(label_font(12.5, 540.))
                .color(ui.muted)
                .nowrap(),
        )
}

fn edge_growth_button(
    ui: &Ui,
    key: String,
    tooltip: &'static str,
    on_press: impl Fn(&mut AppState) + 'static,
    hover_reveal: bool,
) -> El {
    let mut btn = button(ui, row())
        .key(key)
        .role("button")
        .label(tooltip)
        .help(tooltip)
        .size(20., 20.)
        .radius(10.)
        .center()
        .shrink_by(0.)
        .fill(ui.panel_bg)
        .border(1., ui.border)
        .hover(ui.accent.alpha(0.14))
        .hover_border(ui.accent.alpha(0.55))
        .on_press(on_press)
        .child(symbol(&PLUS, 11., ui.muted));
    if hover_reveal {
        btn = btn.group_opacity(0., 1.);
    }
    btn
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
                                let menu_id = id.clone();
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
                                    .on_secondary_press(move |s: &mut AppState, _, _| {
                                        s.open_overview_menu(OverviewMenu::Machine(
                                            menu_id.clone(),
                                        ));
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
    EmptyGuide(String),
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
    for branch in &model.branches {
        let i = branch.nav_idx;
        let add_page_id = branch.id.clone();
        stack = stack.child(
            row()
                .key(format!("overview-machine-{}", branch.id))
                .w_full()
                .h(branch.card_height())
                .shrink_by(0.)
                .center_y()
                .gap(6.)
                .child(row().min_w(0.).grow(1.).h_full().child(machine_card(
                    ui,
                    state,
                    branch,
                    active == i,
                    target(i),
                )))
                .child(edge_growth_button(
                    ui,
                    format!("overview-machine-add-page-{}", branch.id),
                    tr!(ui, "home.newWorkspace"),
                    move |s| s.create_workspace_on(&add_page_id),
                    false,
                )),
        );
        for page in &branch.pages {
            let i = page.nav_idx;
            let add_term_id = page.id.clone();
            let mut group = col()
                .w_full()
                .shrink_by(0.)
                .pl(12.)
                .gap(5.)
                .key(format!("overview-page-{}", page.id))
                .child(
                    row()
                        .w_full()
                        .h(PAGE_H)
                        .shrink_by(0.)
                        .center_y()
                        .gap(6.)
                        .child(row().min_w(0.).grow(1.).h_full().child(page_card(
                            ui,
                            state,
                            page,
                            active == i,
                            target(i),
                        )))
                        .child(edge_growth_button(
                            ui,
                            format!("overview-page-add-term-{}", page.id),
                            tr!(ui, "terminal.add"),
                            move |s| s.add_terminal_in_page(&add_term_id),
                            false,
                        )),
                );
            if page.terminals.is_empty() {
                group = group.child(
                    row()
                        .w_full()
                        .pl(12.)
                        .h(TERMINAL_ONE_LINE_H)
                        .shrink_by(0.)
                        .child(empty_terminal_guide(ui, &page.id)),
                );
            } else {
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
                            .child(terminal_card(ui, state, leaf, active == i, target(i))),
                    );
                }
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
    if flow_edges.is_empty() || reduce_motion {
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
    let pad_x = if viewport_w >= 760. { 26. } else { 24. };
    let col_gap = if viewport_w >= 960. {
        54.
    } else if viewport_w >= 760. {
        44.
    } else {
        36.
    };
    let usable = (viewport_w - pad_x * 2. - col_gap * 2.).max(320.);
    let budget = usable.min(900.);
    let machine_w = (budget * 0.30).clamp(140., 256.);
    let page_w = (budget * 0.32).clamp(144., 268.);
    let terminal_w = (budget - machine_w - page_w).clamp(144., 340.);

    let mut specs = Vec::new();
    let mut placed = Vec::new();
    let mut roots = Vec::new();
    // (parent_idx, child_idx, is_mw, is_running, is_attention, is_focus_edge, is_guide)
    let mut edges_meta: Vec<(usize, usize, bool, bool, bool, bool, bool)> = Vec::new();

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

            let mp_focus = branch.in_focus_chain && page.in_focus_chain;
            edges_meta.push((
                m_idx,
                p_idx,
                true,
                page.counts.working > 0,
                page.counts.attention() > 0,
                mp_focus,
                false,
            ));

            if page.terminals.is_empty() {
                let g_idx = specs.len();
                specs.push(TreeSpec {
                    width: terminal_w,
                    height: TERMINAL_ONE_LINE_H,
                    children: Vec::new(),
                });
                placed.push(PlacedNode::EmptyGuide(page.id.clone()));
                specs[p_idx].children.push(g_idx);
                edges_meta.push((p_idx, g_idx, false, false, false, false, true));
            } else {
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

                    let pt_focus = page.in_focus_chain && leaf.in_focus_chain;
                    let bucket = leaf.state_kind.bucket();
                    edges_meta.push((
                        p_idx,
                        t_idx,
                        false,
                        bucket == StatusBucket::Working,
                        bucket_is_attention(bucket),
                        pt_focus,
                        false,
                    ));
                }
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
    let guide_color = ui.foreground.alpha(if ui.dark { 0.06 } else { 0.085 });
    let mut base_edges = Vec::with_capacity(edges_meta.len());
    let mut focus_edges = Vec::new();
    let mut flow_edges: Vec<([f32; 2], [f32; 2], bool)> = Vec::new();

    for (p_idx, c_idx, is_mw, is_running, is_attn, is_focus, is_guide) in edges_meta {
        let from = layout.boxes[p_idx].right_port();
        let to = layout.boxes[c_idx].left_port();
        base_edges.push(CurveEdge {
            from,
            to,
            color: if is_guide { guide_color } else { base_color },
            width: if is_guide { 1.0 } else { 1.2 },
            draw_ports: false,
        });
        if is_focus {
            focus_edges.push(CurveEdge {
                from,
                to,
                color: if is_attn {
                    ui.warning.alpha(0.82)
                } else {
                    ui.accent.alpha(if ui.dark { 0.78 } else { 0.74 })
                },
                width: 1.85,
                draw_ports: true,
            });
        }
        if is_running && !ui.reduce_motion && flow_edges.len() < MAX_FLOW_EDGES {
            flow_edges.push((from, to, is_mw));
        }
    }

    let base_scene = graph_canvas::build_edge_scene(layout.width, layout.height, &base_edges);
    let focus_scene = graph_canvas::build_edge_scene(layout.width, layout.height, &focus_edges);
    let mut focus_layer = graph_canvas::edge_layer(&focus_scene, layout.width, layout.height)
        .key("overview-focus-chain-edges");
    if !ui.reduce_motion && !focus_edges.is_empty() {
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
    let has_col3 = has_pages;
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

    for (idx, node) in placed.into_iter().enumerate() {
        let b = layout.boxes[idx];
        let node_el = match node {
            PlacedNode::Machine(branch) => {
                let selected = active == branch.nav_idx;
                let target = model.nav[branch.nav_idx].target.clone();
                let add_page_id = branch.id.clone();
                row()
                    .key(format!("overview-machine-{}", branch.id))
                    .absolute(b.x, b.y)
                    .size(b.w + GROWTH_BTN_SPACE, b.h)
                    .center_y()
                    .hover_group()
                    .child(
                        row()
                            .size(b.w, b.h)
                            .shrink_by(0.)
                            .child(machine_card(ui, state, branch, selected, target)),
                    )
                    .child(el().w(4.).shrink_by(0.))
                    .child(edge_growth_button(
                        ui,
                        format!("overview-machine-add-page-{}", branch.id),
                        tr!(ui, "home.newWorkspace"),
                        move |s| s.create_workspace_on(&add_page_id),
                        true,
                    ))
            }
            PlacedNode::Page(page) => {
                let selected = active == page.nav_idx;
                let target = model.nav[page.nav_idx].target.clone();
                let add_term_id = page.id.clone();
                row()
                    .key(format!("overview-page-{}", page.id))
                    .absolute(b.x, b.y)
                    .size(b.w + GROWTH_BTN_SPACE, b.h)
                    .center_y()
                    .hover_group()
                    .child(
                        row()
                            .size(b.w, b.h)
                            .shrink_by(0.)
                            .child(page_card(ui, state, page, selected, target)),
                    )
                    .child(el().w(4.).shrink_by(0.))
                    .child(edge_growth_button(
                        ui,
                        format!("overview-page-add-term-{}", page.id),
                        tr!(ui, "terminal.add"),
                        move |s| s.add_terminal_in_page(&add_term_id),
                        true,
                    ))
            }
            PlacedNode::Terminal(leaf) => {
                let selected = active == leaf.nav_idx;
                let target = model.nav[leaf.nav_idx].target.clone();
                row()
                    .key(format!("overview-terminal-{}", leaf.session_id))
                    .absolute(b.x, b.y)
                    .size(b.w, b.h)
                    .child(terminal_card(ui, state, leaf, selected, target))
            }
            PlacedNode::EmptyGuide(page_id) => row()
                .key(format!("overview-empty-guide-{page_id}"))
                .absolute(b.x, b.y)
                .size(b.w, b.h)
                .child(empty_terminal_guide(ui, &page_id)),
        };
        graph = graph.child(node_el);
    }

    let connect_help = format!(
        "{}  {}",
        tr!(ui, "sidebar.connectMachine"),
        state.shortcut_label(crate::shortcuts::ShortcutAction::ConnectMachine)
    );
    let col1_header = row()
        .w(machine_w)
        .shrink_by(0.)
        .center_y()
        .px(2.)
        .gap(7.)
        .child(symbol(&SERVER, 15., ui.accent).shrink_by(0.))
        .child(
            text(tr!(ui, "switch.treeMachine"))
                .font(label_font(13., 600.))
                .color(ui.body)
                .min_w(0.)
                .grow(1.)
                .truncate_fade(),
        )
        .child(
            glyph_button(
                ui,
                "overview-connect-machine-header",
                tr!(ui, "sidebar.connectMachine"),
                &PLUS,
                |s, _| s.open_connection_picker(),
            )
            .size(22., 22.)
            .help(connect_help),
        );

    let column_title = |width, icon, title| {
        row()
            .w(width)
            .shrink_by(0.)
            .center_y()
            .px(2.)
            .gap(7.)
            .child(symbol(icon, 15., ui.accent).shrink_by(0.))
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
        .child(col1_header);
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
