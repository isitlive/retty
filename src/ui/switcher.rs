//! Unified full-screen Control Mode (`Overview` / `Activity` / `Files` / `Settings`)
//! and saved-machine connection picker. Browsing never logs in or starts a shell.
mod tree;

use super::*;
use crate::app::{OverviewMenu, OverviewTab};
use rune::Key;
use rune_kit_core::zoom_pan::CanvasBounds;
use std::collections::HashMap;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(in crate::ui) enum ControlTab {
    Graph,
    Notifications,
    #[cfg(unix)]
    Inbox,
    Settings,
}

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
                state.close_panel();
                state.select_page(id);
            }
            Self::Session {
                page_id,
                session_id,
            } => {
                state.close_panel();
                if state.config.page(page_id).is_some() {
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

/// Shared peer top-level navigation header used by all four Control Mode views
/// (`Graph`, `Notifications`, `Inbox`, and `Settings`) so switching between them
/// keeps the top chrome pixel-stable.
pub(in crate::ui) fn control_header(
    ui: &Ui,
    state: &AppState,
    active: ControlTab,
    trailing: Vec<El>,
) -> El {
    let chrome = ui.panel.chrome;
    let width = (ui.panel.width - chrome.leading - chrome.trailing).max(1.);
    let compact = width < 700.;
    let icon_only = width < 520.;

    let notify_count = state.notification_bell_count();
    #[cfg(unix)]
    let inbox_count = {
        let s = state.inbox.notification_summary();
        s.total() + state.inbox.uploading_count()
    };

    let tab_item = |key: &'static str,
                    label: &'static str,
                    icon: &'static rune::Icon,
                    count: usize,
                    tab: ControlTab| {
        let is_active = active == tab;
        let tone = if is_active { ui.accent } else { ui.muted };
        let accessible = if count > 0 {
            format!("{label} · {count}")
        } else {
            label.to_owned()
        };
        let mut item = button(ui, row())
            .key(key)
            .role("tab")
            .checked(is_active)
            .label(accessible)
            .help(label)
            .h_full()
            .px(if icon_only || compact { 8. } else { 12. })
            .gap(6.)
            .center()
            .shrink_by(0.)
            .on_press(move |s: &mut AppState| match tab {
                ControlTab::Graph => s.switch_control_tab(OverviewTab::Graph),
                ControlTab::Notifications => s.switch_control_tab(OverviewTab::Notifications),
                #[cfg(unix)]
                ControlTab::Inbox => s.switch_control_tab(OverviewTab::Inbox),
                ControlTab::Settings => s.switch_to_settings_tab(),
            })
            .child(
                symbol(icon, 15., tone)
                    .key(format!("{key}-icon"))
                    .shrink_by(0.),
            );
        if !icon_only {
            item = item.child(
                text(label)
                    .key(format!("{key}-label"))
                    .font(label_font(13., if is_active { 640. } else { 520. }))
                    .color(if is_active { ui.foreground } else { ui.body })
                    .nowrap(),
            );
        }
        if count > 0 {
            let display = if count > 99 {
                "99+".to_owned()
            } else {
                count.to_string()
            };
            item = item.child(
                row()
                    .key(format!("{key}-badge"))
                    .inert()
                    .shrink_by(0.)
                    .min_w(18.)
                    .h(18.)
                    .px(5.)
                    .center()
                    .radius(9.)
                    .fill(if is_active {
                        ui.accent.alpha(0.22)
                    } else {
                        ui.foreground.alpha(0.10)
                    })
                    .child(
                        text(display)
                            .font(label_font(11., 680.))
                            .color(if is_active { ui.accent } else { ui.body })
                            .nowrap(),
                    ),
            );
        }
        if is_active {
            let mut underline = el()
                .key(format!("{key}-line"))
                .inert()
                .absolute(0., 53.)
                .h(2.)
                .w_full()
                .fill(ui.accent);
            if !ui.reduce_motion {
                underline = underline
                    .matched("control-tab-line")
                    .matched_in_place()
                    .matched_motion(Spring::snappy(0.20, 0.02));
            }
            item = item.child(underline);
        }
        item
    };

    let mut nav = row()
        .key("control-mode-tabs")
        .role("group")
        .label(tr!(ui, "control.modeTitle"))
        .min_w(0.)
        .shrink()
        .h_full()
        .gap(if compact { 2. } else { 8. })
        .child(tab_item(
            "control-tab-graph",
            tr!(ui, "control.tabGraph"),
            &GRID,
            0,
            ControlTab::Graph,
        ))
        .child(tab_item(
            "control-tab-notifications",
            tr!(ui, "control.tabNotifications"),
            &BELL,
            notify_count,
            ControlTab::Notifications,
        ));
    #[cfg(unix)]
    {
        nav = nav.child(tab_item(
            "control-tab-inbox",
            tr!(ui, "control.tabInbox"),
            &INBOX,
            inbox_count,
            ControlTab::Inbox,
        ));
    }
    nav = nav.child(tab_item(
        "control-tab-settings",
        tr!(ui, "control.tabSettings"),
        &SETTINGS,
        0,
        ControlTab::Settings,
    ));

    let mut bar = row()
        .key("panel-heading")
        .w_full()
        .h(56.)
        .shrink_by(0.)
        .center_y()
        .window_drag()
        .preserve_focus_on_press(true)
        .pl(chrome.leading + if compact { 10. } else { 22. })
        .pr(chrome.trailing + 14.)
        .gap(if compact { 6. } else { 10. })
        .border_sides([0., 0., 1., 0.], ui.border)
        .child(nav)
        .child(el().grow(1.));

    for item in trailing {
        bar = bar.child(item);
    }

    if !compact {
        bar = bar.child(
            text("Esc")
                .font(label_font(12., 460.).mono())
                .color(ui.muted)
                .shrink_by(0.),
        );
    }

    bar.child(glyph_button(
        ui,
        "close-panel",
        tr!(ui, "form.close"),
        &CLOSE,
        move |s, _| {
            if active == ControlTab::Settings {
                if s.settings_parent.is_some() {
                    s.dismiss_panel();
                } else {
                    s.save_settings();
                }
            } else {
                s.close_panel();
            }
        },
    ))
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
        .h(26.)
        .px(3.)
        .gap(6.)
        .center_y()
        .label(label.clone())
        .help(label.clone())
        .child(symbol(icon, 15., ui.muted))
        .child(
            text(if compact { count.to_string() } else { label })
                .font(label_font(12.5, 500.))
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

fn overview_context_menu(ui: &Ui, state: &AppState, target: &OverviewMenu) -> Option<El> {
    let (id, machine) = match target {
        OverviewMenu::Machine(id) => (id, true),
        OverviewMenu::Page(id) => (id, false),
    };
    let anchor = if machine {
        if state
            .config
            .machine(id)
            .is_some_and(|m| tree::machine_shown_on_graph(ui, state, m))
        {
            format!("overview-machine-more-{id}")
        } else {
            format!("saved-machine-{id}")
        }
    } else {
        format!("overview-page-more-{id}")
    };
    let menu_row = |key: String, title: &'static str| {
        button(ui, row())
            .key(key)
            .role("button")
            .label(title)
            .h(34.)
            .px(9.)
            .w_full()
            .radius(6.)
            .gap(10.)
            .center_y()
    };
    let item = |key: String,
                title: &'static str,
                icon: &'static rune::Icon,
                act: fn(&mut AppState, &str, &mut Tx)| {
        let id = id.clone();
        menu_row(key, title)
            .on_press(move |s: &mut AppState, tx: &mut Tx| {
                s.close_overview_menu();
                act(s, &id, tx);
            })
            .child(symbol(icon, 16., ui.muted))
            .child(text(title).font(field_font()).color(ui.foreground))
    };
    let mut menu = col()
        .key("context-menu")
        .w(232.)
        .px(5.)
        .py(5.)
        .gap(2.)
        .anchored_fit(anchor, rune::Side::Bottom, rune::Align::Start, 4.)
        .modal(true, |s: &mut AppState| s.close_overview_menu());
    if machine {
        let m = state.config.machine(id)?;
        menu = menu
            .child(item(
                format!("machine-tools-{id}"),
                tr!(ui, "tools.title"),
                &PORT_FORWARD,
                |s, id, _| s.inspect_machine_in_overview(id),
            ))
            .child(item(
                format!("machine-settings-{id}"),
                if m.is_local() {
                    tr!(ui, "machine.localSettings")
                } else {
                    tr!(ui, "machine.settings")
                },
                &SLIDERS,
                |s, id, _| s.edit_server(id),
            ));
        #[cfg(unix)]
        if !m.is_local() && m.remote_daemon {
            use crate::core::host_lifecycle::HostPhase;
            let phase = state.host_phase(id);
            if phase == HostPhase::Attached {
                let kill_id = id.clone();
                let kill_title = tr!(ui, "host.kill");
                menu = menu
                    .child(el().w_full().h(1.).my(2.).fill(ui.hairline))
                    .child(
                        item(
                            format!("machine-disconnect-{id}"),
                            tr!(ui, "host.detach"),
                            &UNPLUG,
                            |s, id, _| s.detach_host(id),
                        )
                        .help(tr!(ui, "host.detachHelp")),
                    )
                    .child(el().w_full().h(1.).my(2.).fill(ui.hairline))
                    .child(
                        menu_row(format!("machine-kill-{id}"), kill_title)
                            .help(tr!(ui, "host.killHelp"))
                            .on_press(move |s: &mut AppState| {
                                s.close_overview_menu();
                                s.request_kill_host(&kill_id);
                            })
                            .child(symbol(&TRASH, 16., ui.danger))
                            .child(text(kill_title).font(field_font()).color(ui.danger)),
                    );
            } else if phase == HostPhase::Detached {
                let kill_id = id.clone();
                let kill_title = tr!(ui, "host.kill");
                menu = menu
                    .child(el().w_full().h(1.).my(2.).fill(ui.hairline))
                    .child(item(
                        format!("machine-attach-{id}"),
                        tr!(ui, "host.reattach"),
                        &LINK,
                        |s, id, _| s.connect_machine(id),
                    ))
                    .child(el().w_full().h(1.).my(2.).fill(ui.hairline))
                    .child(
                        menu_row(format!("machine-kill-{id}"), kill_title)
                            .help(tr!(ui, "host.killHelp"))
                            .on_press(move |s: &mut AppState| {
                                s.close_overview_menu();
                                s.request_kill_host(&kill_id);
                            })
                            .child(symbol(&TRASH, 16., ui.danger))
                            .child(text(kill_title).font(field_font()).color(ui.danger)),
                    );
            }
        }
    } else {
        let page = state.config.page(id)?;
        menu = menu.child(item(
            format!("rename-{id}"),
            tr!(ui, "workspace.rename"),
            &EDIT,
            |s, id, tx| s.start_rename(id, tx),
        ));
        if state
            .config
            .pages_of(&page.machine_id)
            .filter(|page| !page.is_root())
            .count()
            > 1
        {
            menu = menu
                .child(item(
                    format!("page-up-{id}"),
                    tr!(ui, "workspace.up"),
                    &UP,
                    |s, id, _| s.move_page(id, -1),
                ))
                .child(item(
                    format!("page-down-{id}"),
                    tr!(ui, "workspace.down"),
                    &DOWN,
                    |s, id, _| s.move_page(id, 1),
                ));
        }
        menu = menu.child(item(
            format!("page-settings-{id}"),
            tr!(ui, "workspace.settings"),
            &SLIDERS,
            |s, id, _| s.open_page_settings(id),
        ));
        if state.config.pages.len() > 1 {
            let title = tr!(ui, "workspace.delete");
            menu = menu
                .child(el().w_full().h(1.).my(2.).fill(ui.hairline))
                .child(
                    menu_row(format!("page-delete-{id}"), title)
                        .on_press(|s: &mut AppState| s.request_delete())
                        .child(symbol(&TRASH, 16., ui.danger))
                        .child(text(title).font(field_font()).color(ui.danger)),
                );
        }
    }
    Some(present_solid(state, floating(ui, menu, 11.), 0., -3.))
}

fn offline_shelf(ui: &Ui, state: &AppState, offline: &[&crate::config::Machine]) -> (El, f32) {
    let expanded = state.saved_machines_open;
    let label = tr!(ui, "sidebar.savedOffline", count = offline.len());
    let header_h = 36.;
    let rows_h = if expanded {
        ((offline.len() as f32) * 32. + 10.).min(136.)
    } else {
        0.
    };
    let mut shelf = col()
        .key("saved-machines")
        .w_full()
        .shrink_by(0.)
        .fill(ui.field_bg.alpha(0.65))
        .border_sides([1., 0., 0., 0.], ui.hairline)
        .child(
            row().w_full().h(header_h).px(16.).center_y().child(
                button(ui, row())
                    .key("saved-machines-toggle")
                    .role("button")
                    .checked(expanded)
                    .label(label.clone())
                    .h(26.)
                    .px(8.)
                    .gap(6.)
                    .center_y()
                    .radius(6.)
                    .on_press(|s: &mut AppState| {
                        s.saved_machines_open = !s.saved_machines_open;
                    })
                    .child(symbol(&RIGHT, 12., ui.muted).icon_rotation(if expanded {
                        std::f32::consts::FRAC_PI_2
                    } else {
                        0.0
                    }))
                    .child(
                        text(label)
                            .font(label_font(12., 600.))
                            .color(ui.muted)
                            .nowrap(),
                    ),
            ),
        );
    if expanded {
        let ids: std::rc::Rc<[String]> = offline.iter().map(|m| m.id.clone()).collect();
        let keys = ids.clone();
        let ui_clone = ui.clone();
        let scroller = col()
            .key("offline-rows")
            .w_full()
            .h(rows_h)
            .px(16.)
            .py(4.)
            .scroll(rune::ScrollSpec::default())
            .scroll_fade(rune::ScrollFade::feather(10.))
            .child(
                col()
                    .key("offline-virtual-list")
                    .w_full()
                    .gap(2.)
                    .virtual_rows(
                        ids.len(),
                        30.,
                        move |_: &AppState, i| format!("saved-machine-{}", keys[i]).into(),
                        move |s: &AppState, i| {
                            let Some(m) = s.config.machine(&ids[i]) else {
                                return el();
                            };
                            let id = m.id.clone();
                            let menu_id = id.clone();
                            let name = m.display_name(ui_clone.messages).to_owned();
                            let dest = m.destination().unwrap_or_default();
                            let help = if dest.is_empty() {
                                name.clone()
                            } else {
                                format!("{name}\n{dest}")
                            };
                            button(&ui_clone, row())
                                .key(format!("saved-machine-{id}"))
                                .role("button")
                                .label(name.clone())
                                .help(help)
                                .w_full()
                                .h(30.)
                                .px(10.)
                                .gap(8.)
                                .center_y()
                                .radius(7.)
                                .on_press(move |s: &mut AppState| s.connect_offline_machine(&id))
                                .on_secondary_press(move |s: &mut AppState, _, _| {
                                    s.open_overview_menu(OverviewMenu::Machine(menu_id.clone()));
                                })
                                .child(symbol(&SERVER, 14., ui_clone.muted).shrink_by(0.))
                                .child(dot(ui_clone.faint).shrink_by(0.))
                                .child(
                                    text(name)
                                        .font(label_font(12.5, 550.))
                                        .color(ui_clone.body)
                                        .min_w(0.)
                                        .shrink()
                                        .truncate_fade(),
                                )
                                .children((!dest.is_empty()).then(|| {
                                    text(dest)
                                        .font(label_font(12., 450.).mono())
                                        .color(ui_clone.muted)
                                        .min_w(0.)
                                        .grow(1.)
                                        .truncate_fade()
                                }))
                        },
                    ),
            );
        shelf = shelf.child(scroller);
    }
    (shelf, header_h + rows_h)
}

#[allow(clippy::too_many_arguments)]
fn overview_view(
    ui: &Ui,
    state: &AppState,
    tab: OverviewTab,
    selected: Option<usize>,
    last_child: &HashMap<usize, usize>,
    inspect_machine: Option<&str>,
    menu: Option<&OverviewMenu>,
    overlays: &mut Vec<El>,
) -> El {
    let header_h = 56.;
    let usable_w = (ui.panel.width - ui.panel.chrome.leading - ui.panel.chrome.trailing).max(1.);

    let (active_control_tab, trailing) = match tab {
        OverviewTab::Graph => {
            let connect_help = format!(
                "{}  {}",
                tr!(ui, "sidebar.connectMachine"),
                state.shortcut_label(crate::shortcuts::ShortcutAction::ConnectMachine)
            );
            let connect_btn = if usable_w >= 820. {
                button(ui, row())
                    .key("overview-connect-machine")
                    .role("button")
                    .label(tr!(ui, "sidebar.connectMachine"))
                    .help(connect_help)
                    .h(30.)
                    .px(10.)
                    .gap(6.)
                    .shrink_by(0.)
                    .center_y()
                    .radius(7.)
                    .fill(ui.raised)
                    .border(1., ui.border)
                    .on_press(|s: &mut AppState| s.open_connection_picker())
                    .child(symbol(&PLUS, 14., ui.accent).shrink_by(0.))
                    .child(
                        text(tr!(ui, "sidebar.connectMachine"))
                            .font(label_font(12.5, 580.))
                            .color(ui.foreground)
                            .nowrap(),
                    )
            } else {
                glyph_button(
                    ui,
                    "overview-connect-machine",
                    tr!(ui, "sidebar.connectMachine"),
                    &PLUS,
                    |s, _| s.open_connection_picker(),
                )
                .help(connect_help)
            };
            (ControlTab::Graph, vec![connect_btn])
        }
        OverviewTab::Notifications => {
            let mut items = Vec::new();
            if state.notification_unread_total() > 0 {
                items.push(glyph_button(
                    ui,
                    "notify-mark-all-read",
                    tr!(ui, "notify.markAllRead"),
                    &READ_ALL,
                    |s, _| s.mark_all_notifications_read(),
                ));
            }
            if state.notification_clearable() {
                items.push(
                    glyph_button(
                        ui,
                        "notify-clear",
                        tr!(ui, "notify.clear"),
                        &TRASH,
                        |s, _| s.clear_notifications(),
                    )
                    .help(tr!(ui, "notify.clearHelp")),
                );
            }
            (ControlTab::Notifications, items)
        }
        #[cfg(unix)]
        OverviewTab::Inbox => {
            let mut items = Vec::new();
            let browser = state.inbox.fetch_open && state.inbox.send_draft.is_none();
            if !browser
                && state.inbox.send_draft.is_none()
                && state.inbox.filter != crate::inbox::Filter::Servers
            {
                items.push(glyph_button(
                    ui,
                    "inbox-search-toggle",
                    tr!(ui, "inbox.search"),
                    &FIND,
                    |s, tx| {
                        s.inbox.search_open = !s.inbox.search_open;
                        if s.inbox.search_open {
                            tx.focus("inbox-find", false)
                        } else {
                            s.inbox.clear_search()
                        }
                    },
                ));
            }
            (ControlTab::Inbox, items)
        }
    };

    let header = control_header(ui, state, active_control_tab, trailing);

    if tab == OverviewTab::Notifications {
        let max_w = 780.;
        let margin =
            ((ui.panel.width - max_w) * 0.5).max(if ui.panel.width < 680. { 8. } else { 24. });
        let body = col()
            .key("quick-switcher")
            .label(tr!(ui, "notify.title"))
            .w_full()
            .h_full()
            .focusable(true)
            .on_key(|s: &mut AppState, e: &KeyEvent, _: &mut Tx| {
                if e.key == Key::Escape {
                    s.back();
                    return true;
                }
                if crate::shortcuts::matches_action(
                    &s.config.shortcuts,
                    crate::shortcuts::ShortcutAction::QuickSwitch,
                    e,
                ) {
                    s.close_panel();
                    return true;
                }
                false
            })
            .child(header)
            .child(
                col()
                    .w_full()
                    .grow(1.)
                    .min_h(0.)
                    .px(margin)
                    .child(super::notifications::body(ui, state)),
            );
        return full_overlay(ui, state, body);
    }

    #[cfg(unix)]
    if tab == OverviewTab::Inbox {
        let max_w = 1080.;
        let margin =
            ((ui.panel.width - max_w) * 0.5).max(if ui.panel.width < 680. { 6. } else { 24. });
        let body = col()
            .key("quick-switcher")
            .label(tr!(ui, "inbox.title"))
            .w_full()
            .h_full()
            .focusable(true)
            .on_key(|s: &mut AppState, e: &KeyEvent, _: &mut Tx| {
                if e.key == Key::Escape {
                    s.back();
                    return true;
                }
                false
            })
            .child(header)
            .child(
                col()
                    .w_full()
                    .grow(1.)
                    .min_h(0.)
                    .px(margin)
                    .child(super::inbox::body(ui, state, overlays)),
            );
        return full_overlay(ui, state, body);
    }

    // Graph view (default Control Mode landing surface)
    if let Some(target_menu) = menu
        && let Some(popup) = overview_context_menu(ui, state, target_menu)
    {
        overlays.push(popup);
    }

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

    let offline: Vec<&crate::config::Machine> = state
        .config
        .machines
        .iter()
        .filter(|m| !m.is_local() && !tree::machine_shown_on_graph(ui, state, m))
        .collect();
    let (offline_el, offline_h) = if !offline.is_empty() {
        let (el, h) = offline_shelf(ui, state, &offline);
        (Some(el), h)
    } else {
        (None, 0.)
    };

    let detail_host = inspect_machine.filter(|id| state.config.machine(id).is_some());
    let detail_full_width = detail_host.is_some() && ui.panel.width < 860.;
    let detail_w = if detail_host.is_some() && !detail_full_width {
        if ui.panel.width >= 1200. { 384. } else { 340. }
    } else {
        0.
    };
    let graph_w = (ui.panel.width - detail_w).max(1.);
    let sub_h = if count > 0 && !detail_full_width {
        38.
    } else {
        0.
    };
    let narrow = graph_w < tree::LIST_FALLBACK_WIDTH;
    let footer_h = if count > 0 && !narrow && !detail_full_width {
        40.
    } else {
        0.
    };
    let viewport_h = (ui.panel.height - header_h - sub_h - offline_h - footer_h).max(0.);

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
        let built = tree::canvas(ui, state, &model, active, graph_w, viewport_h);
        let pct = (state.overview_zoom.scale() * 100.0)
            .round()
            .clamp(1.0, 999.0) as u32;
        let show_hint = graph_w >= 720.0;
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
                        .zoom_at(1.0, [graph_w * 0.5, viewport_h * 0.5], tx);
                }),
            ));
        let mut footer = row()
            .key("overview-footer")
            .w_full()
            .h(footer_h)
            .shrink_by(0.)
            .px(20.)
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
                .build(&state.overview_zoom, [graph_w, viewport_h]),
            );
        (area, built.boxes, Some(footer))
    };

    let nav_boxes = node_boxes;
    let status_strip = (count > 0 && !detail_full_width).then(|| {
        let machines = model.machine_count();
        let total = statuses.len();
        let compact = graph_w < 640.;
        let mut strip = row()
            .key("overview-status-strip")
            .w_full()
            .h(sub_h)
            .shrink_by(0.)
            .px(if compact { 12. } else { 22. })
            .gap(if compact { 5. } else { 10. })
            .center_y()
            .border_sides([0., 0., 1., 0.], ui.hairline)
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
            .child(el().w(1.).h(14.).mx(4.).fill(ui.border));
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
            strip =
                strip.child(
                    button(ui, row())
                        .key(key)
                        .role("button")
                        .label(title.clone())
                        .help(title)
                        .radius(6.)
                        .h(26.)
                        .px(5.)
                        .center_y()
                        .gap(5.)
                        .shrink_by(0.)
                        .on_press(move |s: &mut AppState, tx: &mut Tx| {
                            if let Some(next) = cycle_in_list(&list, active) {
                                select_overview_node(
                                    s,
                                    next,
                                    narrow,
                                    &boxes,
                                    [graph_w, viewport_h],
                                    tx,
                                );
                            }
                        })
                        .child(bucket.strip_icon(ui, format!("overview-stat-{kind}")))
                        .child(text(amount).font(label_font(12.5, 560.)).color(
                            if bucket == Idle {
                                ui.muted
                            } else {
                                ui.foreground
                            },
                        )),
                );
        }
        strip
    });

    let main_body = if detail_full_width {
        tools::machine_detail_panel(ui, state, detail_host.unwrap(), true)
    } else {
        let graph_col = col()
            .key("overview-graph-column")
            .min_w(0.)
            .grow(1.)
            .h_full()
            .min_h(0.)
            .children(status_strip)
            .child(canvas_area)
            .children(offline_el)
            .children(footer_bar);
        let mut split = row()
            .key("overview-graph-body")
            .w_full()
            .min_h(0.)
            .grow(1.)
            .child(graph_col);
        if let Some(host) = detail_host {
            split = split.child(tools::machine_detail_panel(ui, state, host, false));
        }
        split
    };

    let body = col()
        .key("quick-switcher")
        .label(tr!(ui, "switch.title"))
        .w_full()
        .h_full()
        .focusable(true)
        .on_key(move |s: &mut AppState, e: &KeyEvent, tx: &mut Tx| {
            if e.key == Key::Escape {
                s.back();
                return true;
            }
            if s.renaming.is_some() || s.net_ui.forward_form_open {
                return false;
            }
            if crate::shortcuts::matches_action(
                &s.config.shortcuts,
                crate::shortcuts::ShortcutAction::QuickSwitch,
                e,
            ) {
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
                    select_overview_node(s, next, narrow, &nav_boxes, [graph_w, viewport_h], tx);
                }
                return true;
            }
            if !narrow && !detail_full_width && s.overview_zoom.handle_key(e, tx) {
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
                ..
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
                        [graph_w, viewport_h],
                        tx,
                    );
                }
            }
            true
        })
        .child(header)
        .child(main_body);
    full_overlay(ui, state, body)
}

pub(super) fn view(ui: &Ui, state: &AppState, overlays: &mut Vec<El>) -> El {
    match &state.panel {
        Panel::ConnectPicker {
            query,
            selected,
            selected_for,
        } => connect_view(ui, state, query, *selected, selected_for),
        Panel::Overview {
            tab,
            selected,
            last_child,
            inspect_machine,
            menu,
        } => overview_view(
            ui,
            state,
            *tab,
            *selected,
            last_child,
            inspect_machine.as_deref(),
            menu.as_ref(),
            overlays,
        ),
        _ => unreachable!(),
    }
}
