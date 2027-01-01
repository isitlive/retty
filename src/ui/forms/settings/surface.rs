use super::*;

fn about(ui: &Ui) -> El {
    let version = env!("CARGO_PKG_VERSION");
    let repository = env!("CARGO_PKG_REPOSITORY");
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
        .child(
            button(ui, row())
                .key("about-repository")
                .label(tr!(ui, "settings.openRepository"))
                .help(repository)
                .role("link")
                .gap(7.)
                .center_y()
                .radius(7.)
                .px(10.)
                .h(30.)
                .on_press(move |s: &mut AppState, tx: &mut Tx| {
                    if let Err(error) = tx.open_url(repository) {
                        s.warn(tr!("links.open", error = error));
                    }
                })
                .child(
                    text(tr!(ui, "settings.openRepository"))
                        .font(label_font(12., 500.))
                        .color(ui.muted),
                )
                .child(symbol(&OPEN, 13., ui.muted)),
        )
}

/// Whether the macOS-exclusive System Permissions tab should appear in the Settings nav.
fn show_permissions_tab(state: &AppState) -> bool {
    #[cfg(target_os = "macos")]
    {
        let _ = state;
        true
    }
    #[cfg(all(not(target_os = "macos"), test))]
    {
        state.permissions.core.platform() == crate::core::permissions::PermissionPlatform::MacOs
    }
    #[cfg(all(not(target_os = "macos"), not(test)))]
    {
        let _ = state;
        false
    }
}

/// Level-2 vertical navigation rail on the left side of Control Mode → Settings,
/// adhering strictly to the Level-1 top tabs / Level-2 left tabs hierarchy.
fn left_nav(
    ui: &Ui,
    state: &AppState,
    current: SettingsTab,
    compact_rail: bool,
    sidebar_w: f32,
) -> El {
    let mut nav = col()
        .key("settings-tabs")
        .role("group")
        .label(tr!(ui, "settings.tabs"))
        .w(sidebar_w)
        .h_full()
        .min_h(0.)
        .shrink_by(0.)
        .px(if compact_rail { 6. } else { 10. })
        .py(if ui.panel.short { 6. } else { 12. })
        .gap(if ui.panel.short { 2. } else { 4. })
        .scroll(rune::ScrollSpec::default())
        .scroll_fade(rune::ScrollFade::feather(8.))
        .radius(CARD_RADIUS)
        .clip_rounded(CARD_RADIUS)
        .fill(ui.panel_bg)
        .border(1., card_border_color(ui));

    let mut items: Vec<(
        &'static str,
        &'static str,
        SettingsTab,
        &'static rune::Icon,
        bool,
    )> = vec![
        (
            "appearance-tab",
            tr!(ui, "settings.appearance"),
            SettingsTab::Appearance,
            &PALETTE,
            false,
        ),
        (
            "general-tab",
            tr!(ui, "settings.additional"),
            SettingsTab::General,
            &SLIDERS,
            false,
        ),
        (
            "servers-tab",
            tr!(ui, "settings.servers"),
            SettingsTab::Servers,
            &SERVER,
            false,
        ),
        (
            "shortcuts-tab",
            tr!(ui, "settings.shortcuts"),
            SettingsTab::Shortcuts,
            &KEYBOARD,
            false,
        ),
    ];
    #[cfg(any(target_os = "macos", test))]
    if show_permissions_tab(state) {
        items.push((
            "permissions-tab",
            tr!(ui, "permissions.title"),
            SettingsTab::Permissions,
            &SHIELD_CHECK,
            !state.permissions.core.is_ready(),
        ));
    }
    #[cfg(not(any(target_os = "macos", test)))]
    let _ = show_permissions_tab(state);
    items.extend([
        (
            "help-tab",
            tr!(ui, "settings.help"),
            SettingsTab::Help,
            &BOOK_OPEN,
            false,
        ),
        (
            "logs-tab",
            tr!(ui, "settings.logs"),
            SettingsTab::Logs,
            &FILE_CODE,
            false,
        ),
        (
            "about-tab",
            tr!(ui, "settings.about"),
            SettingsTab::About,
            &INFO,
            false,
        ),
    ]);

    for (key, label, tab, icon, attention) in items {
        let active = current == tab;
        let tone = if active {
            ui.accent
        } else if attention {
            ui.warning
        } else {
            ui.muted
        };
        let mut item = tooltip::attach_when(
            button(ui, row())
                .key(key)
                .role("tab")
                .checked(active)
                .label(label)
                .w_full()
                .h(if ui.panel.short { 32. } else { 34. })
                .shrink_by(0.)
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
            if attention {
                item = item.child(el().size(6., 6.).shrink_by(0.).radius(3.).fill(ui.warning));
            }
        }
        nav = nav.child(item);
    }
    nav.mount_whole().transition(Transition::none())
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
                    .gap(16.)
                    .child(lead(tr!(cui, "settings.additional"), open_config(cui)))
                    .child(general(cui, state, form)),
                SettingsTab::Shortcuts => col()
                    .gap(14.)
                    .w_full()
                    .child(lead(tr!(cui, "settings.shortcuts"), reset_shortcuts(cui)))
                    .child(shortcuts(cui, form)),
                #[cfg(any(target_os = "macos", test))]
                SettingsTab::Permissions => super::super::permissions::settings_view(cui, state),
                SettingsTab::Help => help::view(cui),
                SettingsTab::Logs => logs::view(cui, state, form),
                SettingsTab::About | SettingsTab::Servers => unreachable!(),
            };
            let max_width = match form.tab {
                SettingsTab::Appearance => 940.,
                SettingsTab::Help | SettingsTab::Logs => 860.,
                _ => 800.,
            };
            let margin = ((cui.panel.width - max_width) * 0.5).max(if cui.panel.width < 600. {
                18.
            } else {
                32.
            });
            col()
                .key(format!("settings-scroll-{:?}", form.tab))
                .scroll(rune::ScrollSpec::default())
                .scroll_edge_fade(18.)
                .scroll_margin(22.)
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
    if state.control_tab_dir == 0 {
        pane_wrap = reveal_content(ui, pane_wrap, 0., 4.);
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
        .child(left_nav(ui, state, form.tab, compact_rail, sidebar_w))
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
    full_overlay(ui, root)
}
