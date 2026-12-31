//! Desktop Shell adapter for the Workspace Blackboard inspector tab.
//!
//! All daemon I/O runs off the UI thread with monotonic generation guards so stale
//! responses from previously inspected workspaces are silently discarded.

use std::collections::HashSet;
#[cfg(unix)]
use std::path::PathBuf;
#[cfg(unix)]
use std::sync::{Arc, mpsc};

#[cfg(unix)]
use retty_daemon::{
    BoardControlAction, BoardControlOp, BoardExportMode, BoardPinOp, BoardPostRequest,
    BoardSnapshot, Client, MessageKind, render_board_markdown,
};
use rune::{TextEdit, Tx};

use crate::app::AppState;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) enum WorkspaceInspectorTab {
    #[default]
    Settings,
    Blackboard,
}

#[derive(Clone, Debug)]
pub(crate) struct BoardPinDraft {
    pub is_new: bool,
    pub key: TextEdit,
    pub body: TextEdit,
    pub locked: bool,
    pub expect_rev: Option<u64>,
}

#[cfg(unix)]
enum BoardUpdateKind {
    Snapshot {
        viewing_archive: Option<String>,
        result: Result<Box<BoardSnapshot>, String>,
        submitted_body: Option<String>,
        clear_pin_draft: bool,
        notice: Option<String>,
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
    pub tab: WorkspaceInspectorTab,
    pub page_id: String,
    pub machine_id: String,
    pub generation: u64,
    pub loading: bool,
    pub busy: bool,
    pub error: Option<String>,
    #[cfg(unix)]
    pub snapshot: Option<BoardSnapshot>,
    pub viewing_archive: Option<String>,
    pub expanded_messages: HashSet<u64>,
    pub pin_draft: Option<BoardPinDraft>,
    pub composer_to: TextEdit,
    #[cfg(unix)]
    pub composer_kind: MessageKind,
    pub composer_body: TextEdit,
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
        Self {
            tab: WorkspaceInspectorTab::Settings,
            page_id: String::new(),
            machine_id: String::new(),
            generation: 0,
            loading: false,
            busy: false,
            error: None,
            #[cfg(unix)]
            snapshot: None,
            viewing_archive: None,
            expanded_messages: HashSet::new(),
            pin_draft: None,
            composer_to: edit("all"),
            #[cfg(unix)]
            composer_kind: MessageKind::Note,
            composer_body: edit(""),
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
fn connect_board_client(socket: &std::path::Path) -> Result<Client, String> {
    let mut client = Client::connect(socket).map_err(|e| e.to_string())?;
    let info = client.hello().map_err(|e| e.to_string())?;
    if info.protocol < 22 {
        return Err(tr!("board.protocolOld", protocol = info.protocol));
    }
    Ok(client)
}

impl AppState {
    /// Resets the Workspace Blackboard inspector state whenever a different workspace is opened.
    /// Defaults to `Settings` and performs zero background polling until the user opens `Blackboard`.
    pub(crate) fn reset_board_inspector(&mut self, page_id: &str, machine_id: &str) {
        let same_page = self.board_ui.page_id == page_id && self.board_ui.machine_id == machine_id;
        self.board_ui.generation = self.board_ui.generation.wrapping_add(1);
        self.board_ui.page_id = page_id.to_owned();
        self.board_ui.machine_id = machine_id.to_owned();
        self.board_ui.loading = false;
        self.board_ui.busy = false;
        self.board_ui.error = None;
        self.board_ui.pin_draft = None;
        self.board_ui.confirm_clear = false;
        self.board_ui.confirm_archive = false;
        if !same_page {
            self.board_ui.tab = WorkspaceInspectorTab::Settings;
            #[cfg(unix)]
            {
                self.board_ui.snapshot = None;
            }
            self.board_ui.viewing_archive = None;
            self.board_ui.expanded_messages.clear();
            self.board_ui.reply_to = None;
            self.board_ui.composer_to = edit("all");
            self.board_ui.composer_body = edit("");
            self.board_ui.archive_label = edit("");
            self.board_ui.archive_keep_locked = false;
        }
    }

    pub(crate) fn set_workspace_inspector_tab(&mut self, tab: WorkspaceInspectorTab) {
        if self.board_ui.tab == tab {
            return;
        }
        self.board_ui.tab = tab;
        self.board_ui.error = None;
        self.board_ui.confirm_clear = false;
        self.board_ui.confirm_archive = false;
        if tab == WorkspaceInspectorTab::Blackboard {
            self.refresh_workspace_board();
        }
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
        {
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
                    self.board_ui.error = Some(msg);
                    return;
                }
            };
            self.board_ui.generation = self.board_ui.generation.wrapping_add(1);
            let generation = self.board_ui.generation;
            self.board_ui.loading = true;
            self.board_ui.error = None;
            let viewing_archive = target_archive;
            let tx = self.board_ui.tx.clone();
            let wake = Arc::clone(&self.wake);
            std::thread::spawn(move || {
                let result = connect_board_client(&socket).and_then(|mut c| {
                    if let Some(arch) = viewing_archive.clone() {
                        c.board_export_snapshot(page_id.clone(), Some(arch))
                            .map(Box::new)
                            .map_err(|e| e.to_string())
                    } else {
                        c.board_show(page_id.clone(), Some(100), None, true)
                            .map(Box::new)
                            .map_err(|e| e.to_string())
                    }
                });
                let _ = tx.send(BoardUpdate {
                    generation,
                    page_id,
                    kind: BoardUpdateKind::Snapshot {
                        viewing_archive,
                        result,
                        submitted_body: None,
                        clear_pin_draft: false,
                        notice: None,
                    },
                });
                crate::terminal::wake(&wake);
            });
        }
    }

    #[cfg(unix)]
    fn spawn_board_mutation(
        &mut self,
        submitted_body: Option<String>,
        clear_pin_draft: bool,
        op: impl FnOnce(&mut Client, String) -> Result<Option<String>, String> + Send + 'static,
    ) {
        let page_id = self.board_ui.page_id.clone();
        let machine_id = self.board_ui.machine_id.clone();
        if page_id.is_empty() || self.board_ui.busy {
            return;
        }
        let socket = match self.resolve_board_socket(&machine_id) {
            Ok(s) => s,
            Err(msg) => {
                self.board_ui.error = Some(msg);
                return;
            }
        };
        self.board_ui.generation = self.board_ui.generation.wrapping_add(1);
        let generation = self.board_ui.generation;
        self.board_ui.busy = true;
        self.board_ui.error = None;
        self.board_ui.confirm_clear = false;
        self.board_ui.confirm_archive = false;
        let tx = self.board_ui.tx.clone();
        let wake = Arc::clone(&self.wake);
        std::thread::spawn(move || {
            let (notice, result) = match connect_board_client(&socket) {
                Ok(mut client) => match op(&mut client, page_id.clone()) {
                    Ok(notice) => (
                        notice,
                        client
                            .board_show(page_id.clone(), Some(100), None, true)
                            .map(Box::new)
                            .map_err(|e| e.to_string()),
                    ),
                    Err(err) => (None, Err(err)),
                },
                Err(err) => (None, Err(err)),
            };
            let _ = tx.send(BoardUpdate {
                generation,
                page_id,
                kind: BoardUpdateKind::Snapshot {
                    viewing_archive: None,
                    result,
                    submitted_body,
                    clear_pin_draft,
                    notice,
                },
            });
            crate::terminal::wake(&wake);
        });
    }

    pub(crate) fn poll_board(&mut self, tx: &mut Tx) -> bool {
        #[cfg(not(unix))]
        {
            let _ = tx;
            false
        }
        #[cfg(unix)]
        {
            let mut changed = false;
            while let Ok(update) = self.board_ui.rx.try_recv() {
                match update.kind {
                    BoardUpdateKind::Snapshot {
                        viewing_archive,
                        result,
                        submitted_body,
                        clear_pin_draft,
                        notice,
                    } => {
                        if update.generation != self.board_ui.generation
                            || update.page_id != self.board_ui.page_id
                        {
                            continue;
                        }
                        changed = true;
                        self.board_ui.loading = false;
                        self.board_ui.busy = false;
                        match result {
                            Ok(snapshot) => {
                                let valid_seqs: HashSet<u64> =
                                    snapshot.messages.iter().map(|m| m.seq).collect();
                                self.board_ui
                                    .expanded_messages
                                    .retain(|seq| valid_seqs.contains(seq));
                                if self
                                    .board_ui
                                    .reply_to
                                    .is_some_and(|r| !valid_seqs.contains(&r))
                                {
                                    self.board_ui.reply_to = None;
                                }
                                self.board_ui.viewing_archive = viewing_archive;
                                self.board_ui.snapshot = Some(*snapshot);
                                self.board_ui.error = None;
                                if let Some(submitted) = submitted_body
                                    && self.board_ui.composer_body.text.trim() == submitted
                                {
                                    self.board_ui.composer_body = edit("");
                                    self.board_ui.reply_to = None;
                                }
                                if clear_pin_draft {
                                    self.board_ui.pin_draft = None;
                                }
                                if let Some(msg) = notice {
                                    self.acknowledge(msg);
                                }
                            }
                            Err(err) => {
                                self.board_ui.error = Some(err);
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
            changed
        }
    }

    pub(crate) fn board_toggle_message(&mut self, seq: u64) {
        if !self.board_ui.expanded_messages.remove(&seq) {
            self.board_ui.expanded_messages.insert(seq);
        }
    }

    pub(crate) fn board_reply_to(&mut self, seq: u64, from: &str) {
        self.board_ui.reply_to = Some(seq);
        if !from.is_empty() && !from.eq_ignore_ascii_case("human") {
            self.board_ui.composer_to = edit(from);
        }
    }

    pub(crate) fn board_clear_reply(&mut self) {
        self.board_ui.reply_to = None;
    }

    pub(crate) fn board_set_recipient(&mut self, target: &str) {
        let clean = target.trim().trim_start_matches('@');
        if clean.is_empty() {
            self.board_ui.composer_to = edit("all");
        } else {
            self.board_ui.composer_to = edit(clean);
        }
    }

    pub(crate) fn workspace_terminal_handles(&self, page_id: &str) -> Vec<String> {
        let Some(view) = self.pages.get(page_id) else {
            return Vec::new();
        };
        let mut seen = HashSet::new();
        let mut out = Vec::new();
        for &tab_id in &view.tabs {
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

    /// Best-effort live propagation of a renamed terminal handle to the owning daemon so
    /// running shells/agents pick up the new identity without restarting the PTY.
    pub(crate) fn sync_terminal_handle_to_daemon(&self, id: usize, handle: &str) {
        #[cfg(not(unix))]
        {
            let _ = (id, handle);
        }
        #[cfg(unix)]
        {
            let Some(session) = self.session(id) else {
                return;
            };
            let Some(daemon_id) = session.daemon_id() else {
                return;
            };
            let page_id = session.page_id.clone();
            let Some(page) = self.config.page(&page_id) else {
                return;
            };
            let Ok(socket) = self.resolve_board_socket(&page.machine_id) else {
                return;
            };
            let daemon_id = daemon_id.to_string();
            let handle = handle.to_owned();
            std::thread::spawn(move || {
                if let Ok(mut client) = connect_board_client(&socket) {
                    let _ = client.board_control(
                        page_id,
                        BoardControlOp {
                            action: BoardControlAction::SetHandle {
                                target_session_id: daemon_id.clone(),
                                handle,
                            },
                            actor: "human".to_owned(),
                            session_id: Some(daemon_id),
                            reason: None,
                        },
                    );
                }
            });
        }
    }

    #[cfg(unix)]
    pub(crate) fn board_set_composer_kind(&mut self, kind: MessageKind) {
        self.board_ui.composer_kind = kind;
    }

    pub(crate) fn board_composer_to_field(&mut self) -> &mut TextEdit {
        &mut self.board_ui.composer_to
    }

    pub(crate) fn board_composer_body_field(&mut self) -> &mut TextEdit {
        &mut self.board_ui.composer_body
    }

    pub(crate) fn board_pin_key_field(&mut self) -> &mut TextEdit {
        &mut self
            .board_ui
            .pin_draft
            .get_or_insert_with(|| BoardPinDraft {
                is_new: true,
                key: edit(""),
                body: edit(""),
                locked: false,
                expect_rev: None,
            })
            .key
    }

    pub(crate) fn board_pin_body_field(&mut self) -> &mut TextEdit {
        &mut self
            .board_ui
            .pin_draft
            .get_or_insert_with(|| BoardPinDraft {
                is_new: true,
                key: edit(""),
                body: edit(""),
                locked: false,
                expect_rev: None,
            })
            .body
    }

    pub(crate) fn board_start_pin_edit(&mut self, key: &str, body: &str, locked: bool, rev: u64) {
        self.board_ui.error = None;
        self.board_ui.pin_draft = Some(BoardPinDraft {
            is_new: false,
            key: edit(key),
            body: edit(body),
            locked,
            expect_rev: Some(rev),
        });
    }

    pub(crate) fn board_start_new_pin(&mut self) {
        self.board_ui.error = None;
        self.board_ui.pin_draft = Some(BoardPinDraft {
            is_new: true,
            key: edit(""),
            body: edit(""),
            locked: false,
            expect_rev: Some(0),
        });
    }

    pub(crate) fn board_cancel_pin_edit(&mut self) {
        self.board_ui.pin_draft = None;
        self.board_ui.error = None;
    }

    pub(crate) fn board_toggle_pin_draft_lock(&mut self) {
        if let Some(draft) = &mut self.board_ui.pin_draft {
            draft.locked = !draft.locked;
        }
    }

    pub(crate) fn board_save_pin_draft(&mut self) {
        #[cfg(unix)]
        {
            let Some(draft) = self.board_ui.pin_draft.clone() else {
                return;
            };
            let key = draft.key.text.trim().to_ascii_lowercase();
            if let Err(err) = retty_daemon::board::check_pin_key(&key) {
                self.board_ui.error = Some(err.to_string());
                return;
            }
            let body = draft.body.text.clone();
            let locked = draft.locked;
            let expect_rev = if draft.is_new {
                Some(0)
            } else {
                draft.expect_rev
            };
            let force = !draft.is_new;
            self.spawn_board_mutation(None, true, move |client, board_id| {
                client
                    .board_pin(
                        board_id,
                        BoardPinOp {
                            key,
                            remove: false,
                            body: Some(body),
                            actor: "human".to_owned(),
                            session_id: None,
                            expect_rev,
                            lock: Some(locked),
                            force,
                        },
                    )
                    .map(|_| None)
                    .map_err(|e| e.to_string())
            });
        }
    }

    pub(crate) fn board_toggle_pin_lock(&mut self, key: String, locked: bool) {
        #[cfg(unix)]
        self.spawn_board_mutation(None, false, move |client, board_id| {
            client
                .board_pin(
                    board_id,
                    BoardPinOp {
                        key,
                        remove: false,
                        body: None,
                        actor: "human".to_owned(),
                        session_id: None,
                        expect_rev: None,
                        lock: Some(locked),
                        force: true,
                    },
                )
                .map(|_| None)
                .map_err(|e| e.to_string())
        });
    }

    pub(crate) fn board_remove_pin(&mut self, key: String) {
        #[cfg(unix)]
        self.spawn_board_mutation(None, false, move |client, board_id| {
            client
                .board_pin(
                    board_id,
                    BoardPinOp {
                        key,
                        remove: true,
                        body: None,
                        actor: "human".to_owned(),
                        session_id: None,
                        expect_rev: None,
                        lock: None,
                        force: false,
                    },
                )
                .map(|_| None)
                .map_err(|e| e.to_string())
        });
    }

    pub(crate) fn board_post_message(&mut self) {
        #[cfg(unix)]
        {
            let body = self.board_ui.composer_body.text.trim().to_owned();
            let Some(summary) = derive_ui_summary(&body) else {
                self.board_ui.error = Some(tr!("board.emptyMessage").to_owned());
                return;
            };
            let to: Vec<String> = self
                .board_ui
                .composer_to
                .text
                .split(',')
                .map(|s| s.trim().trim_start_matches('@').to_owned())
                .filter(|s| !s.is_empty())
                .collect();
            let to = if to.is_empty() {
                vec!["all".to_owned()]
            } else {
                to
            };
            let kind = self.board_ui.composer_kind;
            let reply_to = self.board_ui.reply_to;
            let submitted = body.clone();
            self.spawn_board_mutation(Some(submitted), false, move |client, board_id| {
                client
                    .board_post(
                        board_id,
                        BoardPostRequest {
                            from: "human".to_owned(),
                            session_id: None,
                            to,
                            kind,
                            reply_to,
                            refs: Vec::new(),
                            summary,
                            body,
                        },
                    )
                    .map(|_| None)
                    .map_err(|e| e.to_string())
            });
        }
    }

    pub(crate) fn board_delete_message(&mut self, seq: u64) {
        #[cfg(unix)]
        {
            self.board_ui.expanded_messages.remove(&seq);
            self.spawn_board_mutation(None, false, move |client, board_id| {
                client
                    .board_control(
                        board_id,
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
    }

    #[cfg(unix)]
    pub(crate) fn board_control_action(&mut self, action: BoardControlAction) {
        let clear_draft = matches!(
            action,
            BoardControlAction::Clear { .. } | BoardControlAction::Archive { .. }
        );
        let is_archive = matches!(action, BoardControlAction::Archive { .. });
        let is_delete_archive = matches!(action, BoardControlAction::DeleteArchive { .. });
        self.spawn_board_mutation(None, clear_draft, move |client, board_id| {
            let res = client
                .board_control(
                    board_id,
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
        #[cfg(unix)]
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
        #[cfg(unix)]
        {
            let label = {
                let raw = self.board_ui.archive_label.text.trim();
                (!raw.is_empty()).then(|| raw.to_owned())
            };
            let keep_locked = self.board_ui.archive_keep_locked;
            self.board_control_action(BoardControlAction::Archive { label, keep_locked });
        }
    }

    pub(crate) fn board_open_archive(&mut self, archive_id: String) {
        #[cfg(unix)]
        {
            if self.board_ui.busy {
                return;
            }
            self.board_ui.confirm_clear = false;
            self.board_ui.confirm_archive = false;
            self.board_ui.pin_draft = None;
            self.board_ui.reply_to = None;
            self.board_ui.expanded_messages.clear();
            self.fetch_workspace_board(Some(archive_id));
        }
        #[cfg(not(unix))]
        {
            let _ = archive_id;
        }
    }

    pub(crate) fn board_close_archive(&mut self) {
        if self.board_ui.busy {
            return;
        }
        self.board_ui.expanded_messages.clear();
        self.fetch_workspace_board(None);
    }

    pub(crate) fn board_delete_archive(&mut self, archive_id: String) {
        #[cfg(unix)]
        self.board_control_action(BoardControlAction::DeleteArchive {
            archive: archive_id,
        });
        #[cfg(not(unix))]
        {
            let _ = archive_id;
        }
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
        decisions_only: bool,
    ) {
        #[cfg(not(unix))]
        {
            let _ = (target, archive, decisions_only);
        }
        #[cfg(unix)]
        {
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
            let mode = if decisions_only {
                BoardExportMode::DecisionsOnly
            } else {
                BoardExportMode::Full
            };
            std::thread::spawn(move || {
                let result = connect_board_client(&socket)
                    .and_then(|mut c| {
                        c.board_export_snapshot(page_id.clone(), archive)
                            .map_err(|e| e.to_string())
                    })
                    .and_then(|snap| {
                        let md = render_board_markdown(&snap, mode);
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
    }

    pub(crate) fn board_copy_markdown(&mut self, archive: Option<String>, decisions_only: bool) {
        #[cfg(not(unix))]
        {
            let _ = (archive, decisions_only);
        }
        #[cfg(unix)]
        {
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
            let mode = if decisions_only {
                BoardExportMode::DecisionsOnly
            } else {
                BoardExportMode::Full
            };
            std::thread::spawn(move || {
                let result = connect_board_client(&socket)
                    .and_then(|mut c| {
                        c.board_export_snapshot(page_id.clone(), archive)
                            .map_err(|e| e.to_string())
                    })
                    .map(|snap| render_board_markdown(&snap, mode));
                let _ = tx.send(BoardUpdate {
                    generation,
                    page_id,
                    kind: BoardUpdateKind::CopyMarkdown { result },
                });
                crate::terminal::wake(&wake);
            });
        }
    }
}
