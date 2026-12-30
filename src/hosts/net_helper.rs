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
use crate::deploy::{RemoteHelperProbe, expected_helper_build_id};
use crate::network_state::{HelperDeployStatus, HelperVersionRelation, compare_helper_builds};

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
                    return Ok(RemoteHelperProbe {
                        helper_running: info.helper_running,
                        ebpf_ready: info.ebpf_ready,
                        ipv6_ready: info.ipv6_ready,
                        installed: info.installed,
                        installed_mode: None,
                        is_root: info.is_root,
                        staged_exists: info.staged_exists,
                        running_version: info.running_version,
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
        result: Result<(PathBuf, bool), String>,
    },
    Verified {
        operation_id: u64,
        connection_revision: u64,
        was_installed: bool,
        sudo_exit_code: Option<u32>,
        result: Result<RemoteHelperProbe, String>,
    },
    Reconfigured {
        connection_revision: u64,
        sessions: Vec<(retty_daemon::SessionId, retty_daemon::SessionNetworkInfo)>,
    },
}

fn classify_probe(probe: &RemoteHelperProbe) -> HelperDeployStatus {
    let expected_ver = env!("CARGO_PKG_VERSION");
    let expected_build = expected_helper_build_id();
    if probe.helper_running {
        let relation = compare_helper_builds(
            probe.running_version.as_deref(),
            probe.running_build.as_deref(),
            expected_ver,
            expected_build,
        );
        if !probe.ebpf_ready {
            return HelperDeployStatus::Failed {
                reason: probe.reason.clone().unwrap_or_else(|| {
                    "retty-net-helper is running but eBPF hooks are not ready".into()
                }),
            };
        }
        return match relation {
            HelperVersionRelation::Match => HelperDeployStatus::Healthy {
                ipv6_ready: probe.ipv6_ready,
                build: probe
                    .running_build
                    .clone()
                    .unwrap_or_else(|| expected_build.to_owned()),
            },
            HelperVersionRelation::Outdated => HelperDeployStatus::Outdated {
                running: probe
                    .running_build
                    .clone()
                    .or_else(|| probe.running_version.clone()),
            },
            HelperVersionRelation::NewerIncompatible => HelperDeployStatus::NewerIncompatible {
                running: probe
                    .running_build
                    .clone()
                    .or_else(|| probe.running_version.clone())
                    .unwrap_or_else(|| "newer".into()),
            },
        };
    }
    if probe.installed {
        return HelperDeployStatus::Outdated {
            running: probe.running_build.clone(),
        };
    }
    HelperDeployStatus::Missing
}

fn classify_post_install_probe(
    probe: &RemoteHelperProbe,
    sudo_exit_code: Option<u32>,
) -> HelperDeployStatus {
    let expected_build = expected_helper_build_id();
    if probe.helper_running
        && probe.ebpf_ready
        && probe.running_build.as_deref() == Some(expected_build)
    {
        return HelperDeployStatus::Healthy {
            ipv6_ready: probe.ipv6_ready,
            build: expected_build.to_owned(),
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
        let running = probe
            .running_build
            .as_deref()
            .or(probe.running_version.as_deref())
            .unwrap_or("unknown");
        format!(
            "Running helper build ({running}) does not match expected build after install; check `systemctl status retty-net-helper`"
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
        if self.hosts.platform_os(host) != Some("linux") {
            self.net_ui
                .helper
                .entry(host.to_owned())
                .or_default()
                .status = HelperDeployStatus::UnsupportedPlatform;
            return;
        }
        let conn_rev = source.connection_revision.load(Ordering::Acquire);
        let entry = self.net_ui.helper.entry(host.to_owned()).or_default();
        if matches!(entry.status, HelperDeployStatus::NewerIncompatible { .. }) {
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
        );
        let op_id = entry.next_operation(conn_rev);
        entry.status = HelperDeployStatus::Staging;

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
                    conn.stage_remote_helper()
                })();
                let _ = tx.send(Update {
                    host: host_id,
                    source,
                    id: 0,
                    request: Weak::new(),
                    event: Event::Helper(HelperEvent::Staged {
                        operation_id: op_id,
                        connection_revision: conn_rev,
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
        let valid_mode = self.config.machine(host).is_some_and(|m| {
            !m.is_local()
                && m.remote_daemon
                && m.share_network
                && m.network_share_mode == NetworkShareMode::Auto
        });
        if !valid_mode {
            return;
        }
        match event {
            HelperEvent::Probed {
                operation_id,
                connection_revision,
                result,
            } => {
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
                    Ok(probe) => classify_probe(&probe),
                    Err(reason) => HelperDeployStatus::Failed { reason },
                };
            }
            HelperEvent::Staged {
                operation_id,
                connection_revision,
                result,
            } => {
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
                    Ok((staged_path, is_root)) => {
                        let Some(terminal_id) =
                            self.open_helper_install_terminal(host, &staged_path, is_root)
                        else {
                            if let Some(entry) = self.net_ui.helper.get_mut(host) {
                                entry.status = HelperDeployStatus::Failed {
                                    reason: "Unable to open hosted terminal for sudo install"
                                        .into(),
                                };
                            }
                            return;
                        };
                        if let Some(entry) = self.net_ui.helper.get_mut(host) {
                            entry.status = HelperDeployStatus::AwaitingSudo {
                                terminal_id,
                                staged_path,
                            };
                        }
                    }
                    Err(reason) => {
                        entry.status = HelperDeployStatus::Failed { reason };
                    }
                }
            }
            HelperEvent::Verified {
                operation_id,
                connection_revision,
                was_installed,
                sudo_exit_code,
                result,
            } => {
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
                    Ok(probe) => {
                        let status = classify_post_install_probe(&probe, sudo_exit_code);
                        if matches!(status, HelperDeployStatus::Healthy { .. }) {
                            if was_installed {
                                entry.helper_restart_generation =
                                    entry.helper_restart_generation.saturating_add(1);
                            }
                            entry.status = status;
                            self.acknowledge(tr!("netHelper.installedReady"));
                            self.reconfigure_host_network(host);
                        } else {
                            entry.status = status;
                        }
                    }
                    Err(reason) => {
                        entry.status = HelperDeployStatus::Failed { reason };
                    }
                }
            }
            HelperEvent::Reconfigured { .. } => {}
        }
    }

    /// Opens a visible hosted terminal on `host`'s page running `sudo <staged> install`
    /// (or `<staged> install` when already root) strictly as process argv (#35).
    fn open_helper_install_terminal(
        &mut self,
        host: &str,
        staged_path: &Path,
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
            "sudo retty-net-helper".into(),
            None,
        );
        self.sessions.push(session);
        let view = self.pages.entry(page_id).or_default();
        view.tabs.push(id);
        view.active = Some(id);
        self.focus_requested = true;

        let custom_cmd = if is_root {
            (staged_path.to_path_buf(), vec!["install".to_owned()])
        } else {
            (
                PathBuf::from("sudo"),
                vec![
                    staged_path.to_string_lossy().into_owned(),
                    "install".to_owned(),
                ],
            )
        };
        self.connect_with_custom_command(id, custom_cmd);
        Some(id)
    }

    /// Polled on every frame tick to detect when an active `AwaitingSudo` hosted
    /// install terminal finishes and trigger post-exit staged `status --json` verification (#35).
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
                continue;
            }
            let was_installed = entry.was_installed_before_install;
            let op_id = entry.next_operation(conn_rev);
            entry.status = HelperDeployStatus::Verifying;

            let tx = self.hosts.tx.clone();
            let waker = self.wake.clone();
            let host_id = host.clone();
            let _ = std::thread::Builder::new()
                .name(format!("retty-helper-verify-{host_id}"))
                .spawn(move || {
                    let result = probe_via_daemon_or_ssh(&source, Some(&staged_path));
                    let _ = tx.send(Update {
                        host: host_id,
                        source,
                        id: 0,
                        request: Weak::new(),
                        event: Event::Helper(HelperEvent::Verified {
                            operation_id: op_id,
                            connection_revision: conn_rev,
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
        let expected = expected_helper_build_id();

        // Missing
        assert_eq!(
            classify_probe(&RemoteHelperProbe::default()),
            HelperDeployStatus::Missing
        );

        // Healthy matching build + IPv6
        let healthy = RemoteHelperProbe {
            helper_running: true,
            ebpf_ready: true,
            ipv6_ready: true,
            installed: true,
            running_version: Some(env!("CARGO_PKG_VERSION").into()),
            running_build: Some(expected.into()),
            ..Default::default()
        };
        assert_eq!(
            classify_probe(&healthy),
            HelperDeployStatus::Healthy {
                ipv6_ready: true,
                build: expected.into()
            }
        );

        // Same semver but different build fingerprint -> Outdated!
        let same_ver_old_build = RemoteHelperProbe {
            helper_running: true,
            ebpf_ready: true,
            running_version: Some(env!("CARGO_PKG_VERSION").into()),
            running_build: Some(format!("{}+helper.2+deadbeef", env!("CARGO_PKG_VERSION"))),
            ..Default::default()
        };
        assert!(matches!(
            classify_probe(&same_ver_old_build),
            HelperDeployStatus::Outdated { .. }
        ));

        // Newer incompatible -> NEVER auto-downgrade!
        let newer = RemoteHelperProbe {
            helper_running: true,
            ebpf_ready: true,
            running_version: Some("99.0.0".into()),
            running_build: Some("99.0.0+helper.9+ffffffff".into()),
            ..Default::default()
        };
        assert!(matches!(
            classify_probe(&newer),
            HelperDeployStatus::NewerIncompatible { .. }
        ));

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
            classify_post_install_probe(&same_ver_old_build, Some(0)),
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
