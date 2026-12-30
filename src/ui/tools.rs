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

#[cfg(unix)]
pub(super) fn network_mode_segmented(
    ui: &Ui,
    machine: &crate::config::Machine,
    key_prefix: &str,
    compact: bool,
) -> El {
    use crate::config::NetworkShareMode;
    let id = machine.id.clone();
    let active_idx = if !machine.share_network {
        0usize
    } else if machine.network_share_mode == NetworkShareMode::Env {
        1
    } else {
        2
    };
    let h = if compact { 28. } else { 32. };
    let btn_h = if compact { 24. } else { 26. };
    let font_size = if compact { 11.5 } else { 12. };
    let mut bar = row()
        .key(format!("{key_prefix}-group"))
        .role("radiogroup")
        .label(tr!(ui, "machine.share"))
        .w_full()
        .h(h)
        .px(2.)
        .gap(2.)
        .center_y()
        .radius(7.)
        .fill(ui.field_bg)
        .border(1., ui.hairline);
    for (idx, suffix, icon, label, share, mode) in [
        (
            0usize,
            "off",
            &NET_DIRECT,
            tr!(ui, "control.netModeOff"),
            false,
            NetworkShareMode::Auto,
        ),
        (
            1,
            "env",
            &NET_PROXY_ENV,
            tr!(ui, "control.netModeEnv"),
            true,
            NetworkShareMode::Env,
        ),
        (
            2,
            "auto",
            &NET_PROXY_TRANSPARENT,
            tr!(ui, "control.netModeAuto"),
            true,
            NetworkShareMode::Auto,
        ),
    ] {
        let selected = active_idx == idx;
        let host = id.clone();
        let tone = if selected {
            if idx == 0 { ui.foreground } else { ui.accent }
        } else {
            ui.muted
        };
        bar = bar.child(
            button(ui, row())
                .key(format!("{key_prefix}-{suffix}"))
                .role("radio")
                .checked(selected)
                .label(label)
                .help(label)
                .h(btn_h)
                .px(5.)
                .gap(5.)
                .flex_basis(0.)
                .grow(1.)
                .min_w(0.)
                .center()
                .radius(5.)
                .fill(if selected {
                    if idx == 0 {
                        ui.raised
                    } else {
                        ui.accent.alpha(if ui.dark { 0.20 } else { 0.14 })
                    }
                } else {
                    rune::Color::TRANSPARENT
                })
                .on_press(move |s: &mut AppState| {
                    s.set_machine_network_mode(&host, share, mode);
                })
                .child(symbol(icon, if compact { 12.5 } else { 13.5 }, tone).shrink_by(0.))
                .child(
                    text(label)
                        .font(label_font(font_size, if selected { 620. } else { 500. }))
                        .color(tone)
                        .min_w(0.)
                        .shrink()
                        .truncate_fade(),
                ),
        );
    }
    bar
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
            if snapshot.service == Service::Other || duration.as_millis() >= 200 {
                ui.warning
            } else {
                ui.muted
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
            || matches!(snapshot.as_ref().map(|s|s.reading),Some(crate::latency::Reading::Timed(d)) if d.as_millis()>=200);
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
                            &RESTORE_TAB,
                            |s, _| s.retry_latency(),
                        )
                        .size(26., 26.),
                    ),
            );
        }
        if let Some(summary) = state.daemon_summary(&machine.id)
            && (!summary.up_to_date || summary.upgrading)
        {
            let mut tip = format!(
                "{}\nDaemon: {}\nPID: {}",
                summary.platform, summary.build, summary.pid
            );
            if !summary.up_to_date {
                tip.push_str(&format!("\nRetty: {}", summary.expected_short_build));
                if !summary.has_payload {
                    tip.push('\n');
                    tip.push_str(&tr!(ui, "daemon.noPayload", platform = summary.platform));
                }
            }
            let mut daemon_row = row()
                .key("tools-daemon-version")
                .w_full()
                .center_y()
                .gap(6.)
                .help(tip)
                .child(text("Daemon").font(label_font(12., 550.)).color(ui.muted))
                .child(
                    text(summary.short_build)
                        .font(label_font(12., 500.).mono())
                        .color(ui.warning)
                        .grow(1.)
                        .min_w(0.)
                        .truncate_fade(),
                );
            if summary.upgrading {
                daemon_row = daemon_row.child(spinner(ui, 12., ui.accent)).child(
                    text(tr!(ui, "daemon.upgrading"))
                        .font(label_font(12., 550.))
                        .color(ui.accent),
                );
            } else if summary.can_upgrade {
                let upgrade_host = machine.id.clone();
                daemon_row = daemon_row.child(
                    text_button(
                        ui,
                        "tools-daemon-upgrade",
                        tr!(ui, "daemon.upgradeNow"),
                        true,
                        move |s, _| s.upgrade_daemon(&upgrade_host),
                    )
                    .h(28.)
                    .px(10.),
                );
            } else {
                daemon_row = daemon_row.child(
                    text(tr!(ui, "daemon.outdated"))
                        .font(label_font(12., 600.))
                        .color(ui.warning),
                );
            }
            connection = connection.child(daemon_row);
        }
        if expanded
            && let Some(snap) = snapshot.as_ref()
            && let Some((history, _)) = latency_history(ui, snap)
        {
            connection = connection
                .child(history)
                .child(latency_summary_row(ui, &snap.history));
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
    let mut forwards = col().w_full().gap(8.).child(
        row()
            .w_full()
            .center_y()
            .gap(9.)
            .child(symbol(&PORT_FORWARD, 16., ui.muted))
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
            form_card = form_card.child(
                text(error.clone())
                    .key("tools-forward-error")
                    .font(label_font(12., 500.))
                    .color(ui.warning)
                    .w_full()
                    .wrap_anywhere(),
            );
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
        let (id, port, pinned) = (mapping.id, mapping.local_port, mapping.pinned);
        let mut item = col()
            .key(format!("forward-{id}"))
            .w_full()
            .gap(6.0)
            .px(13.)
            .py(11.)
            .radius(10.)
            .fill(ui.field_bg)
            .border(1., ui.hairline)
            .child(
                text(forward_label(ui, mapping))
                    .font(type_::MONO_CAPTION)
                    .color(ui.foreground)
                    .w_full()
                    .wrap_anywhere(),
            )
            .child(
                text(tr!(
                    ui,
                    "tools.connections",
                    count = mapping.active_connections,
                    idle = idle_label(ui, mapping.last_used.elapsed().as_secs()),
                    pinned = if pinned {
                        format!(" · {}", tr!(ui, "tools.isPinned"))
                    } else {
                        String::new()
                    }
                ))
                .font(type_::LABEL)
                .color(ui.muted)
                .w_full()
                .wrap_anywhere(),
            )
            .child(
                row()
                    .key(format!("forward-traffic-{id}"))
                    .w_full()
                    .center_y()
                    .gap(10.)
                    .flex_wrap()
                    .child(
                        text(tr!(
                            ui,
                            "netTraffic.totalCount",
                            count = mapping.total_connections
                        ))
                        .font(label_font(12., 450.))
                        .color(ui.muted)
                        .nowrap(),
                    )
                    .child(
                        text(tr!(
                            ui,
                            "netTraffic.failedCount",
                            count = mapping.failed_connections
                        ))
                        .font(label_font(12., 450.))
                        .color(if mapping.failed_connections > 0 {
                            ui.danger
                        } else {
                            ui.muted
                        })
                        .nowrap(),
                    )
                    .child(
                        text(format!(
                            "↑ {} · ↓ {}",
                            crate::network_state::format_bytes(mapping.tx_bytes),
                            crate::network_state::format_bytes(mapping.rx_bytes)
                        ))
                        .font(label_font(12., 450.).mono())
                        .color(ui.body)
                        .nowrap(),
                    ),
            );
        if let Some(error) = &mapping.last_error {
            item = item.child(
                text(error.clone())
                    .font(type_::LABEL)
                    .color(ui.warning)
                    .w_full()
                    .wrap_anywhere(),
            );
        }
        let link = state
            .forward_urls
            .get(&id)
            .cloned()
            .unwrap_or_else(|| format!("http://127.0.0.1:{port}/"));
        let copy = link.clone();
        item = item.child(
            row()
                .gap(6.0)
                .pt(2.0)
                .center_y()
                .flex_wrap()
                .child(
                    text_button(
                        ui,
                        format!("forward-open-{id}"),
                        tr!(ui, "file.open"),
                        false,
                        move |s: &mut AppState, tx: &mut Tx| {
                            if let Err(e) = tx.open_url(&link) {
                                s.warn(tr!("tools.openError", error = format_args!("{e:?}")));
                            }
                        },
                    )
                    .h(28.0)
                    .px(10.0),
                )
                .child(
                    glyph_button(
                        ui,
                        format!("forward-copy-{id}"),
                        tr!(ui, "tools.copy"),
                        &COPY,
                        move |s, tx| {
                            tx.copy(copy.clone());
                            s.acknowledge(tr!("tools.copied"));
                        },
                    )
                    .size(28., 28.),
                )
                .child(
                    text_button(
                        ui,
                        format!("forward-pin-{id}"),
                        if pinned {
                            tr!(ui, "tools.unpin")
                        } else {
                            tr!(ui, "tools.pin")
                        },
                        false,
                        move |s: &mut AppState, _: &mut Tx| {
                            s.forwards.set_pinned(id, !pinned);
                        },
                    )
                    .h(28.0)
                    .px(10.0),
                )
                .child(
                    text_button(
                        ui,
                        format!("forward-close-{id}"),
                        tr!(ui, "terminal.dismiss"),
                        false,
                        move |s: &mut AppState, _: &mut Tx| {
                            s.forwards.close(id);
                            s.forward_urls.remove(&id);
                        },
                    )
                    .h(28.0)
                    .px(10.0),
                ),
        );
        forwards = forwards.child(item);
    }

    let sharing = if let Some(machine) = machine.filter(|m| !m.is_local()) {
        let description = if let Some(port) = state.shared_port(machine_id) {
            tr!(ui, "tools.shared", port = port)
        } else if machine.share_network {
            tr!(ui, "tools.requested").into()
        } else {
            tr!(ui, "tools.unshared").into()
        };
        #[cfg(unix)]
        let mut block = col()
            .w_full()
            .gap(8.)
            .child(
                row()
                    .w_full()
                    .center_y()
                    .gap(8.)
                    .child(symbol(
                        &GLOBE,
                        16.,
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
                            .grow(1.)
                            .truncate_fade(),
                    ),
            )
            .child(network_mode_segmented(ui, machine, "detail-net", false))
            .child(
                text(description)
                    .font(label_font(12., 480.))
                    .color(ui.muted)
                    .w_full()
                    .wrap_anywhere(),
            );
        #[cfg(unix)]
        if machine.share_network
            && machine.network_share_mode == crate::config::NetworkShareMode::Auto
            && let Some(card) = super::tools_network::helper_status_card(ui, state, machine, online)
        {
            block = block.child(card);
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
    if endpoint.is_some()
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
        let actions = row()
            .w_full()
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
                    .on_press(|s: &mut AppState| s.net_ui.details_open = !s.net_ui.details_open)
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
        let actions = if online && m.remote_daemon {
            let id = m.id.clone();
            actions.child(
                button(ui, row())
                    .key("tools-disconnect")
                    .role("button")
                    .label(tr!(ui, "host.detach"))
                    .help(tr!(ui, "host.detachHelp"))
                    .h(30.)
                    .gap(6.)
                    .px(6.)
                    .center_y()
                    .radius(6.)
                    .on_press(move |s: &mut AppState| {
                        if let Panel::Overview {
                            inspect_machine, ..
                        } = &mut s.panel
                        {
                            *inspect_machine = None;
                        }
                        s.net_ui.close_controls();
                        s.detach_host(&id);
                    })
                    .child(symbol(&UNPLUG, 15., ui.danger))
                    .child(
                        text(tr!(ui, "host.detach"))
                            .font(label_font(12., 530.))
                            .color(ui.danger),
                    ),
            )
        } else {
            actions
        };
        scroll = scroll.child(divider()).child(actions);
        if state.net_ui.details_open {
            scroll = scroll.child(super::tools_network::traffic_section(ui, state, machine_id));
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

/// Equal-height resizable machine control card rendered beside Overview Graph.
/// On narrow viewports (`full_width == true`), replaces the graph card with a Back header.
pub(super) fn machine_detail_panel(
    ui: &Ui,
    state: &AppState,
    machine_id: &str,
    full_width: bool,
    width: f32,
) -> El {
    let machine = state.config.machine(machine_id);
    let name = machine
        .map(|m| m.display_name(ui.messages).to_owned())
        .unwrap_or_else(|| machine_id.to_owned());
    let destination = machine
        .and_then(|m| {
            m.destination().map(|mut d| {
                if let Some(port) = m.port {
                    d.push_str(&format!(":{port}"));
                }
                d
            })
        })
        .unwrap_or_else(|| tr!(ui, "tools.title").to_owned());
    let rtt_suffix = machine
        .and_then(|m| state.connection_endpoint(m))
        .and_then(|ep| state.probes.get(&ep))
        .and_then(|reading| match reading {
            crate::latency::Reading::Timed(d) => Some(latency_duration(d)),
            crate::latency::Reading::TimedOut => Some(tr!(ui, "latency.timeout").to_owned()),
            crate::latency::Reading::Unreachable => Some(tr!(ui, "latency.unreachable").to_owned()),
            _ => None,
        });
    let subline = match rtt_suffix {
        Some(rtt) => format!("{destination} · {rtt}"),
        None => destination.clone(),
    };
    let presence = state.machine_presence(machine_id);
    let online = machine.is_some_and(crate::config::Machine::is_local) || presence.connected;
    let is_local = machine.is_some_and(crate::config::Machine::is_local);
    let edit_id = machine_id.to_owned();
    let more_id = machine_id.to_owned();

    let mut identity_help = destination;
    if machine_id == state.current_machine_id() && state.machine_home.is_none() {
        identity_help.push_str(&format!("\n{}", state.daemon_label()));
    } else {
        #[cfg(unix)]
        if let Some(status) = state.hosts.label(machine_id) {
            identity_help.push_str(&format!("\n{status}"));
        }
    }
    #[cfg(unix)]
    if let Some(route) = state.hosts.route_label(machine_id)
        && !route.is_empty()
    {
        identity_help.push_str(&format!("\n{route}"));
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
            "tools-machine",
            tr!(ui, "machine.edit"),
            &SLIDERS,
            move |s, _| s.edit_server(&edit_id),
        ))
        .child(glyph_button(
            ui,
            "detail-panel-more",
            tr!(ui, "machine.actions"),
            &MORE,
            move |s, _| {
                s.open_overview_menu(crate::app::OverviewMenu::DetailMachine(more_id.clone()))
            },
        ))
        .child(glyph_button(
            ui,
            "detail-panel-close",
            tr!(ui, "control.closeDetails"),
            &CLOSE,
            |s, _| s.clear_inspected_machine(),
        ));

    let border_color = ui.foreground.alpha(if ui.dark { 0.06 } else { 0.085 });
    let mut panel = col()
        .key("overview-machine-detail")
        .h_full()
        .min_h(0.)
        .radius(CARD_RADIUS)
        .clip_rounded(CARD_RADIUS)
        .fill(ui.panel_bg)
        .border(1., border_color)
        .child(header)
        .child(connections_body(ui, state, machine_id));
    if full_width {
        panel = panel.w_full().grow(1.).min_w(0.);
    } else {
        panel = panel.w(width).shrink_by(0.);
    }
    panel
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
