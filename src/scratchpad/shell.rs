//! Desktop Shell adapter bridging `Scratchpad` (Retty Canvas) onto `AppState`.

use std::path::PathBuf;

use rune::ClipboardContent;

use super::{
    ArtifactViewMode, CanvasLayout, DOCK_MIN_WIDTH, PendingSubmit, SUBMIT_DELAY_SECS, Scratchpad,
    is_text_like_path, requires_file,
};
use crate::app::{AppState, Panel};
use crate::core::paste_guard::{PasteGuard, PasteSessionSnapshot, newline_can_submit};

impl AppState {
    pub(crate) fn canvas_narrow_viewport(&self) -> bool {
        let sidebar = if self.sidebar_open {
            crate::ui::sidebar_width(self.window_width)
        } else {
            0.0
        };
        let workspace_width = (self.window_width - sidebar).max(0.0);
        workspace_width > 0.0 && workspace_width < DOCK_MIN_WIDTH
    }

    /// An exited or disconnected PTY must not strand the tab's drafts.
    /// Delivery has its own stricter live-session and input checks.
    pub(crate) fn canvas_available(&self, id: usize) -> bool {
        self.session(id).is_some_and(|session| {
            let canvas = self.scratchpad.canvas(id);
            session.alive()
                || canvas.layout != CanvasLayout::Closed
                || !canvas.artifacts.is_empty()
                || canvas.has_unsent_edits()
        })
    }

    /// True when the focused session's Canvas is shown as a full-pane overlay
    /// (explicitly `Full`, or `Docked` on a narrow viewport).
    pub fn scratchpad_open(&self) -> bool {
        self.focused_id().is_some_and(|id| {
            self.canvas_available(id)
                && match self.scratchpad.layout(id) {
                    CanvasLayout::Full => true,
                    CanvasLayout::Docked => self.canvas_narrow_viewport(),
                    CanvasLayout::Closed => false,
                }
        })
    }

    /// True when the focused session's Canvas is docked side-by-side beside the terminal.
    pub fn scratchpad_dock_visible(&self) -> bool {
        !self.scratchpad_open()
            && self.focused_id().is_some_and(|id| {
                self.canvas_available(id)
                    && self.scratchpad.is_docked(id)
                    && !self.canvas_narrow_viewport()
            })
    }

    pub fn scratchpad_dock_captures_input(&self) -> bool {
        self.scratchpad_dock_visible()
            && (self.scratchpad.dock.editor_focused || self.scratchpad.zoom_target.is_some())
    }

    pub fn scratchpad_unread_for_tab(&self, id: usize) -> usize {
        self.scratchpad.unread(id)
    }

    pub(crate) fn focus_canvas_editor(&mut self) {
        self.close_search();
        self.cancel_ime();
        self.scratchpad.dock.editor_focused = true;
        self.focus_requested = true;
    }

    /// Opens the focused session's Canvas in `Docked` mode (preserving `Full` if already full).
    pub fn open_scratchpad(&mut self) {
        let Some(id) = self.focused_id() else {
            return;
        };
        if !self.canvas_available(id) {
            return;
        }
        self.begin_panel();
        self.focus_form = false;
        self.panel = Panel::None;
        let next = if self.scratchpad.is_open_full(id) {
            CanvasLayout::Full
        } else {
            CanvasLayout::Docked
        };
        self.scratchpad.set_layout(id, next);
        self.scratchpad.dock.editor_focused = true;
        self.focus_requested = true;
    }

    pub fn close_scratchpad(&mut self) {
        if let Some(id) = self.focused_id() {
            self.scratchpad.cancel_delivery(id);
            self.scratchpad.set_layout(id, CanvasLayout::Closed);
        }
        self.scratchpad.dock.editor_focused = false;
        self.scratchpad.clear_ui_transient();
        self.focus_requested = true;
    }

    /// Primary Canvas toggle: `Closed -> Docked`, `Docked | Full -> Closed`.
    pub fn toggle_scratchpad(&mut self) {
        let Some(id) = self.focused_id() else {
            return;
        };
        if self.scratchpad.layout(id) == CanvasLayout::Closed {
            self.open_scratchpad();
        } else {
            self.close_scratchpad();
        }
    }

    /// Layout toggle: `Closed -> Docked`, `Docked -> Full`, `Full -> Docked`.
    pub fn toggle_scratchpad_dock(&mut self) {
        if self.scratchpad_open() && self.canvas_narrow_viewport() {
            self.acknowledge(tr!("canvas.narrow"));
            return;
        }
        let Some(id) = self.focused_id() else {
            return;
        };
        if !self.canvas_available(id) {
            return;
        }
        self.begin_panel();
        self.focus_form = false;
        self.panel = Panel::None;
        let next = match self.scratchpad.layout(id) {
            CanvasLayout::Closed => CanvasLayout::Docked,
            CanvasLayout::Docked => CanvasLayout::Full,
            CanvasLayout::Full => CanvasLayout::Docked,
        };
        self.scratchpad.set_layout(id, next);
        self.scratchpad.dock.editor_focused = true;
        self.focus_requested = true;
    }

    pub fn open_text_in_canvas(&mut self, id: usize, text: String) {
        if text.trim().is_empty() || !self.session(id).is_some_and(|s| s.alive()) {
            self.warn(tr!("canvas.selectionEmpty"));
            return;
        }
        self.begin_panel();
        self.focus_form = false;
        self.panel = Panel::None;
        if self
            .scratchpad
            .push_artifact(id, String::new(), text, None, true)
            .is_none()
        {
            self.warn(tr!("canvas.capacity"));
            return;
        }
        self.scratchpad.dock.editor_focused = true;
        self.focus_requested = true;
    }

    pub fn open_selection_in_canvas(&mut self, id: usize) {
        self.activate_terminal(id);
        #[cfg(unix)]
        if let Some(sel) = self.selections.get(&id).filter(|sel| !sel.is_empty()) {
            let range = sel.range();
            if let Some(session) = self.session(id)
                && (range.0.0 < session.top_line()
                    || range.1.0 >= session.top_line() + usize::from(session.size().0))
                && self.request_text(id, crate::history::Action::SendToCanvas(range))
            {
                return;
            }
        }
        if let Some(text) = self.selected_text()
            && !text.trim().is_empty()
        {
            self.open_text_in_canvas(id, text);
        } else {
            self.warn(tr!("canvas.selectionEmpty"));
        }
    }

    pub fn quote_canvas_block(&mut self, id: usize, block: String) {
        self.scratchpad.quote_block(id, &block);
        self.focus_canvas_editor();
    }

    pub fn inject_scratchpad(&mut self) {
        self.deliver_composer(true);
    }

    pub fn inject_scratchpad_only(&mut self) {
        self.deliver_composer(false);
    }

    pub fn send_canvas_diff(&mut self, auto_submit: bool) {
        let Some(id) = self.focused_id() else {
            self.warn(tr!("scratchpad.noTerminal"));
            return;
        };
        let Some(diff) = self
            .scratchpad
            .canvas(id)
            .active()
            .and_then(|a| a.unified_diff())
        else {
            self.warn(tr!("canvas.noDiff"));
            return;
        };
        let fenced = format!("```diff\n{diff}```");
        if self.deliver_canvas_text(id, fenced, false, auto_submit, false) {
            self.acknowledge(tr!("canvas.diffSent"));
        }
    }

    pub fn send_canvas_full(&mut self, auto_submit: bool) {
        let Some(id) = self.focused_id() else {
            self.warn(tr!("scratchpad.noTerminal"));
            return;
        };
        let Some(text) = self
            .scratchpad
            .canvas(id)
            .active()
            .map(|a| a.source.text.clone())
        else {
            return;
        };
        if text.trim().is_empty() {
            self.warn(tr!("scratchpad.empty"));
            return;
        }
        if self.deliver_canvas_text(id, text, false, auto_submit, false) {
            self.acknowledge(tr!("canvas.fullSent"));
        }
    }

    fn deliver_composer(&mut self, auto_submit: bool) {
        let Some(id) = self.focused_id() else {
            self.warn(tr!("scratchpad.noTerminal"));
            return;
        };
        let payload = match self.scratchpad.build_injection_payload(id) {
            Ok(p) => p,
            Err(err) => {
                self.warn(err);
                return;
            }
        };
        let force_file = self.scratchpad.canvas(id).composer.as_file;
        self.deliver_canvas_text(id, payload.wire_text, force_file, auto_submit, true);
        self.focus_canvas_editor();
    }

    fn focused_canvas_target(&self) -> Option<PasteSessionSnapshot> {
        let session = self.focused_session()?;
        Some(PasteSessionSnapshot {
            terminal: session.id,
            session_instance: session.instance(),
            input_version: session.input_version(),
            alive: session.alive(),
            visible: self.scratchpad_open() || self.scratchpad_dock_visible(),
        })
    }

    fn deliver_canvas_text(
        &mut self,
        id: usize,
        wire_text: String,
        force_file: bool,
        auto_submit: bool,
        clear_composer: bool,
    ) -> bool {
        self.scratchpad.retain_delivery_target(self.focused_id());
        if self.scratchpad.is_staging(id) {
            self.warn(tr!("canvas.uploadBusy"));
            return false;
        }
        let Some(session) = self.focused_session().filter(|s| s.id == id && s.alive()) else {
            self.warn(tr!("scratchpad.noTerminal"));
            return false;
        };
        if session.has_pending_input() || self.scratchpad.pending_submit.is_some() {
            self.warn(tr!("scratchpad.promptBusy"));
            return false;
        }
        let guard = PasteGuard {
            terminal: id,
            session_instance: session.instance(),
            input_version: session.input_version(),
            job_id: self.scratchpad.next_delivery.wrapping_add(1),
        };
        let stage_as_file =
            force_file || requires_file(&wire_text, session.screen().bracketed_paste());
        let machine = self
            .config
            .page(&session.page_id)
            .and_then(|page| self.config.machine(&page.machine_id));
        self.scratchpad.next_delivery = guard.job_id;
        if !stage_as_file {
            return self.paste_and_maybe_submit(guard, &wire_text, auto_submit, clear_composer);
        }
        let Some(machine) = machine else {
            self.warn(tr!("scratchpad.noTerminal"));
            return false;
        };
        if machine.is_local() {
            return match Scratchpad::stage_local_draft(&wire_text) {
                Ok(path) => self.paste_and_maybe_submit(guard, &path, auto_submit, clear_composer),
                Err(err) => {
                    self.warn(err);
                    false
                }
            };
        }
        #[cfg(unix)]
        if machine.remote_daemon {
            let target = match crate::upload::Target::with_socket(
                machine,
                self.hosts.control(&machine.id),
                self.hosts.socket(&machine.id),
            ) {
                Ok(t) => t,
                Err(err) => {
                    self.warn(err);
                    return false;
                }
            };
            if let Err(err) = self.scratchpad.spawn_remote_stage(
                guard,
                wire_text,
                auto_submit,
                clear_composer,
                target,
            ) {
                self.warn(err.to_string());
            }
            // Report completion only after the worker returns and the guard still matches.
            return false;
        }
        self.warn(tr!("paste.cacheNeedsDaemon"));
        false
    }

    fn paste_and_maybe_submit(
        &mut self,
        guard: PasteGuard,
        text: &str,
        auto_submit: bool,
        clear_composer: bool,
    ) -> bool {
        if !guard.allows_canvas_input(self.focused_canvas_target()) {
            return false;
        }
        let Some(session) = self.session(guard.terminal) else {
            return false;
        };
        // Final gate includes paths returned by a worker and a possible mode change.
        if newline_can_submit(text, session.screen().bracketed_paste()) {
            self.warn(tr!("canvas.stageUnsafe"));
            return false;
        }
        session.paste(text);
        let post_version = session.input_version();
        if post_version == guard.input_version {
            return false;
        }
        if clear_composer {
            self.scratchpad.canvas_mut(guard.terminal).composer.clear();
        }
        if auto_submit {
            self.scratchpad.pending_submit = Some(PendingSubmit {
                guard: PasteGuard {
                    input_version: post_version,
                    ..guard
                },
                due_at: self.last_clock + SUBMIT_DELAY_SECS,
            });
        }
        true
    }

    #[cfg(unix)]
    pub(crate) fn finish_staged_injection(&mut self, done: super::StagedInjection) {
        let Some(stage) = self
            .scratchpad
            .staging
            .take_if(|stage| stage.guard == done.guard)
        else {
            return;
        };
        if !stage
            .guard
            .allows_canvas_input(self.focused_canvas_target())
        {
            return;
        }
        let path = match done.result {
            Ok(path) => path,
            Err(err) => {
                self.warn(err);
                return;
            }
        };
        let composer = &self.scratchpad.canvas(stage.guard.terminal).composer;
        let clear = stage
            .draft
            .as_ref()
            .is_some_and(|rev| composer.edit.preedit().is_none() && *rev == composer.revision());
        if self.paste_and_maybe_submit(stage.guard, &path, stage.auto_submit, clear)
            && stage.draft.is_some()
            && !clear
        {
            self.acknowledge(tr!("canvas.previousInserted"));
        }
    }

    pub(crate) fn tick_canvas_submits(&mut self, clock: f64) -> bool {
        self.scratchpad.retain_delivery_target(self.focused_id());
        let Some(submit) = self
            .scratchpad
            .pending_submit
            .take_if(|s| s.due_at <= clock)
        else {
            return false;
        };
        if submit
            .guard
            .allows_canvas_input(self.focused_canvas_target())
            && let Some(session) = self.session(submit.guard.terminal)
        {
            session.send(b"\r");
            return true;
        }
        false
    }

    pub fn accepts_scratchpad_drop(&self, paths: &[PathBuf]) -> bool {
        if !(self.scratchpad_open() || self.scratchpad_dock_visible())
            || !self
                .focused_session()
                .is_some_and(|session| session.alive())
            || paths.is_empty()
        {
            return false;
        }
        #[cfg(unix)]
        {
            crate::file_drop::acceptable_paths(paths)
        }
        #[cfg(not(unix))]
        {
            paths.len() <= 256
                && paths
                    .iter()
                    .all(|p| p.to_str().is_some_and(|s| !s.chars().any(char::is_control)))
        }
    }

    pub fn drop_scratchpad_files(&mut self, files: Vec<PathBuf>) {
        self.scratchpad.drop_hover = false;
        if !self.accepts_scratchpad_drop(&files) {
            return;
        }
        let Some(session_id) = self.focused_id() else {
            return;
        };
        if files.len() == 1 && is_text_like_path(&files[0]) {
            let path = &files[0];
            let title = path
                .file_name()
                .and_then(|n| n.to_str())
                .unwrap_or("note.md")
                .to_owned();
            match self
                .scratchpad
                .open_markdown_file(session_id, path, &title, true)
            {
                Ok(_) => {
                    self.focus_canvas_editor();
                    return;
                }
                Err(err) => {
                    self.warn(err);
                    return;
                }
            }
        }
        self.attach_scratchpad_files(session_id, files);
    }

    /// Always attaches dropped/picked files (including single `.md`/`.txt`/`.log` files) to the Composer.
    pub fn drop_scratchpad_composer_files(&mut self, files: Vec<PathBuf>) {
        self.scratchpad.drop_hover = false;
        if !self.accepts_scratchpad_drop(&files) {
            return;
        }
        let Some(session_id) = self.focused_id() else {
            return;
        };
        self.attach_scratchpad_files(session_id, files);
    }

    /// Copies the active artifact's unified diff into the Composer so the user can add context.
    pub fn insert_canvas_diff_to_draft(&mut self) {
        let Some(id) = self.focused_id() else {
            return;
        };
        let Some(diff) = self
            .scratchpad
            .canvas(id)
            .active()
            .and_then(|a| a.unified_diff())
        else {
            self.acknowledge(tr!("canvas.noChanges"));
            return;
        };
        let block = format!("```diff\n{}```\n", diff.trim_end());
        let canvas = self.scratchpad.canvas_mut(id);
        super::editor::insert_text_at_cursor(&mut canvas.composer.edit, &block, true);
        canvas.view_mode = ArtifactViewMode::Read;
        self.focus_canvas_editor();
    }

    fn attach_scratchpad_files(&mut self, session_id: usize, files: Vec<PathBuf>) {
        #[cfg(unix)]
        {
            let target_host = self.config.active_page().machine_id.clone();
            let remote_machine = self
                .config
                .machine(&target_host)
                .filter(|m| !m.is_local())
                .cloned();
            let remote_target = if let Some(machine) = remote_machine {
                if !machine.remote_daemon {
                    self.warn(tr!("paste.cacheNeedsDaemon"));
                    return;
                }
                match crate::upload::Target::with_socket(
                    &machine,
                    self.hosts.control(&machine.id),
                    self.hosts.socket(&machine.id),
                ) {
                    Ok(target) => Some(target),
                    Err(err) => {
                        self.warn(err);
                        return;
                    }
                }
            } else {
                None
            };
            self.scratchpad
                .stage_dropped_files(session_id, files, remote_target);
        }
        #[cfg(not(unix))]
        {
            self.scratchpad.stage_dropped_files(session_id, files);
        }
    }

    pub fn focus_terminal_from_dock(&mut self) {
        self.scratchpad.dock.editor_focused = false;
        self.focus_requested = true;
    }

    pub fn paste_into_scratchpad(&mut self, id: usize, content: &ClipboardContent) -> bool {
        let paths = content.files();
        if !paths.is_empty() {
            self.drop_scratchpad_files(paths.to_vec());
            return true;
        }
        if let Some(img) = content.image() {
            match Scratchpad::save_clipboard_png(img.png()) {
                Ok(path) => {
                    self.drop_scratchpad_files(vec![path]);
                    return true;
                }
                Err(err) => {
                    self.warn(err);
                    return true;
                }
            }
        }
        let text = content.text();
        if !text.is_empty() {
            let canvas = self.scratchpad.canvas_mut(id);
            super::editor::insert_text_at_cursor(&mut canvas.composer.edit, text, false);
            return true;
        }
        #[cfg(target_os = "linux")]
        if let Some(media) = crate::paste::read_linux_clipboard_media() {
            match media {
                crate::paste::LinuxClipboardMedia::Files(files) => {
                    self.drop_scratchpad_files(files);
                    return true;
                }
                crate::paste::LinuxClipboardMedia::Png(bytes) => {
                    match Scratchpad::save_clipboard_png(&bytes) {
                        Ok(path) => self.drop_scratchpad_files(vec![path]),
                        Err(err) => self.warn(err),
                    }
                    return true;
                }
            }
        }
        false
    }

    #[cfg(unix)]
    pub fn open_inbox_file_in_scratchpad(&mut self, id: retty_daemon::TransferId) {
        let Some(session_id) = self.focused_id() else {
            return;
        };
        let Some((path, name)) = self
            .inbox
            .entries
            .iter()
            .find(|e| e.record.file.id == id && e.phase == crate::inbox::Phase::Received)
            .map(|e| (e.record.path(&self.inbox.root), e.record.file.name.clone()))
        else {
            return;
        };
        match self
            .scratchpad
            .open_markdown_file(session_id, &path, &name, true)
        {
            Ok(_) => {
                self.inbox.mark_read(id);
                self.open_scratchpad();
            }
            Err(err) => self.warn(err),
        }
    }

    #[cfg(all(test, unix))]
    pub(crate) fn has_pending_submits(&self) -> bool {
        self.scratchpad.pending_submit.is_some()
    }
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use crate::scratchpad::{ActiveStage, StagedInjection};
    use crate::tests::state_with_terminal;

    fn stage(state: &mut AppState, job_id: u64) -> StagedInjection {
        let target = state.focused_canvas_target().unwrap();
        let guard = PasteGuard {
            terminal: target.terminal,
            session_instance: target.session_instance,
            input_version: target.input_version,
            job_id,
        };
        let composer = &mut state.scratchpad.canvas_mut(guard.terminal).composer;
        composer.replace_text("first");
        state.scratchpad.staging = Some(ActiveStage::new(guard, Some(composer), false));
        StagedInjection {
            guard,
            result: Ok("/tmp/canvas.md".into()),
        }
    }

    #[test]
    fn delayed_upload_clears_only_the_exact_submitted_draft() {
        for change in 0..4 {
            let mut s = state_with_terminal();
            s.open_scratchpad();
            let done = stage(&mut s, 1);
            let id = done.guard.terminal;
            let version = done.guard.input_version;
            let composer = &mut s.scratchpad.canvas_mut(id).composer;
            match change {
                1 => composer.edit.replace_text_recorded("second"),
                2 => composer.replace_text("first"),
                3 => composer.as_file = true,
                _ => (),
            }
            s.finish_staged_injection(done);
            let composer = &s.scratchpad.canvas(id).composer;
            assert_eq!(composer.is_empty(), change == 0);
            if change == 1 {
                assert_eq!(composer.edit.text, "second");
            }
            assert_eq!(composer.as_file, change == 3);
            assert_ne!(s.session(id).unwrap().input_version(), version);
            assert!(!s.has_pending_submits());
        }
    }

    #[test]
    fn cancellation_rejects_stale_workers_even_on_the_same_tab_and_revision() {
        let mut s = state_with_terminal();
        s.open_scratchpad();
        let first = stage(&mut s, 1);
        let id = first.guard.terminal;
        let version = first.guard.input_version;
        s.scratchpad.cancel_delivery(id);
        let second = stage(&mut s, 2);
        s.finish_staged_injection(first);
        assert!(s.scratchpad.is_staging(id));
        s.add_terminal();
        s.activate_terminal(id);
        assert!(!s.scratchpad.is_staging(id));
        s.finish_staged_injection(second);
        assert_eq!(s.session(id).unwrap().input_version(), version);
        assert_eq!(s.scratchpad.canvas(id).composer.edit.text, "first");
        let mut invalid = stage(&mut s, 3);
        invalid.result = Ok("untrusted\npath".into());
        s.finish_staged_injection(invalid);
        assert_eq!(s.session(id).unwrap().input_version(), version);
        assert_eq!(s.scratchpad.canvas(id).composer.edit.text, "first");
    }

    #[test]
    fn restart_moves_the_editor_but_rejects_the_old_worker() {
        let mut s = state_with_terminal();
        s.open_scratchpad();
        let done = stage(&mut s, 1);
        let old = done.guard.terminal;
        let edit = &mut s.scratchpad.canvas_mut(old).composer.edit;
        edit.replace_text_recorded("second");
        edit.set_selection(1, 4);
        s.restart_terminal(old);
        let new = s.focused_id().unwrap();
        assert_ne!(new, old);
        assert!(!s.scratchpad.is_staging(old));
        assert!(!s.scratchpad.canvas(old).has_unsent_edits());
        let version = s.session(new).unwrap().input_version();
        s.finish_staged_injection(done);
        assert_eq!(s.session(new).unwrap().input_version(), version);
        assert!(s.scratchpad_dock_visible());
        let edit = &mut s.scratchpad.canvas_mut(new).composer.edit;
        assert_eq!(edit.text, "second");
        assert_eq!(edit.selected(), "eco");
        edit.undo();
        assert_eq!(edit.text, "first");
    }

    #[test]
    fn switching_away_and_back_cancels_delayed_enter() {
        let mut s = state_with_terminal();
        s.open_scratchpad();
        let id = s.focused_id().unwrap();
        s.scratchpad.canvas_mut(id).composer.replace_text("draft");
        s.inject_scratchpad();
        let version = s.session(id).unwrap().input_version();
        assert!(s.has_pending_submits());
        s.add_terminal();
        s.activate_terminal(id);
        assert!(!s.has_pending_submits());
        assert!(!s.tick_canvas_submits(s.last_clock + 1.));
        assert_eq!(s.session(id).unwrap().input_version(), version);
    }
}
