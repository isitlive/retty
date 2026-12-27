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

const MACHINE_H: f32 = 60.;
const PAGE_H: f32 = 54.;
const TERMINAL_TWO_LINE_H: f32 = 50.;
const TERMINAL_ONE_LINE_H: f32 = 36.;
const ROW_GAP: f32 = 9.;
const TREE_GAP: f32 = 20.;
const PAD_Y: f32 = 14.;
const MAX_INLINE_PIPS: usize = 6;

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

    fn dominant(&self) -> StatusBucket {
        if self.blocked > 0 {
            StatusBucket::Blocked
        } else if self.error > 0 {
            StatusBucket::Error
        } else if self.working > 0 {
            StatusBucket::Working
        } else if self.done > 0 {
            StatusBucket::Done
        } else {
            StatusBucket::Idle
        }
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

fn bucket_color(ui: &Ui, bucket: StatusBucket) -> rune::Color {
    match bucket {
        StatusBucket::Blocked => ui.warning,
        StatusBucket::Error => ui.danger,
        StatusBucket::Working => ui.accent,
        StatusBucket::Done => ui.online,
        StatusBucket::Idle => ui.muted,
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
    grouped: bool,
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
    is_local: bool,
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
                let grouped = view.group_of(sid).is_some();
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
                    grouped,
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
            is_local: machine.is_local(),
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

fn enter_badge(ui: &Ui) -> El {
    row()
        .key("overview-selected-enter")
        .shrink_by(0.)
        .h(16.)
        .px(5.)
        .center()
        .radius(4.)
        .fill(ui.foreground.alpha(0.16))
        .child(
            text("↵")
                .font(label_font(9.5, 700.))
                .color(ui.foreground)
                .nowrap(),
        )
}

fn status_accent_bar(color: rune::Color) -> El {
    el().w(3.).h_full().shrink_by(0.).fill(color)
}

fn card_border(ui: &Ui, selected: bool, focused: bool, base: rune::Color) -> (f32, rune::Color) {
    if selected {
        (2.0, ui.foreground.alpha(0.92))
    } else if focused {
        (1.2, ui.foreground.alpha(0.36))
    } else {
        (1.0, base)
    }
}

fn page_status_pips(ui: &Ui, page: &PageBranch) -> El {
    let key = format!("overview-signal-{}", page.id);
    let mut wrap = row()
        .key(key)
        .shrink_by(0.)
        .gap(3.5)
        .center_y()
        .help(page.counts.summary_tooltip());

    if page.counts.total() <= MAX_INLINE_PIPS {
        let mut buckets: Vec<StatusBucket> = page
            .terminals
            .iter()
            .map(|t| t.state_kind.bucket())
            .collect();
        buckets.sort_by(|a, b| b.cmp(a));
        for bucket in buckets {
            let pip = if bucket == StatusBucket::Idle {
                el().size(6., 6.)
                    .radius(3.)
                    .border(1., ui.muted.alpha(0.45))
            } else {
                el().size(6., 6.).radius(3.).fill(bucket_color(ui, bucket))
            };
            wrap = wrap.child(pip);
        }
    } else {
        let badge = |n: usize, color: rune::Color, suffix: &str| {
            row()
                .h(16.)
                .px(4.5)
                .center()
                .radius(8.)
                .fill(color.alpha(0.16))
                .child(
                    text(format!("{n}{suffix}"))
                        .font(label_font(9.5, 650.).mono())
                        .color(color)
                        .nowrap(),
                )
        };
        if page.counts.blocked > 0 {
            wrap = wrap.child(badge(page.counts.blocked, ui.warning, "!"));
        }
        if page.counts.error > 0 {
            wrap = wrap.child(badge(page.counts.error, ui.danger, "×"));
        }
        if page.counts.working > 0 {
            wrap = wrap.child(badge(page.counts.working, ui.accent, "•"));
        }
        if page.counts.done > 0 {
            wrap = wrap.child(badge(page.counts.done, ui.online, "✓"));
        }
        if page.counts.idle > 0 {
            wrap = wrap.child(badge(page.counts.idle, ui.muted, ""));
        }
    }
    wrap
}

fn machine_card(
    ui: &Ui,
    branch: &MachineBranch,
    selected: bool,
    dimmed: bool,
    target: Target,
) -> El {
    let counts = branch.counts;
    let dominant = counts.dominant();
    let summary = tr!(
        ui,
        "switch.treeSummary",
        pages = branch.pages.len(),
        terminals = counts.total()
    );
    let mut header = row().w_full().center_y().gap(6.);
    if branch.is_local {
        header = header.child(symbol(&PROMPT, 14., ui.accent).shrink_by(0.));
    } else {
        let mut indicator = dot(if branch.connecting {
            ui.warning
        } else {
            ui.online
        })
        .shrink_by(0.);
        if branch.connecting && !ui.reduce_motion {
            indicator = indicator.cycle(BREATHE_CYCLE);
        }
        header = header.child(indicator);
    }
    header = header.child(
        text(branch.name.clone())
            .min_w(0.)
            .grow(1.)
            .truncate_fade()
            .font(label_font(12.5, 650.))
            .color(ui.foreground),
    );
    if selected {
        header = header.child(enter_badge(ui));
    }

    let mut meta = row().w_full().center_y().gap(6.).child(
        text(summary.clone())
            .min_w(0.)
            .shrink()
            .truncate_fade()
            .font(label_font(10.5, 500.))
            .color(ui.muted),
    );
    if counts.attention() > 0 {
        meta = meta.child(
            text(tr!(
                ui,
                "switch.treeStatAttention",
                count = counts.attention()
            ))
            .font(label_font(10., 620.))
            .color(if counts.error > 0 {
                ui.danger
            } else {
                ui.warning
            })
            .nowrap(),
        );
    } else if counts.working > 0 {
        meta = meta.child(
            text(tr!(ui, "switch.treeStatWorking", count = counts.working))
                .font(label_font(10., 600.))
                .color(ui.accent)
                .nowrap(),
        );
    }

    let mut bar = row()
        .key(format!("overview-machine-bar-{}", branch.id))
        .w_full()
        .h(3.)
        .shrink_by(0.);
    for (n, color) in [
        (counts.blocked, ui.warning),
        (counts.error, ui.danger),
        (counts.working, ui.accent),
        (counts.done, ui.online),
        (counts.idle, ui.faint.alpha(0.32)),
    ] {
        if n > 0 {
            bar = bar.child(el().grow(n as f32).h_full().fill(color));
        }
    }

    let base_border = match dominant {
        StatusBucket::Idle => ui.border,
        other => bucket_color(ui, other).alpha(0.34),
    };
    let (bw, bc) = card_border(ui, selected, false, base_border);
    let fill = if selected {
        ui.raised
    } else {
        ui.raised.alpha(0.94)
    };

    button(ui, col())
        .key(format!("switch-item-{}", branch.nav_idx))
        .role("button")
        .label(format!("{} {}", branch.name, summary))
        .help(format!("{}\n{}", branch.tooltip, counts.summary_tooltip()))
        .w_full()
        .h_full()
        .radius(10.)
        .clip_rounded(10.)
        .fill(fill)
        .border(bw, bc)
        .opacity(if dimmed { 0.58 } else { 1.0 })
        .hover_border(ui.foreground.alpha(0.55))
        .on_press(move |s: &mut AppState, _: &mut Tx| target.open(s))
        .child(
            col()
                .w_full()
                .grow(1.)
                .min_h(0.)
                .center_y()
                .px(11.)
                .py(6.)
                .gap(3.)
                .child(header)
                .child(meta),
        )
        .child(bar)
}

fn page_card(ui: &Ui, page: &PageBranch, selected: bool, dimmed: bool, target: Target) -> El {
    let dominant = page.counts.dominant();
    let mut header = row().w_full().center_y().gap(6.);
    header = header.child(
        symbol(
            if page.is_current { &FOLDER_OPEN } else { &PAGE },
            14.,
            if page.is_current { ui.accent } else { ui.muted },
        )
        .key(format!("overview-current-{}", page.id))
        .shrink_by(0.),
    );
    header = header.child(
        text(page.title.clone())
            .key(format!("overview-title-{}", page.id))
            .min_w(0.)
            .grow(1.)
            .truncate_fade()
            .font(label_font(12., 600.))
            .color(ui.foreground)
            .help(page.title.clone()),
    );
    header = header.child(page_status_pips(ui, page));
    if selected {
        header = header.child(enter_badge(ui));
    }

    let base_border = match dominant {
        StatusBucket::Idle => ui.border,
        other => bucket_color(ui, other).alpha(0.32),
    };
    let (bw, bc) = card_border(ui, selected, page.is_current, base_border);
    let fill = if selected {
        ui.raised
    } else if dominant != StatusBucket::Idle {
        bucket_color(ui, dominant).alpha(0.06)
    } else {
        ui.panel_bg
    };

    let mut card = button(ui, row())
        .key(format!("switch-item-{}", page.nav_idx))
        .role("button")
        .checked(page.is_current)
        .label(format!("{} {}", page.title, page.cwd))
        .w_full()
        .h_full()
        .radius(9.)
        .clip_rounded(9.)
        .fill(fill)
        .border(bw, bc)
        .opacity(if dimmed { 0.58 } else { 1.0 })
        .hover_border(ui.foreground.alpha(0.55))
        .on_press(move |s: &mut AppState, _: &mut Tx| target.open(s));

    if dominant != StatusBucket::Idle {
        card = card.child(status_accent_bar(bucket_color(ui, dominant)));
    }
    card.child(
        col()
            .min_w(0.)
            .grow(1.)
            .h_full()
            .center_y()
            .px(10.)
            .py(5.)
            .gap(2.)
            .child(header)
            .child(
                text(page.cwd.clone())
                    .w_full()
                    .min_w(0.)
                    .truncate_fade()
                    .font(label_font(10.5, 450.).mono())
                    .color(ui.faint)
                    .help(format!("{}\n{}", page.cwd, page.counts.summary_tooltip())),
            ),
    )
}

fn terminal_card(ui: &Ui, leaf: &TerminalLeaf, selected: bool, dimmed: bool, target: Target) -> El {
    let state_key = format!("overview-term-signal-{}", leaf.session_id);
    let label = leaf.state_label;
    let bucket = leaf.state_kind.bucket();
    let leading_child = match leaf.state_kind {
        TerminalState::Working => spinner(ui, 13., ui.accent)
            .key(state_key)
            .label(label)
            .help(label),
        TerminalState::Blocked => symbol(&CIRCLE_HELP, 13., ui.warning)
            .key(state_key)
            .label(label)
            .help(label),
        TerminalState::Error => symbol(&ALERT, 13., ui.danger)
            .key(state_key)
            .label(label)
            .help(label),
        TerminalState::Done => symbol(&CHECK, 13., ui.online)
            .key(state_key)
            .label(label)
            .help(label),
        TerminalState::Connecting => spinner(ui, 13., ui.warning)
            .key(state_key)
            .label(label)
            .help(label),
        TerminalState::Stopped => symbol(&UNPLUG, 13., ui.danger)
            .key(state_key)
            .label(label)
            .help(label),
        TerminalState::Bell => {
            let mut b = dot(ui.warning).key(state_key).label(label).help(label);
            if !ui.reduce_motion {
                b = b.cycle(BREATHE_CYCLE);
            }
            b
        }
        TerminalState::Idle => symbol(
            tabs::program_icon(&leaf.title, leaf.grouped),
            14.,
            if leaf.focused {
                ui.foreground
            } else {
                ui.muted
            },
        )
        .key(state_key)
        .label(label)
        .help(label),
    };

    let mut header = row()
        .w_full()
        .center_y()
        .gap(6.)
        .child(
            row()
                .size(15., 15.)
                .center()
                .shrink_by(0.)
                .child(leading_child),
        )
        .child(
            text(leaf.title.clone())
                .key(format!("overview-terminal-title-{}", leaf.session_id))
                .min_w(0.)
                .grow(1.)
                .truncate_fade()
                .font(label_font(
                    12.,
                    if leaf.focused || bucket != StatusBucket::Idle {
                        620.
                    } else {
                        520.
                    },
                ))
                .color(
                    if bucket == StatusBucket::Idle && !leaf.focused && !selected {
                        ui.body
                    } else {
                        ui.foreground
                    },
                ),
        );

    if bucket != StatusBucket::Idle {
        let tone = bucket_color(ui, bucket);
        header = header.child(
            row()
                .shrink_by(0.)
                .h(17.)
                .px(5.5)
                .center()
                .radius(5.)
                .fill(tone.alpha(0.14))
                .child(text(label).font(label_font(9.5, 620.)).color(tone).nowrap()),
        );
    }
    if selected {
        header = header.child(enter_badge(ui));
    }

    let base_border = if bucket == StatusBucket::Idle {
        ui.hairline
    } else {
        bucket_color(ui, bucket).alpha(0.28)
    };
    let (bw, bc) = card_border(ui, selected, leaf.focused, base_border);
    let fill = if selected {
        ui.raised
    } else if bucket == StatusBucket::Idle {
        ui.raised.alpha(0.62)
    } else {
        bucket_color(ui, bucket).alpha(0.07)
    };

    let mut card = button(ui, row())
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
        .radius(8.)
        .clip_rounded(8.)
        .fill(fill)
        .border(bw, bc)
        .opacity(if dimmed { 0.56 } else { 1.0 })
        .hover_border(ui.foreground.alpha(0.55))
        .on_press(move |s: &mut AppState, _: &mut Tx| target.open(s));

    if bucket != StatusBucket::Idle {
        card = card.child(status_accent_bar(bucket_color(ui, bucket)));
    }
    let mut inner = col()
        .min_w(0.)
        .grow(1.)
        .h_full()
        .center_y()
        .px(10.)
        .py(4.)
        .gap(2.)
        .child(header);
    if let Some(sub) = &leaf.subtitle {
        inner = inner.child(
            text(sub.clone())
                .w_full()
                .min_w(0.)
                .truncate_fade()
                .font(label_font(10.5, 450.).mono())
                .color(ui.faint),
        );
    }
    card.child(inner)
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

/// Subtle repeating dot-grid backdrop rendered in a single GPU vector path.
pub(super) fn dot_grid_backdrop(ui: &Ui, width: f32, height: f32) -> El {
    let step = 28.0_f32;
    let w = width.max(1.0);
    let h = height.max(1.0);
    let cols = ((w / step).ceil() as usize).min(72);
    let rows = ((h / step).ceil() as usize).min(48);
    let mut path = String::with_capacity(cols * rows * 16);
    let ox = (w - (cols.saturating_sub(1) as f32) * step) * 0.5;
    let oy = (h - (rows.saturating_sub(1) as f32) * step) * 0.5;
    for r in 0..rows {
        let y = oy + r as f32 * step;
        for c in 0..cols {
            let x = ox + c as f32 * step;
            use std::fmt::Write as _;
            let _ = write!(path, "M {x:.1} {y:.1} h 0.1 ");
        }
    }
    let scene = rune::VectorScene::new(w, h).shape(
        rune::VectorShape::svg(&path)
            .stroke(rune::VectorStroke::new(ui.foreground.alpha(0.065), 1.6).round()),
    );
    graph_canvas::edge_layer(&scene, w, h)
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
    let pad_x = if wide { 28. } else { 20. };
    let col_gap = if wide { 48. } else { 36. };
    let machine_w = if wide { 244. } else { 216. };
    let page_w = if wide { 214. } else { 188. };
    let terminal_w =
        (ui.panel.width - pad_x * 2. - machine_w - page_w - col_gap * 2.).clamp(260., 360.);

    let spotlight = compute_spotlight(&model.nav, active);

    let mut specs = Vec::new();
    let mut placed = Vec::new();
    let mut roots = Vec::new();
    let mut edges_meta: Vec<(usize, usize, StatusBucket, bool)> = Vec::new();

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
            edges_meta.push((m_idx, p_idx, page.counts.dominant(), mp_lit));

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
                edges_meta.push((p_idx, t_idx, leaf.state_kind.bucket(), pt_lit));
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

    let edges: Vec<CurveEdge> = edges_meta
        .into_iter()
        .map(|(p_idx, c_idx, bucket, lit)| {
            let base = if bucket == StatusBucket::Idle {
                ui.foreground
            } else {
                bucket_color(ui, bucket)
            };
            let (alpha, width) = if lit {
                (
                    if bucket == StatusBucket::Idle {
                        0.65
                    } else {
                        0.88
                    },
                    2.2,
                )
            } else if bucket == StatusBucket::Idle {
                (0.16, 1.3)
            } else {
                (0.32, 1.5)
            };
            CurveEdge {
                from: layout.boxes[p_idx].right_port(),
                to: layout.boxes[c_idx].left_port(),
                color: base.alpha(alpha),
                width,
                draw_ports: lit,
            }
        })
        .collect();
    let scene = graph_canvas::build_edge_scene(layout.width, layout.height, &edges);

    let header_h = 24.;
    let content_w = layout.width;
    let content_h = header_h + 4. + layout.height + 8.;
    let mut nav_boxes = vec![NodeBox::default(); model.nav.len()];
    let mut graph =
        el().size(layout.width, layout.height)
            .shrink_by(0.)
            .child(graph_canvas::edge_layer(
                &scene,
                layout.width,
                layout.height,
            ));

    for (idx, node) in placed.into_iter().enumerate() {
        let b = layout.boxes[idx];
        let offset_box = NodeBox {
            y: b.y + header_h + 4.,
            ..b
        };
        let node_el = match node {
            PlacedNode::Machine(branch) => {
                nav_boxes[branch.nav_idx] = offset_box;
                let dimmed = !spotlight.get(branch.nav_idx).copied().unwrap_or(true);
                let target = model.nav[branch.nav_idx].target.clone();
                row()
                    .key(format!("overview-machine-{}", branch.id))
                    .absolute(b.x, b.y)
                    .size(b.w, b.h)
                    .child(machine_card(
                        ui,
                        branch,
                        active == branch.nav_idx,
                        dimmed,
                        target,
                    ))
            }
            PlacedNode::Page(page) => {
                nav_boxes[page.nav_idx] = offset_box;
                let dimmed = !spotlight.get(page.nav_idx).copied().unwrap_or(true);
                let target = model.nav[page.nav_idx].target.clone();
                row()
                    .key(format!("overview-page-{}", page.id))
                    .absolute(b.x, b.y)
                    .size(b.w, b.h)
                    .child(page_card(ui, page, active == page.nav_idx, dimmed, target))
            }
            PlacedNode::Terminal(leaf) => {
                nav_boxes[leaf.nav_idx] = offset_box;
                let dimmed = !spotlight.get(leaf.nav_idx).copied().unwrap_or(true);
                let target = model.nav[leaf.nav_idx].target.clone();
                row()
                    .key(format!("overview-terminal-{}", leaf.session_id))
                    .absolute(b.x, b.y)
                    .size(b.w, b.h)
                    .child(terminal_card(
                        ui,
                        leaf,
                        active == leaf.nav_idx,
                        dimmed,
                        target,
                    ))
            }
        };
        graph = graph.child(node_el);
    }

    let canvas_el = col()
        .key("overview-tree-canvas")
        .w(content_w)
        .h(content_h)
        .shrink_by(0.)
        .gap(4.)
        .pb(8.)
        .child(
            row()
                .key("overview-tree-headers")
                .w(content_w)
                .h(header_h)
                .px(pad_x)
                .pt(6.)
                .center_y()
                .child(
                    text(tr!(ui, "switch.treeMachine"))
                        .w(machine_w)
                        .shrink_by(0.)
                        .px(4.)
                        .truncate_fade()
                        .font(label_font(10.5, 650.))
                        .color(ui.faint),
                )
                .child(el().w(col_gap).shrink_by(0.))
                .child(
                    text(tr!(ui, "switch.treeConfig"))
                        .w(page_w)
                        .shrink_by(0.)
                        .px(4.)
                        .truncate_fade()
                        .font(label_font(10.5, 650.))
                        .color(ui.faint),
                )
                .child(el().w(col_gap).shrink_by(0.))
                .child(
                    text(tr!(ui, "switch.treeTerminal"))
                        .w(terminal_w)
                        .shrink_by(0.)
                        .px(4.)
                        .truncate_fade()
                        .font(label_font(10.5, 650.))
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
