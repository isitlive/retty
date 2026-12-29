//! One focused surface for the action chosen on a machine or the bell.
use super::*;
use crate::app::DrawerTab;

fn target_picker(ui: &Ui, state: &AppState, current: &str) -> El {
    let files = state.inbox_open();
    let mut list = col()
        .key("target-scroll")
        .scroll(rune::ScrollSpec::default())
        .w_full()
        .grow(1.)
        .min_h(0.)
        .gap(2.)
        .px(10.)
        .pb(12.);
    for m in &state.config.machines {
        if !m.is_local() && !state.machine_active(&m.id) {
            continue;
        }
        if files && !m.is_local() && !m.remote_daemon {
            continue;
        }
        let id = m.id.clone();
        let selected = current == m.id;
        list = list.child(
            button(ui, row())
                .key(format!("target-{id}"))
                .role("button")
                .label(m.display_name(ui.messages).to_owned())
                .w_full()
                .h(38.)
                .px(10.)
                .gap(10.)
                .center_y()
                .radius(6.)
                .on_press(move |s: &mut AppState| {
                    s.tools_picker = false;
                    if !selected {
                        #[cfg(unix)]
                        if files {
                            s.machine_files(&id);
                            return;
                        }
                        s.machine_tools(&id);
                    }
                })
                .child(symbol(
                    if m.is_local() { &LAPTOP } else { &SERVER },
                    16.,
                    ui.body,
                ))
                .child(
                    text(m.display_name(ui.messages).to_owned())
                        .min_w(0.)
                        .grow(1.)
                        .truncate_fade()
                        .font(field_font())
                        .color(ui.foreground),
                )
                .children(selected.then(|| symbol(&CHECK, 16., ui.accent))),
        );
    }
    list
}

fn heading(ui: &Ui, state: &AppState, host: &str) -> El {
    let mut header = row()
        .key("panel-heading")
        .w_full()
        .px(14.)
        .gap(4.)
        .center_y()
        .shrink_by(0.)
        .preserve_focus_on_press(true);
    #[cfg(unix)]
    let browser = state.inbox_open() && state.inbox.fetch_open && state.inbox.send_draft.is_none();
    #[cfg(not(unix))]
    let browser = false;
    if (state.connections_open() || browser)
        && let Some(m) = state.config.machine(host)
    {
        let id = m.id.clone();
        let name = m.display_name(ui.messages).to_owned();
        let destination = m
            .destination()
            .map(|mut d| {
                if let Some(port) = m.port {
                    d.push_str(&format!(":{port}"));
                }
                d
            })
            .unwrap_or_else(|| tr!(ui, "tools.title").to_owned());
        let mut tooltip = destination.clone();
        if host == state.current_machine_id() && state.machine_home.is_none() {
            tooltip.push_str(&format!("\n{}", state.daemon_label()));
        } else {
            #[cfg(unix)]
            if let Some(status) = state.hosts.label(host) {
                tooltip.push_str(&format!("\n{status}"));
            }
        }
        let presence = state.machine_presence(host);
        let online = m.is_local() || presence.connected;
        #[cfg(unix)]
        let image = if browser {
            &FILES
        } else if m.is_local() {
            &LAPTOP
        } else {
            &SERVER
        };
        #[cfg(not(unix))]
        let image = if m.is_local() { &LAPTOP } else { &SERVER };
        header = header
            .h(if ui.panel.short { 54. } else { 70. })
            .child(
                button(ui, row())
                    .key("tools-target")
                    .role("button")
                    .label(name.clone())
                    .help(tooltip)
                    .h(if ui.panel.short { 46. } else { 54. })
                    .radius(8.)
                    .grow(1.)
                    .min_w(0.)
                    .gap(12.)
                    .px(7.)
                    .center_y()
                    .on_press(|s: &mut AppState| s.tools_picker = !s.tools_picker)
                    .child(
                        el().size(22., 22.)
                            .child(symbol(image, 20., ui.body))
                            .child(
                                dot(if online {
                                    ui.online
                                } else if presence.connecting {
                                    ui.warning
                                } else {
                                    ui.faint
                                })
                                .absolute(12., 12.)
                                .size(10., 10.)
                                .radius(5.)
                                .border(1.5, ui.panel_bg),
                            ),
                    )
                    .child(
                        col()
                            .grow(1.)
                            .min_w(0.)
                            .gap(3.)
                            .child(
                                row()
                                    .w_full()
                                    .center_y()
                                    .gap(5.)
                                    .child(
                                        text(name)
                                            .font(label_font(14., 620.))
                                            .min_w(0.)
                                            .shrink()
                                            .truncate_fade()
                                            .color(ui.foreground),
                                    )
                                    .child(symbol(
                                        if state.tools_picker { &UP } else { &DOWN },
                                        13.,
                                        ui.faint,
                                    )),
                            )
                            .child(
                                text(destination)
                                    .key("tools-session-detail")
                                    .font(label_font(12., 450.).mono())
                                    .color(ui.muted)
                                    .w_full()
                                    .truncate_fade(),
                            ),
                    ),
            )
            .children((!browser).then(|| {
                glyph_button(
                    ui,
                    "tools-machine",
                    tr!(ui, "machine.edit"),
                    &SLIDERS,
                    move |s, _| s.edit_server(&id),
                )
            }));
    } else if state.notifications_open() {
        header = header.h(51.).child(
            text(tr!(ui, "notify.title"))
                .font(label_font(14., 650.))
                .color(ui.foreground)
                .grow(1.)
                .min_w(0.),
        );
        if state.notification_unread_total() > 0 {
            header = header.child(glyph_button(
                ui,
                "notify-mark-all-read",
                tr!(ui, "notify.markAllRead"),
                &READ_ALL,
                |s, _| s.mark_all_notifications_read(),
            ));
        }
        if state.notification_clearable() {
            header = header.child(
                glyph_button(
                    ui,
                    "notify-clear",
                    tr!(ui, "notify.clear"),
                    &TRASH,
                    |s, _| s.clear_notifications(),
                )
                .help(tr!(ui, "notify.clearHelp")),
            );
        }
    } else {
        #[cfg(unix)]
        {
            if state.tools_machine.is_some() && state.inbox.send_draft.is_none() {
                header = header.child(glyph_button(
                    ui,
                    "inbox-back-browser",
                    tr!(ui, "inbox.title"),
                    &LEFT,
                    |s, _| s.inbox.fetch_open = true,
                ));
            }
            header = header.h(52.).child(
                text(tr!(ui, "inbox.title"))
                    .font(label_font(14., 650.))
                    .color(ui.foreground)
                    .grow(1.)
                    .min_w(0.),
            );
            if state.inbox.send_draft.is_none()
                && state.inbox.filter != crate::inbox::Filter::Servers
            {
                header = header.child(glyph_button(
                    ui,
                    "inbox-search-toggle",
                    tr!(ui, "inbox.search"),
                    &FIND,
                    |s, tx| {
                        s.inbox.search_open = !s.inbox.search_open;
                        if s.inbox.search_open {
                            tx.focus("inbox-find", false)
                        } else {
                            s.inbox.clear_search()
                        }
                    },
                ));
            }
        }
    }
    header.child(glyph_button(
        ui,
        "close-panel",
        tr!(ui, "form.close"),
        &CLOSE,
        |s, _| s.close_drawer(),
    ))
}

pub(in crate::ui) fn drawer_view(ui: &Ui, state: &AppState, overlays: &mut Vec<El>) -> El {
    let host = state
        .tools_machine
        .as_deref()
        .unwrap_or(state.current_machine_id());
    #[cfg(unix)]
    let host = if state.inbox_open() && state.inbox.fetch_open {
        state
            .inbox
            .browser
            .as_ref()
            .map_or(host, |b| b.host.as_str())
    } else {
        host
    };
    let content = if state.tools_picker {
        target_picker(ui, state, host)
    } else {
        match state.drawer_tab {
            DrawerTab::Connections => connections_body(ui, state),
            DrawerTab::Notifications => super::super::notifications::body(ui, state),
            #[cfg(unix)]
            DrawerTab::Inbox => super::super::inbox::body(ui, state, overlays),
        }
    };
    #[cfg(not(unix))]
    let _ = overlays;
    col()
        .key("utility-popover")
        .w_full()
        .h_full()
        .child(heading(ui, state, host))
        .children((!state.notifications_open()).then(|| el().w_full().h(1.).fill(ui.hairline)))
        .child(content)
}
