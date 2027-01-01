//! Files sent by agents go here. The list belongs to the desktop, independent
//! of the selected device. No receipt opens an application on its own.
use super::*;
mod actions;
use crate::inbox::{Delivery, Dispatch, Entry, FileNotice, Filter, Phase as FilePhase};
use chrono::{DateTime, Local, NaiveDate};
use retty_daemon::TransferId;

pub(super) fn size(bytes: u64) -> String {
    match bytes {
        0..1024 => format!("{bytes} B"),
        1024..1_048_576 => format!("{:.1} KiB", bytes as f64 / 1024.0),
        1_048_576..1_073_741_824 => format!("{:.1} MiB", bytes as f64 / 1_048_576.0),
        _ => format!("{:.2} GiB", bytes as f64 / 1_073_741_824.0),
    }
}

fn receive(ui: &Ui, id: TransferId, label: &'static str, icon: &'static rune::Icon) -> El {
    glyph_button(ui, format!("receive-{id}"), label, icon, move |s, _| {
        s.inbox.accept(id);
    })
    .size(28., 28.)
    .focusable(true)
}

fn transfer_actions(ui: &Ui, state: &AppState, entry: &Entry) -> El {
    let file = &entry.record.file;
    let id = file.id;
    let buttons = row()
        .key(format!("actions-{id}"))
        .gap(4.0)
        .shrink_by(0.)
        .center_y();
    if state.inbox.removing(id) {
        return buttons.child(
            text(tr!(ui, "file.removing"))
                .color(ui.muted)
                .font(type_::LABEL),
        );
    }
    let cancel_button = || {
        glyph_button(
            ui,
            format!("cancel-file-{id}"),
            tr!(ui, "file.cancel"),
            &TRASH,
            move |s, _| s.inbox.request_remove(id),
        )
        .size(28., 28.)
        .focusable(true)
        .help(tr!(ui, "file.cancelHelp"))
    };
    match &entry.phase {
        FilePhase::Waiting => buttons
            .child(receive(ui, id, tr!(ui, "file.receive"), &IMPORT))
            .child(cancel_button()),
        FilePhase::Paused(_) => buttons
            .child(receive(ui, id, tr!(ui, "file.resume"), &PLAY))
            .child(cancel_button()),
        FilePhase::Receiving(n) if *n > 0 && *n < file.bytes => buttons.child(
            glyph_button(
                ui,
                format!("pause-{id}"),
                tr!(ui, "file.pause"),
                &PAUSE,
                move |s, _| {
                    s.inbox.pause(id);
                },
            )
            .size(28., 28.)
            .focusable(true),
        ),
        FilePhase::Failed(_) => buttons
            .child(receive(ui, id, tr!(ui, "file.retry"), &ROTATE_CCW))
            .child(cancel_button()),
        FilePhase::Queued => buttons.child(cancel_button()),
        FilePhase::Offline => {
            let host = entry.record.host.clone();
            let buttons = if state.config.machine(&host).is_some_and(|m| m.remote_daemon) {
                buttons.child(sync_button(ui, state, host, format!("inbox-connect-{id}")))
            } else {
                buttons.child(
                    text(tr!(ui, "file.offline"))
                        .font(type_::LABEL)
                        .color(ui.muted),
                )
            };
            if entry.record.received_at.is_none() {
                buttons.child(
                    text_button(
                        ui,
                        format!("discard-{id}"),
                        tr!(ui, "file.discard"),
                        false,
                        move |s, _| s.inbox.request_remove(id),
                    )
                    .help(tr!(ui, "file.discardHelp")),
                )
            } else {
                buttons
            }
        }
        _ => buttons,
    }
}

pub(super) fn file_icon(name: &str) -> &'static rune::Icon {
    let suffix = name
        .rsplit_once('.')
        .map_or(String::new(), |(_, s)| s.to_lowercase());
    match suffix.as_str() {
        "png" | "jpeg" | "jpg" | "webp" | "gif" | "bmp" | "tiff" | "avif" | "heic" => &PHOTO,
        "xlsx" | "xls" | "csv" | "tsv" => &SHEET,
        "gz" | "zip" | "tar" | "zst" | "xz" | "rar" | "7z" | "tgz" | "bz2" => &ARCHIVE,
        "py" | "sh" | "js" | "ts" | "tsx" | "jsx" | "toml" | "json" | "yaml" | "yml" | "rs"
        | "go" | "cpp" | "c" | "h" | "html" | "css" | "sql" => &FILE_CODE,
        _ => &DOCUMENT,
    }
}

pub(super) fn file_kind_label(ui: &Ui, name: &str) -> &'static str {
    let suffix = name
        .rsplit_once('.')
        .map_or(String::new(), |(_, s)| s.to_lowercase());
    match suffix.as_str() {
        "png" | "jpeg" | "jpg" | "webp" | "gif" | "bmp" | "tiff" | "avif" | "heic" => {
            tr!(ui, "inbox.kindImage")
        }
        "xlsx" | "xls" | "csv" | "tsv" => tr!(ui, "inbox.kindSheet"),
        "gz" | "zip" | "tar" | "zst" | "xz" | "rar" | "7z" | "tgz" | "bz2" => {
            tr!(ui, "inbox.kindArchive")
        }
        "py" | "sh" | "js" | "ts" | "tsx" | "jsx" | "toml" | "json" | "yaml" | "yml" | "rs"
        | "go" | "cpp" | "c" | "h" | "html" | "css" | "sql" => tr!(ui, "inbox.kindCode"),
        "md" | "txt" | "pdf" | "doc" | "docx" | "rtf" => tr!(ui, "inbox.kindDoc"),
        _ => tr!(ui, "inbox.kindFile"),
    }
}

fn file_icon_tile(ui: &Ui, icon: &'static rune::Icon, is_failed: bool, is_active: bool) -> El {
    let bg = if is_failed {
        ui.danger.alpha(if ui.dark { 0.14 } else { 0.10 })
    } else if is_active {
        ui.foreground.alpha(if ui.dark { 0.08 } else { 0.065 })
    } else {
        ui.foreground.alpha(if ui.dark { 0.055 } else { 0.05 })
    };
    let fg = if is_failed {
        ui.danger
    } else if is_active {
        ui.foreground
    } else {
        ui.muted
    };
    row()
        .size(34., 34.)
        .shrink_by(0.)
        .center()
        .radius(8.)
        .fill(bg)
        .child(symbol(icon, 16., fg))
}

fn machine_chip(ui: &Ui, state: &AppState, key: String, host: &str, name: String) -> El {
    let filter_key = crate::inbox::Inbox::machine_key(host, &name);
    let active = state.inbox.machine_filter.as_deref() == Some(filter_key.as_str());
    let help = if active {
        tr!(ui, "inbox.clearMachineFilter").to_owned()
    } else {
        tr!(ui, "inbox.filterByMachine", machine = &name)
    };
    button(ui, row())
        .key(key)
        .role("button")
        .checked(active)
        .label(help.clone())
        .help(help)
        .h(18.)
        .px(6.)
        .shrink_by(0.)
        .center()
        .radius(4.)
        .fill(if active {
            ui.accent.alpha(if ui.dark { 0.22 } else { 0.16 })
        } else {
            ui.foreground.alpha(if ui.dark { 0.065 } else { 0.055 })
        })
        .hover(if active {
            ui.accent.alpha(if ui.dark { 0.28 } else { 0.22 })
        } else {
            ui.foreground.alpha(if ui.dark { 0.12 } else { 0.10 })
        })
        .on_press(move |s: &mut AppState| s.inbox.toggle_machine_filter(filter_key.clone()))
        .child(
            text(name)
                .font(label_font(11., if active { 600. } else { 520. }))
                .color(if active { ui.foreground } else { ui.muted })
                .nowrap(),
        )
}

fn grouped_surface(ui: &Ui, key: impl Into<String>, rows: Vec<El>) -> El {
    let mut card = col()
        .key(key.into())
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
    card
}

fn section_label(ui: &Ui, title: String, trailing: Option<El>) -> El {
    row()
        .w_full()
        .h(28.)
        .pl(2.)
        .center_y()
        .child(
            text(title)
                .font(label_font(12., 600.))
                .color(ui.muted)
                .min_w(0.)
                .grow(1.),
        )
        .children(trailing)
}

fn receipt_time(entry: &Entry) -> Option<DateTime<Local>> {
    let time = i64::try_from(entry.record.received_at?).ok()?;
    DateTime::from_timestamp_secs(time).map(|stamp| stamp.with_timezone(&Local))
}

fn active_fetch_host(state: &AppState) -> String {
    let cur = state.current_machine_id();
    state
        .config
        .machine(cur)
        .filter(|m| m.is_local() || (m.remote_daemon && state.hosts.connected(&m.id)))
        .or_else(|| {
            state
                .config
                .machines
                .iter()
                .find(|m| !m.is_local() && m.remote_daemon && state.hosts.connected(&m.id))
        })
        .or_else(|| state.config.machines.iter().find(|m| m.is_local()))
        .map(|m| m.id.clone())
        .unwrap_or_else(|| cur.to_owned())
}

fn format_eta(ui: &Ui, remaining: u64, rate: u64) -> Option<String> {
    if rate == 0 || remaining == 0 {
        return None;
    }
    let secs = remaining.div_ceil(rate);
    if secs >= 60 {
        Some(tr!(
            ui,
            "file.etaMin",
            minutes = secs / 60,
            seconds = secs % 60
        ))
    } else {
        Some(tr!(ui, "file.eta", seconds = secs))
    }
}

/// Rune observes the actual scroll clip, so mounting a page of 40 rows does
/// not mark the rows below the fold as seen.
fn observe_notice(row: El, state: &AppState, notice: Option<FileNotice>) -> El {
    let Some(notice) = notice else { return row };
    if !state.window_focused
        || !state.inbox.query.text.trim().is_empty()
        || state.inbox.machine_filter.is_some()
    {
        return row;
    }
    row.on_visible(move |s: &mut AppState, visible, tx| {
        if visible
            && s.inbox_open()
            && s.window_focused
            && s.inbox.query.text.trim().is_empty()
            && s.inbox.machine_filter.is_none()
        {
            s.inbox.note_viewed(notice);
        }
        tx.live_only();
    })
}

fn item(ui: &Ui, state: &AppState, entry: &Entry) -> El {
    let file = &entry.record.file;
    let id = file.id;
    let ready = entry.phase == FilePhase::Received && !state.inbox.removing(id);
    let checked = ready && state.inbox.selected.contains(&id);
    let any_selected = !state.inbox.selected.is_empty();
    let is_active = matches!(entry.phase, FilePhase::Receiving(_));
    let is_failed = matches!(entry.phase, FilePhase::Failed(_));
    let sender = entry.record.sender_name(ui.messages).to_owned();

    if ready {
        let path = entry.record.path(&state.inbox.root);
        let document = row()
            .key(format!("drag-file-{id}"))
            .shrink_by(0.)
            .cursor(rune::Cursor::Grab)
            .help(tr!(ui, "file.drag"))
            .drag_out(move |_: &AppState| Some(rune::DragItem::new().file(&path)))
            .child(file_icon_tile(ui, file_icon(&file.name), false, false))
            .children(entry.unread.then(|| {
                el().key(format!("file-unread-{id}"))
                    .inert()
                    .absolute(26., 0.)
                    .size(8., 8.)
                    .radius(4.)
                    .fill(ui.accent)
                    .border(1., ui.panel_bg)
                    .label(tr!(ui, "inbox.unreadLabel"))
            }));

        let details = col()
            .key(format!("receipt-file-{id}"))
            .role("button")
            .label(tr!(ui, "file.openReceipt", name = file.name))
            .cursor(rune::Cursor::Pointer)
            .on_press(move |s: &mut AppState| {
                s.inbox.request_path(id, rune::PathAction::Open);
            })
            .grow(1.)
            .min_w(0.)
            .gap(3.)
            .child(
                row()
                    .w_full()
                    .center_y()
                    .gap(7.)
                    .child(
                        text(file.name.clone())
                            .shrink()
                            .min_w(0.)
                            .truncate_fade()
                            .font(label_font(13., 580.))
                            .color(ui.foreground)
                            .help(tr!(ui, "file.openReceipt", name = file.name)),
                    )
                    .child(machine_chip(
                        ui,
                        state,
                        format!("receipt-machine-{id}"),
                        &entry.record.host,
                        sender,
                    )),
            )
            .child(
                text(size(file.bytes))
                    .font(label_font(11.5, 480.).mono())
                    .color(ui.muted),
            );

        let selected = state.inbox.actions == Some(id) || state.inbox.confirm_remove == Some(id);
        let stamp = receipt_time(entry)
            .map_or_else(|| entry.record.age(), |t| t.format("%H:%M").to_string());

        let select_btn = button(ui, row())
            .key(format!("select-file-{id}"))
            .role("checkbox")
            .checked(checked)
            .label(tr!(ui, "file.select"))
            .help(tr!(ui, "file.select"))
            .size(20., 20.)
            .shrink_by(0.)
            .center()
            .radius(5.)
            .border(1., if checked { ui.accent } else { ui.border })
            .fill(if checked {
                ui.accent.alpha(0.18)
            } else {
                rune::Color::TRANSPARENT
            })
            .group_opacity(if checked || any_selected { 1. } else { 0. }, 1.)
            .on_press(move |s: &mut AppState| s.inbox.toggle_selected(id))
            .children(checked.then(|| symbol(&CHECK, 12., ui.accent)));

        let mut line = row()
            .key(format!("file-row-{id}"))
            .w_full()
            .h(58.)
            .px(14.)
            .gap(12.)
            .center_y()
            .hover_group()
            .hover(ui.foreground.alpha(0.04))
            .child(document)
            .child(details)
            .child(select_btn)
            .child(
                row()
                    .w(122.)
                    .h(32.)
                    .shrink_by(0.)
                    .child(
                        row()
                            .absolute(0., 0.)
                            .w(122.)
                            .h(32.)
                            .pr(2.)
                            .center_y()
                            .group_opacity(if selected { 0. } else { 1. }, 0.)
                            .child(el().grow(1.))
                            .child(
                                text(stamp)
                                    .font(label_font(12., 480.).mono())
                                    .color(ui.muted),
                            ),
                    )
                    .child(actions::hover(ui, entry, selected)),
            );
        if selected || checked {
            line = line.fill(ui.accent.alpha(if ui.dark { 0.08 } else { 0.06 }));
        }
        return observe_notice(
            col().key(format!("file-{id}")).w_full().child(line),
            state,
            state.inbox.incoming_notice(entry),
        );
    }

    // Active / paused / waiting / failed row inside the unified Active Queue container.
    let (meta_text, meta_ink, pct_text): (String, rune::Color, Option<String>) = match &entry.phase
    {
        FilePhase::Received => (
            format!("{} · {}", tr!(ui, "file.removing"), size(file.bytes)),
            ui.muted,
            None,
        ),
        FilePhase::Waiting => (
            format!("{} · {}", tr!(ui, "file.waiting"), size(file.bytes)),
            ui.muted,
            None,
        ),
        FilePhase::Queued => (
            format!("{} · {}", tr!(ui, "file.queued"), size(file.bytes)),
            ui.muted,
            None,
        ),
        FilePhase::Offline => (
            format!("{} · {}", tr!(ui, "file.reconnect"), size(file.bytes)),
            ui.muted,
            None,
        ),
        FilePhase::Paused(n) => {
            let pct = n.saturating_mul(100) / file.bytes.max(1);
            (
                format!(
                    "{} · {} / {}",
                    tr!(ui, "inbox.paused"),
                    size(*n),
                    size(file.bytes)
                ),
                ui.muted,
                Some(format!("{pct}%")),
            )
        }
        FilePhase::Receiving(n) if *n == file.bytes => (
            format!("{} · {}", tr!(ui, "file.verifying"), size(file.bytes)),
            ui.body,
            Some("100%".to_owned()),
        ),
        FilePhase::Receiving(n) => {
            let pct = n.saturating_mul(100) / file.bytes.max(1);
            let mut parts = vec![format!("{} / {}", size(*n), size(file.bytes))];
            if let Some(rate) = state.inbox.speed(&entry.record) {
                parts.push(format!("{}/s", size(rate)));
                if let Some(eta) = format_eta(ui, file.bytes.saturating_sub(*n), rate) {
                    parts.push(eta);
                }
            }
            (parts.join(" · "), ui.muted, Some(format!("{pct}%")))
        }
        FilePhase::Failed(_) => (
            format!("{} · {}", tr!(ui, "file.failed"), size(file.bytes)),
            ui.danger,
            None,
        ),
    };

    let mut content = col()
        .key(format!("receipt-file-{id}"))
        .grow(1.)
        .min_w(0.)
        .gap(6.)
        .child(
            row()
                .w_full()
                .center_y()
                .gap(7.)
                .child(
                    text(file.name.clone())
                        .shrink()
                        .min_w(0.)
                        .truncate_fade()
                        .font(label_font(13., 600.))
                        .color(ui.foreground)
                        .help(file.name.clone()),
                )
                .child(machine_chip(
                    ui,
                    state,
                    format!("active-machine-{id}"),
                    &entry.record.host,
                    sender,
                ))
                .child(el().grow(1.))
                .child(transfer_actions(ui, state, entry)),
        )
        .child(
            row()
                .w_full()
                .center_y()
                .gap(8.)
                .child(
                    text(meta_text.clone())
                        .key(format!("transfer-state-{id}"))
                        .min_w(0.)
                        .grow(1.)
                        .truncate_fade()
                        .help(meta_text)
                        .font(label_font(12., if is_failed { 550. } else { 480. }).mono())
                        .color(meta_ink),
                )
                .children(pct_text.map(|pct| {
                    text(pct)
                        .key(format!("file-pct-{id}"))
                        .font(label_font(12., 620.).mono())
                        .color(if is_active { ui.foreground } else { ui.muted })
                        .nowrap()
                })),
        );

    if let FilePhase::Receiving(n) | FilePhase::Paused(n) = entry.phase {
        let ratio = (n as f32 / file.bytes.max(1) as f32).clamp(0.0, 1.0);
        let bar_color = if is_active {
            ui.accent
        } else {
            ui.muted.alpha(0.55)
        };
        content = content.child(
            row()
                .key(format!("file-progress-{id}"))
                .h(4.0)
                .w_full()
                .radius(2.0)
                .clip_rounded(2.0)
                .fill(ui.foreground.alpha(if ui.dark { 0.08 } else { 0.09 }))
                .child(
                    el().flex_basis(0.0)
                        .grow(ratio)
                        .h_full()
                        .radius(2.0)
                        .fill(bar_color),
                )
                .child(el().flex_basis(0.0).grow(1.0 - ratio)),
        );
    }

    if let FilePhase::Failed(error) = &entry.phase {
        content = content.child(crate::ui::error_strip::inline(
            ui,
            format!("file-error-{id}"),
            error,
            Some(format!("file-error-copy-{id}")),
        ));
    }

    let mut row_wrap = row()
        .key(format!("file-{id}"))
        .w_full()
        .px(14.)
        .py(12.)
        .gap(12.)
        .child(
            row()
                .key(format!("drag-file-{id}"))
                .pt(1.)
                .shrink_by(0.)
                .child(file_icon_tile(
                    ui,
                    file_icon(&file.name),
                    is_failed,
                    is_active,
                )),
        )
        .child(content);
    if is_failed {
        row_wrap = row_wrap.fill(ui.danger.alpha(if ui.dark { 0.045 } else { 0.03 }));
    }
    observe_notice(row_wrap, state, state.inbox.incoming_notice(entry))
}

fn sync_button(ui: &Ui, state: &AppState, host: String, key: String) -> El {
    if state.hosts.syncing(&host) {
        text(tr!(ui, "inbox.connecting"))
            .font(type_::LABEL)
            .color(ui.accent)
    } else {
        text_button(ui, key, tr!(ui, "inbox.connect"), false, move |s, _| {
            s.sync_inbox(&host)
        })
    }
}

fn sent_row(ui: &Ui, state: &AppState, item: &Dispatch) -> El {
    let id = item.id;
    let is_sending = matches!(&item.status, Delivery::Sending { .. });
    let is_failed = matches!(&item.status, Delivery::Failed(_));
    let (label, ink, progress, pct_text) = match &item.status {
        Delivery::Sending { sent, total } => {
            if *total > 0 {
                let pct = (sent.saturating_mul(100) / (*total).max(1)).min(100);
                let mut parts = vec![format!("{} / {}", size(*sent), size(*total))];
                if let Some(rate) = item.speed {
                    parts.push(format!("{}/s", size(rate)));
                    if let Some(eta) = format_eta(ui, total.saturating_sub(*sent), rate) {
                        parts.push(eta);
                    }
                }
                let ratio = (*sent as f32 / (*total).max(1) as f32).clamp(0., 1.);
                (
                    parts.join(" · "),
                    ui.muted,
                    Some(ratio),
                    Some(format!("{pct}%")),
                )
            } else {
                (tr!(ui, "upload.sending").to_owned(), ui.muted, None, None)
            }
        }
        Delivery::Sent(_) => (tr!(ui, "upload.sent").to_owned(), ui.muted, None, None),
        Delivery::Failed(_) => (
            tr!(ui, "upload.failedShort").to_owned(),
            ui.danger,
            None,
            None,
        ),
    };
    let can_insert = matches!(&item.status, Delivery::Sent(_))
        && !item.host.is_empty()
        && state.focused_id().is_some_and(|sid| {
            state.session(sid).is_some_and(|s| {
                s.alive()
                    && state
                        .config
                        .page(&s.page_id)
                        .is_some_and(|p| p.machine_id == item.host)
            })
        });

    if let Delivery::Sent(path) = &item.status {
        let mut actions_row = row().shrink_by(0.).center_y().gap(4.);
        if can_insert {
            let insert_path = path.clone();
            actions_row = actions_row.child(
                glyph_button(
                    ui,
                    format!("insert-sent-{id}"),
                    tr!(ui, "inbox.insertPath"),
                    &PROMPT,
                    move |s, _| {
                        if let Some(sid) = s.focused_id() {
                            let quoted = retty_net::share::shell_quote(&insert_path);
                            s.paste_clipboard(sid, &rune::ClipboardContent::new(quoted));
                        }
                    },
                )
                .size(28., 28.),
            );
        }
        let copy_path = path.clone();
        actions_row = actions_row
            .child(
                glyph_button(
                    ui,
                    format!("copy-sent-{id}"),
                    tr!(ui, "upload.copyPath"),
                    &COPY,
                    move |s, tx| {
                        tx.copy(copy_path.clone());
                        s.acknowledge(tr!("file.copiedPath"));
                    },
                )
                .size(28., 28.),
            )
            .child(
                glyph_button(
                    ui,
                    format!("remove-sent-{id}"),
                    tr!(ui, "upload.removeRecord"),
                    &TRASH,
                    move |s, _| {
                        s.inbox.remove_sent(id);
                    },
                )
                .size(28., 28.),
            );

        let line = row()
            .key(format!("sent-{id}"))
            .w_full()
            .h(58.)
            .px(14.)
            .center_y()
            .gap(12.)
            .hover(ui.foreground.alpha(0.04))
            .child(file_icon_tile(ui, &SEND, false, false))
            .child(
                col()
                    .min_w(0.)
                    .grow(1.)
                    .gap(3.)
                    .child(
                        row()
                            .w_full()
                            .center_y()
                            .gap(7.)
                            .child(
                                text(item.name.clone())
                                    .truncate_fade()
                                    .min_w(0.)
                                    .shrink()
                                    .font(label_font(13., 580.))
                                    .color(ui.foreground),
                            )
                            .child(machine_chip(
                                ui,
                                state,
                                format!("sent-machine-{id}"),
                                &item.host,
                                item.machine.clone(),
                            )),
                    )
                    .child(
                        text(label.clone())
                            .help(label)
                            .w_full()
                            .truncate_fade()
                            .font(label_font(11.5, 480.))
                            .color(ui.muted),
                    ),
            )
            .child(actions_row);
        return col().key(format!("dispatch-{id}")).w_full().child(line);
    }

    let mut actions_row = row().shrink_by(0.).center_y().gap(4.);
    match &item.status {
        Delivery::Failed(_) => {
            if item.source.is_some() && !item.host.is_empty() {
                actions_row = actions_row.child(
                    glyph_button(
                        ui,
                        format!("retry-sent-{id}"),
                        tr!(ui, "upload.retry"),
                        &ROTATE_CCW,
                        move |s, _| s.retry_dispatch(id),
                    )
                    .size(28., 28.),
                );
            }
            actions_row = actions_row.child(
                glyph_button(
                    ui,
                    format!("remove-sent-{id}"),
                    tr!(ui, "upload.removeRecord"),
                    &TRASH,
                    move |s, _| {
                        s.inbox.remove_sent(id);
                    },
                )
                .size(28., 28.),
            );
        }
        Delivery::Sending { .. } => {
            if item.cancel.is_some() {
                actions_row = actions_row.child(
                    glyph_button(
                        ui,
                        format!("cancel-sent-{id}"),
                        tr!(ui, "upload.cancel"),
                        &CLOSE,
                        move |s, _| s.inbox.cancel_dispatch(id),
                    )
                    .size(28., 28.),
                );
            }
        }
        Delivery::Sent(_) => unreachable!(),
    }

    let mut content = col()
        .min_w(0.)
        .grow(1.)
        .gap(6.)
        .child(
            row()
                .key(format!("sent-{id}"))
                .w_full()
                .center_y()
                .gap(7.)
                .child(
                    text(item.name.clone())
                        .truncate_fade()
                        .min_w(0.)
                        .shrink()
                        .font(label_font(13., 600.))
                        .color(ui.foreground),
                )
                .child(machine_chip(
                    ui,
                    state,
                    format!("active-sent-machine-{id}"),
                    &item.host,
                    item.machine.clone(),
                ))
                .child(el().grow(1.))
                .child(actions_row),
        )
        .child(
            row()
                .w_full()
                .center_y()
                .gap(8.)
                .child(
                    text(label.clone())
                        .help(label)
                        .min_w(0.)
                        .grow(1.)
                        .truncate_fade()
                        .font(label_font(12., if is_failed { 550. } else { 480. }).mono())
                        .color(ink),
                )
                .children(pct_text.map(|pct| {
                    text(pct)
                        .font(label_font(12., 620.).mono())
                        .color(ui.foreground)
                        .nowrap()
                })),
        );

    if let Some(ratio) = progress {
        content = content.child(
            row()
                .key(format!("sent-progress-{id}"))
                .h(4.0)
                .w_full()
                .radius(2.0)
                .clip_rounded(2.0)
                .fill(ui.foreground.alpha(if ui.dark { 0.08 } else { 0.09 }))
                .child(
                    el().flex_basis(0.0)
                        .grow(ratio)
                        .h_full()
                        .radius(2.0)
                        .fill(ui.accent),
                )
                .child(el().flex_basis(0.0).grow(1.0 - ratio)),
        );
    }
    if let Delivery::Failed(error) = &item.status {
        content = content.child(crate::ui::error_strip::inline(
            ui,
            format!("sent-error-{id}"),
            error,
            Some(format!("sent-error-copy-{id}")),
        ));
    }

    let mut wrap = row()
        .key(format!("dispatch-{id}"))
        .w_full()
        .px(14.)
        .py(12.)
        .gap(12.)
        .child(
            row()
                .pt(1.)
                .shrink_by(0.)
                .child(file_icon_tile(ui, &SEND, is_failed, is_sending)),
        )
        .child(content);
    if is_failed {
        wrap = wrap.fill(ui.danger.alpha(if ui.dark { 0.045 } else { 0.03 }));
    }
    observe_notice(wrap, state, state.inbox.outgoing_notice(item))
}

fn search(ui: &Ui, state: &AppState) -> El {
    row()
        .key("inbox-search")
        .w_full()
        .h(34.)
        .gap(7.)
        .center_y()
        .pl(10.)
        .pr(3.)
        .fill(ui.field_bg)
        .radius(8.)
        .border(1., ui.accent.alpha(0.6))
        .child(symbol(&FIND, 15., ui.muted))
        .child(
            text_input(&state.inbox.query, field_font())
                .key("inbox-find")
                .label(tr!(ui, "inbox.search"))
                .single_line()
                .grow(1.)
                .min_w(0.)
                .h(30.)
                .py(5.)
                .color(ui.foreground)
                .caret_style(caret_style(ui))
                .placeholder(tr!(ui, "inbox.searchHint"), ui.muted)
                .help(tr!(ui, "inbox.searchEnter"))
                .on_submit(|s: &mut AppState, _: &mut Tx| {
                    let id = s
                        .inbox
                        .matching()
                        .find(|e| e.phase == FilePhase::Received)
                        .map(|e| e.record.file.id);
                    if let Some(id) = id {
                        s.inbox.request_path(id, rune::PathAction::Open)
                    }
                })
                .on_edit(|s: &mut AppState| {
                    s.inbox.clear_confirmations();
                    s.inbox.limit = crate::inbox::PAGE_SIZE;
                    &mut s.inbox.query
                })
                .on_escape(|s: &mut AppState, tx: &mut Tx| {
                    if s.inbox.query.text.is_empty() {
                        s.inbox.search_open = false;
                    } else {
                        s.inbox.clear_search();
                        tx.focus("inbox-find", false);
                    }
                }),
        )
        .child(
            glyph_button(
                ui,
                "clear-inbox-find",
                tr!(ui, "inbox.clearSearch"),
                &CLOSE,
                |s, tx| {
                    if s.inbox.query.text.is_empty() {
                        s.inbox.search_open = false;
                    } else {
                        s.inbox.clear_search();
                        tx.focus("inbox-find", false);
                    }
                },
            )
            .size(25., 25.),
        )
}

fn filters(ui: &Ui, state: &AppState) -> El {
    let inbox = &state.inbox;
    let mut group = row()
        .h(32.)
        .center_y()
        .gap(2.)
        .px(2.)
        .fill(ui.field_bg)
        .border(1., ui.hairline)
        .radius(8.);
    let counts = inbox.notification_summary();
    let recv_count = counts.incoming_badge_count();
    let sent_count = counts.failed_uploads;
    for (id, label, choice) in [
        (
            "inbox-all",
            if recv_count == 0 {
                tr!(ui, "inbox.everything").to_owned()
            } else {
                format!("{}  {recv_count}", tr!(ui, "inbox.everything"))
            },
            Filter::All,
        ),
        (
            "inbox-sent",
            if sent_count == 0 {
                tr!(ui, "inbox.sent").to_owned()
            } else {
                format!("{}  {sent_count}", tr!(ui, "inbox.sent"))
            },
            Filter::Sent,
        ),
    ] {
        let selected = inbox.filter == choice;
        let mut tab = button(ui, row())
            .key(id)
            .role("button")
            .label(label.clone())
            .checked(selected)
            .h(26.)
            .px(12.)
            .shrink_by(0.)
            .center()
            .radius(6.)
            .fill(if selected && ui.reduce_motion {
                ui.raised
            } else {
                rune::Color::TRANSPARENT
            })
            .on_press(move |s: &mut AppState| s.inbox.select(choice));
        if selected && !ui.reduce_motion {
            tab = tab.child(
                el().key(format!("{id}-pill"))
                    .inert()
                    .absolute(0., 0.)
                    .w_full()
                    .h_full()
                    .radius(6.)
                    .fill(ui.raised)
                    .matched("inbox-filter-pill")
                    .matched_in_place()
                    .matched_motion(Spring::snappy(0.22, 0.04)),
            );
        }
        group = group.child(
            tab.child(
                text(label)
                    .key(format!("{id}-label"))
                    .font(label_font(12., if selected { 620. } else { 500. }))
                    .color(if selected { ui.foreground } else { ui.muted })
                    .nowrap(),
            ),
        );
    }
    group
}

fn machine_filters(ui: &Ui, state: &AppState) -> Option<El> {
    let machines = state.inbox.transfer_machines(&state.config, ui.messages);
    if machines.len() <= 1 && state.inbox.machine_filter.is_none() {
        return None;
    }
    let active = state.inbox.machine_filter.as_deref();
    let mut strip = row()
        .key("inbox-machine-filters")
        .w_full()
        .center_y()
        .gap(6.)
        .flex_wrap();
    let all_selected = active.is_none();
    strip = strip.child(
        button(ui, row())
            .key("inbox-machine-filter-all")
            .role("button")
            .checked(all_selected)
            .label(tr!(ui, "inbox.allMachines"))
            .h(26.)
            .px(10.)
            .shrink_by(0.)
            .center()
            .radius(6.)
            .fill(if all_selected { ui.raised } else { ui.field_bg })
            .border(1., if all_selected { ui.border } else { ui.hairline })
            .hover(ui.raised)
            .on_press(|s: &mut AppState| s.inbox.select_machine_filter(None))
            .child(
                text(tr!(ui, "inbox.allMachines"))
                    .font(label_font(12., if all_selected { 600. } else { 500. }))
                    .color(if all_selected {
                        ui.foreground
                    } else {
                        ui.muted
                    })
                    .nowrap(),
            ),
    );
    for (key, name) in machines {
        let selected = active == Some(key.as_str());
        let is_local = key == "local";
        let target = key.clone();
        strip = strip.child(
            button(ui, row())
                .key(format!("inbox-machine-filter-{key}"))
                .role("button")
                .checked(selected)
                .label(name.clone())
                .h(26.)
                .px(9.)
                .gap(5.)
                .shrink_by(0.)
                .center()
                .radius(6.)
                .fill(if selected { ui.raised } else { ui.field_bg })
                .border(1., if selected { ui.border } else { ui.hairline })
                .hover(ui.raised)
                .on_press(move |s: &mut AppState| s.inbox.toggle_machine_filter(target.clone()))
                .child(symbol(
                    if is_local { &LAPTOP } else { &SERVER },
                    12.,
                    if selected { ui.foreground } else { ui.muted },
                ))
                .child(
                    text(name)
                        .font(label_font(12., if selected { 600. } else { 500. }))
                        .color(if selected { ui.foreground } else { ui.muted })
                        .nowrap(),
                ),
        );
    }
    Some(strip)
}

fn day_name(ui: &Ui, day: Option<NaiveDate>, today: NaiveDate) -> String {
    match day {
        Some(t) if t == today => tr!(ui, "inbox.today").to_owned(),
        Some(t) if today.pred_opt() == Some(t) => tr!(ui, "inbox.yesterday").to_owned(),
        Some(t) => t.format("%Y-%m-%d").to_string(),
        None => tr!(ui, "inbox.servers").to_owned(),
    }
}

fn list(ui: &Ui, state: &AppState) -> El {
    let inbox = &state.inbox;
    let mut list = col()
        .key(match inbox.filter {
            Filter::All => "inbox-list",
            Filter::Unread => "unread-list",
            Filter::Pending => "pending-list",
            Filter::Sent => "sent-list",
        })
        .w_full()
        .grow(1.)
        .min_h(0.)
        .pb(20.)
        .gap(14.)
        .scroll(rune::ScrollSpec::default());

    let today = Local::now().date_naive();

    if matches!(inbox.filter, Filter::Sent | Filter::Pending) {
        let mut outgoing = inbox.matching_sent();
        let dispatches: Vec<&Dispatch> = outgoing.by_ref().take(inbox.limit).collect();
        let has_more = outgoing.next().is_some();
        if dispatches.is_empty() {
            let (title, help) = if inbox.loading() {
                (tr!(ui, "inbox.loading"), "")
            } else if !inbox.query.text.trim().is_empty() || inbox.machine_filter.is_some() {
                (tr!(ui, "inbox.noMatches"), tr!(ui, "inbox.noMatchesHint"))
            } else if inbox.filter == Filter::Pending {
                (tr!(ui, "inbox.noPending"), tr!(ui, "inbox.noPendingHint"))
            } else {
                (tr!(ui, "inbox.noSent"), tr!(ui, "inbox.sendHint"))
            };
            return list.child(empty_history(ui, title, help, &SEND));
        }

        let mut active_rows = Vec::new();
        let mut day_groups: Vec<(Option<NaiveDate>, Vec<El>)> = Vec::new();
        for dispatch in dispatches {
            if matches!(dispatch.status, Delivery::Sent(_)) {
                let day = DateTime::from_timestamp_secs(dispatch.time as i64)
                    .map(|stamp| stamp.with_timezone(&Local).date_naive());
                if day_groups.last().is_some_and(|(d, _)| *d == day) {
                    day_groups
                        .last_mut()
                        .unwrap()
                        .1
                        .push(sent_row(ui, state, dispatch));
                } else {
                    day_groups.push((day, vec![sent_row(ui, state, dispatch)]));
                }
            } else {
                active_rows.push(sent_row(ui, state, dispatch));
            }
        }
        if !active_rows.is_empty() {
            list = list.child(
                col()
                    .key("sent-queue-section")
                    .w_full()
                    .gap(6.)
                    .child(section_label(
                        ui,
                        tr!(ui, "inbox.currentQueue").to_owned(),
                        None,
                    ))
                    .child(grouped_surface(ui, "sent-queue-group", active_rows)),
            );
        }
        for (idx, (day, rows)) in day_groups.into_iter().enumerate() {
            list = list.child(
                col()
                    .key(format!("sent-section-{day:?}-{idx}"))
                    .w_full()
                    .gap(6.)
                    .child(section_label(ui, day_name(ui, day, today), None))
                    .child(grouped_surface(ui, format!("sent-day-{idx}"), rows)),
            );
        }
        if has_more {
            list = list.child(
                row()
                    .key("sent-pagination")
                    .w_full()
                    .center()
                    .child(text_button(
                        ui,
                        "sent-more",
                        tr!(ui, "list.more"),
                        false,
                        |s, _| s.inbox.limit += crate::inbox::PAGE_SIZE,
                    )),
            );
        }
        return list;
    }

    // Incoming history (Filter::All / Filter::Unread)
    let mut queue_rows: Vec<El> = Vec::new();
    if !inbox.staging_pulls.is_empty() {
        let query = inbox.query.text.trim().to_lowercase();
        for pull in inbox.staging_pulls.iter().filter(|pull| {
            inbox.matches_machine_filter("", &pull.machine)
                && (query.is_empty()
                    || pull.name.to_lowercase().contains(&query)
                    || pull.machine.to_lowercase().contains(&query))
        }) {
            queue_rows.push(
                row()
                    .key(format!("staging-pull-{}", pull.id))
                    .w_full()
                    .h(56.)
                    .px(14.)
                    .gap(12.)
                    .center_y()
                    .child(
                        row()
                            .size(34., 34.)
                            .shrink_by(0.)
                            .center()
                            .radius(8.)
                            .fill(ui.foreground.alpha(if ui.dark { 0.055 } else { 0.05 }))
                            .child(spinner(ui, 15., ui.accent)),
                    )
                    .child(
                        col()
                            .min_w(0.)
                            .grow(1.)
                            .gap(2.)
                            .child(
                                text(pull.name.clone())
                                    .font(label_font(13., 600.))
                                    .color(ui.foreground)
                                    .w_full()
                                    .truncate_fade(),
                            )
                            .child(
                                text(tr!(ui, "inbox.preparing", machine = pull.machine))
                                    .font(label_font(12., 480.))
                                    .color(ui.muted)
                                    .w_full()
                                    .truncate_fade(),
                            ),
                    ),
            );
        }
    }

    let mut entries: Vec<&Entry> = inbox.matching().collect();
    if entries.is_empty() && queue_rows.is_empty() {
        let (title, help) = if inbox.loading() {
            (tr!(ui, "inbox.loading"), "")
        } else if !inbox.query.text.trim().is_empty() || inbox.machine_filter.is_some() {
            (tr!(ui, "inbox.noMatches"), tr!(ui, "inbox.noMatchesHint"))
        } else if inbox.filter == Filter::Unread {
            (tr!(ui, "inbox.noUnread"), tr!(ui, "inbox.noUnreadHint"))
        } else {
            (tr!(ui, "inbox.empty"), tr!(ui, "inbox.emptyHint"))
        };
        return list.child(empty_history(
            ui,
            title,
            help,
            if inbox.filter == Filter::Unread {
                &CHECK_CIRCLE
            } else {
                &INBOX
            },
        ));
    }

    let total_matches = entries.len();
    if inbox.filter == Filter::All {
        entries.sort_by_key(|entry| match &entry.phase {
            FilePhase::Received => 1u8,
            _ => 0u8,
        });
    }

    let mut day_groups: Vec<(Option<NaiveDate>, Vec<El>)> = Vec::new();
    for entry in entries.into_iter().take(inbox.limit) {
        let ready = entry.phase == FilePhase::Received && !inbox.removing(entry.record.file.id);
        if !ready {
            queue_rows.push(item(ui, state, entry));
        } else {
            let day = receipt_time(entry).map(|t| t.date_naive());
            if day_groups.last().is_some_and(|(d, _)| *d == day) {
                day_groups
                    .last_mut()
                    .unwrap()
                    .1
                    .push(item(ui, state, entry));
            } else {
                day_groups.push((day, vec![item(ui, state, entry)]));
            }
        }
    }

    if !queue_rows.is_empty() {
        let accept_all = (inbox.pending_acceptable_count() >= 2).then(|| {
            let count = inbox.pending_acceptable_count();
            text_button(
                ui,
                "inbox-accept-all",
                tr!(ui, "inbox.acceptAll", count = count),
                true,
                |s, _| {
                    s.inbox.accept_all();
                },
            )
            .h(26.)
            .px(9.)
        });
        list = list.child(
            col()
                .key("inbox-queue-section")
                .w_full()
                .gap(6.)
                .child(section_label(
                    ui,
                    tr!(ui, "inbox.currentQueue").to_owned(),
                    accept_all,
                ))
                .child(grouped_surface(ui, "inbox-queue-group", queue_rows)),
        );
    }

    for (idx, (day, rows)) in day_groups.into_iter().enumerate() {
        list = list.child(
            col()
                .key(format!("inbox-section-{day:?}-{idx}"))
                .w_full()
                .gap(6.)
                .child(section_label(ui, day_name(ui, day, today), None))
                .child(grouped_surface(ui, format!("inbox-day-{idx}"), rows)),
        );
    }

    if total_matches > inbox.limit {
        list = list.child(
            row()
                .key("inbox-pagination")
                .w_full()
                .center()
                .child(text_button(
                    ui,
                    "inbox-more",
                    tr!(ui, "list.more"),
                    false,
                    |s, _| s.inbox.limit += crate::inbox::PAGE_SIZE,
                )),
        );
    }
    list
}

fn empty_history(ui: &Ui, title: &str, help: &str, icon: &'static rune::Icon) -> El {
    col()
        .key("inbox-empty-history")
        .w_full()
        .gap(10.)
        .px(16.)
        .center()
        .pt(if ui.panel.short { 16. } else { 72. })
        .child(
            row()
                .size(48., 48.)
                .center()
                .radius(12.)
                .fill(ui.foreground.alpha(if ui.dark { 0.05 } else { 0.045 }))
                .child(symbol(icon, 22., ui.muted)),
        )
        .child(
            text(title.to_owned())
                .font(label_font(15., 620.))
                .color(ui.foreground),
        )
        .child(
            text(help.to_owned())
                .font(label_font(12.5, 450.))
                .color(ui.muted)
                .align(rune::Align::Center)
                .max_w(380.)
                .wrap_anywhere(),
        )
}

fn send_draft_view(ui: &Ui, state: &AppState, draft: &crate::inbox::SendDraft) -> El {
    let drop_hover = state.inbox.drop_hover;
    let mut file_section = col().w_full().gap(6.).child(
        row()
            .w_full()
            .center_y()
            .child(
                text(tr!(ui, "upload.filesSection"))
                    .font(label_font(12., 600.))
                    .color(ui.muted)
                    .grow(1.),
            )
            .children((!draft.files.is_empty()).then(|| {
                text(draft.files.len().to_string())
                    .font(label_font(12., 600.).mono())
                    .color(ui.muted)
            })),
    );
    if draft.files.is_empty() {
        file_section = file_section.child(
            button(ui, col())
                .key("send-dropzone")
                .role("button")
                .label(tr!(ui, "upload.dropzoneTitle"))
                .w_full()
                .h(104.)
                .px(14.)
                .gap(5.)
                .center()
                .radius(8.)
                .fill(if drop_hover {
                    ui.accent.alpha(0.12)
                } else {
                    ui.field_bg
                })
                .border(1., if drop_hover { ui.accent } else { ui.border })
                .on_press(|s: &mut AppState, tx: &mut Tx| {
                    s.pick_files_to_send(None, tx);
                })
                .child(symbol(
                    &UPLOAD,
                    18.,
                    if drop_hover { ui.accent } else { ui.muted },
                ))
                .child(
                    text(tr!(ui, "upload.dropzoneTitle"))
                        .font(label_font(13., 600.))
                        .color(ui.foreground),
                )
                .child(
                    text(tr!(ui, "upload.dropzoneSub"))
                        .font(label_font(12., 450.))
                        .color(ui.muted),
                ),
        );
    } else {
        for (idx, file) in draft.files.iter().enumerate() {
            let path = file.path.clone();
            file_section = file_section.child(
                row()
                    .key(format!("staged-file-{idx}"))
                    .w_full()
                    .h(42.)
                    .px(8.)
                    .gap(8.)
                    .center_y()
                    .radius(7.)
                    .fill(ui.field_bg)
                    .child(symbol(&DOCUMENT, 16., ui.muted))
                    .child(
                        col()
                            .min_w(0.)
                            .grow(1.)
                            .gap(1.)
                            .child(
                                text(file.name.clone())
                                    .font(label_font(13., 600.))
                                    .color(ui.foreground)
                                    .w_full()
                                    .truncate_fade(),
                            )
                            .child(
                                text(size(file.bytes))
                                    .font(label_font(12., 450.).mono())
                                    .color(ui.muted),
                            ),
                    )
                    .child(
                        glyph_button(
                            ui,
                            format!("staged-remove-{idx}"),
                            tr!(ui, "file.cancel"),
                            &CLOSE,
                            move |s, _| {
                                if let Some(d) = &mut s.inbox.send_draft {
                                    d.files.retain(|f| f.path != path);
                                }
                            },
                        )
                        .size(24., 24.),
                    ),
            );
        }
        file_section = file_section.child(
            button(ui, row())
                .key("send-draft-add")
                .role("button")
                .label(tr!(ui, "upload.addFiles"))
                .w_full()
                .h(34.)
                .px(10.)
                .center()
                .radius(7.)
                .fill(if drop_hover {
                    ui.accent.alpha(0.12)
                } else {
                    rune::Color::TRANSPARENT
                })
                .border(1., if drop_hover { ui.accent } else { ui.border })
                .on_press(|s: &mut AppState, tx: &mut Tx| {
                    s.pick_files_to_send(None, tx);
                })
                .child(
                    text(tr!(ui, "upload.addMoreStrip"))
                        .font(label_font(12., 500.))
                        .color(if drop_hover { ui.accent } else { ui.muted }),
                ),
        );
    }

    let mut targets_list = col().w_full().gap(5.).child(
        text(tr!(ui, "upload.selectTargets"))
            .font(label_font(12., 600.))
            .color(ui.muted),
    );
    let active_id = &state.config.active_page().machine_id;
    let mut machines: Vec<_> = state
        .config
        .machines
        .iter()
        .filter(|m| m.is_local() || m.remote_daemon)
        .collect();
    machines.sort_by_key(|m| {
        (
            !(m.is_local() || state.hosts.connected(&m.id)),
            &m.id != active_id,
        )
    });
    let mut selected_connected = 0usize;
    for machine in machines {
        let id = machine.id.clone();
        let name = machine.display_name(ui.messages).to_owned();
        let connected = machine.is_local() || state.hosts.connected(&id);
        let checked = connected && draft.targets.contains(&id);
        if checked {
            selected_connected += 1;
        }
        let mut entry = row()
            .key(format!("send-target-{id}"))
            .w_full()
            .h(42.)
            .px(8.)
            .gap(8.)
            .center_y()
            .radius(7.)
            .fill(if checked {
                ui.accent.alpha(0.10)
            } else {
                ui.field_bg
            })
            .border(1., if checked { ui.accent } else { ui.border });
        if connected {
            let toggle_id = id.clone();
            entry = button(ui, entry)
                .role("checkbox")
                .checked(checked)
                .label(name.clone())
                .on_press(move |s: &mut AppState| {
                    if let Some(d) = &mut s.inbox.send_draft
                        && !d.targets.remove(&toggle_id)
                    {
                        d.targets.insert(toggle_id.clone());
                    }
                })
                .child(
                    row()
                        .size(18., 18.)
                        .shrink_by(0.)
                        .center()
                        .radius(4.)
                        .border(1., if checked { ui.accent } else { ui.border })
                        .fill(if checked {
                            ui.accent
                        } else {
                            rune::Color::TRANSPARENT
                        })
                        .children(checked.then(|| symbol(&CHECK, 11., ui.accent_text))),
                )
                .child(dot(ui.online))
                .child(
                    text(name)
                        .font(label_font(12.5, 600.))
                        .color(ui.foreground)
                        .grow(1.)
                        .min_w(0.)
                        .truncate_fade(),
                );
        } else {
            entry = entry
                .child(dot(ui.faint))
                .child(
                    text(name)
                        .font(label_font(12.5, 500.))
                        .color(ui.muted)
                        .grow(1.)
                        .min_w(0.)
                        .truncate_fade(),
                )
                .child(sync_button(
                    ui,
                    state,
                    id.clone(),
                    format!("sync-inbox-{id}"),
                ));
        }
        targets_list = targets_list.child(entry);
    }

    let can_submit = !draft.files.is_empty() && selected_connected > 0;
    let submit_label = if draft.files.is_empty() {
        tr!(ui, "upload.needFiles").to_owned()
    } else if selected_connected == 0 {
        tr!(ui, "upload.needTargets").to_owned()
    } else {
        tr!(
            ui,
            "upload.sendFilesToMachines",
            files = draft.files.len(),
            machines = selected_connected
        )
    };
    let margin = ((ui.panel.width - 660.) * 0.5).max(if ui.panel.width < 580. { 16. } else { 28. });
    let body = col()
        .key("send-draft-sheet")
        .w_full()
        .min_h(0.)
        .grow(1.)
        .px(margin)
        .pt(if ui.panel.short { 12. } else { 24. })
        .pb(16.)
        .gap(14.)
        .child(
            row()
                .w_full()
                .gap(8.)
                .center_y()
                .child(glyph_button(
                    ui,
                    "send-draft-cancel",
                    tr!(ui, "inbox.back"),
                    &BACK,
                    |s, _| s.inbox.send_draft = None,
                ))
                .child(
                    col()
                        .min_w(0.)
                        .grow(1.)
                        .gap(1.)
                        .child(
                            text(tr!(ui, "inbox.send"))
                                .font(label_font(17., 650.))
                                .color(ui.foreground),
                        )
                        .child(
                            text(tr!(ui, "upload.sendSubtitle"))
                                .font(label_font(12., 450.))
                                .color(ui.muted)
                                .w_full()
                                .truncate_fade(),
                        ),
                ),
        )
        .child(
            col()
                .w_full()
                .min_h(0.)
                .grow(1.)
                .gap(14.)
                .scroll(rune::ScrollSpec::default())
                .child(file_section)
                .child(el().w_full().h(1.).fill(ui.hairline))
                .child(targets_list),
        );

    let footer = row()
        .w_full()
        .h(56.)
        .px(margin)
        .center_y()
        .border_sides([1., 0., 0., 0.], ui.hairline)
        .child(
            text_button(ui, "send-draft-submit", submit_label, can_submit, |s, _| {
                s.commit_send_draft();
            })
            .w_full()
            .h(34.)
            .disabled(!can_submit),
        );

    col()
        .key("inbox-panel")
        .w_full()
        .min_h(0.)
        .grow(1.)
        .accepts_drag(|_s: &AppState, paths| crate::file_drop::acceptable_paths(paths))
        .on_drop_hover(|s: &mut AppState, over, _: &mut Tx| s.inbox.drop_hover = over)
        .on_drop_files(|s: &mut AppState, files, _: &mut Tx| {
            s.inbox.drop_hover = false;
            s.stage_files_for_send(files.to_vec(), None);
        })
        .child(body)
        .child(footer)
}

mod browser;
use browser::pull_sheet_view;

/// Finder-style Level-2 left navigation rail matching Settings (`settings/surface.rs`),
/// cleanly separating Transfer History (`传输`) from Machine File Browsers (`文件浏览`).
pub(super) fn sidebar(ui: &Ui, state: &AppState, compact_rail: bool, sidebar_w: f32) -> El {
    let in_browser = state.inbox.fetch_open;
    let in_history = !in_browser && state.inbox.send_draft.is_none();
    let active_host = state
        .inbox
        .browser
        .as_ref()
        .map(|b| b.host.as_str())
        .or(state.inbox.fetch_host.as_deref());
    let default_host = active_host
        .map(str::to_owned)
        .unwrap_or_else(|| active_fetch_host(state));

    let mut nav = col()
        .key("inbox-source-strip")
        .role("group")
        .label(tr!(ui, "inbox.title"))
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

    if !compact_rail {
        nav = nav.child(
            row().w_full().h(22.).px(10.).center_y().child(
                text(tr!(ui, "inbox.sidebarTransfers"))
                    .font(label_font(11., 600.))
                    .color(ui.muted),
            ),
        );
    }

    let mut history_item = tooltip::attach_when(
        button(ui, row())
            .key("inbox-mode-history")
            .role("tab")
            .checked(in_history)
            .label(tr!(ui, "inbox.history"))
            .w_full()
            .h(34.)
            .px(if compact_rail { 0. } else { 10. })
            .gap(9.)
            .center_y()
            .radius(7.)
            .fill(rune::Color::TRANSPARENT)
            .hover(ui.foreground.alpha(0.055))
            .on_press(|s: &mut AppState| {
                s.inbox.fetch_open = false;
                s.inbox.path_open = false;
                s.inbox.fetch_error = None;
                s.inbox.send_draft = None;
            }),
        compact_rail,
        tr!(ui, "inbox.history"),
    );
    if in_history {
        let mut active_pill = col()
            .key("inbox-mode-history-pill")
            .inert()
            .absolute(0., 0.)
            .w_full()
            .h_full()
            .radius(7.)
            .fill(ui.foreground.alpha(0.09));
        if !ui.reduce_motion {
            active_pill = active_pill
                .matched("inbox-nav-pill")
                .matched_in_place()
                .matched_motion(Spring::snappy(0.22, 0.05));
        }
        history_item = history_item.child(active_pill);
    }
    let history_tone = if in_history { ui.accent } else { ui.muted };
    history_item = history_item.child(
        symbol(&INBOX, icon_size::CONTROL, history_tone)
            .key("inbox-mode-history-icon")
            .shrink_by(0.),
    );
    if compact_rail {
        history_item = history_item.center();
    } else {
        history_item = history_item.child(
            text(tr!(ui, "inbox.history"))
                .key("inbox-mode-history-label")
                .font(label_font(13., if in_history { 620. } else { 510. }))
                .color(if in_history { ui.foreground } else { ui.muted })
                .min_w(0.)
                .grow(1.)
                .truncate_fade(),
        );
    }
    nav = nav
        .child(history_item)
        .child(el().w_full().h(1.).my(4.).fill(ui.hairline));

    // File Browser section header (clickable shortcut to open the active/default machine).
    let browse_target = default_host.clone();
    if compact_rail {
        let mut browse_icon = button(ui, row())
            .key("inbox-mode-browse")
            .role("tab")
            .checked(in_browser)
            .label(tr!(ui, "inbox.browse"))
            .help(tr!(ui, "inbox.browse"))
            .w_full()
            .h(34.)
            .center()
            .radius(7.)
            .fill(rune::Color::TRANSPARENT)
            .hover(ui.foreground.alpha(0.055))
            .on_press(move |s: &mut AppState| {
                s.inbox.send_draft = None;
                s.machine_files(&browse_target);
            })
            .child(symbol(
                &FOLDER_OPEN,
                icon_size::CONTROL,
                if in_browser { ui.accent } else { ui.muted },
            ));
        if in_browser {
            browse_icon = browse_icon.fill(ui.foreground.alpha(0.09));
        }
        nav = nav.child(browse_icon);
    } else {
        nav = nav.child(
            button(ui, row())
                .key("inbox-mode-browse")
                .role("button")
                .label(tr!(ui, "inbox.browse"))
                .w_full()
                .h(24.)
                .px(10.)
                .center_y()
                .radius(5.)
                .on_press(move |s: &mut AppState| {
                    s.inbox.send_draft = None;
                    s.machine_files(&browse_target);
                })
                .child(
                    text(tr!(ui, "inbox.browse"))
                        .font(label_font(11., 600.))
                        .color(ui.muted)
                        .min_w(0.)
                        .grow(1.),
                ),
        );
    }

    let mut machines_list = col()
        .key("inbox-browser-machines")
        .w_full()
        .min_h(0.)
        .grow(1.)
        .gap(3.)
        .scroll(rune::ScrollSpec::default());

    for machine in state
        .config
        .machines
        .iter()
        .filter(|m| m.is_local() || (m.remote_daemon && state.hosts.connected(&m.id)))
    {
        let id = machine.id.clone();
        let name = machine.display_name(ui.messages).to_owned();
        let active = in_browser && active_host == Some(id.as_str());
        let icon = if machine.is_local() { &LAPTOP } else { &SERVER };
        let tone = if active { ui.accent } else { ui.muted };

        let mut item = tooltip::attach_when(
            button(ui, row())
                .key(format!("inbox-browse-{id}"))
                .role("tab")
                .checked(active)
                .label(name.clone())
                .w_full()
                .h(34.)
                .px(if compact_rail { 0. } else { 10. })
                .gap(9.)
                .center_y()
                .radius(7.)
                .fill(rune::Color::TRANSPARENT)
                .hover(ui.foreground.alpha(0.055))
                .on_press(move |s: &mut AppState| {
                    s.inbox.send_draft = None;
                    s.machine_files(&id);
                }),
            compact_rail,
            tr!(ui, "control.browseMachineFiles", name = &name),
        );
        if active {
            let mut active_pill = col()
                .key(format!("inbox-browse-{}-pill", machine.id))
                .inert()
                .absolute(0., 0.)
                .w_full()
                .h_full()
                .radius(7.)
                .fill(ui.foreground.alpha(0.09));
            if !ui.reduce_motion {
                active_pill = active_pill
                    .matched("inbox-nav-pill")
                    .matched_in_place()
                    .matched_motion(Spring::snappy(0.22, 0.05));
            }
            item = item.child(active_pill);
        }
        item = item.child(
            symbol(icon, icon_size::CONTROL, tone)
                .key(format!("inbox-browse-{}-icon", machine.id))
                .shrink_by(0.),
        );
        if compact_rail {
            item = item.center();
        } else {
            item = item
                .child(
                    text(name)
                        .key(format!("inbox-browse-{}-label", machine.id))
                        .font(label_font(13., if active { 620. } else { 510. }))
                        .color(if active { ui.foreground } else { ui.muted })
                        .min_w(0.)
                        .grow(1.)
                        .truncate_fade(),
                )
                .children((!machine.is_local()).then(|| {
                    dot(ui.online)
                        .key(format!("inbox-browse-{}-dot", machine.id))
                        .motion(Spring::NONE)
                        .shrink_by(0.)
                }));
        }
        machines_list = machines_list.child(item);
    }
    nav = nav.child(machines_list);

    // Pinned Send button at bottom of rail.
    let send_btn = if compact_rail {
        button(ui, row())
            .key("inbox-send")
            .role("button")
            .label(tr!(ui, "inbox.send"))
            .help(tr!(ui, "inbox.send"))
            .w_full()
            .h(34.)
            .center()
            .radius(7.)
            .fill(ui.raised)
            .border(1., ui.border)
            .on_press(|s: &mut AppState| s.open_send_draft(None))
            .child(symbol(&UPLOAD, 15., ui.foreground))
    } else {
        button(ui, row())
            .key("inbox-send")
            .role("button")
            .label(tr!(ui, "inbox.send"))
            .w_full()
            .h(34.)
            .px(10.)
            .gap(7.)
            .center()
            .radius(8.)
            .fill(ui.raised)
            .border(1., ui.border)
            .on_press(|s: &mut AppState| s.open_send_draft(None))
            .child(symbol(&UPLOAD, 14., ui.foreground))
            .child(
                text(tr!(ui, "inbox.send"))
                    .font(label_font(12.5, 580.))
                    .color(ui.foreground)
                    .nowrap(),
            )
    };
    nav = nav
        .child(el().w_full().h(1.).my(4.).fill(ui.hairline))
        .child(send_btn);

    nav.mount_whole().transition(Transition::none())
}

fn history_toolbar_actions(ui: &Ui, state: &AppState) -> El {
    let inbox = &state.inbox;
    type ClearAction = (&'static str, fn(&mut AppState));
    let clear_action: Option<ClearAction> = match inbox.filter {
        Filter::All | Filter::Unread if inbox.clearable_received() > 0 => {
            Some((tr!(ui, "inbox.clear"), |s| s.inbox.request_clear_received()))
        }
        Filter::Sent if inbox.clearable_sent() > 0 => {
            Some((tr!(ui, "inbox.clearSent"), |s| s.inbox.request_clear_sent()))
        }
        Filter::Pending if inbox.clearable_pending() > 0 => {
            Some((tr!(ui, "inbox.clear"), |s| s.inbox.request_clear_pending()))
        }
        _ => None,
    };

    let mut actions = row().shrink_by(0.).center_y().gap(4.);
    let targets = inbox.read_targets();
    if !targets.is_empty() {
        let count = targets.len();
        let label = if inbox.query.text.trim().is_empty() && inbox.machine_filter.is_none() {
            tr!(ui, "inbox.readAll", count = count)
        } else {
            tr!(ui, "inbox.readResults", count = count)
        };
        let mut read = button(ui, row())
            .key("inbox-read")
            .role("button")
            .label(label.clone())
            .help(label.clone())
            .h(30.)
            .px(7.)
            .gap(5.)
            .center()
            .radius(7.)
            .on_press(move |s: &mut AppState| s.inbox.mark_notices_read(&targets))
            .child(symbol(&CHECK_CIRCLE, 16., ui.body));
        if ui.panel.width >= 720. {
            read = read.child(
                text(label)
                    .font(label_font(12., 540.))
                    .color(ui.body)
                    .nowrap(),
            );
        }
        actions = actions.child(read);
    }
    actions = actions.child(glyph_button(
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
    if let Some((label, action)) = clear_action {
        actions = actions.child(
            glyph_button(ui, "inbox-clear", label, &TRASH, move |s, _| action(s))
                .focusable(true)
                .preserve_focus_on_press(false),
        );
    }
    actions
}

pub(super) fn body(ui: &Ui, state: &AppState, overlays: &mut Vec<El>) -> El {
    let inbox = &state.inbox;
    if let Some(menu) = confirm::file(ui, state).or_else(|| actions::menu(ui, state)) {
        overlays.push(menu);
    }
    if let Some(draft) = &inbox.send_draft {
        return send_draft_view(ui, state, draft);
    }
    if inbox.fetch_open {
        return col()
            .key("inbox-panel")
            .w_full()
            .min_h(0.)
            .grow(1.)
            .child(pull_sheet_view(ui, state));
    }

    let max_width = 820.;
    let margin =
        ((ui.panel.width - max_width) * 0.5).max(if ui.panel.width < 560. { 16. } else { 28. });
    let wide_header = ui.panel.width >= 600.;

    let mut page = col()
        .key("inbox-body")
        .w_full()
        .min_h(0.)
        .grow(1.)
        .px(margin)
        .pt(if ui.panel.short { 12. } else { 24. })
        .gap(if ui.panel.short { 10. } else { 14. });

    if wide_header {
        page = page.child(
            row()
                .key("inbox-history-header")
                .w_full()
                .h(36.)
                .gap(14.)
                .center_y()
                .child(
                    text(tr!(ui, "inbox.history"))
                        .key("history-title")
                        .font(label_font(19., 650.))
                        .color(ui.foreground)
                        .nowrap(),
                )
                .child(filters(ui, state).key("history-filters"))
                .child(el().key("history-spacer").grow(1.))
                .child(history_toolbar_actions(ui, state).key("history-actions")),
        );
    } else {
        page = page
            .child(
                row()
                    .key("inbox-history-header")
                    .w_full()
                    .h(32.)
                    .gap(8.)
                    .center_y()
                    .child(
                        text(tr!(ui, "inbox.history"))
                            .key("history-title")
                            .font(label_font(17., 650.))
                            .color(ui.foreground)
                            .min_w(0.)
                            .grow(1.)
                            .truncate_fade(),
                    )
                    .child(history_toolbar_actions(ui, state).key("history-actions")),
            )
            .child(
                row()
                    .key("inbox-filters-row")
                    .w_full()
                    .child(filters(ui, state)),
            );
    }

    if let Some(strip) = machine_filters(ui, state) {
        page = page.child(strip);
    }

    if inbox.search_open {
        page = page.child(search(ui, state));
    }

    let selected_ids = inbox.selected_received_ids();
    if !selected_ids.is_empty() && inbox.filter != Filter::Sent {
        let count = selected_ids.len();
        let export_ids = selected_ids.clone();
        let forward_ids = selected_ids.clone();
        page = page.child(
            row()
                .key("inbox-selection-bar")
                .w_full()
                .h(38.)
                .px(10.)
                .gap(6.)
                .center_y()
                .radius(8.)
                .fill(ui.field_bg)
                .border(1., ui.border)
                .child(
                    text(tr!(ui, "inbox.selectedCount", count = count))
                        .font(label_font(12., 600.))
                        .color(ui.foreground)
                        .min_w(0.)
                        .nowrap()
                        .truncate_fade()
                        .grow(1.),
                )
                .child(
                    text_button(
                        ui,
                        "inbox-export-selected",
                        tr!(ui, "inbox.exportSelected", count = count),
                        true,
                        move |_, tx| {
                            let ids = export_ids.clone();
                            let opts = rune::FileDialogOptions {
                                title: tr!("settings.downloadDirChoose").into(),
                                ..Default::default()
                            };
                            tx.open_folder(opts, move |s: &mut AppState, result, _| match result {
                                Ok(Some(folder)) => s.inbox.export_many(ids, folder),
                                Ok(None) => {}
                                Err(e) => {
                                    s.warn(tr!("file.dialogError", error = format_args!("{e:?}")))
                                }
                            });
                        },
                    )
                    .h(26.)
                    .px(8.),
                )
                .child(
                    text_button(
                        ui,
                        "inbox-forward-selected",
                        tr!(ui, "inbox.forwardSelected", count = count),
                        false,
                        move |s, _| s.forward_received_to_send(forward_ids.clone()),
                    )
                    .h(26.)
                    .px(8.),
                )
                .child(
                    glyph_button(
                        ui,
                        "inbox-clear-selected",
                        tr!(ui, "inbox.clearSelection"),
                        &CLOSE,
                        |s, _| s.inbox.clear_selected(),
                    )
                    .size(24., 24.),
                ),
        );
    }

    let mut body = col()
        .key("inbox-panel")
        .w_full()
        .min_h(0.)
        .grow(1.)
        .accepts_drag(|_s: &AppState, paths| crate::file_drop::acceptable_paths(paths))
        .on_drop_hover(|s: &mut AppState, over, _: &mut Tx| s.inbox.drop_hover = over)
        .on_drop_files(|s: &mut AppState, files, _: &mut Tx| {
            s.inbox.drop_hover = false;
            s.stage_files_for_send(files.to_vec(), None);
        })
        .child(page.child(list(ui, state)));
    if inbox.drop_hover {
        body = body.child(
            row().inert().absolute(0., 12.).w_full().px(margin).child(
                row()
                    .w_full()
                    .h(34.)
                    .center()
                    .radius(8.)
                    .fill(ui.raised)
                    .border(1., ui.accent)
                    .child(
                        text(tr!(ui, "inbox.dropToSend"))
                            .font(label_font(12., 600.))
                            .color(ui.accent),
                    ),
            ),
        );
    }
    body
}
