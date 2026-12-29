use super::*;

fn about(ui: &Ui) -> El {
    let version = env!("CARGO_PKG_VERSION");
    let foreground = ui.foreground;
    let cursor = c(if ui.dark { 0xac9fff } else { 0x6855c5 });
    let mark = el()
        .key("about-mark")
        .size(48., 48.)
        .inert()
        .shape_with(move |_, _| {
            rune::Shape::new()
                .fill(
                    vec![
                        [3., 10.],
                        [12., 10.],
                        [26., 24.],
                        [12., 38.],
                        [3., 38.],
                        [17., 24.],
                    ],
                    foreground,
                )
                .rect([31.5, 10., 9.5, 28.], cursor)
        });
    col()
        .w_full()
        .min_h(0.)
        .grow(1.)
        .center()
        .gap(12.)
        .pb(48.)
        .child(
            row().center_y().gap(14.).child(mark).child(
                text("Retty")
                    .font(label_font(40., 720.))
                    .color(ui.foreground),
            ),
        )
        .child(
            text(tr!(ui, "settings.tagline"))
                .font(label_font(13., 480.))
                .color(ui.body),
        )
        .child(
            button(ui, row())
                .key("about-version")
                .label(tr!(ui, "settings.copyVersion"))
                .help(tr!(ui, "settings.copyVersion"))
                .role("button")
                .gap(8.)
                .center_y()
                .radius(7.)
                .px(10.)
                .h(30.)
                .on_press(move |s: &mut AppState, tx: &mut Tx| {
                    tx.copy(version.to_owned());
                    s.acknowledge(tr!("tools.copied"));
                })
                .child(
                    text(format!("v{version}"))
                        .font(label_font(12., 500.).mono())
                        .color(ui.muted),
                )
                .child(symbol(&COPY, 13., ui.muted)),
        )
}

pub(in crate::ui::forms) fn header(ui: &Ui, state: &AppState, current: SettingsTab) -> El {
    let chrome = ui.panel.chrome;
    let width = ui.panel.width - chrome.leading - chrome.trailing;
    let compact = width < 680.;
    let mut nav = row()
        .key("settings-tabs")
        .role("group")
        .label(tr!(ui, "settings.tabs"))
        .w_full()
        .h(42.)
        .shrink_by(0.)
        .px(if compact { 12. } else { 26. })
        .gap(if compact { 4. } else { 14. })
        .center_y()
        .border_sides([0., 0., 1., 0.], ui.hairline);
    for (key, label, tab, icon) in [
        (
            "appearance-tab",
            tr!(ui, "settings.appearance"),
            SettingsTab::Appearance,
            &PALETTE,
        ),
        (
            "servers-tab",
            tr!(ui, "settings.servers"),
            SettingsTab::Servers,
            &SERVER,
        ),
        (
            "shortcuts-tab",
            tr!(ui, "settings.shortcuts"),
            SettingsTab::Shortcuts,
            &KEYBOARD,
        ),
        (
            "about-tab",
            tr!(ui, "settings.about"),
            SettingsTab::About,
            &INFO,
        ),
    ] {
        let active =
            current == tab || (current == SettingsTab::General && tab == SettingsTab::Appearance);
        let tone = if active { ui.accent } else { ui.muted };
        let mut item = button(ui, row())
            .key(key)
            .role("tab")
            .checked(active)
            .label(label)
            .help(label)
            .h(30.)
            .px(if compact { 8. } else { 10. })
            .gap(6.)
            .center()
            .radius(7.)
            .min_w(0.)
            .fill(if active {
                ui.accent.alpha(if ui.dark { 0.14 } else { 0.10 })
            } else {
                rune::Color::TRANSPARENT
            })
            .on_press(move |s: &mut AppState| s.settings_tab(tab));
        if !compact || width < 388. {
            item = item.child(symbol(icon, 14., tone).key(format!("{key}-icon")));
        }
        if width >= 388. {
            item = item.child(
                text(label)
                    .key(format!("{key}-label"))
                    .font(label_font(12.5, if active { 630. } else { 520. }))
                    .color(if active { ui.accent } else { ui.body })
                    .min_w(0.)
                    .truncate_fade(),
            );
        }
        nav = nav.child(item);
    }
    col()
        .w_full()
        .shrink_by(0.)
        .child(super::super::super::switcher::control_header(
            ui,
            state,
            super::super::super::switcher::ControlTab::Settings,
            Vec::new(),
        ))
        .child(nav)
}

pub(in crate::ui::forms) fn surface(
    ui: &Ui,
    state: &AppState,
    form: &SettingsForm,
    overlays: &mut Vec<El>,
) -> El {
    let mut root = col()
        .key("section-settings")
        .w_full()
        .h_full()
        .child(header(ui, state, form.tab));
    if let Some(err) = form.error.as_ref() {
        root = root.child(
            hint(ui, err.clone())
                .key("field-error")
                .color(ui.warning)
                .px(24.)
                .pt(8.),
        );
    }
    let lead = |title, action: El| {
        row()
            .h(40.)
            .w_full()
            .gap(10.)
            .center_y()
            .child(
                text(title)
                    .font(label_font(19., 650.))
                    .color(ui.foreground)
                    .min_w(0.)
                    .grow(1.)
                    .truncate_fade(),
            )
            .child(action)
    };
    let content = match form.tab {
        SettingsTab::About => return full_overlay(ui, state, root.child(about(ui))),
        SettingsTab::Appearance => appearance(ui, state, form, overlays),
        SettingsTab::General => col()
            .w_full()
            .gap(12.)
            .child(
                row()
                    .gap(8.)
                    .center_y()
                    .w_full()
                    .child(glyph_button(
                        ui,
                        "appearance-back",
                        tr!(ui, "settings.appearance"),
                        &BACK,
                        |s, _| s.settings_tab(SettingsTab::Appearance),
                    ))
                    .child(
                        lead(tr!(ui, "settings.additional"), open_config(ui))
                            .grow(1.)
                            .min_w(0.),
                    ),
            )
            .child(general(ui, state, form)),
        SettingsTab::Shortcuts => col()
            .gap(14.)
            .w_full()
            .child(lead(tr!(ui, "settings.shortcuts"), reset_shortcuts(ui)))
            .child(shortcuts(ui, form)),
        SettingsTab::Servers => {
            return full_overlay(
                ui,
                state,
                root.child(super::super::servers::view(ui, state, form)),
            );
        }
    };
    let max_width = match form.tab {
        SettingsTab::Appearance => 1024.,
        SettingsTab::Servers => 1080.,
        _ => 816.,
    };
    let margin =
        ((ui.panel.width - max_width) * 0.5).max(if ui.panel.width < 700. { 20. } else { 36. });
    let page = col()
        .key(format!("settings-scroll-{:?}", form.tab))
        .scroll(rune::ScrollSpec::default())
        .grow(1.)
        .min_h(0.)
        .w_full()
        .px(margin)
        .pt(if ui.panel.short { 12. } else { 42. })
        .pb(32.)
        .child(content);
    full_overlay(ui, state, root.child(page))
}
