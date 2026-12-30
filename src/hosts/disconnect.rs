//! Explicit separation between `Detach` (keep remote tasks running silently in the background)
//! and `Kill` (end remote/dormant tasks, close local tabs, clear notifications, and disconnect).

use crate::app::AppState;
use crate::core::host_lifecycle::HostEvent;
use crate::manage::DeleteTarget;
use crate::terminal::{SessionStatus, TerminalSession};

impl AppState {
    /// Opens the confirmation modal for killing all tasks on `host` and disconnecting.
    /// Keeps the opaque Control Mode surface behind the confirmation prompt so the
    /// terminal plane never bleeds through.
    pub fn request_kill_host(&mut self, host: &str) {
        self.ensure_control_surface();
        self.confirm_delete =
            Some(DeleteTarget::KillHost(host.to_owned())).filter(|t| t.valid(self));
    }

    /// Opens confirmation before shutting down and deleting remote `retty-daemon` files.
    pub fn request_uninstall_remote_daemon(&mut self, host: &str) {
        self.ensure_control_surface();
        self.confirm_delete =
            Some(DeleteTarget::UninstallRemoteDaemon(host.to_owned())).filter(|t| t.valid(self));
    }

    /// Opens confirmation before launching a visible `sudo` uninstall of `retty-net-helper`.
    pub fn request_uninstall_net_helper(&mut self, host: &str) {
        self.ensure_control_surface();
        self.confirm_delete =
            Some(DeleteTarget::UninstallNetHelper(host.to_owned())).filter(|t| t.valid(self));
    }

    fn teardown_host_entry(&mut self, host: &str) -> Option<super::Shared> {
        self.cancel_host_recovery(host);
        self.hosts.discovery.remove(host);
        self.hosts.route_switches.remove(host);
        self.hosts.upgrading.remove(host);
        self.hosts.startup_reconcile.remove(host);
        self.hosts.clear_host_error(host);
        self.hosts.clear_share_error(host);
        self.clear_host_errors(host, None);
        let removed_entry = self.hosts.entries.remove(host);
        self.net_ui.invalidate_host(host);
        self.forwards.close_machine(host);
        if self.confirm_delete.as_ref().is_some_and(|target| {
            matches!(
                target,
                DeleteTarget::KillHost(id)
                    | DeleteTarget::Machine(id)
                    | DeleteTarget::UninstallRemoteDaemon(id)
                    | DeleteTarget::UninstallNetHelper(id)
                    if id == host
            )
        }) {
            self.confirm_delete = None;
        }
        removed_entry
    }

    /// Detaches from `host` (`Attached -> Detached`): remote daemon tasks keep running in the
    /// background, tabs become `Dormant`, and all active/pending/archived notifications for `host`
    /// are cleared and silenced until reattach completes.
    pub fn detach_host(&mut self, host: &str) {
        self.apply_host_lifecycle(HostEvent::Detach {
            host: host.to_owned(),
        });
        let removed_entry = self.teardown_host_entry(host);
        let ids: Vec<usize> = self
            .sessions
            .iter()
            .filter(|session| {
                self.config
                    .page(&session.page_id)
                    .is_some_and(|p| p.machine_id == host)
            })
            .map(|session| session.id)
            .collect();
        for id in ids {
            self.hosts.cancel(id);
            self.cancel_recovery(id);
            self.clear_session_notifications(id);
            if let Some(session) = self.session_mut(id)
                && session.hosted_remote
            {
                session.disconnect(SessionStatus::Dormant);
            }
        }
        self.opened_machines.remove(host);
        if let crate::app::Panel::Overview { inspector, .. } = &mut self.panel
            && matches!(
                inspector,
                Some(crate::app::OverviewInspector::Machine { id, .. }) if id == host
            )
        {
            *inspector = None;
            self.net_ui.close_controls();
        }
        if let Some(entry) = removed_entry {
            let _ = std::thread::Builder::new()
                .name("retty-detach-host".into())
                .spawn(move || drop(entry));
        }
        self.save();
    }

    /// Kills all tasks on `host` and disconnects (`Attached | Detached -> Idle`): closes remote
    /// daemon sessions off the UI thread when connected, removes local/dormant tabs and state,
    /// and purges all notifications while keeping the server configuration intact.
    pub fn kill_host_tasks(&mut self, host: &str) {
        let machine_name = self
            .config
            .machine(host)
            .map(|m| {
                m.display_name(self.config.appearance.language.messages())
                    .to_owned()
            })
            .unwrap_or_else(|| host.to_owned());
        let host_sessions: Vec<(usize, Option<retty_daemon::SessionId>, bool)> = self
            .sessions
            .iter()
            .filter(|session| {
                self.config
                    .page(&session.page_id)
                    .is_some_and(|p| p.machine_id == host)
            })
            .map(|session| (session.id, session.daemon_id(), session.hosted_remote))
            .collect();
        let tracked_daemon_ids: Vec<retty_daemon::SessionId> = host_sessions
            .iter()
            .filter_map(|(_, daemon_id, hosted)| hosted.then_some(*daemon_id).flatten())
            .collect();

        self.apply_host_lifecycle(HostEvent::Kill {
            host: host.to_owned(),
        });
        let removed_entry = self.teardown_host_entry(host);
        self.close_machine_inspector(host);

        if removed_entry.is_some() || !tracked_daemon_ids.is_empty() {
            let _ = std::thread::Builder::new()
                .name("retty-kill-host".into())
                .spawn(move || {
                    if let Some(entry) = removed_entry {
                        if let Ok(guard) = entry.connection.lock()
                            && let Some(conn) = guard.as_ref()
                            && let Ok(mut client) = conn.link.client()
                        {
                            let mut to_close = tracked_daemon_ids;
                            if let Ok(list) = client.list() {
                                for info in list {
                                    if !to_close.contains(&info.id) {
                                        to_close.push(info.id);
                                    }
                                }
                            }
                            for sid in to_close {
                                let _ = client.close(sid);
                            }
                            let _ = client.shutdown(false);
                        }
                        drop(entry);
                    }
                });
        }

        self.purge_host_tabs_and_reset(host, &tr!("host.killed", name = machine_name));
    }

    pub(super) fn finish_remote_daemon_uninstall(&mut self, host: &str) {
        let machine_name = self
            .config
            .machine(host)
            .map(|m| {
                m.display_name(self.config.appearance.language.messages())
                    .to_owned()
            })
            .unwrap_or_else(|| host.to_owned());
        self.apply_host_lifecycle(HostEvent::Kill {
            host: host.to_owned(),
        });
        let removed_entry = self.teardown_host_entry(host);
        self.net_ui.component_reports.remove(host);
        if let Some(entry) = removed_entry {
            let _ = std::thread::Builder::new()
                .name("retty-uninstall-drop".into())
                .spawn(move || drop(entry));
        }
        self.purge_host_tabs_and_reset(host, &tr!("components.daemonRemoved", name = machine_name));
    }

    fn close_machine_inspector(&mut self, host: &str) {
        self.opened_machines.remove(host);
        if let crate::app::Panel::Overview { inspector, .. } = &mut self.panel
            && matches!(
                inspector,
                Some(crate::app::OverviewInspector::Machine { id, .. }) if id == host
            )
        {
            *inspector = None;
            self.net_ui.close_controls();
        }
    }

    fn purge_host_tabs_and_reset(&mut self, host: &str, announcement: &str) {
        let host_sessions: Vec<(usize, bool)> = self
            .sessions
            .iter()
            .filter(|session| {
                self.config
                    .page(&session.page_id)
                    .is_some_and(|p| p.machine_id == host)
            })
            .map(|session| (session.id, session.hosted_remote))
            .collect();

        for (id, hosted_remote) in host_sessions {
            self.purge_session_state(id, true);
            if let Some(pos) = self.sessions.iter().position(|s| s.id == id) {
                let mut session: TerminalSession = self.sessions.remove(pos);
                let page_id = session.page_id.clone();
                if !hosted_remote {
                    session.terminate();
                }
                drop(session);
                if let Some(view) = self.pages.get_mut(&page_id) {
                    view.remove_terminal(id);
                    view.tab_meta.remove(&id);
                }
            }
        }

        self.close_machine_inspector(host);
        let active_on_host = self
            .config
            .page(&self.config.active_page_id)
            .is_some_and(|p| p.machine_id == host);
        let in_control = self.in_control_mode();
        if active_on_host {
            let fallback_page = self
                .config
                .pages
                .iter()
                .find(|p| {
                    p.machine_id != host
                        && self
                            .config
                            .machine(&p.machine_id)
                            .is_some_and(|m| m.is_local())
                })
                .or_else(|| self.config.pages.iter().find(|p| p.machine_id != host))
                .map(|p| p.id.clone());
            if let Some(page_id) = fallback_page {
                if in_control {
                    self.config.active_page_id = page_id.clone();
                    if self.pages.get(&page_id).is_none_or(|v| v.tabs.is_empty()) {
                        self.add_terminal_in_page(&page_id);
                    }
                } else {
                    self.select_page(&page_id);
                    self.ensure_terminal();
                }
            }
        }

        if !in_control {
            self.focus_requested = true;
        }
        self.refresh_notify_hud();
        self.acknowledge(announcement.to_owned());
        self.save();
    }
}
