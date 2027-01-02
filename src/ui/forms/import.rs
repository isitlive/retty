//! SSH import preview. A deliberate selection chooses a key path, never its contents.
use super::*;
use crate::app::ControlModal;
use crate::import::{Candidate, ImportForm};

fn key_picker(ui: &Ui, form: &ImportForm, c: &Candidate, index: usize) -> El {
    let default = tr!(ui, "import.defaultKey");
    let enabled = !c.machine.identity_hints.is_empty();
    let open = form.key_options == Some(index);
    let selected = c.machine.identity_file.as_ref();
    let name = selected.map_or_else(|| default.to_owned(), |p| p.display().to_string());
    let label = |v: String, tone| {
        text(v.clone())
            .min_w(0.)
            .grow(1.)
            .truncate_fade()
            .color(tone)
            .font(label_font(12., 500.))
            .help(v)
    };
    if !enabled {
        return row()
            .h(34.)
            .w_full()
            .gap(8.)
            .center_y()
            .px(8.)
            .child(symbol(&KEY, 13., ui.muted))
            .child(label(name, ui.muted));
    }
    let mut picker = col().w_full().gap(3.).child(
        button(ui, row())
            .key(format!("import-key-{index}"))
            .role("button")
            .label(name.clone())
            .h(34.)
            .w_full()
            .px(10.)
            .center_y()
            .gap(5.)
            .radius(7.)
            .fill(ui.field_bg)
            .border(1., if open { ui.accent } else { ui.border })
            .on_press(move |s: &mut AppState| {
                if let Some(ControlModal::Import(f)) = &mut s.control_modal {
                    f.key_options = (!open).then_some(index);
                }
            })
            .child(label(name, ui.foreground))
            .child(symbol(if open { &UP } else { &DOWN }, 13., ui.muted)),
    );
    if open {
        for (i, path) in std::iter::once(None)
            .chain(c.machine.identity_hints.iter().map(Some))
            .enumerate()
        {
            let name = path.map_or_else(|| default.to_owned(), |p| p.display().to_string());
            let picked = path == selected;
            picker = picker.child(
                button(ui, row())
                    .key(format!("import-key-{index}-{i}"))
                    .role("button")
                    .checked(picked)
                    .label(name.clone())
                    .px(9.)
                    .h(30.)
                    .w_full()
                    .gap(7.)
                    .radius(5.)
                    .center_y()
                    .on_press(move |s: &mut AppState| {
                        if let Some(ControlModal::Import(f)) = &mut s.control_modal
                            && let Some(r) = f.rows.get_mut(index)
                        {
                            r.machine.identity_file = i
                                .checked_sub(1)
                                .and_then(|j| r.machine.identity_hints.get(j).cloned());
                            f.key_options = None;
                        }
                    })
                    .child(symbol(
                        if picked { &CHECK } else { &KEY },
                        13.,
                        if picked { ui.accent } else { ui.muted },
                    ))
                    .child(label(name, if picked { ui.accent } else { ui.body })),
            );
        }
    }
    picker
}

fn column(weight: f32) -> El {
    col().grow(weight).flex_basis(0.).min_w(0.)
}

fn candidate_row(ui: &Ui, form: &ImportForm, index: usize, c: &Candidate) -> El {
    let picked = c.selected;
    let mut check = el()
        .size(17., 17.)
        .center()
        .radius(5.)
        .border(1., if picked { ui.accent } else { ui.faint });
    if picked {
        check = check.fill(ui.accent).child(symbol(&CHECK, 14., ui.bg));
    }
    let name = &c.machine.name;
    let still_unresolved = c.unresolved_host
        && c.machine
            .ssh_alias
            .as_deref()
            .is_some_and(|alias| c.address.text.trim().eq_ignore_ascii_case(alias));
    let mut name_col = col().min_w(0.).grow(1.).gap(3.).child(
        text(name.clone())
            .help(name.clone())
            .font(label_font(13., 560.))
            .color(ui.foreground)
            .truncate_fade(),
    );
    if let Some(provider) = c.provider {
        name_col = name_col.child(text(provider).font(label_font(12., 520.)).color(ui.muted));
    } else if still_unresolved {
        name_col = name_col.child(
            text(tr!(ui, "import.missingHostName"))
                .help(tr!(ui, "import.missingHostName"))
                .font(label_font(12., 520.))
                .color(ui.warning)
                .truncate_fade(),
        );
    } else if let Some(jump) = c.machine.proxy_jump.as_deref() {
        name_col = name_col.child(
            text(format!("-J {jump}"))
                .help(format!("ProxyJump {jump}"))
                .font(label_font(12., 500.).mono())
                .color(ui.muted)
                .truncate_fade(),
        );
    }
    let checkbox = button(ui, row())
        .key(format!("import-host-{index}"))
        .role("checkbox")
        .checked(picked)
        .label(name.clone())
        .w_full()
        .min_h(38.)
        .center_y()
        .gap(11.)
        .radius(5.)
        .on_press(move |s: &mut AppState| {
            if let Some(ControlModal::Import(f)) = &mut s.control_modal
                && let Some(row) = f.rows.get_mut(index)
            {
                row.selected = !row.selected;
            }
        })
        .child(check)
        .child(name_col);
    let user = if c.machine.ssh_alias.is_some() {
        let label = tr!(ui, "machine.user");
        let trimmed = c.user.text.trim();
        text_input(&c.user, field_font().mono())
            .key(format!("import-user-{index}"))
            .label(format!("{name} · {label}"))
            .placeholder(tr!(ui, "servers.loginHint"), ui.faint)
            .single_line()
            .w_full()
            .h(34.)
            .px(10.)
            .py(6.)
            .color(ui.foreground)
            .fill(ui.field_bg)
            .radius(7.)
            .border(
                1.,
                if picked && !trimmed.is_empty() && !crate::import::valid_user(trimmed) {
                    ui.danger
                } else {
                    ui.border
                },
            )
            .hover_border(ui.faint)
            .on_edit(move |s: &mut AppState| {
                if let Some(ControlModal::Import(f)) = &mut s.control_modal
                    && let Some(row) = f.rows.get_mut(index)
                {
                    &mut row.user
                } else {
                    &mut s.scratch
                }
            })
    } else {
        let shown = c
            .machine
            .user
            .as_deref()
            .unwrap_or(tr!(ui, "servers.loginHint"));
        let tone = if c.machine.user.is_some() {
            ui.body
        } else {
            ui.muted
        };
        row().w_full().center_y().h(34.).child(
            text(shown.to_owned())
                .help(shown.to_owned())
                .min_w(0.)
                .truncate_fade()
                .font(field_font().mono())
                .color(tone),
        )
    };
    let address = if c.machine.ssh_alias.is_some() {
        let label = tr!(ui, "import.address");
        let port_label = tr!(ui, "import.port");
        let port_raw = c.port.text.trim();
        let port_valid = port_raw.is_empty() || port_raw.parse::<u16>().is_ok_and(|p| p > 0);
        let addr_border = if picked && !crate::import::valid_host(c.address.text.trim()) {
            ui.danger
        } else if still_unresolved {
            ui.warning
        } else {
            ui.border
        };
        let port_w = if ui.panel.width < 640. { 54. } else { 64. };
        row()
            .w_full()
            .gap(6.)
            .center_y()
            .child(
                text_input(&c.address, field_font().mono())
                    .key(format!("import-address-{index}"))
                    .label(format!("{name} · {label}"))
                    .single_line()
                    .min_w(0.)
                    .grow(1.)
                    .h(34.)
                    .px(10.)
                    .py(6.)
                    .color(ui.foreground)
                    .fill(ui.field_bg)
                    .radius(7.)
                    .border(1., addr_border)
                    .hover_border(ui.faint)
                    .on_edit(move |s: &mut AppState| {
                        if let Some(ControlModal::Import(f)) = &mut s.control_modal
                            && let Some(row) = f.rows.get_mut(index)
                        {
                            &mut row.address
                        } else {
                            &mut s.scratch
                        }
                    }),
            )
            .child(
                text_input(&c.port, field_font().mono())
                    .key(format!("import-port-{index}"))
                    .label(format!("{name} · {port_label}"))
                    .placeholder("22", ui.muted)
                    .single_line()
                    .w(port_w)
                    .shrink_by(0.)
                    .h(34.)
                    .px(7.)
                    .py(6.)
                    .color(ui.foreground)
                    .fill(ui.field_bg)
                    .radius(7.)
                    .border(
                        1.,
                        if picked && !port_valid {
                            ui.danger
                        } else {
                            ui.border
                        },
                    )
                    .hover_border(ui.faint)
                    .on_edit(move |s: &mut AppState| {
                        if let Some(ControlModal::Import(f)) = &mut s.control_modal
                            && let Some(row) = f.rows.get_mut(index)
                        {
                            &mut row.port
                        } else {
                            &mut s.scratch
                        }
                    }),
            )
    } else {
        let mut target = c.machine.destination().unwrap_or_default();
        if let Some(port) = c.machine.port {
            target.push_str(&format!(":{port}"));
        }
        row().w_full().center_y().h(34.).child(
            text(target.clone())
                .help(target)
                .min_w(0.)
                .truncate_fade()
                .font(field_font().mono())
                .color(ui.body),
        )
    };
    row()
        .key(format!("import-row-{index}"))
        .w_full()
        .py(if ui.panel.short { 6. } else { 11. })
        .gap(if ui.panel.width < 810. { 8. } else { 20. })
        .border_sides([0., 0., 1., 0.], ui.border)
        .child(column(2.5).child(checkbox))
        .child(column(1.8).pt(2.).child(user))
        .child(column(3.2).pt(2.).child(address))
        .child(column(2.5).pt(2.).child(key_picker(ui, form, c, index)))
}

fn heading(ui: &Ui) -> El {
    let label = |name| {
        text(name)
            .font(label_font(12., 580.))
            .color(ui.muted)
            .min_w(0.)
            .truncate_fade()
    };
    row()
        .w_full()
        .h(if ui.panel.short { 26. } else { 36. })
        .center_y()
        .gap(if ui.panel.width < 810. { 8. } else { 20. })
        .border_sides([0., 0., 1., 0.], ui.border)
        .child(column(2.5).child(label(tr!(ui, "servers.name")).pl(28.)))
        .child(column(1.8).child(label(tr!(ui, "machine.user"))))
        .child(column(3.2).child(label(tr!(ui, "import.address"))))
        .child(column(2.5).child(label(tr!(ui, "servers.key"))))
}

pub(super) fn view(ui: &Ui, form: &ImportForm, nested: bool) -> El {
    let all = form.matching().all(|(_, r)| r.selected);
    let mut list = col().key("import-hosts").w_full();
    let mut matches = form.matching().peekable();
    if matches.peek().is_some() {
        list = list.child(heading(ui));
    } else if !form.filter.text.is_empty() {
        list = list.child(hint(ui, tr!(ui, "import.noMatches")));
    }
    for (index, c) in matches.by_ref().take(form.limit) {
        list = list.child(candidate_row(ui, form, index, c));
    }
    let reload = text_button(
        ui,
        "import-ssh",
        tr!(ui, "import.reload"),
        false,
        |s: &mut AppState, _: &mut Tx| {
            if let Some(ControlModal::Import(f)) = &mut s.control_modal {
                f.pasting = false;
                f.load(crate::config::home_dir().join(".ssh"), s.wake.clone());
            }
        },
    );
    let daemon = switch(
        ui,
        "import-daemon",
        tr!(ui, "machine.hosted"),
        tr!(ui, "import.hostedHelp"),
        !form.direct,
        |s, _| {
            if let Some(ControlModal::Import(f)) = &mut s.control_modal {
                f.direct = !f.direct;
            }
        },
    );
    // Keep the first results in view at the minimum window size. Context
    // and totals stay in the same scroll area, below the list on short screens.
    let compact = ui.panel.short && !form.pasting && !form.rows.is_empty();
    let intro = || hint(ui, tr!(ui, "import.configHelp")).font(label_font(12., 500.));
    let summary = || hint(ui, form.summary.clone()).font(label_font(12., 500.));
    let mut body = col()
        .w_full()
        .gap(if compact { 5. } else { 10. })
        .children((!nested).then(|| server_tabs(ui, true)))
        .children((!compact).then(intro));
    if form.pasting || (form.rows.is_empty() && form.pending.is_none()) {
        body = body
            .child(field(
                ui,
                tr!(ui, "import.paste"),
                0,
                &form.input,
                true,
                "Host build\n    HostName build.example.net\n\ndev@host:2222",
            ))
            .child(row().w_full().center_y().gap(8.).child(reload));
    } else {
        body = body.child(
            row()
                .w_full()
                .center_y()
                .gap(8.)
                .child(
                    text_button(
                        ui,
                        "import-enter",
                        tr!(ui, "import.enter"),
                        false,
                        |s, tx| {
                            if let Some(ControlModal::Import(f)) = &mut s.control_modal {
                                f.pasting = true;
                                tx.focus("form-field-0", false);
                            }
                        },
                    )
                    .h(28.)
                    .px(9.),
                )
                .child(reload.h(28.).px(9.)),
        );
    }
    if !compact && !form.summary.is_empty() {
        body = body.child(summary());
    }
    if !form.rows.is_empty() {
        let narrowed = !form.filter.text.trim().is_empty();
        let mut tools = row()
            .key("import-actions")
            .center_y()
            .gap(8.0)
            .w_full()
            .child(text_button(
                ui,
                "import-all",
                if narrowed {
                    tr!(ui, "import.matching")
                } else if all {
                    tr!(ui, "import.deselect")
                } else {
                    tr!(ui, "import.select")
                },
                false,
                |s: &mut AppState, _: &mut Tx| {
                    if let Some(ControlModal::Import(f)) = &mut s.control_modal {
                        f.select_results();
                    }
                },
            ));
        if form.rows.len() >= crate::import::FILTER_AT {
            tools = tools.child(
                text_input(&form.filter, field_font())
                    .key("import-filter")
                    .label(tr!(ui, "import.filter"))
                    .single_line()
                    .grow(1.0)
                    .min_w(0.0)
                    .h(32.0)
                    .px(10.0)
                    .py(6.0)
                    .radius(7.0)
                    .fill(ui.field_bg)
                    .border(1.0, ui.border)
                    .hover_border(ui.faint)
                    .color(ui.foreground)
                    .placeholder(tr!(ui, "import.filterHint"), ui.muted)
                    .on_edit(|s: &mut AppState| {
                        if let Some(ControlModal::Import(f)) = &mut s.control_modal {
                            f.limit = crate::import::PAGE_SIZE;
                            &mut f.filter
                        } else {
                            &mut s.scratch
                        }
                    })
                    .on_escape(|s: &mut AppState, tx: &mut Tx| {
                        if let Some(ControlModal::Import(f)) = &mut s.control_modal
                            && !f.filter.text.is_empty()
                        {
                            f.filter = TextEdit::default();
                            tx.focus("import-filter", false);
                        } else {
                            s.dismiss_panel();
                        }
                    }),
            );
        }
        if !form.filter.text.is_empty() {
            tools = tools.child(glyph_button(
                ui,
                "import-clear",
                tr!(ui, "import.clear"),
                &CLOSE,
                |s, tx| {
                    if let Some(ControlModal::Import(f)) = &mut s.control_modal {
                        f.filter = TextEdit::default();
                        tx.focus("import-filter", false);
                    }
                },
            ));
        }
        if form.matching().next().is_some() || form.rows.len() >= crate::import::FILTER_AT {
            body = body.child(tools);
        }
        body = body.child(list);
        if matches.next().is_some() {
            body = body.child(row().key("more-servers").child(text_button(
                ui,
                "import-more",
                tr!(ui, "list.more"),
                false,
                |s, _| {
                    if let Some(ControlModal::Import(f)) = &mut s.control_modal {
                        f.limit += crate::import::PAGE_SIZE;
                    }
                },
            )));
        }
    }
    if compact {
        body = body
            .children((!form.summary.is_empty()).then(summary))
            .child(intro());
    }
    let hidden = form.rows.iter().filter(|r| r.provider.is_some()).count();
    if hidden > 0 {
        let name = if form.show_filtered {
            tr!(ui, "import.shown", count = hidden)
        } else {
            tr!(ui, "import.hidden", count = hidden)
        };
        body = body.child(
            row().w_full().child(
                button(ui, row())
                    .key("import-filtered")
                    .role("button")
                    .label(name.clone())
                    .checked(form.show_filtered)
                    .h(32.)
                    .center_y()
                    .gap(8.)
                    .px(4.)
                    .radius(6.)
                    .on_press(|s: &mut AppState| {
                        if let Some(ControlModal::Import(f)) = &mut s.control_modal {
                            f.toggle_providers();
                        }
                    })
                    .child(symbol(
                        if form.show_filtered { &DOWN } else { &RIGHT },
                        13.,
                        ui.muted,
                    ))
                    .child(text(name).color(ui.body).font(label_font(12., 540.))),
            ),
        );
    }
    body = body.child(
        row()
            .py(10.)
            .center_y()
            .gap(8.)
            .w_full()
            .child(symbol(&INFO, 14., ui.muted))
            .child(
                hint(ui, tr!(ui, "import.rules"))
                    .min_w(0.)
                    .grow(1.)
                    .flex_basis(0.)
                    .font(label_font(12., 500.)),
            ),
    );
    if cfg!(unix) {
        body = body.child(divider(ui)).child(daemon);
    }
    body
}
