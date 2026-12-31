//! Settings -> Preferences card for conditional external push notifications.
//! Matches Retty's unified Settings card language (`ui.field_bg` + `ui.border` +
//! `ui.hairline` internal dividers + segmented control trays).

use super::*;
use crate::notify::push::PushTransport;

fn transport_label(ui: &Ui, transport: PushTransport) -> &'static str {
    match transport {
        PushTransport::Webhook => tr!(ui, "notifyPush.transportWebhook"),
        PushTransport::Command => tr!(ui, "notifyPush.transportCommand"),
    }
}

fn transport_key(transport: PushTransport) -> &'static str {
    match transport {
        PushTransport::Webhook => "webhook",
        PushTransport::Command => "command",
    }
}

fn target_labels(ui: &Ui, transport: PushTransport) -> (&'static str, &'static str) {
    match transport {
        PushTransport::Webhook => (
            tr!(ui, "notifyPush.targetWebhook"),
            tr!(ui, "notifyPush.targetWebhookHint"),
        ),
        PushTransport::Command => (
            tr!(ui, "notifyPush.targetCommand"),
            tr!(ui, "notifyPush.targetCommandHint"),
        ),
    }
}

fn segmented_option(
    ui: &Ui,
    key: String,
    label: String,
    active: bool,
    on_press: impl Fn(&mut AppState) + 'static,
) -> El {
    let mut btn = button(ui, row())
        .key(key)
        .role("radio")
        .checked(active)
        .label(label.clone())
        .h(26.)
        .px(10.)
        .center()
        .radius(6.)
        .fill(if active {
            ui.accent.alpha(0.16)
        } else {
            rune::Color::TRANSPARENT
        })
        .on_press(on_press)
        .child(
            text(label)
                .font(label_font(12., if active { 620. } else { 520. }))
                .color(if active { ui.accent } else { ui.body })
                .nowrap(),
        );
    if active {
        btn = btn.border(1., ui.accent.alpha(0.36));
    }
    btn
}

pub(super) fn card(ui: &Ui, state: &AppState, form: &SettingsForm) -> El {
    let push = &form.notify_push;
    let mut root = col()
        .key("settings-notify-push")
        .w_full()
        .radius(10.)
        .clip_rounded(10.)
        .fill(ui.field_bg)
        .border(1., ui.border)
        .child(row().w_full().px(14.).py(11.).child(switch(
            ui,
            "setting-notify-push-enabled",
            tr!(ui, "notifyPush.enabled"),
            tr!(ui, "notifyPush.enabledHelp"),
            push.enabled,
            |s, _| {
                if let Panel::Settings(f) = &mut s.panel {
                    f.notify_push.enabled = !f.notify_push.enabled;
                    s.apply_settings_now();
                }
            },
        )));

    if !push.enabled {
        return root;
    }

    let mut transport_tray = row()
        .h(32.)
        .px(2.)
        .gap(2.)
        .shrink_by(0.)
        .center_y()
        .radius(8.)
        .fill(ui.raised)
        .border(1., ui.hairline);
    for transport in PushTransport::ALL {
        let active = push.transport == transport;
        let label = transport_label(ui, transport);
        transport_tray = transport_tray.child(segmented_option(
            ui,
            format!("setting-push-transport-{}", transport_key(transport)),
            label.to_owned(),
            active,
            move |s: &mut AppState| {
                if let Panel::Settings(f) = &mut s.panel {
                    f.notify_push.transport = transport;
                    s.apply_settings_now();
                }
            },
        ));
    }

    let (target_label, target_hint) = target_labels(ui, push.transport);
    let target_input = text_input(&push.target, field_font().mono())
        .key("setting-push-target")
        .label(target_label)
        .placeholder(target_hint, ui.muted)
        .single_line()
        .w_full()
        .h(34.)
        .px(10.)
        .py(6.)
        .radius(7.)
        .fill(ui.raised)
        .border(1., ui.hairline)
        .color(ui.foreground)
        .on_edit(|s: &mut AppState| s.form_field(1));

    let toggle_chip =
        |key: &'static str,
         label: &'static str,
         active: bool,
         on_toggle: fn(&mut crate::notify::push::PushFormState)| {
            button(ui, row())
                .key(key)
                .role("checkbox")
                .checked(active)
                .label(label)
                .h(28.)
                .px(10.)
                .gap(6.)
                .center_y()
                .radius(7.)
                .fill(if active {
                    ui.accent.alpha(0.15)
                } else {
                    ui.raised
                })
                .border(
                    1.,
                    if active {
                        ui.accent.alpha(0.42)
                    } else {
                        ui.hairline
                    },
                )
                .on_press(move |s: &mut AppState| {
                    if let Panel::Settings(f) = &mut s.panel {
                        on_toggle(&mut f.notify_push);
                        s.apply_settings_now();
                    }
                })
                .child(el().size(6., 6.).shrink_by(0.).radius(3.).fill(if active {
                    ui.accent
                } else {
                    ui.faint
                }))
                .child(
                    text(label)
                        .font(label_font(12., if active { 600. } else { 500. }))
                        .color(if active { ui.foreground } else { ui.body })
                        .nowrap(),
                )
        };

    let triggers = row()
        .w_full()
        .gap(6.)
        .center_y()
        .flex_wrap()
        .child(toggle_chip(
            "setting-push-trigger-blocked",
            tr!(ui, "notifyPush.triggerBlocked"),
            push.on_blocked,
            |p| p.on_blocked = !p.on_blocked,
        ))
        .child(toggle_chip(
            "setting-push-trigger-error",
            tr!(ui, "notifyPush.triggerError"),
            push.on_error,
            |p| p.on_error = !p.on_error,
        ))
        .child(toggle_chip(
            "setting-push-trigger-done",
            tr!(ui, "notifyPush.triggerDone"),
            push.on_done,
            |p| p.on_done = !p.on_done,
        ))
        .child(toggle_chip(
            "setting-push-trigger-bell",
            tr!(ui, "notifyPush.triggerBell"),
            push.on_bell,
            |p| p.on_bell = !p.on_bell,
        ));

    let keywords_input = text_input(&push.keywords, field_font().mono())
        .key("setting-push-keywords")
        .label(tr!(ui, "notifyPush.keywords"))
        .placeholder(tr!(ui, "notifyPush.keywordsHint"), ui.muted)
        .single_line()
        .w_full()
        .h(34.)
        .px(10.)
        .py(6.)
        .radius(7.)
        .fill(ui.raised)
        .border(1., ui.hairline)
        .color(ui.foreground)
        .on_edit(|s: &mut AppState| s.form_field(2));

    let mut cooldown_tray = row()
        .h(32.)
        .px(2.)
        .gap(2.)
        .shrink_by(0.)
        .center_y()
        .radius(8.)
        .fill(ui.raised)
        .border(1., ui.hairline);
    for secs in [15u64, 30, 60, 300] {
        let active = push.cooldown_secs == secs;
        let label = if secs >= 60 {
            tr!(ui, "notifyPush.cooldownMins", mins = secs / 60)
        } else {
            tr!(ui, "notifyPush.cooldownSecs", secs = secs)
        };
        cooldown_tray = cooldown_tray.child(segmented_option(
            ui,
            format!("setting-push-cooldown-{secs}"),
            label,
            active,
            move |s: &mut AppState| {
                if let Panel::Settings(f) = &mut s.panel {
                    f.notify_push.cooldown_secs = secs;
                    s.apply_settings_now();
                }
            },
        ));
    }

    let mut test_row = row().w_full().gap(10.).center_y().flex_wrap().child(
        text_button(
            ui,
            "setting-push-test",
            tr!(ui, "notifyPush.testBtn"),
            false,
            |s, _| s.test_notify_push(),
        )
        .h(28.)
        .px(11.),
    );
    if state.notify_push.test_in_flight {
        test_row = test_row.child(spinner(ui, 12., ui.accent)).child(
            text(tr!(ui, "notifyPush.testSending"))
                .font(label_font(12., 500.))
                .color(ui.muted),
        );
    } else if let Some(result) = &state.notify_push.last_test {
        match result {
            Ok(_) => {
                test_row = test_row
                    .child(el().size(7., 7.).radius(3.5).fill(ui.online))
                    .child(
                        text(tr!(ui, "notifyPush.testSent"))
                            .font(label_font(12., 560.))
                            .color(ui.online),
                    );
            }
            Err(error) => {
                test_row = test_row
                    .child(el().size(7., 7.).radius(3.5).fill(ui.warning))
                    .child(
                        text(tr!(ui, "notifyPush.testFailed", error = error))
                            .font(label_font(12., 500.))
                            .color(ui.warning)
                            .min_w(0.)
                            .shrink()
                            .wrap_anywhere(),
                    );
            }
        }
    }

    root = root
        .child(el().w_full().h(1.).fill(ui.hairline))
        .child(
            col()
                .w_full()
                .px(14.)
                .py(12.)
                .gap(12.)
                .child(
                    row()
                        .w_full()
                        .center_y()
                        .gap(12.)
                        .flex_wrap()
                        .child(
                            text(tr!(ui, "notifyPush.transport"))
                                .font(label_font(13., 600.))
                                .color(ui.foreground)
                                .min_w(0.)
                                .grow(1.),
                        )
                        .child(transport_tray),
                )
                .child(
                    col()
                        .w_full()
                        .gap(6.)
                        .child(
                            text(target_label)
                                .font(label_font(12.5, 600.))
                                .color(ui.foreground),
                        )
                        .child(target_input),
                )
                .child(
                    col()
                        .w_full()
                        .gap(6.)
                        .child(
                            text(tr!(ui, "notifyPush.triggers"))
                                .font(label_font(12.5, 600.))
                                .color(ui.foreground),
                        )
                        .child(triggers),
                )
                .child(
                    col()
                        .w_full()
                        .gap(6.)
                        .child(
                            text(tr!(ui, "notifyPush.keywords"))
                                .font(label_font(12.5, 600.))
                                .color(ui.foreground),
                        )
                        .child(keywords_input),
                ),
        )
        .child(el().w_full().h(1.).fill(ui.hairline))
        .child(row().w_full().px(14.).py(11.).child(switch(
            ui,
            "setting-push-unfocused",
            tr!(ui, "notifyPush.onlyUnfocused"),
            tr!(ui, "notifyPush.onlyUnfocusedHelp"),
            push.only_when_unfocused,
            |s, _| {
                if let Panel::Settings(f) = &mut s.panel {
                    f.notify_push.only_when_unfocused = !f.notify_push.only_when_unfocused;
                    s.apply_settings_now();
                }
            },
        )))
        .child(el().w_full().h(1.).fill(ui.hairline))
        .child(
            row()
                .w_full()
                .px(14.)
                .py(11.)
                .center_y()
                .gap(12.)
                .flex_wrap()
                .child(
                    text(tr!(ui, "notifyPush.cooldown"))
                        .font(label_font(13., 600.))
                        .color(ui.foreground)
                        .min_w(0.)
                        .grow(1.),
                )
                .child(cooldown_tray),
        )
        .child(el().w_full().h(1.).fill(ui.hairline))
        .child(row().w_full().px(14.).py(10.).child(test_row));

    root
}
