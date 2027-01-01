use super::*;
use crate::latency::HISTORY_LIMIT;

fn forward_label(ui: &Ui, mapping: &retty_net::forward::Mapping) -> String {
    let host = &mapping.remote_host;
    let remote = if host.contains(':') {
        format!("[{host}]:{}", mapping.remote_port)
    } else {
        format!("{host}:{}", mapping.remote_port)
    };
    tr!(
        ui,
        "sidebar.forward",
        local = mapping.local_port,
        remote = remote
    )
}

fn forward_remote_addr(mapping: &retty_net::forward::Mapping) -> String {
    let host = &mapping.remote_host;
    if host.contains(':') {
        format!("[{host}]:{}", mapping.remote_port)
    } else {
        format!("{host}:{}", mapping.remote_port)
    }
}

fn forward_card(ui: &Ui, state: &AppState, mapping: &retty_net::forward::Mapping) -> El {
    let (id, port) = (mapping.id, mapping.local_port);
    let has_error = mapping.last_error.is_some();
    let is_active = mapping.active_connections > 0;
    let remote = forward_remote_addr(mapping);
    let full_route_help = forward_label(ui, mapping);
    let link = state
        .forward_urls
        .get(&id)
        .cloned()
        .unwrap_or_else(|| format!("http://127.0.0.1:{port}/"));
    let copy_link = link.clone();

    let (dot_color, dot_halo) = if has_error {
        (ui.danger, Some(ui.danger.alpha(0.20)))
    } else if is_active {
        (ui.online, Some(ui.online.alpha(0.18)))
    } else {
        (ui.faint.alpha(0.75), None)
    };
    let mut status_dot = row().size(14., 14.).center().shrink_by(0.);
    if let Some(halo) = dot_halo {
        status_dot = status_dot.radius(7.).fill(halo);
    }
    status_dot = status_dot.child(el().size(7., 7.).radius(3.5).fill(dot_color));

    let port_pill = row()
        .h(22.)
        .px(7.)
        .center_y()
        .shrink_by(0.)
        .radius(5.)
        .fill(if has_error {
            ui.danger.alpha(if ui.dark { 0.14 } else { 0.10 })
        } else if is_active {
            ui.online.alpha(if ui.dark { 0.13 } else { 0.10 })
        } else {
            ui.raised
        })
        .border(
            1.,
            if has_error {
                ui.danger.alpha(0.32)
            } else if is_active {
                ui.online.alpha(0.26)
            } else {
                ui.hairline
            },
        )
        .child(
            text(format!(":{port}"))
                .font(label_font(12.5, 650.).mono())
                .color(if has_error { ui.danger } else { ui.foreground })
                .nowrap(),
        );

    let close_btn = button(ui, row())
        .key(format!("forward-close-{id}"))
        .role("button")
        .label(tr!(ui, "terminal.dismiss"))
        .help(tr!(ui, "terminal.dismiss"))
        .size(26., 26.)
        .center()
        .radius(6.)
        .hover(ui.danger.alpha(0.14))
        .on_press(move |s: &mut AppState| {
            s.forwards.close(id);
            s.forward_urls.remove(&id);
        })
        .child(symbol(&CLOSE, 13.5, ui.muted));

    let header_row = row()
        .w_full()
        .center_y()
        .gap(7.)
        .child(status_dot)
        .child(
            row()
                .min_w(0.)
                .grow(1.)
                .center_y()
                .gap(6.)
                .help(full_route_help)
                .child(port_pill)
                .child(
                    text("→")
                        .font(label_font(12., 500.))
                        .color(ui.faint)
                        .nowrap(),
                )
                .child(
                    text(remote)
                        .font(label_font(12.5, 500.).mono())
                        .color(ui.body)
                        .min_w(0.)
                        .grow(1.)
                        .truncate_fade(),
                ),
        )
        .child(
            row()
                .shrink_by(0.)
                .center_y()
                .gap(2.)
                .child(
                    glyph_button(
                        ui,
                        format!("forward-open-{id}"),
                        tr!(ui, "file.open"),
                        &OPEN,
                        move |s: &mut AppState, tx: &mut Tx| {
                            if let Err(e) = tx.open_url(&link) {
                                s.warn(tr!("tools.openError", error = format_args!("{e:?}")));
                            }
                        },
                    )
                    .size(26., 26.),
                )
                .child(
                    glyph_button(
                        ui,
                        format!("forward-copy-{id}"),
                        tr!(ui, "tools.copy"),
                        &COPY,
                        move |s, tx| {
                            tx.copy(copy_link.clone());
                            s.acknowledge(tr!("tools.copied"));
                        },
                    )
                    .size(26., 26.),
                )
                .child(close_btn),
        );

    let stats_tooltip = format!(
        "{} · {} · ↑ {} · ↓ {} · {}",
        tr!(
            ui,
            "netTraffic.totalCount",
            count = mapping.total_connections
        ),
        tr!(
            ui,
            "netTraffic.failedCount",
            count = mapping.failed_connections
        ),
        crate::network_state::format_bytes(mapping.tx_bytes),
        crate::network_state::format_bytes(mapping.rx_bytes),
        idle_label(ui, mapping.last_used.elapsed().as_secs()),
    );
    let (primary_status, primary_color) = if is_active {
        (
            tr!(
                ui,
                "tools.forwardActive",
                count = mapping.active_connections
            ),
            ui.online,
        )
    } else if has_error {
        (tr!(ui, "tools.forwardErrorBadge").to_owned(), ui.danger)
    } else {
        (tr!(ui, "tools.forwardIdle").to_owned(), ui.muted)
    };
    let mut meta_row = row()
        .key(format!("forward-traffic-{id}"))
        .w_full()
        .pl(21.)
        .center_y()
        .gap(8.)
        .flex_wrap()
        .help(stats_tooltip)
        .child(
            text(primary_status)
                .font(label_font(
                    12.,
                    if has_error || is_active { 560. } else { 480. },
                ))
                .color(primary_color)
                .nowrap(),
        );
    if mapping.tx_bytes > 0 || mapping.rx_bytes > 0 {
        meta_row = meta_row.child(
            text(format!(
                "↑ {} · ↓ {}",
                crate::network_state::format_bytes(mapping.tx_bytes),
                crate::network_state::format_bytes(mapping.rx_bytes)
            ))
            .font(label_font(12., 480.).mono())
            .color(ui.muted)
            .nowrap(),
        );
    }
    if mapping.failed_connections > 0 {
        meta_row = meta_row.child(
            text(tr!(
                ui,
                "netTraffic.failedCount",
                count = mapping.failed_connections
            ))
            .font(label_font(12., 540.))
            .color(ui.danger)
            .nowrap(),
        );
    }

    let mut card = col()
        .key(format!("forward-{id}"))
        .w_full()
        .gap(7.)
        .px(12.)
        .py(10.)
        .radius(10.)
        .fill(ui.field_bg)
        .border(
            1.,
            if has_error {
                ui.danger.alpha(if ui.dark { 0.36 } else { 0.32 })
            } else {
                ui.hairline
            },
        )
        .child(header_row)
        .child(meta_row);

    if let Some(error) = &mapping.last_error {
        card = card.child(super::error_strip::inline(
            ui,
            format!("forward-error-{id}"),
            error,
            Some(format!("forward-error-copy-{id}")),
        ));
    }
    card
}

fn idle_label(ui: &Ui, seconds: u64) -> String {
    match seconds {
        0..=59 => tr!(ui, "tools.recent").to_owned(),
        60..=3599 => tr!(ui, "tools.minutes", minutes = seconds / 60),
        _ => tr!(ui, "tools.hours", hours = seconds / 3600),
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
struct HistoryMark {
    rect: [f32; 4],
    reading: crate::latency::Reading,
}

fn history_marks(
    history: &[crate::latency::Observation],
    width: f32,
    height: f32,
) -> Vec<HistoryMark> {
    use crate::latency::Reading;
    let count = history.len();
    let slot = width / HISTORY_LIMIT as f32;
    let start = width - count as f32 * slot;
    let plot_height = height - 12.;
    let maximum = history
        .iter()
        .filter_map(|sample| match sample.reading {
            Reading::Timed(duration) => Some(duration.as_secs_f64()),
            _ => None,
        })
        .fold(0_f64, f64::max);
    history
        .iter()
        .enumerate()
        .filter_map(|(index, sample)| {
            let center = start + (index as f32 + 0.5) * slot;
            let rect = match sample.reading {
                Reading::Timed(duration) => {
                    let bar_width = (slot - 2.).clamp(2., 8.);
                    let bar_height = if maximum > 0. {
                        ((duration.as_secs_f64() / maximum) as f32 * plot_height)
                            .clamp(2., plot_height)
                    } else {
                        2.
                    };
                    [
                        center - bar_width / 2.,
                        height - 8. - bar_height,
                        bar_width,
                        bar_height,
                    ]
                }
                Reading::TimedOut | Reading::Unreachable | Reading::Unknown => {
                    // A failure tick is not a zero-height RTT bar.
                    [center - 2., height - 5., 4., 3.]
                }
                Reading::Pending => return None,
            };
            Some(HistoryMark {
                rect,
                reading: sample.reading,
            })
        })
        .collect()
}

fn latency_range_bounds(
    history: &[crate::latency::Observation],
) -> Option<(
    std::time::Duration,
    std::time::Duration,
    std::time::Duration,
)> {
    use crate::latency::Reading;
    let mut min = None::<std::time::Duration>;
    let mut max = None::<std::time::Duration>;
    let mut sum = std::time::Duration::ZERO;
    let mut count = 0u32;
    for sample in history {
        if let Reading::Timed(duration) = sample.reading {
            min = Some(min.map_or(duration, |m| m.min(duration)));
            max = Some(max.map_or(duration, |m| m.max(duration)));
            sum += duration;
            count += 1;
        }
    }
    if let (Some(min), Some(max)) = (min, max)
        && count > 1
    {
        Some((min, sum / count, max))
    } else {
        None
    }
}

fn latency_summary(ui: &Ui, history: &[crate::latency::Observation]) -> String {
    if let Some((min, avg, max)) = latency_range_bounds(history) {
        tr!(
            ui,
            "latency.range",
            min = latency_duration(min),
            avg = latency_duration(avg),
            max = latency_duration(max)
        )
    } else {
        tr!(ui, "latency.history").to_owned()
    }
}

fn latency_summary_row(ui: &Ui, history: &[crate::latency::Observation]) -> El {
    if let Some((min, avg, max)) = latency_range_bounds(history) {
        row()
            .w_full()
            .center_y()
            .gap(12.)
            .flex_wrap()
            .child(
                text(tr!(ui, "latency.min", value = latency_duration(min)))
                    .font(label_font(12., 450.))
                    .color(ui.muted)
                    .nowrap(),
            )
            .child(
                text(tr!(ui, "latency.avg", value = latency_duration(avg)))
                    .font(label_font(12., 450.))
                    .color(ui.muted)
                    .nowrap(),
            )
            .child(
                text(tr!(ui, "latency.max", value = latency_duration(max)))
                    .font(label_font(12., 450.))
                    .color(ui.muted)
                    .nowrap(),
            )
    } else {
        text(tr!(ui, "latency.history"))
            .font(label_font(12., 450.))
            .color(ui.muted)
            .w_full()
    }
}

fn latency_history(ui: &Ui, snapshot: &crate::latency::Snapshot) -> Option<(El, String)> {
    use crate::latency::Reading;
    if snapshot.history.is_empty() {
        return None;
    }
    let summary = latency_summary(ui, &snapshot.history);
    let history = snapshot.history.clone();
    let padding = HISTORY_LIMIT.saturating_sub(history.len());
    let mut overlay = row()
        .key("latency-history-slots")
        .absolute(0., 0.)
        .w_full()
        .h_full();
    if padding > 0 {
        overlay = overlay.child(
            el().key("latency-bar-pad")
                .flex_basis(0.)
                .grow(padding as f32)
                .h_full()
                .help(summary.clone()),
        );
    }
    for (index, sample) in snapshot.history.iter().enumerate() {
        let value = match sample.reading {
            Reading::Timed(duration) => latency_duration(duration),
            Reading::TimedOut => tr!(ui, "latency.timeout").to_owned(),
            Reading::Unreachable => tr!(ui, "latency.unreachable").to_owned(),
            Reading::Unknown => tr!(ui, "latency.unknown").to_owned(),
            Reading::Pending => tr!(ui, "latency.pending").to_owned(),
        };
        let tip = format!("#{}  ·  {value}\n{summary}", index + 1);
        overlay = overlay.child(
            el().key(format!("latency-bar-{index}"))
                .flex_basis(0.)
                .grow(1.)
                .h_full()
                .radius(3.)
                .hover(ui.foreground.alpha(0.10))
                .help(tip),
        );
    }
    let accent = ui.online;
    let warning = ui.warning;
    let danger = ui.danger;
    let faint = ui.faint;
    let baseline = ui.hairline;
    let surface = ui.panel_bg;
    Some((
        el().key("latency-history")
            .role("img")
            .label(tr!(ui, "latency.history"))
            .w_full()
            .h(if ui.panel.short { 34. } else { 60. })
            .fill(surface)
            .radius(6.)
            .shape_with(move |[width, height], _| {
                let floor = height - 7.;
                let mut shape = rune::Shape::new().rect([0., floor, width, 1.], baseline);
                for i in 0..(width / 8.) as usize {
                    shape = shape.rect([i as f32 * 8., floor * 0.5, 3., 1.], baseline);
                }
                let mut previous: Option<[f32; 2]> = None;
                for mark in history_marks(&history, width, height) {
                    if matches!(mark.reading, Reading::Timed(_)) {
                        let [x, y, w, _] = mark.rect;
                        let point = [x + w * 0.5, y];
                        if let Some([px, py]) = previous {
                            shape = shape
                                .fill(
                                    vec![[px, floor], [px, py], point, [point[0], floor]],
                                    accent.alpha(0.1),
                                )
                                .stroke(vec![[px, py], point], 1.65, accent);
                        } else {
                            shape = shape.rounded_rect([point[0] - 2., y - 2., 4., 4.], 2., accent);
                        }
                        previous = Some(point);
                    } else {
                        previous = None;
                        let tint = match mark.reading {
                            Reading::TimedOut => warning,
                            Reading::Unreachable => danger,
                            _ => faint,
                        };
                        shape = shape.rect(mark.rect, tint);
                    }
                }
                if let Some([x, y]) = previous {
                    shape = shape
                        .rounded_rect([x - 4., y - 4., 8., 8.], 4., surface)
                        .rounded_rect([x - 3., y - 3., 6., 6.], 3., accent);
                }
                shape
            })
            .child(overlay),
        summary,
    ))
}

fn latency_badge_info(
    ui: &Ui,
    endpoint: &crate::latency::Endpoint,
    snapshot: &crate::latency::Snapshot,
) -> (String, rune::Color, String, Option<String>) {
    use crate::latency::{Endpoint, Reading, Service};
    let (value, color) = match snapshot.reading {
        Reading::Timed(duration) => (
            latency_duration(duration),
            if snapshot.service == Service::Other {
                ui.warning
            } else {
                terminal_latency_color(ui, duration)
            },
        ),
        Reading::Pending => ("…".to_owned(), ui.faint),
        Reading::TimedOut => (tr!(ui, "latency.timeout").to_owned(), ui.danger),
        Reading::Unreachable => (tr!(ui, "latency.unreachable").to_owned(), ui.danger),
        Reading::Unknown => (tr!(ui, "latency.unknown").to_owned(), ui.faint),
    };
    let stats = snapshot.statistics;
    let service = match (endpoint, snapshot.service) {
        (Endpoint::Ssh(..) | Endpoint::Direct(..), Service::Ssh) => tr!(ui, "latency.sshService"),
        (Endpoint::Ssh(..) | Endpoint::Direct(..), Service::Other) => tr!(ui, "latency.nonSsh"),
        #[cfg(unix)]
        (Endpoint::Tunnel(_), Service::Tunnel) => tr!(ui, "latency.tunnelService"),
        (Endpoint::Relay { .. }, Service::Ssh) => tr!(ui, "latency.relayService"),
        _ => tr!(ui, "latency.unknown"),
    };
    let mut tooltip = vec![format!("{service} · {value}")];
    if let Some(jitter) = stats.jitter {
        tooltip.push(format!(
            "{}: {}",
            tr!(ui, "latency.jitter"),
            latency_duration(jitter)
        ));
    }
    if stats.sample_count > 0 {
        let rate = stats.timeout_rate.map_or(0., |r| (r * 100.).round());
        tooltip.push(format!(
            "{}: {}% ({}/{})",
            tr!(ui, "latency.timeoutRate"),
            rate,
            stats.timeout_count,
            stats.sample_count
        ));
    }
    if let Some(sample) = snapshot.history.last() {
        tooltip.push(format!(
            "{}: {}",
            tr!(ui, "latency.lastSample"),
            relative_age(ui, sample.at)
        ));
    }
    // Only surface an inline warning when the link is actually degraded.
    let mut warning_parts = Vec::new();
    if stats.timeout_count > 0 {
        warning_parts.push(format!(
            "{} {}/{}",
            tr!(ui, "latency.timeout"),
            stats.timeout_count,
            stats.sample_count
        ));
    }
    if let Some(jitter) = stats.jitter
        && jitter.as_millis() >= 40
    {
        warning_parts.push(format!(
            "{} {}",
            tr!(ui, "latency.jitter"),
            latency_duration(jitter)
        ));
    }
    let warning = (!warning_parts.is_empty()).then(|| warning_parts.join(" · "));
    (value, color, tooltip.join("\n"), warning)
}

#[cfg(unix)]
fn session_details(ui: &Ui, session: &crate::terminal::TerminalSession) -> Option<El> {
    use crate::diagnostics::ConnectionStage;
    let diagnostic = session.connection_diagnostic();
    let caps = session.capabilities();
    let limited = session.daemon().is_some() && caps != retty_daemon::SessionCapabilities::CURRENT;
    if diagnostic.is_none() && !limited {
        return None;
    }
    let title = match diagnostic.map(|d| d.stage()) {
        Some(ConnectionStage::AddressResolution) => tr!(ui, "diagnosis.address"),
        Some(ConnectionStage::PortUnreachable) => tr!(ui, "diagnosis.port"),
        Some(ConnectionStage::SshAuthentication) => tr!(ui, "diagnosis.auth"),
        Some(ConnectionStage::ServiceStart) => tr!(ui, "diagnosis.start"),
        Some(ConnectionStage::VersionMismatch) => tr!(ui, "diagnosis.version"),
        Some(ConnectionStage::ChannelInterrupted) => tr!(ui, "diagnosis.interrupted"),
        Some(ConnectionStage::SessionMissing) => tr!(ui, "diagnosis.missing"),
        Some(ConnectionStage::ProcessExit) => tr!(ui, "diagnosis.exit"),
        None => tr!(ui, "diagnosis.limited"),
    };
    let mut title = title.to_owned();
    if let Some(exit) = diagnostic.and_then(|d| d.exit()) {
        if let Some(code) = exit.code {
            title.push_str(&format!(" · {code}"));
        }
        if let Some(signal) = &exit.signal {
            title.push_str(&format!(" · {signal}"));
        }
    }
    let id = session.id;
    let diagnostic = diagnostic.cloned();
    Some(
        row()
            .key("session-diagnostic")
            .center_y()
            .gap(6.)
            .w_full()
            .child(symbol(&INFO, 14., ui.warning))
            .child(
                text(title)
                    .font(label_font(12., 550.))
                    .color(ui.body)
                    .grow(1.)
                    .min_w(0.)
                    .wrap_anywhere(),
            )
            .child(
                glyph_button(
                    ui,
                    "copy-diagnostic",
                    tr!(ui, "diagnosis.copy"),
                    &COPY,
                    move |s, tx| {
                        if s.focused_id() != Some(id) {
                            return;
                        }
                        let mut summary = format!(
                            "hyperlinks={} graphics={} logical_history={} palette={}",
                            caps.hyperlinks, caps.graphics, caps.logical_history, caps.palette
                        );
                        if let Some(diagnostic) = &diagnostic {
                            summary.push('\n');
                            summary.push_str(&diagnostic.redacted_summary());
                        }
                        tx.copy(summary);
                        s.acknowledge(tr!("diagnosis.copied"));
                    },
                )
                .size(24., 24.),
            ),
    )
}

fn route_reading(
    ui: &Ui,
    reading: Option<crate::latency::Reading>,
    proxied: bool,
) -> (String, rune::Color) {
    use crate::latency::Reading;
    if proxied {
        return (tr!(ui, "route.proxied").to_owned(), ui.faint);
    }
    match reading {
        Some(Reading::Timed(duration)) => (latency_duration(duration), ui.online),
        Some(Reading::TimedOut) => (tr!(ui, "latency.timeout").to_owned(), ui.warning),
        Some(Reading::Unreachable) => (tr!(ui, "latency.unreachable").to_owned(), ui.danger),
        Some(Reading::Unknown) => (tr!(ui, "route.proxied").to_owned(), ui.faint),
        Some(Reading::Pending) | None => (tr!(ui, "latency.pending").to_owned(), ui.faint),
    }
}

fn routes_section(ui: &Ui, state: &AppState, machine: &crate::config::Machine, online: bool) -> El {
    let host_id = machine.id.clone();
    #[cfg(unix)]
    let active_route = state.hosts.route_id(&host_id);
    #[cfg(not(unix))]
    let active_route: Option<String> = None;
    #[cfg(unix)]
    let switching = state.hosts.switching_route(&host_id).map(str::to_owned);
    #[cfg(not(unix))]
    let switching: Option<String> = None;

    let routes = machine.all_routes();
    let policy_label = match machine.route_policy {
        crate::config::RoutePolicy::Priority => tr!(ui, "route.policyPriority"),
        crate::config::RoutePolicy::Fastest => tr!(ui, "route.policyFastest"),
    };
    let toggle_host = host_id.clone();
    let mut head = row().w_full().center_y().gap(8.).child(
        text(tr!(ui, "tools.routes"))
            .font(label_font(12., 600.))
            .color(ui.muted)
            .grow(1.),
    );
    if routes.len() > 1 {
        head = head.child(
            button(ui, row())
                .key("tools-route-policy")
                .role("button")
                .label(format!("{}: {policy_label}", tr!(ui, "route.policy")))
                .h(24.)
                .px(8.)
                .center_y()
                .radius(5.)
                .fill(ui.raised)
                .border(1., ui.border)
                .on_press(move |s: &mut AppState| s.toggle_machine_route_policy(&toggle_host))
                .child(
                    text(policy_label)
                        .font(label_font(12., 550.))
                        .color(ui.body),
                ),
        );
    }
    let mut section = col()
        .key("tools-routes")
        .w_full()
        .gap(7.)
        .pt(3.)
        .child(head);

    for route in routes {
        let is_active = online && active_route.as_deref() == Some(route.id.as_str());
        let is_switching = switching.as_deref() == Some(route.id.as_str());
        let endpoint = crate::latency::Endpoint::route(&route);
        let reading = endpoint.as_ref().and_then(|e| state.probes.get(e));
        let (rtt_text, dot_color) = route_reading(ui, reading, endpoint.is_none());
        let dot_color = if is_active { ui.online } else { dot_color };
        let label = route.display_label(ui.messages);
        let target = route.target_summary();
        let mut item = row()
            .key(format!("tools-route-{}", route.id))
            .w_full()
            .px(9.)
            .py(7.)
            .gap(8.)
            .center_y()
            .radius(8.)
            .fill(if is_active {
                ui.accent.alpha(0.12)
            } else {
                ui.raised
            })
            .child(dot(dot_color))
            .child(
                col()
                    .grow(1.)
                    .min_w(0.)
                    .gap(2.)
                    .child(
                        row()
                            .w_full()
                            .center_y()
                            .gap(6.)
                            .child(
                                text(label)
                                    .font(label_font(12.5, 600.))
                                    .color(ui.foreground)
                                    .shrink()
                                    .min_w(0.)
                                    .truncate_fade(),
                            )
                            .child(
                                text(rtt_text)
                                    .font(label_font(12., 500.).mono())
                                    .color(ui.muted),
                            ),
                    )
                    .child(
                        text(target.clone())
                            .font(label_font(12., 450.).mono())
                            .color(ui.muted)
                            .w_full()
                            .min_w(0.)
                            .truncate_fade()
                            .help(target),
                    ),
            );
        if is_active {
            item = item.child(
                text(tr!(ui, "route.active"))
                    .key(format!("route-active-{}", route.id))
                    .font(label_font(12., 600.))
                    .color(ui.online),
            );
        } else if is_switching {
            item = item.child(
                text(tr!(ui, "route.switching"))
                    .key(format!("route-switching-{}", route.id))
                    .font(label_font(12., 550.))
                    .color(ui.accent),
            );
        } else if machine.remote_daemon {
            let action = if online {
                tr!(ui, "route.switch")
            } else {
                tr!(ui, "route.connect")
            };
            #[cfg(unix)]
            {
                let h = host_id.clone();
                let r = route.id.clone();
                item = item.child(
                    text_button(
                        ui,
                        format!("route-switch-{}", route.id),
                        action,
                        false,
                        move |s, _| s.switch_route(&h, &r),
                    )
                    .h(28.)
                    .px(10.),
                );
            }
            #[cfg(not(unix))]
            let _ = action;
        }
        section = section.child(item);
    }
    section
}

fn connections_body(ui: &Ui, state: &AppState, machine_id: &str) -> El {
    let machine = state.config.machine(machine_id);
    #[cfg(unix)]
    let current = machine_id == state.current_machine_id() && state.machine_home.is_none();
    let online = state.machine_active(machine_id);
    let endpoint = machine.and_then(|m| state.connection_endpoint(m));
    let snapshot = endpoint.as_ref().and_then(|ep| state.probes.snapshot(ep));
    let badge = endpoint
        .as_ref()
        .zip(snapshot.as_ref())
        .map(|(ep, snap)| latency_badge_info(ui, ep, snap));

    let mut connection = col()
        .key("connection-card")
        .w_full()
        .gap(if ui.panel.short { 4. } else { 8. });
    if let Some(machine) = machine {
        let has_history = snapshot.as_ref().is_some_and(|s| !s.history.is_empty());
        let link_degraded = badge.as_ref().is_some_and(|(_, _, _, w)| w.is_some())
            || matches!(
                snapshot.as_ref().map(|s| s.reading),
                Some(crate::latency::Reading::TimedOut | crate::latency::Reading::Unreachable)
            )
            || matches!(snapshot.as_ref().map(|s|s.reading),Some(crate::latency::Reading::Timed(d)) if d.as_millis()>=TERMINAL_RTT_SLUGGISH_MS);
        let expanded = link_degraded || !state.net_ui.history_collapsed;
        if endpoint.is_some() {
            let (value, color, tip) = match &badge {
                Some((value, color, tip, _)) => (value.clone(), *color, tip.clone()),
                None => (
                    "…".to_string(),
                    ui.muted,
                    tr!(ui, "latency.pending").to_owned(),
                ),
            };
            let unit = value.ends_with(" ms");
            let amount = value.strip_suffix(" ms").unwrap_or(&value).to_owned();
            let mut reading = row()
                .key("tools-card-latency")
                .center_y()
                .gap(6.)
                .px(3.)
                .h(if ui.panel.short { 30. } else { 37. })
                .radius(6.)
                .help(tip.clone())
                .label(tip)
                .min_w(0.)
                .child(
                    text(amount)
                        .font(label_font(
                            if !unit {
                                19.
                            } else if ui.panel.short {
                                22.
                            } else {
                                28.
                            },
                            620.,
                        ))
                        .color(if link_degraded { color } else { ui.foreground })
                        .truncate_fade()
                        .min_w(0.),
                )
                .children(unit.then(|| {
                    text("ms")
                        .font(label_font(12., 500.).mono())
                        .color(ui.muted)
                        .pt(7.)
                }));
            if has_history && !link_degraded {
                reading = button(ui, reading)
                    .role("button")
                    .checked(expanded)
                    .on_press(|s: &mut AppState| {
                        s.net_ui.history_collapsed = !s.net_ui.history_collapsed
                    })
                    .child(symbol(if expanded { &UP } else { &DOWN }, 12., ui.muted));
            }
            connection = connection.child(
                row()
                    .key("tools-latency-heading")
                    .center_y()
                    .w_full()
                    .gap(6.)
                    .child(reading)
                    .child(el().grow(1.))
                    .child(
                        text(plural!(
                            ui,
                            "tools.rtt",
                            snapshot.as_ref().map_or(0, |s| s.history.len())
                        ))
                        .min_w(0.)
                        .truncate_fade()
                        .font(label_font(12., 480.))
                        .color(ui.muted),
                    )
                    .child(
                        glyph_button(
                            ui,
                            "latency-retry",
                            tr!(ui, "latency.retry"),
                            &REFRESH,
                            |s, _| s.retry_latency(),
                        )
                        .size(26., 26.),
                    ),
            );
        }
        if expanded
            && let Some(snap) = snapshot.as_ref()
            && let Some((history, _)) = latency_history(ui, snap)
        {
            connection = connection
                .child(history)
                .child(latency_summary_row(ui, &snap.history).key("tools-latency-summary"));
        }
        if let Some((_, color, _, Some(warning))) = &badge {
            connection = connection.child(
                text(warning.clone())
                    .key("tools-latency-warning")
                    .font(label_font(12., 550.).mono())
                    .color(*color),
            );
        }
        let routes = machine.all_routes();
        if routes.len() > 1 || routes.first().is_some_and(|r| !r.label.trim().is_empty()) {
            connection = connection.child(routes_section(ui, state, machine, online));
        }
    }
    #[cfg(unix)]
    if state.hosts.logout_risk(machine_id) {
        connection = connection.child(
            text(tr!(ui, "host.logout"))
                .key("logout-risk")
                .font(type_::LABEL)
                .w_full()
                .wrap_anywhere()
                .color(ui.warning),
        );
    }
    #[cfg(unix)]
    if current
        && state.net_ui.details_open
        && let Some(session) = state.focused_session()
        && let Some(details) = session_details(ui, session)
    {
        connection = connection.child(details);
    }

    #[cfg(unix)]
    if state.net_ui.details_open
        && current
        && endpoint.is_some()
        && let Some(id) = state
            .focused_session()
            .filter(|s| s.daemon().is_some() && s.alive())
            .map(|s| s.id)
    {
        connection = connection.child(
            button(ui, row())
                .key("copy-link-stats")
                .role("button")
                .label(tr!(ui, "diagnosis.copyStats"))
                .help(tr!(ui, "diagnosis.copyStats"))
                .h(30.)
                .px(8.)
                .gap(7.)
                .center_y()
                .radius(6.)
                .on_press(move |state: &mut AppState, tx: &mut Tx| {
                    if let Some(stats) = state
                        .focused_session()
                        .filter(|s| s.id == id)
                        .and_then(|s| s.daemon())
                        .and_then(|d| d.pacing_snapshot())
                    {
                        tx.copy(stats.summary());
                        state.acknowledge(tr!("diagnosis.copied"));
                    }
                })
                .child(symbol(&COPY, 14., ui.muted))
                .child(
                    text(tr!(ui, "diagnosis.copyStats"))
                        .font(label_font(12., 500.))
                        .color(ui.muted),
                ),
        );
    }
    #[cfg(unix)]
    if let Some(m) = machine
        && let Some(err) = state.hosts.last_host_error_for(&m.id)
    {
        let machine_id = m.id.clone();
        connection = connection.child(super::error_strip::inline_dismissible(
            ui,
            format!("host-error-{}", m.id),
            tr!(ui, "errors.hostTitle").to_owned(),
            err,
            Some(format!("host-error-copy-{}", m.id)),
            format!("host-error-dismiss-{}", m.id),
            std::sync::Arc::new(move |s: &mut AppState, _: &mut rune::Tx| {
                s.hosts.clear_host_error(&machine_id);
                s.clear_host_errors(&machine_id, Some("host"));
                s.clear_host_errors(&machine_id, Some("daemon"));
            }),
        ));
    }
    let mut forwards = col().w_full().gap(8.).child(
        row()
            .w_full()
            .center_y()
            .gap(9.)
            .child(symbol(&PORT_FORWARD, icon_size::CONTROL, ui.muted))
            .child(
                text(tr!(ui, "tools.forwards"))
                    .font(label_font(13., 610.))
                    .color(ui.foreground)
                    .min_w(0.)
                    .grow(1.),
            )
            .child(glyph_button(
                ui,
                "tools-add-forward-toggle",
                tr!(ui, "tools.addForward"),
                if state.net_ui.forward_form_open {
                    &MINUS
                } else {
                    &PLUS
                },
                |s, tx| {
                    s.toggle_manual_forward_form();
                    if s.net_ui.forward_form_open {
                        tx.focus("tools-forward-remote", false);
                    }
                },
            )),
    );
    if state.net_ui.forward_form_open {
        let submit_mid = machine_id.to_owned();
        let submit_mid_local = submit_mid.clone();
        let submit_mid_btn = submit_mid.clone();
        let mut form_card = col()
            .key("tools-add-forward-form")
            .w_full()
            .px(11.)
            .py(10.)
            .gap(8.)
            .radius(9.)
            .fill(ui.field_bg)
            .border(1., ui.border)
            .child(
                col()
                    .w_full()
                    .gap(4.)
                    .child(
                        text(tr!(ui, "tools.forwardRemote"))
                            .font(label_font(12., 600.))
                            .color(ui.muted),
                    )
                    .child(
                        text_input(&state.net_ui.forward_remote, field_font().mono())
                            .key("tools-forward-remote")
                            .label(tr!(ui, "tools.forwardRemote"))
                            .placeholder(tr!(ui, "tools.forwardRemoteHint"), ui.muted)
                            .single_line()
                            .w_full()
                            .h(32.)
                            .px(9.)
                            .py(6.)
                            .radius(6.)
                            .fill(ui.raised)
                            .border(1., ui.border)
                            .color(ui.foreground)
                            .on_edit(|s: &mut AppState| &mut s.net_ui.forward_remote)
                            .on_submit(move |s: &mut AppState, _: &mut Tx| {
                                s.submit_manual_forward(&submit_mid);
                            })
                            .on_escape(|s: &mut AppState, _: &mut Tx| {
                                s.net_ui.forward_form_open = false;
                                s.net_ui.forward_error = None;
                            }),
                    ),
            )
            .child(
                row()
                    .w_full()
                    .gap(8.)
                    .center_y()
                    .child(
                        col()
                            .min_w(0.)
                            .grow(1.)
                            .gap(4.)
                            .child(
                                text(tr!(ui, "tools.forwardLocal"))
                                    .font(label_font(12., 600.))
                                    .color(ui.muted),
                            )
                            .child(
                                text_input(&state.net_ui.forward_local, field_font().mono())
                                    .key("tools-forward-local")
                                    .label(tr!(ui, "tools.forwardLocal"))
                                    .placeholder(tr!(ui, "tools.forwardLocalHint"), ui.muted)
                                    .single_line()
                                    .w_full()
                                    .h(32.)
                                    .px(9.)
                                    .py(6.)
                                    .radius(6.)
                                    .fill(ui.raised)
                                    .border(1., ui.border)
                                    .color(ui.foreground)
                                    .on_edit(|s: &mut AppState| &mut s.net_ui.forward_local)
                                    .on_submit(move |s: &mut AppState, _: &mut Tx| {
                                        s.submit_manual_forward(&submit_mid_local);
                                    })
                                    .on_escape(|s: &mut AppState, _: &mut Tx| {
                                        s.net_ui.forward_form_open = false;
                                        s.net_ui.forward_error = None;
                                    }),
                            ),
                    )
                    .child(
                        text_button(
                            ui,
                            "tools-forward-submit",
                            tr!(ui, "tools.forwardSubmit"),
                            true,
                            move |s, _| {
                                s.submit_manual_forward(&submit_mid_btn);
                            },
                        )
                        .h(32.)
                        .mt(18.)
                        .px(12.),
                    ),
            );
        if let Some(error) = &state.net_ui.forward_error {
            form_card = form_card.child(super::error_strip::inline(
                ui,
                "tools-forward-error",
                error,
                Some("tools-forward-error-copy".to_owned()),
            ));
        }
        forwards = forwards.child(form_card);
    }
    let mappings: Vec<_> = ui
        .mappings
        .iter()
        .filter(|m| m.machine_id == machine_id)
        .collect();
    if mappings.is_empty() && state.net_ui.forward_form_open {
        forwards = forwards.child(
            text(if cfg!(target_os = "macos") {
                tr!(ui, "tools.forwardMac")
            } else {
                tr!(ui, "tools.forward")
            })
            .font(label_font(12., 500.))
            .color(ui.muted)
            .w_full()
            .wrap_anywhere(),
        );
    }
    for mapping in mappings {
        forwards = forwards.child(forward_card(ui, state, mapping));
    }

    let sharing = if let Some(machine) = machine.filter(|m| !m.is_local()) {
        let description = if let Some(port) = state.shared_port(machine_id) {
            tr!(ui, "tools.sharedEnv", port = port)
        } else if machine.share_network {
            tr!(ui, "tools.requested").into()
        } else {
            tr!(ui, "tools.unshared").into()
        };
        #[cfg(unix)]
        let mut block = {
            let host = machine.id.clone();
            let next_share = !machine.share_network;
            let active_icon = ProxyIcon::preference(machine);
            let head = row()
                .w_full()
                .center_y()
                .gap(8.)
                .child(symbol(
                    &GLOBE,
                    icon_size::CONTROL,
                    if machine.share_network {
                        ui.online
                    } else {
                        ui.muted
                    },
                ))
                .child(
                    text(tr!(ui, "machine.share"))
                        .font(label_font(13., 610.))
                        .color(ui.foreground)
                        .min_w(0.)
                        .shrink()
                        .truncate_fade(),
                )
                .child(el().grow(1.))
                .child(
                    button(ui, row())
                        .key("detail-net-share")
                        .role("switch")
                        .checked(machine.share_network)
                        .label(tr!(ui, "machine.share"))
                        .help(tooltip::proxy(ui, active_icon, None, None))
                        .center_y()
                        .radius(11.)
                        .shrink_by(0.)
                        .on_press(move |s: &mut AppState| {
                            s.set_machine_share_network(&host, next_share);
                        })
                        .child(
                            el().size(36.0, 21.0)
                                .radius(11.0)
                                .fill(if machine.share_network {
                                    ui.accent
                                } else {
                                    ui.track
                                })
                                .child(
                                    el().key("detail-net-share-knob")
                                        .size(15.0, 15.0)
                                        .radius(8.0)
                                        .mt(3.0)
                                        .ml(if machine.share_network { 18.0 } else { 3.0 })
                                        .fill(if machine.share_network {
                                            ui.bg
                                        } else {
                                            ui.foreground
                                        }),
                                ),
                        ),
                );
            col().w_full().gap(6.).child(head).child(
                text(description)
                    .font(label_font(12., 480.))
                    .color(ui.muted)
                    .w_full()
                    .wrap_anywhere(),
            )
        };
        #[cfg(unix)]
        if let Some(err) = state.hosts.last_share_error_for(&machine.id) {
            let machine_id = machine.id.clone();
            block = block.child(super::error_strip::inline_dismissible(
                ui,
                format!("share-error-{}", machine.id),
                tr!(ui, "errors.shareTitle").to_owned(),
                err,
                Some(format!("share-error-copy-{}", machine.id)),
                format!("share-error-dismiss-{}", machine.id),
                std::sync::Arc::new(move |s: &mut AppState, _: &mut rune::Tx| {
                    s.retry_share(&machine_id);
                }),
            ));
        }
        #[cfg(not(unix))]
        let block = {
            let _ = description;
            el()
        };
        block
    } else {
        row()
            .gap(9.)
            .center_y()
            .w_full()
            .px(14.)
            .py(14.)
            .radius(10.)
            .fill(ui.field_bg)
            .child(symbol(&INFO, 16., ui.accent))
            .child(
                text(tr!(ui, "tools.local"))
                    .font(label_font(12., 500.))
                    .color(ui.muted)
                    .min_w(0.)
                    .grow(1.)
                    .wrap_anywhere(),
            )
    };
    let mut scroll = col()
        .key("tool-scroll")
        .scroll(rune::ScrollSpec::default())
        .min_h(0.)
        .grow(1.)
        .w_full()
        .py(if ui.panel.short { 6. } else { 12. })
        .gap(if ui.panel.short { 6. } else { 13. });
    let divider = || el().w_full().h(1.).fill(ui.hairline);
    let has_host_error = {
        #[cfg(unix)]
        {
            machine.is_some_and(|m| state.hosts.last_host_error_for(&m.id).is_some())
        }
        #[cfg(not(unix))]
        {
            false
        }
    };
    if endpoint.is_some()
        || has_host_error
        || machine.is_some_and(|m| m.has_multiple_routes())
        || state.net_ui.details_open
    {
        scroll = scroll.child(connection).child(divider());
    }
    #[cfg(unix)]
    {
        scroll = scroll.child(sharing).child(divider());
    }
    #[cfg(not(unix))]
    let _ = sharing;
    scroll = scroll.child(forwards);
    if let Some(m) = machine.filter(|m| !m.is_local()) {
        scroll = scroll
            .child(divider())
            .child(super::tools_network::remote_hosting_summary(
                ui, state, m, online,
            ));
        let actions = row()
            .w_full()
            .min_w(0.)
            .flex_wrap()
            .center_y()
            .gap(5.)
            .child(
                button(ui, row())
                    .key("network-details")
                    .role("button")
                    .label(tr!(ui, "tools.details"))
                    .checked(state.net_ui.details_open)
                    .h(30.)
                    .px(5.)
                    .center_y()
                    .radius(6.)
                    .gap(6.)
                    .on_press(|s: &mut AppState, tx: &mut Tx| {
                        s.net_ui.details_open = !s.net_ui.details_open;
                        if s.net_ui.details_open {
                            tx.scroll_into_view("tools-remote-components");
                        }
                    })
                    .child(symbol(
                        if state.net_ui.details_open {
                            &UP
                        } else {
                            &DOWN
                        },
                        13.,
                        ui.muted,
                    ))
                    .child(
                        text(tr!(ui, "tools.details"))
                            .font(label_font(12., 500.))
                            .color(ui.muted),
                    ),
            )
            .child(el().grow(1.));
        #[cfg(unix)]
        let actions = {
            use crate::core::host_lifecycle::HostPhase;
            let phase = state.host_phase(&m.id);
            let on_graph_idle = !online
                && phase == HostPhase::Idle
                && (state.opened_machines.contains(&m.id)
                    || state.machine_home.as_deref() == Some(m.id.as_str())
                    || state.hosts.last_host_error_for(&m.id).is_some());
            let mut actions = actions;
            if online {
                let id = m.id.clone();
                actions = actions.child(
                    button(ui, row())
                        .key("tools-disconnect")
                        .role("button")
                        .label(tr!(ui, "host.detach"))
                        .help(tr!(ui, "host.detachHelp"))
                        .h(30.)
                        .gap(5.)
                        .px(7.)
                        .center_y()
                        .radius(6.)
                        .on_press(move |s: &mut AppState| {
                            s.clear_inspected_machine();
                            s.detach_host(&id);
                        })
                        .child(symbol(&UNPLUG, icon_size::INLINE, ui.warning))
                        .child(
                            text(tr!(ui, "host.detach"))
                                .font(label_font(12., 530.))
                                .color(ui.body),
                        ),
                );
            } else if phase == HostPhase::Detached && m.remote_daemon {
                let id = m.id.clone();
                actions = actions.child(
                    button(ui, row())
                        .key("tools-reattach")
                        .role("button")
                        .label(tr!(ui, "host.reattach"))
                        .h(30.)
                        .gap(5.)
                        .px(7.)
                        .center_y()
                        .radius(6.)
                        .on_press(move |s: &mut AppState| s.connect_machine(&id))
                        .child(symbol(&PLUG, icon_size::INLINE, ui.accent))
                        .child(
                            text(tr!(ui, "host.reattach"))
                                .font(label_font(12., 530.))
                                .color(ui.accent),
                        ),
                );
            } else if on_graph_idle {
                if m.remote_daemon {
                    let id = m.id.clone();
                    actions = actions.child(
                        button(ui, row())
                            .key("tools-reattach")
                            .role("button")
                            .label(tr!(ui, "host.reattach"))
                            .h(30.)
                            .gap(5.)
                            .px(7.)
                            .center_y()
                            .radius(6.)
                            .on_press(move |s: &mut AppState| s.connect_machine(&id))
                            .child(symbol(&PLUG, icon_size::INLINE, ui.accent))
                            .child(
                                text(tr!(ui, "host.reattach"))
                                    .font(label_font(12., 530.))
                                    .color(ui.accent),
                            ),
                    );
                }
                let id = m.id.clone();
                actions = actions.child(
                    button(ui, row())
                        .key("tools-disconnect")
                        .role("button")
                        .label(tr!(ui, "host.detach"))
                        .help(tr!(ui, "host.detachHelp"))
                        .h(30.)
                        .gap(5.)
                        .px(7.)
                        .center_y()
                        .radius(6.)
                        .on_press(move |s: &mut AppState| {
                            s.clear_inspected_machine();
                            s.detach_host(&id);
                        })
                        .child(symbol(&UNPLUG, icon_size::INLINE, ui.warning))
                        .child(
                            text(tr!(ui, "host.detach"))
                                .font(label_font(12., 530.))
                                .color(ui.body),
                        ),
                );
            }
            if m.remote_daemon && phase != HostPhase::Idle {
                let kill_id = m.id.clone();
                actions = actions.child(
                    button(ui, row())
                        .key("tools-kill-host")
                        .role("button")
                        .label(tr!(ui, "host.kill"))
                        .help(tr!(ui, "host.killHelp"))
                        .h(30.)
                        .gap(5.)
                        .px(7.)
                        .center_y()
                        .radius(6.)
                        .on_press(move |s: &mut AppState| s.request_kill_host(&kill_id))
                        .child(symbol(&TRASH, 14., ui.danger))
                        .child(
                            text(tr!(ui, "host.kill"))
                                .font(label_font(12., 530.))
                                .color(ui.danger),
                        ),
                );
            }
            actions
        };
        scroll = scroll.child(divider()).child(actions);
        if state.net_ui.details_open {
            scroll = scroll
                .child(super::tools_network::traffic_section(ui, state, machine_id))
                .child(super::tools_network::remote_components_section(
                    ui, state, m, online,
                ));
        }
        // Only stale terminals yield this section. Keep actionable warnings visible.
        scroll = scroll.children(super::tools_network::terminals_network_section(
            ui, state, m,
        ));
    }
    col()
        .key("tools")
        .w_full()
        .min_h(0.)
        .grow(1.)
        .px(if ui.panel.width < 600. { 12. } else { 18. })
        .child(scroll)
}

fn inspector_field_input(
    ui: &Ui,
    label: &str,
    index: usize,
    edit: &TextEdit,
    multiline: bool,
    placeholder: &str,
) -> El {
    let input = text_input(edit, field_font())
        .key(format!("form-field-{index}"))
        .label(label.to_owned())
        .w_full()
        .px(10.)
        .py(7.)
        .radius(7.)
        .fill(ui.field_bg)
        .border(1., ui.border)
        .hover_border(ui.faint)
        .color(ui.foreground)
        .placeholder(placeholder.to_owned(), ui.muted)
        .on_edit(move |s: &mut AppState| s.form_field(index))
        .on_escape(|s: &mut AppState, _: &mut Tx| s.back());
    if multiline {
        input.h(84.).return_inserts_newline(true)
    } else {
        input
            .single_line()
            .h(34.)
            .on_submit(|s: &mut AppState, _: &mut Tx| s.submit_form())
    }
}

fn inspector_labeled_field(ui: &Ui, label: &str, input: El) -> El {
    col()
        .w_full()
        .gap(6.)
        .child(
            text(label.to_owned())
                .font(label_font(12.5, 580.))
                .color(ui.body)
                .w_full()
                .wrap_anywhere(),
        )
        .child(input)
}

fn local_machine_body(
    ui: &Ui,
    state: &AppState,
    machine_id: &str,
    local_cwd: &TextEdit,
    local_shell: &TextEdit,
    local_error: Option<&String>,
) -> El {
    let cwd_row = row()
        .w_full()
        .gap(6.)
        .center_y()
        .child(col().grow(1.).min_w(0.).child(inspector_field_input(
            ui,
            tr!(ui, "machine.cwd"),
            0,
            local_cwd,
            false,
            "~",
        )))
        .child(
            glyph_button(
                ui,
                "local-cwd-browse",
                tr!(ui, "settings.downloadDirChoose"),
                &FOLDER_OPEN,
                |_, tx| {
                    let opts = rune::FileDialogOptions {
                        title: tr!("machine.cwd").into(),
                        ..Default::default()
                    };
                    tx.open_folder(opts, |s: &mut AppState, result, _| {
                        if let Ok(Some(folder)) = result {
                            let field = s.form_field(0);
                            field.text = folder.display().to_string();
                            field.anchor = field.text.len();
                            field.focus = field.text.len();
                        }
                    });
                },
            )
            .size(34., 34.),
        );

    let mut scroll = col()
        .key("local-machine-scroll")
        .scroll(rune::ScrollSpec::default())
        .min_h(0.)
        .grow(1.)
        .w_full()
        .py(14.)
        .gap(14.)
        .child(inspector_labeled_field(ui, tr!(ui, "machine.cwd"), cwd_row))
        .child(inspector_labeled_field(
            ui,
            tr!(ui, "machine.shell"),
            inspector_field_input(ui, tr!(ui, "machine.shell"), 1, local_shell, false, ""),
        ));

    if let Some(err) = local_error {
        scroll = scroll.child(super::error_strip::inline(
            ui,
            "field-error",
            err,
            Some("field-error-copy".into()),
        ));
    }

    scroll = scroll.child(
        row().w_full().center_y().child(el().grow(1.)).child(
            text_button(ui, "form-save", tr!(ui, "form.save"), true, |s, _| {
                s.save_local_machine_inspector();
            })
            .h(32.)
            .px(14.),
        ),
    );

    let local_forwards: Vec<_> = ui
        .mappings
        .iter()
        .filter(|m| m.machine_id == machine_id)
        .collect();
    if !local_forwards.is_empty() {
        let mut list = col().w_full().gap(8.).child(
            row()
                .w_full()
                .center_y()
                .gap(7.)
                .child(symbol(&PORT_FORWARD, icon_size::CONTROL, ui.body))
                .child(
                    text(tr!(ui, "tools.forwards"))
                        .font(label_font(13., 620.))
                        .color(ui.foreground),
                ),
        );
        for mapping in local_forwards {
            list = list.child(forward_card(ui, state, mapping));
        }
        scroll = scroll
            .child(el().w_full().h(1.).fill(ui.hairline))
            .child(list);
    }

    let _ = state;
    col()
        .key("local-machine-body")
        .w_full()
        .min_h(0.)
        .grow(1.)
        .px(if ui.panel.width < 600. { 12. } else { 18. })
        .child(scroll)
}

fn page_inspector_content(
    ui: &Ui,
    state: &AppState,
    form: &crate::manage::PageForm,
    full_width: bool,
    can_expand: bool,
    width: f32,
) -> El {
    let page = state.config.page(&form.page_id);
    let page_title = page
        .map(|p| p.display_name(ui.messages).to_owned())
        .unwrap_or_else(|| form.fields[0].text.clone());
    let machine = page.and_then(|p| state.config.machine(&p.machine_id));
    let is_local = machine.is_some_and(crate::config::Machine::is_local);
    let machine_name = machine
        .map(|m| m.display_name(ui.messages).to_owned())
        .unwrap_or_default();
    let can_delete = state.config.pages.len() > 1;
    let active_tab = state.board_ui.tab;
    let board_enabled = state.workspace_blackboard_enabled(&form.page_id);
    let inline_tabs = width >= 540.;

    let tab_btn = |key: &'static str,
                   label: &'static str,
                   icon: &'static rune::Icon,
                   tab: crate::board::WorkspaceInspectorTab| {
        let selected = active_tab == tab;
        button(ui, row())
            .key(key)
            .role("tab")
            .checked(selected)
            .label(label)
            .h(26.)
            .px(10.)
            .gap(6.)
            .center()
            .radius(6.)
            .shrink_by(0.)
            .fill(if selected {
                ui.raised
            } else {
                rune::Color::TRANSPARENT
            })
            .hover(ui.foreground.alpha(0.06))
            .on_press(move |s: &mut AppState| s.set_workspace_inspector_tab(tab))
            .child(symbol(
                icon,
                13.5,
                if selected { ui.foreground } else { ui.muted },
            ))
            .child(
                text(label)
                    .font(label_font(12.5, if selected { 620. } else { 520. }))
                    .color(if selected { ui.foreground } else { ui.muted })
                    .nowrap(),
            )
    };

    let tabs_group = board_enabled.then(|| {
        row()
            .key("workspace-inspector-tabs")
            .h(30.)
            .px(2.)
            .center_y()
            .gap(2.)
            .radius(8.)
            .fill(ui.field_bg)
            .border(1., ui.hairline)
            .shrink_by(0.)
            .child(tab_btn(
                "workspace-tab-settings",
                tr!(ui, "workspace.tabSettings"),
                &SLIDERS,
                crate::board::WorkspaceInspectorTab::Settings,
            ))
            .child(tab_btn(
                "workspace-tab-board",
                tr!(ui, "board.tabTitle"),
                &MESSAGE_SQUARE,
                crate::board::WorkspaceInspectorTab::Blackboard,
            ))
    });

    let expanded_board = active_tab == crate::board::WorkspaceInspectorTab::Blackboard
        && state.board_ui.expanded_panel;
    let mut header = row()
        .key("detail-panel-header")
        .w_full()
        .h(50.)
        .px(if width >= 600. { 16. } else { 14. })
        .gap(8.)
        .center_y()
        .shrink_by(0.)
        .border_sides([0., 0., 1., 0.], ui.hairline);
    if full_width {
        if expanded_board && width >= 600. {
            header = header.child(
                button(ui, row())
                    .key("detail-panel-back")
                    .role("button")
                    .label(tr!(ui, "control.backToGraph"))
                    .help(tr!(ui, "control.backToGraph"))
                    .h(28.)
                    .px(9.)
                    .gap(5.)
                    .center_y()
                    .radius(6.)
                    .shrink_by(0.)
                    .fill(ui.foreground.alpha(0.05))
                    .hover(ui.foreground.alpha(0.10))
                    .on_press(|s: &mut AppState| s.clear_inspected_machine())
                    .child(symbol(&BACK, 14., ui.foreground).shrink_by(0.))
                    .child(
                        text(tr!(ui, "control.backToGraph"))
                            .font(label_font(12.5, 580.))
                            .color(ui.foreground)
                            .nowrap(),
                    ),
            );
        } else {
            header = header.child(glyph_button(
                ui,
                "detail-panel-back",
                tr!(ui, "control.backToGraph"),
                &BACK,
                |s, _| s.clear_inspected_machine(),
            ));
        }
    }
    header = header
        .child(symbol(&FOLDER_OPEN, 18., ui.accent).shrink_by(0.))
        .child(
            col()
                .grow(1.)
                .min_w(0.)
                .gap(1.)
                .child(
                    text(page_title)
                        .font(label_font(14., 640.))
                        .color(ui.foreground)
                        .w_full()
                        .min_w(0.)
                        .truncate_fade(),
                )
                .child(
                    text(machine_name)
                        .font(label_font(12., 480.))
                        .color(ui.muted)
                        .w_full()
                        .min_w(0.)
                        .truncate_fade(),
                ),
        );
    let tab_bar = if let Some(tabs) = tabs_group {
        if inline_tabs {
            header = header.child(tabs);
            None
        } else {
            Some(
                row()
                    .key("workspace-inspector-tab-bar")
                    .w_full()
                    .h(38.)
                    .px(14.)
                    .center_y()
                    .shrink_by(0.)
                    .border_sides([0., 0., 1., 0.], ui.hairline)
                    .child(tabs),
            )
        }
    } else {
        None
    };
    if active_tab == crate::board::WorkspaceInspectorTab::Blackboard && can_expand {
        header = header.child(glyph_button(
            ui,
            "board-expand-toggle",
            if expanded_board {
                tr!(ui, "board.restore")
            } else {
                tr!(ui, "board.expand")
            },
            if expanded_board { &SHRINK } else { &EXPAND },
            |s, _| s.board_toggle_expanded(),
        ));
    }
    header = header.child(glyph_button(
        ui,
        "detail-panel-close",
        tr!(ui, "control.closeDetails"),
        &CLOSE,
        |s, _| s.clear_inspected_machine(),
    ));

    if active_tab == crate::board::WorkspaceInspectorTab::Blackboard {
        let mut inner = col()
            .key(format!("inspector-page-{}", form.page_id))
            .w_full()
            .min_h(0.)
            .grow(1.)
            .child(header);
        if let Some(bar) = tab_bar {
            inner = inner.child(bar);
        }
        inner = inner.child(super::board::workspace_board_view(ui, state, width));
        return reveal_content(ui, inner, 0., 4.);
    }

    let cwd_input =
        inspector_field_input(ui, tr!(ui, "workspace.cwd"), 1, &form.fields[1], false, "~");
    let cwd_control = if is_local {
        row()
            .w_full()
            .gap(6.)
            .center_y()
            .child(col().grow(1.).min_w(0.).child(cwd_input))
            .child(
                glyph_button(
                    ui,
                    "workspace-cwd-browse",
                    tr!(ui, "settings.downloadDirChoose"),
                    &FOLDER_OPEN,
                    |_, tx| {
                        let opts = rune::FileDialogOptions {
                            title: tr!("workspace.cwd").into(),
                            ..Default::default()
                        };
                        tx.open_folder(opts, |s: &mut AppState, result, _| {
                            if let Ok(Some(folder)) = result {
                                let field = s.form_field(1);
                                field.text = folder.display().to_string();
                                field.anchor = field.text.len();
                                field.focus = field.text.len();
                            }
                        });
                    },
                )
                .size(34., 34.),
            )
    } else {
        cwd_input
    };

    let mut scroll = col()
        .key("workspace-inspector-scroll")
        .scroll(rune::ScrollSpec::default())
        .min_h(0.)
        .grow(1.)
        .w_full()
        .py(14.)
        .gap(13.)
        .child(
            text(tr!(ui, "workspace.settingsHint"))
                .font(label_font(12., 460.))
                .color(ui.muted)
                .w_full()
                .wrap_anywhere(),
        )
        .child(inspector_labeled_field(
            ui,
            tr!(ui, "form.name"),
            inspector_field_input(
                ui,
                tr!(ui, "form.name"),
                0,
                &form.fields[0],
                false,
                tr!(ui, "workspace.nameHint"),
            )
            .autofocus(),
        ))
        .child(inspector_labeled_field(
            ui,
            tr!(ui, "workspace.cwd"),
            cwd_control,
        ))
        .child(inspector_labeled_field(
            ui,
            tr!(ui, "workspace.env"),
            inspector_field_input(
                ui,
                tr!(ui, "workspace.env"),
                2,
                &form.fields[2],
                true,
                "KEY=value",
            ),
        ))
        .child(inspector_labeled_field(
            ui,
            tr!(ui, "workspace.commands"),
            inspector_field_input(
                ui,
                tr!(ui, "workspace.commands"),
                3,
                &form.fields[3],
                true,
                tr!(ui, "workspace.initHint"),
            ),
        ))
        .child(el().w_full().h(1.).fill(ui.hairline))
        .child({
            let toggle_page_id = form.page_id.clone();
            forms::switch(
                ui,
                "workspace-blackboard-toggle",
                tr!(ui, "workspace.blackboardToggle"),
                tr!(ui, "workspace.blackboardToggleHint"),
                board_enabled,
                move |s: &mut AppState, _: &mut Tx| {
                    s.set_workspace_blackboard_enabled(&toggle_page_id, !board_enabled);
                },
            )
        });

    if let Some(err) = &form.error {
        scroll = scroll.child(super::error_strip::inline(
            ui,
            "field-error",
            err,
            Some("field-error-copy".into()),
        ));
    }

    let mut footer = row().key("form-actions").w_full().center_y().gap(8.);
    if can_delete {
        footer = footer.child(
            button(ui, row())
                .key("form-delete")
                .role("button")
                .label(tr!(ui, "workspace.delete"))
                .help(tr!(ui, "workspace.delete"))
                .h(32.)
                .px(9.)
                .gap(5.)
                .center_y()
                .radius(7.)
                .on_press(|s: &mut AppState| s.request_delete())
                .child(symbol(&TRASH, 14.5, ui.danger))
                .child(
                    text(tr!(ui, "form.delete"))
                        .font(label_font(12.5, 540.))
                        .color(ui.danger),
                ),
        );
    }
    footer = footer.child(el().grow(1.)).child(
        text_button(ui, "form-save", tr!(ui, "form.save"), true, |s, _| {
            s.save_page_form();
        })
        .h(32.)
        .px(14.),
    );

    let mut inner = col()
        .key(format!("inspector-page-{}", form.page_id))
        .w_full()
        .min_h(0.)
        .grow(1.)
        .child(header);
    if let Some(bar) = tab_bar {
        inner = inner.child(bar);
    }
    let inner = inner
        .child(
            col()
                .key("workspace-inspector-body")
                .w_full()
                .min_h(0.)
                .grow(1.)
                .px(if ui.panel.width < 600. { 12. } else { 18. })
                .child(scroll),
        )
        .child(
            footer
                .key("workspace-inspector-footer")
                .h(52.)
                .px(16.)
                .border_sides([1., 0., 0., 0.], ui.hairline),
        );
    reveal_content(ui, inner, 0., 4.)
}

/// Equal-height resizable right-side inspector card rendered beside Overview Graph.
/// Supports Local Machine settings, Remote Machine runtime controls, and Workspace operations.
/// On narrow viewports (`full_width == true`), replaces the graph card with a Back header.
pub(super) fn inspector_panel(
    ui: &Ui,
    state: &AppState,
    inspector: &crate::app::OverviewInspector,
    full_width: bool,
    can_expand: bool,
    width: f32,
) -> El {
    let inner = match inspector {
        crate::app::OverviewInspector::Page(form) => {
            page_inspector_content(ui, state, form, full_width, can_expand, width)
        }
        crate::app::OverviewInspector::Machine {
            id: machine_id,
            local_cwd,
            local_shell,
            local_error,
        } => {
            let machine = state.config.machine(machine_id);
            let is_local = machine.is_some_and(crate::config::Machine::is_local);
            let name = machine
                .map(|m| m.display_name(ui.messages).to_owned())
                .unwrap_or_else(|| machine_id.clone());
            let destination = if is_local {
                state.daemon_label()
            } else {
                machine
                    .and_then(|m| {
                        m.destination().map(|mut d| {
                            if let Some(port) = m.port {
                                d.push_str(&format!(":{port}"));
                            }
                            d
                        })
                    })
                    .unwrap_or_else(|| tr!(ui, "tools.title").to_owned())
            };
            let rtt_suffix = (!is_local)
                .then(|| {
                    machine
                        .and_then(|m| state.connection_endpoint(m))
                        .and_then(|ep| state.probes.get(&ep))
                        .and_then(|reading| match reading {
                            crate::latency::Reading::Timed(d) => Some(latency_duration(d)),
                            crate::latency::Reading::TimedOut => {
                                Some(tr!(ui, "latency.timeout").to_owned())
                            }
                            crate::latency::Reading::Unreachable => {
                                Some(tr!(ui, "latency.unreachable").to_owned())
                            }
                            _ => None,
                        })
                })
                .flatten();
            let subline = match rtt_suffix {
                Some(rtt) => format!("{destination} · {rtt}"),
                None => destination.clone(),
            };
            let presence = state.machine_presence(machine_id);
            let online = is_local || presence.connected;

            let identity_help = destination;
            #[cfg(unix)]
            let mut identity_help = identity_help;
            #[cfg(unix)]
            if !is_local {
                if let Some(status) = state.hosts.label(machine_id) {
                    identity_help.push_str(&format!("\n{status}"));
                }
                if let Some(route) = state.hosts.route_label(machine_id)
                    && !route.is_empty()
                {
                    identity_help.push_str(&format!("\n{route}"));
                }
            }

            let mut header = row()
                .key("detail-panel-header")
                .w_full()
                .h(52.)
                .px(14.)
                .gap(8.)
                .center_y()
                .shrink_by(0.)
                .border_sides([0., 0., 1., 0.], ui.hairline);
            if full_width {
                header = header.child(glyph_button(
                    ui,
                    "detail-panel-back",
                    tr!(ui, "control.backToGraph"),
                    &BACK,
                    |s, _| s.clear_inspected_machine(),
                ));
            }
            header = header
                .child(
                    el().size(22., 22.)
                        .shrink_by(0.)
                        .child(symbol(
                            if is_local { &LAPTOP } else { &SERVER },
                            20.,
                            ui.body,
                        ))
                        .child(
                            dot(if online {
                                ui.online
                            } else if presence.connecting {
                                ui.warning
                            } else {
                                ui.faint
                            })
                            .absolute(12., 12.)
                            .size(10., 10.)
                            .radius(5.)
                            .border(1.5, ui.panel_bg),
                        ),
                )
                .child(
                    col()
                        .grow(1.)
                        .min_w(0.)
                        .gap(2.)
                        .help(identity_help)
                        .child(
                            text(name)
                                .font(label_font(14., 640.))
                                .color(ui.foreground)
                                .w_full()
                                .min_w(0.)
                                .truncate_fade(),
                        )
                        .child(
                            text(subline)
                                .key("tools-session-detail")
                                .font(label_font(11.5, 480.).mono())
                                .color(ui.muted)
                                .w_full()
                                .min_w(0.)
                                .truncate_fade(),
                        ),
                )
                .child(glyph_button(
                    ui,
                    "detail-panel-close",
                    tr!(ui, "control.closeDetails"),
                    &CLOSE,
                    |s, _| s.clear_inspected_machine(),
                ));

            let body = if is_local {
                local_machine_body(
                    ui,
                    state,
                    machine_id,
                    local_cwd,
                    local_shell,
                    local_error.as_ref(),
                )
            } else {
                connections_body(ui, state, machine_id)
            };

            let wrap = col()
                .key(format!("inspector-machine-{machine_id}"))
                .w_full()
                .min_h(0.)
                .grow(1.)
                .child(header)
                .child(body);
            reveal_content(ui, wrap, 0., 4.)
        }
    };

    let mut panel = col()
        .key("overview-machine-detail")
        .h_full()
        .min_h(0.)
        .radius(CARD_RADIUS)
        .clip_rounded(CARD_RADIUS)
        .fill(ui.panel_bg)
        .border(1., card_border_color(ui))
        .child(inner);
    if full_width {
        panel = panel.w_full().grow(1.).min_w(0.);
    } else {
        panel = panel.w(width).shrink_by(0.);
    }
    if state.overview_detail_drag.is_some() {
        panel.motion(Spring::NONE)
    } else {
        reveal_content(ui, panel, 12., 0.)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::latency::{Observation, Reading};
    use std::time::{Duration, Instant};

    #[test]
    fn history_chart_matches_rtt_ratios_and_keeps_timeout_out_of_rtt_bars() {
        let now = Instant::now();
        let history = [
            Observation {
                at: now,
                reading: Reading::Timed(Duration::from_millis(10)),
            },
            Observation {
                at: now,
                reading: Reading::Timed(Duration::from_millis(20)),
            },
            Observation {
                at: now,
                reading: Reading::TimedOut,
            },
        ];
        let marks = history_marks(&history, 240., 44.);
        assert_eq!(marks.len(), 3);
        assert!((marks[0].rect[3] - 16.).abs() < 0.001);
        assert!((marks[1].rect[3] - 32.).abs() < 0.001);
        assert!((marks[0].rect[3] * 2. - marks[1].rect[3]).abs() < 0.001);
        assert_eq!(marks[2].reading, Reading::TimedOut);
        assert_eq!(marks[2].rect, [233., 39., 4., 3.]);
        assert!(marks.iter().all(|mark| {
            mark.reading != Reading::Timed(Duration::ZERO)
                && mark.rect[0] >= 0.
                && mark.rect[0] + mark.rect[2] <= 240.
        }));
    }
}
