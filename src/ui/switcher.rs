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
        if !addr.is_empty() && seen_dests.contains(&addr.to_lowercase()) {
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
    for (i, item) in results.iter().enumerate() {
        scroller = scroller.child(option(ui, state, item, i, active == i));
    }
    if count == 0 {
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

fn stat_pill(
    icon_el: El,
    label: String,
    fg: rune::Color,
    bg: rune::Color,
    border: rune::Color,
) -> El {
    row()
        .shrink_by(0.)
        .h(24.)
        .px(8.)
        .gap(5.)
        .center_y()
        .radius(12.)
        .fill(bg)
        .border(1., border)
        .child(row().size(13., 13.).center().shrink_by(0.).child(icon_el))
        .child(text(label).font(label_font(11., 580.)).color(fg).nowrap())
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
    if let Panel::Overview { selected, .. } = &mut s.panel {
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
    let stats = model.stats;
    let count = model.nav.len();
    let active = selected
        .unwrap_or(model.default_selected)
        .min(count.saturating_sub(1));
    let choice = model.nav.get(active).map(|n| n.target.clone());
    let moves: Vec<tree::NavMoves> = model.nav.iter().map(tree::NavNode::moves).collect();
    let parents: Vec<Option<usize>> = model.nav.iter().map(|n| n.parent).collect();
    let attention_nodes = model.attention_nodes.clone();
    let working_nodes = model.working_nodes.clone();
    let remembered = last_child.clone();

    let header_h = 52.;
    let viewport_w = ui.panel.width;
    let usable_w = viewport_w - ui.panel.chrome.leading - ui.panel.chrome.trailing;
    let inline_strip = count > 0 && usable_w >= 680.0;
    let sub_strip = count > 0 && !inline_strip;
    let sub_h = if sub_strip { 36. } else { 0. };
    let viewport_h = (ui.panel.height - header_h - sub_h).max(0.);
    let narrow = viewport_w < tree::LIST_FALLBACK_WIDTH;

    let (canvas_area, node_boxes) = if count == 0 {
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
        )
    } else if narrow {
        let scroller = col()
            .key("quick-list")
            .w_full()
            .min_h(0.)
            .grow(1.)
            .scroll(rune::ScrollSpec::default())
            .child(tree::list(ui, state, &model, active));
        (scroller, Vec::new())
    } else {
        let built = tree::canvas(ui, state, &model, active, viewport_w, viewport_h);
        let pct = (state.overview_zoom.scale() * 100.0)
            .round()
            .clamp(1.0, 999.0) as u32;
        let show_hint = viewport_w >= 760.0;
        type CanvasAction = Box<dyn Fn(&mut AppState, &mut Tx)>;
        let ctrl_btn =
            |key: &'static str, label: String, active_pill: bool, action: CanvasAction| {
                button(ui, row())
                    .key(key)
                    .role("button")
                    .label(label.clone())
                    .h(24.)
                    .px(8.)
                    .center()
                    .radius(6.)
                    .fill(if active_pill {
                        ui.foreground.alpha(0.14)
                    } else {
                        rune::Color::TRANSPARENT
                    })
                    .hover_fill(ui.foreground.alpha(0.10))
                    .on_press(move |s: &mut AppState, tx: &mut Tx| action(s, tx))
                    .child(
                        text(label)
                            .font(label_font(11., 580.).mono())
                            .color(if active_pill { ui.foreground } else { ui.body })
                            .nowrap(),
                    )
            };
        let mut pill = row()
            .key("overview-canvas-controls")
            .h(34.)
            .px(8.)
            .gap(3.)
            .center_y()
            .radius(17.)
            .fill(ui.panel_bg.alpha(0.92))
            .border(1., ui.border)
            .on_drag(|_: &mut AppState, _: &mut rune::Drag, _: &mut Tx| {})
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
            .child(el().w(1.).h(14.).mx(3.).fill(ui.hairline))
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
        if show_hint {
            pill = pill
                .child(el().w(1.).h(14.).mx(4.).fill(ui.hairline))
                .child(
                    text(tr!(ui, "switch.canvasHint"))
                        .font(label_font(10.5, 500.))
                        .color(ui.faint)
                        .px(4.)
                        .nowrap(),
                );
        }
        let area = col()
            .key("quick-list")
            .w_full()
            .min_h(0.)
            .grow(1.)
            .clip_soft(0.0)
            .child(tree::dot_grid_backdrop(ui, viewport_w, viewport_h))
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
                .padding(32.0)
                .grows(false)
                .build(&state.overview_zoom, [viewport_w, viewport_h]),
            )
            .child(
                row()
                    .inert()
                    .absolute(0., (viewport_h - 48.).max(8.))
                    .w_full()
                    .h(38.)
                    .center()
                    .child(pill),
            );
        (area, built.boxes)
    };

    let nav_boxes = node_boxes;
    let title = tr!(ui, "switch.title");
    let status_strip = (count > 0).then(|| {
        let mut strip = row()
            .key("overview-status-strip")
            .min_w(0.)
            .grow(1.)
            .gap(if sub_strip { 6. } else { 8. })
            .center_y()
            .justify_center()
            .child(stat_pill(
                symbol(&SERVER, 12., ui.online),
                tr!(ui, "switch.treeStatOnline", count = stats.machines),
                ui.body,
                ui.raised.alpha(0.75),
                ui.border,
            ))
            .child(stat_pill(
                symbol(&PROMPT, 12., ui.muted),
                tr!(ui, "switch.treeStatTotal", count = stats.total),
                ui.body,
                ui.raised.alpha(0.75),
                ui.border,
            ));
        if stats.attention > 0 {
            let attn_list = attention_nodes.clone();
            let attn_boxes = nav_boxes.clone();
            let pill = stat_pill(
                symbol(&ALERT, 12., ui.warning),
                tr!(ui, "switch.treeStatAttention", count = stats.attention),
                ui.warning,
                ui.warning.alpha(0.12),
                ui.warning.alpha(0.36),
            );
            strip = strip.child(
                button(ui, pill)
                    .key("overview-jump-attention")
                    .role("button")
                    .label(tr!(ui, "switch.overviewJumpAttention"))
                    .help(tr!(ui, "switch.overviewJumpAttention"))
                    .radius(12.)
                    .on_press(move |s: &mut AppState, tx: &mut Tx| {
                        if let Some(next) = cycle_in_list(&attn_list, active) {
                            select_overview_node(
                                s,
                                next,
                                narrow,
                                &attn_boxes,
                                [viewport_w, viewport_h],
                                tx,
                            );
                        }
                    }),
            );
        }
        if !sub_strip || stats.working > 0 {
            let pill = stat_pill(
                if stats.working > 0 {
                    spinner(ui, 11.5, ui.accent)
                } else {
                    symbol(&PROMPT, 11.5, ui.faint)
                },
                tr!(ui, "switch.treeStatWorking", count = stats.working),
                if stats.working > 0 {
                    ui.accent
                } else {
                    ui.muted
                },
                if stats.working > 0 {
                    ui.accent.alpha(0.12)
                } else {
                    ui.raised.alpha(0.55)
                },
                if stats.working > 0 {
                    ui.accent.alpha(0.36)
                } else {
                    ui.hairline
                },
            );
            if stats.working > 0 {
                let work_list = working_nodes.clone();
                let work_boxes = nav_boxes.clone();
                strip = strip.child(
                    button(ui, pill)
                        .key("overview-jump-working")
                        .role("button")
                        .label(tr!(ui, "switch.overviewJumpWorking"))
                        .help(tr!(ui, "switch.overviewJumpWorking"))
                        .radius(12.)
                        .on_press(move |s: &mut AppState, tx: &mut Tx| {
                            if let Some(next) = cycle_in_list(&work_list, active) {
                                select_overview_node(
                                    s,
                                    next,
                                    narrow,
                                    &work_boxes,
                                    [viewport_w, viewport_h],
                                    tx,
                                );
                            }
                        }),
                );
            } else {
                strip = strip.child(pill);
            }
        }
        if viewport_w >= 860.0 {
            strip = strip.child(stat_pill(
                dot(ui.muted.alpha(0.6)),
                tr!(ui, "switch.treeStatIdle", count = stats.idle),
                ui.muted,
                ui.raised.alpha(0.45),
                ui.hairline,
            ));
        }
        strip
    });
    let mut header = row()
        .w_full()
        .h(header_h)
        .pl(20. + ui.panel.chrome.leading)
        .pr(20. + ui.panel.chrome.trailing)
        .gap(12.)
        .center_y()
        .border_sides([0., 0., if sub_strip { 0. } else { 1. }, 0.], ui.hairline)
        .child(symbol(&GRID, 17., ui.accent))
        .child(
            text(title)
                .font(label_font(14.5, 650.))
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
            if let Panel::Overview {
                selected,
                last_child,
            } = &mut s.panel
            {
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
        .child(canvas_area);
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
