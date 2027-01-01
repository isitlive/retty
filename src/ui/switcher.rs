//! Unified full-screen 3-Tab Control Mode (`Overview` / `Files` / `Settings`)
//! and nested saved-machine connection picker. Browsing never logs in or starts a shell.
mod tree;

use super::*;
use crate::app::{ControlModal, OverviewInspector, OverviewTab};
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
            Self::Machine(id) => state.inspect_machine_in_overview(id),
            Self::Page(id) => state.inspect_page_in_overview(id),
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
pub(in crate::ui) fn control_header(ui: &Ui, state: &AppState, active: ControlTab) -> El {
    let width = chrome::available_width(ui);
    let compact = width < 700.;
    let icon_only = width < 416.;

    let tab_item = |key: &'static str,
                    label: &'static str,
                    icon: &'static rune::Icon,
                    tab: ControlTab| {
        let is_active = active == tab;
        let tone = if is_active { ui.accent } else { ui.muted };
        #[cfg(unix)]
        let file_badge = (tab == ControlTab::Inbox)
            .then(|| chrome::file_badge(ui))
            .flatten();
        let (marker, detail) = match tab {
            ControlTab::Graph => (
                chrome::terminal_mark(ui).map(|tone| ("control-graph-attention", tone)),
                chrome::attention_summary(ui, true, false),
            ),
            #[cfg(unix)]
            ControlTab::Inbox => (
                icon_only
                    .then(|| chrome::file_mark(ui).map(|tone| ("control-files-attention", tone)))
                    .flatten(),
                chrome::attention_summary(ui, false, true),
            ),
            ControlTab::Settings => (None, String::new()),
        };
        let mut item = tooltip::attach_when(
            button(ui, row())
                .key(key)
                .role("tab")
                .checked(is_active)
                .label(tooltip::lines([label, detail.as_str()]))
                .h(30.)
                .px(if icon_only || compact { 8. } else { 10. })
                .gap(6.)
                .center()
                .radius(7.)
                .clip_rounded(7.)
                .fill(rune::Color::TRANSPARENT)
                .hover(ui.foreground.alpha(0.055))
                .shrink_by(0.)
                .on_press(move |s: &mut AppState| match tab {
                    ControlTab::Graph => s.switch_control_tab(OverviewTab::Graph),
                    #[cfg(unix)]
                    ControlTab::Inbox => s.switch_control_tab(OverviewTab::Inbox),
                    ControlTab::Settings => s.switch_to_settings_tab(),
                }),
            icon_only,
            label,
        );
        if is_active {
            let mut active_pill = col()
                .key(format!("{key}-pill"))
                .inert()
                .absolute(0., 0.)
                .w_full()
                .h_full()
                .radius(7.)
                .fill(ui.foreground.alpha(0.09));
            if !ui.reduce_motion {
                active_pill = active_pill
                    .matched("control-tab-pill")
                    .matched_in_place()
                    .matched_motion(Spring::snappy(0.24, 0.05));
            }
            item = item.child(active_pill);
        }
        item = item.child(tooltip::attach_when(
            chrome::marked_icon(ui, icon, tone, marker).key(format!("{key}-icon")),
            !detail.is_empty(),
            detail,
        ));
        if !icon_only {
            item = item.child(
                text(label)
                    .key(format!("{key}-label"))
                    .font(label_font(13., if is_active { 620. } else { 520. }))
                    .color(if is_active { ui.foreground } else { ui.muted })
                    .nowrap(),
            );
            #[cfg(unix)]
            if let Some((count, badge_tone)) = file_badge {
                item = item.child(
                    row()
                        .key("control-files-badge")
                        .shrink_by(0.)
                        .h(18.)
                        .min_w(18.)
                        .px(5.)
                        .center()
                        .radius(9.)
                        .fill(badge_tone.alpha(if ui.dark { 0.20 } else { 0.14 }))
                        .border(1., badge_tone.alpha(0.38))
                        .child(
                            text(chrome::badge_count_text(count))
                                .font(label_font(10.5, 650.).mono())
                                .color(badge_tone)
                                .nowrap(),
                        ),
                );
            }
        }
        item
    };

    let mut nav = row()
        .key("control-mode-tabs")
        .role("group")
        .label(tr!(ui, "control.modeTitle"))
        .min_w(0.)
        .shrink()
        .center_y()
        .gap(if compact { 2. } else { 4. })
        .child(tab_item(
            "control-tab-graph",
            tr!(ui, "control.tabGraph"),
            &GRID,
            ControlTab::Graph,
        ));
    #[cfg(unix)]
    {
        nav = nav.child(tab_item(
            "control-tab-inbox",
            tr!(ui, "control.tabInbox"),
            &INBOX,
            ControlTab::Inbox,
        ));
    }
    nav = nav.child(tab_item(
        "control-tab-settings",
        tr!(ui, "control.tabSettings"),
        &SETTINGS,
        ControlTab::Settings,
    ));

    chrome::title_bar(ui, state, chrome::Bar::Control).child(nav)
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
    let icon = if is_raw { &PLUG } else { &SERVER };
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
            if crate::shortcuts::matches_action(
                &s.config.shortcuts,
                crate::shortcuts::ShortcutAction::QuickSwitch,
                e,
            ) {
                s.close_control_plane();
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
                .child(close_button(ui, "close-panel", |s, _| {
                    s.dismiss_control_modal()
                })),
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

fn cycle_in_list(list: &[usize], current: usize, backward: bool) -> Option<usize> {
    if list.is_empty() {
        return None;
    }
    let len = list.len();
    if let Some(pos) = list.iter().position(|&idx| idx == current) {
        let next = if backward {
            (pos + len - 1) % len
        } else {
            (pos + 1) % len
        };
        Some(list[next])
    } else if backward {
        Some(list[len - 1])
    } else {
        Some(list[0])
    }
}

fn select_overview_node(s: &mut AppState, next: usize, tx: &mut Tx) {
    let animate = !s.reduce_motion();
    s.overview_select_hint = None;
    if let Panel::Overview { selected, .. } = &mut s.panel {
        if animate {
            tx.animated();
        }
        *selected = Some(next);
        tx.scroll_into_view(format!("switch-item-{next}"));
    }
}

fn is_blackboard_inspector(state: &AppState, inspector: Option<&OverviewInspector>) -> bool {
    matches!(inspector, Some(OverviewInspector::Page(_)))
        && state.board_ui.tab == crate::board::WorkspaceInspectorTab::Blackboard
}

/// Hard width bounds `(min_detail, max_detail)` for the Overview right inspector card.
/// Blackboard gets a much wider reading and writing canvas; machine/settings detail cards
/// reserve enough horizontal budget on the left for the three-column graph.
fn overview_detail_bounds(avail: f32, blackboard: bool) -> (f32, f32) {
    if blackboard {
        let min_detail = 420.0_f32.min((avail * 0.52).max(1.0));
        let max_detail = (avail - 240.0)
            .max(min_detail)
            .min((avail * 0.80).max(min_detail));
        return (min_detail, max_detail);
    }
    const MIN_DETAIL: f32 = 320.0;
    const MAX_DETAIL: f32 = 640.0;
    const MIN_GRAPH_FOR_TREE: f32 = 580.0;
    if avail >= MIN_DETAIL + MIN_GRAPH_FOR_TREE {
        let max_detail = (avail - MIN_GRAPH_FOR_TREE).clamp(MIN_DETAIL, MAX_DETAIL);
        (MIN_DETAIL, max_detail)
    } else {
        let min_detail = 280.0_f32.min((avail * 0.44).max(1.0));
        let max_detail = (avail - tree::LIST_FALLBACK_WIDTH)
            .max(min_detail)
            .min((avail * 0.48).max(min_detail));
        (min_detail, max_detail)
    }
}

fn overview_split_divider(ui: &Ui, state: &AppState, blackboard: bool) -> El {
    let dragging = state.overview_detail_drag.is_some();
    let at_limit = dragging && state.overview_detail_at_limit;
    let line = if at_limit {
        el().key("overview-detail-divider-line")
            .w(2.5)
            .h_full()
            .radius(1.25)
            .fill(ui.danger)
            .box_shadow(rune::Shadow {
                blur: 8.0,
                color: ui.danger.alpha(0.55),
                ..Default::default()
            })
    } else if dragging {
        el().key("overview-detail-divider-line")
            .w(2.)
            .h_full()
            .radius(1.)
            .fill(ui.accent.alpha(0.65))
    } else {
        el().key("overview-detail-divider-line")
            .w(2.)
            .h(36.)
            .radius(1.)
            .fill(ui.foreground.alpha(0.16))
    };

    let mut track = el()
        .key("overview-detail-divider")
        .motion(Spring::NONE)
        .w(DOCK_GAP)
        .h_full()
        .shrink_by(0.)
        .center()
        .radius(4.)
        .cursor(rune::Cursor::ResizeColumn)
        .preserve_focus_on_press(true)
        .help(tr!(ui, "split.resize"))
        .on_drag(move |s: &mut AppState, drag: &mut Drag, _: &mut Tx| {
            let [wx, _] = drag.window_point();
            let avail = (s.overview_split_width - DOCK_GAP).max(1.0);
            let (min_detail, max_detail) = overview_detail_bounds(avail, blackboard);
            match drag.phase {
                Phase::Down => {
                    let ratio = if blackboard {
                        s.board_ui.panel_ratio
                    } else {
                        s.overview_detail_ratio
                    };
                    let current_dw = (avail * ratio).clamp(min_detail, max_detail);
                    s.overview_detail_drag = Some((wx, current_dw / avail));
                    s.overview_detail_at_limit = false;
                }
                Phase::Move => {
                    if let Some((start_x, start_ratio)) = s.overview_detail_drag {
                        let delta = (start_x - wx) / avail;
                        let raw_dw = avail * (start_ratio + delta);
                        let clamped_dw = raw_dw.clamp(min_detail, max_detail);
                        s.overview_detail_at_limit =
                            raw_dw < min_detail - 1.0 || raw_dw > max_detail + 1.0;
                        if blackboard {
                            s.board_ui.panel_ratio = (clamped_dw / avail).clamp(0.30, 0.82);
                        } else {
                            s.overview_detail_ratio = (clamped_dw / avail).clamp(0.15, 0.70);
                        }
                    }
                }
                Phase::Up => {
                    if !drag.cancelled() && drag.clicks >= 2 && drag.dx.abs() < 4.0 {
                        if blackboard {
                            s.board_ui.panel_ratio = crate::board::DEFAULT_BOARD_PANEL_RATIO;
                        } else {
                            s.overview_detail_ratio = 0.36;
                        }
                    }
                    s.overview_detail_drag = None;
                    s.overview_detail_at_limit = false;
                }
            }
        });
    if at_limit {
        track = track.fill(ui.danger.alpha(0.14));
    } else if dragging {
        track = track.fill(ui.accent.alpha(0.10));
    } else {
        track = track
            .hover(ui.accent.alpha(0.14))
            .press(ui.accent.alpha(0.22));
    }
    track.child(line)
}

pub(in crate::ui) fn control_primary_card(ui: &Ui, dragging: bool, child: El) -> El {
    let mut card = col()
        .key("control-primary-card")
        .transition(Transition::none())
        .min_w(0.)
        .grow(1.)
        .h_full()
        .min_h(0.)
        .radius(CARD_RADIUS)
        .clip_rounded(CARD_RADIUS)
        .fill(ui.panel_bg)
        .border(1., card_border_color(ui))
        .child(child);
    if dragging {
        card = card.motion(Spring::NONE);
    }
    card
}

pub(in crate::ui) fn control_stage(ui: &Ui, stage_row: El) -> El {
    col()
        .key("control-stage")
        .transition(Transition::none())
        .w_full()
        .min_h(0.)
        .grow(1.)
        .fill(ui.bg)
        .px(CARD_PAD_X)
        .pt(CARD_PAD_TOP)
        .pb(CARD_PAD_BOTTOM)
        .child(stage_row.transition(Transition::none()))
}

#[cfg(unix)]
fn inbox_view(ui: &Ui, state: &AppState, header: El, overlays: &mut Vec<El>) -> El {
    let compact_rail = ui.panel.width < 680.;
    let sidebar_w = if compact_rail { 50. } else { 196. };
    let mut content_ui = ui.clone();
    content_ui.panel.width = (ui.panel.width - CARD_PAD_X * 2. - DOCK_GAP - sidebar_w).max(1.);
    let inbox_card = control_primary_card(
        ui,
        false,
        tab_content_transition(
            ui,
            state.control_tab_dir,
            col()
                .key("control-body-inbox")
                .w_full()
                .h_full()
                .min_h(0.)
                .grow(1.)
                .child(super::inbox::body(&content_ui, state, overlays)),
        ),
    );
    let stage_row = row()
        .key("control-stage-row")
        .w_full()
        .min_h(0.)
        .grow(1.)
        .child(super::inbox::sidebar(ui, state, compact_rail, sidebar_w))
        .child(
            el().key("inbox-rail-gap")
                .w(DOCK_GAP)
                .h_full()
                .shrink_by(0.)
                .transition(Transition::none()),
        )
        .child(inbox_card);
    let body = col()
        .key("quick-switcher")
        .label(tr!(ui, "inbox.title"))
        .w_full()
        .h_full()
        .fill(ui.bg)
        .focusable(true)
        .on_key(|s: &mut AppState, e: &KeyEvent, _: &mut Tx| {
            if e.key == Key::Escape {
                s.back();
                return true;
            }
            false
        })
        .child(header)
        .child(control_stage(ui, stage_row));
    full_overlay(ui, body)
}

fn overview_view(
    ui: &Ui,
    state: &AppState,
    tab: OverviewTab,
    selected: Option<usize>,
    last_child: &HashMap<usize, usize>,
    inspector: Option<&OverviewInspector>,
    overlays: &mut Vec<El>,
) -> El {
    let active_control_tab = match tab {
        OverviewTab::Graph => ControlTab::Graph,
        #[cfg(unix)]
        OverviewTab::Inbox => ControlTab::Inbox,
    };

    let header = control_header(ui, state, active_control_tab);

    #[cfg(not(unix))]
    let _ = overlays;

    #[cfg(unix)]
    if tab == OverviewTab::Inbox {
        return inbox_view(ui, state, header, overlays);
    }

    // Graph view (default Control Mode landing surface)
    let model = tree::build(ui, state);
    let count = model.nav.len();
    let hint_idx = state
        .overview_select_hint
        .as_ref()
        .and_then(|hint| model.find_hint(hint));
    let active = hint_idx
        .or(selected)
        .unwrap_or(model.default_selected)
        .min(count.saturating_sub(1));
    let choice = model.nav.get(active).map(|n| n.target.clone());
    let choice_page_session = match &choice {
        Some(OverviewTarget::Page(page_id)) => model.preferred_session_for_page(page_id),
        _ => None,
    };
    let moves: Vec<tree::NavMoves> = model.nav.iter().map(tree::NavNode::moves).collect();
    let parents: Vec<Option<usize>> = model.nav.iter().map(|n| n.parent).collect();
    let mut attention_nodes = Vec::new();
    let mut working_nodes = Vec::new();
    let mut all_terminal_nodes = Vec::new();
    for (i, status) in model.states() {
        all_terminal_nodes.push(i);
        if status.needs_attention() {
            attention_nodes.push(i);
        } else if status.is_working() {
            working_nodes.push(i);
        }
    }
    let remembered = last_child.clone();

    let offline: Vec<&crate::config::Machine> = state
        .config
        .machines
        .iter()
        .filter(|m| !m.is_local() && !tree::machine_shown_on_graph(ui, state, m))
        .collect();

    let active_inspector = inspector.filter(|insp| match insp {
        OverviewInspector::Machine { id, .. } => state.config.machine(id).is_some(),
        OverviewInspector::Page(form) => state.config.page(&form.page_id).is_some(),
    });
    let split_w = (ui.panel.width - CARD_PAD_X * 2.).max(1.);
    let split_h = (ui.panel.height - TITLEBAR_HEIGHT - CARD_PAD_TOP - CARD_PAD_BOTTOM).max(1.);
    let blackboard = is_blackboard_inspector(state, active_inspector);
    let can_expand = split_w >= 740.;
    let detail_full_width = active_inspector.is_some()
        && (!can_expand || (blackboard && state.board_ui.expanded_panel));
    let (graph_w, detail_w) = if active_inspector.is_some() && !detail_full_width {
        let avail = (split_w - DOCK_GAP).max(1.);
        let ratio = if blackboard {
            state.board_ui.panel_ratio
        } else {
            state.overview_detail_ratio
        };
        let (min_detail, max_detail) = overview_detail_bounds(avail, blackboard);
        let dw = (avail * ratio).clamp(min_detail, max_detail);
        ((avail - dw).max(1.), dw)
    } else {
        (split_w, 0.)
    };
    let narrow = graph_w < tree::LIST_FALLBACK_WIDTH;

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
            if active_inspector.is_some() {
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
                .scroll_edge_fade(20.)
                .scroll_margin(24.)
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
            if active_inspector.is_some() {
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
                .scroll_edge_fade(20.)
                .scroll_margin(24.)
                .child(stage)
        };
        let mut card = control_primary_card(
            ui,
            state.overview_detail_drag.is_some(),
            tab_content_transition(
                ui,
                state.control_tab_dir,
                col()
                    .key("overview-graph-card")
                    .w_full()
                    .h_full()
                    .min_h(0.)
                    .grow(1.)
                    .child(inner),
            ),
        );
        // Overview has no left rail. Reusing a rail page's frame here would
        // carry its 200pt layout offset into the graph and clip the far edge.
        card = card.key("overview-primary-card");
        if state.overview_detail_drag.is_none() && !ui.reduce_motion {
            card = card.hold_landing_width();
        }
        Some(card)
    };

    let stage_row = if detail_full_width {
        row()
            .key("control-stage-row")
            .w_full()
            .min_h(0.)
            .grow(1.)
            .on_layout(|s: &mut AppState, r| {
                s.overview_split_width = r[2];
            })
            .child(tools::inspector_panel(
                ui,
                state,
                active_inspector.unwrap(),
                true,
                can_expand,
                split_w,
            ))
    } else {
        let mut split = row()
            .key("control-stage-row")
            .w_full()
            .min_h(0.)
            .grow(1.)
            .on_layout(|s: &mut AppState, r| {
                s.overview_split_width = r[2];
            })
            .children(graph_card);
        if let Some(insp) = active_inspector {
            split = split
                .child(overview_split_divider(ui, state, blackboard))
                .child(tools::inspector_panel(
                    ui, state, insp, false, can_expand, detail_w,
                ));
        }
        split
    };

    let main_stage = control_stage(ui, stage_row);

    let body = col()
        .key("quick-switcher")
        .label(tr!(ui, "switch.title"))
        .w_full()
        .h_full()
        .focusable(true)
        .on_key(move |s: &mut AppState, e: &KeyEvent, tx: &mut Tx| {
            if s.renaming.is_some() || s.tab_renaming.is_some() || s.net_ui.forward_form_open {
                return false;
            }
            if e.key == Key::Escape {
                s.back();
                return true;
            }
            if crate::shortcuts::matches_action(
                &s.config.shortcuts,
                crate::shortcuts::ShortcutAction::QuickSwitch,
                e,
            ) {
                s.close_control_plane();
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
            if tx.text_focused() {
                return false;
            }
            if e.key == Key::Tab && !e.mods.ctrl && !e.mods.cmd && !e.mods.alt {
                let target_list = if !attention_nodes.is_empty() {
                    &attention_nodes
                } else if !working_nodes.is_empty() {
                    &working_nodes
                } else {
                    &all_terminal_nodes
                };
                if let Some(next) = cycle_in_list(target_list, active, e.mods.shift) {
                    select_overview_node(s, next, tx);
                }
                return true;
            }
            if e.key == Key::Function(2)
                && !e.mods.ctrl
                && !e.mods.cmd
                && !e.mods.alt
                && !e.mods.shift
            {
                match &choice {
                    Some(OverviewTarget::Session { session_id, .. }) => {
                        s.start_terminal_rename(*session_id, tx);
                        return true;
                    }
                    Some(OverviewTarget::Page(page_id)) => {
                        s.inspect_page_in_overview(page_id);
                        return true;
                    }
                    _ => return false,
                }
            }
            if e.key == Key::Enter && !e.mods.ctrl && !e.mods.cmd && !e.mods.alt {
                if let Some(item) = &choice {
                    match item {
                        OverviewTarget::Session { .. } => item.open(s),
                        OverviewTarget::Page(page_id) => {
                            if let Some(sid) = choice_page_session {
                                OverviewTarget::Session {
                                    page_id: page_id.clone(),
                                    session_id: sid,
                                }
                                .open(s);
                            } else {
                                s.inspect_page_in_overview(page_id);
                            }
                        }
                        OverviewTarget::Machine(id) => {
                            if s.inspected_machine() == Some(id.as_str()) {
                                s.clear_inspected_machine();
                            } else {
                                s.inspect_machine_in_overview(id);
                            }
                        }
                    }
                }
                return true;
            }
            if count == 0 || e.mods.ctrl || e.mods.cmd || e.mods.alt {
                return false;
            }
            let m = moves[active];
            let mut record_parent = None;
            let next = match e.key {
                Key::Down if narrow => (active + 1).min(count - 1),
                Key::Up if narrow => active.saturating_sub(1),
                Key::Down => m.next.unwrap_or(active),
                Key::Up => m.prev.unwrap_or(active),
                Key::Home => {
                    if narrow {
                        0
                    } else {
                        m.first_same_level.unwrap_or(active)
                    }
                }
                Key::End => {
                    if narrow {
                        count - 1
                    } else {
                        m.last_same_level.unwrap_or(active)
                    }
                }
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
                        m.preferred_child.or(m.first_child).unwrap_or(active)
                    }
                }
                _ => return false,
            };
            let animate = !s.reduce_motion();
            s.overview_select_hint = None;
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
    full_overlay(ui, body)
}

pub(super) fn view(ui: &Ui, state: &AppState, overlays: &mut Vec<El>) -> El {
    match &state.panel {
        Panel::Overview {
            tab,
            selected,
            last_child,
            inspector,
        } => overview_view(
            ui,
            state,
            *tab,
            *selected,
            last_child,
            inspector.as_ref(),
            overlays,
        ),
        _ => unreachable!(),
    }
}
