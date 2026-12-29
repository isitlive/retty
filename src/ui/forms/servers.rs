//! Settings -> Servers & Network Topology page.
//! Displays configured servers, route counts, Direct/ProxyJump/Relay relationships,
//! live route latency probes, capabilities, and connect/detach/clear actions.

use super::graph_canvas::{self, CurveEdge, LayoutParams, TreeSpec};
use super::*;
use crate::config::{Machine, ResolvedRoute};
use std::collections::{HashMap, HashSet};

const TOPO_LOCAL_W: f32 = 136.;
const TOPO_SERVER_W: f32 = 236.;
const TOPO_NODE_H: f32 = 42.;
const TOPO_COL_GAP: f32 = 54.;
const TOPO_ROW_GAP: f32 = 10.;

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

fn route_kind_color(ui: &Ui, kind: RouteKind) -> rune::Color {
    match kind {
        RouteKind::Direct => ui.muted,
        RouteKind::Jump => ui.warning,
        RouteKind::Relay => ui.accent,
    }
}

fn kind_badge(_ui: &Ui, label: impl Into<String>, color: rune::Color, fill_alpha: f32) -> El {
    let text_value = label.into();
    row()
        .shrink_by(0.)
        .h(20.)
        .px(7.)
        .center_y()
        .radius(4.)
        .fill(color.alpha(fill_alpha))
        .border(1., color.alpha(fill_alpha * 1.9))
        .child(
            text(text_value)
                .font(label_font(11.5, 600.))
                .color(color)
                .nowrap(),
        )
}

fn metric_tile(
    ui: &Ui,
    key: &'static str,
    label: &'static str,
    value: usize,
    color: rune::Color,
) -> El {
    col()
        .key(key)
        .min_w(112.)
        .grow(1.)
        .flex_basis(112.)
        .px(10.)
        .py(8.)
        .gap(2.)
        .radius(9.)
        .fill(ui.field_bg)
        .border(1., ui.border)
        .child(
            text(value.to_string())
                .font(label_font(18., 700.).mono())
                .color(color),
        )
        .child(
            text(label)
                .w_full()
                .min_w(0.)
                .truncate_fade()
                .font(label_font(12., 500.))
                .color(ui.muted),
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

fn topology_children_map(
    remotes: &[&Machine],
) -> (HashMap<String, Vec<String>>, Vec<String>, HashSet<String>) {
    let valid_ids: HashSet<&str> = remotes.iter().map(|m| m.id.as_str()).collect();
    let mut relay_hosts = HashSet::new();
    let mut parent_of: HashMap<String, String> = HashMap::new();

    for m in remotes {
        let routes = m.all_routes();
        let mut jump_ids = HashSet::new();
        for route in &routes {
            if let Some(relay) = &route.relay
                && let Some(jump_id) = relay.jump_machine_id.as_deref()
                && jump_id != m.id
                && valid_ids.contains(jump_id)
            {
                relay_hosts.insert(jump_id.to_owned());
                jump_ids.insert(jump_id.to_owned());
            }
        }
        if !routes.is_empty()
            && routes.iter().all(|r| {
                r.relay
                    .as_ref()
                    .and_then(|rel| rel.jump_machine_id.as_deref())
                    .is_some_and(|jid| jid != m.id && valid_ids.contains(jid))
            })
            && jump_ids.len() == 1
            && let Some(single_parent) = jump_ids.into_iter().next()
        {
            parent_of.insert(m.id.clone(), single_parent);
        }
    }

    // Break any cycle deterministically by falling back to root.
    let mut children_map: HashMap<String, Vec<String>> = HashMap::new();
    let mut roots = Vec::new();
    for m in remotes {
        let mut chosen_parent = parent_of.get(&m.id).cloned();
        if let Some(cursor) = chosen_parent.clone() {
            let mut seen = HashSet::new();
            seen.insert(m.id.clone());
            if cursor == m.id || !seen.insert(cursor.clone()) {
                chosen_parent = None;
            } else {
                let mut walk = parent_of.get(&cursor).cloned();
                while let Some(next) = walk {
                    if !seen.insert(next.clone()) {
                        chosen_parent = None;
                        break;
                    }
                    walk = parent_of.get(&next).cloned();
                }
            }
        }
        if let Some(pid) = chosen_parent {
            children_map.entry(pid).or_default().push(m.id.clone());
        } else {
            roots.push(m.id.clone());
        }
    }

    (children_map, roots, relay_hosts)
}

struct TopologyBuilder<'a> {
    by_id: HashMap<&'a str, &'a Machine>,
    children_map: &'a HashMap<String, Vec<String>>,
    visited: HashSet<String>,
    specs: Vec<TreeSpec>,
    node_machines: Vec<Option<&'a Machine>>,
    edge_pairs: Vec<(usize, usize)>,
}

impl<'a> TopologyBuilder<'a> {
    fn append(&mut self, machine_id: &str, parent_idx: usize) {
        if !self.visited.insert(machine_id.to_owned()) {
            return;
        }
        let Some(&machine) = self.by_id.get(machine_id) else {
            return;
        };
        let idx = self.specs.len();
        self.specs.push(TreeSpec {
            width: TOPO_SERVER_W,
            height: TOPO_NODE_H,
            children: Vec::new(),
        });
        self.node_machines.push(Some(machine));
        self.specs[parent_idx].children.push(idx);
        self.edge_pairs.push((parent_idx, idx));

        if let Some(child_ids) = self.children_map.get(machine_id) {
            for cid in child_ids {
                self.append(cid, idx);
            }
        }
    }
}

fn local_topology_pill(ui: &Ui, local_name: String) -> El {
    row()
        .key("topo-node-local")
        .w(TOPO_LOCAL_W)
        .h(TOPO_NODE_H)
        .shrink_by(0.)
        .px(10.)
        .center_y()
        .gap(6.)
        .radius(9.)
        .fill(ui.raised)
        .border(1., ui.accent.alpha(0.42))
        .help(tr!(ui, "servers.topologyLocalRole"))
        .child(symbol(&PROMPT, 13., ui.accent).shrink_by(0.))
        .child(
            text(local_name)
                .min_w(0.)
                .grow(1.)
                .truncate_fade()
                .font(label_font(13., 650.))
                .color(ui.foreground),
        )
}

fn server_topology_pill(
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
        ui.online.alpha(0.48)
    } else if connecting {
        ui.warning.alpha(0.52)
    } else if detached {
        ui.accent.alpha(0.48)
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

    let destination = active_route_id
        .as_deref()
        .and_then(|rid| routes.iter().find(|r| r.id == rid))
        .map(|r| r.display_label(ui.messages))
        .or_else(|| machine.destination());

    let name = machine.display_name(ui.messages).to_owned();
    let mut tooltip_lines = vec![format!("{name} · {phase_label}")];
    if let Some(dest) = destination {
        tooltip_lines.push(dest);
    }
    tooltip_lines.push(route_edge_summary(ui, &routes));
    if relay_hosts.contains(&machine.id) {
        tooltip_lines.push(tr!(ui, "servers.relayHostBadge").to_owned());
    }
    if machine.share_network {
        tooltip_lines.push(tr!(ui, "servers.networkShareOn").to_owned());
    }

    let node_id = machine.id.clone();
    button(ui, row())
        .key(format!("topo-node-{}", machine.id))
        .role("button")
        .label(name.clone())
        .help(tooltip_lines.join("\n"))
        .w_full()
        .h_full()
        .px(10.)
        .center_y()
        .gap(6.)
        .radius(9.)
        .fill(ui.raised)
        .border(1., border_color)
        .hover_border(ui.accent.alpha(0.70))
        .on_press(move |s: &mut AppState| {
            s.select_server(&node_id);
        })
        .child(dot(dot_color).shrink_by(0.))
        .child(
            text(name)
                .min_w(0.)
                .grow(1.)
                .truncate_fade()
                .font(label_font(13., 650.))
                .color(ui.foreground),
        )
        .child(kind_badge(
            ui,
            tr!(ui, "servers.routeCount", count = routes.len()),
            route_kind_color(ui, kind),
            if kind == RouteKind::Direct {
                0.10
            } else {
                0.14
            },
        ))
}

fn topology_card(
    ui: &Ui,
    state: &AppState,
    local: Option<&Machine>,
    remotes: &[&Machine],
    children_map: &HashMap<String, Vec<String>>,
    roots: &[String],
    relay_hosts: &HashSet<String>,
) -> El {
    let line_color = ui.foreground.alpha(0.18);
    let local_name = local
        .map(|m| m.display_name(ui.messages))
        .unwrap_or_else(|| tr!(ui, "machine.local"))
        .to_owned();

    let header = row()
        .w_full()
        .center_y()
        .gap(8.)
        .flex_wrap()
        .child(
            row()
                .grow(1.)
                .min_w(140.)
                .center_y()
                .gap(6.)
                .child(symbol(&LINK, 14., ui.accent).shrink_by(0.))
                .child(
                    text(tr!(ui, "servers.topologyTitle"))
                        .min_w(0.)
                        .truncate_fade()
                        .font(label_font(13.5, 650.))
                        .color(ui.foreground),
                ),
        )
        .child(
            row()
                .shrink_by(0.)
                .center_y()
                .gap(5.)
                .child(kind_badge(
                    ui,
                    tr!(ui, "servers.routeKindDirect"),
                    ui.muted,
                    0.10,
                ))
                .child(kind_badge(
                    ui,
                    tr!(ui, "servers.routeKindJump"),
                    ui.warning,
                    0.12,
                ))
                .child(kind_badge(
                    ui,
                    tr!(ui, "servers.routeKindRelay"),
                    ui.accent,
                    0.12,
                )),
        );

    let diagram_body = if remotes.is_empty() {
        row()
            .key("servers-topology-canvas")
            .center_y()
            .gap(12.)
            .px(2.)
            .py(2.)
            .child(local_topology_pill(ui, local_name))
            .child(el().w(24.).h(1.).shrink_by(0.).fill(line_color))
            .child(
                text(tr!(ui, "servers.topologyEmpty"))
                    .font(label_font(12.5, 500.))
                    .color(ui.muted),
            )
    } else {
        let mut builder = TopologyBuilder {
            by_id: remotes.iter().map(|m| (m.id.as_str(), *m)).collect(),
            children_map,
            visited: HashSet::new(),
            specs: vec![TreeSpec {
                width: TOPO_LOCAL_W,
                height: TOPO_NODE_H,
                children: Vec::new(),
            }],
            node_machines: vec![None],
            edge_pairs: Vec::new(),
        };
        for rid in roots {
            builder.append(rid, 0);
        }
        // Include any remaining nodes so nothing is ever hidden.
        for m in remotes {
            if !builder.visited.contains(&m.id) {
                builder.append(&m.id, 0);
            }
        }
        let TopologyBuilder {
            specs,
            node_machines,
            edge_pairs,
            ..
        } = builder;

        let layout = graph_canvas::layout_forest(
            &specs,
            &[0],
            LayoutParams {
                col_gap: TOPO_COL_GAP,
                row_gap: TOPO_ROW_GAP,
                tree_gap: 12.,
                pad_x: 10.,
                pad_y: 8.,
            },
        );
        let edges: Vec<CurveEdge> = edge_pairs
            .iter()
            .filter_map(|&(parent_idx, child_idx)| {
                let machine = node_machines[child_idx]?;
                let routes = machine.all_routes();
                let kind = primary_route_kind(&routes);
                let phase = state.host_phase(&machine.id);
                let connecting = state.machine_presence(&machine.id).connecting;
                let (color, width) = match phase {
                    crate::core::host_lifecycle::HostPhase::Attached => {
                        (ui.online.alpha(0.78), 1.8)
                    }
                    crate::core::host_lifecycle::HostPhase::Detached => {
                        (ui.accent.alpha(0.62), 1.6)
                    }
                    crate::core::host_lifecycle::HostPhase::Idle if connecting => {
                        (ui.warning.alpha(0.82), 1.8)
                    }
                    crate::core::host_lifecycle::HostPhase::Idle => match kind {
                        RouteKind::Relay => (ui.accent.alpha(0.55), 1.5),
                        RouteKind::Jump => (ui.warning.alpha(0.55), 1.5),
                        RouteKind::Direct => (ui.foreground.alpha(0.24), 1.5),
                    },
                };
                Some(CurveEdge {
                    from: layout.boxes[parent_idx].right_port(),
                    to: layout.boxes[child_idx].left_port(),
                    color,
                    width,
                    draw_ports: true,
                })
            })
            .collect();
        let scene = graph_canvas::build_edge_scene(layout.width, layout.height, &edges);

        let mut canvas = el()
            .key("servers-topology-canvas")
            .size(layout.width, layout.height)
            .shrink_by(0.)
            .child(graph_canvas::edge_layer(
                &scene,
                layout.width,
                layout.height,
            ));

        let local_box = layout.boxes[0];
        canvas = canvas.child(
            local_topology_pill(ui, local_name)
                .absolute(local_box.x, local_box.y)
                .size(local_box.w, local_box.h),
        );

        for (idx, machine_opt) in node_machines.into_iter().enumerate().skip(1) {
            if let Some(machine) = machine_opt {
                let b = layout.boxes[idx];
                canvas = canvas.child(
                    server_topology_pill(ui, state, machine, relay_hosts)
                        .absolute(b.x, b.y)
                        .size(b.w, b.h),
                );
            }
        }
        row().child(canvas)
    };

    col()
        .key("servers-topology-diagram")
        .w_full()
        .px(12.)
        .py(11.)
        .gap(9.)
        .radius(10.)
        .fill(ui.field_bg)
        .border(1., ui.border)
        .child(header)
        .child(row().w_full().scroll_x().child(diagram_body))
}

fn topology(ui: &Ui, state: &AppState) -> El {
    let local = state.config.machines.iter().find(|m| m.is_local());
    let remotes: Vec<&Machine> = state
        .config
        .machines
        .iter()
        .filter(|m| !m.is_local())
        .collect();
    let configured_count = remotes.len();
    let online_count = remotes
        .iter()
        .filter(|m| state.machine_active(&m.id))
        .count();
    let mut total_routes = 0usize;
    let mut indirect_routes = 0usize;
    for m in &remotes {
        for route in m.all_routes() {
            total_routes += 1;
            if route_kind(&route) != RouteKind::Direct {
                indirect_routes += 1;
            }
        }
    }

    let (children_map, roots, relay_hosts) = topology_children_map(&remotes);

    let mut content = col().w_full().pb(16.).gap(14.);
    if !remotes.is_empty() {
        content = content
            .child(
                row()
                    .key("servers-topology-metrics")
                    .w_full()
                    .gap(8.)
                    .flex_wrap()
                    .child(metric_tile(
                        ui,
                        "servers-metric-configured",
                        tr!(ui, "servers.metricConfigured"),
                        configured_count,
                        ui.foreground,
                    ))
                    .child(metric_tile(
                        ui,
                        "servers-metric-online",
                        tr!(ui, "servers.metricOnline"),
                        online_count,
                        if online_count > 0 {
                            ui.online
                        } else {
                            ui.muted
                        },
                    ))
                    .child(metric_tile(
                        ui,
                        "servers-metric-routes",
                        tr!(ui, "servers.metricRoutes"),
                        total_routes,
                        ui.accent,
                    ))
                    .child(metric_tile(
                        ui,
                        "servers-metric-indirect",
                        tr!(ui, "servers.metricIndirect"),
                        indirect_routes,
                        if indirect_routes > 0 {
                            ui.warning
                        } else {
                            ui.muted
                        },
                    )),
            )
            .child(topology_card(
                ui,
                state,
                local,
                &remotes,
                &children_map,
                &roots,
                &relay_hosts,
            ))
            .child(super::divider(ui));
    }

    content
}

mod directory;
pub(super) mod editor;
pub(super) use directory::view;
