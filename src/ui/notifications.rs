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
    let mut item = button(ui, row())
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
                        .font(label_font(11.5, 460.))
                        .color(ui.muted)
                        .w_full()
                        .truncate_fade(),
                ),
        );
    if let Some(id) = alert {
        item = item.child(
            row()
                .size(22., 22.)
                .center()
                .shrink_by(0.)
                .children(unread.then(|| {
                    dot(ui.accent)
                        .key(format!("notify-unread-{id}"))
                        .group_opacity(1., 0.)
                }))
                .child(
                    glyph_button(
                        ui,
                        format!("notify-remove-{id}"),
                        tr!(ui, "notify.remove"),
                        &CLOSE,
                        move |s, _| s.remove_notification_record(id),
                    )
                    .absolute(0., 0.)
                    .size(22., 22.)
                    .group_opacity(0., 1.),
                ),
        );
    }
    item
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
        let count = state.inbox.notification_count();
        if count > 0 {
            populated = true;
            list = list.child(
                button(ui, row())
                    .key("notification-transfers")
                    .role("button")
                    .label(tr!(ui, "inbox.title"))
                    .w_full()
                    .h(40.)
                    .center_y()
                    .gap(10.)
                    .px(9.)
                    .radius(7.)
                    .on_press(|s: &mut AppState| {
                        s.open_inbox();
                        if s.inbox.incoming_attention() == 0 && s.inbox.failed_uploads() > 0 {
                            s.inbox.select(crate::inbox::Filter::Sent);
                        }
                    })
                    .child(symbol(&INBOX, 16., ui.accent))
                    .child(
                        text(tr!(ui, "inbox.title"))
                            .font(field_font())
                            .color(ui.foreground)
                            .grow(1.),
                    )
                    .child(text(count.to_string()).font(field_font()).color(ui.accent))
                    .child(symbol(&RIGHT, 14., ui.muted)),
            );
        }
    }
    let mut live = state.unrecorded_attention().collect::<Vec<_>>();
    live.sort_by_key(|&(_, kind)| std::cmp::Reverse(kind));
    if !live.is_empty() {
        populated = true;
        list = list.child(
            text(tr!(ui, "notify.attentionJump", count = live.len()))
                .font(label_font(11.5, 550.))
                .color(ui.muted)
                .px(10.)
                .py(4.),
        );
        for (sid, kind) in live {
            list = list.child(card(ui, state, sid, kind, None));
        }
    }
    for unread in [true, false] {
        let mut group = state
            .notify_center
            .records()
            .iter()
            .filter(|r| r.unread == unread && state.session(r.session_id).is_some())
            .peekable();
        if group.peek().is_none() {
            continue;
        }
        if populated {
            list = list.child(el().w_full().h(1.).my(6.).fill(ui.hairline));
        }
        populated = true;
        list = list.child(
            text(if unread {
                tr!(ui, "notify.unread")
            } else {
                tr!(ui, "notify.read")
            })
            .font(label_font(11.5, 550.))
            .color(ui.muted)
            .px(10.)
            .py(4.),
        );
        for record in group {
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
                        .font(label_font(11.5, 450.))
                        .color(ui.muted)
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
                        .font(label_font(11., 480.))
                        .color(ui.muted),
                ),
        );
    }
    content
}
