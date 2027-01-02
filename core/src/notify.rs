//! Pure, zero-I/O edge-triggered notification state machine (`NotifyCore`).
//!
//! Converges terminal-level activity sources (`OSC 7501`, `OSC 9;4`, `OSC 9/777/99`, `BEL`)
//! and workspace blackboard signals (`@human` mentions & unpicked escalations) into
//! deduplicated, focus-aware floating HUD cards and calm audio chimes.
//!
//! Hard architectural constraints (`docs/architecture.md`):
//! - Zero I/O, zero threads, zero wall-clock calls (`now` is always injected).
//! - Never accepts untrusted terminal or board message body text into UI chrome; carries
//!   only trusted Retty metadata (`machine_name`, `tab_title`, `workspace_label`, counts)
//!   and typed alert kinds.
//! - Maximum blast radius is `L1LocalUi` (never touches disk persistence or PTY bytes).

use std::collections::HashMap;
use std::time::Duration;

pub const MAX_VISIBLE_ALERTS: usize = 3;
pub const BELL_COOLDOWN_SECS: f64 = 2.0;
pub const CHIME_MIN_GAP_SECS: f64 = 0.8;
pub const DEFAULT_SETTLE_DELAY_SECS: u64 = 5;
pub const URGENT_SETTLE_DELAY_SECS: f64 = 1.0;
pub const BOARD_MENTION_TTL_SECS: f64 = 15.0;

const BLOCKED_TTL_SECS: f64 = 15.0;
const ERROR_TTL_SECS: f64 = 10.0;
const DONE_TTL_SECS: f64 = 6.0;
const BELL_TTL_SECS: f64 = 6.0;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum SessionActivity {
    #[default]
    Idle,
    Working,
    Blocked,
    Done,
    Error,
}

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub enum AlertTarget {
    Session(usize),
    Board { page_id: String },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum AlertKind {
    Bell,
    Done,
    Error,
    Blocked,
}

impl AlertKind {
    pub fn ttl_secs(self) -> f64 {
        match self {
            Self::Blocked => BLOCKED_TTL_SECS,
            Self::Error => ERROR_TTL_SECS,
            Self::Done => DONE_TTL_SECS,
            Self::Bell => BELL_TTL_SECS,
        }
    }
}

/// Why a workspace blackboard alert fired.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum BoardAlertReason {
    /// Targeted agent recipients have not picked up a post (`unpicked_count` increased).
    Unpicked,
    /// A new `@human` mention arrived (`latest_human_seq` increased with unread messages).
    Mention,
}

/// Unified alert priority & kind across terminal sessions and workspace boards.
///
/// Kept additive alongside `AlertKind` so existing exhaustive matches on `AlertKind`
/// in Desktop adapters remain 100% backwards-compatible until wired to board alerts.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum NotifyAlertKind {
    Bell,
    Done,
    Error,
    Blocked,
    BoardMention,
}

impl From<AlertKind> for NotifyAlertKind {
    fn from(kind: AlertKind) -> Self {
        match kind {
            AlertKind::Bell => Self::Bell,
            AlertKind::Done => Self::Done,
            AlertKind::Error => Self::Error,
            AlertKind::Blocked => Self::Blocked,
        }
    }
}

impl NotifyAlertKind {
    pub fn ttl_secs(self) -> f64 {
        match self {
            Self::BoardMention => BOARD_MENTION_TTL_SECS,
            Self::Blocked => BLOCKED_TTL_SECS,
            Self::Error => ERROR_TTL_SECS,
            Self::Done => DONE_TTL_SECS,
            Self::Bell => BELL_TTL_SECS,
        }
    }

    pub fn is_urgent(self) -> bool {
        matches!(self, Self::Blocked | Self::BoardMention)
    }

    pub fn as_session_kind(self) -> Option<AlertKind> {
        match self {
            Self::Bell => Some(AlertKind::Bell),
            Self::Done => Some(AlertKind::Done),
            Self::Error => Some(AlertKind::Error),
            Self::Blocked => Some(AlertKind::Blocked),
            Self::BoardMention => None,
        }
    }

    /// Maps unified kinds to an existing synthesized chime tone (board mentions share
    /// the warm ascending "waiting for you" cue).
    pub fn chime_kind(self) -> AlertKind {
        self.as_session_kind().unwrap_or(AlertKind::Blocked)
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum NotifyScope {
    #[default]
    All,
    ImportantOnly,
}

impl NotifyScope {
    pub fn is_default(&self) -> bool {
        *self == Self::All
    }

    pub fn allows(self, kind: AlertKind) -> bool {
        match self {
            Self::All => true,
            Self::ImportantOnly => matches!(kind, AlertKind::Blocked | AlertKind::Error),
        }
    }

    pub fn allows_alert(self, kind: NotifyAlertKind) -> bool {
        match self {
            Self::All => true,
            Self::ImportantOnly => matches!(
                kind,
                NotifyAlertKind::Blocked | NotifyAlertKind::Error | NotifyAlertKind::BoardMention
            ),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct NotifyPolicy {
    pub hud_enabled: bool,
    pub sound_enabled: bool,
    pub only_when_unfocused: bool,
    pub focused_bell_sound: bool,
    pub settle_delay_secs: u64,
    pub scope: NotifyScope,
}

impl Default for NotifyPolicy {
    fn default() -> Self {
        Self {
            hud_enabled: true,
            sound_enabled: true,
            only_when_unfocused: true,
            focused_bell_sound: false,
            settle_delay_secs: DEFAULT_SETTLE_DELAY_SECS,
            scope: NotifyScope::All,
        }
    }
}

impl NotifyPolicy {
    pub fn settle_delay_for(self, kind: AlertKind) -> f64 {
        if self.settle_delay_secs == 0 {
            return 0.0;
        }
        match kind {
            AlertKind::Blocked | AlertKind::Error => {
                (self.settle_delay_secs as f64).min(URGENT_SETTLE_DELAY_SECS)
            }
            AlertKind::Done | AlertKind::Bell => self.settle_delay_secs as f64,
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct AlertItem {
    pub id: u64,
    pub session_id: usize,
    pub page_id: String,
    pub machine_name: String,
    pub tab_title: String,
    pub kind: AlertKind,
    pub created_at: f64,
    pub expires_at: f64,
}

impl AlertItem {
    pub fn target(&self) -> AlertTarget {
        AlertTarget::Session(self.session_id)
    }
}

/// Active workspace blackboard alert stored in `NotifyCore`.
///
/// Carries only trusted workspace metadata and typed counters — never untrusted post text.
#[derive(Clone, Debug, PartialEq)]
pub struct BoardAlertItem {
    pub id: u64,
    pub page_id: String,
    pub workspace_label: String,
    pub machine_name: String,
    pub reason: BoardAlertReason,
    pub human_unread: usize,
    pub unpicked_count: usize,
    pub created_at: f64,
    pub expires_at: f64,
}

impl BoardAlertItem {
    pub fn target(&self) -> AlertTarget {
        AlertTarget::Board {
            page_id: self.page_id.clone(),
        }
    }

    pub fn kind(&self) -> NotifyAlertKind {
        NotifyAlertKind::BoardMention
    }
}

/// Derived unified HUD alert view across terminal sessions and workspace blackboards.
#[derive(Clone, Debug, PartialEq)]
pub struct NotifyAlert {
    pub id: u64,
    pub target: AlertTarget,
    pub page_id: String,
    pub machine_name: String,
    pub title: String,
    pub kind: NotifyAlertKind,
    pub board_reason: Option<BoardAlertReason>,
    pub human_unread: usize,
    pub unpicked_count: usize,
    pub created_at: f64,
    pub expires_at: f64,
}

impl NotifyAlert {
    fn from_session(item: &AlertItem) -> Self {
        Self {
            id: item.id,
            target: item.target(),
            page_id: item.page_id.clone(),
            machine_name: item.machine_name.clone(),
            title: item.tab_title.clone(),
            kind: NotifyAlertKind::from(item.kind),
            board_reason: None,
            human_unread: 0,
            unpicked_count: 0,
            created_at: item.created_at,
            expires_at: item.expires_at,
        }
    }

    fn from_board(item: &BoardAlertItem) -> Self {
        Self {
            id: item.id,
            target: item.target(),
            page_id: item.page_id.clone(),
            machine_name: item.machine_name.clone(),
            title: item.workspace_label.clone(),
            kind: item.kind(),
            board_reason: Some(item.reason),
            human_unread: item.human_unread,
            unpicked_count: item.unpicked_count,
            created_at: item.created_at,
            expires_at: item.expires_at,
        }
    }

    pub fn to_session_alert(&self) -> Option<AlertItem> {
        let AlertTarget::Session(session_id) = self.target else {
            return None;
        };
        let kind = self.kind.as_session_kind()?;
        Some(AlertItem {
            id: self.id,
            session_id,
            page_id: self.page_id.clone(),
            machine_name: self.machine_name.clone(),
            tab_title: self.title.clone(),
            kind,
            created_at: self.created_at,
            expires_at: self.expires_at,
        })
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SessionSignalSnapshot {
    pub session_id: usize,
    pub page_id: String,
    pub machine_name: String,
    pub tab_title: String,
    pub activity: SessionActivity,
    pub bell_count: u64,
}

/// Trusted workspace blackboard summary snapshot (never carries untrusted message body text).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BoardSignalSnapshot {
    pub page_id: String,
    pub workspace_label: String,
    pub machine_name: String,
    pub human_unread: usize,
    pub latest_human_seq: u64,
    pub unpicked_count: usize,
    pub epoch: u64,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum NotifyEvent {
    PolicyUpdated(NotifyPolicy),
    FocusChanged {
        window_focused: bool,
        focused_session: Option<usize>,
    },
    SessionObserved(SessionSignalSnapshot),
    SessionRemoved(usize),
    /// Seeds baseline board summary on connect/reattach without emitting HUD/chime spam.
    BoardSeeded(BoardSignalSnapshot),
    /// Live board summary observation (edge-triggered on `latest_human_seq` or `unpicked_count` increase).
    BoardObserved(BoardSignalSnapshot),
    /// Tracks which workspace's blackboard inspector is currently open in the Desktop UI.
    BoardFocusChanged {
        viewing_board_page: Option<String>,
    },
    /// Cleans up tracked state and active board alerts for a removed workspace/page.
    BoardRemoved(String),
    Dismiss(u64),
    Activate(u64),
    Tick,
}

#[derive(Clone, Debug, PartialEq)]
pub enum NotifyEffect {
    SyncHud(Vec<AlertItem>),
    PlayChime(AlertKind),
    FlashBell { session_id: usize, bell_count: u64 },
    FocusSession { session_id: usize, page_id: String },
    WakeAfter(Duration),
}

/// Unified effect enum returned by [`NotifyCore::step_unified`], extending `NotifyEffect`
/// with workspace blackboard focus & badge actions while preserving backwards compatibility.
#[derive(Clone, Debug, PartialEq)]
pub enum NotifyAction {
    SyncHud(Vec<NotifyAlert>),
    PlayChime(NotifyAlertKind),
    FlashBell {
        session_id: usize,
        bell_count: u64,
    },
    FocusSession {
        session_id: usize,
        page_id: String,
    },
    FocusBoard {
        page_id: String,
    },
    BoardBadgeChanged {
        page_id: String,
        human_unread: usize,
        unpicked_count: usize,
    },
    WakeAfter(Duration),
}

#[derive(Clone, Debug, PartialEq)]
struct SessionTrack {
    activity: SessionActivity,
    bell_count: u64,
    last_typed_alert_at: Option<f64>,
    notified_idle_cycle: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct BoardTrack {
    epoch: u64,
    latest_human_seq: u64,
    human_unread: usize,
    unpicked_count: usize,
}

#[derive(Clone, Debug, PartialEq)]
struct PendingAlert {
    session_id: usize,
    page_id: String,
    machine_name: String,
    tab_title: String,
    kind: AlertKind,
    fire_at: f64,
}

pub struct NotifyCore {
    policy: NotifyPolicy,
    window_focused: bool,
    focused_session: Option<usize>,
    viewing_board_page: Option<String>,
    sessions: HashMap<usize, SessionTrack>,
    boards: HashMap<String, BoardTrack>,
    pending: HashMap<usize, PendingAlert>,
    active: Vec<AlertItem>,
    active_boards: Vec<BoardAlertItem>,
    next_alert_id: u64,
    last_chime_at: Option<f64>,
}

impl Default for NotifyCore {
    fn default() -> Self {
        Self::new(NotifyPolicy::default())
    }
}

impl NotifyCore {
    pub fn new(policy: NotifyPolicy) -> Self {
        Self {
            policy,
            window_focused: true,
            focused_session: None,
            viewing_board_page: None,
            sessions: HashMap::new(),
            boards: HashMap::new(),
            pending: HashMap::new(),
            active: Vec::new(),
            active_boards: Vec::new(),
            next_alert_id: 1,
            last_chime_at: None,
        }
    }

    pub fn active_alerts(&self) -> &[AlertItem] {
        &self.active
    }

    pub fn active_board_alerts(&self) -> &[BoardAlertItem] {
        &self.active_boards
    }

    /// Computes the newest-first unified HUD alert list across sessions and boards on demand.
    pub fn active_unified_alerts(&self) -> Vec<NotifyAlert> {
        let mut out = Vec::with_capacity(self.active.len() + self.active_boards.len());
        out.extend(self.active.iter().map(NotifyAlert::from_session));
        out.extend(self.active_boards.iter().map(NotifyAlert::from_board));
        out.sort_unstable_by_key(|a| std::cmp::Reverse(a.id));
        out
    }

    pub fn has_active_alerts(&self) -> bool {
        !self.active.is_empty() || !self.active_boards.is_empty()
    }

    pub fn has_pending(&self) -> bool {
        !self.pending.is_empty()
    }

    pub fn board_unread(&self, page_id: &str) -> usize {
        self.boards.get(page_id).map_or(0, |b| b.human_unread)
    }

    pub fn board_unpicked(&self, page_id: &str) -> usize {
        self.boards.get(page_id).map_or(0, |b| b.unpicked_count)
    }

    pub fn total_board_unread(&self) -> usize {
        self.boards.values().map(|b| b.human_unread).sum()
    }

    pub fn total_board_unpicked(&self) -> usize {
        self.boards.values().map(|b| b.unpicked_count).sum()
    }

    pub fn viewing_board_page(&self) -> Option<&str> {
        self.viewing_board_page.as_deref()
    }

    pub fn needs_observe(
        &self,
        session_id: usize,
        activity: SessionActivity,
        bell_count: u64,
    ) -> bool {
        self.sessions
            .get(&session_id)
            .is_none_or(|t| t.activity != activity || t.bell_count != bell_count)
    }

    pub fn needs_board_observe(
        &self,
        page_id: &str,
        epoch: u64,
        latest_human_seq: u64,
        human_unread: usize,
        unpicked_count: usize,
    ) -> bool {
        self.boards.get(page_id).is_none_or(|b| {
            b.epoch != epoch
                || b.latest_human_seq != latest_human_seq
                || b.human_unread != human_unread
                || b.unpicked_count != unpicked_count
        })
    }

    #[cfg(test)]
    pub fn policy(&self) -> NotifyPolicy {
        self.policy
    }

    #[cfg(test)]
    pub fn pending_alert(&self, id: usize) -> Option<AlertKind> {
        self.pending.get(&id).map(|p| p.kind)
    }

    #[cfg(test)]
    pub fn tracked_session(&self, id: usize) -> Option<(SessionActivity, u64)> {
        self.sessions.get(&id).map(|t| (t.activity, t.bell_count))
    }

    /// Backwards-compatible session-oriented step API returning `NotifyEffect`.
    pub fn step(&mut self, event: NotifyEvent, now: f64) -> Vec<NotifyEffect> {
        self.step_inner(event, now)
            .into_iter()
            .filter_map(|(action, session_hud_touched)| match action {
                NotifyAction::SyncHud(alerts) => session_hud_touched.then(|| {
                    NotifyEffect::SyncHud(
                        alerts
                            .iter()
                            .filter_map(NotifyAlert::to_session_alert)
                            .collect(),
                    )
                }),
                NotifyAction::PlayChime(kind) => Some(NotifyEffect::PlayChime(kind.chime_kind())),
                NotifyAction::FlashBell {
                    session_id,
                    bell_count,
                } => Some(NotifyEffect::FlashBell {
                    session_id,
                    bell_count,
                }),
                NotifyAction::FocusSession {
                    session_id,
                    page_id,
                } => Some(NotifyEffect::FocusSession {
                    session_id,
                    page_id,
                }),
                NotifyAction::WakeAfter(duration) => Some(NotifyEffect::WakeAfter(duration)),
                NotifyAction::FocusBoard { .. } | NotifyAction::BoardBadgeChanged { .. } => None,
            })
            .collect()
    }

    /// Unified step API returning full session + workspace blackboard `NotifyAction`s.
    pub fn step_unified(&mut self, event: NotifyEvent, now: f64) -> Vec<NotifyAction> {
        self.step_inner(event, now)
            .into_iter()
            .map(|(action, _)| action)
            .collect()
    }

    fn step_inner(&mut self, event: NotifyEvent, now: f64) -> Vec<(NotifyAction, bool)> {
        let mut actions = Vec::new();
        match event {
            NotifyEvent::PolicyUpdated(policy) => {
                self.policy = policy;
                if !self.policy.hud_enabled
                    && (!self.active.is_empty() || !self.active_boards.is_empty())
                {
                    let session_cleared = !self.active.is_empty();
                    self.active.clear();
                    self.active_boards.clear();
                    actions.push((NotifyAction::SyncHud(Vec::new()), session_cleared));
                }
                let allow_any = self.policy.hud_enabled || self.policy.sound_enabled;
                self.pending
                    .retain(|_, p| allow_any && self.policy.scope.allows(p.kind));
                self.push_next_wake(now, &mut actions);
            }
            NotifyEvent::FocusChanged {
                window_focused,
                focused_session,
            } => {
                self.window_focused = window_focused;
                self.focused_session = focused_session;
                let mut session_changed = false;
                let mut board_changed = false;
                if window_focused {
                    if let Some(sid) = focused_session {
                        self.pending.remove(&sid);
                        if let Some(track) = self.sessions.get_mut(&sid) {
                            track.notified_idle_cycle = false;
                        }
                        let before = self.active.len();
                        self.active.retain(|item| item.session_id != sid);
                        session_changed = self.active.len() != before;
                    }
                    if let Some(page_id) = self.viewing_board_page.as_deref() {
                        let before = self.active_boards.len();
                        self.active_boards.retain(|item| item.page_id != page_id);
                        board_changed = self.active_boards.len() != before;
                    }
                }
                if session_changed || board_changed {
                    actions.push((
                        NotifyAction::SyncHud(self.active_unified_alerts()),
                        session_changed,
                    ));
                    self.push_next_wake(now, &mut actions);
                }
            }
            NotifyEvent::BoardFocusChanged { viewing_board_page } => {
                self.viewing_board_page = viewing_board_page;
                if self.window_focused
                    && let Some(page_id) = self.viewing_board_page.as_deref()
                {
                    let before = self.active_boards.len();
                    self.active_boards.retain(|item| item.page_id != page_id);
                    if self.active_boards.len() != before {
                        actions.push((NotifyAction::SyncHud(self.active_unified_alerts()), false));
                        self.push_next_wake(now, &mut actions);
                    }
                }
            }
            NotifyEvent::SessionRemoved(sid) => {
                self.sessions.remove(&sid);
                self.pending.remove(&sid);
                let before = self.active.len();
                self.active.retain(|item| item.session_id != sid);
                if self.active.len() != before {
                    actions.push((NotifyAction::SyncHud(self.active_unified_alerts()), true));
                    self.push_next_wake(now, &mut actions);
                }
            }
            NotifyEvent::BoardRemoved(page_id) => {
                let prev = self.boards.remove(&page_id);
                if self.viewing_board_page.as_deref() == Some(page_id.as_str()) {
                    self.viewing_board_page = None;
                }
                if prev.is_some_and(|b| b.human_unread > 0 || b.unpicked_count > 0) {
                    actions.push((
                        NotifyAction::BoardBadgeChanged {
                            page_id: page_id.clone(),
                            human_unread: 0,
                            unpicked_count: 0,
                        },
                        false,
                    ));
                }
                let before = self.active_boards.len();
                self.active_boards.retain(|item| item.page_id != page_id);
                if self.active_boards.len() != before {
                    actions.push((NotifyAction::SyncHud(self.active_unified_alerts()), false));
                    self.push_next_wake(now, &mut actions);
                }
            }
            NotifyEvent::Dismiss(id) => {
                let before_s = self.active.len();
                self.active.retain(|item| item.id != id);
                let session_changed = self.active.len() != before_s;
                let before_b = self.active_boards.len();
                self.active_boards.retain(|item| item.id != id);
                let board_changed = self.active_boards.len() != before_b;
                if session_changed || board_changed {
                    actions.push((
                        NotifyAction::SyncHud(self.active_unified_alerts()),
                        session_changed,
                    ));
                    self.push_next_wake(now, &mut actions);
                }
            }
            NotifyEvent::Activate(id) => {
                let session_target = self
                    .active
                    .iter()
                    .find(|item| item.id == id)
                    .map(|item| (item.session_id, item.page_id.clone()));
                if let Some((session_id, page_id)) = session_target {
                    self.pending.remove(&session_id);
                    if let Some(track) = self.sessions.get_mut(&session_id) {
                        track.notified_idle_cycle = false;
                    }
                    self.active.retain(|item| item.session_id != session_id);
                    actions.push((NotifyAction::SyncHud(self.active_unified_alerts()), true));
                    actions.push((
                        NotifyAction::FocusSession {
                            session_id,
                            page_id,
                        },
                        false,
                    ));
                    self.push_next_wake(now, &mut actions);
                } else if let Some(page_id) = self
                    .active_boards
                    .iter()
                    .find(|item| item.id == id)
                    .map(|item| item.page_id.clone())
                {
                    self.active_boards.retain(|item| item.page_id != page_id);
                    actions.push((NotifyAction::SyncHud(self.active_unified_alerts()), false));
                    actions.push((NotifyAction::FocusBoard { page_id }, false));
                    self.push_next_wake(now, &mut actions);
                }
            }
            NotifyEvent::Tick => {
                let before_s = self.active.len();
                self.active.retain(|item| now < item.expires_at);
                let mut session_hud_changed = self.active.len() != before_s;
                let before_b = self.active_boards.len();
                self.active_boards.retain(|item| now < item.expires_at);
                let mut hud_changed = session_hud_changed || self.active_boards.len() != before_b;

                let mut due: Vec<usize> = self
                    .pending
                    .iter()
                    .filter(|(_, p)| now >= p.fire_at)
                    .map(|(&sid, _)| sid)
                    .collect();
                due.sort_unstable();
                for sid in due {
                    let Some(pending) = self.pending.remove(&sid) else {
                        continue;
                    };
                    let suppressed = self.policy.only_when_unfocused && self.is_focused(sid);
                    if suppressed || !self.policy.scope.allows(pending.kind) {
                        continue;
                    }
                    let mut emitted = false;
                    self.emit_alert(
                        pending.session_id,
                        pending.page_id,
                        pending.machine_name,
                        pending.tab_title,
                        pending.kind,
                        now,
                        &mut emitted,
                        &mut actions,
                    );
                    if emitted {
                        actions.push((NotifyAction::SyncHud(self.active_unified_alerts()), true));
                        hud_changed = false;
                        session_hud_changed = false;
                    }
                }
                if hud_changed {
                    actions.push((
                        NotifyAction::SyncHud(self.active_unified_alerts()),
                        session_hud_changed,
                    ));
                }
                self.push_next_wake(now, &mut actions);
            }
            NotifyEvent::SessionObserved(snap) => {
                self.handle_observed(snap, now, &mut actions);
            }
            NotifyEvent::BoardSeeded(snap) => {
                self.handle_board_seeded(snap, now, &mut actions);
            }
            NotifyEvent::BoardObserved(snap) => {
                self.handle_board_observed(snap, now, &mut actions);
            }
        }
        actions
    }

    fn is_focused(&self, session_id: usize) -> bool {
        self.window_focused && self.focused_session == Some(session_id)
    }

    fn is_board_focused(&self, page_id: &str) -> bool {
        self.window_focused && self.viewing_board_page.as_deref() == Some(page_id)
    }

    /// Enforces `MAX_VISIBLE_ALERTS` globally across session and board alerts.
    ///
    /// Prefers evicting the oldest non-urgent card (`Bell` / `Done` / `Error`) before any
    /// urgent card (`Blocked` or `BoardMention`), falling back to the globally oldest urgent
    /// card when every visible card is urgent. Returns `true` if a session card was evicted.
    fn evict_overflow(&mut self) -> bool {
        let mut evicted_session = false;
        while self.active.len() + self.active_boards.len() > MAX_VISIBLE_ALERTS {
            if let Some(victim) = self
                .active
                .iter()
                .rposition(|a| a.kind != AlertKind::Blocked)
            {
                self.active.remove(victim);
                evicted_session = true;
                continue;
            }
            let oldest_session = self.active.last().map(|a| a.id);
            let oldest_board = self.active_boards.last().map(|b| b.id);
            match (oldest_session, oldest_board) {
                (Some(s_id), Some(b_id)) if s_id <= b_id => {
                    self.active.pop();
                    evicted_session = true;
                }
                (Some(_), None) => {
                    self.active.pop();
                    evicted_session = true;
                }
                (_, Some(_)) => {
                    self.active_boards.pop();
                }
                (None, None) => break,
            }
        }
        evicted_session
    }

    #[allow(clippy::too_many_arguments)]
    fn emit_alert(
        &mut self,
        session_id: usize,
        page_id: String,
        machine_name: String,
        tab_title: String,
        kind: AlertKind,
        now: f64,
        hud_changed: &mut bool,
        actions: &mut Vec<(NotifyAction, bool)>,
    ) {
        if let Some(track) = self.sessions.get_mut(&session_id) {
            if kind != AlertKind::Bell {
                track.last_typed_alert_at = Some(now);
            }
            if matches!(kind, AlertKind::Done | AlertKind::Bell) {
                track.notified_idle_cycle = true;
            }
        }
        if self.policy.hud_enabled {
            let id = self.next_alert_id;
            self.next_alert_id = self.next_alert_id.saturating_add(1);
            let item = AlertItem {
                id,
                session_id,
                page_id,
                machine_name,
                tab_title,
                kind,
                created_at: now,
                expires_at: now + kind.ttl_secs(),
            };
            self.active
                .retain(|existing| existing.session_id != item.session_id);
            self.active.insert(0, item);
            let _ = self.evict_overflow();
            *hud_changed = true;
        }
        if self.policy.sound_enabled {
            self.try_play_chime(NotifyAlertKind::from(kind), now, actions);
        }
    }

    fn try_play_chime(
        &mut self,
        kind: NotifyAlertKind,
        now: f64,
        actions: &mut Vec<(NotifyAction, bool)>,
    ) {
        if self
            .last_chime_at
            .is_none_or(|last| now - last >= CHIME_MIN_GAP_SECS)
        {
            self.last_chime_at = Some(now);
            actions.push((NotifyAction::PlayChime(kind), false));
        }
    }

    fn handle_board_seeded(
        &mut self,
        snap: BoardSignalSnapshot,
        now: f64,
        actions: &mut Vec<(NotifyAction, bool)>,
    ) {
        let prev = self.boards.get(&snap.page_id).cloned();
        if let Some(prev) = prev.as_ref()
            && snap.epoch < prev.epoch
        {
            return;
        }
        let badge_changed = match prev.as_ref() {
            Some(p) => {
                p.human_unread != snap.human_unread || p.unpicked_count != snap.unpicked_count
            }
            None => snap.human_unread > 0 || snap.unpicked_count > 0,
        };
        self.boards.insert(
            snap.page_id.clone(),
            BoardTrack {
                epoch: snap.epoch,
                latest_human_seq: snap.latest_human_seq,
                human_unread: snap.human_unread,
                unpicked_count: snap.unpicked_count,
            },
        );
        if badge_changed {
            actions.push((
                NotifyAction::BoardBadgeChanged {
                    page_id: snap.page_id.clone(),
                    human_unread: snap.human_unread,
                    unpicked_count: snap.unpicked_count,
                },
                false,
            ));
        }
        if snap.human_unread == 0 && snap.unpicked_count == 0 {
            let before = self.active_boards.len();
            self.active_boards
                .retain(|item| item.page_id != snap.page_id);
            if self.active_boards.len() != before {
                actions.push((NotifyAction::SyncHud(self.active_unified_alerts()), false));
                self.push_next_wake(now, actions);
            }
        }
    }

    fn handle_board_observed(
        &mut self,
        snap: BoardSignalSnapshot,
        now: f64,
        actions: &mut Vec<(NotifyAction, bool)>,
    ) {
        let prev = self.boards.get(&snap.page_id).cloned();
        if let Some(prev) = prev.as_ref()
            && snap.epoch < prev.epoch
        {
            return;
        }

        let epoch_reset = prev.as_ref().is_some_and(|p| snap.epoch > p.epoch);
        let (mention_edge, unpicked_edge, next_seq) = match prev.as_ref() {
            Some(p) if !epoch_reset => (
                snap.latest_human_seq > p.latest_human_seq && snap.human_unread > 0,
                snap.unpicked_count > p.unpicked_count,
                p.latest_human_seq.max(snap.latest_human_seq),
            ),
            _ => (
                snap.latest_human_seq > 0 && snap.human_unread > 0,
                snap.unpicked_count > 0,
                snap.latest_human_seq,
            ),
        };

        let badge_changed = match prev.as_ref() {
            Some(p) => {
                p.human_unread != snap.human_unread || p.unpicked_count != snap.unpicked_count
            }
            None => snap.human_unread > 0 || snap.unpicked_count > 0,
        };

        self.boards.insert(
            snap.page_id.clone(),
            BoardTrack {
                epoch: snap.epoch,
                latest_human_seq: next_seq,
                human_unread: snap.human_unread,
                unpicked_count: snap.unpicked_count,
            },
        );

        if badge_changed {
            actions.push((
                NotifyAction::BoardBadgeChanged {
                    page_id: snap.page_id.clone(),
                    human_unread: snap.human_unread,
                    unpicked_count: snap.unpicked_count,
                },
                false,
            ));
        }

        let mut hud_changed = false;
        let mut session_hud_changed = false;

        // Clear obsolete board alerts when counts reach zero or epoch resets without a new edge.
        if (snap.human_unread == 0 && snap.unpicked_count == 0)
            || (epoch_reset && !mention_edge && !unpicked_edge)
        {
            let before = self.active_boards.len();
            self.active_boards
                .retain(|item| item.page_id != snap.page_id);
            hud_changed |= self.active_boards.len() != before;
        } else if !mention_edge && !unpicked_edge {
            let before = self.active_boards.len();
            self.active_boards.retain(|item| {
                if item.page_id != snap.page_id {
                    return true;
                }
                match item.reason {
                    BoardAlertReason::Mention => snap.human_unread > 0,
                    BoardAlertReason::Unpicked => snap.unpicked_count > 0,
                }
            });
            hud_changed |= self.active_boards.len() != before;
            // Keep badge counts fresh on any surviving active card without extending TTL.
            for item in &mut self.active_boards {
                if item.page_id == snap.page_id
                    && (item.human_unread != snap.human_unread
                        || item.unpicked_count != snap.unpicked_count)
                {
                    item.human_unread = snap.human_unread;
                    item.unpicked_count = snap.unpicked_count;
                    hud_changed = true;
                }
            }
        }

        let reason = if mention_edge {
            Some(BoardAlertReason::Mention)
        } else if unpicked_edge {
            Some(BoardAlertReason::Unpicked)
        } else {
            None
        };

        let suppressed = self.policy.only_when_unfocused && self.is_board_focused(&snap.page_id);
        if !suppressed
            && let Some(reason) = reason
            && self
                .policy
                .scope
                .allows_alert(NotifyAlertKind::BoardMention)
            && (self.policy.hud_enabled || self.policy.sound_enabled)
        {
            if self.policy.hud_enabled {
                let id = self.next_alert_id;
                self.next_alert_id = self.next_alert_id.saturating_add(1);
                let item = BoardAlertItem {
                    id,
                    page_id: snap.page_id,
                    workspace_label: snap.workspace_label,
                    machine_name: snap.machine_name,
                    reason,
                    human_unread: snap.human_unread,
                    unpicked_count: snap.unpicked_count,
                    created_at: now,
                    expires_at: now + BOARD_MENTION_TTL_SECS,
                };
                self.active_boards
                    .retain(|existing| existing.page_id != item.page_id);
                self.active_boards.insert(0, item);
                session_hud_changed |= self.evict_overflow();
                hud_changed = true;
            }
            if self.policy.sound_enabled {
                self.try_play_chime(NotifyAlertKind::BoardMention, now, actions);
            }
        }

        if hud_changed {
            actions.push((
                NotifyAction::SyncHud(self.active_unified_alerts()),
                session_hud_changed,
            ));
            self.push_next_wake(now, actions);
        }
    }

    fn handle_observed(
        &mut self,
        snap: SessionSignalSnapshot,
        now: f64,
        actions: &mut Vec<(NotifyAction, bool)>,
    ) {
        let Some(track) = self.sessions.get_mut(&snap.session_id) else {
            // Seed baseline without alerting on startup, restore, or initial attach.
            self.sessions.insert(
                snap.session_id,
                SessionTrack {
                    activity: snap.activity,
                    bell_count: snap.bell_count,
                    last_typed_alert_at: None,
                    notified_idle_cycle: false,
                },
            );
            return;
        };

        let prev_activity = track.activity;
        let prev_bell = track.bell_count;

        let typed_alert = match (prev_activity, snap.activity) {
            (prev, SessionActivity::Blocked) if prev != SessionActivity::Blocked => {
                Some(AlertKind::Blocked)
            }
            (SessionActivity::Working, SessionActivity::Done) => Some(AlertKind::Done),
            (prev, SessionActivity::Error) if prev != SessionActivity::Error => {
                Some(AlertKind::Error)
            }
            _ => None,
        };

        if typed_alert.is_some() {
            track.last_typed_alert_at = Some(now);
        }

        let has_higher_active = self
            .active
            .iter()
            .any(|a| a.session_id == snap.session_id && a.kind > AlertKind::Bell);
        let has_higher_pending = self
            .pending
            .get(&snap.session_id)
            .is_some_and(|p| p.kind > AlertKind::Bell);

        let bell_alert = if typed_alert.is_none()
            && snap.bell_count > prev_bell
            && !track.notified_idle_cycle
            && !has_higher_active
            && !has_higher_pending
            && track
                .last_typed_alert_at
                .is_none_or(|t| now - t >= BELL_COOLDOWN_SECS)
        {
            Some(AlertKind::Bell)
        } else {
            None
        };

        track.activity = snap.activity;
        track.bell_count = snap.bell_count;
        if snap.activity == SessionActivity::Working {
            track.notified_idle_cycle = false;
        }

        let mut hud_changed = false;
        // Clear lingering waiting/error/done cards and pending alerts on Working resume.
        if snap.activity == SessionActivity::Working {
            self.pending.remove(&snap.session_id);
            if prev_activity != SessionActivity::Working {
                let before = self.active.len();
                self.active
                    .retain(|item| item.session_id != snap.session_id);
                hud_changed |= self.active.len() != before;
            }
        } else if snap.activity == SessionActivity::Idle && prev_activity != SessionActivity::Idle {
            if matches!(
                prev_activity,
                SessionActivity::Blocked | SessionActivity::Error
            ) {
                self.pending.remove(&snap.session_id);
            }
            let before = self.active.len();
            self.active
                .retain(|item| item.session_id != snap.session_id);
            hud_changed |= self.active.len() != before;
        }

        let alert_kind = typed_alert.or(bell_alert);
        let suppressed = self.policy.only_when_unfocused && self.is_focused(snap.session_id);
        let mut schedule_wake = hud_changed;

        if suppressed {
            if snap.bell_count > prev_bell && self.policy.scope.allows(AlertKind::Bell) {
                if self.policy.hud_enabled {
                    actions.push((
                        NotifyAction::FlashBell {
                            session_id: snap.session_id,
                            bell_count: snap.bell_count,
                        },
                        false,
                    ));
                }
                if self.policy.sound_enabled && self.policy.focused_bell_sound {
                    self.try_play_chime(NotifyAlertKind::Bell, now, actions);
                }
            }
        } else if let Some(kind) = alert_kind
            && self.policy.scope.allows(kind)
            && (self.policy.hud_enabled || self.policy.sound_enabled)
        {
            let delay = self.policy.settle_delay_for(kind);
            if delay <= 0.0 {
                self.pending.remove(&snap.session_id);
                self.emit_alert(
                    snap.session_id,
                    snap.page_id,
                    snap.machine_name,
                    snap.tab_title,
                    kind,
                    now,
                    &mut hud_changed,
                    actions,
                );
                schedule_wake |= hud_changed;
            } else {
                let keep_existing = self
                    .pending
                    .get(&snap.session_id)
                    .is_some_and(|existing| existing.kind > kind);
                if !keep_existing {
                    self.pending.insert(
                        snap.session_id,
                        PendingAlert {
                            session_id: snap.session_id,
                            page_id: snap.page_id,
                            machine_name: snap.machine_name,
                            tab_title: snap.tab_title,
                            kind,
                            fire_at: now + delay,
                        },
                    );
                }
                schedule_wake = true;
            }
        }

        if hud_changed {
            actions.push((NotifyAction::SyncHud(self.active_unified_alerts()), true));
        }
        if schedule_wake {
            self.push_next_wake(now, actions);
        }
    }

    fn push_next_wake(&self, now: f64, actions: &mut Vec<(NotifyAction, bool)>) {
        let active_min = self
            .active
            .iter()
            .map(|item| (item.expires_at - now).max(0.05));
        let board_min = self
            .active_boards
            .iter()
            .map(|item| (item.expires_at - now).max(0.05));
        let pending_min = self.pending.values().map(|p| (p.fire_at - now).max(0.05));
        if let Some(min_rem) = active_min
            .chain(board_min)
            .chain(pending_min)
            .reduce(f64::min)
        {
            actions.push((
                NotifyAction::WakeAfter(Duration::from_secs_f64(min_rem)),
                false,
            ));
        }
    }
}
