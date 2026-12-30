//! Per-host single-flight `retty-net-helper` probe, staging, visible sudo install,
//! and post-exit health/build verification worker (#35).
//!
//! Safety & concurrency invariants:
//! - Never holds `Host::connection` mutex while waiting for the visible `sudo` terminal.
//! - Passes `sudo <staged-helper> install` strictly as process argv in `CreateSpec`,
//!   never via `session.send()`.
//! - Fences every callback with `Arc::ptr_eq`, `connection_revision`, and monotonic
//!   `operation_id` (plus `install_terminal_id` when awaiting sudo exit).
//! - Automatically invalidates pending work when switching to Env, turning share off,
//!   disconnecting, deleting the host, or switching routes.
//! - Never auto-downgrades when remote helper is newer-incompatible.
//! - Never declares success solely from sudo exit code; always runs `<staged> status --json`
//!   to verify `helper_running && ebpf_ready && running_build == expected_build`.

use super::*;
use crate::config::NetworkShareMode;
use crate::deploy::{EXPECTED_HELPER_PROTOCOL, RemoteComponentsProbe, RemoteHelperProbe};
use crate::network_state::{
    HelperCapabilityRelation, HelperDeployStatus, HelperOpKind, HelperOpSource, RemoteHelperReport,
    RemoteRelayReport, compare_helper_protocols, resolve_helper_protocol,
};

pub(super) struct Network(pub(super) Weak<Host>);

impl retty_net::Connector for Network {
    fn connect(&self, host: &str, port: u16) -> std::io::Result<retty_net::RemoteStream> {
        let offline = || std::io::Error::from(std::io::ErrorKind::NotConnected);
        let machine = self.0.upgrade().ok_or_else(offline)?;
        let socket = machine
            .published
            .lock()
            .ok()
            .and_then(|g| g.as_ref().map(|p| p.socket.clone()));
        if let Some(sock) = socket {
            match retty_daemon::Client::dial_tcp(&sock, host, port) {
                Ok(stream) => return retty_net::RemoteStream::from_unix(stream),
                Err(err) if err.kind() != std::io::ErrorKind::InvalidData => return Err(err),
                Err(_) => {} // Older daemon without DialTcp: fall back to ssh -W.
            }
        }
        let mut guard = machine.connection.lock().map_err(|_| offline())?;
        let connection = guard.as_mut().ok_or_else(offline)?;
        if !connection.alive() {
            return Err(offline());
        }
        connection.forward_stream(host, port)
    }
}

impl Hosts {
    pub fn socket(&self, host: &str) -> Option<PathBuf> {
        self.published(host, |p| Some(p.socket.clone()))
    }
}

#[allow(clippy::too_many_arguments)]
pub(super) fn spawn_reconfigure_network_notify(
    socket: PathBuf,
    share_network: bool,
    mode: NetworkShareMode,
    port: Option<u16>,
    generation: u64,
    host: String,
    source: Shared,
    conn_rev: u64,
    tx: mpsc::Sender<Update>,
    waker: SharedWaker,
) {
    let (req_mode, upstream) = if !share_network {
        (retty_daemon::RequestedNetMode::Off, None)
    } else {
        let req_mode = match mode {
            NetworkShareMode::Auto => retty_daemon::RequestedNetMode::Auto,
            NetworkShareMode::Env => retty_daemon::RequestedNetMode::EnvOnly,
            NetworkShareMode::Tun => retty_daemon::RequestedNetMode::Tun,
        };
        (req_mode, port.map(|p| format!("127.0.0.1:{p}")))
    };
    let _ = std::thread::Builder::new()
        .name("retty-net-reconfig".into())
        .spawn(move || {
            if let Ok(mut client) = retty_daemon::Client::connect(&socket)
                && client
                    .reconfigure_network(req_mode, upstream, generation)
                    .is_ok()
            {
                let sessions = client
                    .list()
                    .unwrap_or_default()
                    .into_iter()
                    .filter_map(|info| info.network.map(|net| (info.id, net)))
                    .collect();
                let _ = tx.send(Update {
                    host,
                    source,
                    id: 0,
                    request: Weak::new(),
                    event: Event::Helper(HelperEvent::Reconfigured {
                        connection_revision: conn_rev,
                        sessions,
                    }),
                });
                wake(&waker);
            }
        });
}

pub(super) fn spawn_reconfigure_network(
    socket: PathBuf,
    share_network: bool,
    mode: NetworkShareMode,
    port: Option<u16>,
    generation: u64,
) {
    let (req_mode, upstream) = if !share_network {
        (retty_daemon::RequestedNetMode::Off, None)
    } else {
        let req_mode = match mode {
            NetworkShareMode::Auto => retty_daemon::RequestedNetMode::Auto,
            NetworkShareMode::Env => retty_daemon::RequestedNetMode::EnvOnly,
            NetworkShareMode::Tun => retty_daemon::RequestedNetMode::Tun,
        };
        (req_mode, port.map(|p| format!("127.0.0.1:{p}")))
    };
    let _ = std::thread::Builder::new()
        .name("retty-net-reconfig".into())
        .spawn(move || {
            if let Ok(mut client) = retty_daemon::Client::connect(&socket) {
                let _ = client.reconfigure_network(req_mode, upstream, generation);
            }
        });
}

fn probe_via_daemon_or_ssh(
    source: &Shared,
    staged_override: Option<&Path>,
) -> Result<RemoteHelperProbe, String> {
    let published = source.published.lock().ok().and_then(|g| {
        g.as_ref()
            .map(|p| (p.socket.clone(), p.remote_helper_path.clone()))
    });
    if let Some((socket, default_staged)) = published {
        let staged = staged_override
            .map(Path::to_path_buf)
            .unwrap_or(default_staged);
        if let Ok(mut client) = retty_daemon::Client::connect(&socket) {
            match client.probe_helper(Some(staged)) {
                Ok(info) => {
                    let running_protocol = crate::network_state::resolve_helper_protocol(
                        info.running_protocol,
                        info.running_build.as_deref(),
                    );
                    return Ok(RemoteHelperProbe {
                        helper_running: info.helper_running,
                        ebpf_ready: info.ebpf_ready,
                        ipv6_ready: info.ipv6_ready,
                        binary_lookup: info.binary_lookup,
                        hot_reload: info.hot_reload,
                        installed: info.installed,
                        running_protocol,
                        staged_exists: info.staged_exists,
                        running_build: info.running_build,
                        reason: info.reason,
                    });
                }
                Err(err) if err.kind() == std::io::ErrorKind::InvalidData => {}
                Err(err) => return Err(err.to_string()),
            }
        }
    }
    let slot = source
        .connection
        .lock()
        .map_err(|_| tr!("host.interrupted").to_owned())?;
    let conn = slot
        .as_ref()
        .ok_or_else(|| tr!("session.disconnected").to_owned())?;
    conn.probe_remote_helper(staged_override)
}

pub(super) enum HelperEvent {
    Probed {
        operation_id: u64,
        connection_revision: u64,
        result: Result<RemoteHelperProbe, String>,
    },
    Staged {
        operation_id: u64,
        connection_revision: u64,
        op_kind: HelperOpKind,
        op_source: HelperOpSource,
        result: Result<(PathBuf, bool), String>,
    },
    Verified {
        operation_id: u64,
        connection_revision: u64,
        op_kind: HelperOpKind,
        op_source: HelperOpSource,
        was_installed: bool,
        sudo_exit_code: Option<u32>,
        result: Result<RemoteHelperProbe, String>,
    },
    ComponentsProbed {
        operation_id: u64,
        connection_revision: u64,
        result: Result<RemoteComponentsProbe, String>,
    },
    Reconfigured {
        connection_revision: u64,
        sessions: Vec<(retty_daemon::SessionId, retty_daemon::SessionNetworkInfo)>,
    },
}

fn remote_helper_report_from_probe(probe: &RemoteHelperProbe) -> RemoteHelperReport {
    let protocol = resolve_helper_protocol(probe.running_protocol, probe.running_build.as_deref());
    let relation = if probe.helper_running {
        Some(compare_helper_protocols(
            protocol,
            probe.running_build.as_deref(),
            EXPECTED_HELPER_PROTOCOL,
        ))
    } else {
        None
    };
    RemoteHelperReport {
        installed: probe.installed,
        helper_running: probe.helper_running,
        ebpf_ready: probe.ebpf_ready,
        ipv6_ready: probe.ipv6_ready,
        binary_lookup: probe.binary_lookup,
        hot_reload: probe.hot_reload,
        staged_exists: probe.staged_exists,
        protocol,
        relation,
        reason: probe.reason.clone(),
    }
}

fn classify_probe(probe: &RemoteHelperProbe) -> HelperDeployStatus {
    let running_protocol =
        resolve_helper_protocol(probe.running_protocol, probe.running_build.as_deref());
    if probe.helper_running {
        let relation = compare_helper_protocols(
            running_protocol,
            probe.running_build.as_deref(),
            EXPECTED_HELPER_PROTOCOL,
        );
        return match relation {
            HelperCapabilityRelation::NewerIncompatible => HelperDeployStatus::NewerIncompatible {
                running_protocol: running_protocol.unwrap_or(EXPECTED_HELPER_PROTOCOL + 1),
            },
            HelperCapabilityRelation::Outdated => HelperDeployStatus::Outdated { running_protocol },
            HelperCapabilityRelation::Match => {
                if !probe.ebpf_ready {
                    HelperDeployStatus::Failed {
                        reason: probe.reason.clone().unwrap_or_else(|| {
                            "retty-net-helper is running but eBPF hooks are not ready".into()
                        }),
                    }
                } else {
                    HelperDeployStatus::Healthy {
                        ipv6_ready: probe.ipv6_ready,
                        protocol: running_protocol.unwrap_or(EXPECTED_HELPER_PROTOCOL),
                    }
                }
            }
        };
    }
    if probe.installed {
        return HelperDeployStatus::Outdated { running_protocol };
    }
    HelperDeployStatus::Missing
}

fn classify_post_install_probe(
    probe: &RemoteHelperProbe,
    sudo_exit_code: Option<u32>,
) -> HelperDeployStatus {
    let running_protocol =
        resolve_helper_protocol(probe.running_protocol, probe.running_build.as_deref());
    if probe.helper_running
        && probe.ebpf_ready
        && compare_helper_protocols(
            running_protocol,
            probe.running_build.as_deref(),
            EXPECTED_HELPER_PROTOCOL,
        ) == HelperCapabilityRelation::Match
    {
        return HelperDeployStatus::Healthy {
            ipv6_ready: probe.ipv6_ready,
            protocol: running_protocol.unwrap_or(EXPECTED_HELPER_PROTOCOL),
        };
    }
    let detail = if !probe.helper_running {
        match sudo_exit_code {
            Some(code) if code != 0 => {
                format!(
                    "Install exited with code {code}; helper service is not running (Env fallback active)"
                )
            }
            _ => {
                "retty-net-helper service is not running after install (Env fallback active)".into()
            }
        }
    } else if !probe.ebpf_ready {
        probe.reason.clone().unwrap_or_else(|| {
            "retty-net-helper started but eBPF hooks are not ready (Env fallback active)".into()
        })
    } else {
        let running = running_protocol
            .map(|p| format!("p{p}"))
            .unwrap_or_else(|| "unknown".into());
        format!(
            "Running helper protocol ({running}) does not match expected p{EXPECTED_HELPER_PROTOCOL} after install; check `systemctl status retty-net-helper`"
        )
    };
    HelperDeployStatus::Failed { reason: detail }
}

impl AppState {
    /// Probes the remote Linux host's `retty-net-helper` state in the background when
    /// the host is connected in Auto mode. Safe to call repeatedly (single-flight per host).
    pub fn probe_net_helper(&mut self, host: &str) {
        let Some(machine) = self.config.connection_machine(host) else {
            return;
        };
        if machine.is_local()
            || !machine.remote_daemon
            || !machine.share_network
            || machine.network_share_mode != NetworkShareMode::Auto
        {
            return;
        }
        let Some(source) = self.hosts.entries.get(host).cloned() else {
            return;
        };
        let Some(platform_os) = self.hosts.platform_os(host) else {
            return;
        };
        let conn_rev = source.connection_revision.load(Ordering::Acquire);
        let entry = self.net_ui.helper.entry(host.to_owned()).or_default();
        if platform_os != "linux" {
            entry.status = HelperDeployStatus::UnsupportedPlatform;
            return;
        }
        if entry.connection_revision == conn_rev
            && matches!(
                entry.status,
                HelperDeployStatus::Probing
                    | HelperDeployStatus::Staging
                    | HelperDeployStatus::AwaitingSudo { .. }
                    | HelperDeployStatus::Verifying
            )
        {
            return;
        }
        let op_id = entry.next_operation(conn_rev);
        entry.status = HelperDeployStatus::Probing;

        let host_id = host.to_owned();
        let tx = self.hosts.tx.clone();
        let waker = self.wake.clone();
        let _ = std::thread::Builder::new()
            .name(format!("retty-helper-probe-{host_id}"))
            .spawn(move || {
                let result = probe_via_daemon_or_ssh(&source, None);
                let _ = tx.send(Update {
                    host: host_id,
                    source,
                    id: 0,
                    request: Weak::new(),
                    event: Event::Helper(HelperEvent::Probed {
                        operation_id: op_id,
                        connection_revision: conn_rev,
                        result,
                    }),
                });
                wake(&waker);
            });
    }

    /// Probes all remote cloud components (daemon binaries, CLI/Skill, sessions, relay,
    /// and Linux eBPF helper) in the background for the Machine Card report.
    pub fn probe_remote_components(&mut self, host: &str) {
        let Some(machine) = self.config.connection_machine(host) else {
            return;
        };
        if machine.is_local() {
            return;
        }
        let Some(source) = self.hosts.entries.get(host).cloned() else {
            return;
        };
        let conn_rev = source.connection_revision.load(Ordering::Acquire);
        let report = self
            .net_ui
            .component_reports
            .entry(host.to_owned())
            .or_default();
        if report.probing && report.connection_revision == conn_rev {
            return;
        }
        let op_id = report.next_probe(conn_rev);
        let host_id = host.to_owned();
        let tx = self.hosts.tx.clone();
        let waker = self.wake.clone();
        let _ = std::thread::Builder::new()
            .name(format!("retty-components-probe-{host_id}"))
            .spawn(move || {
                let result = (|| {
                    let slot = source
                        .connection
                        .lock()
                        .map_err(|_| tr!("host.interrupted").to_owned())?;
                    let conn = slot
                        .as_ref()
                        .ok_or_else(|| tr!("session.disconnected").to_owned())?;
                    conn.probe_remote_components()
                })();
                let _ = tx.send(Update {
                    host: host_id,
                    source,
                    id: 0,
                    request: Weak::new(),
                    event: Event::Helper(HelperEvent::ComponentsProbed {
                        operation_id: op_id,
                        connection_revision: conn_rev,
                        result,
                    }),
                });
                wake(&waker);
            });
    }

    /// Starts the single-flight on-demand upload + visible `sudo <staged> install`
    /// workflow for a connected Linux hosted remote in Auto mode (#35).
    pub fn install_or_update_net_helper(&mut self, host: &str) {
        if let Some(m) = self.config.machines.iter_mut().find(|m| m.id == host)
            && m.share_network
            && m.network_share_mode != NetworkShareMode::Auto
        {
            m.network_share_mode = NetworkShareMode::Auto;
            self.save();
        }
        self.deploy_net_helper(host, HelperOpKind::Install, HelperOpSource::AutoPrompt);
    }

    /// Installs or reinstalls `retty-net-helper` from the Machine Card without altering
    /// the host's configured network sharing mode.
    pub fn install_or_reinstall_component_helper(&mut self, host: &str) {
        self.deploy_net_helper(host, HelperOpKind::Install, HelperOpSource::ComponentCard);
    }

    /// Runs visible `sudo` uninstall of `retty-net-helper` from the Machine Card and
    /// verifies removal afterward.
    pub(crate) fn uninstall_component_net_helper(&mut self, host: &str) {
        self.deploy_net_helper(host, HelperOpKind::Uninstall, HelperOpSource::ComponentCard);
    }

    fn deploy_net_helper(&mut self, host: &str, op_kind: HelperOpKind, op_source: HelperOpSource) {
        let Some(machine) = self.config.connection_machine(host) else {
            return;
        };
        if machine.is_local() || !machine.remote_daemon {
            return;
        }
        if op_source == HelperOpSource::AutoPrompt
            && (!machine.share_network || machine.network_share_mode != NetworkShareMode::Auto)
        {
            return;
        }
        let Some(source) = self.hosts.entries.get(host).cloned() else {
            return;
        };
        if self.hosts.platform_os(host) != Some("linux") {
            self.net_ui
                .helper
                .entry(host.to_owned())
                .or_default()
                .status = HelperDeployStatus::UnsupportedPlatform;
            return;
        }
        let conn_rev = source.connection_revision.load(Ordering::Acquire);
        let newer_in_report = self
            .net_ui
            .component_reports
            .get(host)
            .and_then(|r| r.helper.as_ref())
            .is_some_and(|h| h.relation == Some(HelperCapabilityRelation::NewerIncompatible));
        let entry = self.net_ui.helper.entry(host.to_owned()).or_default();
        if op_kind == HelperOpKind::Install
            && (newer_in_report
                || matches!(entry.status, HelperDeployStatus::NewerIncompatible { .. }))
        {
            // Never auto-downgrade a newer helper (#35).
            return;
        }
        if entry.connection_revision == conn_rev
            && matches!(
                entry.status,
                HelperDeployStatus::Staging
                    | HelperDeployStatus::AwaitingSudo { .. }
                    | HelperDeployStatus::Verifying
            )
        {
            return;
        }
        entry.was_installed_before_install = matches!(
            entry.status,
            HelperDeployStatus::Outdated { .. } | HelperDeployStatus::Healthy { .. }
        ) || self
            .net_ui
            .component_reports
            .get(host)
            .and_then(|r| r.helper.as_ref())
            .is_some_and(|h| h.installed || h.helper_running);
        entry.op_kind = op_kind;
        entry.op_source = op_source;
        let op_id = entry.next_operation(conn_rev);
        entry.status = HelperDeployStatus::Staging;

        let report = self
            .net_ui
            .component_reports
            .entry(host.to_owned())
            .or_default();
        report.error = None;
        if op_kind == HelperOpKind::Install {
            report.installing_helper = true;
        } else {
            report.uninstalling_helper = true;
        }

        let host_id = host.to_owned();
        let tx = self.hosts.tx.clone();
        let waker = self.wake.clone();
        let _ = std::thread::Builder::new()
            .name(format!("retty-helper-stage-{host_id}"))
            .spawn(move || {
                let result = (|| {
                    let slot = source
                        .connection
                        .lock()
                        .map_err(|_| tr!("host.interrupted").to_owned())?;
                    let conn = slot
                        .as_ref()
                        .ok_or_else(|| tr!("session.disconnected").to_owned())?;
                    match op_kind {
                        HelperOpKind::Install => conn.stage_remote_helper(),
                        HelperOpKind::Uninstall => conn.prepare_helper_uninstall(),
                    }
                })();
                let _ = tx.send(Update {
                    host: host_id,
                    source,
                    id: 0,
                    request: Weak::new(),
                    event: Event::Helper(HelperEvent::Staged {
                        operation_id: op_id,
                        connection_revision: conn_rev,
                        op_kind,
                        op_source,
                        result,
                    }),
                });
                wake(&waker);
            });
    }

    pub(crate) fn reconfigure_host_network(&self, host: &str) {
        let Some(machine) = self.config.machine(host) else {
            return;
        };
        if machine.is_local() || !machine.remote_daemon {
            return;
        }
        let Some(source) = self.hosts.entries.get(host).cloned() else {
            return;
        };
        let Some(socket) = self.hosts.socket(host) else {
            return;
        };
        let port = self.hosts.shared_port(host);
        let generation = self.hosts.share_generation(host);
        let conn_rev = source.connection_revision.load(Ordering::Acquire);
        spawn_reconfigure_network_notify(
            socket,
            machine.share_network,
            machine.network_share_mode,
            port,
            generation,
            host.to_owned(),
            source,
            conn_rev,
            self.hosts.tx.clone(),
            self.wake.clone(),
        );
    }

    pub(super) fn handle_helper_event(&mut self, host: &str, source: &Shared, event: HelperEvent) {
        let live_rev = source.connection_revision.load(Ordering::Acquire);
        if let HelperEvent::Reconfigured {
            connection_revision,
            sessions: updated_nets,
        } = event
        {
            if live_rev != connection_revision
                || !self
                    .config
                    .machine(host)
                    .is_some_and(|m| !m.is_local() && m.remote_daemon)
            {
                return;
            }
            let cur_gen = self.net_ui.helper_restart_generation(host);
            let by_daemon_id: HashMap<retty_daemon::SessionId, retty_daemon::SessionNetworkInfo> =
                updated_nets.into_iter().collect();
            let matching_ids: Vec<(usize, Option<retty_daemon::SessionId>)> = self
                .sessions
                .iter()
                .filter(|s| {
                    self.config
                        .page(&s.page_id)
                        .is_some_and(|p| p.machine_id == host)
                })
                .map(|s| (s.id, s.daemon_id()))
                .collect();
            for (id, daemon_id) in matching_ids {
                if let Some(fresh) = daemon_id.and_then(|did| by_daemon_id.get(&did)).cloned() {
                    if let Some(session) = self.session_mut(id) {
                        session.set_daemon_network(fresh.clone());
                    }
                    self.net_ui.session_meta.insert(
                        id,
                        crate::network_state::CachedTerminalNet {
                            info: crate::network_state::TerminalNetworkInfo::from(&fresh),
                            helper_generation: cur_gen,
                        },
                    );
                } else if let Some(meta) = self.net_ui.session_meta.get_mut(&id) {
                    meta.helper_generation = cur_gen;
                }
                self.net_ui.dismissed_stale_net.remove(&id);
            }
            return;
        }
        if let HelperEvent::ComponentsProbed {
            operation_id,
            connection_revision,
            result,
        } = event
        {
            let valid_auto_mode = self.config.machine(host).is_some_and(|m| {
                !m.is_local()
                    && m.remote_daemon
                    && m.share_network
                    && m.network_share_mode == NetworkShareMode::Auto
            });
            let Some(report) = self.net_ui.component_reports.get_mut(host) else {
                return;
            };
            if report.operation_id != operation_id
                || report.connection_revision != connection_revision
            {
                return;
            }
            report.probing = false;
            if live_rev != connection_revision {
                return;
            }
            match result {
                Ok(probe) => {
                    report.probed = true;
                    report.error = probe.helper_error.clone();
                    report.platform_os = Some(probe.platform_os);
                    report.cli_ready = probe.cli_ready;
                    report.skill_ready = probe.skill_ready;
                    report.sessions_count = probe.sessions_count;
                    report.relay = probe.relay.map(|r| RemoteRelayReport {
                        server_listen: r.server_listen,
                        agents_connected: r.agents.iter().filter(|a| a.connected).count(),
                        agents_total: r.agents.len(),
                        online_peers: r.online_peers.len(),
                    });
                    report.helper = probe.helper.as_ref().map(remote_helper_report_from_probe);
                    if valid_auto_mode && let Some(helper_probe) = probe.helper.as_ref() {
                        let entry = self.net_ui.helper.entry(host.to_owned()).or_default();
                        if !matches!(
                            entry.status,
                            HelperDeployStatus::Staging
                                | HelperDeployStatus::AwaitingSudo { .. }
                                | HelperDeployStatus::Verifying
                        ) {
                            entry.connection_revision = connection_revision;
                            entry.status = classify_probe(helper_probe);
                        }
                    }
                }
                Err(reason) => {
                    report.error = Some(reason);
                }
            }
            return;
        }
        let valid_auto_mode = self.config.machine(host).is_some_and(|m| {
            !m.is_local()
                && m.remote_daemon
                && m.share_network
                && m.network_share_mode == NetworkShareMode::Auto
        });
        match event {
            HelperEvent::Probed {
                operation_id,
                connection_revision,
                result,
            } => {
                if !valid_auto_mode {
                    return;
                }
                let Some(entry) = self.net_ui.helper.get_mut(host) else {
                    return;
                };
                if entry.operation_id != operation_id
                    || entry.connection_revision != connection_revision
                    || live_rev != connection_revision
                {
                    return;
                }
                entry.status = match result {
                    Ok(probe) => {
                        let status = classify_probe(&probe);
                        crate::debug_log::log(
                            retty_net::diag::LogLevel::Info,
                            "net_helper",
                            format!("[host={host}] probe result: {status:?}"),
                        );
                        self.net_ui
                            .component_reports
                            .entry(host.to_owned())
                            .or_default()
                            .helper = Some(remote_helper_report_from_probe(&probe));
                        status
                    }
                    Err(reason) => {
                        crate::debug_log::log(
                            retty_net::diag::LogLevel::Warn,
                            "net_helper",
                            format!("[host={host}] probe error: {reason}"),
                        );
                        HelperDeployStatus::Failed { reason }
                    }
                };
            }
            HelperEvent::Staged {
                operation_id,
                connection_revision,
                op_kind,
                op_source,
                result,
            } => {
                if op_source == HelperOpSource::AutoPrompt && !valid_auto_mode {
                    return;
                }
                let Some(entry) = self.net_ui.helper.get_mut(host) else {
                    return;
                };
                if entry.operation_id != operation_id
                    || entry.connection_revision != connection_revision
                    || live_rev != connection_revision
                {
                    return;
                }
                match result {
                    Ok((exec_path, is_root)) => {
                        let subcommand = match op_kind {
                            HelperOpKind::Install => "install",
                            HelperOpKind::Uninstall => "uninstall",
                        };
                        let Some(terminal_id) =
                            self.open_helper_sudo_terminal(host, &exec_path, subcommand, is_root)
                        else {
                            let reason =
                                format!("Unable to open hosted terminal for sudo {subcommand}");
                            if let Some(entry) = self.net_ui.helper.get_mut(host) {
                                entry.status = HelperDeployStatus::Failed {
                                    reason: reason.clone(),
                                };
                            }
                            if let Some(report) = self.net_ui.component_reports.get_mut(host) {
                                report.installing_helper = false;
                                report.uninstalling_helper = false;
                                report.error = Some(reason);
                            }
                            return;
                        };
                        if let Some(entry) = self.net_ui.helper.get_mut(host) {
                            entry.status = HelperDeployStatus::AwaitingSudo {
                                terminal_id,
                                staged_path: exec_path,
                            };
                        }
                    }
                    Err(reason) => {
                        crate::debug_log::log(
                            retty_net::diag::LogLevel::Warn,
                            "net_helper",
                            format!("[host={host}] staging failed: {reason}"),
                        );
                        entry.status = HelperDeployStatus::Failed {
                            reason: reason.clone(),
                        };
                        let report = self
                            .net_ui
                            .component_reports
                            .entry(host.to_owned())
                            .or_default();
                        report.installing_helper = false;
                        report.uninstalling_helper = false;
                        report.error = Some(reason);
                    }
                }
            }
            HelperEvent::Verified {
                operation_id,
                connection_revision,
                op_kind,
                op_source,
                was_installed,
                sudo_exit_code,
                result,
            } => {
                if op_source == HelperOpSource::AutoPrompt && !valid_auto_mode {
                    return;
                }
                let Some(entry) = self.net_ui.helper.get_mut(host) else {
                    return;
                };
                if entry.operation_id != operation_id
                    || entry.connection_revision != connection_revision
                    || live_rev != connection_revision
                {
                    return;
                }
                let report = self
                    .net_ui
                    .component_reports
                    .entry(host.to_owned())
                    .or_default();
                report.installing_helper = false;
                report.uninstalling_helper = false;

                match (op_kind, result) {
                    (HelperOpKind::Install, Ok(probe)) => {
                        report.helper = Some(remote_helper_report_from_probe(&probe));
                        let status = classify_post_install_probe(&probe, sudo_exit_code);
                        if matches!(status, HelperDeployStatus::Healthy { .. }) {
                            report.error = None;
                            if was_installed {
                                entry.helper_restart_generation =
                                    entry.helper_restart_generation.saturating_add(1);
                            }
                            entry.status = if valid_auto_mode {
                                status
                            } else {
                                HelperDeployStatus::Idle
                            };
                            self.acknowledge(tr!("netHelper.installedReady"));
                            self.reconfigure_host_network(host);
                            self.probe_remote_components(host);
                        } else {
                            crate::debug_log::log(
                                retty_net::diag::LogLevel::Warn,
                                "net_helper",
                                format!("[host={host}] post-install verify incomplete: {status:?}"),
                            );
                            if let HelperDeployStatus::Failed { reason } = &status {
                                report.error = Some(reason.clone());
                            }
                            entry.status = if valid_auto_mode {
                                status
                            } else {
                                HelperDeployStatus::Idle
                            };
                        }
                    }
                    (HelperOpKind::Uninstall, Ok(probe)) => {
                        report.helper = Some(remote_helper_report_from_probe(&probe));
                        if !probe.helper_running && !probe.installed {
                            report.error = None;
                            entry.status = if valid_auto_mode {
                                HelperDeployStatus::Missing
                            } else {
                                HelperDeployStatus::Idle
                            };
                            self.reconfigure_host_network(host);
                            self.probe_remote_components(host);
                            self.acknowledge(tr!("components.helperRemoved"));
                        } else {
                            let reason = tr!("components.helperRemoveIncomplete").to_owned();
                            report.error = Some(reason.clone());
                            entry.status = if valid_auto_mode {
                                classify_probe(&probe)
                            } else {
                                HelperDeployStatus::Idle
                            };
                            self.warn_for(Some(host), "net_helper", reason);
                        }
                    }
                    (_, Err(reason)) => {
                        crate::debug_log::log(
                            retty_net::diag::LogLevel::Warn,
                            "net_helper",
                            format!("[host={host}] verify error: {reason}"),
                        );
                        report.error = Some(reason.clone());
                        entry.status = if valid_auto_mode {
                            HelperDeployStatus::Failed { reason }
                        } else {
                            HelperDeployStatus::Idle
                        };
                    }
                }
            }
            HelperEvent::ComponentsProbed { .. } | HelperEvent::Reconfigured { .. } => {}
        }
    }

    /// Opens a visible hosted terminal on `host`'s page running `sudo <exec_path> <subcommand>`
    /// (or `<exec_path> <subcommand>` when already root) strictly as process argv (#35).
    fn open_helper_sudo_terminal(
        &mut self,
        host: &str,
        exec_path: &Path,
        subcommand: &str,
        is_root: bool,
    ) -> Option<usize> {
        let machine = self.config.connection_machine(host)?;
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
        let page = self.config.page(&page_id)?.clone();

        let id = self.next_id;
        self.next_id += 1;
        let session = TerminalSession::pending(
            id,
            page_id.clone(),
            page.cwd.clone(),
            format!("sudo retty-net-helper {subcommand}"),
            None,
        );
        self.sessions.push(session);
        let view = self.pages.entry(page_id).or_default();
        view.tabs.push(id);
        view.active = Some(id);
        self.focus_requested = true;

        let custom_cmd = if is_root {
            (exec_path.to_path_buf(), vec![subcommand.to_owned()])
        } else {
            (
                PathBuf::from("sudo"),
                vec![
                    exec_path.to_string_lossy().into_owned(),
                    subcommand.to_owned(),
                ],
            )
        };
        self.connect_with_custom_command(id, custom_cmd);
        Some(id)
    }

    /// Polled on every frame tick to detect when an active `AwaitingSudo` hosted
    /// install/uninstall terminal finishes and trigger post-exit verification (#35).
    pub(crate) fn poll_net_helper_exits(&mut self) -> bool {
        if self.net_ui.helper.is_empty() {
            return false;
        }
        let finished: Vec<(String, PathBuf, Option<u32>)> = self
            .net_ui
            .helper
            .iter()
            .filter_map(|(host, state)| {
                let HelperDeployStatus::AwaitingSudo {
                    terminal_id,
                    staged_path,
                } = &state.status
                else {
                    return None;
                };
                match self.session(*terminal_id) {
                    None => Some((host.clone(), staged_path.clone(), None)),
                    Some(session) => match session.status() {
                        SessionStatus::Exited(code) => {
                            Some((host.clone(), staged_path.clone(), *code))
                        }
                        SessionStatus::Lost(_) | SessionStatus::Missing => {
                            Some((host.clone(), staged_path.clone(), None))
                        }
                        SessionStatus::Running
                        | SessionStatus::Connecting(_)
                        | SessionStatus::Dormant => None,
                    },
                }
            })
            .collect();

        if finished.is_empty() {
            return false;
        }
        for (host, staged_path, sudo_exit_code) in finished {
            let Some(source) = self.hosts.entries.get(&host).cloned() else {
                self.net_ui.invalidate_host(&host);
                continue;
            };
            let conn_rev = source.connection_revision.load(Ordering::Acquire);
            let Some(entry) = self.net_ui.helper.get_mut(&host) else {
                continue;
            };
            if entry.connection_revision != conn_rev {
                entry.invalidate();
                if let Some(report) = self.net_ui.component_reports.get_mut(&host) {
                    report.installing_helper = false;
                    report.uninstalling_helper = false;
                }
                continue;
            }
            let op_kind = entry.op_kind;
            let op_source = entry.op_source;
            let was_installed = entry.was_installed_before_install;
            let op_id = entry.next_operation(conn_rev);
            entry.status = HelperDeployStatus::Verifying;

            let tx = self.hosts.tx.clone();
            let waker = self.wake.clone();
            let host_id = host.clone();
            let _ = std::thread::Builder::new()
                .name(format!("retty-helper-verify-{host_id}"))
                .spawn(move || {
                    if op_kind == HelperOpKind::Uninstall
                        && sudo_exit_code == Some(0)
                        && let Ok(slot) = source.connection.lock()
                        && let Some(conn) = slot.as_ref()
                    {
                        let _ = conn.cleanup_staged_helper();
                    }
                    let probe_override =
                        (op_kind == HelperOpKind::Install).then_some(staged_path.as_path());
                    let result = probe_via_daemon_or_ssh(&source, probe_override);
                    let _ = tx.send(Update {
                        host: host_id,
                        source,
                        id: 0,
                        request: Weak::new(),
                        event: Event::Helper(HelperEvent::Verified {
                            operation_id: op_id,
                            connection_revision: conn_rev,
                            op_kind,
                            op_source,
                            was_installed,
                            sudo_exit_code,
                            result,
                        }),
                    });
                    wake(&waker);
                });
        }
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::AppConfig;

    #[test]
    fn classify_probe_covers_missing_outdated_newer_healthy_and_unready() {
        // Missing
        assert_eq!(
            classify_probe(&RemoteHelperProbe::default()),
            HelperDeployStatus::Missing
        );

        // Healthy matching protocol + IPv6
        let healthy = RemoteHelperProbe {
            helper_running: true,
            ebpf_ready: true,
            ipv6_ready: true,
            binary_lookup: true,
            hot_reload: true,
            installed: true,
            running_protocol: Some(EXPECTED_HELPER_PROTOCOL),
            ..Default::default()
        };
        assert_eq!(
            classify_probe(&healthy),
            HelperDeployStatus::Healthy {
                ipv6_ready: true,
                protocol: EXPECTED_HELPER_PROTOCOL,
            }
        );

        // Legacy hashed build on matching protocol `+helper.2` stays Healthy!
        let legacy_matching_proto = RemoteHelperProbe {
            helper_running: true,
            ebpf_ready: true,
            ipv6_ready: true,
            installed: true,
            running_build: Some("2.4.0+helper.2+f45eaed7".into()),
            ..Default::default()
        };
        assert_eq!(
            classify_probe(&legacy_matching_proto),
            HelperDeployStatus::Healthy {
                ipv6_ready: true,
                protocol: EXPECTED_HELPER_PROTOCOL,
            }
        );

        // Older protocol generation -> Outdated!
        let old_protocol = RemoteHelperProbe {
            helper_running: true,
            ebpf_ready: true,
            running_protocol: Some(1),
            running_build: Some(format!("{}+helper.1+deadbeef", env!("CARGO_PKG_VERSION"))),
            ..Default::default()
        };
        assert_eq!(
            classify_probe(&old_protocol),
            HelperDeployStatus::Outdated {
                running_protocol: Some(1)
            }
        );

        // Newer incompatible -> NEVER auto-downgrade, even if daemon reported ebpf_ready=false!
        let newer = RemoteHelperProbe {
            helper_running: true,
            ebpf_ready: false,
            running_protocol: Some(9),
            running_build: Some("99.0.0+helper.9+ffffffff".into()),
            ..Default::default()
        };
        assert_eq!(
            classify_probe(&newer),
            HelperDeployStatus::NewerIncompatible {
                running_protocol: 9
            }
        );

        // Post-install verification MUST reject sudo exit 0 when helper isn't healthy/matching!
        let dead = RemoteHelperProbe {
            helper_running: false,
            ebpf_ready: false,
            ..Default::default()
        };
        assert!(matches!(
            classify_post_install_probe(&dead, Some(0)),
            HelperDeployStatus::Failed { .. }
        ));
        assert!(matches!(
            classify_post_install_probe(&old_protocol, Some(0)),
            HelperDeployStatus::Failed { .. }
        ));
        assert!(matches!(
            classify_post_install_probe(&healthy, Some(0)),
            HelperDeployStatus::Healthy { .. }
        ));
    }

    #[test]
    fn stale_helper_events_are_dropped_on_operation_mismatch_or_mode_switch() {
        let mut cfg = AppConfig::default();
        let mut m = Machine::ssh("box", "box.invalid");
        m.share_network = true;
        m.network_share_mode = NetworkShareMode::Auto;
        let host = m.id.clone();
        cfg.upsert_machine(m);
        let mut state = AppState::with_config(cfg);
        let source = Host::new(true);
        source.connection_revision.store(3, Ordering::Release);
        state.hosts.entries.insert(host.clone(), source.clone());

        let entry = state.net_ui.helper.entry(host.clone()).or_default();
        let op1 = entry.next_operation(3);
        let op2 = entry.next_operation(3);
        entry.status = HelperDeployStatus::Probing;

        // Stale operation_id=op1 must be ignored.
        state.handle_helper_event(
            &host,
            &source,
            HelperEvent::Probed {
                operation_id: op1,
                connection_revision: 3,
                result: Ok(RemoteHelperProbe::default()),
            },
        );
        assert_eq!(
            state.net_ui.helper[&host].status,
            HelperDeployStatus::Probing
        );

        // Stale connection_revision=2 must be ignored.
        state.handle_helper_event(
            &host,
            &source,
            HelperEvent::Probed {
                operation_id: op2,
                connection_revision: 2,
                result: Ok(RemoteHelperProbe::default()),
            },
        );
        assert_eq!(
            state.net_ui.helper[&host].status,
            HelperDeployStatus::Probing
        );

        // Switch mode to Env -> callback for op2 must be ignored!
        state
            .config
            .machines
            .iter_mut()
            .find(|m| m.id == host)
            .unwrap()
            .network_share_mode = NetworkShareMode::Env;
        state.handle_helper_event(
            &host,
            &source,
            HelperEvent::Probed {
                operation_id: op2,
                connection_revision: 3,
                result: Ok(RemoteHelperProbe::default()),
            },
        );
        assert_eq!(
            state.net_ui.helper[&host].status,
            HelperDeployStatus::Probing
        );

        // ComponentCard uninstall event still runs in Env mode and updates component report!
        let op3 = state
            .net_ui
            .helper
            .get_mut(&host)
            .unwrap()
            .next_operation(3);
        state.handle_helper_event(
            &host,
            &source,
            HelperEvent::Verified {
                operation_id: op3,
                connection_revision: 3,
                op_kind: HelperOpKind::Uninstall,
                op_source: HelperOpSource::ComponentCard,
                was_installed: true,
                sudo_exit_code: Some(0),
                result: Ok(RemoteHelperProbe {
                    helper_running: false,
                    installed: false,
                    ..Default::default()
                }),
            },
        );
        let helper_report = state
            .remote_components_report(&host)
            .helper
            .expect("component report updated");
        assert!(!helper_report.installed);
        assert!(!helper_report.helper_running);
        assert_eq!(state.helper_status(&host), HelperDeployStatus::Idle);

        // ComponentsProbed enforces operation_id/connection_revision fencing and records full report.
        let bad_op = 999;
        state.handle_helper_event(
            &host,
            &source,
            HelperEvent::ComponentsProbed {
                operation_id: bad_op,
                connection_revision: 3,
                result: Err("stale".into()),
            },
        );
        assert!(!state.remote_components_report(&host).probed);

        let good_op = state
            .net_ui
            .component_reports
            .entry(host.clone())
            .or_default()
            .next_probe(3);
        state.handle_helper_event(
            &host,
            &source,
            HelperEvent::ComponentsProbed {
                operation_id: good_op,
                connection_revision: 3,
                result: Ok(crate::deploy::RemoteComponentsProbe {
                    platform_os: "linux".into(),
                    cli_ready: true,
                    skill_ready: true,
                    sessions_count: Some(4),
                    relay: Some(retty_daemon::RelayStatus {
                        server_listen: Some("0.0.0.0:7443".into()),
                        ..Default::default()
                    }),
                    helper: Some(RemoteHelperProbe {
                        helper_running: true,
                        ebpf_ready: true,
                        ipv6_ready: true,
                        installed: true,
                        running_build: Some("2.4.0+helper.2+f45eaed7".into()),
                        ..Default::default()
                    }),
                    helper_error: None,
                }),
            },
        );
        let full = state.remote_components_report(&host);
        assert!(full.probed);
        assert!(!full.probing);
        assert!(full.cli_ready && full.skill_ready);
        assert_eq!(full.sessions_count, Some(4));
        assert_eq!(
            full.relay.as_ref().and_then(|r| r.server_listen.as_deref()),
            Some("0.0.0.0:7443")
        );
        let h = full.helper.expect("helper report present");
        assert_eq!(h.relation, Some(HelperCapabilityRelation::Match));
        assert_eq!(h.protocol, Some(2));
        assert!(h.ebpf_ready && h.ipv6_ready);
    }

    #[test]
    fn reconfigured_event_syncs_helper_generation_and_clears_stale_dismissal() {
        let mut cfg = AppConfig::default();
        let mut m = Machine::ssh("box", "box.invalid");
        m.share_network = true;
        m.network_share_mode = NetworkShareMode::Env;
        let host = m.id.clone();
        let page = WorkPage::new("work", &m);
        let page_id = page.id.clone();
        cfg.active_page_id = page_id.clone();
        cfg.upsert_machine(m);
        cfg.pages.push(page);
        let mut state = AppState::with_config(cfg);
        let session = crate::terminal::TerminalSession::pending(
            1,
            page_id,
            "/tmp".into(),
            "ssh".into(),
            None,
        );
        state.sessions.push(session);
        let source = Host::new(true);
        source.connection_revision.store(5, Ordering::Release);
        state.hosts.entries.insert(host.clone(), source.clone());
        state
            .net_ui
            .helper
            .entry(host.clone())
            .or_default()
            .helper_restart_generation = 2;
        state.net_ui.session_meta.insert(
            1,
            crate::network_state::CachedTerminalNet {
                info: crate::network_state::TerminalNetworkInfo::default(),
                helper_generation: 0,
            },
        );
        state
            .net_ui
            .dismissed_stale_net
            .insert(1, crate::network_state::StaleReason::HelperRestarted);

        // Stale connection_revision is ignored.
        state.handle_helper_event(
            &host,
            &source,
            HelperEvent::Reconfigured {
                connection_revision: 4,
                sessions: Vec::new(),
            },
        );
        assert_eq!(state.net_ui.session_meta[&1].helper_generation, 0);
        assert!(state.net_ui.dismissed_stale_net.contains_key(&1));

        // Matching revision updates even when mode is Env.
        state.handle_helper_event(
            &host,
            &source,
            HelperEvent::Reconfigured {
                connection_revision: 5,
                sessions: Vec::new(),
            },
        );
        assert_eq!(state.net_ui.session_meta[&1].helper_generation, 2);
        assert!(!state.net_ui.dismissed_stale_net.contains_key(&1));
    }
}
