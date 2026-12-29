//! Centered attention / exception-control-flow (ECF) dispatcher modal:
//! unifies terminal/Agent state interrupts, Agent Canvas (`retty view`) pushes,
//! and incoming/failed file transfers (`retty send`) into one calm jump hub.
use super::*;
use crate::core::notify::AlertKind;
use crate::notify::center::NotificationRecord;

fn kind_pill(label: &'static str, tone: rune::Color) -> El {
    row()
        .shrink_by(0.)
        .h(20.)
        .px(7.)
        .center()
        .radius(10.)
        .fill(tone.alpha(0.15))
        .child(text(label).font(label_font(12., 600.)).color(tone).nowrap())
}

fn card(
    ui: &Ui,
    state: &AppState,
    session: usize,
    kind: AlertKind,
    record: Option<&NotificationRecord>,
) -> El {
    use super::tabs::{SignalBadge, signal_icon_sized};
    let is_canvas = record.is_none() && state.scratchpad.unread(session) > 0;
    let (label, tone, mark) = match kind {
        AlertKind::Blocked => (
            tr!(ui, "notify.blocked"),
            ui.warning,
            Some(SignalBadge::Blocked),
        ),
        AlertKind::Error => (tr!(ui, "notify.error"), ui.danger, Some(SignalBadge::Error)),
        AlertKind::Done if is_canvas => (tr!(ui, "notify.agentMessage"), ui.accent, None),
        AlertKind::Done => (tr!(ui, "notify.done"), ui.online, Some(SignalBadge::Done)),
        AlertKind::Bell => (tr!(ui, "notify.bell"), ui.accent, None),
    };
    let alert = record.map(|r| r.id);
    let key = alert.map_or_else(
        || format!("notify-live-{session}"),
        |id| format!("notify-item-{id}"),
    );
    let icon = match mark {
        Some(status) => signal_icon_sized(ui, status, format!("{key}-icon"), 18.),
        None if kind == AlertKind::Bell => row()
            .size(18., 18.)
            .center()
            .child(symbol(&BELL, 16., ui.accent)),
        None => row()
            .size(18., 18.)
            .center()
            .child(symbol(&DOCUMENT, 16., ui.accent)),
    };
    let Some(page_id) = record
        .map(|r| r.page_id.as_str())
        .or_else(|| state.session(session).map(|s| s.page_id.as_str()))
    else {
        return el();
    };
    let page = state.config.page(page_id);
    let mut path = record
        .map(|r| r.machine_name.clone())
        .or_else(|| {
            page.and_then(|p| state.config.machine(&p.machine_id))
                .map(|m| m.display_name(ui.messages).to_owned())
        })
        .unwrap_or_default();
    if let Some(page) = page
        && !page.is_root()
    {
        path.push_str("  ›  ");
        path.push_str(page.display_name(ui.messages));
    }
    let session_title = record.map_or_else(
        || state.short_notification_title(session, page_id, &crate::config::home_dir()),
        |r| r.tab_title.clone(),
    );
    let title = if is_canvas {
        if let Some(doc_title) = state
            .scratchpad
            .canvas(session)
            .active()
            .map(|a| a.title.clone())
            .filter(|t| !t.trim().is_empty())
        {
            path.push_str("  ·  ");
            path.push_str(&session_title);
            doc_title
        } else {
            session_title
        }
    } else {
        session_title
    };
    if let Some(record) = record {
        path.push_str("  ·  ");
        path.push_str(&relative_age(ui, record.received_at));
    }
    let hint = format!("{label} · {title} · {path}");
    let unread = record.is_none_or(|r| r.unread);
    let remove_key = alert.map_or_else(
        || format!("notify-live-remove-{session}"),
        |id| format!("notify-remove-{id}"),
    );
    button(ui, row())
        .key(key)
        .role("button")
        .label(hint.clone())
        .help(hint)
        .w_full()
        .h(62.)
        .center_y()
        .gap(12.)
        .px(12.)
        .radius(9.)
        .hover_group()
        .on_press(move |s: &mut AppState| {
            if let Some(id) = alert {
                s.activate_notification(id)
            } else {
                s.jump_to_attention(session);
            }
        })
        .child(icon.shrink_by(0.))
        .child(
            col()
                .min_w(0.)
                .grow(1.)
                .gap(4.)
                .child(
                    row()
                        .w_full()
                        .center_y()
                        .gap(8.)
                        .child(
                            text(title)
                                .font(label_font(13.5, if unread { 620. } else { 520. }))
                                .color(if unread { ui.foreground } else { ui.body })
                                .min_w(0.)
                                .shrink()
                                .truncate_fade(),
                        )
                        .child(kind_pill(label, tone)),
                )
                .child(
                    text(path)
                        .font(label_font(12., 460.))
                        .color(ui.muted)
                        .w_full()
                        .truncate_fade(),
                ),
        )
        .child(
            row()
                .size(24., 24.)
                .center()
                .shrink_by(0.)
                .children(unread.then(|| {
                    let dot_key = alert.map_or_else(
                        || format!("notify-live-unread-{session}"),
                        |id| format!("notify-unread-{id}"),
                    );
                    dot(ui.accent).key(dot_key).group_opacity(1., 0.)
                }))
                .child(
                    glyph_button(
                        ui,
                        remove_key,
                        tr!(ui, "notify.remove"),
                        &CLOSE,
                        move |s, _| {
                            if let Some(id) = alert {
                                s.remove_notification_record(id);
                            } else {
                                s.dismiss_live_notification(session, kind);
                            }
                        },
                    )
                    .absolute(0., 0.)
                    .size(24., 24.)
                    .group_opacity(0., 1.),
                ),
        )
}

pub(super) fn body(ui: &Ui, state: &AppState) -> El {
    let mut list = col()
        .key("notify-center-scroll")
        .scroll(rune::ScrollSpec::default())
        .min_h(0.)
        .grow(1.)
        .w_full()
        .px(12.)
        .py(10.)
        .gap(2.);
    let mut populated = false;
    #[cfg(unix)]
    {
        let summary = state.inbox.notification_summary();
        let count = summary.total();
        if count > 0 {
            populated = true;
            let mut parts = Vec::new();
            if summary.unread_received > 0 {
                parts.push(tr!(
                    ui,
                    "notify.filesUnread",
                    count = summary.unread_received
                ));
            }
            if summary.failed() > 0 {
                parts.push(tr!(ui, "notify.filesFailed", count = summary.failed()));
            }
            if summary.pending_decisions > 0 {
                parts.push(tr!(
                    ui,
                    "notify.filesPending",
                    count = summary.pending_decisions
                ));
            }
            let mut detail = parts.join(" · ");
            if let Some(name) = state.inbox.latest_alert_filename() {
                detail = format!("{name}  ·  {detail}");
            }
            let warn_only = summary.unread_received == 0
                && (summary.failed() > 0 || summary.pending_decisions > 0);
            let tint = if warn_only { ui.warning } else { ui.accent };
            let target_filter = if summary.unread_received == 0
                && summary.pending_decisions == 0
                && summary.failed_downloads == 0
                && summary.failed_uploads > 0
            {
                crate::inbox::Filter::Sent
            } else {
                crate::inbox::Filter::All
            };
            let transfers_btn = button(ui, row())
                .key("notification-transfers")
                .role("button")
                .label(format!("{} · {detail}", tr!(ui, "inbox.title")))
                .help(detail.clone())
                .min_w(0.)
                .grow(1.)
                .h(62.)
                .center_y()
                .gap(12.)
                .px(12.)
                .radius(9.)
                .fill(tint.alpha(if ui.dark { 0.08 } else { 0.06 }))
                .border(1., tint.alpha(0.24))
                .on_press(move |s: &mut AppState| {
                    s.open_inbox_with_filter(target_filter);
                })
                .child(symbol(&INBOX, 18., tint))
                .child(
                    col()
                        .min_w(0.)
                        .grow(1.)
                        .gap(3.)
                        .child(
                            row()
                                .w_full()
                                .center_y()
                                .gap(8.)
                                .child(
                                    text(tr!(ui, "inbox.title"))
                                        .font(label_font(13.5, 620.))
                                        .color(ui.foreground),
                                )
                                .child(kind_pill(tr!(ui, "notify.filesCategory"), tint)),
                        )
                        .child(
                            text(detail)
                                .font(label_font(12., 460.))
                                .color(if warn_only { ui.warning } else { ui.muted })
                                .w_full()
                                .truncate_fade(),
                        ),
                )
                .child(
                    text(count.to_string())
                        .font(label_font(13., 650.))
                        .color(tint),
                )
                .child(symbol(&RIGHT, 14., ui.muted));
            let mut transfer_row = row()
                .key("notification-transfers-row")
                .w_full()
                .center_y()
                .gap(6.)
                .child(transfers_btn);
            if summary.acknowledgeable() > 0 {
                transfer_row = transfer_row.child(
                    glyph_button(
                        ui,
                        "notification-transfers-read",
                        tr!(ui, "notify.markFilesRead"),
                        &CHECK,
                        |s, _| {
                            s.inbox.acknowledge_notifications();
                        },
                    )
                    .size(30., 30.),
                );
            }
            list = list.child(transfer_row);
        }
    }
    let mut live = state.unrecorded_attention().collect::<Vec<_>>();
    live.sort_by_key(|&(_, kind)| std::cmp::Reverse(kind));
    let unread_records: Vec<&NotificationRecord> = state
        .notify_center
        .records()
        .iter()
        .filter(|r| r.unread && state.session(r.session_id).is_some())
        .collect();
    let read_records: Vec<&NotificationRecord> = state
        .notify_center
        .records()
        .iter()
        .filter(|r| !r.unread && state.session(r.session_id).is_some())
        .collect();

    if !live.is_empty() || !unread_records.is_empty() {
        if populated {
            list = list.child(
                el().key("notify-divider-unread")
                    .w_full()
                    .h(1.)
                    .my(6.)
                    .fill(ui.hairline),
            );
        }
        populated = true;
        list = list.child(
            text(tr!(ui, "notify.unread"))
                .key("notify-heading-unread")
                .font(label_font(12., 600.))
                .color(ui.muted)
                .px(12.)
                .py(4.),
        );
        for (sid, kind) in live {
            list = list.child(card(ui, state, sid, kind, None));
        }
        for record in unread_records {
            list = list.child(card(
                ui,
                state,
                record.session_id,
                record.kind,
                Some(record),
            ));
        }
    }
    if !read_records.is_empty() {
        if populated {
            list = list.child(
                el().key("notify-divider-read")
                    .w_full()
                    .h(1.)
                    .my(6.)
                    .fill(ui.hairline),
            );
        }
        populated = true;
        list = list.child(
            text(tr!(ui, "notify.read"))
                .key("notify-heading-read")
                .font(label_font(12., 600.))
                .color(ui.muted)
                .px(12.)
                .py(4.),
        );
        for record in read_records {
            list = list.child(card(
                ui,
                state,
                record.session_id,
                record.kind,
                Some(record),
            ));
        }
    }
    let attention = state.attention_summary();
    if !populated {
        let title = tr!(ui, "notify.empty");
        let subtitle = tr!(ui, "notify.emptyHelp");
        list = list.child(
            col()
                .key("notify-center-empty")
                .w_full()
                .grow(1.)
                .px(24.)
                .py(28.)
                .gap(8.)
                .center()
                .child(symbol(&BELL, 24., ui.faint))
                .child(text(title).font(label_font(14., 600.)).color(ui.foreground))
                .child(
                    text(subtitle)
                        .font(label_font(12.5, 460.))
                        .color(ui.muted)
                        .align(rune::Align::Center)
                        .w_full()
                        .wrap_anywhere(),
                ),
        );
    }

    let mut footer = row()
        .key("notify-center-footer")
        .w_full()
        .h(48.)
        .shrink_by(0.)
        .px(14.)
        .gap(10.)
        .center_y()
        .border_sides([1., 0., 0., 0.], ui.hairline);
    if attention.is_some() || state.can_return_from_attention() {
        footer = footer.child(
            button(ui, row())
                .key("top-attention-jump")
                .role("button")
                .label(tr!(ui, "notify.nextAttention"))
                .help(tr!(ui, "notify.attentionJumpHelp"))
                .center_y()
                .h(32.)
                .px(10.)
                .gap(8.)
                .radius(7.)
                .fill(ui.raised)
                .on_press(|s: &mut AppState| {
                    s.close_drawer();
                    s.jump_next_attention();
                })
                .child(
                    text(if attention.is_some() {
                        tr!(ui, "notify.next")
                    } else {
                        tr!(ui, "notify.returnPrevious")
                    })
                    .font(label_font(12.5, 580.))
                    .color(ui.foreground)
                    .nowrap(),
                )
                .child(
                    text(state.shortcut_label(crate::shortcuts::ShortcutAction::NextAttention))
                        .font(label_font(12., 480.).mono())
                        .color(ui.muted)
                        .nowrap(),
                ),
        );
    } else {
        footer = footer.child(
            text(tr!(ui, "notify.allClear"))
                .font(label_font(12., 460.))
                .color(ui.muted)
                .min_w(0.)
                .truncate_fade(),
        );
    }
    footer = footer.child(el().grow(1.)).child(
        text("Esc")
            .font(label_font(12., 460.).mono())
            .color(ui.muted),
    );

    col()
        .key("notifications-drawer")
        .w_full()
        .min_h(0.)
        .grow(1.)
        .child(list)
        .child(footer)
}
