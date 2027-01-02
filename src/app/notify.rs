//! Desktop notification orchestration: feeds `NotifyCore`, archives every alert in
//! `NotificationCenter`, drives the floating HUD overlay, and handles jump/clear actions.

use std::time::Instant;

use rune::Tx;

use super::{AppState, OverviewTab, Panel};
use crate::core::notify::{
    AlertKind, AlertTarget, NotifyAction, NotifyEvent, NotifyPolicy, SessionActivity,
    SessionSignalSnapshot,
};
#[cfg(test)]
use crate::core::notify::{NotifyAlert, NotifyAlertKind, NotifyEffect};
use crate::terminal::TerminalSession;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct ControlAttention {
    pub blocked: usize,
    pub error: usize,
    pub unread_files: usize,
    pub pending_files: usize,
    pub failed_files: usize,
    pub board_unread: usize,
    pub board_unpicked: usize,
}

impl ControlAttention {
    #[cfg(unix)]
    pub(crate) fn file_badge_count(self) -> usize {
        self.unread_files + self.pending_files + self.failed_files
    }

    #[cfg(unix)]
    pub(crate) fn board_badge_count(self) -> usize {
        if self.board_unread > 0 {
            self.board_unread
        } else {
            self.board_unpicked
        }
    }
}

#[derive(Default)]
pub(super) struct AttentionStack {
    /// Oldest first. Ordinary tab changes do not add return steps.
    steps: Vec<usize>,
    /// Last explicit jump. Focus may have moved manually since then.
    destination: Option<usize>,
}

/// A settings confirmation must resume the same operation on the same
/// terminal. In particular a deferred Back must never push a new entry.
#[derive(Clone)]
pub(crate) struct AttentionRequest {
    page_id: String,
    session_id: usize,
    action: AttentionAction,
}

#[derive(Clone, Copy)]
enum AttentionAction {
    Jump,
    Activate(u64),
    Back,
}

fn activity_of(session: &TerminalSession) -> SessionActivity {
    #[cfg(unix)]
    if let Some((_, state)) = session.program_signal() {
        use retty_daemon::program::State;
        return match state {
            State::Working => SessionActivity::Working,
            State::Done => SessionActivity::Done,
            State::Error => SessionActivity::Error,
            State::Blocked => SessionActivity::Blocked,
        };
    }
    #[cfg(not(unix))]
    let _ = session;
    SessionActivity::Idle
}

impl AppState {
    pub(crate) fn session_activity(&self, id: usize) -> SessionActivity {
        self.session(id).map_or(SessionActivity::Idle, activity_of)
    }

    pub(crate) fn sync_notify_policy(&mut self) {
        let policy = NotifyPolicy {
            hud_enabled: self.config.notify_hud,
            sound_enabled: self.config.notify_sound,
            only_when_unfocused: true,
            focused_bell_sound: self.config.notify_focused_sound,
            settle_delay_secs: self.config.notify_delay_secs,
            scope: self.config.notify_scope,
        };
        let actions = self
            .notify_core
            .step_unified(NotifyEvent::PolicyUpdated(policy), self.last_clock);
        let _ = self.apply_notify_actions(actions, None);
        if !self.config.notify_hud && self.notify_hud.preview_until().is_some() {
            self.refresh_notify_hud();
        }
    }

    pub(crate) fn notify_session_removed(&mut self, id: usize) {
        let stack = &mut self.attention_stack;
        if stack.destination == Some(id) {
            stack.destination = None;
        }
        stack.steps.retain(|&sid| sid != id);
        // Removing B from A → B → A leaves just one stop at A.
        stack.steps.dedup();
        self.prune_attention_stack();
        self.notify_center.remove_session(id);
        self.notify_push.remove_session(id);
        let actions = self
            .notify_core
            .step_unified(NotifyEvent::SessionRemoved(id), self.last_clock);
        let _ = self.apply_notify_actions(actions, None);
    }

    pub(crate) fn notify_board_removed(&mut self, page_id: &str) {
        if self.last_notify_board_focus.as_deref() == Some(page_id) {
            self.last_notify_board_focus = None;
        }
        self.notify_center.remove_board(page_id);
        let actions = self.notify_core.step_unified(
            NotifyEvent::BoardRemoved(page_id.to_owned()),
            self.last_clock,
        );
        let _ = self.apply_notify_actions(actions, None);
    }

    pub fn test_notify_push(&mut self) {
        let cfg = match &self.panel {
            crate::app::Panel::Settings(form) => form.notify_push.to_config(),
            _ => self.config.notify_push.clone(),
        };
        let lang = match &self.panel {
            crate::app::Panel::Settings(form) => form.appearance.language.messages(),
            _ => self.config.appearance.language.messages(),
        };
        self.notify_push
            .send_test(&cfg, lang, std::sync::Arc::clone(&self.wake));
    }

    /// Silences and purges all active, pending, and archived notifications for one session.
    #[cfg_attr(not(unix), allow(dead_code))]
    pub(crate) fn clear_session_notifications(&mut self, id: usize) {
        self.reattaching_notify_seed.remove(&id);
        self.bells_seen.remove(&id);
        self.bell_flash.remove(&id);
        #[cfg(unix)]
        self.signals_seen.remove(&id);
        self.notify_center.remove_session(id);
        self.notify_session_removed(id);
        self.refresh_notify_hud();
    }

    pub fn dismiss_notification(&mut self, alert_id: u64) {
        self.notify_center.mark_read(alert_id);
        let actions = self
            .notify_core
            .step_unified(NotifyEvent::Dismiss(alert_id), self.last_clock);
        let _ = self.apply_notify_actions(actions, None);
    }

    fn attention_target(&self, id: usize) -> Option<&TerminalSession> {
        let session = self.session(id)?;
        self.config.page(&session.page_id)?;
        let view = self.pages.get(&session.page_id)?;
        view.tabs.contains(&id).then_some(session)
    }

    fn request_attention(&mut self, request: AttentionRequest) -> bool {
        if self.confirming_removal() || self.control_modal.is_some() {
            return false;
        }
        if matches!(self.panel, Panel::Settings(_))
            && (self
                .attention_target(request.session_id)
                .is_none_or(|s| s.page_id != request.page_id)
                || !self.apply_settings_now()
                || self.pause_server_exit(crate::manage::ServerExit::Attention(request.clone())))
        {
            return false;
        }
        self.finish_attention(request)
    }

    pub(crate) fn finish_attention(&mut self, request: AttentionRequest) -> bool {
        let AttentionRequest {
            page_id,
            session_id,
            action,
        } = request;
        if self
            .attention_target(session_id)
            .is_none_or(|s| s.page_id != page_id)
        {
            return false;
        }
        self.prune_attention_stack();
        if matches!(action, AttentionAction::Back) {
            // Recheck after a discard prompt. Closing the requested pane must
            // not silently redirect the confirmation to an older one.
            if self.attention_stack.steps.last().copied() != Some(session_id) {
                return false;
            }
            self.attention_stack.steps.pop();
            if self.attention_stack.steps.is_empty() {
                // The button disappears, so there may be no pointer-leave event.
                self.return_hovered = false;
            }
        } else if let Some(current) = self
            .focused_session()
            .filter(|s| s.alive() && s.id != session_id)
        {
            self.attention_stack.steps.push(current.id);
        }
        if self.focused_id() != Some(session_id) {
            self.attention_stack.destination =
                (!self.attention_stack.steps.is_empty()).then_some(session_id);
        }
        if let AttentionAction::Activate(alert_id) = action {
            self.notify_center.mark_read(alert_id);
            let actions = self
                .notify_core
                .step_unified(NotifyEvent::Activate(alert_id), self.last_clock);
            let focused_by_core = actions
                .iter()
                .any(|e| matches!(e, NotifyAction::FocusSession { .. }));
            self.apply_notify_actions(actions, None);
            if focused_by_core {
                return true;
            }
        }
        self.focus_notification_target(session_id, &page_id);
        true
    }

    pub fn activate_notification(&mut self, alert_id: u64) {
        let target = self
            .notify_center
            .find(alert_id)
            .map(|r| (r.target.clone(), r.page_id.clone()))
            .or_else(|| {
                self.notify_core
                    .active_unified_alerts()
                    .into_iter()
                    .find(|a| a.id == alert_id)
                    .map(|a| (a.target, a.page_id))
            });
        let Some((target, page_id)) = target else {
            return;
        };
        match target {
            AlertTarget::Board {
                page_id: board_page_id,
            } => {
                if self.confirming_removal() || self.control_modal.is_some() {
                    return;
                }
                if matches!(self.panel, Panel::Settings(_)) && !self.apply_settings_now() {
                    return;
                }
                self.notify_center.mark_read(alert_id);
                let actions = self
                    .notify_core
                    .step_unified(NotifyEvent::Activate(alert_id), self.last_clock);
                let focused_by_core = actions
                    .iter()
                    .any(|a| matches!(a, NotifyAction::FocusBoard { .. }));
                let _ = self.apply_notify_actions(actions, None);
                if !focused_by_core {
                    self.focus_board_notification_target(&board_page_id);
                }
            }
            AlertTarget::Session(session_id) => {
                self.request_attention(AttentionRequest {
                    page_id,
                    session_id,
                    action: AttentionAction::Activate(alert_id),
                });
            }
        }
    }

    /// Preview and Back must agree even if an interrupted shell just exited.
    pub(crate) fn attention_return_target(&self) -> Option<&TerminalSession> {
        let current = self.focused_id();
        self.attention_stack.steps.iter().rev().find_map(|&id| {
            if current == Some(id) {
                return None;
            }
            self.attention_target(id).filter(|s| s.alive())
        })
    }

    pub(crate) fn can_return_from_attention(&self) -> bool {
        self.attention_return_target().is_some()
    }

    /// Unwind before the layout picks a neighboring pane. Closing a background
    /// terminal or managing terminals from Overview must never redirect input.
    pub(super) fn return_before_close(&mut self, id: usize) {
        if self.attention_stack.destination == Some(id)
            && self.focused_id() == Some(id)
            && matches!(self.panel, Panel::None)
        {
            self.return_from_attention();
        }
    }

    /// Discard only the invalid prefix in return order. Closing a session
    /// eagerly removes all its entries, including those deeper in the stack.
    fn prune_attention_stack(&mut self) {
        let next = self.attention_return_target().map(|s| s.id);
        while self.attention_stack.steps.last().copied() != next {
            self.attention_stack.steps.pop();
        }
        if next.is_none() {
            self.attention_stack.destination = None;
            self.return_hovered = false;
        }
    }

    pub(crate) fn prune_zombie_notifications(&mut self) {
        self.prune_attention_stack();
        let has_zombie_session = self.notify_center.records().iter().any(|r| {
            matches!(r.target, AlertTarget::Session(sid) if !self.sessions.iter().any(|s| s.id == sid))
        });
        let has_zombie_board = self.notify_center.records().iter().any(|r| {
            matches!(&r.target, AlertTarget::Board { page_id } if self.config.page(page_id).is_none())
        });
        let mut changed = false;
        if has_zombie_session {
            let live: std::collections::HashSet<usize> =
                self.sessions.iter().map(|s| s.id).collect();
            changed |= self
                .notify_center
                .retain_sessions(|sid| live.contains(&sid));
        }
        if has_zombie_board {
            let pages: std::collections::HashSet<String> =
                self.config.pages.iter().map(|p| p.id.clone()).collect();
            changed |= self.notify_center.retain_boards(|pid| pages.contains(pid));
        }
        if changed {
            self.refresh_notify_hud();
        }
    }

    /// Plays a calm attention chime for non-PTY interrupts (incoming files and transfer failures),
    /// honoring user sound/scope preferences and rate limit.
    #[cfg_attr(not(unix), allow(dead_code))]
    pub(crate) fn play_attention_chime(&mut self, kind: AlertKind, clock: f64) {
        if !self.config.notify_sound || !self.config.notify_scope.allows(kind) {
            return;
        }
        let allow_chime = self
            .last_aux_chime_at
            .is_none_or(|prev| clock - prev >= crate::core::notify::CHIME_MIN_GAP_SECS);
        if allow_chime {
            self.last_aux_chime_at = Some(clock);
            self.chime_player.play(kind);
        }
    }

    fn focus_notification_target(&mut self, session_id: usize, page_id: &str) {
        self.notify_center.mark_session_read(session_id);
        if self.config.page(page_id).is_some() {
            self.select_page(page_id);
        }
        if self.session(session_id).is_some() {
            self.activate_terminal(session_id);
        }
    }

    fn focus_board_notification_target(&mut self, page_id: &str) {
        self.notify_center.mark_board_read(page_id);
        if self.config.page(page_id).is_some() {
            self.open_workspace_board_tab(page_id, true);
        }
    }

    /// Opens the first workspace with unread `@human` mentions (or unpicked posts) straight
    /// into its Work Mode pinned Board Tab (Inbox section).
    #[cfg(unix)]
    pub fn open_board_notifications(&mut self) {
        if self.confirming_removal() || self.control_modal.is_some() {
            return;
        }
        if matches!(self.panel, Panel::Settings(_)) && !self.apply_settings_now() {
            return;
        }
        let active_id = self.active_page_id();
        let target = if self.board_unread_for_page(&active_id) > 0 {
            Some(active_id)
        } else {
            self.config
                .pages
                .iter()
                .find(|p| self.board_unread_for_page(&p.id) > 0)
                .or_else(|| {
                    self.config
                        .pages
                        .iter()
                        .find(|p| self.board_unpicked_for_page(&p.id) > 0)
                })
                .map(|p| p.id.clone())
        };
        if let Some(page_id) = target {
            self.focus_board_notification_target(&page_id);
        }
    }

    /// Opens Control Mode Overview to inspect terminals needing attention (used by HUD overflow).
    pub fn open_attention_in_overview(&mut self) {
        self.prune_zombie_notifications();
        // Reuse the regular Settings exit guards, including an unsaved server draft.
        self.switch_control_tab(OverviewTab::Graph);
        if !self.overview_graph_open() {
            return;
        }
        // “More” should reveal a terminal outside the three visible cards.
        // Preserve the usual priority order and don't consume its unread state.
        let candidates = self.attention_candidates();
        let visible = self.notify_core.active_unified_alerts();
        let hidden = candidates.iter().find(|(_, _, id)| {
            self.notify_center
                .hidden_unread_unified(&visible)
                .any(|r| r.target == AlertTarget::Session(*id))
        });
        if let Some((_, _, id)) = hidden.or_else(|| candidates.first()) {
            self.set_overview_focus_hint(super::OverviewFocusHint::Session(*id));
            self.refocus_overview_graph();
        }
    }

    /// A selected terminal behind a full-window page or the standalone Board tab has not been viewed.
    pub(super) fn visible_terminal_id(&self) -> Option<usize> {
        if self.machine_home.is_none() && matches!(self.panel, Panel::None) && !self.viewing_board()
        {
            self.focused_id()
        } else {
            None
        }
    }

    /// The workspace whose standalone Board Tab is currently visible in Work Mode.
    pub(crate) fn visible_board_page(&self) -> Option<String> {
        if self.machine_home.is_none() && matches!(self.panel, Panel::None) && self.viewing_board()
        {
            Some(self.config.active_page_id.clone())
        } else {
            None
        }
    }

    /// One projection for the tab, pane, overview and attention shortcut. A
    /// current program state takes precedence over older archived notifications.
    /// An unresolved input request persists until the program changes state.
    pub(crate) fn terminal_alert(&self, session: &TerminalSession) -> Option<AlertKind> {
        let id = session.id;
        let bell = (session.bell_count() > self.bells_seen.get(&id).copied().unwrap_or(0))
            .then_some(AlertKind::Bell);
        #[cfg(unix)]
        if let Some((seq, signal)) = session.program_signal() {
            use retty_daemon::program::State;
            let seen = self.signals_seen.get(&id) == Some(&seq);
            return match signal {
                State::Blocked => Some(AlertKind::Blocked),
                State::Error if !seen => Some(AlertKind::Error),
                State::Done if !seen => Some(AlertKind::Done),
                _ => bell,
            };
        }
        if self.window_focused && self.visible_terminal_id() == Some(id) {
            return bell;
        }
        // The HUD may have expired or been capped at three cards. The latest
        // record for a terminal supersedes earlier records, even if now read.
        let alert = self
            .notify_core
            .active_alerts()
            .iter()
            .find(|a| a.session_id == id)
            .map(|a| a.kind)
            .or_else(|| {
                self.notify_center
                    .records()
                    .iter()
                    .find(|r| r.target == AlertTarget::Session(id))
                    .filter(|r| r.unread)
                    .map(|r| r.kind)
            });
        alert.max(bell)
    }

    fn session_attention_kind(
        &self,
        session: &TerminalSession,
        focused: Option<usize>,
    ) -> Option<AlertKind> {
        if !session.alive() || Some(session.id) == focused {
            return None;
        }
        self.terminal_alert(session)
    }

    fn session_attention_priority(
        &self,
        session: &TerminalSession,
        focused: Option<usize>,
    ) -> Option<u8> {
        self.session_attention_kind(session, focused)
            .map(|kind| match kind {
                AlertKind::Blocked => 0,
                AlertKind::Error => 1,
                AlertKind::Done => 2,
                AlertKind::Bell => 3,
            })
    }

    /// Zero-allocation `(best_priority, count)` summary across unfocused live sessions.
    pub(crate) fn attention_summary(&self) -> Option<(u8, usize)> {
        if self.sessions.is_empty() {
            return None;
        }
        let focused = self.visible_terminal_id();
        let mut best: Option<u8> = None;
        let mut count = 0usize;
        for session in &self.sessions {
            if let Some(p) = self.session_attention_priority(session, focused) {
                best = Some(best.map_or(p, |cur| cur.min(p)));
                count += 1;
            }
        }
        best.map(|p| (p, count))
    }

    /// Priority-ordered attention sessions across all pages (excluding the currently focused tab):
    /// `0` = Blocked (approval/input needed), `1` = Error,
    /// `2` = Unseen Done/active alert, `3` = Unseen terminal bell.
    pub fn attention_candidates(&self) -> Vec<(u8, String, usize)> {
        if self.attention_summary().is_none() {
            return Vec::new();
        }
        let focused = self.visible_terminal_id();
        let active_page = self.active_page_id();

        // Build deterministic workspace ordering starting immediately after current focus.
        let mut ordered: Vec<(String, usize)> = Vec::new();
        for machine in &self.config.machines {
            for page in self.config.pages_of(&machine.id) {
                if let Some(view) = self.pages.get(&page.id) {
                    for &sid in &view.tabs {
                        ordered.push((page.id.clone(), sid));
                    }
                }
            }
        }
        if let Some(pos) = ordered
            .iter()
            .position(|(pid, sid)| *pid == active_page && Some(*sid) == focused)
        {
            let shift = (pos + 1) % ordered.len().max(1);
            ordered.rotate_left(shift);
        }

        let mut ranked: Vec<(u8, usize, String, usize)> = Vec::new();
        for (order_idx, (page_id, sid)) in ordered.into_iter().enumerate() {
            if let Some(session) = self.session(sid)
                && let Some(p) = self.session_attention_priority(session, focused)
            {
                ranked.push((p, order_idx, page_id, sid));
            }
        }
        ranked.sort_by_key(|(p, order_idx, _, _)| (*p, *order_idx));
        ranked
            .into_iter()
            .map(|(p, _, page_id, sid)| (p, page_id, sid))
            .collect()
    }

    pub(crate) fn jump_to_attention(&mut self, target_id: usize) -> bool {
        let Some(page_id) = self.session(target_id).map(|t| t.page_id.clone()) else {
            return false;
        };
        self.request_attention(AttentionRequest {
            page_id,
            session_id: target_id,
            action: AttentionAction::Jump,
        })
    }

    /// Back restores one interruption, independent of any remaining alerts.
    pub(crate) fn return_from_attention(&mut self) -> bool {
        let Some(target) = self.attention_return_target() else {
            return false;
        };
        self.request_attention(AttentionRequest {
            page_id: target.page_id.clone(),
            session_id: target.id,
            action: AttentionAction::Back,
        })
    }

    /// Jumps to the highest-priority unfocused session needing attention.
    /// With no remaining alerts, unwind one interruption.
    pub fn jump_next_attention(&mut self) -> bool {
        if let Some((_, _, target_id)) = self.attention_candidates().into_iter().next() {
            return self.jump_to_attention(target_id);
        }
        if self.can_return_from_attention() {
            return self.return_from_attention();
        }
        self.inform(tr!("notify.noAttention"));
        false
    }

    /// Aggregate used by integration tests for terminals and file transfers.
    #[cfg(all(test, unix))]
    pub(crate) fn notification_bell_count(&self) -> usize {
        let focused = self.visible_terminal_id();
        let mut seen = std::collections::HashSet::new();
        let mut terminal = 0usize;
        for session in &self.sessions {
            if self.session_attention_priority(session, focused).is_some() {
                seen.insert(session.id);
                terminal += 1;
            }
        }
        for alert in self.notify_core.active_alerts() {
            if Some(alert.session_id) != focused && seen.insert(alert.session_id) {
                terminal += 1;
            }
        }
        terminal + self.inbox.notification_summary().total()
    }

    /// In Work mode, the current workspace already shows its own terminal signals.
    /// The Overview tab in Control mode covers every workspace. Files are global.
    pub(crate) fn control_switch_attention(&self) -> Option<ControlAttention> {
        let focused = self.visible_terminal_id();
        let work = !self.in_control_mode();
        let mut blocked = 0usize;
        let mut error = 0usize;
        for session in &self.sessions {
            if work && session.page_id == self.config.active_page_id {
                continue;
            }
            match self.session_attention_kind(session, focused) {
                Some(AlertKind::Blocked) => blocked += 1,
                Some(AlertKind::Error) => error += 1,
                _ => {}
            }
        }
        #[cfg(unix)]
        let (unread_files, pending_files, failed_files) = {
            let s = self.inbox.notification_summary();
            (
                s.unread_received,
                s.pending_decisions,
                s.failed_downloads + s.failed_uploads,
            )
        };
        #[cfg(not(unix))]
        let (unread_files, pending_files, failed_files) = (0usize, 0usize, 0usize);

        let board_unread = self.notify_core.total_board_unread();
        let board_unpicked = self.notify_core.total_board_unpicked();

        if error > 0
            || blocked > 0
            || unread_files > 0
            || pending_files > 0
            || failed_files > 0
            || board_unread > 0
            || board_unpicked > 0
        {
            Some(ControlAttention {
                blocked,
                error,
                unread_files,
                pending_files,
                failed_files,
                board_unread,
                board_unpicked,
            })
        } else {
            None
        }
    }

    pub(crate) fn refresh_notify_hud(&mut self) {
        let theme = crate::ui::UiTheme::for_state(self);
        let alerts = self.notify_core.active_unified_alerts();
        let extra = self.notify_center.hidden_unread_unified_count(&alerts);
        self.notify_hud
            .sync_unified(&alerts, extra, &self.config, theme);
    }

    /// Triggers an immediate sample notification respecting the current delivery mode
    /// (Card only, Sound only, or Card + Sound) so users can inspect HUD & chime live.
    pub fn preview_notification(&mut self) {
        let (hud_on, sound_on) = match &self.panel {
            crate::app::Panel::Settings(form) => (form.notify_hud, form.notify_sound),
            _ => (self.config.notify_hud, self.config.notify_sound),
        };
        if !hud_on && !sound_on {
            self.inform(tr!("settings.notifyPreviewOffHint"));
            return;
        }
        let step = self.notify_preview_step;
        self.notify_preview_step = step.wrapping_add(1);
        let (kind, machine, tab) = match step % 4 {
            0 => (AlertKind::Blocked, "Build 01", "deploy"),
            1 => (AlertKind::Error, "GPU Lab", "eval-oom"),
            2 => (AlertKind::Done, "Retty", "cargo test"),
            _ => (AlertKind::Bell, "Build 01", "ssh"),
        };
        if hud_on {
            let theme = crate::ui::UiTheme::for_state(self);
            self.notify_hud
                .show_preview(kind, machine, tab, theme, self.last_clock);
        }
        if sound_on {
            self.chime_player.play(kind);
        }
    }

    pub(crate) fn short_notification_title(
        &self,
        id: usize,
        page_id: &str,
        home: &std::path::Path,
    ) -> String {
        let Some(session) = self.session(id) else {
            return String::new();
        };
        let custom = self
            .pages
            .get(page_id)
            .and_then(|view| view.tab_meta.get(&id))
            .and_then(|meta| meta.title.as_deref());
        let entry = crate::tab_title::entry(
            id,
            crate::tab_title::TitleInput {
                shell: &session.shell_name,
                program: session.program_title(),
                cwd: session.display_cwd(),
                home,
            },
            custom,
        );
        crate::tab_title::titles(&[entry])
            .remove(&id)
            .unwrap_or_else(|| session.shell_name.clone())
    }

    pub(crate) fn poll_notifications(&mut self, clock: f64, tx: &mut Tx) -> bool {
        self.prune_zombie_notifications();
        // Check the current deadline so an old wake cannot remove a newer preview.
        if self
            .notify_hud
            .preview_until()
            .is_some_and(|due| clock >= due)
        {
            self.refresh_notify_hud();
        }
        super::wake::set_deadline(
            tx,
            super::wake::NOTIFY_PREVIEW,
            self.notify_hud.preview_until(),
        );
        let visible = self.visible_terminal_id();
        let focus_state = (self.window_focused, visible);
        let mut actions = if self.last_notify_focus != Some(focus_state) {
            self.last_notify_focus = Some(focus_state);
            if self.window_focused {
                if let Some(sid) = visible {
                    self.notify_center.mark_session_read(sid);
                }
                if let Some(page_id) = self.visible_board_page() {
                    self.notify_center.mark_board_read(&page_id);
                }
            }
            self.notify_core.step_unified(
                NotifyEvent::FocusChanged {
                    window_focused: self.window_focused,
                    focused_session: visible,
                },
                clock,
            )
        } else {
            Vec::new()
        };

        let visible_board = self.visible_board_page();
        if self.last_notify_board_focus != visible_board {
            self.last_notify_board_focus = visible_board.clone();
            if self.window_focused
                && let Some(page_id) = visible_board.as_deref()
            {
                self.notify_center.mark_board_read(page_id);
            }
            actions.extend(self.notify_core.step_unified(
                NotifyEvent::BoardFocusChanged {
                    viewing_board_page: visible_board,
                },
                clock,
            ));
        }

        let lang = self.config.appearance.language.messages();
        let mut home: Option<std::path::PathBuf> = None;
        for idx in 0..self.sessions.len() {
            let session = &self.sessions[idx];
            let id = session.id;
            if !session.alive() || self.reattaching_notify_seed.contains(&id) {
                continue;
            }
            let bell_count = session.bell_count();
            let activity = activity_of(session);
            if !self.notify_core.needs_observe(id, activity, bell_count) {
                continue;
            }
            let home_ref = home.get_or_insert_with(crate::config::home_dir);
            let page_id = session.page_id.clone();
            let machine_name = self
                .config
                .page(&page_id)
                .and_then(|p| self.config.machine(&p.machine_id))
                .map(|m| m.display_name(lang).to_owned())
                .unwrap_or_else(|| tr!(@get lang, "machine.local").to_owned());
            let tab_title = self.short_notification_title(id, &page_id, home_ref);
            let snap = SessionSignalSnapshot {
                session_id: id,
                page_id,
                machine_name,
                tab_title,
                activity,
                bell_count,
            };
            actions.extend(
                self.notify_core
                    .step_unified(NotifyEvent::SessionObserved(snap), clock),
            );
        }

        if self.notify_core.has_active_alerts() || self.notify_core.has_pending() {
            actions.extend(self.notify_core.step_unified(NotifyEvent::Tick, clock));
        }
        let changed = self.apply_notify_actions(actions, Some(tx));
        self.poll_notify_push(clock, tx);
        changed
    }

    fn poll_notify_push(&mut self, clock: f64, tx: &mut Tx) {
        let _ = self.notify_push.poll_test_result();
        if !self.config.notify_push.enabled || !self.config.notify_push.is_configured() {
            return;
        }
        let push_cfg = self.config.notify_push.clone();
        let lang = self.config.appearance.language.messages();
        let focused_sid = self.focused_id();
        let window_focused = self.window_focused;
        let scan_kw = !push_cfg.keywords.is_empty();
        let delay_secs = self.config.notify_delay_secs;
        let mut home: Option<std::path::PathBuf> = None;
        let mut to_send = Vec::new();
        for idx in 0..self.sessions.len() {
            let session = &self.sessions[idx];
            let id = session.id;
            if !session.alive() || self.reattaching_notify_seed.contains(&id) {
                continue;
            }
            let bell_count = session.bell_count();
            let activity = activity_of(session);
            let focused = window_focused && focused_sid == Some(id);
            let needs_obs = self
                .notify_push
                .monitor
                .needs_observe(id, activity, bell_count);
            if !needs_obs && !scan_kw {
                continue;
            }
            let home_ref = home.get_or_insert_with(crate::config::home_dir);
            let page_id = session.page_id.clone();
            let machine_name = self
                .config
                .page(&page_id)
                .and_then(|p| self.config.machine(&p.machine_id))
                .map(|m| m.display_name(lang).to_owned())
                .unwrap_or_else(|| tr!(@get lang, "machine.local").to_owned());
            let tab_title = self.short_notification_title(id, &page_id, home_ref);
            let meta = crate::notify::push::PushSessionMeta {
                machine_name,
                tab_title,
                agent_name: None,
            };
            if needs_obs {
                let snap = crate::notify::push::PushSessionSnap {
                    session_id: id,
                    activity,
                    bell_count,
                    meta: meta.clone(),
                };
                to_send.extend(
                    self.notify_push
                        .monitor
                        .observe_session(&push_cfg, delay_secs, clock, focused, &snap),
                );
            }
            if scan_kw {
                let screen = self.sessions[idx].screen();
                let rows = screen.size().0.get();
                let hash = (0..rows).fold(0u64, |acc, r| {
                    acc.rotate_left(7) ^ screen.visible_row_hash(r)
                });
                to_send.extend(self.notify_push.monitor.scan_keywords(
                    &push_cfg,
                    clock,
                    focused,
                    id,
                    hash,
                    || screen.contents(),
                    meta,
                ));
            }
        }
        if self.notify_push.monitor.has_pending() {
            to_send.extend(self.notify_push.monitor.tick(
                &push_cfg,
                clock,
                window_focused,
                focused_sid,
            ));
        }
        for msg in to_send {
            self.notify_push
                .enqueue(&push_cfg, msg, lang, std::sync::Arc::clone(&self.wake));
        }
        if let Some(wait) = self.notify_push.monitor.next_wake(clock) {
            tx.wake_after_key(super::wake::NOTIFY_PUSH, wait);
        } else {
            tx.cancel_wake(super::wake::NOTIFY_PUSH);
        }
    }

    #[cfg(test)]
    pub(crate) fn apply_notify_effects_for_test(&mut self, effects: Vec<NotifyEffect>) {
        let actions = effects
            .into_iter()
            .map(|effect| match effect {
                NotifyEffect::SyncHud(alerts) => NotifyAction::SyncHud(
                    alerts
                        .into_iter()
                        .map(|item| NotifyAlert {
                            id: item.id,
                            target: item.target(),
                            page_id: item.page_id,
                            machine_name: item.machine_name,
                            title: item.tab_title,
                            kind: NotifyAlertKind::from(item.kind),
                            board_reason: None,
                            human_unread: 0,
                            unpicked_count: 0,
                            created_at: item.created_at,
                            expires_at: item.expires_at,
                        })
                        .collect(),
                ),
                NotifyEffect::PlayChime(kind) => {
                    NotifyAction::PlayChime(NotifyAlertKind::from(kind))
                }
                NotifyEffect::FlashBell {
                    session_id,
                    bell_count,
                } => NotifyAction::FlashBell {
                    session_id,
                    bell_count,
                },
                NotifyEffect::FocusSession {
                    session_id,
                    page_id,
                } => NotifyAction::FocusSession {
                    session_id,
                    page_id,
                },
                NotifyEffect::WakeAfter(d) => NotifyAction::WakeAfter(d),
            })
            .collect();
        let _ = self.apply_notify_actions(actions, None);
    }

    pub(crate) fn apply_notify_actions(
        &mut self,
        actions: Vec<NotifyAction>,
        tx: Option<&mut Tx>,
    ) -> bool {
        if actions.is_empty() {
            if let Some(tx) = tx
                && !self.notify_core.has_active_alerts()
                && !self.notify_core.has_pending()
            {
                tx.cancel_wake(super::wake::NOTIFY_CORE);
            }
            return false;
        }
        let mut now: Option<Instant> = None;
        let mut min_wake: Option<std::time::Duration> = None;
        let mut changed = false;
        for action in actions {
            match action {
                NotifyAction::SyncHud(alerts) => {
                    let now = *now.get_or_insert_with(Instant::now);
                    self.notify_center.record_unified_alerts(&alerts, now);
                    let extra = self.notify_center.hidden_unread_unified_count(&alerts);
                    let theme = crate::ui::UiTheme::for_state(self);
                    self.notify_hud
                        .sync_unified(&alerts, extra, &self.config, theme);
                    changed = true;
                }
                NotifyAction::PlayChime(kind) => {
                    self.last_aux_chime_at = Some(self.last_clock);
                    self.chime_player.play(kind.chime_kind());
                }
                NotifyAction::FlashBell {
                    session_id,
                    bell_count,
                } => {
                    self.bell_flash
                        .insert(session_id, (bell_count, self.last_clock + 0.48));
                    changed = true;
                }
                NotifyAction::FocusSession {
                    session_id,
                    page_id,
                } => {
                    self.focus_notification_target(session_id, &page_id);
                    changed = true;
                }
                NotifyAction::FocusBoard { page_id } => {
                    self.focus_board_notification_target(&page_id);
                    changed = true;
                }
                NotifyAction::BoardBadgeChanged { .. } => {
                    changed = true;
                }
                NotifyAction::WakeAfter(duration) => {
                    min_wake = Some(min_wake.map_or(duration, |cur| cur.min(duration)));
                }
            }
        }
        if let Some(tx) = tx {
            if let Some(delay) = min_wake {
                tx.wake_after_key(super::wake::NOTIFY_CORE, delay);
            } else {
                tx.cancel_wake(super::wake::NOTIFY_CORE);
            }
        }
        changed
    }
}
