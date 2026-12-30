//! Unified full-screen 3-Tab Control Mode (`Overview` / `Files` / `Settings`)
//! and nested saved-machine connection picker. Browsing never logs in or starts a shell.
mod tree;

use super::*;
use crate::app::{ControlModal, OverviewMenu, OverviewTab};
use rune::Key;
use std::collections::HashMap;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(in crate::ui) enum ControlTab {
    Graph,
    #[cfg(unix)]
    Inbox,
    Settings,
}

#[derive(Clone)]
pub(super) enum OverviewTarget {
    Machine(String),
    Page(String),
    Session { page_id: String, session_id: usize },
}

impl OverviewTarget {
    fn open(&self, state: &mut AppState) {
        match self {
            Self::Machine(id) => {
                if state.config.machine(id).is_some_and(|m| !m.is_local()) {
                    state.inspect_machine_in_overview(id);
                }
            }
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
            _ => {}
        }
    }
}

#[derive(Clone)]
enum ConnectTarget {
    Machine(String),
    SshAlias(Box<crate::config::Machine>),
    RawSsh(String),
}

impl ConnectTarget {
    fn open(&self, state: &mut AppState) {
        match self {
            Self::Machine(id) => state.connect_machine(id),
            Self::SshAlias(machine) => state.connect_omnibox_ssh_host((**machine).clone()),
            Self::RawSsh(raw) => {
                state.connect_omnibox_raw(raw);
            }
        }
    }
}

/// Shared peer 3-tab navigation header (`44px`, aligned with macOS traffic lights)
/// used by all Control Mode views (`Graph`, `Inbox`, and `Settings`).
pub(in crate::ui) fn control_header(
    ui: &Ui,
    state: &AppState,
    active: ControlTab,
    trailing: Vec<El>,
) -> El {
    let chrome = ui.panel.chrome;
    let width = (ui.panel.width - chrome.leading - chrome.trailing).max(1.);
    let compact = width < 700.;
    let icon_only = width < 500.;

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
                .absolute(0., TITLEBAR_HEIGHT - 2.)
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
        .gap(if compact { 2. } else { 6. })
        .child(tab_item(
            "control-tab-graph",
            tr!(ui, "control.tabGraph"),
            &GRID,
            0,
            ControlTab::Graph,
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
        .h(TITLEBAR_HEIGHT)
        .shrink_by(0.)
        .center_y()
        .window_drag()
        .preserve_focus_on_press(true)
        .pl(chrome.leading + if compact { 10. } else { 18. })
        .pr(chrome.trailing + 12.)
        .gap(if compact { 6. } else { 10. })
        .border_sides([0., 0., 1., 0.], ui.border)
        .child(nav)
        .child(el().grow(1.));

    for item in trailing {
        bar = bar.child(item);
    }

    let close_key = if state.control_modal.is_some() {
        "control-close-panel-bg"
    } else {
        "close-panel"
    };
    bar.child(glyph_button(
        ui,
        close_key,
        tr!(ui, "form.close"),
        &CLOSE,
        move |s, _| {
            if active == ControlTab::Settings {
                s.save_settings();
            } else {
                s.close_panel();
            }
        },
    ))
}

struct ConnectChoice {
    title: String,
    detail: String,
    target: ConnectTarget,
}

enum PickerRow {
    Header {
        id: &'static str,
        label: &'static str,
    },
    Option {
        choice_idx: usize,
        choice: ConnectChoice,
    },
}

fn connect_rows(ui: &Ui, state: &AppState, query: &str) -> (Vec<PickerRow>, Vec<ConnectTarget>) {
    let mut seen_dests = std::collections::HashSet::new();
    let mut saved = Vec::new();
    for machine in state.connection_options(query) {
        let name = machine.display_name(ui.messages);
        let address = machine.destination().unwrap_or_default();
        if !address.is_empty() {
            seen_dests.insert(address.to_lowercase());
        }
        saved.push(ConnectChoice {
            title: name.into(),
            detail: if name == address {
                String::new()
            } else {
                address
            },
            target: ConnectTarget::Machine(machine.id.clone()),
        });
    }

    let needle = query.to_lowercase();
    let mut ssh_aliases = Vec::new();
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
        ssh_aliases.push(ConnectChoice {
            title: name.to_owned(),
            detail: if addr == name { String::new() } else { addr },
            target: ConnectTarget::SshAlias(Box::new(candidate.clone())),
        });
    }

    let mut rows = Vec::new();
    let mut targets = Vec::new();

    // Omnibox direct SSH connect row always appears FIRST when query parses cleanly.
    if !query.is_empty()
        && let Some(parsed) = crate::import::parse_address(query)
        && let Some(dest) = parsed.destination()
        && !seen_dests.contains(&dest.to_lowercase())
    {
        let idx = targets.len();
        let target = ConnectTarget::RawSsh(query.to_owned());
        targets.push(target.clone());
        rows.push(PickerRow::Option {
            choice_idx: idx,
            choice: ConnectChoice {
                title: tr!(ui, "switch.connectDirect", target = dest),
                detail: String::new(),
                target,
            },
        });
    }

    if !saved.is_empty() {
        rows.push(PickerRow::Header {
            id: "saved",
            label: tr!(ui, "switch.savedGroup"),
        });
        for choice in saved {
            let idx = targets.len();
            targets.push(choice.target.clone());
            rows.push(PickerRow::Option {
                choice_idx: idx,
                choice,
            });
        }
    }

    if !ssh_aliases.is_empty() {
        rows.push(PickerRow::Header {
            id: "ssh-config",
            label: tr!(ui, "switch.sshConfigGroup"),
        });
        for choice in ssh_aliases {
            let idx = targets.len();
            targets.push(choice.target.clone());
            rows.push(PickerRow::Option {
                choice_idx: idx,
                choice,
            });
        }
    }

    (rows, targets)
}

fn connect_option_row(
    ui: &Ui,
    state: &AppState,
    item: &ConnectChoice,
    index: usize,
    selected: bool,
) -> El {
    let target = item.target.clone();
    let is_raw = matches!(target, ConnectTarget::RawSsh(_));
    let icon = if is_raw { &LINK } else { &SERVER };
    let online = match &target {
        ConnectTarget::Machine(id) => state.machine_active(id),
        _ => false,
    };
    let mut item_row = button(ui, row())
        .key(format!("switch-item-{index}"))
        .role("button")
        .label(format!("{} {}", item.title, item.detail))
        .w_full()
        .h(38.)
        .px(10.)
        .radius(8.)
        .center_y()
        .gap(9.)
        .fill(if selected {
            ui.accent.alpha(0.12)
        } else {
            rune::Color::TRANSPARENT
        })
        .on_press(move |s: &mut AppState, _: &mut Tx| target.open(s))
        .child(symbol(
            icon,
            15.,
            if selected { ui.accent } else { ui.muted },
        ))
        .child(
            text(item.title.clone())
                .min_w(0.)
                .grow(1.)
                .truncate_fade()
                .color(ui.foreground)
                .font(field_font()),
        );
    if !item.detail.is_empty() {
        item_row = item_row.child(
            text(item.detail.clone())
                .max_w(196.)
                .truncate_fade()
                .color(ui.muted)
                .font(label_font(12., 480.).mono()),
        );
    }
    if online {
        item_row = item_row.child(dot(ui.online).shrink_by(0.));
    }
    let ConnectTarget::Machine(id) = &item.target else {
        return item_row;
    };
    let endpoint = state.config.machine(id).and_then(|m| {
        state
            .connection_endpoint(m)
            .or_else(|| crate::latency::Endpoint::machine(m))
    });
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

pub(in crate::ui) fn connect_view(
    ui: &Ui,
    state: &AppState,
    query: &rune::TextEdit,
    selected: usize,
    selected_for: &str,
) -> El {
    let available = ui.panel.width - 48.;
    let (rows, targets) = connect_rows(ui, state, query.text.trim());
    let row_count = rows.len().max(1);
    let count = targets.len();
    let active = if selected_for == query.text {
        selected.min(count.saturating_sub(1))
    } else {
        0
    };
    let choice = targets.get(active).cloned();
    let width = f32::min(510., available);
    let mut scroller = col()
        .w_full()
        .gap(2.)
        .px(12.)
        .py(8.)
        .min_h(0.)
        .grow(1.)
        .scroll(rune::ScrollSpec::default())
        .key("connect-list");
    if !rows.is_empty() {
        let ui_clone = ui.clone();
        let rows = std::rc::Rc::new(rows);
        let rows_for_keys = std::rc::Rc::clone(&rows);
        scroller = scroller.child(col().key("connect-options").w_full().gap(2.).virtual_rows(
            rows.len(),
            38.,
            move |_: &AppState, i| match &rows_for_keys[i] {
                PickerRow::Header { id, .. } => format!("connect-group-{id}").into(),
                PickerRow::Option { choice_idx, .. } => format!("switch-item-{choice_idx}").into(),
            },
            move |s: &AppState, i| {
                match &rows[i] {
                    PickerRow::Header { id, label } => row()
                        .key(format!("connect-group-{id}"))
                        .w_full()
                        .h(38.)
                        .pt(12.)
                        .pb(4.)
                        .px(10.)
                        .center_y()
                        .child(
                            text(*label)
                                .font(label_font(11.5, 620.))
                                .color(ui_clone.muted)
                                .nowrap(),
                        ),
                    PickerRow::Option { choice_idx, choice } => {
                        connect_option_row(&ui_clone, s, choice, *choice_idx, *choice_idx == active)
                    }
                }
            },
        ));
    } else {
        let label = if query.text.is_empty() {
            tr!(ui, "switch.noMachines")
        } else {
            tr!(ui, "switch.none")
        };
        scroller = scroller.child(
            row()
                .key("connect-empty")
                .w_full()
                .h(68.)
                .center()
                .child(text(label).font(field_font()).color(ui.muted)),
        );
    }
    let height = (116. + 40. * row_count as f32)
        .clamp(192., 480.)
        .min(ui.panel.height - 52.);
    let title = tr!(ui, "sidebar.connectMachine");
    let field = text_input(query, label_font(14., 500.))
        .key("quick-query")
        .label(title)
        .placeholder(tr!(ui, "switch.connectPlaceholder"), ui.muted)
        .single_line()
        .min_w(0.)
        .grow(1.)
        .h(34.)
        .py(6.)
        .color(ui.foreground)
        .on_edit(|s: &mut AppState| s.form_field(0))
        .on_input_key(move |s: &mut AppState, e: &KeyEvent, tx: &mut Tx| {
            if crate::shortcuts::matches_action(
                &s.config.shortcuts,
                crate::shortcuts::ShortcutAction::ConnectMachine,
                e,
            ) {
                s.dismiss_control_modal();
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
            if let Some(ControlModal::ConnectPicker {
                selected,
                selected_for,
                query,
            }) = &mut s.control_modal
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
        .on_escape(|s: &mut AppState, _: &mut Tx| s.dismiss_control_modal());

    let manage_label = tr!(ui, "switch.manage");
    let body = col()
        .key("connect-picker")
        .label(title)
        .w_full()
        .h_full()
        .child(
            row()
                .key("connect-search")
                .w_full()
                .h(52.)
                .px(16.)
                .gap(10.)
                .center_y()
                .border_sides([0., 0., 1., 0.], ui.hairline)
                .child(symbol(&FIND, 16., ui.muted))
                .child(field)
                .child(glyph_button(
                    ui,
                    "close-panel",
                    tr!(ui, "form.close"),
                    &CLOSE,
                    |s, _| s.dismiss_control_modal(),
                )),
        )
        .child(scroller)
        .child(
            row()
                .key("connect-actions")
                .h(44.)
                .px(16.)
                .gap(8.)
                .center_y()
                .w_full()
                .border_sides([1., 0., 0., 0.], ui.hairline)
                .child(
                    text(tr!(ui, "switch.keyboardHint"))
                        .font(label_font(11.5, 480.))
                        .color(ui.faint)
                        .min_w(0.)
                        .shrink()
                        .truncate_fade(),
                )
                .child(el().grow(1.))
                .child(
                    button(ui, row())
                        .key("manage-servers")
                        .role("button")
                        .label(manage_label)
                        .h(26.)
                        .px(8.)
                        .gap(4.)
                        .center_y()
                        .radius(6.)
                        .shrink_by(0.)
                        .on_press(|s: &mut AppState| s.open_servers_settings())
                        .child(
                            text(manage_label)
                                .font(label_font(12., 540.))
                                .color(ui.muted)
                                .nowrap(),
                        )
                        .child(symbol(&RIGHT, 12., ui.faint).shrink_by(0.)),
                ),
        );
    dialog(ui, state, body, width, height)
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

fn select_overview_node(s: &mut AppState, next: usize, tx: &mut Tx) {
    let animate = !s.reduce_motion();
    if let Panel::Overview { selected, .. } = &mut s.panel {
        if animate {
            tx.animated();
        }
        *selected = Some(next);
        tx.scroll_into_view(format!("switch-item-{next}"));
    }
}

fn overview_context_menu(ui: &Ui, state: &AppState, target: &OverviewMenu) -> Option<El> {
    let (id, kind) = match target {
        OverviewMenu::Machine(id) => (id, 0u8),
        OverviewMenu::Page(id) => (id, 1u8),
        OverviewMenu::DetailMachine(id) => (id, 2u8),
    };
    let (anchor, align) = match kind {
        0 => {
            let a = if state
                .config
                .machine(id)
                .is_some_and(|m| tree::machine_shown_on_graph(ui, state, m))
            {
                format!("overview-machine-more-{id}")
            } else {
                format!("saved-machine-{id}")
            };
            (a, rune::Align::Start)
        }
        1 => (format!("overview-page-more-{id}"), rune::Align::Start),
        _ => ("detail-panel-more".to_owned(), rune::Align::End),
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
        .anchored_fit(anchor, rune::Side::Bottom, align, 4.)
        .modal(true, |s: &mut AppState| s.close_overview_menu());

    if kind == 0 || kind == 2 {
        let m = state.config.machine(id)?;
        if kind == 0 && !m.is_local() {
            menu = menu.child(item(
                format!("machine-tools-{id}"),
                tr!(ui, "tools.title"),
                &PORT_FORWARD,
                |s, id, _| s.inspect_machine_in_overview(id),
            ));
        }
        if kind == 2 {
            menu = menu.child(item(
                format!("detail-add-temp-term-{id}"),
                tr!(ui, "control.addTempTerminal"),
                &PROMPT,
                |s, id, _| s.add_terminal_on_machine(id),
            ));
        }
        menu = menu.child(item(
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

fn overview_split_divider(ui: &Ui) -> El {
    el().key("overview-detail-divider")
        .motion(Spring::NONE)
        .w(DOCK_GAP)
        .h_full()
        .shrink_by(0.)
        .center()
        .radius(4.)
        .hover(ui.accent.alpha(0.14))
        .press(ui.accent.alpha(0.22))
        .cursor(rune::Cursor::ResizeColumn)
        .preserve_focus_on_press(true)
        .help(tr!(ui, "split.resize"))
        .on_drag(|s: &mut AppState, drag: &mut Drag, _: &mut Tx| {
            let [wx, _] = drag.window_point();
            match drag.phase {
                Phase::Down => {
                    s.overview_detail_drag = Some((wx, s.overview_detail_ratio));
                }
                Phase::Move => {
                    if let Some((start_x, start_ratio)) = s.overview_detail_drag {
                        let avail = (s.overview_split_width - DOCK_GAP).max(1.0);
                        let delta = (start_x - wx) / avail;
                        s.overview_detail_ratio = (start_ratio + delta).clamp(0.28, 0.62);
                    }
                }
                Phase::Up => {
                    s.overview_detail_drag = None;
                }
            }
        })
        .child(el().w(2.).h(32.).radius(1.).fill(ui.foreground.alpha(0.14)))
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
    let active_control_tab = match tab {
        OverviewTab::Graph => ControlTab::Graph,
        #[cfg(unix)]
        OverviewTab::Inbox => ControlTab::Inbox,
    };

    let header = control_header(ui, state, active_control_tab, Vec::new());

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
    use tree::StatusBucket::{Blocked, Error, Working};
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
    let working_nodes: Vec<_> = statuses
        .iter()
        .filter_map(|&(i, status)| (status == Working).then_some(i))
        .collect();
    let remembered = last_child.clone();

    let offline: Vec<&crate::config::Machine> = state
        .config
        .machines
        .iter()
        .filter(|m| !m.is_local() && !tree::machine_shown_on_graph(ui, state, m))
        .collect();

    let detail_host =
        inspect_machine.filter(|id| state.config.machine(id).is_some_and(|m| !m.is_local()));
    let split_w = (ui.panel.width - CARD_PAD_X * 2.).max(1.);
    let split_h = (ui.panel.height - TITLEBAR_HEIGHT - CARD_PAD_TOP - CARD_PAD_BOTTOM).max(1.);
    let detail_full_width = detail_host.is_some() && split_w < 740.;
    let (graph_w, detail_w) = if detail_host.is_some() && !detail_full_width {
        let avail = (split_w - DOCK_GAP).max(1.);
        let max_detail = (avail * 0.62).max(280.).min((avail - 320.).max(260.));
        let min_detail = 280.0_f32.min(max_detail);
        let dw = (avail * state.overview_detail_ratio).clamp(min_detail, max_detail);
        ((avail - dw).max(1.), dw)
    } else {
        (split_w, 0.)
    };
    let narrow = graph_w < tree::LIST_FALLBACK_WIDTH;
    let card_border = ui.foreground.alpha(if ui.dark { 0.06 } else { 0.085 });

    let graph_card = if detail_full_width {
        None
    } else {
        let inner = if count == 0 {
            col().key("quick-list").w_full().min_h(0.).grow(1.).child(
                col()
                    .key("switch-empty")
                    .w_full()
                    .min_h(split_h)
                    .gap(12.)
                    .center()
                    .child(
                        text(tr!(ui, "switch.noActiveConnections"))
                            .font(field_font())
                            .color(ui.muted),
                    )
                    .child(text_button(
                        ui,
                        "overview-connect-machine",
                        tr!(ui, "sidebar.connectMachine"),
                        true,
                        |s, _| s.open_connection_picker(),
                    )),
            )
        } else if narrow {
            let mut list_stage = row().key("overview-center-stage").w_full().shrink_by(0.);
            if detail_host.is_some() {
                list_stage = list_stage.child(
                    el().key("overview-canvas-backdrop")
                        .absolute(0., 0.)
                        .w_full()
                        .h_full()
                        .on_press(|s: &mut AppState| s.clear_inspected_machine()),
                );
            }
            list_stage = list_stage
                .child(el().grow(1.))
                .child(tree::list(ui, state, &model, &offline, active, graph_w))
                .child(el().grow(1.));
            col()
                .key("quick-list")
                .w_full()
                .min_h(0.)
                .grow(1.)
                .scroll(rune::ScrollSpec::default())
                .child(list_stage)
        } else {
            let built = tree::canvas(ui, state, &model, &offline, active, graph_w, split_h);
            let top_pad = ((split_h - built.content_h) * 0.5).max(16.);
            let bottom_pad = 24.;
            let min_stage_h = split_h.max(top_pad + built.content_h + bottom_pad);
            let mut stage = row()
                .key("overview-center-stage")
                .w_full()
                .min_h(min_stage_h)
                .pt(top_pad)
                .pb(bottom_pad)
                .shrink_by(0.);
            if detail_host.is_some() {
                stage = stage.child(
                    el().key("overview-canvas-backdrop")
                        .absolute(0., 0.)
                        .w_full()
                        .h_full()
                        .on_press(|s: &mut AppState| s.clear_inspected_machine()),
                );
            }
            stage = stage
                .child(el().grow(1.))
                .child(built.el)
                .child(el().grow(1.));
            col()
                .key("quick-list")
                .w_full()
                .min_h(0.)
                .grow(1.)
                .scroll(rune::ScrollSpec::default())
                .child(stage)
        };
        Some(
            col()
                .key("overview-graph-card")
                .min_w(0.)
                .grow(1.)
                .h_full()
                .min_h(0.)
                .radius(CARD_RADIUS)
                .clip_rounded(CARD_RADIUS)
                .fill(ui.panel_bg)
                .border(1., card_border)
                .child(inner),
        )
    };

    let stage_body = if detail_full_width {
        tools::machine_detail_panel(ui, state, detail_host.unwrap(), true, split_w)
    } else {
        let mut split = row()
            .key("overview-graph-body")
            .w_full()
            .min_h(0.)
            .grow(1.)
            .on_layout(|s: &mut AppState, r| {
                s.overview_split_width = r[2];
            })
            .children(graph_card);
        if let Some(host) = detail_host {
            split = split
                .child(overview_split_divider(ui))
                .child(tools::machine_detail_panel(
                    ui, state, host, false, detail_w,
                ));
        }
        split
    };

    let main_stage = col()
        .key("overview-stage")
        .w_full()
        .min_h(0.)
        .grow(1.)
        .fill(ui.bg)
        .px(CARD_PAD_X)
        .pt(CARD_PAD_TOP)
        .pb(CARD_PAD_BOTTOM)
        .child(stage_body);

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
                    select_overview_node(s, next, tx);
                }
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
                tx.scroll_into_view(format!("switch-item-{next}"));
            }
            true
        })
        .child(header)
        .child(main_stage);
    full_overlay(ui, state, body)
}

pub(super) fn view(ui: &Ui, state: &AppState, overlays: &mut Vec<El>) -> El {
    match &state.panel {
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
