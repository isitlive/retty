//! Cross-platform per-terminal network sharing state and low-frequency UI
//! traffic sampling (#39, #40).
//!
//! Keeps pure state resolution independent of Unix-only daemon/SSH code so
//! Linux, macOS, and Windows compile cleanly with one model.

use std::collections::{HashMap, HashSet};
use std::time::{Duration, Instant};

use retty_net::{TrafficRateTracker, TrafficRates, TrafficSnapshot, TrafficSource};

/// Network sharing mode requested at the moment a terminal was spawned.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
#[cfg_attr(not(unix), allow(dead_code))]
pub enum TerminalNetRequested {
    #[default]
    Off,
    EnvOnly,
}

/// Actual network driver applied when a terminal was spawned.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum TerminalNetDriver {
    None,
    Env,
    #[default]
    Unknown,
}

/// Effective live health of one terminal's network sharing binding.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum TerminalNetHealth {
    NotShared,
    Working,
    Degraded,
    StaleUpstream,
    #[default]
    Unknown,
}

/// Active address-family coverage for one terminal's shared network.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum TerminalNetCapability {
    #[default]
    None,
    Ipv4Only,
    DualStack,
}

/// Raw spawn-time network metadata captured for one terminal.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct TerminalNetworkInfo {
    pub requested: TerminalNetRequested,
    pub actual_driver: TerminalNetDriver,
    pub health: TerminalNetHealth,
    pub capability: TerminalNetCapability,
    pub reason: Option<String>,
    pub upstream_port: Option<u16>,
    pub upstream_generation: u64,
}

#[cfg(unix)]
impl From<&retty_daemon::SessionNetworkInfo> for TerminalNetworkInfo {
    fn from(info: &retty_daemon::SessionNetworkInfo) -> Self {
        use retty_daemon::{
            ActualNetDriver, RequestedNetMode, SessionNetCapability, SessionNetHealth,
        };
        Self {
            requested: match info.requested {
                RequestedNetMode::Off => TerminalNetRequested::Off,
                RequestedNetMode::EnvOnly => TerminalNetRequested::EnvOnly,
            },
            actual_driver: match info.actual_driver {
                ActualNetDriver::None => TerminalNetDriver::None,
                ActualNetDriver::Env => TerminalNetDriver::Env,
                ActualNetDriver::Unknown => TerminalNetDriver::Unknown,
            },
            health: match info.health {
                SessionNetHealth::NotShared => TerminalNetHealth::NotShared,
                SessionNetHealth::Working => TerminalNetHealth::Working,
                SessionNetHealth::Degraded => TerminalNetHealth::Degraded,
                SessionNetHealth::StaleUpstream => TerminalNetHealth::StaleUpstream,
                SessionNetHealth::Unknown => TerminalNetHealth::Unknown,
            },
            capability: match info.capability {
                SessionNetCapability::None => TerminalNetCapability::None,
                SessionNetCapability::Ipv4Only => TerminalNetCapability::Ipv4Only,
                SessionNetCapability::DualStack => TerminalNetCapability::DualStack,
            },
            reason: info.reason.clone(),
            upstream_port: info.upstream_port,
            upstream_generation: info.upstream_generation,
        }
    }
}

/// Compact visual classification used by tabs and machine summaries (#39).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum NetBadgeKind {
    EnvWorking,
    NotShared,
    EnvDegraded,
    StaleUpstream,
    Unknown,
}

/// Why a terminal's spawn-time proxy binding became stale.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum StaleReason {
    TunnelClosed,
    UpstreamChanged,
}

/// Resolved effective state of a single terminal after combining its spawn-time
/// binding with the host's live reverse-share port.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ResolvedTerminalNetwork {
    pub info: TerminalNetworkInfo,
    pub stale_reason: Option<StaleReason>,
    pub is_local: bool,
}

impl std::ops::Deref for ResolvedTerminalNetwork {
    type Target = TerminalNetworkInfo;

    fn deref(&self) -> &Self::Target {
        &self.info
    }
}

impl ResolvedTerminalNetwork {
    pub fn local() -> Self {
        Self {
            info: TerminalNetworkInfo {
                requested: TerminalNetRequested::Off,
                actual_driver: TerminalNetDriver::None,
                health: TerminalNetHealth::NotShared,
                capability: TerminalNetCapability::None,
                reason: None,
                upstream_port: None,
                upstream_generation: 0,
            },
            stale_reason: None,
            is_local: true,
        }
    }

    pub fn unknown() -> Self {
        Self {
            info: TerminalNetworkInfo::default(),
            stale_reason: None,
            is_local: false,
        }
    }

    pub fn badge_kind(&self) -> NetBadgeKind {
        match (self.actual_driver, self.health) {
            (_, TerminalNetHealth::StaleUpstream) => NetBadgeKind::StaleUpstream,
            (TerminalNetDriver::Env, TerminalNetHealth::Working | TerminalNetHealth::Degraded) => {
                NetBadgeKind::EnvWorking
            }
            (TerminalNetDriver::None, TerminalNetHealth::NotShared) => NetBadgeKind::NotShared,
            (TerminalNetDriver::None, TerminalNetHealth::Degraded) => NetBadgeKind::EnvDegraded,
            _ => NetBadgeKind::Unknown,
        }
    }

    /// Whether this remote terminal's spawn-time shared proxy binding is truly stale.
    pub fn is_stale_proxy(&self) -> bool {
        !self.is_local && self.health == TerminalNetHealth::StaleUpstream
    }
}

/// Combines one terminal's immutable spawn-time [`TerminalNetworkInfo`] with the host's
/// live upstream port (#39).
pub fn resolve_terminal_network(
    raw: Option<&TerminalNetworkInfo>,
    is_local: bool,
    live_shared_port: Option<u16>,
    _live_share_generation: u64,
) -> ResolvedTerminalNetwork {
    if is_local {
        return ResolvedTerminalNetwork::local();
    }
    let Some(info) = raw else {
        return ResolvedTerminalNetwork::unknown();
    };
    let mut resolved = ResolvedTerminalNetwork {
        info: info.clone(),
        stale_reason: None,
        is_local: false,
    };

    // Never classify a terminal that was never shared as stale upstream.
    if resolved.actual_driver == TerminalNetDriver::None
        && resolved.health == TerminalNetHealth::NotShared
    {
        return resolved;
    }

    if resolved.actual_driver == TerminalNetDriver::None
        && resolved.health == TerminalNetHealth::Degraded
    {
        return resolved;
    }

    if resolved.actual_driver == TerminalNetDriver::Env {
        let port_missing = live_shared_port.is_none();
        let port_changed = match (resolved.upstream_port, live_shared_port) {
            (Some(bound), Some(live)) => bound != live,
            _ => false,
        };

        // Reconnecting or re-enabling sharing on the exact same deterministic port
        // restores the existing terminal's proxy binding automatically.
        if port_missing || port_changed {
            resolved.info.health = TerminalNetHealth::StaleUpstream;
            resolved.stale_reason = Some(if port_missing {
                StaleReason::TunnelClosed
            } else {
                StaleReason::UpstreamChanged
            });
            resolved.info.reason = Some(if port_missing {
                "Shared network reverse tunnel is closed; proxy binding is stale".into()
            } else {
                "Shared network upstream changed after this terminal started; open a new terminal"
                    .into()
            });
            return resolved;
        }
    }

    resolved
}

/// Summary of every terminal belonging to a host, shown in Connections & Ports (#39).
#[derive(Clone, Debug, Default)]
pub struct HostNetworkSummary {
    pub env_working: usize,
    pub env_degraded: usize,
    pub not_shared: usize,
    pub stale_upstream: usize,
    pub unknown: usize,
    pub items: Vec<TerminalNetEntry>,
}

#[derive(Clone, Debug)]
pub struct TerminalNetEntry {
    pub id: usize,
    pub page_name: String,
    pub title: String,
    pub detail: String,
    pub resolved: ResolvedTerminalNetwork,
}

impl HostNetworkSummary {
    pub fn push(&mut self, entry: TerminalNetEntry) {
        match entry.resolved.badge_kind() {
            NetBadgeKind::EnvWorking => self.env_working += 1,
            NetBadgeKind::EnvDegraded => self.env_degraded += 1,
            NetBadgeKind::NotShared => self.not_shared += 1,
            NetBadgeKind::StaleUpstream => self.stale_upstream += 1,
            NetBadgeKind::Unknown => self.unknown += 1,
        }
        self.items.push(entry);
    }
}

/// Cached spawn-time network metadata for a local terminal ID so plain-SSH and
/// temporarily disconnected/dormant tabs keep their original driver and binding.
#[derive(Clone, Debug)]
pub struct CachedTerminalNet {
    pub info: TerminalNetworkInfo,
}

/// Live probe report for Mesh / Relay hosting inside a remote daemon.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
#[cfg_attr(not(unix), allow(dead_code))]
pub struct RemoteRelayReport {
    pub server_listen: Option<String>,
    pub agents_connected: usize,
    pub agents_total: usize,
    pub online_peers: usize,
}

/// Aggregated cloud components status report for the Machine Card.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
#[cfg_attr(not(unix), allow(dead_code))]
pub struct RemoteComponentsReport {
    pub probed: bool,
    pub probing: bool,
    pub operation_id: u64,
    pub connection_revision: u64,
    pub daemon_busy: bool,
    pub uninstalling_daemon: bool,
    pub platform_os: Option<String>,
    pub cli_ready: bool,
    pub skill_ready: bool,
    pub sessions_count: Option<usize>,
    pub relay: Option<RemoteRelayReport>,
    pub error: Option<String>,
}

#[cfg_attr(not(unix), allow(dead_code))]
impl RemoteComponentsReport {
    pub fn next_probe(&mut self, connection_revision: u64) -> u64 {
        self.operation_id = self.operation_id.wrapping_add(1).max(1);
        self.connection_revision = connection_revision;
        self.probing = true;
        self.error = None;
        self.operation_id
    }
}

/// Low-frequency host traffic rate sampler polled at ~1 Hz when the drawer is open (#40).
#[derive(Clone, Debug)]
pub struct HostTrafficSampler {
    pub snapshot: TrafficSnapshot,
    pub rates: TrafficRates,
    pub tracker: TrafficRateTracker,
    pub last_sampled: Option<Instant>,
}

impl Default for HostTrafficSampler {
    fn default() -> Self {
        Self {
            snapshot: TrafficSnapshot::empty(TrafficSource::ReverseShare),
            rates: TrafficRates::default(),
            tracker: TrafficRateTracker::new(),
            last_sampled: None,
        }
    }
}

impl HostTrafficSampler {
    #[cfg_attr(not(unix), allow(dead_code))]
    pub fn update(&mut self, snap: TrafficSnapshot, now: Instant) -> bool {
        if self
            .last_sampled
            .is_some_and(|prev| now.saturating_duration_since(prev) < Duration::from_millis(250))
        {
            return false;
        }
        let was_sampled = self.last_sampled.is_some();
        let prev = self.snapshot;
        let prev_rates = self.rates;
        self.rates = self.tracker.sample_at(&snap, now);
        self.snapshot = snap;
        self.last_sampled = Some(now);
        !was_sampled
            || (
                snap.source,
                snap.tx_bytes,
                snap.rx_bytes,
                snap.active_conns,
                snap.total_conns,
                snap.failed_conns,
                snap.last_error,
            ) != (
                prev.source,
                prev.tx_bytes,
                prev.rx_bytes,
                prev.active_conns,
                prev.total_conns,
                prev.failed_conns,
                prev.last_error,
            )
            || self.rates != prev_rates
    }

    pub fn clear(&mut self) -> bool {
        let was_sampled = self.last_sampled.is_some();
        self.snapshot = TrafficSnapshot::empty(TrafficSource::ReverseShare);
        self.rates = TrafficRates::default();
        self.tracker.reset();
        self.last_sampled = None;
        was_sampled
    }
}

/// Aggregated desktop-side network UI state stored as one field inside `AppState`.
#[derive(Default)]
pub struct AppNetworkState {
    /// Simulated installer availability for a preview window without a packaged daemon.
    #[cfg(all(test, unix))]
    pub preview_daemon_payload: Option<bool>,
    pub session_meta: HashMap<usize, CachedTerminalNet>,
    pub component_reports: HashMap<String, RemoteComponentsReport>,
    pub traffic: HashMap<String, HostTrafficSampler>,
    pub dismissed_stale_net: HashMap<usize, StaleReason>,
    pub terminals_expanded: HashSet<String>,
    pub history_collapsed: bool,
    pub details_open: bool,
    pub forward_form_open: bool,
    pub forward_remote: rune::TextEdit,
    pub forward_local: rune::TextEdit,
    pub forward_error: Option<String>,
}

impl AppNetworkState {
    pub fn close_controls(&mut self) {
        self.history_collapsed = false;
        self.details_open = false;
        self.forward_form_open = false;
        self.forward_error = None;
        self.forward_remote = Default::default();
        self.forward_local = Default::default();
    }

    pub fn remove_terminal(&mut self, id: usize) {
        self.session_meta.remove(&id);
        self.dismissed_stale_net.remove(&id);
    }

    pub fn invalidate_host(&mut self, host: &str) {
        if let Some(report) = self.component_reports.get_mut(host) {
            report.operation_id = report.operation_id.wrapping_add(1);
            report.probing = false;
            report.probed = false;
            report.daemon_busy = false;
            report.uninstalling_daemon = false;
        }
        if let Some(sampler) = self.traffic.get_mut(host) {
            sampler.clear();
        }
    }
}

/// Human-friendly byte count formatting (B / KB / MB / GB) for traffic UI (#40).
pub fn format_bytes(bytes: u64) -> String {
    const KB: f64 = 1024.0;
    const MB: f64 = 1024.0 * 1024.0;
    const GB: f64 = 1024.0 * 1024.0 * 1024.0;
    let b = bytes as f64;
    if bytes < 1024 {
        format!("{bytes} B")
    } else if b < MB {
        format!("{:.1} KB", b / KB)
    } else if b < GB {
        format!("{:.1} MB", b / MB)
    } else {
        format!("{:.2} GB", b / GB)
    }
}

pub fn format_rate(bytes_per_sec: u64) -> String {
    format!("{}/s", format_bytes(bytes_per_sec))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn issue_39_terminal_state_distinguishes_unshared_stale_degraded_and_unknown() {
        // 1. Terminal opened before sharing stays NotShared even when share turns ON or OFF.
        let unshared = TerminalNetworkInfo {
            requested: TerminalNetRequested::Off,
            actual_driver: TerminalNetDriver::None,
            health: TerminalNetHealth::NotShared,
            capability: TerminalNetCapability::None,
            reason: None,
            upstream_port: None,
            upstream_generation: 0,
        };
        let r_unshared_on = resolve_terminal_network(Some(&unshared), false, Some(21000), 1);
        assert_eq!(r_unshared_on.badge_kind(), NetBadgeKind::NotShared);
        assert!(!r_unshared_on.is_stale_proxy());
        let r_unshared_off = resolve_terminal_network(Some(&unshared), false, None, 0);
        assert_eq!(r_unshared_off.badge_kind(), NetBadgeKind::NotShared);

        // 2. Env terminal becomes StaleUpstream when share closes, NOT NotShared!
        let env_term = TerminalNetworkInfo {
            requested: TerminalNetRequested::EnvOnly,
            actual_driver: TerminalNetDriver::Env,
            health: TerminalNetHealth::Working,
            capability: TerminalNetCapability::DualStack,
            reason: None,
            upstream_port: Some(21000),
            upstream_generation: 1,
        };
        let r_env_working = resolve_terminal_network(Some(&env_term), false, Some(21000), 1);
        assert_eq!(r_env_working.badge_kind(), NetBadgeKind::EnvWorking);
        let r_env_closed = resolve_terminal_network(Some(&env_term), false, None, 1);
        assert_eq!(r_env_closed.badge_kind(), NetBadgeKind::StaleUpstream);
        assert!(r_env_closed.is_stale_proxy());

        // 3. Reopening share on a new port marks StaleUpstream, while reconnecting on
        //    the exact same deterministic port restores Working cleanly even with a new generation.
        let r_new_port = resolve_terminal_network(Some(&env_term), false, Some(21005), 2);
        assert_eq!(r_new_port.badge_kind(), NetBadgeKind::StaleUpstream);
        let r_same_port_reconnected =
            resolve_terminal_network(Some(&env_term), false, Some(21000), 2);
        assert_eq!(
            r_same_port_reconnected.badge_kind(),
            NetBadgeKind::EnvWorking
        );
        assert!(!r_same_port_reconnected.is_stale_proxy());

        // 4. Degraded without active driver surfaces EnvDegraded.
        let failed = TerminalNetworkInfo {
            requested: TerminalNetRequested::EnvOnly,
            actual_driver: TerminalNetDriver::None,
            health: TerminalNetHealth::Degraded,
            capability: TerminalNetCapability::None,
            reason: Some("reverse forward failed".into()),
            upstream_port: Some(21000),
            upstream_generation: 1,
        };
        let r_fail = resolve_terminal_network(Some(&failed), false, Some(21000), 1);
        assert_eq!(r_fail.badge_kind(), NetBadgeKind::EnvDegraded);

        // 5. Missing metadata from older daemon -> Unknown (never guessed Working).
        let r_old_daemon = resolve_terminal_network(None, false, Some(21000), 1);
        assert_eq!(r_old_daemon.badge_kind(), NetBadgeKind::Unknown);
    }

    #[test]
    fn byte_and_rate_formatting_is_readable() {
        assert_eq!(format_bytes(0), "0 B");
        assert_eq!(format_bytes(512), "512 B");
        assert_eq!(format_bytes(1536), "1.5 KB");
        assert_eq!(format_bytes(2 * 1024 * 1024), "2.0 MB");
        assert_eq!(format_bytes(3 * 1024 * 1024 * 1024), "3.00 GB");
        assert_eq!(format_rate(2048), "2.0 KB/s");
    }
}
