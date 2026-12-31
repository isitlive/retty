use super::*;
use crate::appearance::{Accent, Fonts, NERD_FONT, SYSTEM_MONO, SYSTEM_UI, Theme, UI_FONT};
use crate::i18n::Language;
use crate::manage::SettingsTab;
use rune_kit_core::{Combobox, ComboboxOption, Kit};

mod help;
mod logs;
mod surface;
pub(super) use surface::surface;

fn general(ui: &Ui, state: &AppState, form: &SettingsForm) -> El {
    col()
        .w_full()
        .pb(12.)
        .gap(9.)
        .child(section_heading(
            ui,
            "settings-notifications-heading",
            tr!(ui, "settings.groupAlerts"),
        ))
        .child(notify_options_card(ui, form))
        .child(notify_push::card(ui, state, form))
        .child(divider(ui))
        .child(section_heading(
            ui,
            "settings-input-heading",
            tr!(ui, "settings.groupInput"),
        ))
        .child(switch(
            ui,
            "setting-clipboard",
            tr!(ui, "settings.clipboard"),
            tr!(ui, "settings.clipboardHelp"),
            form.allow_clipboard,
            |s, _| {
                if let Panel::Settings(f) = &mut s.panel {
                    f.allow_clipboard = !f.allow_clipboard;
                    s.apply_settings_now();
                }
            },
        ))
        .child(switch(
            ui,
            "setting-copy-on-select",
            tr!(ui, "settings.copyOnSelect"),
            tr!(ui, "settings.copyOnSelectHelp"),
            form.copy_on_select,
            |s, _| {
                if let Panel::Settings(f) = &mut s.panel {
                    f.copy_on_select = !f.copy_on_select;
                    s.apply_settings_now();
                }
            },
        ))
        .child(scroll_lines_row(ui, form))
        .children(cfg!(unix).then_some(switch(
            ui,
            "setting-receive",
            tr!(ui, "settings.receive"),
            tr!(ui, "settings.receiveHelp"),
            form.auto_receive,
            |s, _| {
                if let Panel::Settings(f) = &mut s.panel {
                    f.auto_receive = !f.auto_receive;
                    s.apply_settings_now();
                }
            },
        )))
        .children(cfg!(unix).then_some(download_dir_row(ui, form)))
        .child(divider(ui))
        .child(section_heading(
            ui,
            "settings-terminal-heading",
            tr!(ui, "settings.groupTerminal"),
        ))
        .child(scrollback_row(ui, form))
        .child(switch(
            ui,
            "setting-scroll-on-input",
            tr!(ui, "settings.scrollOnInput"),
            tr!(ui, "settings.scrollOnInputHelp"),
            form.scroll_on_input,
            |s, _| {
                if let Panel::Settings(f) = &mut s.panel {
                    f.scroll_on_input = !f.scroll_on_input;
                    s.apply_settings_now();
                }
            },
        ))
        .child(switch(
            ui,
            "setting-option-meta",
            tr!(ui, "settings.optionAsMeta"),
            tr!(ui, "settings.optionAsMetaHelp"),
            form.option_as_meta,
            |s, _| {
                if let Panel::Settings(f) = &mut s.panel {
                    f.option_as_meta = !f.option_as_meta;
                    s.apply_settings_now();
                }
            },
        ))
        .child(switch(
            ui,
            "setting-link-modifier",
            tr!(ui, "settings.linkModifier"),
            tr!(ui, "settings.linkModifierHelp"),
            form.link_open_with_modifier,
            |s, _| {
                if let Panel::Settings(f) = &mut s.panel {
                    f.link_open_with_modifier = !f.link_open_with_modifier;
                    s.apply_settings_now();
                }
            },
        ))
        .child(word_chars_row(ui, form))
        .child(divider(ui))
        .child(section_heading(
            ui,
            "settings-window-heading",
            tr!(ui, "settings.groupWindow"),
        ))
        .child(switch(
            ui,
            "setting-tray",
            tr!(ui, "settings.showTray"),
            tr!(ui, "settings.showTrayHelp"),
            form.show_tray,
            |s, _| {
                if let Panel::Settings(f) = &mut s.panel {
                    f.show_tray = !f.show_tray;
                    s.apply_settings_now();
                }
            },
        ))
        .child(switch(
            ui,
            "setting-updates",
            tr!(ui, "settings.autoUpdates"),
            tr!(ui, "settings.autoUpdatesHelp"),
            form.auto_check_updates,
            |s, _| {
                if let Panel::Settings(f) = &mut s.panel {
                    f.auto_check_updates = !f.auto_check_updates;
                    s.apply_settings_now();
                }
            },
        ))
        .child(update_card(ui, state))
        .child(permissions_card(ui, state))
}

fn tab_layout_row(ui: &Ui, form: &SettingsForm) -> El {
    use crate::config::TabBarLayout;
    let mut bar = row()
        .key("setting-tab-layout-group")
        .role("radiogroup")
        .label(tr!(ui, "settings.tabLayout"))
        .h(32.)
        .px(2.)
        .gap(2.)
        .shrink_by(0.)
        .center_y()
        .radius(8.)
        .fill(ui.raised)
        .border(1., ui.hairline);
    for (key, label, layout) in [
        (
            "setting-tab-layout-horizontal",
            tr!(ui, "settings.tabLayoutHorizontal"),
            TabBarLayout::Horizontal,
        ),
        (
            "setting-tab-layout-vertical",
            tr!(ui, "settings.tabLayoutVertical"),
            TabBarLayout::Vertical,
        ),
    ] {
        bar = bar.child(compact_pill(
            ui,
            key,
            label,
            form.tab_bar_layout == layout,
            move |f| f.tab_bar_layout = layout,
        ));
    }
    row()
        .key("setting-tab-layout")
        .w_full()
        .center_y()
        .gap(12.)
        .py(4.)
        .help(tr!(ui, "settings.tabLayoutHelp"))
        .child(
            text(tr!(ui, "settings.tabLayout"))
                .min_w(0.)
                .grow(1.)
                .font(label_font(13., 600.))
                .color(ui.foreground)
                .wrap_anywhere(),
        )
        .child(bar)
}

fn download_dir_row(ui: &Ui, form: &SettingsForm) -> El {
    let current = form
        .download_dir
        .as_ref()
        .map(|p| p.to_string_lossy().into_owned());
    let has_dir = current.is_some();
    let display = current.unwrap_or_else(|| tr!(ui, "settings.downloadDirDefault").to_owned());
    let mut actions = row().shrink_by(0.).center_y().gap(6.);
    if has_dir {
        actions = actions.child(
            text_button(
                ui,
                "setting-download-dir-clear",
                tr!(ui, "settings.downloadDirClear"),
                false,
                |s, _| {
                    if let Panel::Settings(f) = &mut s.panel {
                        f.download_dir = None;
                        s.apply_settings_now();
                    }
                },
            )
            .h(28.)
            .px(10.),
        );
    }
    actions = actions.child(
        text_button(
            ui,
            "setting-download-dir-choose",
            tr!(ui, "settings.downloadDirChoose"),
            false,
            |_, tx| {
                let opts = rune::FileDialogOptions {
                    title: tr!("settings.downloadDirChoose").into(),
                    ..Default::default()
                };
                tx.open_folder(opts, |s: &mut AppState, result, _| match result {
                    Ok(Some(path)) => {
                        if let Panel::Settings(f) = &mut s.panel {
                            f.download_dir = Some(path);
                            s.apply_settings_now();
                        }
                    }
                    Ok(None) => {}
                    Err(e) => s.warn(tr!("file.dialogError", error = format_args!("{e:?}"))),
                });
            },
        )
        .h(28.)
        .px(10.),
    );
    col()
        .key("setting-download-dir")
        .w_full()
        .px(12.)
        .py(10.)
        .gap(5.)
        .radius(10.)
        .fill(ui.field_bg)
        .border(1., ui.border)
        .child(
            row()
                .w_full()
                .center_y()
                .gap(8.)
                .child(
                    col()
                        .min_w(0.)
                        .grow(1.)
                        .gap(2.)
                        .child(
                            text(tr!(ui, "settings.downloadDir"))
                                .font(label_font(13., 600.))
                                .color(ui.foreground),
                        )
                        .child(
                            text(display)
                                .font(label_font(12., 450.).mono())
                                .color(ui.muted)
                                .w_full()
                                .truncate_fade(),
                        ),
                )
                .child(actions),
        )
        .child(
            text(tr!(ui, "settings.downloadDirHelp"))
                .font(label_font(12., 450.))
                .color(ui.muted)
                .w_full()
                .wrap_anywhere(),
        )
}

fn notify_options_card(ui: &Ui, form: &SettingsForm) -> El {
    use crate::core::notify::NotifyScope;
    let pill =
        |key: String, label: String, active: bool, action: Box<dyn Fn(&mut SettingsForm)>| {
            button(ui, row())
                .key(key)
                .role("radio")
                .checked(active)
                .label(label.clone())
                .h(26.)
                .px(9.)
                .center_y()
                .radius(6.)
                .fill(if active {
                    ui.accent.alpha(0.16)
                } else {
                    ui.raised
                })
                .border(1., if active { ui.accent } else { ui.border })
                .on_press(move |s: &mut AppState| {
                    if let Panel::Settings(f) = &mut s.panel {
                        action(f);
                        s.apply_settings_now();
                    }
                })
                .child(
                    text(label)
                        .font(label_font(12., if active { 600. } else { 500. }))
                        .color(if active { ui.accent } else { ui.body })
                        .nowrap(),
                )
        };
    let delivery_enabled = form.notify_hud || form.notify_sound;
    let mut delivery_bar = row()
        .key("settings-notify-delivery-group")
        .role("radiogroup")
        .label(tr!(ui, "settings.notifyDelivery"))
        .w_full()
        .h(34.)
        .px(2.)
        .gap(2.)
        .center_y()
        .radius(8.)
        .fill(ui.raised)
        .border(1., ui.hairline);
    for (key, icon, label, hud, sound) in [
        (
            "setting-notify-mode-off",
            &VOLUME_X,
            tr!(ui, "settings.notifyModeOff"),
            false,
            false,
        ),
        (
            "setting-notify-mode-card",
            &CARD_NOTIFY,
            tr!(ui, "settings.notifyModeCard"),
            true,
            false,
        ),
        (
            "setting-notify-mode-sound",
            &VOLUME,
            tr!(ui, "settings.notifyModeSound"),
            false,
            true,
        ),
        (
            "setting-notify-mode-both",
            &BELL,
            tr!(ui, "settings.notifyModeBoth"),
            true,
            true,
        ),
    ] {
        let active = form.notify_hud == hud && form.notify_sound == sound;
        let tone = if active {
            if !hud && !sound {
                ui.foreground
            } else {
                ui.accent
            }
        } else {
            ui.muted
        };
        let mut opt = button(ui, row())
            .key(key)
            .role("radio")
            .checked(active)
            .label(label)
            .h(28.)
            .px(6.)
            .gap(5.)
            .flex_basis(0.)
            .grow(1.)
            .min_w(0.)
            .center()
            .radius(6.)
            .fill(if active {
                if !hud && !sound {
                    ui.field_bg
                } else {
                    ui.accent.alpha(if ui.dark { 0.16 } else { 0.12 })
                }
            } else {
                rune::Color::TRANSPARENT
            })
            .on_press(move |s: &mut AppState| {
                if let Panel::Settings(f) = &mut s.panel {
                    f.notify_hud = hud;
                    f.notify_sound = sound;
                    s.apply_settings_now();
                }
            })
            .child(symbol(icon, 13.5, tone).shrink_by(0.))
            .child(
                text(label)
                    .font(label_font(12., if active { 620. } else { 520. }))
                    .color(if active {
                        if !hud && !sound {
                            ui.foreground
                        } else {
                            ui.accent
                        }
                    } else {
                        ui.body
                    })
                    .nowrap(),
            );
        if active {
            opt = opt.border(
                1.,
                if !hud && !sound {
                    ui.border
                } else {
                    ui.accent.alpha(0.35)
                },
            );
        }
        delivery_bar = delivery_bar.child(opt);
    }

    col()
        .key("settings-notify-options")
        .w_full()
        .px(13.)
        .py(12.)
        .gap(10.)
        .radius(10.)
        .fill(ui.field_bg)
        .border(1., ui.border)
        .child(
            col()
                .w_full()
                .gap(6.)
                .child(
                    row()
                        .w_full()
                        .center_y()
                        .justify_between()
                        .gap(8.)
                        .child(
                            text(tr!(ui, "settings.notifyDelivery"))
                                .font(label_font(13., 620.))
                                .color(ui.foreground),
                        )
                        .child(
                            text_button(
                                ui,
                                "setting-notify-preview",
                                tr!(ui, "settings.notifyPreview"),
                                false,
                                |s, _| s.preview_notification(),
                            )
                            .h(26.)
                            .px(10.)
                            .disabled(!delivery_enabled)
                            .opacity(if delivery_enabled {
                                1.
                            } else {
                                0.45
                            }),
                        ),
                )
                .child(delivery_bar)
                .child(
                    text(tr!(ui, "settings.notifyDeliveryHelp"))
                        .font(label_font(12., 450.))
                        .color(ui.muted)
                        .w_full()
                        .wrap_anywhere(),
                ),
        )
        .child(el().w_full().h(1.).fill(ui.hairline))
        .child(
            col()
                .w_full()
                .gap(6.)
                .opacity(if delivery_enabled { 1. } else { 0.5 })
                .child(
                    text(tr!(ui, "settings.notifyScope"))
                        .font(label_font(13., 600.))
                        .color(ui.foreground),
                )
                .child(
                    row()
                        .w_full()
                        .gap(6.)
                        .center_y()
                        .flex_wrap()
                        .child(pill(
                            "setting-notify-scope-all".into(),
                            tr!(ui, "settings.notifyScopeAll").into(),
                            form.notify_scope == NotifyScope::All,
                            Box::new(|f| f.notify_scope = NotifyScope::All),
                        ))
                        .child(pill(
                            "setting-notify-scope-important".into(),
                            tr!(ui, "settings.notifyScopeImportant").into(),
                            form.notify_scope == NotifyScope::ImportantOnly,
                            Box::new(|f| f.notify_scope = NotifyScope::ImportantOnly),
                        )),
                )
                .child(
                    text(tr!(ui, "settings.notifyScopeHelp"))
                        .font(label_font(12., 450.))
                        .color(ui.muted)
                        .w_full()
                        .wrap_anywhere(),
                ),
        )
        .child(el().w_full().h(1.).fill(ui.hairline))
        .child({
            let active = form.notify_sound && form.notify_scope == NotifyScope::All;
            switch(
                ui,
                "setting-notify-focused-sound",
                tr!(ui, "settings.notifyFocusedSound"),
                tr!(ui, "settings.notifyFocusedSoundHelp"),
                form.notify_focused_sound,
                |s, _| {
                    if let Panel::Settings(f) = &mut s.panel {
                        f.notify_focused_sound = !f.notify_focused_sound;
                        s.apply_settings_now();
                    }
                },
            )
            .opacity(if active { 1. } else { 0.5 })
        })
}

fn update_card(ui: &Ui, state: &AppState) -> El {
    use crate::update::Status;

    let current = tr!(ui, "update.current", version = env!("CARGO_PKG_VERSION"));
    let (detail, detail_color) = match &state.updater.status {
        Status::Idle => (current, ui.muted),
        Status::Checking { .. } => (tr!(ui, "update.checking").into(), ui.muted),
        Status::UpToDate => (
            format!("{current} · {}", tr!(ui, "update.upToDate")),
            ui.muted,
        ),
        Status::Available(update) => (
            tr!(ui, "update.available", version = update.version),
            ui.accent,
        ),
        Status::Installing(_) => (tr!(ui, "update.installing").into(), ui.accent),
        Status::Restarting(version) => (tr!(ui, "update.restarting", version = version), ui.accent),
        Status::Downloaded {
            path, command_hint, ..
        } => {
            let text = command_hint
                .clone()
                .unwrap_or_else(|| tr!(ui, "update.downloaded", path = path.display().to_string()));
            (text, ui.accent)
        }
        Status::Error { message, .. } => (tr!(ui, "update.failed", error = message), ui.warning),
    };

    let mut actions = row().gap(8.).center_y();
    match &state.updater.status {
        Status::Available(update) => {
            if update.asset.is_some() {
                let label = if update.install_mode.can_self_replace() {
                    tr!(ui, "update.install")
                } else {
                    tr!(ui, "update.download")
                };
                actions = actions.child(
                    text_button(ui, "update-install", label, true, |s, _| {
                        s.install_available_update();
                    })
                    .h(30.)
                    .px(12.),
                );
            }
            let url = update.html_url.clone();
            actions = actions.child(
                text_button(
                    ui,
                    "update-release-page",
                    tr!(ui, "update.openRelease"),
                    false,
                    move |s, tx| {
                        if let Err(error) = tx.open_url(&url) {
                            s.warn(tr!("links.open", error = error));
                        }
                    },
                )
                .h(30.)
                .px(10.),
            );
        }
        Status::Downloaded {
            path, command_hint, ..
        } => {
            if let Some(command) = command_hint.clone() {
                actions = actions.child(
                    text_button(
                        ui,
                        "update-copy-command",
                        tr!(ui, "update.copyCommand"),
                        true,
                        move |s, tx| {
                            tx.copy(command.clone());
                            s.acknowledge(tr!("update.copied"));
                        },
                    )
                    .h(30.)
                    .px(12.),
                );
                let folder = path.parent().unwrap_or(path).to_path_buf();
                actions = actions.child(
                    text_button(
                        ui,
                        "update-open-folder",
                        tr!(ui, "update.openFolder"),
                        false,
                        move |s, tx| {
                            if let Err(error) = tx.open_path(&folder) {
                                s.warn(tr!("file.openError", error = format_args!("{error:?}")));
                            }
                        },
                    )
                    .h(30.)
                    .px(10.),
                );
            } else {
                let file = path.clone();
                actions = actions.child(
                    text_button(
                        ui,
                        "update-open-file",
                        tr!(ui, "update.openFile"),
                        true,
                        move |s, tx| {
                            if let Err(error) = tx.open_path(&file) {
                                s.warn(tr!("file.openError", error = format_args!("{error:?}")));
                            }
                        },
                    )
                    .h(30.)
                    .px(12.),
                );
            }
        }
        Status::Checking { .. } | Status::Installing(_) | Status::Restarting(_) => {}
        Status::Idle | Status::UpToDate | Status::Error { .. } => {
            actions = actions.child(
                text_button(
                    ui,
                    "update-check",
                    tr!(ui, "update.check"),
                    false,
                    |s, _| s.check_for_updates(),
                )
                .h(30.)
                .px(12.),
            );
        }
    }

    row()
        .key("update-card")
        .w_full()
        .px(12.)
        .py(11.)
        .gap(12.)
        .center_y()
        .radius(10.)
        .fill(ui.field_bg)
        .border(1., ui.border)
        .child(
            col()
                .grow(1.)
                .min_w(0.)
                .gap(3.)
                .child(
                    text(tr!(ui, "update.title"))
                        .font(label_font(13., 600.))
                        .color(ui.foreground),
                )
                .child(
                    text(detail)
                        .font(label_font(12., 500.))
                        .color(detail_color)
                        .wrap_anywhere(),
                ),
        )
        .child(actions)
}

fn permissions_needs_attention(state: &AppState) -> bool {
    use crate::core::permissions::{PermissionPlatform, PermissionStatus};
    let core = &state.permissions.core;
    match core.platform() {
        PermissionPlatform::MacOs => !core.is_ready(),
        PermissionPlatform::Linux | PermissionPlatform::Windows => core
            .items()
            .into_iter()
            .any(|(_, status)| status == PermissionStatus::Denied),
    }
}

fn permissions_card(ui: &Ui, state: &AppState) -> El {
    let ready = state.permissions.core.is_ready();
    let needs_attention = permissions_needs_attention(state);
    let pending = state.permissions.core.pending_count();
    let (detail, detail_color) = if ready {
        (tr!(ui, "permissions.settingsReady").into(), ui.online)
    } else if needs_attention {
        (
            tr!(ui, "permissions.settingsPending", count = pending),
            ui.warning,
        )
    } else {
        (tr!(ui, "permissions.settingsHint").into(), ui.muted)
    };
    row()
        .key("settings-permissions-card")
        .w_full()
        .px(12.)
        .py(11.)
        .gap(12.)
        .center_y()
        .radius(10.)
        .fill(ui.field_bg)
        .border(1., ui.border)
        .child(
            col()
                .grow(1.)
                .min_w(0.)
                .gap(3.)
                .child(
                    text(tr!(ui, "permissions.title"))
                        .font(label_font(13., 600.))
                        .color(ui.foreground),
                )
                .child(
                    text(detail)
                        .font(label_font(12., 500.))
                        .color(detail_color)
                        .wrap_anywhere(),
                ),
        )
        .child(
            text_button(
                ui,
                "setting-open-permissions",
                tr!(ui, "permissions.openCheck"),
                false,
                |s, _| s.open_permissions(false),
            )
            .h(30.)
            .px(12.),
        )
}

pub(super) fn open_config(ui: &Ui) -> El {
    let label = tr!(ui, "settings.openConfig");
    button(ui, row())
        .key("open-config")
        .label(label)
        .role("button")
        .center_y()
        .gap(7.)
        .px(6.)
        .h(32.)
        .radius(7.)
        .on_press(|s: &mut AppState, tx: &mut Tx| {
            if let Err(error) = tx.open_path(crate::config::config_dir()) {
                s.warn(tr!("file.openError", error = format_args!("{error:?}")));
            }
        })
        .child(symbol(&FOLDER_OPEN, 15., ui.muted))
        .child(text(label).font(label_font(12., 600.)).color(ui.muted))
}

pub(super) fn section_heading(ui: &Ui, key: &'static str, label: &'static str) -> El {
    row()
        .key(key)
        .w_full()
        .h(28.)
        .px(3.)
        .center_y()
        .child(text(label).font(label_font(12.5, 650.)).color(ui.muted))
}

fn interactions(ui: &Ui, state: &AppState, form: &SettingsForm) -> El {
    col()
        .w_full()
        .gap(7.)
        .child(
            text(tr!(ui, "settings.interaction"))
                .key("interaction-title")
                .font(label_font(14., 640.))
                .color(ui.foreground)
                .mb(4.),
        )
        .child(tab_layout_row(ui, form))
        .child(motion(ui, form))
        .child(divider(ui))
        .child(cursor_style_row(ui, form))
        .child(switch(
            ui,
            "setting-cursor-blink",
            tr!(ui, "settings.cursorBlink"),
            tr!(ui, "settings.cursorBlinkHelp"),
            form.cursor_blink,
            |s, _| {
                if let Panel::Settings(f) = &mut s.panel {
                    f.cursor_blink = !f.cursor_blink;
                    s.apply_settings_now();
                }
            },
        ))
        .child(divider(ui))
        .child(switch(
            ui,
            "setting-paste",
            tr!(ui, "settings.paste"),
            tr!(ui, "settings.pasteHelp"),
            form.confirm_paste,
            |s, _| {
                if let Panel::Settings(f) = &mut s.panel {
                    f.confirm_paste = !f.confirm_paste;
                    s.apply_settings_now();
                }
            },
        ))
        .child({
            let needs_attention = permissions_needs_attention(state);
            button(ui, row())
                .key("open-permissions")
                .role("button")
                .label(tr!(ui, "permissions.title"))
                .h(34.)
                .w_full()
                .center_y()
                .radius(6.)
                .gap(8.)
                .px(4.)
                .on_press(|s: &mut AppState| s.open_permissions(false))
                .child(symbol(
                    &SHIELD_CHECK,
                    15.,
                    if needs_attention {
                        ui.warning
                    } else {
                        ui.muted
                    },
                ))
                .child(
                    text(tr!(ui, "permissions.title"))
                        .font(label_font(13., 550.))
                        .color(ui.body)
                        .grow(1.)
                        .min_w(0.)
                        .truncate_fade(),
                )
                .children(needs_attention.then(|| {
                    text(tr!(ui, "permissions.statusPending"))
                        .font(label_font(12., 550.))
                        .color(ui.warning)
                        .nowrap()
                }))
                .child(symbol(&RIGHT, 14., ui.muted))
        })
        .child({
            let mode_label = match (form.notify_hud, form.notify_sound) {
                (true, true) => tr!(ui, "settings.notifyModeBoth"),
                (true, false) => tr!(ui, "settings.notifyModeCard"),
                (false, true) => tr!(ui, "settings.notifyModeSound"),
                (false, false) => tr!(ui, "settings.notifyModeOff"),
            };
            let active = form.notify_hud || form.notify_sound;
            button(ui, row())
                .key("open-notify-settings")
                .role("button")
                .label(tr!(ui, "settings.notifyDelivery"))
                .h(34.)
                .w_full()
                .center_y()
                .radius(6.)
                .gap(8.)
                .px(4.)
                .on_press(|s: &mut AppState| s.settings_tab(SettingsTab::General))
                .child(symbol(
                    &BELL,
                    15.,
                    if active { ui.accent } else { ui.muted },
                ))
                .child(
                    text(tr!(ui, "settings.notifyDelivery"))
                        .font(label_font(13., 550.))
                        .color(ui.body)
                        .grow(1.)
                        .min_w(0.)
                        .truncate_fade(),
                )
                .child(
                    text(mode_label)
                        .font(label_font(12., 550.))
                        .color(if active { ui.accent } else { ui.muted })
                        .nowrap(),
                )
                .child(symbol(&RIGHT, 14., ui.muted))
        })
        .child(
            button(ui, row())
                .key("general-tab")
                .role("button")
                .label(tr!(ui, "settings.additional"))
                .h(34.)
                .w_full()
                .center_y()
                .radius(6.)
                .gap(8.)
                .px(4.)
                .on_press(|s: &mut AppState| s.settings_tab(SettingsTab::General))
                .child(symbol(&SLIDERS, 15., ui.muted))
                .child(
                    text(tr!(ui, "settings.additional"))
                        .font(label_font(13., 550.))
                        .color(ui.body)
                        .grow(1.)
                        .min_w(0.)
                        .truncate_fade(),
                )
                .child(symbol(&RIGHT, 14., ui.muted)),
        )
}

fn motion(ui: &Ui, form: &SettingsForm) -> El {
    switch(
        ui,
        "setting-motion",
        tr!(ui, "settings.motion"),
        tr!(ui, "settings.motionHelp"),
        form.reduce_motion,
        |s, _| {
            if let Panel::Settings(f) = &mut s.panel {
                f.reduce_motion = !f.reduce_motion;
                s.apply_settings_now();
            }
        },
    )
}

pub(super) fn reset(ui: &Ui) -> El {
    let label = tr!(ui, "settings.reset");
    button(ui, row())
        .key("reset-appearance")
        .role("button")
        .label(label)
        .px(5.)
        .h(32.)
        .radius(6.)
        .center_y()
        .on_press(|s: &mut AppState| {
            if let Panel::Settings(f) = &mut s.panel {
                f.appearance.theme = Theme::default();
                f.appearance.accent = Accent::default();
                f.appearance.fonts = Fonts::default();
                f.fields[0] = TextEdit::new(crate::config::DEFAULT_FONT_SIZE.to_string());
                f.line_height = TextEdit::new(format!("{:.2}", crate::config::DEFAULT_LINE_HEIGHT));
                f.last_text_fields[0] = f.fields[0].text.clone();
                f.last_text_fields[4] = f.line_height.text.clone();
                f.cursor_shape = crate::config::TerminalCursorShape::default();
                f.cursor_blink = true;
                s.apply_settings_now();
            }
        })
        .child(text(label).font(label_font(12., 600.)).color(ui.muted))
}

fn setting(ui: &Ui, label: &str, control: El) -> El {
    row()
        .w_full()
        .h(50.)
        .gap(12.)
        .center_y()
        .child(
            text(label.to_owned())
                .min_w(0.)
                .grow(1.)
                .truncate_fade()
                .font(label_font(13., 600.))
                .color(ui.foreground),
        )
        .child(control)
}

fn swatches(ui: &Ui, form: &SettingsForm) -> El {
    let mut choices = row().gap(6.).center_y();
    for accent in Accent::ALL {
        let (key, name) = match accent {
            Accent::Blue => ("accent-blue", tr!(ui, "accent.blue")),
            Accent::Violet => ("accent-violet", tr!(ui, "accent.violet")),
            Accent::Teal => ("accent-teal", tr!(ui, "accent.teal")),
            Accent::Amber => ("accent-amber", tr!(ui, "accent.amber")),
            Accent::Coral => ("accent-coral", tr!(ui, "accent.coral")),
            Accent::Pink => ("accent-pink", tr!(ui, "accent.pink")),
        };
        let selected = form.appearance.accent == accent;
        let shade = c(accent.color(ui.dark));
        let mut swatch = row().size(20., 20.).center().fill(shade).radius(10.);
        if selected {
            swatch = swatch.child(symbol(&CHECK, 15.0, ui.bg));
        }
        choices = choices.child(
            button(ui, row())
                .key(key)
                .role("button")
                .label(name)
                .help(name)
                .checked(selected)
                .size(28., 28.)
                .radius(14.)
                .center()
                .border(
                    1.5,
                    if selected {
                        shade
                    } else {
                        rune::Color::TRANSPARENT
                    },
                )
                .on_press(move |s: &mut AppState| {
                    if let Panel::Settings(f) = &mut s.panel {
                        f.appearance.accent = accent;
                        s.apply_settings_now();
                    }
                })
                .child(swatch),
        );
    }
    choices
}

fn font_picker(
    ui: &Ui,
    state: &AppState,
    form: &SettingsForm,
    terminal: bool,
    overlays: &mut Vec<El>,
) -> El {
    let fonts = &form.appearance.fonts;
    let (key, label, default, value) = if terminal {
        (
            "terminal-family",
            tr!(ui, "settings.terminalFont"),
            "JetBrains Mono Nerd",
            fonts.terminal.as_deref(),
        )
    } else {
        (
            "interface-family",
            tr!(ui, "settings.interfaceFont"),
            UI_FONT,
            fonts.interface.as_deref(),
        )
    };
    let index = usize::from(terminal);
    let picker = &state.font_pickers[index];
    const DEFAULT: &str = "";
    let current = value.unwrap_or(DEFAULT);
    let system = tr!(ui, "font.systemMono");
    let mut options = vec![ComboboxOption::new(DEFAULT, default)];
    if terminal {
        options.push(ComboboxOption::new(SYSTEM_MONO, system));
    } else {
        options.push(ComboboxOption::new(SYSTEM_UI, tr!(ui, "font.system")));
    }
    let families = state.font_catalog.families;
    if picker.is_open()
        && let Some(families) = families
    {
        for family in families {
            if terminal && (!family.monospace() || family.name() == NERD_FONT)
                || !terminal && family.name() == UI_FONT
            {
                continue;
            }
            options.push(ComboboxOption::new(family.name(), family.name()));
        }
    }
    if !options.iter().any(|opt| opt.id == current) {
        let name = if families.is_some_and(|list| !list.iter().any(|f| f.name() == current)) {
            tr!(ui, "font.missing", name = current)
        } else {
            current.to_owned()
        };
        options.push(ComboboxOption::new(current, name));
    }
    let kit = kit(ui);
    let width = if terminal {
        if ui.panel.width < 580. { 151. } else { 174. }
    } else if value.is_some() {
        184.
    } else {
        106.
    };
    Combobox::new(key, picker, &options, move |s: &mut AppState| {
        &mut s.font_pickers[index]
    })
    .label(label)
    .current(Some(current))
    .placeholder(default)
    .search_placeholder(tr!(ui, "font.search"))
    .search_label(tr!(ui, "font.search"))
    .empty_message(if state.font_catalog.loading() {
        tr!(ui, "font.loading")
    } else {
        tr!(ui, "font.empty")
    })
    .width(width)
    .menu_width(300.)
    .surface_fill(ui.panel_bg)
    .max_height(204.0)
    .on_choose(move |s, id, _| {
        if let Panel::Settings(f) = &mut s.panel {
            let chosen = (id != DEFAULT).then(|| id.to_owned());
            if terminal {
                f.appearance.fonts.terminal = chosen;
            } else {
                f.appearance.fonts.interface = chosen;
            }
            s.apply_settings_now();
        }
    })
    .build(&kit, overlays)
}

fn preview(ui: &Ui, form: &SettingsForm) -> El {
    let size = form.fields[0]
        .text
        .trim()
        .parse::<f32>()
        .ok()
        .filter(|v| (8.0..=32.0).contains(v))
        .unwrap_or(crate::config::DEFAULT_FONT_SIZE);
    let line_height = form
        .line_height
        .text
        .trim()
        .parse::<f32>()
        .ok()
        .filter(|v| {
            v.is_finite()
                && (crate::config::MIN_LINE_HEIGHT..=crate::config::MAX_LINE_HEIGHT).contains(v)
        })
        .unwrap_or(crate::config::DEFAULT_LINE_HEIGHT);
    let style = super::super::grid_font_with_line_height(size, line_height);
    let sample = |value: &'static str, color| {
        text(value)
            .font(style)
            .color(color)
            .nowrap()
            .min_w(0.)
            .truncate_fade()
    };
    let mut panel = col()
        .key("font-preview")
        .w_full()
        .h(194.)
        .clip_rounded(10.)
        .fill(c(ui.terminal.background))
        .border(1., ui.border)
        .radius(10.)
        .gap(7.)
        .px(15.)
        .py(10.);
    panel = panel.child(
        row()
            .w_full()
            .h(29.)
            .gap(14.)
            .center_y()
            .child(symbol(&GRID, 14., ui.muted))
            .child(
                row()
                    .gap(7.)
                    .px(10.)
                    .h(27.)
                    .center_y()
                    .radius(6.)
                    .fill(ui.foreground.alpha(0.08))
                    .child(symbol(&CHECK_CIRCLE, 13., ui.online))
                    .child(
                        text("build")
                            .font(label_font(12.5, 550.))
                            .color(ui.foreground),
                    ),
            )
            .child(symbol(&ACTIVITY, 14., c(Accent::Blue.color(ui.dark))))
            .child(text("docs").font(label_font(12., 520.)).color(ui.body))
            .child(el().grow(1.))
            .child(symbol(&PLUS, 15., ui.muted)),
    );
    let mut lines = col().grow(1.).min_h(0.).center_y().w_full().child(
        row()
            .w_full()
            .child(sample("~/dev/retty ", c(Accent::Blue.color(ui.dark))))
            .child(sample(" main", ui.accent)),
    );
    if size <= 20. {
        lines = lines
            .child(
                row()
                    .w_full()
                    .child(sample("❯ ", ui.online))
                    .child(sample("cargo test", ui.foreground)),
            )
            .child(
                row()
                    .w_full()
                    .child(sample("✓ ", ui.online))
                    .child(sample(tr!(ui, "settings.passed"), ui.body))
                    .child(sample("    0.31s", ui.muted)),
            )
            .child(el().h(8.));
    }
    panel.child(
        lines.child(
            row()
                .center_y()
                .w_full()
                .child(sample("❯ ", ui.online))
                .child(sample("Aa 0O1l → ", ui.foreground))
                .child(match form.cursor_shape {
                    crate::config::TerminalCursorShape::Block => el()
                        .key("preview-cursor")
                        .size(size * 0.56, size * 1.14)
                        .radius(1.)
                        .fill(ui.accent),
                    crate::config::TerminalCursorShape::Bar => el()
                        .key("preview-cursor")
                        .size(2.0, size * 1.14)
                        .radius(1.)
                        .fill(ui.accent),
                    crate::config::TerminalCursorShape::Underline => {
                        col().size(size * 0.56, size * 1.14).justify_end().child(
                            el().key("preview-cursor")
                                .w_full()
                                .h(2.0)
                                .radius(1.)
                                .fill(ui.accent),
                        )
                    }
                }),
        ),
    )
}

pub(super) fn reset_shortcuts(ui: &Ui) -> El {
    let label = tr!(ui, "shortcuts.resetAll");
    button(ui, row())
        .key("reset-shortcuts")
        .role("button")
        .label(label)
        .px(5.)
        .h(32.)
        .radius(6.)
        .center_y()
        .on_press(|s: &mut AppState| s.reset_all_shortcuts())
        .child(text(label).font(label_font(12., 600.)).color(ui.muted))
}

fn shortcut_group_card(
    ui: &Ui,
    key: impl Into<String>,
    title: &'static str,
    icon: &'static rune::Icon,
    rows: Vec<El>,
) -> El {
    let mut card = col()
        .w_full()
        .radius(10.)
        .clip_rounded(10.)
        .fill(ui.field_bg)
        .border(1., ui.border);
    for (idx, row_el) in rows.into_iter().enumerate() {
        if idx > 0 {
            card = card.child(el().w_full().h(1.).fill(ui.hairline));
        }
        card = card.child(row_el);
    }
    col()
        .key(key.into())
        .w_full()
        .gap(7.)
        .child(
            row()
                .w_full()
                .h(24.)
                .pl(2.)
                .gap(7.)
                .center_y()
                .child(symbol(icon, 14., ui.accent).shrink_by(0.))
                .child(text(title).font(label_font(13., 620.)).color(ui.foreground)),
        )
        .child(card)
}

fn shortcuts(ui: &Ui, form: &SettingsForm) -> El {
    use crate::shortcuts::{ShortcutAction, ShortcutGroup, effective_binding, is_customized};

    let mut list = col().w_full().pb(16.).gap(16.).child(
        text(tr!(ui, "shortcuts.hint"))
            .font(label_font(12., 450.))
            .color(ui.muted)
            .w_full()
            .wrap_anywhere(),
    );
    if let Some(error) = &form.shortcut_error {
        list = list.child(
            row()
                .key("shortcut-error")
                .w_full()
                .px(10.)
                .py(7.)
                .gap(7.)
                .center_y()
                .radius(8.)
                .fill(ui.warning.alpha(0.12))
                .border(1., ui.warning.alpha(0.35))
                .child(symbol(&ALERT, 14., ui.warning))
                .child(
                    text(error.clone())
                        .font(label_font(12., 550.))
                        .color(ui.warning)
                        .min_w(0.)
                        .grow(1.)
                        .wrap_anywhere(),
                ),
        );
    }

    for &group in ShortcutGroup::all() {
        let (group_key, group_title, group_icon) = match group {
            ShortcutGroup::Terminal => (
                "shortcuts-group-terminal",
                tr!(ui, "shortcuts.groupTerminal"),
                &SPLIT,
            ),
            ShortcutGroup::Navigation => (
                "shortcuts-group-navigation",
                tr!(ui, "shortcuts.groupNavigation"),
                &GRID,
            ),
            ShortcutGroup::Search => (
                "shortcuts-group-search",
                tr!(ui, "shortcuts.groupSearch"),
                &FIND,
            ),
            ShortcutGroup::View => (
                "shortcuts-group-view",
                tr!(ui, "shortcuts.groupView"),
                &SLIDERS,
            ),
        };
        let mut rows = Vec::new();
        for &action in ShortcutAction::visible()
            .iter()
            .filter(|a| a.group() == group)
        {
            let label = action.label(ui.messages);
            let id = action.id();
            let recording = form.recording_shortcut == Some(action);
            let customized = is_customized(&form.shortcuts, action);
            let binding_text = if recording {
                tr!(ui, "shortcuts.recording").to_owned()
            } else {
                effective_binding(&form.shortcuts, action).display()
            };
            let pill = button(ui, row())
                .key(format!("shortcut-bind-{id}"))
                .role("button")
                .label(format!("{label}: {binding_text}"))
                .h(26.)
                .px(10.)
                .center_y()
                .radius(6.)
                .fill(if recording {
                    ui.accent.alpha(0.18)
                } else if customized {
                    ui.raised
                } else {
                    ui.panel_bg
                })
                .border(
                    1.,
                    if recording {
                        ui.accent
                    } else if customized {
                        ui.accent.alpha(0.45)
                    } else {
                        ui.border
                    },
                )
                .on_press(move |s: &mut AppState| s.start_shortcut_record(action))
                .child(
                    text(binding_text)
                        .font(if recording {
                            label_font(12., 600.)
                        } else {
                            type_::MONO_CAPTION
                        })
                        .color(if recording {
                            ui.accent
                        } else if customized {
                            ui.foreground
                        } else {
                            ui.muted
                        })
                        .nowrap(),
                );
            let mut line = row()
                .key(format!("shortcut-row-{id}"))
                .w_full()
                .h(40.0)
                .px(14.)
                .gap(8.)
                .center_y()
                .child(
                    text(label)
                        .font(field_font())
                        .color(ui.foreground)
                        .min_w(0.)
                        .grow(1.)
                        .truncate_fade(),
                )
                .child(pill);
            if customized {
                line = line.child(
                    glyph_button(
                        ui,
                        format!("shortcut-reset-{id}"),
                        tr!(ui, "shortcuts.reset"),
                        &ROTATE_CCW,
                        move |s, _| s.reset_shortcut(action),
                    )
                    .size(24., 24.),
                );
            }
            rows.push(line);
        }
        if !rows.is_empty() {
            list = list.child(shortcut_group_card(
                ui,
                group_key,
                group_title,
                group_icon,
                rows,
            ));
        }
    }

    let fixed_rows: Vec<El> = [
        (tr!(ui, "keys.focus"), "⇧ ⌘ ← ↑ ↓ →", "Ctrl Shift ← ↑ ↓ →"),
        (
            tr!(ui, "keys.resize"),
            "⇧ ⌥ ⌘ ← ↑ ↓ →",
            "Ctrl Shift Alt ← ↑ ↓ →",
        ),
        (tr!(ui, "shortcuts.tabsJump"), "⌘ 1–9", "Ctrl Shift 1–9"),
    ]
    .into_iter()
    .map(|(label, mac, linux)| {
        row()
            .w_full()
            .h(38.0)
            .px(14.)
            .center_y()
            .child(text(label).font(field_font()).color(ui.body))
            .child(el().grow(1.0))
            .child(
                row()
                    .h(24.)
                    .px(8.)
                    .center_y()
                    .radius(6.)
                    .fill(ui.panel_bg)
                    .border(1., ui.hairline)
                    .child(
                        text(if cfg!(target_os = "macos") {
                            mac
                        } else {
                            linux
                        })
                        .font(type_::MONO_CAPTION)
                        .color(ui.muted),
                    ),
            )
    })
    .collect();

    list.child(shortcut_group_card(
        ui,
        "shortcuts-fixed-heading",
        tr!(ui, "shortcuts.reference"),
        &KEYBOARD,
        fixed_rows,
    ))
}

fn kit(ui: &Ui) -> Kit {
    super::super::ui_kit(ui)
}

struct StepperSpec<'a> {
    down_key: &'static str,
    down_label: &'static str,
    up_key: &'static str,
    up_label: &'static str,
    field: &'a TextEdit,
    field_key: &'static str,
    field_label: &'static str,
    field_index: usize,
    field_width: f32,
}

fn stepper_box(
    ui: &Ui,
    spec: StepperSpec<'_>,
    on_step: impl Fn(&mut SettingsForm, i32) + Clone + 'static,
) -> El {
    let step = |delta: i32, key: &'static str, label: &'static str, icon: &'static rune::Icon| {
        let on_step = on_step.clone();
        glyph_button(ui, key, label, icon, move |s, _| {
            if let Panel::Settings(f) = &mut s.panel {
                on_step(f, delta);
                f.error = None;
                s.apply_settings_now();
            }
        })
        .size(27., 28.)
    };
    let field_index = spec.field_index;
    let input = text_input(spec.field, label_font(12., 600.))
        .key(spec.field_key)
        .label(spec.field_label)
        .single_line()
        .w(spec.field_width)
        .h(30.)
        .px(8.)
        .py(6.)
        .color(ui.foreground)
        .on_edit(move |s: &mut AppState| s.form_field(field_index))
        .on_escape(|s: &mut AppState, _: &mut Tx| s.dismiss_panel());
    row()
        .h(32.)
        .shrink_by(0.)
        .center_y()
        .gap(1.)
        .radius(8.)
        .fill(ui.raised)
        .border(1., ui.foreground.alpha(0.10))
        .child(step(-1, spec.down_key, spec.down_label, &MINUS))
        .child(input)
        .child(step(1, spec.up_key, spec.up_label, &PLUS))
}

fn labeled_control_row(
    ui: &Ui,
    key: &'static str,
    title: &'static str,
    help: &'static str,
    control: El,
) -> El {
    row()
        .key(key)
        .w_full()
        .center_y()
        .gap(20.0)
        .py(4.0)
        .child(
            col()
                .grow(1.0)
                .min_w(0.0)
                .gap(3.0)
                .child(
                    text(title)
                        .font(label_font(13., 600.))
                        .color(ui.foreground)
                        .w_full()
                        .wrap_anywhere(),
                )
                .child(
                    text(help)
                        .font(label_font(12., 450.))
                        .color(ui.muted)
                        .w_full()
                        .wrap_anywhere(),
                ),
        )
        .child(control)
}

fn compact_pill<F>(ui: &Ui, key: &'static str, label: &'static str, active: bool, on_press: F) -> El
where
    F: Fn(&mut SettingsForm) + 'static,
{
    let mut btn = button(ui, row())
        .key(key)
        .role("radio")
        .checked(active)
        .label(label)
        .h(26.)
        .px(9.)
        .flex_basis(0.)
        .grow(1.)
        .min_w(0.)
        .center()
        .radius(6.)
        .fill(if active {
            ui.accent.alpha(if ui.dark { 0.16 } else { 0.12 })
        } else {
            rune::Color::TRANSPARENT
        })
        .on_press(move |s: &mut AppState| {
            if let Panel::Settings(f) = &mut s.panel {
                on_press(f);
                s.apply_settings_now();
            }
        })
        .child(
            text(label)
                .font(label_font(12., if active { 620. } else { 520. }))
                .color(if active { ui.accent } else { ui.body })
                .nowrap(),
        );
    if active {
        btn = btn.border(1., ui.accent.alpha(0.35));
    }
    btn
}

fn cursor_style_row(ui: &Ui, form: &SettingsForm) -> El {
    use crate::config::TerminalCursorShape;
    let mut bar = row()
        .key("setting-cursor-style-group")
        .role("radiogroup")
        .label(tr!(ui, "settings.cursorStyle"))
        .h(32.)
        .px(2.)
        .gap(2.)
        .shrink_by(0.)
        .center_y()
        .radius(8.)
        .fill(ui.raised)
        .border(1., ui.hairline);
    for (key, label, shape) in [
        (
            "setting-cursor-block",
            tr!(ui, "settings.cursorBlock"),
            TerminalCursorShape::Block,
        ),
        (
            "setting-cursor-bar",
            tr!(ui, "settings.cursorBar"),
            TerminalCursorShape::Bar,
        ),
        (
            "setting-cursor-underline",
            tr!(ui, "settings.cursorUnderline"),
            TerminalCursorShape::Underline,
        ),
    ] {
        bar = bar.child(compact_pill(
            ui,
            key,
            label,
            form.cursor_shape == shape,
            move |f| f.cursor_shape = shape,
        ));
    }
    row()
        .key("setting-cursor-style")
        .w_full()
        .center_y()
        .gap(12.)
        .py(4.)
        .child(
            text(tr!(ui, "settings.cursorStyle"))
                .min_w(0.)
                .grow(1.)
                .font(label_font(13., 600.))
                .color(ui.foreground)
                .wrap_anywhere(),
        )
        .child(bar)
}

fn scroll_lines_row(ui: &Ui, form: &SettingsForm) -> El {
    let stepper = stepper_box(
        ui,
        StepperSpec {
            down_key: "scroll-lines-down",
            down_label: tr!(ui, "settings.scrollLinesDown"),
            up_key: "scroll-lines-up",
            up_label: tr!(ui, "settings.scrollLinesUp"),
            field: &form.scroll_lines,
            field_key: "form-field-3",
            field_label: tr!(ui, "settings.scrollLinesHint"),
            field_index: 3,
            field_width: 35.,
        },
        |f, delta| {
            let n = f
                .scroll_lines
                .text
                .trim()
                .parse::<i32>()
                .unwrap_or(crate::config::DEFAULT_SCROLL_LINES as i32);
            let next = n.saturating_add(delta).clamp(
                crate::config::MIN_SCROLL_LINES as i32,
                crate::config::MAX_SCROLL_LINES as i32,
            );
            f.scroll_lines = TextEdit::new(next.to_string());
            f.last_text_fields[3] = f.scroll_lines.text.clone();
        },
    );
    labeled_control_row(
        ui,
        "setting-scroll-lines",
        tr!(ui, "settings.scrollLines"),
        tr!(ui, "settings.scrollLinesHelp"),
        stepper,
    )
}

fn scrollback_row(ui: &Ui, form: &SettingsForm) -> El {
    let stepper = stepper_box(
        ui,
        StepperSpec {
            down_key: "scrollback-down",
            down_label: tr!(ui, "settings.scrollbackDown"),
            up_key: "scrollback-up",
            up_label: tr!(ui, "settings.scrollbackUp"),
            field: &form.scrollback_lines,
            field_key: "form-field-5",
            field_label: tr!(ui, "settings.scrollbackHint"),
            field_index: 5,
            field_width: 64.,
        },
        |f, delta| {
            let step = delta * 1000;
            let n = f
                .scrollback_lines
                .text
                .trim()
                .parse::<i32>()
                .unwrap_or(crate::config::DEFAULT_SCROLLBACK_LINES as i32);
            let next = n.saturating_add(step).clamp(
                crate::config::MIN_SCROLLBACK_LINES as i32,
                crate::config::MAX_SCROLLBACK_LINES as i32,
            );
            f.scrollback_lines = TextEdit::new(next.to_string());
            f.last_text_fields[5] = f.scrollback_lines.text.clone();
        },
    );
    labeled_control_row(
        ui,
        "setting-scrollback-lines",
        tr!(ui, "settings.scrollback"),
        tr!(ui, "settings.scrollbackHelp"),
        stepper,
    )
}

fn word_chars_row(ui: &Ui, form: &SettingsForm) -> El {
    let input = text_input(&form.word_chars, label_font(12., 500.).mono())
        .key("form-field-6")
        .label(tr!(ui, "settings.wordCharsHint"))
        .single_line()
        .w(142.)
        .h(30.)
        .px(8.)
        .py(6.)
        .color(ui.foreground)
        .on_edit(|s: &mut AppState| s.form_field(6))
        .on_escape(|s: &mut AppState, _: &mut Tx| s.dismiss_panel());
    let mut controls = row().shrink_by(0.).center_y().gap(4.).child(
        row()
            .h(32.)
            .center_y()
            .radius(8.)
            .fill(ui.raised)
            .border(1., ui.foreground.alpha(0.10))
            .child(input),
    );
    if form.word_chars.text != crate::config::DEFAULT_WORD_CHARS {
        controls = controls.child(
            glyph_button(
                ui,
                "word-chars-reset",
                tr!(ui, "settings.wordCharsReset"),
                &ROTATE_CCW,
                |s, _| {
                    if let Panel::Settings(f) = &mut s.panel {
                        f.word_chars = TextEdit::new(crate::config::DEFAULT_WORD_CHARS);
                        f.last_text_fields[6] = f.word_chars.text.clone();
                        f.error = None;
                        s.apply_settings_now();
                    }
                },
            )
            .size(28., 28.),
        );
    }
    labeled_control_row(
        ui,
        "setting-word-chars",
        tr!(ui, "settings.wordChars"),
        tr!(ui, "settings.wordCharsHelp"),
        controls,
    )
}

fn appearance(ui: &Ui, state: &AppState, form: &SettingsForm, overlays: &mut Vec<El>) -> El {
    use rune_kit_core::{Select, SelectOption};
    let selected = match form.appearance.language {
        Language::Chinese => "zh-CN",
        Language::English => "en",
        Language::System => "system",
    };
    let language = Select::options(
        "language",
        [
            SelectOption::new("system", tr!(ui, "settings.system")),
            SelectOption::new("zh-CN", Language::Chinese.messages().info().label()),
            SelectOption::new("en", Language::English.messages().info().label()),
        ],
    )
    .label(tr!(ui, "settings.language"))
    .current(Some(selected))
    .width(112.)
    .menu_width(158.)
    .open_state(&state.language_picker, |s: &mut AppState| {
        &mut s.language_picker
    })
    .on_choose(|s: &mut AppState, id, _| {
        if let Panel::Settings(form) = &mut s.panel {
            form.appearance.language = match id {
                "zh-CN" => Language::Chinese,
                "en" => Language::English,
                _ => Language::System,
            };
            form.error = None;
            s.apply_settings_now();
        }
    })
    .build(&kit(ui), overlays);
    let size = stepper_box(
        ui,
        StepperSpec {
            down_key: "size-down",
            down_label: tr!(ui, "settings.smaller"),
            up_key: "size-up",
            up_label: tr!(ui, "settings.larger"),
            field: &form.fields[0],
            field_key: "form-field-0",
            field_label: tr!(ui, "settings.sizeHint"),
            field_index: 0,
            field_width: 35.,
        },
        |f, delta| {
            let n = f.fields[0]
                .text
                .trim()
                .parse::<f32>()
                .unwrap_or(crate::config::DEFAULT_FONT_SIZE);
            f.fields[0] = TextEdit::new(
                (n.round() as i32)
                    .saturating_add(delta)
                    .clamp(8, 32)
                    .to_string(),
            );
            f.last_text_fields[0] = f.fields[0].text.clone();
        },
    );
    let line_height = stepper_box(
        ui,
        StepperSpec {
            down_key: "line-height-down",
            down_label: tr!(ui, "settings.lineHeightDown"),
            up_key: "line-height-up",
            up_label: tr!(ui, "settings.lineHeightUp"),
            field: &form.line_height,
            field_key: "form-field-4",
            field_label: tr!(ui, "settings.lineHeightHint"),
            field_index: 4,
            field_width: 46.,
        },
        |f, delta| {
            let current = f
                .line_height
                .text
                .trim()
                .parse::<f32>()
                .unwrap_or(crate::config::DEFAULT_LINE_HEIGHT);
            let next = (current + delta as f32 * 0.05).clamp(
                crate::config::MIN_LINE_HEIGHT,
                crate::config::MAX_LINE_HEIGHT,
            );
            f.line_height = TextEdit::new(format!("{next:.2}"));
            f.last_text_fields[4] = f.line_height.text.clone();
        },
    );
    let heading = |title: &'static str| {
        text(title)
            .font(label_font(14., 640.))
            .color(ui.foreground)
            .min_w(0.)
            .truncate_fade()
    };
    let fonts = col()
        .key("appearance-fonts")
        .w_full()
        .gap(1.)
        .child(heading(tr!(ui, "settings.fonts")).mb(10.))
        .child(setting(
            ui,
            tr!(ui, "settings.terminalFont"),
            font_picker(ui, state, form, true, overlays),
        ))
        .child(divider(ui))
        .child(setting(ui, tr!(ui, "settings.textSize"), size))
        .child(divider(ui))
        .child(setting(ui, tr!(ui, "settings.lineHeight"), line_height))
        .child(divider(ui))
        .child(setting(
            ui,
            tr!(ui, "settings.interfaceFont"),
            font_picker(ui, state, form, false, overlays),
        ))
        .child(divider(ui))
        .child(setting(ui, tr!(ui, "settings.language"), language));
    let palette = col()
        .key("appearance-palette")
        .gap(9.)
        .w_full()
        .child(themes(ui, form))
        .child(setting(ui, tr!(ui, "settings.accent"), swatches(ui, form)));
    let sample = col()
        .key("appearance-sample")
        .w_full()
        .gap(10.)
        .child(
            row()
                .center_y()
                .w_full()
                .child(heading(tr!(ui, "settings.previewTitle")))
                .child(el().grow(1.))
                .child(reset(ui)),
        )
        .child(preview(ui, form));
    let behavior = interactions(ui, state, form).key("appearance-interactions");
    if ui.panel.width >= 880. {
        let half = |content: El| content.flex_basis(0.).min_w(0.).grow(1.);
        let pair = |a, b| {
            row()
                .w_full()
                .gap(if ui.panel.width >= 1080. { 64. } else { 32. })
                .child(half(a))
                .child(half(b))
        };
        col()
            .w_full()
            .gap(43.)
            .child(pair(palette, sample).key("appearance-preview-row"))
            .child(pair(fonts, behavior).key("appearance-behavior-row"))
    } else if ui.panel.short {
        col()
            .w_full()
            .gap(24.)
            .child(fonts)
            .child(palette)
            .child(sample)
            .child(behavior)
    } else {
        col()
            .w_full()
            .gap(24.)
            .child(palette)
            .child(fonts)
            .child(sample)
            .child(behavior)
    }
}

fn themes(ui: &Ui, form: &SettingsForm) -> El {
    let system = form.appearance.theme == Theme::System;
    let toggle = button(ui, row())
        .key("theme-system")
        .role("switch")
        .checked(system)
        .label(tr!(ui, "settings.systemTheme"))
        .radius(8.)
        .gap(12.)
        .center_y()
        .h(30.)
        .on_press(move |s: &mut AppState| {
            if let Panel::Settings(f) = &mut s.panel {
                f.appearance.theme = if system { Theme::Dark } else { Theme::System };
                s.apply_settings_now();
            }
        })
        .child(
            text(tr!(ui, "settings.systemTheme"))
                .font(label_font(12., 500.))
                .color(ui.muted),
        )
        .child(
            el().size(34., 20.)
                .radius(10.)
                .fill(if system { ui.accent } else { ui.track })
                .child(
                    el().key("theme-knob")
                        .size(14., 14.)
                        .mt(3.)
                        .ml(if system { 17. } else { 3. })
                        .radius(7.)
                        .fill(if ui.dark { c(0xe6e8ef) } else { c(0xffffff) }),
                ),
        );
    let mut cards = row().w_full().gap(8.);
    for (key, name, theme, colors) in [
        (
            "theme-dark",
            tr!(ui, "theme.dark"),
            Theme::Dark,
            [0x1b1e26, 0x14161c, 0xa599f5, 0x70788e],
        ),
        (
            "theme-light",
            tr!(ui, "theme.light"),
            Theme::Light,
            [0xfafafc, 0xebedf3, 0x6449c3, 0xa8afc0],
        ),
        (
            "theme-forest",
            tr!(ui, "theme.forest"),
            Theme::Forest,
            [0x1f2621, 0x181e1a, 0x67b88d, 0x788c7f],
        ),
    ] {
        let [paper, side, accent, ink] = colors.map(c);
        let selected = form.appearance.theme == theme
            || (system && (if ui.dark { Theme::Dark } else { Theme::Light }) == theme);
        let dash = |w: f32, color| el().w_full().max_w(w).h(3.).radius(1.5).fill(color);
        let thumb = row()
            .h(102.)
            .w_full()
            .fill(paper)
            .radius(8.)
            .clip_rounded(8.)
            .border(1., ui.foreground.alpha(0.07))
            .child(
                col()
                    .h_full()
                    .w(32.)
                    .gap(6.)
                    .pt(7.)
                    .px(6.)
                    .fill(side)
                    .child(
                        row().h(8.).gap(3.).children(
                            [0xe8777e, 0xe2b063, 0x5cb88a]
                                .map(|t| el().size(4., 4.).radius(2.).fill(c(t))),
                        ),
                    )
                    .child(dash(31., ink.alpha(0.46)))
                    .child(dash(31., accent.alpha(0.62)).h(6.))
                    .child(dash(30., ink.alpha(0.46))),
            )
            .child(
                col()
                    .grow(1.)
                    .min_w(0.)
                    .child(
                        row()
                            .h(17.)
                            .w_full()
                            .px(6.)
                            .center_y()
                            .fill(side)
                            .child(dash(42., ink.alpha(0.36)).h(8.).radius(4.)),
                    )
                    .child(
                        col()
                            .w_full()
                            .pt(8.)
                            .px(8.)
                            .gap(5.)
                            .child(dash(43., accent))
                            .child(dash(88., ink))
                            .child(dash(56., ink.alpha(0.65)))
                            .child(el().size(5., 8.).radius(1.).fill(accent)),
                    ),
            );
        cards = cards.child(
            button(ui, col())
                .key(key)
                .label(name)
                .role("button")
                .checked(selected)
                .grow(1.)
                .min_w(0.)
                .flex_basis(0.)
                .radius(11.)
                .gap(2.)
                .center()
                .on_press(move |s: &mut AppState| {
                    if let Panel::Settings(f) = &mut s.panel {
                        f.appearance.theme = theme;
                        s.apply_settings_now();
                    }
                })
                .child(
                    col()
                        .w_full()
                        .padding(4.)
                        .radius(12.)
                        .border(
                            2.,
                            if selected {
                                ui.accent
                            } else {
                                rune::Color::TRANSPARENT
                            },
                        )
                        .child(thumb),
                )
                .child(
                    text(name)
                        .font(label_font(12., if selected { 650. } else { 500. }))
                        .color(if selected { ui.foreground } else { ui.muted }),
                ),
        );
    }
    col()
        .w_full()
        .gap(4.)
        .child(setting(ui, tr!(ui, "settings.theme"), toggle).h(32.))
        .child(cards)
}
