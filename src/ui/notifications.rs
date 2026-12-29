//! The bell presents live reminders and their history without changing the terminal grid.
use super::*;
use crate::core::notify::AlertKind;
use crate::notify::center::NotificationRecord;

fn card(
    ui: &Ui,
    state: &AppState,
    session: usize,
    kind: AlertKind,
    record: Option<&NotificationRecord>,
) -> El {
    use super::tabs::{SignalBadge, signal_icon};
    let (label, mark) = match kind {
        AlertKind::Blocked => (tr!(ui, "notify.blocked"), Some(SignalBadge::Blocked)),
        AlertKind::Error => (tr!(ui, "notify.error"), Some(SignalBadge::Error)),
        AlertKind::Done if record.is_none() && state.scratchpad.unread(session) > 0 => {
            (tr!(ui, "canvas.title"), None)
        }
        AlertKind::Done => (tr!(ui, "notify.done"), Some(SignalBadge::Done)),
        AlertKind::Bell => (tr!(ui, "notify.bell"), None),
    };
    let alert = record.map(|r| r.id);
    let key = alert.map_or_else(
        || format!("notify-live-{session}"),
        |id| format!("notify-item-{id}"),
    );
    let icon = match mark {
        Some(status) => signal_icon(ui, status, format!("{key}-icon")),
        None if kind == AlertKind::Bell => symbol(&BELL, 15., ui.accent),
        None => symbol(&DOCUMENT, 15., ui.accent),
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
        path.push_str("   ›   ");
        path.push_str(page.display_name(ui.messages));
    }
    let title = record.map_or_else(
        || state.short_notification_title(session, page_id, &crate::config::home_dir()),
        |r| r.tab_title.clone(),
    );
    if let Some(record) = record {
        path.push_str("   ·   ");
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
        .h(57.)
        .center_y()
        .gap(10.)
        .px(9.)
        .radius(7.)
        .hover_group()
        .on_press(move |s: &mut AppState| {
            if let Some(id) = alert {
                s.activate_notification(id)
            } else {
                s.jump_to_attention(session);
            }
        })
        .child(icon)
        .child(
            col()
                .min_w(0.)
                .grow(1.)
                .gap(4.)
                .child(
                    text(title)
                        .font(label_font(13., if unread { 610. } else { 510. }))
                        .color(ui.foreground)
                        .w_full()
                        .truncate_fade(),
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
                .size(22., 22.)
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
                    .size(22., 22.)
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
        .pb(8.);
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
            let detail = parts.join(" · ");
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
                .h(56.)
                .center_y()
                .gap(10.)
                .px(9.)
                .radius(7.)
                .on_press(move |s: &mut AppState| {
                    s.open_inbox();
                    s.inbox.select(target_filter);
                })
                .child(symbol(&INBOX, 16., tint))
                .child(
                    col()
                        .min_w(0.)
                        .grow(1.)
                        .gap(3.)
                        .child(
                            text(tr!(ui, "inbox.title"))
                                .font(label_font(13., 610.))
                                .color(ui.foreground)
                                .w_full()
                                .truncate_fade(),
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
                        .font(label_font(13., 600.))
                        .color(tint),
                )
                .child(symbol(&RIGHT, 14., ui.muted));
            let mut transfer_row = row().w_full().center_y().gap(4.).child(transfers_btn);
            if summary.acknowledgeable() > 0 {
                transfer_row = transfer_row
                    .child(el().w(1.).h(20.).fill(ui.hairline).shrink_by(0.))
                    .child(
                        glyph_button(
                            ui,
                            "notification-transfers-read",
                            tr!(ui, "notify.markFilesRead"),
                            &CHECK,
                            |s, _| {
                                s.inbox.acknowledge_notifications();
                            },
                        )
                        .size(28., 28.),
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
            list = list.child(el().w_full().h(1.).my(6.).fill(ui.hairline));
        }
        populated = true;
        list = list.child(
            text(tr!(ui, "notify.unread"))
                .font(label_font(12., 550.))
                .color(ui.muted)
                .px(10.)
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
            list = list.child(el().w_full().h(1.).my(6.).fill(ui.hairline));
        }
        populated = true;
        list = list.child(
            text(tr!(ui, "notify.read"))
                .font(label_font(12., 550.))
                .color(ui.muted)
                .px(10.)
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
                .px(16.)
                .py(18.)
                .gap(6.)
                .center()
                .child(symbol(&BELL, 20., ui.faint))
                .child(text(title).font(label_font(13., 560.)).color(ui.body))
                .child(
                    text(subtitle)
                        .font(label_font(12., 450.))
                        .color(ui.muted)
                        .align(rune::Align::Center)
                        .w_full()
                        .wrap_anywhere(),
                ),
        );
    }
    let mut content = col()
        .key("notifications-drawer")
        .w_full()
        .min_h(0.)
        .grow(1.)
        .px(10.)
        .pb(8.)
        .child(list);
    if attention.is_some() || state.can_return_from_attention() {
        content = content.child(
            button(ui, row())
                .key("top-attention-jump")
                .role("button")
                .label(tr!(ui, "notify.nextAttention"))
                .help(tr!(ui, "notify.attentionJumpHelp"))
                .center_y()
                .h(36.)
                .px(9.)
                .w_full()
                .radius(6.)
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
                    .grow(1.)
                    .min_w(0.)
                    .font(label_font(12., 470.))
                    .color(ui.muted)
                    .truncate_fade(),
                )
                .child(
                    text(state.shortcut_label(crate::shortcuts::ShortcutAction::NextAttention))
                        .font(label_font(12., 480.))
                        .color(ui.muted),
                ),
        );
    }
    content
}
