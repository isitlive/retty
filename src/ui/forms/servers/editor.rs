use super::*;
use crate::manage::{KeyTarget, RouteField, ServerBrowser};
use crate::ssh_config::{
    ConnectionTestState, PreviewField, PreviewOrigin, SshConfigEntry, SshPreviewPart,
};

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
                .font(label_font(12., 460.).mono())
                .help(tr!(ui, "servers.standaloneAliasHelp", alias = alias))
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
    let label = |name| text(name).font(label_font(12., 500.)).color(ui.muted);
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
                    tr!(ui, "servers.routeLabelPlaceholder"),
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
            .font(label_font(12., 450.).mono())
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
                        .font(label_font(12., 460.).mono())
                        .min_w(0.)
                        .truncate_fade()
                        .color(ui.body),
                )
                .on_press(move |s: &mut AppState| *s.server_field(4) = TextEdit::new(path.clone())),
        );
    }
    area
}

fn origin_help(ui: &Ui, origin: PreviewOrigin) -> &'static str {
    match origin {
        PreviewOrigin::StandaloneConfig => tr!(ui, "servers.originStandalone"),
        PreviewOrigin::ServerUser => tr!(ui, "servers.originServerUser"),
        PreviewOrigin::ChannelUser => tr!(ui, "servers.originChannelUser"),
        PreviewOrigin::ImplicitLocalUser => tr!(ui, "servers.originImplicitUser"),
        PreviewOrigin::QuickAddress => tr!(ui, "servers.originQuickAddress"),
        PreviewOrigin::ChannelHost => tr!(ui, "servers.originChannelHost"),
        PreviewOrigin::ChannelPort => tr!(ui, "servers.originChannelPort"),
        PreviewOrigin::ServerPort => tr!(ui, "servers.originServerPort"),
        PreviewOrigin::ChannelKey => tr!(ui, "servers.originChannelKey"),
        PreviewOrigin::ServerKey => tr!(ui, "servers.originServerKey"),
        PreviewOrigin::DefaultKey => tr!(ui, "servers.originDefaultKey"),
        PreviewOrigin::ChannelJump => tr!(ui, "servers.originChannelJump"),
        PreviewOrigin::ChannelRelay => tr!(ui, "servers.originChannelRelay"),
    }
}

fn part_caption(ui: &Ui, part: &SshPreviewPart) -> &'static str {
    match part.field {
        PreviewField::ConfigMode => tr!(ui, "servers.fieldStandalone"),
        PreviewField::User if part.implicit => tr!(ui, "servers.fieldLocalUser"),
        PreviewField::User => tr!(ui, "servers.fieldUser"),
        PreviewField::Host => tr!(ui, "servers.fieldHost"),
        PreviewField::Port => tr!(ui, "servers.fieldPort"),
        PreviewField::Identity => tr!(ui, "servers.fieldKey"),
        PreviewField::ProxyJump => tr!(ui, "servers.fieldJump"),
        PreviewField::Relay => tr!(ui, "servers.fieldRelay"),
    }
}

fn part_colors(ui: &Ui, part: &SshPreviewPart) -> (rune::Color, rune::Color, rune::Color) {
    match part.field {
        PreviewField::ConfigMode => (ui.warning, ui.warning.alpha(0.11), ui.warning.alpha(0.35)),
        PreviewField::User if part.implicit => {
            (ui.warning, ui.warning.alpha(0.10), ui.warning.alpha(0.32))
        }
        PreviewField::User => (ui.accent, ui.accent.alpha(0.12), ui.accent.alpha(0.35)),
        PreviewField::Host => (ui.foreground, ui.raised, ui.border),
        PreviewField::Port
        | PreviewField::Identity
        | PreviewField::ProxyJump
        | PreviewField::Relay => (ui.body, ui.raised, ui.border),
    }
}

fn preview_chip(ui: &Ui, part: &SshPreviewPart, index: usize) -> El {
    let (ink, bg, border) = part_colors(ui, part);
    let help = origin_help(ui, part.origin);
    let caption = part_caption(ui, part);
    let inner = col()
        .px(7.)
        .py(3.)
        .gap(1.)
        .radius(6.)
        .fill(bg)
        .border(1., border)
        .child(
            text(part.text.clone())
                .font(label_font(12., 540.).mono())
                .color(ink)
                .nowrap(),
        )
        .child(
            text(caption)
                .font(label_font(10., 520.))
                .color(if part.implicit || part.field == PreviewField::ConfigMode {
                    ui.warning
                } else {
                    ui.muted
                })
                .nowrap(),
        );
    if let Some(target_key) = part.focus_key.clone() {
        let needs_details = part.origin == PreviewOrigin::ServerPort;
        let needs_advanced = matches!(
            part.origin,
            PreviewOrigin::ServerUser | PreviewOrigin::ServerPort | PreviewOrigin::ServerKey
        );
        button(ui, inner)
            .key(format!("ssh-preview-part-{index}"))
            .role("button")
            .label(format!("{} · {help}", part.text))
            .help(help)
            .on_press(move |s: &mut AppState, tx: &mut Tx| {
                if let Some(f) = s.active_machine_form_mut() {
                    if needs_details {
                        f.details = true;
                    }
                    if f.id.is_none() && needs_advanced {
                        f.advanced = true;
                    }
                }
                tx.focus_when_shown(target_key.clone(), false);
            })
    } else {
        inner.key(format!("ssh-preview-part-{index}")).help(help)
    }
}

pub(in crate::ui::forms) fn ssh_command_preview(
    ui: &Ui,
    state: &AppState,
    form: &MachineForm,
    test_state: Option<&ConnectionTestState>,
    inline_editor: bool,
) -> Option<El> {
    let local_user = crate::ssh_config::local_username();
    let preview = crate::ssh_config::preview_ssh_command(
        form,
        state.config.default_identity_file.as_deref(),
        &local_user,
        inline_editor,
    )?;
    let copy_payload = preview.copy_command.clone();
    let header = row()
        .w_full()
        .center_y()
        .gap(7.)
        .child(symbol(&PROMPT, 14., ui.muted))
        .child(
            text(tr!(ui, "servers.commandPreview"))
                .font(label_font(12., 600.))
                .color(ui.muted)
                .grow(1.)
                .min_w(0.)
                .truncate_fade(),
        )
        .child(
            glyph_button(
                ui,
                "server-ssh-preview-copy",
                tr!(ui, "servers.commandCopy"),
                &COPY,
                move |s, tx| {
                    tx.copy(copy_payload.clone());
                    s.acknowledge(tr!("servers.commandCopied"));
                },
            )
            .size(25., 25.),
        );

    let mut line = row()
        .key("server-ssh-preview-tokens")
        .w_full()
        .flex_wrap()
        .center_y()
        .gap(6.)
        .child(
            text("ssh")
                .font(label_font(12., 600.).mono())
                .color(ui.muted)
                .pb(12.),
        );
    let mut idx = 0;
    while idx < preview.parts.len() {
        let part = &preview.parts[idx];
        if part.field == PreviewField::User
            && idx + 1 < preview.parts.len()
            && preview.parts[idx + 1].field == PreviewField::Host
        {
            let host = &preview.parts[idx + 1];
            line = line.child(
                row()
                    .center_y()
                    .gap(3.)
                    .child(preview_chip(ui, part, idx))
                    .child(
                        text("@")
                            .font(label_font(12., 540.).mono())
                            .color(ui.muted)
                            .pb(12.),
                    )
                    .child(preview_chip(ui, host, idx + 1)),
            );
            idx += 2;
        } else {
            line = line.child(preview_chip(ui, part, idx));
            idx += 1;
        }
    }

    let mut card = col()
        .key("server-ssh-preview")
        .w_full()
        .px(10.)
        .py(7.)
        .gap(6.)
        .radius(8.)
        .fill(ui.field_bg)
        .border(1., ui.border)
        .child(header)
        .child(line);

    if let Some(status) = test_state {
        let (tint, msg) = match status {
            ConnectionTestState::Testing { .. } => {
                (ui.warning, tr!(ui, "servers.testing").to_owned())
            }
            ConnectionTestState::Passed { elapsed_ms, .. } => {
                (ui.online, tr!(ui, "servers.testPassed", ms = *elapsed_ms))
            }
            ConnectionTestState::Failed { error, .. } => (
                ui.danger,
                format!("{} · {error}", tr!(ui, "servers.testFailed")),
            ),
        };
        card = card.child(
            row()
                .key("server-test-status")
                .w_full()
                .center_y()
                .gap(7.)
                .pt(4.)
                .border_sides([1., 0., 0., 0.], ui.hairline)
                .child(dot(tint).size(7., 7.).shrink_by(0.))
                .child(
                    text(msg)
                        .font(label_font(12., 520.))
                        .color(tint)
                        .grow(1.)
                        .min_w(0.)
                        .wrap_anywhere(),
                ),
        );
    }

    Some(card)
}

pub(in crate::ui::forms) fn ssh_config_sync_section(
    ui: &Ui,
    form: &MachineForm,
    switch_key: &'static str,
) -> El {
    let entry = form.sync_ssh_config.then(|| {
        crate::ssh_config::machine_from_form(form, None)
            .ok()
            .and_then(|m| SshConfigEntry::from_machine(&m))
    });
    let desc = match (&entry, form.ssh_config_exists) {
        (Some(Some(e)), true) => tr!(ui, "servers.syncSshConfigOverwrite", alias = &e.alias),
        _ => tr!(ui, "servers.syncSshConfigHelp").to_owned(),
    };
    let mut block = col().w_full().gap(8.).child(switch(
        ui,
        switch_key,
        tr!(ui, "servers.syncSshConfig"),
        &desc,
        form.sync_ssh_config,
        |s, _| s.toggle_sync_ssh_config(),
    ));
    if let Some(Some(entry)) = entry {
        block = block.child(
            col()
                .key("ssh-config-sync-preview")
                .w_full()
                .px(10.)
                .py(8.)
                .radius(7.)
                .fill(ui.field_bg)
                .border(1., ui.border)
                .child(
                    text(entry.render_block())
                        .font(label_font(11.5, 480.).mono())
                        .color(ui.body)
                        .w_full()
                        .wrap_anywhere(),
                ),
        );
    }
    block
}

fn footer(ui: &Ui, state: &AppState, m: &Machine, test_state: Option<&ConnectionTestState>) -> El {
    let testing = matches!(test_state, Some(ConnectionTestState::Testing { .. }));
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
        ))
        .child(text_button(
            ui,
            "server-test-connection",
            if testing {
                tr!(ui, "servers.testing")
            } else {
                tr!(ui, "servers.testConnection")
            },
            false,
            move |s, _| {
                if !testing {
                    s.test_active_server_connection();
                }
            },
        ))
        .child(el().grow(1.));
    let _ = m;
    if state.active_server_changed() {
        actions = actions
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
                    let synced = s.active_machine_form().is_some_and(|f| f.sync_ssh_config);
                    if s.save_machine_form() && !synced {
                        s.acknowledge(tr!("servers.ready"));
                    }
                },
            ));
    }
    actions
}

pub(super) fn view(ui: &Ui, state: &AppState, servers: &ServerBrowser) -> El {
    let mut scroll = col()
        .key("server-detail-scroll")
        .scroll(rune::ScrollSpec::default())
        .grow(1.)
        .min_h(0.)
        .min_w(0.)
        .pb(16.);
    let Some(form) = &servers.editor else {
        return scroll;
    };
    let Some(m) = servers.selected().and_then(|id| state.config.machine(id)) else {
        return scroll;
    };
    let test_state = servers.active_test_state(&state.config, &m.id);
    let expanded = form.details || form.routes.iter().any(|r| r.is_relay);
    let mut body = col()
        .key(format!("server-detail-{}", m.id))
        .w_full()
        .gap(if ui.panel.short { 14. } else { 18. })
        .child(info(ui, form))
        .child(divider(ui));
    if expanded {
        body = body.child(route_section(ui, state, form).key("server-all-routes"));
    } else {
        body = body.child(simple_routes(ui, form, &m.id).key("server-quick-routes"));
    }
    if let Some(preview) = ssh_command_preview(ui, state, form, test_state, true) {
        body = body.child(preview);
    }
    body = body
        .child(divider(ui))
        .child(identity(ui, state, m, form))
        .child(divider(ui))
        .child(ssh_config_sync_section(ui, form, "server-sync-ssh-config"));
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
            body = body.child(switch(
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
    scroll = scroll.child(body);
    col().grow(1.).min_h(0.).min_w(0.).child(scroll).child(
        footer(ui, state, m, test_state)
            .key("server-editor-actions")
            .pt(10.)
            .border_sides([1., 0., 0., 0.], ui.border)
            .shrink_by(0.),
    )
}
