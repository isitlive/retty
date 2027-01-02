//! Desktop Shell adapter for the Workspace Blackboard standalone tab & host summary stream.
//!
//! All daemon I/O runs off the UI thread with monotonic generation guards so stale
//! responses from previously active workspaces are silently discarded.

#[cfg(unix)]
use std::collections::HashMap;
use std::collections::HashSet;
#[cfg(unix)]
use std::path::PathBuf;
#[cfg(unix)]
use std::sync::atomic::{AtomicBool, Ordering};
#[cfg(unix)]
use std::sync::{Arc, Mutex, mpsc};
#[cfg(unix)]
use std::time::{Duration, Instant};

#[cfg(unix)]
use retty_daemon::{
    BoardChange, BoardControlAction, BoardControlOp, BoardLifecycle, BoardMember, BoardPostRequest,
    BoardSnapshot, BoardStreamEvent, BoardSummaryEntry, BoardTaskOp, BoardWatchEvent, Client,
    render_board_markdown,
};
use rune::{TextEdit, Tx};

use crate::app::AppState;

#[cfg(unix)]
pub(crate) const BOARD_PAGE_SIZE: usize = 100;
#[cfg(unix)]
pub(crate) const DEFAULT_COMPOSER_HEIGHT: f32 = 120.0;

#[cfg(unix)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) enum BoardSection {
    #[default]
    Discussion,
    Inbox,
    Members,
    Task,
    Setup,
    Manage,
}

/// Only the active Board-enabled workspace owns the stream watch. The worker holds a
/// weak reference until it registers its socket, so leaving during connect cancels it too.
#[cfg(unix)]
#[derive(Default)]
struct BoardWatch(Mutex<Option<retty_daemon::ShutdownHandle>>);

#[cfg(unix)]
impl Drop for BoardWatch {
    fn drop(&mut self) {
        if let Some(handle) = self.0.get_mut().unwrap().take() {
            let _ = handle.shutdown();
        }
    }
}

/// Cancellation guard for a host-level `BoardWatchSummary` streaming connection.
#[cfg(unix)]
#[derive(Default)]
struct SummaryStop {
    cancelled: AtomicBool,
    stream: Mutex<Option<retty_daemon::ShutdownHandle>>,
}

#[cfg(unix)]
impl SummaryStop {
    fn active(&self) -> bool {
        !self.cancelled.load(Ordering::Acquire)
    }

    fn register(&self, handle: retty_daemon::ShutdownHandle) -> std::io::Result<()> {
        let mut slot = self.stream.lock().unwrap();
        if !self.active() {
            let _ = handle.shutdown();
            return Err(std::io::Error::new(
                std::io::ErrorKind::Interrupted,
                "cancelled",
            ));
        }
        *slot = Some(handle);
        Ok(())
    }

    fn cancel(&self) {
        self.cancelled.store(true, Ordering::Release);
        if let Some(handle) = self.stream.lock().unwrap().take() {
            let _ = handle.shutdown();
        }
    }
}

#[cfg(unix)]
struct SummarySource {
    socket: PathBuf,
    machine_name: String,
    stop: Arc<SummaryStop>,
}

#[cfg(unix)]
impl Drop for SummarySource {
    fn drop(&mut self) {
        self.stop.cancel();
    }
}

#[cfg(unix)]
enum SummaryUpdate {
    Seeded {
        host: String,
        machine_name: String,
        entries: Vec<BoardSummaryEntry>,
    },
    Observed {
        host: String,
        machine_name: String,
        entries: Vec<BoardSummaryEntry>,
    },
}

#[cfg(unix)]
#[derive(Clone, Debug)]
pub(crate) struct BoardTaskDraft {
    pub body: TextEdit,
    pub to: TextEdit,
    pub locked: bool,
    pub expect_rev: u64,
    pub epoch: u64,
}

#[cfg(unix)]
impl Default for BoardTaskDraft {
    fn default() -> Self {
        Self {
            body: edit(""),
            to: edit(""),
            locked: false,
            expect_rev: 0,
            epoch: 0,
        }
    }
}

#[cfg(unix)]
enum SubmittedDraft {
    Post {
        body: String,
        to: String,
        refs: String,
        reply_to: Option<u64>,
    },
    Task {
        body: String,
        to: String,
        locked: bool,
        expect_rev: u64,
        epoch: u64,
    },
}

#[cfg(unix)]
impl SubmittedDraft {
    /// An edit made while a mutation is in flight belongs to the next send.
    fn clear_if_current(&self, board: &mut BoardPanelState) {
        match self {
            Self::Post {
                body,
                to,
                refs,
                reply_to,
            } if *body == board.composer_body.text
                && *to == board.composer_to.text
                && *refs == board.composer_refs.text
                && *reply_to == board.reply_to =>
            {
                board.composer_body = edit("");
                board.composer_to = edit("");
                board.composer_refs = edit("");
                board.reply_to = None;
                board.compose_extras_open = false;
                board.composer_preview = false;
            }
            Self::Task {
                body,
                to,
                locked,
                expect_rev,
                epoch,
            } if board.task_draft.as_ref().is_some_and(|draft| {
                draft.body.text == *body
                    && draft.to.text == *to
                    && draft.locked == *locked
                    && draft.expect_rev == *expect_rev
                    && draft.epoch == *epoch
            }) =>
            {
                board.task_draft = None;
                board.task_preview = false;
                if board.section == BoardSection::Task {
                    board.section = BoardSection::Discussion;
                }
            }
            _ => {}
        }
    }
}

#[cfg(unix)]
pub(crate) fn recipient_notice(unknown: Vec<String>, not_waiting: Vec<String>) -> Option<String> {
    let mut parts = Vec::new();
    if !unknown.is_empty() {
        parts.push(tr!("board.unknownRecipients", names = unknown.join(", @")));
    }
    if !not_waiting.is_empty() {
        parts.push(tr!(
            "board.notWaitingRecipients",
            names = not_waiting.join(", @")
        ));
    }
    (!parts.is_empty()).then(|| parts.join(" · "))
}

#[cfg(unix)]
pub(crate) fn set_handle_control_op(target_session_id: String, handle: String) -> BoardControlOp {
    BoardControlOp {
        action: BoardControlAction::SetHandle {
            target_session_id,
            handle,
        },
        actor: "human".to_owned(),
        session_id: None,
        reason: None,
    }
}

#[cfg(unix)]
enum BoardUpdateKind {
    Renamed {
        tab_id: usize,
        session_id: retty_daemon::SessionId,
        handle: String,
        result: Result<(), String>,
    },
    Snapshot {
        viewing_archive: Option<String>,
        result: Result<Box<BoardSnapshot>, String>,
        submitted: Option<Box<SubmittedDraft>>,
        notice: Option<String>,
    },
    StreamEvent(BoardWatchEvent),
    Live {
        revision: u64,
        change: BoardChange,
    },
    WatchClosed,
    Acked {
        seqs: Vec<u64>,
        result: Result<(), String>,
    },
    ExportFile {
        result: Result<PathBuf, String>,
    },
    CopyMarkdown {
        result: Result<String, String>,
    },
}

#[cfg(unix)]
struct BoardUpdate {
    generation: u64,
    page_id: String,
    kind: BoardUpdateKind,
}

pub(crate) struct BoardPanelState {
    pub page_id: String,
    pub machine_id: String,
    pub generation: u64,
    pub loading: bool,
    pub busy: bool,
    pub error: Option<String>,
    #[cfg(unix)]
    pub snapshot: Option<BoardSnapshot>,
    #[cfg(unix)]
    watch: Option<Arc<BoardWatch>>,
    /// Host-level `BoardWatchSummary` streaming connections (1 per connected host).
    #[cfg(unix)]
    summary_sources: HashMap<String, SummarySource>,
    /// Latest pushed summary entry per workspace `page_id` across all connected hosts.
    #[cfg(unix)]
    summary_entries: HashMap<String, BoardSummaryEntry>,
    /// Set of `board_id`s last reported by each host (for clean removal/zeroing on disconnect).
    #[cfg(unix)]
    host_boards: HashMap<String, HashSet<String>>,
    #[cfg(unix)]
    summary_tx: mpsc::Sender<SummaryUpdate>,
    #[cfg(unix)]
    summary_rx: mpsc::Receiver<SummaryUpdate>,
    /// One outstanding rename per physical PTY, independent of the active workspace.
    #[cfg(unix)]
    pending_renames: HashSet<retty_daemon::SessionId>,
    #[cfg(unix)]
    pub(crate) pending_acks: HashSet<u64>,
    #[cfg(unix)]
    pub(crate) retry_at: Option<f64>,
    #[cfg(unix)]
    retry_count: u8,
    #[cfg(unix)]
    pub section: BoardSection,
    #[cfg(unix)]
    pub inbox_show_all: bool,
    /// Posts marked read during the current `For me` visit stay calmly visible in place
    /// until the user leaves or switches filters so buttons/refs never jump out from under them.
    #[cfg(unix)]
    pub inbox_session_acked: HashSet<u64>,
    #[cfg(unix)]
    pub participant: Option<String>,
    #[cfg(unix)]
    full_history: bool,
    /// The newest sequence on an older page. Live arrivals cannot shift this view.
    #[cfg(unix)]
    pub(crate) through: Option<u64>,
    #[cfg(unix)]
    pending_jump: Option<u64>,
    pub viewing_archive: Option<String>,
    /// The archive temporarily replaces the live snapshot. Retain only
    /// the round and recipient identities to reconcile drafts on return.
    #[cfg(unix)]
    archive_origin: Option<(u64, Vec<BoardMember>)>,
    /// Sequences whose expand/collapse state was explicitly toggled by the user
    /// away from [`board_message_default_expanded`].
    pub toggled_messages: HashSet<u64>,
    #[cfg(unix)]
    pub composer_height: f32,
    #[cfg(unix)]
    pub composer_drag: Option<(f32, f32)>,
    #[cfg(unix)]
    pub composer_at_limit: bool,
    #[cfg(unix)]
    pub board_panel_height: f32,
    pub compose_extras_open: bool,
    /// Two-mode Markdown editor state (`false` = raw Markdown edit, `true` = rendered preview).
    #[cfg(unix)]
    pub composer_preview: bool,
    /// Two-mode Markdown editor state for the Pinned Task editor (`false` = edit, `true` = preview).
    #[cfg(unix)]
    pub task_preview: bool,
    #[cfg(unix)]
    pub task_draft: Option<BoardTaskDraft>,
    pub remove_task_rev: Option<u64>,
    pub composer_to: TextEdit,
    pub composer_body: TextEdit,
    pub composer_refs: TextEdit,
    pub reply_to: Option<u64>,
    pub confirm_clear: bool,
    pub confirm_archive: bool,
    pub archive_label: TextEdit,
    pub archive_keep_locked: bool,
    #[cfg(unix)]
    tx: mpsc::Sender<BoardUpdate>,
    #[cfg(unix)]
    rx: mpsc::Receiver<BoardUpdate>,
}

fn edit(text: impl Into<String>) -> TextEdit {
    let text = text.into();
    let end = text.len();
    let mut e = TextEdit::new(text);
    e.anchor = end;
    e.focus = end;
    e
}

impl Default for BoardPanelState {
    fn default() -> Self {
        #[cfg(unix)]
        let (tx, rx) = mpsc::channel();
        #[cfg(unix)]
        let (summary_tx, summary_rx) = mpsc::channel();
        Self {
            page_id: String::new(),
            machine_id: String::new(),
            generation: 0,
            loading: false,
            busy: false,
            error: None,
            #[cfg(unix)]
            snapshot: None,
            #[cfg(unix)]
            watch: None,
            #[cfg(unix)]
            summary_sources: HashMap::new(),
            #[cfg(unix)]
            summary_entries: HashMap::new(),
            #[cfg(unix)]
            host_boards: HashMap::new(),
            #[cfg(unix)]
            summary_tx,
            #[cfg(unix)]
            summary_rx,
            #[cfg(unix)]
            pending_renames: HashSet::new(),
            #[cfg(unix)]
            pending_acks: HashSet::new(),
            #[cfg(unix)]
            retry_at: None,
            #[cfg(unix)]
            retry_count: 0,
            #[cfg(unix)]
            section: BoardSection::Discussion,
            #[cfg(unix)]
            inbox_show_all: false,
            #[cfg(unix)]
            inbox_session_acked: HashSet::new(),
            #[cfg(unix)]
            participant: None,
            #[cfg(unix)]
            full_history: false,
            #[cfg(unix)]
            through: None,
            #[cfg(unix)]
            pending_jump: None,
            viewing_archive: None,
            #[cfg(unix)]
            archive_origin: None,
            toggled_messages: HashSet::new(),
            #[cfg(unix)]
            composer_height: DEFAULT_COMPOSER_HEIGHT,
            #[cfg(unix)]
            composer_drag: None,
            #[cfg(unix)]
            composer_at_limit: false,
            #[cfg(unix)]
            board_panel_height: 0.0,
            compose_extras_open: false,
            #[cfg(unix)]
            composer_preview: false,
            #[cfg(unix)]
            task_preview: false,
            #[cfg(unix)]
            task_draft: None,
            remove_task_rev: None,
            composer_to: edit(""),
            composer_body: edit(""),
            composer_refs: edit(""),
            reply_to: None,
            confirm_clear: false,
            confirm_archive: false,
            archive_label: edit(""),
            archive_keep_locked: false,
            #[cfg(unix)]
            tx,
            #[cfg(unix)]
            rx,
        }
    }
}

impl BoardPanelState {
    fn next_generation(&mut self) -> u64 {
        #[cfg(unix)]
        {
            self.watch = None;
        }
        self.generation = self.generation.wrapping_add(1);
        self.generation
    }

    #[cfg(unix)]
    fn cancel_watch(&mut self) {
        self.retry_at = None;
        self.retry_count = 0;
        if self.watch.is_some() {
            self.next_generation();
        }
    }

    #[cfg(unix)]
    fn back_off(&mut self, clock: f64) {
        self.retry_at = Some(clock + 0.5 * f64::from(1u32 << self.retry_count));
        self.retry_count = (self.retry_count + 1).min(5);
    }

    #[cfg(unix)]
    fn reconcile_human_unread(snapshot: &mut BoardSnapshot) {
        if snapshot.archive.is_some() || snapshot.human_unread.is_none() {
            return;
        }
        let loaded_unread = snapshot
            .messages
            .iter()
            .filter(|m| m.unread_for("human"))
            .count();
        if snapshot.messages.len() >= snapshot.total_messages {
            // Authoritative client-side count over the full round: also prevents stale
            // remote daemons that still counted `@all` from showing un-clearable badges.
            snapshot.human_unread = Some(loaded_unread);
        } else if let Some(count) = snapshot.human_unread.as_mut() {
            *count = (*count).max(loaded_unread);
        }
    }

    #[cfg(unix)]
    fn install_snapshot(&mut self, mut snapshot: BoardSnapshot, archive: Option<String>) {
        let previous_epoch = self.snapshot.as_ref().map(|snap| snap.epoch);
        if self.viewing_archive != archive {
            self.through = None;
            self.section = if archive.is_some() {
                BoardSection::Discussion
            } else {
                BoardSection::Manage
            };
            self.inbox_show_all = false;
            self.inbox_session_acked.clear();
            self.participant = None;
            if self.viewing_archive.is_none() {
                self.archive_origin = self.snapshot.take().map(|live| (live.epoch, live.members));
            }
        }
        if archive.is_none() {
            let live_epoch = self
                .archive_origin
                .as_ref()
                .map(|(epoch, _)| *epoch)
                .or(previous_epoch);
            if live_epoch.is_some_and(|epoch| epoch != snapshot.epoch) {
                // Retain typed text, but never resolve an old reference against
                // a reused post number. Task drafts carry their own epoch fence.
                self.toggled_messages.clear();
                self.pending_acks.clear();
                self.inbox_session_acked.clear();
                self.full_history = false;
                self.through = None;
                self.pending_jump = None;
                self.reply_to = None;
                let files = self
                    .composer_refs
                    .text
                    .lines()
                    .filter(|line| !line.trim_start().starts_with('#'))
                    .collect::<Vec<_>>()
                    .join("\n");
                self.composer_refs = edit(files);
                self.remove_task_rev = None;
                self.confirm_clear = false;
                self.confirm_archive = false;
            }
            self.follow_renames(&snapshot.members);
            self.archive_origin = None;
            Self::reconcile_human_unread(&mut snapshot);
        }
        let valid_seqs: HashSet<u64> = snapshot.messages.iter().map(|m| m.seq).collect();
        self.toggled_messages.retain(|seq| valid_seqs.contains(seq));
        self.inbox_session_acked
            .retain(|seq| valid_seqs.contains(seq));
        if archive.is_none() && self.reply_to.is_some_and(|r| !valid_seqs.contains(&r)) {
            self.reply_to = None;
        }
        self.viewing_archive = archive;
        self.snapshot = Some(snapshot);
    }

    /// Keep drafts and participant filters attached to the selected PTY. A
    /// newly assigned handle may already belong to somebody else in this delta.
    #[cfg(unix)]
    fn follow_renames(&mut self, members: &[BoardMember]) {
        let Some(previous) = self
            .archive_origin
            .as_ref()
            .map(|(_, members)| members)
            .or_else(|| {
                self.snapshot
                    .as_ref()
                    .filter(|s| s.archive.is_none())
                    .map(|s| &s.members)
            })
        else {
            return;
        };
        let renamed = |address: &str| -> Option<&str> {
            let name = retty_daemon::normalize_handle(address).ok()?;
            let old = previous.iter().find(|m| m.handle == name)?;
            let id = old.session_id.as_deref()?;
            let live = members
                .iter()
                .find(|m| m.session_id.as_deref() == Some(id))?;
            (live.handle != name).then_some(live.handle.as_str())
        };
        if let Some(handle) = self.participant.as_deref().and_then(renamed) {
            self.participant = Some(handle.to_owned());
        }
        let follow = |field: &mut TextEdit| {
            if field.text.split(',').any(|name| renamed(name).is_some()) {
                *field = edit(
                    field
                        .text
                        .split(',')
                        .map(|name| renamed(name).unwrap_or(name))
                        .collect::<Vec<_>>()
                        .join(","),
                );
            }
        };
        follow(&mut self.composer_to);
        if let Some(draft) = self.task_draft.as_mut() {
            follow(&mut draft.to);
        }
    }

    #[cfg(unix)]
    fn apply_live_change(&mut self, revision: u64, change: BoardChange) {
        if self
            .snapshot
            .as_ref()
            .is_none_or(|s| s.live_revision != revision)
        {
            return;
        }
        if let BoardChange::Members(members) = &change {
            self.follow_renames(members);
        }
        let Some(snapshot) = self.snapshot.as_mut() else {
            return;
        };
        match change {
            BoardChange::Members(members) => snapshot.members = members,
            BoardChange::Receipts(receipts) => {
                for (seq, reader, count) in receipts {
                    let is_human = reader.eq_ignore_ascii_case("human");
                    let mut newly_read_for_human = is_human;
                    if let Ok(index) = snapshot.messages.binary_search_by_key(&seq, |m| m.seq) {
                        let msg = &mut snapshot.messages[index];
                        let already_read =
                            msg.read_by.iter().any(|r| r.eq_ignore_ascii_case(&reader));
                        if is_human {
                            newly_read_for_human = !already_read && msg.in_inbox("human");
                        }
                        if !already_read && msg.read_by.len() < count {
                            msg.read_by.push(reader);
                        }
                    }
                    if newly_read_for_human && let Some(unread) = &mut snapshot.human_unread {
                        *unread = unread.saturating_sub(1);
                    }
                }
                Self::reconcile_human_unread(snapshot);
            }
            BoardChange::Refresh => return,
        }
        snapshot.live_revision = revision.wrapping_add(1);
    }

    /// Applies an incremental Protocol 24 `BoardWatchEvent` delta to the live snapshot.
    /// Returns `false` when a full snapshot refresh is required (`Refresh`, revision gap,
    /// or off-page deletion that could shift `human_unread`).
    #[cfg(unix)]
    pub(crate) fn apply_stream_event(&mut self, watch_event: BoardWatchEvent) -> bool {
        let expected = match self.snapshot.as_ref() {
            Some(snap) if snap.archive.is_none() => snap.live_revision.wrapping_add(1),
            _ => return false,
        };
        if watch_event.revision != expected {
            return false;
        }
        match watch_event.event {
            BoardStreamEvent::Refresh => false,
            BoardStreamEvent::Members(members) => {
                self.follow_renames(&members);
                if let Some(snap) = self.snapshot.as_mut() {
                    snap.members = members;
                    snap.live_revision = watch_event.revision;
                }
                true
            }
            BoardStreamEvent::Receipts(receipts) => {
                let Some(snap) = self.snapshot.as_mut() else {
                    return false;
                };
                for (seq, reader, count) in receipts {
                    let is_human = reader.eq_ignore_ascii_case("human");
                    let mut newly_read_for_human = is_human;
                    if let Ok(index) = snap.messages.binary_search_by_key(&seq, |m| m.seq) {
                        let msg = &mut snap.messages[index];
                        let already_read =
                            msg.read_by.iter().any(|r| r.eq_ignore_ascii_case(&reader));
                        if is_human {
                            newly_read_for_human = !already_read && msg.in_inbox("human");
                        }
                        if !already_read && msg.read_by.len() < count {
                            msg.read_by.push(reader);
                        }
                    }
                    if newly_read_for_human && let Some(unread) = &mut snap.human_unread {
                        *unread = unread.saturating_sub(1);
                    }
                }
                Self::reconcile_human_unread(snap);
                snap.live_revision = watch_event.revision;
                true
            }
            BoardStreamEvent::MessageAppended(msg) => {
                let Some(snap) = self.snapshot.as_mut() else {
                    return false;
                };
                if let Err(pos) = snap.messages.binary_search_by_key(&msg.seq, |m| m.seq) {
                    let unread_human = msg.unread_for("human");
                    snap.latest_seq = snap.latest_seq.max(msg.seq);
                    snap.total_messages = snap.total_messages.saturating_add(1);
                    snap.messages.insert(pos, msg);
                    if unread_human && let Some(unread) = &mut snap.human_unread {
                        *unread = unread.saturating_add(1);
                    }
                    Self::reconcile_human_unread(snap);
                }
                snap.live_revision = watch_event.revision;
                true
            }
            BoardStreamEvent::TaskUpdated { task, latest_seq } => {
                let Some(snap) = self.snapshot.as_mut() else {
                    return false;
                };
                snap.task = task;
                snap.latest_seq = snap.latest_seq.max(latest_seq);
                snap.live_revision = watch_event.revision;
                true
            }
            BoardStreamEvent::LifecycleChanged(lifecycle) => {
                let Some(snap) = self.snapshot.as_mut() else {
                    return false;
                };
                snap.lifecycle = lifecycle;
                snap.live_revision = watch_event.revision;
                true
            }
            BoardStreamEvent::MessageDeleted(seq) => {
                let Some(snap) = self.snapshot.as_mut() else {
                    return false;
                };
                if let Ok(index) = snap.messages.binary_search_by_key(&seq, |m| m.seq) {
                    let removed = snap.messages.remove(index);
                    snap.total_messages = snap.total_messages.saturating_sub(1);
                    if removed.unread_for("human")
                        && let Some(unread) = &mut snap.human_unread
                    {
                        *unread = unread.saturating_sub(1);
                    }
                } else {
                    if snap.messages.len() < snap.total_messages {
                        return false;
                    }
                    snap.total_messages = snap.total_messages.saturating_sub(1);
                }
                self.toggled_messages.remove(&seq);
                self.inbox_session_acked.remove(&seq);
                self.pending_acks.remove(&seq);
                if self.reply_to == Some(seq) {
                    self.reply_to = None;
                }
                Self::reconcile_human_unread(snap);
                snap.live_revision = watch_event.revision;
                true
            }
        }
    }

    #[cfg(unix)]
    pub(crate) fn watch_host_summaries(
        &mut self,
        host: &str,
        machine_name: &str,
        socket: PathBuf,
        force_restart: bool,
        wake: crate::terminal::SharedWaker,
    ) {
        if socket.as_os_str().is_empty()
            || (!force_restart
                && self
                    .summary_sources
                    .get(host)
                    .is_some_and(|s| s.socket == socket && s.machine_name == machine_name))
        {
            return;
        }
        self.disconnect_host_summaries(host);
        let stop = Arc::new(SummaryStop::default());
        let host_id = host.to_owned();
        let machine = machine_name.to_owned();
        let tx = self.summary_tx.clone();
        self.summary_sources.insert(
            host_id.clone(),
            SummarySource {
                socket: socket.clone(),
                machine_name: machine.clone(),
                stop: Arc::clone(&stop),
            },
        );
        std::thread::Builder::new()
            .name(format!("retty-board-summary-{host}"))
            .spawn(move || {
                let mut failures = 0u64;
                while stop.active() {
                    let start = Instant::now();
                    let result = (|| -> std::io::Result<()> {
                        let mut sub = Client::board_watch_summary(&socket)?;
                        stop.register(sub.shutdown_handle()?)?;
                        let initial = sub.recv()?;
                        let _ = tx.send(SummaryUpdate::Seeded {
                            host: host_id.clone(),
                            machine_name: machine.clone(),
                            entries: initial,
                        });
                        crate::terminal::wake(&wake);
                        while stop.active() {
                            let entries = sub.recv()?;
                            let _ = tx.send(SummaryUpdate::Observed {
                                host: host_id.clone(),
                                machine_name: machine.clone(),
                                entries,
                            });
                            crate::terminal::wake(&wake);
                        }
                        Ok(())
                    })();
                    stop.stream.lock().unwrap().take();
                    let Err(err) = result else { break };
                    if !stop.active() {
                        break;
                    }
                    // Older daemons (< protocol 24) do not support BoardWatchSummary; exit cleanly.
                    if matches!(
                        err.kind(),
                        std::io::ErrorKind::InvalidInput
                            | std::io::ErrorKind::InvalidData
                            | std::io::ErrorKind::Unsupported
                    ) {
                        break;
                    }
                    if start.elapsed() > Duration::from_secs(30) {
                        failures = 0;
                    }
                    failures += 1;
                    if failures >= 3 || !socket.exists() {
                        break;
                    }
                    std::thread::sleep(Duration::from_millis(250 * failures));
                }
            })
            .ok();
    }

    #[cfg(unix)]
    pub(crate) fn disconnect_host_summaries(&mut self, host: &str) {
        self.summary_sources.remove(host);
        if let Some(boards) = self.host_boards.remove(host) {
            for board_id in boards {
                self.summary_entries.remove(&board_id);
            }
        }
    }

    #[cfg(unix)]
    pub(crate) fn summary_for_page(&self, page_id: &str) -> Option<&BoardSummaryEntry> {
        self.summary_entries.get(page_id)
    }

    #[cfg(all(test, unix))]
    pub(crate) fn watching(&self) -> bool {
        self.watch.is_some()
    }

    #[cfg(all(test, unix))]
    pub(crate) fn install_snapshot_for_test(&mut self, snapshot: BoardSnapshot) {
        self.install_snapshot(snapshot, None);
    }
}

#[cfg(unix)]
fn write_export_markdown(target: &std::path::Path, content: &str) -> Result<(), String> {
    use std::fs::{self, File, OpenOptions};
    use std::io::Write;
    use std::sync::atomic::{AtomicU64, Ordering};
    static TMP_SEQ: AtomicU64 = AtomicU64::new(1);

    let parent = target
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or_else(|| std::path::Path::new("."));
    fs::create_dir_all(parent).map_err(|e| e.to_string())?;
    let name = target
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("blackboard.md");
    let seq = TMP_SEQ.fetch_add(1, Ordering::Relaxed);
    let tmp = parent.join(format!(".{name}.{}.{seq}.tmp", std::process::id()));
    let mut file = OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&tmp)
        .map_err(|e| e.to_string())?;
    if let Err(err) = file
        .write_all(content.as_bytes())
        .and_then(|()| file.sync_all())
    {
        drop(file);
        let _ = fs::remove_file(&tmp);
        return Err(err.to_string());
    }
    drop(file);
    if let Err(err) = fs::rename(&tmp, target) {
        let _ = fs::remove_file(&tmp);
        return Err(err.to_string());
    }
    if let Ok(dir) = File::open(parent) {
        let _ = dir.sync_all();
    }
    Ok(())
}

#[cfg(unix)]
fn derive_ui_summary(body: &str) -> Option<String> {
    let first = body
        .lines()
        .map(str::trim)
        .find(|line| !line.is_empty())?
        .trim_start_matches(['#', '-', '*', '>', ' '])
        .trim();
    if first.is_empty() {
        return None;
    }
    let clean: String = first
        .chars()
        .map(|c| if c.is_control() { ' ' } else { c })
        .collect();
    let trimmed = clean.trim();
    if trimmed.is_empty() {
        return None;
    }
    if trimmed.len() <= 140 {
        return Some(trimmed.to_owned());
    }
    let mut end = 137;
    while end > 0 && !trimmed.is_char_boundary(end) {
        end -= 1;
    }
    Some(format!("{}...", &trimmed[..end]))
}

#[cfg(unix)]
fn connect_board_client_with_protocol(socket: &std::path::Path) -> Result<(Client, u32), String> {
    let mut client = Client::connect(socket).map_err(|e| e.to_string())?;
    let info = client.hello().map_err(|e| e.to_string())?;
    if info.protocol < 23 || info.protocol > retty_daemon::PROTOCOL_VERSION {
        return Err(tr!(
            "board.protocolOld",
            protocol = info.protocol,
            required = retty_daemon::PROTOCOL_VERSION
        ));
    }
    Ok((client, info.protocol))
}

#[cfg(unix)]
fn connect_board_client(socket: &std::path::Path) -> Result<Client, String> {
    connect_board_client_with_protocol(socket).map(|(client, _)| client)
}

#[cfg(unix)]
fn inspector_snapshot(
    client: &mut Client,
    page_id: String,
    archive: Option<String>,
    full: bool,
) -> Result<Box<BoardSnapshot>, String> {
    let snapshot = if full || archive.is_some() {
        client.board_export_snapshot(page_id, archive)
    } else {
        client.board_show(page_id, Some(BOARD_PAGE_SIZE), false, true)
    };
    snapshot.map(Box::new).map_err(|e| e.to_string())
}

impl AppState {
    /// Resets the Workspace Blackboard state whenever a different workspace becomes active.
    pub(crate) fn reset_board_inspector(&mut self, page_id: &str, machine_id: &str) {
        let same_page = self.board_ui.page_id == page_id && self.board_ui.machine_id == machine_id;
        #[cfg(unix)]
        self.board_ui.cancel_watch();
        self.board_ui.next_generation();
        self.board_ui.page_id = page_id.to_owned();
        self.board_ui.machine_id = machine_id.to_owned();
        self.board_ui.loading = false;
        self.board_ui.busy = false;
        self.board_ui.error = None;
        self.board_ui.remove_task_rev = None;
        self.board_ui.confirm_clear = false;
        self.board_ui.confirm_archive = false;
        if !same_page {
            #[cfg(unix)]
            {
                self.board_ui.task_draft = None;
                self.board_ui.snapshot = None;
                self.board_ui.archive_origin = None;
                self.board_ui.full_history = false;
                self.board_ui.through = None;
                self.board_ui.pending_jump = None;
                self.board_ui.pending_acks.clear();
                self.board_ui.section = BoardSection::Discussion;
                self.board_ui.inbox_show_all = false;
                self.board_ui.inbox_session_acked.clear();
                self.board_ui.participant = None;
                self.board_ui.composer_preview = false;
                self.board_ui.task_preview = false;
                self.board_ui.composer_drag = None;
                self.board_ui.composer_at_limit = false;
            }
            self.board_ui.viewing_archive = None;
            self.board_ui.toggled_messages.clear();
            self.board_ui.compose_extras_open = false;
            self.board_ui.reply_to = None;
            self.board_ui.composer_to = edit("");
            self.board_ui.composer_body = edit("");
            self.board_ui.composer_refs = edit("");
            self.board_ui.archive_label = edit("");
            self.board_ui.archive_keep_locked = false;
        }
    }

    /// True when Board Mode is explicitly enabled for `page_id`.
    pub(crate) fn workspace_blackboard_enabled(&self, page_id: &str) -> bool {
        self.config.page(page_id).is_some_and(|p| p.board_enabled)
    }

    /// True when Work Mode is currently displaying the standalone pinned Board Tab.
    pub(crate) fn viewing_board(&self) -> bool {
        let page_id = &self.config.active_page_id;
        self.machine_home.is_none()
            && self.workspace_blackboard_enabled(page_id)
            && self.pages.get(page_id).is_some_and(|v| v.viewing_board)
    }

    pub(crate) fn set_workspace_blackboard_enabled(&mut self, page_id: &str, enabled: bool) {
        let Some(machine_id) = self.config.page_mut(page_id).map(|page| {
            page.board_enabled = enabled;
            page.machine_id.clone()
        }) else {
            return;
        };
        if enabled {
            if self.config.active_page_id == page_id && self.machine_home.is_none() {
                self.ensure_active_board_loaded(page_id, &machine_id);
            }
        } else {
            let was_viewing = self
                .pages
                .get_mut(page_id)
                .is_some_and(|view| std::mem::replace(&mut view.viewing_board, false));
            if self.board_ui.page_id == page_id {
                #[cfg(unix)]
                self.board_ui.cancel_watch();
                self.board_ui.error = None;
                self.board_ui.compose_extras_open = false;
                #[cfg(unix)]
                {
                    self.board_ui.composer_preview = false;
                    self.board_ui.task_preview = false;
                    self.board_ui.composer_drag = None;
                    self.board_ui.composer_at_limit = false;
                }
            }
            if was_viewing && self.config.active_page_id == page_id {
                self.focus_requested = true;
            }
        }
        self.save();
    }

    /// Switches the active Work Mode workspace to its standalone pinned Board Tab.
    pub(crate) fn open_board_tab(&mut self) {
        let page_id = self.active_page_id();
        let Some(machine_id) = self.config.page(&page_id).map(|p| p.machine_id.clone()) else {
            return;
        };
        if !self.workspace_blackboard_enabled(&page_id) {
            if let Some(page) = self.config.page_mut(&page_id) {
                page.board_enabled = true;
            }
            self.save();
        }
        self.close_panel();
        self.close_search();
        self.machine_home = None;
        self.renaming = None;
        self.tab_renaming = None;
        self.tab_renaming_handle = false;
        self.cancel_ime();
        self.mouse_report = None;
        self.selection_scroll = None;
        self.wheel_accum = 0.0;
        self.link_hover = None;
        self.focus_requested = false;
        self.pages.entry(page_id.clone()).or_default().viewing_board = true;
        self.ensure_active_board_loaded(&page_id, &machine_id);
    }

    /// Jumps straight to `page_id`'s Work Mode pinned Board Tab (optionally selecting Inbox).
    pub(crate) fn open_workspace_board_tab(&mut self, page_id: &str, open_inbox: bool) {
        if self.config.page(page_id).is_none() {
            return;
        }
        if let Some(page) = self.config.page_mut(page_id)
            && !page.board_enabled
        {
            page.board_enabled = true;
            self.save();
        }
        self.show_page(page_id);
        #[cfg(unix)]
        self.resume_page();
        self.open_board_tab();
        #[cfg(unix)]
        if open_inbox {
            self.board_select_section(BoardSection::Inbox);
        }
        #[cfg(not(unix))]
        let _ = open_inbox;
    }

    pub(crate) fn open_workspace_blackboard(&mut self, page_id: &str) {
        self.open_workspace_board_tab(page_id, false);
    }

    fn ensure_active_board_loaded(&mut self, page_id: &str, machine_id: &str) {
        let same_page = self.board_ui.page_id == page_id && self.board_ui.machine_id == machine_id;
        if !same_page {
            self.reset_board_inspector(page_id, machine_id);
            self.refresh_workspace_board();
        } else {
            #[cfg(unix)]
            if self.board_ui.snapshot.is_none() && !self.board_ui.loading && !self.board_ui.busy {
                self.refresh_workspace_board();
            }
        }
    }

    #[cfg(unix)]
    pub(crate) fn board_unread_for_page(&self, page_id: &str) -> usize {
        if self.board_ui.page_id == page_id
            && self.board_ui.viewing_archive.is_none()
            && let Some(unread) = self.board_ui.snapshot.as_ref().and_then(|s| s.human_unread)
        {
            return unread;
        }
        let from_core = self.notify_core.board_unread(page_id);
        let from_summary = self
            .board_ui
            .summary_for_page(page_id)
            .map_or(0, |s| s.human_unread);
        from_core.max(from_summary)
    }

    #[cfg(unix)]
    pub(crate) fn board_unpicked_for_page(&self, page_id: &str) -> usize {
        let from_core = self.notify_core.board_unpicked(page_id);
        let from_summary = self
            .board_ui
            .summary_for_page(page_id)
            .map_or(0, |s| s.unpicked_count);
        from_core.max(from_summary)
    }

    #[cfg(unix)]
    pub(crate) fn board_lifecycle_for_page(&self, page_id: &str) -> BoardLifecycle {
        if self.board_ui.page_id == page_id
            && self.board_ui.viewing_archive.is_none()
            && let Some(snap) = &self.board_ui.snapshot
        {
            return snap.lifecycle;
        }
        self.board_ui
            .summary_for_page(page_id)
            .map_or(BoardLifecycle::Active, |s| s.lifecycle)
    }

    #[cfg(unix)]
    pub(crate) fn board_member_for_session(
        &self,
        page_id: &str,
        session: &crate::terminal::TerminalSession,
    ) -> Option<&BoardMember> {
        if self.board_ui.page_id != page_id || self.board_ui.viewing_archive.is_some() {
            return None;
        }
        let snap = self.board_ui.snapshot.as_ref()?;
        if let Some(daemon_id) = session.daemon_id() {
            let sid = daemon_id.to_string();
            if let Some(member) = snap
                .members
                .iter()
                .find(|m| m.session_id.as_deref() == Some(sid.as_str()))
            {
                return Some(member);
            }
        }
        let handle = session
            .daemon_handle()
            .or_else(|| self.terminal_handle(session.id))?;
        snap.members
            .iter()
            .find(|m| m.handle.eq_ignore_ascii_case(handle))
    }

    /// Explicit human 1-click jump from a Board Member row to that member's terminal tab/pane.
    /// Pure UI navigation — never writes bytes into any PTY.
    #[cfg(unix)]
    pub(crate) fn board_focus_member_terminal(
        &mut self,
        daemon_session_id: Option<&str>,
        handle: &str,
    ) -> bool {
        let page_id = self.board_ui.page_id.clone();
        if page_id.is_empty() {
            return false;
        }
        let target_tab = self.pages.get(&page_id).and_then(|view| {
            if let Some(sid) = daemon_session_id
                && let Some(&tab_id) = view.tabs.iter().find(|&&tid| {
                    self.session(tid)
                        .and_then(|s| s.daemon_id())
                        .is_some_and(|id| id.to_string() == sid)
                })
            {
                return Some(tab_id);
            }
            view.tabs.iter().copied().find(|&tid| {
                self.session(tid)
                    .and_then(|s| s.daemon_handle())
                    .or_else(|| view.tab_meta.get(&tid).and_then(|m| m.handle.as_deref()))
                    .is_some_and(|h| h.eq_ignore_ascii_case(handle))
            })
        });
        let Some(tab_id) = target_tab else {
            return false;
        };
        if self.config.active_page_id != page_id {
            self.show_page(&page_id);
        }
        self.activate_terminal(tab_id);
        true
    }

    #[cfg(unix)]
    pub(crate) fn board_toggle_composer_preview(&mut self, preview: bool) {
        self.board_ui.composer_preview = preview;
    }

    #[cfg(unix)]
    pub(crate) fn board_toggle_task_preview(&mut self, preview: bool) {
        self.board_ui.task_preview = preview;
    }

    #[cfg(unix)]
    fn resolve_board_socket(&self, machine_id: &str) -> Result<PathBuf, String> {
        let Some(machine) = self.config.machine(machine_id) else {
            return Err(tr!("machine.missing").to_owned());
        };
        if machine.is_local() {
            self.local_daemon_socket()
                .ok_or_else(|| tr!("board.daemonUnavailable").to_owned())
        } else {
            self.hosts
                .socket(machine_id)
                .filter(|p| !p.as_os_str().is_empty())
                .ok_or_else(|| tr!("board.hostOffline").to_owned())
        }
    }

    pub(crate) fn refresh_workspace_board(&mut self) {
        let target = self.board_ui.viewing_archive.clone();
        self.fetch_workspace_board(target);
    }

    fn fetch_workspace_board(&mut self, target_archive: Option<String>) {
        #[cfg(not(unix))]
        {
            let _ = target_archive;
            self.board_ui.error = Some(tr!("board.unixOnly").to_owned());
        }
        #[cfg(unix)]
        self.fetch_board_snapshot(target_archive, None);
    }

    #[cfg(unix)]
    fn fetch_board_snapshot(
        &mut self,
        target_archive: Option<String>,
        watch_revision: Option<u64>,
    ) {
        let page_id = self.board_ui.page_id.clone();
        let machine_id = self.board_ui.machine_id.clone();
        if page_id.is_empty() || self.board_ui.busy {
            return;
        }
        let socket = match self.resolve_board_socket(&machine_id) {
            Ok(s) => s,
            Err(msg) => {
                self.board_ui.loading = false;
                self.board_ui.busy = false;
                if self.viewing_board() {
                    self.board_ui.error = Some(msg);
                }
                return;
            }
        };
        let generation = self.board_ui.next_generation();
        let reconnect = self.board_ui.retry_at.take().is_some();
        let watch = watch_revision.map(|revision| {
            let watch = self.board_ui.watch.insert(Arc::default());
            (revision, Arc::downgrade(watch))
        });
        self.board_ui.loading = watch.is_none();
        self.board_ui.error = None;
        let viewing_archive = target_archive;
        let full_history = self.board_ui.full_history;
        let tx = self.board_ui.tx.clone();
        let wake = Arc::clone(&self.wake);
        std::thread::spawn(move || {
            if let Some((revision, weak)) = watch {
                // A restarted daemon can reuse a live cursor. Always obtain a fresh
                // baseline snapshot on reconnect before opening a new stream.
                if reconnect {
                    let result = connect_board_client(&socket).and_then(|mut c| {
                        inspector_snapshot(&mut c, page_id.clone(), None, full_history)
                    });
                    let _ = tx.send(BoardUpdate {
                        generation,
                        page_id,
                        kind: BoardUpdateKind::Snapshot {
                            viewing_archive: None,
                            result,
                            submitted: None,
                            notice: None,
                        },
                    });
                    crate::terminal::wake(&wake);
                    return;
                }
                let protocol = match connect_board_client_with_protocol(&socket) {
                    Ok((_, proto)) => proto,
                    Err(_) => {
                        let _ = tx.send(BoardUpdate {
                            generation,
                            page_id,
                            kind: BoardUpdateKind::WatchClosed,
                        });
                        crate::terminal::wake(&wake);
                        return;
                    }
                };
                if protocol >= 24 {
                    match Client::board_watch_stream(&socket, page_id.clone(), revision) {
                        Ok(mut sub) => {
                            let Some(guard) = weak.upgrade() else {
                                return;
                            };
                            match sub.shutdown_handle() {
                                Ok(handle) => {
                                    *guard.0.lock().unwrap() = Some(handle);
                                }
                                Err(_) => {
                                    drop(guard);
                                    let _ = tx.send(BoardUpdate {
                                        generation,
                                        page_id,
                                        kind: BoardUpdateKind::WatchClosed,
                                    });
                                    crate::terminal::wake(&wake);
                                    return;
                                }
                            }
                            drop(guard);
                            while weak.upgrade().is_some() {
                                match sub.recv() {
                                    Ok(event) => {
                                        let is_refresh =
                                            matches!(event.event, BoardStreamEvent::Refresh);
                                        if tx
                                            .send(BoardUpdate {
                                                generation,
                                                page_id: page_id.clone(),
                                                kind: BoardUpdateKind::StreamEvent(event),
                                            })
                                            .is_err()
                                        {
                                            return;
                                        }
                                        crate::terminal::wake(&wake);
                                        if is_refresh {
                                            return;
                                        }
                                    }
                                    Err(_) => {
                                        if weak.upgrade().is_some() {
                                            let _ = tx.send(BoardUpdate {
                                                generation,
                                                page_id,
                                                kind: BoardUpdateKind::WatchClosed,
                                            });
                                            crate::terminal::wake(&wake);
                                        }
                                        return;
                                    }
                                }
                            }
                            return;
                        }
                        Err(err)
                            if !matches!(
                                err.kind(),
                                std::io::ErrorKind::InvalidInput
                                    | std::io::ErrorKind::InvalidData
                                    | std::io::ErrorKind::Unsupported
                            ) =>
                        {
                            let _ = tx.send(BoardUpdate {
                                generation,
                                page_id,
                                kind: BoardUpdateKind::WatchClosed,
                            });
                            crate::terminal::wake(&wake);
                            return;
                        }
                        Err(_) => {
                            // Fall through to legacy Protocol 23 `board_watch`.
                        }
                    }
                }
                // Graceful fallback for Protocol 23 daemons.
                let result = connect_board_client(&socket).and_then(|mut c| {
                    let Some(guard) = weak.upgrade() else {
                        return Err(String::new());
                    };
                    *guard.0.lock().unwrap() =
                        Some(c.shutdown_handle().map_err(|e| e.to_string())?);
                    drop(guard);
                    let change = c
                        .board_watch(page_id.clone(), revision)
                        .map_err(|e| e.to_string())?;
                    if !matches!(change, BoardChange::Refresh) {
                        return Ok(BoardUpdateKind::Live { revision, change });
                    }
                    inspector_snapshot(&mut c, page_id.clone(), None, full_history).map(
                        |snapshot| BoardUpdateKind::Snapshot {
                            viewing_archive: None,
                            result: Ok(snapshot),
                            submitted: None,
                            notice: None,
                        },
                    )
                });
                let _ = tx.send(BoardUpdate {
                    generation,
                    page_id,
                    kind: result.unwrap_or(BoardUpdateKind::WatchClosed),
                });
                crate::terminal::wake(&wake);
                return;
            }
            let result = connect_board_client(&socket).and_then(|mut c| {
                inspector_snapshot(
                    &mut c,
                    page_id.clone(),
                    viewing_archive.clone(),
                    full_history,
                )
                .map(|snapshot| BoardUpdateKind::Snapshot {
                    viewing_archive: viewing_archive.clone(),
                    result: Ok(snapshot),
                    submitted: None,
                    notice: None,
                })
            });
            let _ = tx.send(BoardUpdate {
                generation,
                page_id,
                kind: result.unwrap_or_else(|err| BoardUpdateKind::Snapshot {
                    viewing_archive,
                    result: Err(err),
                    submitted: None,
                    notice: None,
                }),
            });
            crate::terminal::wake(&wake);
        });
    }

    #[cfg(unix)]
    fn spawn_board_mutation(
        &mut self,
        submitted: Option<Box<SubmittedDraft>>,
        op: impl FnOnce(&mut Client, String, Option<u64>) -> Result<Option<String>, String>
        + Send
        + 'static,
    ) {
        let page_id = self.board_ui.page_id.clone();
        let machine_id = self.board_ui.machine_id.clone();
        if page_id.is_empty() || self.board_ui.busy || self.board_ui.viewing_archive.is_some() {
            return;
        }
        let socket = match self.resolve_board_socket(&machine_id) {
            Ok(s) => s,
            Err(msg) => {
                self.board_ui.error = Some(msg);
                return;
            }
        };
        let generation = self.board_ui.next_generation();
        let full_history = self.board_ui.full_history;
        let epoch = self.board_ui.snapshot.as_ref().map(|snap| snap.epoch);
        self.board_ui.busy = true;
        self.board_ui.error = None;
        self.board_ui.confirm_clear = false;
        self.board_ui.confirm_archive = false;
        let tx = self.board_ui.tx.clone();
        let wake = Arc::clone(&self.wake);
        std::thread::spawn(move || {
            let (notice, result, committed) = match connect_board_client(&socket) {
                Ok(mut client) => match op(&mut client, page_id.clone(), epoch) {
                    Ok(notice) => (
                        notice,
                        inspector_snapshot(&mut client, page_id.clone(), None, full_history),
                        true,
                    ),
                    Err(err) => (None, Err(err), false),
                },
                Err(err) => (None, Err(err), false),
            };
            let _ = tx.send(BoardUpdate {
                generation,
                page_id,
                kind: BoardUpdateKind::Snapshot {
                    viewing_archive: None,
                    result,
                    submitted: if committed { submitted } else { None },
                    notice,
                },
            });
            crate::terminal::wake(&wake);
        });
    }

    #[cfg(unix)]
    fn apply_board_summary_update(
        &mut self,
        clock: f64,
        tx: &mut Tx,
        seeded: bool,
        host: String,
        machine_name: String,
        entries: Vec<BoardSummaryEntry>,
    ) -> bool {
        use crate::core::notify::{BoardSignalSnapshot, NotifyEvent};

        let mut changed = false;
        let lang = self.config.appearance.language.messages();
        let next_ids: HashSet<String> = entries.iter().map(|e| e.board_id.clone()).collect();
        let prev_ids = self.board_ui.host_boards.remove(&host).unwrap_or_default();

        // Any board that disappeared from this host's summary list gets cleared cleanly.
        for vanished in prev_ids.difference(&next_ids) {
            self.board_ui.summary_entries.remove(vanished);
            if self.config.page(vanished).is_some() {
                if self.notify_core.needs_board_observe(vanished, 0, 0, 0, 0) {
                    let workspace_label = self
                        .config
                        .page(vanished)
                        .map(|p| p.display_name(lang).to_owned())
                        .unwrap_or_else(|| vanished.clone());
                    let actions = self.notify_core.step_unified(
                        NotifyEvent::BoardObserved(BoardSignalSnapshot {
                            page_id: vanished.clone(),
                            workspace_label,
                            machine_name: machine_name.clone(),
                            human_unread: 0,
                            latest_human_seq: 0,
                            unpicked_count: 0,
                            epoch: 0,
                        }),
                        clock,
                    );
                    changed |= self.apply_notify_actions(actions, Some(tx));
                }
            } else {
                let actions = self
                    .notify_core
                    .step_unified(NotifyEvent::BoardRemoved(vanished.clone()), clock);
                changed |= self.apply_notify_actions(actions, Some(tx));
            }
        }

        let mut actions = Vec::new();
        for entry in entries {
            let board_id = entry.board_id.clone();
            let prev_entry = self
                .board_ui
                .summary_entries
                .insert(board_id.clone(), entry.clone());
            if prev_entry.as_ref() != Some(&entry) {
                changed = true;
            }
            let Some(page) = self.config.page(&board_id) else {
                continue;
            };
            let workspace_label = page.display_name(lang).to_owned();
            let resolved_machine = self
                .config
                .machine(&page.machine_id)
                .map(|m| m.display_name(lang).to_owned())
                .unwrap_or_else(|| machine_name.clone());
            let snap = BoardSignalSnapshot {
                page_id: board_id.clone(),
                workspace_label,
                machine_name: resolved_machine,
                human_unread: entry.human_unread,
                latest_human_seq: entry.latest_human_seq,
                unpicked_count: entry.unpicked_count,
                epoch: entry.epoch,
            };
            if seeded {
                actions.extend(
                    self.notify_core
                        .step_unified(NotifyEvent::BoardSeeded(snap), clock),
                );
            } else if self.notify_core.needs_board_observe(
                &board_id,
                entry.epoch,
                entry.latest_human_seq,
                entry.human_unread,
                entry.unpicked_count,
            ) {
                actions.extend(
                    self.notify_core
                        .step_unified(NotifyEvent::BoardObserved(snap), clock),
                );
            }
        }
        self.board_ui.host_boards.insert(host, next_ids);
        if !actions.is_empty() {
            let _ = self.apply_notify_actions(actions, Some(tx));
            changed = true;
        }
        changed
    }

    pub(crate) fn poll_board(&mut self, clock: f64, tx: &mut Tx) -> bool {
        #[cfg(not(unix))]
        {
            let _ = (clock, tx);
            false
        }
        #[cfg(unix)]
        {
            let mut changed = false;

            // 1. Drain host-level BoardWatchSummary updates into NotifyCore.
            let mut summary_updates = Vec::new();
            while let Ok(update) = self.board_ui.summary_rx.try_recv() {
                summary_updates.push(update);
            }
            for update in summary_updates {
                match update {
                    SummaryUpdate::Seeded {
                        host,
                        machine_name,
                        entries,
                    } => {
                        changed |= self.apply_board_summary_update(
                            clock,
                            tx,
                            true,
                            host,
                            machine_name,
                            entries,
                        );
                    }
                    SummaryUpdate::Observed {
                        host,
                        machine_name,
                        entries,
                    } => {
                        changed |= self.apply_board_summary_update(
                            clock,
                            tx,
                            false,
                            host,
                            machine_name,
                            entries,
                        );
                    }
                }
            }

            // 2. Keep the active workspace's live board stream alive whenever Board Mode is
            //    enabled (even while viewing a Terminal Tab) so terminal `@handle` & linkage
            //    dots stay live with zero polling.
            let active_target = if self.machine_home.is_none()
                && self.workspace_blackboard_enabled(&self.config.active_page_id)
            {
                self.config
                    .page(&self.config.active_page_id)
                    .map(|p| (p.id.clone(), p.machine_id.clone()))
            } else {
                None
            };
            let keep_live = active_target.is_some();
            if let Some((ref target_page, ref target_machine)) = active_target {
                if self.board_ui.page_id != *target_page
                    || self.board_ui.machine_id != *target_machine
                {
                    // Preserve synthetic fixture snapshots that explicitly clear `page_id`.
                    if !self.board_ui.page_id.is_empty() || self.board_ui.snapshot.is_none() {
                        self.reset_board_inspector(target_page, target_machine);
                        self.fetch_board_snapshot(None, None);
                        changed = true;
                    }
                } else if self.board_ui.snapshot.is_none()
                    && !self.board_ui.loading
                    && !self.board_ui.busy
                    && self.board_ui.error.is_none()
                    && self.board_ui.retry_at.is_none_or(|at| clock >= at)
                {
                    self.fetch_board_snapshot(None, None);
                }
            } else {
                self.board_ui.cancel_watch();
            }

            // 3. Drain active-board stream & mutation updates.
            let mut needs_refresh = false;
            while let Ok(update) = self.board_ui.rx.try_recv() {
                match update.kind {
                    BoardUpdateKind::Renamed {
                        tab_id,
                        session_id,
                        handle,
                        result,
                    } => {
                        // A user can switch workspaces or rebuild a terminal before
                        // its reply. Only the original physical PTY can commit the edit.
                        if !self.board_ui.pending_renames.remove(&session_id)
                            || !self.session(tab_id).is_some_and(|s| {
                                s.page_id == update.page_id && s.daemon_id() == Some(session_id)
                            })
                        {
                            continue;
                        }
                        match result {
                            Ok(()) => self.apply_terminal_handle_edit(tab_id, handle),
                            Err(reason) => self.inform(tr!("board.renameFailed", reason = reason)),
                        }
                        changed = true;
                    }
                    BoardUpdateKind::Snapshot {
                        viewing_archive,
                        result,
                        submitted,
                        notice,
                    } => {
                        if update.generation != self.board_ui.generation
                            || update.page_id != self.board_ui.page_id
                        {
                            continue;
                        }
                        changed = true;
                        let was_watch = self.board_ui.watch.take().is_some();
                        self.board_ui.loading = false;
                        let was_mutation = std::mem::take(&mut self.board_ui.busy);
                        // A committed send stays committed even if refreshing afterwards fails.
                        if let Some(sent) = submitted {
                            sent.clear_if_current(&mut self.board_ui);
                        }
                        match result {
                            Ok(snapshot) => {
                                self.board_ui.retry_count = 0;
                                self.board_ui.retry_at = None;
                                self.board_ui.install_snapshot(*snapshot, viewing_archive);
                                self.board_ui.error = None;
                                if let Some(seq) = self.board_ui.pending_jump.take() {
                                    self.board_jump_to(seq, tx);
                                }
                                if let Some(msg) = notice {
                                    self.acknowledge(msg);
                                }
                            }
                            Err(err) => {
                                self.board_ui.pending_jump = None;
                                if was_watch {
                                    self.board_ui.back_off(clock);
                                } else if was_mutation {
                                    // A rejected edit must not disarm live updates.
                                    self.warn(err);
                                } else {
                                    self.board_ui.full_history = false;
                                    self.board_ui.through = None;
                                    if self.viewing_board() {
                                        self.board_ui.error = Some(err);
                                    } else {
                                        self.board_ui.back_off(clock);
                                    }
                                }
                            }
                        }
                    }
                    BoardUpdateKind::StreamEvent(event) => {
                        if update.page_id == self.board_ui.page_id
                            && update.generation == self.board_ui.generation
                            && keep_live
                        {
                            self.board_ui.retry_count = 0;
                            if self.board_ui.apply_stream_event(event) {
                                changed = true;
                            } else {
                                self.board_ui.watch = None;
                                needs_refresh = true;
                            }
                        }
                    }
                    BoardUpdateKind::Live { revision, change } => {
                        if update.page_id == self.board_ui.page_id
                            && update.generation == self.board_ui.generation
                            && keep_live
                        {
                            self.board_ui.watch = None;
                            self.board_ui.retry_count = 0;
                            self.board_ui.apply_live_change(revision, change);
                            changed = true;
                        }
                    }
                    BoardUpdateKind::WatchClosed => {
                        if update.page_id == self.board_ui.page_id
                            && update.generation == self.board_ui.generation
                            && keep_live
                        {
                            self.board_ui.watch = None;
                            self.board_ui.back_off(clock);
                            changed = true;
                        }
                    }
                    BoardUpdateKind::Acked { seqs, result } => {
                        if update.page_id != self.board_ui.page_id {
                            continue;
                        }
                        for &seq in &seqs {
                            self.board_ui.pending_acks.remove(&seq);
                        }
                        changed = true;
                        match result {
                            Err(err) => {
                                for &seq in &seqs {
                                    self.board_ui.inbox_session_acked.remove(&seq);
                                }
                                self.warn(err);
                            }
                            Ok(()) => {
                                if let Some(snap) = self.board_ui.snapshot.as_mut() {
                                    for &seq in &seqs {
                                        if let Ok(index) =
                                            snap.messages.binary_search_by_key(&seq, |m| m.seq)
                                        {
                                            let msg = &mut snap.messages[index];
                                            if msg.unread_for("human") {
                                                msg.read_by.push("human".into());
                                                if let Some(unread) = &mut snap.human_unread {
                                                    *unread = unread.saturating_sub(1);
                                                }
                                            }
                                        }
                                    }
                                    BoardPanelState::reconcile_human_unread(snap);
                                }
                                if self.board_ui.watch.is_none() {
                                    self.refresh_workspace_board();
                                }
                            }
                        }
                    }
                    BoardUpdateKind::ExportFile { result } => {
                        changed = true;
                        match result {
                            Ok(path) => {
                                let display = path
                                    .file_name()
                                    .and_then(|n| n.to_str())
                                    .map(str::to_owned)
                                    .unwrap_or_else(|| path.display().to_string());
                                self.acknowledge(tr!("board.exportedNotice", name = display));
                            }
                            Err(err) => {
                                self.board_ui.error = Some(err);
                            }
                        }
                    }
                    BoardUpdateKind::CopyMarkdown { result } => {
                        if update.page_id != self.board_ui.page_id {
                            continue;
                        }
                        changed = true;
                        match result {
                            Ok(markdown) => {
                                tx.copy(markdown);
                                self.acknowledge(tr!("board.copiedMarkdown"));
                            }
                            Err(err) => {
                                self.board_ui.error = Some(err);
                            }
                        }
                    }
                }
            }
            if needs_refresh && !self.board_ui.busy && self.board_ui.viewing_archive.is_none() {
                self.fetch_board_snapshot(None, None);
            }
            if keep_live
                && !self.board_ui.page_id.is_empty()
                && self.board_ui.watch.is_none()
                && self.board_ui.retry_at.is_none_or(|at| clock >= at)
                && !self.board_ui.busy
                && !self.board_ui.loading
                && self.board_ui.error.is_none()
                && self.board_ui.viewing_archive.is_none()
                && let Some(revision) = self.board_ui.snapshot.as_ref().map(|s| s.live_revision)
            {
                self.fetch_board_snapshot(None, Some(revision));
                if self.board_ui.watch.is_none() {
                    // The host itself may still be reconnecting.
                    self.board_ui.error = None;
                    self.board_ui.back_off(clock);
                }
            }
            crate::app::wake::set_deadline(
                tx,
                crate::app::wake::BOARD_RECONNECT,
                self.board_ui.retry_at,
            );
            changed
        }
    }

    /// Human-first default visibility: posts directed to `@human`, posts authored by
    /// the human, and short agent updates render in full without extra clicking; only
    /// verbose agent-to-agent / `@all` walls of text fold by default.
    #[cfg(unix)]
    pub(crate) fn board_message_default_expanded(
        msg: &retty_daemon::BoardMessageView,
        unread_for_human: bool,
    ) -> bool {
        if unread_for_human || msg.in_inbox("human") || msg.from.eq_ignore_ascii_case("human") {
            return true;
        }
        match msg.body.as_deref().map(str::trim) {
            None | Some("") => true,
            Some(body) => body.len() <= 360 && body.lines().count() <= 8,
        }
    }

    #[cfg(unix)]
    pub(crate) fn board_message_expanded(
        &self,
        msg: &retty_daemon::BoardMessageView,
        unread_for_human: bool,
    ) -> bool {
        Self::board_message_default_expanded(msg, unread_for_human)
            ^ self.board_ui.toggled_messages.contains(&msg.seq)
    }

    #[cfg(unix)]
    pub(crate) fn board_set_message_expanded(&mut self, seq: u64, want_expanded: bool) {
        let default = self
            .board_ui
            .snapshot
            .as_ref()
            .and_then(|snap| {
                let msg = snap.messages.iter().find(|m| m.seq == seq)?;
                let unread = snap.archive.is_none()
                    && snap.human_unread.is_some()
                    && msg.unread_for("human");
                Some(Self::board_message_default_expanded(msg, unread))
            })
            .unwrap_or(false);
        if want_expanded == default {
            self.board_ui.toggled_messages.remove(&seq);
        } else {
            self.board_ui.toggled_messages.insert(seq);
        }
    }

    #[cfg(unix)]
    pub(crate) fn board_toggle_message(&mut self, seq: u64) {
        if !self.board_ui.toggled_messages.remove(&seq) {
            self.board_ui.toggled_messages.insert(seq);
        }
    }

    // Human read receipts are explicit: expanding a post only reveals its body,
    // and only clicking "Mark read" / "Mark all read" tells agents the human has finished reading.
    #[cfg(unix)]
    pub(crate) fn board_ack_message(&mut self, seq: u64) {
        self.board_ack_messages(vec![seq]);
    }

    #[cfg(unix)]
    pub(crate) fn board_ack_all_inbox(&mut self) {
        let Some(snap) = &self.board_ui.snapshot else {
            return;
        };
        if snap.archive.is_some() {
            return;
        }
        let seqs: Vec<u64> = snap
            .messages
            .iter()
            .filter(|m| m.unread_for("human"))
            .map(|m| m.seq)
            .collect();
        if seqs.is_empty() {
            if snap.total_messages > snap.messages.len() {
                self.board_load_history();
            }
            return;
        }
        self.board_ack_messages(seqs);
    }

    #[cfg(unix)]
    fn board_ack_messages(&mut self, requested: Vec<u64>) {
        let Some(snap) = &self.board_ui.snapshot else {
            return;
        };
        if snap.archive.is_some() {
            return;
        }
        let mut seqs = Vec::new();
        for seq in requested {
            if snap
                .messages
                .iter()
                .any(|m| m.seq == seq && m.unread_for("human"))
                && self.board_ui.pending_acks.insert(seq)
            {
                seqs.push(seq);
            }
        }
        if seqs.is_empty() {
            return;
        }
        if self.board_ui.section == BoardSection::Inbox {
            for &seq in &seqs {
                self.board_ui.inbox_session_acked.insert(seq);
            }
        }
        let Ok(socket) = self.resolve_board_socket(&self.board_ui.machine_id) else {
            for &seq in &seqs {
                self.board_ui.pending_acks.remove(&seq);
                self.board_ui.inbox_session_acked.remove(&seq);
            }
            return;
        };
        let epoch = snap.epoch;
        let page_id = self.board_ui.page_id.clone();
        let generation = self.board_ui.generation;
        let tx = self.board_ui.tx.clone();
        let wake = Arc::clone(&self.wake);
        std::thread::spawn(move || {
            let result = connect_board_client(&socket).and_then(|mut client| {
                client
                    .board_ack(page_id.clone(), "human".into(), epoch, seqs.clone())
                    .map(|_| ())
                    .map_err(|e| e.to_string())
            });
            let _ = tx.send(BoardUpdate {
                generation,
                page_id,
                kind: BoardUpdateKind::Acked { seqs, result },
            });
            crate::terminal::wake(&wake);
        });
    }

    #[cfg(unix)]
    pub(crate) fn board_set_inbox_show_all(&mut self, show_all: bool) {
        self.board_ui.inbox_show_all = show_all;
        self.board_ui.inbox_session_acked.clear();
        self.board_ui.through = None;
    }

    #[cfg(unix)]
    pub(crate) fn board_load_history(&mut self) {
        if !self.board_ui.full_history
            && !self.board_ui.busy
            && self.board_ui.viewing_archive.is_none()
            && self
                .board_ui
                .snapshot
                .as_ref()
                .is_some_and(|s| s.total_messages > s.messages.len())
        {
            self.board_ui.full_history = true;
            self.fetch_workspace_board(None);
        }
    }

    #[cfg(unix)]
    pub(crate) fn board_select_section(&mut self, section: BoardSection) {
        self.board_ui.remove_task_rev = None;
        self.board_ui.section = section;
        self.board_ui.inbox_session_acked.clear();
        self.board_ui.through = None;
        self.board_ui.pending_jump = None;
        if section == BoardSection::Inbox {
            self.board_ui.inbox_show_all = false;
            self.board_load_history();
        }
        self.board_ui.participant = None;
        self.board_ui.confirm_clear = false;
        self.board_ui.confirm_archive = false;
    }

    #[cfg(unix)]
    pub(crate) fn board_filter_member(&mut self, handle: &str) {
        self.board_select_section(BoardSection::Discussion);
        self.board_ui.participant = Some(handle.to_owned());
        self.board_load_history();
    }

    #[cfg(unix)]
    pub(crate) fn board_jump_to(&mut self, seq: u64, tx: &mut Tx) {
        if let Some((pos, len)) = self.board_ui.snapshot.as_ref().and_then(|s| {
            s.messages
                .iter()
                .position(|m| m.seq == seq)
                .map(|pos| (pos, s.messages.len()))
        }) {
            self.board_select_section(BoardSection::Discussion);
            let dist_from_end = len.saturating_sub(1).saturating_sub(pos);
            if dist_from_end >= BOARD_PAGE_SIZE {
                let pages_back = dist_from_end / BOARD_PAGE_SIZE;
                let end_idx = len.saturating_sub(pages_back * BOARD_PAGE_SIZE);
                self.board_ui.through = end_idx
                    .checked_sub(1)
                    .and_then(|idx| self.board_ui.snapshot.as_ref()?.messages.get(idx))
                    .map(|m| m.seq);
            }
            self.board_set_message_expanded(seq, true);
            tx.scroll_into_view(format!("board-msg-toggle-{seq}"));
        } else if !self.board_ui.busy
            && self.board_ui.viewing_archive.is_none()
            && self
                .board_ui
                .snapshot
                .as_ref()
                .is_some_and(|s| s.total_messages > s.messages.len())
        {
            self.board_ui.pending_jump = Some(seq);
            self.board_load_history();
        } else {
            self.acknowledge(tr!("board.refMissing"));
        }
    }

    #[cfg(unix)]
    pub(crate) fn board_page_through(&mut self, seq: Option<u64>) {
        self.board_ui.through = seq;
        if seq.is_some() {
            self.board_load_history();
        }
    }

    #[cfg(unix)]
    pub(crate) fn board_reply_to(&mut self, seq: u64, from: &str) {
        let board = &mut self.board_ui;
        board.reply_to = Some(seq);
        let target = board.snapshot.as_ref().and_then(|snap| {
            let msg = snap.messages.iter().find(|m| m.seq == seq)?;
            let current_name = |id: &str| {
                snap.members
                    .iter()
                    .find(|m| m.session_id.as_deref() == Some(id))
                    .map(|m| m.handle.as_str())
            };
            if msg.from.eq_ignore_ascii_case("human") {
                return Some(
                    msg.to
                        .iter()
                        .map(|name| {
                            msg.recipient_sessions
                                .get(name)
                                .and_then(|id| current_name(&id.to_string()))
                                .unwrap_or(name)
                        })
                        .collect::<Vec<_>>()
                        .join(","),
                );
            }
            msg.session_id
                .as_deref()
                .and_then(current_name)
                .map(str::to_owned)
        });
        board.composer_to = edit(target.unwrap_or_else(|| from.to_owned()));
    }

    #[cfg(unix)]
    pub(crate) fn board_clear_reply(&mut self) {
        // Removing a reference must not turn a targeted draft into a broadcast.
        self.board_ui.reply_to = None;
    }

    #[cfg(unix)]
    pub(crate) fn board_set_recipient(&mut self, target: &str) {
        self.board_ui.reply_to = None;
        self.board_ui.composer_to = edit(target.trim().trim_start_matches('@'));
    }

    /// Notification choices are independent of the reply link. Removing
    /// the last mention must never widen the audience to all agents.
    #[cfg(unix)]
    pub(crate) fn board_toggle_recipient(&mut self, target: &str) {
        let clean = target.trim().trim_start_matches('@');
        if clean.is_empty() {
            self.board_ui.composer_to = edit("");
            return;
        }
        let mut selected: Vec<String> = self
            .board_ui
            .composer_to
            .text
            .split(',')
            .filter_map(|raw| retty_daemon::normalize_handle_token(raw).ok())
            .collect();
        if selected.iter().any(|name| name.eq_ignore_ascii_case(clean)) {
            selected.retain(|name| !name.eq_ignore_ascii_case(clean));
        } else if clean.eq_ignore_ascii_case("all") {
            selected = vec!["all".to_owned()];
        } else {
            selected.retain(|name| name != "all");
            selected.push(clean.to_owned());
        }
        self.board_ui.composer_to = edit(selected.join(","));
    }

    #[cfg(unix)]
    pub(crate) fn board_toggle_compose_extras(&mut self) {
        self.board_ui.compose_extras_open = !self.board_ui.compose_extras_open;
    }

    #[cfg(unix)]
    pub(crate) fn workspace_terminal_handles(
        &self,
        page_id: &str,
        members: &[BoardMember],
    ) -> Vec<String> {
        let Some(view) = self.pages.get(page_id) else {
            return Vec::new();
        };
        let mut seen = HashSet::new();
        let mut out = Vec::new();
        for &tab_id in &view.tabs {
            if let Some(id) = self.session(tab_id).and_then(|t| t.daemon_id()) {
                let id = id.to_string();
                if members.iter().any(|m| m.session_id.as_deref() == Some(&id)) {
                    continue;
                }
            }
            if let Some(handle) = view
                .tab_meta
                .get(&tab_id)
                .and_then(|meta| meta.handle.as_deref())
                .map(str::trim)
                .filter(|h| !h.is_empty())
                && seen.insert(handle.to_ascii_lowercase())
            {
                out.push(handle.to_owned());
            }
        }
        out
    }

    /// Returns false only for a terminal without a daemon identity. Hosted
    /// terminals commit to local metadata after the holder accepts the name.
    pub(crate) fn sync_terminal_handle_to_daemon(&mut self, id: usize, handle: &str) -> bool {
        #[cfg(not(unix))]
        {
            let _ = (id, handle);
            false
        }
        #[cfg(unix)]
        {
            let Some(session) = self.session(id) else {
                return false;
            };
            let Some(session_id) = session.daemon_id() else {
                return false;
            };
            let page_id = session.page_id.clone();
            let Some(page) = self.config.page(&page_id) else {
                self.inform(tr!("machine.missing"));
                return true;
            };
            let socket = match self.resolve_board_socket(&page.machine_id) {
                Ok(socket) => socket,
                Err(msg) => {
                    self.inform(msg);
                    return true;
                }
            };
            if !self.board_ui.pending_renames.insert(session_id) {
                self.inform(tr!("board.renamePending"));
                return true;
            }
            let handle = handle.to_owned();
            let tx = self.board_ui.tx.clone();
            let wake = Arc::clone(&self.wake);
            let generation = self.board_ui.generation;
            std::thread::spawn(move || {
                let result = connect_board_client(&socket).and_then(|mut client| {
                    client
                        .board_control(
                            page_id.clone(),
                            set_handle_control_op(session_id.to_string(), handle.clone()),
                        )
                        .map(|_| ())
                        .map_err(|e| e.to_string())
                });
                let _ = tx.send(BoardUpdate {
                    generation,
                    page_id,
                    kind: BoardUpdateKind::Renamed {
                        tab_id: id,
                        session_id,
                        handle,
                        result,
                    },
                });
                crate::terminal::wake(&wake);
            });
            true
        }
    }
}

#[cfg(unix)]
impl AppState {
    pub(crate) fn board_composer_to_field(&mut self) -> &mut TextEdit {
        &mut self.board_ui.composer_to
    }

    pub(crate) fn board_composer_body_field(&mut self) -> &mut TextEdit {
        &mut self.board_ui.composer_body
    }

    pub(crate) fn board_composer_refs_field(&mut self) -> &mut TextEdit {
        &mut self.board_ui.composer_refs
    }

    pub(crate) fn board_task_body_field(&mut self) -> &mut TextEdit {
        &mut self
            .board_ui
            .task_draft
            .get_or_insert_with(Default::default)
            .body
    }

    pub(crate) fn board_task_to_field(&mut self) -> &mut TextEdit {
        &mut self
            .board_ui
            .task_draft
            .get_or_insert_with(Default::default)
            .to
    }

    pub(crate) fn board_edit_task(&mut self) {
        self.board_select_section(BoardSection::Task);
        self.board_ui.task_preview = false;
        let Some(snapshot) = self.board_ui.snapshot.as_ref() else {
            return;
        };
        let current = snapshot.task.as_ref();
        self.board_ui.task_draft = Some(BoardTaskDraft {
            body: edit(current.map_or("", |task| task.body.as_str())),
            locked: current.is_some_and(|task| task.locked),
            expect_rev: current.map_or(0, |task| task.rev),
            epoch: snapshot.epoch,
            ..Default::default()
        });
    }

    pub(crate) fn board_open_task(&mut self, tx: &mut Tx) {
        self.board_select_section(BoardSection::Task);
        if self.board_ui.task_draft.is_none()
            && self
                .board_ui
                .snapshot
                .as_ref()
                .is_some_and(|snap| snap.task.is_none())
        {
            self.board_edit_task();
        }
        if self.board_ui.task_draft.is_some() {
            tx.focus("board-task-body", false);
        }
    }

    pub(crate) fn board_cancel_task_edit(&mut self) {
        self.board_ui.task_draft = None;
        if self
            .board_ui
            .snapshot
            .as_ref()
            .is_none_or(|snap| snap.task.is_none())
        {
            self.board_select_section(BoardSection::Discussion);
        }
    }

    pub(crate) fn board_choose_assignee(&mut self, name: &str) {
        let field = self.board_task_to_field();
        *field = edit(if field.text.eq_ignore_ascii_case(name) {
            ""
        } else {
            name
        });
    }

    pub(crate) fn board_save_task(&mut self) {
        let Some(draft) = self.board_ui.task_draft.as_ref() else {
            return;
        };
        let body = draft.body.text.trim().to_owned();
        if body.is_empty() {
            self.warn(tr!("board.emptyTask"));
            return;
        }
        let to = if draft.to.text.trim().is_empty() {
            Vec::new()
        } else {
            let Ok(names) = draft
                .to
                .text
                .split(',')
                .map(retty_daemon::normalize_handle_token)
                .collect::<Result<Vec<_>, _>>()
            else {
                self.warn(tr!("board.invalidRecipient"));
                return;
            };
            names
        };
        let draft_epoch = draft.epoch;
        let submitted = Box::new(SubmittedDraft::Task {
            body: draft.body.text.clone(),
            to: draft.to.text.clone(),
            locked: draft.locked,
            expect_rev: draft.expect_rev,
            epoch: draft_epoch,
        });
        let task = BoardTaskOp {
            actor: "human".to_owned(),
            session_id: None,
            expect_rev: Some(draft.expect_rev),
            to,
            body: Some(body),
            lock: Some(draft.locked),
            remove: false,
            force: false,
        };
        self.spawn_board_mutation(Some(submitted), move |client, board_id, _| {
            let result = client
                .board_task_at(board_id, Some(draft_epoch), task)
                .map_err(|e| e.to_string())?;
            Ok(
                recipient_notice(result.unknown_recipients, result.not_waiting_recipients).or_else(
                    || {
                        Some(
                            if result.posted_seq.is_some() {
                                tr!("board.taskSent")
                            } else {
                                tr!("board.taskSaved")
                            }
                            .to_owned(),
                        )
                    },
                ),
            )
        });
    }

    pub(crate) fn board_remove_task(&mut self) {
        let Some(rev) = self.board_ui.remove_task_rev.take() else {
            return;
        };
        self.spawn_board_mutation(None, move |client, board_id, epoch| {
            client
                .board_task_at(
                    board_id,
                    epoch,
                    BoardTaskOp {
                        remove: true,
                        to: Vec::new(),
                        body: None,
                        actor: "human".to_owned(),
                        session_id: None,
                        expect_rev: Some(rev),
                        lock: None,
                        force: false,
                    },
                )
                .map(|_| None)
                .map_err(|e| e.to_string())
        });
    }

    pub(crate) fn board_post_message(&mut self) {
        let body = self.board_ui.composer_body.text.trim().to_owned();
        let Some(summary) = derive_ui_summary(&body) else {
            self.board_ui.error = Some(tr!("board.emptyMessage").to_owned());
            return;
        };
        let targets = self
            .board_ui
            .composer_to
            .text
            .split(',')
            .filter(|s| !s.trim().is_empty())
            .map(retty_daemon::normalize_handle_token)
            .collect::<Result<Vec<_>, _>>();
        let Ok(to) = targets else {
            self.board_ui.error = Some(tr!("board.invalidRecipient").to_owned());
            return;
        };
        if to.is_empty() && !self.board_ui.composer_to.text.trim().is_empty() {
            self.board_ui.error = Some(tr!("board.invalidRecipient").to_owned());
            return;
        }
        let reply_to = self.board_ui.reply_to;
        let refs = self
            .board_ui
            .composer_refs
            .text
            .lines()
            .map(str::trim)
            .filter(|line| !line.is_empty())
            .map(str::to_owned)
            .collect();
        let submitted = Box::new(SubmittedDraft::Post {
            body: self.board_ui.composer_body.text.clone(),
            refs: self.board_ui.composer_refs.text.clone(),
            to: self.board_ui.composer_to.text.clone(),
            reply_to,
        });
        self.spawn_board_mutation(Some(submitted), move |client, board_id, epoch| {
            client
                .board_post_at(
                    board_id,
                    epoch,
                    BoardPostRequest {
                        from: "human".to_owned(),
                        session_id: None,
                        to,
                        reply_to,
                        refs,
                        summary,
                        body,
                    },
                )
                .map(|sent| recipient_notice(sent.unknown_recipients, sent.not_waiting_recipients))
                .map_err(|e| e.to_string())
        });
    }

    pub(crate) fn board_delete_message(&mut self, seq: u64) {
        self.board_ui.toggled_messages.remove(&seq);
        self.spawn_board_mutation(None, move |client, board_id, epoch| {
            client
                .board_control_at(
                    board_id,
                    epoch,
                    BoardControlOp {
                        action: BoardControlAction::DeleteMessage { seq },
                        actor: "human".to_owned(),
                        session_id: None,
                        reason: None,
                    },
                )
                .map(|_| None)
                .map_err(|e| e.to_string())
        });
    }

    pub(crate) fn board_control_action(&mut self, action: BoardControlAction) {
        let is_archive = matches!(action, BoardControlAction::Archive { .. });
        let is_delete_archive = matches!(action, BoardControlAction::DeleteArchive { .. });
        self.spawn_board_mutation(None, move |client, board_id, epoch| {
            let res = client
                .board_control_at(
                    board_id,
                    epoch,
                    BoardControlOp {
                        action,
                        actor: "human".to_owned(),
                        session_id: None,
                        reason: None,
                    },
                )
                .map_err(|e| e.to_string())?;
            let notice = if is_archive {
                res.archived_id
                    .map(|id| tr!("board.archivedNotice", id = id))
            } else if is_delete_archive {
                Some(tr!("board.archiveDeleted").to_owned())
            } else {
                None
            };
            Ok(notice)
        });
    }

    pub(crate) fn board_request_clear(&mut self) {
        self.board_ui.confirm_clear = true;
        self.board_ui.confirm_archive = false;
    }

    pub(crate) fn board_cancel_clear(&mut self) {
        self.board_ui.confirm_clear = false;
    }

    pub(crate) fn board_confirm_clear(&mut self) {
        self.board_control_action(BoardControlAction::Clear { keep_locked: false });
    }

    pub(crate) fn board_request_archive(&mut self) {
        self.board_ui.confirm_archive = true;
        self.board_ui.confirm_clear = false;
        self.board_ui.archive_label = edit("");
    }

    pub(crate) fn board_cancel_archive(&mut self) {
        self.board_ui.confirm_archive = false;
    }

    pub(crate) fn board_archive_label_field(&mut self) -> &mut TextEdit {
        &mut self.board_ui.archive_label
    }

    pub(crate) fn board_toggle_archive_keep_locked(&mut self) {
        self.board_ui.archive_keep_locked = !self.board_ui.archive_keep_locked;
    }

    pub(crate) fn board_confirm_archive(&mut self) {
        let label = {
            let raw = self.board_ui.archive_label.text.trim();
            (!raw.is_empty()).then(|| raw.to_owned())
        };
        let keep_locked = self.board_ui.archive_keep_locked;
        self.board_control_action(BoardControlAction::Archive { label, keep_locked });
    }

    pub(crate) fn board_open_archive(&mut self, archive_id: String) {
        if self.board_ui.busy {
            return;
        }
        self.board_ui.confirm_clear = false;
        self.board_ui.confirm_archive = false;
        self.board_ui.remove_task_rev = None;
        self.board_ui.toggled_messages.clear();
        self.board_ui.pending_jump = None;
        self.fetch_workspace_board(Some(archive_id));
    }

    pub(crate) fn board_close_archive(&mut self) {
        if self.board_ui.busy {
            return;
        }
        self.board_ui.toggled_messages.clear();
        self.fetch_workspace_board(None);
    }

    pub(crate) fn board_delete_archive(&mut self, archive_id: String) {
        self.board_control_action(BoardControlAction::DeleteArchive {
            archive: archive_id,
        });
    }

    pub(crate) fn board_export_filename(&self, archive: Option<&str>) -> String {
        let raw_name = self
            .config
            .page(&self.board_ui.page_id)
            .map(|p| p.name.as_str())
            .filter(|s| !s.trim().is_empty())
            .unwrap_or(self.board_ui.page_id.as_str());
        let slug: String = raw_name
            .chars()
            .map(|c| {
                if c.is_ascii_alphanumeric() || matches!(c, '_' | '-') {
                    c
                } else {
                    '-'
                }
            })
            .take(36)
            .collect();
        let slug = slug.trim_matches('-');
        let prefix = if slug.is_empty() { "workspace" } else { slug };
        match archive {
            Some(id) => format!("{prefix}-{id}.md"),
            None => format!("{prefix}-blackboard.md"),
        }
    }

    pub(crate) fn board_export_markdown(
        &mut self,
        target: std::path::PathBuf,
        archive: Option<String>,
    ) {
        let page_id = self.board_ui.page_id.clone();
        let machine_id = self.board_ui.machine_id.clone();
        if page_id.is_empty() {
            return;
        }
        let socket = match self.resolve_board_socket(&machine_id) {
            Ok(s) => s,
            Err(msg) => {
                self.board_ui.error = Some(msg);
                return;
            }
        };
        let generation = self.board_ui.generation;
        let tx = self.board_ui.tx.clone();
        let wake = Arc::clone(&self.wake);
        std::thread::spawn(move || {
            let result = connect_board_client(&socket)
                .and_then(|mut c| {
                    c.board_export_snapshot(page_id.clone(), archive)
                        .map_err(|e| e.to_string())
                })
                .and_then(|snap| {
                    let md = render_board_markdown(&snap);
                    write_export_markdown(&target, &md)?;
                    Ok(target)
                });
            let _ = tx.send(BoardUpdate {
                generation,
                page_id,
                kind: BoardUpdateKind::ExportFile { result },
            });
            crate::terminal::wake(&wake);
        });
    }

    pub(crate) fn board_copy_markdown(&mut self, archive: Option<String>) {
        let page_id = self.board_ui.page_id.clone();
        let machine_id = self.board_ui.machine_id.clone();
        if page_id.is_empty() {
            return;
        }
        let socket = match self.resolve_board_socket(&machine_id) {
            Ok(s) => s,
            Err(msg) => {
                self.board_ui.error = Some(msg);
                return;
            }
        };
        let generation = self.board_ui.generation;
        let tx = self.board_ui.tx.clone();
        let wake = Arc::clone(&self.wake);
        std::thread::spawn(move || {
            let result = connect_board_client(&socket)
                .and_then(|mut c| {
                    c.board_export_snapshot(page_id.clone(), archive)
                        .map_err(|e| e.to_string())
                })
                .map(|snap| render_board_markdown(&snap));
            let _ = tx.send(BoardUpdate {
                generation,
                page_id,
                kind: BoardUpdateKind::CopyMarkdown { result },
            });
            crate::terminal::wake(&wake);
        });
    }
}
