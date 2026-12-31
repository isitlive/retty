//! Remote host component probe (daemon CLI/Skill/sessions/relay) and TCP connector
//! bridging forwarded ports through `retty-daemon` (`DialTcp`) or SSH (`-W`).

use super::*;
use crate::deploy::RemoteComponentsProbe;
use crate::network_state::RemoteRelayReport;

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

pub(super) enum ComponentsEvent {
    Probed {
        operation_id: u64,
        connection_revision: u64,
        result: Result<RemoteComponentsProbe, String>,
    },
}

impl AppState {
    /// Probes remote cloud components (daemon CLI/Skill, sessions, relay) in the
    /// background for the Machine Card report.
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
                    event: Event::Components(ComponentsEvent::Probed {
                        operation_id: op_id,
                        connection_revision: conn_rev,
                        result,
                    }),
                });
                wake(&waker);
            });
    }

    pub(super) fn handle_components_event(
        &mut self,
        host: &str,
        source: &Shared,
        event: ComponentsEvent,
    ) {
        let live_rev = source.connection_revision.load(Ordering::Acquire);
        let ComponentsEvent::Probed {
            operation_id,
            connection_revision,
            result,
        } = event;
        let Some(report) = self.net_ui.component_reports.get_mut(host) else {
            return;
        };
        if report.operation_id != operation_id || report.connection_revision != connection_revision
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
                report.error = None;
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
            }
            Err(reason) => {
                report.error = Some(reason);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::AppConfig;

    #[test]
    fn components_probed_enforces_fencing_and_records_report() {
        let mut cfg = AppConfig::default();
        let m = Machine::ssh("box", "box.invalid");
        let host = m.id.clone();
        cfg.upsert_machine(m);
        let mut state = AppState::with_config(cfg);
        let source = Host::new(true);
        source.connection_revision.store(3, Ordering::Release);
        state.hosts.entries.insert(host.clone(), source.clone());

        let good_op = state
            .net_ui
            .component_reports
            .entry(host.clone())
            .or_default()
            .next_probe(3);

        // Stale operation_id is ignored.
        state.handle_components_event(
            &host,
            &source,
            ComponentsEvent::Probed {
                operation_id: good_op + 99,
                connection_revision: 3,
                result: Err("stale".into()),
            },
        );
        assert!(!state.remote_components_report(&host).probed);

        // Stale connection_revision is ignored.
        state.handle_components_event(
            &host,
            &source,
            ComponentsEvent::Probed {
                operation_id: good_op,
                connection_revision: 2,
                result: Err("stale".into()),
            },
        );
        assert!(!state.remote_components_report(&host).probed);

        // Matching operation_id and connection_revision populates full report.
        state.handle_components_event(
            &host,
            &source,
            ComponentsEvent::Probed {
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
    }
}
