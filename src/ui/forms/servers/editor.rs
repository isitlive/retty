use super::*;
use crate::manage::{KeyTarget, RouteField, ServerBrowser};

fn input(ui: &Ui, form: &MachineForm, i: usize, key: &str, label: &str, placeholder: &str) -> El {
    text_input(
        &form.fields[i],
        if i == 0 {
            field_font()
        } else {
            field_font().mono()
        },
    )
    .key(key.to_string())
    .label(label.to_string())
    .placeholder(placeholder.to_owned(), ui.faint)
    .single_line()
    .min_w(0.)
    .w_full()
    .h(38.)
    .px(10.)
    .py(8.)
    .radius(7.)
    .color(ui.foreground)
    .fill(ui.field_bg)
    .border(1., ui.border)
    .hover_border(ui.faint)
    .on_edit(move |s: &mut AppState| s.server_field(i))
    .on_submit(|s: &mut AppState, _: &mut Tx| {
        s.save_machine_form();
    })
}

fn info(ui: &Ui, form: &MachineForm) -> El {
    let name = tr!(ui, "servers.name");
    let user = tr!(ui, "machine.user");
    let mut title = row()
        .w_full()
        .center_y()
        .gap(8.)
        .child(text(name).font(label_font(13., 610.)).color(ui.foreground));
    if let Some(alias) = &form.ssh_alias {
        title = title.child(
            text(alias.clone())
                .key("source-alias")
                .font(label_font(11., 460.).mono())
                .help(format!("~/.ssh/config  ·  {alias}"))
                .color(ui.muted)
                .min_w(0.)
                .truncate_fade(),
        );
    }
    let column = || col().grow(1.).flex_basis(0.).min_w(0.).gap(10.);
    row()
        .w_full()
        .gap(16.)
        .child(column().child(title).child(input(
            ui,
            form,
            0,
            "server-name",
            name,
            tr!(ui, "machine.nameHint"),
        )))
        .child(
            column()
                .child(text(user).font(label_font(13., 610.)).color(ui.foreground))
                .child(input(
                    ui,
                    form,
                    2,
                    "server-user",
                    user,
                    tr!(ui, "servers.loginHint"),
                )),
        )
}

fn simple_routes(ui: &Ui, form: &MachineForm, id: &str) -> El {
    let compact = ui.panel.width < 995.;
    let mut head = row()
        .w_full()
        .center_y()
        .gap(8.)
        .child(symbol(&CHANNELS, 17., ui.muted))
        .child(
            text(tr!(ui, "servers.routes"))
                .key(format!("server-routes-count-{id}"))
                .help(tr!(ui, "servers.routesHeading", count = form.routes.len()))
                .font(label_font(13., 600.))
                .color(ui.foreground),
        )
        .child(el().grow(1.));
    if form.routes.len() < 8 {
        head = head.child(
            button(ui, row())
                .key("add-route")
                .label(tr!(ui, "servers.direct"))
                .role("button")
                .h(29.)
                .center_y()
                .radius(6.)
                .gap(5.)
                .px(6.)
                .on_press(|s: &mut AppState, tx: &mut Tx| {
                    s.add_machine_route();
                    if let Some(f) = s.panel.machine_form() {
                        tx.focus_and_reveal(
                            format!("route-field-{}-HostOrServer", f.routes.len() - 1),
                            false,
                        );
                    }
                })
                .child(symbol(&PLUS, 13., ui.accent))
                .child(
                    text(tr!(ui, "servers.direct"))
                        .font(label_font(12., 550.))
                        .color(ui.accent),
                ),
        );
    }
    let label = |name| text(name).font(label_font(11.5, 500.)).color(ui.muted);
    let widths = if compact { [92., 64.] } else { [136., 80.] };
    let mut list = col().w_full().gap(9.).child(head).child(
        row()
            .w_full()
            .gap(8.)
            .pl(30.)
            .pr(30.)
            .child(label(tr!(ui, "servers.routeLabel")).w(widths[0]))
            .child(label(tr!(ui, "servers.address")).min_w(0.).grow(1.))
            .child(label(tr!(ui, "machine.port")).w(widths[1])),
    );
    for (idx, route) in form.routes.iter().enumerate() {
        let field = |kind, edit: &TextEdit, hint: &str, mono| {
            route_input(ui, idx, kind, edit, hint, mono)
                .fill(ui.field_bg)
                .h(36.)
        };
        let primary = if idx == 0 {
            el().size(22., 24.)
                .center()
                .child(symbol(&CHECK_CIRCLE, 15., ui.accent))
                .help(tr!(ui, "route.primary"))
        } else {
            glyph_button(
                ui,
                format!("route-up-{idx}"),
                tr!(ui, "machine.routeUp"),
                &UP,
                move |s, _| s.move_machine_route(idx, -1),
            )
            .size(22., 26.)
        };
        let mut line = row()
            .key(format!("server-route-{id}-{}", route.id))
            .w_full()
            .gap(8.)
            .center_y()
            .child(primary)
            .child(
                field(
                    RouteField::Label,
                    &route.label,
                    tr!(ui, "servers.routeLabel"),
                    false,
                )
                .w(widths[0]),
            )
            .child(
                field(
                    RouteField::HostOrServer,
                    &route.host,
                    tr!(ui, "servers.address"),
                    true,
                )
                .grow(1.)
                .flex_basis(0.),
            )
            .child(
                field(
                    RouteField::PortOrNode,
                    &route.port,
                    if form.fields[3].text.is_empty() {
                        "22"
                    } else {
                        &form.fields[3].text
                    },
                    true,
                )
                .w(widths[1]),
            );
        if form.routes.len() > 1 {
            line = line.child(
                glyph_button(
                    ui,
                    format!("route-remove-{idx}"),
                    tr!(ui, "machine.routeRemove"),
                    &MINUS,
                    move |s, _| s.remove_machine_route(idx),
                )
                .size(22., 28.),
            );
        } else {
            line = line.child(el().w(22.));
        }
        list = list.child(line);
    }
    list
}

pub(in crate::ui::forms) fn channel_key(
    ui: &Ui,
    index: usize,
    route: &crate::manage::RouteDraft,
) -> El {
    let id = route.id.clone();
    let path = route
        .identity_file
        .as_ref()
        .map(|p| p.display().to_string());
    let mut line = row()
        .w_full()
        .center_y()
        .gap(8.)
        .child(symbol(&KEY, 14., ui.muted))
        .child(
            text(tr!(ui, "servers.routeKey"))
                .font(label_font(12., 520.))
                .color(ui.body),
        )
        .child(
            text(
                path.clone()
                    .unwrap_or_else(|| tr!(ui, "servers.inherit").to_owned()),
            )
            .font(label_font(11.5, 450.).mono())
            .help(path.unwrap_or_default())
            .color(ui.muted)
            .grow(1.)
            .min_w(0.)
            .truncate_fade(),
        );
    if route.identity_file.is_some() {
        line = line.child(
            glyph_button(
                ui,
                format!("clear-route-key-{index}"),
                tr!(ui, "servers.keyClear"),
                &CLOSE,
                move |s, _| {
                    if let Some(r) = s
                        .panel
                        .machine_form_mut()
                        .and_then(|f| f.routes.get_mut(index))
                    {
                        r.identity_file = None;
                    }
                },
            )
            .size(25., 25.),
        );
    }
    line.child(
        glyph_button(
            ui,
            format!("choose-route-key-{index}"),
            tr!(ui, "servers.keyPick"),
            &FOLDER_OPEN,
            move |s, tx| s.pick_key(KeyTarget::Channel(id.clone()), tx),
        )
        .size(27., 27.),
    )
}

fn identity(ui: &Ui, state: &AppState, m: &Machine, form: &MachineForm) -> El {
    let key = tr!(ui, "servers.key");
    let default = state.config.default_identity_file.as_ref().map_or_else(
        || tr!(ui, "servers.auto").to_owned(),
        |p| p.display().to_string(),
    );
    let placeholder = format!("{} · {default}", tr!(ui, "servers.inherit"));
    let mut line = row().w_full().gap(6.).center_y().child(
        input(ui, form, 4, "server-key", key, &placeholder)
            .flex_basis(0.)
            .grow(1.),
    );
    if !form.fields[4].text.is_empty() {
        line = line.child(
            glyph_button(
                ui,
                "clear-server-key",
                tr!(ui, "servers.keyClear"),
                &CLOSE,
                |s, _| *s.server_field(4) = Default::default(),
            )
            .size(26., 26.),
        );
    }
    let mut area = col()
        .w_full()
        .gap(9.)
        .child(
            row()
                .center_y()
                .gap(8.)
                .child(symbol(&KEY, 16., ui.muted))
                .child(text(key).font(label_font(13., 610.)).color(ui.foreground)),
        )
        .child(line.child(glyph_button(
            ui,
            "choose-server-key",
            tr!(ui, "servers.keyPick"),
            &FOLDER_OPEN,
            |s, tx| s.pick_key(KeyTarget::Machine, tx),
        )));
    for (i, path) in m.identity_hints.iter().enumerate() {
        let path = path.display().to_string();
        let selected = crate::import::identity_path(&path)
            == crate::import::identity_path(&form.fields[4].text)
            && !form.fields[4].text.is_empty();
        area = area.child(
            button(ui, row())
                .key(format!("key-hint-{i}"))
                .role("button")
                .checked(selected)
                .label(path.clone())
                .w_full()
                .px(8.)
                .center_y()
                .h(27.)
                .gap(8.)
                .radius(6.)
                .child(symbol(
                    if selected { &CHECK } else { &KEY },
                    13.,
                    if selected { ui.accent } else { ui.muted },
                ))
                .child(
                    text(path.clone())
                        .font(label_font(11.5, 460.).mono())
                        .min_w(0.)
                        .truncate_fade()
                        .color(ui.body),
                )
                .on_press(move |s: &mut AppState| *s.server_field(4) = TextEdit::new(path.clone())),
        );
    }
    area
}

fn footer(ui: &Ui, state: &AppState, m: &Machine) -> El {
    #[cfg(unix)]
    use crate::core::host_lifecycle::HostPhase;
    let mut actions = row()
        .w_full()
        .center_y()
        .gap(7.)
        .flex_wrap()
        .child(glyph_button(
            ui,
            "form-delete",
            tr!(ui, "form.delete"),
            &TRASH,
            |s, _| s.request_delete(),
        ));
    #[cfg(unix)]
    if m.remote_daemon && state.host_phase(&m.id) != HostPhase::Idle {
        if state.host_phase(&m.id) == HostPhase::Attached {
            let id = m.id.clone();
            actions = actions.child(
                glyph_button(
                    ui,
                    format!("detach-server-{id}"),
                    tr!(ui, "host.detach"),
                    &UNPLUG,
                    move |s, _| s.detach_host(&id),
                )
                .help(tr!(ui, "host.detachHelp")),
            );
        }
        let id = m.id.clone();
        actions = actions.child(
            text_button(
                ui,
                format!("kill-server-{id}"),
                tr!(ui, "host.kill"),
                false,
                move |s, _| s.request_kill_host(&id),
            )
            .help(tr!(ui, "host.killHelp"))
            .px(8.),
        );
    }
    actions = actions.child(el().grow(1.));
    if state.active_server_changed() {
        return actions
            .child(text_button(
                ui,
                "server-discard",
                tr!(ui, "form.cancel"),
                false,
                |s, _| s.discard_server_changes(),
            ))
            .child(text_button(
                ui,
                "server-save",
                tr!(ui, "form.save"),
                true,
                |s, _| {
                    if s.save_machine_form() {
                        s.acknowledge(tr!("servers.ready"));
                    }
                },
            ));
    }
    let id = m.id.clone();
    actions.child(text_button(
        ui,
        format!("connect-server-{id}"),
        tr!(ui, "servers.enter"),
        true,
        move |s, _| s.connect_from_settings(&id),
    ))
}

pub(super) fn view(ui: &Ui, state: &AppState, servers: &ServerBrowser) -> El {
    let mut scroll = col()
        .key("server-detail-scroll")
        .scroll(rune::ScrollSpec::default())
        .grow(1.)
        .min_h(0.)
        .min_w(0.)
        .pb(24.);
    let Some(form) = &servers.editor else {
        return scroll;
    };
    let Some(m) = servers.selected().and_then(|id| state.config.machine(id)) else {
        return scroll;
    };
    let expanded = form.details || form.routes.iter().any(|r| r.is_relay);
    let mut body = col()
        .key(format!("server-detail-{}", m.id))
        .w_full()
        .gap(if ui.panel.short { 16. } else { 23. })
        .child(info(ui, form))
        .child(divider(ui));
    if expanded {
        body = body.child(route_section(ui, state, form).key("server-all-routes"));
    } else {
        body = body.child(simple_routes(ui, form, &m.id).key("server-quick-routes"));
    }
    body = body.child(divider(ui)).child(identity(ui, state, m, form));
    if !form.routes.iter().any(|r| r.is_relay) {
        body = body.child(
            button(ui, row())
                .key("server-advanced")
                .role("button")
                .label(tr!(ui, "servers.advanced"))
                .checked(form.details)
                .h(28.)
                .center_y()
                .gap(6.)
                .radius(6.)
                .px(3.)
                .on_press(|s: &mut AppState| {
                    if let Some(f) = s.panel.machine_form_mut() {
                        f.details = !f.details;
                    }
                })
                .child(symbol(
                    if form.details { &DOWN } else { &RIGHT },
                    14.,
                    ui.muted,
                ))
                .child(
                    text(tr!(ui, "servers.advanced"))
                        .font(label_font(12., 530.))
                        .color(ui.muted),
                ),
        );
    }
    if expanded {
        body = body
            .child(
                labeled_field(
                    ui,
                    tr!(ui, "machine.cwd"),
                    input(ui, form, 5, "server-cwd", tr!(ui, "machine.cwd"), "~"),
                )
                .key("server-cwd-row"),
            )
            .child(
                labeled_field(
                    ui,
                    tr!(ui, "servers.defaultPort"),
                    input(
                        ui,
                        form,
                        3,
                        "server-port",
                        tr!(ui, "servers.defaultPort"),
                        "22",
                    ),
                )
                .key("server-port-row"),
            );
        #[cfg(unix)]
        {
            body = body
                .child(switch(
                    ui,
                    "form-daemon",
                    tr!(ui, "machine.hosted"),
                    tr!(ui, "machine.hostedHelp"),
                    form.remote_daemon,
                    |s, _| {
                        if let Some(f) = s.panel.machine_form_mut() {
                            f.remote_daemon = !f.remote_daemon;
                        }
                    },
                ))
                .child(switch(
                    ui,
                    "form-share",
                    tr!(ui, "machine.share"),
                    tr!(ui, "machine.shareHelp"),
                    form.share_network,
                    |s, _| s.toggle_form_share(),
                ));
        }
    }
    if let Some(error) = &form.error {
        body = body.child(
            hint(ui, error.clone())
                .key("server-error")
                .color(ui.warning),
        );
    }
    if state.machine_active(&m.id) && state.active_server_changed() {
        body = body.child(hint(ui, tr!(ui, "servers.keyNext")).key("server-next-connection"));
    }
    scroll = scroll.child(body.child(footer(ui, state, m).key("server-editor-actions")));
    scroll
}
