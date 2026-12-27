//! Connections & Ports drawer sections for:
//! - #35: Bundled `retty-net-helper` Auto status card, one-click SSH upload + explicit
//!   visible sudo install, retry, and health/build verification feedback.
//! - #39: Per-terminal real proxy state breakdown, mode-switch notice ("only applies to
//!   new terminals"), "New terminal" CTA, and the 8 standard proxy env var explanation.
//! - #40: Low-frequency host-aggregate shared network traffic counters and floating badge toggle.

use super::*;
use crate::config::Machine;
use crate::network_state::{
    HelperDeployStatus, NetBadgeKind, ResolvedTerminalNetwork, StaleReason, TerminalNetCapability,
    TerminalNetEntry, format_bytes, format_rate,
};

fn terminal_badge_visuals(
    ui: &Ui,
    resolved: &ResolvedTerminalNetwork,
) -> (&'static str, &'static str, rune::Color, bool) {
    match resolved.badge_kind() {
        NetBadgeKind::EbpfWorking => {
            let label = if resolved.capability == TerminalNetCapability::Ipv4Only {
                tr!(ui, "netState.ebpfWorkingV4")
            } else {
                tr!(ui, "netState.ebpfWorking")
            };
            ("●", label, ui.online, false)
        }
        NetBadgeKind::EnvWorking | NetBadgeKind::EnvDegraded => {
            ("●", tr!(ui, "netState.envWorking"), ui.online, false)
        }
        NetBadgeKind::NotShared => ("○", tr!(ui, "netState.notShared"), ui.muted, false),
        NetBadgeKind::StaleUpstream => ("■", tr!(ui, "netState.staleUpstream"), ui.danger, true),
        NetBadgeKind::Unknown => ("?", tr!(ui, "netState.unknown"), ui.faint, false),
    }
}

/// Status & one-click deploy/update card rendered inside Auto mode in Connections & Ports (#35).
pub(super) fn helper_status_card(ui: &Ui, state: &AppState, machine: &Machine, online: bool) -> El {
    let host = machine.id.clone();
    let status = state.helper_status(&host);
    let mut card = col()
        .key("tools-net-helper-card")
        .w_full()
        .px(10.)
        .py(8.)
        .gap(6.)
        .radius(7.)
        .fill(ui.raised)
        .border(1., ui.border);

    let (status_color, status_text, show_spinner, action_kind) =
        if !online || !machine.remote_daemon {
            (
                ui.muted,
                tr!(ui, "netHelper.connectFirst").to_owned(),
                false,
                None,
            )
        } else {
            match &status {
                HelperDeployStatus::Idle => (
                    ui.muted,
                    tr!(ui, "netHelper.probing").to_owned(),
                    false,
                    Some("recheck"),
                ),
                HelperDeployStatus::Probing => (
                    ui.accent,
                    tr!(ui, "netHelper.probing").to_owned(),
                    true,
                    None,
                ),
                HelperDeployStatus::UnsupportedPlatform => (
                    ui.muted,
                    tr!(ui, "netHelper.unsupported").to_owned(),
                    false,
                    None,
                ),
                HelperDeployStatus::Missing => (
                    ui.muted,
                    tr!(ui, "netHelper.missing").to_owned(),
                    false,
                    Some("install"),
                ),
                HelperDeployStatus::Outdated { running } => {
                    let mut msg = tr!(ui, "netHelper.outdated").to_owned();
                    if let Some(r) = running {
                        msg.push_str(&format!(" ({r})"));
                    }
                    (ui.warning, msg, false, Some("install"))
                }
                HelperDeployStatus::NewerIncompatible { running } => (
                    ui.warning,
                    format!("{} ({running})", tr!(ui, "netHelper.newer")),
                    false,
                    Some("recheck"),
                ),
                HelperDeployStatus::Staging => (
                    ui.accent,
                    tr!(ui, "netHelper.staging").to_owned(),
                    true,
                    None,
                ),
                HelperDeployStatus::AwaitingSudo { .. } => (
                    ui.accent,
                    tr!(ui, "netHelper.awaitingSudo").to_owned(),
                    true,
                    None,
                ),
                HelperDeployStatus::Verifying => (
                    ui.accent,
                    tr!(ui, "netHelper.verifying").to_owned(),
                    true,
                    None,
                ),
                HelperDeployStatus::Healthy { ipv6_ready, .. } => (
                    ui.online,
                    if *ipv6_ready {
                        tr!(ui, "netHelper.healthyDual").to_owned()
                    } else {
                        tr!(ui, "netHelper.healthyV4").to_owned()
                    },
                    false,
                    Some("recheck"),
                ),
                HelperDeployStatus::Failed { reason } => {
                    (ui.danger, reason.clone(), false, Some("retry"))
                }
            }
        };

    #[cfg_attr(not(unix), allow(unused_mut))]
    let mut head = row()
        .w_full()
        .center_y()
        .gap(6.)
        .child(if show_spinner {
            spinner(ui, 12., ui.accent)
        } else {
            dot(status_color)
        })
        .child(
            text(tr!(ui, "netHelper.title"))
                .font(label_font(11., 600.))
                .color(ui.foreground)
                .grow(1.),
        );

    #[cfg(unix)]
    match action_kind {
        Some("install") => {
            let h = host.clone();
            head = head.child(
                text_button(
                    ui,
                    "tools-net-helper-install",
                    tr!(ui, "netHelper.installBtn"),
                    true,
                    move |s, _| s.install_or_update_net_helper(&h),
                )
                .h(22.)
                .px(8.),
            );
        }
        Some("retry") => {
            let h = host.clone();
            head = head.child(
                text_button(
                    ui,
                    "tools-net-helper-retry",
                    tr!(ui, "netHelper.retryBtn"),
                    true,
                    move |s, _| s.install_or_update_net_helper(&h),
                )
                .h(22.)
                .px(8.),
            );
        }
        Some("recheck") => {
            let h = host.clone();
            head = head.child(
                text_button(
                    ui,
                    "tools-net-helper-recheck",
                    tr!(ui, "netHelper.recheckBtn"),
                    false,
                    move |s, _| s.probe_net_helper(&h),
                )
                .h(22.)
                .px(8.),
            );
        }
        _ => {}
    }
    #[cfg(not(unix))]
    let _ = action_kind;

    card = card.child(head).child(
        text(status_text)
            .key("tools-net-helper-status")
            .font(label_font(11., 450.))
            .color(status_color)
            .w_full()
            .wrap_anywhere(),
    );
    card
}

fn compact_terminal_row(ui: &Ui, entry: &TerminalNetEntry, show_inline_reason: bool) -> El {
    let (glyph, label, color, is_error) = terminal_badge_visuals(ui, &entry.resolved);
    let mut help_lines = vec![format!("{} · {}", entry.page_name, entry.title)];
    if !entry.detail.is_empty() {
        help_lines.push(entry.detail.clone());
    }
    let mut meta = vec![format!("{glyph} {label}")];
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
        .px(9.)
        .py(6.)
        .gap(2.)
        .radius(7.)
        .help(help)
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
                        .font(label_font(11.5, 550.))
                        .color(ui.foreground)
                        .nowrap()
                        .min_w(0.)
                        .grow(1.)
                        .truncate_fade(),
                )
                .child(
                    text(format!("{glyph} {label}"))
                        .font(label_font(10.5, 600.))
                        .color(color)
                        .nowrap(),
                ),
        );
    if show_inline_reason
        && entry.resolved.stale_reason.is_none()
        && let Some(reason) = &entry.resolved.reason
    {
        item = item.child(
            text(reason.clone())
                .font(label_font(10.5, 450.))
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
        StaleReason::HelperRestarted => tr!(ui, "netState.staleHelper"),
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
                        .font(label_font(11.5, 650.))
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
                    .h(22.)
                    .px(8.),
                ),
        )
        .child(
            text(hint_text)
                .key("tools-net-new-only-hint")
                .font(label_font(11., 450.))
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
            .font(label_font(10.5, 500.))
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
                .h(24.)
                .px(6.)
                .center_y()
                .gap(5.)
                .radius(6.)
                .on_press(move |s: &mut AppState| s.toggle_terminals_network_details(&toggle_host))
                .child(
                    text(toggle_label)
                        .font(label_font(10.5, 550.))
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
/// Hidden while completely idle so working proxies without active traffic add no clutter.
pub(super) fn traffic_section(ui: &Ui, state: &AppState, machine_id: &str) -> Option<El> {
    let (snap, rates) = state.host_traffic(machine_id)?;
    let has_activity = snap.total_conns > 0
        || snap.active_conns > 0
        || snap.tx_bytes > 0
        || snap.rx_bytes > 0
        || snap.last_error != retty_net::TrafficErrorKind::None;
    if !has_activity {
        return None;
    }

    let mut card = col()
        .key("tools-net-traffic")
        .w_full()
        .px(12.)
        .py(9.)
        .gap(4.)
        .radius(10.)
        .fill(ui.field_bg)
        .help(tr!(ui, "netTraffic.note"))
        .child(
            row()
                .w_full()
                .center_y()
                .gap(8.)
                .child(
                    text(tr!(ui, "netTraffic.title"))
                        .font(label_font(11.5, 650.))
                        .color(ui.foreground)
                        .min_w(0.)
                        .grow(1.)
                        .truncate_fade(),
                )
                .child(
                    text(format!(
                        "↑ {} · ↓ {}",
                        format_rate(rates.tx_bytes_per_sec),
                        format_rate(rates.rx_bytes_per_sec)
                    ))
                    .key("tools-net-traffic-rate")
                    .font(label_font(10.5, 550.).mono())
                    .color(ui.body)
                    .nowrap(),
                ),
        )
        .child(
            text(format!(
                "{}: ↑ {} · ↓ {}  ·  {}",
                tr!(ui, "netTraffic.total"),
                format_bytes(snap.tx_bytes),
                format_bytes(snap.rx_bytes),
                tr!(
                    ui,
                    "netTraffic.conns",
                    active = snap.active_conns,
                    total = snap.total_conns,
                    failed = snap.failed_conns
                )
            ))
            .key("tools-net-traffic-total")
            .font(label_font(10.5, 500.).mono())
            .color(ui.muted)
            .w_full()
            .wrap_anywhere(),
        );

    if snap.last_error != retty_net::TrafficErrorKind::None {
        card = card.child(
            text(tr!(
                ui,
                "netTraffic.lastError",
                kind = snap.last_error.as_code()
            ))
            .key("tools-net-traffic-error")
            .font(label_font(10.5, 550.).mono())
            .color(ui.warning),
        );
    }
    Some(card)
}
