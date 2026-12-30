//! Settings -> Servers & Network Topology page.
//! Visualizes true physical network hops:
//! - Direct servers branch from Local (multiple backup routes draw as clean parallel curves).
//! - SSH ProxyJump servers branch from their Jump Host machine with an amber hop curve.
//! - Standalone Blind Relay routes (`retty relay serve`) render an explicit dashed violet
//!   Relay Hub intermediate node between Local and the NAT-bound target server.

use super::graph_canvas::{self, CurveEdge, LayoutParams, TreeSpec};
use super::*;
use crate::config::{Machine, ResolvedRoute};
use crate::latency::{Endpoint, Reading};
use std::collections::{HashMap, HashSet};

const TOPO_LOCAL_W: f32 = 164.;
const TOPO_RELAY_W: f32 = 224.;
const TOPO_SERVER_W: f32 = 264.;
const TOPO_NODE_H: f32 = 60.;
const TOPO_RELAY_H: f32 = 54.;
const TOPO_COL_GAP: f32 = 72.;
const TOPO_ROW_GAP: f32 = 16.;

#[derive(Clone, Copy, PartialEq, Eq)]
enum RouteKind {
    Direct,
    Jump,
    Relay,
}

fn route_kind(route: &ResolvedRoute) -> RouteKind {
    if route.relay.is_some() {
        RouteKind::Relay
    } else if route
        .proxy_jump
        .as_deref()
        .is_some_and(|j| !j.trim().is_empty())
    {
        RouteKind::Jump
    } else {
        RouteKind::Direct
    }
}

fn route_kind_label(ui: &Ui, kind: RouteKind) -> &'static str {
    match kind {
        RouteKind::Direct => tr!(ui, "servers.routeKindDirect"),
        RouteKind::Jump => tr!(ui, "servers.routeKindJump"),
        RouteKind::Relay => tr!(ui, "servers.routeKindRelay"),
    }
}

fn legend_swatch(ui: &Ui, label: &'static str, color: rune::Color) -> El {
    row()
        .shrink_by(0.)
        .center_y()
        .gap(5.)
        .child(el().w(14.).h(2.).radius(1.).fill(color).shrink_by(0.))
        .child(
            text(label)
                .font(label_font(11.5, 500.))
                .color(ui.muted)
                .nowrap(),
        )
}

fn primary_route_kind(routes: &[ResolvedRoute]) -> RouteKind {
    if routes.iter().any(|r| route_kind(r) == RouteKind::Relay) {
        RouteKind::Relay
    } else if routes.iter().any(|r| route_kind(r) == RouteKind::Jump) {
        RouteKind::Jump
    } else {
        RouteKind::Direct
    }
}

fn route_edge_summary(ui: &Ui, routes: &[ResolvedRoute]) -> String {
    let mut labels = Vec::new();
    for kind in [RouteKind::Direct, RouteKind::Jump, RouteKind::Relay] {
        if routes.iter().any(|r| route_kind(r) == kind) {
            labels.push(route_kind_label(ui, kind));
        }
    }
    let count_text = tr!(ui, "servers.routeCount", count = routes.len());
    if labels.is_empty() {
        count_text
    } else {
        format!("{count_text} · {}", labels.join("/"))
    }
}

/// Immediate hop parent for a single route: either another configured SSH server
/// (`ProxyJump` or `relay.jump_machine_id`) or a standalone public Blind Relay Hub.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
enum RouteParent {
    Local,
    Machine(String),
    RelayHub(String),
}

fn resolve_route_parent(self_id: &str, route: &ResolvedRoute, remotes: &[&Machine]) -> RouteParent {
    if let Some(relay) = &route.relay {
        if let Some(jump_id) = relay.jump_machine_id.as_deref()
            && jump_id != self_id
            && remotes.iter().any(|m| m.id == jump_id)
        {
            return RouteParent::Machine(jump_id.to_owned());
        }
        let server = relay.server.trim();
        if !server.is_empty() {
            return RouteParent::RelayHub(server.to_owned());
        }
    }
    if let Some(jump_spec) = route.proxy_jump.as_deref().map(str::trim)
        && !jump_spec.is_empty()
    {
        let hop = jump_spec.rsplit(',').next().unwrap_or(jump_spec).trim();
        let without_user = hop.rsplit_once('@').map_or(hop, |(_, h)| h);
        let host_only = without_user
            .strip_prefix('[')
            .and_then(|s| s.split(']').next())
            .unwrap_or_else(|| without_user.split(':').next().unwrap_or(without_user));
        if let Some(found) = remotes.iter().find(|m| {
            m.id != self_id
                && (m.id.eq_ignore_ascii_case(hop)
                    || m.name.eq_ignore_ascii_case(hop)
                    || m.host
                        .as_deref()
                        .is_some_and(|h| h.eq_ignore_ascii_case(host_only))
                    || m.routes
                        .iter()
                        .any(|r| r.host.eq_ignore_ascii_case(host_only)))
        }) {
            return RouteParent::Machine(found.id.clone());
        }
    }
    RouteParent::Local
}

#[derive(Clone, Copy)]
enum TopoNode<'a> {
    Local,
    RelayHub(&'a str),
    Server(&'a Machine),
}

struct TopologyGraph<'a> {
    specs: Vec<TreeSpec>,
    nodes: Vec<TopoNode<'a>>,
    machine_idx: HashMap<&'a str, usize>,
    relay_idx: HashMap<String, usize>,
    relay_hosts: HashSet<String>,
}

fn build_topology_graph<'a>(remotes: &'a [&'a Machine]) -> TopologyGraph<'a> {
    let by_id: HashMap<&'a str, &'a Machine> =
        remotes.iter().map(|m| (m.id.as_str(), *m)).collect();
    let mut relay_hosts = HashSet::new();
    let mut machine_parent: HashMap<&'a str, RouteParent> = HashMap::new();

    for &m in remotes {
        let routes = m.all_routes();
        let mut parents = Vec::new();
        for route in &routes {
            let p = resolve_route_parent(&m.id, route, remotes);
            if let RouteParent::Machine(ref pid) = p {
                relay_hosts.insert(pid.clone());
            }
            parents.push(p);
        }
        // Place machine under a non-local parent when every route goes through that same hop.
        let chosen = if !parents.is_empty() && parents.iter().all(|p| p == &parents[0]) {
            parents[0].clone()
        } else {
            RouteParent::Local
        };
        machine_parent.insert(m.id.as_str(), chosen);
    }

    // Break any cycle in machine-to-machine parent links deterministically.
    for &m in remotes {
        let Some(RouteParent::Machine(cursor)) = machine_parent.get(m.id.as_str()).cloned() else {
            continue;
        };
        let mut seen = HashSet::new();
        seen.insert(m.id.as_str());
        let mut walk: Option<String> = Some(cursor);
        while let Some(cur) = walk {
            if !seen.insert(by_id.get(cur.as_str()).map_or("", |mm| mm.id.as_str())) {
                machine_parent.insert(m.id.as_str(), RouteParent::Local);
                break;
            }
            walk = match machine_parent.get(cur.as_str()) {
                Some(RouteParent::Machine(next)) => Some(next.clone()),
                _ => None,
            };
        }
    }

    let mut machine_children: HashMap<&'a str, Vec<&'a str>> = HashMap::new();
    let mut relay_children: HashMap<String, Vec<&'a str>> = HashMap::new();
    let mut relay_order: Vec<String> = Vec::new();
    let mut direct_roots: Vec<&'a str> = Vec::new();

    for &m in remotes {
        match machine_parent.get(m.id.as_str()) {
            Some(RouteParent::Machine(pid)) => {
                if let Some(parent_m) = by_id.get(pid.as_str()) {
                    machine_children
                        .entry(parent_m.id.as_str())
                        .or_default()
                        .push(m.id.as_str());
                } else {
                    direct_roots.push(m.id.as_str());
                }
            }
            Some(RouteParent::RelayHub(server)) => {
                if !relay_children.contains_key(server) {
                    relay_order.push(server.clone());
                }
                relay_children
                    .entry(server.clone())
                    .or_default()
                    .push(m.id.as_str());
            }
            _ => direct_roots.push(m.id.as_str()),
        }
    }

    let mut specs = vec![TreeSpec {
        width: TOPO_LOCAL_W,
        height: TOPO_NODE_H,
        children: Vec::new(),
    }];
    let mut nodes = vec![TopoNode::Local];
    let mut machine_idx: HashMap<&'a str, usize> = HashMap::new();
    let mut relay_idx: HashMap<String, usize> = HashMap::new();
    let mut visited: HashSet<&'a str> = HashSet::new();

    #[allow(clippy::too_many_arguments)]
    fn append_machine<'a>(
        id: &'a str,
        parent_idx: usize,
        by_id: &HashMap<&'a str, &'a Machine>,
        machine_children: &HashMap<&'a str, Vec<&'a str>>,
        visited: &mut HashSet<&'a str>,
        specs: &mut Vec<TreeSpec>,
        nodes: &mut Vec<TopoNode<'a>>,
        machine_idx: &mut HashMap<&'a str, usize>,
    ) {
        if !visited.insert(id) {
            return;
        }
        let Some(&machine) = by_id.get(id) else {
            return;
        };
        let idx = specs.len();
        specs.push(TreeSpec {
            width: TOPO_SERVER_W,
            height: TOPO_NODE_H,
            children: Vec::new(),
        });
        nodes.push(TopoNode::Server(machine));
        machine_idx.insert(id, idx);
        specs[parent_idx].children.push(idx);
        if let Some(kids) = machine_children.get(id) {
            for &kid in kids {
                append_machine(
                    kid,
                    idx,
                    by_id,
                    machine_children,
                    visited,
                    specs,
                    nodes,
                    machine_idx,
                );
            }
        }
    }

    // 1. Direct servers (and their Jump/Relay children) first.
    for &id in &direct_roots {
        append_machine(
            id,
            0,
            &by_id,
            &machine_children,
            &mut visited,
            &mut specs,
            &mut nodes,
            &mut machine_idx,
        );
    }

    // 2. Standalone Blind Relay Hubs + their downstream NAT-bound servers.
    for server in &relay_order {
        // Borrow `&'a str` from the first server's route so `TopoNode::RelayHub` carries zero allocations.
        let Some(first_child_id) = relay_children.get(server).and_then(|v| v.first().copied())
        else {
            continue;
        };
        let server_ref: &'a str = by_id
            .get(first_child_id)
            .and_then(|m| {
                m.routes.iter().find_map(|r| {
                    r.relay
                        .as_ref()
                        .map(|rel| rel.server.trim())
                        .filter(|s| *s == server.as_str())
                })
            })
            .unwrap_or("");
        let hub_idx = specs.len();
        specs.push(TreeSpec {
            width: TOPO_RELAY_W,
            height: TOPO_RELAY_H,
            children: Vec::new(),
        });
        nodes.push(TopoNode::RelayHub(server_ref));
        relay_idx.insert(server.clone(), hub_idx);
        specs[0].children.push(hub_idx);
        if let Some(kids) = relay_children.get(server) {
            for &kid in kids {
                append_machine(
                    kid,
                    hub_idx,
                    &by_id,
                    &machine_children,
                    &mut visited,
                    &mut specs,
                    &mut nodes,
                    &mut machine_idx,
                );
            }
        }
    }

    // Safety net: ensure every remote machine appears even in degenerate graphs.
    for &m in remotes {
        if !visited.contains(m.id.as_str()) {
            append_machine(
                m.id.as_str(),
                0,
                &by_id,
                &machine_children,
                &mut visited,
                &mut specs,
                &mut nodes,
                &mut machine_idx,
            );
        }
    }

    TopologyGraph {
        specs,
        nodes,
        machine_idx,
        relay_idx,
        relay_hosts,
    }
}

fn parallel_offsets(count: usize) -> &'static [f32] {
    match count {
        0 | 1 => &[0.0],
        2 => &[-6.0, 6.0],
        3 => &[-9.0, 0.0, 9.0],
        _ => &[-12.0, -4.0, 4.0, 12.0],
    }
}

fn local_topology_node(ui: &Ui, local_name: String) -> El {
    row()
        .key("topo-node-local")
        .w(TOPO_LOCAL_W)
        .h(TOPO_NODE_H)
        .shrink_by(0.)
        .px(12.)
        .center_y()
        .gap(10.)
        .radius(10.)
        .fill(ui.raised)
        .border(1., ui.accent.alpha(0.42))
        .help(tr!(ui, "servers.topologyLocalRole"))
        .child(
            row()
                .size(32., 32.)
                .shrink_by(0.)
                .center()
                .radius(8.)
                .fill(ui.accent.alpha(if ui.dark { 0.16 } else { 0.12 }))
                .child(symbol(&LAPTOP, 16., ui.accent)),
        )
        .child(
            col()
                .min_w(0.)
                .grow(1.)
                .gap(2.)
                .child(
                    text(local_name)
                        .min_w(0.)
                        .truncate_fade()
                        .font(label_font(13.5, 650.))
                        .color(ui.foreground),
                )
                .child(
                    text(tr!(ui, "servers.topologyLocalSub"))
                        .min_w(0.)
                        .truncate_fade()
                        .font(label_font(11., 480.))
                        .color(ui.muted),
                ),
        )
}

fn relay_hub_node(ui: &Ui, server: &str) -> El {
    row()
        .key(format!("topo-relay-{server}"))
        .w(TOPO_RELAY_W)
        .h(TOPO_RELAY_H)
        .shrink_by(0.)
        .px(11.)
        .center_y()
        .gap(9.)
        .radius(10.)
        .fill(ui.accent.alpha(if ui.dark { 0.08 } else { 0.06 }))
        .border(1., ui.accent.alpha(if ui.dark { 0.45 } else { 0.38 }))
        .border_dash(5., 3.)
        .help(tr!(ui, "servers.topologyRelayHubHelp"))
        .child(
            row()
                .size(28., 28.)
                .shrink_by(0.)
                .center()
                .radius(7.)
                .fill(ui.accent.alpha(if ui.dark { 0.16 } else { 0.12 }))
                .child(symbol(&GLOBE, 14.5, ui.accent)),
        )
        .child(
            col()
                .min_w(0.)
                .grow(1.)
                .gap(1.)
                .child(
                    text(tr!(ui, "servers.topologyRelayHub"))
                        .font(label_font(12., 620.))
                        .color(ui.accent)
                        .nowrap(),
                )
                .child(
                    text(server.to_owned())
                        .min_w(0.)
                        .truncate_fade()
                        .font(label_font(11.5, 480.).mono())
                        .color(ui.muted),
                ),
        )
}

fn server_topology_node(
    ui: &Ui,
    state: &AppState,
    machine: &Machine,
    relay_hosts: &HashSet<String>,
) -> El {
    use crate::core::host_lifecycle::HostPhase;

    let routes = machine.all_routes();
    let kind = primary_route_kind(&routes);
    let phase = state.host_phase(&machine.id);
    let online = phase == HostPhase::Attached;
    let detached = phase == HostPhase::Detached;
    let connecting = state.machine_presence(&machine.id).connecting;
    let is_bastion = relay_hosts.contains(&machine.id);

    let dot_color = if online {
        ui.online
    } else if connecting {
        ui.warning
    } else if detached {
        ui.accent
    } else {
        ui.faint
    };
    let border_color = if online {
        ui.online.alpha(0.42)
    } else if connecting {
        ui.warning.alpha(0.48)
    } else if kind == RouteKind::Jump {
        ui.warning.alpha(0.32)
    } else if kind == RouteKind::Relay {
        ui.accent.alpha(0.35)
    } else {
        ui.border
    };
    let phase_label = match phase {
        HostPhase::Attached => tr!(ui, "host.phaseAttached"),
        HostPhase::Detached => tr!(ui, "host.phaseDetached"),
        HostPhase::Idle => tr!(ui, "host.phaseIdle"),
    };

    #[cfg(unix)]
    let active_route_id = state.hosts.route_id(&machine.id);
    #[cfg(not(unix))]
    let active_route_id: Option<String> = None;

    let primary_route = active_route_id
        .as_deref()
        .and_then(|rid| routes.iter().find(|r| r.id == rid))
        .or_else(|| routes.first());

    let subtitle = primary_route
        .map(|r| {
            let mut dest = match r.user.as_deref().filter(|u| !u.is_empty()) {
                Some(u) => format!("{u}@{}", r.host),
                None => r.host.clone(),
            };
            if let Some(p) = r.port.filter(|&p| p != 22) {
                dest.push_str(&format!(":{p}"));
            }
            dest
        })
        .or_else(|| machine.destination())
        .unwrap_or_default();

    let rtt_reading: Option<(String, rune::Color)> = if online {
        let ep = state
            .connection_endpoint(machine)
            .or_else(|| Endpoint::machine(machine));
        ep.and_then(|e| match state.probes.get(&e)? {
            Reading::Timed(d) => Some((latency_duration(d), terminal_latency_color(ui, d))),
            _ => None,
        })
    } else {
        None
    };

    let name = machine.display_name(ui.messages).to_owned();
    let mut tooltip_lines = vec![format!("{name} · {phase_label}")];
    for (idx, r) in routes.iter().enumerate() {
        let tag = r.display_label(ui.messages);
        let detail = if let Some(relay) = &r.relay {
            format!("{} (relay://{})", r.host, relay.server)
        } else {
            r.target_summary()
        };
        tooltip_lines.push(format!("{}. {tag} · {detail}", idx + 1));
    }
    if routes.is_empty() && !subtitle.is_empty() {
        tooltip_lines.push(subtitle.clone());
    }
    tooltip_lines.push(route_edge_summary(ui, &routes));
    if is_bastion {
        tooltip_lines.push(tr!(ui, "servers.relayHostBadge").to_owned());
    }
    if machine.share_network {
        tooltip_lines.push(tr!(ui, "servers.networkShareOn").to_owned());
    }

    let top_line = row()
        .w_full()
        .center_y()
        .gap(7.)
        .child(dot(dot_color).shrink_by(0.))
        .child(
            text(name.clone())
                .min_w(0.)
                .grow(1.)
                .truncate_fade()
                .font(label_font(13.5, 620.))
                .color(ui.foreground),
        )
        .children(rtt_reading.map(|(ms, tone)| {
            text(ms)
                .font(label_font(11.5, 600.).mono())
                .color(tone)
                .nowrap()
        }));

    let bottom_line = row()
        .w_full()
        .center_y()
        .gap(6.)
        .child(
            text(subtitle)
                .min_w(0.)
                .grow(1.)
                .truncate_fade()
                .font(label_font(11.5, 470.).mono())
                .color(ui.muted),
        )
        .children((online && machine.share_network).then(|| {
            let (icon, tone, kind) = match machine.network_share_mode {
                crate::config::NetworkShareMode::Auto | crate::config::NetworkShareMode::Tun => (
                    &NET_PROXY_TRANSPARENT,
                    ui.accent,
                    tooltip::ProxyTooltipKind::Transparent,
                ),
                crate::config::NetworkShareMode::Env => {
                    (&NET_PROXY_ENV, ui.online, tooltip::ProxyTooltipKind::Env)
                }
            };
            symbol(icon, 14., tone)
                .help(tooltip::proxy_shield(ui, kind, None, None))
                .shrink_by(0.)
        }));

    let node_id = machine.id.clone();
    button(ui, col())
        .key(format!("topo-node-{}", machine.id))
        .role("button")
        .label(name)
        .help(tooltip::lines(&tooltip_lines))
        .w_full()
        .h_full()
        .px(12.)
        .py(9.)
        .gap(4.)
        .center_y()
        .radius(10.)
        .fill(ui.raised)
        .border(1., border_color)
        .hover_border(ui.accent.alpha(0.72))
        .on_press(move |s: &mut AppState| {
            s.select_server(&node_id);
        })
        .child(top_line)
        .child(bottom_line)
}

fn topology(ui: &Ui, state: &AppState) -> El {
    let local = state.config.machines.iter().find(|m| m.is_local());
    let remotes: Vec<&Machine> = state
        .config
        .machines
        .iter()
        .filter(|m| !m.is_local())
        .collect();
    let local_name = local
        .map(|m| m.display_name(ui.messages))
        .unwrap_or_else(|| tr!(ui, "machine.local"))
        .to_owned();

    let total = remotes.len();
    let online_count = remotes
        .iter()
        .filter(|m| state.machine_active(&m.id))
        .count();
    let mut direct_routes = 0usize;
    let mut jump_routes = 0usize;
    let mut relay_routes = 0usize;
    for m in &remotes {
        for route in m.all_routes() {
            match route_kind(&route) {
                RouteKind::Direct => direct_routes += 1,
                RouteKind::Jump => jump_routes += 1,
                RouteKind::Relay => relay_routes += 1,
            }
        }
    }

    let mut summary_parts = vec![tr!(
        ui,
        "servers.topologySummary",
        total = total,
        online = online_count
    )];
    if direct_routes > 0 {
        summary_parts.push(tr!(
            ui,
            "servers.topologySummaryDirect",
            count = direct_routes
        ));
    }
    if jump_routes > 0 {
        summary_parts.push(tr!(ui, "servers.topologySummaryJump", count = jump_routes));
    }
    if relay_routes > 0 {
        summary_parts.push(tr!(
            ui,
            "servers.topologySummaryRelay",
            count = relay_routes
        ));
    }

    let header = row()
        .w_full()
        .min_h(42.)
        .px(16.)
        .py(8.)
        .center_y()
        .gap(12.)
        .flex_wrap()
        .shrink_by(0.)
        .fill(ui.foreground.alpha(if ui.dark { 0.02 } else { 0.025 }))
        .border_sides([0., 0., 1., 0.], ui.hairline)
        .child(
            text(summary_parts.join(" · "))
                .min_w(0.)
                .grow(1.)
                .truncate_fade()
                .font(label_font(12., 520.))
                .color(ui.muted),
        )
        .child(
            row()
                .shrink_by(0.)
                .center_y()
                .gap(14.)
                .child(legend_swatch(
                    ui,
                    tr!(ui, "servers.topologyOnline"),
                    ui.online,
                ))
                .child(legend_swatch(
                    ui,
                    tr!(ui, "servers.routeKindDirect"),
                    ui.foreground.alpha(0.32),
                ))
                .child(legend_swatch(
                    ui,
                    tr!(ui, "servers.routeKindJump"),
                    ui.warning,
                ))
                .child(legend_swatch(
                    ui,
                    tr!(ui, "servers.routeKindRelay"),
                    ui.accent,
                )),
        );

    let diagram_body = if remotes.is_empty() {
        row()
            .key("servers-topology-canvas")
            .w_full()
            .grow(1.)
            .center()
            .gap(16.)
            .px(24.)
            .py(36.)
            .child(local_topology_node(ui, local_name))
            .child(
                el().w(32.)
                    .h(1.5)
                    .shrink_by(0.)
                    .fill(ui.foreground.alpha(0.18)),
            )
            .child(
                text(tr!(ui, "servers.topologyEmpty"))
                    .font(label_font(13., 500.))
                    .color(ui.muted),
            )
    } else {
        let graph = build_topology_graph(&remotes);
        let layout = graph_canvas::layout_forest(
            &graph.specs,
            &[0],
            LayoutParams {
                col_gap: TOPO_COL_GAP,
                row_gap: TOPO_ROW_GAP,
                tree_gap: 18.,
                pad_x: 24.,
                pad_y: 24.,
            },
        );

        let mut standby_edges: Vec<CurveEdge> = Vec::new();
        let mut primary_edges: Vec<CurveEdge> = Vec::new();

        // 1. Local -> RelayHub uplink edges.
        for (relay_server, &hub_idx) in &graph.relay_idx {
            let any_online = remotes.iter().any(|m| {
                state.host_phase(&m.id) == crate::core::host_lifecycle::HostPhase::Attached
                    && m.all_routes().iter().any(|r| {
                        r.relay
                            .as_ref()
                            .is_some_and(|rel| rel.server.trim() == relay_server.as_str())
                    })
            });
            primary_edges.push(CurveEdge {
                from: layout.boxes[0].right_port(),
                to: layout.boxes[hub_idx].left_port(),
                color: ui.accent.alpha(if any_online { 0.85 } else { 0.58 }),
                width: 1.8,
                draw_ports: true,
            });
        }

        // 2. Per-route curves to each Server node (multiple routes render as parallel curves!).
        for &machine in &remotes {
            let Some(&child_idx) = graph.machine_idx.get(machine.id.as_str()) else {
                continue;
            };
            let routes = machine.all_routes();
            let phase = state.host_phase(&machine.id);
            let online = phase == crate::core::host_lifecycle::HostPhase::Attached;
            let detached = phase == crate::core::host_lifecycle::HostPhase::Detached;
            let connecting = state.machine_presence(&machine.id).connecting;

            #[cfg(unix)]
            let active_route_id = state.hosts.route_id(&machine.id);
            #[cfg(not(unix))]
            let active_route_id: Option<String> = None;
            let active_idx = active_route_id
                .as_deref()
                .and_then(|rid| routes.iter().position(|r| r.id == rid))
                .unwrap_or(0);

            if routes.is_empty() {
                standby_edges.push(CurveEdge {
                    from: layout.boxes[0].right_port(),
                    to: layout.boxes[child_idx].left_port(),
                    color: ui.foreground.alpha(0.24),
                    width: 1.5,
                    draw_ports: true,
                });
                continue;
            }

            // Cap drawn parallel curves at 4 so cards stay uncluttered even with many routes.
            let mut shown: Vec<usize> = (0..routes.len()).take(4).collect();
            if active_idx >= shown.len() && active_idx < routes.len() {
                shown[3] = active_idx;
            }
            let offsets = parallel_offsets(shown.len());

            for (slot, route_i) in shown.into_iter().enumerate() {
                let route = &routes[route_i];
                let is_primary = route_i == active_idx;
                let parent_idx = match resolve_route_parent(&machine.id, route, &remotes) {
                    RouteParent::Local => 0,
                    RouteParent::Machine(pid) => {
                        graph.machine_idx.get(pid.as_str()).copied().unwrap_or(0)
                    }
                    RouteParent::RelayHub(srv) => graph.relay_idx.get(&srv).copied().unwrap_or(0),
                };
                let dy = offsets[slot];
                let mut from = layout.boxes[parent_idx].right_port();
                let mut to = layout.boxes[child_idx].left_port();
                from[1] += dy * 0.4;
                to[1] += dy;

                let kind = route_kind(route);
                let (color, width) = if is_primary {
                    match kind {
                        RouteKind::Jump => {
                            (ui.warning.alpha(if online { 0.88 } else { 0.66 }), 1.85)
                        }
                        RouteKind::Relay => {
                            (ui.accent.alpha(if online { 0.88 } else { 0.66 }), 1.85)
                        }
                        RouteKind::Direct => {
                            if online {
                                (ui.online.alpha(0.80), 1.85)
                            } else if connecting {
                                (ui.warning.alpha(0.80), 1.8)
                            } else if detached {
                                (ui.accent.alpha(0.58), 1.65)
                            } else {
                                (ui.foreground.alpha(0.28), 1.55)
                            }
                        }
                    }
                } else {
                    // Backup / standby parallel route rendered quieter beneath the primary curve.
                    match kind {
                        RouteKind::Jump => (ui.warning.alpha(0.36), 1.25),
                        RouteKind::Relay => (ui.accent.alpha(0.36), 1.25),
                        RouteKind::Direct => (ui.foreground.alpha(0.22), 1.25),
                    }
                };
                let edge = CurveEdge {
                    from,
                    to,
                    color,
                    width,
                    draw_ports: is_primary,
                };
                if is_primary {
                    primary_edges.push(edge);
                } else {
                    standby_edges.push(edge);
                }
            }
        }

        standby_edges.extend(primary_edges);
        let scene = graph_canvas::build_edge_scene(layout.width, layout.height, &standby_edges);

        let mut canvas = el()
            .key("servers-topology-canvas")
            .size(layout.width, layout.height)
            .shrink_by(0.)
            .child(graph_canvas::edge_layer(
                &scene,
                layout.width,
                layout.height,
            ));

        for (idx, node) in graph.nodes.into_iter().enumerate() {
            let b = layout.boxes[idx];
            let el_node = match node {
                TopoNode::Local => local_topology_node(ui, local_name.clone()),
                TopoNode::RelayHub(server) => relay_hub_node(ui, server),
                TopoNode::Server(machine) => {
                    server_topology_node(ui, state, machine, &graph.relay_hosts)
                }
            };
            canvas = canvas.child(el_node.absolute(b.x, b.y).size(b.w, b.h));
        }

        col()
            .w_full()
            .min_h(0.)
            .grow(1.)
            .scroll(rune::ScrollSpec::default())
            .child(
                row()
                    .w_full()
                    .min_h(layout.height + 24.)
                    .scroll_x()
                    .px(12.)
                    .py(12.)
                    .center_y()
                    .child(canvas),
            )
    };

    let footer = row()
        .w_full()
        .h(36.)
        .px(16.)
        .center_y()
        .shrink_by(0.)
        .fill(ui.foreground.alpha(if ui.dark { 0.015 } else { 0.02 }))
        .border_sides([1., 0., 0., 0.], ui.hairline)
        .child(
            text(tr!(ui, "servers.topologyHint"))
                .min_w(0.)
                .grow(1.)
                .truncate_fade()
                .font(label_font(11.5, 460.))
                .color(ui.muted),
        );

    col()
        .key("servers-topology-diagram")
        .w_full()
        .min_h(0.)
        .grow(1.)
        .radius(10.)
        .clip_rounded(10.)
        .fill(ui.field_bg)
        .border(1., ui.border)
        .child(header)
        .child(diagram_body)
        .child(footer)
}

mod directory;
pub(super) mod editor;
pub(super) use directory::view;
