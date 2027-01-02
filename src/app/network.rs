//! Desktop network state queries, helper deploy actions, and low-frequency traffic
//! sampling attached to [`AppState`] (#39, #35, #40).

#[cfg(any(unix, test, feature = "tooling"))]
use std::time::Instant;

use retty_net::{TrafficRates, TrafficSnapshot};

use super::AppState;
use crate::config::{Machine, WorkPage};
use crate::network_state::{
    CachedTerminalNet, HostNetworkSummary, ResolvedTerminalNetwork, StaleReason,
    TerminalNetCapability, TerminalNetDriver, TerminalNetEntry, TerminalNetHealth,
    TerminalNetRequested, TerminalNetworkInfo, resolve_terminal_network,
};

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DaemonSummary {
    pub protocol: u32,
    pub pid: u32,
    pub sessions: usize,
    pub platform: String,
    pub up_to_date: bool,
    pub upgrading: bool,
    pub has_payload: bool,
}

impl AppState {
    pub fn share_generation(&self, host: &str) -> u64 {
        #[cfg(unix)]
        {
            self.hosts.share_generation(host)
        }
        #[cfg(not(unix))]
        {
            let _ = host;
            0
        }
    }

    /// Resolves the true, per-terminal network sharing status for terminal `id` (#39).
    /// Never infers old terminal behavior from the machine's current toggle alone.
    pub fn terminal_network_state(&self, id: usize) -> ResolvedTerminalNetwork {
        let Some(session) = self.session(id) else {
            return ResolvedTerminalNetwork::unknown();
        };
        let Some(page) = self.config.page(&session.page_id) else {
            return ResolvedTerminalNetwork::unknown();
        };
        let Some(machine) = self.config.machine(&page.machine_id) else {
            return ResolvedTerminalNetwork::unknown();
        };
        if machine.is_local() {
            return ResolvedTerminalNetwork::local();
        }
        let host = &machine.id;
        let live_port = self.shared_port(host);
        let live_gen = self.share_generation(host);

        #[cfg(unix)]
        let raw = if let Some(daemon) = session.daemon() {
            // Live daemon session: authoritative source is `daemon.network()`.
            // `None` means an older daemon/holder -> strictly resolve as `Unknown`.
            daemon.network().map(TerminalNetworkInfo::from)
        } else {
            self.net_ui.session_meta.get(&id).map(|c| c.info.clone())
        };
        #[cfg(not(unix))]
        let raw = self.net_ui.session_meta.get(&id).map(|c| c.info.clone());

        resolve_terminal_network(raw.as_ref(), false, live_port, live_gen)
    }

    /// Computes a complete per-terminal summary across all pages belonging to `host` (#39).
    pub fn host_network_summary(&self, host: &str) -> HostNetworkSummary {
        let mut summary = HostNetworkSummary::default();
        let home = crate::config::home_dir();
        let mut entries = Vec::new();
        for session in &self.sessions {
            let Some(page) = self.config.page(&session.page_id) else {
                continue;
            };
            if page.machine_id != host {
                continue;
            }
            let custom = self
                .pages
                .get(&session.page_id)
                .and_then(|v| v.tab_meta.get(&session.id))
                .and_then(|m| m.title.as_deref());
            entries.push(crate::tab_title::entry(
                session.id,
                crate::tab_title::TitleInput {
                    shell: &session.shell_name,
                    program: session.program_title(),
                    cwd: session.display_cwd(),
                    home: &home,
                },
                custom,
            ));
        }
        let short_titles = crate::tab_title::titles(&entries);
        for session in &self.sessions {
            let Some(page) = self.config.page(&session.page_id) else {
                continue;
            };
            if page.machine_id != host {
                continue;
            }
            let title = short_titles
                .get(&session.id)
                .cloned()
                .unwrap_or_else(|| session.shell_name.clone());
            let detail = crate::tab_title::full_title(crate::tab_title::TitleInput {
                shell: &session.shell_name,
                program: session.program_title(),
                cwd: session.display_cwd(),
                home: &home,
            });
            let resolved = self.terminal_network_state(session.id);
            summary.push(TerminalNetEntry {
                id: session.id,
                page_name: page.display_name(&crate::i18n::APP).to_owned(),
                title,
                detail,
                resolved,
            });
        }
        summary
    }

    /// Records immutable spawn-time network metadata for plain (non-daemon) SSH terminals.
    pub(crate) fn record_plain_ssh_terminal_network(&mut self, id: usize, machine: &Machine) {
        if machine.is_local() || machine.remote_daemon {
            return;
        }
        let info = if let Some(share) = machine.network_share() {
            TerminalNetworkInfo {
                requested: TerminalNetRequested::EnvOnly,
                actual_driver: TerminalNetDriver::Env,
                health: TerminalNetHealth::Working,
                capability: TerminalNetCapability::DualStack,
                reason: None,
                upstream_port: Some(share.remote_port),
                upstream_generation: self.share_generation(&machine.id),
            }
        } else {
            TerminalNetworkInfo {
                requested: TerminalNetRequested::Off,
                actual_driver: TerminalNetDriver::None,
                health: TerminalNetHealth::NotShared,
                capability: TerminalNetCapability::None,
                reason: None,
                upstream_port: None,
                upstream_generation: 0,
            }
        };
        self.net_ui
            .session_meta
            .insert(id, CachedTerminalNet { info });
    }

    /// Returns `(machine_id, stale_reason)` when terminal `id` has an undismissed stale proxy.
    pub fn stale_proxy_banner(&self, id: usize) -> Option<(String, StaleReason)> {
        let reason = self.terminal_network_state(id).stale_reason?;
        if self.net_ui.dismissed_stale_net.get(&id) == Some(&reason) {
            return None;
        }
        let session = self.session(id)?;
        let page = self.config.page(&session.page_id)?;
        Some((page.machine_id.clone(), reason))
    }

    /// Dismisses the current stale proxy banner for terminal `id` until its reason changes.
    pub fn dismiss_stale_proxy_banner(&mut self, id: usize) {
        if let Some(reason) = self.terminal_network_state(id).stale_reason {
            self.net_ui.dismissed_stale_net.insert(id, reason);
        }
    }

    /// Opens Control Mode Graph with the docked machine details sidebar for the pane's host (#40).
    #[cfg(test)]
    pub fn open_network_details_for_pane(&mut self, id: usize) {
        let Some(machine_id) = self
            .session(id)
            .and_then(|s| self.config.page(&s.page_id))
            .map(|p| p.machine_id.clone())
        else {
            return;
        };
        self.inspect_machine_in_overview(&machine_id);
        self.tick_network_ui();
    }

    /// Enables or disables local network sharing on `host`.
    #[cfg(unix)]
    pub fn set_machine_share_network(&mut self, host: &str, share: bool) {
        let Some(mut machine) = self.config.machine(host).cloned() else {
            return;
        };
        if machine.is_local() || machine.share_network == share {
            return;
        }
        machine.share_network = share;
        crate::debug_log::log(
            retty_net::diag::LogLevel::Info,
            "network",
            format!("[host={host}] set_machine_share_network share={share}"),
        );
        self.retry_share(host);
        if machine.remote_daemon {
            self.hosts.share(&machine, self.wake.clone());
        }
        self.config.upsert_machine(machine);
        self.on_network_setting_changed(host);
        self.save();
    }

    /// Toggles the per-terminal proxy details list inside Connections & Ports.
    pub fn toggle_terminals_network_details(&mut self, host: &str) {
        if !self.net_ui.terminals_expanded.remove(host) {
            self.net_ui.terminals_expanded.insert(host.to_owned());
        }
    }

    /// Opens a fresh terminal on `host` (used by the "New terminal" CTA after mode change, #39).
    pub fn new_terminal_for_host(&mut self, host: &str) {
        let Some(machine) = self.config.machine(host).cloned() else {
            return;
        };
        let page_id = if self.config.active_page().machine_id == host {
            self.config.active_page_id.clone()
        } else if let Some(page) = self.config.pages.iter().find(|p| p.machine_id == host) {
            page.id.clone()
        } else {
            let root = WorkPage::default_for(&machine);
            let id = root.id.clone();
            self.config.pages.push(root);
            id
        };
        self.select_page(&page_id);
        self.add_terminal();
    }

    /// Snapshot of all remote component statuses for `host` inside the Machine Card.
    pub fn remote_components_report(
        &self,
        host: &str,
    ) -> crate::network_state::RemoteComponentsReport {
        self.net_ui
            .component_reports
            .get(host)
            .cloned()
            .unwrap_or_default()
    }

    /// Refreshes remote component probe state from the Machine Card.
    pub fn refresh_remote_components(&mut self, host: &str) {
        #[cfg(unix)]
        self.probe_remote_components(host);
        #[cfg(not(unix))]
        let _ = host;
    }

    /// Called whenever `share_network` changes on `host` (#39).
    #[cfg(unix)]
    pub(crate) fn on_network_setting_changed(&mut self, host: &str) {
        let Some(machine) = self.config.machine(host).cloned() else {
            return;
        };
        let sessions = &self.sessions;
        let config = &self.config;
        self.net_ui.dismissed_stale_net.retain(|id, _| {
            sessions
                .iter()
                .find(|s| s.id == *id)
                .and_then(|s| config.page(&s.page_id))
                .is_none_or(|p| p.machine_id != host)
        });
        if !machine.share_network
            && let Some(sampler) = self.net_ui.traffic.get_mut(host)
        {
            sampler.clear();
        }
    }

    /// Low-frequency (~1 Hz) sampling of data-plane traffic counters while a machine's
    /// docked details panel is visible inside Control Mode (#40). Zero per-packet IPC.
    pub(crate) fn tick_network_ui(&mut self) -> bool {
        #[cfg(unix)]
        if let Some(host) = self.inspected_machine().map(str::to_owned) {
            let now = Instant::now();
            if let Some(snap) = self.hosts.share_traffic(&host) {
                return self
                    .net_ui
                    .traffic
                    .entry(host)
                    .or_default()
                    .update(snap, now);
            }
            if let Some(sampler) = self.net_ui.traffic.get_mut(&host) {
                return sampler.clear();
            }
        }
        false
    }

    pub(crate) fn poll_tools_and_network(&mut self, clock: f64, tx: &mut rune::Tx) -> bool {
        let mut changed = false;
        let connections_open = self.connections_open();
        #[cfg(unix)]
        let connected = self.hosts.has_connections();
        #[cfg(not(unix))]
        let connected = false;
        // Refresh connection state and traffic at 1 Hz only while the machine details
        // inspector is visible and focused. When hidden, opportunistically prune on
        // event-driven polls without arming a 4 s background wakeup timer.
        if connections_open && self.window_focused {
            const VISIBLE_INTERVAL: f64 = 1.0;
            if clock - self.last_tools_tick >= VISIBLE_INTERVAL {
                self.last_tools_tick = clock;
                #[cfg(unix)]
                if connected {
                    changed |= self.hosts.expire_disconnected();
                }
                if !self.forward_urls.is_empty() {
                    let before = self.forward_urls.len();
                    let mappings = self.forwards.list();
                    self.forward_urls
                        .retain(|id, _| mappings.iter().any(|m| m.id == *id));
                    changed |= self.forward_urls.len() != before;
                }
                changed |= self.tick_network_ui();
            }
            tx.wake_at_key(
                super::wake::TOOLS_TICK,
                self.last_tools_tick + VISIBLE_INTERVAL,
            );
        } else {
            tx.cancel_wake(super::wake::TOOLS_TICK);
            if (connected || !self.forward_urls.is_empty()) && clock - self.last_tools_tick >= 4.0 {
                self.last_tools_tick = clock;
                #[cfg(unix)]
                if connected {
                    changed |= self.hosts.expire_disconnected();
                }
                if !self.forward_urls.is_empty() {
                    let before = self.forward_urls.len();
                    let mappings = self.forwards.list();
                    self.forward_urls
                        .retain(|id, _| mappings.iter().any(|m| m.id == *id));
                    changed |= self.forward_urls.len() != before;
                }
            }
        }
        changed
    }

    /// Latest low-frequency traffic snapshot and computed throughput for `host` (#40).
    pub fn host_traffic(&self, host: &str) -> Option<(TrafficSnapshot, TrafficRates)> {
        let sampler = self.net_ui.traffic.get(host)?;
        sampler.last_sampled?;
        Some((sampler.snapshot, sampler.rates))
    }

    #[cfg(any(test, feature = "tooling"))]
    pub(crate) fn preview_traffic(
        &mut self,
        host: &str,
        snapshot: TrafficSnapshot,
        rates: TrafficRates,
    ) {
        self.last_tools_tick = 10.0;
        self.net_ui.traffic.insert(
            host.to_owned(),
            crate::network_state::HostTrafficSampler {
                snapshot,
                rates,
                tracker: Default::default(),
                last_sampled: Some(Instant::now()),
            },
        );
    }

    pub fn toggle_manual_forward_form(&mut self) {
        self.net_ui.forward_form_open = !self.net_ui.forward_form_open;
        self.net_ui.forward_error = None;
    }

    /// Parses a user-entered remote forward target: bare port (`5432` -> `127.0.0.1:5432`),
    /// `host:port`, or bracketed IPv6 `[::1]:8000`.
    pub fn parse_forward_target(raw: &str) -> Option<(String, u16)> {
        let trimmed = raw.trim();
        if trimmed.is_empty() {
            return None;
        }
        if let Ok(port) = trimmed.parse::<u16>() {
            return (port > 0).then(|| ("127.0.0.1".to_owned(), port));
        }
        if let Some(rest) = trimmed.strip_prefix('[') {
            let (host, tail) = rest.split_once("]:")?;
            let port = tail.trim().parse::<u16>().ok().filter(|&p| p > 0)?;
            return (!host.trim().is_empty()).then(|| (host.trim().to_owned(), port));
        }
        let (host, port_str) = trimmed.rsplit_once(':')?;
        let host = host.trim();
        if host.is_empty() || host.contains(char::is_whitespace) || host.contains(':') {
            return None;
        }
        let port = port_str.trim().parse::<u16>().ok().filter(|&p| p > 0)?;
        Some((host.to_owned(), port))
    }

    pub(crate) fn connector_for(
        &self,
        machine: &Machine,
        prefer_hosted: bool,
    ) -> Result<std::sync::Arc<dyn retty_net::forward::Connector>, String> {
        use retty_net::forward::{SshConnector, TcpConnector};
        use std::sync::Arc;
        if machine.is_local() {
            return Ok(Arc::new(TcpConnector));
        }
        #[cfg(unix)]
        if prefer_hosted {
            if let Some(net) = self.hosts.network(&machine.id) {
                return Ok(net);
            }
            if machine.remote_daemon {
                return Err(tr!("session.disconnected").to_owned());
            }
        }
        #[cfg(not(unix))]
        let _ = prefer_hosted;
        let machine = machine.primary_transport();
        let Some(destination) = machine.destination() else {
            return Err(tr!("deploy.destination").to_owned());
        };
        let mut machine = machine.into_owned();
        if machine.identity_file.is_none() {
            machine
                .identity_file
                .clone_from(&self.config.default_identity_file);
        }
        Ok(Arc::new(SshConnector {
            destination,
            independent: machine.ssh_alias.is_some(),
            proxy_jump: machine
                .proxy_jump
                .clone()
                .filter(|j| crate::import::valid_proxy_jump(j)),
            port: machine.port,
            identity_file: machine.identity_file.clone(),
            control_path: machine.control_path(),
        }))
    }

    /// Creates a pinned manual port forward for `machine_id` from the Connections drawer form.
    pub fn submit_manual_forward(&mut self, machine_id: &str) -> bool {
        self.net_ui.forward_error = None;
        let Some((remote_host, remote_port)) =
            Self::parse_forward_target(&self.net_ui.forward_remote.text)
        else {
            self.net_ui.forward_error = Some(tr!("tools.forwardInvalidTarget").to_owned());
            return false;
        };
        let local_raw = self.net_ui.forward_local.text.trim();
        let local_port = if local_raw.is_empty() {
            None
        } else {
            match local_raw.parse::<u16>().ok().filter(|&p| p > 0) {
                Some(p) => Some(p),
                None => {
                    self.net_ui.forward_error = Some(tr!("tools.forwardInvalidLocal").to_owned());
                    return false;
                }
            }
        };
        let Some(machine) = self.config.machine(machine_id).cloned() else {
            self.net_ui.forward_error = Some(tr!("machine.missing").to_owned());
            return false;
        };
        let connector = match self.connector_for(&machine, machine.remote_daemon) {
            Ok(c) => c,
            Err(err) if machine.remote_daemon && machine.destination().is_some() => {
                match self.connector_for(&machine, false) {
                    Ok(c) => c,
                    Err(_) => {
                        self.net_ui.forward_error = Some(err);
                        return false;
                    }
                }
            }
            Err(err) => {
                self.net_ui.forward_error = Some(err);
                return false;
            }
        };
        match self.forwards.ensure_custom(
            &machine.id,
            connector,
            &remote_host,
            remote_port,
            local_port,
            true,
        ) {
            Ok(mapping) => {
                let url = format!("http://127.0.0.1:{}/", mapping.local_port);
                self.forward_urls.insert(mapping.id, url);
                self.net_ui.forward_remote = rune::TextEdit::new("");
                self.net_ui.forward_local = rune::TextEdit::new("");
                self.net_ui.forward_form_open = false;
                self.net_ui.forward_error = None;
                self.acknowledge(tr!(
                    "links.forwarded",
                    name = machine.name,
                    host = remote_host,
                    port = remote_port,
                    local = mapping.local_port
                ));
                true
            }
            Err(error) => {
                crate::debug_log::log(
                    retty_net::diag::LogLevel::Warn,
                    "forward",
                    format!(
                        "[host={}] manual forward {remote_host}:{remote_port} failed: {error}",
                        machine.id
                    ),
                );
                self.net_ui.forward_error = Some(tr!("links.forwardError", error = error));
                false
            }
        }
    }
}
