//! Thin Desktop Shell adapter over `retty_core::recovery::RecoveryCore`.
//!
//! Reattaches existing PTYs only. Never infers that a timeout means the program
//! is gone, and never reruns init, queued input, or a failed create. All backoff,
//! clock-skew, and probe-generation decisions live in pure zero-I/O `RecoveryCore`.

use super::*;
use crate::core::recovery::{
    RecoveryCore, RecoveryEffect, RecoveryEvent, RecoverySessionSnapshot, RecoverySessionStatus,
};
use std::{
    sync::mpsc,
    time::{Instant, SystemTime, UNIX_EPOCH},
};

type Restored = Result<Option<(DaemonLink, TerminalSession)>, String>;

pub(super) struct Recovery {
    core: RecoveryCore,
    epoch: Instant,
    scroll: HashMap<usize, usize>,
    local: Option<(usize, mpsc::Receiver<Restored>)>,
    dirty: bool,
    next_due_ms: Option<u64>,
    last_clock_ms: u64,
    last_window_focused: Option<bool>,
    last_sessions_sig: Option<u64>,
    #[cfg(test)]
    tick_count: usize,
}

impl Default for Recovery {
    fn default() -> Self {
        Self {
            core: RecoveryCore::new(),
            epoch: Instant::now(),
            scroll: HashMap::new(),
            local: None,
            dirty: true,
            next_due_ms: None,
            last_clock_ms: 0,
            last_window_focused: None,
            last_sessions_sig: None,
            #[cfg(test)]
            tick_count: 0,
        }
    }
}

fn clock_to_ms(clock: f64) -> Option<u64> {
    (clock.is_finite() && clock >= 0.0).then(|| (clock * 1000.0).floor() as u64)
}

impl Recovery {
    fn now_mono_ms(&self) -> u64 {
        self.epoch.elapsed().as_millis().min(u64::MAX as u128) as u64
    }

    fn now_wall_ms() -> u64 {
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default()
            .as_millis()
            .min(u64::MAX as u128) as u64
    }
}

impl AppState {
    /// A network-change notification and a wake notification share this path.
    /// The actual validation is asynchronous and coalesced per machine.
    pub fn network_changed(&mut self) {
        let _ = self.recovery.core.step(RecoveryEvent::NetworkChanged);
        self.recovery.dirty = true;
    }

    pub(crate) fn cancel_recovery(&mut self, id: usize) {
        let _ = self.recovery.core.step(RecoveryEvent::CancelSession { id });
        self.recovery.dirty = true;
        self.recovery.scroll.remove(&id);
        if self.recovery.local.as_ref().is_some_and(|job| job.0 == id) {
            self.recovery.local = None;
        }
    }

    pub(crate) fn cancel_host_recovery(&mut self, host: &str) {
        let _ = self.recovery.core.step(RecoveryEvent::CancelHost {
            host: host.to_owned(),
        });
        self.recovery.dirty = true;
    }

    pub(crate) fn finish_probe(
        &mut self,
        host: &str,
        probe: u64,
        current: bool,
        result: Result<(), String>,
    ) {
        let (ok, error) = match result {
            Ok(()) => (true, None),
            Err(err) => (false, Some(err)),
        };
        let effects = self.recovery.core.step(RecoveryEvent::ProbeFinished {
            host: host.to_owned(),
            probe_id: probe,
            current_generation: current,
            ok,
            error,
        });
        self.recovery.dirty = true;
        for effect in effects {
            if let RecoveryEffect::DisconnectHostSessions { host, error } = effect {
                crate::debug_log::log(
                    retty_net::diag::LogLevel::Warn,
                    "recovery",
                    format!("[host={host}] probe failed, disconnecting sessions: {error}"),
                );
                for session in &mut self.sessions {
                    if session.hosted_remote
                        && session.alive()
                        && self
                            .config
                            .page(&session.page_id)
                            .is_some_and(|page| page.machine_id == host)
                    {
                        session.disconnect(SessionStatus::Lost(error.clone()));
                    }
                }
            }
        }
    }

    fn recovery_session_snapshots(&self) -> Vec<RecoverySessionSnapshot> {
        self.sessions
            .iter()
            .map(|session| {
                let host = self
                    .config
                    .page(&session.page_id)
                    .map(|page| page.machine_id.clone())
                    .unwrap_or_default();
                let status = match session.status() {
                    SessionStatus::Running => RecoverySessionStatus::Running,
                    SessionStatus::Connecting(_) => RecoverySessionStatus::Connecting,
                    SessionStatus::Lost(reason) => RecoverySessionStatus::Lost {
                        needs_login: crate::deploy::needs_login(reason),
                    },
                    SessionStatus::Dormant | SessionStatus::Exited(_) | SessionStatus::Missing => {
                        RecoverySessionStatus::Inactive
                    }
                };
                RecoverySessionSnapshot {
                    id: session.id,
                    host,
                    hosted_remote: session.hosted_remote,
                    has_daemon_id: session.daemon_id().is_some(),
                    status,
                }
            })
            .collect()
    }

    fn recovery_sessions_fingerprint(&self) -> u64 {
        use std::hash::{Hash, Hasher};
        let mut hasher = std::collections::hash_map::DefaultHasher::new();
        self.sessions.len().hash(&mut hasher);
        for session in &self.sessions {
            session.id.hash(&mut hasher);
            session.hosted_remote.hash(&mut hasher);
            session.daemon_id().is_some().hash(&mut hasher);
            if let Some(page) = self.config.page(&session.page_id) {
                page.machine_id.hash(&mut hasher);
            }
            let status_tag: u8 = match session.status() {
                SessionStatus::Running => 0,
                SessionStatus::Connecting(_) => 1,
                SessionStatus::Lost(reason) => {
                    if crate::deploy::needs_login(reason) {
                        2
                    } else {
                        3
                    }
                }
                SessionStatus::Dormant => 4,
                SessionStatus::Exited(_) => 5,
                SessionStatus::Missing => 6,
            };
            status_tag.hash(&mut hasher);
        }
        hasher.finish()
    }

    pub(super) fn poll_recovery(&mut self, clock: f64, tx: &mut Tx) -> bool {
        let mut changed = false;

        let saved_scroll = &mut self.recovery.scroll;
        for session in &mut self.sessions {
            match session.status() {
                SessionStatus::Lost(_) | SessionStatus::Connecting(_) => {
                    if session.scroll_offset() > 0 {
                        saved_scroll
                            .entry(session.id)
                            .or_insert_with(|| session.scroll_offset());
                    }
                }
                SessionStatus::Running => {
                    if let Some(offset) = saved_scroll.get(&session.id).copied()
                        && session.history_len() >= offset
                    {
                        session.scroll_to(offset);
                        if session.scroll_offset() == offset {
                            saved_scroll.remove(&session.id);
                        }
                        changed = true;
                    }
                }
                SessionStatus::Dormant | SessionStatus::Exited(_) | SessionStatus::Missing => {
                    saved_scroll.remove(&session.id);
                }
            }
        }

        if let Some((id, rx)) = self.recovery.local.take() {
            match rx.try_recv() {
                Err(mpsc::TryRecvError::Empty) => self.recovery.local = Some((id, rx)),
                result => {
                    let _ = self
                        .recovery
                        .core
                        .step(RecoveryEvent::LocalReattachFinished { id });
                    self.recovery.dirty = true;
                    if let Some(slot) = self.session_mut(id) {
                        changed = true;
                        match result.unwrap_or_else(|_| Err(tr!("host.interrupted").into())) {
                            Ok(None) => slot.disconnect(SessionStatus::Missing),
                            Ok(Some((link, session))) => {
                                slot.reattach(session);
                                let identity = crate::core::host_lifecycle::HostIdentity {
                                    socket: link.socket.clone(),
                                    daemon_pid: link.info.as_ref().map(|i| i.pid),
                                    daemon_protocol: link.info.as_ref().map(|i| i.protocol),
                                    daemon_build: link.info.as_ref().map(|i| i.build.clone()),
                                };
                                self.daemon = Some(link);
                                if let Some(local) =
                                    self.config.machines.iter().find(|m| m.is_local())
                                {
                                    let host = local.id.clone();
                                    let machine_name = local.name.clone();
                                    self.apply_host_lifecycle(
                                        crate::core::host_lifecycle::HostEvent::Attach {
                                            host,
                                            machine_name,
                                            identity,
                                        },
                                    );
                                }
                            }
                            Err(e) => slot.disconnect(SessionStatus::Lost(e)),
                        }
                    }
                }
            }
        }

        let needs_tick = !self.recovery.core.is_idle()
            || self.sessions.iter().any(|s| {
                s.hosted_remote
                    || (s.daemon_id().is_some() && matches!(s.status(), SessionStatus::Lost(_)))
            });
        if !needs_tick {
            self.recovery.next_due_ms = None;
            self.recovery.last_sessions_sig = None;
            self.recovery.dirty = false;
            tx.cancel_wake(super::wake::RECOVERY);
            return changed;
        }

        let sessions_sig = self.recovery_sessions_fingerprint();
        let now_clock_ms = clock_to_ms(clock);
        if !self.recovery.dirty
            && self.recovery.last_window_focused == Some(self.window_focused)
            && self.recovery.last_sessions_sig == Some(sessions_sig)
            && let (Some(now_ms), Some(due_ms)) = (now_clock_ms, self.recovery.next_due_ms)
            && now_ms >= self.recovery.last_clock_ms
            && now_ms < due_ms
        {
            return changed;
        }

        self.recovery.dirty = false;
        self.recovery.last_window_focused = Some(self.window_focused);
        self.recovery.last_sessions_sig = Some(sessions_sig);
        #[cfg(test)]
        {
            self.recovery.tick_count += 1;
        }

        let now_mono_ms = self.recovery.now_mono_ms();
        let now_wall_ms = Recovery::now_wall_ms();
        let sessions = self.recovery_session_snapshots();
        let effects = self.recovery.core.step(RecoveryEvent::Tick {
            now_mono_ms,
            now_wall_ms,
            window_focused: self.window_focused,
            sessions,
        });

        let mut min_wake: Option<Duration> = None;
        for effect in effects {
            match effect {
                RecoveryEffect::StartProbe { host, probe_id } => {
                    if !self.hosts.probe(&host, probe_id, self.wake.clone()) {
                        let _ = self
                            .recovery
                            .core
                            .step(RecoveryEvent::ProbeSpawnRejected { host, probe_id });
                        self.recovery.dirty = true;
                    }
                }
                RecoveryEffect::DisconnectHostSessions { host, error } => {
                    for session in &mut self.sessions {
                        if session.hosted_remote
                            && session.alive()
                            && self
                                .config
                                .page(&session.page_id)
                                .is_some_and(|page| page.machine_id == host)
                        {
                            session.disconnect(SessionStatus::Lost(error.clone()));
                        }
                    }
                }
                RecoveryEffect::RecoverLocal { id } => {
                    self.recover_local(id);
                    changed = true;
                }
                RecoveryEffect::RecoverRemote { session_ids, .. } => {
                    // All tabs on this machine enter Connecting before the next poll,
                    // so each daemon session is recovered exactly once per generation.
                    for id in session_ids {
                        self.recover_remote(id);
                    }
                    changed = true;
                }
                RecoveryEffect::WakeAfter(delay) => {
                    min_wake = Some(min_wake.map_or(delay, |cur| cur.min(delay)));
                }
            }
        }
        if let Some(delay) = min_wake {
            tx.wake_after_key(super::wake::RECOVERY, delay);
            if let Some(now_ms) = now_clock_ms {
                self.recovery.last_clock_ms = now_ms;
                let delay_ms = delay.as_millis().min(u64::MAX as u128) as u64;
                self.recovery.next_due_ms = Some(now_ms.saturating_add(delay_ms));
            } else {
                self.recovery.next_due_ms = None;
            }
        } else {
            tx.cancel_wake(super::wake::RECOVERY);
            if let Some(now_ms) = now_clock_ms {
                self.recovery.last_clock_ms = now_ms;
                self.recovery.next_due_ms = Some(u64::MAX);
            } else {
                self.recovery.next_due_ms = None;
            }
        }

        changed
    }

    fn recover_local(&mut self, id: usize) {
        let Some(slot) = self.session_mut(id) else {
            let _ = self
                .recovery
                .core
                .step(RecoveryEvent::LocalReattachFinished { id });
            return;
        };
        let Some(previous) = slot.daemon_id() else {
            let _ = self
                .recovery
                .core
                .step(RecoveryEvent::LocalReattachFinished { id });
            return;
        };
        let page = slot.page_id.clone();
        let title = slot.shell_name.clone();
        let remote = slot.is_remote();
        slot.disconnect(SessionStatus::Connecting(tr!("host.resume").into()));
        let (sender, rx) = mpsc::channel();
        self.recovery.local = Some((id, rx));
        let wake = self.wake.clone();
        let socket = self.daemon.as_ref().map(|d| d.socket.clone());
        std::thread::spawn(move || {
            let restored = (|| {
                let link = if let Some(path) = socket
                    && retty_daemon::socket_path().ok().as_ref() != Some(&path)
                {
                    DaemonLink::connect(path)?
                } else {
                    DaemonLink::connect_or_start()?
                };
                let Some(info) = link.sessions()?.into_iter().find(|s| s.id == previous) else {
                    return Ok(None);
                };
                let session = TerminalSession::from_daemon(
                    id,
                    page,
                    info.initial_cwd.clone(),
                    title,
                    (info.size.rows, info.size.cols),
                    info.pid,
                    remote,
                    |waker| link.open(&info, waker),
                    wake.clone(),
                )?;
                Ok(Some((link, session)))
            })();
            let _ = sender.send(restored);
            crate::terminal::wake(&wake);
        });
    }
}

#[cfg(test)]
mod state_tests {
    use super::*;
    use crate::config::{AppConfig, Machine, WorkPage};
    use crate::core::recovery::{HEALTH_INTERVAL_MS, MIN_PROBE_INTERVAL_MS};

    fn remote_state(tabs: usize) -> (AppState, String, Vec<usize>) {
        let machine = Machine::ssh("recovery-test", "example.invalid");
        let host = machine.id.clone();
        let page = WorkPage::new("recovery-test", &machine);
        let page_id = page.id.clone();
        let mut config = AppConfig::default();
        config.upsert_machine(machine);
        config.pages.push(page);
        let mut state = AppState::with_config(config);
        let ids = (0..tabs)
            .map(|index| {
                let id = index + 1;
                let mut session = TerminalSession::pending(
                    id,
                    page_id.clone(),
                    "/tmp".into(),
                    "ssh".into(),
                    Some(retty_daemon::SessionId::new_v4()),
                );
                session.disconnect(SessionStatus::Running);
                state.sessions.push(session);
                id
            })
            .collect();
        (state, host, ids)
    }

    fn quiet_poll(state: &mut AppState) {
        let due = state
            .recovery
            .now_mono_ms()
            .saturating_add(HEALTH_INTERVAL_MS);
        state.recovery.core.set_next_health_ms(Some(due));
        state.recovery.dirty = true;
        state.poll_recovery(state.last_clock, &mut Tx::default());
    }

    #[test]
    fn late_health_failure_cannot_disconnect_a_new_connection() {
        let (mut state, host, ids) = remote_state(2);
        let start_probe = |state: &mut AppState, now_ms: u64| -> u64 {
            let sessions = state.recovery_session_snapshots();
            state.recovery.core.step(RecoveryEvent::NetworkChanged);
            let fx = state.recovery.core.step(RecoveryEvent::Tick {
                now_mono_ms: now_ms,
                now_wall_ms: now_ms,
                window_focused: true,
                sessions,
            });
            fx.into_iter()
                .find_map(|e| match e {
                    RecoveryEffect::StartProbe { host: h, probe_id } if h == host => Some(probe_id),
                    _ => None,
                })
                .expect("expected StartProbe")
        };
        let p1 = start_probe(&mut state, 1_000);
        state.finish_probe(&host, p1, false, Err("old route".into()));
        assert!(ids.iter().all(|id| state.session(*id).unwrap().alive()));
        assert!(state.recovery.core.is_probe_pending(&host));

        let p2 = start_probe(&mut state, 1_000 + MIN_PROBE_INTERVAL_MS + 10);
        state.finish_probe(&host, p2, true, Err("broken route".into()));
        assert!(ids.iter().all(|id| matches!(
            state.session(*id).unwrap().status(),
            SessionStatus::Lost(_) if state.session(*id).unwrap().connection_diagnostic().is_some_and(
                |d| d.stage() == crate::diagnostics::ConnectionStage::ChannelInterrupted
            )
        )));
    }

    #[test]
    fn split_tabs_share_backoff_and_manual_disconnect_cancels_it() {
        let (mut state, host, ids) = remote_state(2);
        for id in &ids {
            state
                .session_mut(*id)
                .unwrap()
                .disconnect(SessionStatus::Lost("reset".into()));
        }
        quiet_poll(&mut state);
        assert_eq!(state.recovery.core.remote_retry_len(), 1);
        assert!(state.recovery.core.has_remote_retry(&host));
        assert_eq!(state.recovery.core.remote_retry_count(&host), Some(0));

        state.detach_host(&host);
        assert!(
            ids.iter()
                .all(|id| matches!(state.session(*id).unwrap().status(), SessionStatus::Dormant))
        );
        assert_eq!(state.recovery.core.remote_retry_len(), 0);
        state.network_changed();
        quiet_poll(&mut state);
        assert_eq!(state.recovery.core.remote_retry_len(), 0);
    }

    #[test]
    fn authentication_failures_do_not_enter_transport_retries() {
        let (mut state, host, ids) = remote_state(1);
        state
            .session_mut(ids[0])
            .unwrap()
            .disconnect(SessionStatus::Lost("Permission denied (publickey)".into()));
        quiet_poll(&mut state);
        assert!(!state.recovery.core.has_remote_retry(&host));
    }

    #[test]
    fn steady_state_poll_skips_recovery_snapshots_until_next_due_ms_or_event() {
        let (mut state, _host, ids) = remote_state(1);
        let due = state
            .recovery
            .now_mono_ms()
            .saturating_add(HEALTH_INTERVAL_MS);
        state.recovery.core.set_next_health_ms(Some(due));

        let mut tx = Tx::default();
        state.poll_recovery(1.0, &mut tx);
        assert_eq!(state.recovery.tick_count, 1);
        assert!(state.recovery.next_due_ms.is_some());

        // Steady-state polls before next_due_ms must skip core.step(Tick) and snapshot allocation.
        for step in 1..20 {
            state.poll_recovery(1.0 + step as f64 * 0.5, &mut tx);
        }
        assert_eq!(state.recovery.tick_count, 1);

        // Once clock reaches next_due_ms (30s health interval), Tick runs again.
        let due_secs = state.recovery.next_due_ms.unwrap() as f64 / 1000.0;
        state.poll_recovery(due_secs, &mut tx);
        assert_eq!(state.recovery.tick_count, 2);

        // Explicit recovery event or session status transition wakes immediately before next_due_ms.
        state.network_changed();
        state.poll_recovery(due_secs + 0.1, &mut tx);
        assert_eq!(state.recovery.tick_count, 3);

        state
            .session_mut(ids[0])
            .unwrap()
            .disconnect(SessionStatus::Lost("reset".into()));
        state.poll_recovery(due_secs + 0.2, &mut tx);
        assert_eq!(state.recovery.tick_count, 4);
    }
}
