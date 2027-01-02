//! Application state: machines, work pages, their terminals and the actions the UI triggers.

#[cfg(unix)]
mod drop;
mod groups;
mod input;
mod network;
mod notify;
#[cfg(unix)]
mod recovery;
mod restore;
pub(crate) mod wake;
mod workspace;

pub use self::network::DaemonSummary;
pub(crate) use self::notify::{AttentionRequest, ControlAttention};

use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use retty_net::forward::ForwardManager;
use rune::{Key, KeyEvent, TextEdit, Tx};

use crate::config::{AppConfig, PageRuntime, RuntimeState, TabMetadata, config_dir};
#[cfg(unix)]
use crate::remote::DaemonLink;
use crate::terminal::{
    DrainBudget, INITIAL_COLS, INITIAL_ROWS, KeyModes, SessionStatus, SharedWaker, TerminalSession,
};

pub const PRIMARY_PANE: &str = "pane-primary";
pub const SECONDARY_PANE: &str = "pane-secondary";
pub fn pane_name(slot: usize) -> String {
    match slot {
        0 => PRIMARY_PANE.into(),
        1 => SECONDARY_PANE.into(),
        _ => format!("pane-{slot}"),
    }
}

/// Terminals of one work page, in tab order, and which are visible.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct PageView {
    pub tabs: Vec<usize>,
    pub active: Option<usize>,
    pub groups: Vec<crate::split::Group<usize>>,
    pub tab_meta: HashMap<usize, TabMetadata>,
    /// True when this workspace's pinned standalone Board Tab is active in Work Mode.
    pub viewing_board: bool,
}

use crate::storage::Storage;

/// A connection to the session daemon (nothing on platforms without one).
#[cfg(unix)]
pub type Link = DaemonLink;
#[cfg(not(unix))]
pub type Link = ();

/// Feedback for a transient status pill. Persistent warnings are presented
/// separately by the error strip.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum ToastCue {
    Message,
    Confirmed,
    #[cfg(unix)]
    Sending,
}

/// A single replaceable message. The deadline belongs to this message, so a
/// late failure never inherits a previous acknowledgement's expiry.
#[derive(Debug)]
pub struct Toast {
    pub message: String,
    pub warning: bool,
    pub(crate) cue: ToastCue,
    until: Option<f64>,
}

impl std::ops::Deref for Toast {
    type Target = str;
    fn deref(&self) -> &str {
        &self.message
    }
}

const CURSOR_BLINK_INTERVAL: Duration = Duration::from_millis(500);
const CURSOR_BLINK_IDLE_PAUSE_SECS: f64 = 10.0;

/// Discrete caret timing lives in the app because block cursors invert terminal text spans.
/// Its deadline is absolute, so ordinary output polls do not postpone the next blink.
/// After `CURSOR_BLINK_IDLE_PAUSE_SECS` of terminal/input inactivity, blinking pauses with
/// the cursor steadily visible so an idle terminal produces 0 wakeups and renders 0 fps.
#[derive(Debug)]
struct CursorBlink {
    visible: bool,
    deadline: Option<f64>,
    pause_at: Option<f64>,
    paused: bool,
    activity_pending: bool,
    tracked_session: Option<(usize, u64)>,
}

impl Default for CursorBlink {
    fn default() -> Self {
        Self {
            visible: true,
            deadline: None,
            pause_at: None,
            paused: false,
            activity_pending: false,
            tracked_session: None,
        }
    }
}

impl CursorBlink {
    fn note_activity(&mut self) {
        self.activity_pending = true;
    }

    fn advance(&mut self, clock: f64, active: bool) -> (bool, Option<Duration>) {
        if !active || !clock.is_finite() {
            let tracked = self.tracked_session;
            *self = Self::default();
            self.tracked_session = tracked;
            return (false, None);
        }
        let interval = CURSOR_BLINK_INTERVAL.as_secs_f64();
        if std::mem::take(&mut self.activity_pending) {
            self.pause_at = Some(clock + CURSOR_BLINK_IDLE_PAUSE_SECS);
            if self.paused {
                self.paused = false;
                let changed = !self.visible;
                self.visible = true;
                self.deadline = Some(clock + interval);
                return (changed, Some(CURSOR_BLINK_INTERVAL));
            }
        }
        if self.paused {
            self.visible = true;
            self.deadline = None;
            return (false, None);
        }
        let pause_at = *self
            .pause_at
            .get_or_insert(clock + CURSOR_BLINK_IDLE_PAUSE_SECS);
        if clock >= pause_at {
            self.paused = true;
            let changed = !self.visible;
            self.visible = true;
            self.deadline = None;
            return (changed, None);
        }
        let Some(deadline) = self.deadline else {
            let next = clock + interval;
            self.deadline = Some(next);
            let wake = (next.min(pause_at) - clock).max(0.0);
            return (true, Some(Duration::from_secs_f64(wake)));
        };
        if clock < deadline {
            let wake = (deadline.min(pause_at) - clock).max(0.0);
            return (false, Some(Duration::from_secs_f64(wake)));
        }
        let steps = ((clock - deadline) / interval).floor() as u64 + 1;
        let was_visible = self.visible;
        if steps % 2 == 1 {
            self.visible = !self.visible;
        }
        let next = deadline + steps as f64 * interval;
        self.deadline = Some(next);
        let wake = (next.min(pause_at) - clock).max(0.0);
        (
            was_visible != self.visible,
            Some(Duration::from_secs_f64(wake)),
        )
    }
}

pub struct AppState {
    pub config: AppConfig,
    pub tray: crate::tray::StatusMenu,
    applied_fonts: Option<crate::appearance::Fonts>,
    applied_scheme: Option<rune::ColorScheme>,
    palette_key: Option<(crate::appearance::Theme, crate::appearance::Accent, bool)>,
    palette_rev: u64,
    cached_palette: crate::queries::Colors,
    last_palette_sync: Option<(u64, u64)>,
    pub font_catalog: crate::appearance::FontCatalog,
    pub language_picker: rune_kit_core::SelectState,
    pub font_pickers: [rune_kit_core::ComboboxState; 2],
    persistence: Option<Storage>,
    pub sessions: Vec<TerminalSession>,
    /// Round-robin start for the shared per-frame terminal parsing budget.
    drain_cursor: usize,
    pub(crate) window_focused: bool,
    pub(crate) system_dark: std::cell::Cell<bool>,
    pub(crate) system_reduced_motion: std::cell::Cell<bool>,
    pub pages: HashMap<String, PageView>,
    /// Browsing a machine leaves the last workspace (and its focused PTY) intact.
    pub machine_home: Option<String>,
    pub(crate) next_id: usize,
    pub wake: SharedWaker,
    #[cfg(unix)]
    daemon: Option<DaemonLink>,
    #[cfg(unix)]
    recovery: recovery::Recovery,
    #[cfg(unix)]
    pub hosts: crate::hosts::Hosts,
    #[cfg(unix)]
    pub(crate) host_lifecycle: crate::core::host_lifecycle::HostLifecycleCore,
    #[cfg(unix)]
    pub history_job: Option<crate::history::Task>,
    #[cfg(unix)]
    pub inbox: crate::inbox::Inbox,
    #[cfg(unix)]
    pub(crate) file_send_tx: std::sync::mpsc::Sender<FileSendOutcome>,
    #[cfg(unix)]
    file_send_rx: std::sync::mpsc::Receiver<FileSendOutcome>,
    #[cfg(unix)]
    pub(crate) paste_tx: std::sync::mpsc::Sender<crate::file_drop::Completion>,
    #[cfg(unix)]
    paste_rx: std::sync::mpsc::Receiver<crate::file_drop::Completion>,
    #[cfg(unix)]
    pub(crate) paste_core: crate::core::paste_guard::PasteUploadCore,
    #[cfg(unix)]
    pub(crate) upload_cancels: HashMap<usize, crate::upload::Cancellation>,
    pub notice: Option<Toast>,
    pub(crate) notice_seq: u64,
    last_copy_toast_at: Option<f64>,
    last_focus_regained_at: Option<f64>,
    pub(crate) error_seq: u64,
    pub active_errors: Vec<crate::debug_log::ActiveError>,
    pub(crate) debug_log_errors_only: bool,
    /// Geometry belongs to the visible slots, never to an individual session.
    pub grid: Vec<(u16, u16)>,
    pane_rects: Vec<Option<[f32; 4]>>,
    /// Measured advance of one monospace cell.
    pub cell_width: f32,
    /// Input-method composition in progress.
    pub preedit: String,
    /// UTF-8 byte offset within the active preedit, if supplied by the host.
    pub(crate) preedit_cursor: Option<usize>,
    /// Terminal that opened the current OS composition. Rune keeps routing that
    /// composition here after focus moves, so a commit must not follow the new pane.
    pub(crate) ime_owner: Option<usize>,
    /// The terminal and Rune frame in which the host cleared its marked text.
    ime_finished: Option<(usize, f64)>,
    ime_cancelled: bool,
    /// Temporarily withdraws `ime_cursor` for one frame so the host clears wedged marked text.
    pub(crate) ime_reset_pending: bool,
    pub(crate) ime_reset_shown: std::cell::Cell<bool>,
    cursor_blink: CursorBlink,
    /// Per-pane live spring tracks for smooth cursor gliding.
    pub(crate) cursor_tracks: std::cell::RefCell<HashMap<usize, CursorTrack>>,
    /// Per-session memoized `rune::GridRow` caches for incremental terminal rendering.
    pub(crate) grid_caches: std::cell::RefCell<HashMap<usize, crate::render::GridRenderCache>>,
    /// Memoized tab labels for the active page.
    pub(crate) tab_title_cache: std::cell::RefCell<crate::tab_title::TabTitleCache>,
    last_exit_check: f64,
    /// Brief visual bell pulse deadline per focused terminal: `(bell_count, until_clock)`.
    pub(crate) bell_flash: HashMap<usize, (u64, f64)>,
    /// Brief perimeter glow when focus moves to another terminal: `(terminal_id, seq, until_clock)`.
    pub(crate) switch_flash: Option<(usize, u64, Option<f64>)>,
    switch_flash_seq: u64,
    pub pending_paste: Option<PendingPaste>,
    pub(crate) closing: Option<crate::manage::CloseRequest>,
    #[cfg(unix)]
    pub(crate) close_probes:
        HashMap<usize, (crate::manage::CloseRequest, std::sync::mpsc::Receiver<bool>)>,
    pub saved_machines_open: bool,
    pub collapsed: HashSet<String>,
    pub window_width: f32,
    window_height: Option<f32>,
    pub resize_hint: Option<(usize, Option<f64>)>,
    pub confirm_delete: Option<crate::manage::DeleteTarget>,
    /// Reattaching remote sessions awaiting their first snapshot so offline state seeds silently.
    pub(crate) reattaching_notify_seed: HashSet<usize>,
    pub main_origin: [f32; 2],
    pub main_width: f32,
    pub main_height: f32,
    divider_start: Option<crate::split::DragStart>,
    pub(crate) tree_divider_start: Option<crate::split::TreeDragStart>,
    /// An in-page pane header bar being dragged to re-slice or swap panes.
    pub(crate) pane_drag: Option<PaneDrag>,
    /// Ask the UI to move keyboard focus to the focused pane on the next frame.
    pub focus_requested: bool,
    /// Each tab owns its selection, including while another tab has keyboard focus.
    pub selections: HashMap<usize, Selection>,
    /// OSC 133 block identity per terminal, independent of the mouse selection.
    pub(crate) command_selection: HashMap<usize, crate::command_blocks::BlockId>,
    pub(crate) command_flash: Option<crate::command_blocks::Flash>,
    /// A mouse button held down while the program receives mouse reports.
    pub(crate) mouse_report: Option<(usize, u8)>,
    /// Active edge auto-scroll while drag-selecting past a pane's top or bottom.
    pub(crate) selection_scroll: Option<SelectionAutoScroll>,
    pub(crate) link_hover: Option<crate::interact::LinkHover>,
    /// Avoid rescanning a long line for every pixel within an ordinary cell, keyed by `(id, row, col, allow_files)`.
    pub(crate) link_miss: Option<(usize, u16, u16, bool)>,
    /// Last hovered terminal cell while the pointer is inside a pane, so modifier presses/releases update link hover live.
    pub(crate) pointer_cell: Option<(usize, u16, u16)>,
    pub(crate) probes: crate::latency::Probes,
    pub(crate) probe_hover: Option<String>,
    /// Terminal and cell of the last no-button motion report, used to deduplicate pixels.
    pub(crate) mouse_hover: Option<(usize, u16, u16)>,
    /// Terminal and target under the initial press, invalidated by dragging.
    pub(crate) pressed_link: Option<(usize, crate::interact::LinkTarget)>,
    pub(crate) wheel_accum: f32,
    pub(crate) wheel_slot: Option<usize>,
    pub search: Option<Search>,
    /// A work page being renamed in the sidebar.
    pub renaming: Option<(String, TextEdit)>,
    /// A terminal tab being renamed (or having its `@handle` edited) inline in the tab bar.
    pub tab_renaming: Option<(usize, TextEdit)>,
    pub(crate) tab_renaming_handle: bool,
    /// Unsaved `~/.ssh/config` aliases loaded asynchronously for the Connect Omnibox.
    pub(crate) ssh_candidates: Vec<crate::config::Machine>,
    pub(crate) ssh_picker_rx: Option<std::sync::mpsc::Receiver<Vec<crate::config::Machine>>>,
    pub(crate) ssh_loading: bool,
    /// Dirty-gate key for `fit_visible()` in `poll()`.
    last_fit_key: Option<(String, Vec<usize>, u32, u32, u32, u32)>,
    /// Transient layer above the workspace.
    pub panel: Panel,
    /// Nested management/configuration modal rendered strictly above Control Mode.
    /// Invariant: whenever `control_modal.is_some()`, `panel` is a Control Mode surface
    /// (`Panel::Overview` or `Panel::Settings`), never `Panel::None`.
    pub control_modal: Option<ControlModal>,
    /// Preserve sibling modal while switching between Quick Connect and SSH Import.
    pub(crate) server_other_modal: Option<ControlModal>,
    /// Resizable width ratio for the right-side inspector card in Overview Graph.
    pub(crate) overview_detail_ratio: f32,
    /// Active drag anchor `(start_window_x, start_ratio)` for the Overview split divider.
    pub(crate) overview_detail_drag: Option<(f32, f32)>,
    /// True while the Overview split divider is actively dragged into its hard min/max stop.
    pub(crate) overview_detail_at_limit: bool,
    /// Measured outer width of the Overview Graph + Inspector split container.
    pub(crate) overview_split_width: f32,
    /// Active drag anchor `(start_window_x, start_width)` for the vertical tab rail seam divider.
    pub(crate) vertical_tab_drag: Option<(f32, f32)>,
    /// True while the vertical tab rail divider is actively dragged past its hard stop limit.
    pub(crate) vertical_tab_at_limit: bool,
    /// Active drag state when reordering machines, workspaces, or terminals in Overview Graph.
    pub(crate) overview_drag: Option<OverviewDrag>,
    /// On-demand Workspace Blackboard standalone tab & host summary stream state.
    pub(crate) board_ui: crate::board::BoardPanelState,
    /// Direction of the last top-level Control Mode tab switch (`-1` = left, `1` = right, `0` = fresh).
    pub(crate) control_tab_dir: i8,
    /// Optional semantic target to highlight on the next Overview render (e.g. after spawning a node
    /// or opening an inspector), cleared automatically on manual keyboard/pointer navigation.
    pub(crate) overview_select_hint: Option<OverviewFocusHint>,
    /// Native Rune `VectorPlayer` + `LiveShape` runtime for continuous Overview flow animation.
    pub(crate) overview_flow: std::cell::RefCell<OverviewFlowRuntime>,
    /// Non-daemon remote machines explicitly connected from Control Mode so they stay visible
    /// on Overview Graph without creating a workspace or altering Work Mode focus.
    pub(crate) opened_machines: HashSet<String>,
    pub(crate) focus_form: bool,
    pub(crate) key_picker_id: u64,
    #[cfg(test)]
    pub(crate) ssh_config_dir_override: Option<PathBuf>,
    pub forwards: ForwardManager,
    /// Last URL per active mapping. Query strings may contain tokens. Never save these to disk.
    pub forward_urls: HashMap<u64, String>,
    /// A tab being dragged towards a pane.
    pub tab_drag: Option<TabDrag>,
    /// Bells already seen per terminal; more than this marks the tab.
    pub(crate) bells_seen: HashMap<usize, u64>,
    #[cfg(unix)]
    pub(crate) signals_seen: HashMap<usize, u64>,
    /// Safe post-reboot resume commands offered (or auto-run when opted in) for recreated tabs.
    pub(crate) pending_resumes: HashMap<usize, crate::config::SessionResume>,
    /// One-shot guard preventing repeated automatic rebuilds of the same missing remote session.
    #[cfg(unix)]
    pub(crate) auto_rebuilt_remote: HashSet<usize>,
    pub(crate) notify_core: crate::core::notify::NotifyCore,
    pub(crate) notify_center: crate::notify::center::NotificationCenter,
    pub(crate) notify_hud: crate::notify::hud::NotificationHud,
    pub(crate) notify_preview_step: u8,
    pub(crate) chime_player: crate::notify::sound::ChimePlayer,
    pub(crate) last_aux_chime_at: Option<f64>,
    pub(crate) notify_push: crate::notify::push::PushRuntime,
    pub(super) last_notify_focus: Option<(bool, Option<usize>)>,
    pub(super) last_notify_board_focus: Option<String>,
    attention_stack: notify::AttentionStack,
    pub(crate) return_hovered: bool,
    pub(crate) last_clock: f64,
    /// Edited when a field's form is gone, so `on_edit` always has a target.
    pub(crate) scratch: TextEdit,
    pub updater: crate::update::Manager,
    #[cfg(any(target_os = "macos", test))]
    pub permissions: crate::permissions::PermissionsRuntime,
    pub(crate) net_ui: crate::network_state::AppNetworkState,
    last_tools_tick: f64,
}

#[cfg(unix)]
pub(crate) struct FileSendOutcome {
    pub pull_id: Option<u64>,
    pub name: String,
    pub machine: String,
    pub result: Result<(), String>,
}

#[derive(Clone, Copy, Debug)]
pub(crate) struct SelectionAutoScroll {
    pub slot: usize,
    pub id: usize,
    pub dir: i8,
    pub last_clock: f64,
    pub accum: f32,
}

pub(crate) struct CursorTrack {
    pub rect: rune::Live<[f32; 4]>,
    pub session_id: usize,
    pub grid: (u16, u16),
    pub scroll: usize,
    pub last_input_version: u64,
    pub last_rect: [f32; 4],
    pub was_visible: bool,
}

/// Where a mouse selection starts and ends: line index (history first) and column.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Selection {
    pub anchor: (usize, u16),
    pub head: (usize, u16),
    /// The word or line the press selected, kept selected while dragging.
    pub anchor_end: (usize, u16),
    pub unit: SelectUnit,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SelectUnit {
    Cell,
    Word,
    Line,
}

impl Selection {
    /// Start and end (inclusive) in reading order.
    pub fn range(&self) -> ((usize, u16), (usize, u16)) {
        let lo = self.anchor.min(self.head);
        let hi = self.anchor_end.max(self.head);
        (lo, hi)
    }

    pub fn is_empty(&self) -> bool {
        self.unit == SelectUnit::Cell && self.anchor == self.head
    }
}

pub(crate) enum StartDirectory {
    Page,
    Current,
    Path(PathBuf),
}

pub struct PendingPaste {
    pub id: usize,
    pub(crate) input_version: u64,
    text: String,
    pub preview: Vec<String>,
    pub lines: usize,
}

/// Find-in-terminal state.
pub struct Search {
    pub terminal: usize,
    pub edit: TextEdit,
    /// Last query fed to live incremental search on edit.
    pub(crate) last_live_query: String,
    /// Query the matches below were computed for.
    pub(crate) indexed: Option<String>,
    pub matches: Vec<usize>,
    pub current: Option<usize>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SplitDropTarget {
    /// Split one specific pane along Left/Right/Top/Bottom, or Swap on Center.
    Pane {
        target_id: usize,
        edge: crate::split::DropEdge,
    },
    /// Slice across the entire terminal page along its outer Left/Right/Top/Bottom perimeter.
    Outer { edge: crate::split::DropEdge },
}

#[derive(Clone, Copy, Debug)]
pub struct PaneDrag {
    pub source_id: usize,
    pub window_x: f32,
    pub window_y: f32,
    pub active: bool,
}

pub struct TabDrag {
    pub terminal: usize,
    /// Primary reorder-axis anchor (`window_x` in horizontal mode, `window_y` in vertical mode).
    pub anchor: f32,
    pub window_x: f32,
    pub window_y: f32,
    pub dx: f32,
    pub dy: f32,
    pub vertical: bool,
    pub reordered: bool,
}

impl TabDrag {
    /// Perpendicular pull distance out of the tab strip toward the terminal panes to initiate a split.
    pub fn split_pull(&self) -> f32 {
        if self.vertical { self.dx } else { self.dy }
    }
}

/// A machine can have a control link, terminal sessions, or both.
#[derive(Clone, Copy, Default)]
pub(crate) struct MachinePresence {
    pub connected: bool,
    pub connecting: bool,
}

/// Sub-views hosted inside the full-screen Control Mode overlay.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum OverviewTab {
    #[default]
    Graph,
    #[cfg(unix)]
    Inbox,
}

/// Semantic node being reordered by direct pointer drag on the Overview Graph.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum OverviewDragItem {
    Machine(String),
    Page { machine_id: String, page_id: String },
    Terminal { page_id: String, session_id: usize },
}

/// Active direct-manipulation drag state for Overview Graph cards.
#[derive(Clone, Debug)]
pub(crate) struct OverviewDrag {
    pub item: OverviewDragItem,
    pub start_window_y: f32,
    pub current_window_y: f32,
    pub start_card_y: f32,
    pub card_h: f32,
    pub min_y: f32,
    pub max_y: f32,
    /// Top Y coordinate of the sibling group in canvas coordinates.
    pub group_top_y: f32,
    /// Vertical gap between consecutive sibling subtrees (`ROW_GAP` or `TREE_GAP`).
    pub slot_gap: f32,
    /// Live vertical subtree spans of each sibling slot (swapped in sync with reorders so
    /// variable-height workspaces/machines never jitter or ping-pong).
    pub slot_spans: Vec<f32>,
    /// Current logical slot index of the dragged item within `slot_spans`.
    pub current_slot: usize,
    pub anchor_y: f32,
    pub active: bool,
    pub reordered: bool,
}

impl OverviewDrag {
    /// Exact vertical center of sibling slot `slot` given the current `slot_spans` ordering.
    pub(crate) fn slot_center(&self, slot: usize) -> f32 {
        let mut y = self.group_top_y;
        for (i, &span) in self.slot_spans.iter().enumerate() {
            if i == slot {
                return y + span * 0.5;
            }
            y += span + self.slot_gap;
        }
        y
    }

    /// Reorders `current_slot` by `delta` (`-1` or `+1`) and swaps its subtree span in sync.
    pub(crate) fn swap_slot(&mut self, delta: isize) -> bool {
        let Some(next) = self.current_slot.checked_add_signed(delta) else {
            return false;
        };
        if next >= self.slot_spans.len() {
            return false;
        }
        self.slot_spans.swap(self.current_slot, next);
        self.current_slot = next;
        true
    }
}

/// Semantic node identity used to synchronize Overview keyboard selection across
/// dynamic node insertions or inspector transitions.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum OverviewFocusHint {
    Machine(String),
    Page(String),
    Session(usize),
}

/// Right-side inspector card active beside Overview Graph.
pub enum OverviewInspector {
    /// Machine inspector (Local settings OR Remote runtime control card).
    Machine {
        id: String,
        local_cwd: Box<TextEdit>,
        local_shell: Box<TextEdit>,
        local_error: Option<String>,
    },
    /// Workspace operations & configuration card.
    Page(Box<crate::manage::PageForm>),
}

/// Nested management/configuration dialogs hosted strictly *above* Control Mode so
/// opening them never exposes the underlying terminal plane, and saving/cancelling
/// always returns to Control Mode without disturbing Work Mode focus.
pub enum ControlModal {
    ConnectPicker {
        query: Box<TextEdit>,
        selected_for: String,
        selected: usize,
    },
    Machine(Box<crate::manage::MachineForm>),
    Import(Box<crate::import::ImportForm>),
}

/// Retained `VectorPlayer` + `LiveShape` driver for smooth, native-refresh-rate
/// bezier flow strokes on active Overview Graph edges (zero View rebuilds).
#[derive(Default)]
pub(crate) struct OverviewFlowRuntime {
    pub signature: u64,
    pub player: Option<rune::VectorPlayer>,
    pub live: rune::LiveShape,
    pub active: bool,
}

/// Mutually exclusive control-mode surfaces and Work Mode context popovers.
pub enum Panel {
    None,
    Overview {
        tab: OverviewTab,
        selected: Option<usize>,
        last_child: HashMap<usize, usize>,
        inspector: Option<OverviewInspector>,
    },
    CommandMenu {
        id: usize,
        x: f32,
        y: f32,
    },
    TerminalMenu(usize),
    SplitComposer,
    Settings(Box<crate::manage::SettingsForm>),
    #[cfg(any(target_os = "macos", test))]
    Permissions {
        onboarding: bool,
    },
}

impl AppState {
    /// Loads saved pages, reconnects to the daemon and restores live terminals.
    pub fn init() -> Self {
        let mut state = Self::open(config_dir(), || {
            #[cfg(unix)]
            {
                DaemonLink::connect_or_start().map(Some)
            }
            #[cfg(not(unix))]
            {
                Ok(None)
            }
        });
        state.updater = crate::update::Manager::new(true);
        #[cfg(target_os = "macos")]
        state.start_permissions_startup_probe();
        state
    }

    /// Opens the app state stored in `dir`, hosting terminals in the daemon `connect` returns.
    pub fn open(dir: PathBuf, connect: impl FnOnce() -> Result<Option<Link>, String>) -> Self {
        let wake = Arc::new(Mutex::new(None));
        let (config, persistence) = match Storage::open(&dir, wake.clone()) {
            Ok(loaded) => loaded,
            Err(error) => {
                // Do not overwrite malformed or inaccessible files with an empty workspace.
                crate::debug_log::init_desktop(Some(&dir.join("logs")), false);
                let mut state = Self::with_config(AppConfig::default());
                state.ensure_terminal();
                state.warn_for(None, "storage", tr!("app.fallback", error = error));
                return state;
            }
        };
        crate::debug_log::init_desktop(Some(&dir.join("logs")), config.debug_log);
        config.appearance.language.apply();
        let mut state = Self::with_config(config);
        #[cfg(unix)]
        {
            state.inbox = crate::inbox::Inbox::new(dir.join("inbox"), wake.clone());
        }
        #[cfg(any(target_os = "macos", test))]
        state.permissions.set_waker(wake.clone());
        state.wake = wake;
        state.persistence = Some(persistence);
        if state.config.persist_sessions && std::env::var_os("RETTY_NO_DAEMON").is_none() {
            match connect() {
                Ok(Some(link)) => {
                    #[cfg(unix)]
                    {
                        if let Some(mismatch) = &link.mismatch {
                            state.warn(tr!("app.upgrade", mismatch = mismatch));
                        }
                        state.daemon = Some(link);
                    }
                    #[cfg(not(unix))]
                    let () = link;
                }
                Ok(None) => {}
                Err(error) => {
                    state.warn(tr!("app.direct", error = error));
                }
            }
        }
        #[cfg(unix)]
        state.restore();
        #[cfg(not(unix))]
        if let Some(storage) = &state.persistence {
            state
                .collapsed
                .extend(storage.initial.collapsed.iter().cloned());
        }
        #[cfg(unix)]
        if let Some(link) = &state.daemon
            && link.info.as_ref().is_some_and(|info| info.compatible())
            && let Some(local) = state.config.machines.iter().find(|m| m.is_local())
        {
            let host = local.id.clone();
            let machine_name = local.name.clone();
            let identity = crate::core::host_lifecycle::HostIdentity {
                socket: link.socket.clone(),
                daemon_pid: link.info.as_ref().map(|i| i.pid),
                daemon_protocol: link.info.as_ref().map(|i| i.protocol),
                daemon_build: link.info.as_ref().map(|i| i.build.clone()),
            };
            state.apply_host_lifecycle(crate::core::host_lifecycle::HostEvent::Attach {
                host,
                machine_name,
                identity,
            });
        }
        let startup_notice = state.notice.take();
        let page = state.config.active_page();
        let local_root = page.is_root()
            && state
                .config
                .machine(&page.machine_id)
                .is_some_and(|machine| machine.is_local());
        let saved_empty = state
            .persistence
            .as_ref()
            .and_then(|storage| storage.initial.pages.get(&page.id))
            .is_some_and(|layout| layout.sessions.is_empty());
        // Retain the first local shell. Restoring an empty user workspace or
        // a closed remote root must not allocate a terminal or run its init.
        if local_root || !saved_empty {
            state.ensure_terminal();
        }
        #[cfg(unix)]
        state.discover_remote_daemons();
        state.notice = state.notice.or(startup_notice);
        state.save();
        state
    }

    /// A state that neither touches files nor the daemon, for tests.
    pub fn with_config(config: AppConfig) -> Self {
        crate::debug_log::ensure_ring_sink();
        let mut config = config;
        config.repair();
        let forward_idle = config.forward_idle_minutes;
        let notify_hud_enabled = config.notify_hud;
        let notify_sound_enabled = config.notify_sound;
        let notify_focused_sound = config.notify_focused_sound;
        let notify_delay_secs = config.notify_delay_secs;
        let notify_scope = config.notify_scope;
        #[cfg(any(target_os = "macos", test))]
        let permissions_checked_version = config.permissions_checked_version.clone();
        #[cfg(unix)]
        let (file_send_tx, file_send_rx) = std::sync::mpsc::channel();
        #[cfg(unix)]
        let (paste_tx, paste_rx) = std::sync::mpsc::channel();
        Self {
            config,
            applied_fonts: None,
            tray: Default::default(),
            applied_scheme: None,
            palette_key: None,
            palette_rev: 0,
            cached_palette: [0; 19],
            last_palette_sync: None,
            font_catalog: Default::default(),
            language_picker: Default::default(),
            font_pickers: Default::default(),
            persistence: None,
            sessions: Vec::new(),
            drain_cursor: 0,
            window_focused: true,
            system_dark: std::cell::Cell::new(true),
            system_reduced_motion: std::cell::Cell::new(false),
            pages: HashMap::new(),
            machine_home: None,
            next_id: 1,
            wake: Arc::new(Mutex::new(None)),
            #[cfg(unix)]
            daemon: None,
            #[cfg(unix)]
            recovery: Default::default(),
            #[cfg(unix)]
            hosts: Default::default(),
            #[cfg(unix)]
            host_lifecycle: crate::core::host_lifecycle::HostLifecycleCore::new(),
            #[cfg(unix)]
            history_job: None,
            #[cfg(unix)]
            inbox: crate::inbox::Inbox::new(PathBuf::new(), Default::default()),
            #[cfg(unix)]
            file_send_tx,
            #[cfg(unix)]
            file_send_rx,
            #[cfg(unix)]
            paste_tx,
            #[cfg(unix)]
            paste_rx,
            #[cfg(unix)]
            paste_core: crate::core::paste_guard::PasteUploadCore::new(),
            #[cfg(unix)]
            upload_cancels: HashMap::new(),
            notice: None,
            notice_seq: 0,
            last_copy_toast_at: None,
            last_focus_regained_at: None,
            error_seq: 0,
            active_errors: Vec::new(),
            debug_log_errors_only: false,
            grid: vec![(INITIAL_ROWS, INITIAL_COLS); 2],
            pane_rects: vec![None; 2],
            cell_width: 7.8,
            preedit: String::new(),
            preedit_cursor: None,
            ime_owner: None,
            ime_finished: None,
            ime_cancelled: false,
            ime_reset_pending: false,
            ime_reset_shown: std::cell::Cell::new(false),
            cursor_blink: CursorBlink::default(),
            cursor_tracks: std::cell::RefCell::new(HashMap::new()),
            grid_caches: std::cell::RefCell::new(HashMap::new()),
            tab_title_cache: std::cell::RefCell::new(crate::tab_title::TabTitleCache::default()),
            last_exit_check: -1.0,
            bell_flash: HashMap::new(),
            switch_flash: None,
            switch_flash_seq: 0,
            pending_paste: None,
            closing: None,
            #[cfg(unix)]
            close_probes: HashMap::new(),
            saved_machines_open: false,
            collapsed: HashSet::new(),
            window_width: 1280.0,
            window_height: None,
            resize_hint: None,
            confirm_delete: None,
            reattaching_notify_seed: HashSet::new(),
            main_origin: [0.0, 0.0],
            main_width: 1000.0,
            main_height: 716.0,
            divider_start: None,
            tree_divider_start: None,
            pane_drag: None,
            focus_requested: true,
            selections: HashMap::new(),
            command_selection: HashMap::new(),
            command_flash: None,
            mouse_report: None,
            selection_scroll: None,
            link_hover: None,
            link_miss: None,
            pointer_cell: None,
            probes: Default::default(),
            probe_hover: None,
            mouse_hover: None,
            pressed_link: None,
            wheel_accum: 0.0,
            wheel_slot: None,
            search: None,
            renaming: None,
            tab_renaming: None,
            tab_renaming_handle: false,
            ssh_candidates: Vec::new(),
            ssh_picker_rx: None,
            ssh_loading: false,
            last_fit_key: None,
            panel: Panel::None,
            control_modal: None,
            server_other_modal: None,
            overview_detail_ratio: 0.36,
            overview_detail_drag: None,
            overview_detail_at_limit: false,
            overview_split_width: 0.0,
            vertical_tab_drag: None,
            vertical_tab_at_limit: false,
            overview_drag: None,
            board_ui: crate::board::BoardPanelState::default(),
            control_tab_dir: 0,
            overview_select_hint: None,
            overview_flow: std::cell::RefCell::new(OverviewFlowRuntime::default()),
            opened_machines: HashSet::new(),
            focus_form: false,
            key_picker_id: 0,
            #[cfg(test)]
            ssh_config_dir_override: None,
            forwards: ForwardManager::new(Duration::from_secs(forward_idle * 60)),
            forward_urls: HashMap::new(),
            tab_drag: None,
            bells_seen: HashMap::new(),
            #[cfg(unix)]
            signals_seen: HashMap::new(),
            pending_resumes: HashMap::new(),
            #[cfg(unix)]
            auto_rebuilt_remote: HashSet::new(),
            notify_core: crate::core::notify::NotifyCore::new(crate::core::notify::NotifyPolicy {
                hud_enabled: notify_hud_enabled,
                sound_enabled: notify_sound_enabled,
                only_when_unfocused: true,
                focused_bell_sound: notify_focused_sound,
                settle_delay_secs: notify_delay_secs,
                scope: notify_scope,
            }),
            notify_center: crate::notify::center::NotificationCenter::default(),
            notify_hud: crate::notify::hud::NotificationHud::default(),
            notify_preview_step: 0,
            chime_player: crate::notify::sound::ChimePlayer::new(false),
            last_aux_chime_at: None,
            notify_push: Default::default(),
            last_notify_focus: None,
            last_notify_board_focus: None,
            attention_stack: Default::default(),
            return_hovered: false,
            last_clock: 0.0,
            scratch: TextEdit::new(""),
            updater: crate::update::Manager::new(false),
            #[cfg(any(target_os = "macos", test))]
            permissions: crate::permissions::PermissionsRuntime::new(
                crate::permissions::current_platform(),
                env!("CARGO_PKG_VERSION"),
                permissions_checked_version,
                Default::default(),
            ),
            net_ui: Default::default(),
            last_tools_tick: -1.0,
        }
    }

    pub(crate) fn terminal_colors(&self) -> crate::queries::Colors {
        crate::render::Palette::from_appearance(self.appearance(), self.system_dark.get())
            .1
            .colors()
    }

    pub fn appearance(&self) -> &crate::appearance::Appearance {
        match &self.panel {
            Panel::Settings(form) => &form.appearance,
            _ => &self.config.appearance,
        }
    }

    pub fn reduce_motion(&self) -> bool {
        match &self.panel {
            Panel::Settings(form) => form.reduce_motion,
            _ => self.config.reduce_motion,
        }
    }

    /// Terminal font size in points.
    pub fn font_size(&self) -> f32 {
        self.config.font_size
    }

    /// Height of one terminal row in points.
    pub fn line_height(&self) -> f32 {
        Self::line_height_for_ratio(self.config.font_size, self.config.line_height)
    }

    pub fn line_height_for_ratio(size: f32, ratio: f32) -> f32 {
        size * ratio
    }

    pub(crate) fn reapply_terminal_metrics(&mut self) {
        for slot in 0..self.grid.len() {
            self.update_grid(slot);
        }
        self.fit_visible();
    }

    /// Changes the font size by `delta` points (0 resets it) and keeps it in the config.
    pub fn zoom(&mut self, delta: f32) {
        let size = if delta == 0.0 {
            crate::config::DEFAULT_FONT_SIZE
        } else {
            (self.config.font_size + delta).clamp(8.0, 32.0)
        };
        let changed = size != self.config.font_size;
        if changed {
            self.config.font_size = size;
            self.reapply_terminal_metrics();
            self.save();
        }
        if changed || delta == 0.0 {
            let formatted = if (size - size.round()).abs() < 0.05 {
                format!("{}", size.round() as i32)
            } else {
                format!("{size:.1}")
            };
            if delta == 0.0 {
                self.inform(tr!("terminal.fontSizeReset", size = formatted));
            } else {
                self.inform(tr!("terminal.fontSize", size = formatted));
            }
        }
    }

    /// How terminals are hosted, for the tool sidebar.
    pub fn shared_port(&self, host: &str) -> Option<u16> {
        #[cfg(unix)]
        return self.hosts.shared_port(host);
        #[cfg(not(unix))]
        {
            let _ = host;
            None
        }
    }

    pub(crate) fn machine_presence(&self, host: &str) -> MachinePresence {
        let mut presence = MachinePresence::default();
        #[cfg(unix)]
        {
            presence.connected = self.hosts.connected(host);
            presence.connecting = !presence.connected && self.hosts.syncing(host);
        }
        for session in &self.sessions {
            if self
                .config
                .page(&session.page_id)
                .is_some_and(|page| page.machine_id == host)
            {
                presence.connected |= session.alive();
                presence.connecting |= matches!(session.status(), SessionStatus::Connecting(_));
            }
        }
        presence
    }

    pub fn machine_active(&self, host: &str) -> bool {
        let presence = self.machine_presence(host);
        presence.connected || presence.connecting
    }

    pub fn daemon_label(&self) -> String {
        #[cfg(unix)]
        if let Some(machine) = self.config.machine(&self.config.active_page().machine_id)
            && !machine.is_local()
        {
            if let Some(session) = self.focused_session().filter(|s| s.hosted_remote) {
                return match session.status() {
                    SessionStatus::Connecting(_) => tr!("session.connecting").into(),
                    SessionStatus::Lost(_) | SessionStatus::Missing | SessionStatus::Dormant => {
                        tr!("session.disconnected").into()
                    }
                    SessionStatus::Exited(_) => tr!("session.ended").into(),
                    SessionStatus::Running => self
                        .hosts
                        .label(&machine.id)
                        .unwrap_or_else(|| tr!("session.connected").into()),
                };
            }
            return tr!("terminal.ssh").into();
        }
        #[cfg(unix)]
        if let Some(link) = &self.daemon {
            return link.describe();
        }
        tr!("session.direct").to_owned()
    }

    pub fn uses_daemon(&self) -> bool {
        #[cfg(unix)]
        {
            self.daemon.is_some()
        }
        #[cfg(not(unix))]
        {
            false
        }
    }

    pub fn tab_bar_layout(&self) -> crate::config::TabBarLayout {
        if let Panel::Settings(form) = &self.panel {
            form.tab_bar_layout
        } else {
            self.config.tab_bar_layout
        }
    }

    /// Safe `(min_width, max_width)` bounds for the left vertical tab card.
    pub fn vertical_tab_bounds(window_width: f32, chrome_leading: f32) -> (f32, f32) {
        use crate::config::{MAX_VERTICAL_TAB_WIDTH, MIN_VERTICAL_TAB_WIDTH};
        let narrow_cap = (window_width - 280.0).max(168.0);
        let min_w = MIN_VERTICAL_TAB_WIDTH
            .min(narrow_cap)
            .max(chrome_leading + 88.0);
        let max_by_window = (window_width - 360.0).min(window_width * 0.42).max(min_w);
        let max_w = MAX_VERTICAL_TAB_WIDTH.min(max_by_window).max(min_w);
        (min_w, max_w)
    }

    /// Structured daemon protocol and upgrade state for the local machine or a connected remote host.
    pub fn daemon_summary(&self, machine_id: &str) -> Option<DaemonSummary> {
        #[cfg(unix)]
        {
            let machine = self.config.machine(machine_id)?;
            let expected_protocol = retty_daemon::PROTOCOL_VERSION;
            if machine.is_local() {
                let info = self.daemon.as_ref()?.info.as_ref()?;
                let up_to_date = info.protocol == expected_protocol;
                return Some(DaemonSummary {
                    protocol: info.protocol,
                    pid: info.pid,
                    sessions: info.sessions,
                    platform: format!("{} · {}", std::env::consts::OS, std::env::consts::ARCH),
                    up_to_date,
                    upgrading: false,
                    has_payload: true,
                });
            }
            let (protocol, pid, sessions, os, arch) = self.hosts.daemon_summary_raw(machine_id)?;
            let up_to_date = protocol == expected_protocol;
            let has_payload = crate::deploy::has_payload_for(os, arch);
            #[cfg(test)]
            let has_payload = self.net_ui.preview_daemon_payload.unwrap_or(has_payload);
            let upgrading = self.hosts.is_upgrading(machine_id);
            Some(DaemonSummary {
                protocol,
                pid,
                sessions,
                platform: format!("{os} · {arch}"),
                up_to_date,
                upgrading,
                has_payload,
            })
        }
        #[cfg(not(unix))]
        {
            let _ = machine_id;
            None
        }
    }

    /// Triggers a non-destructive daemon upgrade (`retire()` + restart) for the local machine
    /// or a connected remote host, keeping existing PTYs alive.
    #[cfg(unix)]
    pub fn upgrade_daemon(&mut self, machine_id: &str) {
        self.deploy_daemon_action(machine_id, false);
    }

    /// Reinstalls the daemon (re-uploading even when the remote file matches) and refreshes
    /// the public daemon without terminating active PTYs.
    #[cfg(unix)]
    pub fn reinstall_daemon(&mut self, machine_id: &str) {
        self.deploy_daemon_action(machine_id, true);
    }

    #[cfg(unix)]
    fn deploy_daemon_action(&mut self, machine_id: &str, force_upload: bool) {
        let Some(machine) = self.config.machine(machine_id) else {
            return;
        };
        if machine.is_local() {
            match DaemonLink::connect_or_start() {
                Ok(link) => {
                    let protocol = format!(
                        "p{}",
                        link.info
                            .as_ref()
                            .map(|i| i.protocol)
                            .unwrap_or(retty_daemon::PROTOCOL_VERSION)
                    );
                    let identity = crate::core::host_lifecycle::HostIdentity {
                        socket: link.socket.clone(),
                        daemon_pid: link.info.as_ref().map(|i| i.pid),
                        daemon_protocol: link.info.as_ref().map(|i| i.protocol),
                        daemon_build: link.info.as_ref().map(|i| i.build.clone()),
                    };
                    self.daemon = Some(link);
                    if let Some(local) = self.config.machines.iter().find(|m| m.is_local()) {
                        let host = local.id.clone();
                        let machine_name = local.name.clone();
                        self.apply_host_lifecycle(
                            crate::core::host_lifecycle::HostEvent::DaemonUpgraded {
                                host,
                                machine_name,
                                identity,
                            },
                        );
                    }
                    self.acknowledge(tr!("daemon.upgraded", protocol = protocol));
                }
                Err(error) => self.warn(error),
            }
            return;
        }
        if force_upload {
            self.reinstall_remote_daemon(machine_id);
        } else {
            self.upgrade_remote_daemon(machine_id);
        }
    }

    #[cfg(unix)]
    pub(crate) fn local_daemon_socket(&self) -> Option<PathBuf> {
        self.daemon.as_ref().map(|link| link.socket.clone())
    }

    #[cfg(unix)]
    pub(crate) fn local_daemon_identity(
        &self,
    ) -> Option<crate::core::host_lifecycle::HostIdentity> {
        let link = self.daemon.as_ref()?;
        Some(crate::core::host_lifecycle::HostIdentity {
            socket: link.socket.clone(),
            daemon_pid: link.info.as_ref().map(|i| i.pid),
            daemon_protocol: link.info.as_ref().map(|i| i.protocol),
            daemon_build: link.info.as_ref().map(|i| i.build.clone()),
        })
    }

    pub(crate) fn host_phase(&self, host: &str) -> crate::core::host_lifecycle::HostPhase {
        use crate::core::host_lifecycle::HostPhase;
        if self.machine_active(host) {
            return HostPhase::Attached;
        }
        #[cfg(unix)]
        if self.host_lifecycle.phase(host) == HostPhase::Detached {
            return HostPhase::Detached;
        }
        let has_dormant = self.sessions.iter().any(|s| {
            matches!(s.status(), crate::terminal::SessionStatus::Dormant)
                && self
                    .config
                    .page(&s.page_id)
                    .is_some_and(|p| p.machine_id == host)
        });
        if has_dormant {
            HostPhase::Detached
        } else {
            HostPhase::Idle
        }
    }

    #[cfg(unix)]
    pub(crate) fn apply_host_lifecycle(&mut self, event: crate::core::host_lifecycle::HostEvent) {
        for effect in self.host_lifecycle.step(event) {
            match effect {
                crate::core::host_lifecycle::HostEffect::Watch {
                    generation,
                    force_restart,
                    reseed_notify,
                } => {
                    if reseed_notify {
                        let host_session_ids: Vec<usize> = self
                            .sessions
                            .iter()
                            .filter(|s| {
                                self.config
                                    .page(&s.page_id)
                                    .is_some_and(|p| p.machine_id == generation.host)
                            })
                            .map(|s| s.id)
                            .collect();
                        self.reattaching_notify_seed.extend(host_session_ids);
                    }
                    self.inbox.watch(
                        &generation.host,
                        &generation.machine_name,
                        generation.identity.socket.clone(),
                        force_restart,
                    );
                    self.board_ui.watch_host_summaries(
                        &generation.host,
                        &generation.machine_name,
                        generation.identity.socket,
                        force_restart,
                        Arc::clone(&self.wake),
                    );
                }
                crate::core::host_lifecycle::HostEffect::Detach { host }
                | crate::core::host_lifecycle::HostEffect::Kill { host, .. } => {
                    self.inbox.disconnect(&host);
                    self.board_ui.disconnect_host_summaries(&host);
                }
            }
        }
    }

    #[cfg(unix)]
    pub(crate) fn is_uploading(&self, id: usize) -> bool {
        self.paste_core.is_uploading(id)
    }

    #[cfg(unix)]
    pub(crate) fn is_cancelling_upload(&self, id: usize) -> bool {
        self.paste_core.is_cancelling(id)
    }

    #[cfg(unix)]
    pub(crate) fn has_deferred_paste(&self, id: usize) -> bool {
        self.paste_core.has_deferred(id)
    }

    #[cfg(unix)]
    pub(crate) fn drop_hover_target(&self) -> Option<usize> {
        self.paste_core.drop_hover()
    }

    #[cfg(unix)]
    pub(crate) fn take_deferred_paste(&mut self, id: usize) {
        let can_paste = self.can_paste(id);
        let preedit_active = !self.preedit.is_empty();
        let effects = self
            .paste_core
            .step(crate::core::paste_guard::PasteEvent::TakeDeferred {
                terminal: id,
                can_paste,
                preedit_active,
            });
        self.apply_paste_effects(effects);
    }

    #[cfg(unix)]
    pub(crate) fn reset_terminal_paste(&mut self, id: usize) {
        let effects = self
            .paste_core
            .step(crate::core::paste_guard::PasteEvent::TerminalReset { terminal: id });
        self.apply_paste_effects(effects);
    }

    #[cfg(all(test, unix))]
    pub(crate) fn register_synthetic_upload(
        &mut self,
        terminal: usize,
        session_instance: u64,
        input_version: u64,
    ) -> u64 {
        let fx = self
            .paste_core
            .step(crate::core::paste_guard::PasteEvent::StartUpload {
                terminal,
                session_instance,
                input_version,
                can_paste: true,
            });
        let job_id = fx
            .into_iter()
            .find_map(|e| match e {
                crate::core::paste_guard::PasteEffect::SpawnUpload { guard } => Some(guard.job_id),
                _ => None,
            })
            .expect("expected SpawnUpload");
        self.upload_cancels
            .insert(terminal, crate::upload::Cancellation::default());
        job_id
    }

    #[cfg(unix)]
    pub(crate) fn apply_paste_effects(
        &mut self,
        effects: Vec<crate::core::paste_guard::PasteEffect>,
    ) -> bool {
        use crate::core::paste_guard::{PasteAck, PasteEffect};

        let mut changed = false;
        for effect in effects {
            changed = true;
            match effect {
                PasteEffect::SpawnUpload { .. } => {}
                PasteEffect::CancelToken { terminal } => {
                    if let Some(cancel) = self.upload_cancels.remove(&terminal) {
                        cancel.cancel();
                    }
                }
                PasteEffect::PasteText { terminal, text } => self.paste_for(terminal, &text),
                PasteEffect::Acknowledge(ack) => {
                    let msg = match ack {
                        PasteAck::Busy => tr!("paste.busy"),
                        PasteAck::Cancelling => tr!("upload.cancelling"),
                        PasteAck::Cancelled => tr!("upload.cancelled"),
                        PasteAck::Skipped => tr!("paste.skipped"),
                        PasteAck::Deferred => tr!("paste.deferred"),
                    };
                    self.inform(msg);
                }
                PasteEffect::WarnCacheFailed(error) => {
                    self.warn(tr!("paste.cacheFailed", error = error));
                }
            }
        }
        changed
    }

    // ---- lookups -------------------------------------------------------------------------

    pub fn active_page_id(&self) -> String {
        self.config.active_page().id.clone()
    }

    #[cfg(test)]
    pub fn page_view(&self, page_id: &str) -> PageView {
        self.pages.get(page_id).cloned().unwrap_or_default()
    }

    #[cfg(test)]
    pub fn active_view(&self) -> PageView {
        self.page_view(&self.config.active_page().id)
    }

    pub fn session(&self, id: usize) -> Option<&TerminalSession> {
        self.sessions.iter().find(|session| session.id == id)
    }

    pub(crate) fn session_mut(&mut self, id: usize) -> Option<&mut TerminalSession> {
        self.sessions.iter_mut().find(|session| session.id == id)
    }

    pub fn current_view(&self) -> Option<&PageView> {
        if self.machine_home.is_some() {
            return None;
        }
        self.pages.get(&self.config.active_page_id)
    }

    pub fn current_machine_id(&self) -> &str {
        self.machine_home
            .as_deref()
            .unwrap_or_else(|| &self.config.active_page().machine_id)
    }

    pub fn focused_id(&self) -> Option<usize> {
        self.current_view()?.active
    }

    pub fn focused_session(&self) -> Option<&TerminalSession> {
        self.focused_id().and_then(|id| self.session(id))
    }

    #[cfg(test)]
    pub fn terminal_count(&self, page_id: &str) -> usize {
        self.pages.get(page_id).map_or(0, |view| view.tabs.len())
    }

    /// Only window resizes show dimensions, never initial layout or a drawer/tab change.
    pub fn window_layout(&mut self, width: f32, height: f32) {
        if self
            .window_height
            .is_some_and(|h| h != height || self.window_width != width)
        {
            self.resize_hint = self
                .focused_id()
                .filter(|_| self.terminal_active())
                .map(|id| (id, None));
        }
        self.window_width = width;
        self.window_height = Some(height);
    }

    /// A pane was laid out at `rect`; size its terminal to fit.
    pub fn pane_layout(&mut self, slot: usize, rect: [f32; 4]) {
        if slot >= self.grid.len() {
            self.grid.resize(slot + 1, (INITIAL_ROWS, INITIAL_COLS));
            self.pane_rects.resize(slot + 1, None);
        }
        self.pane_rects[slot] = Some(rect);
        self.update_grid(slot);
        if let Some(&id) = self.visible_ids().get(slot) {
            let (rows, cols) = self.grid[slot];
            if let Some(session) = self.session_mut(id) {
                session.resize(rows, cols);
            }
        }
    }

    /// The font's measured cell advance changed: every grid needs recomputing.
    pub fn set_cell_width(&mut self, width: f32) {
        if width > 2.0 && (width - self.cell_width).abs() > 0.01 {
            self.cell_width = width;
            for cache in self.grid_caches.borrow_mut().values_mut() {
                cache.set_cell_width(width);
            }
            self.reapply_terminal_metrics();
        }
    }

    pub fn pane_size(&self, slot: usize) -> (f32, f32) {
        self.pane_rects
            .get(slot)
            .copied()
            .flatten()
            .map_or((self.main_width, self.main_height), |r| (r[2], r[3]))
    }

    fn update_grid(&mut self, slot: usize) {
        let Some(rect) = self.pane_rects[slot] else {
            return;
        };
        let cols = (rect[2] / self.cell_width).floor().max(10.0) as u16;
        let rows = (rect[3] / self.line_height()).floor().max(2.0) as u16;
        self.grid[slot] = (rows, cols);
    }

    // ---- frame loop ----------------------------------------------------------------------

    pub fn acknowledge(&mut self, message: impl Into<String>) {
        self.last_copy_toast_at = Some(self.last_clock);
        self.show_status(ToastCue::Confirmed, message);
    }

    pub(crate) fn inform(&mut self, message: impl Into<String>) {
        self.show_status(ToastCue::Message, message);
    }

    pub(crate) fn show_status(&mut self, cue: ToastCue, message: impl Into<String>) {
        let message = message.into();
        crate::debug_log::log(retty_net::diag::LogLevel::Info, "app.notice", &message);
        self.notice_seq = self.notice_seq.wrapping_add(1).max(1);
        self.notice = Some(Toast {
            message,
            warning: false,
            cue,
            until: None,
        });
    }

    pub(crate) fn trigger_switch_flash(&mut self, id: usize) {
        self.switch_flash_seq = self.switch_flash_seq.wrapping_add(1).max(1);
        self.switch_flash = Some((id, self.switch_flash_seq, None));
    }

    /// Handles window activation/deactivation from the host OS.
    pub(crate) fn on_window_focus_changed(&mut self, focused: bool, clock: f64) {
        let regained = focused && !self.window_focused;
        self.window_focused = focused;
        if !focused {
            self.selection_scroll = None;
            self.pointer_cell = None;
            self.pane_modifiers(rune::Mods::NONE);
        }
        if regained {
            self.last_focus_regained_at = Some(clock);
            self.cursor_blink.note_activity();
            #[cfg(unix)]
            self.network_changed();
            #[cfg(any(target_os = "macos", test))]
            self.permissions_window_focused();
        }
    }

    /// Captures OS clipboard writes occurring while Retty is focused (such as `⌘C` inside
    /// text inputs or local CLI/TUI tools calling `pbcopy`), while ignoring background copies
    /// from other apps and preserving specific toasts emitted by Retty's own `tx.copy`.
    pub(crate) fn handle_clipboard_change(&mut self, clock: f64) {
        if !self.window_focused {
            return;
        }
        if self
            .last_focus_regained_at
            .is_some_and(|at| (clock - at) < 0.45)
        {
            return;
        }
        if self
            .notice
            .as_ref()
            .is_some_and(|n| !n.warning && n.until.is_none())
            || self
                .last_copy_toast_at
                .is_some_and(|at| (clock - at) >= 0.0 && (clock - at) < 0.65)
        {
            return;
        }
        self.last_copy_toast_at = Some(clock);
        self.show_status(ToastCue::Confirmed, tr!("terminal.copied"));
    }

    pub fn warn(&mut self, message: impl Into<String>) {
        self.warn_for(None, "app.warn", message);
    }

    pub(crate) fn warn_for(
        &mut self,
        host: Option<&str>,
        source: &'static str,
        message: impl Into<String>,
    ) {
        let raw = message.into();
        let trimmed = raw.trim();
        if trimmed.is_empty() {
            return;
        }
        let message = trimmed.to_owned();
        crate::debug_log::log(
            retty_net::diag::LogLevel::Warn,
            source,
            match host {
                Some(h) => format!("[host={h}] {message}"),
                None => message.clone(),
            },
        );
        crate::debug_log::push_active_error(
            &mut self.error_seq,
            &mut self.active_errors,
            host.map(str::to_owned),
            source,
            &message,
        );
        self.notice_seq = self.notice_seq.wrapping_add(1).max(1);
        self.notice = Some(Toast {
            message,
            warning: true,
            cue: ToastCue::Message,
            until: None,
        });
    }

    pub fn dismiss_active_error(&mut self, id: u64) {
        if let Some(pos) = self.active_errors.iter().position(|e| e.id == id) {
            let removed = self.active_errors.remove(pos);
            if self
                .notice
                .as_ref()
                .is_some_and(|t| t.warning && t.message == removed.message)
            {
                self.notice = None;
            }
            #[cfg(unix)]
            if let Some(host) = removed.host.as_deref() {
                if removed.source == "share" {
                    self.hosts.clear_share_error(host);
                } else if !self
                    .active_errors
                    .iter()
                    .any(|e| e.host.as_deref() == Some(host) && e.source != "share")
                {
                    self.hosts.clear_host_error(host);
                }
            }
        }
    }

    pub fn dismiss_all_errors(&mut self) {
        #[cfg(unix)]
        for err in &self.active_errors {
            if let Some(host) = err.host.as_deref() {
                if err.source == "share" {
                    self.hosts.clear_share_error(host);
                } else {
                    self.hosts.clear_host_error(host);
                }
            }
        }
        self.active_errors.clear();
        if self.notice.as_ref().is_some_and(|t| t.warning) {
            self.notice = None;
        }
    }

    #[cfg(unix)]
    pub(crate) fn clear_host_errors(&mut self, host: &str, source: Option<&str>) {
        let mut removed_msgs = Vec::new();
        self.active_errors.retain(|err| {
            let host_match = err.host.as_deref() == Some(host);
            let source_match = source.is_none_or(|s| err.source == s);
            let remove = host_match && source_match;
            if remove {
                removed_msgs.push(err.message.clone());
            }
            !remove
        });
        if self
            .notice
            .as_ref()
            .is_some_and(|t| t.warning && removed_msgs.iter().any(|m| m == &t.message))
        {
            self.notice = None;
        }
    }

    pub fn copy_diagnostic_report(&mut self, tx: &mut rune::Tx) {
        let report = crate::debug_log::format_diagnostic_report(self);
        tx.copy(report);
        self.acknowledge(tr!("logs.copiedReport"));
    }

    pub fn copy_debug_logs(&mut self, errors_only: bool, tx: &mut rune::Tx) {
        let lines: Vec<String> = crate::debug_log::snapshot()
            .into_iter()
            .filter(|e| {
                !errors_only
                    || matches!(
                        e.level,
                        retty_net::diag::LogLevel::Error | retty_net::diag::LogLevel::Warn
                    )
            })
            .map(|e| e.format_line())
            .collect();
        if lines.is_empty() {
            return;
        }
        tx.copy(lines.join("\n"));
        self.acknowledge(tr!("logs.copied"));
    }

    pub fn open_logs_dir(&mut self, tx: &mut rune::Tx) {
        let dir = crate::debug_log::active_logs_dir();
        if let Err(err) = retty_net::diag::ensure_private_log_dir(&dir) {
            self.warn_for(
                None,
                "logs",
                tr!("file.openError", error = format_args!("{err:?}")),
            );
            return;
        }
        if let Err(err) = tx.open_path(dir) {
            self.warn_for(
                None,
                "logs",
                tr!("file.openError", error = format_args!("{err:?}")),
            );
        }
    }

    pub fn clear_debug_logs(&mut self) {
        crate::debug_log::clear_ring();
        self.notice_seq = self.notice_seq.wrapping_add(1).max(1);
        self.notice = Some(Toast {
            message: tr!("logs.cleared").into(),
            warning: false,
            cue: ToastCue::Confirmed,
            until: None,
        });
    }

    /// Whether the focused pane, rather than a form, board tab, or unfocused window, owns the caret.
    pub(crate) fn terminal_active(&self) -> bool {
        self.window_focused
            && self.machine_home.is_none()
            && !self.viewing_board()
            && self.pane_unobscured()
    }

    pub(crate) fn has_modal_overlay(&self) -> bool {
        self.confirm_delete.is_some()
            || self.closing.is_some()
            || self.pending_paste.is_some()
            || self.control_modal.is_some()
            || !matches!(self.panel, Panel::None)
            || self.search.is_some()
            || self.renaming.is_some()
            || self.tab_renaming.is_some()
    }

    pub fn in_control_mode(&self) -> bool {
        matches!(self.panel, Panel::Overview { .. } | Panel::Settings(_))
    }

    pub(crate) fn has_blocking_overlay(&self) -> bool {
        self.has_modal_overlay()
    }

    pub(crate) fn pane_unobscured(&self) -> bool {
        !self.has_blocking_overlay()
    }

    pub(crate) fn clear_transient_overlays(&mut self) {
        self.closing = None;
        #[cfg(unix)]
        {
            self.inbox.actions = None;
            self.inbox.file_picker_id = self.inbox.file_picker_id.wrapping_add(1);
            self.inbox.drop_hover = false;
            self.inbox.drop_host = None;
            self.inbox.clear_confirmations();
            self.close_probes.clear();
        }
        self.net_ui.close_controls();
        self.pending_paste = None;
        self.confirm_delete = None;
    }

    pub(crate) fn purge_session_state(&mut self, id: usize, clear_notifications: bool) {
        self.net_ui.remove_terminal(id);
        if self.switch_flash.is_some_and(|(sid, _, _)| sid == id) {
            self.switch_flash = None;
        }
        if self.closing.as_ref().is_some_and(|r| r.id == id) {
            self.closing = None;
        }
        #[cfg(unix)]
        {
            self.close_probes.remove(&id);
        }
        if self.pending_paste.as_ref().is_some_and(|p| p.id == id) {
            self.pending_paste = None;
        }
        if self
            .tab_renaming
            .as_ref()
            .is_some_and(|(tid, _)| *tid == id)
        {
            self.tab_renaming = None;
            self.tab_renaming_handle = false;
        }
        if self.focused_id() == Some(id) || self.ime_owner == Some(id) {
            self.cancel_ime();
        }
        #[cfg(unix)]
        {
            self.hosts.cancel(id);
            self.cancel_recovery(id);
            self.reset_terminal_paste(id);
            self.upload_cancels.remove(&id);
            self.signals_seen.remove(&id);
            self.auto_rebuilt_remote.remove(&id);
        }
        self.selections.remove(&id);
        if self.selection_scroll.is_some_and(|s| s.id == id) {
            self.selection_scroll = None;
        }
        self.command_selection.remove(&id);
        self.command_flash = self.command_flash.filter(|flash| flash.id != id);
        self.bells_seen.remove(&id);
        self.bell_flash.remove(&id);
        self.cursor_tracks.borrow_mut().remove(&id);
        self.grid_caches.borrow_mut().remove(&id);
        self.pending_resumes.remove(&id);
        self.reattaching_notify_seed.remove(&id);
        if self.link_hover.as_ref().is_some_and(|h| h.id == id) {
            self.link_hover = None;
        }
        if self.link_miss.is_some_and(|(sid, ..)| sid == id) {
            self.link_miss = None;
        }
        if self.pointer_cell.is_some_and(|(sid, ..)| sid == id) {
            self.pointer_cell = None;
        }
        if self.mouse_hover.is_some_and(|(sid, ..)| sid == id) {
            self.mouse_hover = None;
        }
        if self
            .pressed_link
            .as_ref()
            .is_some_and(|(sid, _)| *sid == id)
        {
            self.pressed_link = None;
        }
        if self.mouse_report.is_some_and(|(sid, _)| sid == id) {
            self.mouse_report = None;
        }
        if clear_notifications {
            #[cfg(unix)]
            self.clear_session_notifications(id);
            #[cfg(not(unix))]
            self.notify_session_removed(id);
        } else {
            self.notify_session_removed(id);
        }
        self.notify_center.remove_session(id);
        self.notify_push.monitor.remove_session(id);
    }

    fn cursor_reduce_motion(&self) -> bool {
        self.reduce_motion() || self.system_reduced_motion.get()
    }

    pub(crate) fn resolve_cursor_style(
        &self,
        vt_style: retty_vt::CursorStyle,
    ) -> retty_vt::CursorStyle {
        crate::render::resolve_cursor_style(
            vt_style,
            self.config.cursor_shape,
            self.config.cursor_blink,
        )
    }

    pub(crate) fn cursor_visible(&self, style: retty_vt::CursorStyle) -> bool {
        let resolved = self.resolve_cursor_style(style);
        !crate::render::cursor_blinks(resolved)
            || self.cursor_reduce_motion()
            || self.cursor_blink.visible
    }

    pub fn poll(&mut self, clock: f64, tx: &mut Tx) -> bool {
        let mut changed = self.font_catalog.poll();
        if self.ime_reset_pending {
            if self.ime_reset_shown.get() {
                self.ime_reset_pending = false;
                self.ime_reset_shown.set(false);
                changed = true;
            } else {
                tx.wake_after_key(wake::IME_RESET, Duration::from_millis(16));
            }
        }
        changed |= self.poll_latency(clock, tx);
        #[cfg(unix)]
        {
            while let Ok(done) = self.file_send_rx.try_recv() {
                changed = true;
                if let Some(id) = done.pull_id {
                    self.inbox.finish_staging_pull(id);
                }
                match done.result {
                    Ok(()) => self.acknowledge(tr!(
                        "links.fileQueued",
                        name = done.name,
                        machine = done.machine
                    )),
                    Err(error) => {
                        self.warn(tr!("links.fileSendFailed", name = done.name, error = error))
                    }
                }
            }
            while let Ok(done) = self.paste_rx.try_recv() {
                let id = done.terminal;
                let current_session =
                    self.session(id)
                        .map(|s| crate::core::paste_guard::PasteSessionSnapshot {
                            terminal: id,
                            alive: s.alive(),
                            visible: self.visible_ids().contains(&id),
                            session_instance: s.instance(),
                            input_version: s.input_version(),
                        });
                let guard = crate::core::paste_guard::PasteGuard {
                    terminal: id,
                    session_instance: done.session,
                    input_version: done.input_version,
                    job_id: done.job,
                };
                let was_uploading = self.paste_core.is_uploading(id);
                let effects =
                    self.paste_core
                        .step(crate::core::paste_guard::PasteEvent::UploadCompleted {
                            guard,
                            result: done.result,
                            current_session,
                            can_paste: self.can_paste(id),
                            preedit_active: !self.preedit.is_empty(),
                        });
                if was_uploading && !self.paste_core.is_uploading(id) {
                    self.upload_cancels.remove(&id);
                    changed = true;
                }
                changed |= self.apply_paste_effects(effects);
            }
            if self.paste_core.needs_sync() {
                let visible = self.visible_ids();
                let sessions = self
                    .sessions
                    .iter()
                    .map(|s| crate::core::paste_guard::PasteSessionSnapshot {
                        terminal: s.id,
                        alive: s.alive(),
                        visible: visible.contains(&s.id),
                        session_instance: s.instance(),
                        input_version: s.input_version(),
                    })
                    .collect();
                let ui_blocks_hover = self.has_blocking_overlay();
                let prev_hover = self.paste_core.drop_hover();
                let effects =
                    self.paste_core
                        .step(crate::core::paste_guard::PasteEvent::SyncSessions {
                            sessions,
                            ui_blocks_hover,
                        });
                if self.paste_core.drop_hover() != prev_hover {
                    changed = true;
                }
                changed |= self.apply_paste_effects(effects);
            }
        }
        let scheme = self.appearance().theme.scheme();
        if self.applied_scheme != Some(scheme) {
            tx.set_color_scheme(scheme);
            self.applied_scheme = Some(scheme);
            changed = true;
        }
        let fonts = &self.appearance().fonts;
        if self.applied_fonts.as_ref() != Some(fonts) {
            fonts.apply(tx, self.applied_fonts.is_none());
            self.applied_fonts = Some(fonts.clone());
            changed = true;
        }
        if let Some(ControlModal::Import(form)) = &mut self.control_modal {
            changed |= form.poll(&self.config);
        }
        changed |= self.poll_server_tests();
        changed |= self.poll_settings_live();
        #[cfg(any(target_os = "macos", test))]
        {
            changed |= self.poll_permissions();
        }
        changed |= self.poll_board(clock, tx);
        if let Some(error) = self.persistence.as_ref().and_then(Storage::error) {
            self.warn(error);
            changed = true;
        }
        let (update_changed, effect) = self
            .updater
            .poll(self.config.auto_check_updates, Arc::clone(&self.wake));
        changed |= update_changed;
        match effect {
            crate::update::PollEffect::None => {}
            crate::update::PollEffect::Notice(message) => self.inform(message),
            crate::update::PollEffect::Warn(message) => self.warn(message),
            crate::update::PollEffect::QuitForRestart => {
                self.save();
                if let Some(handle) = &self.tray.handle {
                    handle.quit();
                }
            }
        }
        #[cfg(unix)]
        {
            changed |= self.poll_hosts();
            changed |= self.poll_close();
            changed |= self.poll_history(tx);
            self.inbox
                .set_visible(self.inbox_open() || self.inbox.has_active_transfer());
            if self.inbox.auto_save_dir != self.config.download_dir {
                self.inbox.auto_save_dir = self.config.download_dir.clone();
            }
            let mut issue = None;
            changed |= self
                .inbox
                .poll_window(self.config.auto_receive, &mut issue, tx);
            let confirmation = self.inbox.confirmation.take();
            if let Some(kind) = self.inbox.take_chime()
                && !(self.window_focused && self.inbox_open())
            {
                self.play_attention_chime(kind, clock);
            }
            if let Some(issue) = issue {
                self.warn(issue);
            } else if let Some(message) = confirmation {
                self.acknowledge(message);
            }
        }
        let focused = self.focused_id();
        if self
            .search
            .as_ref()
            .is_some_and(|s| Some(s.terminal) != focused)
        {
            self.close_search();
            changed = true;
        }
        let mut more = false;
        let mut min_sync_delay: Option<Duration> = None;
        let mut active_tab_titles_changed = false;
        let mut focused_output_changed = false;
        let terminal_active = self.terminal_active();
        let cur_palette_key = (
            self.appearance().theme,
            self.appearance().accent,
            self.system_dark.get(),
        );
        if self.palette_key != Some(cur_palette_key) {
            self.palette_key = Some(cur_palette_key);
            self.palette_rev = self.palette_rev.wrapping_add(1).max(1);
            self.cached_palette = self.terminal_colors();
        }
        let session_count = self.sessions.len();
        if session_count != 0 {
            let sessions_palette_sig = {
                let mut sig = session_count as u64;
                for s in &self.sessions {
                    sig = sig.rotate_left(13) ^ (s.id as u64) ^ s.instance().rotate_left(7);
                }
                sig
            };
            if self.last_palette_sync != Some((self.palette_rev, sessions_palette_sig)) {
                let colors = self.cached_palette;
                for session in &mut self.sessions {
                    session.set_palette(colors);
                }
                self.last_palette_sync = Some((self.palette_rev, sessions_palette_sig));
            }
            self.drain_cursor %= session_count;
            let check_exit = self.last_exit_check < 0.0 || clock - self.last_exit_check >= 0.25;
            if check_exit {
                self.last_exit_check = clock;
            }
            let visible_ids: Vec<usize> = self.visible_ids().to_vec();
            let drain_deadline = std::time::Instant::now() + Duration::from_millis(4);
            let mut handle_syncs: Vec<(usize, String, String, bool)> = Vec::new();
            for round in 0..64 {
                let mut drain_budget = DrainBudget::default();
                let mut round_more = false;
                for offset in 0..session_count {
                    // Rotate the first consumer so a continuously busy terminal cannot
                    // permanently starve the sessions behind it of the shared budget.
                    let index = (self.drain_cursor + offset) % session_count;
                    let session = &mut self.sessions[index];
                    let is_visible = visible_ids.contains(&session.id);
                    let title_rev_before = session.tab_title_revision();
                    let bell_before = session.bell_count();
                    let status_before = (!is_visible).then(|| session.status().clone());
                    #[cfg(unix)]
                    let signal_before = (!is_visible).then(|| session.program_signal());
                    let (session_changed, session_more) =
                        session.drain_output_within(&mut drain_budget, check_exit && round == 0);
                    let title_changed = session.tab_title_revision() != title_rev_before;
                    if session_changed {
                        self.reattaching_notify_seed.remove(&session.id);
                        if Some(session.id) == focused {
                            focused_output_changed = true;
                        }
                    }
                    if title_changed && session.page_id == self.config.active_page_id {
                        active_tab_titles_changed = true;
                    }
                    if let Some(handle) = session.daemon_handle() {
                        let manual = session.daemon_handle_manual();
                        let needs_sync = self.pages.get(&session.page_id).is_some_and(|view| {
                            match view.tab_meta.get(&session.id) {
                                None => true,
                                Some(meta) if meta.handle.is_none() || !meta.handle_manual => {
                                    meta.handle.as_deref() != Some(handle)
                                        || (manual && !meta.handle_manual)
                                }
                                Some(_) => false,
                            }
                        });
                        if needs_sync {
                            handle_syncs.push((
                                session.id,
                                session.page_id.clone(),
                                handle.to_owned(),
                                manual,
                            ));
                        }
                    }
                    session.report_focus(terminal_active && Some(session.id) == focused);
                    if let Some(delay) = session.sync_delay() {
                        min_sync_delay = Some(min_sync_delay.map_or(delay, |cur| cur.min(delay)));
                    }
                    if session_changed
                        && self.link_hover.as_ref().is_some_and(|h| h.id == session.id)
                    {
                        self.link_hover = None;
                    }
                    if session_changed
                        && self.link_miss.is_some_and(|(id, _, _, _)| id == session.id)
                    {
                        self.link_miss = None;
                    }
                    if session_changed
                        && let Some(scroll) = self.selection_scroll
                        && scroll.id == session.id
                    {
                        tx.recheck_held_drag(pane_name(scroll.slot));
                    }
                    // Gate UI rebuilds for hidden (non-visible) tabs: background output only
                    // invalidates the UI when visible chrome (title/cwd, status, bell, or
                    // program signal) actually changed.
                    if is_visible {
                        changed |= session_changed;
                    } else if session_changed {
                        let status_changed = status_before
                            .as_ref()
                            .is_some_and(|prev| prev != session.status());
                        #[cfg(unix)]
                        let signal_changed =
                            signal_before.is_some_and(|prev| prev != session.program_signal());
                        #[cfg(not(unix))]
                        let signal_changed = false;
                        let chrome_changed = title_changed
                            || session.bell_count() != bell_before
                            || status_changed
                            || signal_changed;
                        changed |= chrome_changed;
                    }
                    round_more |= session_more;
                    // Programs may set the clipboard (OSC 52), as in other terminals.
                    if let Some(text) = session.take_clipboard()
                        && !text.is_empty()
                    {
                        if self.config.allow_clipboard {
                            tx.copy(text);
                            self.acknowledge(tr!("terminal.copied"));
                        } else {
                            self.inform(tr!("terminal.clipboardBlocked"));
                        }
                        changed = true;
                    }
                }
                self.drain_cursor = (self.drain_cursor + 1) % session_count;
                more = round_more;
                if !round_more || std::time::Instant::now() >= drain_deadline {
                    break;
                }
            }
            let mut handles_saved = false;
            for (sid, page_id, handle, manual) in handle_syncs {
                if let Some(view) = self.pages.get_mut(&page_id) {
                    let meta = view.tab_meta.entry(sid).or_default();
                    if meta.handle.is_none() || !meta.handle_manual {
                        let mut meta_changed = false;
                        if meta.handle.as_deref() != Some(handle.as_str()) {
                            meta.handle = Some(handle);
                            meta_changed = true;
                        }
                        if manual && !meta.handle_manual {
                            meta.handle_manual = true;
                            meta_changed = true;
                        }
                        if meta_changed {
                            if page_id == self.config.active_page_id {
                                active_tab_titles_changed = true;
                            }
                            changed = true;
                            handles_saved = true;
                        }
                    }
                }
            }
            if handles_saved {
                self.save();
            }
            {
                let mut caches = self.grid_caches.borrow_mut();
                for &vid in &visible_ids {
                    caches
                        .entry(vid)
                        .or_default()
                        .set_cell_width(self.cell_width);
                }
                if caches.len() > session_count {
                    let ids: HashSet<usize> = self.sessions.iter().map(|s| s.id).collect();
                    caches.retain(|id, _| ids.contains(id));
                }
            }
        }
        wake::set_delay(tx, wake::SYNC_OUTPUT, min_sync_delay);
        let link_wake = self.link_hover.as_mut().and_then(|hit| {
            let until = hit.flash_until?;
            if clock < until {
                return Some(until);
            }
            hit.flash_until = None;
            changed = true;
            None
        });
        wake::set_deadline(tx, wake::LINK_FLASH, link_wake);
        let cmd_wake = self
            .command_flash
            .is_some()
            .then(|| self.expire_command_flash(clock));
        changed |= cmd_wake == Some(None);
        wake::set_deadline(tx, wake::COMMAND_FLASH, cmd_wake.flatten());
        let focused_track = self
            .focused_session()
            .map(|session| (session.id, session.input_version()));
        if self.cursor_blink.tracked_session != focused_track
            || focused_output_changed
            || self.focus_requested
        {
            self.cursor_blink.tracked_session = focused_track;
            self.cursor_blink.note_activity();
        }
        let blink_active = terminal_active
            && self.preedit.is_empty()
            && !self.cursor_reduce_motion()
            && self.focused_session().is_some_and(|session| {
                session.alive()
                    && session.scroll_offset() == 0
                    && !session.screen().hide_cursor()
                    && !session.steady_inline_cursor()
                    && crate::render::cursor_blinks(
                        self.resolve_cursor_style(session.screen().cursor_style()),
                    )
            });
        let (blink_changed, blink_delay) = self.cursor_blink.advance(clock, blink_active);
        changed |= blink_changed;
        wake::set_delay(tx, wake::CURSOR_BLINK, blink_delay);
        // An SSH exit can be the last event before the window sleeps.
        #[cfg(unix)]
        {
            changed |= self.poll_direct_shares();
            changed |= self.poll_recovery(clock, tx);
        }
        if self
            .confirm_delete
            .as_ref()
            .is_some_and(|target| !target.valid(self))
        {
            self.confirm_delete = None;
            changed = true;
        }
        if self
            .closing
            .as_ref()
            .is_some_and(|request| !request.valid(self))
        {
            self.closing = None;
            self.focus_requested = true;
            changed = true;
        }
        if self.pending_paste.as_ref().is_some_and(|p| {
            Some(p.id) != focused
                || self
                    .session(p.id)
                    .is_none_or(|s| !s.alive() || s.input_version() != p.input_version)
        }) {
            self.finish_paste(false);
            changed = true;
        }
        if let Some(rx) = self.ssh_picker_rx.take() {
            match rx.try_recv() {
                Ok(candidates) => {
                    self.ssh_candidates = candidates;
                    self.ssh_loading = false;
                    changed = true;
                }
                Err(std::sync::mpsc::TryRecvError::Empty) => self.ssh_picker_rx = Some(rx),
                Err(std::sync::mpsc::TryRecvError::Disconnected) => {
                    self.ssh_loading = false;
                    changed = true;
                }
            }
        }
        if self
            .search
            .as_ref()
            .is_some_and(|s| s.edit.text != s.last_live_query)
        {
            if let Some(search) = self.search.as_mut() {
                search.last_live_query = search.edit.text.clone();
            }
            self.search_changed();
            changed = true;
        }
        wake::set_delay(
            tx,
            wake::DRAIN_MORE,
            more.then_some(Duration::from_millis(1)),
        );
        if self.window_focused
            && let Some(id) = self.visible_terminal_id()
            && let Some(bells) = self.session(id).map(TerminalSession::bell_count)
        {
            self.bells_seen.insert(id, bells);
            #[cfg(unix)]
            if let Some((seq, _)) = self.session(id).and_then(TerminalSession::program_signal) {
                self.signals_seen.insert(id, seq);
            }
        }
        changed |= self.poll_tools_and_network(clock, tx);
        {
            let overview_open = self.overview_graph_open();
            let has_working = overview_open
                && self.sessions.iter().any(|s| {
                    !matches!(
                        s.status(),
                        SessionStatus::Lost(_)
                            | SessionStatus::Exited(_)
                            | SessionStatus::Missing
                            | SessionStatus::Dormant
                    ) && self.session_activity(s.id)
                        == crate::core::notify::SessionActivity::Working
                        && self.terminal_alert(s).is_none()
                });
            let motion_allowed = !self.reduce_motion() && !self.system_reduced_motion.get();
            let flow_visible = overview_open
                && has_working
                && self.window_focused
                && self.control_modal.is_none()
                && !self.confirming_removal()
                && motion_allowed;
            let flow_wake = {
                let mut flow = self.overview_flow.borrow_mut();
                if flow_visible && flow.active {
                    let live = flow.live.clone();
                    flow.player
                        .as_mut()
                        .and_then(|p| p.step_and_sync(clock, false, true, &live).next_wake_at)
                } else {
                    if !overview_open || !has_working || !motion_allowed {
                        flow.active = false;
                        flow.player = None;
                        flow.signature = 0;
                    }
                    None
                }
            };
            wake::set_deadline(tx, wake::OVERVIEW_FLOW, flow_wake);
        }
        changed |= self.update_tray(clock, tx);
        self.last_clock = clock;
        changed |= self.poll_notifications(clock, tx);
        let mut bell_wake: Option<f64> = None;
        if !self.bell_flash.is_empty() {
            let before = self.bell_flash.len();
            self.bell_flash.retain(|_, &mut (_, until)| {
                if clock >= until {
                    false
                } else {
                    bell_wake = Some(bell_wake.map_or(until, |cur| cur.min(until)));
                    true
                }
            });
            changed |= self.bell_flash.len() != before;
        }
        wake::set_deadline(tx, wake::BELL_FLASH, bell_wake);
        let mut switch_wake = None;
        if let Some((id, seq, deadline)) = self.switch_flash {
            let duration = if self.reduce_motion() || self.system_reduced_motion.get() {
                0.20
            } else {
                0.30
            };
            let until = deadline.unwrap_or(clock + duration);
            if clock >= until
                || self.focused_id() != Some(id)
                || !self.pane_unobscured()
                || self.machine_home.is_some()
            {
                self.switch_flash = None;
                changed = true;
            } else {
                changed |= deadline.is_none();
                self.switch_flash = Some((id, seq, Some(until)));
                switch_wake = Some(until);
            }
        }
        wake::set_deadline(tx, wake::SWITCH_FLASH, switch_wake);
        let mut resize_wake = None;
        if let Some((id, deadline)) = self.resize_hint {
            let until = deadline.unwrap_or(clock + 0.7);
            if clock >= until || self.focused_id() != Some(id) || !self.terminal_active() {
                self.resize_hint = None;
                changed = true;
            } else {
                changed |= deadline.is_none();
                self.resize_hint = Some((id, Some(until)));
                resize_wake = Some(until);
            }
        }
        wake::set_deadline(tx, wake::RESIZE_HINT, resize_wake);
        let mut toast_wake = None;
        if let Some(toast) = &mut self.notice {
            let duration = if toast.warning { 4.5 } else { 2.4 };
            let until = *toast.until.get_or_insert(clock + duration);
            if clock >= until {
                self.notice = None;
                changed = true;
            } else {
                toast_wake = Some(until);
            }
        }
        wake::set_deadline(tx, wake::TOAST, toast_wake);
        // Tabs switched or panes swapped without a layout change still need the right size.
        let main_w = self.main_width.to_bits();
        let main_h = self.main_height.to_bits();
        let font_size = self.config.font_size.to_bits();
        let line_height = self.config.line_height.to_bits();
        let fit_unchanged = {
            let visible = self.visible_ids();
            self.last_fit_key.as_ref().is_some_and(
                |(page_id, prev_visible, prev_w, prev_h, prev_font, prev_line)| {
                    page_id == &self.config.active_page_id
                        && prev_visible.as_slice() == visible
                        && *prev_w == main_w
                        && *prev_h == main_h
                        && *prev_font == font_size
                        && *prev_line == line_height
                },
            )
        };
        if !fit_unchanged {
            // A tab or notification jump can remove the captured divider
            // before pointer-up. Divider paths are local to one split tree.
            let visible_changed = self
                .last_fit_key
                .as_ref()
                .is_some_and(|(_, previous, ..)| previous.as_slice() != self.visible_ids());
            if visible_changed {
                self.tree_divider_start = None;
                self.divider_start = None;
            }
            self.reapply_terminal_metrics();
            let visible_after = self.visible_ids().to_vec();
            if let Some((page_id, prev_visible, prev_w, prev_h, prev_font, prev_line)) =
                &mut self.last_fit_key
            {
                if page_id != &self.config.active_page_id {
                    page_id.clear();
                    page_id.push_str(&self.config.active_page_id);
                }
                *prev_visible = visible_after;
                *prev_w = main_w;
                *prev_h = main_h;
                *prev_font = font_size;
                *prev_line = line_height;
            } else {
                self.last_fit_key = Some((
                    self.config.active_page_id.clone(),
                    visible_after,
                    main_w,
                    main_h,
                    font_size,
                    line_height,
                ));
            }
        }
        if let Panel::Settings(form) = &mut self.panel
            && form.tab == crate::manage::SettingsTab::Servers
            && let Some(id) = form.servers.reveal.take()
        {
            tx.scroll_center_unless_visible_in_instant(
                "server-directory",
                format!("server-settings-{id}"),
            );
            changed = true;
        }
        if std::mem::take(&mut self.focus_form)
            && (self.control_modal.is_some() || !matches!(self.panel, Panel::None))
        {
            let index = match &self.control_modal {
                Some(ControlModal::Machine(form)) if form.id.is_none() => 1,
                _ => 0,
            };
            let select_form_field = |state: &mut Self, idx: usize| {
                let field = state.form_field(idx);
                field.anchor = 0;
                field.focus = field.text.len();
            };
            match &self.control_modal {
                Some(ControlModal::ConnectPicker { selected, .. }) => {
                    let sel = *selected;
                    select_form_field(self, index);
                    tx.focus("quick-query", false);
                    tx.scroll_into_view(format!("switch-item-{sel}"));
                }
                Some(ControlModal::Machine(_)) => {
                    select_form_field(self, index);
                    tx.focus(format!("form-field-{index}"), false);
                }
                Some(ControlModal::Import(_)) => {}
                None => match &self.panel {
                    Panel::Overview {
                        tab,
                        selected,
                        inspector,
                        ..
                    } => {
                        if *tab == OverviewTab::Graph {
                            let sel = *selected;
                            if matches!(inspector, Some(OverviewInspector::Page(_))) {
                                select_form_field(self, index);
                                tx.focus("form-field-0", false);
                            } else if self.renaming.is_none()
                                && self.tab_renaming.is_none()
                                && !self.confirming_removal()
                            {
                                tx.focus("quick-switcher", false);
                                if let Some(sel) = sel {
                                    tx.scroll_into_view(format!("switch-item-{sel}"));
                                } else if let Some(OverviewFocusHint::Session(id)) =
                                    self.overview_select_hint
                                {
                                    tx.scroll_into_view(format!("overview-terminal-{id}"));
                                }
                            }
                        }
                    }
                    _ => {
                        select_form_field(self, index);
                        tx.focus(format!("form-field-{index}"), false);
                    }
                },
            }
            changed = true;
        }
        if self.focus_requested {
            self.focus_requested = false;
            if self.renaming.is_none()
                && self.tab_renaming.is_none()
                && matches!(self.panel, Panel::None)
                && self.search.is_none()
                && !self.confirming_removal()
            {
                tx.focus(pane_name(self.focused_slot()), false);
                if let Some(id) = self.focused_id() {
                    tx.scroll_into_view(format!("terminal-tab-{id}"));
                }
                changed = true;
            }
        } else if active_tab_titles_changed
            && !self.has_modal_overlay()
            && let Some(id) = self.focused_id()
        {
            // Keep the active tab revealed if an earlier tab widens on a late OSC title/cwd update.
            tx.scroll_into_view(format!("terminal-tab-{id}"));
        }
        changed
    }

    pub fn status_label(session: &TerminalSession) -> Option<String> {
        match session.status() {
            SessionStatus::Running => None,
            SessionStatus::Connecting(message) => Some(message.clone()),
            SessionStatus::Dormant => Some(tr!("session.retained").into()),
            SessionStatus::Exited(Some(255)) if session.is_remote() => {
                Some(tr!("session.sshFailed").into())
            }
            SessionStatus::Exited(Some(code)) => Some(tr!("session.exitCode", code = code)),
            SessionStatus::Exited(None) => Some(tr!("session.exited").into()),
            SessionStatus::Missing => Some(tr!("host.missing").into()),
            SessionStatus::Lost(reason) => Some(reason.clone()),
        }
    }

    #[cfg(test)]
    pub(crate) fn stuck_drag_state(&self) -> Option<&'static str> {
        if self.divider_start.is_some() || self.tree_divider_start.is_some() {
            Some("divider_start")
        } else if self.pane_drag.is_some() {
            Some("pane_drag")
        } else if self.selection_scroll.is_some() {
            Some("selection_scroll")
        } else if self.pressed_link.is_some() {
            Some("pressed_link")
        } else if self.mouse_report.is_some() {
            Some("mouse_report")
        } else if self.tab_drag.is_some() {
            Some("tab_drag")
        } else {
            None
        }
    }
}

#[cfg(test)]
mod cursor_tests {
    use super::*;

    #[test]
    fn cursor_blink_is_quiet_when_inactive_and_between_deadlines() {
        let mut blink = CursorBlink::default();
        assert_eq!(blink.advance(1.0, false), (false, None));

        let (changed, wake) = blink.advance(1.0, true);
        assert!(changed && blink.visible);
        assert_eq!(wake, Some(Duration::from_millis(500)));
        for _ in 0..10 {
            let (changed, wake) = blink.advance(1.1, true);
            assert!(!changed);
            assert_eq!(wake, Some(Duration::from_millis(400)));
        }

        assert_eq!(
            blink.advance(1.5, true),
            (true, Some(Duration::from_millis(500)))
        );
        assert!(!blink.visible);
        assert_eq!(
            blink.advance(2.0, true),
            (true, Some(Duration::from_millis(500)))
        );
        assert!(blink.visible);

        assert_eq!(blink.advance(2.1, false), (false, None));
        assert!(blink.visible);
        assert_eq!(blink.advance(100.0, false), (false, None));
    }

    #[test]
    fn reduced_motion_keeps_a_blinking_cursor_steady() {
        let mut state = AppState::with_config(AppConfig::default());
        state.cursor_blink.visible = false;
        assert!(!state.cursor_visible(retty_vt::CursorStyle::BlinkBlock));
        assert!(state.cursor_visible(retty_vt::CursorStyle::SteadyBlock));
        state.system_reduced_motion.set(true);
        assert!(state.cursor_visible(retty_vt::CursorStyle::BlinkBlock));
    }

    #[test]
    fn cursor_blink_catches_up_without_moving_its_deadline() {
        let mut blink = CursorBlink::default();
        blink.advance(1.0, true);
        let (changed, wake) = blink.advance(2.2, true);
        assert!(
            !changed,
            "two elapsed half-periods leave the cursor visible"
        );
        assert!(blink.visible);
        assert_eq!(wake, Some(Duration::from_millis(300)));
    }

    #[test]
    fn cursor_blink_pauses_after_idle_timeout_and_resumes_on_activity() {
        let mut blink = CursorBlink::default();
        let (changed, wake) = blink.advance(1.0, true);
        assert!(changed && blink.visible);
        assert_eq!(wake, Some(Duration::from_millis(500)));

        // Still blinking just before the 10s idle pause boundary (at t = 10.5 -> hidden).
        let (changed, wake) = blink.advance(10.5, true);
        assert!(changed && !blink.visible);
        assert_eq!(wake, Some(Duration::from_millis(500)));

        // At t = 11.0 (10s after start), blink pauses with cursor steadily visible and 0 wakeups.
        let (changed, wake) = blink.advance(11.0, true);
        assert!(changed && blink.visible && blink.paused);
        assert_eq!(wake, None);

        // Repeated idle ticks stay completely silent (0 wakeups, 0 dirty frames).
        for t in [11.5, 15.0, 60.0] {
            assert_eq!(blink.advance(t, true), (false, None));
            assert!(blink.visible && blink.paused);
        }

        // Input/focus/output activity immediately resumes blinking.
        blink.note_activity();
        let (changed, wake) = blink.advance(60.2, true);
        assert!(!changed && blink.visible && !blink.paused);
        assert_eq!(wake, Some(Duration::from_millis(500)));

        let (changed, wake) = blink.advance(60.7, true);
        assert!(changed && !blink.visible);
        assert_eq!(wake, Some(Duration::from_millis(500)));
    }

    #[test]
    fn steady_state_poll_dirty_gates_palette_fit_notify_and_overview_flow() {
        let mut state = AppState::with_config(AppConfig::default());
        state.add_terminal();
        let mut tx = Tx::default();

        // Warm up initial poll so scheme, fonts, palette, fit_key, and focus are established.
        let _ = state.poll(0.0, &mut tx);
        let initial_palette_rev = state.palette_rev;
        let initial_palette_sync = state.last_palette_sync;
        let initial_notify_focus = state.last_notify_focus;
        assert!(initial_palette_rev >= 1);
        assert!(initial_palette_sync.is_some());
        assert!(state.last_fit_key.is_some());
        assert_eq!(initial_notify_focus, Some((true, state.focused_id())));

        // Let cursor blink pause after 10s of inactivity.
        let _ = state.poll(10.5, &mut tx);
        assert!(state.cursor_blink.paused);

        // Steady-state idle poll reports no changes and preserves dirty-gated state.
        let mut idle_tx = Tx::default();
        assert!(!state.poll(11.0, &mut idle_tx));
        assert_eq!(state.palette_rev, initial_palette_rev);
        assert_eq!(state.last_palette_sync, initial_palette_sync);
        assert_eq!(state.last_notify_focus, initial_notify_focus);

        // Changing accent advances palette_rev and re-syncs sessions once.
        state.config.appearance.accent = crate::appearance::Accent::Teal;
        let _ = state.poll(11.1, &mut tx);
        assert_eq!(state.palette_rev, initial_palette_rev + 1);
        assert_ne!(state.last_palette_sync, initial_palette_sync);

        // Overview flow stays inactive when no session is Working.
        state.switch_control_tab(OverviewTab::Graph);
        state.overview_flow.borrow_mut().active = true;
        let _ = state.poll(11.2, &mut tx);
        assert!(
            !state.overview_flow.borrow().active,
            "OVERVIEW_FLOW must stop when no session is Working"
        );

        // Sending input to the focused terminal resumes cursor blinking on the next poll.
        state.dismiss_panel();
        let _ = state.poll(11.3, &mut tx);
        let _ = state.poll(22.0, &mut tx);
        assert!(state.cursor_blink.paused);
        state.focused_session().unwrap().send(b"a".to_vec());
        let _ = state.poll(22.1, &mut tx);
        assert!(
            !state.cursor_blink.paused,
            "cursor blink must resume immediately on terminal input"
        );
    }

    #[cfg(unix)]
    #[test]
    fn hidden_tab_output_does_not_invalidate_ui_unless_chrome_changes() {
        let mut state = AppState::with_config(AppConfig::default());
        state.add_terminal();
        state.add_terminal();
        let hidden_id = state.sessions[0].id;
        let hidden_page = state.sessions[0].page_id.clone();
        let visible_id = state.sessions[1].id;
        assert_eq!(state.visible_ids(), &[visible_id]);

        // Replace hidden session with a clean Direct PTY running `/bin/sh` so host shell
        // PS1/PROMPT_COMMAND OSC title hooks cannot inject unintended title changes.
        let direct = TerminalSession::spawn_with_scrollback(
            hidden_id,
            hidden_page,
            std::path::PathBuf::from("/tmp"),
            crate::terminal::TerminalTarget::Local {
                shell: "/bin/sh".into(),
            },
            &[],
            &[],
            Arc::clone(&state.wake),
            200,
        )
        .expect("spawn direct pty");
        state.sessions[0] = direct;

        let mut tx = Tx::default();
        // Warm up initial poll and let cursor blink settle into idle pause.
        let _ = state.poll(0.0, &mut tx);
        let _ = state.poll(10.5, &mut tx);
        // Drain any initial shell prompts on both sessions until steady idle.
        for step in 0..20 {
            std::thread::sleep(std::time::Duration::from_millis(20));
            let _ = state.poll(11.0 + step as f64 * 0.02, &mut tx);
        }
        // Let blink pause again after any initial shell prompt on visible_id.
        let _ = state.poll(25.0, &mut tx);
        assert!(!state.poll(25.5, &mut tx), "steady state must be quiet");

        // 1. Plain stdout on the hidden tab must NOT trigger a UI rebuild (`poll() == false`).
        state
            .session(hidden_id)
            .unwrap()
            .send(b"printf 'plain hidden output\\r\\n'\r".to_vec());
        let mut saw_rebuild_on_plain_hidden = false;
        for step in 0..15 {
            std::thread::sleep(std::time::Duration::from_millis(15));
            let changed = state.poll(26.0 + step as f64 * 0.02, &mut tx);
            if changed {
                saw_rebuild_on_plain_hidden = true;
            }
        }
        assert!(
            !saw_rebuild_on_plain_hidden,
            "plain output on a hidden tab must not trigger UI rebuilds on untouched visible panes"
        );
        // Verify the hidden tab actually received and parsed the output in the background.
        state.session_mut(hidden_id).unwrap().set_visible(true);
        assert!(
            state
                .session(hidden_id)
                .unwrap()
                .contents()
                .contains("plain hidden output")
        );
        state.session_mut(hidden_id).unwrap().set_visible(false);

        // 2. OSC 0 title change on the hidden tab MUST trigger a UI rebuild (tab chrome changed).
        state
            .session(hidden_id)
            .unwrap()
            .send(b"printf '\\033]0;HiddenTabRenamed\\007'\r".to_vec());
        let mut saw_title_rebuild = false;
        for step in 0..30 {
            std::thread::sleep(std::time::Duration::from_millis(15));
            if state.poll(27.0 + step as f64 * 0.02, &mut tx)
                && state.session(hidden_id).unwrap().program_title() == Some("HiddenTabRenamed")
            {
                saw_title_rebuild = true;
                break;
            }
        }
        assert!(
            saw_title_rebuild,
            "OSC title change on a hidden tab must still invalidate UI chrome"
        );

        // 3. BEL on the hidden tab MUST trigger a UI rebuild (unread alert badge).
        let _ = state.poll(40.0, &mut tx);
        let _ = state.poll(40.5, &mut tx);
        state
            .session(hidden_id)
            .unwrap()
            .send(b"printf '\\007'\r".to_vec());
        let mut saw_bell_rebuild = false;
        for step in 0..30 {
            std::thread::sleep(std::time::Duration::from_millis(15));
            if state.poll(41.0 + step as f64 * 0.02, &mut tx)
                && state.session(hidden_id).unwrap().bell_count() > 0
            {
                saw_bell_rebuild = true;
                break;
            }
        }
        assert!(
            saw_bell_rebuild,
            "BEL on a hidden tab must still invalidate UI chrome/badges"
        );
    }
}
