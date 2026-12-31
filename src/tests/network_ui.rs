//! Headless Rune UI & layout integration tests for first-principles network state UX:
//! - Healthy, unshared, and Auto-Env-fallback remote panes render zero permanent bottom safe-area.
//! - Same-port reconnect restores Working automatically without forcing a new terminal.
//! - Truly stale proxy bindings show a dismissible floating banner with concrete actions,
//!   without polluting `attention_summary()` / `top-attention-jump` or background tab icons.
//! - Connections & Ports hides the stale-terminals card unless a terminal is genuinely stale,
//!   and shows the optional eBPF helper card directly when sharing is enabled.

use super::*;
use crate::config::NetworkShareMode;
use crate::network_state::{
    CachedTerminalNet, HelperDeployStatus, StaleReason, TerminalNetCapability, TerminalNetDriver,
    TerminalNetHealth, TerminalNetRequested, TerminalNetworkInfo,
};

fn remote_state_with_two_terminals() -> (AppState, String, String, usize, usize) {
    let mut cfg = local_config();
    let mut machine = config::Machine::ssh("gpu-box", "gpu-box.invalid");
    machine.share_network = true;
    machine.network_share_mode = NetworkShareMode::Auto;
    let host = machine.id.clone();
    let page = config::WorkPage::new("work", &machine);
    let page_id = page.id.clone();
    cfg.active_page_id = page_id.clone();
    cfg.upsert_machine(machine);
    cfg.pages.push(page);
    let mut state = AppState::with_config(cfg);

    let s1 =
        terminal::TerminalSession::pending(1, page_id.clone(), "/tmp".into(), "ssh".into(), None);
    let s2 =
        terminal::TerminalSession::pending(2, page_id.clone(), "/tmp".into(), "ssh".into(), None);
    state.sessions.push(s1);
    state.sessions.push(s2);
    let (id1, id2) = (1usize, 2usize);
    state.next_id = 3;
    let view = state.pages.entry(page_id.clone()).or_default();
    view.tabs = vec![id1, id2];
    view.active = Some(id1);
    (state, host, page_id, id1, id2)
}

#[cfg(unix)]
#[test]
fn network_labels_follow_the_focused_driver_not_the_machine_preference() {
    use crate::network_state::{TerminalNetDriver as Driver, TerminalNetHealth as Health};

    let (mut state, host, _, id, sibling) = remote_state_with_two_terminals();
    state.config.reduce_motion = true;
    state.hosts.preview_connected(&host);
    state.hosts.set_shared_port_for_test(&host, 21000, true);
    let meta = |actual_driver, health, upstream_port| CachedTerminalNet {
        info: TerminalNetworkInfo {
            requested: TerminalNetRequested::Auto,
            actual_driver,
            health,
            upstream_port,
            ..Default::default()
        },
        helper_generation: 0,
    };
    state
        .net_ui
        .session_meta
        .insert(sibling, meta(Driver::Env, Health::Working, Some(21000)));
    let mut rt = runtime(state);
    let msgs = rt.state.appearance().language.messages();
    let direct = tr!(@get msgs, "control.netModeDirect");
    let env = tr!(@get msgs, "control.netModeEnv");
    let transparent = tr!(@get msgs, "control.netModeTransparent");
    let stale = tr!(@get msgs, "tabs.staleProxy");
    let failed = tr!(@get msgs, "netState.failed");
    let unknown = tr!(@get msgs, "netState.unknown");
    for (driver, health, port, expected) in [
        (Driver::Unknown, Health::Unknown, None, unknown),
        (Driver::None, Health::NotShared, None, direct),
        (Driver::Env, Health::Degraded, Some(21000), env),
        (Driver::None, Health::Degraded, Some(21000), failed),
        (Driver::Ebpf, Health::Working, Some(21001), stale),
        (Driver::Ebpf, Health::Working, Some(21000), transparent),
    ] {
        rt.update(|s, _| {
            s.net_ui.session_meta.insert(id, meta(driver, health, port));
        });
        rt.frame(0.1);
        let elements = rt.elements();
        let find = |key: &str| {
            elements
                .iter()
                .find(|e| !e.exiting && e.key.as_deref() == Some(key))
                .unwrap()
        };
        let chip = find("work-status-net-chip");
        assert_eq!(chip.label.as_deref(), Some(expected));
        assert_eq!(
            find("work-status-net-label").text.as_deref(),
            Some(expected)
        );
        let tip = chip.help.as_deref().unwrap();
        assert!(tip.starts_with(expected), "{tip}");
        if let Some(port) = port.filter(|_| driver != Driver::None) {
            assert!(tip.contains(&port.to_string()), "{tip}");
        } else {
            assert!(!tip.contains("21000"), "{tip}");
        }
    }
    // The second terminal still uses Env. The machine has no single active driver.
    rt.update(|s, _| s.open_switcher());
    rt.frame(0.2);
    let key = format!("overview-network-{host}");
    let summary = rt
        .elements()
        .into_iter()
        .find(|e| e.key.as_deref() == Some(&key))
        .unwrap();
    assert_eq!(
        summary.label.as_deref(),
        Some(tr!(@get msgs, "netState.mixed"))
    );
}

#[test]
fn network_legend_keeps_full_size_glyphs_in_both_column_layouts() {
    use crate::i18n::Language;
    for (lang, width, scale) in [
        (Language::Chinese, 520., 1.),
        (Language::English, 1220., 2.),
    ] {
        let mut cfg = local_config();
        cfg.appearance.language = lang;
        cfg.reduce_motion = true;
        let mut state = AppState::with_config(cfg);
        state.open_help_settings();
        let mut rt = runtime(state);
        rt.set_viewport((width, 2200.), scale);
        rt.frame(0.);
        rt.frame(0.3);
        let elements = rt.elements();
        let rect = |suffix: &str| {
            let key = format!("help-legend-{suffix}");
            let icon = elements
                .iter()
                .find(|e| !e.exiting && e.key.as_deref() == Some(&key))
                .unwrap_or_else(|| panic!("missing {key}"));
            assert_eq!(&icon.visible[2..], &[20., 20.], "{lang:?} {key}");
            icon.rect
        };
        let [
            direct,
            env,
            transparent,
            stale,
            forward,
            relay,
            disconnected,
        ] = [
            "direct",
            "env",
            "transparent",
            "stale",
            "forward",
            "relay",
            "disconnected",
        ]
        .map(rect);
        assert_eq!(direct[0] == env[0], width < 600.);
        assert!(transparent[1] < stale[1] && stale[1] < forward[1]);
        assert!(forward[1] <= relay[1] && relay[1] < disconnected[1]);
    }
}

#[test]
fn healthy_and_unshared_remote_panes_render_no_bottom_badge_or_drawer_clutter() {
    let (mut state, host, _page_id, id1, id2) = remote_state_with_two_terminals();
    let unshared = CachedTerminalNet {
        info: TerminalNetworkInfo {
            requested: TerminalNetRequested::Off,
            actual_driver: TerminalNetDriver::None,
            health: TerminalNetHealth::NotShared,
            capability: TerminalNetCapability::None,
            reason: None,
            upstream_port: None,
            upstream_generation: 0,
            cgroup_id: None,
        },
        helper_generation: 0,
    };
    let env_fallback = CachedTerminalNet {
        info: TerminalNetworkInfo {
            requested: TerminalNetRequested::Auto,
            actual_driver: TerminalNetDriver::Env,
            health: TerminalNetHealth::Degraded,
            capability: TerminalNetCapability::DualStack,
            reason: Some("helper missing".into()),
            upstream_port: Some(21000),
            upstream_generation: 1,
            cgroup_id: None,
        },
        helper_generation: 0,
    };
    state.net_ui.session_meta.insert(id1, unshared);
    #[cfg(unix)]
    {
        state.net_ui.session_meta.insert(id2, env_fallback);
        // Simulate an active reverse share on port 21000 and verify reconnecting on
        // the exact same port (even with a newer generation) keeps the terminal healthy.
        state.hosts.set_shared_port_for_test(&host, 21000, true);
        assert!(state.stale_proxy_banner(id2).is_none());
    }
    #[cfg(not(unix))]
    let _ = (id2, env_fallback);
    state.net_ui.helper.entry(host).or_default().status = HelperDeployStatus::Missing;

    let mut rt = runtime(state);
    rt.frame(0.0);
    rt.frame(1.0 / 60.0);

    // Zero permanent bottom-right pill or 30px safe-area reservation.
    assert!(rt.presented("pane-net-safe-area-0").is_none());
    assert!(rt.find("pane-net-badge-0").is_none());
    assert!(rt.find("session-net-stale-0").is_none());

    // Opening Connections detail panel omits the helper card while offline,
    // exposes the unified 3-state network mode segmented control, and omits
    // an empty/healthy per-terminal stale-proxy card.
    rt.update(|s, _| s.open_network_details_for_pane(id1));
    rt.frame(1.0 / 60.0);
    assert!(rt.state.connections_open());
    assert!(rt.find("overview-machine-detail").is_some());
    assert!(rt.find("tools-net-helper-card").is_none());
    #[cfg(unix)]
    {
        assert!(rt.find("detail-net-off").is_some());
        assert!(rt.find("detail-net-env").is_some());
        assert!(rt.find("detail-net-auto").is_some());
    }
    assert!(rt.find("tools-net-scope-notice").is_none());
}

#[test]
fn link_preview_pill_renders_at_bottom_without_network_footer_gap() {
    let (mut state, _host, _page_id, id1, _id2) = remote_state_with_two_terminals();
    state.net_ui.session_meta.insert(
        id1,
        CachedTerminalNet {
            info: TerminalNetworkInfo {
                requested: TerminalNetRequested::Off,
                actual_driver: TerminalNetDriver::None,
                health: TerminalNetHealth::NotShared,
                capability: TerminalNetCapability::None,
                reason: None,
                upstream_port: None,
                upstream_generation: 0,
                cgroup_id: None,
            },
            helper_generation: 0,
        },
    );
    let mut rt = runtime(state);
    rt.set_viewport((620.0, 500.0), 1.0);
    rt.frame(0.0);
    for _ in 0..30 {
        rt.state.link_hover = Some(crate::interact::LinkHover {
            id: id1,
            row: 0,
            cols: 0..24,
            flash_until: None,
            preview: Some("https://example.com/very/long/path/for/narrow/pane".into()),
            is_file: false,
        });
        rt.frame(1.0 / 60.0);
        if rt.presented("link-preview-pill").is_some() {
            break;
        }
        std::thread::sleep(Duration::from_millis(15));
    }
    assert!(rt.presented("pane-net-safe-area-0").is_none());
    let (pill_rect, _) = rt
        .presented("link-preview-pill")
        .expect("link preview drawn");
    assert!(
        pill_rect[1] + pill_rect[3] <= 500.0,
        "link-preview-pill must remain inside viewport: {pill_rect:?}"
    );
}

#[test]
fn stale_proxy_shows_dismissible_banner_and_drawer_card_without_polluting_attention() {
    let (mut state, host, page_id, id1, id2) = remote_state_with_two_terminals();
    // Terminal 1: unshared (`NotShared`). Terminal 2: bound to port 21000 while no share port
    // is live -> resolves to `StaleUpstream` (`TunnelClosed`).
    state.net_ui.session_meta.insert(
        id1,
        CachedTerminalNet {
            info: TerminalNetworkInfo {
                requested: TerminalNetRequested::Off,
                actual_driver: TerminalNetDriver::None,
                health: TerminalNetHealth::NotShared,
                capability: TerminalNetCapability::None,
                reason: None,
                upstream_port: None,
                upstream_generation: 0,
                cgroup_id: None,
            },
            helper_generation: 0,
        },
    );
    state.net_ui.session_meta.insert(
        id2,
        CachedTerminalNet {
            info: TerminalNetworkInfo {
                requested: TerminalNetRequested::EnvOnly,
                actual_driver: TerminalNetDriver::Env,
                health: TerminalNetHealth::Working,
                capability: TerminalNetCapability::DualStack,
                reason: None,
                upstream_port: Some(21000),
                upstream_generation: 1,
                cgroup_id: None,
            },
            helper_generation: 0,
        },
    );
    state.net_ui.helper.entry(host.clone()).or_default().status = HelperDeployStatus::Missing;

    // Stale proxy must NOT enter top-bar attention queue.
    assert!(state.attention_summary().is_none());
    assert_eq!(
        state.stale_proxy_banner(id2),
        Some((host.clone(), StaleReason::TunnelClosed))
    );
    assert!(state.stale_proxy_banner(id1).is_none());

    // Open Connections drawer -> stale-terminals card surfaces directly with New terminal CTA.
    let group = split::Group::new(vec![id1, id2], id1, split::Layout::Columns);
    state.pages.get_mut(&page_id).unwrap().groups.push(group);
    let mut rt = runtime(state);
    rt.frame(0.0);
    rt.frame(1.0 / 60.0);
    assert!(rt.find("top-attention-jump").is_none());

    // Dismissing the stale banner clears it for that reason.
    rt.update(|s, _| s.dismiss_stale_proxy_banner(id2));
    assert!(rt.state.stale_proxy_banner(id2).is_none());

    // Opening Connections drawer still surfaces the stale terminal and folds healthy ones.
    rt.update(|s, _| s.open_network_details_for_pane(id2));
    rt.frame(1.0 / 60.0);
    assert!(rt.find("tools-net-scope-notice").is_some());
    assert!(rt.find("tools-net-new-terminal").is_some());
    assert!(rt.find("tools-net-summary-counts").is_some());
    assert!(rt.find(&format!("tools-net-term-{id2}")).is_some());
    assert!(rt.find(&format!("tools-net-term-{id1}")).is_none());
    assert!(rt.find("tools-net-terminals-toggle").is_some());

    press_button(&mut rt, "tools-net-terminals-toggle");
    rt.frame(1.0 / 60.0);
    assert!(rt.find(&format!("tools-net-term-{id1}")).is_some());
}

#[test]
fn latency_history_starts_visible_can_collapse_and_degraded_auto_expands() {
    use crate::latency::{Endpoint, Observation, Reading, Service};
    use std::time::{Duration, Instant};

    let (mut state, host, _page_id, id1, _id2) = remote_state_with_two_terminals();
    state
        .session_mut(id1)
        .unwrap()
        .disconnect(terminal::SessionStatus::Connecting("connecting".into()));
    let machine = state.config.machine(&host).unwrap().clone();
    let endpoint = Endpoint::machine(&machine).unwrap();
    let now = Instant::now();
    state.probes.insert_for_test(
        endpoint.clone(),
        Service::Ssh,
        vec![Observation {
            at: now,
            reading: Reading::Timed(Duration::from_millis(24)),
        }],
    );

    let mut rt = runtime(state);
    rt.frame(0.0);
    rt.update(|s, _| s.open_network_details_for_pane(id1));
    rt.frame(1.0 / 60.0);
    assert!(rt.find("tools-card-latency").is_some());
    assert!(rt.find("latency-history").is_some());
    for visible in [false, true] {
        press_button(&mut rt, "tools-card-latency");
        rt.frame(1. / 60.);
        assert_eq!(rt.find("latency-history").is_some(), visible);
    }

    // Collapse back, then simulate a high-latency degraded reading -> auto-expands.
    press_button(&mut rt, "tools-card-latency");
    rt.frame(1.0 / 60.0);
    assert!(rt.find("latency-history").is_none());
    rt.update(|s, _| {
        s.probes.insert_for_test(
            endpoint,
            Service::Ssh,
            vec![Observation {
                at: now,
                reading: Reading::Timed(Duration::from_millis(260)),
            }],
        );
    });
    rt.frame(1.0 / 60.0);
    assert!(rt.find("latency-history").is_some());
}

#[cfg(unix)]
#[test]
fn disconnected_multi_route_pane_exposes_one_click_switch_route_button() {
    let mut cfg = local_config();
    let mut machine = config::Machine::ssh("multi", "multi-a.invalid");
    machine.routes = vec![
        config::Route::new("Direct", "multi-a.invalid"),
        config::Route::new("Backup", "multi-b.invalid"),
    ];
    let page = config::WorkPage::new("work", &machine);
    let page_id = page.id.clone();
    cfg.active_page_id = page_id.clone();
    cfg.upsert_machine(machine);
    cfg.pages.push(page);
    let mut state = AppState::with_config(cfg);
    let mut session =
        terminal::TerminalSession::pending(1, page_id.clone(), "/tmp".into(), "ssh".into(), None);
    session.hosted_remote = true;
    session.disconnect(terminal::SessionStatus::Lost("network lost".into()));
    state.sessions.push(session);
    let view = state.pages.entry(page_id).or_default();
    view.tabs = vec![1];
    view.active = Some(1);

    let mut rt = runtime(state);
    rt.frame(0.0);
    rt.frame(0.1);
    assert!(rt.find("switch-route-0").is_some());
}

#[test]
fn latency_refresh_only_targets_the_machine_in_the_popover() {
    use crate::latency::Endpoint;
    let (mut state, _, _, id1, _) = remote_state_with_two_terminals();
    state
        .session_mut(id1)
        .unwrap()
        .disconnect(terminal::SessionStatus::Connecting("connecting".into()));
    let focused = state.status_endpoint().unwrap();
    let mut other = config::Machine::ssh("Lab", "lab.invalid");
    other
        .routes
        .push(config::Route::new("backup", "backup.invalid"));
    let id = other.id.clone();
    let expected: Vec<_> = other
        .all_routes()
        .iter()
        .filter_map(Endpoint::route)
        .collect();
    assert_eq!(expected.len(), 2);
    state.config.upsert_machine(other);
    state.machine_tools(&id);
    let mut targets = Vec::new();
    state.extend_connection_targets(&mut targets);
    assert_eq!(targets, expected);
    assert!(!targets.contains(&focused));
    state.extend_connection_targets(&mut targets);
    assert_eq!(targets, expected);
}

#[test]
fn connection_details_traffic_card_renders_without_truncation_or_layout_violations() {
    use crate::i18n::Language;
    use retty_net::{TrafficErrorKind, TrafficRates, TrafficSnapshot, TrafficSource};

    for lang in [Language::Chinese, Language::English] {
        let (mut state, host, _page_id, id1, _id2) = remote_state_with_two_terminals();
        state.config.appearance.language = lang;
        state.config.reduce_motion = true;
        state.open_network_details_for_pane(id1);
        state.net_ui.details_open = true;
        state.preview_traffic(
            &host,
            TrafficSnapshot {
                source: TrafficSource::ReverseShare,
                active_conns: 1,
                total_conns: 209,
                failed_conns: 0,
                tx_bytes: 865_792,
                rx_bytes: 13_526_630,
                idle_for: None,
                last_error: TrafficErrorKind::None,
            },
            TrafficRates {
                tx_bytes_per_sec: 12_800,
                rx_bytes_per_sec: 512_000,
            },
        );

        let mut rt = runtime(state);
        rt.set_viewport((1280.0, 800.0), 2.0);
        for _ in 0..4 {
            rt.frame(0.1);
        }
        assert!(rt.find("tools-net-traffic").is_some(), "{lang:?}");
        assert!(rt.find("tools-net-traffic-rate").is_some(), "{lang:?}");
        assert!(rt.find("tools-net-traffic-total").is_some(), "{lang:?}");
        let elements = rt.elements();
        let issues = super::layout_audit::layout_violations(&elements, (1280.0, 800.0));
        assert!(
            issues.is_empty(),
            "layout audit failed for {lang:?}:\n{}",
            issues.join("\n")
        );
        // None of the text elements inside the traffic card should be clipped/cut.
        let card_idx = elements
            .iter()
            .position(|e| e.key.as_deref() == Some("tools-net-traffic"))
            .expect("traffic card must exist");
        for el in &elements {
            let mut cur = el.parent;
            let mut inside = false;
            while let Some(p) = cur {
                if p == card_idx {
                    inside = true;
                    break;
                }
                cur = elements.get(p).and_then(|n| n.parent);
            }
            if inside && el.role == "text" {
                assert!(
                    !el.text_cut,
                    "traffic card text was truncated in {lang:?}: {:?}",
                    el.text
                );
            }
        }
    }
}

#[cfg(unix)]
#[test]
fn switching_auto_to_env_hides_helper_hint_and_persists_through_config_repair() {
    let (mut state, host, _page_id, _id1, _id2) = remote_state_with_two_terminals();
    state.hosts.preview_connected(&host);
    state.net_ui.helper.entry(host.clone()).or_default().status = HelperDeployStatus::Missing;

    let mut rt = runtime(state);
    rt.set_viewport((1280.0, 800.0), 1.0);
    rt.update(|s, _| s.inspect_machine_in_overview(&host));
    rt.frame(0.2);

    // Online remote in Auto mode with missing helper displays the helper card inside right-side machine control card.
    assert!(rt.find("tools-net-helper-card").is_some());
    assert!(rt.find("tools-net-helper-install").is_some());

    // One-click downgrade to Env immediately hides the helper card, resets helper state to Idle,
    // and survives AppConfig::repair() without reverting back to Auto.
    press_button(&mut rt, "detail-net-env");
    rt.frame(0.2);
    assert_eq!(rt.state.helper_status(&host), HelperDeployStatus::Idle);
    assert!(rt.find("tools-net-helper-card").is_none());
    let mut repaired = rt.state.config.clone();
    repaired.repair();
    assert_eq!(
        repaired.machine(&host).unwrap().network_share_mode,
        NetworkShareMode::Env
    );
}

#[cfg(unix)]
#[test]
fn machine_card_renders_remote_components_report_actions_and_confirmations() {
    use crate::i18n::Language;
    use crate::network_state::{
        HelperCapabilityRelation, RemoteComponentsReport, RemoteHelperReport, RemoteRelayReport,
    };

    for lang in [Language::Chinese, Language::English] {
        let (mut state, host, _page_id, _id1, _id2) = remote_state_with_two_terminals();
        state.config.appearance.language = lang;
        state.config.reduce_motion = true;
        state.hosts.preview_connected_daemon(&host);
        // A clean macOS checkout does not have a Linux installer next to its test binary.
        state.net_ui.preview_daemon_payload = Some(true);
        state.net_ui.component_reports.insert(
            host.clone(),
            RemoteComponentsReport {
                probed: true,
                probing: false,
                operation_id: 1,
                connection_revision: 0,
                daemon_busy: false,
                uninstalling_daemon: false,
                installing_helper: false,
                uninstalling_helper: false,
                platform_os: Some("linux".into()),
                cli_ready: true,
                skill_ready: true,
                sessions_count: Some(2),
                helper: Some(RemoteHelperReport {
                    installed: true,
                    helper_running: true,
                    ebpf_ready: true,
                    ipv6_ready: true,
                    binary_lookup: true,
                    hot_reload: true,
                    staged_exists: false,
                    protocol: Some(2),
                    relation: Some(HelperCapabilityRelation::Match),
                    reason: None,
                }),
                relay: Some(RemoteRelayReport {
                    server_listen: Some("0.0.0.0:7443".into()),
                    agents_connected: 1,
                    agents_total: 1,
                    online_peers: 3,
                }),
                error: None,
            },
        );

        let mut rt = runtime(state);
        rt.set_viewport((960.0, 720.0), 1.0);
        rt.update(|s, _| s.inspect_machine_in_overview(&host));
        rt.frame(0.1);
        rt.frame(0.1);

        assert!(rt.find("tools-remote-components").is_some(), "{lang:?}");
        assert!(rt.find("tools-component-daemon").is_some(), "{lang:?}");
        assert!(rt.find("tools-component-helper").is_some(), "{lang:?}");
        assert!(
            rt.find("tools-component-daemon-reinstall").is_some(),
            "{lang:?}"
        );
        assert!(
            rt.find("tools-component-daemon-delete").is_some(),
            "{lang:?}"
        );
        assert!(
            rt.find("tools-component-helper-install").is_some(),
            "{lang:?}"
        );
        assert!(
            rt.find("tools-component-helper-delete").is_some(),
            "{lang:?}"
        );

        rt.update(|s, _| s.net_ui.preview_daemon_payload = Some(false));
        rt.frame(0.05);
        assert!(
            rt.find("tools-component-daemon-reinstall").is_none(),
            "{lang:?}"
        );
        assert!(
            rt.find("tools-component-daemon-delete").is_some(),
            "{lang:?}"
        );
        rt.update(|s, _| s.net_ui.preview_daemon_payload = Some(true));
        rt.frame(0.05);
        assert!(
            rt.find("tools-component-daemon-reinstall").is_some(),
            "{lang:?}"
        );

        let elements = rt.elements();
        let text_for = |key: &str| {
            elements
                .iter()
                .find(|e| e.key.as_deref() == Some(key))
                .and_then(|e| e.text.as_deref())
                .unwrap_or("")
        };
        let daemon_line0 = text_for("tools-component-daemon-line-0");
        let daemon_line1 = text_for("tools-component-daemon-line-1");
        let helper_line0 = text_for("tools-component-helper-line-0");
        let expected_proto = format!("p{}", retty_daemon::PROTOCOL_VERSION);
        assert!(
            daemon_line0.contains(&expected_proto),
            "daemon line should report protocol {expected_proto}: {daemon_line0}"
        );
        assert!(
            !daemon_line0.contains(env!("CARGO_PKG_VERSION")),
            "daemon report must describe capabilities/protocol rather than release version: {daemon_line0}"
        );
        assert!(
            daemon_line1.contains("PTY"),
            "daemon extras should report capabilities: {daemon_line1}"
        );
        assert!(
            helper_line0.contains("p2") && !helper_line0.contains("2.4.0"),
            "helper report must describe protocol and capabilities rather than software version: {helper_line0}"
        );

        let issues = super::layout_audit::layout_violations(&elements, (960.0, 720.0));
        assert!(
            issues.is_empty(),
            "components layout audit failed for {lang:?}:\n{}",
            issues.join("\n")
        );

        // Clicking delete on either component opens explicit confirmation (and Escape cancels cleanly).
        press_button(&mut rt, "tools-component-daemon-delete");
        rt.frame(0.05);
        assert!(rt.find("remove-prompt").is_some(), "{lang:?}");
        rt.key(rune::KeyEvent::from(rune::Key::Escape));
        rt.frame(0.05);
        assert!(rt.find("remove-prompt").is_none(), "{lang:?}");

        press_button(&mut rt, "tools-component-helper-delete");
        rt.frame(0.05);
        assert!(rt.find("remove-prompt").is_some(), "{lang:?}");
        rt.key(rune::KeyEvent::from(rune::Key::Escape));
        rt.frame(0.05);
        assert!(rt.find("remove-prompt").is_none(), "{lang:?}");

        // Newer incompatible helper must never expose an Install/Reinstall downgrade button,
        // even if ebpf_ready is false.
        rt.update(|s, _| {
            if let Some(h) = s
                .net_ui
                .component_reports
                .get_mut(&host)
                .and_then(|r| r.helper.as_mut())
            {
                h.ebpf_ready = false;
                h.protocol = Some(9);
                h.relation = Some(HelperCapabilityRelation::NewerIncompatible);
            }
        });
        rt.frame(0.05);
        assert!(
            rt.find("tools-component-helper-install").is_none(),
            "newer helper must never offer a downgrade/reinstall button ({lang:?})"
        );
        assert!(
            rt.find("tools-component-helper-delete").is_some(),
            "{lang:?}"
        );
    }
}
