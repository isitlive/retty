//! Desktop notification orchestration: feeds `NotifyCore`, archives every alert in
//! `NotificationCenter`, drives the floating HUD overlay, and handles jump/clear actions.

use std::time::Instant;

use rune::Tx;

use super::{AppState, DrawerTab};
use crate::core::notify::{
    AlertKind, NotifyEffect, NotifyEvent, NotifyPolicy, SessionActivity, SessionSignalSnapshot,
};
use crate::terminal::TerminalSession;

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
            settle_delay_secs: self.config.notify_delay_secs,
            scope: self.config.notify_scope,
        };
        let effects = self
            .notify_core
            .step(NotifyEvent::PolicyUpdated(policy), self.last_clock);
        self.apply_notify_effects(effects, None);
    }

    pub(crate) fn notify_session_removed(&mut self, id: usize) {
        if self
            .attention_return
            .as_ref()
            .is_some_and(|(_, sid)| *sid == id)
        {
            self.attention_return = None;
        }
        self.notify_center.remove_session(id);
        #[cfg(unix)]
        self.notify_acked_signals.remove(&id);
        self.notify_push.remove_session(id);
        let effects = self
            .notify_core
            .step(NotifyEvent::SessionRemoved(id), self.last_clock);
        self.apply_notify_effects(effects, None);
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
        #[cfg(unix)]
        self.signals_seen.remove(&id);
        self.notify_center.remove_session(id);
        self.notify_session_removed(id);
        self.refresh_notify_hud();
    }

    pub fn dismiss_notification(&mut self, alert_id: u64) {
        self.notify_center.mark_read(alert_id);
        let effects = self
            .notify_core
            .step(NotifyEvent::Dismiss(alert_id), self.last_clock);
        self.apply_notify_effects(effects, None);
    }

    pub fn activate_notification(&mut self, alert_id: u64) {
        self.notify_center.mark_read(alert_id);
        let archived = self
            .notify_center
            .find(alert_id)
            .map(|r| (r.session_id, r.page_id.clone()));
        let target_sid = archived.as_ref().map(|(sid, _)| *sid).or_else(|| {
            self.notify_core
                .active_alerts()
                .iter()
                .find(|a| a.id == alert_id)
                .map(|a| a.session_id)
        });
        if self.attention_return.is_none()
            && let Some(cur) = self.focused_id()
            && target_sid != Some(cur)
        {
            self.attention_return = Some((self.active_page_id(), cur));
        }
        let effects = self
            .notify_core
            .step(NotifyEvent::Activate(alert_id), self.last_clock);
        let focused_by_core = effects
            .iter()
            .any(|e| matches!(e, NotifyEffect::FocusSession { .. }));
        self.apply_notify_effects(effects, None);
        if !focused_by_core && let Some((session_id, page_id)) = archived {
            self.focus_notification_target(session_id, &page_id);
        }
        if self.notifications_open() {
            self.close_drawer();
        }
    }

    pub(crate) fn can_return_from_attention(&self) -> bool {
        let Some((page, sid)) = &self.attention_return else {
            return false;
        };
        self.config.page(page).is_some()
            && self.session(*sid).is_some_and(|s| s.alive())
            && (self.active_page_id() != *page || self.focused_id() != Some(*sid))
    }

    fn prune_zombie_notifications(&mut self) {
        if self.attention_return.as_ref().is_some_and(|(page, sid)| {
            self.config.page(page).is_none()
                || !self.session(*sid).is_some_and(|s| s.alive())
                || (self.active_page_id() == *page && self.focused_id() == Some(*sid))
        }) {
            self.attention_return = None;
        }
        if self
            .notify_center
            .records()
            .iter()
            .any(|r| !self.sessions.iter().any(|s| s.id == r.session_id))
        {
            let live: std::collections::HashSet<usize> =
                self.sessions.iter().map(|s| s.id).collect();
            self.notify_center
                .retain_sessions(|sid| live.contains(&sid));
            self.refresh_notify_hud();
        }
    }

    /// Plays a calm attention chime for non-PTY interrupts (incoming files, transfer failures,
    /// and Agent tool pushes via `retty view`), honoring user sound/scope preferences and rate limit.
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
        let open_canvas = self.scratchpad.unread(session_id) > 0;
        self.notify_center.mark_session_read(session_id);
        if self.config.page(page_id).is_some() {
            self.select_page(page_id);
        }
        if self.session(session_id).is_some() {
            self.activate_terminal(session_id);
            if open_canvas && !self.scratchpad_dock_visible() && !self.scratchpad_open() {
                self.open_scratchpad();
            }
        }
    }

    pub fn open_notifications(&mut self) {
        self.prune_zombie_notifications();
        self.tools_machine = None;
        self.tools_picker = false;
        self.select_drawer_tab(DrawerTab::Notifications);
    }

    pub fn notifications_open(&self) -> bool {
        self.tools_open && matches!(self.drawer_tab, DrawerTab::Notifications)
    }

    fn session_attention_kind(
        &self,
        session: &TerminalSession,
        focused: Option<usize>,
    ) -> Option<AlertKind> {
        let sid = session.id;
        if Some(sid) == focused {
            return None;
        }
        if !session.alive() {
            return None;
        }
        let activity = activity_of(session);
        #[cfg(unix)]
        let signal_acked = session.program_signal().is_some_and(|(seq, _)| {
            seq <= self.notify_acked_signals.get(&sid).copied().unwrap_or(0)
        });
        #[cfg(not(unix))]
        let signal_acked = false;
        let alert_kind = self
            .notify_core
            .active_alerts()
            .iter()
            .find(|a| a.session_id == sid)
            .map(|a| a.kind);
        if (activity == SessionActivity::Blocked && !signal_acked)
            || alert_kind == Some(AlertKind::Blocked)
        {
            return Some(AlertKind::Blocked);
        }
        if (activity == SessionActivity::Error && !signal_acked)
            || alert_kind == Some(AlertKind::Error)
        {
            return Some(AlertKind::Error);
        }
        let has_unread_pad = self.scratchpad.unread(sid) > 0;
        #[cfg(unix)]
        let has_unseen_done = session.program_signal().is_some_and(|(seq, st)| {
            matches!(st, retty_daemon::program::State::Done)
                && seq > self.signals_seen.get(&sid).copied().unwrap_or(0)
                && !signal_acked
        });
        #[cfg(not(unix))]
        let has_unseen_done = false;
        if has_unread_pad || has_unseen_done || alert_kind == Some(AlertKind::Done) {
            return Some(AlertKind::Done);
        }
        let has_unseen_bell =
            session.bell_count() > self.bells_seen.get(&sid).copied().unwrap_or(0);
        if has_unseen_bell || alert_kind == Some(AlertKind::Bell) {
            return Some(AlertKind::Bell);
        }
        None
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

    /// Live signals can arrive before the delayed notification, or with
    /// desktop notifications disabled. Prefer an existing history row for
    /// the same session and kind, including when the user marked it read.
    pub(crate) fn unrecorded_attention(&self) -> impl Iterator<Item = (usize, AlertKind)> + '_ {
        let focused = self.focused_id();
        self.sessions.iter().filter_map(move |session| {
            let id = session.id;
            let kind = self.session_attention_kind(session, focused)?;
            (!self
                .notify_center
                .records()
                .iter()
                .any(|r| r.session_id == id && r.kind == kind))
            .then_some((id, kind))
        })
    }

    /// Zero-allocation `(best_priority, count)` summary across unfocused live sessions.
    pub(crate) fn attention_summary(&self) -> Option<(u8, usize)> {
        if self.sessions.is_empty() {
            return None;
        }
        let focused = self.focused_id();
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
    /// `2` = Unread Scratchpad reply or Done/active alert, `3` = Unseen terminal bell.
    pub fn attention_candidates(&self) -> Vec<(u8, String, usize)> {
        if self.attention_summary().is_none() {
            return Vec::new();
        }
        let focused = self.focused_id();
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
        if let Some(current_id) = self.focused_id()
            && self.attention_return.is_none()
            && target_id != current_id
        {
            self.attention_return = Some((self.active_page_id(), current_id));
        }
        if !matches!(self.panel, crate::app::Panel::None) {
            self.close_panel();
        }
        self.close_drawer();
        self.focus_notification_target(target_id, &page_id);
        true
    }

    /// Jumps to the highest-priority unfocused session needing attention.
    /// When no attention sessions remain, returns to the saved origin session if still live.
    pub fn jump_next_attention(&mut self) -> bool {
        if let Some((_, _, target_id)) = self.attention_candidates().into_iter().next() {
            return self.jump_to_attention(target_id);
        }
        if let Some((ret_page, ret_id)) = self.attention_return.take()
            && self.config.page(&ret_page).is_some()
            && self.session(ret_id).is_some()
            && (self.active_page_id() != ret_page || self.focused_id() != Some(ret_id))
        {
            if !matches!(self.panel, crate::app::Panel::None) {
                self.close_panel();
            }
            self.focus_notification_target(ret_id, &ret_page);
            return true;
        }
        self.acknowledge(tr!("notify.noAttention"));
        false
    }

    /// Acknowledges a session's current live notification signal (program signal sequence,
    /// terminal bell count, or unread Canvas) so dismissing or clearing it from the Notification
    /// Center never resurrects the same signal on the next frame.
    fn acknowledge_session_attention(&mut self, sid: usize, kind: AlertKind) {
        let mut bell_count = None;
        #[cfg(unix)]
        let mut program_signal = None;
        if let Some(session) = self.session(sid) {
            bell_count = Some(session.bell_count());
            #[cfg(unix)]
            {
                program_signal = session.program_signal();
            }
        }
        #[cfg(unix)]
        if let Some((seq, st)) = program_signal {
            let matches_kind = matches!(
                (kind, st),
                (AlertKind::Blocked, retty_daemon::program::State::Blocked)
                    | (AlertKind::Error, retty_daemon::program::State::Error)
                    | (AlertKind::Done, retty_daemon::program::State::Done)
            );
            if matches_kind {
                let entry = self.notify_acked_signals.entry(sid).or_insert(0);
                *entry = (*entry).max(seq);
                if matches!(
                    st,
                    retty_daemon::program::State::Done | retty_daemon::program::State::Error
                ) {
                    let seen = self.signals_seen.entry(sid).or_insert(0);
                    *seen = (*seen).max(seq);
                }
            }
        }
        if kind == AlertKind::Bell
            && let Some(bells) = bell_count
        {
            let seen = self.bells_seen.entry(sid).or_insert(0);
            *seen = (*seen).max(bells);
        }
        if kind == AlertKind::Done {
            self.scratchpad.mark_read(sid);
        }
        let active_ids: Vec<u64> = self
            .notify_core
            .active_alerts()
            .iter()
            .filter(|a| a.session_id == sid && a.kind == kind)
            .map(|a| a.id)
            .collect();
        let mut effects = Vec::new();
        for alert_id in active_ids {
            effects.extend(
                self.notify_core
                    .step(NotifyEvent::Dismiss(alert_id), self.last_clock),
            );
        }
        self.apply_notify_effects(effects, None);
    }

    /// Unified count of items that "Mark all read" will mark as read (terminal unread + live
    /// terminal signals + unread received files + unacknowledged failed transfer alerts).
    pub(crate) fn notification_unread_total(&self) -> usize {
        let terminal = self.notify_center.unread_count() + self.unrecorded_attention().count();
        #[cfg(unix)]
        let files = self.inbox.notification_summary().acknowledgeable();
        #[cfg(not(unix))]
        let files = 0;
        terminal + files
    }

    /// Unified count shown on the top-right bell badge (`notification_unread_total` plus any
    /// incoming transfers explicitly awaiting user confirmation/resume).
    pub(crate) fn notification_bell_count(&self) -> usize {
        let terminal = self.notify_center.unread_count() + self.unrecorded_attention().count();
        #[cfg(unix)]
        let files = self.inbox.notification_summary().total();
        #[cfg(not(unix))]
        let files = 0;
        terminal + files
    }

    /// Whether the Notification Center header "Clear" action has anything to clear or dismiss.
    pub(crate) fn notification_clearable(&self) -> bool {
        let has_terminal = !self.notify_center.records().is_empty()
            || self.unrecorded_attention().next().is_some();
        #[cfg(unix)]
        let has_files = self.inbox.notification_summary().acknowledgeable() > 0;
        #[cfg(not(unix))]
        let has_files = false;
        has_terminal || has_files
    }

    pub fn dismiss_live_notification(&mut self, session_id: usize, kind: AlertKind) {
        self.acknowledge_session_attention(session_id, kind);
        self.refresh_notify_hud();
    }

    pub fn remove_notification_record(&mut self, id: u64) {
        let target = self.notify_center.find(id).map(|r| (r.session_id, r.kind));
        self.notify_center.remove(id);
        let effects = self
            .notify_core
            .step(NotifyEvent::Dismiss(id), self.last_clock);
        self.apply_notify_effects(effects, None);
        if let Some((session_id, kind)) = target {
            self.acknowledge_session_attention(session_id, kind);
        }
        self.refresh_notify_hud();
    }

    pub fn mark_all_notifications_read(&mut self) {
        let now = Instant::now();
        let home = crate::config::home_dir();
        let lang = self.config.appearance.language.messages();
        let live: Vec<(usize, AlertKind)> = self.unrecorded_attention().collect();
        for (sid, kind) in live {
            if let Some(page_id) = self.session(sid).map(|s| s.page_id.clone()) {
                let machine_name = self
                    .config
                    .page(&page_id)
                    .and_then(|p| self.config.machine(&p.machine_id))
                    .map(|m| m.display_name(lang).to_owned())
                    .unwrap_or_else(|| tr!(@get lang, "machine.local").to_owned());
                let tab_title = self.short_notification_title(sid, &page_id, &home);
                self.notify_center.record_live_read(
                    sid,
                    page_id,
                    machine_name,
                    tab_title,
                    kind,
                    now,
                );
            }
            self.acknowledge_session_attention(sid, kind);
        }
        let unread_targets: Vec<(usize, AlertKind)> = self
            .notify_center
            .records()
            .iter()
            .filter(|r| r.unread)
            .map(|r| (r.session_id, r.kind))
            .collect();
        for (sid, kind) in unread_targets {
            self.acknowledge_session_attention(sid, kind);
        }
        self.notify_center.mark_all_read();
        let active_ids: Vec<u64> = self
            .notify_core
            .active_alerts()
            .iter()
            .map(|a| a.id)
            .collect();
        let mut effects = Vec::new();
        for id in active_ids {
            effects.extend(
                self.notify_core
                    .step(NotifyEvent::Dismiss(id), self.last_clock),
            );
        }
        self.apply_notify_effects(effects, None);
        #[cfg(unix)]
        self.inbox.acknowledge_notifications();
        self.refresh_notify_hud();
    }

    pub fn clear_notifications(&mut self) {
        let mut targets: Vec<(usize, AlertKind)> = self.unrecorded_attention().collect();
        targets.extend(
            self.notify_center
                .records()
                .iter()
                .map(|r| (r.session_id, r.kind)),
        );
        targets.extend(
            self.notify_core
                .active_alerts()
                .iter()
                .map(|a| (a.session_id, a.kind)),
        );
        self.notify_center.clear();
        for (sid, kind) in targets {
            self.acknowledge_session_attention(sid, kind);
        }
        let ids: Vec<u64> = self
            .notify_core
            .active_alerts()
            .iter()
            .map(|a| a.id)
            .collect();
        let mut effects = Vec::new();
        for id in ids {
            effects.extend(
                self.notify_core
                    .step(NotifyEvent::Dismiss(id), self.last_clock),
            );
        }
        self.apply_notify_effects(effects, None);
        #[cfg(unix)]
        self.inbox.acknowledge_notifications();
        self.refresh_notify_hud();
    }

    pub(crate) fn refresh_notify_hud(&mut self) {
        let dark =
            crate::render::Palette::from_appearance(self.appearance(), self.system_dark.get()).0;
        let lang = self.config.appearance.language.messages();
        let alerts = self.notify_core.active_alerts();
        let extra = self.notify_center.hidden_unread_count(alerts);
        self.notify_hud.sync(alerts, extra, dark, lang);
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

    pub(crate) fn poll_notifications(&mut self, clock: f64, tx: &mut Tx) {
        self.prune_zombie_notifications();
        if self.window_focused
            && let Some(sid) = self.focused_id()
        {
            self.notify_center.mark_session_read(sid);
        }
        let mut effects = self.notify_core.step(
            NotifyEvent::FocusChanged {
                window_focused: self.window_focused,
                focused_session: self.focused_id(),
            },
            clock,
        );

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
            effects.extend(
                self.notify_core
                    .step(NotifyEvent::SessionObserved(snap), clock),
            );
        }

        if !self.notify_core.active_alerts().is_empty() || self.notify_core.has_pending() {
            effects.extend(self.notify_core.step(NotifyEvent::Tick, clock));
        }
        self.apply_notify_effects(effects, Some(tx));
        self.poll_notify_push(clock, tx);
    }

    fn poll_notify_push(&mut self, clock: f64, tx: &mut Tx) {
        let _ = self.notify_push.poll_test_result();
        let push_cfg = self.config.notify_push.clone();
        if !push_cfg.enabled || !push_cfg.is_configured() {
            return;
        }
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
        self.apply_notify_effects(effects, None);
    }

    pub(super) fn apply_notify_effects(&mut self, effects: Vec<NotifyEffect>, tx: Option<&mut Tx>) {
        let dark =
            crate::render::Palette::from_appearance(self.appearance(), self.system_dark.get()).0;
        let now = Instant::now();
        let mut min_wake: Option<std::time::Duration> = None;
        for effect in effects {
            match effect {
                NotifyEffect::SyncHud(alerts) => {
                    self.notify_center.record_alerts(&alerts, now);
                    let extra = self.notify_center.hidden_unread_count(&alerts);
                    let lang = self.config.appearance.language.messages();
                    self.notify_hud.sync(&alerts, extra, dark, lang);
                }
                NotifyEffect::PlayChime(kind) => {
                    self.last_aux_chime_at = Some(self.last_clock);
                    self.chime_player.play(kind);
                }
                NotifyEffect::FocusSession {
                    session_id,
                    page_id,
                } => {
                    self.focus_notification_target(session_id, &page_id);
                }
                NotifyEffect::WakeAfter(duration) => {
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
    }
}
