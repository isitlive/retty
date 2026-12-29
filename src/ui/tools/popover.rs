//! Unified centered Blackboard modal: one calm control-plane window for Attention
//! interrupts, File Transfers, and Machine Network management, independent of the sidebar.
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
        .px(12.)
        .py(8.);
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
                .h(40.)
                .px(12.)
                .gap(10.)
                .center_y()
                .radius(8.)
                .on_press(move |s: &mut AppState| {
                    s.tools_picker = false;
                    if !selected {
                        #[cfg(unix)]
                        if files {
                            s.inbox.fetch_host = Some(id.clone());
                            s.inbox.fetch_open = true;
                            s.browse_remote_dir(&id, None);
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

struct TabSpec {
    key: &'static str,
    label: &'static str,
    icon: &'static rune::Icon,
    count: usize,
    active: bool,
    tab: DrawerTab,
}

fn tab_pill(ui: &Ui, spec: TabSpec, compact: bool) -> El {
    let TabSpec {
        key,
        label,
        icon,
        count,
        active,
        tab,
    } = spec;
    let tone = if active { ui.accent } else { ui.muted };
    let mut item = button(ui, row())
        .key(key)
        .role("tab")
        .checked(active)
        .label(if count > 0 {
            format!("{label} · {count}")
        } else {
            label.to_owned()
        })
        .help(label)
        .h(32.)
        .px(if compact { 9. } else { 11. })
        .gap(6.)
        .center()
        .radius(8.)
        .fill(if active {
            ui.accent.alpha(if ui.dark { 0.16 } else { 0.12 })
        } else {
            rune::Color::TRANSPARENT
        })
        .on_press(move |s: &mut AppState| s.switch_drawer_tab(tab))
        .child(symbol(icon, 15., tone));
    if !compact {
        item = item.child(
            text(label)
                .font(label_font(13., if active { 640. } else { 530. }))
                .color(if active { ui.foreground } else { ui.body })
                .nowrap(),
        );
    }
    if count > 0 {
        let display = if count > 99 {
            "99+".to_owned()
        } else {
            count.to_string()
        };
        item = item.child(
            row()
                .shrink_by(0.)
                .min_w(18.)
                .h(18.)
                .px(5.)
                .center()
                .radius(9.)
                .fill(if active {
                    ui.accent.alpha(0.22)
                } else {
                    ui.foreground.alpha(0.10)
                })
                .child(
                    text(display)
                        .font(label_font(11.5, 650.))
                        .color(if active { ui.accent } else { ui.body })
                        .nowrap(),
                ),
        );
    }
    item
}

fn top_bar(ui: &Ui, state: &AppState) -> El {
    let side_w = if state.sidebar_open {
        sidebar_width(ui.panel.width)
    } else {
        0.
    };
    let modal_w = (ui.panel.width - side_w - 18.).min(560.);
    let compact = modal_w < 460.;

    let notify_count = state.notification_bell_count();
    #[cfg(unix)]
    let inbox_count = {
        let s = state.inbox.notification_summary();
        s.total() + state.inbox.uploading_count()
    };
    let forwards_count = ui.mappings.len();

    let mut tabs = row()
        .key("drawer-tabs")
        .role("group")
        .label(tr!(ui, "notify.title"))
        .center_y()
        .gap(4.)
        .child(tab_pill(
            ui,
            TabSpec {
                key: "drawer-tab-notifications",
                label: tr!(ui, "notify.title"),
                icon: &BELL,
                count: notify_count,
                active: state.notifications_open(),
                tab: DrawerTab::Notifications,
            },
            compact,
        ));
    #[cfg(unix)]
    {
        tabs = tabs.child(tab_pill(
            ui,
            TabSpec {
                key: "drawer-tab-inbox",
                label: tr!(ui, "inbox.title"),
                icon: &INBOX,
                count: inbox_count,
                active: state.inbox_open(),
                tab: DrawerTab::Inbox,
            },
            compact,
        ));
    }
    tabs = tabs.child(tab_pill(
        ui,
        TabSpec {
            key: "drawer-tab-connections",
            label: tr!(ui, "tools.title"),
            icon: &CHANNELS,
            count: forwards_count,
            active: state.connections_open(),
            tab: DrawerTab::Connections,
        },
        compact,
    ));

    let mut header = row()
        .key("panel-heading")
        .w_full()
        .h(52.)
        .px(14.)
        .gap(4.)
        .center_y()
        .shrink_by(0.)
        .preserve_focus_on_press(true)
        .child(tabs)
        .child(el().grow(1.));

    if state.notifications_open() {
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
    } else if state.inbox_open() {
        #[cfg(unix)]
        {
            let browser = state.inbox.fetch_open && state.inbox.send_draft.is_none();
            if !browser
                && state.inbox.send_draft.is_none()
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

fn machine_bar(ui: &Ui, state: &AppState, host: &str) -> Option<El> {
    #[cfg(unix)]
    let browser = state.inbox_open() && state.inbox.fetch_open && state.inbox.send_draft.is_none();
    #[cfg(not(unix))]
    let browser = false;
    if !(state.connections_open() || browser) {
        return None;
    }
    let m = state.config.machine(host)?;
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

    Some(
        row()
            .key("drawer-machine-bar")
            .w_full()
            .h(if ui.panel.short { 48. } else { 58. })
            .px(14.)
            .gap(6.)
            .center_y()
            .shrink_by(0.)
            .border_sides([0., 0., 1., 0.], ui.hairline)
            .child(
                button(ui, row())
                    .key("tools-target")
                    .role("button")
                    .label(name.clone())
                    .help(tooltip)
                    .h(if ui.panel.short { 40. } else { 46. })
                    .radius(8.)
                    .grow(1.)
                    .min_w(0.)
                    .gap(12.)
                    .px(8.)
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
                            .gap(2.)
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
            })),
    )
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
        .child(top_bar(ui, state))
        .child(el().w_full().h(1.).fill(ui.hairline))
        .children(machine_bar(ui, state, host))
        .child(content)
}
