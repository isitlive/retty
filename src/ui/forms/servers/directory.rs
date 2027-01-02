//! Server names and the editor scroll independently. Filtering never selects a host.
use super::*;
use crate::core::host_lifecycle::HostPhase;
use crate::manage::{KeyTarget, ServerBrowser};

fn toolbar(ui: &Ui, count: usize, topology: bool) -> El {
    let small = ui.panel.width < 780.;
    let compact = ui.panel.width < 580.;
    let mut bar = row()
        .key("servers-toolbar")
        .w_full()
        .h(38.)
        .center_y()
        .gap(if compact { 6. } else { 10. })
        .child(
            text(tr!(ui, "settings.servers"))
                .font(label_font(if small { 16. } else { 20. }, 650.))
                .color(ui.foreground)
                .min_w(0.)
                .shrink()
                .truncate_fade(),
        )
        .child(
            text(count.to_string())
                .key("server-total")
                .font(label_font(12., 490.).mono())
                .color(ui.muted)
                .px(7.)
                .py(2.)
                .radius(6.)
                .fill(ui.raised),
        );

    // Prominent 2-way segmented view switcher: Server List | Network Topology
    let mut view_seg = row()
        .key("servers-view-switch")
        .role("radiogroup")
        .h(32.)
        .px(2.)
        .gap(2.)
        .center_y()
        .shrink_by(0.)
        .radius(8.)
        .fill(ui.field_bg)
        .border(1., ui.hairline);
    for (key, icon, label, to_topology) in [
        ("back-servers", &SERVER, tr!(ui, "servers.viewList"), false),
        (
            "servers-topology",
            &LINK,
            tr!(ui, "servers.topologyTitle"),
            true,
        ),
    ] {
        let active = topology == to_topology;
        let mut btn = button(ui, row())
            .key(key)
            .role("radio")
            .checked(active)
            .label(label)
            .h(26.)
            .px(if compact { 8. } else { 10. })
            .gap(5.)
            .center_y()
            .radius(6.)
            .fill(if active {
                ui.raised
            } else {
                rune::Color::TRANSPARENT
            })
            .on_press(move |s: &mut AppState| {
                if let Panel::Settings(f) = &mut s.panel {
                    f.servers.topology = to_topology;
                    if !to_topology {
                        f.servers.reveal = f.servers.selected().map(str::to_string);
                    }
                }
            })
            .child(symbol(
                icon,
                13.5,
                if active { ui.accent } else { ui.muted },
            ));
        if !compact {
            btn = btn.child(
                text(label)
                    .font(label_font(12., if active { 620. } else { 520. }))
                    .color(if active { ui.foreground } else { ui.muted })
                    .nowrap(),
            );
        }
        view_seg = view_seg.child(tooltip::attach_when(btn, compact, label));
    }

    bar = bar.child(view_seg).child(el().grow(1.));
    if topology {
        return bar;
    }
    for (key, image, label, import) in [
        (
            "import-machines",
            &IMPORT,
            tr!(ui, "switch.sshImport"),
            true,
        ),
        ("add-machine", &PLUS, tr!(ui, "machine.add"), false),
    ] {
        let icon_only = compact || (small && import);
        let control = tooltip::attach_when(
            button(ui, row())
                .role("button")
                .key(key)
                .label(label)
                .focusable(true)
                .gap(7.)
                .px(if compact { 9. } else { 11. })
                .h(34.)
                .center_y()
                .radius(8.)
                .fill(ui.raised)
                .on_press(move |s: &mut AppState| {
                    if import {
                        s.open_import()
                    } else {
                        s.open_machine_form(None)
                    }
                })
                .child(symbol(image, 15., ui.body)),
            icon_only,
            label,
        );
        bar = bar.child(if icon_only {
            control
        } else {
            control.child(text(label).font(label_font(12., 590.)).color(ui.foreground))
        });
    }
    bar
}

fn default_key(ui: &Ui, state: &AppState, servers: &ServerBrowser) -> El {
    let key = &servers.default_key;
    let changed = servers.pending_default_key(&state.config);
    let mut input = row()
        .w_full()
        .center_y()
        .h(37.)
        .pr(4.)
        .radius(7.)
        .fill(ui.field_bg)
        .border(1., ui.border)
        .child(
            text_input(key, field_font().mono())
                .key("default-key-path")
                .label(tr!(ui, "servers.defaultKey"))
                .placeholder(tr!(ui, "servers.auto"), ui.faint)
                .single_line()
                .min_w(0.)
                .grow(1.)
                .h(33.)
                .px(9.)
                .py(6.)
                .color(ui.body)
                .on_edit(|s: &mut AppState| match &mut s.panel {
                    Panel::Settings(form) => &mut form.servers.default_key,
                    _ => &mut s.scratch,
                })
                .on_submit(|s: &mut AppState, _: &mut Tx| {
                    s.apply_default_key();
                }),
        );
    if changed {
        input = input.child(
            glyph_button(
                ui,
                "apply-default-key",
                tr!(ui, "form.save"),
                &CHECK,
                |s, _| {
                    s.apply_default_key();
                },
            )
            .size(26., 26.),
        );
    } else if !key.text.is_empty() {
        input = input.child(
            glyph_button(
                ui,
                "clear-default-key",
                tr!(ui, "servers.keyClear"),
                &CLOSE,
                |s, _| {
                    if let Panel::Settings(f) = &mut s.panel {
                        f.servers.default_key = Default::default();
                        s.apply_default_key();
                    }
                },
            )
            .size(26., 26.),
        );
    }
    input = input.child(
        glyph_button(
            ui,
            "choose-default-key",
            tr!(ui, "servers.keyPick"),
            &FOLDER_OPEN,
            |s, tx| s.pick_key(KeyTarget::Default, tx),
        )
        .size(26., 26.),
    );
    col()
        .w_full()
        .gap(9.)
        .pt(11.)
        .border_sides([1., 0., 0., 0.], ui.border)
        .shrink_by(0.)
        .child(
            row()
                .w_full()
                .center_y()
                .gap(7.)
                .child(symbol(&KEY, 15., ui.muted))
                .child(
                    text(tr!(ui, "servers.defaultKey"))
                        .font(label_font(12.5, 620.))
                        .color(ui.foreground),
                ),
        )
        .child(input)
        .children(
            (ui.panel.height > 590.)
                .then(|| hint(ui, tr!(ui, "servers.defaultHint")).font(label_font(12., 450.))),
        )
}

fn search(ui: &Ui, browser: &ServerBrowser, shown: usize, count: usize) -> El {
    let mut line = row()
        .w_full()
        .h(37.)
        .shrink_by(0.)
        .center_y()
        .gap(9.)
        .px(10.)
        .radius(7.)
        .fill(ui.field_bg)
        .border(1., ui.border)
        .child(symbol(&FIND, 15., ui.muted))
        .child(
            text_input(&browser.query, field_font())
                .key("server-search")
                .label(tr!(ui, "servers.search"))
                .placeholder(tr!(ui, "servers.search"), ui.faint)
                .min_w(0.)
                .grow(1.)
                .single_line()
                .color(ui.foreground)
                .h(32.)
                .py(6.)
                .on_edit(AppState::server_query)
                .on_input_key(|s: &mut AppState, event, tx| s.server_shortcut(event, tx)),
        );
    if browser.query.text.is_empty() {
        line = line.child(
            text("/")
                .font(label_font(12., 500.).mono())
                .color(ui.muted)
                .px(5.)
                .radius(4.)
                .border(1., ui.border),
        );
    } else {
        line = line
            .child(
                text(tr!(ui, "servers.searchCount", shown = shown, count = count))
                    .color(ui.muted)
                    .font(label_font(12., 470.).mono()),
            )
            .child(
                glyph_button(
                    ui,
                    "server-clear-filter",
                    tr!(ui, "import.clear"),
                    &CLOSE,
                    |s, tx| {
                        s.clear_server_query();
                        tx.focus("server-search", false);
                    },
                )
                .size(24., 24.),
            );
    }
    line
}

fn machine_row(
    ui: &Ui,
    state: &AppState,
    servers: &ServerBrowser,
    machine: &Machine,
    cursor: bool,
) -> El {
    let id = machine.id.clone();
    let current = servers.selected() == Some(&id);
    let name = machine.display_name(ui.messages).to_owned();
    let subtitle = servers.result_address(machine);
    let (phase, tint, test_error): (String, rune::Color, Option<&str>) =
        match servers.active_test_state(&state.config, &id) {
            Some(crate::ssh_config::ConnectionTestState::Testing { .. }) => {
                (tr!(ui, "servers.testing").to_owned(), ui.warning, None)
            }
            Some(crate::ssh_config::ConnectionTestState::Passed { elapsed_ms, .. }) => (
                tr!(ui, "servers.testPassed", ms = *elapsed_ms),
                ui.online,
                None,
            ),
            Some(crate::ssh_config::ConnectionTestState::Failed { error, .. }) => (
                tr!(ui, "servers.testFailed").to_owned(),
                ui.danger,
                Some(error.as_str()),
            ),
            None => match state.host_phase(&id) {
                HostPhase::Idle => (tr!(ui, "host.phaseIdle").to_owned(), ui.faint, None),
                HostPhase::Attached if state.machine_presence(&id).connecting => {
                    (tr!(ui, "session.connecting").to_owned(), ui.warning, None)
                }
                HostPhase::Attached => (tr!(ui, "host.phaseAttached").to_owned(), ui.online, None),
                HostPhase::Detached => (tr!(ui, "host.phaseDetached").to_owned(), ui.accent, None),
            },
        };
    let dirty = if current {
        state.active_server_changed()
    } else {
        servers.drafts.contains_key(&id)
    };
    let help = match test_error {
        Some(err) => tooltip::status(&name, Some(phase.as_str()), [subtitle.as_str(), err]),
        None => tooltip::status(&name, Some(phase.as_str()), [subtitle.as_str()]),
    };
    let mut item = button(ui, row())
        .key(format!("server-settings-{id}"))
        .role("button")
        .checked(current)
        .label(format!("{name} · {subtitle} · {phase}"))
        .help(help)
        .h(52.)
        .w_full()
        .center_y()
        .gap(10.)
        .px(11.)
        .radius(7.)
        .shrink_by(0.)
        .fill(if current {
            ui.accent.alpha(0.13)
        } else {
            rune::Color::TRANSPARENT
        })
        .on_press(move |s: &mut AppState| s.select_server(&id))
        .child(
            dot(tint)
                .key(format!("server-phase-{}", machine.id))
                .label(phase)
                .size(6., 6.)
                .shrink_by(0.),
        )
        .child(
            col()
                .grow(1.)
                .min_w(0.)
                .gap(2.)
                .child(
                    text(name)
                        .font(label_font(13., 570.))
                        .color(if current { ui.accent } else { ui.foreground })
                        .w_full()
                        .truncate_fade(),
                )
                .child(
                    text(subtitle)
                        .font(label_font(12., 450.).mono())
                        .color(if current { ui.body } else { ui.muted })
                        .w_full()
                        .truncate_fade(),
                ),
        );
    if cursor {
        item = item.border(1., ui.accent.alpha(0.68));
    }
    if dirty {
        item = item.child(dot(ui.warning).help(tr!(ui, "servers.changed")));
    }
    if current {
        item = item.child(symbol(&RIGHT, 14., ui.accent));
    }
    item
}

fn directory(ui: &Ui, state: &AppState, browser: &ServerBrowser, count: usize) -> El {
    let rows = browser.matches(&state.config);
    let filtered = !browser.query.text.trim().is_empty();
    let mut panel = col()
        .key("server-browser")
        .h_full()
        .min_h(0.)
        .gap(if ui.panel.short { 6. } else { 11. });
    if browser.searchable(&state.config) {
        panel = panel.child(search(ui, browser, rows.len(), count));
    }
    if filtered
        && browser
            .selected()
            .is_some_and(|id| !rows.iter().any(|m| m.id == id))
    {
        panel = panel.child(
            button(ui, row())
                .key("reveal-server")
                .role("button")
                .label(tr!(ui, "servers.reveal"))
                .help(tr!(ui, "servers.selectedHidden"))
                .w_full()
                .center_y()
                .h(26.)
                .px(7.)
                .gap(7.)
                .radius(5.)
                .on_press(|s: &mut AppState| s.clear_server_query())
                .child(symbol(&BACK, 13., ui.accent))
                .child(
                    text(tr!(ui, "servers.reveal"))
                        .font(label_font(12., 550.))
                        .color(ui.accent),
                ),
        );
    }
    let mut list = col()
        .key("server-directory")
        .scroll(rune::ScrollSpec::default())
        .min_h(0.)
        .grow(1.)
        .w_full()
        .gap(2.);
    if rows.is_empty() {
        list = list.child(hint(ui, tr!(ui, "servers.noMatch")).pt(15.).px(10.));
    }
    if !rows.is_empty() {
        // Keep only stable IDs in the lazy source. A search or reorder between
        // layout and a pointer release must never retarget a machine action.
        let ids: std::rc::Rc<[String]> = rows.into_iter().map(|m| m.id.clone()).collect();
        let keys = ids.clone();
        let ui = ui.clone();
        list = list.child(col().key("server-rows").w_full().gap(2.).virtual_rows(
            ids.len(),
            52.,
            move |_: &AppState, i| format!("server-settings-{}", keys[i]).into(),
            move |s: &AppState, i| {
                let Panel::Settings(f) = &s.panel else {
                    return el();
                };
                let Some(m) = s.config.machine(&ids[i]) else {
                    return el();
                };
                machine_row(
                    &ui,
                    s,
                    &f.servers,
                    m,
                    filtered && i == f.servers.navigation_index(),
                )
            },
        ));
    }
    panel.child(list).child(default_key(ui, state, browser))
}

pub(in crate::ui::forms) fn view(ui: &Ui, state: &AppState, form: &SettingsForm) -> El {
    let servers = &form.servers;
    let count = state
        .config
        .machines
        .iter()
        .filter(|m| !m.is_local())
        .count();
    let narrow = ui.panel.width < 780.;
    let margin = ((ui.panel.width - 1080.) * 0.5).max(if narrow { 20. } else { 32. });
    let root = col()
        .key("settings-scroll-Servers")
        .w_full()
        .grow(1.)
        .min_h(0.)
        .px(margin)
        .pt(if ui.panel.short { 8. } else { 36. })
        .pb(if ui.panel.short { 10. } else { 26. })
        .gap(if ui.panel.short { 10. } else { 24. })
        .child(toolbar(ui, count, servers.topology));
    if servers.topology {
        return root.child(
            col()
                .key("topology-scroll")
                .w_full()
                .min_h(0.)
                .grow(1.)
                .child(topology(ui, state)),
        );
    }
    if count == 0 {
        return root.child(
            col()
                .min_h(0.)
                .grow(1.)
                .w_full()
                .scroll(rune::ScrollSpec::default())
                .child(
                    col()
                        .gap(15.)
                        .w_full()
                        .center()
                        .py(28.)
                        .child(symbol(&SERVER, 32., ui.faint))
                        .child(
                            text(tr!(ui, "servers.noServer"))
                                .font(label_font(16., 620.))
                                .color(ui.foreground),
                        )
                        .child(hint(ui, tr!(ui, "switch.firstServer"))),
                )
                .child(default_key(ui, state, servers).max_w(384.)),
        );
    }
    let editor = || editor::view(ui, state, servers);
    if narrow {
        if servers.choosing || servers.editor.is_none() {
            root.child(directory(ui, state, servers, count).w_full().grow(1.).h(0.))
        } else {
            let title = servers
                .selected()
                .and_then(|id| state.config.machine(id))
                .map_or(tr!(ui, "servers.pick"), |m| m.display_name(ui.messages))
                .to_owned();
            root.child(
                button(ui, row())
                    .key("pick-server")
                    .role("button")
                    .label(tr!(ui, "servers.pick"))
                    .w_full()
                    .px(12.)
                    .h(34.)
                    .center_y()
                    .gap(8.)
                    .radius(6.)
                    .fill(ui.field_bg)
                    .border(1., ui.border)
                    .on_press(|s: &mut AppState| {
                        if let Panel::Settings(f) = &mut s.panel {
                            f.servers.choosing = true;
                            f.servers.reveal = f.servers.selected().map(str::to_owned);
                        }
                    })
                    .child(symbol(&SERVER, 14., ui.muted))
                    .child(
                        text(title)
                            .font(field_font())
                            .color(ui.foreground)
                            .grow(1.)
                            .min_w(0.)
                            .truncate_fade(),
                    )
                    .child(symbol(&DOWN, 14., ui.muted)),
            )
            .child(editor())
        }
    } else {
        let gap = if ui.panel.width > 1080. { 45. } else { 22. };
        root.child(
            row()
                .w_full()
                .gap(gap)
                .min_h(0.)
                .grow(1.)
                .child(
                    directory(ui, state, servers, count)
                        .w((ui.panel.width * 0.25).clamp(202., 302.))
                        .shrink_by(0.),
                )
                .child(el().w(1.).h_full().fill(ui.border))
                .child(editor()),
        )
    }
}
