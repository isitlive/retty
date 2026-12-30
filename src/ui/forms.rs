mod import;
mod notify_push;
mod permissions;
mod servers;
mod settings;

use super::*;
use crate::manage::{MachineForm, PageForm, SettingsForm};

fn hint(ui: &Ui, value: impl Into<String>) -> El {
    text(value.into())
        .font(field_font())
        .color(ui.muted)
        .w_full()
        .wrap_anywhere()
}

fn field(
    ui: &Ui,
    label: &str,
    index: usize,
    edit: &TextEdit,
    multiline: bool,
    placeholder: &str,
) -> El {
    let input = field_input(ui, label, index, edit, multiline, placeholder);
    labeled_field(ui, label, input)
}

fn field_input(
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
        .px(11.0)
        .py(8.0)
        .radius(7.0)
        .fill(ui.field_bg)
        .border(1.0, ui.border)
        .hover_border(ui.faint)
        .color(ui.foreground)
        .placeholder(placeholder.to_owned(), ui.muted)
        .on_edit(move |s: &mut AppState| s.form_field(index))
        .on_escape(|s: &mut AppState, _: &mut Tx| s.dismiss_panel());
    if multiline {
        input.h(88.0).return_inserts_newline(true)
    } else {
        input.single_line().h(36.0)
    }
}

fn labeled_field(ui: &Ui, label: &str, input: El) -> El {
    col()
        .gap(7.0)
        .grow(1.0)
        .min_w(0.0)
        .child(
            text(label.to_owned())
                .font(field_font())
                .color(ui.foreground),
        )
        .child(input)
}

pub(super) fn switch(
    ui: &Ui,
    key: &'static str,
    label: &'static str,
    description: &str,
    on: bool,
    action: impl Fn(&mut AppState, &mut Tx) + 'static,
) -> El {
    row()
        .key(key)
        .checked(on)
        .focusable(true)
        .focus_ring(1., 2., ui.accent)
        .role("switch")
        .label(format!(
            "{label} · {}",
            if on {
                tr!(ui, "switch.on")
            } else {
                tr!(ui, "switch.off")
            }
        ))
        .center_y()
        .w_full()
        .gap(20.0)
        .py(4.0)
        .cursor(rune::Cursor::Pointer)
        .on_press(action)
        .child(
            col()
                .grow(1.0)
                .min_w(0.0)
                .gap(3.0)
                .child(text(label).font(label_font(13., 600.)).color(ui.foreground))
                .children(
                    (!description.is_empty())
                        .then(|| hint(ui, description).font(label_font(12., 500.))),
                ),
        )
        .child(
            el().size(36.0, 21.0)
                .radius(11.0)
                .fill(if on { ui.accent } else { ui.track })
                .child(
                    el().key(format!("{key}-knob"))
                        .size(15.0, 15.0)
                        .radius(8.0)
                        .mt(3.0)
                        .ml(if on { 18.0 } else { 3.0 })
                        .fill(if on { ui.bg } else { ui.foreground }),
                ),
        )
}

fn divider(ui: &Ui) -> El {
    el().w_full().h(1.0).fill(ui.border)
}

fn machine(ui: &Ui, state: &AppState, form: &MachineForm, local: bool) -> El {
    let labels = [
        tr!(ui, "form.name"),
        tr!(ui, "machine.address"),
        tr!(ui, "machine.user"),
        tr!(ui, "machine.port"),
        tr!(ui, "machine.identity"),
        tr!(ui, "machine.cwd"),
        tr!(ui, "machine.shell"),
    ];
    let f =
        |i: usize, placeholder: &str| field(ui, labels[i], i, &form.fields[i], false, placeholder);
    let mut body = col().w_full().gap(15.0);
    if local {
        body = body
            .child(f(0, tr!(ui, "machine.local")))
            .child(f(6, tr!(ui, "machine.shellDefault")))
            .child(f(5, "~"))
            .child(hint(ui, tr!(ui, "machine.localHint")));
    } else {
        let timing = latency(
            ui,
            state,
            crate::latency::Endpoint::draft(form),
            "machine-latency",
        );
        let daemon = switch(
            ui,
            "form-daemon",
            tr!(ui, "machine.hosted"),
            tr!(ui, "machine.hostedHelp"),
            form.remote_daemon,
            |s, _| {
                if let Some(f) = s.active_machine_form_mut() {
                    f.remote_daemon = !f.remote_daemon;
                }
            },
        );
        let share = switch(
            ui,
            "form-share",
            tr!(ui, "machine.share"),
            tr!(ui, "machine.shareHelp"),
            form.share_network,
            |s, _| s.toggle_form_share(),
        );
        if form.id.is_none() {
            let label = tr!(ui, "machine.command");
            let input = text_input(&form.fields[1], field_font().mono())
                .key("form-field-1")
                .label(label)
                .single_line()
                .min_w(0.)
                .grow(1.)
                .h(36.)
                .py(8.)
                .color(ui.foreground)
                .placeholder("ssh dev@host.example", ui.muted)
                .on_edit(|s: &mut AppState| s.form_field(1))
                .on_escape(|s: &mut AppState, _: &mut Tx| s.dismiss_panel())
                .on_submit(|s: &mut AppState, _: &mut Tx| {
                    s.save_and_connect_machine_form();
                });
            body = body
                .gap(10.)
                .children(
                    (!matches!(state.panel, Panel::Settings(_))).then(|| server_tabs(ui, false)),
                )
                .child(
                    col()
                        .mt(4.)
                        .w_full()
                        .gap(7.)
                        .child(text(label).font(label_font(13., 600.)).color(ui.foreground))
                        .child(
                            row()
                                .h(42.)
                                .w_full()
                                .px(12.)
                                .gap(10.)
                                .center_y()
                                .fill(ui.field_bg)
                                .border(1., ui.border)
                                .radius(8.)
                                .child(symbol(&PROMPT, 15., ui.muted))
                                .child(input)
                                .children(timing),
                        )
                        .child(hint(ui, tr!(ui, "machine.quickHint")).font(label_font(12., 500.))),
                )
                .child(
                    button(ui, row())
                        .key("advanced-machine")
                        .role("button")
                        .label(tr!(ui, "machine.advanced"))
                        .h(24.)
                        .center_y()
                        .gap(5.)
                        .px(4.)
                        .radius(5.)
                        .on_press(|s: &mut AppState| {
                            if let Some(f) = s.active_machine_form_mut() {
                                f.advanced = !f.advanced
                            }
                        })
                        .child(symbol(
                            if form.advanced { &DOWN } else { &RIGHT },
                            13.,
                            ui.muted,
                        ))
                        .child(
                            text(tr!(ui, "machine.advanced"))
                                .font(label_font(12., 600.))
                                .color(ui.body),
                        ),
                );
            if form.advanced {
                body = body.child(f(0, tr!(ui, "machine.nameHint")))
            }
        } else {
            body = body
                .child(
                    row()
                        .w_full()
                        .gap(12.)
                        .center_y()
                        .child(f(0, tr!(ui, "machine.nameHint")))
                        .children(timing),
                )
                .child(route_section(ui, state, form));
        }
        if form.advanced {
            if form.id.is_none() {
                body = body
                    .child(divider(ui))
                    .child(route_section(ui, state, form))
                    .child(divider(ui))
                    .child(
                        row()
                            .w_full()
                            .gap(14.)
                            .child(f(2, tr!(ui, "machine.sshHint")))
                            .child(f(3, tr!(ui, "machine.sshHint"))),
                    );
            }
            body = body
                .child(f(4, tr!(ui, "machine.keyHint")))
                .child(f(5, "~"));
        }
        if cfg!(unix) {
            body = body.child(divider(ui)).child(daemon).child(share);
        }
    }
    body
}

fn route_input(
    ui: &Ui,
    row: usize,
    field: crate::manage::RouteField,
    edit: &TextEdit,
    placeholder: &str,
    mono: bool,
) -> El {
    let font = if mono {
        field_font().mono()
    } else {
        field_font()
    };
    text_input(edit, font)
        .key(format!("route-field-{row}-{field:?}"))
        .label(placeholder.to_owned())
        .single_line()
        .h(34.)
        .px(9.)
        .py(6.)
        .w_full()
        .min_w(0.)
        .radius(7.)
        .fill(ui.raised)
        .border(1., ui.border)
        .color(ui.foreground)
        .placeholder(placeholder, ui.muted)
        .on_edit(move |s: &mut AppState| s.route_field(row, field))
        .on_escape(|s: &mut AppState, _: &mut Tx| s.back())
        .on_submit(|s: &mut AppState, _: &mut Tx| {
            s.save_machine_form();
        })
}

fn route_section(ui: &Ui, state: &AppState, form: &MachineForm) -> El {
    use crate::config::RoutePolicy;
    use crate::manage::RouteField;

    let jump_candidates = state.jump_candidates(form.id.as_deref());
    let mut section = col().key("machine-routes").w_full().gap(10.);
    let header = row()
        .w_full()
        .center_y()
        .gap(6.)
        .child(
            text(tr!(ui, "machine.routes"))
                .font(label_font(13., 600.))
                .color(ui.foreground)
                .grow(1.),
        )
        .child(
            button(ui, row())
                .key("add-route")
                .role("button")
                .label(tr!(ui, "machine.addRoute"))
                .h(26.)
                .px(8.)
                .gap(5.)
                .center_y()
                .radius(6.)
                .fill(ui.field_bg)
                .border(1., ui.border)
                .on_press(|s: &mut AppState| s.add_machine_route())
                .child(symbol(&PLUS, 13., ui.body))
                .child(
                    text(tr!(ui, "machine.addRoute"))
                        .font(label_font(12., 550.))
                        .color(ui.body),
                ),
        )
        .child(
            button(ui, row())
                .key("add-relay-route")
                .role("button")
                .label(tr!(ui, "machine.addRelayRoute"))
                .h(26.)
                .px(8.)
                .gap(5.)
                .center_y()
                .radius(6.)
                .fill(ui.accent.alpha(0.12))
                .border(1., ui.accent.alpha(0.28))
                .on_press(|s: &mut AppState| s.add_machine_relay_route())
                .child(symbol(&GLOBE, 13., ui.accent))
                .child(
                    text(tr!(ui, "machine.addRelayRoute"))
                        .font(label_font(12., 550.))
                        .color(ui.accent),
                ),
        );
    section = section
        .child(header)
        .child(hint(ui, tr!(ui, "machine.routesHelp")));
    let show_policy = form.routes.len() > 1
        || (form.id.is_none() && !form.routes.is_empty() && !form.fields[1].text.trim().is_empty());
    if !form.routes.is_empty() {
        if show_policy {
            let mut policy_bar = row()
                .key("route-policy-bar")
                .w_full()
                .h(32.)
                .px(3.)
                .gap(2.)
                .center_y()
                .radius(8.)
                .fill(ui.field_bg);
            for (key, policy, label) in [
                (
                    "route-policy-priority",
                    RoutePolicy::Priority,
                    tr!(ui, "route.policyPriority"),
                ),
                (
                    "route-policy-fastest",
                    RoutePolicy::Fastest,
                    tr!(ui, "route.policyFastest"),
                ),
            ] {
                let selected = form.route_policy == policy;
                policy_bar = policy_bar.child(
                    button(ui, row())
                        .key(key)
                        .role("button")
                        .label(label)
                        .checked(selected)
                        .h(26.)
                        .grow(1.)
                        .flex_basis(0.)
                        .center()
                        .radius(6.)
                        .fill(if selected { ui.raised } else { ui.field_bg })
                        .on_press(move |s: &mut AppState| s.set_machine_route_policy(policy))
                        .child(
                            text(label)
                                .font(label_font(12., if selected { 600. } else { 500. }))
                                .color(if selected { ui.foreground } else { ui.muted }),
                        ),
                );
            }
            section = section.child(policy_bar);
        }
        let count = form.routes.len();
        let can_remove = form.id.is_none() || count > 1;
        for (i, draft) in form.routes.iter().enumerate() {
            let mut controls = row().center_y().gap(3.);
            if draft.is_relay {
                controls = controls.child(
                    glyph_button(
                        ui,
                        format!("copy-relay-cmd-{i}"),
                        tr!(ui, "machine.relayCopy"),
                        &COPY,
                        move |s, tx| s.copy_relay_command(i, tx),
                    )
                    .size(24., 24.),
                );
            }
            if i > 0 {
                controls = controls.child(
                    glyph_button(
                        ui,
                        format!("route-up-{i}"),
                        tr!(ui, "machine.routeUp"),
                        &UP,
                        move |s, _| s.move_machine_route(i, -1),
                    )
                    .size(24., 24.),
                );
            }
            if i + 1 < count {
                controls = controls.child(
                    glyph_button(
                        ui,
                        format!("route-down-{i}"),
                        tr!(ui, "machine.routeDown"),
                        &DOWN,
                        move |s, _| s.move_machine_route(i, 1),
                    )
                    .size(24., 24.),
                );
            }
            if can_remove {
                controls = controls.child(
                    glyph_button(
                        ui,
                        format!("route-remove-{i}"),
                        tr!(ui, "machine.routeRemove"),
                        &CLOSE,
                        move |s, _| s.remove_machine_route(i),
                    )
                    .size(24., 24.),
                );
            }
            let mut card = col()
                .key(format!("route-row-{i}"))
                .w_full()
                .px(10.)
                .py(9.)
                .gap(7.)
                .radius(8.)
                .fill(ui.field_bg);
            if draft.is_relay {
                let jump_name = draft
                    .jump_machine_id
                    .as_deref()
                    .and_then(|jid| state.config.machine(jid))
                    .map(|m| m.name.clone());
                let selector_label = match &jump_name {
                    Some(name) => format!("{}: {name}", tr!(ui, "machine.relayJumpLabel")),
                    None => tr!(ui, "machine.relayCustom").to_owned(),
                };
                if jump_name.is_some() {
                    let summary = format!(
                        "{} · {}",
                        draft.relay_server.text.trim(),
                        draft.relay_node.text.trim()
                    );
                    card = card
                        .child(
                            row()
                                .w_full()
                                .gap(8.)
                                .center_y()
                                .child(el().grow(1.).min_w(0.).child(route_input(
                                    ui,
                                    i,
                                    RouteField::Label,
                                    &draft.label,
                                    tr!(ui, "machine.routeLabelHint"),
                                    false,
                                )))
                                .child(controls),
                        )
                        .child(
                            button(ui, row())
                                .key(format!("route-jump-{i}"))
                                .role("button")
                                .label(selector_label.clone())
                                .help(tr!(ui, "machine.relayJumpCycle"))
                                .w_full()
                                .h(30.)
                                .px(9.)
                                .gap(6.)
                                .center_y()
                                .radius(7.)
                                .fill(ui.raised)
                                .border(1., ui.border)
                                .on_press(move |s: &mut AppState| s.cycle_relay_jump_machine(i))
                                .child(symbol(&GLOBE, 14., ui.accent))
                                .child(
                                    text(selector_label)
                                        .font(label_font(12., 600.))
                                        .color(ui.foreground)
                                        .grow(1.)
                                        .min_w(0.)
                                        .truncate_fade(),
                                )
                                .child(symbol(&DOWN, 12., ui.muted)),
                        )
                        .child(
                            text(summary)
                                .font(label_font(12., 500.).mono())
                                .color(ui.muted)
                                .w_full()
                                .truncate_fade(),
                        )
                        .child(
                            hint(ui, tr!(ui, "machine.relayAutoNote")).font(label_font(12., 500.)),
                        );
                } else {
                    // Standalone / custom relay mode (advanced fallback).
                    let mut top = row().w_full().gap(8.).center_y();
                    if !jump_candidates.is_empty() {
                        top = top.child(
                            button(ui, row())
                                .key(format!("route-jump-{i}"))
                                .role("button")
                                .label(selector_label.clone())
                                .help(tr!(ui, "machine.relayJumpCycle"))
                                .h(34.)
                                .px(8.)
                                .gap(4.)
                                .center_y()
                                .radius(7.)
                                .fill(ui.raised)
                                .border(1., ui.border)
                                .on_press(move |s: &mut AppState| s.cycle_relay_jump_machine(i))
                                .child(
                                    text(selector_label)
                                        .font(label_font(12., 550.))
                                        .color(ui.body),
                                )
                                .child(symbol(&DOWN, 11., ui.muted)),
                        );
                    }
                    top = top
                        .child(el().grow(1.).min_w(0.).child(route_input(
                            ui,
                            i,
                            RouteField::Label,
                            &draft.label,
                            tr!(ui, "machine.routeLabelHint"),
                            false,
                        )))
                        .child(controls);
                    card = card
                        .child(top)
                        .child(
                            row()
                                .w_full()
                                .gap(8.)
                                .center_y()
                                .child(el().grow(1.).min_w(0.).child(route_input(
                                    ui,
                                    i,
                                    RouteField::HostOrServer,
                                    &draft.relay_server,
                                    tr!(ui, "machine.relayServerHint"),
                                    true,
                                )))
                                .child(el().w(136.).child(route_input(
                                    ui,
                                    i,
                                    RouteField::PortOrNode,
                                    &draft.relay_node,
                                    tr!(ui, "machine.relayNodeHint"),
                                    true,
                                ))),
                        )
                        .child(
                            row()
                                .w_full()
                                .gap(6.)
                                .center_y()
                                .child(el().grow(1.).min_w(0.).child(route_input(
                                    ui,
                                    i,
                                    RouteField::JumpOrToken,
                                    &draft.relay_token,
                                    tr!(ui, "machine.relayTokenHint"),
                                    true,
                                )))
                                .child(
                                    glyph_button(
                                        ui,
                                        format!("gen-relay-token-{i}"),
                                        tr!(ui, "machine.relayGenToken"),
                                        &RESTORE_TAB,
                                        move |s, _| s.regenerate_relay_token(i),
                                    )
                                    .size(28., 28.),
                                ),
                        );
                }
            } else {
                card = card
                    .child(
                        row()
                            .w_full()
                            .gap(8.)
                            .center_y()
                            .child(el().grow(1.).min_w(0.).child(route_input(
                                ui,
                                i,
                                RouteField::Label,
                                &draft.label,
                                tr!(ui, "machine.routeLabelHint"),
                                false,
                            )))
                            .child(controls),
                    )
                    .child(
                        row()
                            .w_full()
                            .gap(8.)
                            .center_y()
                            .child(el().grow(1.).min_w(0.).child(route_input(
                                ui,
                                i,
                                RouteField::HostOrServer,
                                &draft.host,
                                tr!(ui, "machine.routeHostHint"),
                                true,
                            )))
                            .child(el().w(78.).child(route_input(
                                ui,
                                i,
                                RouteField::PortOrNode,
                                &draft.port,
                                tr!(ui, "machine.routePort"),
                                true,
                            ))),
                    )
                    .child(route_input(
                        ui,
                        i,
                        RouteField::JumpOrToken,
                        &draft.proxy_jump,
                        tr!(ui, "machine.routeProxyJumpHint"),
                        true,
                    ));
            }
            section = section.child(card.child(servers::editor::channel_key(ui, i, draft)));
        }
    }
    section
}

fn page(ui: &Ui, form: &PageForm) -> El {
    let labels = [
        tr!(ui, "form.name"),
        tr!(ui, "workspace.cwd"),
        tr!(ui, "workspace.env"),
        tr!(ui, "workspace.commands"),
    ];
    let mut body = col().w_full().gap(16.);
    if form.new_on.is_none() {
        body = body.child(hint(ui, tr!(ui, "workspace.settingsHint")));
    }
    for (i, placeholder) in [
        tr!(ui, "workspace.nameHint"),
        "~",
        "KEY=value",
        tr!(ui, "workspace.initHint"),
    ]
    .iter()
    .enumerate()
    {
        if form.new_on.is_some() && i >= 2 {
            break;
        }
        let mut input = field_input(ui, labels[i], i, &form.fields[i], i >= 2, placeholder);
        if form.new_on.is_some() {
            if i == 0 {
                input = input.autofocus();
            }
            input = input.on_submit(|s: &mut AppState, _: &mut Tx| {
                s.save_page_form();
            });
        }
        body = body.child(labeled_field(ui, labels[i], input));
    }
    body
}

fn server_tabs(ui: &Ui, import: bool) -> El {
    let mut bar = row()
        .w_full()
        .h(36.)
        .px(3.)
        .gap(2.)
        .center_y()
        .radius(9.)
        .fill(ui.field_bg);
    for (key, icon, label, selected) in [
        ("quick-connect", &PROMPT, tr!(ui, "machine.quick"), !import),
        (
            "import-config",
            &IMPORT_FOLDER,
            tr!(ui, "machine.importSSH"),
            import,
        ),
    ] {
        let ink = if selected { ui.foreground } else { ui.muted };
        bar = bar.child(
            button(ui, row())
                .key(key)
                .role("button")
                .label(label)
                .checked(selected)
                .h(30.)
                .grow(1.)
                .flex_basis(0.)
                .gap(8.)
                .center()
                .radius(7.)
                .fill(if selected { ui.raised } else { ui.field_bg })
                .on_press(move |s: &mut AppState| {
                    if !selected {
                        s.switch_server_method()
                    }
                })
                .child(symbol(icon, 15., ink))
                .child(
                    text(label)
                        .font(label_font(12., if selected { 650. } else { 500. }))
                        .color(ink),
                ),
        );
    }
    bar
}

fn add_server_surface(
    ui: &Ui,
    state: &AppState,
    title: &str,
    content: El,
    error: Option<&String>,
    actions: El,
) -> El {
    let in_settings = matches!(state.panel, Panel::Settings(_));
    let compact = ui.panel.width < 740.;
    let max = if matches!(
        state.control_modal,
        Some(crate::app::ControlModal::Import(_))
    ) {
        1080.
    } else {
        720.
    };
    let margin = ((ui.panel.width - max) * 0.5).max(if compact { 20. } else { 36. });
    let root = col().key("section-server-form").w_full().h_full();
    let mut top = row()
        .w_full()
        .center_y()
        .gap(10.)
        .h(TITLEBAR_HEIGHT)
        .pl(ui.panel.chrome.leading)
        .pr(ui.panel.chrome.trailing)
        .window_drag();
    if in_settings {
        top = top.child(glyph_button(
            ui,
            "server-form-back",
            tr!(ui, "settings.servers"),
            &BACK,
            |s, _| s.dismiss_panel(),
        ));
    }
    top = top
        .child(
            text(title.to_owned())
                .font(label_font(18., 650.))
                .color(ui.foreground)
                .min_w(0.)
                .grow(1.)
                .truncate_fade(),
        )
        .child(glyph_button(
            ui,
            "close-panel",
            tr!(ui, "form.close"),
            &CLOSE,
            |s, _| s.dismiss_panel(),
        ));
    let mut page = col()
        .key("server-form-body")
        .w_full()
        .grow(1.)
        .min_h(0.)
        .px(margin)
        .pt(if in_settings && !ui.panel.short {
            20.
        } else {
            4.
        })
        .gap(10.)
        .child(top)
        .child(
            col()
                .key(format!("form-scroll-{title}"))
                .w_full()
                .grow(1.)
                .min_h(0.)
                .scroll(rune::ScrollSpec::default())
                .child(content.pb(18.)),
        );
    if let Some(error) = error {
        page = page.child(hint(ui, error.clone()).key("field-error").color(ui.warning));
    }
    full_modal_overlay(
        ui,
        state,
        root.child(
            page.child(
                actions
                    .h(if ui.panel.short { 50. } else { 70. })
                    .border_sides([1., 0., 0., 0.], ui.border),
            ),
        ),
    )
}

pub(super) fn panel(ui: &Ui, state: &AppState, overlays: &mut Vec<El>) -> Option<El> {
    match &state.panel {
        Panel::None => None,
        Panel::Overview { .. } => Some(super::switcher::view(ui, state, overlays)),
        Panel::CommandMenu { .. } => super::commands::menu(ui, state),
        Panel::TerminalMenu(_) => super::tabs::menu(ui, state),
        Panel::Settings(form) => Some(settings::surface(ui, state, form, overlays)),
        Panel::Permissions { onboarding } => Some(permissions::surface(ui, state, *onboarding)),
    }
}

/// Nested management/configuration modals rendered strictly above the opaque
/// Control Mode surface so the underlying terminal plane is never exposed.
pub(super) fn control_modal(ui: &Ui, state: &AppState) -> Option<El> {
    use crate::app::ControlModal;
    let modal = state.control_modal.as_ref()?;
    let in_settings = matches!(state.panel, Panel::Settings(_));
    let (title, content, save, error, delete) = match modal {
        ControlModal::ConnectPicker {
            query,
            selected,
            selected_for,
        } => {
            return Some(super::switcher::connect_view(
                ui,
                state,
                query,
                *selected,
                selected_for,
            ));
        }
        ControlModal::Machine(form) => {
            let local = form
                .id
                .as_deref()
                .and_then(|id| state.config.machine(id))
                .is_some_and(crate::config::Machine::is_local);
            let title = if local {
                tr!(ui, "machine.localSettings")
            } else if form.id.is_none() {
                tr!(ui, "machine.add")
            } else {
                tr!(ui, "machine.settings")
            };
            (
                title,
                machine(ui, state, form, local),
                tr!(ui, "form.save").to_owned(),
                form.error.as_ref(),
                !local && form.id.is_some(),
            )
        }
        ControlModal::Page(form) if form.new_on.is_some() => (
            tr!(ui, "home.newWorkspace"),
            page(ui, form),
            tr!(ui, "home.createWorkspace").into(),
            form.error.as_ref(),
            false,
        ),
        ControlModal::Page(form) => (
            tr!(ui, "workspace.settings"),
            page(ui, form),
            tr!(ui, "form.save").into(),
            form.error.as_ref(),
            state.config.pages.len() > 1,
        ),
        ControlModal::Import(form) => (
            tr!(ui, "import.title"),
            import::view(ui, form, in_settings),
            if form.previewed != form.input.text {
                tr!(ui, "import.preview").into()
            } else if form.pending.is_some() {
                tr!(ui, "import.reading").into()
            } else {
                tr!(
                    ui,
                    "import.selected",
                    count = form.rows.iter().filter(|c| c.selected).count()
                )
            },
            None,
            false,
        ),
    };
    let mut actions = row().key("form-actions").w_full().gap(9.0).center_y();
    let new_remote_machine = matches!(modal, ControlModal::Machine(form) if form.id.is_none());
    let import_can_connect = matches!(
        modal,
        ControlModal::Import(form)
            if form.previewed == form.input.text
                && form.pending.is_none()
                && form.rows.iter().any(|c| c.selected)
    );
    if delete {
        actions = actions.child(
            button(ui, row())
                .key("form-delete")
                .role("button")
                .label(tr!(ui, "form.delete"))
                .help(tr!(ui, "form.delete"))
                .size(34., 34.)
                .center()
                .radius(7.)
                .on_press(|s: &mut AppState| s.request_delete())
                .child(symbol(&TRASH, 17., ui.danger)),
        );
    }
    actions = actions.child(el().grow(1.0));
    if import_can_connect {
        actions = actions
            .child(text_button(
                ui,
                "form-cancel",
                tr!(ui, "form.cancel"),
                false,
                |s: &mut AppState, _: &mut Tx| s.dismiss_panel(),
            ))
            .children((!in_settings).then(|| {
                text_button(
                    ui,
                    "form-import-connect",
                    tr!(ui, "import.importAndConnect"),
                    false,
                    |s, _| s.import_and_connect_selected(),
                )
            }))
            .child(text_button(ui, "form-save", save, true, |s, _| {
                s.import_selected()
            }));
    } else if new_remote_machine {
        actions = actions
            .child(text_button(
                ui,
                "form-cancel",
                tr!(ui, "form.cancel"),
                false,
                |s: &mut AppState, _: &mut Tx| s.dismiss_panel(),
            ))
            .child(text_button(
                ui,
                "form-save",
                save,
                false,
                |s: &mut AppState, _: &mut Tx| {
                    s.save_machine_form();
                },
            ))
            .child(text_button(
                ui,
                "form-save-connect",
                tr!(ui, "machine.saveAndConnect"),
                true,
                |s: &mut AppState, _: &mut Tx| {
                    s.save_and_connect_machine_form();
                },
            ));
    } else {
        actions = actions
            .child(text_button(
                ui,
                "form-cancel",
                tr!(ui, "form.cancel"),
                false,
                |s: &mut AppState, _: &mut Tx| s.dismiss_panel(),
            ))
            .child(text_button(
                ui,
                "form-save",
                save,
                true,
                |s: &mut AppState, _: &mut Tx| s.submit_form(),
            ));
    }
    if matches!(modal, ControlModal::Import(_)) || (new_remote_machine && in_settings) {
        return Some(add_server_surface(
            ui, state, title, content, error, actions,
        ));
    }
    let (icon, width, height) = match modal {
        ControlModal::Machine(f) if f.id.is_none() && !f.advanced => {
            (&SERVER, 530., if f.error.is_some() { 466. } else { 406. })
        }
        ControlModal::Page(f) if f.new_on.is_some() => (&ADD_PAGE, 448., 320.),
        ControlModal::Page(_) => (&PAGE, 544., 596.),
        _ => (&SERVER, 548., 592.),
    };
    let mut wrap = col()
        .key("panel")
        .pt(if ui.panel.short { 10. } else { 17. })
        .px(24.)
        .pb(10.)
        .gap(if ui.panel.short { 8. } else { 14. })
        .grow(1.)
        .min_h(0.)
        .w_full()
        .child(panel_heading(ui, title, icon));
    let scroll_key = format!("form-scroll-{title}");
    wrap = wrap.child(
        col()
            .key(scroll_key)
            .grow(1.0)
            .min_h(0.0)
            .w_full()
            .scroll(rune::ScrollSpec::default())
            .child(content),
    );
    if let Some(error) = error {
        wrap = wrap.child(hint(ui, error.clone()).key("field-error").color(ui.warning));
    }
    let body = col()
        .key(format!("section-{title}"))
        .h_full()
        .min_h(0.)
        .w_full()
        .center()
        .child(wrap)
        .child(
            actions
                .h(if ui.panel.short { 52. } else { 64. })
                .px(23.)
                .fill(ui.raised)
                .border_sides([1., 0., 0., 0.], ui.foreground.alpha(0.08)),
        );
    Some(dialog(ui, state, body, width, height))
}
