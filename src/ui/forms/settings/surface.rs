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
        .min_h(0.)
        .shrink_by(0.)
        .px(if compact_rail { 6. } else { 10. })
        .py(if ui.panel.short { 8. } else { 12. })
        .gap(4.)
        .radius(CARD_RADIUS)
        .clip_rounded(CARD_RADIUS)
        .fill(ui.panel_bg)
        .border(1., card_border_color(ui));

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
            "logs-tab",
            tr!(ui, "settings.logs"),
            SettingsTab::Logs,
            &FILE_CODE,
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
        let mut item = tooltip::attach_when(
            button(ui, row())
                .key(key)
                .role("tab")
                .checked(active)
                .label(label)
                .w_full()
                .h(34.)
                .px(if compact_rail { 0. } else { 10. })
                .gap(9.)
                .center_y()
                .radius(7.)
                .fill(rune::Color::TRANSPARENT)
                .hover(ui.foreground.alpha(0.055))
                .on_press(move |s: &mut AppState| s.settings_tab(tab)),
            compact_rail,
            label,
        );
        if active {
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
                    .matched("settings-nav-pill")
                    .matched_in_place()
                    .matched_motion(Spring::snappy(0.22, 0.05));
            }
            item = item.child(active_pill);
        }
        item = item.child(
            symbol(icon, icon_size::CONTROL, tone)
                .key(format!("{key}-icon"))
                .shrink_by(0.),
        );
        if compact_rail {
            item = item.center();
        } else {
            item = item.child(
                text(label)
                    .key(format!("{key}-label"))
                    .font(label_font(13., if active { 620. } else { 510. }))
                    .color(if active { ui.foreground } else { ui.muted })
                    .min_w(0.)
                    .grow(1.)
                    .truncate_fade(),
            );
        }
        nav = nav.child(item);
    }
    if !ui.reduce_motion {
        nav = nav
            .transition(
                Transition::asymmetric(
                    Transition::offset(-14., 0.).combined(Transition::opacity()),
                    Transition::offset(-10., 0.).combined(Transition::opacity()),
                )
                .springs(SpringPair::new(
                    Spring::smooth(0.22, 0.0),
                    Spring::smooth(0.09, 0.0),
                )),
            )
            .transition_opacity_motion(
                rune::Curve::tween(0.14, rune::Easing::EASE_OUT),
                rune::Curve::tween(0.08, rune::Easing::EASE_IN),
            );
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
    content_ui.panel.width = (ui.panel.width - CARD_PAD_X * 2. - DOCK_GAP - sidebar_w).max(1.);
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
                SettingsTab::Logs => logs::view(cui, state, form),
                SettingsTab::About | SettingsTab::Servers => unreachable!(),
            };
            let max_width = match form.tab {
                SettingsTab::Appearance => 940.,
                SettingsTab::Help | SettingsTab::Logs => 860.,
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

    let mut pane_wrap = col()
        .key(format!("settings-pane-{:?}", form.tab))
        .w_full()
        .min_h(0.)
        .grow(1.)
        .child(pane);
    if !ui.reduce_motion && state.control_tab_dir == 0 {
        pane_wrap = pane_wrap
            .transition(
                Transition::asymmetric(
                    Transition::offset(0., 6.).combined(Transition::opacity()),
                    Transition::opacity(),
                )
                .springs(SpringPair::new(
                    Spring::smooth(0.18, 0.0),
                    Spring::smooth(0.08, 0.0),
                )),
            )
            .transition_opacity_motion(
                rune::Curve::tween(0.13, rune::Easing::EASE_OUT),
                rune::Curve::tween(0.08, rune::Easing::EASE_IN),
            );
    }

    let mut settings_body = col()
        .key("control-body-settings")
        .w_full()
        .h_full()
        .min_h(0.)
        .grow(1.);
    if let Some(err) = form.error.as_ref() {
        settings_body = settings_body.child(row().w_full().px(24.).pt(8.).child(
            super::super::error_strip::inline_validation(
                cui,
                "field-error",
                err,
                Some("field-error-copy".into()),
            ),
        ));
    }
    settings_body = settings_body.child(pane_wrap);

    let right_pane = super::super::super::switcher::control_primary_card(
        ui,
        false,
        tab_content_transition(ui, state.control_tab_dir, settings_body),
    );

    let stage_row = row()
        .key("control-stage-row")
        .w_full()
        .min_h(0.)
        .grow(1.)
        .child(left_nav(ui, form.tab, compact_rail, sidebar_w))
        .child(
            el().key("settings-rail-gap")
                .w(DOCK_GAP)
                .h_full()
                .shrink_by(0.)
                .transition(Transition::none()),
        )
        .child(right_pane);

    let root = col()
        .key("quick-switcher")
        .w_full()
        .h_full()
        .fill(ui.bg)
        .child(header)
        .child(super::super::super::switcher::control_stage(ui, stage_row));
    full_overlay(ui, state, root)
}
