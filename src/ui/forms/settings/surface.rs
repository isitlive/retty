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

/// Level-2 vertical navigation rail on the left side of Control Mode → Settings,
/// adhering strictly to the Level-1 top tabs / Level-2 left tabs hierarchy.
fn left_nav(ui: &Ui, current: SettingsTab, compact_rail: bool, sidebar_w: f32) -> El {
    let mut nav = col()
        .key("settings-tabs")
        .role("group")
        .label(tr!(ui, "settings.tabs"))
        .w(sidebar_w)
        .h_full()
        .shrink_by(0.)
        .px(if compact_rail { 6. } else { 12. })
        .py(if ui.panel.short { 8. } else { 14. })
        .gap(4.)
        .fill(ui.field_bg.alpha(if ui.dark { 0.42 } else { 0.55 }))
        .border_sides([0., 1., 0., 0.], ui.hairline);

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
            "help-tab",
            tr!(ui, "settings.help"),
            SettingsTab::Help,
            &BOOK_OPEN,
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
            .w_full()
            .h(34.)
            .px(if compact_rail { 0. } else { 10. })
            .gap(9.)
            .center_y()
            .radius(7.)
            .fill(if active {
                ui.accent.alpha(if ui.dark { 0.14 } else { 0.11 })
            } else {
                rune::Color::TRANSPARENT
            })
            .on_press(move |s: &mut AppState| s.settings_tab(tab));
        if compact_rail {
            item = item
                .center()
                .child(symbol(icon, 16., tone).key(format!("{key}-icon")));
        } else {
            item = item
                .child(
                    symbol(icon, 15., tone)
                        .key(format!("{key}-icon"))
                        .shrink_by(0.),
                )
                .child(
                    text(label)
                        .key(format!("{key}-label"))
                        .font(label_font(13., if active { 620. } else { 510. }))
                        .color(if active { ui.accent } else { ui.body })
                        .min_w(0.)
                        .grow(1.)
                        .truncate_fade(),
                );
        }
        nav = nav.child(item);
    }
    nav
}

pub(in crate::ui::forms) fn surface(
    ui: &Ui,
    state: &AppState,
    form: &SettingsForm,
    overlays: &mut Vec<El>,
) -> El {
    let header = super::super::super::switcher::control_header(
        ui,
        state,
        super::super::super::switcher::ControlTab::Settings,
        Vec::new(),
    );
    let compact_rail = ui.panel.width < 680.;
    let sidebar_w = if compact_rail { 50. } else { 196. };
    let mut content_ui = ui.clone();
    content_ui.panel.width = (ui.panel.width - sidebar_w).max(1.);
    let cui = &content_ui;

    let lead = |title, action: El| {
        row()
            .h(40.)
            .w_full()
            .gap(10.)
            .center_y()
            .child(
                text(title)
                    .font(label_font(19., 650.))
                    .color(cui.foreground)
                    .min_w(0.)
                    .grow(1.)
                    .truncate_fade(),
            )
            .child(action)
    };

    let pane = match form.tab {
        SettingsTab::About => about(cui),
        SettingsTab::Servers => super::super::servers::view(cui, state, form),
        _ => {
            let content = match form.tab {
                SettingsTab::Appearance => appearance(cui, state, form, overlays),
                SettingsTab::General => col()
                    .w_full()
                    .gap(12.)
                    .child(
                        row()
                            .gap(8.)
                            .center_y()
                            .w_full()
                            .child(glyph_button(
                                cui,
                                "appearance-back",
                                tr!(cui, "settings.appearance"),
                                &BACK,
                                |s, _| s.settings_tab(SettingsTab::Appearance),
                            ))
                            .child(
                                lead(tr!(cui, "settings.additional"), open_config(cui))
                                    .grow(1.)
                                    .min_w(0.),
                            ),
                    )
                    .child(general(cui, state, form)),
                SettingsTab::Shortcuts => col()
                    .gap(14.)
                    .w_full()
                    .child(lead(tr!(cui, "settings.shortcuts"), reset_shortcuts(cui)))
                    .child(shortcuts(cui, form)),
                SettingsTab::Help => help::view(cui),
                SettingsTab::About | SettingsTab::Servers => unreachable!(),
            };
            let max_width = match form.tab {
                SettingsTab::Appearance => 940.,
                SettingsTab::Help => 860.,
                _ => 780.,
            };
            let margin = ((cui.panel.width - max_width) * 0.5).max(if cui.panel.width < 600. {
                18.
            } else {
                32.
            });
            col()
                .key(format!("settings-scroll-{:?}", form.tab))
                .scroll(rune::ScrollSpec::default())
                .grow(1.)
                .min_h(0.)
                .w_full()
                .px(margin)
                .pt(if cui.panel.short { 12. } else { 28. })
                .pb(32.)
                .child(content)
        }
    };

    let mut right_pane = col()
        .key("settings-content")
        .min_w(0.)
        .grow(1.)
        .h_full()
        .min_h(0.);
    if let Some(err) = form.error.as_ref() {
        right_pane = right_pane.child(
            hint(cui, err.clone())
                .key("field-error")
                .color(cui.warning)
                .px(24.)
                .pt(8.),
        );
    }
    right_pane = right_pane.child(pane);

    let root = col()
        .key("section-settings")
        .w_full()
        .h_full()
        .child(header)
        .child(
            row()
                .key("settings-body")
                .w_full()
                .min_h(0.)
                .grow(1.)
                .child(left_nav(ui, form.tab, compact_rail, sidebar_w))
                .child(right_pane),
        );
    full_overlay(ui, state, root)
}
