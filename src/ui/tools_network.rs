//! Connections & Ports drawer sections for:
//! - #39: Per-terminal real proxy state breakdown, stale-proxy notice, and "New terminal" CTA.
//! - #40: Low-frequency host-aggregate shared network traffic counters.

use super::*;
use crate::config::Machine;
use crate::network_state::{
    NetBadgeKind, StaleReason, TerminalNetCapability, TerminalNetEntry, format_bytes, format_rate,
};

fn compact_terminal_row(ui: &Ui, entry: &TerminalNetEntry, show_inline_reason: bool) -> El {
    let proxy = ProxyIcon::from_badge(entry.resolved.badge_kind());
    let is_error = proxy.is_error();
    let color = proxy.color(ui);
    let label = proxy.label(ui);
    let mut help_lines = vec![format!("{} · {}", entry.page_name, entry.title)];
    if !entry.detail.is_empty() {
        help_lines.push(entry.detail.clone());
    }
    let detail = match proxy {
        ProxyIcon::Env => tr!(ui, "netState.envWorking"),
        ProxyIcon::Direct => tr!(ui, "netState.notShared"),
        _ => label,
    };
    let mut meta = vec![detail.to_owned()];
    if entry.resolved.capability == TerminalNetCapability::DualStack {
        meta.push(tr!(ui, "netState.capDualStack").to_owned());
    } else if entry.resolved.capability == TerminalNetCapability::Ipv4Only {
        meta.push(tr!(ui, "netState.capIpv4Only").to_owned());
    }
    if let Some(port) = entry.resolved.upstream_port {
        meta.push(format!("127.0.0.1:{port}"));
    }
    help_lines.push(meta.join(" · "));
    if let Some(reason) = &entry.resolved.reason {
        help_lines.push(reason.clone());
    }
    let help = help_lines.join("\n");

    let mut item = col()
        .key(format!("tools-net-term-{}", entry.id))
        .w_full()
        .px(10.)
        .py(8.)
        .gap(4.)
        .radius(8.)
        .help(help)
        .border(1., ui.hairline)
        .fill(if is_error {
            ui.danger.alpha(0.08)
        } else {
            ui.raised
        })
        .child(
            row()
                .w_full()
                .center_y()
                .gap(8.)
                .child(
                    text(format!("{} · {}", entry.page_name, entry.title))
                        .font(label_font(12.5, 550.))
                        .color(ui.foreground)
                        .nowrap()
                        .min_w(0.)
                        .grow(1.)
                        .truncate_fade(),
                )
                .child(
                    row()
                        .center_y()
                        .gap(5.)
                        .shrink_by(0.)
                        .child(proxy.render(ui, icon_size::INLINE))
                        .child(
                            text(label)
                                .font(label_font(12., 600.))
                                .color(color)
                                .nowrap(),
                        ),
                ),
        );
    if show_inline_reason
        && entry.resolved.stale_reason.is_none()
        && let Some(reason) = &entry.resolved.reason
    {
        item = item.child(
            text(reason.clone())
                .font(label_font(12., 450.))
                .color(if is_error { ui.danger } else { ui.muted })
                .w_full()
                .wrap_anywhere(),
        );
    }
    item
}

/// Concise stale-proxy alert card inside Connections & Ports (#39).
/// Hidden completely unless at least one terminal has a genuinely stale proxy binding.
pub(super) fn terminals_network_section(
    ui: &Ui,
    state: &AppState,
    machine: &Machine,
) -> Option<El> {
    let host = machine.id.clone();
    let summary = state.host_network_summary(&host);
    if summary.stale_upstream == 0 {
        return None;
    }

    let stale_kind = summary
        .items
        .iter()
        .find_map(|e| e.resolved.stale_reason)
        .unwrap_or(StaleReason::UpstreamChanged);
    let hint_text = match stale_kind {
        StaleReason::TunnelClosed => tr!(ui, "netState.staleClosed"),
        StaleReason::UpstreamChanged => tr!(ui, "netState.staleUpstreamChanged"),
    };
    let manually_expanded = state.net_ui.terminals_expanded.contains(&host);

    let new_host = host.clone();
    let mut notice = col()
        .key("tools-net-scope-notice")
        .w_full()
        .px(12.)
        .py(10.)
        .gap(6.)
        .radius(9.)
        .fill(ui.field_bg)
        .border(1., ui.danger.alpha(0.45))
        .child(
            row()
                .w_full()
                .center_y()
                .gap(6.)
                .child(
                    text(tr!(ui, "netState.terminalsTitle"))
                        .font(label_font(12.5, 650.))
                        .color(ui.foreground)
                        .min_w(0.)
                        .grow(1.)
                        .truncate_fade(),
                )
                .child(
                    text_button(
                        ui,
                        "tools-net-new-terminal",
                        tr!(ui, "netState.newTerminal"),
                        false,
                        move |s, _| s.new_terminal_for_host(&new_host),
                    )
                    .h(28.)
                    .px(10.),
                ),
        )
        .child(
            text(hint_text)
                .key("tools-net-new-only-hint")
                .font(label_font(12., 450.))
                .color(ui.danger)
                .w_full()
                .wrap_anywhere(),
        )
        .child(
            text(tr!(
                ui,
                "netState.summaryStale",
                count = summary.stale_upstream
            ))
            .key("tools-net-summary-counts")
            .font(label_font(12., 500.))
            .color(ui.muted)
            .w_full()
            .wrap_anywhere(),
        );

    let is_stale =
        |entry: &TerminalNetEntry| entry.resolved.badge_kind() == NetBadgeKind::StaleUpstream;
    let other_count = summary.items.iter().filter(|e| !is_stale(e)).count();

    for entry in summary
        .items
        .iter()
        .filter(|e| manually_expanded || is_stale(e))
    {
        notice = notice.child(compact_terminal_row(ui, entry, true));
    }

    if other_count > 0 {
        let toggle_host = host.clone();
        let toggle_label = if manually_expanded {
            tr!(ui, "netState.hideOtherTerminals").to_owned()
        } else {
            tr!(ui, "netState.showOtherTerminals", count = other_count)
        };
        notice = notice.child(
            button(ui, row())
                .key("tools-net-terminals-toggle")
                .role("button")
                .label(toggle_label.clone())
                .w_full()
                .h(28.)
                .px(6.)
                .center_y()
                .gap(5.)
                .radius(6.)
                .on_press(move |s: &mut AppState| s.toggle_terminals_network_details(&toggle_host))
                .child(
                    text(toggle_label)
                        .font(label_font(12., 550.))
                        .color(ui.muted)
                        .grow(1.),
                )
                .child(symbol(
                    if manually_expanded { &UP } else { &DOWN },
                    11.,
                    ui.muted,
                )),
        );
    }

    Some(notice)
}

/// Host-aggregate data-plane traffic statistics card inside Connections & Ports (#40).
/// Rendered inside the expandable Connection Details section with clean key-value rows
/// and atomic nowrap metrics so narrow popovers never clip titles or break words mid-token.
pub(super) fn traffic_section(ui: &Ui, state: &AppState, machine_id: &str) -> El {
    let Some((snap, rates)) = state.host_traffic(machine_id) else {
        return row()
            .key("tools-net-traffic-idle")
            .w_full()
            .px(13.)
            .py(10.)
            .center_y()
            .gap(8.)
            .radius(10.)
            .fill(ui.field_bg)
            .border(1., ui.hairline)
            .help(tr!(ui, "netTraffic.note"))
            .child(
                text(tr!(ui, "netTraffic.title"))
                    .font(label_font(12.5, 600.))
                    .color(ui.body)
                    .nowrap(),
            )
            .child(el().grow(1.))
            .child(
                text(tr!(ui, "netTraffic.idle"))
                    .font(label_font(12., 450.))
                    .color(ui.muted)
                    .nowrap(),
            );
    };
    let has_activity = snap.total_conns > 0
        || snap.active_conns > 0
        || snap.tx_bytes > 0
        || snap.rx_bytes > 0
        || snap.last_error != retty_net::TrafficErrorKind::None;
    if !has_activity {
        return row()
            .key("tools-net-traffic-idle")
            .w_full()
            .px(13.)
            .py(10.)
            .center_y()
            .gap(8.)
            .radius(10.)
            .fill(ui.field_bg)
            .border(1., ui.hairline)
            .help(tr!(ui, "netTraffic.note"))
            .child(
                text(tr!(ui, "netTraffic.title"))
                    .font(label_font(12.5, 600.))
                    .color(ui.body)
                    .nowrap(),
            )
            .child(el().grow(1.))
            .child(
                text(tr!(ui, "netTraffic.idle"))
                    .font(label_font(12., 450.))
                    .color(ui.muted)
                    .nowrap(),
            );
    }

    let header = row()
        .w_full()
        .center_y()
        .gap(8.)
        .flex_wrap()
        .child(
            text(tr!(ui, "netTraffic.title"))
                .font(label_font(13., 600.))
                .color(ui.foreground)
                .nowrap(),
        )
        .child(el().grow(1.))
        .child(
            text(format!(
                "↑ {} · ↓ {}",
                format_rate(rates.tx_bytes_per_sec),
                format_rate(rates.rx_bytes_per_sec)
            ))
            .key("tools-net-traffic-rate")
            .font(label_font(12., 550.).mono())
            .color(ui.body)
            .nowrap(),
        );

    let totals_row = row()
        .w_full()
        .center_y()
        .gap(8.)
        .flex_wrap()
        .child(
            text(tr!(ui, "netTraffic.total"))
                .font(label_font(12., 500.))
                .color(ui.muted)
                .nowrap(),
        )
        .child(el().grow(1.))
        .child(
            text(format!(
                "↑ {} · ↓ {}",
                format_bytes(snap.tx_bytes),
                format_bytes(snap.rx_bytes)
            ))
            .key("tools-net-traffic-total")
            .font(label_font(12., 500.).mono())
            .color(ui.foreground)
            .nowrap(),
        );

    let conn_metrics = row()
        .center_y()
        .gap(10.)
        .flex_wrap()
        .child(
            text(tr!(ui, "netTraffic.active", count = snap.active_conns))
                .font(label_font(12., 500.))
                .color(if snap.active_conns > 0 {
                    ui.online
                } else {
                    ui.muted
                })
                .nowrap(),
        )
        .child(
            text(tr!(ui, "netTraffic.totalCount", count = snap.total_conns))
                .font(label_font(12., 500.))
                .color(ui.body)
                .nowrap(),
        )
        .child(
            text(tr!(ui, "netTraffic.failedCount", count = snap.failed_conns))
                .font(label_font(12., 500.))
                .color(if snap.failed_conns > 0 {
                    ui.danger
                } else {
                    ui.muted
                })
                .nowrap(),
        );

    let conns_row = row()
        .w_full()
        .center_y()
        .gap(8.)
        .flex_wrap()
        .child(
            text(tr!(ui, "netTraffic.connections"))
                .font(label_font(12., 500.))
                .color(ui.muted)
                .nowrap(),
        )
        .child(el().grow(1.))
        .child(conn_metrics);

    let mut card = col()
        .key("tools-net-traffic")
        .w_full()
        .px(13.)
        .py(11.)
        .gap(8.)
        .radius(10.)
        .fill(ui.field_bg)
        .border(1., ui.hairline)
        .help(tr!(ui, "netTraffic.note"))
        .child(header)
        .child(el().w_full().h(1.).fill(ui.hairline))
        .child(totals_row)
        .child(conns_row);

    if snap.last_error != retty_net::TrafficErrorKind::None {
        card = card.child(
            row()
                .w_full()
                .center_y()
                .gap(6.)
                .pt(2.)
                .child(symbol(&ALERT, 13., ui.warning).shrink_by(0.))
                .child(
                    text(tr!(
                        ui,
                        "netTraffic.lastError",
                        kind = snap.last_error.as_code()
                    ))
                    .key("tools-net-traffic-error")
                    .font(label_font(12., 550.))
                    .color(ui.warning)
                    .min_w(0.)
                    .grow(1.)
                    .wrap_anywhere(),
                ),
        );
    }
    card
}

#[cfg(unix)]
fn component_delete_button(
    ui: &Ui,
    key: &'static str,
    label: &str,
    on_press: impl Fn(&mut AppState) + 'static,
) -> El {
    button(ui, row())
        .key(key)
        .role("button")
        .label(label.to_owned())
        .h(26.)
        .px(8.)
        .gap(4.)
        .center_y()
        .radius(6.)
        .fill(ui.danger.alpha(0.08))
        .hover(ui.danger.alpha(0.16))
        .border(1., ui.danger.alpha(0.28))
        .on_press(move |s: &mut AppState| on_press(s))
        .child(symbol(&TRASH, 12., ui.danger))
        .child(
            text(label.to_owned())
                .font(label_font(11.5, 560.))
                .color(ui.danger)
                .nowrap(),
        )
}

#[allow(clippy::too_many_arguments)]
fn component_card(
    ui: &Ui,
    key: &'static str,
    title: &str,
    status_label: &str,
    status_color: rune::Color,
    busy: bool,
    report_lines: Vec<String>,
    buttons: Vec<El>,
) -> El {
    let mut head = row()
        .key(format!("{key}-head"))
        .w_full()
        .min_w(0.)
        .flex_wrap()
        .center_y()
        .gap(6.)
        .child(
            row()
                .key(format!("{key}-title"))
                .min_w(0.)
                .grow(1.)
                .center_y()
                .gap(6.)
                .child(if busy {
                    spinner(ui, 12., status_color)
                } else {
                    dot(status_color)
                })
                .child(
                    text(title.to_owned())
                        .font(label_font(12.5, 610.))
                        .color(ui.foreground)
                        .min_w(0.)
                        .shrink()
                        .wrap_anywhere(),
                )
                .child(
                    text(status_label.to_owned())
                        .key(format!("{key}-status"))
                        .font(label_font(11.5, 580.))
                        .color(status_color)
                        .nowrap(),
                ),
        );
    for btn in buttons {
        head = head.child(btn);
    }
    let mut card = col()
        .key(key)
        .w_full()
        .px(11.)
        .py(9.)
        .gap(5.)
        .radius(8.)
        .fill(ui.raised)
        .border(1., ui.border)
        .child(head);
    for (idx, line) in report_lines.into_iter().enumerate() {
        card = card.child(
            text(line)
                .key(format!("{key}-line-{idx}"))
                .font(label_font(11.5, 450.))
                .color(ui.muted)
                .w_full()
                .wrap_anywhere(),
        );
    }
    card
}

/// Minimalist session-centered remote hosting summary for the main Machine Card:
/// shows hosting state & active session count (plus active relay or upgrade CTA only when relevant).
/// Low-level protocol/PID/platform/PTY/CLI diagnostics and reinstall/remove controls live in Details.
pub(super) fn remote_hosting_summary(
    ui: &Ui,
    state: &AppState,
    machine: &Machine,
    online: bool,
) -> El {
    let host = machine.id.clone();
    let report = state.remote_components_report(&host);
    let summary = state.daemon_summary(&host);
    #[cfg(unix)]
    let detached = state.host_phase(&host) == crate::core::host_lifecycle::HostPhase::Detached;
    #[cfg(not(unix))]
    let detached = false;

    let (title, status_label, status_color, busy, upgrade_cta, extra_hint) =
        if !machine.remote_daemon {
            (
                tr!(ui, "hosting.plainSsh").to_owned(),
                tr!(ui, "components.statusPlainSsh"),
                ui.muted,
                false,
                false,
                None,
            )
        } else if report.uninstalling_daemon {
            (
                tr!(ui, "hosting.removing").to_owned(),
                tr!(ui, "components.statusRemoving"),
                ui.accent,
                true,
                false,
                None,
            )
        } else if let Some(s) = summary.as_ref() {
            let sessions = report.sessions_count.unwrap_or(s.sessions);
            let daemon_busy = s.upgrading || report.daemon_busy;
            let no_payload = (!s.up_to_date && !s.has_payload)
                .then(|| tr!(ui, "daemon.noPayload", platform = s.platform));
            let title = tr!(ui, "hosting.sessions", count = sessions);
            if daemon_busy {
                (
                    title,
                    tr!(ui, "components.statusReinstalling"),
                    ui.accent,
                    true,
                    false,
                    no_payload,
                )
            } else if s.up_to_date {
                (
                    title,
                    tr!(ui, "components.statusRunning"),
                    ui.online,
                    false,
                    false,
                    no_payload,
                )
            } else {
                (
                    title,
                    tr!(ui, "components.statusOutdated"),
                    ui.warning,
                    false,
                    s.has_payload,
                    no_payload,
                )
            }
        } else if detached {
            (
                tr!(ui, "hosting.detached").to_owned(),
                tr!(ui, "components.statusDetached"),
                ui.accent,
                false,
                false,
                Some(tr!(ui, "components.detachedHint").to_owned()),
            )
        } else {
            (
                tr!(ui, "hosting.offline").to_owned(),
                tr!(ui, "components.statusDisconnected"),
                ui.faint,
                false,
                false,
                None,
            )
        };

    let mut head = row()
        .w_full()
        .min_w(0.)
        .center_y()
        .gap(7.)
        .child(if busy {
            spinner(ui, 12., status_color)
        } else {
            dot(status_color)
        })
        .child(
            text(title)
                .key("tools-remote-hosting-title")
                .font(label_font(13., 610.))
                .color(ui.foreground)
                .min_w(0.)
                .grow(1.)
                .truncate_fade(),
        );

    #[cfg(unix)]
    if upgrade_cta {
        let h = host.clone();
        head = head.child(
            text_button(
                ui,
                "tools-hosting-upgrade",
                tr!(ui, "daemon.upgradeNow"),
                true,
                move |s, _| s.upgrade_daemon(&h),
            )
            .h(26.)
            .px(9.),
        );
    } else {
        head = head.child(
            text(status_label)
                .font(label_font(11.5, 560.))
                .color(status_color)
                .nowrap(),
        );
    }
    #[cfg(not(unix))]
    {
        let _ = upgrade_cta;
        head = head.child(
            text(status_label)
                .font(label_font(11.5, 560.))
                .color(status_color)
                .nowrap(),
        );
    }

    let mut card = col()
        .key("tools-remote-hosting")
        .w_full()
        .px(11.)
        .py(9.)
        .gap(6.)
        .radius(9.)
        .fill(ui.raised)
        .border(1., ui.border)
        .child(head);

    // Only surface active Relay — hide idle/disabled capabilities.
    if online
        && machine.remote_daemon
        && let Some(relay) = &report.relay
    {
        let relay_text = if relay.server_listen.is_some() {
            Some(tr!(ui, "hosting.relayHub", peers = relay.online_peers))
        } else if relay.agents_total > 0 {
            Some(tr!(
                ui,
                "hosting.relayAgents",
                connected = relay.agents_connected,
                total = relay.agents_total
            ))
        } else {
            None
        };
        if let Some(label) = relay_text {
            card = card.child(
                row()
                    .key("tools-hosting-relay")
                    .w_full()
                    .center_y()
                    .gap(6.)
                    .child(symbol(&BLIND_RELAY, icon_size::INLINE, ui.accent).shrink_by(0.))
                    .child(
                        text(label)
                            .font(label_font(11.8, 500.))
                            .color(ui.muted)
                            .min_w(0.)
                            .grow(1.)
                            .truncate_fade(),
                    ),
            );
        }
    }

    if let Some(hint) = extra_hint {
        card = card.child(
            text(hint)
                .font(label_font(11.5, 450.))
                .color(ui.muted)
                .w_full()
                .wrap_anywhere(),
        );
    }

    if let Some(error) = &report.error {
        card = card.child(super::error_strip::inline(
            ui,
            "tools-hosting-error",
            error,
            Some("tools-hosting-error-copy".to_owned()),
        ));
    }

    card
}

/// Live cloud components report and lifecycle controls inside the Machine Card Details drawer:
/// shows `retty-daemon` (with protocol/PID/platform/PTY/CLI/Skill/Relay),
/// supporting status reporting, reinstall/update, and confirmed uninstall/removal.
pub(super) fn remote_components_section(
    ui: &Ui,
    state: &AppState,
    machine: &Machine,
    online: bool,
) -> El {
    let host = machine.id.clone();
    let report = state.remote_components_report(&host);

    let mut head = row()
        .key("tools-remote-components-head")
        .w_full()
        .center_y()
        .gap(8.)
        .child(symbol(&SERVER, icon_size::CONTROL, ui.muted))
        .child(
            text(tr!(ui, "components.title"))
                .font(label_font(13., 610.))
                .color(ui.foreground)
                .min_w(0.)
                .grow(1.),
        );
    if online && machine.remote_daemon {
        if report.probing {
            head = head.child(spinner(ui, 13., ui.accent));
        } else {
            let refresh_host = host.clone();
            head = head.child(
                glyph_button(
                    ui,
                    "tools-components-refresh",
                    tr!(ui, "components.refresh"),
                    &REFRESH,
                    move |s, _| s.refresh_remote_components(&refresh_host),
                )
                .size(26., 26.),
            );
        }
    }

    let daemon_card = {
        let buttons = Vec::new();
        #[cfg(unix)]
        let mut buttons = buttons;
        let (status_label, status_color, busy, lines) = if !machine.remote_daemon {
            (
                tr!(ui, "components.statusPlainSsh"),
                ui.muted,
                false,
                vec![tr!(ui, "components.plainSshHint").to_owned()],
            )
        } else if report.uninstalling_daemon {
            (
                tr!(ui, "components.statusRemoving"),
                ui.accent,
                true,
                Vec::new(),
            )
        } else if let Some(summary) = state.daemon_summary(&host) {
            let sessions = report.sessions_count.unwrap_or(summary.sessions);
            let pty_cap = if summary.protocol >= 20 {
                tr!(ui, "components.capMuxHolder")
            } else if summary.protocol >= 7 {
                tr!(ui, "components.capHolder")
            } else {
                tr!(ui, "components.capBasicPty")
            };
            let mut lines = vec![tr!(
                ui,
                "components.daemonReport",
                protocol = summary.protocol,
                pid = summary.pid,
                platform = summary.platform,
                sessions = sessions
            )];
            if report.probed {
                let cli = if report.cli_ready {
                    tr!(ui, "components.readyYes")
                } else {
                    tr!(ui, "components.readyNo")
                };
                let skill = if report.skill_ready {
                    tr!(ui, "components.readyYes")
                } else {
                    tr!(ui, "components.readyNo")
                };
                let relay = match &report.relay {
                    Some(r) if r.server_listen.is_some() => tr!(
                        ui,
                        "components.relayActive",
                        listen = r.server_listen.as_deref().unwrap_or(""),
                        peers = r.online_peers
                    ),
                    Some(r) if r.agents_total > 0 => tr!(
                        ui,
                        "components.relayAgentOnly",
                        connected = r.agents_connected,
                        total = r.agents_total
                    ),
                    _ => tr!(ui, "components.relayOff").to_owned(),
                };
                lines.push(tr!(
                    ui,
                    "components.daemonExtras",
                    pty = pty_cap,
                    cli = cli,
                    skill = skill,
                    relay = relay
                ));
            } else {
                lines.push(tr!(ui, "components.daemonCapabilitiesOnly", pty = pty_cap));
            }
            if !summary.up_to_date && !summary.has_payload {
                lines.push(tr!(ui, "daemon.noPayload", platform = summary.platform));
            }
            let daemon_busy = summary.upgrading || report.daemon_busy;
            #[cfg(unix)]
            {
                if summary.has_payload && !daemon_busy {
                    let h = host.clone();
                    let up_to_date = summary.up_to_date;
                    let label = if up_to_date {
                        tr!(ui, "components.reinstall")
                    } else {
                        tr!(ui, "daemon.upgradeNow")
                    };
                    buttons.push(
                        text_button(
                            ui,
                            "tools-component-daemon-reinstall",
                            label,
                            !up_to_date,
                            move |s, _| {
                                if up_to_date {
                                    s.reinstall_daemon(&h);
                                } else {
                                    s.upgrade_daemon(&h);
                                }
                            },
                        )
                        .h(26.)
                        .px(9.),
                    );
                }
                if !daemon_busy {
                    let h = host.clone();
                    buttons.push(component_delete_button(
                        ui,
                        "tools-component-daemon-delete",
                        tr!(ui, "components.delete"),
                        move |s| s.request_uninstall_remote_daemon(&h),
                    ));
                }
            }
            if daemon_busy {
                (
                    tr!(ui, "components.statusReinstalling"),
                    ui.accent,
                    true,
                    lines,
                )
            } else if summary.up_to_date {
                (tr!(ui, "components.statusRunning"), ui.online, false, lines)
            } else {
                (
                    tr!(ui, "components.statusOutdated"),
                    ui.warning,
                    false,
                    lines,
                )
            }
        } else {
            #[cfg(unix)]
            let detached =
                state.host_phase(&host) == crate::core::host_lifecycle::HostPhase::Detached;
            #[cfg(not(unix))]
            let detached = false;
            #[cfg(unix)]
            {
                let h = host.clone();
                buttons.push(component_delete_button(
                    ui,
                    "tools-component-daemon-delete",
                    tr!(ui, "components.delete"),
                    move |s| s.request_uninstall_remote_daemon(&h),
                ));
            }
            if detached {
                (
                    tr!(ui, "components.statusDetached"),
                    ui.accent,
                    false,
                    vec![tr!(ui, "components.detachedHint").to_owned()],
                )
            } else {
                (
                    tr!(ui, "components.statusDisconnected"),
                    ui.faint,
                    false,
                    vec![tr!(ui, "components.offlineHint").to_owned()],
                )
            }
        };
        component_card(
            ui,
            "tools-component-daemon",
            tr!(ui, "components.daemonName"),
            status_label,
            status_color,
            busy,
            lines,
            buttons,
        )
    };

    let mut section = col()
        .key("tools-remote-components")
        .w_full()
        .gap(8.)
        .child(head)
        .child(daemon_card);

    if let Some(error) = &report.error {
        section = section.child(super::error_strip::inline(
            ui,
            "tools-components-error",
            error,
            Some("tools-components-error-copy".to_owned()),
        ));
    }
    section
}
