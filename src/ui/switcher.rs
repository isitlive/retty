//! Full-window borderless workspace overview forest and saved-machine connection picker.
//! Browsing never logs in or starts a shell.
mod tree;

use super::*;
use rune::Key;
use rune_kit_core::zoom_pan::CanvasBounds;
use std::collections::HashMap;

#[derive(Clone)]
enum Target {
    Page(String),
    Session { page_id: String, session_id: usize },
    Machine(String),
    SshAlias(Box<crate::config::Machine>),
    RawSsh(String),
}

impl Target {
    fn open(&self, state: &mut AppState) {
        match self {
            Self::Page(id) if state.config.page(id).is_some() => {
                state.sidebar_open = true;
                state.select_page(id);
            }
            Self::Session {
                page_id,
                session_id,
            } => {
                state.close_panel();
                if state.config.page(page_id).is_some() {
                    state.sidebar_open = true;
                    state.select_page(page_id);
                }
                if state.session(*session_id).is_some() {
                    state.activate_terminal(*session_id);
                }
            }
            Self::Machine(id) => state.connect_machine(id),
            Self::SshAlias(machine) => state.connect_omnibox_ssh_host((**machine).clone()),
            Self::RawSsh(raw) => {
                state.connect_omnibox_raw(raw);
            }
            _ => {}
        }
    }
}

struct Choice {
    title: String,
    detail: String,
    target: Target,
}

fn connect_choices(ui: &Ui, state: &AppState, query: &str) -> Vec<Choice> {
    let mut out = Vec::new();
    let mut seen_dests = std::collections::HashSet::new();
    for machine in state.connection_options(query) {
        let name = machine.display_name(ui.messages);
        let address = machine.destination().unwrap_or_default();
        if !address.is_empty() {
            seen_dests.insert(address.to_lowercase());
        }
        out.push(Choice {
            title: name.into(),
            detail: if name == address {
                String::new()
            } else {
                address
            },
            target: Target::Machine(machine.id.clone()),
        });
    }
    let needle = query.to_lowercase();
    for candidate in &state.ssh_candidates {
        let addr = candidate.destination().unwrap_or_default();
        let name = candidate.name.as_str();
        if state
            .config
            .machines
            .iter()
            .any(|m| crate::import::same_destination(m, candidate))
        {
            continue;
        }
        if !needle.is_empty()
            && !name.to_lowercase().contains(&needle)
            && !addr.to_lowercase().contains(&needle)
        {
            continue;
        }
        if !addr.is_empty() {
            seen_dests.insert(addr.to_lowercase());
        }
        out.push(Choice {
            title: name.to_owned(),
            detail: if addr.is_empty() || addr == name {
                "~/.ssh/config".to_owned()
            } else {
                format!("{addr} · ~/.ssh/config")
            },
            target: Target::SshAlias(Box::new(candidate.clone())),
        });
    }
    if !query.is_empty()
        && let Some(parsed) = crate::import::parse_address(query)
        && let Some(dest) = parsed.destination()
        && !seen_dests.contains(&dest.to_lowercase())
    {
        out.push(Choice {
            title: tr!(ui, "switch.connectDirect", target = dest),
            detail: String::new(),
            target: Target::RawSsh(query.to_owned()),
        });
    }
    out
}

fn option(ui: &Ui, state: &AppState, item: &Choice, index: usize, selected: bool) -> El {
    let target = item.target.clone();
    let item_row = button(ui, row())
        .key(format!("switch-item-{index}"))
        .role("button")
        .label(format!("{} {}", item.title, item.detail))
        .w_full()
        .h(42.)
        .px(11.)
        .radius(8.)
        .center_y()
        .gap(10.)
        .fill(if selected {
            ui.accent.alpha(0.12)
        } else {
            rune::Color::TRANSPARENT
        })
        .on_press(move |s: &mut AppState, _: &mut Tx| target.open(s))
        .child(symbol(
            &LINK,
            16.,
            if selected { ui.accent } else { ui.muted },
        ))
        .child(
            text(item.title.clone())
                .min_w(0.)
                .grow(1.)
                .truncate_fade()
                .color(ui.foreground)
                .font(field_font()),
        )
        .child(
            text(item.detail.clone())
                .max_w(210.)
                .truncate_fade()
                .color(ui.muted)
                .font(label_font(12., 500.)),
        );
    let Target::Machine(id) = &item.target else {
        return item_row;
    };
    let endpoint = state
        .config
        .machine(id)
        .and_then(crate::latency::Endpoint::machine);
    let id = id.clone();
    item_row
        .children(latency(
            ui,
            state,
            endpoint,
            format!("switch-latency-{index}"),
        ))
        .on_hover_change(move |s: &mut AppState, inside, _: &mut Tx| {
            if inside {
                s.probe_hover = Some(id.clone())
            } else if s.probe_hover.as_ref() == Some(&id) {
                s.probe_hover = None
            }
        })
}

fn connect_view(
    ui: &Ui,
    state: &AppState,
    query: &rune::TextEdit,
    selected: usize,
    selected_for: &str,
) -> El {
    let available = ui.panel.width - 48.;
    let results = connect_choices(ui, state, query.text.trim());
    let count = results.len();
    let active = if selected_for == query.text {
        selected.min(count.saturating_sub(1))
    } else {
        0
    };
    let choice = results.get(active).map(|c| c.target.clone());
    let width = f32::min(490., available);
    let mut scroller = col()
        .w_full()
        .gap(2.)
        .px(14.)
        .py(10.)
        .min_h(0.)
        .grow(1.)
        .scroll(rune::ScrollSpec::default())
        .key("quick-list");
    if count > 0 {
        let ui = ui.clone();
        scroller = scroller.child(col().key("quick-options").w_full().gap(2.).virtual_rows(
            count,
            42.,
            |_: &AppState, i| format!("switch-item-{i}").into(),
            move |s: &AppState, i| option(&ui, s, &results[i], i, i == active),
        ));
    } else {
        let label = if query.text.is_empty() {
            tr!(ui, "switch.noMachines")
        } else {
            tr!(ui, "switch.none")
        };
        scroller = scroller.child(
            row()
                .key("switch-empty")
                .w_full()
                .h(68.)
                .center()
                .child(text(label).font(field_font()).color(ui.muted)),
        );
    }
    let height = (126. + 44. * count as f32)
        .clamp(192., 475.)
        .min(ui.panel.height - 52.);
    let title = tr!(ui, "sidebar.connectMachine");
    let field = text_input(query, label_font(14., 500.))
        .key("quick-query")
        .label(title)
        .placeholder(tr!(ui, "switch.machines"), ui.muted)
        .single_line()
        .min_w(0.)
        .grow(1.)
        .h(35.)
        .py(6.)
        .color(ui.foreground)
        .on_edit(|s: &mut AppState| s.form_field(0))
        .on_input_key(move |s: &mut AppState, e: &KeyEvent, tx: &mut Tx| {
            if crate::shortcuts::matches_action(
                &s.config.shortcuts,
                crate::shortcuts::ShortcutAction::ConnectMachine,
                e,
            ) {
                s.close_panel();
                return true;
            }
            if count == 0 {
                return false;
            }
            let next = match e.key {
                Key::Down => (active + 1).min(count - 1),
                Key::Up => active.saturating_sub(1),
                _ => return false,
            };
            if let Panel::ConnectPicker {
                selected,
                selected_for,
                query,
            } = &mut s.panel
            {
                selected_for.clone_from(&query.text);
                *selected = next;
                tx.scroll_into_view(format!("switch-item-{next}"));
            }
            true
        })
        .on_submit(move |s: &mut AppState, _: &mut Tx| {
            if let Some(item) = &choice {
                item.open(s)
            }
        })
        .on_escape(|s: &mut AppState, _: &mut Tx| s.close_panel());
    let body = col()
        .key("quick-switcher")
        .label(title)
        .w_full()
        .h_full()
        .child(
            row()
                .key("connect-search")
                .w_full()
                .h(55.)
                .px(17.)
                .gap(11.)
                .center_y()
                .border_sides([0., 0., 1., 0.], ui.hairline)
                .child(symbol(&LINK, 17., ui.accent))
                .child(field)
                .child(glyph_button(
                    ui,
                    "close-panel",
                    tr!(ui, "form.close"),
                    &CLOSE,
                    |s, _| s.close_panel(),
                )),
        )
        .child(scroller)
        .child(
            row()
                .key("connect-actions")
                .h(50.)
                .px(12.)
                .gap(8.)
                .center_y()
                .w_full()
                .border_sides([1., 0., 0., 0.], ui.hairline)
                .child(text_button(
                    ui,
                    "add-machine",
                    tr!(ui, "switch.sshAddress"),
                    false,
                    |s, _| s.open_machine_form(None),
                ))
                .child(el().grow(1.))
                .child(text_button(
                    ui,
                    "manage-servers",
                    tr!(ui, "switch.manage"),
                    false,
                    |s, _| s.open_servers_settings(),
                )),
        );
    dialog(ui, state, body, width, height)
}

fn stat_metric(
    ui: &Ui,
    icon: &'static rune::Icon,
    label: String,
    count: usize,
    compact: bool,
) -> El {
    row()
        .shrink_by(0.)
        .h(28.)
        .px(3.)
        .gap(7.)
        .center_y()
        .label(label.clone())
        .help(label.clone())
        .child(symbol(icon, 16., ui.muted))
        .child(
            text(if compact { count.to_string() } else { label })
                .font(label_font(13., 500.))
                .color(ui.body)
                .nowrap(),
        )
}

fn cycle_in_list(list: &[usize], current: usize) -> Option<usize> {
    if list.is_empty() {
        return None;
    }
    if let Some(pos) = list.iter().position(|&idx| idx == current) {
        Some(list[(pos + 1) % list.len()])
    } else {
        Some(list[0])
    }
}

fn select_overview_node(
    s: &mut AppState,
    next: usize,
    narrow: bool,
    boxes: &[crate::ui::graph_canvas::NodeBox],
    viewport: [f32; 2],
    tx: &mut Tx,
) {
    let animate = !s.reduce_motion();
    if let Panel::Overview { selected, .. } = &mut s.panel {
        if animate {
            tx.animated();
        }
        *selected = Some(next);
        if narrow {
            tx.scroll_into_view(format!("switch-item-{next}"));
        } else if let Some(&node_box) = boxes.get(next) {
            tree::ensure_box_visible(&mut s.overview_zoom, node_box, viewport, tx);
        }
    }
}

fn overview_view(
    ui: &Ui,
    state: &AppState,
    selected: Option<usize>,
    last_child: &HashMap<usize, usize>,
) -> El {
    let model = tree::build(ui, state);
    use tree::StatusBucket::{Blocked, Done, Error, Idle, Working};
    let count = model.nav.len();
    let active = selected
        .unwrap_or(model.default_selected)
        .min(count.saturating_sub(1));
    let choice = model.nav.get(active).map(|n| n.target.clone());
    let moves: Vec<tree::NavMoves> = model.nav.iter().map(tree::NavNode::moves).collect();
    let parents: Vec<Option<usize>> = model.nav.iter().map(|n| n.parent).collect();
    let statuses: Vec<_> = model.states().collect();
    let attention_nodes: Vec<_> = statuses
        .iter()
        .filter_map(|&(i, status)| matches!(status, Blocked | Error).then_some(i))
        .collect();
    let nodes_for = |bucket| {
        statuses
            .iter()
            .filter_map(|&(i, status)| (status == bucket).then_some(i))
            .collect::<Vec<_>>()
    };
    let working_nodes = nodes_for(Working);
    let remembered = last_child.clone();

    let header_h = 56.;
    let viewport_w = ui.panel.width;
    let usable_w = viewport_w - ui.panel.chrome.leading - ui.panel.chrome.trailing;
    let inline_strip = count > 0 && usable_w >= 680.0;
    let sub_strip = count > 0 && !inline_strip;
    let sub_h = if sub_strip { 36. } else { 0. };
    let narrow = viewport_w < tree::LIST_FALLBACK_WIDTH;
    let footer_h = if count > 0 && !narrow { 40. } else { 0. };
    let viewport_h = (ui.panel.height - header_h - sub_h - footer_h).max(0.);

    let (canvas_area, node_boxes, footer_bar) = if count == 0 {
        (
            col().key("quick-list").w_full().min_h(0.).grow(1.).child(
                col()
                    .key("switch-empty")
                    .w_full()
                    .min_h(viewport_h)
                    .gap(12.)
                    .center()
                    .child(
                        text(tr!(ui, "switch.noActiveConnections"))
                            .font(field_font())
                            .color(ui.muted),
                    )
                    .child(text_button(
                        ui,
                        "overview-empty-connect",
                        tr!(ui, "sidebar.connectMachine"),
                        true,
                        |s, _| s.open_connection_picker(),
                    )),
            ),
            Vec::new(),
            None,
        )
    } else if narrow {
        let scroller = col()
            .key("quick-list")
            .w_full()
            .min_h(0.)
            .grow(1.)
            .scroll(rune::ScrollSpec::default())
            .child(tree::list(ui, state, &model, active));
        (scroller, Vec::new(), None)
    } else {
        let built = tree::canvas(ui, state, &model, active, viewport_w, viewport_h);
        let pct = (state.overview_zoom.scale() * 100.0)
            .round()
            .clamp(1.0, 999.0) as u32;
        let show_hint = viewport_w >= 720.0;
        type CanvasAction = Box<dyn Fn(&mut AppState, &mut Tx)>;
        let ctrl_btn =
            |key: &'static str, label: String, active_ctrl: bool, action: CanvasAction| {
                button(ui, row())
                    .key(key)
                    .role("button")
                    .label(label.clone())
                    .h(26.)
                    .px(7.)
                    .center()
                    .radius(4.)
                    .hover_fill(ui.foreground.alpha(0.06))
                    .on_press(move |s: &mut AppState, tx: &mut Tx| action(s, tx))
                    .child(
                        text(label)
                            .font(label_font(12., if active_ctrl { 600. } else { 500. }).mono())
                            .color(if active_ctrl { ui.foreground } else { ui.muted })
                            .nowrap(),
                    )
            };
        let controls = row()
            .key("overview-canvas-controls")
            .shrink_by(0.)
            .center_y()
            .gap(6.)
            .child(ctrl_btn(
                "overview-zoom-out",
                "−".to_owned(),
                false,
                Box::new(|s, tx| {
                    s.overview_zoom.zoom_by(1.0 / 1.25, tx);
                }),
            ))
            .child(ctrl_btn(
                "overview-zoom-level",
                format!("{pct}%"),
                false,
                Box::new(|s, tx| s.overview_zoom.fit(tx)),
            ))
            .child(ctrl_btn(
                "overview-zoom-in",
                "+".to_owned(),
                false,
                Box::new(|s, tx| {
                    s.overview_zoom.zoom_by(1.25, tx);
                }),
            ))
            .child(el().w(1.).h(12.).mx(2.).fill(ui.hairline))
            .child(ctrl_btn(
                "overview-zoom-fit",
                tr!(ui, "switch.canvasFit").to_owned(),
                false,
                Box::new(|s, tx| s.overview_zoom.fit(tx)),
            ))
            .child(ctrl_btn(
                "overview-zoom-actual",
                "1:1".to_owned(),
                pct == 100,
                Box::new(move |s, tx| {
                    s.overview_zoom
                        .zoom_at(1.0, [viewport_w * 0.5, viewport_h * 0.5], tx);
                }),
            ));
        let mut footer = row()
            .key("overview-footer")
            .w_full()
            .h(footer_h)
            .shrink_by(0.)
            .px(28.)
            .gap(16.)
            .center_y()
            .border_sides([1., 0., 0., 0.], ui.hairline);
        if show_hint {
            footer = footer.child(
                text(tr!(ui, "switch.canvasHint"))
                    .font(label_font(12., 450.).mono())
                    .color(ui.muted)
                    .min_w(0.)
                    .truncate_fade()
                    .nowrap(),
            );
        }
        footer = footer.child(el().grow(1.)).child(controls);

        let area = col()
            .key("quick-list")
            .w_full()
            .min_h(0.)
            .grow(1.)
            .clip_soft(0.0)
            .child(
                rune_kit_core::Canvas::new(
                    |s: &mut AppState| &mut s.overview_zoom,
                    [built.content_w, built.content_h],
                    built.el,
                )
                .key("overview-canvas")
                .label(tr!(ui, "switch.title"))
                .bounds(CanvasBounds::Unbounded)
                .wheel_mode(rune_kit_core::WheelMode::Pan)
                .min_scale(0.22)
                .max_scale(2.4)
                .padding(tree::CANVAS_PADDING)
                .grows(false)
                .build(&state.overview_zoom, [viewport_w, viewport_h]),
            );
        (area, built.boxes, Some(footer))
    };

    let nav_boxes = node_boxes;
    let title = tr!(ui, "switch.title");
    let status_strip = (count > 0).then(|| {
        let machines = model.machine_count();
        let total = statuses.len();
        let compact = if sub_strip {
            viewport_w < 590.
        } else {
            usable_w < 800.
        };
        let mut strip = row()
            .key("overview-status-strip")
            .min_w(0.)
            .grow(1.)
            .gap(if compact { 5. } else { 10. })
            .center_y()
            .child(stat_metric(
                ui,
                &SERVER,
                tr!(ui, "switch.treeStatOnline", count = machines),
                machines,
                compact,
            ))
            .child(stat_metric(
                ui,
                &PROMPT,
                tr!(ui, "switch.treeStatTotal", count = total),
                total,
                compact,
            ))
            .child(el().w(1.).h(16.).mx(5.).fill(ui.border));
        let mut first_attention = true;
        for (bucket, kind) in [
            (Blocked, "blocked"),
            (Error, "error"),
            (Working, "working"),
            (Done, "done"),
            (Idle, "idle"),
        ] {
            let list = nodes_for(bucket);
            if list.is_empty() {
                continue;
            }
            let key = if matches!(bucket, Blocked | Error) && first_attention {
                first_attention = false;
                "overview-jump-attention".to_string()
            } else {
                format!("overview-jump-{kind}")
            };
            let title = tr!(
                ui,
                "switch.jumpStatus",
                status = bucket.label(ui),
                count = list.len()
            );
            let amount = list.len().to_string();
            let boxes = nav_boxes.clone();
            strip = strip.child(
                button(ui, row())
                    .key(key)
                    .role("button")
                    .label(title.clone())
                    .help(title)
                    .radius(6.)
                    .h(28.)
                    .px(5.)
                    .center_y()
                    .gap(6.)
                    .shrink_by(0.)
                    .on_press(move |s: &mut AppState, tx: &mut Tx| {
                        if let Some(next) = cycle_in_list(&list, active) {
                            select_overview_node(
                                s,
                                next,
                                narrow,
                                &boxes,
                                [viewport_w, viewport_h],
                                tx,
                            );
                        }
                    })
                    .child(bucket.strip_icon(ui, format!("overview-stat-{kind}")))
                    .child(
                        text(amount)
                            .font(label_font(13., 560.))
                            .color(if bucket == Idle {
                                ui.muted
                            } else {
                                ui.foreground
                            }),
                    ),
            );
        }
        strip
    });
    let mut header = row()
        .key("overview-heading")
        .w_full()
        .h(header_h)
        .pl(28. + ui.panel.chrome.leading)
        .pr(20. + ui.panel.chrome.trailing)
        .gap(24.)
        .center_y()
        .border_sides([0., 0., if sub_strip { 0. } else { 1. }, 0.], ui.hairline)
        .child(
            text(title)
                .font(label_font(15., 650.))
                .color(ui.foreground)
                .min_w(0.)
                .truncate_fade()
                .nowrap(),
        );
    let sub_header = if inline_strip {
        header = header.children(status_strip);
        None
    } else {
        header = header.child(el().grow(1.));
        status_strip.map(|strip| {
            row()
                .w_full()
                .h(sub_h)
                .px(16.)
                .center_y()
                .border_sides([0., 0., 1., 0.], ui.hairline)
                .child(strip)
        })
    };
    header = header
        .child(
            glyph_button(
                ui,
                "overview-connect-machine",
                tr!(ui, "sidebar.connectMachine"),
                &PLUS,
                |s, _| s.open_connection_picker(),
            )
            .help(format!(
                "{}  {}",
                tr!(ui, "sidebar.connectMachine"),
                state.shortcut_label(crate::shortcuts::ShortcutAction::ConnectMachine)
            )),
        )
        .child(glyph_button(
            ui,
            "close-panel",
            tr!(ui, "form.close"),
            &CLOSE,
            |s, _| s.close_panel(),
        ));

    let body = col()
        .key("quick-switcher")
        .label(title)
        .w_full()
        .h_full()
        .focusable(true)
        .on_key(move |s: &mut AppState, e: &KeyEvent, tx: &mut Tx| {
            if crate::shortcuts::matches_action(
                &s.config.shortcuts,
                crate::shortcuts::ShortcutAction::QuickSwitch,
                e,
            ) || e.key == Key::Escape
            {
                s.close_panel();
                return true;
            }
            if crate::shortcuts::matches_action(
                &s.config.shortcuts,
                crate::shortcuts::ShortcutAction::ConnectMachine,
                e,
            ) {
                s.open_connection_picker();
                return true;
            }
            if e.key == Key::Tab {
                let target_list = if !attention_nodes.is_empty() {
                    &attention_nodes
                } else {
                    &working_nodes
                };
                if let Some(next) = cycle_in_list(target_list, active) {
                    select_overview_node(s, next, narrow, &nav_boxes, [viewport_w, viewport_h], tx);
                }
                return true;
            }
            if !narrow && s.overview_zoom.handle_key(e, tx) {
                return true;
            }
            if e.key == Key::Enter {
                if let Some(item) = &choice {
                    item.open(s);
                }
                return true;
            }
            if count == 0 {
                return false;
            }
            let m = moves[active];
            let mut record_parent = None;
            let next = match e.key {
                Key::Down if narrow => (active + 1).min(count - 1),
                Key::Up if narrow => active.saturating_sub(1),
                Key::Down => m.next.unwrap_or_else(|| (active + 1).min(count - 1)),
                Key::Up => m.prev.unwrap_or_else(|| active.saturating_sub(1)),
                Key::Left => {
                    if let Some(parent) = m.parent {
                        record_parent = Some((parent, active));
                        parent
                    } else {
                        active
                    }
                }
                Key::Right => {
                    if let Some(&saved) = remembered.get(&active)
                        && parents.get(saved).copied().flatten() == Some(active)
                    {
                        saved
                    } else {
                        m.first_child.unwrap_or(active)
                    }
                }
                _ => return false,
            };
            let animate = !s.reduce_motion();
            if let Panel::Overview {
                selected,
                last_child,
            } = &mut s.panel
            {
                if animate {
                    tx.animated();
                }
                if let Some((parent, child)) = record_parent {
                    last_child.insert(parent, child);
                }
                *selected = Some(next);
                if narrow {
                    tx.scroll_into_view(format!("switch-item-{next}"));
                } else if let Some(&node_box) = nav_boxes.get(next) {
                    tree::ensure_box_visible(
                        &mut s.overview_zoom,
                        node_box,
                        [viewport_w, viewport_h],
                        tx,
                    );
                }
            }
            true
        })
        .child(header)
        .children(sub_header)
        .child(canvas_area)
        .children(footer_bar);
    full_overlay(ui, state, body)
}

pub(super) fn view(ui: &Ui, state: &AppState) -> El {
    match &state.panel {
        Panel::ConnectPicker {
            query,
            selected,
            selected_for,
        } => connect_view(ui, state, query, *selected, selected_for),
        Panel::Overview {
            selected,
            last_child,
        } => overview_view(ui, state, *selected, last_child),
        _ => unreachable!(),
    }
}
